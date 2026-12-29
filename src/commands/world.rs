//! Commands about worlds and exports.

use super::packs::done;
use super::{field, list, message, nothing, path_text, position, switch, Answer, CommandSystem};
use crate::app::WorldPacks;
use crate::entity::Entity;
use crate::launcher::Launcher;
use crate::map::{HeightRange, MapRenderer};
use crate::pack::biome::Biome;
use crate::session::Session;
use crate::util::intern;
use crate::util::json::{json, number, JsonExt, Object, ObjectExt, Value};
use crate::world::ChunkData;
use rayon::prelude::*;
use std::path::PathBuf;
use std::sync::Arc;

pub fn get_worlds(system: &mut CommandSystem, _: &Value) -> Answer {
    let worlds = system.app.launchers.iter().flat_map(Launcher::worlds);
    let worlds = worlds.map(|w| json!({ "name": w.name, "path": path_text(&w.folder), "launcher": w.launcher }));
    field("worlds", worlds.collect::<Vec<_>>())
}

pub fn load_world(system: &mut CommandSystem, command: &Value) -> Answer {
    let packs = if switch(command, "loadWorldResourcePacks") {
        WorldPacks::Load { new_pack: command.get_text("worldResourcePackName") }
    } else {
        WorldPacks::Ignore
    };
    let folder = system.app.find_world(&command.get_text("world").unwrap_or_default());
    done(system.app.load_world(&folder, &packs, &system.progress))
}

pub fn load_dimension(system: &mut CommandSystem, command: &Value) -> Answer {
    done(system.app.load_dimension(&command.get_text("dimension").unwrap_or_default()))
}

pub fn get_world(system: &mut CommandSystem, _: &Value) -> Answer {
    let Some(world) = &system.app.session.world else { return field("world", json!({})) };
    let players = system.app.players().into_iter().map(|player| {
        json!({
            "uuid": player.uuid,
            "name": player.name,
            "dimension": player.dimension,
            "x": player.position[0],
            "y": player.position[1],
            "z": player.position[2],
            "data": player.data.to_json(),
        })
    });
    let bounds = world.chunks.region_bounds().map_or([0; 4], |(min, max)| [min.0, min.1, max.0, max.1]);
    field(
        "world",
        json!({
            "path": path_text(&world.folder),
            "dimension": world.dimension,
            "dimensions": world.source.dimensions(),
            "version": world.source.data_version(),
            "worldBounds": bounds.map(|region| region * 512),
            "players": players.collect::<Vec<_>>(),
        }),
    )
}

/// The start and end of an object that describes something at a position in the world.
struct Located {
    head: Object,
    tail: Object,
}

impl Located {
    fn at(mut self, position: [i32; 3], layer: Option<usize>) -> Value {
        for (axis, value) in ["x", "y", "z"].iter().zip(position) {
            self.head.insert((*axis).into(), value.into());
        }
        if let Some(layer) = layer {
            self.head.insert("layer".into(), layer.into());
        }
        self.anywhere()
    }

    fn anywhere(mut self) -> Value {
        self.head.extend(self.tail);
        Value::Object(self.head)
    }
}

fn block(session: &Session, id: i32) -> Located {
    let block = session.blocks.get(id);
    Located {
        head: Object::from_iter([
            ("id".to_owned(), block.id.into()),
            ("name".to_owned(), (*block.name).into()),
            ("dataversion".to_owned(), block.data_version.into()),
        ]),
        tail: Object::from_iter([("properties".to_owned(), block.properties.to_json())]),
    }
}

/// Asks for the blocks at a position: one if the layer is given, otherwise a list of all layers.
pub fn at_layers(session: &Session, location: &Value, describe: impl Fn(i32, [i32; 3], usize) -> Value) -> Value {
    let position @ [x, y, z] = position(location);
    if let Some(layer) = location.get_i32("layer") {
        let layer = usize::try_from(layer).unwrap_or(0);
        return describe(session.world_block(x, y, z, layer), position, layer);
    }
    let blocks = session.world_blocks(x, y, z);
    blocks.iter().enumerate().map(|(layer, id)| describe(*id, position, layer)).collect()
}

