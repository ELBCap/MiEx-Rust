//! Turns text components, as found on signs, into quads with the glyphs of a font.

use crate::color::Color;
use crate::image::Image;
use crate::math::Vec3;
use crate::model::{Direction, FaceData, Model, ModelFace, ShadingMode, TexId};
use crate::pack::PackData;
use crate::session::Session;
use crate::util::json::{self, JsonExt, ObjectExt, Value};
use crate::util::{log, with_namespace};
use rustc_hash::FxHashMap;
use std::sync::OnceLock;

/// Glyphs are designed on a grid in which a character is eight pixels high.
const PIXEL: f32 = 1.0 / 8.0;
const LINE_DISTANCE: f32 = 10.0 * PIXEL;

/// One character of a font. Sizes are relative to the usual height of a character.
#[derive(Clone, Debug, PartialEq)]
struct Glyph {
    /// `None` for characters that only take up space.
    texture: Option<TexId>,
    width: f32,
    height: f32,
    /// From the baseline to the top.
    ascent: f32,
    /// `[u, v, width, height]` as fractions of the texture.
    uv: [f32; 4],
}

enum Provider {
    Bitmap { file: String, height: f32, ascent: f32, rows: Vec<Vec<char>> },
    Space(Vec<(char, f32)>),
    Reference(String),
}

/// A font of a resource pack. The glyphs are read when they are needed for the first time,
/// because they can come from any pack.
pub struct Font {
    providers: Vec<Provider>,
    glyphs: OnceLock<FxHashMap<char, Glyph>>,
}

impl Font {
    pub fn from_java(value: &Value) -> Self {
        let providers = value.get_array("providers").into_iter().flatten().filter_map(Provider::from_java);
        Self { providers: providers.collect(), glyphs: OnceLock::new() }
    }

    fn glyph(&self, data: &PackData, c: char) -> Option<&Glyph> {
        let glyphs = self.glyphs.get_or_init(|| {
            let mut res = FxHashMap::default();
            self.collect(data, &mut Vec::new(), &mut res);
            res
        });
        glyphs.get(&c)
    }

    /// Adds the glyphs of all providers. The first one that has a character wins.
    fn collect(&self, data: &PackData, visited: &mut Vec<String>, out: &mut FxHashMap<char, Glyph>) {
        for provider in &self.providers {
            match provider {
                Provider::Bitmap { file, height, ascent, rows } => read_bitmap(data, file, *height, *ascent, rows, out),
                Provider::Space(advances) => {
                    for (c, width) in advances {
                        let glyph = Glyph { texture: None, width: *width, height: 0.0, ascent: 0.0, uv: [0.0; 4] };
                        out.entry(*c).or_insert(glyph);
                    }
                }
                Provider::Reference(id) if !visited.contains(id) => {
                    visited.push(id.clone());
                    if let Some(font) = data.font(id) {
                        font.collect(data, visited, out);
                    }
                }
                Provider::Reference(_) => {}
            }
        }
    }
}

impl Provider {
    fn from_java(value: &Value) -> Option<Self> {
        let only_if = |option| value.field("filter").and_then(|f| f.get_bool(option)).unwrap_or(false);
        if only_if("uniform") || only_if("jp") {
            return None;
        }
        Some(match value.get_text("type")?.as_str() {
            "bitmap" => Self::Bitmap {
                file: with_namespace(value.get_text("file")?.trim_end_matches(".png")),
                height: value.get_f32("height").unwrap_or(8.0) * PIXEL,
                ascent: value.get_f32("ascent").unwrap_or(7.0) * PIXEL,
                rows: value.get_array("chars")?.iter().filter_map(|r| Some(r.text()?.chars().collect())).collect(),
            },
            "space" => {
                let advances = value.get_object("advances")?.iter();
                Self::Space(advances.filter_map(|(k, v)| Some((k.chars().next()?, v.f32()? * PIXEL))).collect())
            }
            "reference" => Self::Reference(with_namespace(&value.get_text("id")?)),
            _ => return None,
        })
    }
}

