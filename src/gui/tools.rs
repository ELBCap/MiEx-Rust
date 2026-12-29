//! The windows of the tools menu: installing packs and making files for them.

use super::jobs::Fetch;
use super::theme::{self, row};
use crate::atlas::{self, AtlasOptions, DEFAULT_UTILITY_SUFFIXES};
use crate::environment::{Environment, Variable, VariableKind, VARIABLES};
use crate::launcher::{self, GameVersion, PackSource};
use crate::options::AppOptions;
use crate::pack::library::PackLibrary;
use crate::pack::{PackData, BASE_PACK};
use crate::pack_tools::examples::{self, ExamplePack};
use crate::pack_tools::{self, base, builtin_files, ToolError};
use crate::pbr::{self, PbrOptions};
use crate::util::progress::Progress;
use eframe::egui::{self, Align, Context, DragValue, Layout, ScrollArea, Ui};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a tool did, to tell the user.
#[derive(Default)]
pub struct Done {
    pub title: String,
    pub text: String,
    pub details: Vec<(String, Vec<String>)>,
    /// A new pack that should be used right away.
    pub activate: Option<String>,
}

pub type Job = Box<dyn FnOnce(&Progress) -> Result<Done, String> + Send>;

/// A job that a tool wants to run, with its title.
pub struct Start {
    pub title: String,
    pub job: Job,
}

fn start(title: &str, job: impl FnOnce(&Progress) -> Result<Done, String> + Send + 'static) -> Option<Start> {
    Some(Start { title: title.to_owned(), job: Box::new(job) })
}

fn describe(e: ToolError) -> String {
    match e {
        ToolError::Cancelled => "It was cancelled.".into(),
        ToolError::Failed(message) => message,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    InstallPacks,
    BasePack,
    HytaleBasePack,
    BuiltinFiles,
    Examples,
    Atlases,
    Pbr,
    Environment,
}

impl Tool {
    pub const MENU: [(Tool, &'static str, &'static str); 8] = [
        (
            Tool::InstallPacks,
            "Install packs and mods…",
            "Make a pack from resource packs, data packs, addons, mods or whole mods folders.",
        ),
        (Tool::BasePack, "Update the base pack…", "Take the textures and models from another version of Minecraft."),
        (Tool::HytaleBasePack, "Update the Hytale base pack…", "Take the textures and models from an installed version of Hytale."),
        (Tool::BuiltinFiles, "Update the built-in files…", "Get the newest configuration files that come with MiEx."),
        (Tool::Examples, "Example packs…", "Download packs that show what can be customised."),
        (Tool::Atlases, "Create texture atlases…", "Combine many small textures into few large ones."),
        (Tool::Pbr, "Generate PBR textures…", "Make bump, roughness and other maps from the colour textures."),
        (Tool::Environment, "Settings of the program…", "Folders, file prefixes and the use of the network."),
    ];
}

/// Sources to choose from, with those that are chosen.
struct Install {
    sources: Fetch<Vec<PackSource>>,
    chosen: Vec<PackSource>,
    search: String,
    pack: String,
}

struct Versions {
    versions: Fetch<Vec<GameVersion>>,
    chosen: Option<usize>,
    hytale: bool,
    snapshots: bool,
}

struct Files {
    plan: Fetch<Result<builtin_files::Plan, String>>,
    overwrite: Vec<String>,
}

struct Examples {
    packs: Fetch<Result<Vec<ExamplePack>, String>>,
    chosen: Vec<String>,
}

struct Atlases {
    packs: Vec<String>,
    exclude: String,
    suffixes: String,
    options: AtlasOptions,
}

struct Pbr {
    packs: Vec<String>,
    suffixes: String,
    pack: String,
    next_to_source: bool,
}

enum Window {
    Install(Install),
    Versions(Versions),
    Files(Files),
    Examples(Examples),
    Atlases(Atlases),
    Pbr(Pbr),
    Environment(Environment, PathBuf),
}

#[derive(Default)]
pub struct Tools {
    window: Option<(String, Window)>,
}

/// What the tools can use of the rest of the window.
pub struct Surroundings<'a> {
    pub options: &'a Arc<AppOptions>,
    pub library: &'a PackLibrary,
    pub active_packs: &'a [String],
    pub frame: &'a eframe::Frame,
    /// Whether another job is running.
    pub busy: bool,
}

