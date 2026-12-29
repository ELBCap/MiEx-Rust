//! The fluids of Moonlight, which are stored in the tanks of several mods.

use crate::color::Color;
use crate::nbt::Compound;
use crate::pack::tints::TintValue;
use crate::session::Session;
use crate::util::json::{self, JsonExt, ObjectExt, Value};
use crate::util::with_namespace;

#[derive(Debug, PartialEq)]
pub struct Fluid {
    /// The part of the name after the namespace.
    pub kind: String,
    pub still: String,
    pub flowing: String,
    pub still_tint: Option<TintValue>,
    pub flowing_tint: Option<TintValue>,
    pub glows: bool,
}

impl Fluid {
    /// Reads the fluid of a tank. Empty tanks have none.
    pub fn read(session: &Session, tank: &Compound) -> Option<Self> {
        let holder = ["fluid", "FluidHolder", "Fluid"].iter().find_map(|k| tank.compound(k))?;
        let id = with_namespace(holder.str("id").or_else(|| holder.str("Fluid"))?);
        let count = ["count", "Count"].iter().find_map(|k| holder.i32(k)).unwrap_or(1);
        let (namespace, kind) = id.split_once(':')?;
        if kind == "empty" || kind == "air" || count <= 0 {
            return None;
        }
        // Vanilla fluids are defined by the library itself.
        let names = [id.clone(), format!("moonlight:{kind}")];
        let file = names.iter().find_map(|n| session.resource(n, "moonlight/soft_fluid", "data", ".json"));
        let definition = file.and_then(|f| json::read_optional(&f)).unwrap_or(Value::Null);
        let data = holder.compound("components").or_else(|| holder.compound("NBT"));
        let tint = match kind {
            "water" => Some(TintValue::biome("minecraft:water")),
            "potion" => Some(TintValue::Color(Color::from_rgb(data.map_or(UNKNOWN_POTION, potion_color)))),
            _ => data.and_then(dye).or_else(|| definition.field("color").and_then(parse_color)).map(TintValue::Color),
        };
        let method = definition.get_text("tint_method").unwrap_or_default();
        let texture = |key: &str, suffix: &str| {
            definition.get_text(key).map_or_else(|| format!("{namespace}:block/{kind}_{suffix}"), |t| with_namespace(&t))
        };
        Some(Self {
            kind: kind.to_owned(),
            still: texture("still_texture", "still"),
            flowing: texture("flowing_texture", "flow"),
            still_tint: tint.clone().filter(|_| method != "no_tint" && method != "flowing"),
            flowing_tint: tint.filter(|_| method != "no_tint"),
            glows: ["luminosity", "emissivity"].iter().any(|k| definition.get_i32(k).unwrap_or(0) > 7),
        })
    }
}

fn parse_color(value: &Value) -> Option<Color> {
    let rgb = match value.as_str() {
        Some(text) => {
            let digits = text.trim_start_matches('#').trim_start_matches("0x");
            u32::from_str_radix(digits, 16).ok()? as i32
        }
        None => value.i64()? as i32,
    };
    // Opaque white means that there is no colour.
    (rgb & 0xFFFFFF != 0xFFFFFF).then(|| Color::from_rgb(rgb & 0xFFFFFF))
}

fn dye(data: &Compound) -> Option<Color> {
    let color = data.compound("minecraft:dyed_color").and_then(|d| d.i32("rgb"));
    color.or_else(|| data.i32("minecraft:dyed_color")).or_else(|| data.i32("color")).map(Color::from_rgb)
}

const UNKNOWN_POTION: i32 = 0x385DC6;

fn potion_color(data: &Compound) -> i32 {
    let contents = data.compound("minecraft:potion_contents");
    let custom = contents.and_then(|c| c.i32("custom_color")).or_else(|| data.i32("CustomPotionColor"));
    if let Some(color) = custom {
        return color & 0xFFFFFF;
    }
    let name = contents.and_then(|c| c.str("potion")).or_else(|| data.str("Potion"));
    let name = name.or_else(|| data.str("minecraft:potion_contents")).unwrap_or_default();
    let name = name.rsplit(':').next().unwrap_or_default();
    match name.trim_start_matches("long_").trim_start_matches("strong_") {
        "night_vision" => 0xC2FF66,
        "invisibility" => 0xF6F6F6,
        "leaping" => 0xFDFF84,
        "fire_resistance" => 0xFF9900,
        "swiftness" => 0x33EBFF,
        "slowness" => 0x8BAFE0,
        "turtle_master" => 0x8D82E6,
        "water_breathing" => 0x98DAC0,
        "healing" => 0xF82423,
        "harming" => 0xA9656A,
        "poison" => 0x87A363,
        "regeneration" => 0xCD5CAB,
        "strength" => 0xFFC700,
        "weakness" => 0x484D48,
        "luck" => 0x59C106,
        "slow_falling" => 0xF3CFB9,
        "wind_charged" => 0xBDC9FF,
        "weaving" => 0x78695A,
        "oozing" => 0x99FFA3,
        "infested" => 0x8C9B8C,
        _ => UNKNOWN_POTION,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    fn compound(value: Value) -> Compound {
        Compound::from_json(value.as_object().unwrap())
    }

    #[test]
    fn colors() {
        assert_eq!(potion_color(&compound(json!({"Potion": "minecraft:long_poison"}))), 0x87A363);
        let contents = json!({"minecraft:potion_contents": {"potion": "minecraft:strength", "custom_color": 255}});
        assert_eq!(potion_color(&compound(contents)), 255);
        assert_eq!(parse_color(&json!("#ffad89")).map(Color::to_argb), Some(Color::from_rgb(0xFFAD89).to_argb()));
        assert!(parse_color(&json!(-1)).is_none());
    }
}
