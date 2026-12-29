use super::{Direction, Model};
use crate::lighting::{BlockLightData, BlockLightValues};
use crate::modifier::AnimationModifiers;
use crate::nbt::Compound;
use crate::pack::tints::{Tint, TintLayers};
use crate::session::Session;
use crate::translation::BlockConnections;
use crate::util::noise;
use std::any::Any;
use std::ops::Deref;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DefaultTexture {
    pub texture: &'static str,
    pub apply_tint: bool,
}

/// The position of a block, including its layer (layer 1 holds the water of waterlogged blocks).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct BlockPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub layer: usize,
}

impl BlockPos {
    pub const fn new(x: i32, y: i32, z: i32, layer: usize) -> Self {
        Self { x, y, z, layer }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RandomOffsetMethod {
    #[default]
    Random,
    Noise,
}

/// Describes how a block animates. The geometry of a frame comes from baking the block again with
/// an [`AnimationFrame`].
#[derive(Clone)]
pub struct AnimationHandler {
    /// Seconds.
    pub duration: f32,
    pub position_dependent: bool,
    pub ignore_biome: bool,
    pub random_offset_xz: bool,
    pub random_offset_y: bool,
    pub random_offset_method: RandomOffsetMethod,
    pub random_offset_noise_scale: f32,
    pub animates: super::Animates,
    /// Data for the code that created the handler, for example a Bedrock animation.
    pub source: Option<Arc<dyn Any + Send + Sync>>,
}

impl Default for AnimationHandler {
    fn default() -> Self {
        Self {
            duration: 1.0,
            position_dependent: false,
            ignore_biome: false,
            random_offset_xz: false,
            random_offset_y: false,
            random_offset_method: RandomOffsetMethod::Random,
            random_offset_noise_scale: 16.0,
            animates: super::Animates::default(),
            source: None,
        }
    }
}

impl AnimationHandler {
    /// The shortest duration in which both animations loop seamlessly.
    pub fn combine_durations(a: f32, b: f32) -> f32 {
        if (a - b).abs() < 0.01 {
            return a;
        }
        let (min, max) = (a.min(b), a.max(b));
        let remainder = (max / min).fract();
        if !(0.001..=0.999).contains(&remainder) { max } else { a * b }
    }
}

#[derive(Clone, Copy)]
pub struct AnimationFrame<'a> {
    pub handler: &'a AnimationHandler,
    /// Seconds.
    pub time: f32,
}

/// Everything a handler can use to build the geometry of a block.
pub struct BakeContext<'a> {
    pub session: &'a Session,
    pub state: &'a BlockState,
    pub properties: &'a Compound,
    pub pos: BlockPos,
    pub as_item: bool,
    pub animation: Option<AnimationFrame<'a>>,
}

impl BakeContext<'_> {
    /// Applies `animate` modifiers, which change the models of the current frame in place.
    pub fn apply_extra_animation(&self, models: &mut [Vec<Arc<Model>>]) {
        if let (Some(frame), Some(extra)) = (self.animation, &self.state.extra_animation) {
            for model in models.iter_mut().flatten() {
                extra.apply(self, Arc::make_mut(model), frame.time);
            }
        }
    }
}

/// Turns the properties of a block into geometry. Implemented by each resource pack format and
/// by the built-in blocks.
pub trait BlockStateHandler: Send + Sync {
    /// Set [`BakedBlockState::location_dependent`] when the result used the position or the
    /// neighbours of the block. All other results are cached.
    fn bake(&self, ctx: &BakeContext) -> BakedBlockState;

    fn default_texture(&self) -> DefaultTexture;

    /// Whether the geometry can depend on neighbouring blocks.
    fn needs_connection_info(&self) -> bool {
        false
    }
}

/// Models that can only be chosen when the neighbours are known, such as liquids.
pub trait DynamicModels: Send + Sync {
    fn models<'a>(&'a self, session: &'a Session, pos: BlockPos, out: &mut Vec<ModelRef<'a>>);
    fn default_texture(&self) -> DefaultTexture;
}

/// A model that is usually borrowed from a cache. Borrowing avoids updating a reference count
/// that all export threads would fight over.
#[derive(Clone)]
pub enum ModelRef<'a> {
    Cached(&'a Model),
    Owned(Arc<Model>),
}

