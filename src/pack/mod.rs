//! Resource packs and everything that is read from them.

pub mod bedrock;
pub mod biome;
pub mod hytale;
pub mod java;
pub mod library;
pub mod mcmeta;
pub mod tags;
pub mod tints;

use crate::atlas::Atlas;
use crate::config::Config;
use crate::ctm::ConnectedTextures;
use crate::entity::animation::Animation;
use crate::entity::spawning::EntitySpawner;
use crate::entity::{EntityAiHandler, EntityHandler};
use crate::export::text::Font;
use crate::image::{Image, TextureInfo};
use crate::lighting::Lighting;
use crate::locators::Locators;
use crate::materials::MaterialLibrary;
use crate::model::baked::AnimationFrame;
use crate::model::builtins::Builtins;
use crate::model::{BlockStateHandler, Model};
use crate::modifier::ModifierLibrary;
use crate::nbt::Compound;
use crate::options::AppOptions;
use crate::session::Session;
use crate::translation::Translations;
use crate::util::fs_index::FsIndex;
use crate::util::progress::Progress;
use crate::util::{intern, json, log};
use crate::world::anvil::ids::{BiomeIds, BlockIds};
use crate::world::WorldKind;
use biome::Biome;
use mcmeta::McMeta;
use parking_lot::RwLock;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tags::{RawTags, Tags};
use tints::Tints;

pub const BASE_PACK: &str = "base_resource_pack";

/// What `packInfo.json` and the folder say about a pack.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackInfo {
    /// The name of the folder, which identifies the pack.
    pub id: String,
    pub folder: PathBuf,
    /// How the Java version of the program calls packs with a Bedrock manifest.
    pub uuid: Option<String>,
    /// The data version of the game that a base pack was made from, or 0.
    pub world_version: i32,
    /// Hashes of the files that the pack was extracted from.
    pub sources: Vec<String>,
    /// The version of the program that made the pack from the sources, see `pack_tools::FORMAT`.
    pub format: i32,
    pub dependencies: Vec<String>,
    pub soft_dependencies: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextureGroup {
    Blocks,
    Items,
    Entity,
    Environment,
    Effects,
    Gui,
    Utility,
}

/// A painting that a pack defines.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintingVariant {
    pub id: String,
    pub asset_id: String,
    /// Size in blocks.
    pub width: i32,
    pub height: i32,
}

impl PaintingVariant {
    pub fn texture(&self) -> String {
        let (namespace, path) = crate::util::split_namespace(&self.asset_id);
        format!("{namespace}:painting/{path}")
    }
}

/// Builds the geometry of a model.
pub trait ModelHandler: Send + Sync {
    fn geometry(&self, session: &Session, model: &mut Model, animation: Option<AnimationFrame>);
}

/// Picks the model of an item.
pub trait ItemHandler: Send + Sync {
    /// `display_context` is one of the constants in [`crate::model::display`].
    fn model(&self, session: &Session, name: &str, data: &Compound, display_context: &str) -> Option<Arc<Model>>;
}

/// A resource pack of any format. Methods that look something up return `None` when the pack does
/// not have it, so that the next pack is asked.
#[allow(unused_variables)]
pub trait ResourcePack: Send + Sync {
    fn info(&self) -> &PackInfo;

    /// Hytale packs refer to each other in ways that no other format has.
    fn as_hytale(&self) -> Option<&hytale::HytalePack> {
        None
    }

    /// Runs once all packs and the configuration are loaded, to add what depends on them.
    fn post_load(&self, data: &mut PackData) {}

    /// The pack itself if it is for Bedrock Edition.
    fn bedrock(&self) -> Option<&bedrock::BedrockPack> {
        None
    }

    /// The folders with the content, from lowest to highest priority.
    fn folders(&self) -> &[PathBuf];

    /// Finds a file such as `<category>/<namespace>/<kind>/<path><extension>`, with `assets` or
    /// `data` as the category. A name can start with `<kind>;` to override the kind.
    fn resource(&self, data: &PackData, name: &str, kind: &str, category: &str, extension: &str) -> Option<PathBuf>;

    fn texture(&self, data: &PackData, name: &str) -> Option<PathBuf>;

    fn block_state_handler(&self, session: &Session, name: &str) -> Option<Arc<dyn BlockStateHandler>> {
        None
    }

    fn model_handler(&self, data: &PackData, name: &str) -> Option<Arc<dyn ModelHandler>> {
        None
    }

