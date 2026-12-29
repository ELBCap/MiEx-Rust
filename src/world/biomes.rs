use crate::pack::biome::Biome;
use crate::pack::PackData;
use crate::util::with_namespace;
use parking_lot::RwLock;
use rustc_hash::FxHashMap;

/// Every biome seen in the world so far.
pub struct BiomeRegistry {
    biomes: boxcar::Vec<Biome>,
    ids: RwLock<FxHashMap<String, i32>>,
}

impl BiomeRegistry {
    pub fn new(data: &PackData) -> Self {
        let res = Self { biomes: boxcar::Vec::new(), ids: RwLock::new(FxHashMap::default()) };
        // Id 0 is what unknown positions use.
        res.id(data, "minecraft:the_void");
        res
    }

    pub fn id(&self, data: &PackData, name: &str) -> i32 {
        let name = with_namespace(name);
        if let Some(id) = self.ids.read().get(&name) {
            return *id;
        }
        let biome = data.biome(&name);
        let mut ids = self.ids.write();
        if let Some(id) = ids.get(&name) {
            return *id;
        }
        let id = self.biomes.push(biome) as i32;
        ids.insert(name, id);
        id
    }

    pub fn get(&self, id: i32) -> &Biome {
        self.biomes.get(id.max(0) as usize).unwrap_or_else(|| &self.biomes[0])
    }

    pub fn len(&self) -> usize {
        self.biomes.count()
    }

    pub fn is_empty(&self) -> bool {
        false
    }
}
