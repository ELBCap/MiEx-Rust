//! The settings of what is exported and how.

use super::theme::{self, row};
use crate::export::settings::{BlockBox, ExportSettings, Region};
use eframe::egui::{self, DragValue, Ui};

const AXES: [&str; 3] = ["X", "Y", "Z"];
/// Far outside of what the game can generate.
const LIMIT: i32 = 30_000_000;

fn coordinate(ui: &mut Ui, value: &mut i32) -> egui::Response {
    ui.add_sized([74.0, ui.spacing().interact_size.y], DragValue::new(value).range(-LIMIT..=LIMIT).speed(1.0))
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(12.0);
    ui.label(theme::strong(title));
}

/// Three rows with the first and last block on each axis.
fn corners(ui: &mut Ui, id: impl egui::AsIdSalt, bounds: &mut BlockBox) {
    egui::Grid::new(id).num_columns(4).spacing([8.0, 4.0]).show(ui, |ui| {
        for heading in ["", "From", "To", "Size"] {
            ui.weak(heading);
        }
        ui.end_row();
        for (i, axis) in AXES.iter().enumerate() {
            ui.label(*axis);
            if coordinate(ui, &mut bounds.min[i]).changed() {
                bounds.max[i] = bounds.max[i].max(bounds.min[i]);
            }
            if coordinate(ui, &mut bounds.max[i]).changed() {
                bounds.min[i] = bounds.min[i].min(bounds.max[i]);
            }
            ui.weak((i64::from(bounds.max[i]) - i64::from(bounds.min[i]) + 1).to_string());
            ui.end_row();
        }
    });
}

/// The list of regions, and the name of the active one.
fn regions(ui: &mut Ui, settings: &mut ExportSettings, active: &mut usize) {
    ui.horizontal(|ui| {
        ui.label(theme::strong("Regions")).on_hover_text(
            "Each region is exported as its own object. The mouse changes the selected one.",
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("Add").clicked() {
                *active = settings.add_region();
            }
        });
    });
    enum Change {
        Remove,
        Duplicate,
        Move(usize),
    }
    let count = settings.regions.len();
    let mut change = None;
    for (i, region) in settings.regions.iter().enumerate() {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            ui.menu_button("…", |ui| {
                if ui.button("Duplicate").clicked() {
                    change = Some((i, Change::Duplicate));
                }
                if ui.add_enabled(i > 0, egui::Button::new("Move up")).clicked() {
                    change = Some((i, Change::Move(i.wrapping_sub(1))));
                }
                if ui.add_enabled(i + 1 < count, egui::Button::new("Move down")).clicked() {
                    change = Some((i, Change::Move(i + 1)));
                }
                if ui.add_enabled(count > 1, egui::Button::new("Remove")).clicked() {
                    change = Some((i, Change::Remove));
                }
            });
            let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
            let button = egui::Button::selectable(i == *active, &region.name).right_text("").truncate().min_size(size);
            if ui.add(button).clicked() {
                *active = i;
            }
        });
    }
    match change {
        Some((i, Change::Remove)) => {
            settings.regions.remove(i);
            *active = (*active).min(settings.regions.len() - 1);
        }
        Some((i, Change::Duplicate)) => {
            let name = settings.unique_name(&settings.regions[i].name);
            let copy = Region { name, ..settings.regions[i].clone() };
            settings.regions.insert(i + 1, copy);
            *active = i + 1;
        }
        Some((i, Change::Move(to))) => {
            settings.regions.swap(i, to);
            *active = to;
        }
        None => {}
    }
}

fn detail(ui: &mut Ui, region: &mut Region) {
    let help = "Specifies the area that is exported in full quality. Everything outside becomes coarser with the distance.";
    let had_area = region.lod.width > 0 && region.lod.depth > 0;
    if ui.checkbox(&mut region.lod.enabled, "Less detail in the distance").on_hover_text(help).clicked()
        && region.lod.enabled
        && !had_area
    {
        (region.lod.center_x, region.lod.center_z) = region.center();
        region.lod.width = ((region.bounds.max[0] - region.bounds.min[0]) / 3).max(16);
        region.lod.depth = ((region.bounds.max[2] - region.bounds.min[2]) / 3).max(16);
    }
    if !region.lod.enabled {
        return;
    }
    ui.indent("detail", |ui| {
        let lod = &mut region.lod;
        row(ui, "Center X, Z", "", |ui| {
            coordinate(ui, &mut lod.center_x);
            coordinate(ui, &mut lod.center_z);
        });
        row(ui, "Size X, Z", "", |ui| {
            for value in [&mut lod.width, &mut lod.depth] {
                ui.add_sized([74.0, 26.0], DragValue::new(value).range(1..=LIMIT));
            }
        });
        let help = "The higher the value, the slower the height gets coarser outside of the area.";
        row(ui, "Vertical detail", help, |ui| ui.add(DragValue::new(&mut lod.y_detail).range(0..=64).speed(0.1)));
        let help = "The least coarse level that is used anywhere: 0 is full quality, 1 half the resolution, 2 a quarter.";
        row(ui, "Coarsest inside", help, |ui| ui.add(DragValue::new(&mut lod.base_level).range(0..=8).speed(0.05)));
    });
}