pub fn get_block(system: &mut CommandSystem, command: &Value) -> Answer {
    let session = &system.app.session;
    let ids = list(command, "blockIds").iter().filter_map(JsonExt::i32);
    let mut blocks: Vec<Value> = ids.map(|id| block(session, id).anywhere()).collect();
    if session.world.is_some() {
        blocks.extend(list(command, "blockLocations").iter().map(|location| {
            at_layers(session, location, |id, position, layer| block(session, id).at(position, Some(layer)))
        }));
    }
    field("blocks", blocks)
}

fn biome(session: &Session, id: i32) -> Located {
    let Biome { name, colors } = session.biomes.get(id);
    let colors: Object = colors
        .iter()
        .map(|(map, c)| (intern::resolve(*map).to_owned(), [c.r, c.g, c.b, c.a].into_iter().map(number).collect()))
        .collect();
    Located {
        head: Object::from_iter([("id".to_owned(), id.max(0).into()), ("name".to_owned(), name.as_str().into())]),
        tail: Object::from_iter([("colours".to_owned(), Value::Object(colors))]),
    }
}

pub fn get_biome(system: &mut CommandSystem, command: &Value) -> Answer {
    let session = &system.app.session;
    let mut ids: Vec<i32> = list(command, "biomeIds").iter().filter_map(JsonExt::i32).collect();
    ids.extend(list(command, "biomeNames").iter().filter_map(JsonExt::text).map(|name| session.biome_id(&name)));
    let mut biomes: Vec<Value> = ids.into_iter().map(|id| biome(session, id).anywhere()).collect();
    if session.world.is_some() {
        biomes.extend(list(command, "blockLocations").iter().map(|location| {
            let position @ [x, y, z] = position(location);
            biome(session, session.world_biome(x, y, z)).at(position, None)
        }));
    }
    field("biomes", biomes)
}

/// The parts of a chunk that a command asks for.
struct ChunkParts {
    heightmap: bool,
    image: Option<MapRenderer>,
    blocks: bool,
    biomes: bool,
    entities: bool,
    heights: HeightRange,
}

pub fn get_chunk(system: &mut CommandSystem, command: &Value) -> Answer {
    let session = &system.app.session;
    let bounds = system.app.settings.regions.first().map_or([-64, 320], |r| [r.bounds.min[1], r.bounds.max[1]]);
    let heights = HeightRange { min_y: bounds[0], max_y: bounds[1] };
    let parts = ChunkParts {
        heightmap: switch(command, "heightmap"),
        image: switch(command, "image").then(|| MapRenderer::new(session.clone(), heights)),
        blocks: switch(command, "blocks"),
        biomes: switch(command, "biomes"),
        entities: switch(command, "entities"),
        heights,
    };
    let chunk = |request: &Value| {
        let (x, z) = (request.get_i32("chunkX").unwrap_or(0), request.get_i32("chunkZ").unwrap_or(0));
        Some(parts.describe(session, x, z, &*session.chunk(x, z)?))
    };
    field("chunks", list(command, "chunks").par_iter().filter_map(chunk).collect::<Vec<_>>())
}

impl ChunkParts {
    fn describe(&self, session: &Arc<Session>, x: i32, z: i32, chunk: &ChunkData) -> Value {
        let mut res = json!({ "chunkX": x, "chunkZ": z, "dataversion": chunk.data_version });
        if self.heightmap || self.image.is_some() || self.blocks || self.biomes {
            res["layerCount"] = chunk.layers.len().into();
        }
        if self.heightmap {
            let heights = chunk.heights(self.heights.min_y, self.heights.max_y);
            res["heightmap"] = base64(heights.iter().flat_map(|h| h.to_le_bytes())).into();
        }
        if let Some(renderer) = &self.image {
            let pixels = renderer.render_chunk(chunk);
            // Other programs expect ARGB numbers, which are BGRA bytes.
            res["image"] = base64(pixels.into_iter().flat_map(|[r, g, b, a]| [b, g, r, a])).into();
        }
        if self.blocks || self.biomes {
            res["sections"] = (0..chunk.section_count()).map(|i| self.section(chunk, i)).collect();
        }
        if self.entities {
            res["entities"] = entities(session, x, z).into();
        }
        res
    }

