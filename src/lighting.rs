//! `miex_lighting.json`: how much light blocks give off and let through.

use crate::color::Color;
use crate::nbt::Compound;
use crate::pack::PackData;
use crate::util::json::{self, JsonExt, ObjectExt, Value};
use rustc_hash::FxHashMap;
use std::sync::Arc;

/// Index of the light map for sky light.
pub const SKY_LIGHT: i16 = 0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockLightValues {
    pub emission: i8,
    /// Index of a [`LightMap`], or -1.
    pub color: i16,
    /// Light levels lost per block, or -1 to derive it from the geometry.
    pub attenuation_x: i8,
    pub attenuation_y: i8,
    pub attenuation_z: i8,
}

impl Default for BlockLightValues {
    fn default() -> Self {
        Self { emission: 0, color: -1, attenuation_x: -1, attenuation_y: -1, attenuation_z: -1 }
    }
}

impl BlockLightValues {
    fn from_json(value: &Value, map_id: impl Fn(&str) -> i16) -> Self {
        let level = |key| value.get_i32(key).map(|v| v as i8);
        let all = level("lightAttenuation").unwrap_or(-1);
        Self {
            emission: level("emissiveLightLevel").unwrap_or(0),
            color: value.get_text("emissiveLightColor").map_or(-1, |name| map_id(&name)),
            attenuation_x: level("lightAttenuationX").unwrap_or(all),
            attenuation_y: level("lightAttenuationY").unwrap_or(all),
            attenuation_z: level("lightAttenuationZ").unwrap_or(all),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct BlockLightData {
    default: BlockLightValues,
    states: Vec<(Vec<(String, String)>, BlockLightValues)>,
}

impl BlockLightData {
    pub fn get(&self, properties: &Compound) -> BlockLightValues {
        let matches = |state: &[(String, String)]| {
            state.iter().all(|(key, value)| properties.get(key).is_none_or(|tag| tag.matches_text(value)))
        };
        self.states.iter().find(|(state, _)| matches(state)).map_or(self.default, |(_, values)| *values)
    }

    fn values(&self) -> impl Iterator<Item = &BlockLightValues> {
        std::iter::once(&self.default).chain(self.states.iter().map(|(_, v)| v))
    }
}

/// The colour of each light level.
#[derive(Clone, Debug)]
pub struct LightMap {
    pub name: String,
    /// The primvar that the lighting is written to.
    pub color_set: String,
    pub light_gamma: f32,
    colors: Vec<Color>,
}

const BLACK: Color = Color::rgb(0.0, 0.0, 0.0);

impl LightMap {
    fn from_json(name: &str, data: Option<&Value>) -> Self {
        let mut res = Self {
            name: name.to_owned(),
            color_set: "lighting".to_owned(),
            light_gamma: 2.0,
            colors: vec![BLACK],
        };
        let Some(data) = data else { return res };
        res.color_set = data.get_text("colorSet").unwrap_or(res.color_set);
        res.light_gamma = data.get_f32("lightGamma").unwrap_or(res.light_gamma);
        let gamma = data.get_f32("gamma").unwrap_or(1.0);
        let levels = data.as_object().into_iter().flatten();
        let mut known: Vec<(i8, Color)> =
            levels.filter_map(|(k, v)| Some((k.parse().ok().filter(|l: &i8| *l > 0)?, parse_color(v)))).collect();
        known.push((0, BLACK));
        known.sort_by_key(|(level, _)| *level);
        let highest = f32::from(known[known.len() - 1].0);
        for pair in known.windows(2) {
            let ((from, mut a), (to, mut b)) = (pair[0], pair[1]);
            let position = |level: i8| (f32::from(level) / highest).powf(res.light_gamma);
            a.pow(1.0 / gamma);
            b.pow(1.0 / gamma);
            for level in from + 1..to {
                let mut color = a.lerp(b, (position(level) - position(from)) / (position(to) - position(from)));
                color.pow(gamma);
                res.colors.push(color);
            }
            res.colors.push(pair[1].1);
        }
        res
    }

    pub fn color(&self, level: i32) -> Color {
        self.colors[level.clamp(0, self.colors.len() as i32 - 1) as usize]
    }

    pub fn max_level(&self) -> i32 {
        self.colors.len() as i32 - 1
    }
}

fn parse_color(value: &Value) -> Color {
    match value {
        Value::Array(items) => {
            let c = |i: usize| items.get(i.min(items.len().saturating_sub(1))).and_then(JsonExt::f32).unwrap_or(1.0);
            Color::rgb(c(0), c(1), c(2))
        }
        Value::Number(_) => Color::from_rgb(value.i32().unwrap_or(0xFF_FFFF)),
        Value::String(s) => {
            let rgb = u32::from_str_radix(s.strip_prefix('#').unwrap_or(s), 16).unwrap_or(0xFF_FFFF);
            Color::from_rgb(rgb as i32)
        }
        Value::Object(_) => {
            let mut color = value.field("color").map_or(Color::WHITE, parse_color);
            let intensity = value.get_f32("intensity").unwrap_or(1.0);
            (color.r, color.g, color.b) = (color.r * intensity, color.g * intensity, color.b * intensity);
            color
        }
        _ => Color::WHITE,
    }
}

pub struct Lighting {
    pub maps: Vec<LightMap>,
    blocks: FxHashMap<String, Arc<BlockLightData>>,
    /// The highest level that any light can reach.
    pub max_level: i32,
    pub color_sets: Vec<String>,
}

impl Default for Lighting {
    fn default() -> Self {
        Self {
            maps: vec![LightMap::from_json("skyLight", None)],
            blocks: FxHashMap::default(),
            max_level: 0,
            color_sets: vec!["lighting".into()],
        }
    }
}

impl Lighting {
    pub fn load(data: &PackData) -> Self {
        let mut res = Self::default();
        for pack in data.packs_bottom_up() {
            let Some(file) = json::read_optional(&pack.info().folder.join("miex_lighting.json")) else { continue };
            for (name, value) in file.get_object("lightMaps").into_iter().flatten() {
                let map = LightMap::from_json(name, Some(value));
                match res.maps.iter_mut().find(|m| m.name == *name) {
                    Some(existing) => *existing = map,
                    None => res.maps.push(map),
                }
            }
            for (names, value) in file.get_object("blocks").into_iter().flatten() {
                let light = Arc::new(res.read_block(value));
                for name in names.split(',').flat_map(|n| data.tags.expand(n.trim())) {
                    res.blocks.insert(name, light.clone());
                }
            }
        }
        let emitted = res.blocks.values().flat_map(|b| b.values()).filter(|v| v.emission > 0);
        res.max_level = emitted.filter_map(|v| res.map(v.color)).map(LightMap::max_level).max().unwrap_or(0);
        res.color_sets.clear();
        for map in &res.maps {
            if !res.color_sets.contains(&map.color_set) {
                res.color_sets.push(map.color_set.clone());
            }
        }
        res
    }

    fn read_block(&self, value: &Value) -> BlockLightData {
        let values = |value: &Value| BlockLightValues::from_json(value, |name| self.map_id(name));
        let states = value.get_array("states").into_iter().flatten().map(|entry| {
            let state = entry.get_object("state").into_iter().flatten();
            (state.filter_map(|(k, v)| Some((k.clone(), v.text()?))).collect(), values(entry))
        });
        BlockLightData { default: value.field("default").map(values).unwrap_or_default(), states: states.collect() }
    }

    fn map_id(&self, name: &str) -> i16 {
        self.maps.iter().position(|m| m.name == name).map_or(-1, |i| i as i16)
    }

    pub fn map(&self, id: i16) -> Option<&LightMap> {
        self.maps.get(usize::try_from(id).ok()?)
    }

    pub fn block(&self, name: &str) -> Option<Arc<BlockLightData>> {
        self.blocks.get(name).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolates_missing_light_levels() {
        let data = json::parse(r#"{"4": [1, 1, 1], "2": [0.5, 0, 0], "lightGamma": 1}"#).unwrap();
        let map = LightMap::from_json("torch", Some(&data));
        assert_eq!(map.max_level(), 4);
        assert_eq!(map.color(0), BLACK);
        assert!((map.color(1).r - 0.25).abs() < 1e-5);
        assert!((map.color(3).g - 0.5).abs() < 1e-5);
        assert_eq!(map.color(99), Color::WHITE);
    }
}
