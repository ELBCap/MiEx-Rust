//! Client entities: what an entity of a Bedrock pack looks like.

use super::super::PackData;
use super::render_controller::{matches_pattern, RenderController, Subject};
use super::tables::texture_name;
use crate::entity::animation::{AnimationSet, Controller, ControllerState};
use crate::entity::{Animator, Entity, EntityAiHandler, EntityHandler};
use crate::math::Matrix;
use crate::model::{Model, ModelBone, TexId};
use crate::molang::{Globals, Script};
use crate::nbt::Tag;
use crate::session::Session;
use crate::util::json::{JsonExt, ObjectExt, Value};
use crate::util::with_namespace;
use std::sync::{Arc, OnceLock};

/// Short names and what they stand for.
type Names = Vec<(String, String)>;

/// The `minecraft:client_entity` object of a file.
pub struct ClientEntity {
    pub identifier: String,
    /// The oldest version of the game that can use it.
    pub min_engine_version: Vec<u32>,
    textures: Names,
    materials: Names,
    geometry: Names,
    /// Render controllers with the condition for using them.
    render_controllers: Vec<(String, Option<Script>)>,
    animations: Names,
    controller: Option<Arc<Controller>>,
    init_scripts: Vec<Script>,
    scale: [Option<Script>; 3],
    /// The animations of all packs, found when the first entity is created.
    animation_set: OnceLock<Arc<AnimationSet>>,
}

fn names(description: &Value, key: &str) -> Names {
    let entries = description.get_object(key).into_iter().flatten();
    entries.filter_map(|(name, value)| Some((name.clone(), value.text()?))).collect()
}

impl ClientEntity {
    pub fn parse(value: &Value) -> Option<Self> {
        let description = value.field("minecraft:client_entity")?.field("description")?;
        let version = description.get_text("min_engine_version").unwrap_or_default();
        let mut animations = names(description, "animations");
        let mut controller = None;
        let mut init_scripts = Vec::new();
        let mut scale = [None, None, None];
        if let Some(scripts) = description.get_object("scripts") {
            controller = Controller::from_entity_scripts(scripts);
            let initialize = scripts.get_array("initialize").into_iter().flatten();
            init_scripts.extend(initialize.filter_map(Script::from_json));
            let script = |key: &str| scripts.field(key).and_then(Script::from_json);
            let all = script("scale");
            scale = ["scaleX", "scaleY", "scaleZ"].map(|key| script(key).or_else(|| all.clone()));
        }
        // Before version 1.10 the controllers had their own list and always played.
        let controllers = description.get_array("animation_controllers").into_iter().flatten();
        let controllers = controllers.filter_map(Value::as_object).flatten();
        for (short, name) in controllers.filter_map(|(short, name)| Some((short, name.text()?))) {
            let short = format!("miex_animation_controller_{short}");
            let controller = controller.get_or_insert_with(Controller::default);
            if controller.states.is_empty() {
                controller.states.push(ControllerState::new(controller.initial_state.as_str()));
            }
            controller.states[0].add_animation(&short, Script::constant(1.0.into()));
            animations.push((short, name));
        }
        let mut render_controllers = Vec::new();
        for entry in description.get_array("render_controllers").into_iter().flatten() {
            match entry {
                Value::Object(conditions) => render_controllers
                    .extend(conditions.iter().map(|(name, condition)| (name.clone(), Script::from_json(condition)))),
                name => render_controllers.extend(name.text().map(|name| (name, None))),
            }
        }
        Some(Self {
            identifier: with_namespace(&description.get_text("identifier")?),
            min_engine_version: version.split('.').map(|part| part.trim().parse().unwrap_or(0)).collect(),
            textures: names(description, "textures"),
            materials: names(description, "materials"),
            geometry: names(description, "geometry"),
            render_controllers,
            animations,
            controller: controller.map(Arc::new),
            init_scripts,
            scale,
            animation_set: OnceLock::new(),
        })
    }

    fn globals(&self, data: &PackData) -> Globals {
        let mut res = Globals::default();
        for (name, material) in &self.materials {
            res.set(&format!("material.{name}"), material.as_str().into());
        }
        for (name, path) in &self.textures {
            res.set(&format!("texture.{name}"), texture_name(&data.translations, path).as_str().into());
        }
        for (name, geometry) in &self.geometry {
            res.set(&format!("geometry.{name}"), with_namespace(geometry).as_str().into());
        }
        res
    }

