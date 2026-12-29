//! The program without an interface: the loaded packs and world, and everything that can be done
//! with them.

use crate::atlas::{self, AtlasOptions, AtlasSummary};
use crate::environment::Environment;
use crate::export::settings::ExportSettings;
use crate::export::{self, ExportError, ExportReport};
use crate::launcher::{self, Launcher};
use crate::options::AppOptions;
use crate::pack::library::PackLibrary;
use crate::pack::{PackData, BASE_PACK};
use crate::pack_tools::{self, base, builtin_files, examples, ToolError};
use crate::pbr::{self, PbrOptions};
use crate::session::Session;
use crate::util::json::Value;
use crate::util::log;
use crate::util::progress::Progress;
use crate::world::player::look_up_names;
use crate::world::{open_world, same_dimension, Player, World, WorldKind};
use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What to do with the packs and mods that a world was played with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorldPacks {
    Ignore,
    /// Activate them. Those that are not installed yet go into a new pack, which by default is
    /// named after the world.
    Load { new_pack: Option<String> },
}

/// All operations block until they are done.
pub struct App {
    pub options: Arc<AppOptions>,
    /// The variables in the env file. Changes take effect at the next start.
    pub environment: Environment,
    pub launchers: Vec<Launcher>,
    pub library: PackLibrary,
    pub session: Arc<Session>,
    /// The world, the dimension and the packs in here always match the session.
    pub settings: ExportSettings,
    /// Names of players by their id, as far as they are known.
    player_names: Arc<Mutex<FxHashMap<String, String>>>,
}

/// Installs what the program needs to work. Nothing in here is worth giving up for.
fn install_missing(options: &AppOptions, launchers: &[Launcher], progress: &Progress) {
    let update_files = || -> Result<(), ToolError> {
        builtin_files::check(options, false, progress)?.apply(options, &[], progress)?;
        base::complete_config(options, progress)
    };
    if let Err(e) = update_files() {
        log::error(format_args!("Could not update the built-in files: {e}"));
    }
    if base::is_installed(options) {
        return;
    }
    let result = match launcher::newest_version(launchers) {
        Some(version) => base::update(options, &version, progress),
        None => Err(ToolError::Failed("No installed version of Minecraft was found".to_owned())),
    };
    if let Err(e) = result {
        log::error(format_args!("Could not create the base resource pack: {e}"));
    }
}

impl App {
    /// Finds the launchers, installs missing files and loads the default packs.
    pub fn start(options: AppOptions, progress: &Progress) -> Self {
        let options = Arc::new(options);
        let env_file = Environment::default_file();
        let environment = Environment::load(&env_file).unwrap_or_else(|e| {
            log::warn(format_args!("Could not read {}: {e}", env_file.display()));
            Environment::default()
        });
        let launchers = launcher::find(&options);
        install_missing(&options, &launchers, progress);

        let library = PackLibrary::scan(&options.packs);
        let infos = library.resolve(&options.default_packs).or_else(|e| {
            log::error(e);
            library.resolve(&[])
        });
        let data = Arc::new(PackData::load(options.clone(), infos.unwrap_or_default(), progress));
        let mut settings = ExportSettings {
            chunk_size: data.config.chunk_size,
            optimise: data.config.run_optimiser,
            animate_blocks: true,
            packs: pack_ids(&data),
            ..Default::default()
        };
        settings.entities.start_frame = 0;
        settings.entities.end_frame = 1000;
        settings.add_region();
        Self {
            options,
            environment,
            launchers,
            library,
            session: Arc::new(Session::new(data, None)),
            settings,
            player_names: Arc::default(),
        }
    }

