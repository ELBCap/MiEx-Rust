use super::PackData;
use crate::color::Color;
use crate::export::blended_biome::{BlendedBiome, WeightedColor};
use crate::nbt::Compound;
use crate::translation::PropertyConditions;
use crate::util::intern;
use crate::util::json::{self, json, number, JsonExt, ObjectExt, Value};
use rustc_hash::FxHashMap;
use std::borrow::Cow;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum TintValue {
    Color(Color),
    /// A colour of the biome, stored as an interned name such as `minecraft:grass`.
    Biome(u32),
}

impl TintValue {
    pub fn biome(name: &str) -> Self {
        Self::Biome(intern::intern(name))
    }

    pub fn from_json(value: &Value) -> Option<Self> {
        match value {
            Value::String(s) if s.contains(':') => Some(Self::biome(s)),
            Value::String(s) => {
                let rgb = u32::from_str_radix(s.strip_prefix('#').unwrap_or(s), 16).ok()?;
                Some(Self::Color(Color::from_rgb(rgb as i32)))
            }
            Value::Number(_) => Some(Self::Color(Color::from_rgb(value.i32()?))),
            _ => None,
        }
    }

    pub fn resolve<'a>(&self, biome: &'a BlendedBiome) -> Option<Cow<'a, WeightedColor>> {
        match self {
            Self::Color(c) => Some(Cow::Owned(WeightedColor::uniform(*c))),
            Self::Biome(name) => biome.color(*name).map(Cow::Borrowed),
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            Self::Color(c) => json!({ "color": [number(c.r), number(c.g), number(c.b)] }),
            Self::Biome(name) => json!({ "colorMap": intern::resolve(*name) }),
        }
    }
}

/// The tint of each `tintindex`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TintLayers {
    /// Index 0 holds layer -1, which normally means "no tint" but can be forced.
    layers: Vec<Option<TintValue>>,
    /// Used for layers without a value of their own, except for layer -1.
    default: Option<TintValue>,
}

impl TintLayers {
    pub fn from_json(value: &Value) -> Self {
        let mut res = Self::default();
        match value {
            Value::Object(layers) => {
                for (key, value) in layers {
                    if let Ok(layer) = key.parse() {
                        res.set_layer(layer, TintValue::from_json(value));
                    }
                }
                if let Some(value) = layers.get("*") {
                    res.default = TintValue::from_json(value);
                }
            }
            value => res.default = TintValue::from_json(value),
        }
        res
    }

    pub fn layer(&self, layer: i32) -> Option<&TintValue> {
        let index = usize::try_from(layer.checked_add(1)?);
        match index.ok().and_then(|i| self.layers.get(i)) {
            Some(Some(value)) => Some(value),
            _ if layer == -1 => None,
            _ => self.default.as_ref(),
        }
    }

    pub fn set_layer(&mut self, layer: i32, value: Option<TintValue>) {
        let Some(index) = layer.checked_add(1).and_then(|i| usize::try_from(i).ok()).filter(|i| *i < 4096) else {
            return;
        };
        if index >= self.layers.len() {
            self.layers.resize(index + 1, None);
        }
        if layer == 0 || self.default.is_none() {
            self.default = value.clone();
        }
        self.layers[index] = value;
    }

    /// Like [`Self::set_layer`], but never changes what the other layers look like.
    pub fn add_layer(&mut self, layer: i32, value: TintValue) {
        let default = self.default.clone();
        self.set_layer(layer, Some(value));
        self.default = default;
    }

    pub fn set_default(&mut self, value: Option<TintValue>) {
        self.default = value;
    }

    /// Any tint, for uses that do not know the layer.
    pub fn generic(&self) -> Option<&TintValue> {
        self.layers.iter().flatten().next().or(self.default.as_ref())
    }

    pub fn is_empty(&self) -> bool {
        self.default.is_none()
    }

    pub fn to_json(&self) -> Value {
        let mut res = json!({});
        if let Some(value) = &self.default {
            res["defaultValue"] = value.to_json();
        }
        if !self.layers.is_empty() {
            let layers = self.layers.iter().map(|l| l.as_ref().map_or(Value::Null, TintValue::to_json));
            res["layers"] = Value::Array(layers.collect());
        }
        res
    }
}

/// The tint of a block, which can depend on its properties.
#[derive(Clone, Debug, Default)]
pub struct Tint {
    pub base: TintLayers,
    pub states: Vec<(PropertyConditions, TintLayers)>,
}

impl Tint {
    pub fn from_json(value: &Value) -> Self {
        let states = value.get_object("states").into_iter().flatten();
        Self {
            base: value.field("tint").map(TintLayers::from_json).unwrap_or_default(),
            states: states.map(|(k, v)| (PropertyConditions::parse(k), TintLayers::from_json(v))).collect(),
        }
    }

    pub fn layers(&self, properties: Option<&Compound>) -> &TintLayers {
        let state = properties.and_then(|p| self.states.iter().find(|(conditions, _)| conditions.matches(p)));
        state.map_or(&self.base, |(_, layers)| layers)
    }
}

/// `miex_block_tints.json` plus the tints that packs define on their own.
#[derive(Default)]
pub struct Tints {
    blocks: FxHashMap<String, Arc<Tint>>,
}

impl Tints {
    pub fn load(data: &PackData) -> Self {
        let mut res = Self::default();
        for pack in data.packs_bottom_up() {
            let Some(Value::Object(entries)) = json::read_optional(&pack.info().folder.join("miex_block_tints.json"))
            else {
                continue;
            };
            for (name, value) in &entries {
                let tint = Arc::new(Tint::from_json(value));
                for name in data.tags.expand(name) {
                    res.blocks.insert(name, tint.clone());
                }
            }
        }
        res
    }

    pub fn get(&self, name: &str) -> Option<Arc<Tint>> {
        self.blocks.get(name).cloned()
    }

    /// Adds a tint that never overrides what `miex_block_tints.json` says.
    pub fn add_fallback(&mut self, name: &str, tint: Tint) {
        let Some(existing) = self.blocks.get_mut(name) else {
            self.blocks.insert(name.to_owned(), Arc::new(tint));
            return;
        };
        let existing = Arc::make_mut(existing);
        if existing.base.is_empty() {
            existing.base = tint.base;
        }
        for (conditions, layers) in tint.states {
            if !existing.states.iter().any(|(c, _)| *c == conditions) {
                existing.states.push((conditions, layers));
            }
        }
    }

    pub fn insert(&mut self, name: &str, tint: Tint) {
        self.blocks.insert(name.to_owned(), Arc::new(tint));
    }
}
