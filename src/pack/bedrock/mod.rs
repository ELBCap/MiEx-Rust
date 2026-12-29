//! Bedrock Edition packs.

mod biome;
mod block;
mod entity;
mod geometry;
mod material;
mod render_controller;
mod tables;

pub use block::{animate_model, block_animation};
pub use geometry::BedrockModelHandler;
pub use tables::BedrockTables;

use super::biome::Biome;
use super::mcmeta::McMeta;
use super::tags::RawTags;
use super::{split_resource_name, ModelHandler, PackData, PackInfo, ResourcePack, TextureGroup};
use crate::entity::ai::AiDefinition;
use crate::entity::animation::Animation;
use crate::entity::spawning::EntitySpawner;
use crate::entity::{EntityAiHandler, EntityHandler};
use crate::model::BlockStateHandler;
use crate::nbt::Compound;
use crate::session::Session;
use crate::util::json::{self, ObjectExt, Value};
use crate::util::{files, with_namespace};
use biome::BiomeDefinition;
use block::{BedrockBlockStateHandler, BlockDefinition};
use entity::ClientEntity;
use geometry::VanillaModel;
use parking_lot::RwLock;
use rayon::prelude::*;
use render_controller::RenderController;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// In the order in which they are preferred.
const TEXTURE_EXTENSIONS: [&str; 3] = [".exr", ".tga", ".png"];

pub struct BedrockPack {
    info: PackInfo,
    folders: Vec<PathBuf>,
    blocks: Vec<Arc<BlockDefinition>>,
    biomes: Vec<(String, BiomeDefinition)>,
    translated: OnceLock<TranslatedNames>,
    models: FxHashMap<String, Arc<BedrockModelHandler>>,
    animations: FxHashMap<String, Arc<Animation>>,
    render_controllers: FxHashMap<String, Arc<RenderController>>,
    entities: FxHashMap<String, Arc<ClientEntity>>,
    behaviours: FxHashMap<String, Arc<AiDefinition>>,
    spawners: Vec<Arc<EntitySpawner>>,
    localisations: RwLock<FxHashMap<String, Arc<FxHashMap<String, String>>>>,
}

/// Definitions by the name that the block or biome has in Java Edition. Those names are only
/// known when all packs have been opened.
struct TranslatedNames {
    blocks: FxHashMap<String, Arc<BlockDefinition>>,
    biomes: FxHashMap<String, BiomeDefinition>,
}

/// All JSON files of a folder, in a stable order.
fn read_files(folder: &Path) -> Vec<Value> {
    let files = files::walk(folder, &["json"]);
    files.into_par_iter().filter_map(|(_, file)| json::read_optional(&file).filter(Value::is_object)).collect()
}

/// The entries of an object that all files of a folder have.
fn read_entries<T: Send + Sync>(folder: &Path, key: &str, parse: fn(&str, &Value) -> T) -> FxHashMap<String, Arc<T>> {
    let read = |file: Value| {
        let entries = file.get_object(key).into_iter().flatten();
        entries.map(|(name, value)| (name.clone(), Arc::new(parse(name, value)))).collect::<Vec<_>>()
    };
    read_files(folder).into_par_iter().map(read).collect::<Vec<_>>().into_iter().flatten().collect()
}

impl BedrockPack {
    pub fn supports(folder: &Path) -> bool {
        folder.join("manifest.json").is_file()
    }

    pub fn open(info: PackInfo) -> Self {
        let folder = info.folder.clone();
        let read = |name: &str| read_files(&folder.join(name)).into_par_iter();

        let blocks = read("blocks").filter_map(|v| BlockDefinition::parse(&v).map(Arc::new)).collect();
        let mut biomes: Vec<_> = read("biomes").flat_map_iter(|v| BiomeDefinition::read_file(&v)).collect();
        if let Some(value) = json::read_optional(&folder.join("biomes_client.json")) {
            biomes.extend(BiomeDefinition::read_client_file(&value));
        }
        let mut animations = read_entries(&folder.join("animations"), "animations", Animation::from_bedrock);
        let controllers = folder.join("animation_controllers");
        animations.extend(read_entries(&controllers, "animation_controllers", Animation::from_bedrock));

        let mut entities: FxHashMap<String, Arc<ClientEntity>> = FxHashMap::default();
        for entity in read("entity").filter_map(|v| ClientEntity::parse(&v)).collect::<Vec<_>>() {
            let current = entities.get(&entity.identifier);
            if current.is_none_or(|c| entity.min_engine_version > c.min_engine_version) {
                entities.insert(entity.identifier.clone(), Arc::new(entity));
            }
        }
        let behaviour = |file: Value| {
            let entity = file.field("minecraft:entity")?;
            let name = with_namespace(&entity.field("description")?.get_text("identifier")?);
            let definition = Arc::new(AiDefinition::from_bedrock(&name, entity));
            Some((name, definition))
        };
        let spawn_rules = |file: Value| {
            let rules = file.field("minecraft:spawn_rules").map(EntitySpawner::from_bedrock);
            rules.into_iter().flatten().map(Arc::new).collect::<Vec<_>>()
        };
        Self {
            blocks,
            biomes,
            translated: OnceLock::new(),
            models: read("models").flat_map_iter(|v| BedrockModelHandler::read_file(&v)).collect(),
            animations,
            render_controllers: read_entries(&folder.join("render_controllers"), "render_controllers", |_, value| {
                RenderController::parse(value)
            }),
            entities,
            behaviours: read("entities").filter_map(behaviour).collect(),
            spawners: read("spawn_rules").flat_map_iter(spawn_rules).collect(),
            localisations: RwLock::default(),
            folders: vec![info.folder.clone()],
            info,
        }
    }

