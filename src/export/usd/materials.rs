//! Writes the materials that consist of USD shaders.

use super::writer::{Asset, List, Tuple, UsdWriter};
use crate::materials::assets::AssetPaths;
use crate::materials::expression::{is_pair, Evaluated, Expression};
use crate::materials::network::{Attribute, AttributeValue, Network, Node, Source};
use crate::materials::{make_safe_name, UsedMaterials};
use crate::pack::PackData;
use crate::util::log;

const SHARED: &str = "/materials/sharedNodes";

/// The type of the shader, unless the node is meant for another format.
fn shader_type(node: &Node) -> Option<&str> {
    let kind = node.kind.as_deref()?;
    kind.strip_prefix("USD:").or_else(|| Some(kind).filter(|k| !k.contains(':')))
}

/// Whether any of the materials has something to write.
pub fn is_needed(data: &PackData, materials: &UsedMaterials) -> bool {
    let networks = materials.values().map(|m| &m.material.network).chain([&data.materials.shared]);
    networks.flat_map(|n| &n.nodes).any(|n| shader_type(n).is_some())
}

pub fn write(w: &mut UsdWriter, data: &PackData, assets: &AssetPaths, materials: &UsedMaterials) {
    w.plain_prim("def Scope", "materials", |w| {
        if !data.materials.shared.nodes.is_empty() {
            let network = NetworkWriter { data, assets, texture: "", path: SHARED, suffix: String::new() };
            w.plain_prim("def NodeGraph", "sharedNodes", |w| network.write(w, &data.materials.shared));
        }
        for (name, used) in materials {
            let path = format!("/materials/{name}");
            let suffix = format!("_{}", make_safe_name(&used.texture));
            let network = NetworkWriter { data, assets, texture: &used.texture, path: &path, suffix };
            w.plain_prim("def Material", name, |w| {
                for (terminal, source) in &used.material.shading_group {
                    // The writers of the other formats connect the nodes that are theirs. A connection
                    // here would take precedence over that.
                    let node = source.split('.').next().and_then(|name| used.material.network.node(name));
                    if terminal.starts_with("json:") || node.is_some_and(|n| shader_type(n).is_none()) {
                        continue;
                    }
                    w.connection("token", &format!("outputs:{terminal}"), &network.target(source));
                }
                network.write(w, &used.material.network);
            });
        }
    });
}

struct NetworkWriter<'a> {
    data: &'a PackData,
    assets: &'a AssetPaths<'a>,
    texture: &'a str,
    /// The prim that contains the nodes.
    path: &'a str,
    /// What is added to the names of the nodes.
    suffix: String,
}

impl NetworkWriter<'_> {
    fn target(&self, source: &str) -> String {
        if let Some(shared) = source.strip_prefix("shared/") {
            return format!("{SHARED}/{shared}");
        }
        let (node, output) = source.split_at(source.find('.').unwrap_or(source.len()));
        format!("{}/{node}{}{output}", self.path, self.suffix)
    }

    fn write(&self, w: &mut UsdWriter, network: &Network) {
        for node in &network.nodes {
            let Some(shader) = shader_type(node) else { continue };
            w.plain_prim("def Shader", &format!("{}{}", node.name, self.suffix), |w| {
                w.attribute("uniform token", "info:id", shader);
                node.attributes.iter().for_each(|a| self.write_attribute(w, a));
            });
        }
    }

    fn write_attribute(&self, w: &mut UsdWriter, attribute: &Attribute) {
        let name = &attribute.name;
        let Some(kind) = &attribute.kind else {
            return log::warn_once(format_args!("The attribute {name} of a material has no type"));
        };
        let is_array = kind.ends_with("[]");
        let asset = |text: &str| self.assets.resolve(&text.replace("@texture@", self.texture), &self.data.options.usd_prefix);
        match &attribute.source {
            Source::None => w.declare(kind, name),
            Source::Connection(source) => w.connection(kind, name, &self.target(source)),
            Source::Expression(text) => self.write_expression(w, kind, name, text),
            Source::Value(value) => match value {
                AttributeValue::Bool(v) => w.attribute(kind, name, *v),
                AttributeValue::Number(v) => w.attribute(kind, name, *v),
                AttributeValue::Text(text) if kind == "asset" => w.attribute(kind, name, Asset(&asset(text))),
                AttributeValue::Text(text) => w.attribute(kind, name, text),
                AttributeValue::Numbers(v) if is_array => w.attribute(kind, name, List(v)),
                AttributeValue::Numbers(v) => w.attribute(kind, name, Tuple(v)),
                AttributeValue::Texts(texts) if kind == "asset[]" => {
                    let paths: Vec<_> = texts.iter().map(|t| asset(t)).collect();
                    w.attribute(kind, name, List(&paths.iter().map(|p| Asset(p)).collect::<Vec<_>>()));
                }
                AttributeValue::Texts(texts) if is_array => w.attribute(kind, name, List(texts)),
                AttributeValue::Texts(_) => w.declare(kind, name),
            },
        }
    }

    fn write_expression(&self, w: &mut UsdWriter, kind: &str, name: &str, text: &str) {
        let Some(expression) = Expression::parse(self.data, text, self.texture) else {
            log::warn_once(format_args!("Unknown expression {text}"));
            return w.declare(kind, name);
        };
        match expression.evaluate(self.data, kind) {
            Evaluated::Number(v) => w.attribute(kind, name, v),
            Evaluated::Numbers(v) => w.attribute(kind, name, Tuple(&v)),
            Evaluated::Text(v) => w.attribute(kind, name, v),
            Evaluated::Samples(samples) if is_pair(kind) => {
                w.time_samples(kind, name, samples.into_iter().map(|(t, v)| (t, [0.0, v])));
            }
            Evaluated::Samples(samples) => w.time_samples(kind, name, samples),
        }
    }
}
