//! The colours and tags of Bedrock Edition biomes.

use super::super::biome::Biome;
use super::super::PackData;
use crate::color::Color;
use crate::util::intern;
use crate::util::json::{JsonExt, ObjectExt, Value};
use crate::util::with_namespace;

const WATER: &str = "minecraft:water";
const DEFAULT_WATER_COLOR: i32 = 0x44AFF5;

/// A colour that is converted into the render gamut later, when the configuration is known.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Paint {
    Linear([f32; 3]),
    Rgb(i32),
}

impl Paint {
    fn parse(value: &Value) -> Self {
        match value {
            Value::Array(items) => {
                let mut color = [1.0; 3];
                for (i, item) in items.iter().take(3).enumerate() {
                    if let Some(v) = item.f32() {
                        color[i..].fill(v);
                    }
                }
                Self::Linear(color)
            }
            Value::Number(_) => Self::Rgb(value.i32().unwrap_or(0xFF_FFFF)),
            _ => value.text().and_then(|t| parse_hex(&t)).map_or(Self::Linear([1.0; 3]), Self::Rgb),
        }
    }

    fn color(self) -> Color {
        match self {
            Self::Linear([r, g, b]) => Color::rgb(r, g, b),
            Self::Rgb(rgb) => Color::from_rgb(rgb),
        }
    }
}

fn parse_hex(text: &str) -> Option<i32> {
    u32::from_str_radix(text.strip_prefix('#').unwrap_or(text), 16).ok().map(|v| v as i32)
}

/// What the files of one pack say about a biome.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BiomeDefinition {
    /// Temperature and downfall.
    climate: Option<[f32; 2]>,
    colors: Vec<(String, Paint)>,
    pub tags: Vec<String>,
}

impl BiomeDefinition {
    /// Reads any of the file formats. Returns the biomes with their names in Bedrock Edition.
    pub fn read_file(value: &Value) -> Vec<(String, Self)> {
        let described = |kind: &str, parse: fn(&Value) -> Self| {
            let biome = value.field(kind)?;
            let name = biome.field("description")?.get_text("identifier")?;
            Some((with_namespace(&name), biome.field("components").map(parse).unwrap_or_default()))
        };
        if value.field("minecraft:biome").is_some() {
            return described("minecraft:biome", Self::from_components).into_iter().collect();
        }
        if value.field("minecraft:client_biome").is_some() {
            return described("minecraft:client_biome", Self::from_client_components).into_iter().collect();
        }
        let entries = value.as_object().into_iter().flatten().filter(|(_, v)| v.is_object());
        entries.map(|(name, components)| (with_namespace(name), Self::from_components(components))).collect()
    }

    /// Reads `biomes_client.json`.
    pub fn read_client_file(value: &Value) -> Vec<(String, Self)> {
        let entries = value.get_object("biomes").into_iter().flatten();
        let parse = |(name, biome): (&String, &Value)| {
            let water = biome.get_text("water_surface_color").and_then(|t| parse_hex(&t));
            let water = water.unwrap_or(DEFAULT_WATER_COLOR);
            let colors = vec![(WATER.to_owned(), Paint::Rgb(water))];
            (with_namespace(name), Self { colors, ..Default::default() })
        };
        entries.map(parse).collect()
    }

    fn from_components(components: &Value) -> Self {
        let mut res = Self::default();
        if let Some(climate) = components.field("minecraft:climate") {
            res.climate = Some(["temperature", "downfall"].map(|key| climate.get_f32(key).unwrap_or(0.5)));
        }
        for (map, tint) in components.get_object("minecraft:map_tints").into_iter().flatten() {
            let tint = if tint.is_object() { tint.field("tint") } else { Some(tint) };
            if let Some(tint) = tint {
                res.colors.push((with_namespace(map), Paint::parse(tint)));
            }
        }
        let tags: Vec<String> = match components.field("minecraft:tags") {
            Some(tags) => {
                let list = tags.as_array().or_else(|| tags.get_array("tags"));
                list.into_iter().flatten().filter_map(JsonExt::text).collect()
            }
            None => {
                let names = components.as_object().into_iter().flatten().map(|(name, _)| name);
                names.filter(|name| !name.starts_with("minecraft:")).cloned().collect()
            }
        };
        res.tags = tags;
        res
    }

    fn from_client_components(components: &Value) -> Self {
        let water = components.field("minecraft:water_appearance").and_then(|w| w.field("surface_color"));
        let colors = water.map(|color| (WATER.to_owned(), Paint::parse(color)));
        Self { colors: colors.into_iter().collect(), ..Default::default() }
    }

    /// Adds what another file says about the same biome.
    pub fn merge(&mut self, other: Self) {
        self.climate = other.climate.or(self.climate);
        self.colors.extend(other.colors);
        self.tags.extend(other.tags);
    }

    pub fn biome(&self, data: &PackData, name: &str) -> Biome {
        let mut res = Biome::new(name);
        if let Some([temperature, downfall]) = self.climate {
            let temperature = temperature.clamp(0.0, 1.0);
            let downfall = downfall.clamp(0.0, 1.0);
            for (map, image) in data.color_maps.iter().filter(|(_, i)| i.width > 0 && i.height > 0) {
                let x = ((1.0 - temperature) * (image.width - 1) as f32) as u32;
                let y = ((1.0 - downfall * temperature) * (image.height - 1) as f32) as u32;
                res.set_color(intern::intern(map), Color::from_rgb(image.argb(x, y)));
            }
        }
        for (map, paint) in &self.colors {
            res.set_color(intern::intern(map), paint.color());
        }
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    #[test]
    fn reads_all_file_formats() {
        let modern = json!({"minecraft:biome": {
            "description": {"identifier": "plains"},
            "components": {
                "minecraft:climate": {"temperature": 0.8, "downfall": 0.4},
                "minecraft:tags": {"tags": ["plains", "a:b"]},
                "minecraft:map_tints": {"grass": {"tint": "#102030"}, "a:foliage": [0.1, 0.2, 0.3]}
            }
        }});
        let read = BiomeDefinition::read_file(&modern);
        let [(name, biome)] = &read[..] else { panic!("{read:?}") };
        assert_eq!(name, "minecraft:plains");
        assert_eq!(biome.climate, Some([0.8, 0.4]));
        assert_eq!(biome.tags, ["plains", "a:b"]);
        assert_eq!(biome.colors[0], ("minecraft:grass".to_owned(), Paint::Rgb(0x102030)));
        assert_eq!(biome.colors[1], ("a:foliage".to_owned(), Paint::Linear([0.1, 0.2, 0.3])));

        let old = json!({"format_version": "1.12", "a:x": {"minecraft:climate": {}, "cold": {}}});
        let read = BiomeDefinition::read_file(&old);
        assert_eq!(read[0].0, "a:x");
        assert_eq!((read[0].1.climate, &read[0].1.tags[..]), (Some([0.5; 2]), &["cold".to_owned()][..]));

        let client = json!({"minecraft:client_biome": {
            "description": {"identifier": "minecraft:river"},
            "components": {"minecraft:water_appearance": {"surface_color": "#0084FF"}}
        }});
        assert_eq!(BiomeDefinition::read_file(&client)[0].1.colors[0].1, Paint::Rgb(0x0084FF));
        let list = json!({"biomes": {"river": {}}});
        assert_eq!(BiomeDefinition::read_client_file(&list)[0].1.colors[0].1, Paint::Rgb(DEFAULT_WATER_COLOR));
    }
}