fn read_bitmap(
    data: &PackData,
    file: &str,
    height: f32,
    ascent: f32,
    rows: &[Vec<char>],
    out: &mut FxHashMap<char, Glyph>,
) {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0) as u32;
    let Some(path) = data.texture(file).filter(|_| columns > 0) else { return };
    let image = match Image::read(&path) {
        Ok(image) => image,
        Err(e) => return log::warn(format_args!("Could not read the font {}: {e}", path.display())),
    };
    let (cell_width, cell_height) = (image.width / columns, image.height / rows.len() as u32);
    let (columns, row_count) = (columns as f32, rows.len() as f32);
    for (j, row) in rows.iter().enumerate() {
        for (i, c) in row.iter().enumerate().filter(|(_, c)| **c != '\0') {
            let (left, top) = (i as u32 * cell_width, j as u32 * cell_height);
            let is_used = |x: &u32| (0..cell_height).any(|y| image.get(left + x, top + y)[3] != 0);
            let Some(last) = (0..cell_width).rev().find(is_used) else { continue };
            let width = (last + 1) as f32 / cell_width as f32;
            let uv = [i as f32 / columns, j as f32 / row_count, width / columns, 1.0 / row_count];
            out.entry(*c).or_insert(Glyph { texture: Some(TexId::new(file)), width, height, ascent, uv });
        }
    }
}

// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum TextColor {
    #[default]
    Default,
    /// The character of a formatting code.
    Code(char),
    Rgb(i32),
}

impl TextColor {
    fn from_name(name: &str) -> Option<Self> {
        const NAMES: [&str; 16] = [
            "black", "dark_blue", "dark_green", "dark_aqua", "dark_red", "dark_purple", "gold", "gray", "dark_gray",
            "blue", "green", "aqua", "red", "light_purple", "yellow", "white",
        ];
        if let Some(hex) = name.strip_prefix('#') {
            return i32::from_str_radix(hex, 16).ok().filter(|_| hex.len() == 6).map(Self::Rgb);
        }
        let index = NAMES.iter().position(|n| n.eq_ignore_ascii_case(name))?;
        char::from_digit(index as u32, 16).map(Self::Code)
    }

