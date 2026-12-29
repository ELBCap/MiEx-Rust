//! Draws a world from above.

use crate::export::blended_biome::BlendedBiome;
use crate::model::baked::{BakedModels, BlockPos};
use crate::pack::tints::TintValue;
use crate::session::Session;
use crate::util::log;
use crate::world::block::AIR;
use crate::world::chunk::ChunkData;
use parking_lot::RwLock;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::sync::Arc;

/// Width of a tile in pixels.
pub const TILE_PIXELS: usize = 256;
/// Width of a tile of level 0 in chunks. One pixel is one block.
pub const TILE_CHUNKS: i32 = TILE_PIXELS as i32 / 16;

/// Square images with red, green, blue and alpha. Missing chunks are transparent.
pub type Pixels = Vec<[u8; 4]>;

/// The heights to show. If `max_y` cuts through the ground, the map shows the highest cave below.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeightRange {
    pub min_y: i32,
    /// Included.
    pub max_y: i32,
}

/// How a block looks from far away.
#[derive(Clone)]
struct Paint {
    /// The average colour of the texture, linear. `None` for invisible blocks.
    color: Option<[f32; 3]>,
    tint: Option<TintValue>,
    is_liquid: bool,
}

type Rgb = [f32; 3];

const GAMMA: f32 = 2.2;

fn decode(argb: i32) -> Rgb {
    let [_, r, g, b] = argb.to_be_bytes();
    [r, g, b].map(|c| (f32::from(c) / 255.0).powf(GAMMA))
}

fn encode(color: Rgb, light: f32) -> [u8; 4] {
    let [r, g, b] = color.map(|c| (c.max(0.0).powf(1.0 / GAMMA) * light * 255.0 + 0.5) as u8);
    [r, g, b, 255]
}

fn mix(a: Rgb, b: Rgb, amount: f32) -> Rgb {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * amount)
}

pub struct MapRenderer {
    pub session: Arc<Session>,
    pub range: HeightRange,
    paints: RwLock<FxHashMap<i32, Paint>>,
}

/// Paints and colours that one tile has already used.
#[derive(Default)]
struct TileCache {
    paints: FxHashMap<i32, Paint>,
    /// By block and biome.
    colors: FxHashMap<(i32, i32), Option<Rgb>>,
    biome: BlendedBiome,
}

struct Column {
    color: Rgb,
    height: i32,
}

impl MapRenderer {
    pub fn new(session: Arc<Session>, range: HeightRange) -> Self {
        Self { session, range, paints: RwLock::default() }
    }

    /// Shows other heights of the same world.
    pub fn with_range(&self, range: HeightRange) -> Self {
        Self { session: self.session.clone(), range, paints: RwLock::new(self.paints.read().clone()) }
    }

    /// Draws a tile of level 0. Returns `None` when `cancelled` says so.
    pub fn render(&self, x: i32, z: i32, cancelled: &(dyn Fn() -> bool + Sync)) -> Option<Pixels> {
        let world = self.session.world.as_ref()?;
        let mut columns: Vec<Option<Column>> = Vec::new();
        columns.resize_with(TILE_PIXELS * TILE_PIXELS, || None);
        let mut cache = TileCache::default();
        for chunk_z in 0..TILE_CHUNKS {
            for chunk_x in 0..TILE_CHUNKS {
                if cancelled() {
                    return None;
                }
                let (cx, cz) = (x * TILE_CHUNKS + chunk_x, z * TILE_CHUNKS + chunk_z);
                // Not kept in the session's cache: a map of a large world would fill it with
                // chunks that nobody needs again.
                let chunk = match world.chunks.load_chunk(&self.session, cx, cz) {
                    Ok(Some(chunk)) => chunk,
                    Ok(None) => continue,
                    Err(e) => {
                        log::warn_once(format_args!("Could not read the chunk {cx}, {cz}: {e}"));
                        continue;
                    }
                };
                let origin = (chunk_z as usize * TILE_PIXELS + chunk_x as usize) * 16;
                self.draw_chunk(&chunk, &mut cache, &mut columns[origin..]);
            }
        }
        Some(shade(&columns))
    }

    /// Draws several tiles at once, for an image of a whole area.
    pub fn render_all(&self, tiles: &[(i32, i32)]) -> Vec<Option<Pixels>> {
        tiles.par_iter().map(|(x, z)| self.render(*x, *z, &|| false)).collect()
    }

