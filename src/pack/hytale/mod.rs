//! Hytale asset packs.

mod animation;
mod block;
mod block_state;
mod entity;
mod fluid;
mod model;
#[cfg(test)]
mod tests;
mod transition;

use super::biome::{parse_rgb, Biome};
use super::tags::RawTags;
use super::tints::{Tint, TintLayers, TintValue};
use super::{ItemHandler, ModelHandler, PackData, PackInfo, ResourcePack, TextureGroup};
use crate::color::Color;
use crate::entity::EntityHandler;
use crate::model::{BlockStateHandler, Model};
use crate::nbt::Compound;
use crate::session::Session;
use crate::util::json::{self, ObjectExt, Value};
use crate::util::{files, intern, log, with_namespace};
use crate::world::hytale::names::with_hytale_namespace;
use animation::HytaleAnimation;
use block::BlockDefinition;
use block_state::HytaleBlockStateHandler;
use fluid::{Fluid, FluidStateHandler};
use model::HytaleModel;
use parking_lot::RwLock;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// The folder with textures and models.
const COMMON: &str = "Common";
/// The colour of the ground, which chunks store for each column of blocks.
pub const GROUND_TINT: &str = "hytale:tint";
/// Longer chains of parents can only be a mistake.
const MAX_PARENTS: usize = 64;

/// The model and texture of an item or entity.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelAsset {
    pub model: Option<String>,
    pub texture: Option<String>,
    parent: Option<String>,
}

struct Item {
    asset: ModelAsset,
    block: Arc<BlockDefinition>,
}

/// A file that is read when it is needed. `None` if that failed.
struct Lazy<T> {
    path: PathBuf,
    value: OnceLock<Option<Arc<T>>>,
}

type Files<T> = FxHashMap<String, Lazy<T>>;
type Cache<T> = RwLock<FxHashMap<String, Option<Arc<T>>>>;

pub struct HytalePack {
    info: PackInfo,
    folders: Vec<PathBuf>,
    /// By name, which is the name of the file. Blocks are items too.
    items: Files<Item>,
    fluids: Files<Fluid>,
    entity_models: Files<ModelAsset>,
    environments: FxHashMap<String, PathBuf>,
    models: Cache<HytaleModel>,
    animations: Cache<HytaleAnimation>,
}

/// The name of a texture or animation: with a namespace and without the extension.
fn texture_name(file: &str) -> String {
    let stem = file.rsplit_once('.').filter(|(_, extension)| !extension.contains('/')).map_or(file, |(stem, _)| stem);
    with_hytale_namespace(stem)
}

fn read_object(path: &Path) -> Option<Value> {
    json::read_optional(path).filter(Value::is_object)
}

/// The JSON files in a folder. Their names do not include the subfolders.
fn list(folder: &Path) -> impl Iterator<Item = (String, PathBuf)> {
    files::walk(folder, &["json"]).into_iter().map(|(path, file)| {
        let name = path.rsplit('/').next().unwrap_or(&path);
        (format!("hytale:{name}"), file)
    })
}

fn list_lazy<T>(folder: &Path) -> Files<T> {
    list(folder).map(|(name, path)| (name, Lazy { path, value: OnceLock::new() })).collect()
}

/// Whether `parent` can be followed after everything in `visited`.
fn can_follow(parent: &str, visited: &[String]) -> bool {
    if visited.len() < MAX_PARENTS && !visited.iter().any(|v| v == parent) {
        return true;
    }
    log::warn_once(format_args!("The parents of {} never end", visited[0]));
    false
}

impl<T> Lazy<T> {
    fn get(&self, read: impl FnOnce(Value) -> T) -> Option<Arc<T>> {
        if let Some(value) = self.value.get() {
            return value.clone();
        }
        // Not inside of the lock, because reading a file can need others that need this one.
        let value = read_object(&self.path).map(|v| Arc::new(read(v)));
        self.value.get_or_init(|| value).clone()
    }
}