    /// The colour itself or that of the glow around it.
    fn resolve(self, glow: bool, default: Color) -> Color {
        let (rgb, glow_rgb) = match self {
            Self::Default => return default,
            Self::Rgb(rgb) => {
                let mut color = Color::from_rgb(rgb);
                if glow {
                    color.scale(0.5);
                }
                return color;
            }
            Self::Code(code) => match code {
                '0' => (0x000000, 0xF0EBCC),
                '1' => (0x0000AA, 0x000066),
                '2' => (0x00AA00, 0x006600),
                '3' => (0x00AAAA, 0x006666),
                '4' => (0xAA0000, 0x660000),
                '5' => (0xAA00AA, 0x660066),
                '6' => (0xFFAA00, 0x664400),
                '7' => (0xAAAAAA, 0x333333),
                '8' => (0x555555, 0x222222),
                '9' => (0x5555FF, 0x222266),
                'a' => (0x55FF55, 0x226622),
                'b' => (0x55FFFF, 0x226666),
                'c' => (0xFF5555, 0x662222),
                'd' => (0xFF55FF, 0x662266),
                'e' => (0xFFFF55, 0x666622),
                'f' => (0xFFFFFF, 0x666666),
                'g' => (0xDDD605, 0x223202),
                'h' => (0xE3D4D1, 0x513130),
                'i' => (0xCECACA, 0x454545),
                'j' => (0x443A3B, 0x111214),
                'p' => (0xDEB12D, 0x444004),
                'q' => (0x47A036, 0x123012),
                's' => (0x2CBAA8, 0x043333),
                't' => (0x21497B, 0x011224),
                'u' => (0x9A5CC6, 0x342442),
                _ => return default,
            },
        };
        Color::from_rgb(if glow { glow_rgb } else { rgb })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Style {
    color: TextColor,
    bold: bool,
    italic: bool,
    underlined: bool,
    strikethrough: bool,
}

/// Reads the text of a sign, which is either a component written as JSON or just text.
pub fn parse_component(text: &str) -> Value {
    let is_json = text.starts_with(['{', '[']) || (text.len() > 1 && text.starts_with('"') && text.ends_with('"'));
    let parsed = if is_json { json::parse(text).ok() } else { None };
    parsed.unwrap_or_else(|| Value::from(text))
}

const MAX_COMPONENT_DEPTH: u32 = 32;

/// Splits a component into characters with their style. Formatting codes inside the text are
/// applied.
fn characters(data: &PackData, component: &Value, parent: Style, depth: u32, out: &mut Vec<(char, Style)>) {
    if depth > MAX_COMPONENT_DEPTH {
        return;
    }
    let mut style = parent;
    match component {
        Value::Array(parts) => {
            // The others inherit from the first one.
            let Some((first, others)) = parts.split_first() else { return };
            characters(data, first, parent, depth + 1, out);
            let style = own_style(first, parent);
            others.iter().for_each(|part| characters(data, part, style, depth + 1, out));
        }
        Value::Object(object) => {
            style = own_style(component, parent);
            let translate = || data.localisation(&object.get_text("translate")?, None);
            if let Some(text) = object.get_text("text").or_else(translate).or_else(|| object.get_text("fallback")) {
                formatted(&text, style, out);
            }
            for part in object.get_array("extra").into_iter().flatten() {
                characters(data, part, style, depth + 1, out);
            }
        }
        value => formatted(&value.text().unwrap_or_default(), style, out),
    }
}

fn own_style(component: &Value, parent: Style) -> Style {
    let flag = |name, inherited| match component.field(name) {
        Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v > 0.0),
        Some(value) => value.boolean().unwrap_or(inherited),
        None => inherited,
    };
    Style {
        color: component.get_text("color").and_then(|c| TextColor::from_name(&c)).unwrap_or(parent.color),
        bold: flag("bold", parent.bold),
        italic: flag("italic", parent.italic),
        underlined: flag("underlined", parent.underlined),
        strikethrough: flag("strikethrough", parent.strikethrough),
    }
}

/// Handles codes such as `§c`, `§l`, `§!l` (the opposite) and `§#rrggbb`.
fn formatted(text: &str, base: Style, out: &mut Vec<(char, Style)>) {
    let mut style = base;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '§' {
            out.push((c, style));
            continue;
        }
        let Some(mut code) = chars.next() else { break };
        let enable = code != '!';
        if !enable {
            let Some(next) = chars.next() else { break };
            code = next;
        }
        match code {
            'l' => style.bold = enable,
            'm' => style.strikethrough = enable,
            'n' => style.underlined = enable,
            'o' => style.italic = enable,
            'r' => style = base,
            '#' => {
                let hex: String = chars.by_ref().take(6).collect();
                let color = i32::from_str_radix(&hex, 16).map_or(style.color, TextColor::Rgb);
                style = Style { color, ..Style::default() };
            }
            code => style = Style { color: TextColor::Code(code), ..Style::default() },
        }
    }
}

/// How and where to write a text.
#[derive(Clone, Copy, Debug)]
pub struct TextOptions {
    pub color: Color,
    /// The colour of the outline of glowing text.
    pub glow: Option<Color>,
    /// The height of a character.
    pub scale: f32,
    pub shading: ShadingMode,
    /// Degrees around the Y axis, applied before the offset.
    pub rotate_y: f32,
    /// The centre of the upper edge of the first line.
    pub offset: Vec3,
}

