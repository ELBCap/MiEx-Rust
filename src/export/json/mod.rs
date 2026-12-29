//! Writes materials as JSON, for tools that build them in a program of their own.

use crate::materials::assets::AssetPaths;
use crate::materials::expression::{is_pair, Evaluated, Expression};
use crate::materials::network::{Attribute, AttributeValue, Network, Source};
use crate::materials::UsedMaterials;
use crate::pack::PackData;
use crate::util::json::{json, number, Object, Value};
use crate::util::log;

const SHARED: &str = "/materials/sharedNodes";

/// Returns `None` if no material has nodes for this format.
pub fn write(data: &PackData, assets: &AssetPaths, materials: &UsedMaterials) -> Option<Value> {
    let mut root = Object::new();
    let mut has_nodes = false;
    if !data.materials.shared.nodes.is_empty() {
        let writer = NetworkWriter { data, assets, texture: "", path: SHARED, suffix: "" };
        let nodes = writer.network(&data.materials.shared);
        has_nodes |= !nodes.is_empty();
        root.insert("sharedNodes".into(), nodes.into());
    }
    for (name, used) in materials {
        let path = format!("/materials/{name}");
        let suffix = name.strip_prefix("MAT").unwrap_or(name);
        let writer = NetworkWriter { data, assets, texture: &used.texture, path: &path, suffix };
        let nodes = writer.network(&used.material.network);
        has_nodes |= !nodes.is_empty();
        let terminals = used.material.shading_group.iter();
        let terminals = terminals.filter_map(|(k, v)| Some((k.strip_prefix("json:")?.to_owned(), writer.target(v).into())));
        root.insert(name.clone(), json!({ "terminals": terminals.collect::<Object>(), "network": nodes }));
    }
    has_nodes.then_some(Value::Object(root))
}

struct NetworkWriter<'a> {
    data: &'a PackData,
    assets: &'a AssetPaths<'a>,
    texture: &'a str,
    path: &'a str,
    suffix: &'a str,
}

fn numbers(values: &[f32]) -> Value {
    values.iter().map(|v| number(*v)).collect()
}

impl NetworkWriter<'_> {
    fn target(&self, source: &str) -> String {
        if let Some(shared) = source.strip_prefix("shared/") {
            return format!("{SHARED}/{shared}");
        }
        let (node, output) = source.split_at(source.find('.').unwrap_or(source.len()));
        format!("{}/{node}{}{output}", self.path, self.suffix)
    }

    fn network(&self, network: &Network) -> Object {
        let nodes = network.nodes.iter().filter_map(|node| {
            let kind = node.kind.as_deref()?.strip_prefix("JSON:")?;
            let attributes = node.attributes.iter().map(|a| (a.name.clone(), self.attribute(a)));
            let node_data = json!({ "type": kind, "attributes": attributes.collect::<Object>() });
            Some((format!("{}{}", node.name, self.suffix), node_data))
        });
        nodes.collect()
    }

    fn attribute(&self, attribute: &Attribute) -> Value {
        let kind = attribute.kind.as_deref().unwrap_or_default();
        let mut res = Object::new();
        res.insert("type".into(), attribute.kind.clone().into());
        let mut set = |key: &str, value: Value| drop(res.insert(key.into(), value));
        match &attribute.source {
            Source::None => {}
            Source::Connection(source) => set("connection", self.target(source).into()),
            Source::Value(value) => set("value", self.value(kind, value)),
            Source::Expression(text) => match Expression::parse(self.data, text, self.texture) {
                None => log::warn_once(format_args!("Unknown expression {text}")),
                Some(expression) => match expression.evaluate(self.data, kind) {
                    Evaluated::Number(v) => set("value", number(v)),
                    Evaluated::Numbers(v) => set("value", numbers(&v)),
                    Evaluated::Text(v) => set("value", v.into()),
                    Evaluated::Samples(samples) => {
                        let value = |v: f32| if is_pair(kind) { numbers(&[0.0, v]) } else { number(v) };
                        set("keyframes", samples.iter().flat_map(|(t, v)| [number(*t), value(*v)]).collect());
                    }
                },
            },
        }
        Value::Object(res)
    }

    fn value(&self, kind: &str, value: &AttributeValue) -> Value {
        match value {
            AttributeValue::Bool(v) => (*v).into(),
            AttributeValue::Number(v) => number(*v),
            AttributeValue::Text(text) if kind == "asset" => {
                self.assets.resolve(&text.replace("@texture@", self.texture), &self.data.options.json_prefix).into()
            }
            AttributeValue::Text(text) => text.as_str().into(),
            AttributeValue::Numbers(v) => numbers(v),
            AttributeValue::Texts(v) => v.clone().into(),
        }
    }
}
