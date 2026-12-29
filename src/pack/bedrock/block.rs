//! Custom blocks of Bedrock behaviour packs.

use super::super::PackData;
use super::geometry::FULL_BLOCK;
use super::tables::{set, texture_name, variable};
use crate::entity::animation::{Animation, AnimationSet, Controller, ControllerState};
use crate::entity::{Animator, Entity};
use crate::math::{Matrix, Vec3};
use crate::model::baked::BakeContext;
use crate::model::{Animates, AnimationHandler, BakedBlockState, BlockStateHandler, DefaultTexture, Model, ModelFace};
use crate::molang::{Context, Script, Variables};
use crate::nbt::Compound;
use crate::session::Session;
use crate::util::intern;
use crate::util::java::JavaRandom;
use crate::util::json::{JsonExt, ObjectExt, Value};
use rustc_hash::FxHashSet;
use std::sync::Arc;

/// Blocks with many textures that each have variants would otherwise need countless models.
const MAX_COMBINATIONS: usize = 256;

/// Words in scripts whose result differs between blocks with the same properties.
const POSITION_QUERIES: [&str; 8] =
    ["neighbor", "relative", "position", "random", "die_roll", "biome", "height", "above_top_solid"];

#[derive(Clone, Copy, Debug, PartialEq)]
struct Transformation {
    translation: Vec3,
    rotation: Vec3,
    rotation_pivot: Vec3,
    scale: Vec3,
    scale_pivot: Vec3,
}

impl Transformation {
    fn parse(value: &Value) -> Self {
        let vector = |key: &str| match value.get_array(key).map(|a| &a[..]) {
            Some([x, y, z, ..]) => Some(Vec3::from_array([x, y, z].map(|v| v.f32().unwrap_or(0.0)))),
            Some([all, ..]) => all.f32().map(|v| Vec3::new(v, v, v)),
            _ => None,
        };
        // In the files the origin is the centre of the block.
        let pivot = |key: &str| vector(key).unwrap_or(Vec3::ZERO) * 16.0 + Vec3::new(8.0, 8.0, 8.0);
        let rotation = vector("rotation").unwrap_or(Vec3::ZERO);
        Self {
            translation: vector("translation").unwrap_or(Vec3::ZERO) * 16.0,
            rotation: Vec3::new(-rotation.x, -rotation.y, rotation.z),
            rotation_pivot: pivot("rotation_pivot"),
            scale: vector("scale").unwrap_or(Vec3::ONE),
            scale_pivot: pivot("scale_pivot"),
        }
    }

    fn matrix(&self) -> Matrix {
        let scale = Matrix::translate(self.scale_pivot)
            * (Matrix::scale(self.scale) * Matrix::translate(self.scale_pivot * -1.0));
        Matrix::translate(self.translation) * (Matrix::rotate_around(self.rotation, self.rotation_pivot) * scale)
    }
}

/// The components of a block, or of a permutation that applies to some of its states.
struct Part {
    condition: Option<Script>,
    geometry: Option<String>,
    bone_visibility: Vec<(String, Script)>,
    /// Texture variables and their values: a terrain texture, a path or another variable.
    materials: Vec<(String, String)>,
    transformation: Option<Transformation>,
    /// The name of an animation. Empty to have none.
    animation: Option<String>,
}

impl Part {
    fn parse(condition: Option<Script>, components: &Value) -> Self {
        let geometry = components.field("minecraft:geometry");
        let bones = geometry.and_then(|g| g.get_object("bone_visibility")).into_iter().flatten();
        let materials = components.get_object("minecraft:material_instances").into_iter().flatten();
        let material = |(name, value): (&String, &Value)| {
            let texture = value.text().or_else(|| value.get_text("texture"))?;
            Some((variable(name), texture))
        };
        Self {
            condition,
            geometry: geometry.and_then(|g| g.text().or_else(|| g.get_text("identifier"))),
            bone_visibility: bones.filter_map(|(bone, v)| Some((bone.clone(), Script::from_json(v)?))).collect(),
            materials: materials.filter_map(material).collect(),
            transformation: components.field("minecraft:transformation").map(Transformation::parse),
            animation: components.get_text("miex:animation"),
        }
    }

    fn scripts(&self) -> impl Iterator<Item = &Script> {
        self.condition.iter().chain(self.bone_visibility.iter().map(|(_, script)| script))
    }
}

fn is_transparent(components: &Value) -> bool {
    let materials = components.get_object("minecraft:material_instances").into_iter().flatten();
    let mut methods = materials.filter_map(|(_, m)| m.get_text("render_method"));
    methods.any(|m| m.contains("blend") || m.contains("alpha_test"))
}

/// A `minecraft:block` file.
pub struct BlockDefinition {
    /// The name in Bedrock Edition.
    pub identifier: String,
    pub transparent: bool,
    pub tags: Vec<String>,
    parts: Vec<Part>,
    needs_neighbours: bool,
    location_dependent: bool,
}

