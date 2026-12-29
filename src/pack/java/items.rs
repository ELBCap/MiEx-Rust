//! Which model an item uses, depending on its data.

use crate::color::Color;
use crate::model::baked::BlockPos;
use crate::model::{Model, TextureValue};
use crate::nbt::{text_matches, Compound, Tag};
use crate::pack::ItemHandler;
use crate::session::Session;
use crate::util::json::{JsonExt, ObjectExt, Value};
use crate::util::{intern, split_namespace, with_namespace};
use std::sync::Arc;

/// Reads `assets/<namespace>/items/<name>.json`.
pub fn item_definition(value: &Value) -> Arc<dyn ItemHandler> {
    Arc::new(ItemDefinition { model: value.field("model").and_then(ItemModel::parse) })
}

/// Reads an item model, possibly with `overrides`.
pub fn item_model(name: &str, value: &Value) -> Arc<dyn ItemHandler> {
    let overrides = value.get_array("overrides").into_iter().flatten().filter_map(Override::parse).collect();
    Arc::new(OverriddenModel { model: name.to_owned(), overrides })
}

/// Data of an item stack. Versions before 1.20.5 have a `tag` instead of components.
#[derive(Clone, Copy)]
struct Stack<'a>(&'a Compound);

impl<'a> Stack<'a> {
    fn component(self, name: &str) -> Option<&'a Tag> {
        self.0.compound("components")?.get(name)
    }

    fn legacy(self, name: &str) -> Option<&'a Tag> {
        self.0.compound("tag")?.get(name)
    }

    fn damage(self) -> i32 {
        self.component("minecraft:damage").or_else(|| self.legacy("Damage")).map_or(0, Tag::as_i32)
    }

    /// Only stored for items that differ from the default.
    fn max_damage(self) -> Option<i32> {
        self.component("minecraft:max_damage").map(Tag::as_i32).filter(|d| *d > 0)
    }

    fn is_broken(self) -> bool {
        self.max_damage().is_some_and(|max| self.damage() >= max)
    }

    fn relative_damage(self) -> f32 {
        self.max_damage().map_or(0.0, |max| self.damage() as f32 / max as f32)
    }

    fn count(self) -> i32 {
        self.0.i32("count").or_else(|| self.0.i32("Count")).unwrap_or(1)
    }

    /// From 0 to 1.
    fn bundle_fullness(self) -> f32 {
        let items = self.component("minecraft:bundle_contents").or_else(|| self.legacy("Items"));
        let items = items.and_then(Tag::as_list).unwrap_or(&[]).iter().filter_map(Tag::as_compound);
        items.map(|i| Stack(i).count() as f32).sum::<f32>() / 64.0
    }

    fn charge(self) -> &'static str {
        let projectiles = self.component("minecraft:charged_projectiles").or_else(|| self.legacy("ChargedProjectiles"));
        let projectiles = projectiles.and_then(Tag::as_list).unwrap_or(&[]);
        let is_rocket = |p: &Tag| p.as_compound().and_then(|p| p.str("id")) == Some("minecraft:firework_rocket");
        match projectiles {
            [] => "none",
            list if list.iter().any(is_rocket) => "rocket",
            _ => "arrow",
        }
    }

    /// An entry of one of the lists in the custom model data.
    fn custom_model_data(self, list: &str, index: usize) -> Option<&'a Tag> {
        self.component("minecraft:custom_model_data")?.as_compound()?.list(list)?.get(index)
    }

    fn custom_model_number(self, index: usize) -> Option<f32> {
        if let Some(value) = self.custom_model_data("floats", index) {
            return Some(value.as_f32());
        }
        // This was a single number in older versions.
        let number = self.component("minecraft:custom_model_data").or_else(|| self.legacy("CustomModelData"))?;
        (!matches!(number, Tag::Compound(_))).then(|| number.as_f32())
    }

    fn dye(self) -> Option<Color> {
        if let Some(color) = self.component("minecraft:dyed_color") {
            return nbt_color(color.as_compound().map_or(Some(color), |c| c.get("rgb"))?);
        }
        nbt_color(self.legacy("display")?.as_compound()?.get("color")?)
    }
}

