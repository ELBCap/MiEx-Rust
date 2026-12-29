//! The formats of Amendments, most of which show a second block inside of the first.

use super::fluid::Fluid;
use super::{glow, merge, part, particle};
use crate::math::{Matrix, Vec3};
use crate::model::custom::{around_center, in_blocks, BuildModel, CustomModel, ModelBuilder, StoredBlock};
use crate::model::{display, Direction, Model};
use crate::nbt::Compound;
use crate::session::Session;
use crate::util::json::{self, Value};
use std::f32::consts::FRAC_PI_2;
use std::sync::Arc;

const MIMIC: &[&str] = &["Mimic"];

#[derive(Debug)]
enum Kind {
    /// A carpet on top of stairs or a slab.
    CarpetOverlay { carpet: Arc<Model> },
    Cauldron { cauldron: Arc<Model>, fluid: Arc<Model> },
    HangingPot { rope: Arc<Model> },
    ToolHook { hook: Arc<Model> },
    WallLantern { support: Arc<Model> },
    WaterloggedLily,
}

pub fn load(session: &Session, name: &str, data: &Value, model: &mut Model) -> Option<CustomModel> {
    let part = |key: &str| part(session, model, data, key);
    let kind = match name {
        "carpet_overlay" => Kind::CarpetOverlay { carpet: part("carpet")? },
        "cauldron" => Kind::Cauldron { cauldron: part("cauldron")?, fluid: part("fluid")? },
        "hanging_pot" => Kind::HangingPot { rope: part("rope")? },
        "tool_hook" => Kind::ToolHook { hook: part("hook")? },
        "wall_lantern" => Kind::WallLantern { support: part("support")? },
        "waterlogged_lily" => Kind::WaterloggedLily,
        _ => return None,
    };
    model.faces.clear();
    match &kind {
        Kind::CarpetOverlay { carpet } => merge(model, carpet),
        Kind::Cauldron { cauldron, .. } => merge(model, cauldron),
        Kind::HangingPot { rope } => merge(model, rope),
        Kind::ToolHook { hook } => merge(model, hook),
        Kind::WallLantern { support } => merge(model, support),
        Kind::WaterloggedLily => {}
    }
    Some(CustomModel::new(kind))
}

/// Blocks that the game draws without a model.
#[derive(Debug)]
enum Entity {
    /// One or two skulls, possibly with a candle on top.
    Skulls,
    CeilingBanner { color: String },
}

pub fn for_block(name: &str) -> Option<CustomModel> {
    if let Some(color) = name.strip_prefix("ceiling_banner_") {
        return Some(CustomModel::new(Entity::CeilingBanner { color: color.to_owned() }));
    }
    name.starts_with("skull_").then(|| CustomModel::new(Entity::Skulls))
}

impl BuildModel for Entity {
    fn build(&self, _base: &Model, out: &mut ModelBuilder) {
        let data = out.properties();
        match self {
            Self::Skulls => {
                let facing = data.str("facing").and_then(Direction::from_name);
                if let Some(mut skull) = read_skull(data, "Skull") {
                    if let Some(rotation) = data.text("rotation") {
                        skull = skull.with("rotation", &rotation);
                    }
                    let height = if facing.is_some() { -4.0 } else { 0.0 };
                    out.add_block_at(&skull, &Matrix::translate(Vec3::new(0.0, height, 0.0)));
                }
                if let Some(skull) = read_skull(data, "SkullUp") {
                    out.add_block_at(&skull, &Matrix::translate(Vec3::new(0.0, 8.0, 0.0)));
                }
                if let Some(candle) = StoredBlock::find(data, &["Candle"]) {
                    add_candle(candle, facing, out);
                }
            }
            Self::CeilingBanner { color } => {
                let facing = data.str("facing").and_then(Direction::from_name).unwrap_or(Direction::North);
                let mut properties = data.clone();
                properties.set_str("facing", facing.name());
                let banner = StoredBlock { name: format!("minecraft:{color}_wall_banner"), properties };
                // Banners on walls hang lower and next to the wall instead of in the middle.
                let height = 0.145_833 + if data.bool("attached") == Some(true) { 0.625 } else { 0.0 };
                let offset = facing.vec() * 0.4375 + Vec3::new(0.0, height, 0.0);
                out.add_block_at(&banner, &Matrix::translate(offset * 16.0));
            }
        }
    }
}

