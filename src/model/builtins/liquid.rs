//! Water and lava. Their shape depends on the blocks around them.

use crate::model::baked::{
    is_air, BakeContext, BakedBlockState, BakedModels, BlockFlags, BlockPos, DynamicModels, ModelRef,
};
use crate::model::{BlockStateHandler, DefaultTexture, Direction, FaceOptions, Model};
use crate::session::Session;
use crate::util::intern;
use crate::world::block::{Block, AIR};
use std::sync::{Arc, OnceLock};

/// How high the liquid is in a block that has nothing but air above it.
const SOURCE_HEIGHT: f32 = 14.166_666;
const FULL_HEIGHT: f32 = 16.0;
/// Keeps the sides from coinciding with those of other blocks.
const SIDE_DISTANCE: f32 = 0.01;
const TOP_LIMIT: f32 = 15.99;

/// What is in a block, as far as the liquid next to it is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    Air,
    Solid,
    /// 0 is a source, 1 to 7 get lower and everything above fills the whole block.
    Liquid(u8),
}

const FALLING: u8 = 8;

impl Level {
    fn code(self) -> u64 {
        match self {
            Self::Air => 0,
            Self::Solid => 1,
            Self::Liquid(level) => 2 + u64::from(level.min(FALLING)),
        }
    }

    /// Negative if there is no space for the liquid.
    fn height(self) -> f32 {
        match self {
            Self::Air => 0.0,
            Self::Solid => -1.0,
            Self::Liquid(0) => SOURCE_HEIGHT,
            Self::Liquid(level @ 1..FALLING) => 2.0 + (12.0 / 7.0) * f32::from(7 - level),
            Self::Liquid(_) => FULL_HEIGHT,
        }
    }
}

/// Everything that the shape depends on.
#[derive(Clone, Copy)]
struct Surroundings {
    /// The block itself is in the middle. The first index is along Z.
    levels: [[Level; 3]; 3],
    bottom_visible: bool,
    /// There is another block in the same place.
    submerges_block: bool,
}

impl Surroundings {
    fn key(&self) -> u64 {
        let levels = self.levels.iter().flatten().fold(0, |key, level| key << 4 | level.code());
        levels << 2 | u64::from(self.bottom_visible) << 1 | u64::from(self.submerges_block)
    }
}

const CACHE_SIZE: usize = 1 << 12;
const MAX_PROBES: usize = 16;

/// The models that have been needed so far. Reading it does not write to shared memory, as most
/// blocks of an ocean use the same few models on all threads. Models that do not fit into it are
/// created each time.
struct ModelCache(Box<[OnceLock<Box<(u64, Model)>>]>);

impl ModelCache {
    fn new() -> Self {
        Self((0..CACHE_SIZE).map(|_| OnceLock::new()).collect())
    }

    fn get(&self, key: u64, create: impl Fn() -> Model) -> ModelRef<'_> {
        let start = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as usize;
        for i in 0..MAX_PROBES {
            let entry = self.0[(start + i) % CACHE_SIZE].get_or_init(|| Box::new((key, create())));
            if entry.0 == key {
                return ModelRef::Cached(&entry.1);
            }
        }
        ModelRef::Owned(Arc::new(create()))
    }
}

struct Liquid {
    name: String,
    still: &'static str,
    flow: &'static str,
    cache: ModelCache,
}

pub(super) struct LiquidHandler(Arc<Liquid>);

impl LiquidHandler {
    pub fn new(name: &str) -> Self {
        let (namespace, path) = crate::util::split_namespace(name);
        let texture = |kind| intern::intern_str(&format!("{namespace}:block/{path}_{kind}"));
        let (still, flow) = (texture("still"), texture("flow"));
        Self(Arc::new(Liquid { name: name.to_owned(), still, flow, cache: ModelCache::new() }))
    }
}

impl BlockStateHandler for LiquidHandler {
    fn bake(&self, ctx: &BakeContext) -> BakedBlockState {
        let mut res = BakedBlockState::new(ctx, Vec::new(), None);
        res.models = BakedModels::Dynamic(self.0.clone());
        res.animation = None;
        let flags = ctx.state.flags;
        res.flags = BlockFlags {
            transparent_occlusion: true,
            liquid: true,
            double_sided: true,
            random_animation_xz_offset: flags.random_animation_xz_offset,
            random_animation_y_offset: flags.random_animation_y_offset,
            lod_priority: 2,
            separate_mesh: flags.separate_mesh,
            needs_connection_info: true,
            has_locators: flags.has_locators,
            ..BlockFlags::default()
        };
        res
    }

