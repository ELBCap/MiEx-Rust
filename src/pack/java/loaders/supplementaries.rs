//! The formats of Supplementaries.

use super::fluid::Fluid;
use super::{books, glow, merge, part};
use crate::color::Color;
use crate::export::text::{add_text, parse_component, TextOptions};
use crate::math::{Matrix, Vec3};
use crate::model::builtins::dye_colors;
use crate::model::custom::{around_center, in_blocks, BuildModel, CustomModel, ModelBuilder, StoredBlock};
use crate::model::{Direction, FaceData, Model, ModelFace, ShadingMode, TexId};
use crate::nbt::{Compound, Tag};
use crate::pack::tints::TintValue;
use crate::session::Session;
use crate::util::json::Value;
use crate::util::with_namespace;
use std::sync::Arc;

const MIMIC: &[&str] = &["Mimic"];

#[derive(Debug)]
enum Kind {
    Blackboard { frame: Arc<Model> },
    BookPile,
    Faucet { model: Arc<Model>, liquid: Arc<Model> },
    FlowerBox { flower_box: Arc<Model> },
    FrameBlock { overlay: Arc<Model> },
    Goblet { model: Arc<Model>, liquid: Arc<Model> },
    RopeBunting,
    RopeKnot { knot: Arc<Model> },
    WaySign,
}

pub fn load(session: &Session, name: &str, data: &Value, model: &mut Model) -> Option<CustomModel> {
    let part = |key: &str| part(session, model, data, key);
    let kind = match name {
        "blackboard" => Kind::Blackboard { frame: part("frame")? },
        "book_pile" => Kind::BookPile,
        "faucet" => Kind::Faucet { model: part("model")?, liquid: part("liquid")? },
        "flower_box" => Kind::FlowerBox { flower_box: part("box")? },
        "frame_block" => Kind::FrameBlock { overlay: part("overlay")? },
        "goblet" => Kind::Goblet { model: part("model")?, liquid: part("liquid")? },
        "rope_bunting" => Kind::RopeBunting,
        "rope_knot" => Kind::RopeKnot { knot: part("knot")? },
        "way_sign" => Kind::WaySign,
        "jar" => {
            let jar = part("model")?;
            model.faces.clear();
            merge(model, &jar);
            return None;
        }
        // `extra_rotation` is a property of elements, which every model may use.
        _ => return None,
    };
    model.faces.clear();
    match &kind {
        Kind::Blackboard { frame } => merge(model, frame),
        Kind::Faucet { model: part, .. } | Kind::Goblet { model: part, .. } => merge(model, part),
        Kind::FlowerBox { flower_box } => merge(model, flower_box),
        Kind::FrameBlock { overlay } => merge(model, overlay),
        Kind::RopeKnot { knot } => merge(model, knot),
        Kind::BookPile | Kind::RopeBunting | Kind::WaySign => {}
    }
    Some(CustomModel::new(kind))
}

/// A block of soap that the game draws without a model.
#[derive(Debug)]
struct Bubble;

pub fn for_block(name: &str) -> Option<CustomModel> {
    (name == "bubble_block").then(|| CustomModel::new(Bubble))
}

impl BuildModel for Bubble {
    fn build(&self, _base: &Model, out: &mut ModelBuilder) {
        let mut model = Model::new("supplementaries:block/bubble_block", false);
        for direction in Direction::ALL {
            let face = ModelFace::from_box([0.0, 0.0, 0.0, 16.0, 16.0, 16.0], direction, &FaceData::default(), false, ShadingMode::Standard);
            model.faces.push(face);
        }
        let faces = out.add(&model);
        // The game moves through the colors of soap with time. This is the one in the middle.
        let color = TintValue::Color(Color::from_rgb(0xD3A4F7));
        out.paint(faces, "supplementaries:block/bubble_block", Some(&color));
    }
}

