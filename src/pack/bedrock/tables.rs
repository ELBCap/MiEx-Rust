//! What all active Bedrock packs define together.

use super::super::mcmeta::McMeta;
use super::super::PackData;
use super::material::Materials;
use super::render_controller::RenderController;
use crate::translation::Translations;
use crate::util::json::{self, JsonExt, ObjectExt, Value};
use crate::util::{log, with_namespace};
use rustc_hash::FxHashMap;
use std::path::Path;
use std::sync::Arc;

/// One of the images that a block can have, depending on its position.
#[derive(Clone, Debug, PartialEq)]
pub struct TextureVariant {
    /// The file without its extension, relative to the pack.
    pub path: String,
    pub weight: f32,
}

/// The merged contents of the files that name textures and render controllers.
#[derive(Default)]
pub struct BedrockTables {
    /// Blocks whose material is see-through.
    pub transparent_blocks: Vec<String>,
    /// `textures/terrain_texture.json`. The lists are never empty.
    terrain_textures: FxHashMap<String, Vec<TextureVariant>>,
    /// `blocks.json`: the texture variables of a block and their values.
    block_textures: FxHashMap<String, Vec<(String, String)>>,
    /// `textures/flipbook_textures.json`, by the path of the texture.
    flipbooks: FxHashMap<String, Arc<McMeta>>,
    render_controllers: FxHashMap<String, Arc<RenderController>>,
    /// The names of the numeric ids in worlds.
    pub(crate) biome_names: FxHashMap<i32, String>,
    pub(super) materials: Materials,
}

impl BedrockTables {
    pub fn load(data: &PackData) -> Self {
        let mut res = Self { materials: Materials::load(data), ..Self::default() };
        for pack in data.packs_bottom_up().filter_map(|p| p.bedrock()) {
            let folder = &pack.info.folder;
            let read = |file: &str| json::read_optional(&folder.join(file));
            if let Some(value) = read("textures/terrain_texture.json") {
                res.read_terrain_textures(&value);
            }
            if let Some(value) = read("textures/flipbook_textures.json") {
                res.read_flipbooks(data, folder, &value);
            }
            if let Some(value) = read("blocks.json") {
                res.read_block_textures(&value);
            }
            res.render_controllers.extend(pack.render_controllers.iter().map(|(n, c)| (n.clone(), c.clone())));
            res.transparent_blocks.extend(pack.transparent_blocks(data));
        }
        for pack in data.packs_bottom_up() {
            let file = pack.info().folder.join("translation/minecraft/bedrock/bedrock_biomes.json");
            if let Some(value) = json::read_optional(&file) {
                let name = |entry: &Value| Some((entry.get_i32("id")?, with_namespace(&entry.get_text("name")?)));
                res.biome_names.extend(value.as_array().into_iter().flatten().filter_map(name));
            }
        }
        res
    }

    fn read_terrain_textures(&mut self, value: &Value) {
        for (name, entry) in value.get_object("texture_data").into_iter().flatten() {
            let Some(textures) = entry.field("textures") else { continue };
            // Lists are for the old numeric block data, of which only the first one is left.
            let candidates = match textures {
                Value::Array(items) => &items[..],
                single => std::slice::from_ref(single),
            };
            if let Some(variants) = candidates.iter().map(texture_variants).find(|v| !v.is_empty()) {
                self.terrain_textures.insert(name.clone(), variants);
            }
        }
    }

    fn read_flipbooks(&mut self, data: &PackData, folder: &Path, value: &Value) {
        for entry in value.as_array().into_iter().flatten() {
            let Some(path) = entry.get_text("flipbook_texture") else { continue };
            let files = super::TEXTURE_EXTENSIONS.iter().map(|e| folder.join(format!("{path}{e}")));
            if let Some(file) = files.into_iter().find(|f| f.is_file()) {
                let info = data.texture_info(&file);
                self.flipbooks.insert(path, Arc::new(read_flipbook(entry, (info.width as i32, info.height as i32))));
            }
        }
    }

    fn read_block_textures(&mut self, value: &Value) {
        for (block, entry) in value.as_object().into_iter().flatten() {
            let textures = match entry.field("textures") {
                Some(Value::Object(sides)) => {
                    let mut textures = Vec::new();
                    for (side, texture) in sides {
                        let Some(texture) = texture.text() else { continue };
                        if side == "side" {
                            for side in ["#north", "#south", "#east", "#west"] {
                                set(&mut textures, side.to_owned(), texture.clone());
                            }
                        }
                        set(&mut textures, variable(side), texture);
                    }
                    textures
                }
                Some(texture) => texture.text().map(|t| ("*".to_owned(), t)).into_iter().collect(),
                None => continue,
            };
            self.block_textures.insert(with_namespace(block), textures);
        }
    }

    pub fn terrain_texture(&self, name: &str) -> Option<&[TextureVariant]> {
        self.terrain_textures.get(name).map(|v| &v[..])
    }

    pub fn block_textures(&self, block: &str) -> Option<&[(String, String)]> {
        self.block_textures.get(block).map(|t| &t[..])
    }

    pub fn flipbook(&self, path: &str) -> Option<&Arc<McMeta>> {
        self.flipbooks.get(path)
    }

    pub fn biome_name(&self, id: i32) -> Option<&str> {
        self.biome_names.get(&id).map(String::as_str)
    }

    pub fn render_controller(&self, name: &str) -> Option<&Arc<RenderController>> {
        self.render_controllers.get(name)
    }
}

/// The name of a texture variable in a model.
pub fn variable(name: &str) -> String {
    if name.starts_with('#') || name == "*" { name.to_owned() } else { format!("#{name}") }
}

