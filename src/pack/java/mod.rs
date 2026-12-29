//! Java Edition resource packs and data packs.

mod block_state;
mod items;
mod loaders;
mod model;
pub mod signs;
mod obj;

pub use block_state::JavaBlockStateHandler;
pub use model::JavaModelHandler;

use super::biome::Biome;
use super::mcmeta::McMeta;
use super::tags::RawTags;
use super::{split_resource_name, ItemHandler, ModelHandler, PackData, PackInfo, PaintingVariant, ResourcePack, TextureGroup, BASE_PACK};
use crate::entity::animation::Animation;
use crate::entity::spawning::EntitySpawner;
use crate::export::text::Font;
use crate::model::{BlockStateHandler, Model};
use crate::nbt::Compound;
use crate::session::Session;
use crate::util::json::{self, JsonExt, ObjectExt, Value};
use crate::util::{files, log, with_namespace};
use parking_lot::RwLock;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Models that mods create in code instead of having files for them.
pub fn generated_model(session: &Session, name: &str, double_sided: bool) -> Option<Model> {
    signs::model(session, name, double_sided).or_else(|| loaders::reframed::model(session, name, double_sided))
}

pub struct JavaPack {
    info: PackInfo,
    /// The pack itself followed by its overlays, which override it.
    folders: Vec<PathBuf>,
    paintings: FxHashMap<String, PaintingVariant>,
    spawners: Vec<Arc<EntitySpawner>>,
    fonts: FxHashMap<String, Arc<Font>>,
    animations: FxHashMap<String, Arc<Animation>>,
    mcmeta: RwLock<FxHashMap<String, Option<Arc<McMeta>>>>,
    localisations: RwLock<FxHashMap<String, Arc<FxHashMap<String, String>>>>,
}

fn read_object(path: &Path) -> Option<Value> {
    json::read_optional(path).filter(Value::is_object)
}

impl JavaPack {
    pub fn open(info: PackInfo) -> Self {
        let mut folders = vec![info.folder.clone()];
        let mcmeta = json::read_optional(&info.folder.join("pack.mcmeta"));
        let overlays = mcmeta.as_ref().and_then(|m| m.field("overlays")).and_then(|o| o.get_array("entries"));
        for entry in overlays.into_iter().flatten() {
            let folder = entry.get_text("directory").map(|d| info.folder.join(d));
            folders.extend(folder.filter(|f| f.is_dir()));
        }
        let mut res = Self {
            info,
            folders,
            paintings: FxHashMap::default(),
            spawners: Vec::new(),
            fonts: FxHashMap::default(),
            animations: FxHashMap::default(),
            mcmeta: RwLock::default(),
            localisations: RwLock::default(),
        };
        for folder in res.folders.clone() {
            for namespace in files::folders(&folder.join("assets")) {
                res.read_assets(&namespace.path, &namespace.name);
            }
            for namespace in files::folders(&folder.join("data")) {
                res.read_data(&namespace.path, &namespace.name);
            }
        }
        res
    }

    fn read_assets(&mut self, folder: &Path, namespace: &str) {
        for (name, file) in files::walk(&folder.join("font"), &["json"]) {
            if let Some(value) = read_object(&file) {
                self.fonts.insert(format!("{namespace}:{name}"), Arc::new(Font::from_java(&value)));
            }
        }
        for (_, file) in files::walk(&folder.join("animation"), &["json"]) {
            let Some(value) = read_object(&file) else { continue };
            for (name, animation) in value.get_object("animations").into_iter().flatten() {
                self.animations.insert(name.clone(), Arc::new(Animation::from_bedrock(name, animation)));
            }
        }
    }

    fn read_data(&mut self, folder: &Path, namespace: &str) {
        for (name, file) in files::walk(&folder.join("painting_variant"), &["json"]) {
            let id = format!("{namespace}:{name}");
            let Some(value) = read_object(&file) else { continue };
            if let Some(asset_id) = value.get_text("asset_id") {
                let size = |key| value.get_i32(key).unwrap_or(1);
                let variant = PaintingVariant { id: id.clone(), asset_id, width: size("width"), height: size("height") };
                self.paintings.insert(id, variant);
            }
        }
        let biomes = files::walk(&folder.join("worldgen/biome"), &["json"]);
        let read = |(name, file): (String, PathBuf)| {
            let value = read_object(&file)?;
            value.field("spawners").map(|s| EntitySpawner::from_java(s, &format!("{namespace}:{name}")))
        };
        let spawners: Vec<_> = biomes.into_par_iter().filter_map(read).collect();
        self.spawners.extend(spawners.into_iter().flatten().map(Arc::new));
    }

