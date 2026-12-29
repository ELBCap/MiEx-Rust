//! Opens worlds and packs. Runs on the job thread.

use crate::export::settings::ExportSettings;
use crate::options::AppOptions;
use crate::pack::library::PackLibrary;
use crate::pack::{PackData, BASE_PACK};
use crate::session::Session;
use crate::util::log;
use crate::util::progress::Progress;
use crate::world::{open_world, Player, World, WorldSource};
use std::path::PathBuf;
use std::sync::Arc;

pub struct Request {
    pub options: Arc<AppOptions>,
    pub previous: Option<Arc<Session>>,
    pub packs: Vec<String>,
    /// The folder and the dimension, if a specific one is wanted.
    pub world: Option<(PathBuf, Option<String>)>,
    /// Read the packs and the world again even if they are the same as before.
    pub reload: bool,
    /// Settings to use once the world is open.
    pub settings: Option<ExportSettings>,
}

pub struct Loaded {
    pub session: Arc<Session>,
    pub library: PackLibrary,
    pub players: Vec<Player>,
    pub dimensions: Vec<String>,
    pub settings: Option<ExportSettings>,
}

/// Whether two names mean the same dimension. Names come with and without a namespace, and with
/// either separator.
pub fn same_dimension(a: &str, b: &str) -> bool {
    let short = |name: &str| name.trim_start_matches("minecraft").trim_start_matches([':', '/']).replace(':', "/");
    short(a).eq_ignore_ascii_case(&short(b))
}

pub fn dimension_label(name: &str) -> String {
    let name = name.trim_start_matches("minecraft/").trim_start_matches("minecraft:");
    match name {
        "overworld" => "Overworld".into(),
        "the_nether" => "The Nether".into(),
        "the_end" => "The End".into(),
        other => other.to_owned(),
    }
}

impl Request {
    fn open_world(&self) -> Result<Option<World>, String> {
        let Some((folder, dimension)) = &self.world else { return Ok(None) };
        let opened = self.previous.as_ref().and_then(|s| s.world.as_ref()).filter(|w| w.folder == *folder && !self.reload);
        let source: Arc<dyn WorldSource> = match opened {
            Some(world) => world.source.clone(),
            None => open_world(folder).map_err(|e| format!("Could not open the world: {e}"))?,
        };
        let dimensions = source.dimensions();
        let wanted = dimension.as_deref().unwrap_or("overworld");
        let found = dimensions.iter().find(|d| same_dimension(d, wanted));
        if found.is_none() && dimension.is_some() {
            log::warn(format_args!("The world has no dimension {wanted}"));
        }
        let Some(name) = found.or(dimensions.first()) else {
            return Err("The world has no saved chunks yet. Open it in the game once.".into());
        };
        World::open(folder, source, name).map(Some).map_err(|e| format!("Could not open the dimension {name}: {e}"))
    }

    pub fn run(mut self, progress: &Progress) -> Result<Loaded, String> {
        progress.begin("Opening the world", 0);
        let world = self.open_world()?;
        let library = PackLibrary::scan(&self.options.packs);
        let required = world.as_ref().map_or(BASE_PACK, |w| w.source.kind().required_pack());
        let mut ids: Vec<String> = self.packs.iter().filter(|p| *p != required).cloned().collect();
        ids.push(required.to_owned());
        if library.get(required).is_none() {
            return Err(format!(
                "The pack \"{required}\" is not installed in {}. Create it from an installed version of the game \
                 with Menu > Update the base pack.",
                self.options.packs.display()
            ));
        }
        // Exports can name packs that are gone. The rest is still useful.
        let installed = |id: String| {
            let pack = library.get(&id);
            if pack.is_none() {
                log::warn(format_args!("The pack {id} is not installed"));
            }
            pack.map(|p| p.id.clone())
        };
        ids = ids.into_iter().filter_map(installed).collect();
        if let Some(settings) = &mut self.settings {
            settings.packs = ids.clone();
        }
        let packs = library.resolve(&ids)?;

        let loaded = self.previous.as_ref().map(|s| &s.data).filter(|data| {
            !self.reload && data.packs.iter().map(|p| &p.info().id).eq(packs.iter().map(|p| &p.id))
        });
        let data = match loaded {
            Some(data) => data.clone(),
            None => Arc::new(PackData::load(self.options, packs, progress)),
        };
        let players = world.as_ref().map(|w| w.source.players()).unwrap_or_default();
        let dimensions = world.as_ref().map(|w| w.source.dimensions()).unwrap_or_default();
        let session = Arc::new(Session::new(data, world));
        Ok(Loaded { session, library, players, dimensions, settings: self.settings })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimensions_match_with_any_namespace() {
        assert!(same_dimension("minecraft/overworld", "overworld"));
        assert!(same_dimension("minecraft:the_nether", "the_nether"));
        assert!(same_dimension("mod:moon", "mod/moon"));
        assert!(!same_dimension("mod:overworld", "overworld"));
    }
}