impl Deref for ModelRef<'_> {
    type Target = Model;
    fn deref(&self) -> &Model {
        match self {
            Self::Cached(m) => m,
            Self::Owned(m) => m,
        }
    }
}

/// See [`ModelRef`].
#[derive(Clone)]
pub enum BakedRef<'a> {
    Cached(&'a BakedBlockState),
    Owned(Arc<BakedBlockState>),
}

impl Deref for BakedRef<'_> {
    type Target = BakedBlockState;
    fn deref(&self) -> &BakedBlockState {
        match self {
            Self::Cached(b) => b,
            Self::Owned(b) => b,
        }
    }
}

/// The settings that apply to every state of a block.
#[derive(Clone, Copy, Debug, Default)]
pub struct BlockFlags {
    pub transparent_occlusion: bool,
    pub leaves_occlusion: bool,
    pub detailed_occlusion: bool,
    pub individual_blocks: bool,
    pub liquid: bool,
    pub cave_block: bool,
    pub random_offset: bool,
    pub random_y_offset: bool,
    pub double_sided: bool,
    pub random_animation_xz_offset: bool,
    pub random_animation_y_offset: bool,
    pub lod_no_uv_scale: bool,
    pub lod_no_scale: bool,
    pub lod_priority: i32,
    pub separate_mesh: bool,
    pub needs_connection_info: bool,
    pub has_locators: bool,
}

/// A block name together with everything the configuration and packs say about it.
pub struct BlockState {
    pub name: Arc<str>,
    pub data_version: i32,
    pub flags: BlockFlags,
    pub tint: Option<Arc<Tint>>,
    pub light: Option<Arc<BlockLightData>>,
    pub extra_animation: Option<Arc<AnimationModifiers>>,
    pub connections: Option<Arc<BlockConnections>>,
    pub handler: Option<Arc<dyn BlockStateHandler>>,
}

impl BlockState {
    pub fn new(session: &Session, name: &str, data_version: i32, handler: Option<Arc<dyn BlockStateHandler>>) -> Self {
        let config = &session.config;
        let connections = session.block_connections(name, data_version);
        let flags = BlockFlags {
            transparent_occlusion: config.transparent_occlusion.contains(name),
            leaves_occlusion: config.leaves_occlusion.contains(name),
            detailed_occlusion: config.detailed_occlusion.contains(name),
            individual_blocks: config.individual_blocks.contains(name),
            liquid: config.liquid.contains(name),
            cave_block: config.cave_blocks.contains(name),
            random_offset: config.random_offset.contains(name),
            random_y_offset: config.random_y_offset.contains(name),
            double_sided: config.double_sided.contains(name) || config.force_double_sided_on_everything,
            random_animation_xz_offset: config.random_animation_xz_offset.contains(name),
            random_animation_y_offset: config.random_animation_y_offset.contains(name),
            lod_no_uv_scale: config.lod_no_uv_scale.contains(name),
            lod_no_scale: config.lod_no_scale.contains(name),
            lod_priority: config.lod_priority.get(name).copied().unwrap_or(1),
            separate_mesh: config.separate_mesh_for_blocks.contains(name),
            needs_connection_info: connections.is_some() || handler.as_ref().is_some_and(|h| h.needs_connection_info()),
            has_locators: session.locators.has_locators(name),
        };
        Self {
            name: name.into(),
            data_version,
            flags,
            tint: session.tints.get(name),
            light: session.lighting.block(name),
            extra_animation: session.modifiers.animation_for_block(name),
            connections,
            handler,
        }
    }

    pub fn light_values(&self, properties: &Compound) -> Option<BlockLightValues> {
        self.light.as_ref().map(|l| l.get(properties))
    }

    pub fn default_texture(&self) -> DefaultTexture {
        self.handler.as_ref().map(|h| h.default_texture()).unwrap_or_default()
    }
}

pub enum BakedModels {
    /// One model of each group is picked by weight, depending on the position.
    Static(Vec<Vec<Arc<Model>>>),
    Dynamic(Arc<dyn DynamicModels>),
}