impl BuildModel for Kind {
    fn build(&self, _base: &Model, out: &mut ModelBuilder) {
        let data = out.properties();
        match self {
            Self::Blackboard { frame } => {
                out.add_placed(frame);
                if let Some(pixels) = read_pixels(data) {
                    add_drawing(&pixels, data.bool("glow") == Some(true), out);
                }
            }
            Self::BookPile => books::build(out),
            Self::Faucet { model, liquid } => {
                out.add_placed(model);
                if let Some(fluid) = Fluid::read(out.ctx.session, data) {
                    let faces = out.add_placed(liquid);
                    out.paint(faces.clone(), &fluid.flowing, fluid.flowing_tint.as_ref());
                    if fluid.glows {
                        glow(&mut out.model.faces[faces]);
                    }
                }
            }
            Self::Goblet { model, liquid } => {
                out.add_placed(model);
                if let Some(fluid) = Fluid::read(out.ctx.session, data) {
                    let faces = out.add_placed(liquid);
                    out.paint(faces.clone(), &fluid.still, fluid.still_tint.as_ref());
                    if fluid.glows {
                        glow(&mut out.model.faces[faces]);
                    }
                }
            }
            Self::FlowerBox { flower_box } => {
                out.add_placed(flower_box);
                for item in items(data) {
                    if let (Some(slot @ 0..=2), Some(id)) = (item.i32("Slot"), item.str("id")) {
                        add_flower(slot as f32, id, out);
                    }
                }
            }
            Self::FrameBlock { overlay } => match StoredBlock::find(data, MIMIC) {
                Some(block) => {
                    out.add_block(&block);
                    out.add_placed(overlay);
                }
                None => {
                    let mut properties = data.clone();
                    properties.remove("Mimic");
                    let empty = StoredBlock { name: out.ctx.state.name.to_string(), properties };
                    out.add_block(&empty.with("has_block", "false"));
                }
            },
            Self::RopeBunting => {
                for item in items(data) {
                    // Slots are numbered like the horizontal directions of the game.
                    let direction = match item.i32("Slot") {
                        Some(0) => Direction::South,
                        Some(1) => Direction::West,
                        Some(2) => Direction::North,
                        Some(3) => Direction::East,
                        _ => continue,
                    };
                    if let Some(color) = bunting_color(item) {
                        add_bunting(direction, &color, out);
                    }
                }
            }
            Self::RopeKnot { knot } => {
                if let Some(block) = StoredBlock::find(data, MIMIC) {
                    out.add_block(&block);
                }
                let mut rope = StoredBlock::from_item("supplementaries:rope").with("knot", "false");
                for side in Direction::ALL.map(Direction::name) {
                    rope = rope.with(side, if data.bool(side) == Some(true) { "true" } else { "false" });
                }
                out.add_block(&rope);
                out.add_placed(knot);
            }
            Self::WaySign => add_way_signs(data, out),
        }
    }
}

fn items(data: &Compound) -> impl Iterator<Item = &Compound> {
    data.list("Items").into_iter().flatten().filter_map(Tag::as_compound)
}

const SIZE: usize = 16;

/// The colours of a drawing. The first index is the column, counted from the left.
fn read_pixels(data: &Compound) -> Option<[[u8; SIZE]; SIZE]> {
    let mut res = [[0; SIZE]; SIZE];
    match data.get("values").or_else(|| data.get("Pixels"))? {
        Tag::ByteArray(values) => {
            for (value, slot) in values.iter().zip(res.iter_mut().flatten()) {
                *slot = *value as u8 & 0xF;
            }
        }
        Tag::LongArray(columns) => {
            for (packed, column) in columns.iter().zip(&mut res) {
                for (i, slot) in column.iter_mut().enumerate() {
                    *slot = (packed >> (i * 4) & 0xF) as u8;
                }
            }
        }
        _ => return None,
    }
    res.iter().flatten().any(|c| *c != 0).then_some(res)
}

/// The colour that a dye has on a map.
const DYES: [i32; 16] = [
    0xFFFFFF, 0xD87F33, 0xB24CD8, 0x6699D8, 0xE5E533, 0x7FCC19, 0xF27FA5, 0x4C4C4C, 0x999999, 0x4C7F99, 0x7F3FB2,
    0x334CB2, 0x664C33, 0x667F33, 0x993333, 0x191919,
];

fn chalk_color(value: u8) -> Color {
    Color::from_rgb(match value {
        0 | 1 => 0xFFFFFF,
        15 => DYES[1],
        other => DYES[usize::from(other) % DYES.len()],
    })
}

fn add_drawing(pixels: &[[u8; SIZE]; SIZE], glowing: bool, out: &mut ModelBuilder) {
    const DEPTH: f32 = 0.6875 * 16.0;
    let mut drawing = Model::new("blackboard", false);
    let textures = ["black", "white"].map(|color| format!("supplementaries:block/blackboard_{color}"));
    textures.iter().for_each(|t| drawing.add_texture(t, t));
    for (column, values) in pixels.iter().enumerate() {
        let (x0, x1) = ((SIZE - 1 - column) as f32, (SIZE - column) as f32);
        let mut top = 0;
        // Pixels of the same colour share a face.
        for run in values.chunk_by(|a, b| a == b) {
            let (y0, y1) = ((SIZE - top - run.len()) as f32, (SIZE - top) as f32);
            top += run.len();
            let points = [[x1, y0, DEPTH], [x0, y0, DEPTH], [x0, y1, DEPTH], [x1, y1, DEPTH]];
            let uvs = points.map(|[x, y, _]| [16.0 - x, y]);
            let is_drawn = run[0] != 0;
            let shading = if glowing && is_drawn { ShadingMode::Fullbright } else { ShadingMode::Standard };
            let texture = TexId::new(&textures[usize::from(is_drawn)]);
            let mut face = ModelFace::from_points(points, uvs, texture, -1, Direction::North, false, shading);
            if is_drawn {
                face.set_color(chalk_color(run[0]));
            }
            drawing.faces.push(face);
        }
    }
    out.add_placed(&drawing);
}

