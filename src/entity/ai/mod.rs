//! The behaviour of entities during the simulation.

use super::{Entity, EntityAiHandler};
use crate::session::Session;
use crate::util::json::Value;

/// The state of the behaviour of one entity.
pub struct EntityAi {}

impl EntityAi {
    /// Runs an event of the behaviour definition. Animations and spawn rules trigger them.
    pub fn fire_event(_session: &Session, _entity: &mut Entity, _name: &str) {}
}

/// The behaviour of a kind of entity: components, component groups and events.
pub struct AiDefinition {}

impl AiDefinition {
    /// The `minecraft:entity` object of a file in the `entities` folder of a behaviour pack.
    pub fn from_bedrock(_name: &str, _value: &Value) -> Self {
        Self {}
    }
}

impl EntityAiHandler for AiDefinition {
    fn create(&self, _session: &Session, _entity: &mut Entity) -> EntityAi {
        EntityAi {}
    }
}
