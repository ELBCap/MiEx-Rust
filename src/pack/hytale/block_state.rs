//! Turns block definitions into models.

use super::animation::HytaleAnimation;
use super::block::{BlockDefinition, RandomRotation, Variant};
use super::model::{apply_texture, SIDE_TEXTURES};
use super::HytalePack;
use crate::color::Color;
use crate::math::{Matrix, Vec3};
use crate::model::baked::{AnimationFrame, AnimationHandler, BakeContext, BakedBlockState, BlockPos};
use crate::model::{BlockStateHandler, DefaultTexture, Direction, FaceOptions, Model};
use crate::nbt::{Compound, Tag};
use crate::session::Session;
use crate::util::{intern, noise};
use std::sync::{Arc, OnceLock};

const CENTER: Vec3 = Vec3::new(8.0, 8.0, 8.0);
/// The order of the sides of a cube.
const CUBE_SIDES: [Direction; 6] =
    [Direction::North, Direction::South, Direction::West, Direction::East, Direction::Up, Direction::Down];
/// The mask gets a tint index of its own, which uses the default tint of the block.
const SIDE_MASK_TINT: i32 = 100;

/// The models of a variant with their textures, before they are rotated.
struct Models {
    cubes: Vec<Arc<Model>>,
    customs: Vec<Arc<Model>>,
}

struct VariantState {
    name: String,
    variant: Arc<Variant>,
    animation: Option<Arc<HytaleAnimation>>,
    /// Of the animation if it loops.
    handler: Option<Arc<AnimationHandler>>,
    /// What is used in the world when nothing is animated.
    models: OnceLock<Models>,
}

pub struct HytaleBlockStateHandler {
    pub definition: Arc<BlockDefinition>,
    variants: Vec<VariantState>,
}

impl HytaleBlockStateHandler {
    pub fn new(session: &Session, definition: Arc<BlockDefinition>) -> Self {
        let variants = definition.variants.iter().map(|(name, variant)| {
            let animation = variant.model_animation.as_ref().and_then(|a| HytalePack::find_animation(session, a));
            let looping = animation.clone().filter(|a| variant.looping && a.duration > 0.0);
            VariantState {
                name: name.clone(),
                variant: variant.clone(),
                handler: looping.map(|a| Arc::new(a.handler())),
                animation,
                models: OnceLock::new(),
            }
        });
        Self { variants: variants.collect(), definition }
    }
}

impl VariantState {
    fn build(&self, session: &Session, frame: Option<AnimationFrame>, as_item: bool) -> Models {
        let variant = &*self.variant;
        let cubes = if variant.is_cube { &variant.cube_textures[..] } else { &[] };
        let cubes = cubes.iter().map(|textures| Arc::new(cube_model(variant, &textures.sides, textures.weight)));
        let mut customs = Vec::new();
        if let Some(name) = variant.model.as_deref().filter(|_| variant.is_model && !variant.model_textures.is_empty()) {
            let base = self.pose(session, name, frame);
            customs.extend(variant.model_textures.iter().map(|texture| {
                let mut model = (*base).clone();
                model.weight = texture.weight;
                apply_texture(session, &mut model, &texture.texture);
                tint_faces(variant, &mut model);
                if variant.model_scale != 1.0 && !as_item {
                    let scale = variant.model_scale;
                    model.scale_around(Vec3::new(scale, scale, scale), Vec3::new(8.0, 0.0, 8.0));
                }
                Arc::new(model)
            }));
        }
        Models { cubes: cubes.collect(), customs }
    }

    /// The custom model at the right moment of its animation.
    fn pose(&self, session: &Session, name: &str, frame: Option<AnimationFrame>) -> Arc<Model> {
        let end;
        let frame = match (&self.animation, &self.handler) {
            (Some(_), Some(_)) => frame,
            (Some(animation), None) if !self.variant.looping => {
                end = animation.clone().handler();
                Some(AnimationFrame { handler: &end, time: animation.duration })
            }
            _ => None,
        };
        let handler = frame.and_then(|frame| Some((frame, session.model_handler(name)?)));
        let Some((frame, handler)) = handler else { return session.models.get(session, name, false) };
        let mut model = Model::new(name, false);
        handler.geometry(session, &mut model, Some(frame));
        model.animates = frame.handler.animates;
        Arc::new(model)
    }
}

fn cube_model(variant: &Variant, textures: &[Option<Arc<str>>; 6], weight: f32) -> Model {
    let mut model = Model::new("", false);
    model.weight = weight;
    let mut add = |bounds, dir: Direction, texture: &str, tint_index| {
        let options =
            FaceOptions { uv: Some([0.0, 0.0, 16.0, 16.0]), tint_index, shading: variant.cube_shading, ..Default::default() };
        let tint = variant.tints[dir.id()].filter(|_| variant.biome_tints[dir.id()] < 0);
        if let Some((face, tint)) = model.add_box_face(bounds, dir, texture, options).zip(tint) {
            model.faces[face].set_color(Color::from_rgb(tint));
        }
    };
    for dir in CUBE_SIDES.into_iter().filter(|d| textures[d.id()].is_some()) {
        add([0.0, 0.0, 0.0, 16.0, 16.0, 16.0], dir, SIDE_TEXTURES[dir.id()], variant.biome_tints[dir.id()]);
    }
    if variant.side_mask.is_some() {
        for dir in &CUBE_SIDES[..4] {
            add([-0.01, 0.0, -0.01, 16.01, 16.0, 16.01], *dir, "#sideMask", SIDE_MASK_TINT);
        }
    }
    for (variable, texture) in SIDE_TEXTURES.iter().zip(textures) {
        if let Some(texture) = texture {
            model.add_texture(variable, texture);
        }
    }
    if let Some(mask) = &variant.side_mask {
        model.add_texture("#sideMask", mask);
    }
    model
}