    /// The most common way of finding a file in this format, shared with the other formats.
    pub(super) fn find(
        folders: &[PathBuf],
        data: &PackData,
        name: &str,
        kind: &str,
        category: &str,
        extension: &str,
    ) -> Option<PathBuf> {
        let (kind, namespace, path) = split_resource_name(name, kind);
        let relative = format!("{category}/{namespace}/{kind}/{path}{extension}");
        let folder = folders.iter().rev().find(|f| data.files.exists(f, &relative))?;
        Some(folder.join(relative))
    }

    fn asset(&self, data: &PackData, name: &str, kind: &str, extension: &str) -> Option<PathBuf> {
        Self::find(&self.folders, data, name, kind, "assets", extension)
    }
}

fn read_tags(path: &Path) -> Option<(bool, Vec<String>)> {
    let value = read_object(path)?;
    let entries = value.get_array("values").into_iter().flatten();
    let names = entries.filter_map(|e| e.get_text("id").or_else(|| e.text())).map(|name| match name.strip_prefix('#') {
        Some(tag) => format!("#{}", with_namespace(tag)),
        None => with_namespace(&name),
    });
    Some((value.get_bool("replace").unwrap_or(false), names.collect()))
}

const fn group_folders(group: TextureGroup) -> &'static [&'static str] {
    match group {
        TextureGroup::Blocks => &["block", "painting"],
        TextureGroup::Effects => &["effect", "mob_effect", "particle"],
        TextureGroup::Entity => &["entity", "models", "trims"],
        TextureGroup::Environment => &["environment"],
        TextureGroup::Gui => &["font", "gui"],
        TextureGroup::Items => &["item", "map"],
        TextureGroup::Utility => &["misc", "colormap"],
    }
}

impl ResourcePack for JavaPack {
    fn info(&self) -> &PackInfo {
        &self.info
    }

    fn folders(&self) -> &[PathBuf] {
        &self.folders
    }

    fn resource(&self, data: &PackData, name: &str, kind: &str, category: &str, extension: &str) -> Option<PathBuf> {
        Self::find(&self.folders, data, name, kind, category, extension)
    }

    fn texture(&self, data: &PackData, name: &str) -> Option<PathBuf> {
        self.asset(data, name, "textures", ".exr").or_else(|| self.asset(data, name, "textures", ".png"))
    }

    fn block_state_handler(&self, session: &Session, name: &str) -> Option<Arc<dyn BlockStateHandler>> {
        // The pack may still use a name that the block had in older versions.
        let aliases = session.translations.java_blocks.aliases(name);
        let mut names = std::iter::once(name).chain(aliases.iter().map(String::as_str));
        let value = names.find_map(|n| read_object(&self.asset(session, n, "blockstates", ".json")?))?;
        Some(Arc::new(JavaBlockStateHandler::new(session, name, &value)))
    }

    fn model_handler(&self, data: &PackData, name: &str) -> Option<Arc<dyn ModelHandler>> {
        if let Some(path) = self.asset(data, name, "models", ".obj") {
            match obj::ObjModelHandler::read(&path, &obj::ObjSettings::default()) {
                Ok(handler) => return Some(Arc::new(handler)),
                Err(e) => log::warn(format_args!("Could not read {}: {e}", path.display())),
            }
        }
        let path = self
            .asset(data, name, "models", ".json")
            .or_else(|| self.asset(data, name, "models", ".geo.json"))
            .or_else(|| self.asset(data, name, "models", "geo.json"))?;
        let value = read_object(&path)?;
        if let Some(geometry) = value.field("minecraft:geometry") {
            let geometry = geometry.as_array().map_or(Some(geometry), |g| g.first())?;
            return Some(Arc::new(super::bedrock::BedrockModelHandler::new(geometry)));
        }
        Some(Arc::new(JavaModelHandler::new(value)))
    }

    fn item_handler(&self, data: &PackData, name: &str, tag: &Compound) -> Option<Arc<dyn ItemHandler>> {
        let component = tag.compound("components").and_then(|c| c.text("minecraft:item_model"));
        let name = component.as_deref().unwrap_or(name);
        if let Some(value) = self.asset(data, name, "items", ".json").and_then(|p| read_object(&p)) {
            return Some(items::item_definition(&value));
        }
        // Before 1.21.4 there were only item models. A model without overrides must not hide the
        // definition in a pack below, unless there is no pack below.
        let (_, namespace, path) = split_resource_name(name, "");
        let (model, file) = ["item", "block"].iter().find_map(|folder| {
            let model = format!("{namespace}:{folder}/{path}");
            let file = self.asset(data, &model, "models", ".json")?;
            Some((model, file))
        })?;
        let value = read_object(&file)?;
        (value.field("overrides").is_some() || self.info.id == BASE_PACK).then(|| items::item_model(&model, &value))
    }

