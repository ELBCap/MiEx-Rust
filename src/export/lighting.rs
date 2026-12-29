//! Calculates how light spreads through the world.

use super::area::Scope;
use super::mesh::FaceColors;
use crate::lighting::{LightMap, Lighting, SKY_LIGHT};
use crate::model::baked::BlockPos;
use crate::model::Direction;
use crate::session::Session;
use crate::util::intern::intern_str;
use crate::world::chunk::ChunkData;
use parking_lot::RwLock;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::sync::Arc;

/// Attenuation of blocks that no light can pass.
const SOLID: i8 = 127;

const SECTION: usize = 16 * 16 * 16;

/// How much light is lost along each axis.
type Attenuation = [i8; 3];

/// A part of the world whose light is calculated, in chunks and blocks.
struct Bounds {
    min: [i32; 3],
    /// Not included.
    max: [i32; 3],
}

impl Bounds {
    /// The index of the section and of the block in it.
    fn index(&self, [x, y, z]: [i32; 3]) -> Option<(usize, usize)> {
        let pos = [x, y, z];
        if (0..3).any(|i| pos[i] < self.min[i] || pos[i] >= self.max[i]) {
            return None;
        }
        let [sx, sy, sz] = std::array::from_fn(|i| ((pos[i] - self.min[i]) >> 4) as usize);
        let [width, _, depth] = self.sections();
        Some(((sy * depth + sz) * width + sx, (((y & 15) << 4 | z & 15) << 4 | x & 15) as usize))
    }

    fn sections(&self) -> [usize; 3] {
        std::array::from_fn(|i| ((self.max[i] - self.min[i]) >> 4) as usize)
    }
}

/// The level of one kind of light everywhere. Sections without light take no memory.
struct Levels(Vec<Option<Box<[u8; SECTION]>>>);

impl Levels {
    fn new(bounds: &Bounds) -> Self {
        Self((0..bounds.sections().iter().product()).map(|_| None).collect())
    }

    fn get(&self, (section, index): (usize, usize)) -> u8 {
        self.0[section].as_ref().map_or(0, |levels| levels[index])
    }

    /// Returns whether the level is higher than before.
    fn raise(&mut self, (section, index): (usize, usize), level: u8) -> bool {
        let slot = &mut self.0[section].get_or_insert_with(|| Box::new([0; SECTION]))[index];
        let raised = level > *slot;
        *slot = level.max(*slot);
        raised
    }
}

/// What the light calculation needs to know about blocks.
struct Blocks<'a> {
    session: &'a Session,
    bounds: Bounds,
    chunks: Vec<Option<Arc<ChunkData>>>,
    /// By block id. `None` if it depends on the position.
    known: RwLock<Vec<Option<Option<Source>>>>,
}

#[derive(Clone, Copy)]
struct Source {
    attenuation: Attenuation,
    level: u8,
    color: i16,
}

