//! Networks of shading nodes, and how they are combined.

use crate::util::java::string_hash;
use crate::util::json::{JsonExt, Object, ObjectExt, Value};

#[derive(Clone, Debug, PartialEq)]
pub enum AttributeValue {
    Bool(bool),
    Number(f32),
    Text(String),
    Numbers(Vec<f32>),
    Texts(Vec<String>),
}

/// Where an attribute gets its value from.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Source {
    #[default]
    None,
    Value(AttributeValue),
    /// `<node>.<output>`, or `shared/<node>.<output>` for a node that all materials share.
    Connection(String),
    /// See [`super::expression::Expression`].
    Expression(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attribute {
    pub name: String,
    pub kind: Option<String>,
    pub source: Source,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub name: String,
    pub kind: Option<String>,
    pub attributes: Vec<Attribute>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Network {
    pub nodes: Vec<Node>,
}

/// Combines the hashes of the parts of a value. Material names contain such hashes, and
/// they have to stay the same between versions for scenes that refer to them.
fn combine(hashes: impl IntoIterator<Item = i32>) -> i32 {
    hashes.into_iter().fold(1, |acc: i32, h| acc.wrapping_mul(31).wrapping_add(h))
}

/// All NaNs have the same hash.
fn float_hash(v: f32) -> i32 {
    if v.is_nan() { 0x7FC0_0000 } else { v.to_bits() as i32 }
}

fn text_hash(text: Option<&str>) -> i32 {
    text.map_or(0, string_hash)
}

impl AttributeValue {
    fn from_json(value: &Value) -> Option<Self> {
        match value {
            Value::Bool(v) => Some(Self::Bool(*v)),
            Value::Number(_) => value.f32().map(Self::Number),
            Value::String(v) => Some(Self::Text(v.clone())),
            Value::Array(items) => match items.first()? {
                Value::Number(_) => Some(Self::Numbers(items.iter().filter_map(JsonExt::f32).collect())),
                Value::String(_) => Some(Self::Texts(items.iter().filter_map(JsonExt::text).collect())),
                _ => None,
            },
            _ => None,
        }
    }

    fn hash(&self) -> i32 {
        match self {
            Self::Bool(true) => 1231,
            Self::Bool(false) => 1237,
            Self::Number(v) => float_hash(*v),
            Self::Text(v) => string_hash(v),
            Self::Numbers(v) => combine(v.iter().map(|v| float_hash(*v))),
            Self::Texts(v) => combine(v.iter().map(|v| string_hash(v))),
        }
    }
}

impl Attribute {
    fn from_json(name: &str, data: &Value) -> Self {
        let mut source = data.field("value").and_then(AttributeValue::from_json).map_or(Source::None, Source::Value);
        if let Some(connection) = data.field("connection") {
            source = connection.text().map_or(Source::None, Source::Connection);
        }
        if let Some(expression) = data.field("expression") {
            source = expression.text().map_or(Source::None, Source::Expression);
        }
        Self { name: name.to_owned(), kind: data.get_text("type"), source }
    }

    fn own_source(&self) -> Option<Source> {
        Some(&self.source).filter(|s| **s != Source::None).cloned()
    }

    fn hash(&self) -> i32 {
        let (value, connection, expression) = match &self.source {
            Source::None => (0, 0, 0),
            Source::Value(v) => (v.hash(), 0, 0),
            Source::Connection(c) => (0, string_hash(c), 0),
            Source::Expression(e) => (0, 0, string_hash(e)),
        };
        combine([string_hash(&self.name), text_hash(self.kind.as_deref()), value, connection, expression])
    }
}

impl Node {
    fn from_json(name: &str, data: &Value) -> Self {
        let attributes = data.get_object("attributes").into_iter().flatten();
        Self {
            name: name.to_owned(),
            kind: data.get_text("type"),
            attributes: attributes.map(|(name, value)| Attribute::from_json(name, value)).collect(),
        }
    }

    pub fn attribute(&self, name: &str) -> Option<&Attribute> {
        self.attributes.iter().find(|a| a.name == name)
    }

    fn hash(&self) -> i32 {
        let attributes = combine(self.attributes.iter().map(Attribute::hash));
        let name = string_hash(&self.name).wrapping_mul(31).wrapping_add(text_hash(self.kind.as_deref()));
        name.wrapping_mul(31).wrapping_add(attributes)
    }
}

impl Network {
    pub fn from_json(data: &Object) -> Self {
        Self { nodes: data.iter().map(|(name, value)| Node::from_json(name, value)).collect() }
    }

    pub fn node(&self, name: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.name == name)
    }

    pub fn hash(&self) -> i32 {
        combine(self.nodes.iter().map(Node::hash))
    }

    /// Adds the nodes and attributes of `other`, which replace what exists already.
    pub fn merge(&mut self, other: &Network) {
        for node in &other.nodes {
            for attribute in self.merge_node(node) {
                self.set_attribute(node, attribute, attribute.own_source());
            }
        }
    }

    /// Like [`Self::merge`], but a connection such as `${node.attribute}` takes over what that
    /// attribute has at the moment. That makes it possible to insert nodes between two others.
    /// Returns the references that do not exist. Those attributes are left as they are.
    pub fn merge_resolved<'a>(&mut self, other: &'a Network) -> Vec<&'a str> {
        let mut missing = Vec::new();
        for node in &other.nodes {
            for attribute in self.merge_node(node) {
                match &attribute.source {
                    Source::Connection(c) if c.starts_with("${") => match self.referenced(c) {
                        Some(source) => self.set_attribute(node, attribute, Some(source)),
                        None => missing.push(c.as_str()),
                    },
                    _ => self.set_attribute(node, attribute, attribute.own_source()),
                }
            }
        }
        missing
    }

    fn merge_node<'a>(&mut self, node: &'a Node) -> &'a [Attribute] {
        match self.nodes.iter_mut().find(|n| n.name == node.name) {
            Some(existing) if node.kind.is_some() => existing.kind.clone_from(&node.kind),
            Some(_) => {}
            None => self.nodes.push(Node { attributes: Vec::new(), ..node.clone() }),
        }
        &node.attributes
    }

    fn referenced(&self, reference: &str) -> Option<Source> {
        let (node, attribute) = reference.strip_prefix("${")?.strip_suffix('}')?.split_once('.')?;
        Some(self.node(node)?.attribute(attribute)?.source.clone())
    }

    /// Keeps the source that the attribute has if there is no new one.
    fn set_attribute(&mut self, node: &Node, attribute: &Attribute, source: Option<Source>) {
        let Some(node) = self.nodes.iter_mut().find(|n| n.name == node.name) else { return };
        match node.attributes.iter_mut().find(|a| a.name == attribute.name) {
            Some(existing) => {
                if attribute.kind.is_some() {
                    existing.kind.clone_from(&attribute.kind);
                }
                if let Some(source) = source {
                    existing.source = source;
                }
            }
            None => node.attributes.push(Attribute { source: source.unwrap_or_default(), ..attribute.clone() }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    fn network(value: Value) -> Network {
        Network::from_json(value.as_object().unwrap())
    }

    #[test]
    fn references_insert_nodes() {
        let mut res = network(json!({
            "MAT": {"type": "surface", "attributes": {"color": {"type": "color3f", "connection": "FILE.out"}}},
        }));
        let missing = network(json!({
            "MULT": {"type": "mult", "attributes": {
                "a": {"type": "color3f", "connection": "${MAT.color}"},
                "b": {"type": "color3f", "connection": "${NOTHING.color}"},
            }},
            "MAT": {"attributes": {"color": {"connection": "MULT.out"}}},
        }));
        assert_eq!(res.merge_resolved(&missing), ["${NOTHING.color}"]);
        let source = |node: &str, attribute: &str| res.node(node).unwrap().attribute(attribute).unwrap().source.clone();
        assert_eq!(source("MULT", "a"), Source::Connection("FILE.out".into()));
        assert_eq!(source("MAT", "color"), Source::Connection("MULT.out".into()));
        assert_eq!(res.node("MAT").unwrap().kind.as_deref(), Some("surface"));
    }

    #[test]
    fn hashes_are_stable() {
        // Objects.hash("a", "float", 1.0f, null, null)
        let attribute = Attribute {
            name: "a".into(),
            kind: Some("float".into()),
            source: Source::Value(AttributeValue::Number(1.0)),
        };
        let expected = [97, 97_526_364, 1_065_353_216, 0, 0]
            .iter()
            .fold(1i32, |acc, h| acc.wrapping_mul(31).wrapping_add(*h));
        assert_eq!(attribute.hash(), expected);
        assert_eq!(Network::default().hash(), 1);
    }
}
