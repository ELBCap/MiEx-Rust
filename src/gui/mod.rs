//! The window: a map of the world with the export settings next to it.

mod advice;
mod area;
mod jobs;
mod loading;
mod log_panel;
mod map_view;
mod packs;
mod presets;
mod theme;
#[cfg(test)]
mod tests;
mod tiles;
mod tools;
mod worlds;

use crate::export::settings::ExportSettings;
use crate::export::{self, ExportError, ExportReport};
use crate::map::{height_at, HeightRange};
use crate::options::AppOptions;
use crate::pack::library::PackLibrary;
use crate::pack::BASE_PACK;
use crate::pack_tools::{base, builtin_files};
use crate::session::Session;
use crate::util::log;
use crate::world::player::look_up_names;
use crate::world::Player;
use eframe::egui::{self, Align, Key, KeyboardShortcut, Layout, Modifiers, Panel, Ui};
use advice::{Advice, Install};
use egui::util::undoer::Undoer;
use jobs::{Fetch, Jobs, Latest};
use loading::{dimension_label, same_dimension, Loaded, Request};
use log_panel::LogPanel;
use map_view::{MapView, Overlay, Tool};
use packs::PacksPanel;
use parking_lot::Mutex;
use presets::Preset;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tiles::Tiles;
use tools::{Done, Surroundings, Tools};
use worlds::WorldPicker;

/// What the panels ask for. Carried out after the frame is drawn.
pub enum Action {
    OpenWorld(PathBuf),
    ChooseWorldFolder,
    ChooseExport { with_world: bool },
    SetDimension(String),
    Reload,
    OpenPacksFolder,
    SavePreset { name: String, pack: String },
    Export,
    ExportAgain,
    OpenTool(tools::Tool),
    UsePacks(Vec<String>),
    InstallMissing,
}

enum Outcome {
    Loaded(Box<Result<Loaded, String>>),
    Exported(Result<ExportReport, ExportError>),
    ToolDone(Result<Done, String>),
    /// The built-in files to tell the user about.
    FilesUpdated(Vec<String>),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Area,
    Packs,
}

/// Something that the user has to read before going on.
struct Notice {
    title: String,
    text: String,
    details: Vec<(String, Vec<String>)>,
    folder: Option<PathBuf>,
}

impl Notice {
    fn problem(title: &str, text: impl Into<String>) -> Self {
        Self { title: title.to_owned(), text: text.into(), details: Vec::new(), folder: None }
    }
}

struct CursorQuestion {
    session: Arc<Session>,
    range: HeightRange,
    block: [i32; 2],
}

#[derive(Default)]
struct CursorAnswer {
    height: Option<i32>,
    block: String,
    biome: String,
}

type OriginQuestion = (Arc<Session>, (i32, i32));

struct Gui {
    options: Arc<AppOptions>,
    jobs: Jobs<Outcome>,
    tiles: Tiles,
    view: MapView,
    session: Option<Arc<Session>>,
    /// The packs that the session was asked to load, to notice changes.
    loaded_packs: Vec<String>,
    library: PackLibrary,
    presets: Vec<Preset>,
    players: Vec<Player>,
    /// The dimensions of the world. Listing them reads folders, so it is done once.
    dimensions: Vec<String>,
    names: Arc<Mutex<Vec<(String, String)>>>,
    settings: ExportSettings,
    active: usize,
    auto_origin: bool,
    undoer: Undoer<ExportSettings>,
    last_export: Option<PathBuf>,
    tab: Tab,
    packs: PacksPanel,
    worlds: WorldPicker,
    log: LogPanel,
    notice: Option<Notice>,
    tools: Tools,
    advice: Fetch<Advice>,
    /// Whether to use the packs of the world without asking, because it was just opened.
    use_advice: bool,
    has_base_pack: bool,
    cursor: Latest<CursorQuestion, CursorAnswer>,
    cursor_block: Option<[i32; 2]>,
    cursor_answer: CursorAnswer,
    origin: Latest<OriginQuestion, ((i32, i32), Option<i32>)>,
    origin_center: Option<(i32, i32)>,
    go_to: [i32; 2],
}

const EXPORT_KEYS: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::E);
const OPEN_KEYS: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
const UNDO_KEYS: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
const REDO_KEYS: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Y);

/// Asks for a file or folder. Blocks the window meanwhile.
fn file_dialog(frame: &eframe::Frame) -> rfd::FileDialog {
    assert!(!cfg!(test), "a test must not open dialogs on the screen");
    rfd::FileDialog::new().set_parent(frame)
}

