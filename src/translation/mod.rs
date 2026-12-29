//! Conversions between the names and properties of different game versions and editions.

mod blocks;
mod conditions;
mod connections;

pub use blocks::{BlockTranslation, BlockTranslator};
pub use conditions::PropertyConditions;
pub use connections::{BlockConnections, BlockConnectionsTranslation};

use crate::nbt::{Compound, Tag};
use crate::pack::PackData;
use crate::util::json::{self, JsonExt, Value};
use crate::util::with_namespace;
use rustc_hash::FxHashMap;

/// `miex_biomes.json`.
#[derive(Default)]
pub struct BiomeTranslation {
    names: FxHashMap<String, String>,
}

impl BiomeTranslation {
    fn load(data: &PackData, source: &str) -> Self {
        let mut names = FxHashMap::default();
        for_each_entry(data, source, "miex_biomes.json", |name, value| {
            if let Some(value) = value.text() {
                names.insert(with_namespace(name), with_namespace(&value));
            }
        });
        Self { names }
    }

    pub fn map<'a>(&'a self, name: &'a str) -> &'a str {
        self.names.get(name).map_or(name, |n| n)
    }
}

/// `miex_default_block_properties.json` and `miex_general_block_properties.json`.
#[derive(Default)]
pub struct DefaultBlockProperties {
    blocks: FxHashMap<String, Compound>,
    general: FxHashMap<String, Vec<String>>,
}

impl DefaultBlockProperties {
    fn load(data: &PackData, source: &str) -> Self {
        let mut res = Self::default();
        for_each_entry(data, source, "miex_default_block_properties.json", |name, value| {
            if let Some(Tag::Compound(properties)) = Tag::from_json(value) {
                res.blocks.insert(with_namespace(name), properties);
            }
        });
        for_each_entry(data, source, "miex_general_block_properties.json", |name, value| {
            let values = res.general.entry(name.to_owned()).or_default();
            let new: Vec<String> = match value {
                Value::Array(items) => items.iter().filter_map(JsonExt::text).collect(),
                other => other.text().into_iter().collect(),
            };
            for value in new {
                if !values.contains(&value) {
                    values.push(value);
                }
            }
        });
        res
    }

    /// The properties of a block that was saved without any.
    pub fn for_block(&self, name: &str) -> Option<&Compound> {
        self.blocks.get(name)
    }

    /// Picks the most likely default among the values that a blockstate file mentions.
    pub fn general<'a>(&self, property: &str, options: &'a [String]) -> &'a str {
        let defaults = self.general.get(property);
        let preferred = defaults.and_then(|d| options.iter().find(|o| d.contains(o)));
        preferred.or(options.first()).map_or("", |o| o)
    }
}

/// `miex_file_path_mapping.json`: Java texture names and the matching Bedrock files.
#[derive(Default)]
pub struct FilePathMapping {
    names: FxHashMap<String, String>,
    inverse: FxHashMap<String, String>,
}

impl FilePathMapping {
    fn load(data: &PackData, source: &str) -> Self {
        let mut res = Self::default();
        let mut order = Vec::new();
        for_each_entry(data, source, "miex_file_path_mapping.json", |name, value| {
            if let Some(value) = value.text() {
                res.names.insert(name.to_owned(), value);
                order.push(name.to_owned());
            }
        });
        for name in order {
            res.inverse.entry(res.names[&name].clone()).or_insert(name);
        }
        res
    }

    pub fn map<'a>(&'a self, name: &'a str) -> &'a str {
        self.names.get(name).map_or(name, |n| n)
    }

    pub fn unmap<'a>(&'a self, name: &'a str) -> &'a str {
        self.inverse.get(name).map_or(name, |n| n)
    }
}

/// All translation tables of the active packs.
#[derive(Default)]
pub struct Translations {
    pub java_blocks: BlockTranslation,
    pub java_biomes: BiomeTranslation,
    pub java_defaults: DefaultBlockProperties,
    pub java_connections: BlockConnectionsTranslation,
    pub bedrock_blocks: BlockTranslation,
    pub bedrock_biomes: BiomeTranslation,
    pub bedrock_connections: BlockConnectionsTranslation,
    pub bedrock_files: FilePathMapping,
    pub hytale_blocks: BlockTranslation,
    pub hytale_biomes: BiomeTranslation,
    pub hytale_connections: BlockConnectionsTranslation,
}

impl Translations {
    /// Loads everything except the block connections, which need the tags of the packs.
    pub fn load(data: &PackData) -> Self {
        Self {
            java_blocks: BlockTranslation::load(data, "java"),
            java_biomes: BiomeTranslation::load(data, "java"),
            java_defaults: DefaultBlockProperties::load(data, "java"),
            bedrock_blocks: BlockTranslation::load(data, "bedrock"),
            bedrock_biomes: BiomeTranslation::load(data, "bedrock"),
            bedrock_files: FilePathMapping::load(data, "bedrock"),
            hytale_blocks: BlockTranslation::load(data, "hytale"),
            hytale_biomes: BiomeTranslation::load(data, "hytale"),
            ..Self::default()
        }
    }

    pub fn with_connections(self, data: &PackData) -> Self {
        Self {
            java_connections: BlockConnectionsTranslation::load(data, "java"),
            bedrock_connections: BlockConnectionsTranslation::load(data, "bedrock"),
            hytale_connections: BlockConnectionsTranslation::load(data, "hytale"),
            ..self
        }
    }
}

fn for_each_entry(data: &PackData, source: &str, file: &str, mut f: impl FnMut(&str, &Value)) {
    for pack in data.packs_bottom_up() {
        let path = pack.info().folder.join(format!("translation/minecraft/{source}/{file}"));
        if let Some(Value::Object(entries)) = json::read_optional(&path) {
            for (name, value) in &entries {
                f(name, value);
            }
        }
    }
}
