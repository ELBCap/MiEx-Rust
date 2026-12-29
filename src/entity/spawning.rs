use crate::util::json::Value;

pub struct EntitySpawner {
    pub entity_type: String,
}

impl EntitySpawner {
    /// The `spawners` of a biome file.
    pub fn from_java(_value: &Value, _biome: &str) -> Vec<Self> {
        Vec::new()
    }

    /// The `minecraft:spawn_rules` object of a file in the `spawn_rules` folder of a behaviour pack.
    pub fn from_bedrock(_rules: &Value) -> Vec<Self> {
        Vec::new()
    }
}