impl Tools {
    pub fn open(&mut self, tool: Tool, ctx: &Context, around: &Surroundings) {
        let options = around.options.clone();
        let suffixes = DEFAULT_UTILITY_SUFFIXES.join("\n");
        let packs = around.active_packs.to_vec();
        let window = match tool {
            Tool::InstallPacks => Window::Install(Install {
                sources: Fetch::start(ctx, move || {
                    launcher::find(&options).iter().flat_map(|l| l.sources()).filter(|s| !s.files.is_empty()).collect()
                }),
                chosen: Vec::new(),
                search: String::new(),
                pack: String::new(),
            }),
            Tool::BasePack | Tool::HytaleBasePack => {
                let hytale = tool == Tool::HytaleBasePack;
                Window::Versions(Versions {
                    versions: Fetch::start(ctx, move || {
                        let launchers = launcher::find(&options);
                        let versions = launchers.iter().flat_map(|l| if hytale { l.hytale_versions() } else { l.versions() });
                        versions.collect()
                    }),
                    chosen: None,
                    hytale,
                    snapshots: false,
                })
            }
            Tool::BuiltinFiles => Window::Files(Files {
                plan: Fetch::start(ctx, move || {
                    builtin_files::check(&options, true, &Progress::default()).map_err(describe)
                }),
                overwrite: Vec::new(),
            }),
            Tool::Examples => Window::Examples(Examples {
                packs: Fetch::start(ctx, move || examples::list(&options).map_err(describe)),
                chosen: Vec::new(),
            }),
            Tool::Atlases => Window::Atlases(Atlases {
                packs,
                exclude: String::new(),
                suffixes,
                options: AtlasOptions::default(),
            }),
            Tool::Pbr => Window::Pbr(Pbr { packs, suffixes, pack: String::new(), next_to_source: true }),
            Tool::Environment => {
                let file = Environment::default_file();
                Window::Environment(Environment::load(&file).unwrap_or_default(), file)
            }
        };
        let title = Tool::MENU.iter().find(|t| t.0 == tool).map_or("", |t| t.1).trim_end_matches('…');
        self.window = Some((title.to_owned(), window));
    }

    /// Opens the window for installing packs with some sources already chosen.
    pub fn install(&mut self, ctx: &Context, around: &Surroundings, sources: Vec<PackSource>, pack: String) {
        self.open(Tool::InstallPacks, ctx, around);
        if let Some((_, Window::Install(install))) = &mut self.window {
            install.chosen = sources;
            install.pack = pack;
        }
    }

    /// Shows the open window. Returns the job to run once the user confirms it.
    pub fn show(&mut self, ctx: &Context, around: &Surroundings) -> Option<Start> {
        let (title, window) = self.window.as_mut()?;
        let mut open = true;
        let mut result = None;
        let mut cancel = false;
        egui::Window::new(title.as_str())
            .open(&mut open)
            .collapsible(false)
            .default_width(620.0)
            .default_height(520.0)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .show(ctx, |ui| {
                let (confirm, ready) = match window {
                    Window::Install(w) => ("Install", w.show(ui, around)),
                    Window::Versions(w) => ("Update", w.show(ui)),
                    Window::Files(w) => ("Update", w.show(ui)),
                    Window::Examples(w) => ("Download", w.show(ui)),
                    Window::Atlases(w) => ("Create", w.show(ui, around)),
                    Window::Pbr(w) => ("Generate", w.show(ui, around)),
                    Window::Environment(w, _) => ("Save", show_environment(ui, w, around.frame)),
                };
                ui.add_space(10.0);
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    let why = ready.as_ref().err().copied().or(around.busy.then_some("Wait until the current task is done."));
                    let button = ui.add_enabled(why.is_none(), egui::Button::new(confirm));
                    if button.on_disabled_hover_text(why.unwrap_or_default()).clicked() {
                        result = match window {
                            Window::Install(w) => w.start(around),
                            Window::Versions(w) => w.start(around),
                            Window::Files(w) => w.start(around),
                            Window::Examples(w) => w.start(around),
                            Window::Atlases(w) => w.start(around),
                            Window::Pbr(w) => w.start(around),
                            Window::Environment(w, file) => save_environment(w, file),
                        };
                    }
                    cancel = ui.button("Cancel").clicked();
                });
            });
        // Escape first leaves a text field or closes a menu.
        let escape = !ctx.text_edit_focused() && !egui::Popup::is_any_open(ctx);
        cancel |= escape && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if !open || cancel || result.is_some() {
            self.window = None;
        }
        result
    }
}