    fn section(&self, chunk: &ChunkData, index: usize) -> Value {
        let mut res = json!({ "sectionY": chunk.section_offset + index as i32 });
        if self.blocks {
            let blocks = chunk.layers.iter().map(|layer| match &layer[index] {
                section if section.is_air() => String::new(),
                section => base64((0..crate::world::chunk::SECTION_BLOCKS).flat_map(|i| section.get(i).to_le_bytes())),
            });
            res["blocks"] = blocks.collect();
        }
        if self.biomes {
            let ids = chunk.biomes.get(index).and_then(Option::as_ref);
            res["biomes"] = ids.map_or(String::new(), |ids| base64(ids.iter().flat_map(|id| id.to_le_bytes()))).into();
        }
        res
    }
}

fn entities(session: &Session, x: i32, z: i32) -> Vec<Value> {
    let entities = session.world_entities((x * 16, z * 16), (x * 16, z * 16)).into_iter();
    let load = |data: crate::nbt::Compound| {
        let id = data.text("id").or_else(|| data.text("identifier"))?;
        Entity::load(session, &id, data)
    };
    entities.filter_map(load).map(|e| Value::Object(describe_entity(&e.id.clone(), &e))).collect()
}

pub fn describe_entity(id: &str, entity: &Entity) -> Object {
    let mut res = Object::new();
    res.insert("id".into(), id.into());
    let [x, y, z] = entity.position;
    let numbers = [
        ("x", x),
        ("y", y),
        ("z", z),
        ("pitch", entity.pitch),
        ("yaw", entity.yaw),
        ("headPitch", entity.head_pitch),
        ("headYaw", entity.head_yaw),
    ];
    res.extend(numbers.map(|(name, value)| (name.to_owned(), number(value))));
    res.insert("data".into(), entity.properties.to_json());
    res
}

fn base64(bytes: impl Iterator<Item = u8>) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = bytes.collect();
    let mut res = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let byte = |i: usize| u32::from(group.get(i).copied().unwrap_or(0));
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        for i in 0..4 {
            let digit = ALPHABET[(bits >> (18 - 6 * i) & 63) as usize];
            res.push(if i <= group.len() { char::from(digit) } else { '=' });
        }
    }
    res
}

pub fn get_export_settings(system: &mut CommandSystem, _: &Value) -> Answer {
    field("settings", system.app.settings.to_json())
}

pub fn apply_export_settings(system: &mut CommandSystem, command: &Value) -> Answer {
    match command.field("settings") {
        Some(settings) => done(system.app.apply_settings(settings, &system.progress)),
        None => nothing(),
    }
}

pub fn export(system: &mut CommandSystem, command: &Value) -> Answer {
    let mut path = command.get_text("path").unwrap_or_default();
    if path.is_empty() {
        return Err("Invalid path".to_owned());
    }
    if !path.ends_with(".usd") {
        path.push_str(".usd");
    }
    let report = system.app.export(&PathBuf::from(path), &system.progress).map_err(|e| e.to_string())?;
    for (kind, names) in report.missing.iter().filter(|(_, names)| !names.is_empty()) {
        message("Missing", &format!("No resource pack has these {kind}: {}", names.join(", ")));
    }
    message("Done", &format!("Exported to {}", path_text(&report.output)));
    nothing()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_base64() {
        let encode = |text: &str| base64(text.bytes());
        assert_eq!([encode(""), encode("f"), encode("fo"), encode("foo")], ["", "Zg==", "Zm8=", "Zm9v"]);
        assert_eq!(base64([0xFB, 0xFF, 0xBF].into_iter()), "+/+/");
    }
}