    fn animation_set(&self, data: &PackData) -> Arc<AnimationSet> {
        let load = || {
            let mut res = AnimationSet::default();
            for (short, name) in &self.animations {
                if let Some(animation) = data.animation(name) {
                    res.insert(short, animation);
                }
            }
            Arc::new(res)
        };
        self.animation_set.get_or_init(load).clone()
    }
}

impl EntityHandler for ClientEntity {
    fn model(&self, session: &Session, entity: &Entity) -> Option<Arc<Model>> {
        let globals = self.globals(session);
        let mut properties = entity.properties.clone();
        for (name, value) in [
            ("Pitch", entity.pitch),
            ("Yaw", entity.yaw),
            ("HeadPitch", entity.head_pitch),
            ("HeadYaw", entity.head_yaw),
        ] {
            properties.insert(name, Tag::Float(value));
        }
        properties.insert("Motion", Tag::List(entity.velocity.map(Tag::Float).into()));
        let mut subject = Subject {
            session,
            name: &entity.id,
            properties: &properties,
            position: entity.position,
            variables: entity.variables.clone(),
            random: entity.random.clone(),
        };
        let default_controller = RenderController::default();
        let mut res: Option<Model> = None;
        for (i, (name, condition)) in self.render_controllers.iter().enumerate() {
            if condition.as_ref().is_some_and(|c| !c.boolean(&mut subject.context(&globals))) {
                continue;
            }
            let controller = session.bedrock.render_controller(name).map_or(&default_controller, |c| c);
            let Some(appearance) = controller.evaluate(&mut subject, &globals) else { continue };
            let mut model = Model::clone(&session.models.get(session, &with_namespace(&appearance.geometry), true));
            let texture = |material: &str| {
                let materials = &session.bedrock.materials;
                materials.texture(session, material, &appearance.textures, &appearance.tints)
            };
            let materials: Names = appearance.materials.iter().map(|(b, m)| (b.clone(), texture(m))).collect();
            assign_materials(&mut model, &materials, i);
            match &mut res {
                Some(res) => merge(res, model),
                None => res = Some(model),
            }
        }
        let mut res = res?;
        // Entities look the other way in the files.
        res.transform(&Matrix::rotate_y(180.0));
        Some(Arc::new(res))
    }

    fn setup(&self, session: &Session, entity: &mut Entity) {
        entity.read_placement();
        entity.unique_id = unique_id(entity).unwrap_or(entity.unique_id);
        entity.animator = Animator {
            controller: self.controller.clone(),
            animations: self.animation_set(session),
            ..Animator::default()
        };
        entity.init_scripts.clone_from(&self.init_scripts);
        entity.scale.clone_from(&self.scale);
    }

    fn ai_handler(&self, session: &Session, _: &Entity) -> Option<Arc<dyn EntityAiHandler>> {
        session.entity_ai_handler(&self.identifier)
    }
}

/// Bedrock worlds store a number and Java worlds four parts of a UUID.
fn unique_id(entity: &Entity) -> Option<i64> {
    if let Some(Tag::IntArray(parts)) = entity.properties.get("UUID") {
        if let [a, b, c, d, ..] = parts[..] {
            let join = |low: i32, high: i32| i64::from(high) << 32 | i64::from(low as u32);
            return Some(join(a, b).wrapping_add(join(c, d)));
        }
    }
    entity.properties.get("UniqueID").map(Tag::as_i64)
}

/// Gives every face the texture of the last material whose pattern matches its bone. The names
/// of the variables contain `index`, so that models with different indices can be merged.
fn assign_materials(model: &mut Model, materials: &Names, index: usize) {
    if let (0, [(bones, texture)]) = (index, &materials[..]) {
        if bones == "*" {
            model.add_texture("*", texture);
            return;
        }
    }
    let variables: Vec<TexId> = materials.iter().map(|(b, _)| TexId::new(&format!("#miex_{index}_{b}"))).collect();
    for (variable, (_, texture)) in variables.iter().zip(materials) {
        model.add_texture(variable.name(), texture);
    }
    let Some(first) = variables.first() else { return };
    model.faces.iter_mut().for_each(|f| f.texture = *first);
    for ModelBone { name, faces, .. } in &model.bones {
        let matching = materials.iter().rposition(|(pattern, _)| matches_pattern(pattern, name));
        for face in faces {
            if let (Some(material), Some(face)) = (matching, model.faces.get_mut(*face as usize)) {
                face.texture = variables[material];
            }
        }
    }
}