/// Why the job of a window cannot start yet.
type Ready = Result<(), &'static str>;

fn waiting(ui: &mut Ui, text: &str) -> Ready {
    ui.horizontal(|ui| {
        ui.spinner();
        ui.weak(text);
    });
    Err("The list is still being made.")
}

fn pack_name(ui: &mut Ui, label: &str, help: &str, name: &mut String) -> Ready {
    row(ui, label, help, |ui| {
        ui.add(egui::TextEdit::singleline(name).hint_text("name of a new or existing pack").desired_width(280.0));
    });
    if name.trim().is_empty() {
        Err("Enter the name of the pack.")
    } else if !pack_tools::is_valid_pack_name(name.trim()) {
        ui.colored_label(ui.visuals().warn_fg_color, "This name has characters that folders cannot have.");
        Err("Enter another name for the pack.")
    } else {
        Ok(())
    }
}

/// Packs in the order in which they are active, each of which can be left out.
fn choose_packs(ui: &mut Ui, library: &PackLibrary, chosen: &mut Vec<String>) {
    ui.label(theme::strong("Packs to read"));
    ScrollArea::vertical().id_salt("packs").max_height(150.0).auto_shrink([false, true]).show(ui, |ui| {
        for pack in library.packs.iter().rev() {
            let mut on = chosen.contains(&pack.id);
            if ui.checkbox(&mut on, &pack.id).changed() {
                super::map_view::toggle(chosen, pack.id.clone());
            }
        }
    });
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect()
}

fn text_list(ui: &mut Ui, label: &str, help: &str, text: &mut String, rows: usize) {
    ui.label(label).on_hover_text(help);
    ui.add(egui::TextEdit::multiline(text).desired_rows(rows).desired_width(f32::INFINITY));
}

/// The name of the file or folder, with the folder it is in for repeated names such as `mods`.
fn short_path(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

impl Install {
    fn show(&mut self, ui: &mut Ui, around: &Surroundings) -> Ready {
        self.sources.update();
        let named = pack_name(ui, "Pack", "Existing packs get the new files in addition to their own.", &mut self.pack);
        ui.add_space(6.0);
        ui.label(theme::strong("From"));
        if self.chosen.is_empty() {
            ui.weak("Choose mods, resource packs or data packs from the list, or add files and folders.");
        }
        let mut removed = None;
        ScrollArea::vertical().id_salt("chosen").max_height(120.0).show(ui, |ui| {
            for (i, source) in self.chosen.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui.small_button("Remove").clicked() {
                        removed = Some(i);
                    }
                    let files = if source.files.len() > 1 { format!(" ({} files)", source.files.len()) } else { String::new() };
                    ui.add(egui::Label::new(format!("{}{files}", source.name)).truncate());
                });
            }
        });
        if let Some(i) = removed {
            self.chosen.remove(i);
        }
        ui.horizontal(|ui| {
            let dialog = || super::file_dialog(around.frame);
            if ui.button("Add files…").clicked() {
                let files = dialog().add_filter("Packs and mods", &["zip", "jar", "mcpack", "mcaddon"]).pick_files();
                for file in files.unwrap_or_default() {
                    self.chosen.push(PackSource { name: short_path(&file), launcher: None, files: vec![file] });
                }
            }
            if ui.button("Add folder…").on_hover_text("A pack that is not zipped.").clicked() {
                if let Some(folder) = dialog().pick_folder() {
                    self.chosen.push(PackSource { name: short_path(&folder), launcher: None, files: vec![folder] });
                }
            }
            if ui.button("Add mods folder…").on_hover_text("All mods inside of a folder.").clicked() {
                if let Some(Ok(source)) = dialog().pick_folder().map(|f| pack_tools::mods_in_folder(&f)) {
                    self.chosen.push(source);
                }
            }
        });
        ui.separator();
        match self.sources.get() {
            Some(sources) => {
                let search = egui::TextEdit::singleline(&mut self.search).hint_text("Search what the launchers have");
                ui.add(search.desired_width(f32::INFINITY));
                let search = self.search.to_lowercase();
                let found: Vec<&PackSource> = sources
                    .iter()
                    .filter(|s| s.name.to_lowercase().contains(&search) && !self.chosen.iter().any(|c| c.files == s.files))
                    .collect();
                if found.is_empty() {
                    ui.weak("Nothing else was found in the installed launchers.");
                }
                let height = ui.spacing().interact_size.y;
                let list = ScrollArea::vertical().id_salt("sources").max_height(210.0).auto_shrink([false, true]);
                let mut added = None;
                list.show_rows(ui, height, found.len(), |ui, rows| {
                    for source in &found[rows] {
                        ui.horizontal(|ui| {
                            if ui.small_button("Add").clicked() {
                                added = Some((*source).clone());
                            }
                            ui.add(egui::Label::new(&source.name).truncate());
                            ui.weak(source.launcher.as_deref().unwrap_or_default());
                        });
                    }
                });
                self.chosen.extend(added);
            }
            None => drop(waiting(ui, "Looking for packs and mods in the installed launchers")),
        }
        if self.chosen.is_empty() {
            return Err("Choose what to install.");
        }
        named
    }

    fn start(&self, around: &Surroundings) -> Option<Start> {
        let (options, sources, pack) = (around.options.clone(), self.chosen.clone(), self.pack.trim().to_owned());
        start("Installing the pack", move |progress| {
            pack_tools::install_sources(&options, &sources, &pack, progress).map_err(describe)?;
            Ok(Done {
                title: "Pack installed".into(),
                text: format!("{pack} is ready and active now."),
                activate: Some(pack),
                ..Default::default()
            })
        })
    }
}