impl Blocks<'_> {
    fn chunk(&self, x: i32, z: i32) -> Option<&Arc<ChunkData>> {
        let (dx, dz) = ((x - self.bounds.min[0]) >> 4, (z - self.bounds.min[2]) >> 4);
        self.chunks[dz as usize * self.bounds.sections()[0] + dx as usize].as_ref()
    }

    fn of_id(&self, id: i32, pos: BlockPos) -> Source {
        if let Some(Some(Some(source))) = self.known.read().get(id as usize) {
            return *source;
        }
        let baked = self.session.baked(id, pos);
        let axes = [Direction::East, Direction::Up, Direction::South];
        let source = Source {
            attenuation: axes.map(|dir| baked.light_attenuation(dir)),
            level: baked.light.emission.max(0) as u8,
            color: baked.light.color,
        };
        let is_fixed = matches!(baked, crate::model::baked::BakedRef::Cached(_))
            && self.session.block_state(self.session.blocks.get(id)).connections.is_none();
        let mut known = self.known.write();
        if known.len() <= id as usize {
            known.resize(self.session.blocks.len().max(id as usize + 1), None);
        }
        known[id as usize] = Some(is_fixed.then_some(source));
        source
    }

    /// Combines all layers of a position. Missing chunks let light pass without any loss.
    fn at(&self, [x, y, z]: [i32; 3]) -> Source {
        let mut res = Source { attenuation: [0; 3], level: 0, color: 0 };
        let Some(chunk) = self.chunk(x, z) else { return res };
        for layer in 0..chunk.layers.len() {
            let id = chunk.block((x & 15) as usize, y, (z & 15) as usize, layer);
            let source = self.of_id(id, BlockPos::new(x, y, z, layer));
            if source.level > res.level {
                (res.level, res.color) = (source.level, source.color);
            }
            res.attenuation = std::array::from_fn(|i| res.attenuation[i].max(source.attenuation[i]));
        }
        res
    }

    /// Lets light spread from positions whose level is already set.
    fn spread(&self, levels: &mut Levels, sources: impl Iterator<Item = ([i32; 3], u8)>) {
        // Handling the brightest positions first means that each one is only handled once.
        let mut queues: Vec<Vec<[i32; 3]>> = vec![Vec::new(); 256];
        sources.for_each(|(pos, level)| queues[usize::from(level)].push(pos));
        for level in (1..256).rev() {
            let mut next = std::mem::take(&mut queues[level]);
            while let Some(pos) = next.pop() {
                if self.bounds.index(pos).is_none_or(|index| usize::from(levels.get(index)) != level) {
                    continue;
                }
                for dir in Direction::ALL {
                    let offset = dir.offset();
                    let pos: [i32; 3] = std::array::from_fn(|i| pos[i] + offset[i]);
                    let Some(index) = self.bounds.index(pos) else { continue };
                    if usize::from(levels.get(index)) >= level || self.chunk(pos[0], pos[2]).is_none() {
                        continue;
                    }
                    let axis = offset.iter().position(|v| *v != 0).unwrap_or(0);
                    let new = level as i32 - i32::from(self.at(pos).attenuation[axis]).max(0);
                    if new > 0 && levels.raise(index, new as u8) {
                        if new as usize == level { &mut next } else { &mut queues[new as usize] }.push(pos);
                    }
                }
            }
        }
    }
}

/// The light in and around an export chunk.
pub struct LightCache<'a> {
    blocks: Blocks<'a>,
    /// Levels by the index of the light map. The first one is the sky.
    levels: Vec<(i16, Levels)>,
}

/// What a corner of a face can be lit by.
#[derive(Clone)]
struct Sample {
    attenuation: Attenuation,
    /// `None` if the position must not be used.
    colors: Option<Colors>,
}

/// One colour for each colour set.
type Colors = SmallVec<[[f32; 3]; 2]>;

impl Sample {
    fn is_solid(&self) -> bool {
        self.attenuation == [SOLID; 3]
    }

    fn is_solid_along(&self, axes: [i32; 3]) -> bool {
        (0..3).any(|i| axes[i] != 0 && self.attenuation[i] == SOLID)
    }
}

