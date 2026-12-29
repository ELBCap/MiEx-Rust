use super::value::Error;
use super::{Env, Value};
use crate::color::Color;
use crate::model::baked::BlockPos;
use std::rc::Rc;

/// A group of functions that code can refer to by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Math,
    Dict,
    Block,
    Value,
    Textures,
}

impl Class {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "Math" => Self::Math,
            "Dict" => Self::Dict,
            "Block" => Self::Block,
            "Value" => Self::Value,
            "Textures" => Self::Textures,
            _ => return None,
        })
    }
}

/// A function that is built into the language.
#[derive(Clone, Copy, Debug)]
pub enum Native {
    Math(fn(f64) -> f64),
    Math2(fn(f64, f64) -> f64),
    Abs,
    Clamp,
    Max,
    Min,
    DictLength,
    DictHasKey,
    DictKeys,
    BlockRelative,
    BlockHasTag,
    TypeOf,
    PlayerTexture,
    DyeColor,
    IntToRgb,
    ListLength,
    Text(TextFunction),
}

#[derive(Clone, Copy, Debug)]
pub enum TextFunction {
    Length,
    StartsWith,
    EndsWith,
    Equals,
    EqualsIgnoreCase,
    Contains,
    ContainsIgnoreCase,
    IndexOf,
    LastIndexOf,
    Replace,
    Substring,
    ToLowerCase,
    ToUpperCase,
}

impl Native {
    pub fn of_class(class: Class, name: &str) -> Option<Self> {
        Some(match (class, name) {
            (Class::Math, "abs") => Self::Abs,
            (Class::Math, "clamp") => Self::Clamp,
            (Class::Math, "max") => Self::Max,
            (Class::Math, "min") => Self::Min,
            (Class::Math, "acos") => Self::Math(f64::acos),
            (Class::Math, "asin") => Self::Math(f64::asin),
            (Class::Math, "atan") => Self::Math(f64::atan),
            (Class::Math, "ceil") => Self::Math(f64::ceil),
            (Class::Math, "cos") => Self::Math(f64::cos),
            (Class::Math, "cosh") => Self::Math(f64::cosh),
            (Class::Math, "exp") => Self::Math(f64::exp),
            (Class::Math, "floor") => Self::Math(f64::floor),
            (Class::Math, "log") => Self::Math(f64::ln),
            (Class::Math, "log10") => Self::Math(f64::log10),
            (Class::Math, "round") => Self::Math(|v| (v + 0.5).floor()),
            (Class::Math, "signum") => Self::Math(|v| if v == 0.0 { v } else { v.signum() }),
            (Class::Math, "sin") => Self::Math(f64::sin),
            (Class::Math, "sinh") => Self::Math(f64::sinh),
            (Class::Math, "sqrt") => Self::Math(f64::sqrt),
            (Class::Math, "tan") => Self::Math(f64::tan),
            (Class::Math, "tanh") => Self::Math(f64::tanh),
            (Class::Math, "toDegrees") => Self::Math(f64::to_degrees),
            (Class::Math, "toRadians") => Self::Math(f64::to_radians),
            (Class::Math, "atan2") => Self::Math2(f64::atan2),
            (Class::Math, "pow") => Self::Math2(f64::powf),
            (Class::Dict, "length") => Self::DictLength,
            (Class::Dict, "hasKey") => Self::DictHasKey,
            (Class::Dict, "keys") => Self::DictKeys,
            (Class::Block, "getBlockRelative") => Self::BlockRelative,
            (Class::Block, "blockHasTag") => Self::BlockHasTag,
            (Class::Value, "getType") => Self::TypeOf,
            (Class::Textures, "getTextureForPlayerProfile") => Self::PlayerTexture,
            (Class::Textures, "getDyeTintColor") => Self::DyeColor,
            (Class::Textures, "intToRGB") => Self::IntToRgb,
            _ => return None,
        })
    }
}

