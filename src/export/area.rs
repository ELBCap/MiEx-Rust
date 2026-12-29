//! The blocks around a chunk as the exporter sees them: at the level of detail of each chunk, and
//! optionally without excluded blocks.

use super::settings::{ExportSettings, Region};
use crate::model::baked::{BakedBlockState, BakedModels, BakedRef, BlockPos, ModelRef};
use crate::model::{Direction, ModelFace};
use crate::modifier::BlockModifiers;
use crate::session::Session;
use crate::world::block::AIR;
use crate::world::chunk::{ChunkData, Section};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::cmp::Ordering;
use std::ops::Range;
use std::sync::Arc;

/// What blocks count as that are in missing chunks.
pub const MISSING: i32 = -1;

/// All sides of a block are covered.
pub const ENCLOSED: u32 = 0xFF_FFFF;

/// Properties of a block that are needed for millions of blocks.
pub mod kind {
    pub const AIR: u8 = 1;
    pub const LIQUID: u8 = 2;
    pub const CAVE: u8 = 4;
    /// Hides whatever is next to it.
    pub const COVERS: u8 = 8;
    /// Nothing is left of it when all of its neighbours cover it.
    pub const HIDEABLE: u8 = 16;
    /// Shows blocks behind it, even where it has faces.
    pub const SEE_THROUGH: u8 = 32;
    pub(super) const KNOWN: u8 = 128;
}

/// Everything about an export that is the same for all chunks of a region.
#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub session: &'a Session,
    pub settings: &'a ExportSettings,
    pub region_index: usize,
}

impl<'a> Scope<'a> {
    pub fn region(&self) -> &'a Region {
        &self.settings.regions[self.region_index]
    }

    pub fn is_excluded(&self, x: i32, y: i32, z: i32) -> bool {
        self.settings.is_excluded(self.region_index, x, y, z)
    }

    pub fn animates_blocks(&self) -> bool {
        self.settings.animate_blocks && self.session.config.allow_block_animations
    }

    pub fn has_exclusions(&self) -> bool {
        !self.region().exclude.is_empty()
            || self.settings.regions[self.region_index + 1..].iter().any(|r| r.act_as_exclude)
    }

    /// Whether blocks at the position are part of the export. The upper height is not included.
    pub fn is_in_bounds(&self, x: i32, y: i32, z: i32) -> bool {
        let bounds = &self.region().bounds;
        (bounds.min[0]..=bounds.max[0]).contains(&x)
            && (bounds.min[1]..bounds.max[1]).contains(&y)
            && (bounds.min[2]..=bounds.max[2]).contains(&z)
    }
}

/// The size in blocks of what is exported as one block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Lod {
    pub size: i32,
    pub height: i32,
}

impl Lod {
    pub const FULL: Lod = Lod { size: 1, height: 1 };

    pub fn of_chunk(region: &Region, chunk_x: i32, chunk_z: i32) -> Self {
        let lod = &region.lod;
        if !lod.enabled {
            return Self::FULL;
        }
        let distance = |center: i32, chunk: i32, size: i32| {
            (f64::from((center - (chunk * 16 + 8)).abs()) / (f64::from(size) / 2.0)).ceil() as i32
        };
        let distance = distance(lod.center_x, chunk_x, lod.width).max(distance(lod.center_z, chunk_z, lod.depth));
        let base = if lod.base_level > 0 { 1 << (lod.base_level - 1).min(8) } else { 0 };
        let power_of_two = |v: i32| 1 << v.clamp(1, 16).ilog2();
        Self {
            size: power_of_two(distance.clamp(1, 16) + base),
            height: power_of_two(distance.saturating_add(base) / lod.y_detail.max(1)),
        }
    }

    pub fn align(self, x: i32, y: i32, z: i32) -> (i32, i32, i32) {
        (x & -self.size, y & -self.height, z & -self.size)
    }
}

/// The block that stands for all blocks in the volume of a [`Lod`].
#[derive(Clone, Copy, Debug)]
pub struct Cell {
    pub id: i32,
    pub pos: BlockPos,
}

/// The baked states of all blocks that a thread has seen.
struct Blocks<'a> {
    scope: Scope<'a>,
    kinds: Vec<u8>,
    /// States that do not depend on the position.
    fixed: Vec<Option<&'a BakedBlockState>>,
    modifiers: Vec<Option<&'a BlockModifiers>>,
    /// The other states.
    at: FxHashMap<BlockPos, BakedRef<'a>>,
}

