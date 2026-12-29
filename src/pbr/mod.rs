//! Generates textures such as roughness and normal maps from the textures of packs, with the node
//! graphs in the `pbr` folders of the packs.

mod blur;
mod graph;
mod lut;
mod nodes;
mod raster;
mod textures;

use crate::pack::library::PackLibrary;
use crate::pack::{open_pack, PackData, ResourcePack, TextureGroup};
use crate::util::log;
use crate::util::progress::Progress;
use parking_lot::Mutex;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use textures::{Environment, Layout, SaveTo, Texture, Textures};

#[derive(Clone, Debug, PartialEq)]
pub struct PbrOptions {
    /// The packs with the textures and the node graphs, from highest to lowest priority. All
    /// active packs if this is empty.
    pub packs: Vec<String>,
    /// The name of the pack to save to, which is created if needed. Without one, the new textures
    /// are saved next to the original ones.
    pub pack: Option<String>,
    /// Textures whose name ends with one of these are not processed.
    pub utility_suffixes: Vec<String>,
}

impl Default for PbrOptions {
    fn default() -> Self {
        const SUFFIXES: [&str; 9] =
            ["_emission", "_emissionMask", "_bump", "_normal", "_specular", "_roughness", "_metalness", "_n", "_s"];
        Self { packs: Vec::new(), pack: None, utility_suffixes: SUFFIXES.map(str::to_owned).to_vec() }
    }
}

/// Runs the generator and returns how many textures it wrote. The packs have to be loaded again
/// afterwards. Fails with [`io::ErrorKind::Interrupted`] when it is cancelled, but keeps the
/// textures that are finished.
pub fn generate(data: &PackData, options: &PbrOptions, progress: &Progress) -> io::Result<usize> {
    progress.begin("Finding textures", 0);
    let packs = find_packs(options, data)?;
    let save_to = options.pack.as_deref().map(|name| save_target(name, data, &packs)).transpose()?;
    let graphs = graph::load(&packs);
    let textures = find_textures(options, &packs, save_to.is_some());
    let environment = Environment { data, packs: &packs, save_to, luts: Mutex::new(FxHashMap::default()) };

    progress.begin("Processing textures", textures.len() as u64);
    let process = |texture| {
        let mut images = Textures::new(&environment, texture);
        // The first graph has the highest priority.
        let graph = graphs.iter().find(|graph| graph.is_selected(&texture.name));
        if let Some(graph) = graph.filter(|_| !progress.is_cancelled()) {
            if let Err(e) = graph.run(&mut images) {
                log::error(format_args!("The node graph {} failed for {}: {e}", graph.id, texture.name));
            }
        }
        progress.advance(1);
        images.into_files()
    };
    let written: Vec<PathBuf> = textures.par_iter().with_max_len(1).flat_map_iter(process).collect();
    written.iter().for_each(|path| data.file_changed(path));
    progress.finish();
    if progress.is_cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(written.len())
}

fn find_packs(options: &PbrOptions, data: &PackData) -> io::Result<Vec<Arc<dyn ResourcePack>>> {
    if options.packs.is_empty() {
        return Ok(data.packs.clone());
    }
    let library = PackLibrary::scan(&data.options.packs);
    let packs = options.packs.iter().map(|id| {
        if let Some(pack) = data.packs.iter().find(|pack| pack.info().id == *id) {
            return Ok(pack.clone());
        }
        let missing = || io::Error::new(io::ErrorKind::NotFound, format!("The resource pack {id} is not installed"));
        library.get(id).map(|info| open_pack(info.clone())).ok_or_else(missing)
    });
    packs.collect()
}

fn save_target(name: &str, data: &PackData, packs: &[Arc<dyn ResourcePack>]) -> io::Result<SaveTo> {
    let mut parts = Path::new(name).components();
    if !matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None)) {
        let message = format!("\"{name}\" is not a valid name for a resource pack");
        return Err(io::Error::new(io::ErrorKind::InvalidInput, message));
    }
    let folder = data.options.packs.join(name);
    std::fs::create_dir_all(&folder)?;
    let count = |layout| packs.iter().filter(|pack| Layout::of(&pack.info().folder) == layout).count();
    let hytale = count(Layout::Hytale);
    let is_hytale = hytale > 0 && hytale >= count(Layout::Java) && hytale >= count(Layout::Bedrock);
    Ok(SaveTo { folder, layout: if is_hytale { Layout::Hytale } else { Layout::Java } })
}

/// All textures to process. If everything is saved to the same pack, a texture hides those with the
/// same name in lower packs.
fn find_textures(options: &PbrOptions, packs: &[Arc<dyn ResourcePack>], unique: bool) -> Vec<Texture> {
    let suffixes: Vec<String> = options.utility_suffixes.iter().map(|s| s.to_lowercase()).collect();
    let mut seen = FxHashSet::default();
    let mut textures = Vec::new();
    for (index, pack) in packs.iter().enumerate() {
        for (name, path) in pack.textures(&[TextureGroup::Blocks, TextureGroup::Entity, TextureGroup::Items]) {
            let lower = name.to_lowercase();
            let is_utility = suffixes.iter().any(|suffix| lower.ends_with(suffix));
            if !is_utility && (!unique || seen.insert(name.clone())) {
                textures.push(Texture { name, path, pack: index });
            }
        }
    }
    textures
}
