//! Ready-made parts that definitions can use: other models, blocks, items, entities and textures.

use super::part::array_color;
use super::{attachment, map, painting, sign_text, Location};
use crate::color::Color;
use crate::entity::Entity;
use crate::export::blended_biome::BlendedBiome;
use crate::expression::{Code, Entries, Env, Error, Value};
use crate::model::baked::{BakeContext, BakedModels, BakedRef, BlockPos};
use crate::model::{Model, TexId};
use crate::nbt::Compound;
use crate::pack::tints::TintValue;
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Generator {
    Model,
    Entity,
    Block,
    BlockState,
    Item,
    Attachment,
    EntityAttachment,
    Map,
    ModelTextures,
    BlockTextures,
    Painting,
    Text,
    SignText,
}

/// The code of the arguments of a generator. It only runs when the generator asks for it.
pub(super) struct Arguments(Vec<(String, Code)>);

impl Arguments {
    pub fn new(arguments: Vec<(String, Code)>) -> Self {
        Self(arguments)
    }

    pub fn get<'a>(&'a self, env: &mut Env<'a>, name: &str) -> Result<Option<Value<'a>>, Error> {
        self.0.iter().find(|(n, _)| n == name).map(|(_, code)| env.run(code)).transpose()
    }

    pub fn text<'a>(&'a self, env: &mut Env<'a>, name: &str) -> Result<Option<Cow<'a, str>>, Error> {
        self.get(env, name)?.map(|v| v.as_text()).transpose()
    }

    pub fn float<'a>(&'a self, env: &mut Env<'a>, name: &str) -> Result<Option<f32>, Error> {
        self.get(env, name)?.map(|v| v.as_float()).transpose()
    }

    pub fn bool<'a>(&'a self, env: &mut Env<'a>, name: &str) -> Result<Option<bool>, Error> {
        self.get(env, name)?.map(|v| v.as_bool()).transpose()
    }

    /// The argument `properties`, which is empty if it is missing or something else.
    pub fn properties<'a>(&'a self, env: &mut Env<'a>) -> Result<Cow<'a, Compound>, Error> {
        Ok(self.get(env, "properties")?.and_then(|v| v.to_compound()).unwrap_or_default())
    }

    /// The position in the arguments `x`, `y` and `z`, by default that of the block itself.
    fn position<'a>(&'a self, env: &mut Env<'a>) -> Result<BlockPos, Error> {
        let own = env.position.block;
        let mut coordinate = |name, default| match self.get(env, name)? {
            Some(value) => value.as_int().map(|v| v as i32),
            None => Ok(default),
        };
        Ok(BlockPos::new(coordinate("x", own.x)?, coordinate("y", own.y)?, coordinate("z", own.z)?, 0))
    }
}

impl Generator {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "model" => Self::Model,
            "entity" => Self::Entity,
            "block" => Self::Block,
            "blockState" => Self::BlockState,
            "item" => Self::Item,
            "attachment" => Self::Attachment,
            "entityAttachment" => Self::EntityAttachment,
            "map" => Self::Map,
            "modelTextures" => Self::ModelTextures,
            "blockTextures" => Self::BlockTextures,
            "painting" => Self::Painting,
            "text" => Self::Text,
            "signText" => Self::SignText,
            _ => return None,
        })
    }

    pub fn build<'a>(self, args: &'a Arguments, env: &mut Env<'a>, model: &mut Model) -> Result<(), Error> {
        match self {
            Self::Model => add_model(args, env, model),
            Self::Entity => add_entity(args, env, model),
            Self::Block => add_block(args, env, model),
            Self::BlockState => add_block_state(args, env, model),
            Self::Item => add_item(args, env, model),
            Self::Attachment => {
                let location = location(args, env)?;
                let properties = args.properties(env)?;
                let Some(id) = args.text(env, "id")? else { return Ok(()) };
                model.add_model(&attachment::model(env.session, &id, &properties, location), None);
                Ok(())
            }
            Self::EntityAttachment => {
                let location = location(args, env)?;
                let slot = args.text(env, "slot")?.unwrap_or_default();
                let slot = match slot.to_ascii_lowercase().as_str() {
                    "righthand" => "mainhand".into(),
                    "lefthand" => "offhand".into(),
                    _ => slot,
                };
                let item = env.properties.compound("equipment").and_then(|e| e.compound(&slot));
                if let Some(item) = item {
                    let id = item.text("id").unwrap_or_default();
                    model.add_model(&attachment::model(env.session, &id, item, location), None);
                }
                Ok(())
            }
            Self::Map => {
                let properties = args.properties(env)?;
                if let Some(map) = map::model(env.session, &properties) {
                    model.add_model(&map, None);
                }
                Ok(())
            }
            Self::ModelTextures => {
                let naming = Naming::new(args, env)?;
                let Some(name) = args.text(env, "model")? else { return Ok(()) };
                let other = env.session.models.get(env.session, &name, false);
                naming.copy_textures(env, &[&other], model);
                Ok(())
            }
            Self::BlockTextures => {
                let naming = Naming::new(args, env)?;
                let Some(name) = args.text(env, "name")? else { return Ok(()) };
                let properties = args.properties(env)?;
                let (baked, pos) = bake(args, env, &name, &properties)?;
                let mut models = Vec::new();
                baked.collect_models(env.session, pos, &mut models);
                naming.copy_textures(env, &models.iter().map(|m| &**m).collect::<Vec<_>>(), model);
                Ok(())
            }
            Self::Painting => {
                let properties = args.properties(env)?;
                model.add_model(&painting::model(env.session, &properties)?, None);
                Ok(())
            }
            Self::Text => sign_text::add_text_generator(args, env, model),
            Self::SignText => sign_text::add_sign_text(args, env, model),
        }
    }
}