    /// Replaces the packs and the world, but loads the packs only if they are different ones.
    fn open(
        &mut self,
        packs: &[String],
        world: Option<World>,
        reload: bool,
        progress: &Progress,
    ) -> Result<(), ToolError> {
        let infos = self.library.resolve(packs).map_err(ToolError::Failed)?;
        let same = !reload && infos.iter().map(|p| &p.id).eq(&self.settings.packs);
        let data = if same {
            self.session.data.clone()
        } else {
            let data = Arc::new(PackData::load(self.options.clone(), infos, progress));
            self.settings.chunk_size = data.config.chunk_size;
            self.settings.optimise = data.config.run_optimiser;
            self.settings.packs = pack_ids(&data);
            data
        };
        self.settings.world = world.as_ref().map(|w| w.folder.to_string_lossy().into_owned()).unwrap_or_default();
        self.settings.dimension = world.as_ref().map(|w| w.dimension.clone()).unwrap_or_default();
        self.session = Arc::new(Session::new(data, world));
        Ok(())
    }

    /// The packs have the highest priority first. Those that they depend on are added.
    pub fn set_active_packs(&mut self, packs: &[String], progress: &Progress) -> Result<(), ToolError> {
        self.open(packs, self.session.world.clone(), false, progress)
    }

    /// Reads the packs and the world again.
    pub fn reload(&mut self, progress: &Progress) -> Result<(), ToolError> {
        self.library = PackLibrary::scan(&self.options.packs);
        let world = match &self.session.world {
            Some(world) => Some(open_dimension(&world.folder, Some(&world.dimension))?),
            None => None,
        };
        self.open(&self.settings.packs.clone(), world, true, progress)
    }

    /// The folder of a world, given by its path or by the name that the launchers list it under.
    pub fn find_world(&self, name: &str) -> PathBuf {
        let path = Path::new(name);
        if !path.exists() {
            let mut worlds = self.launchers.iter().flat_map(Launcher::worlds);
            if let Some(world) = worlds.find(|w| w.name == name) {
                return world.folder;
            }
        }
        // Makes all separators the usual ones of the system.
        path.components().collect()
    }

    pub fn close_world(&mut self) {
        self.settings.world.clear();
        self.settings.dimension.clear();
        self.session = Arc::new(Session::new(self.session.data.clone(), None));
    }

    /// Opens the overworld, or the first dimension if there is none. If that fails, no world is
    /// loaded afterwards, so that nobody continues with the wrong one.
    pub fn load_world(&mut self, folder: &Path, packs: &WorldPacks, progress: &Progress) -> Result<(), ToolError> {
        self.close_world();
        log::reset_seen();
        log::info(format_args!("Opening the world {}", folder.display()));
        progress.begin("Opening the world", 0);
        let world = open_dimension(folder, None)?;
        let kind = world.source.kind();
        let required = kind.required_pack();
        if self.library.get(required).is_none() {
            return Err(ToolError::Failed(format!(
                "This world requires the resource pack {required}, which is not installed"
            )));
        }
        let mut active = self.settings.packs.clone();
        if !active.iter().any(|p| p == required) {
            active.insert(0, required.to_owned());
        }
        if let (WorldPacks::Load { new_pack }, false) = (packs, self.options.skip_world_pack_check) {
            self.add_world_packs(&world, new_pack.as_deref(), &mut active, progress)?;
        }
        let version = world.source.data_version();
        let base_version = self.library.get(BASE_PACK).map_or(0, |p| p.world_version);
        if kind == WorldKind::Java && version > base_version {
            log::warn("The world is from a newer version of the game than the base resource pack. Update the pack.");
        }
        self.open(&active, Some(world), false, progress)?;
        self.settings.regions.clear();
        self.settings.add_region();
        self.look_up_players();
        progress.finish();
        Ok(())
    }