/// Replaces or adds an entry of an ordered map.
pub fn set(entries: &mut Vec<(String, String)>, key: String, value: String) {
    match entries.iter_mut().find(|(k, _)| *k == key) {
        Some(entry) => entry.1 = value,
        None => entries.push((key, value)),
    }
}

fn texture_variants(value: &Value) -> Vec<TextureVariant> {
    let single = |value: &Value| {
        let path = value.get_text("path").or_else(|| value.text())?;
        Some(TextureVariant { path, weight: value.get_f32("weight").unwrap_or(1.0).max(0.0) })
    };
    match value.get_array("variants").or_else(|| value.get_array("variations")) {
        Some(variants) if value.field("path").is_none() => variants.iter().filter_map(single).collect(),
        _ => single(value).into_iter().collect(),
    }
}

fn read_flipbook(value: &Value, (width, height): (i32, i32)) -> McMeta {
    let frame_time = value.get_i32("ticks_per_frame").unwrap_or(1).max(1);
    let mut res = McMeta {
        animate: true,
        interpolate: value.get_bool("blend_frames").unwrap_or(frame_time > 1),
        frame_time,
        ..Default::default()
    };
    if width > 0 && height > 0 {
        (res.image_width, res.image_height) = (width, height);
        res.frame_count = (height / width).max(1);
    }
    res.frames = match value.field("frames") {
        Some(Value::Array(frames)) => {
            let frames = frames.iter().enumerate();
            let read = |(i, frame): (usize, &Value)| {
                let index = frame.get_i32("index").or_else(|| frame.i32()).unwrap_or(i as i32);
                (index, frame.get_i32("time").unwrap_or(frame_time))
            };
            frames.map(read).collect()
        }
        // Only the number of frames.
        Some(count) => {
            let count = count.i32().unwrap_or(0).clamp(0, 1 << 16);
            (0..count).map(|i| (i, frame_time)).collect()
        }
        None => Vec::new(),
    };
    if res.frames.is_empty() {
        res.frames = (0..res.frame_count).map(|i| (i, frame_time)).collect();
    }
    res
}

/// The resource name of the texture at a path that is relative to a pack, such as
/// `textures/blocks/stone`. Textures of the game get the name that they have in Java Edition.
pub fn texture_name(translations: &Translations, path: &str) -> String {
    let name = translations.bedrock_files.unmap(path);
    if let Some(name) = name.strip_prefix("textures;") {
        return name.to_owned();
    }
    if name != path || path.contains([':', ';']) {
        return name.to_owned();
    }
    match path.split_once('/') {
        Some(("textures", rest)) => format!("minecraft:{rest}"),
        Some((folder, rest)) => format!("{folder};minecraft:{rest}"),
        None => {
            log::warn_once(format_args!("The texture path {path} has no folder"));
            format!("minecraft:{path}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    #[test]
    fn reads_terrain_textures() {
        let mut tables = BedrockTables::default();
        tables.read_terrain_textures(&json!({"texture_data": {
            "a": {"textures": "textures/blocks/a"},
            "b": {"textures": ["textures/blocks/b0", "textures/blocks/b1"]},
            "c": {"textures": {"variations": [{"path": "c0", "weight": 3}, {"path": "c1"}]}},
            "d": {"textures": [{"path": "d0", "overlay_color": "#79c05a"}]},
            "e": {}
        }}));
        let get = |name| {
            let variants = tables.terrain_texture(name).unwrap_or_default();
            variants.iter().map(|v| (v.path.as_str(), v.weight)).collect::<Vec<_>>()
        };
        assert_eq!(get("a"), [("textures/blocks/a", 1.0)]);
        assert_eq!(get("b"), [("textures/blocks/b0", 1.0)]);
        assert_eq!(get("c"), [("c0", 3.0), ("c1", 1.0)]);
        assert_eq!(get("d"), [("d0", 1.0)]);
        assert_eq!(tables.terrain_texture("e"), None);
    }

    #[test]
    fn reads_block_textures() {
        let mut tables = BedrockTables::default();
        tables.read_block_textures(&json!({
            "format_version": [1, 1, 0],
            "stone": {"textures": "stone"},
            "a:log": {"textures": {"up": "log_top", "side": "log"}}
        }));
        let owned = |k: &str, v: &str| (k.to_owned(), v.to_owned());
        assert_eq!(tables.block_textures("minecraft:stone"), Some(&[owned("*", "stone")][..]));
        let log = tables.block_textures("a:log").unwrap_or_default();
        assert!(log.contains(&owned("#up", "log_top")) && log.contains(&owned("#west", "log")));
        assert_eq!(tables.block_textures("minecraft:log"), None);
    }

    #[test]
    fn reads_flipbooks() {
        let meta = read_flipbook(&json!({"ticks_per_frame": 2}), (16, 48));
        assert_eq!((meta.interpolate, &meta.frames[..]), (true, &[(0, 2), (1, 2), (2, 2)][..]));
        let meta = read_flipbook(&json!({"frames": [0, 2], "blend_frames": false}), (16, 48));
        assert_eq!((meta.interpolate, &meta.frames[..], meta.frame_count), (false, &[(0, 1), (2, 1)][..], 3));
    }

    #[test]
    fn names_textures() {
        let translations = Translations::default();
        assert_eq!(texture_name(&translations, "textures/entity/cow/cow"), "minecraft:entity/cow/cow");
        assert_eq!(texture_name(&translations, "models/a"), "models;minecraft:a");
    }
}
