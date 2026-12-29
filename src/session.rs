//! A set of loaded packs together with a world, and all caches that depend on them.

use crate::export::generated::GeneratedTextures;
use crate::export::settings::Region;
use crate::image::Image;
use crate::model::registry::{BlockStateRegistry, MissingAssets, ModelRegistry};
use crate::model::BlockStateHandler;
use crate::pack::java::JavaBlockStateHandler;
use crate::pack::PackData;
use crate::translation::BlockConnections;
use crate::world::biomes::BiomeRegistry;
use crate::world::block::BlockRegistry;
use crate::world::{Chunks, World};
use parking_lot::RwLock;
use std::ops::Deref;
use std::sync::Arc;

/// Changing the packs, the world or the dimension creates a new session, so nothing in here ever
/// has to be invalidated. Block and biome ids are only valid inside their session.
///
/// Dereferences to the [`PackData`].
pub struct Session {
    pub data: Arc<PackData>,
    pub world: Option<World>,
    pub blocks: BlockRegistry,
    pub biomes: BiomeRegistry,
    pub block_states: BlockStateRegistry,
    pub models: ModelRegistry,
    pub missing: MissingAssets,
    pub generated: GeneratedTextures,
    /// What is being exported, for `fillWorldBorders`. Empty means everything.
    pub export_regions: RwLock<Vec<Region>>,
    pub(crate) chunks: Chunks,
}

impl Deref for Session {
    type Target = PackData;
    fn deref(&self) -> &PackData {
        &self.data
    }
}

impl Session {
    pub fn new(data: Arc<PackData>, world: Option<World>) -> Self {
        Self {
            blocks: BlockRegistry::new(&data.config),
            biomes: BiomeRegistry::new(&data),
            block_states: BlockStateRegistry::default(),
            models: ModelRegistry::default(),
            missing: MissingAssets::default(),
            generated: GeneratedTextures::default(),
            export_regions: RwLock::default(),
            chunks: Chunks::default(),
            world,
            data,
        }
    }

    pub fn biome_id(&self, name: &str) -> i32 {
        self.biomes.id(&self.data, name)
    }

    pub(crate) fn block_connections(&self, name: &str, data_version: i32) -> Option<Arc<BlockConnections>> {
        let kind = self.world.as_ref()?.source.kind();
        self.data.connections(kind).get(name, data_version)
    }

    pub(crate) fn block_state_handler(&self, name: &str) -> Option<Arc<dyn BlockStateHandler>> {
        let handler = self.packs.iter().find_map(|p| p.block_state_handler(self, name));
        if handler.is_none() && name == "minecraft:air" {
            return Some(Arc::new(JavaBlockStateHandler::empty()));
        }
        handler
    }

    /// Whether liquids at a position are ignored, because it is outside of the export.
    pub(crate) fn is_cut_off(&self, x: i32, y: i32, z: i32) -> bool {
        self.config.fill_world_borders && {
            let regions = self.export_regions.read();
            !regions.is_empty() && !regions.iter().any(|region| region.contains(x, y, z))
        }
    }

    /// Saves a generated texture and returns its resource name.
    pub fn write_texture(&self, name: &str, image: &Image) -> String {
        let file = self.generated.file(&self.options, name);
        match self.generated.write(&self.options, name, image) {
            Ok(id) => {
                self.file_changed(&file);
                id
            }
            Err(e) => {
                crate::util::log::error_once(format_args!("Could not write {}: {e}", file.display()));
                self.generated.id(name)
            }
        }
    }

    /// Downloads a texture unless it already exists, and returns its resource name.
    pub fn download_texture(&self, name: &str, url: &str) -> String {
        let missing = !self.generated.exists(&self.options, name);
        let id = self.generated.download(&self.options, name, url);
        if missing {
            self.file_changed(&self.generated.file(&self.options, name));
        }
        id
    }
}
