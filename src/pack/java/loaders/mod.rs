//! Models in a format of a mod loader or of a mod, which name it as their `loader`.

mod amendments;
mod books;
mod fluid;
pub mod reframed;
mod supplementaries;
#[cfg(test)]
mod tests;
mod transform;

use super::model::JavaModelHandler;
use super::obj::{ObjModelHandler, ObjSettings};
use crate::model::custom::{CustomModel, FrameModel, FrameSlot};
use crate::model::{builtins, Model, ShadingMode, TextureValue};
use crate::nbt::Compound;
use crate::pack::ModelHandler;
use crate::session::Session;
use crate::util::json::{JsonExt, ObjectExt, Value};
use crate::util::{log, with_namespace};
use std::sync::Arc;

pub use transform::root_transform;

/// The name of the format of a model, if it is not the usual one.
pub fn loader(data: &Value) -> Option<String> {
    let name = data.get_text("loader").or_else(|| data.get_text("fabric:type"))?;
    Some(with_namespace(&name))
}

/// Reads a model that is either a name or written out in place.
fn sub_model(session: &Session, owner: &Model, value: &Value) -> Option<Arc<Model>> {
    match value {
        Value::String(name) => Some(session.models.get(session, &with_namespace(name), owner.double_sided)),
        Value::Object(_) => {
            let mut model = Model::new(&owner.name, owner.double_sided);
            JavaModelHandler::new(value.clone()).geometry(session, &mut model, None);
            model.update_occludes();
            Some(Arc::new(model))
        }
        _ => None,
    }
}

/// Some mods were renamed and still refer to files by the old namespace. It is clear which one is
/// meant if the namespace of `owner` has a file with the same path.
pub fn existing_name(owner: &str, name: String, exists: impl Fn(&str) -> bool) -> String {
    let (Some((namespace, path)), Some((own, _))) = (name.split_once(':'), owner.split_once(':')) else { return name };
    if namespace == own || namespace == "minecraft" || exists(&name) {
        return name;
    }
    let renamed = format!("{own}:{path}");
    if exists(&renamed) { renamed } else { name }
}

pub fn exists(session: &Session, model: &str) -> bool {
    session.resource(model, "models", "assets", ".json").is_some()
}

fn block_exists(session: &Session, block: &str) -> bool {
    session.block_state(session.blocks.get(session.blocks.id(session, block, &Compound::new(), i32::MAX))).handler.is_some()
}

/// A required model of a loader.
fn part(session: &Session, owner: &Model, data: &Value, key: &str) -> Option<Arc<Model>> {
    let part = data.field(key).and_then(|v| sub_model(session, owner, v));
    if part.is_none() {
        log::warn_once(format_args!("The model {} has no {key}", owner.name));
    }
    part
}

/// Merges a model into its owner. Variables it does not define can be defined by the owner.
pub fn merge(model: &mut Model, other: &Model) {
    let mut other = other.clone();
    other.resolve_textures();
    model.add_model(&other, None);
}

fn use_models<'a>(model: &mut Model, parts: impl IntoIterator<Item = &'a Arc<Model>>) {
    model.faces.clear();
    parts.into_iter().for_each(|part| merge(model, part));
}

/// Completes a model whose textures, parent and elements have already been read.
pub fn apply(session: &Session, loader: &str, data: &Value, model: &mut Model) {
    let (namespace, name) = loader.split_once(':').unwrap_or(("", loader));
    let custom = match (namespace, name) {
        ("amendments", _) => amendments::load(session, name, data, model),
        ("supplementaries", _) => supplementaries::load(session, name, data, model),
        (_, "composite") => composite(session, data, model),
        (_, "obj") => obj(session, data, model),
        (_, "separate_transforms" | "separate-perspective") => {
            let parts: Vec<_> = data.field("base").and_then(|v| sub_model(session, model, v)).into_iter().collect();
            use_models(model, &parts);
            None
        }
        (_, "item_layers" | "item-layers" | "multi-layer" | "dynamic_fluid_container" | "bucket" | "fluid_container") => {
            item_layers(session, data, model);
            None
        }
        _ => {
            if model.faces.is_empty() && model.custom.is_none() {
                unknown(session, loader, data, model);
            }
            return;
        }
    };
    if custom.is_some() {
        model.custom = custom;
    }
}

fn composite(session: &Session, data: &Value, model: &mut Model) -> Option<CustomModel> {
    let hidden = |name: &str| data.field("visibility").and_then(|v| v.get_bool(name)) == Some(false);
    let mut parts = Vec::new();
    for key in ["children", "parts", "models"] {
        match data.field(key) {
            Some(Value::Object(children)) => {
                let visible = children.iter().filter(|(name, _)| !hidden(name));
                parts.extend(visible.filter_map(|(_, v)| sub_model(session, model, v)));
            }
            Some(Value::Array(children)) => {
                let child = |v: &Value| sub_model(session, model, v.field("model").unwrap_or(v));
                parts.extend(children.iter().filter_map(child));
            }
            _ => {}
        }
    }
    use_models(model, &parts);
    parts.iter().find_map(|p| p.custom.clone())
}