/// Adds another model. Bones with the same name become one.
fn merge(model: &mut Model, other: Model) {
    let first_face = model.faces.len() as u32;
    model.occludes |= other.occludes;
    model.faces.extend(other.faces);
    for (name, value) in other.textures {
        model.set_texture(name, value);
    }
    let first_new = model.bones.len();
    let mut new_index = Vec::with_capacity(other.bones.len());
    for mut bone in other.bones {
        bone.faces.iter_mut().for_each(|f| *f += first_face);
        let existing = model.bones[..first_new].iter().position(|b| b.name == bone.name);
        match existing {
            Some(index) => model.bones[index].faces.append(&mut bone.faces),
            None => model.bones.push(bone),
        }
        new_index.push(existing.unwrap_or(model.bones.len() - 1));
    }
    let translate = |bone: Option<usize>| bone.and_then(|b| new_index.get(b).copied());
    for bone in &mut model.bones[first_new..] {
        bone.parent = translate(bone.parent);
    }
    for mut locator in other.locators {
        if model.locator(&locator.name).is_none() {
            locator.bone = translate(locator.bone);
            model.locators.push(locator);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nbt::Compound;
    use crate::options::AppOptions;
    use crate::util::json::json;

    fn entity_file(scripts: Value) -> Value {
        json!({"minecraft:client_entity": {"description": {
            "identifier": "test",
            "min_engine_version": "1.12.0",
            "textures": {"default": "textures/entity/test"},
            "geometry": {"default": "geometry.full_block", "Cross": "geometry.cross"},
            "materials": {"default": "entity"},
            "animations": {"walk": "animation.test.walk"},
            "animation_controllers": [{"move": "controller.animation.test.move"}],
            "render_controllers": ["controller.render.default", {"controller.render.other": "query.is_baby"}],
            "scripts": scripts
        }}})
    }

    #[test]
    fn parses() {
        let scripts = json!({"animate": ["walk"], "scale": "2.0", "scaleY": 3, "initialize": ["variable.a = 1;"]});
        let entity = ClientEntity::parse(&entity_file(scripts)).expect("valid");
        assert_eq!(entity.identifier, "minecraft:test");
        assert_eq!(entity.min_engine_version, [1, 12, 0]);
        assert_eq!(entity.controller.as_ref().map(|c| c.states[0].animations.len()), Some(2));
        let sources: Vec<_> = entity.scale.iter().flatten().map(Script::source).collect();
        assert_eq!((sources[0], sources[2]), ("2.0", "2.0"));
        assert_eq!(entity.init_scripts.len(), 1);
        assert_eq!(entity.render_controllers.len(), 2);
    }

    #[test]
    fn uuids_become_numbers() {
        let mut properties = Compound::default();
        properties.insert("UUID", Tag::IntArray(vec![1, 2, -1, 0]));
        let entity = Entity::bare("a:b".to_owned(), properties);
        assert_eq!(unique_id(&entity), Some((2 << 32) + 1 + 0xFFFF_FFFF));
    }

    #[test]
    fn merges_bones_and_materials() {
        let model = |names: &[&str]| {
            let mut model = Model::new("m", true);
            for (i, name) in names.iter().enumerate() {
                let options = crate::model::FaceOptions::default();
                model.add_box_face([0.0; 6], crate::model::Direction::Up, "#up", options);
                let mut bone = ModelBone::new(name);
                bone.faces.push(i as u32);
                bone.parent = i.checked_sub(1);
                model.bones.push(bone);
            }
            model
        };
        let owned = |k: &str, v: &str| (k.to_owned(), v.to_owned());
        let mut first = model(&["body", "head"]);
        assign_materials(&mut first, &vec![owned("*", "a:x")], 0);
        let mut second = model(&["body", "saddle"]);
        assign_materials(&mut second, &vec![owned("*", "a:y"), owned("sad*", "a:z")], 1);
        merge(&mut first, second);
        assert_eq!(first.bones.len(), 3);
        assert_eq!(first.bones[0].faces, [0, 2]);
        assert_eq!((first.bones[2].parent, &first.bones[2].faces[..]), (Some(0), &[3][..]));
        let textures: Vec<_> = first.faces.iter().map(|f| first.texture(f.texture)).collect();
        assert_eq!(textures, ["a:x", "a:x", "a:y", "a:z"]);
    }

    #[test]
    fn builds_a_model_without_any_controller_file() {
        let session = Session::new(Arc::new(PackData::empty(Arc::new(AppOptions::from_env()))), None);
        let handler = ClientEntity::parse(&entity_file(json!({}))).expect("valid");
        let entity = Entity::bare("minecraft:test".to_owned(), Compound::default());
        let model = handler.model(&session, &entity).expect("a render controller");
        assert_eq!(model.texture(TexId::new("#up")), "minecraft:entity/test");
    }
}