fn location<'a>(args: &'a Arguments, env: &mut Env<'a>) -> Result<Location, Error> {
    let name = args.text(env, "location")?;
    Ok(name.and_then(|name| Location::from_name(&name)).unwrap_or(Location::None))
}

fn add_model<'a>(args: &'a Arguments, env: &mut Env<'a>, model: &mut Model) -> Result<(), Error> {
    let Some(name) = args.text(env, "model")? else { return Ok(()) };
    let double_sided = args.bool(env, "doubleSided")?.unwrap_or(false);
    let mut tints = Vec::new();
    for tint in args.get(env, "tints")?.into_iter().flat_map(|t| t.children().into_values()) {
        tints.push(match array_color(&tint)? {
            Some(color) => color,
            None => Color::from_rgb(tint.as_int()? as i32),
        });
    }
    let added = model.add_model(&env.session.models.get(env.session, &name, double_sided), Some(&tints));
    model.separate_backs(added);
    Ok(())
}

fn add_entity<'a>(args: &'a Arguments, env: &mut Env<'a>, model: &mut Model) -> Result<(), Error> {
    let Some(id) = args.text(env, "id")? else { return Ok(()) };
    let properties = args.properties(env)?.into_owned();
    if let Some(handler) = env.session.entity_handler(&id) {
        let entity = Entity::bare(id.into_owned(), properties);
        if let Some(entity_model) = handler.model(env.session, &entity) {
            model.add_model(&entity_model, None);
        }
    }
    Ok(())
}

/// Bakes the block that the arguments describe, without connecting it to its neighbours.
fn bake<'a>(
    args: &'a Arguments,
    env: &mut Env<'a>,
    name: &str,
    properties: &Compound,
) -> Result<(BakedRef<'a>, BlockPos), Error> {
    let pos = args.position(env)?;
    let session = env.session;
    let baked = session.baked_plain(session.blocks.id(session, name, properties, i32::MAX), pos);
    env.used_location |= baked.location_dependent
        || match &baked.models {
            BakedModels::Static(groups) => groups.iter().any(|group| group.len() > 1),
            BakedModels::Dynamic(_) => true,
        };
    Ok((baked, pos))
}