fn obj(session: &Session, data: &Value, model: &mut Model) -> Option<CustomModel> {
    let name = data.get_text("model")?;
    let Some(path) = session.resource(&with_namespace(&name), "", "assets", "") else {
        log::warn_once(format_args!("There is no file {name} for the model {}", model.name));
        return None;
    };
    let hidden = data.get_object("visibility").into_iter().flatten().filter(|(_, v)| v.boolean() == Some(false));
    let settings = ObjSettings {
        flip_v: data.get_bool("flip_v").or_else(|| data.get_bool("flip-v")).unwrap_or(false),
        materials: data.get_text("mtl_override").and_then(|n| session.resource(&with_namespace(&n), "", "assets", "")),
        hidden: hidden.map(|(name, _)| name.clone()).collect(),
        of_loader: true,
    };
    model.faces.clear();
    match ObjModelHandler::read(&path, &settings) {
        Ok(handler) => handler.geometry(session, model, None),
        Err(e) => log::warn(format_args!("Could not read {}: {e}", path.display())),
    }
    None
}

/// Items made of flat layers. The fluid of containers is left out because it is not known here.
fn item_layers(session: &Session, data: &Value, model: &mut Model) {
    if model.faces.is_empty() {
        for (layer, name) in [("#layer0", "#base"), ("#layer1", "#cover")] {
            let texture = model.texture(crate::model::TexId::new(name));
            if !texture.starts_with('#') {
                model.add_texture(layer, texture);
            }
        }
        builtins::finish_model(session, "minecraft:item/generated", model);
    }
    // `"emissive_layers": [0]` or `"forge_data": {"layers": {"0": {"block_light": 15}}}`.
    let settings = ["neoforge_data", "forge_data"].iter().find_map(|k| data.field(k)?.field("layers"));
    for (layer, value) in settings.and_then(Value::as_object).into_iter().flatten() {
        if let Some(shading) = super::model::emission(value) {
            let texture = model.texture(crate::model::TexId::new(&format!("#layer{layer}")));
            let faces: Vec<bool> = model.faces.iter().map(|f| model.texture(f.texture) == texture).collect();
            for (face, _) in model.faces.iter_mut().zip(faces).filter(|(_, matches)| *matches) {
                face.shading = shading;
            }
        }
    }
}

/// Uses what is most likely the visible model of a format that is not known.
fn unknown(session: &Session, loader: &str, data: &Value, model: &mut Model) {
    const MAIN: [&str; 8] = ["base", "model", "base_model", "default", "block", "frame", "body", "normal"];
    const LISTS: [&str; 4] = ["children", "parts", "models", "submodels"];
    let find = |value: &Value| {
        // Other texts, such as the name of a texture, are not models.
        if value.as_str().is_some_and(|name| !exists(session, &with_namespace(name))) {
            return None;
        }
        sub_model(session, model, value).filter(|m| !m.faces.is_empty() || m.custom.is_some())
    };
    let object = data.as_object();
    let main = MAIN.iter().find_map(|key| find(data.field(key)?));
    let mut parts: Vec<_> = main.into_iter().collect();
    if parts.is_empty() {
        let lists = LISTS.iter().filter_map(|key| data.field(key));
        parts = lists.flat_map(|list| match list {
            Value::Array(items) => items.iter().collect::<Vec<_>>(),
            Value::Object(items) => items.values().collect(),
            _ => Vec::new(),
        }).filter_map(|v| find(v.field("model").unwrap_or(v))).collect();
    }
    if parts.is_empty() {
        const OTHER: [&str; 5] = ["loader", "fabric:type", "parent", "textures", "display"];
        let others = object.into_iter().flatten().filter(|(key, _)| !OTHER.contains(&key.as_str()));
        parts = others.filter_map(|(_, value)| find(value)).take(1).collect();
    }
    if parts.is_empty() {
        log::warn_once(format_args!("The model {} has the unknown format {loader}", model.name));
        return;
    }
    use_models(model, &parts);
    model.custom = parts.iter().find_map(|p| p.custom.clone());
}

/// How to build blocks that have ordinary models but show another block, for example on models
/// that look like an empty frame.
pub fn for_block(block: &str) -> Option<CustomModel> {
    let slot = |texture, paths| FrameSlot { texture, paths };
    let slots = match block.split_once(':')? {
        ("amendments", name) => return amendments::for_block(name),
        ("supplementaries", name) => return supplementaries::for_block(name),
        ("framedblocks", _) => vec![slot("framedblocks:block/framed_block", &["camo.state", "camo_state", "camo"][..])],
        ("create", name) if name.starts_with("copycat_") => {
            vec![slot("create:block/copycat_base", &["Material"][..])]
        }
        ("copycats", _) => {
            const PATHS: &[&str] = &[
                "Material",
                "material",
                "material_data.block.material",
                "material_data.material.material",
            ];
            vec![slot("create:block/copycat_base", PATHS), slot("copycats:block/copycat_base", PATHS)]
        }
        _ => return None,
    };
    Some(CustomModel::new(FrameModel { slots }))
}

/// Marks the faces that light up.
fn glow(faces: &mut [crate::model::ModelFace]) {
    faces.iter_mut().for_each(|f| f.shading = ShadingMode::Fullbright);
}

/// The first texture of a model that is not a variable, which the game shows as its particles.
fn particle(model: &Model) -> &'static str {
    let texture = model.texture(crate::model::TexId::new("#particle"));
    if !texture.starts_with('#') {
        return texture;
    }
    let mut textures = model.textures.iter().filter_map(|(_, value)| match value {
        TextureValue::Texture(name) => Some(*name),
        TextureValue::Variable(_) => None,
    });
    textures.next().unwrap_or_default()
}