/// Opens the window and returns when it is closed.
pub fn run(options: AppOptions) -> Result<(), String> {
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("MiEx")
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([900.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native("MiEx", native, Box::new(|creation| Ok(Box::new(Gui::new(&creation.egui_ctx, options)))))
        .map_err(|e| format!("Could not open the window: {e}"))
}

impl Gui {
    fn new(ctx: &egui::Context, options: AppOptions) -> Self {
        theme::install(ctx);
        let waker = ctx.clone();
        log::set_listener(move || waker.request_repaint());
        let options = Arc::new(options);
        let library = PackLibrary::scan(&options.packs);
        let mut settings = ExportSettings { packs: options.default_packs.clone(), ..Default::default() };
        settings.packs.push(BASE_PACK.to_owned());
        settings.add_region();

        let cursor = Latest::new(ctx.clone(), |question: CursorQuestion| {
            let CursorQuestion { session, range, block: [x, z] } = question;
            let Some(y) = height_at(&session, range, x, z) else { return CursorAnswer::default() };
            let block = session.blocks.get(session.world_block(x, y, z, 0)).name.to_string();
            let biome = session.biomes.get(session.world_biome(x, y, z)).name.to_string();
            CursorAnswer { height: Some(y), block, biome }
        });
        let origin = Latest::new(ctx.clone(), |(session, center): OriginQuestion| {
            let everything = HeightRange { min_y: -2048, max_y: 2047 };
            (center, height_at(&session, everything, center.0, center.1))
        });
        let mut gui = Self {
            jobs: Jobs::new(ctx.clone()),
            tiles: Tiles::new(ctx.clone()),
            view: MapView::default(),
            session: None,
            loaded_packs: settings.packs.clone(),
            presets: Preset::load_all(&library),
            library,
            players: Vec::new(),
            dimensions: Vec::new(),
            names: Arc::default(),
            settings,
            active: 0,
            auto_origin: true,
            undoer: Undoer::default(),
            last_export: None,
            tab: Tab::Area,
            packs: PacksPanel::default(),
            worlds: WorldPicker::default(),
            log: LogPanel::default(),
            notice: None,
            tools: Tools::default(),
            advice: Fetch::empty(),
            use_advice: false,
            has_base_pack: base::is_installed(&options),
            cursor,
            cursor_block: None,
            cursor_answer: CursorAnswer::default(),
            origin,
            origin_center: None,
            go_to: [0; 2],
            options: options.clone(),
        };
        gui.worlds.refresh(ctx, options.clone());
        match &options.world {
            Some(world) => gui.load("Opening the world", Some((world.clone(), None)), false, None),
            None => gui.update_builtin_files(),
        }
        gui
    }

    /// Installs new versions of the files that come with the program, except where the user has
    /// changed them.
    fn update_builtin_files(&mut self) {
        let options = self.options.clone();
        self.jobs.start("Checking the built-in files", false, move |progress| {
            let plan = builtin_files::check(&options, false, progress);
            let written = plan.and_then(|plan| plan.apply(&options, &[], progress));
            Outcome::FilesUpdated(match written {
                Ok(files) if options.show_updated_files => files,
                Ok(_) => Vec::new(),
                Err(e) => {
                    log::warn(format_args!("Could not update the built-in files: {e}"));
                    Vec::new()
                }
            })
        });
    }

    fn world(&self) -> Option<&crate::world::World> {
        self.session.as_ref()?.world.as_ref()
    }

    fn required_pack(&self) -> &'static str {
        self.world().map_or(BASE_PACK, |w| w.source.kind().required_pack())
    }

    fn range(&self) -> HeightRange {
        let bounds = self.settings.regions.get(self.active).map(|r| r.bounds).unwrap_or_default();
        HeightRange { min_y: bounds.min[1], max_y: bounds.max[1] }
    }

    fn load(
        &mut self,
        title: &str,
        world: Option<(PathBuf, Option<String>)>,
        reload: bool,
        settings: Option<ExportSettings>,
    ) {
        let packs = settings.as_ref().map_or(&self.settings.packs, |s| &s.packs).clone();
        self.loaded_packs.clone_from(&packs);
        let previous = self.session.clone();
        let request = Request { options: self.options.clone(), previous, packs, world, reload, settings };
        self.jobs.start(title, false, move |progress| Outcome::Loaded(Box::new(request.run(progress))));
    }

    /// Loads the current world again, for other packs or another dimension.
    fn load_again(&mut self, title: &str, dimension: Option<String>, reload: bool) {
        let world = self.world().map(|w| (w.folder.clone(), Some(dimension.unwrap_or_else(|| w.dimension.clone()))));
        self.load(title, world, reload, None);
    }

    fn loaded(&mut self, loaded: Loaded) {
        let place = |s: &Session| s.world.as_ref().map(|w| (w.folder.clone(), w.dimension.clone()));
        let before = self.session.as_deref().and_then(place);
        let after = place(&loaded.session);
        let same_place = before == after;
        let same_world = before.map(|p| p.0) == after.as_ref().map(|p| p.0.clone());

        self.library = loaded.library;
        self.presets = Preset::load_all(&self.library);
        self.players = loaded.players;
        self.dimensions = loaded.dimensions;
        self.session = Some(loaded.session);
        self.worlds.open = false;
        let packs = std::mem::take(&mut self.settings.packs);
        self.use_advice = !same_world && loaded.settings.is_none();
        if let Some(settings) = loaded.settings {
            self.settings = settings;
            self.active = 0;
            self.auto_origin = false;
        } else {
            if !same_world {
                self.settings.regions.clear();
                self.last_export = None;
                self.auto_origin = true;
            }
            self.settings.packs = packs;
        }
        if self.settings.regions.is_empty() {
            self.active = self.settings.add_region();
        }
        if let Some((folder, dimension)) = after {
            self.settings.world = folder.to_string_lossy().into_owned();
            self.settings.dimension = dimension;
        }
        self.origin_center = None;
        self.cursor_block = None;
        self.tiles.set_session(self.session.clone(), self.range(), same_place);
        if !same_place {
            self.undoer = Undoer::default();
            self.look_at_something();
            self.look_up_players();
        }
        self.advice = Fetch::empty();
        if let Some(world) = self.world().filter(|_| !self.options.skip_world_pack_check) {
            let active = self.settings.packs.clone();
            self.advice = advice::start(&self.jobs.context(), self.options.clone(), world, active);
        }
    }

    fn tool_done(&mut self, result: Result<Done, String>) {
        self.library = PackLibrary::scan(&self.options.packs);
        self.presets = Preset::load_all(&self.library);
        self.has_base_pack = base::is_installed(&self.options);
        match result {
            Ok(done) => {
                if let Some(pack) = done.activate.filter(|p| !tools::is_base_pack(p)) {
                    self.use_packs(vec![pack]);
                }
                self.notice =
                    Some(Notice { title: done.title, text: done.text, details: done.details, folder: None });
                if self.world().is_some() {
                    self.load_again("Loading the packs", None, true);
                }
            }
            Err(e) => self.notice = Some(Notice::problem("It did not work", e)),
        }
    }

    /// Activates packs above all others.
    fn use_packs(&mut self, packs: Vec<String>) {
        self.settings.packs.retain(|p| !packs.contains(p));
        self.settings.packs.splice(0..0, packs);
    }

    /// Starts at the export area, or else where the player is, or else in the middle.
    fn look_at_something(&mut self) {
        if let Some(region) = self.settings.regions.iter().find(|r| !r.is_empty()) {
            self.view.show_region(region);
            return;
        }
        let Some(world) = self.world() else { return };
        let player = self.players.iter().find(|p| same_dimension(&p.dimension, &world.dimension));
        let bounds = world.chunks.region_bounds();
        self.view.center = match (player, bounds) {
            (Some(player), _) => [player.position[0], player.position[2]],
            (None, Some((min, max))) => {
                [min.0 + max.0 + 1, min.1 + max.1 + 1].map(|v| f64::from(v) * 256.0)
            }
            (None, None) => [0.0; 2],
        };
        self.view.zoom = 1.0;
    }

    /// Worlds only store the ids of players.
    fn look_up_players(&mut self) {
        let unknown: Vec<String> =
            self.players.iter().filter(|p| p.name == p.uuid).map(|p| p.uuid.clone()).collect();
        if self.options.offline || unknown.is_empty() {
            return;
        }
        let (names, ctx) = (self.names.clone(), self.jobs.context());
        std::thread::spawn(move || {
            look_up_names(unknown, |uuid, name| {
                names.lock().push((uuid, name));
                ctx.request_repaint();
            });
        });
    }

    fn start_export(&mut self, output: PathBuf) {
        let Some(session) = self.session.clone() else { return };
        self.settings.make_names_unique();
        self.last_export = Some(output.clone());
        let settings = self.settings.clone();
        self.jobs.start("Exporting", true, move |progress| {
            Outcome::Exported(export::export(&session, &settings, &output, progress))
        });
    }

    fn exported(&mut self, result: Result<ExportReport, ExportError>) {
        match result {
            Ok(report) => {
                let missing = report.missing.iter().filter(|(_, names)| !names.is_empty());
                let details: Vec<_> = missing.map(|(kind, names)| ((*kind).to_owned(), names.clone())).collect();
                let text = if details.is_empty() {
                    format!("Saved as {}.", report.output.display())
                } else {
                    format!(
                        "Saved as {}.\n\nThe active packs do not have everything the world uses, so these are \
                         missing or look different. Install the packs or mods the world was played with to get them.",
                        report.output.display()
                    )
                };
                let folder = report.output.parent().map(Path::to_owned);
                self.notice = Some(Notice { title: "Export finished".into(), text, details, folder });
            }
            Err(ExportError::Cancelled) => {
                let text = "The export was cancelled. The files that were already written are not complete.";
                self.notice = Some(Notice::problem("Export cancelled", text));
            }
            Err(e) => self.notice = Some(Notice::problem("The export failed", e.to_string())),
        }
    }

    fn poll(&mut self) {
        match self.jobs.poll() {
            Some(Some(Outcome::Loaded(result))) => match *result {
                Ok(loaded) => self.loaded(loaded),
                Err(e) => self.notice = Some(Notice::problem("Could not open it", e)),
            },
            Some(Some(Outcome::Exported(result))) => self.exported(result),
            Some(Some(Outcome::ToolDone(result))) => self.tool_done(result),
            Some(Some(Outcome::FilesUpdated(files))) => {
                self.library = PackLibrary::scan(&self.options.packs);
                if !files.is_empty() {
                    let details = vec![("Updated files".to_owned(), files)];
                    let text = "New versions of files that come with MiEx were installed.".to_owned();
                    self.notice = Some(Notice { title: "Built-in files".into(), text, details, folder: None });
                }
            }
            Some(None) => {
                let text = "Something went wrong that should not happen. The log has the details.";
                self.notice = Some(Notice::problem("Internal error", text));
                self.log.open = true;
            }
            None => {}
        }
        if let Some(answer) = self.cursor.poll() {
            self.cursor_answer = answer;
        }
        if let Some((center, height)) = self.origin.poll() {
            if self.auto_origin && self.origin_center == Some(center) {
                let origin = [center.0, height.map_or(64, |y| y + 1), center.1];
                self.settings.regions.iter_mut().for_each(|r| r.offset = origin);
            }
        }
        for (uuid, name) in self.names.lock().drain(..) {
            if let Some(player) = self.players.iter_mut().find(|p| p.uuid == uuid) {
                player.name = name;
            }
        }
        self.log.update();
    }

    /// Reacts to settings that were changed with any control.
    fn follow_settings(&mut self, ui: &Ui) {
        // Not while a value is still being dragged.
        if ui.input(|i| i.pointer.any_down()) {
            return;
        }
        self.tiles.set_range(self.range());
        if self.jobs.is_idle() && self.session.is_some() && self.settings.packs != self.loaded_packs {
            self.load_again("Loading the packs", None, false);
        }
        let Some(session) = self.session.as_ref().filter(|s| s.world.is_some()) else { return };
        let first = self.settings.regions.first().filter(|r| !r.is_empty());
        let center = first.map(|r| if r.lod.enabled { (r.lod.center_x, r.lod.center_z) } else { r.center() });
        if !self.auto_origin {
            self.origin_center = None;
        } else if center.is_some() && center != self.origin_center {
            self.origin_center = center;
            self.origin.ask((session.clone(), center.unwrap_or_default()));
        }
        self.undoer.feed_state(ui.input(|i| i.time), &self.settings);
    }

    fn undo(&mut self, redo: bool) {
        let state = if redo { self.undoer.redo(&self.settings) } else { self.undoer.undo(&self.settings) };
        if let Some(state) = state.cloned() {
            self.settings = state;
            self.active = self.active.min(self.settings.regions.len().saturating_sub(1));
        }
    }

    fn can_export(&self) -> Result<(), &'static str> {
        if self.world().is_none() {
            Err("Open a world first.")
        } else if self.settings.regions.iter().all(|r| r.is_empty()) {
            Err("Drag on the map to select what to export.")
        } else if !self.jobs.is_idle() {
            Err("Wait until the current task is done.")
        } else {
            Ok(())
        }
    }

    fn act(&mut self, action: Action, frame: &eframe::Frame) {
        let dialog = || file_dialog(frame);
        match action {
            Action::OpenWorld(folder) => self.load("Opening the world", Some((folder, None)), false, None),
            Action::ChooseWorldFolder => {
                if let Some(folder) = dialog().set_title("Choose the folder of a world").pick_folder() {
                    self.load("Opening the world", Some((folder, None)), false, None);
                }
            }
            Action::ChooseExport { with_world } => {
                let dialog = dialog().add_filter("Exports", &["usd", "miex"]).set_title("Choose an export");
                if let Some(file) = dialog.pick_file() {
                    self.open_export(&file, with_world);
                }
            }
            Action::SetDimension(name) => self.load_again("Opening the dimension", Some(name), false),
            Action::Reload => self.load_again("Loading the packs", None, true),
            Action::OpenPacksFolder => self.open_folder(&self.options.packs.clone()),
            Action::SavePreset { name, pack } => {
                let Some(pack) = self.library.get(&pack) else { return };
                match Preset::save(&self.settings, &pack.folder, &name) {
                    Ok(()) => self.presets = Preset::load_all(&self.library),
                    Err(e) => self.notice = Some(Notice::problem("Could not save the preset", e.to_string())),
                }
            }
            Action::Export => {
                let name = self.world().map(|w| w.name().to_owned()).unwrap_or_default();
                let mut dialog = dialog().add_filter("USD", &["usd"]).set_title("Export").set_file_name(name + ".usd");
                if let Some(folder) = self.last_export.as_ref().and_then(|p| p.parent()) {
                    dialog = dialog.set_directory(folder);
                }
                if let Some(file) = dialog.save_file() {
                    self.start_export(file.with_extension("usd"));
                }
            }
            Action::OpenTool(tool) => self.with_tools(frame, |tools, around, ctx| tools.open(tool, ctx, around)),
            Action::UsePacks(packs) => {
                self.use_packs(packs);
                self.advice = Fetch::empty();
            }
            Action::InstallMissing => {
                if let Some(Install { sources, pack, .. }) = self.advice.take().and_then(|a| a.install) {
                    self.with_tools(frame, |tools, around, ctx| tools.install(ctx, around, sources, pack));
                }
            }
            Action::ExportAgain => {
                if let Some(output) = self.last_export.clone() {
                    self.start_export(output);
                }
            }
        }
    }

    fn with_tools<R>(
        &mut self,
        frame: &eframe::Frame,
        f: impl FnOnce(&mut Tools, &Surroundings, &egui::Context) -> R,
    ) -> R {
        let around = Surroundings {
            options: &self.options,
            library: &self.library,
            active_packs: &self.settings.packs,
            frame,
            busy: !self.jobs.is_idle(),
        };
        f(&mut self.tools, &around, &self.jobs.context())
    }

    fn open_export(&mut self, file: &Path, with_world: bool) {
        let mut settings = match export::read_settings(file) {
            Ok(settings) => settings,
            Err(e) => {
                let text = format!("{} has no export settings that can be read: {e}", file.display());
                self.notice = Some(Notice::problem("Could not read the export", text));
                return;
            }
        };
        if with_world {
            let world = (PathBuf::from(&settings.world), Some(settings.dimension.clone()));
            if !world.0.is_dir() {
                let text = format!(
                    "The world of this export is no longer at {}. Open the world yourself, then use \
                     \"Settings from an export\" in the menu.",
                    settings.world
                );
                self.notice = Some(Notice::problem("The world was not found", text));
                return;
            }
            self.load("Opening the world", Some(world), false, Some(settings));
        } else {
            (settings.world, settings.dimension) = (self.settings.world.clone(), self.settings.dimension.clone());
            self.settings = settings;
            self.active = 0;
            self.auto_origin = false;
            self.look_at_something();
        }
        self.last_export = Some(file.with_extension("usd"));
    }

    fn open_folder(&mut self, folder: &Path) {
        let program = if cfg!(windows) {
            "explorer"
        } else if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let folder = std::path::absolute(folder).unwrap_or_else(|_| folder.to_owned());
        if let Err(e) = std::process::Command::new(program).arg(&folder).spawn() {
            self.notice = Some(Notice::problem("Could not open the folder", format!("{}: {e}", folder.display())));
        }
    }

    fn top_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let idle = self.jobs.is_idle();
        ui.horizontal_centered(|ui| {
            let name = self.world().map_or("Open a world", |w| w.name()).to_owned();
            let button = egui::Button::new(theme::strong(name));
            if ui.add(button).on_hover_text("Open another world (Ctrl+O)").clicked() {
                self.worlds.open = !self.worlds.open && self.session.is_some();
            }
            if let Some(world) = self.world() {
                let mut current = world.dimension.clone();
                ui.add_enabled_ui(idle && self.dimensions.len() > 1, |ui| {
                    egui::ComboBox::from_id_salt("dimension").selected_text(dimension_label(&current)).show_ui(
                        ui,
                        |ui| {
                            for dimension in &self.dimensions {
                                let label = dimension_label(dimension);
                                if ui.selectable_value(&mut current, dimension.clone(), label).clicked() {
                                    actions.push(Action::SetDimension(current.clone()));
                                }
                            }
                        },
                    );
                });
                ui.menu_button("Go to", |ui| self.go_to(ui));
                ui.separator();
                for (tool, label, help) in Tool::ALL {
                    ui.selectable_value(&mut self.view.tool, tool, label).on_hover_text(help);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.menu_button("Menu", |ui| self.menu(ui, actions));
            });
        });
    }

    fn menu(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let idle = self.jobs.is_idle();
        ui.set_min_width(220.0);
        ui.add_enabled_ui(idle, |ui| {
            if ui.button("Open the world of an export…").clicked() {
                actions.push(Action::ChooseExport { with_world: true });
            }
            let help = "Use the settings of an earlier export with the world that is open.";
            if ui.button("Settings from an export…").on_hover_text(help).clicked() {
                actions.push(Action::ChooseExport { with_world: false });
            }
        });
        ui.separator();
        let undo = egui::Button::new("Undo").shortcut_text(ui.ctx().format_shortcut(&UNDO_KEYS));
        if ui.add_enabled(self.undoer.has_undo(&self.settings), undo).clicked() {
            self.undo(false);
        }
        let redo = egui::Button::new("Redo").shortcut_text(ui.ctx().format_shortcut(&REDO_KEYS));
        if ui.add_enabled(self.undoer.has_redo(&self.settings), redo).clicked() {
            self.undo(true);
        }
        ui.separator();
        for (tool, label, help) in tools::Tool::MENU {
            if ui.button(label).on_hover_text(help).clicked() {
                actions.push(Action::OpenTool(tool));
            }
        }
        ui.separator();
        ui.menu_button("Theme", |ui| {
            let mut theme = ui.ctx().options(|o| o.theme_preference);
            let themes = [
                (egui::ThemePreference::System, "Same as the system"),
                (egui::ThemePreference::Light, "Light"),
                (egui::ThemePreference::Dark, "Dark"),
            ];
            for (value, label) in themes {
                if ui.radio_value(&mut theme, value, label).clicked() {
                    ui.ctx().set_theme(value);
                }
            }
        });
    }

    fn go_to(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            for (label, value) in ["X", "Z"].iter().zip(&mut self.go_to) {
                ui.label(*label);
                ui.add_sized([80.0, 26.0], egui::DragValue::new(value));
            }
            if ui.button("Go").clicked() {
                self.view.center = self.go_to.map(|v| f64::from(v) + 0.5);
                ui.close();
            }
        });
        if let Some(region) = self.settings.regions.get(self.active).filter(|r| !r.is_empty()) {
            if ui.button("The selected region").clicked() {
                self.view.show_region(region);
            }
        }
        let Some(dimension) = self.world().map(|w| w.dimension.clone()) else { return };
        let players: Vec<&Player> = self.players.iter().filter(|p| same_dimension(&p.dimension, &dimension)).collect();
        if players.is_empty() {
            return;
        }
        ui.separator();
        ui.weak("Players in this dimension");
        egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
            for player in players {
                if ui.button(&player.name).clicked() {
                    self.view.center = [player.position[0], player.position[2]];
                    self.view.zoom = self.view.zoom.max(1.0);
                }
            }
        });
    }

    fn inspector(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let footer = egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 12));
        Panel::bottom("export").frame(footer).show(ui, |ui| {
            ui.horizontal(|ui| {
                let ready = self.can_export();
                let export = theme::primary_button(ui, ready.is_ok(), "Export…");
                let export = export.on_disabled_hover_text(ready.err().unwrap_or_default());
                if export.on_hover_text("Choose a file and export the regions to it (Ctrl+E)").clicked() {
                    actions.push(Action::Export);
                }
                if let Some(last) = &self.last_export {
                    let again = ui.add_enabled(ready.is_ok(), egui::Button::new("Export again"));
                    if again.on_hover_text(format!("Replaces {}", last.display())).clicked() {
                        actions.push(Action::ExportAgain);
                    }
                }
            });
        });
        let content = egui::Frame::new().inner_margin(egui::Margin { left: 14, right: 6, top: 10, bottom: 0 });
        egui::CentralPanel::default().frame(content).show(ui, |ui| {
            ui.horizontal(|ui| {
                for (tab, label) in [(Tab::Area, "Area"), (Tab::Packs, "Packs")] {
                    ui.selectable_value(&mut self.tab, tab, label);
                }
            });
            ui.add_space(6.0);
            egui::ScrollArea::vertical().id_salt(self.tab as u8).auto_shrink(false).show(ui, |ui| {
                match self.tab {
                    Tab::Area => area::show(ui, &mut self.settings, &mut self.active, &mut self.auto_origin),
                    Tab::Packs => {
                        let required = self.required_pack();
                        self.packs.show(ui, &self.library, &self.presets, &mut self.settings, required, actions);
                    }
                }
                ui.add_space(12.0);
            });
        });
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        ui.horizontal_centered(|ui| {
            match &self.jobs.running {
                Some(job) => {
                    let text = self.jobs.progress.text();
                    ui.label(if text.is_empty() { &job.title } else { &text });
                    match self.jobs.progress.fraction() {
                        Some(fraction) => {
                            ui.add(egui::ProgressBar::new(fraction).desired_width(220.0).desired_height(8.0));
                            ui.label(format!("{:.0} %", fraction * 100.0));
                        }
                        None => drop(ui.spinner()),
                    }
                    if job.can_cancel {
                        let cancelled = self.jobs.progress.is_cancelled();
                        if ui.add_enabled(!cancelled, egui::Button::new("Cancel").small()).clicked() {
                            self.jobs.progress.cancel();
                        }
                    }
                }
                None => self.cursor_text(ui),
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let button = egui::Button::selectable(self.log.open, self.log.summary());
                if ui.add(button).on_hover_text("Show the messages of the program").clicked() {
                    self.log.open = !self.log.open;
                }
                if self.world().is_some() {
                    ui.weak(format!("{:.0} %", self.view.zoom * 100.0));
                }
            });
        });
    }

    /// A line that says what is wrong with the packs and offers to fix it.
    fn advice_bar(&mut self, ui: &mut Ui, frame: egui::Frame, actions: &mut Vec<Action>) {
        self.advice.update();
        let missing_base = !self.has_base_pack;
        if let Some(advice) = self.advice.get().filter(|a| self.use_advice && !a.unused.is_empty()) {
            log::info(format_args!("Using the packs of this world: {}", advice.unused.join(", ")));
            let packs = advice.unused.clone();
            self.use_advice = false;
            self.use_packs(packs);
        }
        let has_advice = self.advice.get().is_some_and(|a| !a.unused.is_empty() || a.install.is_some());
        if !missing_base && !has_advice {
            return;
        }
        let idle = self.jobs.is_idle();
        let mut dismissed = false;
        let fill = ui.visuals().window_fill;
        Panel::top("advice").frame(frame.fill(fill)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let button = |ui: &mut Ui, text: String| ui.add_enabled(idle, egui::Button::new(text)).clicked();
                if missing_base {
                    ui.label("MiEx needs the textures and models of the game before it can open a world.");
                    if button(ui, "Choose a version…".into()) {
                        actions.push(Action::OpenTool(tools::Tool::BasePack));
                    }
                    return;
                }
                let Some(advice) = self.advice.get() else { return };
                if !advice.unused.is_empty() {
                    ui.label("Installed packs that fit this world are not active, so some blocks are missing.");
                    if button(ui, format!("Use {}", advice.unused.join(", "))) {
                        actions.push(Action::UsePacks(advice.unused.clone()));
                    }
                } else if let Some(install) = &advice.install {
                    let names: Vec<&str> = install.sources.iter().map(|s| s.name.as_str()).collect();
                    ui.label(&install.reason).on_hover_text(names.join("\n"));
                    if button(ui, "Install…".into()) {
                        actions.push(Action::InstallMissing);
                    }
                }
                dismissed = ui.button("Not now").clicked();
            });
        });
        if dismissed {
            self.advice = Fetch::empty();
        }
    }

    fn cursor_text(&self, ui: &mut Ui) {
        if let Some([x, z]) = self.view.hovered {
            let y = self.cursor_answer.height.map_or("–".into(), |y| y.to_string());
            let (rect, _) = ui.allocate_exact_size(egui::vec2(180.0, 18.0), egui::Sense::hover());
            let font = egui::TextStyle::Body.resolve(ui.style());
            let text = format!("X {x}   Y {y}   Z {z}");
            ui.painter().text(rect.left_center(), egui::Align2::LEFT_CENTER, text, font, ui.visuals().text_color());
            ui.weak(&self.cursor_answer.block);
            ui.weak(&self.cursor_answer.biome);
        } else if self.world().is_some() {
            ui.weak("Drag to select, right-drag to move the map, scroll to zoom");
        }
    }

    fn follow_cursor(&mut self) {
        let hovered = self.view.hovered;
        if hovered == self.cursor_block {
            return;
        }
        self.cursor_block = hovered;
        if let (Some(session), Some(block)) = (&self.session, hovered) {
            self.cursor.ask(CursorQuestion { session: session.clone(), range: self.range(), block });
        }
    }

    fn show_notice(&mut self, ctx: &egui::Context) {
        let Some(notice) = &self.notice else { return };
        let mut open = None;
        let response = egui::Modal::new(egui::Id::unique("notice")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading(&notice.title);
            ui.add_space(4.0);
            ui.add(egui::Label::new(&notice.text).wrap().selectable(true));
            egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                for (kind, names) in &notice.details {
                    ui.collapsing(format!("Missing {kind} ({})", names.len()), |ui| {
                        ui.add(egui::Label::new(names.join("\n")).selectable(true));
                    });
                }
            });
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let close = ui.button("Close").clicked() || ui.input(|i| i.key_pressed(Key::Enter));
                if let Some(folder) = &notice.folder {
                    if ui.button("Open folder").clicked() {
                        open = Some(folder.clone());
                    }
                }
                close
            })
            .inner
        });
        if response.inner || response.should_close() {
            self.notice = None;
        }
        if let Some(folder) = open {
            self.open_folder(&folder);
        }
    }

    fn shortcuts(&mut self, ui: &Ui, actions: &mut Vec<Action>) {
        if self.notice.is_some() || ui.ctx().text_edit_focused() {
            return;
        }
        let pressed = |keys: &KeyboardShortcut| ui.input_mut(|i| i.consume_shortcut(keys));
        if pressed(&UNDO_KEYS) {
            self.undo(false);
        }
        if pressed(&REDO_KEYS) {
            self.undo(true);
        }
        if pressed(&OPEN_KEYS) {
            self.worlds.open = true;
        }
        if pressed(&EXPORT_KEYS) && self.can_export().is_ok() {
            actions.push(Action::Export);
        }
        if self.worlds.open && self.world().is_some() && ui.input(|i| i.key_pressed(Key::Escape)) {
            self.worlds.open = false;
        }
    }
}