impl<'a> Blocks<'a> {
    fn new(scope: Scope<'a>) -> Self {
        Self { scope, kinds: Vec::new(), fixed: Vec::new(), modifiers: Vec::new(), at: FxHashMap::default() }
    }

    #[inline]
    fn kind(&mut self, id: i32, pos: BlockPos) -> u8 {
        match self.kinds.get(id as usize) {
            Some(kind) if *kind != 0 => *kind,
            _ => self.load(id, pos),
        }
    }

    fn load(&mut self, id: i32, pos: BlockPos) -> u8 {
        let index = id as usize;
        if index >= self.kinds.len() {
            let len = self.scope.session.blocks.len().max(index + 1);
            self.kinds.resize(len, 0);
            self.fixed.resize(len, None);
            self.modifiers.resize(len, None);
        }
        let session = self.scope.session;
        let block = session.blocks.get(id);
        self.modifiers[index] = session.modifiers.for_block(&block.name);
        let baked = session.baked(id, pos);
        let mut kind = kind::KNOWN;
        let mut set = |bit: u8, value: bool| kind |= if value { bit } else { 0 };
        set(kind::AIR, baked.air);
        set(kind::LIQUID, baked.flags.liquid);
        set(kind::CAVE, baked.flags.cave_block);
        set(kind::SEE_THROUGH, baked.flags.transparent_occlusion || baked.flags.leaves_occlusion);
        match baked {
            BakedRef::Cached(baked) if session.block_state(block).connections.is_none() => {
                set(kind::COVERS, baked.is_solid());
                set(kind::HIDEABLE, self.is_hideable(baked));
                self.fixed[index] = Some(baked);
            }
            baked => {
                self.at.insert(pos, baked);
            }
        }
        self.kinds[index] = kind;
        kind
    }

    fn is_hideable(&self, baked: &BakedBlockState) -> bool {
        if baked.flags.has_locators {
            return false;
        }
        if is_instanced(&self.scope, baked) {
            return self.scope.session.config.individual_blocks_occlusion_culling;
        }
        match &baked.models {
            BakedModels::Static(groups) => {
                groups.iter().flatten().all(|model| model.faces.iter().all(|face| face.occluded_by != 0))
            }
            BakedModels::Dynamic(_) => false,
        }
    }

    fn baked(&mut self, id: i32, pos: BlockPos) -> BakedRef<'a> {
        self.kind(id, pos);
        if let Some(baked) = self.fixed[id as usize] {
            return BakedRef::Cached(baked);
        }
        self.at.entry(pos).or_insert_with(|| self.scope.session.baked(id, pos)).clone()
    }
}

/// Whether a block is exported once and then referenced from each position.
pub fn is_instanced(scope: &Scope, baked: &BakedBlockState) -> bool {
    baked.animation.is_some() && scope.animates_blocks()
        || baked.flags.individual_blocks
        || scope.region().only_individual_blocks
}

/// Blocks per side of a [`Grid`]: a chunk with one more block on each side.
const SIDE: usize = 18;

/// A copy of the blocks in a slice of a chunk and next to it, in YZX order.
#[derive(Default)]
struct Grid {
    ids: Vec<i32>,
    kinds: Vec<u8>,
}

/// How the neighbours cover a block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cover {
    /// Four bits per side, in the order of [`Direction::id`].
    pub sides: u32,
    /// Sides with a leaves block that does not cover them. A bit per side.
    pub leaves: u8,
}

/// See the module. Kept by each thread for all chunks that it works on.
pub struct Area<'a> {
    pub scope: Scope<'a>,
    blocks: Blocks<'a>,
    chunk_x: i32,
    chunk_z: i32,
    /// The chunk and those around it, in ZX order.
    chunks: [Option<Arc<ChunkData>>; 9],
    heights: [Option<Arc<[i16; 256]>>; 9],
    lods: [Lod; 9],
    /// World coordinates of the first block of the grids.
    origin: [i32; 3],
    height: usize,
    grids: Vec<Grid>,
    /// Only layers that are not empty.
    layers: SmallVec<[usize; 2]>,
    /// Excluded blocks count as air.
    hides_excluded: bool,
    cells: FxHashMap<(BlockPos, Lod), Cell>,
    caves: FxHashMap<[i32; 3], bool>,
}

