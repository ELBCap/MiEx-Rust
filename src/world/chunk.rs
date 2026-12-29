use super::block::AIR;
use crate::export::blended_biome::BlendedBiome;
use parking_lot::Mutex;
use std::sync::Arc;

pub const SECTION_BLOCKS: usize = 16 * 16 * 16;

/// 16x16x16 block ids in YZX order.
#[derive(Clone, Debug)]
pub enum Section {
    /// The same block everywhere, usually air or stone.
    Uniform(i32),
    Narrow(Box<[u16; SECTION_BLOCKS]>),
    Wide(Box<[i32; SECTION_BLOCKS]>),
}

impl Section {
    pub fn from_ids(ids: Box<[i32; SECTION_BLOCKS]>) -> Self {
        let first = ids[0];
        if ids.iter().all(|id| *id == first) {
            return Self::Uniform(first);
        }
        if ids.iter().all(|id| (0..=i32::from(u16::MAX)).contains(id)) {
            let mut narrow = Box::new([0; SECTION_BLOCKS]);
            for (to, from) in narrow.iter_mut().zip(ids.iter()) {
                *to = *from as u16;
            }
            return Self::Narrow(narrow);
        }
        Self::Wide(ids)
    }

    #[inline]
    pub fn get(&self, index: usize) -> i32 {
        match self {
            Self::Uniform(id) => *id,
            Self::Narrow(ids) => i32::from(ids[index]),
            Self::Wide(ids) => ids[index],
        }
    }

    pub fn set(&mut self, index: usize, id: i32) {
        if self.get(index) == id {
            return;
        }
        let mut ids = Box::new([0; SECTION_BLOCKS]);
        for (i, to) in ids.iter_mut().enumerate() {
            *to = self.get(i);
        }
        ids[index] = id;
        *self = Self::from_ids(ids);
    }

    pub fn is_air(&self) -> bool {
        matches!(self, Self::Uniform(AIR))
    }

    fn size(&self) -> usize {
        match self {
            Self::Uniform(_) => 0,
            Self::Narrow(_) => SECTION_BLOCKS * 2,
            Self::Wide(_) => SECTION_BLOCKS * 4,
        }
    }
}

impl Default for Section {
    fn default() -> Self {
        Self::Uniform(AIR)
    }
}

/// Biome colours that are stored in the chunk itself instead of depending on the biome.
pub trait ChunkTints: Send + Sync {
    /// Sets the colours of one corner of the block, given in local coordinates.
    fn add(&self, biome: &mut BlendedBiome, x: usize, y: i32, z: usize, corner: usize);
}

/// The blocks and biomes of a chunk. Immutable, so any number of threads can read it.
#[derive(Default)]
pub struct ChunkData {
    pub data_version: i32,
    /// Y coordinate of the lowest section, in sections.
    pub section_offset: i32,
    /// Layer 0 holds the blocks, layer 1 the water in waterlogged blocks.
    pub layers: Vec<Vec<Section>>,
    /// 4x4x4 biome ids for each section, in YZX order.
    pub biomes: Vec<Option<Box<[i32; 64]>>>,
    pub tints: Option<Box<dyn ChunkTints>>,
    heights: Mutex<Option<(i32, i32, Arc<[i16; 256]>)>>,
}

impl ChunkData {
    pub fn new(data_version: i32, section_offset: i32, sections: usize) -> Self {
        Self {
            data_version,
            section_offset,
            layers: vec![vec![Section::default(); sections]],
            biomes: vec![None; sections],
            tints: None,
            heights: Mutex::new(None),
        }
    }

    pub fn section_count(&self) -> usize {
        self.layers.first().map_or(0, Vec::len)
    }

    pub fn section_index(&self, y: i32) -> Option<usize> {
        usize::try_from((y >> 4) - self.section_offset).ok().filter(|i| *i < self.section_count())
    }

