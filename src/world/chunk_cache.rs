use super::chunk::ChunkData;
use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use std::sync::{Arc, OnceLock};

type Slot = Arc<OnceLock<Option<Arc<ChunkData>>>>;

struct Entry {
    slot: Slot,
    size: usize,
    last_used: u64,
}

#[derive(Default)]
struct Shard {
    chunks: FxHashMap<(i32, i32), Entry>,
    size: usize,
    clock: u64,
}

const SHARDS: usize = 64;

/// The most recently used chunks, up to a fixed amount of memory. Old ones are dropped when new
/// ones arrive, so nothing has to run in the background.
pub struct ChunkCache {
    shards: Vec<Mutex<Shard>>,
    shard_capacity: usize,
}

impl ChunkCache {
    pub fn new(capacity: usize) -> Self {
        Self { shards: (0..SHARDS).map(|_| Mutex::default()).collect(), shard_capacity: capacity / SHARDS }
    }

    /// Returns the chunk, calling `load` if it is not cached. Threads that want the same chunk
    /// wait for the one that is loading it.
    pub fn get(&self, x: i32, z: i32, load: impl FnOnce() -> Option<ChunkData>) -> Option<Arc<ChunkData>> {
        let shard = &self.shards[((x & 7) | (z & 7) << 3) as usize];
        let slot = {
            let mut shard = shard.lock();
            shard.clock += 1;
            let clock = shard.clock;
            let entry = shard.chunks.entry((x, z)).or_insert_with(|| Entry { slot: Slot::default(), size: 0, last_used: 0 });
            entry.last_used = clock;
            entry.slot.clone()
        };
        let mut loaded = false;
        let chunk = slot
            .get_or_init(|| {
                loaded = true;
                load().map(Arc::new)
            })
            .clone();
        if loaded {
            self.added(&mut shard.lock(), (x, z), chunk.as_ref().map_or(256, |c| c.size()));
        }
        chunk
    }

    fn added(&self, shard: &mut Shard, key: (i32, i32), size: usize) {
        if let Some(entry) = shard.chunks.get_mut(&key) {
            shard.size += size - entry.size;
            entry.size = size;
        }
        while shard.size > self.shard_capacity {
            let oldest = shard.chunks.iter().filter(|(k, e)| **k != key && e.size > 0).min_by_key(|(_, e)| e.last_used);
            let Some(oldest) = oldest.map(|(k, _)| *k) else { break };
            if let Some(entry) = shard.chunks.remove(&oldest) {
                shard.size -= entry.size;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_the_oldest_chunk() {
        let size = ChunkData::new(0, 0, 1).size();
        let cache = ChunkCache::new(size * 2 * SHARDS);
        let mut loads = 0;
        for x in [0, 8, 0, 16, 0, 8] {
            cache.get(x, 0, || {
                loads += 1;
                Some(ChunkData::new(0, 0, 1))
            });
        }
        // 8 was evicted by 16, because 0 had been used again.
        assert_eq!(loads, 4);
    }
}
