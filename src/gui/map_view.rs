//! The map: moving around in it and choosing with the mouse what to export.

use super::theme::{self, ACCENT, DETAIL};
use super::tiles::{Tiles, MAX_LEVEL};
use crate::export::settings::{BlockBox, ExportSettings, Region};
use crate::map::TILE_PIXELS;
use crate::world::Player;
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CursorIcon, FontId, Key, Painter, PointerButton, Pos2, Rect, Sense, Shape,
    Stroke, StrokeKind, Ui, Vec2,
};

const MIN_ZOOM: f64 = 1.0 / 256.0;
const MAX_ZOOM: f64 = 32.0;
/// How far from an edge it can be grabbed, in points.
const GRAB: f32 = 7.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    #[default]
    Area,
    Detail,
    Chunks,
    Foreground,
}

impl Tool {
    pub const ALL: [(Tool, &'static str, &'static str); 4] = [
        (Tool::Area, "Area", "Drag to select the area to export. Drag its edges to resize it, or its inside to move it."),
        (
            Tool::Detail,
            "Full detail",
            "Drag the area that keeps its full quality. Everything outside gets coarser with the distance. \
             Holding Shift does the same with any other tool.",
        ),
        (
            Tool::Chunks,
            "Skip chunks",
            "Click an export chunk to leave it out or to put it back. Ctrl+click does the same with any other tool.",
        ),
        (Tool::Foreground, "Foreground", "Click an export chunk to mark it as foreground, which is exported to its own files."),
    ];
}

/// A rectangle on the map in blocks. The maximum is not included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Area {
    min: [i32; 2],
    max: [i32; 2],
}

impl Area {
    fn of_box(bounds: &BlockBox) -> Self {
        Self { min: [bounds.min[0], bounds.min[2]], max: [bounds.max[0] + 1, bounds.max[2] + 1] }
    }

    /// The area between two blocks, both included.
    fn between(a: [i32; 2], b: [i32; 2]) -> Self {
        Self { min: std::array::from_fn(|i| a[i].min(b[i])), max: std::array::from_fn(|i| a[i].max(b[i]) + 1) }
    }

    fn of_detail(region: &Region) -> Self {
        let lod = &region.lod;
        Self { min: [lod.min_x(), lod.min_z()], max: [lod.max_x(), lod.max_z()] }
    }
}

/// Which sides move while dragging: -1 for the minimum, 1 for the maximum, 0 for neither.
type Sides = [i32; 2];

#[derive(Clone, Copy, Debug)]
enum Drag {
    Create { from: [i32; 2] },
    Move { grabbed: [f64; 2], start: Area },
    Resize { sides: Sides, start: Area },
}

pub struct MapView {
    /// The block in the middle of the view.
    pub center: [f64; 2],
    /// Points per block.
    pub zoom: f64,
    pub tool: Tool,
    drag: Option<(Tool, Drag)>,
    /// The block under the pointer.
    pub hovered: Option<[i32; 2]>,
    /// Set by a double click on the origin or by `zoom_to`.
    size: Vec2,
}

impl Default for MapView {
    fn default() -> Self {
        Self { center: [0.0; 2], zoom: 1.0, tool: Tool::Area, drag: None, hovered: None, size: vec2(800.0, 600.0) }
    }
}

/// What the map shows besides the world.
pub struct Overlay<'a> {
    pub players: &'a [Player],
    pub enabled: bool,
    /// Whether changing a region is allowed right now.
    pub loading: bool,
}

impl MapView {
    fn to_screen(&self, rect: Rect, x: f64, z: f64) -> Pos2 {
        let center = rect.center();
        pos2(
            center.x + ((x - self.center[0]) * self.zoom) as f32,
            center.y + ((z - self.center[1]) * self.zoom) as f32,
        )
    }

    fn to_world(&self, rect: Rect, pos: Pos2) -> [f64; 2] {
        let offset = pos - rect.center();
        [self.center[0] + f64::from(offset.x) / self.zoom, self.center[1] + f64::from(offset.y) / self.zoom]
    }

    fn area_rect(&self, rect: Rect, area: Area) -> Rect {
        Rect::from_min_max(
            self.to_screen(rect, area.min[0].into(), area.min[1].into()),
            self.to_screen(rect, area.max[0].into(), area.max[1].into()),
        )
    }