impl<'a> LightCache<'a> {
    /// Calculates the light for a range of chunks, whose ends are included.
    pub fn new(scope: &Scope<'a>, (min_x, min_z): (i32, i32), (max_x, max_z): (i32, i32)) -> Self {
        let session = scope.session;
        let padding = session.lighting.max_level.max(0) + 1;
        let chunk_padding = (padding + 15) >> 4;
        let height = &scope.region().bounds;
        let bounds = Bounds {
            min: [(min_x - chunk_padding) * 16, (height.min[1] - padding) & !15, (min_z - chunk_padding) * 16],
            max: [
                (max_x + chunk_padding + 1) * 16,
                ((height.max[1] + padding) & !15) + 16,
                (max_z + chunk_padding + 1) * 16,
            ],
        };
        let columns: Vec<(i32, i32)> = (bounds.min[2] >> 4..bounds.max[2] >> 4)
            .flat_map(|z| (bounds.min[0] >> 4..bounds.max[0] >> 4).map(move |x| (x, z)))
            .collect();
        let chunks = columns.par_iter().map(|(x, z)| session.chunk(*x, *z)).collect();
        let blocks = Blocks { session, bounds, chunks, known: RwLock::default() };

        let sources: Vec<([i32; 3], Source)> =
            columns.par_iter().flat_map_iter(|(x, z)| emitting_blocks(&blocks, *x, *z)).collect();
        let mut by_color: FxHashMap<i16, Vec<([i32; 3], u8)>> = FxHashMap::default();
        for (pos, source) in sources {
            by_color.entry(source.color).or_default().push((pos, source.level));
        }
        let mut by_color: Vec<_> = by_color.into_iter().collect();
        by_color.sort_unstable_by_key(|(color, _)| *color);
        let (sky, mut levels) = rayon::join(
            || sky_light(&blocks, &columns, (height.min[1], height.max[1])),
            || -> Vec<(i16, Levels)> {
                let spread = |(color, sources): (i16, Vec<([i32; 3], u8)>)| {
                    let mut levels = Levels::new(&blocks.bounds);
                    for (pos, level) in &sources {
                        blocks.bounds.index(*pos).map(|index| levels.raise(index, *level));
                    }
                    blocks.spread(&mut levels, sources.into_iter());
                    (color, levels)
                };
                by_color.into_par_iter().map(spread).collect()
            },
        );
        levels.insert(0, (SKY_LIGHT, sky));
        Self { blocks, levels }
    }

    fn sample(&self, pos: [i32; 3]) -> Sample {
        let lighting = &self.blocks.session.lighting;
        let index = self.blocks.bounds.index(pos);
        let attenuation = index.map_or([0; 3], |_| self.blocks.at(pos).attenuation);
        let levels = self.levels.iter().map(|(color, levels)| (*color, index.map_or(0, |i| levels.get(i))));
        let additive = self.blocks.session.config.block_lighting_additive;
        Sample { attenuation, colors: Some(mix(lighting, levels, additive)) }
    }

    /// The colours of the light on the corners of a face, one entry for each colour set.
    pub fn face_colors(&self, points: &[[f32; 3]; 4], dir: Direction, pos: [i32; 3]) -> Vec<FaceColors> {
        let (right, up, front) = (dir.right_axis(), dir.up_axis(), dir.offset());
        let combine = |r: i32, u: i32| -> [i32; 3] { std::array::from_fn(|i| right[i] * r + up[i] * u) };
        // The blocks around this one and those in front of them.
        let load = |depth: i32| -> [[Sample; 3]; 3] {
            let at = |r: i32, u: i32| -> [i32; 3] {
                let offset = combine(r, u);
                std::array::from_fn(|i| pos[i] + offset[i] + front[i] * depth)
            };
            let samples: [[Sample; 3]; 3] =
                std::array::from_fn(|u| std::array::from_fn(|r| self.sample(at(r as i32 - 1, u as i32 - 1))));
            let mut res = samples.clone();
            for (u, r) in (0..3).flat_map(|u| (0..3).map(move |r| (u, r))).filter(|at| *at != (1, 1)) {
                // Light cannot reach around two solid blocks. Solid blocks themselves are dark,
                // but darkening corners is what ambient occlusion is for.
                let is_shut_off = u != 1 && r != 1 && samples[1][r].is_solid() && samples[u][1].is_solid();
                if is_shut_off || samples[u][r].is_solid_along(combine(r as i32 - 1, u as i32 - 1)) {
                    res[u][r].colors = None;
                }
            }
            res
        };
        let (own, next) = (load(0), load(1));
        // The inside of blocks like stairs is dark, so their faces use the light in front of them.
        let only_front = own[1][1].is_solid_along(front) && !next[1][1].is_solid_along(front);
        // The light at each corner of both layers.
        let sets = self.blocks.session.lighting.color_sets.len();
        let corners = [&own, &next].map(|layer| {
            let around = |u: usize, r: usize| [(0, 0), (0, 1), (1, 0), (1, 1)].map(|(a, b)| &layer[u + a][r + b]);
            [0, 1].map(|u| [0, 1].map(|r| average(around(u, r), sets)))
        });
        let position = |point: &[f32; 3], axis: [i32; 3]| {
            let v: f32 = (0..3).map(|i| point[i] * axis[i] as f32).sum();
            (if axis.iter().sum::<i32>() < 0 { v + 16.0 } else { v } / 16.0).clamp(0.0, 1.0)
        };
        let at = |set: usize, point: &[f32; 3]| {
            let (r, u) = (position(point, right), position(point, up));
            let layer = |layer: &[[Colors; 2]; 2]| {
                let row = |row: &[Colors; 2]| lerp(row[0][set], row[1][set], r);
                lerp(row(&layer[0]), row(&layer[1]), u)
            };
            let front = if only_front { 1.0 } else { position(point, front) };
            let [r, g, b] = lerp(layer(&corners[0]), layer(&corners[1]), front);
            [r, g, b, 1.0]
        };
        let names = self.blocks.session.lighting.color_sets.iter().enumerate();
        let colors = |(set, name): (usize, &String)| {
            FaceColors { name: intern_str(name), components: 3, values: points.map(|p| at(set, &p)) }
        };
        names.map(colors).collect()
    }