impl TextFunction {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "length" => Self::Length,
            "startsWith" => Self::StartsWith,
            "endsWith" => Self::EndsWith,
            "equals" => Self::Equals,
            "equalsIgnoreCase" => Self::EqualsIgnoreCase,
            "contains" => Self::Contains,
            "containsIgnoreCase" => Self::ContainsIgnoreCase,
            "indexOf" => Self::IndexOf,
            "lastIndexOf" => Self::LastIndexOf,
            "replace" => Self::Replace,
            "substring" => Self::Substring,
            "toLowerCase" => Self::ToLowerCase,
            "toUpperCase" => Self::ToUpperCase,
            _ => return None,
        })
    }

    fn call<'a>(self, text: &str, args: &[Value<'a>]) -> Result<Value<'a>, Error> {
        let arg = |i: usize| args.get(i).unwrap_or(&Value::Null).as_text();
        let index = |found: Option<usize>| Value::Int(found.map_or(-1, |i| utf16_length(&text[..i])));
        Ok(match self {
            Self::Length => Value::Int(utf16_length(text)),
            Self::StartsWith => Value::Bool(text.starts_with(&*arg(0)?)),
            Self::EndsWith => Value::Bool(text.ends_with(&*arg(0)?)),
            Self::Equals => Value::Bool(text == arg(0)?),
            Self::EqualsIgnoreCase => Value::Bool(text.to_lowercase() == arg(0)?.to_lowercase()),
            Self::Contains => Value::Bool(text.contains(&*arg(0)?)),
            Self::ContainsIgnoreCase => Value::Bool(text.to_lowercase().contains(&arg(0)?.to_lowercase())),
            Self::IndexOf => index(text.find(&*arg(0)?)),
            Self::LastIndexOf => index(text.rfind(&*arg(0)?)),
            Self::Replace => Value::Text(text.replace(&*arg(0)?, &arg(1)?).into()),
            Self::Substring => {
                let bound = |i: usize, default: usize| match args.get(i) {
                    Some(v) => v.as_int().map(|v| byte_index(text, v)),
                    None => Ok(Some(default)),
                };
                let (start, end) = (bound(0, 0)?, bound(1, text.len())?);
                let part = start.zip(end).and_then(|(start, end)| text.get(start..end));
                Value::Text(part.ok_or("the bounds of the substring are outside the text")?.to_owned().into())
            }
            Self::ToLowerCase => Value::Text(text.to_lowercase().into()),
            Self::ToUpperCase => Value::Text(text.to_uppercase().into()),
        })
    }
}

/// Positions in text are counted in UTF-16 units.
fn utf16_length(text: &str) -> i64 {
    text.encode_utf16().count() as i64
}

fn byte_index(text: &str, units: i64) -> Option<usize> {
    let mut left = usize::try_from(units).ok()?;
    for (i, c) in text.char_indices() {
        if left == 0 {
            return Some(i);
        }
        left = left.checked_sub(c.len_utf16())?;
    }
    (left == 0).then_some(text.len())
}

/// The function `name` of a string or a list.
pub fn method<'a>(this: &Value<'a>, name: &str) -> Value<'a> {
    let native = match this {
        Value::Text(_) => TextFunction::from_name(name).map(Native::Text),
        Value::List(_) => name.eq_ignore_ascii_case("length").then_some(Native::ListLength),
        _ => None,
    };
    native.map_or(Value::Null, |native| Value::Method(native, Rc::new(this.clone())))
}