/// A colour as a number, a list of values up to 1, or a list of values up to 255.
fn nbt_color(tag: &Tag) -> Option<Color> {
    match tag {
        Tag::List(values) => {
            let is_fraction = values.iter().any(|v| matches!(v, Tag::Float(_) | Tag::Double(_)));
            let scale = if is_fraction { 255.0 } else { 1.0 };
            Some(color_of(values.iter().map(|v| v.as_f32() * scale)))
        }
        Tag::IntArray(values) => Some(color_of(values.iter().map(|v| *v as f32))),
        Tag::String(_) | Tag::Compound(_) | Tag::ByteArray(_) | Tag::LongArray(_) => None,
        number => Some(Color::from_rgb(number.as_i32())),
    }
}

fn json_color(value: Option<&Value>) -> Color {
    match value {
        Some(Value::Array(values)) => color_of(values.iter().map(|v| v.f32().unwrap_or(1.0) * 255.0)),
        Some(value) => value.f32().map_or(Color::WHITE, |_| Color::from_rgb(value.i32().unwrap_or(-1))),
        None => Color::WHITE,
    }
}

/// Missing channels are 255.
fn color_of(channels: impl Iterator<Item = f32>) -> Color {
    let mut rgb = [255; 3];
    for (slot, value) in rgb.iter_mut().zip(channels) {
        *slot = value.clamp(0.0, 255.0) as i32;
    }
    Color::from_rgb(rgb[0] << 16 | rgb[1] << 8 | rgb[2])
}

// --- Models with overrides ---

struct OverriddenModel {
    model: String,
    overrides: Vec<Override>,
}

struct Override {
    model: String,
    /// The value that each property has to have at least.
    predicates: Vec<(Predicate, f32)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Predicate {
    Broken,
    Damage,
    Damaged,
    Charged,
    Firework,
    CustomModelData,
    Filled,
    HoneyLevel,
    /// Always 0 for an item that nobody holds.
    Zero,
}

impl Override {
    /// `None` if it can never be used.
    fn parse(value: &Value) -> Option<Self> {
        let predicate = |(name, value): (&String, &Value)| {
            let predicate = match name.strip_prefix("minecraft:").unwrap_or(name) {
                "broken" => Predicate::Broken,
                "damage" => Predicate::Damage,
                "damaged" => Predicate::Damaged,
                "charged" => Predicate::Charged,
                "firework" => Predicate::Firework,
                "custom_model_data" => Predicate::CustomModelData,
                "filled" => Predicate::Filled,
                "honey_level" => Predicate::HoneyLevel,
                "lefthanded" | "trim_type" => Predicate::Zero,
                _ => return None,
            };
            Some((predicate, value.f32()?))
        };
        let predicates = value.get_object("predicate").into_iter().flatten().map(predicate).collect::<Option<_>>()?;
        Some(Self { model: value.get_text("model")?, predicates })
    }

