use crate::config::Config;
use crate::model::registry::Baked;
use crate::model::BlockState;
use crate::nbt::Compound;
use crate::session::Session;
use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use std::sync::{Arc, OnceLock};

pub const AIR: i32 = 0;
/// The block that fills the second layer of waterlogged blocks.
pub const WATER_SOURCE: i32 = 1;
const INVALID: i32 = 2;
/// Whether players can never see a block. Such blocks count as air everywhere.
fn is_invisible(name: &str) -> bool {
    match name.strip_prefix("minecraft:") {
        Some("barrier" | "light" | "structure_void" | "invisible_bedrock") => true,
        // Bedrock Edition has one for each light level.
        Some(name) => name.starts_with("light_block"),
        None => false,
    }
}

/// A block with specific properties. Every distinct combination has one id.
pub struct Block {
    pub id: i32,
    pub name: Arc<str>,
    pub properties: Compound,
    pub data_version: i32,
    pub is_liquid: bool,
    pub waterlogged: bool,
    pub(crate) state: OnceLock<Arc<BlockState>>,
    pub(crate) baked: OnceLock<Baked>,
}

impl Block {
    fn new(config: &Config, id: i32, name: &str, properties: Compound, data_version: i32) -> Self {
        Self {
            id,
            is_liquid: config.liquid.contains(name),
            waterlogged: properties.bool("waterlogged").unwrap_or_else(|| config.waterlogged.contains(name)),
            name: name.into(),
            properties,
            data_version,
            state: OnceLock::new(),
            baked: OnceLock::new(),
        }
    }
}

/// Every block seen in the world so far. Ids are never reused.
pub struct BlockRegistry {
    blocks: boxcar::Vec<Block>,
    ids: RwLock<FxHashMap<Box<str>, i32>>,
}

impl BlockRegistry {
    pub fn new(config: &Config) -> Self {
        let res = Self { blocks: boxcar::Vec::new(), ids: RwLock::new(FxHashMap::default()) };
        assert_eq!(res.insert(config, "minecraft:air", &Compound::new(), 0), AIR);
        assert_eq!(res.insert(config, "minecraft:water", &Compound::new(), i32::MAX), WATER_SOURCE);
        assert_eq!(res.insert(config, "miex:invalid", &Compound::new(), i32::MAX), INVALID);
        res
    }

    pub fn get(&self, id: i32) -> &Block {
        self.blocks.get(id.max(AIR) as usize).unwrap_or_else(|| &self.blocks[INVALID as usize])
    }

    pub fn len(&self) -> usize {
        self.blocks.count()
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn id(&self, session: &Session, name: &str, properties: &Compound, data_version: i32) -> i32 {
        if is_invisible(name) {
            return if properties.bool("waterlogged") == Some(true) { WATER_SOURCE } else { AIR };
        }
        self.insert(&session.config, name, properties, data_version)
    }

    fn insert(&self, config: &Config, name: &str, properties: &Compound, data_version: i32) -> i32 {
        let data_version = if name == "minecraft:air" { 0 } else { data_version };
        let mut key = String::with_capacity(96);
        key.push_str(name);
        properties.write_key(&mut key);
        key.push('\u{1}');
        key.push_str(&data_version.to_string());
        if let Some(id) = self.ids.read().get(key.as_str()) {
            return *id;
        }
        let mut ids = self.ids.write();
        if let Some(id) = ids.get(key.as_str()) {
            return *id;
        }
        let id = self.blocks.count() as i32;
        let index = self.blocks.push(Block::new(config, id, name, properties.clone(), data_version));
        debug_assert_eq!(index, id as usize);
        ids.insert(key.into(), id);
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nbt::Tag;

    #[test]
    fn invisible_blocks_are_air() {
        let options = std::sync::Arc::new(crate::options::AppOptions::from_env());
        let session = Session::new(std::sync::Arc::new(crate::pack::PackData::empty(options)), None);
        let id = |name, properties: &Compound| session.blocks.id(&session, name, properties, 3955);
        let mut flooded = Compound::new();
        flooded.insert("waterlogged", Tag::String("true".into()));
        assert_eq!(id("minecraft:light", &Compound::new()), AIR);
        assert_eq!(id("minecraft:barrier", &Compound::new()), AIR);
        assert_eq!(id("minecraft:light_block_15", &Compound::new()), AIR);
        assert_eq!(id("minecraft:barrier", &flooded), WATER_SOURCE);
        assert_ne!(id("minecraft:stone", &Compound::new()), AIR);
    }
}