fn cached<T>(cache: &Cache<T>, name: &str, read: impl FnOnce() -> Option<T>) -> Option<Arc<T>> {
    if let Some(value) = cache.read().get(name) {
        return value.clone();
    }
    let value = read().map(Arc::new);
    cache.write().entry(name.to_owned()).or_insert(value).clone()
}

impl ModelAsset {
    fn parse(value: &Value) -> Self {
        let text = |name| value.get_text(name).filter(|t| !t.is_empty());
        Self {
            model: text("Model").map(|m| with_hytale_namespace(&m)),
            texture: text("Texture").map(|t| texture_name(&t)),
            parent: text("Parent").map(|p| with_hytale_namespace(&p)),
        }
    }

    /// Takes whatever is missing from the closest parent that has it.
    fn resolve(mut self, name: &str, find: impl Fn(&str) -> Option<ModelAsset>) -> Self {
        let mut visited = vec![name.to_owned()];
        while self.model.is_none() || self.texture.is_none() {
            let Some(parent) = self.parent.take().filter(|p| can_follow(p, &visited)) else { break };
            let Some(asset) = find(&parent) else { break };
            self.model = self.model.or(asset.model);
            self.texture = self.texture.or(asset.texture);
            self.parent = asset.parent;
            visited.push(parent);
        }
        self
    }
}

/// An item with a model of its own. Blocks are drawn from their block definition instead.
struct HytaleItem(ModelAsset);

impl ItemHandler for HytaleItem {
    fn model(&self, session: &Session, _name: &str, _data: &Compound, _display: &str) -> Option<Arc<Model>> {
        model::load_asset(session, &self.0).map(Arc::new)
    }
}

impl HytalePack {
    pub fn supports(folder: &Path) -> bool {
        folder.join("manifest.json").is_file() && (folder.join(COMMON).is_dir() || folder.join("Server").is_dir())
    }

    pub fn open(info: PackInfo) -> Self {
        let server = info.folder.join("Server");
        Self {
            folders: vec![info.folder.clone()],
            items: list_lazy(&server.join("Item/Items")),
            fluids: list_lazy(&server.join("Item/Block/Fluids")),
            entity_models: list_lazy(&server.join("Models")),
            environments: list(&server.join("Environments")).collect(),
            models: Cache::default(),
            animations: Cache::default(),
            info,
        }
    }

    /// The active packs of this format, from highest to lowest priority.
    fn all(data: &PackData) -> impl Iterator<Item = &HytalePack> {
        data.packs.iter().filter_map(|p| p.as_hytale())
    }

    /// `visited` has the children that lead to this item.
    fn item(&self, data: &PackData, name: &str, visited: &mut Vec<String>) -> Option<Arc<Item>> {
        self.items.get(name)?.get(|value| {
            let asset = ModelAsset::parse(&value);
            visited.push(name.to_owned());
            let parent = asset.parent.as_ref().filter(|p| can_follow(p, visited));
            let parent = parent.and_then(|p| Self::all(data).find_map(|pack| pack.item(data, p, visited)));
            visited.pop();
            Item { block: Arc::new(BlockDefinition::parse(&value, parent.as_ref().map(|p| &*p.block))), asset }
        })
    }

    fn find_item(data: &PackData, name: &str) -> Option<Arc<Item>> {
        Self::all(data).find_map(|p| p.item(data, name, &mut Vec::new()))
    }

    /// The definition of a block from the first pack that has it.
    pub fn find_block(data: &PackData, name: &str) -> Option<Arc<BlockDefinition>> {
        Self::find_item(data, name).map(|i| i.block.clone())
    }

    pub fn find_entity_model(data: &PackData, name: &str) -> Option<ModelAsset> {
        let find = |name: &str| {
            let read = |p: &HytalePack| p.entity_models.get(name)?.get(|v| ModelAsset::parse(&v));
            Self::all(data).find_map(read).map(|a| (*a).clone())
        };
        Some(find(name)?.resolve(name, find))
    }

