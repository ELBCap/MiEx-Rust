//! Which packs are used, and in which order.

use super::presets::Preset;
use super::theme;
use super::Action;
use crate::export::settings::ExportSettings;
use crate::pack::library::PackLibrary;
use eframe::egui::{self, Align, Layout, Ui};

#[derive(Default)]
pub struct PacksPanel {
    search: String,
    new_preset: Option<NewPreset>,
}

#[derive(Default)]
struct NewPreset {
    name: String,
    pack: String,
}

impl PacksPanel {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        library: &PackLibrary,
        presets: &[Preset],
        settings: &mut ExportSettings,
        required: &str,
        actions: &mut Vec<Action>,
    ) {
        self.presets(ui, library, presets, settings, actions);
        ui.add_space(12.0);
        self.active(ui, settings, required);
        ui.add_space(12.0);
        self.available(ui, library, settings, actions);
    }

    fn presets(
        &mut self,
        ui: &mut Ui,
        library: &PackLibrary,
        presets: &[Preset],
        settings: &mut ExportSettings,
        actions: &mut Vec<Action>,
    ) {
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!presets.is_empty(), |ui| {
                let response = ui.menu_button("Use a preset", |ui| {
                    for preset in presets {
                        if ui.button(&preset.name).clicked() {
                            preset.apply(settings);
                        }
                    }
                });
                let help = "Apply packs and export options that were saved before.";
                response.response.on_hover_text(help).on_disabled_hover_text("No installed pack has presets yet.");
            });
            if ui.button("Save as preset…").on_hover_text("Save the packs and the export options in a pack.").clicked() {
                let pack = settings.packs.first().cloned().unwrap_or_default();
                self.new_preset = Some(NewPreset { name: String::new(), pack });
            }
        });
        let Some(preset) = &mut self.new_preset else { return };
        let mut done = false;
        ui.group(|ui| {
            theme::row(ui, "Name", "", |ui| ui.text_edit_singleline(&mut preset.name).request_focus());
            theme::row(ui, "Store in", "The preset is part of this pack, also when it is shared.", |ui| {
                egui::ComboBox::from_id_salt("preset pack").selected_text(&preset.pack).truncate().width(180.0).show_ui(
                    ui,
                    |ui| {
                        for pack in &library.packs {
                            ui.selectable_value(&mut preset.pack, pack.id.clone(), &pack.id);
                        }
                    },
                );
            });
            ui.horizontal(|ui| {
                let ready = !preset.name.trim().is_empty() && library.get(&preset.pack).is_some();
                if ui.add_enabled(ready, egui::Button::new("Save")).clicked() {
                    let name = preset.name.trim().to_owned();
                    actions.push(Action::SavePreset { name, pack: preset.pack.clone() });
                    done = true;
                }
                done |= ui.button("Cancel").clicked();
            });
        });
        if done {
            self.new_preset = None;
        }
    }

    fn active(&mut self, ui: &mut Ui, settings: &mut ExportSettings, required: &str) {
        let help = "Packs further up replace what the packs below them have. Drag to change the order.";
        ui.label(theme::strong("Active packs")).on_hover_text(help);
        let packs = &mut settings.packs;
        packs.retain(|p| p != required);
        let mut removed = None;
        let mut moved = None;
        for (i, pack) in packs.iter().enumerate() {
            let id = ui.make_persistent_id(("pack", pack));
            let row = ui.dnd_drag_source(id, i, |ui| {
                ui.horizontal(|ui| {
                    ui.weak("≡");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("Remove").clicked() {
                            removed = Some(i);
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(egui::Label::new(pack).truncate());
                        });
                    });
                });
            });
            let response = &row.response;
            if let (Some(pointer), Some(_)) = (response.hover_pos(), response.dnd_hover_payload::<usize>()) {
                let above = pointer.y < response.rect.center().y;
                let y = if above { response.rect.top() - 3.0 } else { response.rect.bottom() + 3.0 };
                ui.painter().hline(response.rect.x_range(), y, egui::Stroke::new(2.0, ui.visuals().strong_text_color()));
                if let Some(from) = response.dnd_release_payload::<usize>() {
                    moved = Some((*from, if above { i } else { i + 1 }));
                }
            }
        }
        if let Some((from, to)) = moved {
            move_item(packs, from, to);
        }
        if let Some(i) = removed {
            packs.remove(i);
        }
        packs.push(required.to_owned());
        ui.horizontal(|ui| {
            ui.add_space(20.0);
            ui.add(egui::Label::new(egui::RichText::new(required).weak()).truncate())
                .on_hover_text("The files of the game itself. Always active and below all other packs.");
        });
    }

    fn available(
        &mut self,
        ui: &mut Ui,
        library: &PackLibrary,
        settings: &mut ExportSettings,
        actions: &mut Vec<Action>,
    ) {
        ui.horizontal(|ui| {
            ui.label(theme::strong("Installed packs"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("Reload").on_hover_text("Read all packs again after changing their files.").clicked() {
                    actions.push(Action::Reload);
                }
                if ui.small_button("Open folder").clicked() {
                    actions.push(Action::OpenPacksFolder);
                }
            });
        });
        let others: Vec<_> = library.packs.iter().filter(|p| !settings.packs.contains(&p.id)).collect();
        if others.is_empty() {
            ui.weak("All installed packs are active. Install more from the Tools menu: resource packs, data packs or mods.");
            return;
        }
        if others.len() > 8 || !self.search.is_empty() {
            let search = egui::TextEdit::singleline(&mut self.search).hint_text("Search");
            ui.add(search.desired_width(f32::INFINITY));
        }
        let search = self.search.to_lowercase();
        let mut found = others.iter().filter(|p| p.id.to_lowercase().contains(&search)).peekable();
        if found.peek().is_none() {
            ui.weak(format!("No pack matches \"{}\".", self.search));
        }
        for pack in found {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Use").clicked() {
                        settings.packs.insert(0, pack.id.clone());
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add_space(20.0);
                        ui.add(egui::Label::new(&pack.id).truncate());
                    });
                });
            });
        }
    }
}

/// Moves an item in front of the one that is at `to` now.
fn move_item<T>(items: &mut Vec<T>, from: usize, to: usize) {
    if from < items.len() {
        let item = items.remove(from);
        items.insert(if to > from { to - 1 } else { to }.min(items.len()), item);
    }
}

#[cfg(test)]
mod tests {
    use super::move_item;

    #[test]
    fn items_move_in_front_of_others() {
        let moved = |from, to| {
            let mut items = vec!['a', 'b', 'c'];
            move_item(&mut items, from, to);
            items.into_iter().collect::<String>()
        };
        assert_eq!(moved(0, 3), "bca");
        assert_eq!(moved(2, 0), "cab");
        assert_eq!(moved(0, 1), "abc");
        assert_eq!(moved(1, 1), "abc");
    }
}