/// Tints the faces of a custom model by the side that they had in the file.
fn tint_faces(variant: &Variant, model: &mut Model) {
    let colors = variant.tints.map(|t| t.map(Color::from_rgb));
    for face in &mut model.faces {
        let Some(side) = SIDE_TEXTURES.iter().position(|t| *t == face.texture.name()) else { continue };
        face.tint_index = variant.biome_tints[side];
        if let Some(color) = colors[side].filter(|_| face.tint_index < 0) {
            face.set_color(color);
        }
    }
}

/// The rotation that is saved with a block: two bits each for quarter turns around Y, X and Z.
fn saved_rotation(properties: &Compound) -> Option<Matrix> {
    let rotation = properties.get("rotation").map_or(0, Tag::as_i32);
    let angle = |shift: i32| (rotation >> shift & 3) as f32 * -90.0;
    (rotation != 0).then(|| Matrix::rotate_around(Vec3::new(angle(2), angle(0), angle(4)), CENTER))
}

/// The rotations that a custom model can have, one of which is picked for each block.
fn random_rotations(rotation: RandomRotation, pos: BlockPos, as_item: bool) -> Vec<Option<Matrix>> {
    let turn = |angle: f32| (!as_item).then(|| Matrix::rotate_around(Vec3::new(0.0, angle, 0.0), CENTER));
    match rotation {
        RandomRotation::None => vec![None],
        RandomRotation::Yaw => (0..36).map(|i| turn(i as f32 * 10.0)).collect(),
        RandomRotation::QuarterTurns => (0..4).map(|i| turn(i as f32 * 90.0)).collect(),
        RandomRotation::All if as_item => vec![None],
        RandomRotation::All => {
            let BlockPos { x, y, z, .. } = pos;
            let angle = |dx, dy, dz| noise::get(x.wrapping_add(dx), y.wrapping_add(dy), z.wrapping_add(dz)) * 360.0;
            vec![Some(Matrix::rotate_around(Vec3::new(angle(1, 0, 0), angle(2, 2, 0), angle(3, 0, 3)), CENTER))]
        }
    }
}

fn place(model: &Arc<Model>, matrix: Option<Matrix>, cube_with_model: bool) -> Arc<Model> {
    let mut model = (**model).clone();
    if let Some(matrix) = matrix {
        model.transform(&matrix);
    }
    model.calculate_occlusions();
    if cube_with_model {
        model.allow_occlusion_if_fully_occluded();
    }
    Arc::new(model)
}

impl BlockStateHandler for HytaleBlockStateHandler {
    fn bake(&self, ctx: &BakeContext) -> BakedBlockState {
        let name = ctx.properties.text("Definitions").unwrap_or_default();
        let find = |name: &str| self.variants.iter().find(|v| v.name == name);
        let Some(state) = find(&name).or_else(|| find("")) else {
            return BakedBlockState::new(ctx, Vec::new(), None);
        };
        let variant = &*state.variant;
        let built;
        let models = if ctx.animation.is_none() && !ctx.as_item {
            state.models.get_or_init(|| state.build(ctx.session, None, false))
        } else {
            built = state.build(ctx.session, ctx.animation, ctx.as_item);
            &built
        };

        let rotation = saved_rotation(ctx.properties);
        let turns = random_rotations(variant.random_rotation, ctx.pos, ctx.as_item);
        let combine = |turn: Option<Matrix>| match (rotation, turn) {
            (Some(rotation), Some(turn)) => Some(rotation * turn),
            (rotation, turn) => rotation.or(turn),
        };
        let cubes: Vec<_> = models.cubes.iter().map(|m| place(m, rotation, false)).collect();
        let place_custom = |turn: &Option<Matrix>| {
            let matrix = combine(*turn);
            models.customs.iter().map(move |m| place(m, matrix, variant.is_cube))
        };
        let customs: Vec<_> = turns.iter().flat_map(place_custom).collect();

        // Both groups go through all combinations of cube, model and rotation, so that they have
        // the same number of models to pick from.
        let combinations = cubes.len().max(1) * models.customs.len().max(1) * turns.len();
        let mut groups = Vec::new();
        if !cubes.is_empty() {
            groups.push((0..combinations).map(|i| cubes[i % cubes.len()].clone()).collect());
        }
        if !customs.is_empty() {
            groups.push((0..combinations).map(|i| customs[i / cubes.len().max(1)].clone()).collect());
        }
        ctx.apply_extra_animation(&mut groups);
        let mut res = BakedBlockState::new(ctx, groups, state.handler.clone());
        res.location_dependent = variant.random_rotation == RandomRotation::All && !customs.is_empty() && !ctx.as_item;
        res
    }

    fn default_texture(&self) -> DefaultTexture {
        let Some(variant) = self.definition.variant("") else { return DefaultTexture::default() };
        let cube = variant.cube_textures.first().and_then(|t| t.up()).map(|t| &**t);
        let texture = cube.or_else(|| variant.model_textures.first().map(|t| &*t.texture)).unwrap_or_default();
        DefaultTexture {
            texture: intern::intern_str(texture),
            apply_tint: variant.biome_tints[Direction::Up.id()] >= 0,
        }
    }

    fn needs_connection_info(&self) -> bool {
        self.definition.any(|v| v.random_rotation == RandomRotation::All)
    }
}
