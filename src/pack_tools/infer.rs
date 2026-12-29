//! Finds out from the models and textures of a pack which blocks are transparent or tinted, and
//! adds them to `miex_config.json` and `miex_block_tints.json`.

use super::{check_cancelled, read_object, write_json, ToolError};
use crate::config::Config;
use crate::image::Image;
use crate::options::AppOptions;
use crate::pack::tags::Tags;
use crate::pack::BASE_PACK;
use crate::util::json::{self, json, JsonExt, Object, ObjectExt, Value};
use crate::util::progress::Progress;
use crate::util::{files, log, split_namespace, with_namespace};
use parking_lot::RwLock;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Block {
    name: String,
    models: Vec<String>,
    from_base: bool,
}

struct Face {
    texture: String,
    /// The part of the texture, from 0 to 1.
    uv_min: [f32; 2],
    uv_max: [f32; 2],
    tinted: bool,
    /// Is at the edge of the block, where it can hide the block next to it.
    at_edge: bool,
}

/// A single file, without what it inherits.
struct ModelFile {
    parent: Option<String>,
    textures: Vec<(String, String)>,
    faces: Option<Vec<Face>>,
    from_base: bool,
}

/// What a texture looks like. Animations have their frames below each other.
struct Texture {
    /// `None` when the whole image is opaque.
    image: Option<Image>,
    frames: f32,
}

#[derive(Clone, Copy, Default)]
struct Findings {
    tinted: bool,
    transparent: bool,
}

type Cache<T> = RwLock<FxHashMap<String, Option<Arc<T>>>>;

fn cached<T>(cache: &Cache<T>, name: &str, read: impl FnOnce() -> Option<T>) -> Option<Arc<T>> {
    if let Some(found) = cache.read().get(name) {
        return found.clone();
    }
    let value = read().map(Arc::new);
    cache.write().insert(name.to_owned(), value.clone());
    value
}

struct Inference<'a> {
    pack: &'a Path,
    base: &'a Path,
    config: Config,
    models: Cache<ModelFile>,
    textures: Cache<Texture>,
}

/// With `include_base`, blocks of the base pack count as well if the pack changes their models.
pub fn infer_config(
    options: &AppOptions,
    pack: &Path,
    include_base: bool,
    progress: &Progress,
) -> Result<(), ToolError> {
    let base = options.packs.join(BASE_PACK);
    let mut config = Config::defaults(&Tags::default());
    for folder in [&base, pack] {
        if let Some(value) = json::read_optional(&folder.join("miex_config.json")) {
            config.apply_value(&value, &Tags::default());
        }
    }
    let mut blocks = find_blocks(pack, false);
    if include_base && pack.join("assets").is_dir() {
        blocks.extend(find_blocks(&base, true));
    }
    progress.begin("Inferring the configuration", blocks.len() as u64);
    let inference = Inference { pack, base: &base, config, models: Cache::default(), textures: Cache::default() };
    let findings: Vec<Findings> = blocks
        .par_iter()
        .map(|block| {
            check_cancelled(progress)?;
            let res = inference.inspect(block);
            progress.advance(1);
            Ok(res)
        })
        .collect::<Result<_, ToolError>>()?;

    let names = |filter: fn(&Findings) -> bool, leaves: bool| -> Vec<&str> {
        let found = blocks.iter().zip(&findings).filter(|(_, f)| filter(f));
        let mut names: Vec<&str> = found.map(|(b, _)| b.name.as_str()).filter(|n| is_leaves(n) == leaves).collect();
        names.sort_unstable();
        names.dedup();
        names
    };
    let config_file = pack.join("miex_config.json");
    let mut root = read_object(&config_file)?;
    add_to_list(&mut root, "transparentOcclusion", &names(|f| f.transparent, false));
    add_to_list(&mut root, "leavesOcclusion", &names(|f| f.transparent, true));
    write_json(&config_file, &Value::Object(root))?;

    let tints_file = pack.join("miex_block_tints.json");
    let mut root = read_object(&tints_file)?;
    for (tint, leaves) in [("minecraft:grass", false), ("minecraft:foliage", true)] {
        for name in names(|f| f.tinted, leaves) {
            let has_tint = root.contains_key(name) || root.contains_key(without_minecraft(name));
            if !has_tint && !inference.config.force_no_biome_color.contains(name) {
                root.insert(name.to_owned(), json!({ "tint": tint }));
            }
        }
    }
    write_json(&tints_file, &Value::Object(root))
}