    fn default_texture(&self) -> DefaultTexture {
        self.0.default_texture()
    }

    fn needs_connection_info(&self) -> bool {
        true
    }
}

impl DynamicModels for Liquid {
    fn models<'a>(&'a self, session: &'a Session, pos: BlockPos, out: &mut Vec<ModelRef<'a>>) {
        let level = |dx, dz| level(session, pos.x + dx, pos.y, pos.z + dz);
        let row = |dz| [level(-1, dz), level(0, dz), level(1, dz)];
        let below = session.world_block(pos.x, pos.y - 1, pos.z, 0);
        let below = session.baked_plain(below, BlockPos::new(pos.x, pos.y - 1, pos.z, 0)).flags;
        let surroundings = Surroundings {
            levels: [row(-1), row(0), row(1)],
            bottom_visible: !below.liquid && (below.transparent_occlusion || below.leaves_occlusion),
            submerges_block: !session.blocks.get(session.world_block(pos.x, pos.y, pos.z, 0)).is_liquid,
        };
        out.push(self.cache.get(surroundings.key(), || self.model(&surroundings)));
    }

    fn default_texture(&self) -> DefaultTexture {
        DefaultTexture { texture: self.still, apply_tint: true }
    }
}

/// The liquid or, if there is none, the first block at a position.
fn block_or_liquid(session: &Session, x: i32, y: i32, z: i32) -> &Block {
    let ids = session.world_blocks(x, y, z);
    match ids.iter().map(|id| session.blocks.get(*id)).rev().find(|block| block.is_liquid) {
        Some(_) if session.is_cut_off(x, y, z) => session.blocks.get(AIR),
        Some(liquid) => liquid,
        None => session.blocks.get(ids.first().copied().unwrap_or(AIR)),
    }
}

fn level(session: &Session, x: i32, y: i32, z: i32) -> Level {
    let block = block_or_liquid(session, x, y, z);
    if is_air(&block.name) {
        return Level::Air;
    }
    if !block.is_liquid {
        return Level::Solid;
    }
    if block_or_liquid(session, x, y + 1, z).is_liquid {
        return Level::Liquid(FALLING);
    }
    let level = block.properties.i32("level").unwrap_or(0);
    Level::Liquid(level.clamp(0, i32::from(FALLING)) as u8)
}

/// The height at a corner of the block. `own` belongs to the block itself, the others to the
/// blocks that touch the corner. Sources pull the liquid up.
fn corner_height(own: f32, others: [f32; 3]) -> f32 {
    let heights = [own, others[0], others[1], others[2]];
    if heights.iter().any(|h| *h >= FULL_HEIGHT) {
        return FULL_HEIGHT;
    }
    let has_source = heights.contains(&SOURCE_HEIGHT);
    let (mut sum, mut total) = (0.0, 0.0);
    for (i, height) in heights.into_iter().enumerate() {
        let weight = match height {
            SOURCE_HEIGHT if i == 0 => 11.0,
            SOURCE_HEIGHT => 12.0,
            0.0 => 1.0,
            h if h > 0.0 && !has_source => 1.0,
            _ => continue,
        };
        sum += height * weight;
        total += weight;
    }
    if total == 0.0 { 0.0 } else { sum / total }
}

/// The angle of the texture, in steps of 22.5 degrees. `None` if the liquid does not flow.
fn flow_angle(heights: &[[f32; 3]; 3]) -> Option<f32> {
    let own = heights[1][1];
    let slope = |before: f32, after: f32| {
        let before = if before < 0.0 { 0.0 } else { own - before };
        let after = if after < 0.0 { 0.0 } else { after - own };
        before + after
    };
    let x = slope(heights[1][0], heights[1][2]);
    let z = slope(heights[0][1], heights[2][1]);
    (x != 0.0 || z != 0.0).then(|| (f64::from(x).atan2(f64::from(-z)).to_degrees() as f32 / 22.5 + 0.5).floor() * 22.5)
}

