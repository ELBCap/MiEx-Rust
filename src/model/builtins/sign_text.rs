//! The generators for text, in particular that on signs.

use super::generators::Arguments;
use super::part::array_color;
use crate::color::Color;
use crate::export::text::{add_text, parse_component, Font, TextOptions};
use crate::expression::{Env, Error, Value};
use crate::math::Vec3;
use crate::model::{Model, ShadingMode};
use crate::util::json::Value as Json;
use crate::util::with_namespace;
use std::sync::Arc;

/// The outline of black text.
const DEFAULT_GLOW: i32 = 0xF0EBCC;
const LINES: usize = 4;

/// The colours of dyed text and of its outline.
pub fn dye_colors(name: &str) -> Option<(Color, Color)> {
    let (text, glow) = match name {
        "white" => (0xFFFFFF, 0x666666),
        "orange" => (0xFF681F, 0x66290C),
        "magenta" => (0xFF00FF, 0x660066),
        "light_blue" => (0x9AC0CD, 0x3D4C52),
        "yellow" => (0xFFFF00, 0x666600),
        "lime" => (0xBFFF00, 0x4C6600),
        "pink" => (0xFF69B4, 0x662A48),
        "gray" => (0x808080, 0x333333),
        "light_gray" => (0xD3D3D3, 0x545454),
        "cyan" => (0x00FFFF, 0x006666),
        "purple" => (0xA020F0, 0x400C60),
        "blue" => (0x0000FF, 0x000066),
        "brown" => (0x8B4513, 0x371B07),
        "green" => (0x00FF00, 0x006600),
        "red" => (0xFF0000, 0x660000),
        "black" => (0x000000, DEFAULT_GLOW),
        _ => return None,
    };
    Some((Color::from_rgb(text), Color::from_rgb(glow)))
}

fn font<'a>(args: &'a Arguments, env: &mut Env<'a>) -> Result<Arc<Font>, Error> {
    let name = args.text(env, "font")?.map_or("minecraft:default".to_owned(), |name| with_namespace(&name));
    env.session.font(&name).ok_or_else(|| format!("there is no font {name}").into())
}

fn shading<'a>(args: &'a Arguments, env: &mut Env<'a>) -> Result<Option<ShadingMode>, Error> {
    Ok(args.text(env, "shadingMode")?.map(|name| ShadingMode::from_name(&name)))
}

fn component(text: &Value) -> Result<Json, Error> {
    if text.is_container() {
        return Ok(text.to_tag().map_or(Json::Null, |tag| tag.to_json()));
    }
    Ok(parse_component(&text.as_text()?))
}

/// A colour as `[r, g, b]`, as `{'r': .., 'g': .., 'b': ..}` or as a packed number.
fn color(value: &Value) -> Result<Color, Error> {
    let channels = value.children();
    if ["r", "g", "b"].iter().any(|name| channels.contains_key(*name)) {
        let channel = |name| channels.get(name).map_or(Ok(0.0), Value::as_float);
        return Ok(Color::rgb(channel("r")?, channel("g")?, channel("b")?));
    }
    match array_color(value)? {
        Some(color) => Ok(color),
        None => Ok(Color::from_rgb(value.as_int()? as i32)),
    }
}

pub(super) fn add_text_generator<'a>(
    args: &'a Arguments,
    env: &mut Env<'a>,
    model: &mut Model,
) -> Result<(), Error> {
    let Some(text) = args.get(env, "text")? else { return Ok(()) };
    let text = component(&text)?;
    let font = font(args, env)?;
    let glowing = args.bool(env, "glowing")?.unwrap_or(false);
    let glow = args.get(env, "glowColor")?.map_or(Ok(Color::from_rgb(DEFAULT_GLOW)), |v| color(&v))?;
    let mut number = |name| Ok::<_, Error>(args.float(env, name)?.unwrap_or(0.0));
    let offset = Vec3::new(number("textOffsetX")?, number("textOffsetY")?, number("textOffsetZ")?);
    let (scale, rotate_y) = (number("textScale")?, number("textRotateY")?);
    let options = TextOptions {
        color: args.get(env, "color")?.map_or(Ok(Color::from_rgb(0)), |v| color(&v))?,
        glow: glowing.then_some(glow),
        scale,
        shading: shading(args, env)?.unwrap_or(default_shading(glowing)),
        rotate_y,
        offset,
    };
    add_text(env.session, model, &text, &font, &options);
    Ok(())
}

fn default_shading(glowing: bool) -> ShadingMode {
    if glowing { ShadingMode::Fullbright } else { ShadingMode::Standard }
}

