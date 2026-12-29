use rustc_hash::FxHashMap;

/// A set of regions of 32x32 chunks, looked up by position.
#[derive(Clone, Debug)]
pub struct RegionMap<T> {
    regions: FxHashMap<(i32, i32), T>,
    /// Smallest and largest region coordinates.
    pub min: (i32, i32),
    pub max: (i32, i32),
}

impl<T> Default for RegionMap<T> {
    fn default() -> Self {
        Self { regions: FxHashMap::default(), min: (0, 0), max: (-1, -1) }
    }
}

impl<T> RegionMap<T> {
    pub fn insert(&mut self, x: i32, z: i32, region: T) {
        if self.regions.is_empty() {
            (self.min, self.max) = ((x, z), (x, z));
        }
        self.min = (self.min.0.min(x), self.min.1.min(z));
        self.max = (self.max.0.max(x), self.max.1.max(z));
        self.regions.insert((x, z), region);
    }

    pub fn get(&self, x: i32, z: i32) -> Option<&T> {
        self.regions.get(&(x, z))
    }

    pub fn for_chunk(&self, chunk_x: i32, chunk_z: i32) -> Option<&T> {
        self.get(chunk_x >> 5, chunk_z >> 5)
    }

    pub fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }

    pub fn len(&self) -> usize {
        self.regions.len()
    }

    pub fn positions(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.regions.keys().copied()
    }
}