impl Versions {
    fn show(&mut self, ui: &mut Ui) -> Ready {
        self.versions.update();
        let Some(versions) = self.versions.get() else { return waiting(ui, "Looking for versions of the game") };
        ui.label("The base pack has the textures, models and data of the game. All other packs go on top of it.");
        if versions.is_empty() {
            let text = if self.hytale {
                "No installed version of Hytale was found. Set the folder of its launcher in the settings of the program."
            } else {
                "No version was found. Connect to the internet or install the game with a launcher."
            };
            ui.colored_label(ui.visuals().warn_fg_color, text);
            return Err("There is no version to choose.");
        }
        // Plain numbers such as 1.21.4 or 26.4.
        let is_release = |v: &GameVersion| v.name.chars().all(|c| c.is_ascii_digit() || c == '.');
        if !self.hytale && versions.iter().any(is_release) {
            ui.checkbox(&mut self.snapshots, "Show snapshots and modpacks");
        } else {
            self.snapshots = true;
        }
        let shown: Vec<usize> =
            (0..versions.len()).filter(|i| self.hytale || self.snapshots || is_release(&versions[*i])).collect();
        let height = ui.spacing().interact_size.y;
        ScrollArea::vertical().max_height(330.0).auto_shrink(false).show_rows(ui, height, shown.len(), |ui, rows| {
            for i in &shown[rows] {
                let version = &versions[*i];
                ui.horizontal(|ui| {
                    ui.radio_value(&mut self.chosen, Some(*i), &version.name);
                    ui.weak(&version.launcher);
                });
            }
        });
        self.chosen.map(|_| ()).ok_or("Choose a version.")
    }

    fn start(&self, around: &Surroundings) -> Option<Start> {
        let version = self.versions.get()?.get(self.chosen?)?.clone();
        let (options, hytale) = (around.options.clone(), self.hytale);
        start("Updating the base pack", move |progress| {
            let update = if hytale { base::update_hytale } else { base::update };
            update(&options, &version, progress).map_err(describe)?;
            Ok(Done {
                title: "Base pack updated".into(),
                text: format!("It has the files of {} now.", version.name),
                ..Default::default()
            })
        })
    }
}

impl Files {
    fn show(&mut self, ui: &mut Ui) -> Ready {
        self.plan.update();
        let Some(plan) = self.plan.get() else { return waiting(ui, "Checking for new files") };
        let plan = match plan {
            Ok(plan) => plan,
            Err(e) => {
                ui.colored_label(ui.visuals().error_fg_color, e);
                return Err("The new files could not be found.");
            }
        };
        ui.label("Files that you have not changed are replaced by the newest version.");
        let changed: Vec<&str> = plan.changed_by_user().collect();
        if !changed.is_empty() {
            ui.add_space(6.0);
            ui.label("You have changed these. Tick the ones that should be replaced, which loses your changes:");
            ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                for name in changed {
                    let mut on = self.overwrite.iter().any(|n| n == name);
                    if ui.checkbox(&mut on, name).changed() {
                        super::map_view::toggle(&mut self.overwrite, name.to_owned());
                    }
                }
            });
        }
        Ok(())
    }

    fn start(&mut self, around: &Surroundings) -> Option<Start> {
        let plan = self.plan.take()?.ok()?;
        let (options, overwrite) = (around.options.clone(), self.overwrite.clone());
        start("Updating the built-in files", move |progress| {
            let written = plan.apply(&options, &overwrite, progress).map_err(describe)?;
            let (text, details) = match written.len() {
                0 => ("All built-in files were already up to date.".to_owned(), Vec::new()),
                n => (format!("{n} files were updated."), vec![("Updated files".to_owned(), written)]),
            };
            Ok(Done { title: "Built-in files".into(), text, details, activate: None })
        })
    }
}