    #[inline]
    pub fn block(&self, x: usize, y: i32, z: usize, layer: usize) -> i32 {
        let Some(sections) = self.layers.get(layer) else { return AIR };
        match sections.get(((y >> 4) - self.section_offset) as usize) {
            Some(section) => section.get(((y & 15) as usize) << 8 | z << 4 | x),
            None => AIR,
        }
    }

    pub fn set_block(&mut self, x: usize, y: i32, z: usize, layer: usize, id: i32) {
        let Some(index) = self.section_index(y) else { return };
        while self.layers.len() <= layer {
            self.layers.push(vec![Section::default(); self.section_count()]);
        }
        self.layers[layer][index].set(((y & 15) as usize) << 8 | z << 4 | x, id);
    }

    pub fn set_section(&mut self, layer: usize, index: usize, section: Section) {
        while self.layers.len() <= layer {
            self.layers.push(vec![Section::default(); self.section_count()]);
        }
        self.layers[layer][index] = section;
    }

    /// The biome at local coordinates, or -1 if the chunk does not say.
    #[inline]
    pub fn biome(&self, x: usize, y: i32, z: usize) -> i32 {
        match self.biomes.get(((y >> 4) - self.section_offset) as usize) {
            Some(Some(section)) => section[((y & 15) as usize >> 2) << 4 | (z >> 2) << 2 | x >> 2],
            _ => -1,
        }
    }

    /// The highest block of each column between the two heights (the upper one is exclusive), or
    /// `min_y` when the column is empty. In ZX order.
    pub fn heights(&self, min_y: i32, max_y: i32) -> Arc<[i16; 256]> {
        if let Some((min, max, heights)) = &*self.heights.lock() {
            if (*min, *max) == (min_y, max_y) {
                return heights.clone();
            }
        }
        let heights = Arc::new(self.calculate_heights(min_y, max_y));
        *self.heights.lock() = Some((min_y, max_y, heights.clone()));
        heights
    }

    fn calculate_heights(&self, min_y: i32, max_y: i32) -> [i16; 256] {
        let bottom = self.section_offset * 16;
        let low = min_y.max(bottom);
        let high = max_y.min(bottom + self.section_count() as i32 * 16);
        let mut heights = [i16::MIN; 256];
        for layer in &self.layers {
            let mut y = high - 1;
            while y >= low {
                let section = &layer[((y >> 4) - self.section_offset) as usize];
                if section.is_air() {
                    y = (y >> 4) * 16 - 1;
                    continue;
                }
                let row = ((y & 15) as usize) << 8;
                let mut done = true;
                for (i, height) in heights.iter_mut().enumerate() {
                    if i32::from(*height) < y {
                        if section.get(row | i) == AIR {
                            done = false;
                        } else {
                            *height = y as i16;
                        }
                    }
                }
                if done {
                    break;
                }
                y -= 1;
            }
        }
        let floor = low.clamp(i16::MIN.into(), i16::MAX.into()) as i16;
        heights.map(|h| h.max(floor))
    }

    /// Approximate size in memory.
    pub fn size(&self) -> usize {
        let blocks: usize = self.layers.iter().flatten().map(Section::size).sum();
        512 + blocks + self.biomes.iter().flatten().count() * 256 + self.section_count() * 48
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_blocks_below_zero() {
        let mut chunk = ChunkData::new(1, -4, 24);
        chunk.set_block(3, -60, 5, 0, 70_000);
        chunk.set_block(3, 100, 5, 1, 7);
        assert_eq!(chunk.block(3, -60, 5, 0), 70_000);
        assert_eq!(chunk.block(3, 100, 5, 1), 7);
        assert_eq!(chunk.block(3, -65, 5, 0), AIR);
        assert_eq!(chunk.block(3, 500, 5, 0), AIR);
        let heights = chunk.heights(-64, 320);
        assert_eq!(heights[5 * 16 + 3], 100);
        assert_eq!(heights[0], -64);
        assert_eq!(chunk.heights(-64, 50)[5 * 16 + 3], -60);
    }
}