    pub fn zoom_by(&mut self, factor: f64) {
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
    }

    pub fn show_region(&mut self, region: &Region) {
        let area = Area::of_box(&region.bounds);
        let size = [area.max[0] - area.min[0], area.max[1] - area.min[1]].map(f64::from);
        self.center = [f64::from(area.min[0]) + size[0] / 2.0, f64::from(area.min[1]) + size[1] / 2.0];
        let fit = (f64::from(self.size.x) / size[0]).min(f64::from(self.size.y) / size[1]) * 0.7;
        self.zoom = fit.clamp(MIN_ZOOM, 8.0);
    }

    /// `active` is the region that the mouse changes. Returns whether a region was changed.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        tiles: &mut Tiles,
        settings: &mut ExportSettings,
        active: &mut usize,
        overlay: &Overlay,
    ) -> bool {
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        self.size = rect.size();
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, theme::map_background(ui));
        if !overlay.enabled {
            self.hovered = None;
            return false;
        }

        self.navigate(ui, rect, &response);
        let pointer = response.hover_pos().or(response.interact_pointer_pos());
        self.hovered = pointer.map(|p| self.to_world(rect, p).map(|v| v.floor() as i32));
        let changed = pointer.is_some_and(|p| self.edit(ui, rect, &response, p, settings, active));

        self.paint_tiles(&painter, rect, tiles);
        self.paint_grid(&painter, rect, settings);
        for (i, region) in settings.regions.iter().enumerate() {
            if i != *active {
                self.paint_region(&painter, rect, region, false);
            }
        }
        if let Some(region) = settings.regions.get(*active) {
            self.paint_region(&painter, rect, region, true);
        }
        self.paint_markers(&painter, rect, settings, overlay.players);
        if overlay.loading {
            let text = "Drawing the map…";
            paint_label(&painter, rect.left_bottom() + vec2(12.0, -12.0), Align2::LEFT_BOTTOM, text);
        }
        changed
    }

    fn navigate(&mut self, ui: &Ui, rect: Rect, response: &egui::Response) {
        let space = ui.input(|i| i.key_down(Key::Space));
        let pans = response.dragged_by(PointerButton::Secondary)
            || response.dragged_by(PointerButton::Middle)
            || (space && response.dragged_by(PointerButton::Primary));
        if pans {
            let delta = response.drag_delta();
            self.center[0] -= f64::from(delta.x) / self.zoom;
            self.center[1] -= f64::from(delta.y) / self.zoom;
            ui.set_cursor_icon(CursorIcon::Grabbing);
        }
        if let Some(pointer) = response.hover_pos() {
            let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta(), i.zoom_delta()));
            let factor = f64::from((scroll.y + scroll.x) / 180.0).exp2() * f64::from(pinch);
            if factor != 1.0 {
                let before = self.to_world(rect, pointer);
                self.zoom_by(factor);
                let after = self.to_world(rect, pointer);
                self.center = std::array::from_fn(|i| self.center[i] + before[i] - after[i]);
            }
        }
        if response.has_focus() {
            let step = f64::from(rect.width()) / self.zoom / 8.0;
            ui.input(|i| {
                let held = |key| if i.key_pressed(key) { step } else { 0.0 };
                self.center[0] += held(Key::ArrowRight) - held(Key::ArrowLeft);
                self.center[1] += held(Key::ArrowDown) - held(Key::ArrowUp);
            });
        }
        if response.clicked() || response.drag_started() {
            response.request_focus();
        }
    }

    /// The sides of an area near the pointer. `None` if the pointer is nowhere near it.
    fn grab(&self, rect: Rect, area: Area, pointer: Pos2) -> Option<Sides> {
        let area = self.area_rect(rect, area);
        if !area.expand(GRAB).contains(pointer) {
            return None;
        }
        // Small areas keep a part in the middle by which they can be moved.
        let side = |v: f32, min: f32, max: f32| {
            let reach = GRAB.min((max - min) / 4.0);
            if v < min + reach {
                -1
            } else if v > max - reach {
                1
            } else {
                0
            }
        };
        Some([side(pointer.x, area.min.x, area.max.x), side(pointer.y, area.min.y, area.max.y)])
    }

    fn edit(
        &mut self,
        ui: &Ui,
        rect: Rect,
        response: &egui::Response,
        pointer: Pos2,
        settings: &mut ExportSettings,
        active: &mut usize,
    ) -> bool {
        let modifiers = ui.input(|i| i.modifiers);
        if ui.input(|i| i.key_down(Key::Space)) {
            if self.drag.is_none() {
                ui.set_cursor_icon(CursorIcon::Grab);
                return false;
            }
        }
        let tool = match (self.tool, modifiers) {
            _ if self.drag.is_some() => self.drag.map_or(self.tool, |d| d.0),
            (_, m) if m.shift => Tool::Detail,
            (tool, m) if m.command && tool != Tool::Foreground => Tool::Chunks,
            (tool, _) => tool,
        };
        let world = self.to_world(rect, pointer);
        let block = world.map(|v| v.floor() as i32);

        if matches!(tool, Tool::Chunks | Tool::Foreground) {
            ui.set_cursor_icon(CursorIcon::PointingHand);
            return response.clicked() && toggle_chunk(settings, active, block, tool);
        }

        let current = settings.regions.get(*active).filter(|r| !r.is_empty());
        let area = match tool {
            Tool::Detail => current.filter(|r| r.lod.enabled).map(Area::of_detail),
            _ => current.map(|r| Area::of_box(&r.bounds)),
        };
        let grabbed = area.and_then(|a| Some((a, self.grab(rect, a, pointer)?)));
        if self.drag.is_none() {
            ui.set_cursor_icon(grabbed.map_or(CursorIcon::Crosshair, |(_, sides)| cursor(sides)));
        }

        if response.drag_started_by(PointerButton::Primary) {
            // The drag is only recognised after the pointer has moved a little.
            let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(pointer);
            let start = self.to_world(rect, origin);
            let drag = match area.and_then(|a| Some((a, self.grab(rect, a, origin)?))) {
                Some((start_area, [0, 0])) => Drag::Move { grabbed: start, start: start_area },
                Some((start, sides)) => Drag::Resize { sides, start },
                None => Drag::Create { from: start.map(|v| v.floor() as i32) },
            };
            self.drag = Some((tool, drag));
        }
        let mut changed = false;
        if let (true, Some((_, drag))) = (response.dragged_by(PointerButton::Primary), self.drag) {
            let area = match drag {
                Drag::Create { from } => Area::between(from, block),
                Drag::Move { grabbed, start } => {
                    let by: [i32; 2] = std::array::from_fn(|i| (world[i] - grabbed[i]).round() as i32);
                    Area {
                        min: std::array::from_fn(|i| start.min[i] + by[i]),
                        max: std::array::from_fn(|i| start.max[i] + by[i]),
                    }
                }
                Drag::Resize { sides, start } => {
                    let edge = world.map(|v| v.round() as i32);
                    // Dragging one side past the other swaps them.
                    let range = |i: usize| match sides[i] {
                        -1 => (edge[i].min(start.max[i] - 1), start.max[i].max(edge[i] + 1)),
                        1 => (start.min[i].min(edge[i] - 1), edge[i].max(start.min[i] + 1)),
                        _ => (start.min[i], start.max[i]),
                    };
                    let (x, z) = (range(0), range(1));
                    Area { min: [x.0, z.0], max: [x.1, z.1] }
                }
            };
            if settings.regions.is_empty() {
                *active = settings.add_region();
            }
            let region = &mut settings.regions[*active];
            let before = region.clone();
            match tool {
                Tool::Detail => {
                    let size = [area.max[0] - area.min[0], area.max[1] - area.min[1]];
                    let lod = &mut region.lod;
                    (lod.width, lod.depth) = (size[0], size[1]);
                    (lod.center_x, lod.center_z) = (area.min[0] + size[0] / 2, area.min[1] + size[1] / 2);
                    lod.enabled = true;
                }
                _ => {
                    let BlockBox { min, max } = &mut region.bounds;
                    (min[0], min[2]) = (area.min[0], area.min[1]);
                    (max[0], max[2]) = (area.max[0] - 1, area.max[1] - 1);
                    if modifiers.alt {
                        region.snap_to_chunks();
                    }
                }
            }
            changed = *region != before;
        }
        if response.drag_stopped() {
            self.drag = None;
        }

        // A click selects the smallest region under the pointer.
        if response.clicked() && tool == Tool::Area {
            let size = |r: &Region| {
                i64::from(r.bounds.max[0] - r.bounds.min[0]) * i64::from(r.bounds.max[2] - r.bounds.min[2])
            };
            let hit = |r: &Region| !r.is_empty() && r.bounds.contains(block[0], r.bounds.min[1], block[1]);
            let found = settings.regions.iter().enumerate().filter(|(_, r)| hit(r)).min_by_key(|(_, r)| size(r));
            if let Some((i, _)) = found {
                *active = i;
            }
        }
        changed
    }

    fn paint_tiles(&self, painter: &Painter, rect: Rect, tiles: &mut Tiles) {
        let pixels_per_block = self.zoom * f64::from(painter.pixels_per_point());
        let level = (-pixels_per_block.log2()).round().clamp(0.0, MAX_LEVEL.into()) as u32;
        let visible = |level: u32| {
            let size = ((TILE_PIXELS as i64) << level) as f64;
            let tile = |v: f64| (v / size).floor() as i32;
            let (min, max) = (self.to_world(rect, rect.min), self.to_world(rect, rect.max));
            ((tile(min[0]), tile(min[1])), (tile(max[0]), tile(max[1])))
        };
        tiles.update(level, visible(level));
        // Coarser tiles fill the gaps until the right ones are drawn.
        for level in (level..=(level + 3).min(MAX_LEVEL)).rev() {
            let size = (TILE_PIXELS as i64) << level;
            let ((left, top), (right, bottom)) = visible(level);
            for z in top..=bottom {
                for x in left..=right {
                    let Some(texture) = tiles.texture((level, x, z)) else { continue };
                    let corner = |x: i32, z: i32| {
                        self.to_screen(rect, (i64::from(x) * size) as f64, (i64::from(z) * size) as f64)
                    };
                    let place = Rect::from_min_max(corner(x, z), corner(x + 1, z + 1));
                    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                    painter.image(texture.id(), place, uv, Color32::WHITE);
                }
            }
        }
    }

    /// Lines every `step` blocks.
    fn paint_lines(&self, painter: &Painter, rect: Rect, step: i32, stroke: Stroke) {
        let (min, max) = (self.to_world(rect, rect.min), self.to_world(rect, rect.max));
        let lines = |i: usize| {
            let first = (min[i] / f64::from(step)).ceil() as i64;
            let last = (max[i] / f64::from(step)).floor() as i64;
            (first..=last).map(move |l| (l * i64::from(step)) as f64)
        };
        for x in lines(0) {
            painter.vline(self.to_screen(rect, x, 0.0).x, rect.y_range(), stroke);
        }
        for z in lines(1) {
            painter.hline(rect.x_range(), self.to_screen(rect, 0.0, z).y, stroke);
        }
    }

    fn paint_grid(&self, painter: &Painter, rect: Rect, settings: &ExportSettings) {
        let line = Color32::from_black_alpha(46);
        if self.zoom * 16.0 >= 14.0 {
            self.paint_lines(painter, rect, 16, Stroke::new(1.0, line));
        }
        // Files of the world hold 32x32 chunks.
        if settings.regions.iter().all(Region::is_empty) && self.zoom * 512.0 >= 60.0 {
            self.paint_lines(painter, rect, 512, Stroke::new(1.0, Color32::from_black_alpha(90)));
        }
    }

    fn paint_region(&self, painter: &Painter, rect: Rect, region: &Region, active: bool) {
        if region.is_empty() {
            return;
        }
        let shape = self.area_rect(rect, Area::of_box(&region.bounds));
        let clipped = painter.with_clip_rect(shape.intersect(rect));
        let color = if active { ACCENT } else { Color32::from_rgb(235, 230, 222) };
        painter.rect_filled(shape, 0.0, color.gamma_multiply(if active { 0.14 } else { 0.08 }));
        self.paint_export_chunks(&clipped, rect, region, color);

        for exclude in &region.exclude {
            let shape = self.area_rect(rect, Area::of_box(exclude));
            painter.rect_filled(shape, 0.0, Color32::from_black_alpha(110));
            let corners = [shape.left_top(), shape.right_top(), shape.right_bottom(), shape.left_bottom(), shape.left_top()];
            painter.extend(Shape::dashed_line(&corners, Stroke::new(1.5, Color32::WHITE), 5.0, 4.0));
        }
        // A dark line on both sides keeps the outline visible on snow and sand.
        painter.rect_stroke(shape, 0.0, Stroke::new(4.0, Color32::from_black_alpha(110)), StrokeKind::Middle);
        painter.rect_stroke(shape, 0.0, Stroke::new(2.0, color), StrokeKind::Middle);
        if region.lod.enabled {
            let detail = self.area_rect(rect, Area::of_detail(region));
            painter.rect_stroke(detail, 0.0, Stroke::new(4.0, Color32::from_black_alpha(110)), StrokeKind::Middle);
            painter.rect_stroke(detail, 0.0, Stroke::new(2.0, DETAIL), StrokeKind::Middle);
        }
        if active {
            for corner in [shape.left_top(), shape.right_top(), shape.left_bottom(), shape.right_bottom()] {
                let handle = Rect::from_center_size(corner, Vec2::splat(9.0));
                painter.rect(handle, 1.0, color, Stroke::new(1.0, Color32::from_black_alpha(160)), StrokeKind::Outside);
            }
        }
        if shape.width() > 70.0 && shape.height() > 40.0 {
            paint_label(painter, shape.left_top() + vec2(8.0, 8.0), Align2::LEFT_TOP, &region.name);
        }
    }

    fn paint_export_chunks(&self, painter: &Painter, rect: Rect, region: &Region, color: Color32) {
        let size = region.chunk_size.max(1) * 16;
        let (first_x, first_z) = region.first_chunk();
        let chunk = |i: i32, j: i32| {
            let (x, z) = (first_x * 16 + i * size, first_z * 16 + j * size);
            self.area_rect(rect, Area { min: [x, z], max: [x + size, z + size] })
        };
        for (i, j) in &region.disabled_chunks {
            painter.rect_filled(chunk(*i, *j), 0.0, Color32::from_black_alpha(170));
        }
        for (i, j) in region.foreground_chunks.iter().filter_map(|name| parse_chunk_name(name)) {
            let shape = chunk(i, j).shrink(3.0);
            painter.rect(shape, 0.0, color.gamma_multiply(0.3), Stroke::new(1.5, color), StrokeKind::Inside);
        }
        if f64::from(size) * self.zoom < 6.0 {
            return;
        }
        let stroke = Stroke::new(1.0, color.gamma_multiply(0.65));
        let (width, depth) = region.chunk_count();
        for i in 1..width {
            painter.vline(chunk(i, 0).min.x, painter.clip_rect().y_range(), stroke);
        }
        for j in 1..depth {
            painter.hline(painter.clip_rect().x_range(), chunk(0, j).min.y, stroke);
        }
    }

    fn paint_markers(&self, painter: &Painter, rect: Rect, settings: &ExportSettings, players: &[Player]) {
        if let Some(region) = settings.regions.iter().find(|r| !r.is_empty()) {
            let [x, _, z] = region.offset.map(|v| f64::from(v) + 0.5);
            let origin = self.to_screen(rect, x, z);
            for (width, color) in [(4.0, Color32::from_black_alpha(150)), (1.5, Color32::WHITE)] {
                painter.line_segment([origin - vec2(7.0, 0.0), origin + vec2(7.0, 0.0)], Stroke::new(width, color));
                painter.line_segment([origin - vec2(0.0, 7.0), origin + vec2(0.0, 7.0)], Stroke::new(width, color));
            }
        }
        let mut labels: Vec<Rect> = Vec::new();
        for player in players {
            let pos = self.to_screen(rect, player.position[0], player.position[2]);
            if rect.contains(pos) {
                painter.circle(pos, 4.0, Color32::WHITE, Stroke::new(1.5, Color32::from_black_alpha(200)));
                // Without a name the dot says it all, and in a crowd labels would hide each other.
                let place = Rect::from_min_size(pos + vec2(9.0, -10.0), vec2(player.name.len() as f32 * 8.0, 20.0));
                if player.name != player.uuid && !labels.iter().any(|l| l.intersects(place)) {
                    paint_label(painter, pos + vec2(9.0, 0.0), Align2::LEFT_CENTER, &player.name);
                    labels.push(place);
                }
            }
        }
    }
}