    fn matches(&self, stack: Stack) -> bool {
        self.predicates.iter().all(|(p, min)| p.value(stack).is_some_and(|v| v >= *min))
    }
}

impl Predicate {
    fn value(self, stack: Stack) -> Option<f32> {
        let flag = |v: bool| Some(if v { 1.0 } else { 0.0 });
        match self {
            Self::Broken => flag(stack.is_broken()),
            Self::Damage => Some(stack.relative_damage()),
            Self::Damaged => flag(stack.damage() > 0),
            Self::Charged => flag(stack.charge() != "none"),
            Self::Firework => flag(stack.charge() == "rocket"),
            Self::CustomModelData => stack.custom_model_number(0),
            Self::Filled => Some(stack.bundle_fullness()),
            Self::HoneyLevel => {
                let state = stack.component("minecraft:block_state").or_else(|| stack.legacy("BlockStateTag"));
                flag(state.and_then(Tag::as_compound).and_then(|s| s.i32("honey_level")).unwrap_or(0) >= 5)
            }
            Self::Zero => Some(0.0),
        }
    }
}

impl ItemHandler for OverriddenModel {
    fn model(&self, session: &Session, _name: &str, data: &Compound, _display: &str) -> Option<Arc<Model>> {
        let stack = Stack(data);
        // Overrides are listed from general to specific.
        let chosen = self.overrides.iter().rev().find(|o| o.matches(stack));
        let model = session.models.get(session, chosen.map_or(&self.model, |o| &o.model), false);
        let Some(dye) = stack.dye() else { return Some(model) };
        let mut tinted = Model::new(&model.name, model.double_sided);
        tinted.add_model(&model, Some(&[dye]));
        tinted.display_transforms.clone_from(&model.display_transforms);
        Some(Arc::new(tinted))
    }
}

// --- Item definitions ---

struct ItemDefinition {
    model: Option<ItemModel>,
}

impl ItemHandler for ItemDefinition {
    fn model(&self, session: &Session, name: &str, data: &Compound, display: &str) -> Option<Arc<Model>> {
        let mut res = Model::new(name, false);
        if let Some(model) = &self.model {
            model.add_to(&mut res, session, Stack(data), display);
        }
        Some(Arc::new(res))
    }
}

enum ItemModel {
    Model { name: String, tints: Vec<TintSource> },
    Composite(Vec<ItemModel>),
    Condition { condition: Condition, on_true: Option<Box<ItemModel>>, on_false: Option<Box<ItemModel>> },
    Select { property: Property, cases: Vec<(Vec<String>, Option<ItemModel>)>, fallback: Option<Box<ItemModel>> },
    /// The entries are sorted by their threshold.
    Range { property: Number, scale: f32, entries: Vec<(f32, Option<ItemModel>)>, fallback: Option<Box<ItemModel>> },
    Special { model: Special, base: Option<String> },
}

/// The name in a field, without the default namespace.
fn kind(value: &Value, key: &str) -> String {
    let name = value.get_text(key).unwrap_or_default();
    name.strip_prefix("minecraft:").map(str::to_owned).unwrap_or(name)
}

fn index(value: &Value) -> usize {
    value.get_i32("index").and_then(|i| usize::try_from(i).ok()).unwrap_or(0)
}

impl ItemModel {
    fn parse(value: &Value) -> Option<Self> {
        let child = |key: &str| value.field(key).and_then(Self::parse).map(Box::new);
        let list = |key: &str| value.get_array(key).into_iter().flatten();
        Some(match kind(value, "type").as_str() {
            "model" => Self::Model {
                name: value.get_text("model")?,
                tints: list("tints").map(TintSource::parse).collect(),
            },
            "composite" => Self::Composite(list("models").filter_map(Self::parse).collect()),
            "condition" => Self::Condition {
                condition: Condition::parse(value),
                on_true: child("on_true"),
                on_false: child("on_false"),
            },
            "select" => {
                let case = |case: &Value| {
                    let when = match case.field("when") {
                        Some(Value::Array(values)) => values.iter().filter_map(JsonExt::text).collect(),
                        value => value.and_then(JsonExt::text).into_iter().collect(),
                    };
                    (when, case.field("model").and_then(Self::parse))
                };
                Self::Select {
                    property: Property::parse(value),
                    cases: list("cases").map(case).collect(),
                    fallback: child("fallback"),
                }
            }
            "range_dispatch" => {
                let entry = |e: &Value| Some((e.get_f32("threshold")?, e.field("model").and_then(Self::parse)));
                let mut entries: Vec<_> = list("entries").filter_map(entry).collect();
                entries.sort_by(|(a, _), (b, _)| a.total_cmp(b));
                Self::Range {
                    property: Number::parse(value),
                    scale: value.get_f32("scale").unwrap_or(1.0),
                    entries,
                    fallback: child("fallback"),
                }
            }
            "special" => Self::Special { model: Special::parse(value.field("model")?)?, base: value.get_text("base") },
            _ => return None,
        })
    }

