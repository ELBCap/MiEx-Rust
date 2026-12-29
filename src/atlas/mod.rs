//! Several textures combined into one image.

mod creator;

pub use creator::{create, AtlasOptions, AtlasSummary, DEFAULT_UTILITY_SUFFIXES};

use crate::pack::PackData;
use crate::util::json::{self, ObjectExt, Value};
use crate::util::{intern, log};
use rustc_hash::FxHashMap;

/// The file in a resource pack that says where textures are.
const FILE_NAME: &str = "miex_atlas.json";

/// Where a texture is inside an atlas.
#[derive(Clone, Debug, PartialEq)]
pub struct AtlasItem {
    pub name: String,
    pub atlas: &'static str,
    /// Position in tiles from the top left of the atlas.
    pub x: f32,
    pub y: f32,
    /// How many tiles of this size fit into the atlas.
    pub width: f32,
    pub height: f32,
    /// How often the texture is repeated in each direction, starting at the position.
    pub padding: i32,
}

impl AtlasItem {
    fn from_json(name: &str, value: &Value) -> Option<Self> {
        let item = Self {
            name: name.to_owned(),
            atlas: intern::intern_str(value.field("atlas")?.as_str()?),
            x: value.get_f32("x")?,
            y: value.get_f32("y")?,
            width: value.get_f32("width")?,
            height: value.get_f32("height")?,
            padding: value.get_i32("padding").unwrap_or(1),
        };
        (item.width > 0.0 && item.height > 0.0).then_some(item)
    }

    /// V starts at the bottom, but `y` at the top.
    fn bottom(&self) -> f32 {
        self.height - self.y - self.padding as f32
    }

    pub fn to_atlas(&self, [u, v]: [f32; 2]) -> [f32; 2] {
        [(u + self.x) / self.width, (v + self.bottom()) / self.height]
    }

    pub fn to_local(&self, [u, v]: [f32; 2]) -> [f32; 2] {
        [u * self.width - self.x, v * self.height - self.bottom()]
    }

    /// Whether UVs in the atlas are inside of this item.
    pub fn contains(&self, uv: [f32; 2]) -> bool {
        self.to_local(uv).iter().all(|c| (0.0..=self.padding as f32).contains(c))
    }
}

#[derive(Default)]
pub struct Atlas {
    items: FxHashMap<String, AtlasItem>,
    /// Atlas → its items by name, and the texture whose material it uses.
    atlases: FxHashMap<&'static str, (Vec<AtlasItem>, String)>,
}

impl Atlas {
    pub fn load(data: &PackData) -> Self {
        let mut items: FxHashMap<String, AtlasItem> = FxHashMap::default();
        let mut templates: FxHashMap<&'static str, String> = FxHashMap::default();
        for pack in data.packs_bottom_up() {
            // The atlases of lower packs do not have the textures of this one.
            items.retain(|name, _| pack.texture(data, name).is_none());
            let path = pack.info().folder.join(FILE_NAME);
            let Some(Value::Object(entries)) = json::read_optional(&path) else { continue };
            for (name, value) in &entries {
                if data.config.banned_materials.contains(name) || data.config.ignore_atlas.contains(name) {
                    continue;
                }
                if is_excluded(value) {
                    items.remove(name);
                } else if let Some(item) = AtlasItem::from_json(name, value) {
                    templates.insert(item.atlas, name.clone());
                    items.insert(name.clone(), item);
                } else {
                    log::warn(format_args!("{} has an invalid entry for {name}", path.display()));
                }
            }
        }
        Self::new(items, templates)
    }

    fn new(items: FxHashMap<String, AtlasItem>, templates: FxHashMap<&'static str, String>) -> Self {
        let mut atlases: FxHashMap<_, _> =
            templates.into_iter().map(|(atlas, template)| (atlas, (Vec::new(), template))).collect();
        for item in items.values() {
            if let Some((list, _)) = atlases.get_mut(item.atlas) {
                list.push(item.clone());
            }
        }
        atlases.values_mut().for_each(|(list, _)| list.sort_by(|a, b| a.name.cmp(&b.name)));
        Self { items, atlases }
    }

    pub fn item(&self, texture: &str) -> Option<&AtlasItem> {
        self.items.get(texture)
    }

    /// Everything inside an atlas. Empty if the texture is not an atlas.
    pub fn items(&self, atlas: &str) -> &[AtlasItem] {
        self.atlases.get(atlas).map_or(&[], |(items, _)| items)
    }

    /// The texture that decides which material an atlas uses.
    pub fn template_texture(&self, atlas: &str) -> Option<&str> {
        self.atlases.get(atlas).map(|(_, template)| template.as_str())
    }
}

/// Textures without a position are never put into an atlas.
fn is_excluded(value: &Value) -> bool {
    value.is_null() || value.as_object().is_some_and(|o| o.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    #[test]
    fn converts_uvs() {
        let value = json!({"atlas": "miex:a", "x": 1.0, "y": 7.0, "width": 16.0, "height": 16.0, "padding": 4});
        let item = AtlasItem::from_json("minecraft:block/stone", &value).unwrap();
        assert_eq!(item.to_atlas([0.0, 0.0]), [1.0 / 16.0, 5.0 / 16.0]);
        assert_eq!(item.to_local(item.to_atlas([0.5, 1.5])), [0.5, 1.5]);
        assert!(item.contains([2.0 / 16.0, 6.0 / 16.0]));
        assert!(!item.contains([0.0, 0.0]));
        assert!(AtlasItem::from_json("a", &json!({"atlas": "b"})).is_none());
    }
}
