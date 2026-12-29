//! Blocks, entities, attachments and models that the exporter defines itself.
//!
//! Most of them come from the `builtins` folders of the packs, which describe models with small
//! expressions. The rest is code: liquids, banners, the dragon head and generated items.

mod attachment;
mod banner;
mod banner_texture;
mod block;
mod definition;
mod dragon_head;
mod entity;
mod generated_item;
mod generators;
mod liquid;
mod map;
mod painting;
mod part;
mod sign_text;

pub use attachment::Location;
pub use banner_texture::create as create_banner_texture;
pub use entity::{EntityDefinition, Placement};
pub use sign_text::dye_colors;

use super::{BlockStateHandler, Model};
use crate::expression::ProfileCache;
use crate::pack::java::signs;
use crate::pack::tints::Tint;
use crate::pack::PackData;
use crate::session::Session;
use attachment::AttachmentDefinition;
use banner_texture::BannerPatterns;
use block::BlockDefinition;
use definition::Definitions;
use std::sync::Arc;

/// The definitions in the `builtins` folders of the packs.
#[derive(Default)]
pub struct Builtins {
    blocks: Definitions<BlockDefinition>,
    entities: Definitions<EntityDefinition>,
    attachments: Definitions<AttachmentDefinition>,
    patterns: BannerPatterns,
    pub(crate) profiles: ProfileCache,
}

impl Builtins {
    pub fn load(data: &PackData) -> Self {
        Self {
            blocks: BlockDefinition::load(data),
            entities: EntityDefinition::load(data),
            attachments: AttachmentDefinition::load(data),
            patterns: BannerPatterns::load(data),
            profiles: ProfileCache::default(),
        }
    }

    /// Tints of the definitions, used for blocks without a tint in `miex_block_tints.json`.
    pub fn tints(&self) -> impl Iterator<Item = (&str, &Tint)> {
        self.blocks.iter().filter_map(|(name, (block, _))| Some((name.as_str(), block.tint.as_ref()?)))
    }

    pub fn double_sided(&self) -> impl Iterator<Item = &str> {
        self.blocks.iter().filter(|(_, (block, _))| block.definition.double_sided).map(|(name, _)| name.as_str())
    }

    /// `id` needs a namespace.
    pub fn entity(&self, id: &str) -> Option<&Arc<EntityDefinition>> {
        self.entities.get(id).map(|(entity, _)| entity)
    }
}

/// The built-in handler of a block and the index of the pack it comes from. Packs above that
/// one can override it with a blockstate file.
pub fn block_state_handler(session: &Session, name: &str) -> Option<(Arc<dyn BlockStateHandler>, usize)> {
    if let Some((definition, pack_index)) = session.builtins.blocks.get(name) {
        if definition.definition.required_texture.as_ref().is_some_and(|t| session.texture(t).is_none()) {
            return None;
        }
        return Some((definition.clone(), *pack_index));
    }
    if let Some((definition, _)) = signs::game_sign(session, name).and_then(|n| session.builtins.blocks.get(n)) {
        return Some((definition.clone(), 0));
    }
    let handler: Arc<dyn BlockStateHandler> = if session.config.liquid.contains(name) {
        Arc::new(liquid::LiquidHandler::new(name))
    } else if banner::is_banner(name) {
        Arc::new(banner::BannerHandler)
    } else if dragon_head::is_dragon_head(name) {
        Arc::new(dragon_head::DragonHeadHandler)
    } else {
        return None;
    };
    Some((handler, usize::MAX))
}

/// A model that has no file, such as `builtin/generated`.
pub fn model(_session: &Session, name: &str) -> Option<Model> {
    (name == generated_item::NAME).then(generated_item::model)
}

/// Lets the built-in model `builtin` create the geometry of a model that inherits from it, now
/// that its textures are known. Does nothing if the model already has faces.
pub fn finish_model(session: &Session, builtin: &str, model: &mut Model) {
    if builtin == generated_item::NAME && model.faces.is_empty() {
        generated_item::add_faces(session, model);
    }
}