    fn find_animation(data: &PackData, name: &str) -> Option<Arc<HytaleAnimation>> {
        Self::all(data).find_map(|pack| {
            cached(&pack.animations, name, || {
                let path = pack.resource(data, name, "", COMMON, ".blockyanim")?;
                read_object(&path).map(|v| HytaleAnimation::parse(&v))
            })
        })
    }

    fn find_fluid(data: &PackData, name: &str) -> Option<Arc<Fluid>> {
        Self::all(data).find_map(|pack| {
            pack.fluids.get(name)?.get(|mut value| {
                Self::inherit_fluid(data, name, &mut value);
                Fluid::parse(&value)
            })
        })
    }

    /// Adds the fields that a fluid does not have from its parents.
    fn inherit_fluid(data: &PackData, name: &str, value: &mut Value) {
        let parent_of = |value: &Value| value.get_text("Parent").map(|p| with_hytale_namespace(&p));
        let mut visited = vec![name.to_owned()];
        let mut next = parent_of(value);
        while let Some(parent) = next.take().filter(|p| can_follow(p, &visited)) {
            let file = Self::all(data).find_map(|p| read_object(&p.fluids.get(&parent)?.path));
            let (Some(Value::Object(inherited)), Some(fields)) = (file, value.as_object_mut()) else { return };
            next = inherited.get("Parent").and_then(Value::as_str).map(with_hytale_namespace);
            for (key, field) in inherited {
                fields.entry(key).or_insert(field);
            }
            visited.push(parent);
        }
    }

    /// Reads an environment, which inherits the colours of its parent.
    fn environment(&self, data: &PackData, name: &str, visited: &mut Vec<String>) -> Option<Biome> {
        let value = read_object(self.environments.get(name)?)?;
        let mut res = Biome::new(name);
        for (key, color) in value.as_object().into_iter().flatten() {
            if let Some((map, rgb)) = key.strip_suffix("Tint").zip(parse_rgb(color)) {
                res.set_color(intern::intern(&with_namespace(&map.to_lowercase())), Color::from_rgb(rgb));
            }
        }
        visited.push(name.to_owned());
        let parent = value.get_text("Parent").map(|p| with_hytale_namespace(&p)).filter(|p| can_follow(p, visited));
        if let Some(parent) = parent.and_then(|p| Self::all(data).find_map(|pack| pack.environment(data, &p, visited))) {
            res.merge_behind(&parent);
        }
        visited.pop();
        Some(res)
    }
}

/// A tint that takes a colour of the biome.
fn biome_tint(name: &str) -> Tint {
    let mut base = TintLayers::default();
    base.set_layer(0, Some(TintValue::biome(name)));
    Tint { base, states: Vec::new() }
}

const fn group_folders(group: TextureGroup) -> &'static [&'static str] {
    match group {
        TextureGroup::Blocks => &["Blocks", "BlockTextures", "Resources", "Items"],
        TextureGroup::Entity => &["Characters", "Cosmetics", "NPC", "TintGradients"],
        _ => &[],
    }
}

impl ResourcePack for HytalePack {
    fn info(&self) -> &PackInfo {
        &self.info
    }

    fn as_hytale(&self) -> Option<&HytalePack> {
        Some(self)
    }

    fn folders(&self) -> &[PathBuf] {
        &self.folders
    }

    fn post_load(&self, data: &mut PackData) {
        for name in self.fluids.keys() {
            data.config.liquid.insert(name.clone());
        }
        let mut names: Vec<&String> = self.items.keys().collect();
        names.sort_unstable();
        let shared = &*data;
        let blocks: Vec<_> = names
            .into_par_iter()
            // A pack above that has the same block takes care of it.
            .filter(|name| Self::all(shared).find(|p| p.items.contains_key(*name)).is_some_and(|p| std::ptr::eq(p, self)))
            .filter_map(|name| Some((name, Self::find_block(shared, name)?)))
            .map(|(name, block)| {
                let transitions = transition::transitions(shared, name, &block);
                (name, block, transitions)
            })
            .collect();
        for (name, block, transitions) in blocks {
            if block.any(|v| v.has_biome_tint()) {
                data.tints.add_fallback(name, biome_tint(GROUND_TINT));
            }
            if block.any(|v| v.transparent) {
                data.config.transparent_occlusion.insert(name.clone());
            }
            for (blocks, transition) in &transitions {
                data.connected_textures.add_transition(blocks, transition);
            }
        }
        for name in ["hytale:Water", "hytale:Water_Finite", "hytale:Water_Source"] {
            data.tints.add_fallback(name, biome_tint("minecraft:water"));
        }
    }

