//! What an entity wears or holds.

use super::definition::{load_all, Definition, Definitions, Subject};
use crate::expression::SyntaxError;
use crate::model::{display, Model};
use crate::nbt::Compound;
use crate::pack::PackData;
use crate::session::Session;
use crate::util::json::{Object, Value};
use std::sync::Arc;

/// Where on an entity something is attached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Location {
    None,
    Head,
    Body,
    LeftShoulder,
    RightShoulder,
    LeftLeg,
    RightLeg,
    LeftHand,
    RightHand,
}

impl Location {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "none" => Self::None,
            "head" => Self::Head,
            "body" => Self::Body,
            "leftShoulder" => Self::LeftShoulder,
            "rightShoulder" => Self::RightShoulder,
            "leftLeg" => Self::LeftLeg,
            "rightLeg" => Self::RightLeg,
            "leftHand" => Self::LeftHand,
            "rightHand" => Self::RightHand,
            _ => return None,
        })
    }

    fn display_context(self) -> &'static str {
        match self {
            Self::Head => display::HEAD,
            Self::LeftHand => display::THIRDPERSON_LEFTHAND,
            Self::RightHand => display::THIRDPERSON_RIGHTHAND,
            _ => display::NONE,
        }
    }
}

/// An item that looks different when it is attached to an entity, such as armour.
pub(super) struct AttachmentDefinition(Vec<(Location, Definition)>);

impl AttachmentDefinition {
    pub fn load(data: &PackData) -> Definitions<Self> {
        load_all(data, "attachments", "attachments", Self::compile)
    }

    fn compile(data: &Object) -> Result<Self, SyntaxError> {
        let mut res = Vec::new();
        for (name, value) in data {
            if let (Some(location), Value::Object(model)) = (Location::from_name(name), value) {
                res.push((location, Definition::compile(model)?));
            }
        }
        Ok(Self(res))
    }
}

/// The model of an attached item. It has no faces if nothing is visible at that location.
pub(super) fn model(session: &Session, id: &str, properties: &Compound, location: Location) -> Arc<Model> {
    let Some((attachment, _)) = session.builtins.attachments.get(id) else {
        let item = item_model(session, id, properties, location.display_context());
        return item.unwrap_or_else(|| Arc::new(Model::new(id, false)));
    };
    let definition = attachment.0.iter().find(|(l, _)| *l == location).map(|(_, definition)| definition);
    let mut res = Model::new(id, definition.is_some_and(|d| d.double_sided));
    if let Some(definition) = definition {
        definition.build(session, Subject::new(id, properties), &mut res);
        res.add_root_bone();
    }
    Arc::new(res)
}

/// The model of an item, placed as in the display context.
pub(super) fn item_model(session: &Session, id: &str, properties: &Compound, context: &str) -> Option<Arc<Model>> {
    let mut model = session.item_handler(id, properties)?.model(session, id, properties, context)?;
    if model.display_transform(context).is_some() {
        Arc::make_mut(&mut model).apply_display_transform(context);
    }
    Some(model)
}
