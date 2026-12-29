//! The `BlockType` of an item, which says how the block looks in each of its states.

use super::texture_name;
use crate::model::{Direction, ShadingMode};
use crate::util::json::{JsonExt, Object, ObjectExt, Value};
use crate::world::hytale::names::with_hytale_namespace;
use std::sync::Arc;

/// The texture of each side of a cube, by [`Direction::id`].
#[derive(Clone, Debug, PartialEq)]
pub struct CubeTextures {
    pub sides: [Option<Arc<str>>; 6],
    pub weight: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelTexture {
    pub texture: String,
    pub weight: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RandomRotation {
    None,
    /// Any rotation.
    All,
    /// Turned in steps of 10 degrees.
    Yaw,
    /// Turned in steps of 90 degrees.
    QuarterTurns,
}

/// The look of a block in one state.
#[derive(Clone, Debug)]
pub struct Variant {
    pub is_cube: bool,
    pub is_model: bool,
    pub transparent: bool,
    pub cube_textures: Vec<CubeTextures>,
    /// Drawn over the sides of the cube.
    pub side_mask: Option<String>,
    pub cube_shading: ShadingMode,
    pub model: Option<String>,
    pub model_textures: Vec<ModelTexture>,
    pub model_scale: f32,
    pub model_animation: Option<String>,
    /// Animations that do not loop only play when the block changes, so the block looks like
    /// their end.
    pub looping: bool,
    pub random_rotation: RandomRotation,
    /// Fixed colours by [`Direction::id`], as sRGB.
    pub tints: [Option<i32>; 6],
    /// The tint index of each side, or -1.
    pub biome_tints: [i32; 6],
    /// Drawn on the blocks next to this one that are in any of the groups.
    pub transition_texture: Option<String>,
    pub transition_groups: Vec<String>,
}

#[derive(Debug, Default)]
pub struct BlockDefinition {
    /// By the name of the state. The normal state has an empty name and comes first.
    pub variants: Vec<(String, Arc<Variant>)>,
    pub group: Option<String>,
}

/// The suffix of the fields of each side, by [`Direction::id`].
const SIDE_NAMES: [&str; 6] = ["Down", "Up", "North", "South", "West", "East"];

impl CubeTextures {
    fn parse(value: &Value) -> Self {
        let texture = |name| value.get_text(name).map(|t| Arc::from(texture_name(&t)));
        let (all, sides, up_down) = (texture("All"), texture("Sides"), texture("UpDown"));
        Self {
            sides: Direction::ALL.map(|dir| {
                let shared = if matches!(dir, Direction::Down | Direction::Up) { &up_down } else { &sides };
                texture(SIDE_NAMES[dir.id()]).or_else(|| shared.clone()).or_else(|| all.clone())
            }),
            weight: value.get_f32("Weight").unwrap_or(1.0),
        }
    }

    pub fn parse_list(value: &Value) -> Vec<Self> {
        value.as_array().into_iter().flatten().filter(|t| t.is_object()).map(Self::parse).collect()
    }

    pub fn up(&self) -> Option<&Arc<str>> {
        self.sides[Direction::Up.id()].as_ref()
    }
}

/// The first of a list of colours, which is the only one that is used. `Some(None)` when the
/// list is there but empty.
fn first_tint(value: &Value) -> Option<Option<i32>> {
    let first = match value {
        Value::Array(colors) => match colors.first() {
            Some(color) => color,
            None => return Some(None),
        },
        Value::Null => return None,
        single => single,
    };
    let text = first.text().unwrap_or_default();
    let color = i32::from_str_radix(text.strip_prefix('#').unwrap_or(&text), 16);
    Some(Some(color.unwrap_or(0xFF_FFFF)))
}

impl Default for Variant {
    fn default() -> Self {
        Self {
            is_cube: true,
            is_model: false,
            transparent: false,
            cube_textures: Vec::new(),
            side_mask: None,
            cube_shading: ShadingMode::Standard,
            model: None,
            model_textures: Vec::new(),
            model_scale: 1.0,
            model_animation: None,
            looping: false,
            random_rotation: RandomRotation::None,
            tints: [None; 6],
            biome_tints: [-1; 6],
            transition_texture: None,
            transition_groups: Vec::new(),
        }
    }
}

impl Variant {
    /// Changes what `data` mentions. A null resets some fields and is ignored by the others.
    fn apply(&mut self, data: &Object) {
        let text = |name| data.get_text(name);
        // `None` if the field is missing, `Some(None)` if it is null.
        let nullable = |name| data.get(name).map(|v| v.text());

        if let Some(draw_type) = text("DrawType") {
            self.is_cube = matches!(&*draw_type, "Cube" | "CubeWithModel");
            self.is_model = matches!(&*draw_type, "Model" | "CubeWithModel");
        }
        if let Some(opacity) = text("Opacity") {
            self.transparent = !matches!(&*opacity, "Solid" | "");
        }
        if let Some(textures) = data.get("Textures").filter(|t| t.is_array()) {
            self.cube_textures = CubeTextures::parse_list(textures);
        }
        if let Some(mask) = nullable("TextureSideMask") {
            self.side_mask = mask.filter(|m| !m.is_empty()).map(|m| texture_name(&m));
        }
        if let Some(shading) = text("CubeShadingMode") {
            self.cube_shading = ShadingMode::from_name(&shading.to_lowercase());
        }
        if let Some(model) = nullable("CustomModel") {
            self.model = model.filter(|m| !m.is_empty()).map(|m| with_hytale_namespace(&m));
        }
        if let Some(textures) = data.get_array("CustomModelTexture") {
            let textures = textures.iter().filter(|t| t.is_object()).map(|t| ModelTexture {
                texture: t.get_text("Texture").map(|t| texture_name(&t)).unwrap_or_default(),
                weight: t.get_f32("Weight").unwrap_or(1.0),
            });
            self.model_textures = textures.collect();
        }
        self.model_scale = data.get_f32("CustomModelScale").unwrap_or(self.model_scale);
        if let Some(animation) = nullable("CustomModelAnimation") {
            self.model_animation = animation.filter(|a| !a.is_empty()).map(|a| texture_name(&a));
        }
        self.looping = data.get_bool("Looping").unwrap_or(self.looping);
        if let Some(rotation) = nullable("RandomRotation") {
            self.random_rotation = match rotation.as_deref() {
                Some("YawPitchRollStep1") => RandomRotation::All,
                Some("YawStep1" | "YawStep1XZ") => RandomRotation::Yaw,
                Some("YawStep90") => RandomRotation::QuarterTurns,
                Some("None") | None => RandomRotation::None,
                Some(_) => self.random_rotation,
            };
        }
        if let Some(texture) = nullable("TransitionTexture") {
            self.transition_texture = texture.filter(|t| !t.is_empty()).map(|t| texture_name(&t));
        }
        if let Some(groups) = data.get_array("TransitionToGroups").filter(|g| !g.is_empty()) {
            self.transition_groups = groups.iter().filter_map(|g| Some(with_hytale_namespace(&g.text()?))).collect();
        }
        self.apply_tints(data);
    }

    fn apply_tints(&mut self, data: &Object) {
        if let Some(Some(tint)) = data.get("Tint").and_then(first_tint) {
            self.tints = [Some(tint); 6];
        }
        // A biome tint of 0 means that there is none.
        let index = |name: &str| data.get_i32(name).map(|i| if i == 0 { -1 } else { i });
        if let Some(tint) = index("BiomeTint") {
            self.biome_tints = [tint; 6];
        }
        for (i, side) in SIDE_NAMES.iter().enumerate() {
            if let Some(tint) = data.get(&format!("Tint{side}")).and_then(first_tint) {
                self.tints[i] = tint;
            }
            if let Some(tint) = index(&format!("BiomeTint{side}")) {
                self.biome_tints[i] = tint;
            }
        }
    }

    pub fn has_biome_tint(&self) -> bool {
        self.biome_tints.iter().any(|t| *t >= 0)
    }
}

impl BlockDefinition {
    /// Reads the block of an item, which starts out with the variants of its parent.
    pub fn parse(item: &Value, parent: Option<&BlockDefinition>) -> Self {
        let mut res = Self { variants: parent.map(|p| p.variants.clone()).unwrap_or_default(), group: None };
        let Some(data) = item.get_object("BlockType") else { return res };
        if let Some(group) = data.get("Group").and_then(Value::as_str) {
            // Helpers for developers, which are never drawn.
            if group == "@Tech" {
                return res;
            }
            res.group = Some(group).filter(|g| !g.is_empty()).map(with_hytale_namespace);
        }
        let mut base = res.variant("").cloned().unwrap_or_default();
        base.apply(data);
        res.set_variant("", base.clone());
        let states = data.get_object("State").and_then(|s| s.get_object("Definitions"));
        for (name, state) in states.into_iter().flatten() {
            if let Some(state) = state.as_object() {
                let mut variant = base.clone();
                variant.apply(state);
                res.set_variant(name, variant);
            }
        }
        res
    }

    pub fn variant(&self, name: &str) -> Option<&Variant> {
        self.variants.iter().find(|(n, _)| n == name).map(|(_, v)| &**v)
    }

    fn set_variant(&mut self, name: &str, variant: Variant) {
        let variant = Arc::new(variant);
        match self.variants.iter_mut().find(|(n, _)| n == name) {
            Some(slot) => slot.1 = variant,
            None => self.variants.push((name.to_owned(), variant)),
        }
    }

    pub fn any(&self, test: impl Fn(&Variant) -> bool) -> bool {
        self.variants.iter().any(|(_, v)| test(v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    #[test]
    fn states_and_children_inherit() {
        let parent = json!({ "BlockType": {
            "Group": "Stone",
            "Textures": [{ "All": "BlockTextures/A.png", "UpDown": "BlockTextures/B.png", "Up": "BlockTextures/C.png" }],
            "BiomeTintUp": 1, "BiomeTintDown": 0, "Tint": ["#102030"],
            "State": { "Definitions": { "On": { "Opacity": "Transparent", "TintUp": [], "CubeShadingMode": "FullBright" } } },
        }});
        let parent = BlockDefinition::parse(&parent, None);
        let on = parent.variant("On").unwrap();
        assert!(on.transparent && on.cube_shading == ShadingMode::Fullbright);
        assert_eq!((on.tints[1], on.tints[2]), (None, Some(0x102030)));
        assert_eq!(on.biome_tints, [-1, 1, -1, -1, -1, -1]);
        let names = on.cube_textures[0].sides.each_ref().map(|t| t.as_deref().unwrap());
        assert_eq!(names[..3], ["hytale:BlockTextures/B", "hytale:BlockTextures/C", "hytale:BlockTextures/A"]);

        let child = json!({ "BlockType": { "DrawType": "Model", "CustomModel": "Blocks/M.blockymodel", "Textures": null } });
        let child = BlockDefinition::parse(&child, Some(&parent));
        assert_eq!(child.group, None);
        let base = child.variant("").unwrap();
        assert!(base.is_model && !base.is_cube && base.cube_textures.len() == 1);
        assert_eq!(base.model.as_deref(), Some("hytale:Blocks/M.blockymodel"));
        // The state of the parent stays as the parent defined it.
        assert!(child.variant("On").unwrap().is_cube);
    }

    #[test]
    fn unusual_values_do_not_break_the_block() {
        let item = json!({ "BlockType": { "Tint": "#FF0000", "State": null, "Textures": "x", "Group": 4 } });
        let block = BlockDefinition::parse(&item, None);
        assert_eq!(block.variant("").unwrap().tints[0], Some(0xFF0000));
        assert!(BlockDefinition::parse(&json!({ "BlockType": null }), None).variants.is_empty());
        assert!(BlockDefinition::parse(&json!({ "BlockType": { "Group": "@Tech" } }), None).variants.is_empty());
    }
}