/// Adds a text to a model. Its lines are centred.
pub fn add_text(session: &Session, model: &mut Model, component: &Value, font: &Font, options: &TextOptions) {
    /// The offsets of the copies that together form the outline.
    const OUTLINE: [[f32; 3]; 8] = [
        [-PIXEL, -PIXEL, -0.05],
        [0.0, -PIXEL, -0.052],
        [PIXEL, -PIXEL, -0.054],
        [-PIXEL, PIXEL, -0.056],
        [0.0, PIXEL, -0.058],
        [PIXEL, PIXEL, -0.06],
        [-PIXEL, 0.0, -0.062],
        [PIXEL, 0.0, -0.064],
    ];
    let mut text = Vec::new();
    characters(session, component, Style::default(), 0, &mut text);
    let mut faces = Vec::new();
    layout(session, &text, font, options, &Pass { offset: [0.0; 3], glow: false, color: options.color }, &mut faces);
    if let Some(color) = options.glow {
        for offset in OUTLINE {
            layout(session, &text, font, options, &Pass { offset, glow: true, color }, &mut faces);
        }
    }
    let mut textures: Vec<(TexId, TexId)> = Vec::new();
    for mut face in faces {
        if options.rotate_y != 0.0 {
            face.rotate([0.0, options.rotate_y, 0.0], [0.0; 3], false);
        }
        face.translate(options.offset);
        let known = textures.iter().find(|(texture, _)| *texture == face.texture);
        face.texture = known.map(|(_, key)| *key).unwrap_or_else(|| {
            let mut name = face.texture.name().to_owned();
            if options.glow.is_some() {
                name = name.replacen("font/", "font/glowing/", 1);
            }
            let key = font_variable(model, &name);
            textures.push((face.texture, key));
            key
        });
        model.push_face(face);
    }
}

/// The variable of the model that stands for a texture of a font.
fn font_variable(model: &mut Model, texture: &str) -> TexId {
    let existing = model.textures.iter().map(|(key, _)| *key).find(|key| model.texture(*key) == texture);
    existing.unwrap_or_else(|| {
        let key = format!("#font_{}", model.textures.len());
        model.add_texture(&key, texture);
        TexId::new(&key)
    })
}

/// One of the copies of a text that are drawn on top of each other.
struct Pass {
    offset: [f32; 3],
    glow: bool,
    /// For text without a colour of its own.
    color: Color,
}

fn layout(
    data: &PackData,
    text: &[(char, Style)],
    font: &Font,
    options: &TextOptions,
    pass: &Pass,
    out: &mut Vec<ModelFace>,
) {
    let start = out.len();
    let mut line_start = start;
    let (mut x, mut y) = (0.0, 0.0);
    let center = |faces: &mut [ModelFace], width: f32| {
        faces.iter_mut().for_each(|f| f.translate(Vec3::new(-width / 2.0, 0.0, 0.0)));
    };
    let bar = font.glyph(data, '_');
    for (c, style) in text {
        if *c == '\n' {
            center(&mut out[line_start..], x);
            line_start = out.len();
            x = 0.0;
            y -= LINE_DISTANCE;
            continue;
        }
        let Some(glyph) = font.glyph(data, *c) else { continue };
        if x != 0.0 {
            x += PIXEL;
        }
        if glyph.texture.is_some() {
            let color = style.color.resolve(pass.glow, pass.color);
            let mut quad = |glyph: &Glyph, x, y, z| out.push(glyph.face([x, y, z], color, style.italic, options.shading));
            quad(glyph, x, y, 0.0);
            let mut line = Glyph { width: glyph.width + PIXEL, ..bar.unwrap_or(glyph).clone() };
            let line_x = x - PIXEL / 2.0;
            if style.bold {
                x += PIXEL;
                line.width += PIXEL;
                quad(glyph, x, y, 0.01);
            }
            if style.underlined && bar.is_some() {
                quad(&line, line_x, y - 2.0 * PIXEL, 0.02);
            }
            if style.strikethrough && bar.is_some() {
                quad(&line, line_x, y + 4.0 * PIXEL, 0.02);
            }
        }
        x += glyph.width;
    }
    center(&mut out[line_start..], x);
    let scale = Vec3::new(options.scale, options.scale, 1.0);
    for face in &mut out[start..] {
        face.translate(Vec3::from_array(pass.offset) - Vec3::new(0.0, 1.0, 0.0));
        face.scale(scale, Vec3::ZERO);
    }
}