    fn biome(&self, data: &PackData, name: &str) -> Option<Biome> {
        let path = Self::find(&self.folders, data, name, "worldgen/biome", "data", ".json")?;
        Some(Biome::from_java(data, name, &read_object(&path)?))
    }

    fn parse_tags(&self, _data: &PackData, tags: &mut RawTags) {
        for folder in &self.folders {
            for namespace in files::folders(&folder.join("data")) {
                let entries: Vec<_> = files::walk(&namespace.path.join("tags"), &["json"])
                    .into_par_iter()
                    .filter_map(|(name, path)| Some((name, read_tags(&path)?)))
                    .collect();
                for (name, (replace, values)) in entries {
                    let list = tags.entry(format!("{}:{name}", namespace.name)).or_default();
                    if replace {
                        list.clear();
                    }
                    list.extend(values);
                }
            }
        }
    }

    fn banner_patterns(&self, out: &mut FxHashMap<String, String>) {
        for folder in &self.folders {
            for namespace in files::folders(&folder.join("data")) {
                for (name, path) in files::walk(&namespace.path.join("banner_pattern"), &["json"]) {
                    if let Some(asset) = read_object(&path).and_then(|v| v.get_text("asset_id")) {
                        let (_, asset_namespace, asset_path) = split_resource_name(&asset, "");
                        let texture = format!("{asset_namespace}:entity/banner/{asset_path}");
                        out.insert(format!("{}:{name}", namespace.name), texture);
                    }
                }
            }
        }
    }

    fn mcmeta(&self, data: &PackData, texture: &str) -> Option<Arc<McMeta>> {
        if let Some(meta) = self.mcmeta.read().get(texture) {
            return meta.clone();
        }
        let meta = self.texture(data, texture).map(|path| {
            let mut file = path.clone().into_os_string();
            file.push(".mcmeta");
            Arc::new(McMeta::from_java(read_object(Path::new(&file)).as_ref(), || data.texture_info(&path)))
        });
        self.mcmeta.write().insert(texture.to_owned(), meta.clone());
        meta
    }

    fn animation(&self, name: &str) -> Option<Arc<Animation>> {
        self.animations.get(name).cloned()
    }

    fn painting_variant(&self, id: &str) -> Option<&PaintingVariant> {
        self.paintings.get(id)
    }

    fn entity_spawners(&self) -> &[Arc<EntitySpawner>] {
        &self.spawners
    }

    fn font(&self, id: &str) -> Option<Arc<Font>> {
        self.fonts.get(id).cloned()
    }

    fn textures(&self, groups: &[TextureGroup]) -> Vec<(String, PathBuf)> {
        const EXTENSIONS: &[&str] = &["exr", "tga", "png"];
        let mut seen = FxHashSet::default();
        let mut res = Vec::new();
        let mut add = |prefix: String, folder: PathBuf| {
            for (name, path) in files::walk(&folder, EXTENSIONS) {
                let id = format!("{prefix}{name}");
                if seen.insert(id.clone()) {
                    res.push((id, path));
                }
            }
        };
        for folder in self.folders.iter().rev() {
            for namespace in files::folders(&folder.join("assets")) {
                for sub in groups.iter().flat_map(|g| group_folders(*g)) {
                    add(format!("{}:{sub}/", namespace.name), namespace.path.join("textures").join(sub));
                }
                if groups.contains(&TextureGroup::Blocks) {
                    add(format!("optifine;{}:ctm/", namespace.name), namespace.path.join("optifine/ctm"));
                }
            }
        }
        res
    }

    fn color_maps(&self, out: &mut BTreeSet<String>) {
        for folder in &self.folders {
            for namespace in files::folders(&folder.join("assets")) {
                let maps = files::walk(&namespace.path.join("textures/colormap"), &["png"]);
                out.extend(maps.into_iter().map(|(name, _)| format!("{}:{name}", namespace.name)));
            }
        }
    }

    fn localisation(&self, key: &str, language: &str) -> Option<String> {
        if let Some(texts) = self.localisations.read().get(language) {
            return texts.get(key).cloned();
        }
        let mut texts = FxHashMap::default();
        for folder in &self.folders {
            for namespace in files::folders(&folder.join("assets")) {
                let file = namespace.path.join(format!("lang/{language}.json"));
                if let Some(Value::Object(entries)) = json::read_optional(&file) {
                    texts.extend(entries.iter().filter_map(|(k, v)| Some((k.clone(), v.text()?))));
                }
            }
        }
        let res = texts.get(key).cloned();
        self.localisations.write().insert(language.to_owned(), Arc::new(texts));
        res
    }
}