/// The final look of a block with specific properties.
pub struct BakedBlockState {
    pub name: Arc<str>,
    pub models: BakedModels,
    pub flags: BlockFlags,
    /// Sides that are covered no matter which model variant is picked, 4 bits each.
    pub occludes: u32,
    pub air: bool,
    pub tint: Option<TintLayers>,
    pub light: BlockLightValues,
    pub animation: Option<Arc<AnimationHandler>>,
    /// The result is only valid for the position it was baked for.
    pub location_dependent: bool,
}

pub fn is_air(name: &str) -> bool {
    matches!(name, "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")
}

impl BakedBlockState {
    /// Combines `models` with the settings of the block. `animation` is what the models
    /// themselves define; `animate` modifiers are the fallback.
    pub fn new(ctx: &BakeContext, models: Vec<Vec<Arc<Model>>>, animation: Option<Arc<AnimationHandler>>) -> Self {
        let state = ctx.state;
        let animation = animation.or_else(|| state.extra_animation.as_ref().map(|a| a.handler.clone()));
        Self {
            name: state.name.clone(),
            occludes: occludes(&models),
            models: BakedModels::Static(models),
            flags: state.flags,
            air: is_air(&state.name),
            tint: state.tint.as_ref().map(|t| t.layers(Some(ctx.properties)).clone()),
            light: state.light_values(ctx.properties).unwrap_or_default(),
            animation,
            location_dependent: false,
        }
    }

    pub fn empty(name: Arc<str>) -> Self {
        Self {
            air: is_air(&name),
            name,
            models: BakedModels::Static(Vec::new()),
            flags: BlockFlags::default(),
            occludes: 0,
            tint: None,
            light: BlockLightValues::default(),
            animation: None,
            location_dependent: false,
        }
    }

    /// Appends the models to use at `pos`.
    pub fn collect_models<'a>(&'a self, session: &'a Session, pos: BlockPos, out: &mut Vec<ModelRef<'a>>) {
        let groups = match &self.models {
            BakedModels::Static(groups) => groups,
            BakedModels::Dynamic(models) => return models.models(session, pos, out),
        };
        for (i, group) in groups.iter().enumerate() {
            if let [only] = &group[..] {
                out.push(ModelRef::Cached(only));
                continue;
            }
            let i = i as i32;
            let total: f32 = group.iter().map(|m| m.weight).sum();
            let mut index = noise::get(pos.x, pos.y.wrapping_add(i), pos.z.wrapping_add(i)) * total;
            for model in group {
                index -= model.weight;
                if index <= 0.0 {
                    out.push(ModelRef::Cached(model));
                    break;
                }
            }
        }
    }

    pub fn default_texture(&self) -> DefaultTexture {
        match &self.models {
            BakedModels::Static(groups) => groups.iter().find_map(|g| g.first()).map(|m| m.default_texture()).unwrap_or_default(),
            BakedModels::Dynamic(models) => models.default_texture(),
        }
    }

    /// Whether the block fully hides whatever is behind it.
    #[inline]
    pub fn is_solid(&self) -> bool {
        self.occludes & 0xFF_FFFF == 0xFF_FFFF && !self.flags.transparent_occlusion && !self.flags.leaves_occlusion
    }

    /// How much light is lost when passing through the block along the axis of `dir`.
    pub fn light_attenuation(&self, dir: Direction) -> i8 {
        let configured = match dir {
            Direction::West | Direction::East => self.light.attenuation_x,
            Direction::Down | Direction::Up => self.light.attenuation_y,
            Direction::North | Direction::South => self.light.attenuation_z,
        };
        if configured >= 0 {
            return configured;
        }
        let covered = |d: Direction| (self.occludes >> (d.id() * 4)) & 0xF == 0xF;
        let see_through = self.flags.transparent_occlusion || self.flags.leaves_occlusion;
        if (covered(dir) || covered(dir.opposite())) && !see_through { 127 } else { 1 }
    }
}

fn occludes(groups: &[Vec<Arc<Model>>]) -> u32 {
    groups
        .iter()
        .filter(|group| !group.is_empty())
        .fold(0, |acc, group| acc | group.iter().fold(u32::MAX, |acc, m| acc & m.occludes))
}