impl Examples {
    fn show(&mut self, ui: &mut Ui) -> Ready {
        self.packs.update();
        let Some(packs) = self.packs.get() else { return waiting(ui, "Asking the repository for its packs") };
        match packs {
            Err(e) => {
                ui.colored_label(ui.visuals().error_fg_color, e);
                Err("The list of packs could not be loaded.")
            }
            Ok(packs) if packs.is_empty() => {
                ui.label("The repository has no example packs.");
                Err("There is nothing to download.")
            }
            Ok(packs) => {
                ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                    for pack in packs {
                        let mut on = self.chosen.contains(&pack.name);
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut on, &pack.name).changed() {
                                super::map_view::toggle(&mut self.chosen, pack.name.clone());
                            }
                            ui.weak(&pack.repository);
                        });
                    }
                });
                if self.chosen.is_empty() {
                    Err("Choose at least one pack.")
                } else {
                    Ok(())
                }
            }
        }
    }

    fn start(&self, around: &Surroundings) -> Option<Start> {
        let (options, names) = (around.options.clone(), self.chosen.clone());
        start("Downloading the packs", move |progress| {
            examples::install(&options, &names, progress).map_err(describe)?;
            Ok(Done {
                title: "Packs downloaded".into(),
                text: format!("{} can be activated under Packs now.", names.join(", ")),
                ..Default::default()
            })
        })
    }
}

/// Loads packs just for a tool, which can be others than the active ones.
fn load_packs(options: Arc<AppOptions>, chosen: &[String], progress: &Progress) -> Result<PackData, String> {
    let library = PackLibrary::scan(&options.packs);
    Ok(PackData::load(options, library.resolve(chosen)?, progress))
}

impl Atlases {
    fn show(&mut self, ui: &mut Ui, around: &Surroundings) -> Ready {
        let help = "The pack that gets the atlases. It is created if it does not exist.";
        let named = pack_name(ui, "Save to", help, &mut self.options.resource_pack);
        let help = "How often a texture is repeated in the atlas. Optimised meshes and lower detail need this.";
        row(ui, "Repeats", help, |ui| ui.add(DragValue::new(&mut self.options.repeats).range(1..=64)));
        let help = "Additional repeats around it, for renderers that read outside of the texture.";
        row(ui, "Padding", help, |ui| ui.add(DragValue::new(&mut self.options.padding).range(0..=64)));
        ui.add_space(6.0);
        choose_packs(ui, around.library, &mut self.packs);
        ui.add_space(6.0);
        ui.columns(2, |ui| {
            let help = "One texture per line, such as minecraft:block/stone.";
            text_list(&mut ui[0], "Textures to leave out", help, &mut self.exclude, 6);
            let help = "Textures with these endings get their own atlases with the same layout.";
            text_list(&mut ui[1], "Endings of additional maps", help, &mut self.suffixes, 6);
        });
        if self.packs.is_empty() {
            return Err("Choose at least one pack.");
        }
        named
    }

    fn start(&self, around: &Surroundings) -> Option<Start> {
        let (options, packs) = (around.options.clone(), self.packs.clone());
        let settings = AtlasOptions {
            resource_pack: self.options.resource_pack.trim().to_owned(),
            exclude: lines(&self.exclude),
            utility_suffixes: lines(&self.suffixes),
            ..self.options.clone()
        };
        start("Creating the atlases", move |progress| {
            let data = load_packs(options, &packs, progress)?;
            let summary = atlas::create(&data, &settings, progress).map_err(|e| e.to_string())?;
            Ok(Done {
                title: "Atlases created".into(),
                text: format!(
                    "{} textures are in {} atlases in the pack {}.",
                    summary.textures, summary.atlases, settings.resource_pack
                ),
                activate: Some(settings.resource_pack),
                ..Default::default()
            })
        })
    }
}