fn read_skull(data: &Compound, name: &str) -> Option<StoredBlock> {
    let mut skull = StoredBlock::find(data, &[&format!("{name}State")])?;
    if let Some(owner) = data.compound(name) {
        skull.properties.extend_from(owner);
    }
    Some(skull)
}

fn add_candle(candle: StoredBlock, facing: Option<Direction>, out: &mut ModelBuilder) {
    let data = out.properties();
    let texture = match candle.name.split_once(':') {
        Some(("minecraft", name)) => name.strip_suffix("_candle").unwrap_or("default").to_owned(),
        Some((_, name)) => name.trim_end_matches("_candle").to_owned(),
        None => String::new(),
    };
    let text = |name: &str, default: &str| data.text(name).unwrap_or_else(|| default.to_owned());
    let candle = candle.with("lit", &text("lit", "false")).with("candles", &text("candles", "1"));
    let turn = |degrees: f32| Matrix::axis_angle(Vec3::new(0.0, 1.0, 0.0), degrees.to_radians());
    let (candle_place, angle) = match facing {
        Some(facing) => {
            let yaw = match facing {
                Direction::West => 90.0,
                Direction::North => 180.0,
                Direction::East => 270.0,
                _ => 0.0,
            };
            let place = Matrix::translate(Vec3::new(0.5, 0.25, 0.5))
                * (turn(180.0 - yaw) * Matrix::translate(Vec3::new(-0.5, 0.25, -0.25)));
            (in_blocks(place), 180.0 - yaw)
        }
        None => {
            let rotation = data.i32("rotation").unwrap_or(0) as f32;
            (Matrix::translate(Vec3::new(0.0, 8.0, 0.0)), -22.5 * rotation)
        }
    };
    out.add_block_at(&candle, &candle_place);

    let texture = format!("amendments:block/skull_candles/{texture}");
    if out.ctx.session.texture(&texture).is_none() {
        return;
    }
    // The wax covers the skull like a hat.
    let half = 4.0 * 1.077;
    let mut wax = Model::new("wax", false);
    wax.add_texture(&texture, &texture);
    let head = [8.0 - half, 4.0 - half, 8.0 - half, 8.0 + half, 4.0 + half, 8.0 + half];
    wax.add_entity_cube(head, [0.0, 0.0, 16.0, 16.0], &texture, 0.0, 0.0, &Direction::ALL);
    let back = if facing.is_some() { 0.25 } else { 0.0 };
    out.add_at(&wax, &around_center(turn(angle) * Matrix::translate(Vec3::new(0.0, 0.0, back))));
}

