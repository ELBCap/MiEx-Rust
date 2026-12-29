//! Averages the colours of the biomes around a block.

use super::area::Area;
use super::blended_biome::BlendedBiome;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::rc::Rc;

/// Width of the parts of a chunk that can have a biome of their own.
const CELL: i32 = 4;

/// The biomes that can influence the blocks in one biome cell.
enum Window {
    /// The same biome everywhere, with its finished colours.
    Uniform(Rc<BlendedBiome>),
    /// Ids in YZX order.
    Mixed(Box<[i32]>),
}

/// Remembers the biomes around each biome cell. Kept by each thread for one chunk at a time.
#[derive(Default)]
pub struct BiomeBlender {
    /// The number of cells in each direction that are taken into account.
    radius: i32,
    smooth: bool,
    windows: FxHashMap<[i32; 3], Window>,
    uniform: FxHashMap<i32, Rc<BlendedBiome>>,
    empty: Rc<BlendedBiome>,
}

impl BiomeBlender {
    /// With `smooth`, the eight corners of a block get different colours.
    pub fn new(radius: i32, smooth: bool) -> Self {
        Self { radius: (radius / CELL).max(0), smooth, empty: Rc::new(BlendedBiome::new()), ..Self::default() }
    }

    /// Forgets everything about the previous chunk.
    pub fn clear(&mut self) {
        self.windows.clear();
    }

    pub fn empty(&self) -> Rc<BlendedBiome> {
        self.empty.clone()
    }

    pub fn blend(&mut self, area: &Area, pos: [i32; 3]) -> Rc<BlendedBiome> {
        let cell = pos.map(|v| v.div_euclid(CELL));
        let radius = self.radius;
        let uniform = &mut self.uniform;
        let window = self.windows.entry(cell).or_insert_with(|| load_window(area, cell, radius, uniform));
        let ids = match window {
            Window::Uniform(biome) => return biome.clone(),
            Window::Mixed(ids) => &ids[..],
        };
        // How much of each cell is inside the range, for both corners of the block.
        let weights: [[SmallVec<[i32; 8]>; 2]; 3] = std::array::from_fn(|axis| {
            let cells = (0..width(radius)).map(|i| cell[axis] - radius + i);
            [0, 1].map(|corner| cells.clone().map(|cell| coverage(pos[axis], corner, cell, radius)).collect())
        });
        let mut found: SmallVec<[(i32, [f32; 8]); 8]> = SmallVec::new();
        let width = width(radius) as usize;
        for (i, id) in ids.iter().enumerate().filter(|(_, id)| **id > 0) {
            let (x, z, y) = (i % width, i / width % width, i / width / width);
            let index = found.iter().position(|(other, _)| other == id).unwrap_or_else(|| {
                found.push((*id, [0.0; 8]));
                found.len() - 1
            });
            for (corner, weight) in found[index].1.iter_mut().enumerate() {
                let (wx, wz) = (weights[0][corner & 1][x], weights[2][corner >> 1 & 1][z]);
                *weight += (wx * wz * weights[1][corner >> 2][y]) as f32;
            }
        }
        let mut res = BlendedBiome::new();
        for (id, weights) in &found {
            res.add_biome(area.session().biomes.get(*id), weights);
        }
        for corner in 0..if self.smooth { 8 } else { 1 } {
            let (x, y, z) = (pos[0] + (corner & 1), pos[1] + (corner >> 2), pos[2] + (corner >> 1 & 1));
            area.with_chunk(x, z, |chunk| {
                if let Some(tints) = chunk.and_then(|c| c.tints.as_ref()) {
                    tints.add(&mut res, (x & 15) as usize, y, (z & 15) as usize, corner as usize);
                }
            });
        }
        res.normalise();
        Rc::new(res)
    }
}

/// The number of cells per axis in a window. One more than the range covers, because the range of
/// the upper corners reaches further.
fn width(radius: i32) -> i32 {
    radius * 2 + 2
}

/// How many blocks along an axis are both in a cell and in the range around a corner of a block.
fn coverage(pos: i32, corner: i32, cell: i32, radius: i32) -> i32 {
    if radius == 0 {
        return i32::from(pos.div_euclid(CELL) == cell);
    }
    let (min, max) = (pos + corner - radius * CELL, pos + corner + radius * CELL);
    let start = cell * CELL;
    (max.min(start + CELL) - min.max(start)).max(0)
}

fn load_window(area: &Area, cell: [i32; 3], radius: i32, uniform: &mut FxHashMap<i32, Rc<BlendedBiome>>) -> Window {
    let range = |axis: usize| (cell[axis] - radius..cell[axis] - radius + width(radius)).map(|v| v * CELL);
    let mut ids = Vec::with_capacity(width(radius).pow(3) as usize);
    let mut has_tints = false;
    for (y, z) in range(1).flat_map(|y| range(2).map(move |z| (y, z))) {
        for x in range(0) {
            ids.push(area.with_chunk(x, z, |chunk| {
                let Some(chunk) = chunk else { return 0 };
                has_tints |= chunk.tints.is_some();
                chunk.biome((x & 15) as usize, y, (z & 15) as usize)
            }));
        }
    }
    let first = ids[0];
    if first <= 0 || has_tints || ids.iter().any(|id| *id != first) {
        return Window::Mixed(ids.into());
    }
    let create = || {
        let mut biome = BlendedBiome::new();
        biome.add_biome(area.session().biomes.get(first), &[1.0; 8]);
        Rc::new(biome)
    };
    Window::Uniform(uniform.entry(first).or_insert_with(create).clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_is_always_covered_completely() {
        for pos in -9i32..9 {
            for corner in 0..2 {
                let cell = pos.div_euclid(CELL);
                let sum: i32 = (0..width(2)).map(|i| coverage(pos, corner, cell - 2 + i, 2)).sum();
                assert_eq!(sum, 16);
            }
        }
        assert_eq!(coverage(5, 1, 1, 0), 1);
    }
}