    fn add_to(&self, out: &mut Model, session: &Session, stack: Stack, display: &str) {
        let chosen = match self {
            Self::Model { name, tints } => {
                let model = session.models.get(session, name, false);
                let tints: Vec<Color> = tints.iter().map(|t| t.color(session, stack)).collect();
                add_transformed(out, &model, &tints, &model, display);
                return;
            }
            Self::Composite(models) => {
                models.iter().for_each(|m| m.add_to(out, session, stack, display));
                return;
            }
            Self::Special { model, base } => {
                let Some(model) = model.build(session, stack) else { return };
                match base {
                    Some(base) => {
                        let base = session.models.get(session, base, false);
                        add_transformed(out, &model, &[], &base, display);
                    }
                    None => drop(out.add_model(&model, None)),
                }
                return;
            }
            Self::Condition { condition, on_true, on_false } => {
                if condition.is_met(stack) { on_true.as_deref() } else { on_false.as_deref() }
            }
            Self::Select { property, cases, fallback } => {
                let value = property.value(stack, display);
                let matches = |when: &[String]| value.as_deref().is_some_and(|v| when.iter().any(|w| same_value(v, w)));
                match cases.iter().find(|(when, _)| matches(when)) {
                    Some((_, model)) => model.as_ref(),
                    None => fallback.as_deref(),
                }
            }
            Self::Range { property, scale, entries, fallback } => {
                let entry = property.value(stack).and_then(|v| entries.iter().rfind(|(min, _)| v * scale >= *min));
                match entry {
                    Some((_, model)) => model.as_ref(),
                    None => fallback.as_deref(),
                }
            }
        };
        if let Some(model) = chosen {
            model.add_to(out, session, stack, display);
        }
    }
}

fn same_value(value: &str, when: &str) -> bool {
    let plain = |v: &str| v.strip_prefix("minecraft:").map(str::to_owned).unwrap_or_else(|| v.to_owned());
    text_matches(&plain(value), &plain(when))
}

/// Adds a model, placed the way that `placement` says for the context.
fn add_transformed(out: &mut Model, model: &Model, tints: &[Color], placement: &Model, display: &str) {
    match placement.display_transform(display) {
        Some(matrix) => {
            let mut model = model.clone();
            model.transform(matrix);
            out.add_model(&model, Some(tints));
        }
        None => {
            out.add_model(model, Some(tints));
        }
    }
}

enum TintSource {
    Constant(Color),
    Dye(Color),
    Firework(Color),
    Grass { temperature: f32, downfall: f32 },
    MapColor(Color),
    Potion(Color),
    CustomModelData { index: usize, default: Color },
}

impl TintSource {
    fn parse(value: &Value) -> Self {
        let default = json_color(value.field("default"));
        match kind(value, "type").as_str() {
            "constant" => Self::Constant(json_color(value.field("value"))),
            "dye" => Self::Dye(default),
            "firework" => Self::Firework(default),
            "grass" => Self::Grass {
                temperature: value.get_f32("temperature").unwrap_or(0.5),
                downfall: value.get_f32("downfall").unwrap_or(0.5),
            },
            "map_color" => Self::MapColor(default),
            "potion" => Self::Potion(default),
            "custom_model_data" => Self::CustomModelData { index: index(value), default },
            // Items outside of an inventory have no team.
            _ => Self::Constant(default),
        }
    }

