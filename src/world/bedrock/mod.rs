//! Worlds of Minecraft Bedrock Edition.

mod chunk;
mod cursor;
mod keys;
mod leveldb;
mod storage;
#[cfg(test)]
mod tests;

use super::{ChunkData, DimensionSource, Player, RegionMap, WorldKind, WorldSource};
use crate::nbt::Compound;
use crate::session::Session;
use crate::util::log;
use chunk::ChunkEntries;
use cursor::Cursor;
use keys::Dimension;
use leveldb::Database;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct BedrockWorld {
    /// The folder of the database.
    folder: PathBuf,
    players: Vec<Player>,
}

impl BedrockWorld {
    pub fn supports(folder: &Path) -> bool {
        folder.join("db").is_dir()
    }

    pub fn open(folder: &Path) -> io::Result<Self> {
        let folder = folder.join("db");
        let players = read_players(&Database::open(&folder)?);
        Ok(Self { folder, players })
    }
}

fn read_players(database: &Database) -> Vec<Player> {
    const LOCAL_PLAYER: &str = "~local_player";
    let mut res = Vec::new();
    for prefix in [LOCAL_PLAYER, "player"] {
        let entries = database.scan(prefix.as_bytes(), |_| true).unwrap_or_else(|e| {
            log::error(format_args!("Could not read the players: {e}"));
            Vec::new()
        });
        for (key, data) in entries {
            let key = String::from_utf8_lossy(&key);
            let name = match &*key {
                LOCAL_PLAYER => "Local Player",
                key => ["player_server_", "player_"].iter().find_map(|p| key.strip_prefix(p)).unwrap_or(key),
            };
            let data = Cursor::new(&data).compounds().into_iter().next();
            res.extend(data.and_then(|data| read_player(name, data)));
        }
    }
    res
}

/// Other entries of a player, such as the accounts that belong to it, have no position.
fn read_player(name: &str, data: Compound) -> Option<Player> {
    let [x, y, z, ..] = data.list("Pos")? else { return None };
    let position = [x, y, z].map(|v| v.as_f64());
    let dimension = data.i32("DimensionId").and_then(Dimension::from_id).unwrap_or(Dimension::Overworld);
    Some(Player {
        uuid: name.to_owned(),
        name: name.to_owned(),
        position,
        dimension: format!("minecraft:{}", dimension.name()),
        data,
    })
}

impl WorldSource for BedrockWorld {
    fn kind(&self) -> WorldKind {
        WorldKind::Bedrock
    }

    fn data_version(&self) -> i32 {
        chunk::DATA_VERSION
    }

    fn dimensions(&self) -> Vec<String> {
        Dimension::ALL.map(|d| d.name().to_owned()).into()
    }

    fn players(&self) -> Vec<Player> {
        self.players.clone()
    }

    /// Opens the database again, so that this shows what the game changed since the last time.
    fn open_dimension(&self, name: &str) -> io::Result<Arc<dyn DimensionSource>> {
        let missing = || io::Error::new(io::ErrorKind::NotFound, format!("no dimension {name}"));
        let dimension = Dimension::ALL.into_iter().find(|d| d.name() == name).ok_or_else(missing)?;
        Ok(Arc::new(BedrockDimension::new(Database::open(&self.folder)?, dimension)))
    }
}

/// A bit for each chunk of a region, one number per row.
type RegionChunks = [u32; 32];

struct BedrockDimension {
    database: Database,
    dimension: Dimension,
    regions: RegionMap<RegionChunks>,
}

impl BedrockDimension {
    fn new(database: Database, dimension: Dimension) -> Self {
        let chunks = database.collect_keys(|key| {
            let (key_dimension, x, z, kind) = keys::parse_chunk_key(key)?;
            (key_dimension == dimension && kind[0] == keys::SECTION).then(|| (x, z, kind[1]))
        });
        let mut found: rustc_hash::FxHashMap<(i32, i32), RegionChunks> = Default::default();
        for (x, z, _) in chunks {
            found.entry((x >> 5, z >> 5)).or_default()[(z & 31) as usize] |= 1 << (x & 31);
        }
        let mut regions = RegionMap::default();
        for ((x, z), chunks) in found {
            regions.insert(x, z, chunks);
        }
        Self { database, dimension, regions }
    }

    fn entries(&self, x: i32, z: i32) -> io::Result<ChunkEntries> {
        let own_kind = |key: &[u8]| keys::parse_chunk_key(key).filter(|k| k.0 == self.dimension).is_some();
        let mut res = ChunkEntries::default();
        let prefix = keys::chunk_prefix(self.dimension, x, z);
        for (key, data) in self.database.scan(&prefix, own_kind)? {
            res.add(&key[prefix.len()..], data);
        }
        Ok(res)
    }
}

impl DimensionSource for BedrockDimension {
    fn region_bounds(&self) -> Option<((i32, i32), (i32, i32))> {
        (!self.regions.is_empty()).then_some((self.regions.min, self.regions.max))
    }

    fn regions(&self) -> Vec<(i32, i32)> {
        self.regions.positions().collect()
    }

    fn has_chunk(&self, x: i32, z: i32) -> bool {
        self.regions.for_chunk(x, z).is_some_and(|rows| rows[(z & 31) as usize] >> (x & 31) & 1 != 0)
    }

    fn load_chunk(&self, session: &Session, x: i32, z: i32) -> io::Result<Option<ChunkData>> {
        if !self.has_chunk(x, z) {
            return Ok(None);
        }
        Ok(chunk::read_chunk(session, &self.entries(x, z)?, self.dimension, x, z))
    }

    fn load_entities(&self, x: i32, z: i32) -> io::Result<Vec<Compound>> {
        let entries = self.entries(x, z)?;
        let mut res = entries.item_frames(x, z);
        res.extend(entries.entities());
        let list = [b"digp", &keys::chunk_prefix(self.dimension, x, z)[..]].concat();
        if let Some(ids) = self.database.get(&list)? {
            for id in ids.chunks_exact(8) {
                let entity = self.database.get(&[b"actorprefix", id].concat())?;
                res.extend(entity.and_then(|data| Cursor::new(&data).compounds().into_iter().next()));
            }
        }
        // The rest of the program expects the name where Java Edition has it.
        for entity in &mut res {
            if let Some(name) = entity.text("identifier") {
                entity.set_str("id", name);
            }
        }
        Ok(res)
    }
}
