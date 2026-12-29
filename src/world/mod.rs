//! Reading worlds. Each format implements [`WorldSource`] and [`DimensionSource`]; everything
//! else goes through [`Session`], which caches the chunks.

pub mod anvil;
pub mod bedrock;
pub mod biomes;
pub mod block;
pub mod chunk;
mod chunk_cache;
pub mod hytale;
pub mod player;
mod regions;

pub use chunk::ChunkData;
pub use player::Player;
pub use regions::RegionMap;

use crate::nbt::Compound;
use crate::session::Session;
use crate::util::log;
use chunk_cache::ChunkCache;
use smallvec::SmallVec;
use std::cell::RefCell;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WorldKind {
    Java,
    Bedrock,
    Hytale,
}

impl WorldKind {
    /// The folder with the translation tables.
    pub const fn source_name(self) -> &'static str {
        match self {
            Self::Java => "java",
            Self::Bedrock => "bedrock",
            Self::Hytale => "hytale",
        }
    }

    /// The pack that has to be active to export such a world.
    pub const fn required_pack(self) -> &'static str {
        match self {
            Self::Java | Self::Bedrock => "base_resource_pack",
            Self::Hytale => "base_resource_pack_hytale",
        }
    }
}

pub trait WorldSource: Send + Sync {
    fn kind(&self) -> WorldKind;
    /// The version of the game that saved the world.
    fn data_version(&self) -> i32;
    fn dimensions(&self) -> Vec<String>;
    fn players(&self) -> Vec<Player>;
    fn open_dimension(&self, name: &str) -> io::Result<Arc<dyn DimensionSource>>;
    /// The saved data of a map, with its pixels in `colors`.
    fn map(&self, _id: i64) -> Option<Compound> {
        None
    }
}

pub trait DimensionSource: Send + Sync {
    /// The smallest and largest region coordinates. A region has 32x32 chunks.
    fn region_bounds(&self) -> Option<((i32, i32), (i32, i32))>;
    fn regions(&self) -> Vec<(i32, i32)>;
    /// Whether a chunk is saved. Must be cheap.
    fn has_chunk(&self, x: i32, z: i32) -> bool;
    /// `None` when the chunk does not exist or is not fully generated.
    fn load_chunk(&self, session: &Session, x: i32, z: i32) -> io::Result<Option<ChunkData>>;
    /// The saved data of the entities in a chunk.
    fn load_entities(&self, x: i32, z: i32) -> io::Result<Vec<Compound>>;
}

/// Opens a world of any supported format.
pub fn open_world(folder: &Path) -> io::Result<Arc<dyn WorldSource>> {
    if bedrock::BedrockWorld::supports(folder) {
        return Ok(Arc::new(bedrock::BedrockWorld::open(folder)?));
    }
    if hytale::HytaleWorld::supports(folder) {
        return Ok(Arc::new(hytale::HytaleWorld::open(folder)?));
    }
    if anvil::AnvilWorld::supports(folder) {
        return Ok(Arc::new(anvil::AnvilWorld::open(folder)));
    }
    Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} is not a world", folder.display())))
}

/// Whether two names mean the same dimension. Names come with and without a namespace, and with
/// either separator.
pub fn same_dimension(a: &str, b: &str) -> bool {
    let short = |name: &str| name.trim_start_matches("minecraft").trim_start_matches([':', '/']).replace(':', "/");
    short(a).eq_ignore_ascii_case(&short(b))
}

/// A dimension of a world that is ready to be read.
#[derive(Clone)]
pub struct World {
    pub folder: PathBuf,
    pub source: Arc<dyn WorldSource>,
    pub dimension: String,
    pub chunks: Arc<dyn DimensionSource>,
}

impl World {
    pub fn open(folder: &Path, source: Arc<dyn WorldSource>, dimension: &str) -> io::Result<Self> {
        let chunks = source.open_dimension(dimension)?;
        Ok(Self { folder: folder.to_owned(), source, dimension: dimension.to_owned(), chunks })
    }

    pub fn name(&self) -> &str {
        self.folder.file_name().and_then(|n| n.to_str()).unwrap_or_default()
    }
}

const CACHE_BYTES: usize = 768 << 20;
const LOCAL_SLOTS: usize = 16;