    fn color(&self, session: &Session, stack: Stack) -> Color {
        let component = |name: &str, field: &str| {
            let component = stack.component(name)?;
            component.as_compound().map_or(Some(component), |c| c.get(field))
        };
        match self {
            Self::Constant(color) => *color,
            Self::Dye(default) => stack.dye().unwrap_or(*default),
            Self::Firework(default) => {
                component("minecraft:firework_explosion", "colors").and_then(average_color).unwrap_or(*default)
            }
            Self::Grass { temperature, downfall } => grass_color(session, *temperature, *downfall),
            Self::MapColor(default) => {
                component("minecraft:map_color", "rgb").and_then(nbt_color).unwrap_or(*default)
            }
            Self::Potion(default) => {
                component("minecraft:potion_contents", "custom_color").and_then(nbt_color).unwrap_or(*default)
            }
            Self::CustomModelData { index, default } => {
                stack.custom_model_data("colors", *index).and_then(nbt_color).unwrap_or(*default)
            }
        }
    }
}

fn average_color(colors: &Tag) -> Option<Color> {
    let colors: Vec<Color> = match colors {
        Tag::IntArray(colors) => colors.iter().map(|c| Color::from_rgb(*c)).collect(),
        Tag::List(colors) => colors.iter().filter_map(nbt_color).collect(),
        _ => return None,
    };
    if colors.is_empty() {
        return None;
    }
    let mut sum = Color::rgba(0.0, 0.0, 0.0, 1.0);
    colors.iter().for_each(|c| sum.add_weighted(*c, 1.0 / colors.len() as f32));
    Some(sum)
}

fn grass_color(session: &Session, temperature: f32, downfall: f32) -> Color {
    let Some((_, map)) = session.color_maps.iter().find(|(name, _)| name == "minecraft:grass") else {
        return Color::WHITE;
    };
    if map.width == 0 || map.height == 0 {
        return Color::WHITE;
    }
    let temperature = temperature.clamp(0.0, 1.0);
    let x = (1.0 - temperature) * (map.width - 1) as f32;
    let y = (1.0 - downfall.clamp(0.0, 1.0) * temperature) * (map.height - 1) as f32;
    Color::from_rgb(map.argb(x as u32, y as u32))
}

enum Condition {
    Broken,
    Damaged,
    HasComponent(String),
    CustomModelData(usize),
    /// Depends on the player that uses the item.
    Never,
}

impl Condition {
    fn parse(value: &Value) -> Self {
        match kind(value, "property").as_str() {
            "broken" => Self::Broken,
            "damaged" => Self::Damaged,
            "has_component" => Self::HasComponent(with_namespace(&value.get_text("component").unwrap_or_default())),
            "custom_model_data" => Self::CustomModelData(index(value)),
            _ => Self::Never,
        }
    }

    fn is_met(&self, stack: Stack) -> bool {
        match self {
            Self::Broken => stack.is_broken(),
            Self::Damaged => stack.damage() > 0,
            Self::HasComponent(name) => stack.component(name).is_some(),
            Self::CustomModelData(index) => stack.custom_model_data("flags", *index).is_some_and(Tag::as_bool),
            Self::Never => false,
        }
    }
}

enum Property {
    BlockState(String),
    ChargeType,
    Component(String),
    DisplayContext,
    MainHand,
    TrimMaterial,
    CustomModelData(usize),
    Unknown,
}

impl Property {
    fn parse(value: &Value) -> Self {
        match kind(value, "property").as_str() {
            "block_state" => Self::BlockState(value.get_text("block_state_property").unwrap_or_default()),
            "charge_type" => Self::ChargeType,
            "component" => Self::Component(with_namespace(&value.get_text("component").unwrap_or_default())),
            "display_context" => Self::DisplayContext,
            "main_hand" => Self::MainHand,
            "trim_material" => Self::TrimMaterial,
            "custom_model_data" => Self::CustomModelData(index(value)),
            _ => Self::Unknown,
        }
    }