impl BuildModel for Kind {
    fn build(&self, _base: &Model, out: &mut ModelBuilder) {
        let data = out.properties();
        match self {
            Self::CarpetOverlay { carpet } => {
                if let Some(block) = StoredBlock::find(data, MIMIC) {
                    out.add_block(&block);
                }
                let faces = out.add_placed(carpet);
                let color = StoredBlock::find(data, &["Carpet"]);
                if let Some(color) = color.and_then(|c| out.block_models(&c).first().map(|m| m.texture_of_faces())) {
                    out.paint(faces, color, None);
                }
            }
            Self::Cauldron { cauldron, fluid } => {
                out.add_placed(cauldron);
                match Fluid::read(out.ctx.session, data) {
                    Some(content) => {
                        let faces = out.add_placed(fluid);
                        let texture = match content.kind.as_str() {
                            "potion" | "mushroom_stew" | "beetroot_soup" | "rabbit_stew" | "suspicious_stew" => {
                                format!("amendments:block/{}_cauldron", content.kind)
                            }
                            _ => content.still,
                        };
                        out.paint(faces.clone(), &texture, content.still_tint.as_ref());
                        if content.glows || data.bool("glow_ink") == Some(true) {
                            glow(&mut out.model.faces[faces]);
                        }
                    }
                    // The mod also replaces the cauldrons of the game, whose fluid is always the same.
                    None if !out.ctx.state.name.starts_with("amendments:") => {
                        out.add_placed(fluid);
                    }
                    None => {}
                }
            }
            Self::HangingPot { rope } => {
                if let Some(block) = StoredBlock::find(data, MIMIC) {
                    out.add_block(&block);
                }
                out.add_placed(rope);
            }
            Self::ToolHook { hook } => {
                let up = out.centred(Matrix::translate(Vec3::new(0.0, 0.3125, 0.0)));
                out.add_at(hook, &up);
                add_tool(data, out);
            }
            Self::WallLantern { support } => {
                let lantern = StoredBlock::find(data, &["Lantern", "Mimic"]);
                let faces = out.add_placed(support);
                let Some(lantern) = lantern else { return };
                if let Some(texture) = support_texture(out.ctx.session, &lantern.name) {
                    out.paint(faces, &texture, None);
                }
                let matrix = Matrix::translate(Vec3::new(0.0, 0.125, 0.125))
                    * Matrix::axis_angle(Vec3::new(0.0, 1.0, 0.0), FRAC_PI_2);
                let matrix = out.centred(matrix);
                let special = format!("amendments:block/custom_wall_lanterns/{}", short_name(&lantern.name));
                if super::exists(out.ctx.session, &special) {
                    let model = out.ctx.session.models.get(out.ctx.session, &special, false);
                    out.add_at(&model, &matrix);
                } else {
                    out.add_block_at(&lantern, &matrix);
                }
            }
            Self::WaterloggedLily => {
                let Some(block) = StoredBlock::find(data, MIMIC) else { return };
                // The plant belongs to the surface of the water, which can be in the block above.
                let blocks = if data.bool("extended") == Some(true) { 1.0 } else { 0.0 };
                let offset = Vec3::new(0.0, (blocks - 0.016_625) * 16.0, 0.0);
                out.add_block_at(&block, &Matrix::translate(offset));
            }
        }
    }
}

/// The path of the settings for a block, which only mention the namespace of other mods.
fn short_name(block: &str) -> String {
    match block.split_once(':') {
        Some(("minecraft" | "amendments", path)) => path.to_owned(),
        Some((namespace, path)) => format!("{namespace}/{path}"),
        None => block.to_owned(),
    }
}

/// The texture of the holder of some lanterns, given by a file.
fn support_texture(session: &Session, lantern: &str) -> Option<String> {
    let name = format!("amendments:block/wall_lanterns/{}", short_name(lantern));
    let file = session.resource(&name, "textures", "assets", ".json")?;
    find_name(&json::read_optional(&file)?)
}

/// The first resource name in a file.
fn find_name(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => text.contains(':').then(|| text.clone()),
        Value::Array(items) => items.iter().find_map(find_name),
        Value::Object(items) => items.values().find_map(find_name),
        _ => None,
    }
}

fn add_tool(data: &Compound, out: &mut ModelBuilder) {
    let item = data.list("Items").and_then(|items| items.first()?.as_compound()).or_else(|| data.compound("Item"));
    let Some((item, id)) = item.and_then(|item| Some((item, item.str("id")?))) else { return };
    let session = out.ctx.session;
    let Some(model) = session.item_handler(id, item).and_then(|h| h.model(session, id, item, display::NONE)) else {
        return;
    };
    let digs = ["pickaxe", "axe", "shovel", "hoe"].iter().any(|tool| id.ends_with(tool));
    let offset = Vec3::new(if digs { -0.0625 } else { 0.0 }, 0.0, 1.4 / (16.0 * 0.75));
    let matrix = Matrix::axis_angle(Vec3::new(0.0, 0.0, 1.0), 225f32.to_radians())
        * (Matrix::scale(Vec3::new(0.75, 0.75, 0.75)) * Matrix::translate(offset));
    let matrix = out.centred(matrix);
    out.add_at(&model, &matrix);
}

impl Model {
    /// The texture that the game uses for the particles of a block.
    fn texture_of_faces(&self) -> &'static str {
        match self.faces.first() {
            Some(face) => self.texture(face.texture),
            None => particle(self),
        }
    }
}
