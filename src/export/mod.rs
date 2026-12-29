//! Turns the world into geometry and writes it.
//!
//! An export first writes `.miex` files, one per export chunk, and then converts them. This keeps
//! only a few chunks in memory at a time.

mod ambient_occlusion;
mod area;
mod base_meshes;
mod biome_blend;
pub mod blended_biome;
mod caves;
pub(crate) mod chunk;
mod faces;
pub mod generated;
mod instances;
pub mod json;
mod lighting;
pub mod materialx;
mod mesh;
mod occlusion;
mod optimise;
pub mod preview;
pub mod settings;
pub mod text;
pub mod usd;

use crate::session::Session;
use crate::util::binary::{BinaryRead, BinaryWrite};
use crate::util::log;
use crate::util::progress::Progress;
use area::Scope;
use chunk::ExportChunk;
use indexmap::IndexSet;
use instances::InstanceId;
use parking_lot::Mutex;
use settings::{ExportSettings, Region};
use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug)]
pub enum ExportError {
    Cancelled,
    NoWorld,
    Io(io::Error),
    Other(String),
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("The export was cancelled"),
            Self::NoWorld => f.write_str("No world is loaded"),
            Self::Io(e) => write!(f, "{e}"),
            Self::Other(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ExportError {}

impl From<io::Error> for ExportError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// What came out of an export.
#[derive(Clone, Debug, Default)]
pub struct ExportReport {
    pub output: PathBuf,
    /// Names that no pack provides, by kind: "blockstates", "biomes", "entity handlers", "models".
    pub missing: Vec<(&'static str, Vec<String>)>,
}

/// Exports the regions of the settings from the session's world. The session must have been
/// created with the packs and the dimension in the settings. The extension of `output` selects
/// the format: `usd`, or `miex` for only the intermediate files.
pub fn export(
    session: &Session,
    settings: &ExportSettings,
    output: &Path,
    progress: &Progress,
) -> Result<ExportReport, ExportError> {
    if session.world.is_none() {
        return Err(ExportError::NoWorld);
    }
    if settings.regions.is_empty() {
        return Err(ExportError::Other("There is no region to export".into()));
    }
    let extension = output.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !["usd", "miex"].contains(&&*extension) {
        return Err(ExportError::Other(format!("Cannot export to files of the type \"{extension}\"")));
    }
    let output = std::path::absolute(output)?;
    let mut settings = settings.clone();
    settings.make_names_unique();
    settings.regions.iter_mut().for_each(|r| r.chunk_size = r.chunk_size.max(1));
    log::info(format_args!("Exporting to {}", output.display()));

    let chunks_folder = usd::chunks_folder(&output);
    usd::clear_output(&output);
    std::fs::create_dir_all(&chunks_folder)?;
    session.generated.set_export_folder(&session.options, Some(chunks_folder.clone()));
    session.materials.clear_cache();
    *session.export_regions.write() = settings.regions.clone();

    let main = output.with_extension("miex");
    let export = Export { session, settings: &settings, progress, main, written: Mutex::default() };
    let mut result = export.write();
    let is_converted = extension == "usd";
    if is_converted && result.is_ok() {
        result = usd::convert(session, &export.main, &output, progress);
    }
    if is_converted || result.is_err() {
        export.written.into_inner().iter().for_each(|file| remove_file(file));
    }
    // Only works if the folder is empty, so textures that were saved there stay.
    let _ = std::fs::remove_dir(&chunks_folder);
    progress.finish();
    result?;
    log::info(format_args!("Exported {}", output.display()));
    Ok(ExportReport { missing: missing_assets(session, &settings), output })
}

fn remove_file(path: &Path) {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            log::warn(format_args!("Could not delete {}: {e}", path.display()));
        }
        _ => {}
    }
}

/// Lists what no pack provides. The log has it already.
fn missing_assets(session: &Session, settings: &ExportSettings) -> Vec<(&'static str, Vec<String>)> {
    let missing = &session.missing;
    let mut res = Vec::new();
    for (kind, names) in [
        ("blockstates", &missing.block_states),
        ("biomes", &missing.biomes),
        ("entity handlers", &missing.entities),
        ("models", &missing.models),
    ] {
        // Entities that nobody wants to export need no handler.
        let is_needed = |name: &&String| kind != "entity handlers" || settings.entities.export.contains(name);
        let names: Vec<String> = names.lock().iter().filter(is_needed).cloned().collect();
        if !names.is_empty() {
            res.push((kind, names));
        }
    }
    res
}

/// Writes the intermediate files.
struct Export<'a> {
    session: &'a Session,
    settings: &'a ExportSettings,
    progress: &'a Progress,
    /// The file that refers to all others.
    main: PathBuf,
    written: Mutex<Vec<PathBuf>>,
}