impl<'a> Area<'a> {
    pub fn new(scope: Scope<'a>) -> Self {
        Self {
            scope,
            blocks: Blocks::new(scope),
            chunk_x: 0,
            chunk_z: 0,
            chunks: Default::default(),
            heights: Default::default(),
            lods: [Lod::FULL; 9],
            origin: [0; 3],
            height: 0,
            grids: Vec::new(),
            layers: SmallVec::new(),
            hides_excluded: scope.region().exclude_as_air && scope.has_exclusions(),
            cells: FxHashMap::default(),
            caves: FxHashMap::default(),
        }
    }

    /// Moves to a slice of a chunk. Returns false if the chunk does not exist.
    pub fn enter(&mut self, chunk_x: i32, chunk_z: i32, y: Range<i32>) -> bool {
        self.blocks.at.clear();
        self.cells.clear();
        self.caves.clear();
        (self.chunk_x, self.chunk_z) = (chunk_x, chunk_z);
        let bounds = &self.scope.region().bounds;
        for i in 0..9 {
            let (x, z) = (chunk_x + i as i32 % 3 - 1, chunk_z + i as i32 / 3 - 1);
            self.chunks[i] = self.scope.session.chunk(x, z);
            self.heights[i] = self.chunks[i].as_ref().map(|c| c.heights(bounds.min[1], bounds.max[1]));
            self.lods[i] = Lod::of_chunk(self.scope.region(), x, z);
        }
        if self.chunks[4].is_none() {
            return false;
        }
        self.origin = [chunk_x * 16 - 1, y.start - 1, chunk_z * 16 - 1];
        self.height = (y.end - y.start) as usize + 2;
        let layers = self.chunks.iter().flatten().map(|c| c.layers.len()).max().unwrap_or(1);
        self.layers.clear();
        while self.grids.len() < layers {
            self.grids.push(Grid::default());
        }
        for layer in 0..layers {
            if self.fill_grid(layer) || layer == 0 {
                self.layers.push(layer);
            }
        }
        true
    }

    /// Returns whether there are any blocks.
    fn fill_grid(&mut self, layer: usize) -> bool {
        let mut grid = std::mem::take(&mut self.grids[layer]);
        grid.ids.clear();
        grid.ids.resize(self.height * SIDE * SIDE, MISSING);
        let mut found = false;
        for (i, chunk) in self.chunks.iter().enumerate() {
            let Some(chunk) = chunk else { continue };
            // Where the chunk is in the grid, and the first local coordinate.
            let part = |i: usize| match i {
                0 => (0..1, 15),
                1 => (1..17, 0),
                _ => (17..18, 0),
            };
            let ((xs, first_x), (zs, first_z)) = (part(i % 3), part(i / 3));
            for y in 0..self.height {
                let world_y = self.origin[1] + y as i32;
                let section = chunk.section_index(world_y).and_then(|s| chunk.layers.get(layer)?.get(s));
                let section = section.unwrap_or(&Section::Uniform(AIR));
                for z in zs.clone() {
                    let row = (y * SIDE + z) * SIDE;
                    let target = &mut grid.ids[row + xs.start..row + xs.end];
                    let first = ((world_y & 15) as usize) << 8 | (first_z + z - zs.start) << 4 | first_x;
                    match section {
                        Section::Uniform(id) => target.fill(*id),
                        Section::Narrow(ids) => {
                            target.iter_mut().zip(&ids[first..]).for_each(|(to, id)| *to = i32::from(*id));
                        }
                        Section::Wide(ids) => target.iter_mut().zip(&ids[first..]).for_each(|(to, id)| *to = *id),
                    }
                    found |= target.iter().any(|id| *id != AIR);
                }
            }
        }
        if found || layer == 0 {
            self.fill_kinds(&mut grid, layer);
        }
        self.grids[layer] = grid;
        found
    }

    fn fill_kinds(&mut self, grid: &mut Grid, layer: usize) {
        let fill_borders = self.scope.session.config.fill_world_borders;
        let bottom = self.scope.region().bounds.min[1];
        let is_detailed = self.lods.iter().all(|lod| *lod == Lod::FULL);
        grid.kinds.clear();
        let mut previous = (MISSING, kind::COVERS);
        for i in 0..grid.ids.len() {
            let x = self.origin[0] + (i % SIDE) as i32;
            let z = self.origin[2] + (i / SIDE % SIDE) as i32;
            let y = self.origin[1] + (i / (SIDE * SIDE)) as i32;
            if self.hides_excluded && grid.ids[i] != MISSING && self.scope.is_excluded(x, y, z) {
                grid.ids[i] = AIR;
            }
            let id = grid.ids[i];
            if id != previous.0 {
                let pos = BlockPos::new(x, y, z, layer);
                previous = (id, if id < 0 { kind::COVERS } else { self.blocks.kind(id, pos) });
            }
            let mut kind = previous.1;
            if y < bottom && kind & kind::SEE_THROUGH == 0 {
                kind |= kind::COVERS;
            }
            // Other blocks take the place of those with a lower level of detail.
            if fill_borders && !self.scope.is_in_bounds(x, y, z) || !is_detailed && self.lod(x, z) != Lod::FULL {
                kind &= !kind::COVERS;
            }
            grid.kinds.push(kind);
        }
    }

