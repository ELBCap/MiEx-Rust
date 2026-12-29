//! Numeric ids of blocks and biomes in worlds from before 1.13 and 1.18.

use crate::nbt::{Compound, Tag};
use crate::pack::PackData;
use crate::util::json::{self, JsonExt, ObjectExt, Value};
use crate::util::with_namespace;
use rustc_hash::FxHashMap;

struct Mapping<T> {
    min_data_version: i32,
    max_data_version: i32,
    entries: FxHashMap<i32, T>,
}

/// Tables of ids, each for a range of data versions. Newest first.
struct Table<T>(Vec<Mapping<T>>);

impl<T> Default for Table<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> Table<T> {
    fn load(data: &PackData, file: &str, mut read: impl FnMut(&mut FxHashMap<i32, T>, i32, &Value)) -> Self {
        let mut res = Self::default();
        for pack in data.packs_bottom_up() {
            let path = pack.info().folder.join("translation/minecraft/java").join(file);
            let Some(Value::Array(tables)) = json::read_optional(&path) else { continue };
            for table in &tables {
                let min = table.get_i32("minDataVersion").unwrap_or(i32::MIN);
                let max = table.get_i32("maxDataVersion").unwrap_or(i32::MAX);
                let same = |m: &Mapping<T>| (m.min_data_version, m.max_data_version) == (min, max);
                let index = res.0.iter().position(same).unwrap_or_else(|| {
                    let entries = FxHashMap::default();
                    res.0.insert(0, Mapping { min_data_version: min, max_data_version: max, entries });
                    0
                });
                for entry in table.get_array("mapping").into_iter().flatten() {
                    if let Some(id) = entry.get_i32("id") {
                        read(&mut res.0[index].entries, id, entry);
                    }
                }
            }
        }
        res
    }

    fn get(&self, id: i32, data_version: i32) -> Option<&T> {
        self.0
            .iter()
            .filter(|m| (m.min_data_version..=m.max_data_version).contains(&data_version))
            .find_map(|m| m.entries.get(&id))
    }
}

#[derive(Clone, Default)]
pub struct BlockDefinition {
    pub name: String,
    pub properties: Compound,
}

#[derive(Default)]
pub struct BlockIds(Table<[BlockDefinition; 16]>);

impl BlockIds {
    pub fn load(data: &PackData) -> Self {
        Self(Table::load(data, "block_ids.json", |entries, id, entry| {
            let definitions: &mut [BlockDefinition; 16] = entries.entry(id).or_default();
            for definition in definitions.iter_mut() {
                read_definition(definition, entry);
            }
            for variant in entry.get_array("variants").into_iter().flatten() {
                let index = variant.get_i32("dataValue").and_then(|v| usize::try_from(v).ok());
                if let Some(definition) = index.and_then(|i| definitions.get_mut(i)) {
                    read_definition(definition, variant);
                }
            }
        }))
    }

    pub fn get(&self, id: i32, data: i32, data_version: i32) -> Option<&BlockDefinition> {
        self.0.get(id, data_version).map(|d| &d[data.clamp(0, 15) as usize])
    }
}

fn read_definition(definition: &mut BlockDefinition, value: &Value) {
    if let Some(name) = value.get_text("name") {
        definition.name = with_namespace(&name);
    }
    for (key, value) in value.get_object("blockState").into_iter().flatten() {
        if let Some(value) = value.text() {
            definition.properties.insert(key.clone(), Tag::String(value));
        }
    }
}

#[derive(Default)]
pub struct BiomeIds(Table<String>);

impl BiomeIds {
    pub fn load(data: &PackData) -> Self {
        Self(Table::load(data, "biome_ids.json", |entries, id, entry| {
            if let Some(name) = entry.get_text("name") {
                entries.insert(id, with_namespace(&name));
            }
        }))
    }

    pub fn get(&self, id: i32, data_version: i32) -> Option<&str> {
        self.0.get(id, data_version).map(String::as_str)
    }
}