    /// Puts the packs with the resources of the world on top of the active ones.
    fn add_world_packs(
        &mut self,
        world: &World,
        new_pack: Option<&str>,
        active: &mut Vec<String>,
        progress: &Progress,
    ) -> Result<(), ToolError> {
        let sources = launcher::sources_of_world(&world.folder, world.source.kind(), &self.launchers);
        if sources.is_empty() {
            return Ok(());
        }
        progress.set_text("Checking the packs of the world");
        let hashes: Vec<String> = sources.iter().flat_map(|s| s.hashes()).collect();
        if self.library.for_sources(&hashes).is_none() {
            let name = match new_pack {
                Some(name) => name.to_owned(),
                None => pack_tools::unused_pack_name(&self.options, world.name()),
            };
            pack_tools::install_sources(&self.options, &sources, &name, progress)?;
            self.library = PackLibrary::scan(&self.options.packs);
        }
        for pack in self.library.for_sources(&hashes).unwrap_or_default() {
            if !active.contains(&pack.id) {
                active.insert(0, pack.id.clone());
            }
        }
        Ok(())
    }

    pub fn load_dimension(&mut self, name: &str) -> Result<(), ToolError> {
        let Some(world) = &self.session.world else { return Err(no_world()) };
        let found = world.source.dimensions().into_iter().find(|d| same_dimension(d, name));
        let name = found.ok_or_else(|| ToolError::Failed(format!("The world has no dimension {name}")))?;
        let world = World::open(&world.folder, world.source.clone(), &name)
            .map_err(|e| ToolError::Failed(format!("Could not open the dimension {name}: {e}")))?;
        self.settings.dimension.clone_from(&world.dimension);
        self.session = Arc::new(Session::new(self.session.data.clone(), Some(world)));
        Ok(())
    }

    fn look_up_players(&self) {
        let Some(world) = self.session.world.as_ref().filter(|_| !self.options.offline) else { return };
        let names = self.player_names.clone();
        let mut unknown: Vec<String> = world.source.players().into_iter().map(|p| p.uuid).collect();
        unknown.retain(|id| !names.lock().contains_key(id));
        if !unknown.is_empty() {
            std::thread::spawn(move || {
                look_up_names(unknown, |id, name| {
                    names.lock().insert(id, name);
                });
            });
        }
    }

    /// The players of the world. Their names may only be known some time after it is loaded.
    pub fn players(&self) -> Vec<Player> {
        let mut players = self.session.world.as_ref().map(|w| w.source.players()).unwrap_or_default();
        let names = self.player_names.lock();
        for player in &mut players {
            if let Some(name) = names.get(&player.uuid) {
                player.name.clone_from(name);
            }
        }
        players
    }

    /// Changes only the settings that are present. The world stays the same.
    pub fn apply_settings(&mut self, changes: &Value, progress: &Progress) -> Result<(), ToolError> {
        let mut settings = self.settings.clone();
        settings.apply_json(changes);
        settings.make_names_unique();
        if settings.regions.is_empty() {
            settings.add_region();
        }
        if settings.packs != self.settings.packs {
            self.set_active_packs(&settings.packs, progress)?;
        }
        let (world, dimension) = (self.settings.world.clone(), self.settings.dimension.clone());
        self.settings = ExportSettings { world, dimension, packs: self.settings.packs.clone(), ..settings };
        Ok(())
    }

    pub fn export(&self, output: &Path, progress: &Progress) -> Result<ExportReport, ExportError> {
        if self.session.world.is_none() {
            return Err(ExportError::NoWorld);
        }
        if let Some(region) = self.settings.regions.iter().find(|r| r.is_empty()) {
            return Err(ExportError::Other(format!("The area of {} has not been set yet", region.name)));
        }
        export::export(&self.session, &self.settings, output, progress)
    }

    /// Creates the base pack from the given version of the game, or from the newest one.
    pub fn update_base_pack(&mut self, version: Option<&str>, progress: &Progress) -> Result<(), ToolError> {
        let version = match version {
            Some(name) => self.launchers.iter().flat_map(Launcher::versions).find(|v| v.name == name),
            None => launcher::newest_version(&self.launchers),
        };
        let version = version.ok_or_else(no_version)?;
        base::update(&self.options, &version, progress)?;
        self.reload(progress)
    }