    /// The indices of the layers that have blocks here.
    pub fn layers(&self) -> SmallVec<[usize; 2]> {
        self.layers.clone()
    }

    pub fn session(&self) -> &'a Session {
        self.scope.session
    }

    pub fn data_version(&self) -> i32 {
        self.chunks[4].as_ref().map_or(0, |c| c.data_version)
    }

    fn chunk_index(&self, x: i32, z: i32) -> Option<usize> {
        let (dx, dz) = ((x >> 4) - self.chunk_x + 1, (z >> 4) - self.chunk_z + 1);
        ((0..3).contains(&dx) && (0..3).contains(&dz)).then_some((dz * 3 + dx) as usize)
    }

    /// Calls the function with the chunk that contains a column.
    pub fn with_chunk<R>(&self, x: i32, z: i32, f: impl FnOnce(Option<&Arc<ChunkData>>) -> R) -> R {
        match self.chunk_index(x, z) {
            Some(i) => f(self.chunks[i].as_ref()),
            None => self.scope.session.with_chunk(x >> 4, z >> 4, f),
        }
    }

    pub fn lod(&self, x: i32, z: i32) -> Lod {
        match self.chunk_index(x, z) {
            Some(i) => self.lods[i],
            None => Lod::of_chunk(self.scope.region(), x >> 4, z >> 4),
        }
    }

    fn grid_index(&self, x: i32, y: i32, z: i32) -> Option<usize> {
        let [x, y, z] = [x - self.origin[0], y - self.origin[1], z - self.origin[2]].map(|v| v as usize);
        (x < SIDE && z < SIDE && y < self.height).then_some((y * SIDE + z) * SIDE + x)
    }

    /// The block at a position, or [`MISSING`].
    pub fn block(&self, x: i32, y: i32, z: i32, layer: usize) -> i32 {
        if let Some(i) = self.grid_index(x, y, z) {
            return if self.layers.contains(&layer) {
                self.grids[layer].ids[i]
            } else {
                self.grids[0].ids[i].min(AIR)
            };
        }
        let id = self.with_chunk(x, z, |chunk| {
            chunk.map_or(MISSING, |c| c.block((x & 15) as usize, y, (z & 15) as usize, layer))
        });
        if id > AIR && self.hides_excluded && self.scope.is_excluded(x, y, z) {
            return AIR;
        }
        id
    }

    /// The bits of [`kind`] for a block that exists.
    pub fn kind(&mut self, id: i32, pos: BlockPos) -> u8 {
        self.blocks.kind(id, pos)
    }

    pub fn baked(&mut self, cell: Cell) -> BakedRef<'a> {
        self.blocks.baked(cell.id, cell.pos)
    }

    pub fn modifiers(&self, id: i32) -> Option<&'a BlockModifiers> {
        self.blocks.modifiers.get(id as usize).copied().flatten()
    }

    /// The highest block of a column, or `None` if the chunk is missing.
    pub fn column_height(&self, x: i32, z: i32) -> Option<i32> {
        let bounds = &self.scope.region().bounds;
        match self.chunk_index(x, z) {
            Some(i) => self.heights[i].as_ref().map(|h| i32::from(h[((z & 15) << 4 | x & 15) as usize])),
            None => self.scope.session.world_height(x, z, bounds.min[1], bounds.max[1]),
        }
    }

    pub fn cave_cache(&mut self) -> &mut FxHashMap<[i32; 3], bool> {
        &mut self.caves
    }

    /// Whether nothing can be seen of the block at a position in the chunk, judging only by
    /// information that is quickly available.
    #[inline]
    pub fn is_hidden(&self, x: i32, y: i32, z: i32, layer: usize) -> bool {
        let Some(i) = self.grid_index(x, y, z) else { return false };
        let kinds = &self.grids[layer].kinds;
        if kinds[i] & kind::AIR != 0 {
            return true;
        }
        let around = &self.grids[0].kinds;
        kinds[i] & kind::HIDEABLE != 0
            && [1, SIDE, SIDE * SIDE].iter().all(|step| around[i - step] & around[i + step] & kind::COVERS != 0)
    }

    /// The block that represents the volume that starts at an aligned position.
    pub fn cell(&mut self, x: i32, y: i32, z: i32, layer: usize, lod: Lod) -> Cell {
        let pos = BlockPos::new(x, y, z, layer);
        if lod == Lod::FULL {
            return Cell { id: self.block(x, y, z, layer), pos };
        }
        if let Some(cell) = self.cells.get(&(pos, lod)) {
            return *cell;
        }
        let cell = self.sample_cell(pos, lod);
        self.cells.insert((pos, lod), cell);
        cell
    }

    /// Finds the most common block. Volumes with more than four blocks per side are only sampled.
    fn sample_cell(&mut self, start: BlockPos, lod: Lod) -> Cell {
        let mut found: SmallVec<[(Cell, i32); 16]> = SmallVec::new();
        let step = (lod.size / 4).max(1) as usize;
        for y in (start.y..start.y + lod.height).step_by((lod.height / 4).max(1) as usize) {
            for z in (start.z..start.z + lod.size).step_by(step) {
                for x in (start.x..start.x + lod.size).step_by(step) {
                    let id = self.block(x, y, z, start.layer);
                    if id < 0 {
                        return Cell { id: MISSING, pos: start };
                    }
                    let cell = Cell { id, pos: BlockPos::new(x, y, z, start.layer) };
                    if self.kind(id, cell.pos) & kind::AIR != 0 {
                        continue;
                    }
                    let priority = self.baked(cell).flags.lod_priority;
                    if priority <= 0 {
                        continue;
                    }
                    match found.iter_mut().find(|(other, _)| other.id == id) {
                        Some((other, count)) => {
                            *count += priority;
                            // The highest one, because the surface of a liquid would disappear if
                            // there seemed to be more liquid above it.
                            if y > other.pos.y {
                                other.pos = cell.pos;
                            }
                        }
                        None => found.push((cell, priority)),
                    }
                }
            }
        }
        let first_best = |best: (Cell, i32), new: (Cell, i32)| if new.1 > best.1 { new } else { best };
        found.into_iter().reduce(first_best).map_or(Cell { id: AIR, pos: start }, |(cell, _)| cell)
    }

    /// How the neighbours cover the block with the volume that starts at a position. Adds their
    /// faces on the shared sides to `faces` if both blocks need a detailed comparison.
    pub fn cover(
        &mut self,
        [x, y, z]: [i32; 3],
        state: &BakedBlockState,
        lod: Lod,
        faces: &mut Vec<ModelFace>,
    ) -> Cover {
        faces.clear();
        let mut res = Cover::default();
        let fill_borders = self.scope.session.config.fill_world_borders;
        let layers = self.layers();
        for dir in Direction::ALL {
            let [dx, dy, dz] = dir.offset();
            let at = [x + dx * lod.size, y + dy * lod.height, z + dz * lod.size];
            if fill_borders && !self.scope.is_in_bounds(at[0], at[1], at[2]) {
                continue;
            }
            for layer in &layers {
                let (side, leaves) = self.cover_from(at, *layer, dir, state, lod, faces);
                res.sides |= side << (dir.id() * 4);
                res.leaves |= u8::from(leaves) << dir.id();
            }
        }
        res
    }

    /// How the neighbour at a position in a direction covers that side.
    fn cover_from(
        &mut self,
        [x, y, z]: [i32; 3],
        layer: usize,
        dir: Direction,
        state: &BakedBlockState,
        lod: Lod,
        faces: &mut Vec<ModelFace>,
    ) -> (u32, bool) {
        if self.with_chunk(x, z, |chunk| chunk.is_none()) {
            return (0xF, false);
        }
        let other = self.lod(x, z);
        match lod.size.cmp(&other.size) {
            Ordering::Equal => {
                let (cx, cy, cz) = other.align(x, y, z);
                let cell = self.cell(cx, cy, cz, layer, other);
                if cell.id >= 0 && state.flags.detailed_occlusion {
                    self.add_faces_on_side(cell, dir, faces);
                }
                self.cover_by(cell, dir, state, y)
            }
            Ordering::Less => {
                let (cx, cy, cz) = other.align(x, y, z);
                let cell = self.cell(cx, cy, cz, layer, other);
                let (side, leaves) = self.cover_by(cell, dir, state, y);
                // Only a part of the other block touches this one.
                let half = |start: i32, size: i32, total: i32| match total {
                    _ if size >= total => 0..2,
                    _ => {
                        let half = start * 2 / total;
                        half..half + 1
                    }
                };
                let us = if matches!(dir, Direction::West | Direction::East) { z - cz } else { x - cx };
                let us = half(us, lod.size, other.size);
                let vs = if dir.is_vertical() {
                    half(z - cz, lod.size, other.size)
                } else {
                    half(y - cy, lod.height, other.height)
                };
                let covered = vs.flat_map(|v| us.clone().map(move |u| v * 2 + u)).all(|corner| side >> corner & 1 != 0);
                (if covered { 0xF } else { 0 }, leaves)
            }
            Ordering::Greater => {
                // Look at four of the smaller blocks, one for each corner.
                let (half, half_height) = (lod.size / 2, lod.height / 2);
                let start = match dir {
                    Direction::Down => [x, y + half_height, z],
                    Direction::North => [x, y, z + half],
                    Direction::West => [x + half, y, z],
                    _ => [x, y, z],
                };
                let mut res = (0, false);
                for corner in 0..4 {
                    let (u, v) = (corner & 1, corner >> 1);
                    let offset = match dir {
                        Direction::North | Direction::South => [u * half, v * half_height, 0],
                        Direction::West | Direction::East => [0, v * half_height, u * half],
                        Direction::Down | Direction::Up => [u * half, 0, v * half],
                    };
                    let (cx, cy, cz) = other.align(start[0] + offset[0], start[1] + offset[1], start[2] + offset[2]);
                    let cell = self.cell(cx, cy, cz, layer, other);
                    let (side, leaves) = self.cover_by(cell, dir, state, y);
                    res.0 |= u32::from(side == 0xF) << corner;
                    res.1 |= leaves;
                }
                res
            }
        }
    }

    /// How a neighbour covers the whole side that it touches.
    fn cover_by(&mut self, cell: Cell, dir: Direction, state: &BakedBlockState, y: i32) -> (u32, bool) {
        // Nobody wants to see the sides of the world.
        if cell.id < 0 {
            return (0xF, false);
        }
        let other = self.baked(cell);
        if other.flags.transparent_occlusion && (!state.flags.transparent_occlusion || state.flags.liquid) {
            return (0, false);
        }
        if other.flags.leaves_occlusion {
            if !state.flags.leaves_occlusion && !state.flags.transparent_occlusion {
                return (0, false);
            }
            // Of two double-sided faces at the same place only one is kept.
            let keeps_face =
                !other.flags.double_sided || matches!(dir, Direction::Down | Direction::South | Direction::West);
            if state.flags.leaves_occlusion && keeps_face {
                return (0, true);
            }
        }
        if y < self.scope.region().bounds.min[1] {
            return (0xF, false);
        }
        (other.occludes >> (dir.opposite().id() * 4) & 0xF, false)
    }

    fn add_faces_on_side(&mut self, cell: Cell, dir: Direction, faces: &mut Vec<ModelFace>) {
        let baked = self.baked(cell);
        if !baked.flags.detailed_occlusion {
            return;
        }
        let mut models: Vec<ModelRef> = Vec::new();
        baked.collect_models(self.scope.session, cell.pos, &mut models);
        for face in models.iter().flat_map(|model| &model.faces) {
            if face.occluded_by != 0 && (face.direction == dir || face.direction == dir.opposite()) {
                let mut face = face.clone();
                face.translate(dir.vec() * 16.0);
                faces.push(face);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detail_decreases_with_the_distance() {
        let mut region = Region::new("a", 16);
        assert_eq!(Lod::of_chunk(&region, 1000, 0), Lod::FULL);
        region.lod.enabled = true;
        (region.lod.center_x, region.lod.center_z) = (8, 8);
        (region.lod.width, region.lod.depth, region.lod.y_detail) = (64, 64, 4);
        region.lod.base_level = 0;
        assert_eq!(Lod::of_chunk(&region, 0, 0), Lod::FULL);
        assert_eq!(Lod::of_chunk(&region, 5, 0), Lod { size: 2, height: 1 });
        assert_eq!(Lod::of_chunk(&region, 0, -18), Lod { size: 8, height: 2 });
        assert_eq!(Lod::of_chunk(&region, 0, 500), Lod { size: 16, height: 16 });
        assert_eq!(Lod { size: 8, height: 2 }.align(-1, 5, 9), (-8, 4, 8));
    }
}
