use crate::nbt::{Compound, Tag};
use crate::pack::PackData;
use crate::util::json::{self, JsonExt, ObjectExt, Value};
use crate::util::with_namespace;
use rustc_hash::FxHashMap;
use std::sync::Arc;

enum Mapping {
    /// Copies the property to another name.
    Rename(String),
    /// Sets other properties depending on the value.
    Values(FxHashMap<String, Vec<(String, String)>>),
}

#[derive(Default)]
struct BlockItem {
    required: Vec<(String, String)>,
    optional: Vec<(String, String)>,
    new_name: Option<Arc<str>>,
    mappings: Vec<(String, Mapping)>,
    constants: Vec<(String, String)>,
}

fn normalise(value: String) -> String {
    match value.as_str() {
        "false" => "0".into(),
        "true" => "1".into(),
        _ => value,
    }
}

fn pairs(value: &Value, key: &str) -> Vec<(String, String)> {
    value.get_object(key).into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.text()?))).collect()
}

impl BlockItem {
    fn parse(value: &Value) -> Self {
        let conditions = |key| pairs(value, key).into_iter().map(|(k, v)| (k, normalise(v))).collect();
        let mappings = value.get_object("mapping").into_iter().flatten().map(|(name, mapping)| {
            let mapping = match mapping {
                Value::Object(values) => {
                    Mapping::Values(values.keys().map(|k| (k.clone(), pairs(mapping, k))).collect())
                }
                other => Mapping::Rename(other.text().unwrap_or_default()),
            };
            (name.clone(), mapping)
        });
        Self {
            required: conditions("condition"),
            optional: conditions("optionalCondition"),
            new_name: value.get_text("name").map(|n| with_namespace(&n).into()),
            mappings: mappings.collect(),
            constants: pairs(value, "constants"),
        }
    }

    /// How many conditions match, or `None` when the item does not apply.
    fn match_strength(&self, properties: &Compound) -> Option<usize> {
        let mut strength = 0;
        for (key, value) in &self.required {
            if normalise(properties.get(key)?.as_string()) != *value {
                return None;
            }
            strength += 1;
        }
        for (key, value) in &self.optional {
            match properties.get(key) {
                Some(tag) if normalise(tag.as_string()) == *value => strength += 1,
                Some(_) => return Some(self.required.len()),
                None => {}
            }
        }
        Some(strength)
    }

    fn apply(&self, properties: &mut Compound) {
        for (name, mapping) in &self.mappings {
            let Some(tag) = properties.get(name) else { continue };
            match mapping {
                Mapping::Rename(new_name) => {
                    let tag = tag.clone();
                    properties.insert(new_name.clone(), tag);
                }
                Mapping::Values(values) => {
                    for (key, value) in values.get(&tag.as_string()).into_iter().flatten() {
                        properties.insert(key.clone(), Tag::String(value.clone()));
                    }
                }
            }
        }
        for (key, value) in &self.constants {
            properties.insert(key.clone(), Tag::String(value.clone()));
        }
    }
}

struct Translator {
    blocks: FxHashMap<String, Vec<BlockItem>>,
    min_data_version: i32,
    max_data_version: i32,
}

/// `miex_blocks.json`: turns blocks of other versions and editions into current Java ones.
#[derive(Default)]
pub struct BlockTranslation {
    /// Newest first.
    translators: Vec<Translator>,
    aliases: FxHashMap<String, Vec<String>>,
}

/// The part of a [`BlockTranslation`] that applies to one data version.
pub struct BlockTranslator<'a> {
    translators: Vec<&'a Translator>,
}

impl BlockTranslator<'_> {
    /// Updates `properties` and returns the new name, if it changes.
    pub fn map(&self, name: &str, properties: &mut Compound) -> Option<Arc<str>> {
        let items = self.translators.iter().find_map(|t| t.blocks.get(name))?;
        let mut best: Option<(usize, &BlockItem)> = None;
        for item in items {
            if let Some(strength) = item.match_strength(properties) {
                if best.is_none_or(|(s, _)| strength > s) {
                    best = Some((strength, item));
                }
            }
        }
        let (_, item) = best?;
        item.apply(properties);
        item.new_name.clone()
    }

    /// Whether any rule exists for the block. Lets callers skip copying the properties.
    pub fn has(&self, name: &str) -> bool {
        self.translators.iter().any(|t| t.blocks.contains_key(name))
    }
}

impl BlockTranslation {
    pub(super) fn load(data: &PackData, source: &str) -> Self {
        let mut res = Self::default();
        for pack in data.packs_bottom_up() {
            let path = pack.info().folder.join(format!("translation/minecraft/{source}/miex_blocks.json"));
            let Some(Value::Array(entries)) = json::read_optional(&path) else { continue };
            for entry in &entries {
                let Some(translations) = entry.get_object("translations") else { continue };
                let mut blocks: FxHashMap<String, Vec<BlockItem>> = FxHashMap::default();
                for (name, items) in translations {
                    let name = with_namespace(name);
                    let items: Vec<BlockItem> =
                        items.as_array().into_iter().flatten().map(BlockItem::parse).collect();
                    for new_name in items.iter().filter_map(|i| i.new_name.as_deref()) {
                        let aliases = res.aliases.entry(new_name.to_owned()).or_default();
                        if !aliases.contains(&name) {
                            aliases.push(name.clone());
                        }
                    }
                    blocks.entry(name).or_default().extend(items);
                }
                let translator = Translator {
                    blocks,
                    min_data_version: entry.get_i32("minDataVersion").unwrap_or(i32::MIN),
                    max_data_version: entry.get_i32("maxDataVersion").unwrap_or(i32::MAX),
                };
                res.translators.insert(0, translator);
            }
        }
        res
    }

    pub fn translator(&self, data_version: i32) -> BlockTranslator<'_> {
        let applies = |t: &&Translator| (t.min_data_version..=t.max_data_version).contains(&data_version);
        BlockTranslator { translators: self.translators.iter().filter(applies).collect() }
    }

    /// Older names of a block, for packs that were made before it was renamed.
    pub fn aliases(&self, name: &str) -> &[String] {
        self.aliases.get(name).map_or(&[], |a| a)
    }
}