impl eframe::App for Gui {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        self.poll();
        let mut actions = Vec::new();
        self.shortcuts(ui, &mut actions);

        let base = egui::Frame::side_top_panel(ui.style());
        let bar = |x, y| base.inner_margin(egui::Margin::symmetric(x, y));
        let (top, bottom, side) = (bar(10, 6), bar(12, 3), bar(0, 0));
        Panel::top("top").exact_size(42.0).frame(top).show(ui, |ui| self.top_bar(ui, &mut actions));
        self.advice_bar(ui, bar(12, 6), &mut actions);
        Panel::bottom("status").exact_size(30.0).frame(bottom).show(ui, |ui| self.status_bar(ui));
        if self.log.open {
            let panel = Panel::bottom("log").resizable(true).default_size(200.0).min_size(90.0).frame(bar(12, 8));
            panel.show(ui, |ui| self.log.show(ui));
        }
        if self.world().is_none() || self.worlds.open {
            let current = self.world().map(|w| w.folder.clone());
            let enabled = self.jobs.is_idle();
            egui::CentralPanel::default().show(ui, |ui| self.worlds.show(ui, current.as_ref(), enabled, &mut actions));
        } else {
            let panel = Panel::right("inspector").resizable(true).default_size(372.0).size_range(340.0..=560.0);
            panel.frame(side).show(ui, |ui| self.inspector(ui, &mut actions));
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                let players: Vec<Player> = match self.world() {
                    Some(w) => self.players.iter().filter(|p| same_dimension(&p.dimension, &w.dimension)).cloned().collect(),
                    None => Vec::new(),
                };
                let overlay = Overlay { players: &players, enabled: true, loading: self.tiles.is_busy() };
                self.view.show(ui, &mut self.tiles, &mut self.settings, &mut self.active, &overlay);
            });
            self.follow_cursor();
            self.follow_settings(ui);
        }
        let ctx = ui.ctx().clone();
        if let Some(start) = self.with_tools(frame, |tools, around, _| tools.show(&ctx, around)) {
            self.jobs.start(&start.title, true, move |progress| Outcome::ToolDone((start.job)(progress)));
        }
        self.show_notice(&ctx);
        for action in actions {
            self.act(action, frame);
        }
    }
}