    fn resource(&self, data: &PackData, name: &str, _kind: &str, category: &str, extension: &str) -> Option<PathBuf> {
        let name = name.split_once(';').map_or(name, |(_, name)| name);
        let path = name.split_once(':').map_or(name, |(_, path)| path);
        let relative = format!("{category}/{path}{extension}");
        data.files.exists(&self.info.folder, &relative).then(|| self.info.folder.join(relative))
    }

    fn texture(&self, data: &PackData, name: &str) -> Option<PathBuf> {
        let find = |name: &str, extension| self.resource(data, name, "", COMMON, extension);
        let find_any = |name: &str| [".exr", ".tga", ".png"].iter().find_map(|e| find(name, e));
        // The name can already have an extension.
        let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        let found = find_any(stem).or_else(|| find_any(name)).or_else(|| find(name, ""));
        found.filter(|file| file.is_file())
    }

    fn block_state_handler(&self, session: &Session, name: &str) -> Option<Arc<dyn BlockStateHandler>> {
        if let Some(fluid) = Self::find_fluid(session, name) {
            return Some(Arc::new(FluidStateHandler(fluid)));
        }
        let item = self.item(session, name, &mut Vec::new())?;
        Some(Arc::new(HytaleBlockStateHandler::new(session, item.block.clone())))
    }

    fn model_handler(&self, data: &PackData, name: &str) -> Option<Arc<dyn ModelHandler>> {
        let model = cached(&self.models, name, || {
            let path = self.resource(data, name, "", COMMON, "").filter(|p| p.is_file())?;
            read_object(&path).map(|v| HytaleModel::parse(&v))
        });
        Some(model?)
    }

    fn entity_handler(&self, _data: &PackData, name: &str) -> Option<Arc<dyn EntityHandler>> {
        name.starts_with("hytale:").then(|| Arc::new(entity::HytaleEntityHandler) as _)
    }

    fn item_handler(&self, data: &PackData, name: &str, _tag: &Compound) -> Option<Arc<dyn ItemHandler>> {
        let item = self.item(data, name, &mut Vec::new())?;
        let asset = item.asset.clone().resolve(name, |parent| Some(Self::find_item(data, parent)?.asset.clone()));
        Some(Arc::new(HytaleItem(asset)))
    }

    fn biome(&self, data: &PackData, name: &str) -> Option<Biome> {
        self.environment(data, name, &mut Vec::new())
    }

    fn parse_tags(&self, data: &PackData, tags: &mut RawTags) {
        let mut names: Vec<&String> = self.items.keys().collect();
        names.sort_unstable();
        let groups: Vec<_> = names
            .into_par_iter()
            .filter_map(|name| Some((name, Self::find_block(data, name)?.group.clone()?)))
            .collect();
        for (name, group) in groups {
            tags.entry(group).or_default().push(name.clone());
        }
    }

    fn textures(&self, groups: &[TextureGroup]) -> Vec<(String, PathBuf)> {
        let mut seen = FxHashSet::default();
        let folders = groups.iter().flat_map(|g| group_folders(*g));
        let files = folders.flat_map(|folder| {
            let files = files::walk(&self.info.folder.join(COMMON).join(folder), &["exr", "tga", "png"]);
            files.into_iter().map(move |(name, path)| (format!("hytale:{folder}/{name}"), path))
        });
        files.filter(|(id, _)| seen.insert(id.clone())).collect()
    }
}