    fn entity_handler(&self, data: &PackData, name: &str) -> Option<Arc<dyn EntityHandler>> {
        None
    }

    fn entity_ai_handler(&self, data: &PackData, name: &str) -> Option<Arc<dyn EntityAiHandler>> {
        None
    }

    fn item_handler(&self, data: &PackData, name: &str, tag: &Compound) -> Option<Arc<dyn ItemHandler>> {
        None
    }

    fn biome(&self, data: &PackData, name: &str) -> Option<Biome> {
        None
    }

    fn parse_tags(&self, data: &PackData, tags: &mut RawTags) {}

    /// Banner pattern id → texture.
    fn banner_patterns(&self, out: &mut FxHashMap<String, String>) {}

    fn mcmeta(&self, data: &PackData, texture: &str) -> Option<Arc<McMeta>> {
        None
    }

    fn animation(&self, name: &str) -> Option<Arc<Animation>> {
        None
    }

    fn painting_variant(&self, id: &str) -> Option<&PaintingVariant> {
        None
    }

    fn entity_spawners(&self) -> &[Arc<EntitySpawner>] {
        &[]
    }

    fn font(&self, id: &str) -> Option<Arc<Font>> {
        None
    }

    /// Resource names and files of all textures in the groups.
    fn textures(&self, groups: &[TextureGroup]) -> Vec<(String, PathBuf)> {
        Vec::new()
    }

    fn color_maps(&self, out: &mut BTreeSet<String>) {}

    fn localisation(&self, key: &str, language: &str) -> Option<String> {
        None
    }
}

/// The active packs with all their data. Never changes once loaded, so it can be shared freely.
pub struct PackData {
    pub options: Arc<AppOptions>,
    /// Active packs. The first one has the highest priority.
    pub packs: Vec<Arc<dyn ResourcePack>>,
    pub files: FsIndex,
    pub config: Config,
    pub tags: Tags,
    pub tints: Tints,
    /// The images that turn temperature and humidity into colours, by name.
    pub color_maps: Vec<(String, Image)>,
    pub translations: Translations,
    pub biome_ids: BiomeIds,
    pub block_ids: BlockIds,
    pub atlas: Atlas,
    pub connected_textures: ConnectedTextures,
    pub bedrock: bedrock::BedrockTables,
    pub modifiers: ModifierLibrary,
    pub locators: Locators,
    pub lighting: Lighting,
    pub builtins: Builtins,
    pub entity_builtins: crate::entity::EntityBuiltins,
    pub materials: MaterialLibrary,
    texture_info: RwLock<FxHashMap<PathBuf, TextureInfo>>,
}

/// Finds the format of a pack and reads it.
pub fn open_pack(info: PackInfo) -> Arc<dyn ResourcePack> {
    if hytale::HytalePack::supports(&info.folder) {
        Arc::new(hytale::HytalePack::open(info))
    } else if bedrock::BedrockPack::supports(&info.folder) {
        Arc::new(bedrock::BedrockPack::open(info))
    } else {
        Arc::new(java::JavaPack::open(info))
    }
}

/// Textures of blocks that newer versions of the game have in another place. Mods and the
/// definitions of the exporter use both names.
const MOVED_TEXTURES: [[&str; 2]; 5] = [
    ["minecraft:block/chain", "minecraft:block/iron_chain"],
    ["minecraft:block/purpur_pillar", "minecraft:block/purpur_pillar_side"],
    ["minecraft:block/quartz_pillar", "minecraft:block/quartz_pillar_side"],
    ["minecraft:entity/banner_base", "minecraft:entity/banner/banner_base"],
    ["minecraft:entity/end_portal", "minecraft:entity/end_portal/end_portal"],
];

impl PackData {
    pub(crate) fn empty(options: Arc<AppOptions>) -> Self {
        Self {
            options,
            packs: Vec::new(),
            files: FsIndex::default(),
            config: Config::default(),
            tags: Tags::default(),
            tints: Tints::default(),
            color_maps: Vec::new(),
            translations: Translations::default(),
            biome_ids: BiomeIds::default(),
            block_ids: BlockIds::default(),
            atlas: Atlas::default(),
            connected_textures: ConnectedTextures::default(),
            bedrock: bedrock::BedrockTables::default(),
            modifiers: ModifierLibrary::default(),
            locators: Locators::default(),
            lighting: Lighting::default(),
            builtins: Builtins::default(),
            entity_builtins: crate::entity::EntityBuiltins::default(),
            materials: MaterialLibrary::default(),
            texture_info: RwLock::default(),
        }
    }

