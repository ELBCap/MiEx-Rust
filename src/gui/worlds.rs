//! Choosing a world.

use super::jobs::Fetch;
use super::theme;
use super::Action;
use crate::image::Image;
use crate::launcher::{self, WorldSave};
use crate::options::AppOptions;
use eframe::egui::{self, vec2, Align, Color32, ColorImage, Layout, Rect, RichText, Sense, TextureHandle, Ui};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

/// Icons are saved with this size.
const ICON: usize = 64;

pub struct Entry {
    save: WorldSave,
    icon: Option<ColorImage>,
    texture: Option<TextureHandle>,
}

/// Finds the worlds of all launchers, the most recently played first within each launcher.
pub fn find_worlds(options: &AppOptions) -> Vec<Entry> {
    let mut res = Vec::new();
    for launcher in launcher::find(options) {
        let mut worlds = launcher.worlds();
        worlds.sort_by_key(|w| std::cmp::Reverse(w.last_played));
        res.extend(worlds.into_iter().map(|save| Entry { icon: read_icon(&save), save, texture: None }));
    }
    res
}

fn read_icon(save: &WorldSave) -> Option<ColorImage> {
    let image = Image::read(&save.icon).ok()?;
    let (width, height) = (image.width as usize, image.height as usize);
    if width == 0 || height == 0 {
        return None;
    }
    let pixel = |i: usize| {
        let [r, g, b, a] = image.pixels[i / ICON * height / ICON * width + i % ICON * width / ICON];
        Color32::from_rgba_unmultiplied(r, g, b, a)
    };
    Some(ColorImage::new([ICON; 2], (0..ICON * ICON).map(pixel).collect()))
}

fn how_long_ago(time: SystemTime) -> Option<String> {
    let days = SystemTime::now().duration_since(time).ok()?.as_secs() / 86400;
    Some(match days {
        0 => "today".into(),
        1 => "yesterday".into(),
        2..=59 => format!("{days} days ago"),
        60..=729 => format!("{} months ago", days / 30),
        _ => format!("{} years ago", days / 365),
    })
}

#[derive(Default)]
pub struct WorldPicker {
    pub open: bool,
    entries: Option<Fetch<Vec<Entry>>>,
    search: String,
}

impl WorldPicker {
    pub fn refresh(&mut self, ctx: &egui::Context, options: Arc<AppOptions>) {
        self.entries = Some(Fetch::start(ctx, move || find_worlds(&options)));
    }

    pub fn show(&mut self, ui: &mut Ui, current: Option<&PathBuf>, enabled: bool, actions: &mut Vec<Action>) {
        let width = ui.available_width().min(760.0);
        let margin = (ui.available_width() - width) / 2.0;
        ui.horizontal_top(|ui| {
            ui.add_space(margin);
            ui.vertical(|ui| {
                ui.set_width(width - 16.0);
                ui.add_space(24.0);
                self.header(ui, current.is_some(), enabled, actions);
                ui.add_space(10.0);
                ui.add_enabled_ui(enabled, |ui| self.list(ui, current, actions));
            });
        });
    }

    fn header(&mut self, ui: &mut Ui, can_close: bool, enabled: bool, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            ui.label(theme::strong("Open a world").size(21.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if can_close && ui.button("Back to the map").clicked() {
                    self.open = false;
                }
                if ui.add_enabled(enabled, egui::Button::new("From an export…")).on_hover_text(
                    "Open the world of an earlier export with the settings it was made with.",
                ).clicked() {
                    actions.push(Action::ChooseExport { with_world: true });
                }
                if ui.add_enabled(enabled, egui::Button::new("Browse…")).on_hover_text(
                    "Choose the folder of a world that is not in the list.",
                ).clicked() {
                    actions.push(Action::ChooseWorldFolder);
                }
            });
        });
        ui.add_space(4.0);
        let search = egui::TextEdit::singleline(&mut self.search).hint_text("Search by name, launcher or folder");
        ui.add(search.desired_width(f32::INFINITY));
    }

    fn list(&mut self, ui: &mut Ui, current: Option<&PathBuf>, actions: &mut Vec<Action>) {
        let Some(entries) = self.entries.as_mut().and_then(Fetch::get_mut) else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Looking for worlds in the installed launchers");
            });
            return;
        };
        if entries.is_empty() {
            ui.label("No launcher with worlds was found on this computer.");
            ui.weak("Use Browse to choose the folder of a world, the one that contains level.dat.");
            return;
        }
        let search = self.search.to_lowercase();
        let matches = |save: &WorldSave| {
            let folder = save.folder.to_string_lossy();
            [&save.name, &save.launcher, &*folder].iter().any(|t| t.to_lowercase().contains(&search))
        };
        let mut found = entries.iter_mut().filter(|e| matches(&e.save)).peekable();
        if found.peek().is_none() {
            ui.weak(format!("No world matches \"{}\".", self.search));
            return;
        }
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let mut launcher = String::new();
            for entry in found {
                if entry.save.launcher != launcher {
                    launcher.clone_from(&entry.save.launcher);
                    ui.add_space(10.0);
                    ui.label(theme::strong(&launcher).color(ui.visuals().weak_text_color()));
                }
                let selected = current == Some(&entry.save.folder);
                if entry.show(ui, selected) {
                    actions.push(Action::OpenWorld(entry.save.folder.clone()));
                }
            }
            ui.add_space(24.0);
        });
    }
}

impl Entry {
    fn show(&mut self, ui: &mut Ui, selected: bool) -> bool {
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::click());
        if !ui.is_rect_visible(rect) {
            return false;
        }
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &self.save.name));
        let visuals = ui.visuals();
        let fill = if selected {
            visuals.selection.bg_fill
        } else if response.hovered() || response.has_focus() {
            visuals.widgets.inactive.bg_fill
        } else {
            Color32::TRANSPARENT
        };
        ui.painter().rect_filled(rect, 3.0, fill);
        let icon = Rect::from_min_size(rect.min + vec2(8.0, 6.0), vec2(44.0, 44.0));
        if let Some(image) = self.icon.take() {
            self.texture = Some(ui.ctx().load_texture("world icon", image, egui::TextureOptions::LINEAR));
        }
        match &self.texture {
            Some(texture) => egui::Image::new(texture).corner_radius(2.0).paint_at(ui, icon),
            None => drop(ui.painter().rect_filled(icon, 2.0, ui.visuals().widgets.hovered.bg_fill)),
        }

        let text = Rect::from_min_max(egui::pos2(icon.max.x + 12.0, rect.min.y + 8.0), rect.max - vec2(12.0, 6.0));
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(text).layout(Layout::top_down(Align::Min)));
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.horizontal(|ui| {
            ui.label(theme::strong(&self.save.name));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(time) = self.save.last_played.and_then(how_long_ago) {
                    ui.weak(time);
                }
            });
        });
        ui.add(egui::Label::new(RichText::new(self.save.folder.to_string_lossy()).small().weak()).truncate());
        response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
    }
}