impl Liquid {
    fn model(&self, surroundings: &Surroundings) -> Model {
        let mut model = Model::new(&self.name, true);
        model.add_texture("#still", self.still);
        model.add_texture("#flow", self.flow);
        let h = surroundings.levels.map(|row| row.map(Level::height));
        // The corners are named after their position along X and Z.
        let corner = |x: usize, z: usize| corner_height(h[1][1], [h[z][x], h[z][1], h[1][x]]);
        let (c00, c01, c10, c11) = (corner(0, 0), corner(0, 2), corner(2, 0), corner(2, 2));
        let bounds = [0.0, 0.0, 0.0, 16.0, c00.min(c01).min(c10).min(c11), 16.0];
        let options =
            |uv, uv_rotation, tint_index| FaceOptions { uv: Some(uv), uv_rotation, tint_index, ..Default::default() };
        const FLOW_UV: [f32; 4] = [4.0, 4.0, 12.0, 12.0];

        if h[1][1] < FULL_HEIGHT {
            let (texture, options) = match flow_angle(&h) {
                Some(angle) => ("#flow", options(FLOW_UV, angle, 0)),
                None => ("#still", options([0.0, 0.0, 16.0, 16.0], 0.0, 0)),
            };
            if let Some(index) = model.add_box_face(bounds, Direction::Up, texture, options) {
                for (point, height) in model.faces[index].points.iter_mut().zip([c01, c11, c10, c00]) {
                    point[1] = height.min(TOP_LIMIT);
                }
            }
        }
        if surroundings.bottom_visible {
            model.add_box_face(bounds, Direction::Down, "#still", options(FLOW_UV, 0.0, 0));
        }
        // Next to a block in the same place the sides go inwards, so that they do not show
        // outside of it.
        let distance = if surroundings.submerges_block { -SIDE_DISTANCE } else { SIDE_DISTANCE };
        for (direction, neighbour, heights) in [
            (Direction::North, h[0][1], [c00, c10]),
            (Direction::South, h[2][1], [c11, c01]),
            (Direction::West, h[1][0], [c01, c00]),
            (Direction::East, h[1][2], [c10, c11]),
        ] {
            if neighbour > 0.0 {
                continue;
            }
            let options = options(FLOW_UV, 0.0, 0);
            let Some(index) = model.add_box_face(bounds, direction, "#flow", options) else { continue };
            let face = &mut model.faces[index];
            for (corner, height) in (2..).zip(heights) {
                face.points[corner][1] = height;
                face.uvs[corner][1] = height * 0.5 + 4.0;
            }
            face.translate(direction.vec() * distance);
        }
        model
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(levels: [[Level; 3]; 3]) -> Model {
        let surroundings = Surroundings { levels, bottom_visible: false, submerges_block: false };
        let handler = LiquidHandler::new("minecraft:water");
        handler.0.model(&surroundings)
    }

    #[test]
    fn oceans_are_flat() {
        let model = model([[Level::Liquid(0); 3]; 3]);
        assert_eq!(model.faces.len(), 1);
        assert_eq!(model.texture(model.faces[0].texture), "minecraft:block/water_still");
        assert!(model.faces[0].points.iter().all(|p| (p[1] - SOURCE_HEIGHT).abs() < 0.001));
    }

    #[test]
    fn flows_down() {
        let mut levels = [[Level::Solid; 3]; 3];
        levels[1] = [Level::Liquid(0), Level::Liquid(1), Level::Liquid(2)];
        let model = model(levels);
        // The top and the sides towards the solid blocks.
        assert_eq!(model.faces.len(), 3);
        assert_eq!(model.texture(model.faces[0].texture), "minecraft:block/water_flow");
        let [west, east] = [0, 1].map(|i| model.faces[0].points[i][1]);
        assert!(west > east);
    }

    #[test]
    fn full_blocks_have_no_top() {
        assert!(model([[Level::Liquid(FALLING); 3]; 3]).faces.is_empty());
    }

    #[test]
    fn remembers_models() {
        let cache = ModelCache::new();
        let create = || Model::new("a", false);
        let (first, second) = (cache.get(5, create).id, cache.get(6, create).id);
        assert_ne!(first, second);
        assert_eq!(cache.get(5, || unreachable!()).id, first);
    }
}