fn scale(value: f32) -> Matrix {
    Matrix::scale(Vec3::new(value, value, value))
}

fn move_by(x: f32, y: f32, z: f32) -> Matrix {
    Matrix::translate(Vec3::new(x, y, z))
}

fn rotate_y(degrees: f32) -> Matrix {
    Matrix::axis_angle(Vec3::new(0.0, 1.0, 0.0), degrees.to_radians())
}

fn add_flower(slot: f32, id: &str, out: &mut ModelBuilder) {
    const TALL: [&str; 7] =
        ["sunflower", "lilac", "rose_bush", "peony", "tall_grass", "large_fern", "pitcher_plant"];
    let session = out.ctx.session;
    let depth = if out.properties().str("face") == Some("wall") { 0.0 } else { -0.3125 };
    let place = move_by(-0.3125, 0.0, depth) * (scale(0.625) * move_by(0.5 + 0.5 * slot, 0.5, 1.0));
    let path = id.rsplit(':').next().unwrap_or(id);
    let special = format!("supplementaries:block/plants/{path}");
    if super::exists(session, &special) {
        let model = session.models.get(session, &special, false);
        // Some of them are for plants of mods that are not installed.
        if model.faces.iter().all(|f| session.texture(model.texture(f.texture)).is_some()) {
            let matrix = out.centred(place * move_by(-0.5, -0.3125, -0.5));
            out.add_at(&model, &matrix);
            return;
        }
    }
    let flower = StoredBlock::from_item(planted(id));
    if !super::block_exists(session, &flower.name) {
        return;
    }
    let small = move_by(-0.5, -0.5, -0.5) * scale(0.6249);
    let lower = out.centred(place * small);
    if TALL.contains(&path) {
        let upper = out.centred(place * (move_by(0.0, 0.625, 0.0) * small));
        out.add_block_at(&flower.clone().with("half", "upper"), &upper);
        out.add_block_at(&flower.with("half", "lower"), &lower);
    } else {
        out.add_block_at(&flower, &lower);
    }
}

/// The block that some items become when they are placed.
fn planted(item: &str) -> &str {
    match item {
        "minecraft:carrot" => "minecraft:carrots",
        "minecraft:potato" => "minecraft:potatoes",
        "minecraft:wheat_seeds" => "minecraft:wheat",
        "minecraft:beetroot_seeds" => "minecraft:beetroots",
        "minecraft:melon_seeds" => "minecraft:melon_stem",
        "minecraft:pumpkin_seeds" => "minecraft:pumpkin_stem",
        "minecraft:sweet_berries" => "minecraft:sweet_berry_bush",
        "minecraft:cocoa_beans" => "minecraft:cocoa",
        "minecraft:torchflower_seeds" => "minecraft:torchflower_crop",
        "minecraft:pitcher_pod" => "minecraft:pitcher_crop",
        other => other,
    }
}

fn bunting_color(item: &Compound) -> Option<String> {
    let name = item.str("id")?.rsplit(':').next()?;
    if let Some(color) = name.strip_prefix("bunting_") {
        return Some(color.to_owned());
    }
    let components = item.compound("components").and_then(|c| c.str("minecraft:base_color"));
    let color = components.or_else(|| item.compound("tag")?.str("Color"));
    (name == "bunting").then(|| color.unwrap_or("white").to_owned())
}