impl BlockDefinition {
    pub fn parse(value: &Value) -> Option<Self> {
        let block = value.field("minecraft:block")?;
        let identifier = block.field("description")?.get_text("identifier")?;
        let components = block.field("components");
        let mut parts: Vec<Part> = components.map(|c| Part::parse(None, c)).into_iter().collect();
        let mut transparent = components.is_some_and(is_transparent);
        for permutation in block.get_array("permutations").into_iter().flatten() {
            let condition = permutation.field("condition").and_then(Script::from_json);
            if let (Some(condition), Some(components)) = (condition, permutation.field("components")) {
                transparent |= is_transparent(components);
                parts.push(Part::parse(Some(condition), components));
            }
        }
        let mentions = |words: &[&str]| {
            let mut scripts = parts.iter().flat_map(Part::scripts).map(|s| s.source().to_ascii_lowercase());
            scripts.any(|source| words.iter().any(|w| source.contains(w)))
        };
        let names = components.and_then(Value::as_object).into_iter().flatten().map(|(name, _)| name);
        Some(Self {
            identifier: crate::util::with_namespace(&identifier),
            transparent,
            tags: names.filter_map(|n| n.strip_prefix("tag:")).map(str::to_owned).collect(),
            needs_neighbours: mentions(&POSITION_QUERIES[..2]),
            location_dependent: mentions(&POSITION_QUERIES),
            parts,
        })
    }

    /// Replaces materials by what `blocks.json` says about the block.
    fn override_materials(&self, data: &PackData, name: &str, materials: &mut Vec<(String, String)>) {
        let tables = &data.bedrock;
        let others = tables.block_textures(&self.identifier).or_else(|| tables.block_textures(name));
        let others = others.unwrap_or_default();
        if others.iter().any(|(variable, _)| variable == "*") {
            materials.clear();
        }
        for (variable, texture) in others {
            set(materials, variable.clone(), texture.clone());
        }
    }
}

pub struct BedrockBlockStateHandler {
    definition: Arc<BlockDefinition>,
    default_texture: DefaultTexture,
}

/// The values that a texture variable can have, with their weights.
struct Material {
    variable: String,
    choices: Vec<(String, f32)>,
}

impl Material {
    fn resolve(data: &PackData, (variable, texture): (String, String)) -> Self {
        let name = |path: &str| texture_name(&data.translations, path);
        let choices = match data.bedrock.terrain_texture(&texture) {
            Some(variants) if !texture.contains('/') => variants.iter().map(|v| (name(&v.path), v.weight)).collect(),
            None if !texture.contains('/') => vec![(format!("#{texture}"), 1.0)],
            _ => vec![(name(&texture), 1.0)],
        };
        Self { variable, choices }
    }
}

impl BedrockBlockStateHandler {
    pub fn new(data: &PackData, name: &str, definition: Arc<BlockDefinition>) -> Self {
        let mut materials = Vec::new();
        for (variable, texture) in definition.parts.iter().flat_map(|p| &p.materials) {
            set(&mut materials, variable.clone(), texture.clone());
        }
        definition.override_materials(data, name, &mut materials);
        let texture = |variable: Option<&str>| {
            let mut matching = materials.iter().filter(|(v, _)| variable.is_none_or(|name| name == v));
            matching.find_map(|(_, texture)| data.bedrock.terrain_texture(texture)?.first())
        };
        let texture = texture(Some("#up")).or_else(|| texture(Some("*"))).or_else(|| texture(None));
        let default_texture = texture.map(|t| DefaultTexture {
            texture: intern::intern_str(&texture_name(&data.translations, &t.path)),
            apply_tint: true,
        });
        Self { definition, default_texture: default_texture.unwrap_or_default() }
    }
}

