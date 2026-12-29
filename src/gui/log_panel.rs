//! The messages of the log.

use crate::util::log::{self, Entry, Level};
use eframe::egui::{self, RichText, ScrollArea, Ui};

#[derive(Default)]
pub struct LogPanel {
    pub open: bool,
    only_problems: bool,
    revision: Option<u64>,
    entries: Vec<Entry>,
    problems: usize,
}

impl LogPanel {
    pub fn update(&mut self) {
        let revision = log::revision();
        if self.revision != Some(revision) {
            self.revision = Some(revision);
            self.entries = log::entries();
            self.problems = self.entries.iter().filter(|e| e.level != Level::Info).count();
        }
    }

    /// How many warnings and errors there are, for the button that opens the panel.
    pub fn summary(&self) -> String {
        match self.problems {
            0 => "Log".into(),
            1 => "Log: 1 warning".into(),
            n => format!("Log: {n} warnings"),
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.heading("Log");
            ui.checkbox(&mut self.only_problems, "Only warnings and errors");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Close").clicked() {
                    self.open = false;
                }
                if ui.button("Clear").clicked() {
                    log::clear();
                }
                if ui.button("Copy").clicked() {
                    let lines: Vec<&str> = self.entries.iter().map(|e| e.text.as_str()).collect();
                    ui.ctx().copy_text(lines.join("\n"));
                }
            });
        });
        let shown: Vec<&Entry> =
            self.entries.iter().filter(|e| !self.only_problems || e.level != Level::Info).collect();
        if shown.is_empty() {
            ui.weak("Nothing to report.");
            return;
        }
        let height = ui.text_style_height(&egui::TextStyle::Body);
        ScrollArea::both().auto_shrink(false).stick_to_bottom(true).show_rows(ui, height, shown.len(), |ui, rows| {
            for entry in &shown[rows] {
                let color = match entry.level {
                    Level::Info => ui.visuals().text_color(),
                    Level::Warning => ui.visuals().warn_fg_color,
                    Level::Error => ui.visuals().error_fg_color,
                };
                let line = entry.text.lines().next().unwrap_or_default();
                ui.add(egui::Label::new(RichText::new(line).color(color)).extend().selectable(true));
            }
        });
    }
}
