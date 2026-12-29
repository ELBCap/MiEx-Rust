//! Finds out whether the active packs fit the world.

use super::jobs::Fetch;
use crate::launcher::{self, PackSource};
use crate::options::AppOptions;
use crate::pack::library::PackLibrary;
use crate::pack_tools::FORMAT;
use crate::world::World;
use eframe::egui::Context;
use std::sync::Arc;

#[derive(Default)]
pub struct Advice {
    /// Installed packs that were made from the mods of the world, but are not active.
    pub unused: Vec<String>,
    pub install: Option<Install>,
}

/// Something that should be installed for the world.
pub struct Install {
    pub reason: String,
    pub sources: Vec<PackSource>,
    pub pack: String,
}

/// Looks for what the world was played with. Reads all of its mods, which can take some seconds
/// the first time.
pub fn start(ctx: &Context, options: Arc<AppOptions>, world: &World, active: Vec<String>) -> Fetch<Advice> {
    let (folder, kind) = (world.folder.clone(), world.source.kind());
    Fetch::start(ctx, move || {
        let sources = launcher::sources_of_world(&folder, kind, &launcher::find(&options));
        let library = PackLibrary::scan(&options.packs);
        let hashes: Vec<String> = sources.iter().flat_map(PackSource::hashes).collect();
        let (packs, _) = library.match_sources(&hashes);
        let unused = packs.iter().map(|p| p.id.clone()).filter(|id| !active.contains(id)).collect();
        let install = if let Some(pack) = packs.iter().find(|p| p.format < FORMAT) {
            let is_inside = |source: &PackSource| source.hashes().iter().any(|h| pack.sources.contains(h));
            let reason = format!("An older version of MiEx made the pack {}, so it lacks some blocks of the mods.", pack.id);
            Some(Install { reason, sources: sources.into_iter().filter(is_inside).collect(), pack: pack.id.clone() })
        } else {
            let is_missing = |source: &PackSource| library.for_sources(&source.hashes()).is_none();
            let sources: Vec<PackSource> = sources.into_iter().filter(is_missing).collect();
            let reason = "This world was played with mods or packs that are not installed here.".to_owned();
            let name = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let pack = crate::pack_tools::unused_pack_name(&options, &name);
            (!sources.is_empty()).then_some(Install { reason, sources, pack })
        };
        Advice { unused, install }
    })
}