fn add_bunting(direction: Direction, color: &str, out: &mut ModelBuilder) {
    const SIDES: &[Direction] = &Direction::ALL;
    let texture = format!("supplementaries:block/buntings/bunting_{color}");
    let mut model = Model::new("bunting", false);
    model.add_texture(&texture, &texture);
    // The texture is twice as wide as it is high.
    let flag = [4.5, -1.0, 8.0, 11.5, 10.0, 8.0];
    model.add_entity_cube(flag, [0.0, 0.0, 7.0, 11.0], &texture, 0.0, 0.0, &[Direction::North, Direction::South]);
    let (width, height) = (4.0, 1.1);
    let knot = [8.0 - width, 11.0 - height, 8.0 - height, 8.0 + width, 11.0 + height, 8.0 + height];
    model.add_entity_cube(knot, [0.0, 12.0, 10.0, 16.0], &texture, 0.0, 0.0, SIDES);
    let towards = match direction {
        Direction::South => 180.0,
        Direction::West => 90.0,
        Direction::East => -90.0,
        _ => 0.0,
    };
    out.add_at(&model, &around_center(rotate_y(towards) * (move_by(0.0, 0.0, -0.25) * rotate_y(90.0))));
}

fn add_way_signs(data: &Compound, out: &mut ModelBuilder) {
    let post = StoredBlock::find(data, MIMIC);
    let offset = match &post {
        Some(block) if block.name.ends_with("stick") || block.name.ends_with("_rod") => 0.5625,
        Some(_) => 0.625,
        None => 0.0,
    };
    if let Some(block) = &post {
        out.add_block(block);
    }
    for (name, height) in [("SignDown", 0.0), ("SignUp", 0.5)] {
        let sign = data.compound(name).filter(|s| s.bool("Active") == Some(true));
        if let Some(sign) = sign {
            add_way_sign(sign, height, offset, out);
        }
    }
}

fn add_way_sign(sign: &Compound, height: f32, offset: f32, out: &mut ModelBuilder) {
    let session = out.ctx.session;
    let wood = with_namespace(sign.str("WoodType").unwrap_or("oak"));
    let (namespace, wood) = wood.split_once(':').unwrap_or(("minecraft", &wood));
    let folder = if namespace == "minecraft" { String::new() } else { format!("{namespace}/") };
    let model = format!("supplementaries:block/way_signs/{folder}way_sign_{wood}");
    // The signs of woods from other mods are painted while the game starts.
    let model = if super::exists(session, &model) { &model } else { "supplementaries:block/way_signs/way_sign_oak" };
    let is_left = sign.bool("Left") == Some(true);
    let turned = move_by(0.5, 0.5 + height, 0.5) * rotate_y(sign.f32("Yaw").unwrap_or(0.0) - 90.0);
    let flipped = if is_left { Matrix::IDENTITY } else { rotate_y(-180.0) * move_by(0.0, 0.0, -0.3125) };
    let place = turned * (move_by(0.0, 0.0, offset - 0.625) * (flipped * move_by(-0.5, -0.5, -0.25)));
    out.add_at(&session.models.get(session, model, false), &in_blocks(place));

    /// The size of a pixel of the text in blocks.
    const PIXEL: f32 = 0.010_416_667;
    let Some(text) = sign.compound("TextHolder").or(Some(sign)).filter(|t| t.contains("message")) else { return };
    let Some(font) = session.font("minecraft:default") else { return };
    let message = match text.get("message") {
        Some(Tag::List(lines)) => lines.first(),
        other => other,
    };
    let message = match message {
        Some(Tag::String(text)) => parse_component(text),
        Some(tag) => tag.to_json(),
        None => return,
    };
    let Some((color, outline)) = dye_colors(text.str("color").unwrap_or("black")) else { return };
    let glowing = text.bool("has_glowing_text") == Some(true);
    let options = TextOptions {
        color,
        glow: glowing.then_some(outline),
        scale: 8.0 * PIXEL * 16.0,
        shading: if glowing { ShadingMode::Fullbright } else { ShadingMode::Standard },
        rotate_y: 0.0,
        offset: Vec3::new(0.0, 4.0 * PIXEL * 16.0, 0.0),
    };
    let mut model = Model::new("way_sign_text", false);
    add_text(session, &mut model, &message, &font, &options);
    let side = if is_left { -0.03125 } else { 0.03125 };
    out.add_at(&model, &in_blocks(turned * move_by(side, 0.28125 - 0.5, offset - 0.4325)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_drawings_of_all_versions() {
        let mut data = Compound::new();
        let mut columns = vec![0; SIZE];
        columns[2] = 0xF << 12;
        data.insert("Pixels", Tag::LongArray(columns));
        let old = read_pixels(&data).unwrap();
        assert_eq!(old[2][3], 15);
        let mut values = vec![0; 1024];
        values[2 * SIZE + 3] = 15;
        data = Compound::new();
        data.insert("values", Tag::ByteArray(values));
        assert_eq!(read_pixels(&data), Some(old));
        data.insert("values", Tag::ByteArray(vec![0; 1024]));
        assert_eq!(read_pixels(&data), None);
    }
}