/// The text on one side of a sign.
#[derive(Clone)]
struct Side {
    lines: Vec<Json>,
    color: Color,
    glow: Color,
    glowing: bool,
    outline: bool,
}

impl Side {
    fn set_dye(&mut self, name: &Value) -> Result<(), Error> {
        if let Some((color, glow)) = dye_colors(&name.as_text()?) {
            (self.color, self.glow) = (color, glow);
        }
        Ok(())
    }

    fn set_glowing(&mut self, value: &Value) -> Result<(), Error> {
        if !value.is_null() {
            self.glowing = value.as_int()? > 0;
            self.outline = self.glowing;
        }
        Ok(())
    }

    /// Reads `front_text` or `back_text`.
    fn read_java<'a>(&mut self, env: &mut Env<'a>, side: &Value<'a>) -> Result<(), Error> {
        self.set_dye(&env.member(side, "color")?)?;
        self.set_glowing(&env.member(side, "has_glowing_text")?)?;
        let messages = env.member(side, "messages")?;
        if !messages.is_null() {
            self.lines = messages.children().values().map(component).collect::<Result<_, _>>()?;
        }
        Ok(())
    }

    /// Reads `FrontText` or `BackText`.
    fn read_bedrock<'a>(&mut self, env: &mut Env<'a>, side: &Value<'a>) -> Result<(), Error> {
        let color = env.member(side, "SignTextColor")?;
        if !color.is_null() {
            self.color = Color::from_rgb(color.as_int()? as i32);
            self.glow = self.color;
        }
        self.set_glowing(&env.member(side, "IgnoreLighting")?)?;
        self.outline &= env.member(side, "HideGlowOutline")?.as_int()? == 0;
        let text = env.member(side, "Text")?;
        if !text.is_null() {
            self.lines = text.as_text()?.split('\n').map(Json::from).collect();
        }
        Ok(())
    }
}

/// Reads the text of a sign in any format. The front comes first.
fn read_sides<'a>(env: &mut Env<'a>, state: &Value<'a>) -> Result<[Side; 2], Error> {
    let black = Color::from_rgb(0);
    let glow = Color::from_rgb(DEFAULT_GLOW);
    let mut front = Side { lines: Vec::new(), color: black, glow, glowing: false, outline: false };
    // Until 1.20 signs had one side, with settings that the others can fall back to.
    front.set_dye(&env.member(state, "Color")?)?;
    front.set_glowing(&env.member(state, "GlowingText")?)?;
    let back = front.clone();
    for name in ["Text1", "Text2", "Text3", "Text4"] {
        front.lines.push(component(&env.member(state, name)?)?);
    }
    let mut sides = [front, back];
    for (side, (java, bedrock)) in sides.iter_mut().zip([("front_text", "FrontText"), ("back_text", "BackText")]) {
        let text = env.member(state, java)?;
        if !text.is_null() {
            side.read_java(env, &text)?;
        }
        let text = env.member(state, bedrock)?;
        if !text.is_null() {
            side.read_bedrock(env, &text)?;
        }
    }
    Ok(sides)
}

pub(super) fn add_sign_text<'a>(args: &'a Arguments, env: &mut Env<'a>, model: &mut Model) -> Result<(), Error> {
    let state = match args.get(env, "state")? {
        Some(state) if state.is_container() => state,
        _ => return Ok(()),
    };
    let sides = read_sides(env, &state)?;
    if sides.iter().all(|side| side.lines.iter().all(is_empty)) {
        return Ok(());
    }
    let font = font(args, env)?;
    let shading = shading(args, env)?;
    let mut number = |name| Ok::<_, Error>(args.float(env, name)?.unwrap_or(0.0));
    let (x, y) = (number("textOffsetX")?, number("textOffsetY")?);
    let depths = [number("textOffsetZ")?, number("textOffsetZBack")?];
    let (scale, line_distance) = (number("textScale")?, number("lineDistance")?);
    for ((side, z), rotate_y) in sides.iter().zip(depths).zip([0.0, 180.0]) {
        let mut options = TextOptions {
            color: side.color,
            glow: side.outline.then_some(side.glow),
            scale,
            shading: shading.unwrap_or(default_shading(side.glowing)),
            rotate_y,
            offset: Vec3::ZERO,
        };
        for (i, line) in side.lines.iter().take(LINES).enumerate() {
            options.offset = Vec3::new(x, y + line_distance * (2.0 - i as f32), z);
            add_text(env.session, model, line, &font, &options);
        }
    }
    Ok(())
}

fn is_empty(line: &Json) -> bool {
    match line {
        Json::Null => true,
        Json::String(text) => text.is_empty(),
        _ => false,
    }
}