/// The first and the last chunk of the world in an export chunk.
fn chunk_range(region: &Region, (i, j): (i32, i32)) -> ((i32, i32), (i32, i32)) {
    let (x, z) = region.first_chunk();
    let first = (x + i * region.chunk_size, z + j * region.chunk_size);
    let last = |first: i32, axis: usize| (first + region.chunk_size - 1).min(region.bounds.max[axis] >> 4);
    (first, (last(first.0, 0), last(first.1, 2)))
}

impl<'a> Export<'a> {
    fn check_cancelled(&self) -> Result<(), ExportError> {
        if self.progress.is_cancelled() { Err(ExportError::Cancelled) } else { Ok(()) }
    }

    fn create(&self, path: &Path) -> io::Result<BufWriter<File>> {
        let file = File::create(path)?;
        self.written.lock().push(path.to_owned());
        Ok(BufWriter::with_capacity(1 << 18, file))
    }

    fn write(&self) -> Result<(), ExportError> {
        let mut out = self.create(&self.main)?;
        out.put_i32(MIEX_VERSION)?;
        // Replaced at the end, when the position of the base meshes is known.
        out.put_i64(0)?;
        self.settings.write(&mut out)?;

        let stem = self.main.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let entities = format!("{stem}_entities.miex");
        out.put_str(&entities)?;
        let mut entities = self.create(&self.main.with_file_name(entities))?;
        crate::entity::export::write_entities(self.session, self.settings, &mut entities, self.progress)?;
        entities.flush()?;
        self.check_cancelled()?;

        let mut chunks = Vec::new();
        for (region_index, region) in self.settings.regions.iter().enumerate() {
            for (i, j) in region.enabled_chunks() {
                let short_name = format!("chunk_{}_{}", i + 1, j + 1);
                let name = format!("{}_{short_name}", region.safe_name());
                let (first, last) = chunk_range(region, (i, j));
                let file = format!("{stem}_{name}.miex");
                let chunk = ExportChunk {
                    scope: Scope { session: self.session, settings: self.settings, region_index },
                    foreground: region.foreground_chunks.is_empty() || region.foreground_chunks.contains(&short_name),
                    name,
                    first,
                    last,
                    folder: self.main.parent().unwrap_or(&self.main),
                    progress: self.progress,
                };
                chunks.push((file, chunk));
            }
        }
        out.put_len(chunks.len())?;
        chunks.iter().try_for_each(|(file, _)| out.put_str(file))?;
        let instances = self.write_chunks(&chunks)?;

        let position = out.stream_position()?;
        base_meshes::write(self.session, &self.settings.regions[0], &instances, &mut out)?;
        out.seek(SeekFrom::Start(4))?;
        out.put_i64(position as i64)?;
        out.flush()?;
        self.check_cancelled()
    }

    /// Returns the blocks that are referenced in any chunk.
    fn write_chunks(&self, chunks: &[(String, ExportChunk<'a>)]) -> Result<IndexSet<InstanceId>, ExportError> {
        self.progress.begin("Exporting", chunks.iter().map(|(_, chunk)| chunk.steps()).sum());
        // Large chunks keep many threads busy on their own. More of them only use more memory.
        let threads = rayon::current_num_threads();
        let largest = self.settings.regions.iter().map(|r| r.chunk_size as usize).max().unwrap_or(1);
        let count = (8 * threads / largest.saturating_mul(largest)).clamp(2, threads.max(2)).min(chunks.len());
        let next = AtomicUsize::new(0);
        let results: Vec<Mutex<Result<Vec<InstanceId>, ExportError>>> =
            chunks.iter().map(|_| Mutex::new(Ok(Vec::new()))).collect();
        std::thread::scope(|scope| {
            for _ in 0..count {
                scope.spawn(|| {
                    let tasks = std::iter::from_fn(|| {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        Some((chunks.get(index)?, results.get(index)?))
                    });
                    tasks.for_each(|((file, chunk), result)| *result.lock() = self.write_chunk(file, chunk));
                });
            }
        });
        let mut instances = IndexSet::new();
        for result in results {
            instances.extend(result.into_inner()?);
        }
        Ok(instances)
    }

    fn write_chunk(&self, file: &str, chunk: &ExportChunk) -> Result<Vec<InstanceId>, ExportError> {
        self.check_cancelled()?;
        let mut out = self.create(&self.main.with_file_name(file))?;
        let instances = chunk.export(&mut out)?;
        out.flush()?;
        Ok(instances)
    }
}

/// Reads the settings that an export was made with, from a `.usd` or `.miex` file.
pub fn read_settings(path: &Path) -> io::Result<ExportSettings> {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("usd")) {
        return usd::read_settings(path);
    }
    let mut input = io::BufReader::new(File::open(path)?);
    if input.get_i32()? != MIEX_VERSION {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "unknown version of the file"));
    }
    input.get_i64()?;
    ExportSettings::read(&mut input)
}

pub const MIEX_VERSION: i32 = 3;