    fn value(&self, stack: Stack, display: &str) -> Option<String> {
        let text = |tag: &Tag| Some(tag.as_string()).filter(|t| !t.is_empty());
        match self {
            Self::BlockState(name) => stack.component("minecraft:block_state")?.as_compound()?.text(name),
            Self::ChargeType => Some(stack.charge().to_owned()),
            Self::Component(name) => stack.component(name).and_then(text),
            Self::DisplayContext => Some(display.to_owned()),
            Self::MainHand => Some("right".to_owned()),
            Self::TrimMaterial => stack.component("minecraft:trim")?.as_compound()?.get("material").and_then(text),
            Self::CustomModelData(index) => stack.custom_model_data("strings", *index).and_then(text),
            Self::Unknown => None,
        }
    }
}

enum Number {
    BundleFullness,
    Count { normalize: bool },
    Damage { normalize: bool },
    CustomModelData(usize),
    Unknown,
}

impl Number {
    fn parse(value: &Value) -> Self {
        let normalize = value.get_bool("normalize").unwrap_or(true);
        match kind(value, "property").as_str() {
            "bundle/fullness" => Self::BundleFullness,
            "count" => Self::Count { normalize },
            "damage" => Self::Damage { normalize },
            "custom_model_data" => Self::CustomModelData(index(value)),
            _ => Self::Unknown,
        }
    }

    fn value(&self, stack: Stack) -> Option<f32> {
        match self {
            Self::BundleFullness => Some(stack.bundle_fullness()),
            Self::Count { normalize: true } => {
                let max = stack.component("minecraft:max_stack_size").map_or(64, Tag::as_i32).max(1);
                Some(stack.count() as f32 / max as f32)
            }
            Self::Count { normalize: false } => Some(stack.count() as f32),
            Self::Damage { normalize: true } => Some(stack.relative_damage()),
            Self::Damage { normalize: false } => Some(stack.damage() as f32),
            Self::CustomModelData(index) => stack.custom_model_number(*index),
            Self::Unknown => None,
        }
    }
}

/// An item that looks like a block with a model that is not in the resource pack.
#[derive(Debug, PartialEq)]
struct Special {
    block: String,
    properties: Compound,
    /// Use the skin of the player in the profile component.
    has_profile: bool,
    base_color: Option<String>,
    chest_texture: Option<String>,
}

impl Special {
    fn parse(value: &Value) -> Option<Self> {
        let texture = value.get_text("texture");
        let short = texture.as_deref().map_or("", |t| t.strip_prefix("minecraft:").unwrap_or(t));
        let mut properties = Compound::new();
        let (mut has_profile, mut base_color, mut chest_texture) = (false, None, None);
        let block = match kind(value, "type").as_str() {
            "banner" => {
                base_color = value.get_text("color");
                "banner".to_owned()
            }
            "chest" => {
                // Unlike blocks, these items show their front from the south.
                properties.set_str("facing", "south");
                chest_texture = texture.as_deref().map(|t| {
                    let (namespace, name) = split_namespace(t);
                    format!("{namespace}:entity/chest/{name}")
                });
                "chest".to_owned()
            }
            "conduit" => "conduit".to_owned(),
            "decorated_pot" => "decorated_pot".to_owned(),
            "head" => {
                let kind = kind(value, "kind");
                has_profile = kind == "player" && texture.is_none();
                properties.set_str("rotation", "8");
                if let Some(texture) = &texture {
                    properties.set_str("texture", texture);
                }
                let shape = if matches!(kind.as_str(), "skeleton" | "wither_skeleton") { "skull" } else { "head" };
                format!("{kind}_{shape}")
            }
            "shulker_box" => match short.strip_prefix("shulker_") {
                Some(color) => format!("{color}_shulker_box"),
                None => "shulker_box".to_owned(),
            },
            sign @ ("standing_sign" | "hanging_sign") => {
                let wood = value.get_text("wood_type").unwrap_or_else(|| "oak".to_owned());
                format!("{wood}_{}", sign.strip_prefix("standing_").unwrap_or(sign))
            }
            _ => return None,
        };
        Some(Self { block: with_namespace(&block), properties, has_profile, base_color, chest_texture })
    }