    /// The light in the middle of a block, for blocks that are referenced.
    pub fn block_colors(&self, pos: [i32; 3]) -> Vec<FaceColors> {
        self.face_colors(&[[8.0; 3]; 4], Direction::North, pos)
    }
}

fn lerp(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn average(samples: [&Sample; 4], sets: usize) -> Colors {
    let used: SmallVec<[&Colors; 4]> = samples.iter().filter_map(|s| s.colors.as_ref()).collect();
    let mean = |set: usize| {
        let sum = |i: usize| used.iter().map(|colors| colors[set][i]).sum::<f32>();
        std::array::from_fn(|i| sum(i) / used.len().max(1) as f32)
    };
    (0..sets).map(mean).collect()
}

/// Adds up the colours of all lights at a position. Without `additive`, the result is only as
/// bright as the brightest one.
fn mix(lighting: &Lighting, levels: impl Iterator<Item = (i16, u8)>, additive: bool) -> Colors {
    let mut res: Colors = SmallVec::from_elem([0.0; 3], lighting.color_sets.len());
    let mut brightness: SmallVec<[(f32, f32); 2]> = SmallVec::from_elem((0.0, 0.0), lighting.color_sets.len());
    // The light of the sky counts even where it is dark, because its colour may be ambient light.
    for (color, level) in levels.filter(|(color, level)| *level > 0 || *color == SKY_LIGHT) {
        let Some(map) = lighting.map(color).filter(|map: &&LightMap| map.max_level() > 0) else { continue };
        let Some(set) = lighting.color_sets.iter().position(|name| *name == map.color_set) else { continue };
        let color = map.color(level.into());
        for (sum, value) in res[set].iter_mut().zip([color.r, color.g, color.b]) {
            *sum += value;
        }
        let weight = (f32::from(level.max(1)) / map.max_level() as f32).powf(map.light_gamma);
        brightness[set] = (brightness[set].0 + weight, brightness[set].1.max(weight));
    }
    if !additive {
        for (color, (total, highest)) in res.iter_mut().zip(brightness).filter(|(_, (total, _))| *total > 0.0) {
            *color = color.map(|v| v * highest / total);
        }
    }
    res
}

fn emitting_blocks(blocks: &Blocks, chunk_x: i32, chunk_z: i32) -> Vec<([i32; 3], Source)> {
    let (x0, z0) = (chunk_x * 16, chunk_z * 16);
    let Some(chunk) = blocks.chunk(x0, z0) else { return Vec::new() };
    let mut res = Vec::new();
    for y in blocks.bounds.min[1]..blocks.bounds.max[1] {
        let is_empty = chunk.section_index(y).is_none_or(|i| chunk.layers.iter().all(|layer| layer[i].is_air()));
        if is_empty {
            continue;
        }
        for (z, x) in (0..16).flat_map(|z| (0..16).map(move |x| (z, x))) {
            let pos = [x0 + x, y, z0 + z];
            let source = blocks.at(pos);
            if source.level > 0 {
                res.push((pos, source));
            }
        }
    }
    res
}

fn sky_light(blocks: &Blocks, columns: &[(i32, i32)], (min_y, max_y): (i32, i32)) -> Levels {
    let bounds = &blocks.bounds;
    let mut levels = Levels::new(bounds);
    let highest = blocks.session.lighting.map(SKY_LIGHT).map_or(0, LightMap::max_level).clamp(0, 255) as u8;
    if highest == 0 {
        return levels;
    }
    let (width, depth) = (bounds.max[0] - bounds.min[0], bounds.max[2] - bounds.min[2]);
    // The lowest block of each column that the sky shines on without any loss.
    let mut lowest = vec![bounds.max[1]; (width * depth) as usize];
    let index = |x: i32, z: i32| ((z - bounds.min[2]) * width + x - bounds.min[0]) as usize;
    let lit = columns.par_iter().filter_map(|(cx, cz)| {
        let chunk = blocks.chunk(cx * 16, cz * 16)?;
        let heights = chunk.heights(min_y, max_y);
        let lowest: [i32; 256] = std::array::from_fn(|i| {
            let (x, z) = (cx * 16 + (i & 15) as i32, cz * 16 + (i >> 4) as i32);
            let mut y = i32::from(heights[i]).clamp(bounds.min[1], bounds.max[1] - 1) + 1;
            while y > bounds.min[1] && blocks.at([x, y - 1, z]).attenuation[1] <= 0 {
                y -= 1;
            }
            y
        });
        Some((*cx, *cz, lowest))
    });
    let lit: Vec<_> = lit.collect();
    for (cx, cz, heights) in &lit {
        for (i, y) in heights.iter().enumerate() {
            let (x, z) = (cx * 16 + (i & 15) as i32, cz * 16 + (i >> 4) as i32);
            lowest[index(x, z)] = *y;
            for y in *y..bounds.max[1] {
                bounds.index([x, y, z]).map(|index| levels.raise(index, highest));
            }
        }
    }
    // Only positions next to darker ones matter as sources.
    let mut sources = Vec::new();
    for (z, x) in (bounds.min[2]..bounds.max[2]).flat_map(|z| (bounds.min[0]..bounds.max[0]).map(move |x| (z, x))) {
        let own = lowest[index(x, z)];
        let around = [(x - 1, z), (x + 1, z), (x, z - 1), (x, z + 1)].into_iter().filter(|(x, z)| {
            (bounds.min[0]..bounds.max[0]).contains(x) && (bounds.min[2]..bounds.max[2]).contains(z)
        });
        let top = around.map(|(x, z)| lowest[index(x, z)]).fold(own + 1, i32::max).min(bounds.max[1]);
        sources.extend((own..top).map(|y| ([x, y, z], highest)));
    }
    blocks.spread(&mut levels, sources.into_iter());
    levels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_sections() {
        let bounds = Bounds { min: [-16, -32, 0], max: [16, 16, 16] };
        assert_eq!(bounds.sections(), [2, 3, 1]);
        assert_eq!(bounds.index([-16, -32, 0]), Some((0, 0)));
        assert_eq!(bounds.index([15, 15, 15]), Some((5, 4095)));
        assert_eq!(bounds.index([16, 0, 0]), None);
        let mut levels = Levels::new(&bounds);
        assert!(levels.raise((5, 1), 3));
        assert!(!levels.raise((5, 1), 2));
        assert_eq!((levels.get((5, 1)), levels.get((4, 1))), (3, 0));
    }

    #[test]
    fn unusable_samples_do_not_darken_the_average() {
        let sample = |v: Option<f32>| Sample { attenuation: [0; 3], colors: v.map(|v| SmallVec::from_elem([v; 3], 1)) };
        let samples = [sample(Some(1.0)), sample(None), sample(Some(0.5)), sample(None)];
        assert_eq!(average(samples.each_ref(), 1)[0], [0.75; 3]);
    }
}
