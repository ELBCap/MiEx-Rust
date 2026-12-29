//! Hytale worlds.

mod bson;
mod bytes;
mod column;
mod entity;
pub mod names;
mod storage;
#[cfg(test)]
mod tests;

use super::{ChunkData, DimensionSource, Player, RegionMap, WorldKind, WorldSource};
use crate::nbt::Compound;
use crate::session::Session;
use crate::util::json::{self, JsonExt, ObjectExt, Value};
use crate::util::log;
use parking_lot::Mutex;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use storage::IndexedStorage;

struct Dimension {
    /// Unique, unlike the names that players give to worlds.
    name: String,
    folder: String,
}

pub struct HytaleWorld {
    folder: PathBuf,
    dimensions: Vec<Dimension>,
}

impl HytaleWorld {
    pub fn supports(folder: &Path) -> bool {
        folder.join("universe/worlds").is_dir()
    }

    pub fn open(folder: &Path) -> io::Result<Self> {
        Ok(Self { folder: folder.to_owned(), dimensions: find_dimensions(&folder.join("universe/worlds"))? })
    }

    fn read_player(&self, path: &Path) -> Option<Player> {
        let uuid = path.file_name()?.to_str()?.strip_suffix(".json")?.to_owned();
        let root = json::read_optional(path)?;
        let components = root.get_object("Components")?;
        let player = components.get_object("Player")?.get_object("PlayerData")?;
        let world = player.get_text("World").filter(|w| !w.is_empty())?;
        let last = player.get_object("PerWorldData").and_then(|w| w.get_object(&world)?.get_object("LastPosition"));
        let current = components.get_object("Transform").and_then(|t| t.get_object("Position"));
        let coordinate = |axis| last.and_then(|p| p.get(axis)).or_else(|| current?.get(axis)).and_then(JsonExt::f64);
        // The display name is a message, which can be wrapped in another object.
        let display = components.get_object("DisplayName").map(|d| d.get_object("DisplayName").unwrap_or(d));
        let name = display.and_then(|d| d.get_text("RawText"));
        let name = name.or_else(|| components.get_object("Nameplate")?.get_text("Text"));
        let dimension = self.dimensions.iter().find(|d| d.folder == world).map(|d| d.name.clone());
        Some(Player {
            name: name.unwrap_or_else(|| uuid.clone()),
            uuid,
            position: ["X", "Y", "Z"].map(|axis| coordinate(axis).unwrap_or(0.0)),
            dimension: dimension.unwrap_or(world),
            data: Compound::from_json(components),
        })
    }
}

/// The worlds of the universe that are saved in the game's own format, the main one first.
fn find_dimensions(folder: &Path) -> io::Result<Vec<Dimension>> {
    let mut folders: Vec<PathBuf> = std::fs::read_dir(folder)?.flatten().map(|e| e.path()).collect();
    folders.sort_by_key(|f| (!f.ends_with("default"), f.clone()));
    let mut res: Vec<Dimension> = Vec::new();
    for path in folders.iter().filter(|f| f.join("chunks").is_dir()) {
        let Some(folder) = path.file_name().and_then(|n| n.to_str()) else { continue };
        let Some(config) = json::read_optional(&path.join("config.json")) else { continue };
        let storage = config.get_object("ChunkStorage").and_then(|s| s.get_text("Type"));
        if storage.as_deref() != Some("Hytale") {
            log::warn(format_args!("The world {folder} is not saved in a supported format"));
            continue;
        }
        let display = config.get("DisplayName").and_then(Value::as_str).unwrap_or(folder);
        let mut name = display.to_owned();
        let mut counter = 2;
        while res.iter().any(|d| d.name == name) {
            name = format!("{display}_{counter}");
            counter += 1;
        }
        res.push(Dimension { name, folder: folder.to_owned() });
    }
    Ok(res)
}

impl WorldSource for HytaleWorld {
    fn kind(&self) -> WorldKind {
        WorldKind::Hytale
    }

    fn data_version(&self) -> i32 {
        0
    }

    fn dimensions(&self) -> Vec<String> {
        self.dimensions.iter().map(|d| d.name.clone()).collect()
    }

    fn players(&self) -> Vec<Player> {
        let files = std::fs::read_dir(self.folder.join("universe/players")).into_iter().flatten().flatten();
        files.filter_map(|f| self.read_player(&f.path())).collect()
    }

    fn open_dimension(&self, name: &str) -> io::Result<Arc<dyn DimensionSource>> {
        let dimension = self.dimensions.iter().find(|d| d.name == name).ok_or(io::ErrorKind::NotFound)?;
        let folder = self.folder.join("universe/worlds").join(&dimension.folder).join("chunks");
        let mut regions = RegionMap::default();
        for entry in std::fs::read_dir(folder)?.flatten() {
            let Some((x, z)) = entry.file_name().to_str().and_then(region_position) else { continue };
            let region = Arc::new(Region { path: entry.path(), file: OnceLock::new() });
            for i in 0..4 {
                regions.insert(x * 2 + i % 2, z * 2 + i / 2, region.clone());
            }
        }
        Ok(Arc::new(HytaleDimension { regions, columns: ColumnCache::new(64), entities: ColumnCache::new(16) }))
    }
}

