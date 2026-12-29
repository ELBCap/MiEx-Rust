//! Entities that are defined in the `builtins` folders of the packs.

use super::definition::{load_all, Definition, Definitions, Subject};
use crate::expression::{Code, Position};
use crate::model::baked::BlockPos;
use crate::model::Model;
use crate::nbt::Compound;
use crate::pack::PackData;
use crate::session::Session;
use crate::util::log;

pub struct EntityDefinition {
    definition: Definition,
    /// The position and the pitch and yaw, where the definition overrides them.
    placement: [Option<Code>; 5],
}

/// Where an entity is, in blocks and degrees.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Placement {
    pub position: [f32; 3],
    pub pitch: f32,
    pub yaw: f32,
}

impl EntityDefinition {
    pub(super) fn load(data: &PackData) -> Definitions<Self> {
        load_all(data, "entities", "entities", |object| {
            let (definition, placement) =
                Definition::compile_with(object, ["posX", "posY", "posZ", "rotX", "rotY"])?;
            Ok(Self { definition, placement })
        })
    }

    fn subject<'a>(id: &'a str, properties: &'a Compound, placement: Placement) -> Subject<'a> {
        let [x, y, z] = placement.position.map(|v| v.floor() as i32);
        Subject {
            position: Position { block: BlockPos::new(x, y, z, 0), exact: placement.position },
            pitch: placement.pitch,
            yaw: placement.yaw,
            ..Subject::new(id, properties)
        }
    }

    pub fn model(&self, session: &Session, id: &str, properties: &Compound, placement: Placement) -> Model {
        let mut model = Model::new(id, self.definition.double_sided);
        self.definition.build(session, Self::subject(id, properties, placement), &mut model);
        model
    }

    /// Changes where an entity is, if the definition says so. `saved` is what the world says.
    pub fn place(&self, session: &Session, id: &str, properties: &Compound, saved: Placement) -> Placement {
        let mut env = self.definition.env(session, Self::subject(id, properties, saved));
        let [x, y, z] = saved.position;
        let mut values = [x, y, z, saved.pitch, saved.yaw];
        for (value, code) in values.iter_mut().zip(&self.placement) {
            let Some(code) = code else { continue };
            match env.run(code).and_then(|v| v.as_float()) {
                Ok(result) => *value = result,
                Err(e) => log::error_once(format_args!("Could not place the entity {id}: {e}")),
            }
        }
        let [x, y, z, pitch, yaw] = values;
        Placement { position: [x, y, z], pitch, yaw }
    }
}
