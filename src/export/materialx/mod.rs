//! Writes materials as MaterialX documents.

use crate::materials::assets::AssetPaths;
use crate::materials::expression::{is_pair, Evaluated, Expression, LAST_FRAME};
use crate::materials::network::{Attribute, AttributeValue, Network, Node, Source};
use crate::materials::{UsedMaterial, UsedMaterials};
use crate::pack::PackData;
use crate::util::java::float_to_string;
use crate::util::log;

/// Returns the document and the names of its materials, or `None` if no material has nodes for
/// this format.
pub fn write(data: &PackData, assets: &AssetPaths, materials: &UsedMaterials) -> Option<(String, Vec<String>)> {
    let mut xml = Xml { text: "<?xml version=\"1.0\"?>\n".into(), indent: 0 };
    let mut names = Vec::new();
    xml.element("materialx", &[("version", "1.38")], |xml| {
        let shared = &data.materials.shared;
        if shared.nodes.iter().any(is_supported) {
            let writer = NetworkWriter { data, assets, texture: "", suffix: "" };
            xml.element("nodegraph", &[("name", "sharedNodes")], |xml| writer.write_nodes(xml, shared, None));
        }
        for (name, used) in materials {
            let suffix = name.strip_prefix("MAT").unwrap_or(name);
            let writer = NetworkWriter { data, assets, texture: &used.texture, suffix };
            if writer.write_material(xml, name, used) {
                names.push(name.clone());
            }
        }
    });
    (!names.is_empty()).then_some((xml.text, names))
}

struct Xml {
    text: String,
    indent: usize,
}

impl Xml {
    fn element(&mut self, name: &str, attributes: &[(&str, &str)], content: impl FnOnce(&mut Self)) {
        self.start_line();
        self.text.extend(["<", name]);
        for (name, value) in attributes {
            self.text.extend([" ", name, "=\""]);
            for c in value.chars() {
                match c {
                    '&' => self.text.push_str("&amp;"),
                    '<' => self.text.push_str("&lt;"),
                    '>' => self.text.push_str("&gt;"),
                    '"' => self.text.push_str("&quot;"),
                    c => self.text.push(c),
                }
            }
            self.text.push('"');
        }
        self.text.push_str(">\n");
        let start = self.text.len();
        self.indent += 1;
        content(self);
        self.indent -= 1;
        if self.text.len() == start {
            self.text.truncate(start - ">\n".len());
            self.text.push_str("/>\n");
            return;
        }
        self.start_line();
        self.text.extend(["</", name, ">\n"]);
    }

    fn start_line(&mut self) {
        (0..self.indent).for_each(|_| self.text.push_str("    "));
    }
}

/// The category and the type, such as `image` and `color3`.
fn node_type(node: &Node) -> Option<(&str, &str)> {
    node.kind.as_deref()?.strip_prefix("MTLX:")?.split_once('.')
}

fn is_supported(node: &Node) -> bool {
    node_type(node).is_some()
}

/// The name of a type of USD in MaterialX.
fn attribute_type(kind: &str) -> &str {
    match kind {
        "float2" => "vector2",
        "float3" => "vector3",
        "float4" => "vector4",
        "color3f" => "color3",
        "color4f" => "color4",
        "asset" => "filename",
        other => other,
    }
}

/// `<node>.<output>[<channels>]`, of which the last two are optional.
struct Connection<'a> {
    node: &'a str,
    output: Option<&'a str>,
    channels: Option<&'a str>,
}

impl<'a> Connection<'a> {
    fn parse(text: &'a str) -> Self {
        let (text, channels) = match text.split_once('[') {
            Some((text, channels)) => (text, Some(channels.trim_end_matches(']'))),
            None => (text, None),
        };
        match text.split_once('.') {
            Some((node, output)) => Self { node, output: Some(output), channels },
            None => Self { node: text, output: None, channels },
        }
    }
}

fn join(values: impl IntoIterator<Item = String>) -> String {
    values.into_iter().collect::<Vec<_>>().join(", ")
}