    pub fn geometry(&self, name: &str) -> Option<&BedrockModelHandler> {
        self.models.get(name).map(|m| &**m)
    }

    fn translated(&self, data: &PackData) -> &TranslatedNames {
        self.translated.get_or_init(|| {
            let translator = data.translations.bedrock_blocks.translator(i32::MAX);
            let block = |definition: &Arc<BlockDefinition>| {
                let name = translator.map(&definition.identifier, &mut Compound::default());
                (name.map_or_else(|| definition.identifier.clone(), |n| n.to_string()), definition.clone())
            };
            let mut biomes: FxHashMap<String, BiomeDefinition> = FxHashMap::default();
            for (name, biome) in &self.biomes {
                let name = data.translations.bedrock_biomes.map(name).to_owned();
                biomes.entry(name).or_default().merge(biome.clone());
            }
            TranslatedNames { blocks: self.blocks.iter().map(block).collect(), biomes }
        })
    }

    /// The blocks with a see-through material, in a stable order.
    fn transparent_blocks(&self, data: &PackData) -> Vec<String> {
        let blocks = self.translated(data).blocks.iter();
        let mut names: Vec<String> = blocks.filter(|(_, b)| b.transparent).map(|(name, _)| name.clone()).collect();
        names.sort_unstable();
        names
    }

    fn find(&self, data: &PackData, name: &str, kind: &str, extension: &str) -> Option<PathBuf> {
        let find = |path: &str| {
            let relative = format!("{path}{extension}");
            data.files.exists(&self.info.folder, &relative).then(|| self.info.folder.join(relative))
        };
        let (kind, namespace, path) = split_resource_name(name, kind);
        let full_name = format!("{kind};{namespace}:{path}");
        let mapped = data.translations.bedrock_files.map(&full_name);
        if mapped != full_name {
            if let Some(file) = find(mapped) {
                return Some(file);
            }
        }
        // The folders of block and item textures have other names in Java Edition.
        let renamed = [("block/", "blocks/"), ("item/", "items/")];
        let renamed = renamed.iter().find_map(|(java, bedrock)| Some(format!("{bedrock}{}", path.strip_prefix(java)?)));
        let variants = data.bedrock.terrain_texture(name).unwrap_or_default();
        find(&format!("{kind}/{path}"))
            .or_else(|| find(&format!("{kind}/{}", renamed?)))
            .or_else(|| find(&variants.first()?.path))
            .or_else(|| if name.contains([':', ';']) { None } else { find(name) })
    }

    fn read_localisation(&self, language: &str) -> FxHashMap<String, String> {
        // `en_us` is `en_US` here.
        let file = match language.split_once('_') {
            Some((language, country)) => format!("texts/{language}_{}.lang", country.to_uppercase()),
            None => format!("texts/{language}.lang"),
        };
        let text = std::fs::read(self.info.folder.join(file)).unwrap_or_default();
        String::from_utf8_lossy(&text).lines().filter_map(parse_localisation).collect()
    }
}

/// Reads `key=text`, optionally followed by a tab and a comment.
fn parse_localisation(line: &str) -> Option<(String, String)> {
    let line = line.trim_start_matches('\u{FEFF}');
    let (key, text) = line.split_once('=').filter(|_| !line.starts_with('#'))?;
    let text = text.split("\t#").next().unwrap_or_default();
    Some((key.trim().to_owned(), text.trim_end().to_owned()))
}

const fn group_folders(group: TextureGroup) -> &'static [&'static str] {
    match group {
        TextureGroup::Blocks => &["blocks", "painting"],
        TextureGroup::Effects => &["particles", "particle"],
        TextureGroup::Entity => &["entity", "models", "trims"],
        TextureGroup::Environment => &["environment"],
        TextureGroup::Gui => &["ui", "gui"],
        TextureGroup::Items => &["items", "map"],
        TextureGroup::Utility => &["misc", "colormap"],
    }
}