fn cursor(sides: Sides) -> CursorIcon {
    match sides {
        [0, 0] => CursorIcon::Move,
        [_, 0] => CursorIcon::ResizeHorizontal,
        [0, _] => CursorIcon::ResizeVertical,
        [x, z] if x == z => CursorIcon::ResizeNwSe,
        _ => CursorIcon::ResizeNeSw,
    }
}

fn chunk_name(i: i32, j: i32) -> String {
    format!("chunk_{}_{}", i + 1, j + 1)
}

fn parse_chunk_name(name: &str) -> Option<(i32, i32)> {
    let (i, j) = name.strip_prefix("chunk_")?.split_once('_')?;
    Some((i.parse::<i32>().ok()? - 1, j.parse::<i32>().ok()? - 1))
}

fn toggle_chunk(settings: &mut ExportSettings, active: &mut usize, [x, z]: [i32; 2], tool: Tool) -> bool {
    let chunk = |region: &Region| {
        let (i, j) = region.chunk_at(x, z);
        let (width, depth) = region.chunk_count();
        (!region.is_empty() && (0..width).contains(&i) && (0..depth).contains(&j)).then_some((i, j))
    };
    let order = std::iter::once(*active).chain(0..settings.regions.len());
    let Some((index, chunk)) = order.filter_map(|i| Some((i, chunk(settings.regions.get(i)?)?))).next() else {
        return false;
    };
    *active = index;
    let region = &mut settings.regions[index];
    if tool == Tool::Foreground {
        toggle(&mut region.foreground_chunks, chunk_name(chunk.0, chunk.1));
    } else {
        toggle(&mut region.disabled_chunks, chunk);
    }
    true
}

