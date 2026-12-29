//! The models of entities.

use super::model::load_asset;
use super::HytalePack;
use crate::entity::{Entity, EntityHandler};
use crate::export::blended_biome::BlendedBiome;
use crate::math::{Matrix, Vec3};
use crate::model::baked::BlockPos;
use crate::model::{display, Model};
use crate::nbt::{Compound, Tag};
use crate::session::Session;
use crate::world::hytale::names::{split_block_name, with_hytale_namespace};
use std::sync::Arc;

/// Handles every entity of a Hytale world. What an entity looks like depends on its components
/// and not on its name.
pub struct HytaleEntityHandler;

/// Degrees around each axis, in the direction that [`Matrix`] uses.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Rotation {
    pitch: f32,
    yaw: f32,
    roll: f32,
}

fn number(data: Option<&Compound>, name: &str) -> f32 {
    data.and_then(|d| d.get(name)).map_or(0.0, Tag::as_f32)
}

impl Rotation {
    /// Reads the `Rotation` of a component, which is in radians.
    fn read(component: Option<&Compound>) -> Self {
        let Some(data) = component.and_then(|c| c.compound("Rotation")) else { return Self::default() };
        let angle = |name| number(Some(data), name).to_degrees();
        Self { pitch: -angle("Pitch"), yaw: 180.0 - angle("Yaw"), roll: angle("Roll") }
    }

    /// Yaw is applied last. Models look the other way, hence the additional half turn.
    fn matrix(self) -> Matrix {
        Matrix::rotate_y(self.yaw - 180.0)
            * (Matrix::rotate_x(self.pitch) * (Matrix::rotate_z(self.roll) * Matrix::rotate_y(180.0)))
    }
}

fn scale(model: &mut Model, scale: f32) {
    model.scale_around(Vec3::new(scale, scale, scale), Vec3::ZERO);
}

/// The name and properties of a block or item after translating them.
fn translate(session: &Session, saved: &str) -> (String, Compound) {
    let (name, mut properties) = split_block_name(saved);
    let mapped = session.translations.hytale_blocks.translator(0).map(&name, &mut properties);
    (mapped.map_or(name, |m| m.to_string()), properties)
}

fn block_model(session: &Session, components: &Compound, position: [f32; 3], model: &mut Model) {
    let Some(saved) = components.compound("BlockEntity").and_then(|b| b.str("BlockTypeKey")) else { return };
    let (name, properties) = translate(session, saved);
    // As an item, so that it gets neither a random rotation nor the scale it has in the world.
    let baked = session.bake_item(&name, &properties, i32::MAX);
    let [x, y, z] = position.map(|v| v.floor() as i32);
    let pos = BlockPos::new(x, y, z, 0);
    let tint = baked.tint.as_ref().and_then(|t| t.layer(0)).and_then(|tint| {
        let mut biome = BlendedBiome::new();
        biome.add_biome(session.biomes.get(session.world_biome(x, y, z)), &[1.0; 8]);
        session.with_chunk(x >> 4, z >> 4, |chunk| {
            if let Some(tints) = chunk.and_then(|c| c.tints.as_ref()) {
                tints.add(&mut biome, (x & 15) as usize, y, (z & 15) as usize, 0);
            }
        });
        biome.normalise();
        tint.resolve(&biome).map(|c| c.colors[0])
    });
    let mut parts = Vec::new();
    baked.collect_models(session, pos, &mut parts);
    for part in &parts {
        model.add_model(part, tint.as_ref().map(std::slice::from_ref));
    }
    model.translate(-8.0, -8.0, -8.0);
    // Without a rotation of the head, the block is centred on the entity and has its final size.
    // Older versions saved entities at their feet and twice as large.
    match components.compound("HeadRotation") {
        Some(head) => {
            model.transform(&Rotation::read(Some(head)).matrix());
            model.translate(0.0, 8.0, 0.0);
            scale(model, 0.5);
        }
        None => model.transform(&Rotation::read(components.compound("Transform")).matrix()),
    }
}

fn entity_model(session: &Session, components: &Compound, model: &mut Model) {
    let Some(data) = components.compound("Model").and_then(|m| m.compound("Model")) else { return };
    let id = with_hytale_namespace(data.str("Id").unwrap_or_default());
    let Some(mut part) = HytalePack::find_entity_model(session, &id).and_then(|a| load_asset(session, &a)) else {
        return;
    };
    // Entities are centred on their position, unlike blocks.
    part.translate(-8.0, 0.0, -8.0);
    scale(&mut part, data.f32("Scale").unwrap_or(1.0));
    model.add_model(&part, None);
    model.transform(&Rotation::read(components.compound("Transform")).matrix());
    // There are 64 units per block in the models of entities, and 32 in those of blocks.
    scale(model, 0.5);
}

fn item_model(session: &Session, components: &Compound, model: &mut Model) {
    let Some(saved) = components.compound("Item").and_then(|i| i.compound("Item")?.str("Id")) else { return };
    let (name, properties) = translate(session, saved);
    let handler = session.item_handler(&name, &properties);
    let Some(part) = handler.and_then(|h| h.model(session, &name, &properties, display::NONE)) else { return };
    model.add_model(&part, None);
    model.translate(-8.0, 0.0, -8.0);
    model.transform(&Rotation::read(components.compound("Transform")).matrix());
    scale(model, 0.5);
}

impl EntityHandler for HytaleEntityHandler {
    fn model(&self, session: &Session, entity: &Entity) -> Option<Arc<Model>> {
        let components = entity.properties.compound("Components")?;
        let mut model = Model::new(&entity.id, true);
        if components.contains("BlockEntity") {
            let position = components.compound("Transform").and_then(|t| t.compound("Position"));
            block_model(session, components, ["X", "Y", "Z"].map(|axis| number(position, axis)), &mut model);
        } else if components.contains("Model") {
            entity_model(session, components, &mut model);
        } else if components.contains("Item") {
            item_model(session, components, &mut model);
        }
        scale(&mut model, components.compound("EntityScale").and_then(|s| s.f32("Scale")).unwrap_or(1.0));
        Some(Arc::new(model))
    }

    /// The position is already in `Pos`, and the model includes the rotation.
    fn setup(&self, _session: &Session, _entity: &mut Entity) {}
}