    pub fn update_hytale_base_pack(&mut self, version: Option<&str>, progress: &Progress) -> Result<(), ToolError> {
        let version = match version {
            Some(name) => self.launchers.iter().flat_map(Launcher::hytale_versions).find(|v| v.name == name),
            None => launcher::default_hytale_version(&self.launchers),
        };
        let version = version.ok_or_else(no_version)?;
        base::update_hytale(&self.options, &version, progress)?;
        self.reload(progress)
    }

    /// Makes a pack with the resources of all mods in a folder.
    pub fn install_mods(&mut self, folder: &Path, pack: &str, progress: &Progress) -> Result<(), ToolError> {
        let source = pack_tools::mods_in_folder(folder)?;
        pack_tools::install_sources(&self.options, &[source], pack, progress)?;
        self.reload(progress)
    }

    /// Installs new versions of the built-in files, except for those that the user has changed.
    /// Returns the names of the updated files.
    pub fn update_builtin_files(&mut self, progress: &Progress) -> Result<Vec<String>, ToolError> {
        let updated = builtin_files::check(&self.options, true, progress)?.apply(&self.options, &[], progress)?;
        self.reload(progress)?;
        Ok(updated)
    }

    pub fn download_examples(&mut self, names: &[String], progress: &Progress) -> Result<(), ToolError> {
        examples::install(&self.options, names, progress)?;
        self.library = PackLibrary::scan(&self.options.packs);
        Ok(())
    }

    /// Creates atlases from the textures of the given packs, which do not have to be active.
    pub fn create_atlases(
        &mut self,
        packs: &[String],
        options: &AtlasOptions,
        progress: &Progress,
    ) -> Result<AtlasSummary, ToolError> {
        let infos = self.library.resolve(packs).map_err(ToolError::Failed)?;
        let data = PackData::load(self.options.clone(), infos, progress);
        let summary = atlas::create(&data, options, progress).map_err(|e| match e.kind() {
            std::io::ErrorKind::Interrupted => ToolError::Cancelled,
            _ => ToolError::Failed(format!("Could not create the atlases: {e}")),
        })?;
        drop(data);
        self.reload(progress)?;
        Ok(summary)
    }

    /// Creates textures such as normal maps with the node graphs of the packs in the options.
    /// Returns how many there are.
    pub fn generate_pbr(&mut self, options: &PbrOptions, progress: &Progress) -> Result<usize, ToolError> {
        let count = pbr::generate(&self.session.data, options, progress).map_err(|e| match e.kind() {
            std::io::ErrorKind::Interrupted => ToolError::Cancelled,
            _ => ToolError::Failed(format!("Could not create the textures: {e}")),
        })?;
        self.reload(progress)?;
        Ok(count)
    }
}

fn pack_ids(data: &PackData) -> Vec<String> {
    data.packs.iter().map(|p| p.info().id.clone()).collect()
}

fn no_world() -> ToolError {
    ToolError::Failed("No world is loaded".to_owned())
}

fn no_version() -> ToolError {
    ToolError::Failed("This version of the game is not installed".to_owned())
}

/// Opens a world with the given dimension or a sensible default.
fn open_dimension(folder: &Path, dimension: Option<&str>) -> Result<World, ToolError> {
    let source = open_world(folder).map_err(|e| ToolError::Failed(format!("Could not open the world: {e}")))?;
    let dimensions = source.dimensions();
    let wanted = dimension.unwrap_or("overworld");
    let name = dimensions
        .iter()
        .find(|d| same_dimension(d, wanted))
        .or(dimensions.first())
        .ok_or_else(|| ToolError::Failed("The world has no saved chunks".to_owned()))?;
    World::open(folder, source, name)
        .map_err(|e| ToolError::Failed(format!("Could not open the dimension {name}: {e}")))
}