impl Glyph {
    fn face(&self, [x, y, z]: [f32; 3], color: Color, italic: bool, shading: ShadingMode) -> ModelFace {
        let [u, v, w, h] = self.uv;
        let data = FaceData {
            texture: self.texture,
            uv: Some([u, v, u + w, v + h].map(|v| v * 16.0)),
            ..FaceData::default()
        };
        let top = y + self.ascent;
        let bounds = [x, top - self.height, z, x + self.width, top, z];
        let mut face = ModelFace::from_box(bounds, Direction::South, &data, false, shading);
        face.set_color(color);
        if italic {
            let bottom = self.ascent - self.height;
            for (point, height) in face.points.iter_mut().zip([bottom, bottom, self.ascent, self.ascent]) {
                point[0] += height * 2.0 * PIXEL - PIXEL;
            }
        }
        face
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::AppOptions;
    use crate::util::json::json;
    use crate::util::progress::Progress;
    use std::sync::Arc;

    fn session() -> Session {
        let data = PackData::load(Arc::new(AppOptions::from_env()), Vec::new(), &Progress::default());
        Session::new(Arc::new(data), None)
    }

    fn styled(component: &Value) -> Vec<(char, Style)> {
        let mut res = Vec::new();
        characters(&session(), component, Style::default(), 0, &mut res);
        res
    }

    #[test]
    fn parts_inherit_their_style() {
        let text = styled(&json!([{"text": "a", "color": "red", "bold": 1}, {"text": "b", "bold": false}, "c"]));
        let red = TextColor::Code('c');
        assert_eq!(text[0], ('a', Style { color: red, bold: true, ..Style::default() }));
        assert_eq!(text[1], ('b', Style { color: red, ..Style::default() }));
        assert_eq!(text[2], ('c', text[0].1));
    }

    #[test]
    fn applies_formatting_codes() {
        let text = styled(&json!("§lx§!ly§#102030z§rw§"));
        assert!(text[0].1.bold && !text[1].1.bold);
        assert_eq!(text[2], ('z', Style { color: TextColor::Rgb(0x102030), ..Style::default() }));
        assert_eq!(text[3], ('w', Style::default()));
        assert_eq!(text.len(), 4);
    }

    #[test]
    fn components_can_be_plain_text() {
        assert_eq!(parse_component(r#""""#), json!(""));
        assert_eq!(parse_component(r#"{"text":"a"}"#), json!({"text": "a"}));
        assert_eq!(parse_component("[broken"), json!("[broken"));
        assert_eq!(parse_component("\""), json!("\""));
    }

    #[test]
    fn lines_are_centred_and_glow_adds_an_outline() {
        let glyph = Glyph { texture: Some(TexId::new("a:font/x")), width: 0.5, height: 1.0, ascent: 0.875, uv: [0.0; 4] };
        let font = Font { providers: Vec::new(), glyphs: OnceLock::from(FxHashMap::from_iter([('x', glyph)])) };
        let mut options = TextOptions {
            color: Color::WHITE,
            glow: None,
            scale: 2.0,
            shading: ShadingMode::Standard,
            rotate_y: 0.0,
            offset: Vec3::ZERO,
        };
        let mut model = Model::new("test", false);
        add_text(&session(), &mut model, &json!("xx\nx"), &font, &options);
        assert_eq!(model.faces.len(), 3);
        assert_eq!(model.bounding_box()[0], -1.125);
        assert_eq!(model.faces[2].points[0], [-0.5, -4.75, 0.0]);
        options.glow = Some(Color::WHITE);
        add_text(&session(), &mut model, &json!("x"), &font, &options);
        assert_eq!(model.faces.len(), 12);
        assert_eq!(model.texture(model.faces[11].texture), "a:font/glowing/x");
        assert_eq!(model.textures.len(), 2);
    }
}