impl Pbr {
    fn show(&mut self, ui: &mut Ui, around: &Surroundings) -> Ready {
        ui.radio_value(&mut self.next_to_source, true, "Save next to the textures they are made from");
        ui.radio_value(&mut self.next_to_source, false, "Save in a separate pack");
        let named = if self.next_to_source { Ok(()) } else { pack_name(ui, "Save to", "", &mut self.pack) };
        ui.add_space(6.0);
        choose_packs(ui, around.library, &mut self.packs);
        ui.add_space(6.0);
        let help = "Textures with these endings are maps already and are skipped.";
        text_list(ui, "Endings of additional maps", help, &mut self.suffixes, 6);
        if self.packs.is_empty() {
            return Err("Choose at least one pack.");
        }
        named
    }

    fn start(&self, around: &Surroundings) -> Option<Start> {
        let (options, packs) = (around.options.clone(), self.packs.clone());
        let pack = (!self.next_to_source).then(|| self.pack.trim().to_owned());
        let settings = PbrOptions { packs: Vec::new(), pack: pack.clone(), utility_suffixes: lines(&self.suffixes) };
        start("Generating the textures", move |progress| {
            let data = load_packs(options, &packs, progress)?;
            let count = pbr::generate(&data, &settings, progress).map_err(|e| e.to_string())?;
            Ok(Done {
                title: "Textures generated".into(),
                text: format!("{count} textures were made."),
                activate: pack,
                ..Default::default()
            })
        })
    }
}

fn readable(name: &str) -> String {
    let words = name.trim_start_matches("MIEX_").replace('_', " ").to_lowercase();
    let mut letters = words.chars();
    letters.next().map_or(String::new(), |first| first.to_uppercase().chain(letters).collect())
}

fn show_environment(ui: &mut Ui, environment: &mut Environment, frame: &eframe::Frame) -> Ready {
    ui.weak("Empty fields use the default. Changes take effect the next time MiEx starts.");
    ScrollArea::vertical().max_height(420.0).auto_shrink(false).show(ui, |ui| {
        for variable in VARIABLES {
            show_variable(ui, variable, environment, frame);
            ui.add_space(6.0);
        }
    });
    Ok(())
}

fn show_variable(ui: &mut Ui, variable: &Variable, environment: &mut Environment, frame: &eframe::Frame) {
    let Variable { name, kind, default, description } = variable;
    let mut value = environment.values.get(*name).cloned().unwrap_or_default();
    let before = value.clone();
    if *kind == VariableKind::Switch {
        let mut on = environment.switch(name);
        if ui.checkbox(&mut on, theme::strong(readable(name))).changed() {
            value = if on { "1" } else { "0" }.to_owned();
        }
    } else {
        ui.label(theme::strong(readable(name)));
        ui.horizontal(|ui| {
            let browse = matches!(kind, VariableKind::File | VariableKind::Folder);
            let width = ui.available_width() - if browse { 90.0 } else { 0.0 };
            let edit = egui::TextEdit::singleline(&mut value).hint_text(default.unwrap_or("not set"));
            ui.add(edit.desired_width(width));
            if browse && ui.button("Browse…").clicked() {
                let dialog = super::file_dialog(frame);
                let path = if *kind == VariableKind::Folder { dialog.pick_folder() } else { dialog.pick_file() };
                if let Some(path) = path {
                    value = path.to_string_lossy().into_owned();
                }
            }
        });
    }
    ui.add(egui::Label::new(egui::RichText::new(*description).small().weak()).wrap());
    if value != before {
        environment.set(name, &value);
    }
}

fn save_environment(environment: &Environment, file: &Path) -> Option<Start> {
    let (environment, file) = (environment.clone(), file.to_owned());
    start("Saving the settings", move |_| {
        environment.save(&file).map_err(|e| format!("Could not write {}: {e}", file.display()))?;
        Ok(Done {
            title: "Settings saved".into(),
            text: "They take effect the next time MiEx starts.".into(),
            ..Default::default()
        })
    })
}

/// Whether a pack is the files of a game itself, which are always at the bottom.
pub fn is_base_pack(id: &str) -> bool {
    id == BASE_PACK || id == base::HYTALE_BASE_PACK
}
