//! Commands that show how blocks, items and entities look.

use super::world::{at_layers, describe_entity};
use super::{field, list, nothing, position, switch, Answer, CommandSystem};
use crate::entity::Entity;
use crate::export::preview;
use crate::model::baked::BlockPos;
use crate::model::Model;
use crate::nbt::Compound;
use crate::session::Session;
use crate::util::json::{json, JsonExt, ObjectExt, Value};
use crate::util::with_namespace;

pub fn get_model(system: &mut CommandSystem, command: &Value) -> Answer {
    let session = &system.app.session;
    let name = command.get_text("model").unwrap_or_default();
    field("model", session.models.get(session, &name, switch(command, "doubleSided")).to_json())
}

pub fn get_item_model(system: &mut CommandSystem, command: &Value) -> Answer {
    let session = &system.app.session;
    let name = with_namespace(&command.get_text("id").unwrap_or_default());
    let context = command.get_text("displayContext").unwrap_or_default();
    let properties = command.get_object("properties").map(Compound::from_json).unwrap_or_default();
    let handler = session.item_handler(&name, &properties);
    let Some(model) = handler.and_then(|h| h.model(session, &name, &properties, &context)) else { return nothing() };
    let mut model = Model::clone(&model);
    model.apply_display_transform(&context);
    field("model", model.to_json())
}

pub fn get_entity_model(system: &mut CommandSystem, command: &Value) -> Answer {
    let session = &system.app.session;
    let describe = |request: &Value| {
        let id = request.get_text("id").or_else(|| request.text()).ok_or("An entity has no id")?;
        let data = request.get_object("data").map(Compound::from_json).unwrap_or_default();
        let entity = Entity::load(session, &id, data).ok_or_else(|| format!("No resource pack has the entity {id}"))?;
        let model = entity.model(session).ok_or_else(|| format!("The entity {id} has no model"))?;
        let mut model = Model::clone(&model);
        model.add_root_bone();
        let mut res = describe_entity(&id, &entity);
        res.insert("model".into(), model.to_json());
        Ok(Value::Object(res))
    };
    field("entities", list(command, "entities").iter().map(describe).collect::<Result<Vec<_>, String>>()?)
}

fn describe_block_state(session: &Session, id: i32, [x, y, z]: [i32; 3], layer: usize) -> Value {
    let pos = BlockPos::new(x, y, z, layer);
    let state = session.baked_plain(id, pos);
    let mut models = Vec::new();
    state.collect_models(session, pos, &mut models);
    let texture = state.default_texture();
    let flags = &state.flags;
    json!({
        "x": x,
        "y": y,
        "z": z,
        "layer": layer,
        "id": id,
        "name": &*state.name,
        // The other programs know this as a signed number.
        "occludes": state.occludes as i32,
        "transparentOcclusion": flags.transparent_occlusion,
        "leavesOcclusion": flags.leaves_occlusion,
        "detailedOcclusion": flags.detailed_occlusion,
        "individualBlocks": flags.individual_blocks,
        "liquid": flags.liquid,
        "caveBlock": flags.cave_block,
        "randomOffset": flags.random_offset,
        "randomYOffset": flags.random_y_offset,
        "air": state.air,
        "doubleSided": flags.double_sided,
        "randomAnimationXZOffset": flags.random_animation_xz_offset,
        "randomAnimationYOffset": flags.random_animation_y_offset,
        "lodNoUVScale": flags.lod_no_uv_scale,
        "lodNoScale": flags.lod_no_scale,
        "lodPriority": flags.lod_priority,
        "separateMeshForBlock": flags.separate_mesh,
        "tint": state.tint.as_ref().map(|t| t.to_json()),
        "models": models.iter().map(|m| m.to_json()).collect::<Vec<_>>(),
        "defaultTexture": { "texture": texture.texture, "applyTint": texture.apply_tint },
    })
}

pub fn get_baked_block_state(system: &mut CommandSystem, command: &Value) -> Answer {
    let session = &system.app.session;
    let describe = |id: i32, request: &Value| {
        let layer = request.get_i32("layer").and_then(|l| usize::try_from(l).ok()).unwrap_or(0);
        describe_block_state(session, id, position(request), layer)
    };
    let by_id = |request: &Value| describe(request.get_i32("id").or_else(|| request.i32()).unwrap_or(0), request);
    let by_name = |request: &Value| {
        let name = with_namespace(&request.get_text("name").or_else(|| request.text()).unwrap_or_default());
        let mut properties = request.get_object("properties").map(Compound::from_json).unwrap_or_default();
        if let Some(defaults) = session.translations.java_defaults.for_block(&name) {
            let mut all = defaults.clone();
            all.extend_from(&properties);
            properties = all;
        }
        describe(session.blocks.id(session, &name, &properties, i32::MAX), request)
    };
    let mut states: Vec<Value> = list(command, "blockIds").iter().map(by_id).collect();
    states.extend(list(command, "blockNames").iter().map(by_name));
    if session.world.is_some() {
        states.extend(list(command, "blockLocations").iter().map(|location| {
            at_layers(session, location, |id, position, layer| describe_block_state(session, id, position, layer))
        }));
    }
    field("blockStates", states)
}

pub fn chunk_preview(system: &mut CommandSystem, command: &Value) -> Answer {
    let session = &system.app.session;
    let chunks = if session.world.is_some() { list(command, "chunks") } else { &[] };
    match preview::previews(session, chunks) {
        Value::Object(answer) => Ok(answer),
        _ => nothing(),
    }
}