/// The full name of a tag, whose type is part of it.
fn tag_name(kind: &str, tag: &str) -> String {
    let (namespace, path) = crate::util::split_namespace(tag);
    format!("{namespace}:{kind}/{path}")
}

impl ResourcePack for BedrockPack {
    fn info(&self) -> &PackInfo {
        &self.info
    }

    fn bedrock(&self) -> Option<&BedrockPack> {
        Some(self)
    }

    fn folders(&self) -> &[PathBuf] {
        &self.folders
    }

    fn resource(&self, data: &PackData, name: &str, kind: &str, _: &str, extension: &str) -> Option<PathBuf> {
        self.find(data, name, kind, extension)
    }

    fn texture(&self, data: &PackData, name: &str) -> Option<PathBuf> {
        TEXTURE_EXTENSIONS.iter().find_map(|extension| self.find(data, name, "textures", extension))
    }

    fn block_state_handler(&self, session: &Session, name: &str) -> Option<Arc<dyn BlockStateHandler>> {
        let definition = self.translated(session).blocks.get(name)?.clone();
        Some(Arc::new(BedrockBlockStateHandler::new(session, name, definition)))
    }

    fn model_handler(&self, _: &PackData, name: &str) -> Option<Arc<dyn ModelHandler>> {
        let name = with_namespace(name);
        match name.as_str() {
            geometry::FULL_BLOCK => Some(Arc::new(VanillaModel::FullBlock)),
            geometry::CROSS => Some(Arc::new(VanillaModel::Cross)),
            _ => Some(self.models.get(&name)?.clone()),
        }
    }

    fn entity_handler(&self, _: &PackData, name: &str) -> Option<Arc<dyn EntityHandler>> {
        Some(self.entities.get(name)?.clone())
    }

    fn entity_ai_handler(&self, _: &PackData, name: &str) -> Option<Arc<dyn EntityAiHandler>> {
        Some(self.behaviours.get(name)?.clone())
    }

    fn biome(&self, data: &PackData, name: &str) -> Option<Biome> {
        Some(self.translated(data).biomes.get(name)?.biome(data, name))
    }

    fn parse_tags(&self, data: &PackData, tags: &mut RawTags) {
        let mut new = Vec::new();
        for (name, block) in &self.translated(data).blocks {
            new.extend(block.tags.iter().map(|tag| (tag_name("block", tag), name)));
        }
        for (name, biome) in &self.translated(data).biomes {
            new.extend(biome.tags.iter().map(|tag| (tag_name("worldgen/biome", tag), name)));
        }
        new.sort_unstable();
        for (tag, name) in new {
            tags.entry(tag).or_default().push(name.clone());
        }
    }

    fn mcmeta(&self, data: &PackData, texture: &str) -> Option<Arc<McMeta>> {
        let file = self.texture(data, texture)?;
        let path = file.strip_prefix(&self.info.folder).ok()?.with_extension("");
        let path = path.to_string_lossy().replace('\\', "/");
        let flipbook = data.bedrock.flipbook(&path).or_else(|| data.bedrock.flipbook(texture));
        // The texture replaces those of the packs below, together with their animation.
        Some(flipbook.cloned().unwrap_or_default())
    }

    fn animation(&self, name: &str) -> Option<Arc<Animation>> {
        self.animations.get(name).cloned()
    }

    fn entity_spawners(&self) -> &[Arc<EntitySpawner>] {
        &self.spawners
    }

    fn textures(&self, groups: &[TextureGroup]) -> Vec<(String, PathBuf)> {
        let mut seen = FxHashSet::default();
        let mut res = Vec::new();
        for sub in groups.iter().flat_map(|g| group_folders(*g)) {
            let folder = self.info.folder.join("textures").join(sub);
            for extension in TEXTURE_EXTENSIONS {
                for (name, path) in files::walk(&folder, &[&extension[1..]]) {
                    let id = format!("minecraft:{sub}/{name}");
                    if seen.insert(id.clone()) {
                        res.push((id, path));
                    }
                }
            }
        }
        res
    }

    fn color_maps(&self, out: &mut BTreeSet<String>) {
        let maps = files::walk(&self.info.folder.join("textures/colormap"), &["png"]);
        out.extend(maps.into_iter().map(|(name, _)| format!("minecraft:{name}")));
    }

    fn localisation(&self, key: &str, language: &str) -> Option<String> {
        if let Some(texts) = self.localisations.read().get(language) {
            return texts.get(key).cloned();
        }
        let texts = Arc::new(self.read_localisation(language));
        self.localisations.write().insert(language.to_owned(), texts.clone());
        texts.get(key).cloned()
    }
}

#[cfg(test)]
mod tests;
