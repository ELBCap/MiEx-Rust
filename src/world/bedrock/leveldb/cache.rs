//! Keeps the blocks that were used last in memory.

use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use std::sync::Arc;

/// Per generation, of which there are two.
const GENERATION_BYTES: usize = 64 << 20;

/// The table and the offset in its file.
type Key = (usize, u64);
type Generation = FxHashMap<Key, Arc<Vec<u8>>>;

#[derive(Default)]
struct Generations {
    current: Generation,
    previous: Generation,
    /// The size of the blocks in `current`.
    bytes: usize,
}

impl Generations {
    fn insert(&mut self, key: Key, block: Arc<Vec<u8>>) {
        if self.bytes + block.len() > GENERATION_BYTES {
            self.previous = std::mem::take(&mut self.current);
            self.bytes = 0;
        }
        self.bytes += block.len();
        self.current.insert(key, block);
    }
}

#[derive(Default)]
pub struct BlockCache(Mutex<Generations>);

impl BlockCache {
    pub fn get<E>(&self, key: Key, load: impl FnOnce() -> Result<Vec<u8>, E>) -> Result<Arc<Vec<u8>>, E> {
        {
            let mut generations = self.0.lock();
            if let Some(block) = generations.current.get(&key) {
                return Ok(block.clone());
            }
            if let Some(block) = generations.previous.remove(&key) {
                generations.insert(key, block.clone());
                return Ok(block);
            }
        }
        // Two threads may load the same block, which is better than waiting for each other.
        let block = Arc::new(load()?);
        let mut generations = self.0.lock();
        if !generations.current.contains_key(&key) {
            generations.insert(key, block.clone());
        }
        Ok(block)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forgets_old_blocks() {
        let cache = BlockCache::default();
        let load = |offset| cache.get((0, offset), || Ok::<_, ()>(vec![0; GENERATION_BYTES / 2]));
        for offset in 0..6 {
            assert!(load(offset).is_ok());
        }
        assert_eq!(cache.get((0, 5), || Err(())).map(|b| b.len()), Ok(GENERATION_BYTES / 2));
        assert_eq!(cache.get((0, 0), || Err(())), Err(()));
    }
}
