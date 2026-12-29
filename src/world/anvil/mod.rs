//! Minecraft Java Edition worlds.

pub mod ids;
mod reader;
pub(super) mod region;

use super::{DimensionSource, Player, RegionMap, WorldKind, WorldSource};
use crate::nbt::{self, Compound, Endian};
use crate::session::Session;
use crate::util::log;
use region::RegionFile;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

pub struct AnvilWorld {
    folder: PathBuf,
    data_version: i32,
}

impl AnvilWorld {
    pub fn supports(folder: &Path) -> bool {
        folder.join("level.dat").is_file() && !find_dimensions(folder).is_empty()
    }

    pub fn open(folder: &Path) -> Self {
        let data_version = match nbt::read_file(&folder.join("level.dat")) {
            Ok(root) => {
                let data = root.compound("Data").unwrap_or(&root);
                let version = data.compound("Version").and_then(|v| v.i32("Id"));
                version.or_else(|| data.i32("DataVersion")).unwrap_or(0)
            }
            Err(e) => {
                log::warn(format_args!("Could not read level.dat: {e}"));
                0
            }
        };
        Self { folder: folder.to_owned(), data_version }
    }

    fn region_folder(&self, dimension: &str) -> PathBuf {
        let direct = match dimension {
            "overworld" => self.folder.join("region"),
            "the_nether" => self.folder.join("DIM-1/region"),
            "the_end" => self.folder.join("DIM1/region"),
            other => self.folder.join(other).join("region"),
        };
        if direct.is_dir() { direct } else { self.folder.join("dimensions").join(dimension).join("region") }
    }
}

fn subfolders(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut res: Vec<PathBuf> = entries.map(|e| e.path()).filter(|p| p.is_dir()).collect();
    res.sort();
    res
}

fn find_dimensions(folder: &Path) -> Vec<String> {
    let mut res = Vec::new();
    if folder.join("region").is_dir() {
        res.push("overworld".to_owned());
    }
    for sub in subfolders(folder) {
        find_dimensions_in(&sub, "", 0, &mut res);
    }
    // The main dimensions first, whatever their folders are called.
    let rank = |name: &String| match name.rsplit(['/', ':']).next() {
        Some("overworld") => 0,
        Some("the_nether") => 1,
        Some("the_end") => 2,
        _ => 3,
    };
    res.sort_by_key(rank);
    res.dedup();
    res
}

fn find_dimensions_in(folder: &Path, parent: &str, depth: usize, out: &mut Vec<String>) {
    let Some(name) = folder.file_name().and_then(|n| n.to_str()) else { return };
    if folder.join("region").is_dir() {
        let name = match name {
            "DIM-1" => "the_nether",
            "DIM1" => "the_end",
            name => name,
        };
        out.push(format!("{}{name}", parent.strip_prefix("dimensions/").unwrap_or(parent)));
    } else if depth < 8 {
        for sub in subfolders(folder) {
            find_dimensions_in(&sub, &format!("{parent}{name}/"), depth + 1, out);
        }
    }
}

/// Whether the game has the world open. Never changes the file.
#[cfg(windows)]
fn is_locked(folder: &Path) -> bool {
    // The game locks a range of session.lock, which makes reading it fail.
    match std::fs::read(folder.join("session.lock")) {
        Err(e) => matches!(e.raw_os_error(), Some(32 | 33)),
        Ok(_) => false,
    }
}

#[cfg(not(windows))]
fn is_locked(_folder: &Path) -> bool {
    false
}

impl WorldSource for AnvilWorld {
    fn kind(&self) -> WorldKind {
        WorldKind::Java
    }

    fn data_version(&self) -> i32 {
        self.data_version
    }

    fn dimensions(&self) -> Vec<String> {
        find_dimensions(&self.folder)
    }

    fn players(&self) -> Vec<Player> {
        let mut res = Vec::new();
        for folder in ["playerdata", "players/data"] {
            for entry in std::fs::read_dir(self.folder.join(folder)).into_iter().flatten().flatten() {
                res.extend(Player::from_file(&entry.path()));
            }
        }
        res
    }

