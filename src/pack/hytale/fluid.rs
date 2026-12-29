//! Water, lava and other fluids.

use super::block::CubeTextures;
use crate::math::Vec3;
use crate::model::baked::{BakeContext, BakedBlockState, BakedModels, BlockPos, DynamicModels, ModelRef};
use crate::model::{BlockStateHandler, DefaultTexture, Direction, FaceOptions, Model, ShadingMode};
use crate::session::Session;
use crate::util::json::{ObjectExt, Value};
use crate::util::{intern, noise};
use crate::world::block::AIR;
use std::sync::Arc;

/// The sides with a wall, in the order of the faces.
const WALLS: [Direction; 4] = [Direction::North, Direction::South, Direction::East, Direction::West];
/// Keeps the walls apart from the sides of other blocks.
const WALL_DISTANCE: f32 = 0.01;
/// The highest level that is saved, which leaves a little space at the top of the block.
const FULL: i32 = 8;

#[derive(Debug)]
pub struct Fluid {
    textures: Vec<CubeTextures>,
    shading: ShadingMode,
}

impl Fluid {
    pub fn parse(value: &Value) -> Self {
        let shading = match value.get_text("CubeShadingMode") {
            Some(mode) => ShadingMode::from_name(&mode.to_lowercase()),
            // Lava and the like.
            None if value.field("Light").is_some_and(|l| !l.is_null()) => ShadingMode::Fullbright,
            None => ShadingMode::Standard,
        };
        Self { textures: value.field("Textures").map(CubeTextures::parse_list).unwrap_or_default(), shading }
    }

    fn texture(&self, pos: BlockPos) -> &str {
        let total: f32 = self.textures.iter().map(|t| t.weight).sum();
        let mut index = noise::get(pos.x, pos.y, pos.z) * total;
        let picked = self.textures.iter().find(|t| {
            index -= t.weight;
            index <= 0.0
        });
        picked.or(self.textures.first()).and_then(|t| t.up()).map_or("", |t| t)
    }
}

pub struct FluidStateHandler(pub Arc<Fluid>);

impl BlockStateHandler for FluidStateHandler {
    fn bake(&self, ctx: &BakeContext) -> BakedBlockState {
        let mut res = BakedBlockState::new(ctx, Vec::new(), None);
        res.models = BakedModels::Dynamic(self.0.clone());
        res.animation = None;
        res.flags.transparent_occlusion = true;
        res.flags.liquid = true;
        res.flags.double_sided = true;
        res.flags.lod_priority = 2;
        res.flags.needs_connection_info = true;
        res
    }

    fn default_texture(&self) -> DefaultTexture {
        self.0.default_texture()
    }

    fn needs_connection_info(&self) -> bool {
        true
    }
}

/// How high the fluid is at a position, or -1 if there is something that is not a fluid.
fn height(session: &Session, x: i32, y: i32, z: i32) -> f32 {
    let id = session.world_block(x, y, z, 1);
    if id == AIR {
        return 0.0;
    }
    let block = session.blocks.get(id);
    if !block.is_liquid {
        return -1.0;
    }
    if session.blocks.get(session.world_block(x, y + 1, z, 1)).is_liquid {
        return 16.0;
    }
    let level = if block.name.contains("_Source") { FULL } else { block.properties.i32("level").unwrap_or(FULL) };
    match level {
        ..=-2 => -1.0,
        -1 | 0 => 0.0,
        1..=FULL => (level * 2 - 1) as f32,
        _ => 16.0,
    }
}

/// Whether the bottom of the fluid can be seen through the block below.
fn bottom_is_visible(session: &Session, pos: BlockPos) -> bool {
    let y = pos.y - 1;
    if session.blocks.get(session.world_block(pos.x, y, pos.z, 1)).is_liquid {
        return false;
    }
    let below = session.world_block(pos.x, y, pos.z, 0);
    let baked = session.baked(below, BlockPos::new(pos.x, y, pos.z, 0));
    baked.air || baked.flags.transparent_occlusion || baked.flags.leaves_occlusion
}

impl DynamicModels for Fluid {
    fn models<'a>(&'a self, session: &'a Session, pos: BlockPos, out: &mut Vec<ModelRef<'a>>) {
        let BlockPos { x, y, z, .. } = pos;
        let top = height(session, x, y, z);
        let walls = WALLS.map(|dir| {
            let [dx, _, dz] = dir.offset();
            (dir, height(session, x + dx, y, z + dz))
        });
        let bottom = bottom_is_visible(session, pos);
        if top >= 16.0 && !bottom && walls.iter().all(|(_, h)| *h >= top) {
            return;
        }

        let mut model = Model::new("", true);
        model.add_texture("#still", self.texture(pos));
        let bounds = [0.0, 0.0, 0.0, 16.0, top, 16.0];
        let options =
            FaceOptions { uv: Some([0.0, 0.0, 16.0, 16.0]), tint_index: 0, shading: self.shading, ..Default::default() };
        if top < 16.0 {
            model.add_box_face(bounds, Direction::Up, "#still", options);
        }
        if bottom {
            model.add_box_face(bounds, Direction::Down, "#still", options);
        }
        // Around a block in the fluid, the walls go inwards so that they do not show outside of it.
        let submerged = session.world_block(x, y, z, 0) != AIR;
        let distance = if submerged { -WALL_DISTANCE } else { WALL_DISTANCE };
        for (dir, neighbour) in walls.into_iter().filter(|(_, h)| *h < top) {
            let Some(index) = model.add_box_face(bounds, dir, "#still", options) else { continue };
            let face = &mut model.faces[index];
            let low = neighbour.max(0.0);
            for (corner, height) in [low, low, top, top].into_iter().enumerate() {
                face.uvs[corner][1] = height;
            }
            face.points[0][1] = low;
            face.points[1][1] = low;
            face.translate(Vec3::from_array(dir.offset().map(|v| v as f32 * distance)));
        }
        if !model.faces.is_empty() {
            out.push(ModelRef::Owned(Arc::new(model)));
        }
    }

    fn default_texture(&self) -> DefaultTexture {
        let up = self.textures.first().and_then(|t| t.up());
        DefaultTexture { texture: up.map_or("", |t| intern::intern_str(t)), apply_tint: up.is_some() }
    }
}
