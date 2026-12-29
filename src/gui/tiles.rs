//! Draws the visible tiles of the map on a few low priority threads and keeps them as textures.

use crate::map::{downsample, HeightRange, MapRenderer, Pixels, TILE_PIXELS};
use crate::session::Session;
use eframe::egui::{Color32, ColorImage, Context, TextureFilter, TextureHandle, TextureOptions};
use parking_lot::{Condvar, Mutex};
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// A pixel of a tile of level `n` is `2^n` blocks wide.
pub const MAX_LEVEL: u32 = 8;
/// About 300 MB of pixels.
const MAX_TILES: usize = 1200;

pub type TileKey = (u32, i32, i32);
type Position = (i32, i32);

#[derive(Default)]
struct Queue {
    renderer: Option<Arc<MapRenderer>>,
    /// Tiles of level 0, the most urgent one last.
    waiting: Vec<Position>,
    running: FxHashSet<Position>,
    finished: Vec<(u64, Position, Pixels)>,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
    /// Changes when everything that was drawn so far is out of date.
    generation: AtomicU64,
}

impl Shared {
    fn work(&self, ctx: &Context) {
        loop {
            let (renderer, position, generation) = {
                let mut queue = self.queue.lock();
                loop {
                    if queue.closed {
                        return;
                    }
                    if let (Some(renderer), Some(position)) = (queue.renderer.clone(), queue.waiting.pop()) {
                        queue.running.insert(position);
                        break (renderer, position, self.generation.load(Ordering::Acquire));
                    }
                    self.wake.wait(&mut queue);
                }
            };
            let outdated = || self.generation.load(Ordering::Relaxed) != generation;
            let pixels = renderer.render(position.0, position.1, &outdated);
            let mut queue = self.queue.lock();
            if !outdated() {
                queue.running.remove(&position);
                if let Some(pixels) = pixels {
                    queue.finished.push((generation, position, pixels));
                    ctx.request_repaint();
                }
            }
        }
    }
}

struct Tile {
    image: ColorImage,
    texture: Option<TextureHandle>,
    changed: bool,
    /// Which tiles of level 0 are drawn on this one.
    done: FxHashSet<Position>,
    last_used: u64,
}

pub struct Tiles {
    ctx: Context,
    shared: Arc<Shared>,
    tiles: FxHashMap<TileKey, Tile>,
    regions: FxHashSet<Position>,
    range: Option<HeightRange>,
    frame: u64,
    /// The level on screen. Finer tiles are not worth keeping.
    level: u32,
}

/// Regions are 32 chunks wide and tiles 16.
const TILES_PER_REGION: i32 = 2;

impl Tiles {
    pub fn new(ctx: Context) -> Self {
        let shared = Arc::new(Shared::default());
        let cores = std::thread::available_parallelism().map_or(4, usize::from);
        for _ in 0..(cores / 2).clamp(1, 8) {
            let (shared, ctx) = (shared.clone(), ctx.clone());
            std::thread::spawn(move || {
                let _ = thread_priority::set_current_thread_priority(thread_priority::ThreadPriority::Min);
                shared.work(&ctx);
            });
        }
        Self {
            ctx,
            shared,
            tiles: FxHashMap::default(),
            regions: FxHashSet::default(),
            range: None,
            frame: 0,
            level: 0,
        }
    }

    fn set_renderer(&mut self, renderer: Option<MapRenderer>) {
        let mut queue = self.shared.queue.lock();
        self.shared.generation.fetch_add(1, Ordering::AcqRel);
        queue.waiting.clear();
        queue.running.clear();
        queue.finished.clear();
        queue.renderer = renderer.map(Arc::new);
        // The old pictures stay visible until the new ones are ready.
        for tile in self.tiles.values_mut() {
            tile.done.clear();
        }
    }

    /// `keep` leaves the current picture in place, for a session that shows the same world.
    pub fn set_session(&mut self, session: Option<Arc<Session>>, range: HeightRange, keep: bool) {
        if !keep {
            self.tiles.clear();
        }
        let world = session.as_ref().and_then(|s| s.world.as_ref());
        self.regions = world.map(|w| w.chunks.regions().into_iter().collect()).unwrap_or_default();
        self.range = Some(range);
        self.set_renderer(session.map(|session| MapRenderer::new(session, range)));
    }

    pub fn set_range(&mut self, range: HeightRange) {
        if self.range == Some(range) {
            return;
        }
        self.range = Some(range);
        let renderer = self.shared.queue.lock().renderer.clone();
        self.set_renderer(renderer.map(|r| r.with_range(range)));
    }

    /// Whether tiles are still being drawn.
    pub fn is_busy(&self) -> bool {
        let queue = self.shared.queue.lock();
        !queue.waiting.is_empty() || !queue.running.is_empty()
    }