impl BlockStateHandler for BedrockBlockStateHandler {
    fn bake(&self, ctx: &BakeContext) -> BakedBlockState {
        let (session, pos) = (ctx.session, ctx.pos);
        let seed = i64::from(pos.x)
            .wrapping_add(i64::from(pos.y) << 32)
            .wrapping_add((i64::from(pos.z) & 0xFFFF_FFFF) << 16);
        let test = |script: &Script| {
            let (mut variables, mut random) = (Variables::default(), JavaRandom::new(seed));
            let position = [pos.x, pos.y, pos.z].map(|v| v as f32);
            let name = &ctx.state.name;
            script.boolean(&mut Context::new(session, name, ctx.properties, position, &mut variables, &mut random))
        };

        let mut geometry = FULL_BLOCK;
        let mut transformation = None;
        let mut animation = None;
        let mut bone_visibility: Vec<(&str, &Script)> = Vec::new();
        let mut materials = Vec::new();
        for part in &self.definition.parts {
            if !part.condition.as_ref().is_none_or(test) {
                continue;
            }
            geometry = part.geometry.as_deref().unwrap_or(geometry);
            transformation = part.transformation.or(transformation);
            animation = part.animation.as_deref().or(animation);
            for (bone, script) in &part.bone_visibility {
                bone_visibility.retain(|(name, _)| name != bone);
                bone_visibility.push((bone, script));
            }
            for (variable, texture) in &part.materials {
                set(&mut materials, variable.clone(), texture.clone());
            }
        }
        self.definition.override_materials(session, &ctx.state.name, &mut materials);

        let mut model = Model::clone(&session.models.get(session, geometry, ctx.state.flags.double_sided));
        let hidden: Vec<usize> = bone_visibility
            .iter()
            .filter(|(_, script)| !test(script))
            .filter_map(|(bone, _)| model.bone_index(bone))
            .collect();
        remove_faces_of_bones(&mut model, &hidden);

        let animation = animation.or(model.animation.as_deref()).filter(|name| !name.is_empty());
        let animation = animation.and_then(|name| block_animation(session, name));
        match (ctx.animation, &animation) {
            (Some(frame), Some(animation)) => animate_model(session, &mut model, animation, frame.time),
            _ => model.apply_bones(),
        }
        // In the files the origin is at the bottom centre of the block.
        let mut matrix = Matrix::translate(Vec3::new(8.0, 0.0, 8.0));
        if let Some(transformation) = transformation {
            matrix = transformation.matrix() * matrix;
        }
        model.transform(&matrix);
        let flags = &ctx.state.flags;
        if session.config.move_transparent_faces && flags.transparent_occlusion && !flags.leaves_occlusion {
            model.move_faces_from_border();
        }
        if session.config.no_occlusion.contains(&*ctx.state.name) {
            model.faces.iter_mut().for_each(ModelFace::no_occlusion);
        }

        let materials: Vec<Material> = materials.into_iter().map(|m| Material::resolve(session, m)).collect();
        let mut models = vec![textured_models(&model, &materials)];
        ctx.apply_extra_animation(&mut models);
        let mut res = BakedBlockState::new(ctx, models, animation);
        res.location_dependent = self.definition.location_dependent;
        res
    }

    fn default_texture(&self) -> DefaultTexture {
        self.default_texture
    }

    fn needs_connection_info(&self) -> bool {
        self.definition.needs_neighbours
    }
}

/// One copy of the model for every combination of texture variants, weighted by how often it occurs.
fn textured_models(model: &Model, materials: &[Material]) -> Vec<Arc<Model>> {
    let mut models = vec![model.clone()];
    for Material { variable, choices } in materials {
        let choices = if models.len() * choices.len() > MAX_COMBINATIONS { &choices[..1] } else { &choices[..] };
        let [(only, _)] = choices else {
            let combine = |model: &Model| {
                let with_texture = |(texture, weight): &(String, f32)| {
                    let mut model = model.clone();
                    model.weight *= weight;
                    model.add_texture(variable, texture);
                    model
                };
                choices.iter().map(with_texture).collect::<Vec<_>>()
            };
            models = models.iter().flat_map(combine).collect();
            continue;
        };
        models.iter_mut().for_each(|m| m.add_texture(variable, only));
    }
    models.into_iter().map(Arc::new).collect()
}

fn remove_faces_of_bones(model: &mut Model, bones: &[usize]) {
    let hidden: FxHashSet<u32> = bones.iter().flat_map(|b| model.bones[*b].faces.iter().copied()).collect();
    if hidden.is_empty() {
        return;
    }
    let mut new_index = Vec::with_capacity(model.faces.len());
    let mut kept = 0;
    for old in 0..model.faces.len() as u32 {
        let visible = !hidden.contains(&old);
        new_index.push(visible.then_some(kept));
        kept += u32::from(visible);
    }
    let mut index = 0;
    model.faces.retain(|_| {
        index += 1;
        new_index[index - 1].is_some()
    });
    for bone in &mut model.bones {
        bone.faces = bone.faces.iter().filter_map(|f| new_index.get(*f as usize).copied().flatten()).collect();
    }
    model.update_occludes();
}

/// The handler for a block that plays a named animation.
pub fn block_animation(session: &Session, name: &str) -> Option<Arc<AnimationHandler>> {
    let animation = session.animation(name)?;
    Some(Arc::new(AnimationHandler {
        duration: animation.length,
        animates: Animates { points: true, ..Default::default() },
        source: Some(animation),
        ..Default::default()
    }))
}

/// Moves the bones of the model to where the animation has them at a time in seconds. Does
/// nothing when `animation` does not come from [`block_animation`].
pub fn animate_model(session: &Session, model: &mut Model, animation: &AnimationHandler, time: f32) {
    let source = animation.source.clone().and_then(|s| s.downcast::<Animation>().ok());
    let Some(source) = source else { return };
    let mut state = ControllerState::new("default");
    state.add_animation("animation", Script::constant(1.0.into()));
    let mut animations = AnimationSet::default();
    animations.insert("animation", source);

    let mut entity = Entity::bare(String::new(), Compound::default());
    entity.animator = Animator::new(Controller::with_state(state), animations);
    entity.start_animation(model, time, Vec3::ZERO);
    // The first frame starts the animation, so that the second one is `time` seconds into it.
    entity.animate(session, 0.0, time);
    entity.animate(session, time, time);
    if let Some(pose) = &entity.pose {
        pose.apply(model, time);
    }
    model.apply_bones();
    model.animates.points = true;
}