    /// Loads the packs, given from highest to lowest priority with all dependencies resolved.
    pub fn load(options: Arc<AppOptions>, packs: Vec<PackInfo>, progress: &Progress) -> Self {
        progress.begin("Loading resource packs", packs.len() as u64 + 4);
        let open = |info: PackInfo| {
            let pack = open_pack(info);
            progress.advance(1);
            pack
        };
        let mut res = Self::empty(options);
        res.packs = packs.into_par_iter().map(open).collect();

        // The order matters: each step can use the results of the ones before it.
        res.translations = Translations::load(&res);
        res.tags = Tags::load(&res);
        progress.advance(1);
        res.load_config();
        res.color_maps = res.load_color_maps();
        res.atlas = Atlas::load(&res);
        res.tints = Tints::load(&res);
        res.translations = std::mem::take(&mut res.translations).with_connections(&res);
        progress.advance(1);
        res.connected_textures = ConnectedTextures::load(&res);
        res.bedrock = bedrock::BedrockTables::load(&res);
        res.config.transparent_occlusion.extend(res.bedrock.transparent_blocks.iter().cloned());
        res.biome_ids = BiomeIds::load(&res);
        res.block_ids = BlockIds::load(&res);
        res.modifiers = ModifierLibrary::load(&res);
        res.locators = Locators::load(&res);
        res.lighting = Lighting::load(&res);
        progress.advance(1);
        let builtins = Builtins::load(&res);
        for (name, tint) in builtins.tints() {
            res.tints.add_fallback(name, tint.clone());
        }
        res.config.double_sided.extend(builtins.double_sided().map(str::to_owned));
        res.builtins = builtins;
        res.entity_builtins = crate::entity::EntityBuiltins::load(&res);
        res.materials = MaterialLibrary::load(&res);
        for pack in res.packs.clone().iter().rev() {
            pack.post_load(&mut res);
        }
        crate::color::set_gamut(res.config.gamut);
        progress.finish();
        res
    }

    fn load_config(&mut self) {
        self.config = Config::defaults(&self.tags);
        for pack in self.packs.iter().rev() {
            if let Some(value) = crate::util::json::read_optional(&pack.info().folder.join("miex_config.json")) {
                self.config.apply_value(&value, &self.tags);
            }
        }
        // Tints are decoded into this gamut while loading.
        crate::color::set_gamut(self.config.gamut);
    }

    fn load_color_maps(&self) -> Vec<(String, Image)> {
        let mut names = BTreeSet::new();
        self.packs.iter().for_each(|p| p.color_maps(&mut names));
        let load = |name: String| {
            let (namespace, path) = crate::util::split_namespace(&name);
            let file = self.texture(&format!("{namespace}:colormap/{path}"))?;
            match Image::read(&file) {
                Ok(image) => Some((name, image)),
                Err(e) => {
                    log::warn(format_args!("Could not read the colour map {}: {e}", file.display()));
                    None
                }
            }
        };
        names.into_iter().filter_map(load).collect()
    }

    /// Active packs from lowest to highest priority, for data where later files override
    /// earlier ones.
    pub fn packs_bottom_up(&self) -> impl Iterator<Item = &Arc<dyn ResourcePack>> {
        self.packs.iter().rev()
    }

    pub fn resource(&self, name: &str, kind: &str, category: &str, extension: &str) -> Option<PathBuf> {
        self.packs.iter().find_map(|p| p.resource(self, name, kind, category, extension))
    }

    pub fn texture(&self, name: &str) -> Option<PathBuf> {
        let find = |name: &str| self.packs.iter().find_map(|p| p.texture(self, name));
        find(name).or_else(|| {
            let [old, new] = MOVED_TEXTURES.iter().find(|names| names.contains(&name))?;
            find(if name == *old { new } else { old })
        })
    }

    /// Whether one of the first `limit` packs, other than the base pack, has its own version of
    /// the file. Packs made from a whole game folder carry plain copies of the base pack's files.
    pub fn has_override(&self, name: &str, kind: &str, extension: &str, category: &str, limit: usize) -> bool {
        let read = |p: &Arc<dyn ResourcePack>| {
            p.resource(self, name, kind, category, extension).and_then(|f| json::read_optional(&f))
        };
        let is_base = |p: &&Arc<dyn ResourcePack>| p.info().id == BASE_PACK;
        let files: Vec<_> = self.packs.iter().take(limit).filter(|p| !is_base(p)).filter_map(read).collect();
        if files.is_empty() {
            return false;
        }
        let base = self.packs.iter().find(is_base).and_then(read);
        files.into_iter().any(|f| Some(f) != base)
    }