fn connected_nodes(node: &Node) -> impl Iterator<Item = &str> {
    node.attributes.iter().filter_map(|a| match &a.source {
        Source::Connection(text) => Some(Connection::parse(text).node),
        _ => None,
    })
}

/// Nodes can only refer to nodes that come before them.
fn sort_nodes<'a>(network: &'a Network, surface: Option<&str>) -> Vec<&'a Node> {
    let mut waiting: Vec<&Node> = network.nodes.iter().filter(|n| Some(n.name.as_str()) != surface).collect();
    let mut sorted: Vec<&Node> = Vec::new();
    while !waiting.is_empty() {
        let is_waiting = |name: &str| waiting.iter().any(|n| n.name == name);
        // If the nodes refer to each other in a circle, no order is right.
        let next = waiting.iter().position(|n| !connected_nodes(n).any(is_waiting)).unwrap_or(0);
        sorted.push(waiting.remove(next));
    }
    sorted
}

struct NetworkWriter<'a> {
    data: &'a PackData,
    assets: &'a AssetPaths<'a>,
    texture: &'a str,
    suffix: &'a str,
}

impl NetworkWriter<'_> {
    fn node_name(&self, name: &str) -> String {
        format!("NODE_{name}{}", self.suffix)
    }

    /// Returns false if the material is not made for this format.
    fn write_material(&self, xml: &mut Xml, name: &str, used: &UsedMaterial) -> bool {
        let network = &used.material.network;
        let surface = used.material.shading_group.iter().find(|(k, _)| k == "mtlx:surface");
        let Some(surface) = surface.and_then(|(_, node)| network.node(node)).filter(|n| is_supported(n)) else {
            return false;
        };
        let graph = format!("NG_{name}");
        // The surface shader is outside of the graph, so everything it is connected to has to be
        // an output of the graph.
        let mut outputs: Vec<(&str, String)> = Vec::new();
        xml.element("nodegraph", &[("name", &graph)], |xml| {
            self.write_nodes(xml, network, Some(&surface.name));
            for attribute in &surface.attributes {
                let Source::Connection(text) = &attribute.source else { continue };
                if outputs.iter().any(|(t, _)| t == text) {
                    continue;
                }
                let node = Connection::parse(text).node;
                let same_node = outputs.iter().filter(|(t, _)| Connection::parse(t).node == node).count();
                let number = if same_node > 0 { format!("_{}", same_node + 1) } else { String::new() };
                let output = format!("OUT_{node}{}{number}", self.suffix);
                self.write_attribute(xml, "output", &output, attribute);
                outputs.push((text, output));
            }
        });
        self.write_node(xml, surface, |xml, attribute| {
            let output = match &attribute.source {
                Source::Connection(text) => outputs.iter().find(|(t, _)| t == text),
                _ => None,
            };
            match output {
                Some((_, output)) => {
                    let kind = attribute_type(attribute.kind.as_deref().unwrap_or_default());
                    let attributes =
                        [("name", attribute.name.as_str()), ("type", kind), ("nodegraph", &graph), ("output", output)];
                    xml.element("input", &attributes, |_| {});
                }
                None => self.write_attribute(xml, "input", &attribute.name, attribute),
            }
        });
        xml.element("surfacematerial", &[("name", name), ("type", "material")], |xml| {
            let shader = self.node_name(&surface.name);
            let attributes = [("name", "surfaceshader"), ("type", "surfaceshader"), ("nodename", shader.as_str())];
            xml.element("input", &attributes, |_| {});
        });
        true
    }

    fn write_nodes(&self, xml: &mut Xml, network: &Network, surface: Option<&str>) {
        for node in sort_nodes(network, surface) {
            self.write_node(xml, node, |xml, a| self.write_attribute(xml, "input", &a.name, a));
        }
    }

    fn write_node(&self, xml: &mut Xml, node: &Node, write_input: impl Fn(&mut Xml, &Attribute)) {
        let Some((category, kind)) = node_type(node) else { return };
        xml.element(category, &[("name", &self.node_name(&node.name)), ("type", kind)], |xml| {
            node.attributes.iter().for_each(|a| write_input(xml, a));
        });
    }

    fn write_attribute(&self, xml: &mut Xml, element: &str, name: &str, attribute: &Attribute) {
        let kind = attribute.kind.as_deref().unwrap_or_default();
        let mut attributes = vec![("name", name.to_owned()), ("type", attribute_type(kind).to_owned())];
        match &attribute.source {
            Source::None => {}
            Source::Connection(text) if text.starts_with("shared/") => {
                log::warn_once(format_args!("MaterialX nodes cannot be connected to the shared node {text}"));
            }
            Source::Connection(text) => {
                let connection = Connection::parse(text);
                attributes.push(("nodename", self.node_name(connection.node)));
                attributes.extend(connection.output.map(|o| ("output", o.to_owned())));
                attributes.extend(connection.channels.map(|c| ("channels", c.to_owned())));
            }
            Source::Value(value) => attributes.push(("value", self.value(kind, value))),
            Source::Expression(text) => match Expression::parse(self.data, text, self.texture) {
                Some(expression) => self.write_expression(&mut attributes, kind, &expression),
                None => log::warn_once(format_args!("Unknown expression {text}")),
            },
        }
        let attributes: Vec<_> = attributes.iter().map(|(k, v)| (*k, v.as_str())).collect();
        xml.element(element, &attributes, |_| {});
    }

    fn value(&self, kind: &str, value: &AttributeValue) -> String {
        match value {
            AttributeValue::Bool(v) => v.to_string(),
            AttributeValue::Number(v) => float_to_string(*v),
            AttributeValue::Text(text) if attribute_type(kind) == "filename" => {
                self.assets.resolve(&text.replace("@texture@", self.texture), &self.data.options.mtlx_prefix)
            }
            AttributeValue::Text(text) => text.clone(),
            AttributeValue::Numbers(v) => join(v.iter().map(|v| float_to_string(*v))),
            AttributeValue::Texts(v) => v.join(", "),
        }
    }

    fn write_expression(&self, attributes: &mut Vec<(&str, String)>, kind: &str, expression: &Expression) {
        if let Some(values) = expression.curve(self.data) {
            let zero = is_pair(kind).then_some(0.0);
            let values = values.into_iter().flat_map(|v| zero.into_iter().chain([v]));
            attributes.push(("valuerange", format!("0, {}", LAST_FRAME as i32)));
            attributes.push(("valuecurve", join(values.map(float_to_string))));
            return;
        }
        attributes.push(("value", match expression.evaluate(self.data, kind) {
            Evaluated::Number(v) => float_to_string(v),
            Evaluated::Numbers(v) => join(v.into_iter().map(float_to_string)),
            Evaluated::Text(v) => v,
            Evaluated::Samples(samples) => join(samples.into_iter().map(|(_, v)| float_to_string(v))),
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    #[test]
    fn nodes_come_after_what_they_use() {
        let node = |sources: &[&str]| {
            let attributes = sources.iter().map(|s| ((*s).to_owned(), json!({ "connection": s })));
            json!({ "type": "MTLX:add.float", "attributes": attributes.collect::<crate::util::json::Object>() })
        };
        let network = json!({ "a": node(&["b.out", "c[r]"]), "b": node(&["c.out"]), "c": node(&["missing"]), "s": node(&[]) });
        let network = Network::from_json(network.as_object().unwrap());
        let names: Vec<_> = sort_nodes(&network, Some("s")).iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["c", "b", "a"]);
    }

    #[test]
    fn escapes_text() {
        let mut xml = Xml { text: String::new(), indent: 0 };
        xml.element("a", &[("b", "<\"&")], |xml| xml.element("c", &[], |_| {}));
        assert_eq!(xml.text, "<a b=\"&lt;&quot;&amp;\">\n    <c/>\n</a>\n");
    }
}