fn add_block<'a>(args: &'a Arguments, env: &mut Env<'a>, model: &mut Model) -> Result<(), Error> {
    let Some(name) = args.text(env, "name")? else { return Ok(()) };
    let mut properties = args.properties(env)?.into_owned();
    for (key, value) in env.session.translations.java_defaults.for_block(&name).into_iter().flat_map(Compound::iter) {
        if !properties.contains(key) {
            properties.insert(key, value.clone());
        }
    }
    let (baked, pos) = bake(args, env, &name, &properties)?;
    let session = env.session;
    let tint = match baked.tint.as_ref().and_then(|t| t.layer(0)) {
        Some(TintValue::Color(color)) => Some(*color),
        Some(tint @ TintValue::Biome(_)) => {
            env.used_location = true;
            let mut biome = BlendedBiome::new();
            biome.add_biome(session.biomes.get(session.world_biome(pos.x, pos.y, pos.z)), &[1.0; 8]);
            biome.normalise();
            tint.resolve(&biome).map(|color| color.colors[0])
        }
        None => None,
    };
    let mut models = Vec::new();
    baked.collect_models(session, pos, &mut models);
    for other in &models {
        model.add_model(other, Some(tint.as_slice()));
    }
    Ok(())
}

/// Adds what a blockstate file says even if there is a definition for the block. Without
/// arguments, that is the block of the definition itself.
fn add_block_state<'a>(args: &'a Arguments, env: &mut Env<'a>, model: &mut Model) -> Result<(), Error> {
    let session = env.session;
    let (name, properties) = match args.text(env, "name")? {
        Some(name) => (name, args.properties(env)?),
        None => (env.name.into(), Cow::Borrowed(env.properties)),
    };
    let Some(handler) = session.block_state_handler(&name) else { return Ok(()) };
    let state = session.block_states.get(session, &(&*name).into(), i32::MAX);
    let position = env.position.block;
    let baked = handler.bake(&BakeContext {
        session,
        state: &state,
        properties: &properties,
        pos: position,
        as_item: false,
        animation: None,
    });
    env.used_location |= baked.location_dependent;
    let mut models = Vec::new();
    baked.collect_models(session, position, &mut models);
    for other in &models {
        model.add_model(other, None);
    }
    Ok(())
}

fn add_item<'a>(args: &'a Arguments, env: &mut Env<'a>, model: &mut Model) -> Result<(), Error> {
    let Some(name) = args.text(env, "id")? else { return Ok(()) };
    let context = args.text(env, "displayContext")?.unwrap_or_default();
    let properties = args.properties(env)?;
    if let Some(item) = attachment::item_model(env.session, &name, &properties, &context) {
        model.add_model(&item, None);
    }
    Ok(())
}

/// How to rename the textures that are taken from another model.
struct Naming<'a> {
    prefix: Cow<'a, str>,
    default: Option<Cow<'a, str>>,
    remaps: Vec<(&'a str, Cow<'a, str>)>,
}

impl<'a> Naming<'a> {
    fn new(args: &'a Arguments, env: &mut Env<'a>) -> Result<Self, Error> {
        let mut remaps = Vec::new();
        for (name, code) in &args.0 {
            if let Some(texture) = name.strip_prefix("remap_") {
                remaps.push((texture, env.run(code)?.as_text()?));
            }
        }
        let prefix = args.text(env, "prefix")?.unwrap_or_default();
        Ok(Self { prefix, default: args.text(env, "remap")?, remaps })
    }

    /// The new name, without `#`.
    fn rename(&self, texture: TexId) -> String {
        let name = texture.name().trim_start_matches('#');
        let remapped = self.remaps.iter().find(|(from, _)| *from == name).map(|(_, to)| to);
        format!("{}{}", self.prefix, remapped.or(self.default.as_ref()).map_or(name, |n| n))
    }

    /// Defines the textures of the other models in `model`, and writes the tint index that each
    /// has there to `global.RefTintIndices`.
    fn copy_textures(&self, env: &mut Env<'a>, others: &[&Model], model: &mut Model) {
        const TINT_INDICES: &str = "RefTintIndices";
        let mut tint_indices = Entries::default();
        for other in others {
            for (key, _) in &other.textures {
                model.add_texture(&format!("#{}", self.rename(*key)), other.texture(*key));
            }
            for face in &other.faces {
                tint_indices.insert(self.rename(face.texture).into(), Value::Int(i64::from(face.tint_index)));
            }
        }
        let Value::Dict(globals) = &env.globals else { return };
        let mut globals = globals.borrow_mut();
        match globals.get(TINT_INDICES) {
            Some(Value::Dict(existing)) => existing.borrow_mut().extend(tint_indices),
            Some(value) if !value.is_null() => {}
            _ => {
                globals.insert(TINT_INDICES.into(), Value::dict(tint_indices));
            }
        }
    }
}
