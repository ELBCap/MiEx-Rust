use super::PackData;
use crate::color::Color;
use crate::util::intern;
use crate::util::json::{JsonExt, ObjectExt, Value};
use crate::util::with_namespace;

/// The colours of a biome, by the interned names of their colour maps.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Biome {
    pub name: String,
    pub colors: Vec<(u32, Color)>,
}

impl Biome {
    pub fn new(name: &str) -> Self {
        Self { name: name.to_owned(), colors: Vec::new() }
    }

    pub fn color(&self, map: u32) -> Option<Color> {
        self.colors.iter().find(|(name, _)| *name == map).map(|(_, c)| *c)
    }

    pub fn set_color(&mut self, map: u32, color: Color) {
        match self.colors.iter_mut().find(|(name, _)| *name == map) {
            Some(slot) => slot.1 = color,
            None => self.colors.push((map, color)),
        }
    }

    /// Adds the colours that this biome does not have yet.
    pub fn merge_behind(&mut self, other: &Biome) {
        for (map, color) in &other.colors {
            if self.color(*map).is_none() {
                self.colors.push((*map, *color));
            }
        }
    }

    /// Reads `data/<namespace>/worldgen/biome/<name>.json`.
    pub fn from_java(data: &PackData, name: &str, value: &Value) -> Self {
        let mut res = Self::new(name);
        let effects = value.field("effects");
        for (key, value) in value.get_object("effects").into_iter().flatten() {
            if let (Some(map), Some(rgb)) = (key.strip_suffix("_color"), parse_rgb(value)) {
                res.set_color(intern::intern(&with_namespace(map)), Color::from_rgb(rgb));
            }
        }
        let modifier = effects.and_then(|e| e.get_text("grass_color_modifier")).unwrap_or_default();
        let grass = intern::intern("minecraft:grass");
        let temperature = value.get_f32("temperature").unwrap_or(0.5).clamp(0.0, 1.0);
        let downfall = value.get_f32("downfall").unwrap_or(0.5).clamp(0.0, 1.0);
        for (map, image) in &data.color_maps {
            let map = intern::intern(map);
            if res.color(map).is_some() || image.width == 0 || image.height == 0 {
                continue;
            }
            let x = ((1.0 - temperature) * (image.width - 1) as f32) as u32;
            let y = ((1.0 - downfall * temperature) * (image.height - 1) as f32) as u32;
            let mut rgb = image.argb(x, y);
            if map == grass {
                rgb = modify_grass(rgb, &modifier);
            }
            res.set_color(map, Color::from_rgb(rgb));
        }
        res
    }
}

/// What the game does to the grass of a few biomes.
fn modify_grass(rgb: i32, modifier: &str) -> i32 {
    if modifier.eq_ignore_ascii_case("dark_forest") {
        // Halves every channel at once, without bits of one spilling into the next.
        ((rgb & 0xFE_FEFE) + 0x28_340A) >> 1
    } else if modifier.eq_ignore_ascii_case("swamp") {
        0x6A_7039
    } else {
        rgb
    }
}

pub fn parse_rgb(value: &Value) -> Option<i32> {
    match value {
        Value::Number(_) => value.i32().filter(|v| *v != -1),
        Value::String(s) => u32::from_str_radix(s.strip_prefix('#').unwrap_or(s), 16).ok().map(|v| v as i32),
        Value::Array(items) => {
            let channel = |i: usize| {
                let v = items.get(i.min(items.len().checked_sub(1)?))?.f32()?;
                Some((v.max(0.0).powf(1.0 / 2.2) * 255.0 + 0.5) as u8)
            };
            Some(i32::from_be_bytes([0, channel(0)?, channel(1)?, channel(2)?]))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    #[test]
    fn parses_colors() {
        assert_eq!(parse_rgb(&json!("#6a7039")), Some(0x6A7039));
        assert_eq!(parse_rgb(&json!(0x6A7039)), Some(0x6A7039));
        assert_eq!(parse_rgb(&json!([1.0, 0.0, 1.0])), Some(0xFF00FF));
        assert_eq!(parse_rgb(&json!([1.0, 0.0])), Some(0xFF0000));
        assert_eq!(modify_grass(0x507A32, "dark_forest"), 0x3C571E);
    }
}