    /// The colours of a single chunk, without any light.
    pub fn render_chunk(&self, chunk: &ChunkData) -> Pixels {
        let mut columns: Vec<Option<Column>> = Vec::new();
        columns.resize_with(TILE_PIXELS * 16, || None);
        self.draw_chunk(chunk, &mut TileCache::default(), &mut columns);
        let pixel = |c: &Option<Column>| c.as_ref().map_or([0; 4], |c| encode(c.color, 1.0));
        columns.chunks(TILE_PIXELS).flat_map(|row| row[..16].iter().map(pixel)).collect()
    }

    fn draw_chunk(&self, chunk: &ChunkData, cache: &mut TileCache, out: &mut [Option<Column>]) {
        let heights = chunk.heights(self.range.min_y, self.range.max_y.saturating_add(1));
        for (i, height) in heights.iter().enumerate() {
            let (x, z) = (i % 16, i / 16);
            let y = visible_height(&self.session, chunk, self.range, (x, z), i32::from(*height));
            out[z * TILE_PIXELS + x] = y.and_then(|y| self.column(chunk, cache, x, y, z));
        }
    }

    fn column(&self, chunk: &ChunkData, cache: &mut TileCache, x: usize, y: i32, z: usize) -> Option<Column> {
        let mut depth = 0;
        let mut surface: Option<Column> = None;
        for y in (self.range.min_y..=y).rev() {
            let mut color = None;
            let mut is_liquid = false;
            for layer in 0..chunk.layers.len() {
                let id = chunk.block(x, y, z, layer);
                if id == AIR {
                    continue;
                }
                let found = self.color(chunk, cache, id, (x, y, z));
                is_liquid |= self.paint(cache, id).is_liquid;
                color = color.or(found);
            }
            let Some(color) = color else { continue };
            // The bottom shines through shallow water.
            let blended = |liquid: &Column| {
                let opacity = 1.0 - 0.45 * (-0.12 * depth as f32).exp();
                Column { color: mix(color, liquid.color, opacity), height: liquid.height }
            };
            match (&surface, is_liquid) {
                (None, false) => return Some(Column { color, height: y }),
                (None, true) => surface = Some(Column { color, height: y }),
                (Some(liquid), false) => return Some(blended(liquid)),
                (Some(_), true) => {}
            }
            depth += 1;
            if depth > 40 {
                break;
            }
        }
        surface
    }

    fn paint<'a>(&self, cache: &'a mut TileCache, id: i32) -> &'a Paint {
        cache.paints.entry(id).or_insert_with(|| {
            if let Some(paint) = self.paints.read().get(&id) {
                return paint.clone();
            }
            let paint = self.create_paint(id);
            self.paints.write().insert(id, paint.clone());
            paint
        })
    }

    fn create_paint(&self, id: i32) -> Paint {
        let block = self.session.blocks.get(id);
        let state = self.session.block_state(block);
        let texture = state.default_texture();
        let is_shown = !texture.texture.is_empty() && !is_invisible(&self.session, id);
        let average = if !is_shown { 0 } else { self.session.default_color(texture.texture) };
        let tint = state.tint.as_ref().filter(|_| texture.apply_tint);
        Paint {
            color: (average != 0).then(|| decode(average)),
            tint: tint.and_then(|t| t.layers(Some(&block.properties)).generic().cloned()),
            is_liquid: block.is_liquid,
        }
    }

    fn color(&self, chunk: &ChunkData, cache: &mut TileCache, id: i32, pos: (usize, i32, usize)) -> Option<Rgb> {
        let paint = self.paint(cache, id);
        let color = paint.color?;
        let Some(tint) = paint.tint.clone() else { return Some(color) };
        let biome = chunk.biome(pos.0, pos.1, pos.2);
        if chunk.tints.is_none() {
            if let Some(known) = cache.colors.get(&(id, biome)) {
                return *known;
            }
        }
        cache.biome.clear();
        cache.biome.add_biome(self.session.biomes.get(biome), &[1.0; 8]);
        cache.biome.normalise();
        if let Some(tints) = &chunk.tints {
            tints.add(&mut cache.biome, pos.0, pos.1, pos.2, 0);
        }
        let tinted = match tint.resolve(&cache.biome) {
            Some(tint) => {
                let tint = tint.colors[0].to_linear_srgb();
                std::array::from_fn(|i| color[i] * tint[i])
            }
            None => color,
        };
        if chunk.tints.is_none() {
            cache.colors.insert((id, biome), Some(tinted));
        }
        Some(tinted)
    }
}

/// Whether players cannot see a block. Light blocks and barriers have no faces, and as particles
/// they use the icon of their item. Chests and the like have no faces in their model either, but
/// their particles are those of a block.
fn is_invisible(session: &Session, id: i32) -> bool {
    let texture = session.block_state(session.blocks.get(id)).default_texture().texture;
    let path = texture.split_once(':').map_or(texture, |(_, path)| path);
    path.starts_with("item/")
        && match &session.baked(id, BlockPos::default()).models {
            BakedModels::Static(models) => models.iter().flatten().all(|m| m.faces.is_empty()),
            BakedModels::Dynamic(_) => false,
        }
}