    fn open_dimension(&self, name: &str) -> io::Result<Arc<dyn DimensionSource>> {
        if is_locked(&self.folder) {
            log::warn("The world is open in the game. Recent changes may be missing until it is saved.");
        }
        let folder = self.region_folder(name);
        let entities = folder.with_file_name("entities");
        let mut regions = RegionMap::default();
        if folder.is_dir() {
            for entry in std::fs::read_dir(&folder)?.flatten() {
                let file_name = entry.file_name();
                let mut parts = file_name.to_str().unwrap_or_default().split('.');
                let (Some("r"), Some(x), Some(z), Some("mca"), None) =
                    (parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
                else {
                    continue;
                };
                if let (Ok(x), Ok(z)) = (x.parse(), z.parse()) {
                    let region = Region {
                        blocks: LazyRegion::new(entry.path()),
                        entities: LazyRegion::new(entities.join(&file_name)),
                    };
                    regions.insert(x, z, region);
                }
            }
        }
        Ok(Arc::new(AnvilDimension { regions }))
    }

    fn map(&self, id: i64) -> Option<Compound> {
        let data = self.folder.join("data");
        let files = [data.join(format!("map_{id}.dat")), data.join(format!("minecraft/maps/{id}.dat"))];
        let file = files.into_iter().find(|file| file.is_file())?;
        match nbt::read_file(&file) {
            Ok(root) => root.compound("data").cloned(),
            Err(e) => {
                log::warn(format_args!("Could not read {}: {e}", file.display()));
                None
            }
        }
    }
}

struct LazyRegion {
    path: PathBuf,
    file: OnceLock<Option<RegionFile>>,
}

impl LazyRegion {
    fn new(path: PathBuf) -> Self {
        Self { path, file: OnceLock::new() }
    }

    fn get(&self) -> Option<&RegionFile> {
        let open = || match RegionFile::open(&self.path) {
            Ok(file) => Some(file),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => {
                log::error(format_args!("Could not open {}: {e}", self.path.display()));
                None
            }
        };
        self.file.get_or_init(open).as_ref()
    }

    fn read(&self, x: i32, z: i32) -> io::Result<Option<Compound>> {
        let Some(data) = self.get().map(|f| f.read_chunk(x, z)).transpose()?.flatten() else { return Ok(None) };
        nbt::Reader::new(&data, Endian::Big).read_root().map(Some)
    }
}

struct Region {
    blocks: LazyRegion,
    /// Entities have files of their own since 1.17.
    entities: LazyRegion,
}

struct AnvilDimension {
    regions: RegionMap<Region>,
}

impl DimensionSource for AnvilDimension {
    fn region_bounds(&self) -> Option<((i32, i32), (i32, i32))> {
        (!self.regions.is_empty()).then_some((self.regions.min, self.regions.max))
    }

    fn regions(&self) -> Vec<(i32, i32)> {
        self.regions.positions().collect()
    }

    fn has_chunk(&self, x: i32, z: i32) -> bool {
        self.regions.for_chunk(x, z).and_then(|r| r.blocks.get()).is_some_and(|f| f.has_chunk(x, z))
    }

    fn load_chunk(&self, session: &Session, x: i32, z: i32) -> io::Result<Option<super::ChunkData>> {
        let Some(region) = self.regions.for_chunk(x, z) else { return Ok(None) };
        Ok(region.blocks.read(x, z)?.and_then(|root| reader::read_chunk(session, &root, x, z)))
    }

    fn load_entities(&self, x: i32, z: i32) -> io::Result<Vec<Compound>> {
        let Some(region) = self.regions.for_chunk(x, z) else { return Ok(Vec::new()) };
        let root = match region.entities.get() {
            Some(_) => region.entities.read(x, z)?,
            None => region.blocks.read(x, z)?,
        };
        let Some(root) = root else { return Ok(Vec::new()) };
        let list = root.list("Entities").or_else(|| root.compound("Level")?.list("Entities"));
        Ok(list.unwrap_or_default().iter().filter_map(|e| e.as_compound().cloned()).collect())
    }
}