pub fn call<'a>(env: &mut Env<'a>, native: Native, this: &Value<'a>, args: &[Value<'a>]) -> Result<Value<'a>, Error> {
    let arg = |i: usize| args.get(i).unwrap_or(&Value::Null);
    let float = |i: usize| arg(i).as_float();
    Ok(match native {
        Native::Math(f) => Value::Float(f(float(0)?.into()) as f32),
        Native::Math2(f) => Value::Float(f(float(0)?.into(), float(1)?.into()) as f32),
        Native::Abs => match arg(0) {
            Value::Int(v) => Value::Int(v.wrapping_abs()),
            v => Value::Float(v.as_float()?.abs()),
        },
        Native::Clamp => match arg(0) {
            Value::Int(v) => Value::Int((*v).max(arg(1).as_int()?).min(arg(2).as_int()?)),
            v => Value::Float(v.as_float()?.max(float(1)?).min(float(2)?)),
        },
        Native::Max => match arg(0) {
            Value::Int(v) => Value::Int((*v).max(arg(1).as_int()?)),
            v => Value::Float(v.as_float()?.max(float(1)?)),
        },
        Native::Min => match arg(0) {
            Value::Int(v) => Value::Int((*v).min(arg(1).as_int()?)),
            v => Value::Float(v.as_float()?.min(float(1)?)),
        },
        Native::DictLength => Value::Int(match arg(0) {
            Value::Dict(v) => v.borrow().len(),
            Value::Compound(v) => v.len(),
            Value::List(v) => v.len(),
            _ => return not_a_container(arg(0)),
        } as i64),
        Native::DictHasKey => {
            let key = arg(1).as_text()?;
            Value::Bool(match arg(0) {
                Value::Dict(v) => v.borrow().contains_key(&key),
                Value::Compound(v) => v.contains(&key),
                Value::List(v) => key.parse::<usize>().is_ok_and(|i| i < v.len()),
                _ => return not_a_container(arg(0)),
            })
        }
        Native::DictKeys => match arg(0) {
            v @ (Value::Dict(_) | Value::Compound(_) | Value::List(_)) => {
                Value::array(v.children().into_keys().map(Value::Text))
            }
            v => return not_a_container(v),
        },
        Native::BlockRelative => {
            let offset = |i: usize| arg(i).as_int().map(|v| v as i32);
            let origin = env.position.block;
            env.used_location = true;
            let pos = BlockPos {
                x: origin.x.wrapping_add(offset(0)?),
                y: origin.y.wrapping_add(offset(1)?),
                z: origin.z.wrapping_add(offset(2)?),
                layer: offset(3)?.max(0) as usize,
            };
            Value::Block(env.session.blocks.get(env.session.world_block(pos.x, pos.y, pos.z, pos.layer)), pos)
        }
        Native::BlockHasTag => match arg(0) {
            Value::Block(block, _) => {
                Value::Bool(env.session.tags.names_in(&arg(1).as_text()?).iter().any(|name| **name == *block.name))
            }
            v => return Err(format!("a value of type {} is not a block", v.type_name()).into()),
        },
        Native::TypeOf => Value::Text(arg(0).type_name().into()),
        Native::PlayerTexture => Value::Text(super::profile::texture(env.session, arg(0))?.into()),
        Native::DyeColor => dye_color(env, arg(0))?,
        Native::IntToRgb => rgb(arg(0))?,
        Native::ListLength => match this {
            Value::List(v) => Value::Int(v.len() as i64),
            _ => Value::Null,
        },
        Native::Text(function) => match this {
            Value::Text(text) => function.call(text, args)?,
            _ => Value::Null,
        },
    })
}

fn not_a_container<'a>(value: &Value) -> Result<Value<'a>, Error> {
    Err(format!("a value of type {} has no keys", value.type_name()).into())
}

fn rgb<'a>(value: &Value) -> Result<Value<'a>, Error> {
    let color = Color::from_rgb(value.as_int()? as i32);
    Ok(Value::array([color.r, color.g, color.b].map(Value::Float)))
}

/// The colour that an item has been dyed in.
fn dye_color<'a>(env: &mut Env<'a>, item: &Value<'a>) -> Result<Value<'a>, Error> {
    if item.is_null() {
        return Ok(Value::Null);
    }
    let mut color = env.member(item, "components")?;
    if !color.is_null() {
        color = env.member(&color, "minecraft:dyed_color")?;
    }
    if color.is_null() {
        color = env.member(item, "customColor")?;
    }
    if color.is_null() {
        return Ok(Value::Null);
    }
    if !color.is_container() {
        return rgb(&color);
    }
    // Before 1.21.5 the colour was inside a compound.
    let packed = env.member(&color, "rgb")?;
    if !packed.is_null() {
        return rgb(&packed);
    }
    let mut res = [1.0; 3];
    for (channel, name) in res.iter_mut().zip(["0", "1", "2"]) {
        let value = env.member(&color, name)?;
        if !value.is_null() {
            *channel = value.as_float()?;
        }
    }
    Ok(Value::array(res.map(Value::Float)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_positions_are_utf16() {
        let call = |f: TextFunction, args: &[Value<'static>]| f.call("a😀bc", args);
        assert!(matches!(call(TextFunction::Length, &[]), Ok(Value::Int(5))));
        assert!(matches!(call(TextFunction::IndexOf, &[Value::Text("b".into())]), Ok(Value::Int(3))));
        let part = call(TextFunction::Substring, &[Value::Int(3)]);
        assert!(matches!(part, Ok(Value::Text(t)) if t == "bc"));
        assert!(call(TextFunction::Substring, &[Value::Int(2)]).is_err());
        assert!(call(TextFunction::Substring, &[Value::Int(4), Value::Int(3)]).is_err());
    }
}