type LocalSlot = (u64, i32, i32, Option<Arc<ChunkData>>);

thread_local! {
    /// The chunks this thread used last. Most lookups hit the same few chunks, and this way they
    /// touch no memory shared with other threads.
    static LOCAL: RefCell<[LocalSlot; LOCAL_SLOTS]> = RefCell::new(std::array::from_fn(|_| (0, 0, 0, None)));
}

/// The chunks of the session's world.
pub struct Chunks {
    id: u64,
    cache: ChunkCache,
}

impl Default for Chunks {
    fn default() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self { id: NEXT_ID.fetch_add(1, Ordering::Relaxed), cache: ChunkCache::new(CACHE_BYTES) }
    }
}

impl Session {
    pub fn chunk(&self, x: i32, z: i32) -> Option<Arc<ChunkData>> {
        self.with_chunk(x, z, |chunk| chunk.cloned())
    }

    /// Reads a chunk without changing its reference count.
    #[inline]
    pub fn with_chunk<R>(&self, x: i32, z: i32, f: impl FnOnce(Option<&Arc<ChunkData>>) -> R) -> R {
        let slot = ((x & 3) | (z & 3) << 2) as usize;
        LOCAL.with(|local| {
            {
                let local = local.borrow();
                let (session, cx, cz, chunk) = &local[slot];
                if (*session, *cx, *cz) == (self.chunks.id, x, z) {
                    return f(chunk.as_ref());
                }
            }
            let chunk = self.load_chunk(x, z);
            let mut local = local.borrow_mut();
            local[slot] = (self.chunks.id, x, z, chunk);
            f(local[slot].3.as_ref())
        })
    }

    fn load_chunk(&self, x: i32, z: i32) -> Option<Arc<ChunkData>> {
        let world = self.world.as_ref()?;
        self.chunks.cache.get(x, z, || match world.chunks.load_chunk(self, x, z) {
            Ok(chunk) => chunk,
            Err(e) => {
                log::error_once(format_args!("Could not read the chunk {x}, {z}: {e}"));
                None
            }
        })
    }

    /// The block at a position. Missing chunks count as air.
    #[inline]
    pub fn world_block(&self, x: i32, y: i32, z: i32, layer: usize) -> i32 {
        self.with_chunk(x >> 4, z >> 4, |chunk| {
            chunk.map_or(block::AIR, |c| c.block((x & 15) as usize, y, (z & 15) as usize, layer))
        })
    }

    /// The blocks of all layers at a position. Empty when the chunk is missing.
    pub fn world_blocks(&self, x: i32, y: i32, z: i32) -> SmallVec<[i32; 4]> {
        self.with_chunk(x >> 4, z >> 4, |chunk| match chunk {
            Some(c) => (0..c.layers.len()).map(|l| c.block((x & 15) as usize, y, (z & 15) as usize, l)).collect(),
            None => SmallVec::new(),
        })
    }

    /// The biome at a position, or -1.
    pub fn world_biome(&self, x: i32, y: i32, z: i32) -> i32 {
        self.with_chunk(x >> 4, z >> 4, |chunk| {
            chunk.map_or(-1, |c| c.biome((x & 15) as usize, y, (z & 15) as usize))
        })
    }

    /// The highest block of a column between two heights, or `None` when the chunk is missing.
    pub fn world_height(&self, x: i32, z: i32, min_y: i32, max_y: i32) -> Option<i32> {
        self.with_chunk(x >> 4, z >> 4, |chunk| {
            chunk.map(|c| i32::from(c.heights(min_y, max_y)[((z & 15) << 4 | x & 15) as usize]))
        })
    }

    /// The saved data of all entities in the chunks that overlap the area, ends included.
    pub fn world_entities(&self, min: (i32, i32), max: (i32, i32)) -> Vec<Compound> {
        let Some(world) = &self.world else { return Vec::new() };
        let mut res = Vec::new();
        for cz in min.1 >> 4..=max.1 >> 4 {
            for cx in min.0 >> 4..=max.0 >> 4 {
                match world.chunks.load_entities(cx, cz) {
                    Ok(entities) => res.extend(entities),
                    Err(e) => log::error_once(format_args!("Could not read the entities of chunk {cx}, {cz}: {e}")),
                }
            }
        }
        res
    }
}