/// Parses `<x>.<z>.region.bin`.
fn region_position(file_name: &str) -> Option<(i32, i32)> {
    let (x, z) = file_name.strip_suffix(".region.bin")?.split_once('.')?;
    let in_range = |v: &i32| v.unsigned_abs() < 1 << 24;
    Some((x.parse().ok().filter(in_range)?, z.parse().ok().filter(in_range)?))
}

/// 32x32 columns, which are 64x64 chunks.
struct Region {
    path: PathBuf,
    file: OnceLock<Option<IndexedStorage>>,
}

impl Region {
    fn file(&self) -> Option<&IndexedStorage> {
        let open = || match IndexedStorage::open(&self.path) {
            Ok(file) => Some(file),
            Err(e) => {
                log::error(format_args!("Could not open {}: {e}", self.path.display()));
                None
            }
        };
        self.file.get_or_init(open).as_ref()
    }
}

type Slot<T> = Arc<OnceLock<Option<T>>>;

/// The session (block ids belong to one) and the position of a column.
type ColumnKey = (u64, i32, i32);

/// The columns that were used last. The chunks of a column are usually wanted at about the same
/// time, so each column only has to be decoded once.
struct ColumnCache<T> {
    /// The most recent one last.
    slots: Mutex<Vec<(ColumnKey, Slot<T>)>>,
    capacity: usize,
}

impl<T> ColumnCache<T> {
    fn new(capacity: usize) -> Self {
        Self { slots: Mutex::default(), capacity }
    }

    fn get(&self, key: ColumnKey) -> Slot<T> {
        let mut slots = self.slots.lock();
        let slot = match slots.iter().position(|(k, _)| *k == key) {
            Some(index) => slots.remove(index).1,
            None => Slot::default(),
        };
        if slots.len() >= self.capacity {
            slots.remove(0);
        }
        slots.push((key, slot.clone()));
        slot
    }

    fn remove(&self, slot: &Slot<T>) {
        self.slots.lock().retain(|(_, s)| !Arc::ptr_eq(s, slot));
    }
}

/// The chunks of a column that nobody has asked for yet.
type Chunks = Mutex<[Option<ChunkData>; 4]>;

struct HytaleDimension {
    regions: RegionMap<Arc<Region>>,
    columns: ColumnCache<Chunks>,
    entities: ColumnCache<Vec<((i32, i32), Compound)>>,
}

/// The position of a column in its region.
fn blob_index(column_x: i32, column_z: i32) -> usize {
    ((column_z & 31) << 5 | column_x & 31) as usize
}

impl HytaleDimension {
    fn read_column(&self, x: i32, z: i32) -> io::Result<Option<Vec<u8>>> {
        let file = self.regions.for_chunk(x, z).and_then(|r| r.file());
        file.map_or(Ok(None), |f| f.read_blob(blob_index(x >> 1, z >> 1)))
    }
}

impl DimensionSource for HytaleDimension {
    fn region_bounds(&self) -> Option<((i32, i32), (i32, i32))> {
        (!self.regions.is_empty()).then_some((self.regions.min, self.regions.max))
    }

    fn regions(&self) -> Vec<(i32, i32)> {
        self.regions.positions().collect()
    }

    fn has_chunk(&self, x: i32, z: i32) -> bool {
        let file = self.regions.for_chunk(x, z).and_then(|r| r.file());
        file.is_some_and(|f| f.has_blob(blob_index(x >> 1, z >> 1)))
    }

    fn load_chunk(&self, session: &Session, x: i32, z: i32) -> io::Result<Option<ChunkData>> {
        let quarter = ((z & 1) << 1 | x & 1) as usize;
        loop {
            let slot = self.columns.get((session.chunks.id, x >> 1, z >> 1));
            let mut error = None;
            let column = slot.get_or_init(|| {
                let read = || self.read_column(x, z)?.map(|data| column::read_column(session, &data)).transpose();
                match read() {
                    Ok(chunks) => chunks.map(|c| Mutex::new(c.map(Some))),
                    Err(e) => {
                        error = Some(e);
                        None
                    }
                }
            });
            if let Some(e) = error {
                return Err(e);
            }
            let Some(column) = column else { return Ok(None) };
            let mut chunks = column.lock();
            let chunk = chunks[quarter].take();
            if chunk.is_none() || chunks.iter().all(Option::is_none) {
                // Used up, so the next request has to read it again.
                self.columns.remove(&slot);
            }
            if chunk.is_some() {
                return Ok(chunk);
            }
        }
    }

    fn load_entities(&self, x: i32, z: i32) -> io::Result<Vec<Compound>> {
        let slot = self.entities.get((0, x >> 1, z >> 1));
        let entities = match slot.get() {
            Some(entities) => entities,
            None => {
                let data = self.read_column(x, z)?;
                let entities = data.map(|d| entity::read_entities(&d)).transpose()?;
                slot.get_or_init(|| entities)
            }
        };
        let found = entities.iter().flatten().filter(|(chunk, _)| *chunk == (x, z));
        Ok(found.map(|(_, e)| e.clone()).collect())
    }
}