fn exclusions(ui: &mut Ui, region: &mut Region) {
    ui.horizontal(|ui| {
        ui.label("Excluded boxes").on_hover_text("Blocks inside these boxes are not exported.");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("Add").clicked() {
                region.exclude.push(region.bounds);
            }
        });
    });
    let mut removed = None;
    for (i, bounds) in region.exclude.iter_mut().enumerate() {
        ui.group(|ui| {
            corners(ui, ("exclude", i), bounds);
            if ui.small_button("Remove box").clicked() {
                removed = Some(i);
            }
        });
    }
    if let Some(i) = removed {
        region.exclude.remove(i);
    }
    let help = "Neighbouring blocks get the faces that the excluded blocks would hide.";
    if !region.exclude.is_empty() {
        ui.checkbox(&mut region.exclude_as_air, "Treat excluded blocks as air").on_hover_text(help);
    }
}

pub fn show(ui: &mut Ui, settings: &mut ExportSettings, active: &mut usize, auto_origin: &mut bool) {
    regions(ui, settings, active);
    let several = settings.regions.len() > 1;
    let other_names: Vec<String> =
        settings.regions.iter().enumerate().filter(|(i, _)| i != active).map(|(_, r)| r.safe_name()).collect();
    let Some(region) = settings.regions.get_mut(*active) else { return };

    ui.add_space(8.0);
    row(ui, "Name", "The name of the object in the export.", |ui| {
        ui.add(egui::TextEdit::singleline(&mut region.name).desired_width(f32::INFINITY))
    });
    if other_names.contains(&region.safe_name()) {
        ui.colored_label(ui.visuals().warn_fg_color, "Another region has this name. It gets a number when you export.");
    }

    section(ui, "Area");
    corners(ui, "bounds", &mut region.bounds);
    if region.is_empty() {
        ui.weak("Drag on the map to select what to export.");
    } else {
        let (width, depth) = region.chunk_count();
        let enabled = region.enabled_chunks().count();
        let total = i64::from(width) * i64::from(depth);
        let skipped = if (enabled as i64) < total { format!(", {} skipped", total - enabled as i64) } else { String::new() };
        ui.weak(format!("{width} × {depth} export chunks{skipped}"));
    }
    ui.add_space(4.0);
    detail(ui, region);
    ui.add_space(4.0);
    exclusions(ui, region);
    let help = "Every single block becomes its own object instead of a part of larger meshes. Only for small areas.";
    ui.checkbox(&mut region.only_individual_blocks, "Every block as its own object").on_hover_text(help);
    if several {
        let help = "The regions above this one in the list leave out the blocks that this one exports.";
        ui.checkbox(&mut region.act_as_exclude, "Cut out of the regions above").on_hover_text(help);
    }

    section(ui, "Origin");
    let help = "The origin is the middle of the first region, on top of its highest block.";
    ui.checkbox(auto_origin, "Choose automatically").on_hover_text(help);
    let mut origin = settings.regions[0].offset;
    ui.add_enabled_ui(!*auto_origin, |ui| {
        ui.horizontal(|ui| {
            for (axis, value) in AXES.iter().zip(&mut origin) {
                ui.label(*axis).on_hover_text("The block that is at 0, 0, 0 in the export.");
                coordinate(ui, value);
            }
        });
    });
    settings.regions.iter_mut().for_each(|r| r.offset = origin);

    section(ui, "Export");
    let help = "The size of the pieces that the export is made of, in chunks of the game. Each piece is loaded on its own.";
    row(ui, "Chunk size", help, |ui| {
        ui.add(DragValue::new(&mut settings.chunk_size).range(1..=128).speed(0.1).suffix(" chunks"));
    });
    settings.regions.iter_mut().for_each(|r| r.chunk_size = settings.chunk_size);
    let help = "Combine faces with the same texture, which makes the export much smaller.";
    ui.checkbox(&mut settings.optimise, "Optimise the meshes").on_hover_text(help);
    ui.checkbox(&mut settings.remove_caves, "Leave out caves").on_hover_text("Skip the faces that are only visible from underground.");
    if settings.remove_caves {
        ui.indent("caves", |ui| {
            let help = "Close the holes that appear where caves are removed.";
            ui.checkbox(&mut settings.fill_in_caves, "Fill in the holes").on_hover_text(help);
        });
    }
    let help = "Export blocks that move, such as swaying leaves, as animated geometry.";
    ui.checkbox(&mut settings.animate_blocks, "Animate blocks").on_hover_text(help);
}