/// The game does not say which colour a block gets. Almost all blocks other than leaves have the
/// colour of grass.
fn is_leaves(name: &str) -> bool {
    name.to_ascii_lowercase().contains("leaves")
}

fn without_minecraft(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

/// Adds the names that are not in the list yet. If the config replaces the whole list, they go in
/// there, otherwise to those that are added to the list of other packs.
fn add_to_list(root: &mut Object, key: &str, names: &[&str]) {
    let key = if root.contains_key(key) { key.to_owned() } else { format!("{key}.add") };
    let list = root.entry(key).or_insert_with(|| Value::Array(Vec::new()));
    if !list.is_array() {
        *list = Value::Array(vec![list.take()]);
    }
    let Value::Array(list) = list else { return };
    let normal = |name: &str| without_minecraft(name).to_ascii_lowercase();
    let known: Vec<String> = list.iter().filter_map(JsonExt::text).map(|n| normal(&n)).collect();
    list.extend(names.iter().filter(|n| !known.contains(&normal(n))).map(|n| Value::from(*n)));
}

fn find_blocks(pack: &Path, from_base: bool) -> Vec<Block> {
    let mut res = Vec::new();
    for namespace in files::folders(&pack.join("assets")) {
        let files = files::walk(&namespace.path.join("blockstates"), &["json"]);
        res.par_extend(files.par_iter().filter_map(|(name, path)| {
            let mut models = Vec::new();
            find_models(&json::read_optional(path)?, &mut models);
            Some(Block { name: format!("{}:{name}", namespace.name), models, from_base })
        }));
    }
    res
}

/// Takes the values of all `model` fields, however deep they are, so that this works with every
/// kind of block state.
fn find_models(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(object) => {
            for (key, value) in object {
                match value.text() {
                    Some(model) if key.eq_ignore_ascii_case("model") => {
                        if !out.contains(&model) {
                            out.push(model);
                        }
                    }
                    _ => find_models(value, out),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|i| find_models(i, out)),
        _ => {}
    }
}

impl Inference<'_> {
    /// The file in the pack, or else in the base pack.
    fn find(&self, name: &str, kind: &str, extension: &str) -> Option<(PathBuf, bool)> {
        let (namespace, path) = split_namespace(name);
        let relative = format!("assets/{namespace}/{kind}/{path}.{extension}");
        let candidates = [(self.pack.join(&relative), false), (self.base.join(&relative), true)];
        candidates.into_iter().find(|(file, _)| file.is_file())
    }

    fn inspect(&self, block: &Block) -> Findings {
        block.models.iter().fold(Findings::default(), |all, model| {
            let found = self.inspect_model(model, block.from_base);
            Findings { tinted: all.tinted || found.tinted, transparent: all.transparent || found.transparent }
        })
    }

    fn inspect_model(&self, name: &str, from_base: bool) -> Findings {
        // The model itself comes first and is followed by what it inherits from. Damaged packs
        // have models that inherit from themselves.
        let mut chain: Vec<Arc<ModelFile>> = Vec::new();
        let mut visited: Vec<String> = Vec::new();
        let mut next = Some(with_namespace(name));
        while let Some(name) = next.take().filter(|n| !visited.contains(n)) {
            if let Some(model) = cached(&self.models, &name, || self.read_model(&name)) {
                next = model.parent.as_deref().map(with_namespace);
                chain.push(model);
            }
            visited.push(name);
        }
        if from_base && chain.iter().all(|m| m.from_base) {
            return Findings::default();
        }
        let faces = chain.iter().find_map(|m| m.faces.as_deref()).unwrap_or_default();
        let mut res = Findings::default();
        for face in faces {
            let texture = resolve(&chain, &face.texture);
            if texture.is_some_and(|t| self.config.banned_materials.contains(t)) {
                continue;
            }
            res.tinted |= face.tinted;
            if face.at_edge && !res.transparent {
                let texture = texture.and_then(|t| cached(&self.textures, t, || self.read_texture(t)));
                res.transparent = texture.is_some_and(|t| t.is_transparent(face));
            }
        }
        res
    }

    fn read_model(&self, name: &str) -> Option<ModelFile> {
        let (file, from_base) = self.find(name, "models", "json")?;
        let data = json::read_optional(&file)?;
        let texture = |(name, value): (&String, &Value)| {
            let texture = value.text().or_else(|| value.get_text("sprite")).unwrap_or_default();
            let texture = if texture.starts_with('#') { texture } else { with_namespace(&texture) };
            (format!("#{}", name.trim_start_matches('#')), texture)
        };
        let elements = data.get_array("elements");
        Some(ModelFile {
            parent: data.get_text("parent"),
            textures: data.get_object("textures").into_iter().flatten().map(texture).collect(),
            faces: elements.map(|e| e.iter().filter_map(read_element).flatten().collect()),
            from_base,
        })
    }

    fn read_texture(&self, name: &str) -> Option<Texture> {
        let (file, _) = self.find(name, "textures", "png")?;
        let image = match Image::read(&file) {
            Ok(image) => image,
            Err(e) => {
                log::warn_once(format_args!("Could not read {}: {e}", file.display()));
                return None;
            }
        };
        let is_animated = self.find(name, "textures", "png.mcmeta").is_some();
        let frames = if is_animated { (image.height / image.width.max(1)).max(1) as f32 } else { 1.0 };
        let is_opaque = image.pixels.iter().all(|p| p[3] == 255);
        Some(Texture { image: Some(image).filter(|_| !is_opaque), frames })
    }
}

/// Follows the variables of a model and what it inherits from, but not in circles.
fn resolve<'a>(chain: &'a [Arc<ModelFile>], variable: &'a str) -> Option<&'a str> {
    let mut name = variable;
    for _ in 0..16 {
        name = chain.iter().find_map(|m| m.textures.iter().rev().find(|(n, _)| n == name)).map(|(_, t)| t)?;
        if !name.starts_with('#') {
            return Some(name);
        }
    }
    None
}

fn read_element(element: &Value) -> Option<Vec<Face>> {
    let (from, to) = (element.get_vec3("from")?, element.get_vec3("to")?);
    let min: [f32; 3] = std::array::from_fn(|i| from[i].min(to[i]));
    let max: [f32; 3] = std::array::from_fn(|i| from[i].max(to[i]));
    let angle = element.field("rotation").and_then(|r| r.get_f32("angle")).unwrap_or(0.0);
    let faces = element.get_object("faces")?.iter().filter_map(|(side, face)| {
        // The axis that the side is on, and those of the texture.
        let (axis, is_max, u, v) = match side.to_ascii_lowercase().as_str() {
            "west" => (0, false, 2, 1),
            "east" => (0, true, 2, 1),
            "down" | "bottom" => (1, false, 0, 2),
            "up" | "top" => (1, true, 0, 2),
            "north" => (2, false, 0, 1),
            "south" => (2, true, 0, 1),
            _ => return None,
        };
        face.as_object()?;
        let distance = if is_max { 16.0 - max[axis] } else { min[axis] };
        let uv = face.get_array("uv").and_then(|uv| {
            Some([uv.first()?.f32()?, uv.get(1)?.f32()?, uv.get(2)?.f32()?, uv.get(3)?.f32()?])
        });
        let [u0, v0, u1, v1] = uv.unwrap_or([min[u], min[v], max[u], max[v]]);
        Some(Face {
            texture: face.get_text("texture").unwrap_or_default(),
            uv_min: [u0.min(u1) / 16.0, v0.min(v1) / 16.0],
            uv_max: [u0.max(u1) / 16.0, v0.max(v1) / 16.0],
            tinted: face.get_i32("tintindex").is_some_and(|i| i >= 0),
            at_edge: angle.abs() < 1.0 && distance.abs() < 0.0011,
        })
    });
    Some(faces.collect())
}

impl Texture {
    fn is_transparent(&self, face: &Face) -> bool {
        let Some(image) = &self.image else { return false };
        // Coordinates outside of the texture repeat it, so more than its size changes nothing.
        let range = |min: f32, max: f32, size: u32, scale: f32| {
            let start = (min * scale) as i64;
            start..((max * scale) as i64).min(start + i64::from(size))
        };
        let columns = range(face.uv_min[0], face.uv_max[0], image.width, image.width as f32);
        range(face.uv_min[1], face.uv_max[1], image.height, image.height as f32 / self.frames).any(|y| {
            let y = y.rem_euclid(i64::from(image.height)) as u32;
            columns.clone().any(|x| image.get(x.rem_euclid(i64::from(image.width)) as u32, y)[3] < 255)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_replaced_lists() {
        let mut root = json!({ "transparentOcclusion": ["Glass"], "leavesOcclusion.add": ["minecraft:a"] });
        let root = root.as_object_mut().unwrap();
        add_to_list(root, "transparentOcclusion", &["minecraft:glass", "mod:pane"]);
        add_to_list(root, "leavesOcclusion", &["mod:leaves"]);
        assert_eq!(root["transparentOcclusion"], json!(["Glass", "mod:pane"]));
        assert_eq!(root["leavesOcclusion.add"], json!(["minecraft:a", "mod:leaves"]));
    }

    #[test]
    fn infers_from_inherited_models() {
        let root = std::env::temp_dir().join("miex_infer_test");
        let _ = std::fs::remove_dir_all(&root);
        let write = |path: &str, value: Value| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            json::write_pretty(&path, &value).unwrap();
        };
        let face = |texture: &str| json!({ "texture": texture, "tintindex": 0 });
        write("base_resource_pack/assets/minecraft/models/block/cube.json", json!({
            "parent": "block/cube",
            "elements": [{ "from": [0, 0, 0], "to": [16, 16, 16], "faces": { "up": face("#all") } }],
        }));
        write("base_resource_pack/assets/minecraft/blockstates/stone.json", json!({ "variants": { "": { "model": "block/cube" } } }));
        write("base_resource_pack/assets/minecraft/blockstates/changed.json", json!({ "variants": { "": { "model": "mod:thing" } } }));
        write("pack/assets/mod/models/thing.json", json!({ "parent": "block/cube", "textures": { "all": "mod:half" } }));
        for name in ["thing", "my_leaves"] {
            write(&format!("pack/assets/mod/blockstates/{name}.json"), json!({ "multipart": [{ "apply": { "model": "mod:thing" } }] }));
        }
        let mut image = Image::new(16, 32);
        image.pixels.fill([255; 4]);
        image.set(3, 5, [0; 4]);
        image.write(&root.join("pack/assets/mod/textures/half.png")).unwrap();

        let mut options = AppOptions::from_env();
        options.packs = root.clone();
        infer_config(&options, &root.join("pack"), true, &Progress::default()).unwrap();
        let config = json::read(&root.join("pack/miex_config.json")).unwrap();
        assert_eq!(config["transparentOcclusion.add"], json!(["minecraft:changed", "mod:thing"]));
        assert_eq!(config["leavesOcclusion.add"], json!(["mod:my_leaves"]));
        let tints = json::read(&root.join("pack/miex_block_tints.json")).unwrap();
        assert_eq!(tints["mod:my_leaves"], json!({ "tint": "minecraft:foliage" }));
        assert_eq!(tints["mod:thing"], json!({ "tint": "minecraft:grass" }));
        assert_eq!(tints.as_object().unwrap().len(), 3);
        std::fs::remove_dir_all(root).unwrap();
    }
}