/// The height that the map shows for a column whose highest block is at `height`: if the range
/// cuts through the ground there, that is the first floor below the ceiling.
fn visible_height(
    session: &Session,
    chunk: &ChunkData,
    range: HeightRange,
    (x, z): (usize, usize),
    height: i32,
) -> Option<i32> {
    if height < range.max_y {
        return Some(height);
    }
    let mut in_air = false;
    (range.min_y..=height).rev().find(|y| {
        let id = chunk.block(x, *y, z, 0);
        in_air |= id == AIR;
        id != AIR && (in_air || session.blocks.get(id).is_liquid)
    })
}

/// The height of the highest block that players can see at a position, or `None` without one.
pub fn height_at(session: &Session, range: HeightRange, x: i32, z: i32) -> Option<i32> {
    let chunk = session.chunk(x >> 4, z >> 4)?;
    let column = ((x & 15) as usize, (z & 15) as usize);
    let heights = chunk.heights(range.min_y, range.max_y.saturating_add(1));
    let height = i32::from(heights[column.1 * 16 + column.0]);
    let top = visible_height(session, &chunk, range, column, height)?;
    (range.min_y..=top).rev().find(|y| {
        let id = chunk.block(column.0, *y, column.1, 0);
        id != AIR && !is_invisible(session, id)
    })
}

/// Lights the terrain from the north-west, so that hills and cliffs are visible.
fn shade(columns: &[Option<Column>]) -> Pixels {
    let height = |x: usize, z: usize| columns[z * TILE_PIXELS + x].as_ref().map(|c| c.height);
    let mut res = vec![[0; 4]; TILE_PIXELS * TILE_PIXELS];
    for (i, column) in columns.iter().enumerate() {
        let Some(column) = column else { continue };
        let (x, z) = (i % TILE_PIXELS, i / TILE_PIXELS);
        let slope = |before: Option<i32>, after: Option<i32>| match (before, after) {
            (Some(h), _) => column.height - h,
            // At the edge of the tile, continue the slope from the other side.
            (None, Some(h)) => h - column.height,
            (None, None) => 0,
        };
        let west = slope(x.checked_sub(1).and_then(|x| height(x, z)), height((x + 1).min(TILE_PIXELS - 1), z));
        let north = slope(z.checked_sub(1).and_then(|z| height(x, z)), height(x, (z + 1).min(TILE_PIXELS - 1)));
        let light = 0.72 + 0.56 / (1.0 + (-0.4 * (west + north) as f32).exp());
        res[i] = encode(column.color, light);
    }
    res
}

/// Halves the size of a square image. Transparent pixels do not count.
pub fn downsample(pixels: &[[u8; 4]], size: usize) -> Pixels {
    let half = size / 2;
    let mut res = Vec::with_capacity(half * half);
    for z in 0..half {
        for x in 0..half {
            let i = z * 2 * size + x * 2;
            let mut sum = [0_u32; 3];
            let mut count = 0;
            for [r, g, b, a] in [i, i + 1, i + size, i + size + 1].map(|i| pixels[i]) {
                if a != 0 {
                    sum = [sum[0] + u32::from(r), sum[1] + u32::from(g), sum[2] + u32::from(b)];
                    count += 1;
                }
            }
            res.push(match count {
                0 => [0; 4],
                n => [(sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8, 255],
            });
        }
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slopes_change_the_light() {
        let column = |height| Some(Column { color: [0.2; 3], height });
        let mut columns: Vec<_> = (0..TILE_PIXELS * TILE_PIXELS).map(|_| column(10)).collect();
        columns[TILE_PIXELS + 1] = column(14);
        columns[5 * TILE_PIXELS + 5] = None;
        let pixels = shade(&columns);
        let at = |x: usize, z: usize| pixels[z * TILE_PIXELS + x][0];
        assert!(at(1, 1) > at(100, 100));
        assert!(at(2, 1) < at(100, 100));
        assert_eq!(at(0, 0), at(100, 100));
        assert_eq!(pixels[5 * TILE_PIXELS + 5], [0; 4]);
    }

    #[test]
    fn downsampling_ignores_missing_pixels() {
        let image = [[200, 0, 0, 255], [0; 4], [100, 0, 0, 255], [0; 4]];
        assert_eq!(downsample(&image, 2), [[150, 0, 0, 255]]);
    }
}