    /// Combines what all packs say about a biome.
    pub fn biome(&self, name: &str) -> Biome {
        let mut res = Biome::new(name);
        for biome in self.packs.iter().filter_map(|p| p.biome(self, name)) {
            res.merge_behind(&biome);
        }
        res
    }

    pub fn mcmeta(&self, texture: &str) -> Option<Arc<McMeta>> {
        self.packs.iter().find_map(|p| p.mcmeta(self, texture))
    }

    pub fn model_handler(&self, name: &str) -> Option<Arc<dyn ModelHandler>> {
        self.packs.iter().find_map(|p| p.model_handler(self, name))
    }

    pub fn entity_handler(&self, name: &str) -> Option<Arc<dyn EntityHandler>> {
        self.packs.iter().find_map(|p| p.entity_handler(self, name)).or_else(|| self.entity_builtins.get(name))
    }

    pub fn entity_ai_handler(&self, name: &str) -> Option<Arc<dyn EntityAiHandler>> {
        self.packs.iter().find_map(|p| p.entity_ai_handler(self, name))
    }

    pub fn item_handler(&self, name: &str, tag: &Compound) -> Option<Arc<dyn ItemHandler>> {
        self.packs.iter().find_map(|p| p.item_handler(self, name, tag))
    }

    pub fn animation(&self, name: &str) -> Option<Arc<Animation>> {
        self.packs.iter().find_map(|p| p.animation(name))
    }

    pub fn painting_variant(&self, id: &str) -> Option<&PaintingVariant> {
        self.packs.iter().find_map(|p| p.painting_variant(id))
    }

    pub fn entity_spawners(&self) -> impl Iterator<Item = &Arc<EntitySpawner>> {
        self.packs.iter().flat_map(|p| p.entity_spawners())
    }

    pub fn font(&self, id: &str) -> Option<Arc<Font>> {
        self.packs.iter().find_map(|p| p.font(id))
    }

    pub fn localisation(&self, key: &str, language: Option<&str>) -> Option<String> {
        let language = language.unwrap_or(&self.config.default_localisation);
        self.packs.iter().find_map(|p| p.localisation(key, language))
    }

    /// The rules that apply to blocks of a world of the given kind.
    pub fn connections(&self, kind: WorldKind) -> &crate::translation::BlockConnectionsTranslation {
        match kind {
            WorldKind::Java => &self.translations.java_connections,
            WorldKind::Bedrock => &self.translations.bedrock_connections,
            WorldKind::Hytale => &self.translations.hytale_connections,
        }
    }

    /// Size and transparency of an image file. Each file is only read once.
    pub fn texture_info(&self, path: &Path) -> TextureInfo {
        if let Some(info) = self.texture_info.read().get(path) {
            return *info;
        }
        let info = match Image::read(path) {
            Ok(image) => TextureInfo::of(&image),
            Err(e) => {
                log::warn_once(format_args!("Could not read {}: {e}", path.display()));
                TextureInfo::default()
            }
        };
        self.texture_info.write().insert(path.to_owned(), info);
        info
    }

    /// Forgets what is known about a file that has just been written.
    pub fn file_changed(&self, path: &Path) {
        self.texture_info.write().remove(path);
        self.files.clear();
    }

    /// The average colour of a texture as `0xFFRRGGBB`, or 0 if it does not exist.
    pub fn default_color(&self, texture: &str) -> i32 {
        self.texture(texture).map_or(0, |path| self.texture_info(&path).average)
    }
}

/// Splits `<kind>;<namespace>:<path>` into its parts. The defaults are `kind` and `minecraft`.
pub fn split_resource_name<'a>(name: &'a str, kind: &'a str) -> (&'a str, &'a str, &'a str) {
    let (kind, name) = name.split_once(';').unwrap_or((kind, name));
    let (namespace, path) = name.split_once(':').unwrap_or(("minecraft", name));
    (kind, namespace, path)
}

/// The interned name of a colour map such as `minecraft:grass`.
pub fn color_map_id(name: &str) -> u32 {
    intern::intern(&crate::util::with_namespace(name))
}