/// Adds the item, or removes it if it is there.
pub fn toggle<T: PartialEq>(items: &mut Vec<T>, item: T) {
    match items.iter().position(|i| *i == item) {
        Some(i) => drop(items.remove(i)),
        None => items.push(item),
    }
}

fn paint_label(painter: &Painter, pos: Pos2, align: Align2, text: &str) {
    let galley = painter.layout_no_wrap(text.to_owned(), FontId::proportional(12.5), Color32::WHITE);
    let rect = align.anchor_size(pos, galley.size());
    painter.rect_filled(rect.expand2(vec2(5.0, 2.0)), 2.0, Color32::from_black_alpha(165));
    painter.galley(rect.min, galley, Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> ExportSettings {
        let mut settings = ExportSettings { chunk_size: 2, ..Default::default() };
        settings.add_region();
        settings.regions[0].set_corners([-16, 0, -16], [47, 100, 47]);
        settings
    }

    #[test]
    fn chunks_are_toggled_by_position() {
        let mut settings = settings();
        let mut active = 0;
        assert!(toggle_chunk(&mut settings, &mut active, [20, -10], Tool::Chunks));
        assert_eq!(settings.regions[0].disabled_chunks, [(1, 0)]);
        assert!(toggle_chunk(&mut settings, &mut active, [20, -10], Tool::Chunks));
        assert!(settings.regions[0].disabled_chunks.is_empty());
        assert!(toggle_chunk(&mut settings, &mut active, [20, -10], Tool::Foreground));
        assert_eq!(settings.regions[0].foreground_chunks, ["chunk_2_1"]);
        assert!(!toggle_chunk(&mut settings, &mut active, [200, -10], Tool::Chunks));
    }

    #[test]
    fn edges_are_grabbed_near_the_outline() {
        let view = MapView::default();
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 200.0));
        let area = Area { min: [-50, -50], max: [50, 50] };
        assert_eq!(view.grab(rect, area, pos2(100.0, 100.0)), Some([0, 0]));
        assert_eq!(view.grab(rect, area, pos2(48.0, 100.0)), Some([-1, 0]));
        assert_eq!(view.grab(rect, area, pos2(152.0, 149.0)), Some([1, 1]));
        assert_eq!(view.grab(rect, area, pos2(20.0, 100.0)), None);
    }

    #[test]
    fn names_of_chunks_are_read_back() {
        assert_eq!(parse_chunk_name(&chunk_name(3, 0)), Some((3, 0)));
        assert_eq!(parse_chunk_name("other"), None);
    }
}