    fn build(&self, session: &Session, stack: Stack) -> Option<Model> {
        let mut data = session.translations.java_defaults.for_block(&self.block).cloned().unwrap_or_default();
        data.extend_from(stack.0);
        data.extend_from(&self.properties);
        if self.has_profile {
            if let Some(profile) = stack.component("minecraft:profile") {
                data.insert("profile", profile.clone());
            }
        }
        if let Some(color) = &self.base_color {
            let mut components = data.compound("components").cloned().unwrap_or_default();
            components.set_str("minecraft:base_color", color);
            data.insert("components", Tag::Compound(components));
        }
        let baked = session.bake_item(&self.block, &data, i32::MAX);
        let mut models = Vec::new();
        baked.collect_models(session, BlockPos::default(), &mut models);
        let mut res = Model::new(&self.block, false);
        for model in &models {
            res.add_model(model, None);
        }
        if let Some(texture) = &self.chest_texture {
            for (_, value) in &mut res.textures {
                if *value == TextureValue::Texture("minecraft:entity/chest/normal") {
                    *value = TextureValue::Texture(intern::intern_str(texture));
                }
            }
        }
        (!res.faces.is_empty()).then_some(res)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::display;
    use crate::util::json::json;

    fn stack(value: Value) -> Compound {
        Compound::from_json(value.as_object().unwrap())
    }

    #[test]
    fn the_last_matching_override_wins() {
        let overrides: Vec<Override> = [
            json!({"predicate": {"custom_model_data": 1}, "model": "a"}),
            json!({"predicate": {"custom_model_data": 5, "damaged": 0}, "model": "b"}),
            json!({"predicate": {"pulling": 1}, "model": "c"}),
        ]
        .iter()
        .filter_map(Override::parse)
        .collect();
        assert_eq!(overrides.len(), 2);
        let find = |data: Compound| overrides.iter().rev().find(|o| o.matches(Stack(&data))).map(|o| o.model.clone());
        assert_eq!(find(stack(json!({"tag": {"CustomModelData": 3}}))).as_deref(), Some("a"));
        assert_eq!(find(stack(json!({"components": {"minecraft:custom_model_data": 7}}))).as_deref(), Some("b"));
        let list = json!({"components": {"minecraft:custom_model_data": {"floats": [1.0]}}});
        assert_eq!(find(stack(list)).as_deref(), Some("a"));
        assert_eq!(find(Compound::new()), None);
    }

    #[test]
    fn evaluates_properties() {
        let data = stack(json!({"count": 16, "components": {
            "minecraft:damage": 5, "minecraft:max_damage": 10,
            "minecraft:trim": {"material": "minecraft:gold"},
            "minecraft:charged_projectiles": [{"id": "minecraft:firework_rocket"}],
        }}));
        let stack = Stack(&data);
        assert_eq!(Number::parse(&json!({"property": "minecraft:damage"})).value(stack), Some(0.5));
        assert_eq!(Number::parse(&json!({"property": "count"})).value(stack), Some(0.25));
        assert!(Condition::parse(&json!({"property": "damaged"})).is_met(stack));
        assert!(!Condition::parse(&json!({"property": "broken"})).is_met(stack));
        let trim = Property::parse(&json!({"property": "trim_material"})).value(stack, display::GUI).unwrap();
        assert!(same_value(&trim, "gold"));
        assert_eq!(Property::ChargeType.value(stack, display::GUI).as_deref(), Some("rocket"));
    }

    #[test]
    fn finds_the_blocks_of_special_models() {
        let block = |value: Value| Special::parse(&value).map(|s| s.block);
        let chest = Special::parse(&json!({"type": "chest", "texture": "minecraft:copper"})).unwrap();
        assert_eq!(chest.block, "minecraft:chest");
        assert_eq!(chest.chest_texture.as_deref(), Some("minecraft:entity/chest/copper"));
        assert_eq!(
            block(json!({"type": "minecraft:shulker_box", "texture": "minecraft:shulker_red"})).unwrap(),
            "minecraft:red_shulker_box"
        );
        assert_eq!(block(json!({"type": "head", "kind": "skeleton"})).unwrap(), "minecraft:skeleton_skull");
        assert_eq!(block(json!({"type": "hanging_sign", "wood_type": "oak"})).unwrap(), "minecraft:oak_hanging_sign");
        assert_eq!(block(json!({"type": "shield"})), None);
    }
}