    fn insert(&mut self, position: Position, pixels: Pixels) {
        let mut image = pixels;
        for level in 0..=MAX_LEVEL {
            let size = TILE_PIXELS >> level;
            if level > 0 {
                image = downsample(&image, size * 2);
            }
            if level + 1 < self.level {
                continue;
            }
            let key = (level, position.0 >> level, position.1 >> level);
            let frame = self.frame;
            let tile = self.tiles.entry(key).or_insert_with(|| Tile {
                image: ColorImage::filled([TILE_PIXELS; 2], Color32::TRANSPARENT),
                texture: None,
                changed: true,
                done: FxHashSet::default(),
                last_used: frame,
            });
            let offset = |v: i32| (v & ((1 << level) - 1)) as usize * size;
            let (left, top) = (offset(position.0), offset(position.1));
            for (row, line) in image.chunks_exact(size).enumerate() {
                let target = &mut tile.image.pixels_mut()[(top + row) * TILE_PIXELS + left..][..size];
                for (to, [r, g, b, a]) in target.iter_mut().zip(line) {
                    *to = Color32::from_rgba_premultiplied(*r, *g, *b, *a);
                }
            }
            tile.changed = true;
            tile.done.insert(position);
        }
    }

    /// Takes over what was drawn since the last frame and asks for whatever is missing on the
    /// visible tiles, starting at the centre.
    pub fn update(&mut self, level: u32, visible: (Position, Position)) {
        self.frame += 1;
        self.level = level;
        let finished = std::mem::take(&mut self.shared.queue.lock().finished);
        let generation = self.shared.generation.load(Ordering::Acquire);
        for (_, position, pixels) in finished.into_iter().filter(|f| f.0 == generation) {
            self.insert(position, pixels);
        }

        let ((left, top), (right, bottom)) = visible;
        for z in top..=bottom {
            for x in left..=right {
                if let Some(tile) = self.tiles.get_mut(&(level, x, z)) {
                    tile.last_used = self.frame;
                }
            }
        }
        self.evict();

        let mut queue = self.shared.queue.lock();
        let span = 1 << level;
        let is_visible = |v: i32, from: i32, to: i32| v + TILES_PER_REGION > from * span && v < (to + 1) * span;
        let mut waiting: Vec<Position> = self
            .regions
            .iter()
            .map(|(x, z)| (x * TILES_PER_REGION, z * TILES_PER_REGION))
            .filter(|(x, z)| is_visible(*x, left, right) && is_visible(*z, top, bottom))
            .flat_map(|(x, z)| (0..4).map(move |i| (x + (i & 1), z + (i >> 1))))
            .filter(|p| {
                let tile = self.tiles.get(&(level, p.0 >> level, p.1 >> level));
                !queue.running.contains(p) && !tile.is_some_and(|t| t.done.contains(p))
            })
            .collect();
        let center = ((left + right + 1) * span, (top + bottom + 1) * span);
        let distance = |(x, z): &Position| {
            let (dx, dz) = (i64::from(2 * x + 1 - center.0), i64::from(2 * z + 1 - center.1));
            dx * dx + dz * dz
        };
        waiting.sort_unstable_by_key(|p| std::cmp::Reverse(distance(p)));
        queue.waiting = waiting;
        if !queue.waiting.is_empty() {
            self.shared.wake.notify_all();
        }
    }

    fn evict(&mut self) {
        if self.tiles.len() <= MAX_TILES {
            return;
        }
        let mut ages: Vec<_> = self.tiles.iter().map(|(key, tile)| (tile.last_used, key.0, *key)).collect();
        ages.sort_unstable();
        let excess = self.tiles.len() - MAX_TILES * 3 / 4;
        for (last_used, _, key) in ages.into_iter().take(excess) {
            if last_used < self.frame {
                self.tiles.remove(&key);
            }
        }
    }

    /// The texture of a tile, if anything of it is drawn.
    pub fn texture(&mut self, key: TileKey) -> Option<&TextureHandle> {
        let tile = self.tiles.get_mut(&key)?;
        if tile.changed || tile.texture.is_none() {
            let options = TextureOptions {
                magnification: if key.0 == 0 { TextureFilter::Nearest } else { TextureFilter::Linear },
                minification: TextureFilter::Linear,
                ..Default::default()
            };
            match &mut tile.texture {
                Some(texture) => texture.set(tile.image.clone(), options),
                None => tile.texture = Some(self.ctx.load_texture("map", tile.image.clone(), options)),
            }
            tile.changed = false;
        }
        tile.last_used = self.frame;
        tile.texture.as_ref()
    }
}

impl Drop for Tiles {
    fn drop(&mut self) {
        self.shared.queue.lock().closed = true;
        self.shared.generation.fetch_add(1, Ordering::AcqRel);
        self.shared.wake.notify_all();
    }
}
