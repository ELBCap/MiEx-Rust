//! Converts `.miex` files to USD.

mod animation;
mod banner;
mod chunk;
mod entities;
mod geometry;
mod instances;
mod materials;
mod mesh;
mod miex;
mod number;
mod settings;
pub mod writer;

use super::settings::ExportSettings;
use super::{json, materialx, ExportError};
use crate::materials::assets::AssetPaths;
use crate::materials::{make_safe_name, UsedMaterials};
use crate::options::AppOptions;
use crate::session::Session;
use crate::util::log;
use crate::util::progress::Progress;
use banner::Banners;
use chunk::ConvertedChunk;
use geometry::GeometryWriter;
use instances::{BaseMeshes, BASE_MESHES};
use miex::{BaseMesh, MainFile};
use parking_lot::Mutex;
use rayon::prelude::*;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek};
use std::path::{Path, PathBuf};
use std::process::Command;
use writer::{Asset, List, Target, UsdWriter};

const VARIANT_SET: &str = "MiEx_LOD";

/// Files without this information use this frame rate.
const DEFAULT_FRAME_RATE: f32 = 24.0;

/// What all parts of a conversion need.
pub struct Context<'a> {
    pub session: &'a Session,
    pub export_folder: PathBuf,
    pub chunks_folder: PathBuf,
    banners: Banners,
    progress: &'a Progress,
    written: Mutex<Vec<PathBuf>>,
}

impl Context<'_> {
    pub fn check_cancelled(&self) -> Result<(), ExportError> {
        if self.progress.is_cancelled() { Err(ExportError::Cancelled) } else { Ok(()) }
    }

    /// Creates a USD file. It is only converted to binary at the end.
    pub fn create(&self, path: &Path) -> io::Result<UsdWriter> {
        let path = if self.session.options.usdcat.is_some() { path.with_extension("usda") } else { path.to_owned() };
        let writer = UsdWriter::create(&path)?;
        self.written.lock().push(path);
        Ok(writer)
    }

    /// Writes the metadata of a file that others refer to.
    fn write_header(&self, w: &mut UsdWriter, default_prim: &str) {
        let frame_rate = self.session.config.animation_frame_rate;
        w.header(|w| {
            w.metadata("defaultPrim", default_prim);
            if frame_rate != DEFAULT_FRAME_RATE {
                w.metadata("timeCodesPerSecond", frame_rate);
            }
        });
    }

    fn chunk_path(&self, name: &str) -> String {
        format!("./{}/{name}", self.chunks_folder.file_name().unwrap_or_default().to_string_lossy())
    }
}

/// Where the parts of an export go that are not in the main file.
pub fn chunks_folder(output: &Path) -> PathBuf {
    with_suffix(output, "_chunks")
}

/// Replaces the extension.
fn with_suffix(output: &Path, suffix: &str) -> PathBuf {
    let mut name = output.file_stem().unwrap_or_default().to_owned();
    name.push(suffix);
    output.with_file_name(name)
}

/// Removes what an earlier export to the same file has left behind. Call this when an export
/// starts, because textures can be saved next to the exported file before it is converted.
pub fn clear_output(output: &Path) {
    let folder = chunks_folder(output);
    for name in ["textures", "resources"] {
        remove(std::fs::remove_dir_all(folder.join(name)), &folder.join(name));
    }
    remove_usd_files(&folder);
    for suffix in ["_materials.mtlx", "_materials_mtlx.usd", "_materials.json"] {
        remove_file(&with_suffix(output, suffix));
    }
}

fn remove(result: io::Result<()>, path: &Path) {
    if let Err(e) = result {
        if e.kind() != io::ErrorKind::NotFound {
            log::warn(format_args!("Could not delete {}: {e}", path.display()));
        }
    }
}

fn remove_file(path: &Path) {
    remove(std::fs::remove_file(path), path);
}

fn remove_usd_files(folder: &Path) {
    for entry in crate::util::files::files(folder) {
        if entry.path.extension().is_some_and(|e| e == "usd" || e == "usda") {
            remove_file(&entry.path);
        }
    }
}

/// Converts the export at `input` (the main `.miex` file) and everything it refers to. Leaves the
/// `.miex` files in place. Removes what it has written if it is cancelled.
pub fn convert(session: &Session, input: &Path, output: &Path, progress: &Progress) -> Result<(), ExportError> {
    let output = std::path::absolute(output)?;
    let context = Context {
        session,
        export_folder: output.parent().unwrap_or(&output).to_owned(),
        chunks_folder: chunks_folder(&output),
        banners: Banners::default(),
        progress,
        written: Mutex::default(),
    };
    progress.begin("Converting to USD", 0);
    session.materials.clear_cache();
    remove_usd_files(&context.chunks_folder);
    std::fs::create_dir_all(&context.chunks_folder)?;
    let result = convert_all(&context, input, &output).and_then(|()| convert_to_binary(&context));
    if result.is_err() {
        context.written.lock().iter().for_each(|f| remove_file(f));
        if session.options.portable {
            let resources = context.chunks_folder.join("resources");
            remove(std::fs::remove_dir_all(&resources), &resources);
        }
        // This fails if the folder contains anything else, which is not ours to delete.
        let _ = std::fs::remove_dir(&context.chunks_folder);
    }
    progress.finish();
    result
}

fn convert_all(context: &Context, input: &Path, output: &Path) -> Result<(), ExportError> {
    let mut main = MainFile::open(input)?;
    let mut w = context.create(output)?;
    let config = &context.session.config;
    w.header(|w| {
        w.metadata("defaultPrim", "world");
        w.metadata("metersPerUnit", config.usd_meters_per_unit);
        w.metadata("upAxis", "Y");
        w.metadata("timeCodesPerSecond", config.animation_frame_rate);
        w.metadata("startTimeCode", config.animation_start_frame as i32);
        w.metadata("endTimeCode", config.animation_end_frame as i32);
        settings::write(w, &main.settings);
    });
    let metadata = |w: &mut UsdWriter| {
        w.metadata("append variantSets", VARIANT_SET);
        w.metadata("kind", "assembly");
    };
    let mut result = Ok(());
    w.prim("def Xform", "world", metadata, |w| {
        result = write_world(context, &mut main, input.parent().unwrap_or(input), output, w);
    });
    w.finish()?;
    result
}

fn write_world(
    context: &Context,
    main: &mut MainFile,
    input_folder: &Path,
    output: &Path,
    w: &mut UsdWriter,
) -> Result<(), ExportError> {
    let mut used = UsedMaterials::new();
    if !main.entities.is_empty() {
        let materials = entities::convert(context, &input_folder.join(&main.entities), "entities.usd")?;
        write_payload(w, "entities", "group", &context.chunk_path("entities.usd"), |w| {
            write_material_targets(w, &materials);
        });
        used.extend(materials);
    }
    let base_meshes = write_base_meshes(context, main, w, &mut used)?;

    context.progress.begin("Converting to USD", main.chunks.len() as u64);
    let convert_chunk = |name: &String| {
        context.check_cancelled()?;
        let chunk = chunk::convert(context, &input_folder.join(name)).map_err(|e| match e {
            ExportError::Cancelled => e,
            e => ExportError::Other(format!("Could not convert {name}: {e}")),
        });
        context.progress.advance(1);
        chunk
    };
    let mut chunks = main.chunks.par_iter().map(convert_chunk).collect::<Result<Vec<_>, _>>()?;
    context.check_cancelled()?;
    chunks.sort_by(|a, b| a.name.cmp(&b.name));
    chunks.iter().for_each(|c| used.extend(c.materials.clone()));

    let files = write_materials(context, output, &used)?;
    let metadata = |w: &mut UsdWriter| {
        if !files.is_empty() {
            w.metadata("references", List(&files.iter().map(|f| Asset(f)).collect::<Vec<_>>()));
        }
    };
    w.prim("def Scope", "materials", metadata, |_| {});
    write_chunks(context, w, &chunks, &base_meshes);
    Ok(())
}

/// Writes the geometry of the blocks that are exported as instances.
fn write_base_meshes(
    context: &Context,
    main: &mut MainFile,
    w: &mut UsdWriter,
    used: &mut UsedMaterials,
) -> Result<BaseMeshes, ExportError> {
    let mut names = BaseMeshes::default();
    let count = main.base_mesh_count()?;
    if count == 0 {
        return Ok(names);
    }
    // Prototypes of point instancers have to be defined.
    let use_instancers = context.session.config.use_point_instancers_for_individual_blocks;
    let specifier = if use_instancers { "def Xform" } else { "class Xform" };
    let mut geometry = GeometryWriter { context, material_prefix: "/world/materials/", used: std::mem::take(used) };
    let mut result = Ok(());
    w.plain_prim("def Scope", BASE_MESHES, |w| {
        result = (0..count).try_for_each(|_| {
            context.check_cancelled()?;
            let BaseMesh { id: (block_id, pos), block, meshes } = main.base_mesh()?;
            let position = format!("{}_{}_{}_{}", pos.x, pos.y, pos.z, pos.layer);
            let name = format!("_class_{}{block_id}_{position}", make_safe_name(&block)).replace('-', "N");
            w.prim(specifier, &name, |w| w.metadata("kind", "component"), |w| {
                meshes.into_iter().for_each(|node| geometry.write_node(node, w, None));
            });
            names.insert((block_id, pos), name);
            Ok(())
        });
    });
    *used = geometry.used;
    result.map(|()| names)
}

/// Writes the files with the materials, and returns those that the main file has to refer to.
fn write_materials(context: &Context, output: &Path, used: &UsedMaterials) -> Result<Vec<String>, ExportError> {
    let data = &context.session.data;
    let assets = AssetPaths::new(data, &context.export_folder, &context.chunks_folder);
    let mut references = Vec::new();
    let mut refer_to = |path: &Path| {
        references.push(format!("./{}", path.file_name().unwrap_or_default().to_string_lossy()));
    };
    if materials::is_needed(data, used) {
        let path = with_suffix(output, "_materials.usd");
        let mut w = context.create(&path)?;
        context.write_header(&mut w, "materials");
        materials::write(&mut w, data, &assets, used);
        w.finish()?;
        refer_to(&path);
    }
    let path = with_suffix(output, "_materials.mtlx");
    if let Some((text, names)) = materialx::write(data, &assets, used) {
        context.written.lock().push(path.clone());
        std::fs::write(&path, text)?;
        let file = format!("./{}", path.file_name().unwrap_or_default().to_string_lossy());
        let path = with_suffix(output, "_materials_mtlx.usd");
        let mut w = context.create(&path)?;
        context.write_header(&mut w, "materials");
        w.plain_prim("def Scope", "materials", |w| {
            for name in names {
                let target = format!("/MaterialX/Materials/{name}");
                let metadata = |w: &mut UsdWriter| w.metadata("references", (Asset(&file), Target(&target)));
                w.prim("def Material", &name, metadata, |_| {});
            }
        });
        w.finish()?;
        refer_to(&path);
    }
    if let Some(value) = json::write(data, &assets, used) {
        let path = with_suffix(output, "_materials.json");
        context.written.lock().push(path.clone());
        crate::util::json::write_pretty(&path, &value)?;
    }
    Ok(references)
}

fn write_chunks(context: &Context, w: &mut UsdWriter, chunks: &[ConvertedChunk], base_meshes: &BaseMeshes) {
    let config = &context.session.config;
    let (foreground, background): (Vec<_>, Vec<_>) = chunks.iter().partition(|c| c.is_foreground);
    let groups = [("foreground", foreground), ("background", background)];
    let groups = || groups.iter().filter(|(_, chunks)| !chunks.is_empty());
    for (name, chunks) in groups() {
        w.prim("def Xform", name, |w| w.metadata("kind", "group"), |w| {
            for chunk in chunks {
                let path = context.chunk_path(&format!("{}.usd", chunk.name));
                write_payload(w, &chunk.name, "component", &path, |w| {
                    w.attribute("uniform bool", "isFG", chunk.is_foreground);
                    write_material_targets(w, &chunk.materials);
                    instances::write_individual_blocks(w, config, &chunk.individual_blocks, base_meshes);
                });
            }
        });
    }
    w.variant_set(VARIANT_SET, |w| {
        w.variant("proxy", |_| {});
        w.variant("render", |w| {
            for (name, chunks) in groups() {
                w.plain_prim("over", name, |w| {
                    for chunk in chunks {
                        let path = context.chunk_path(&format!("{}_render.usd", chunk.name));
                        w.prim("over", &chunk.name, |w| w.metadata("append payload", Asset(&path)), |_| {});
                    }
                });
            }
        });
    });
}

fn write_payload(w: &mut UsdWriter, name: &str, kind: &str, path: &str, content: impl FnOnce(&mut UsdWriter)) {
    let metadata = |w: &mut UsdWriter| {
        w.metadata("kind", kind);
        w.metadata("payload", Asset(path));
    };
    w.prim("def Xform", name, metadata, content);
}

/// The meshes of a file are bound to relationships, which the main file connects to the actual
/// materials. This keeps the materials in one place.
fn write_material_slots(w: &mut UsdWriter, materials: &UsedMaterials) {
    w.plain_prim("def Scope", "materials", |w| materials.keys().for_each(|name| w.declare("rel", name)));
}

fn write_material_targets(w: &mut UsdWriter, materials: &UsedMaterials) {
    w.plain_prim("over", "materials", |w| {
        materials.keys().for_each(|name| w.attribute("rel", name, Target(&format!("/world/materials/{name}"))));
    });
}

fn run_usdcat(usdcat: &Path, input: &Path, output: &Path, format: &str) -> io::Result<()> {
    let usdcat = std::path::absolute(usdcat)?;
    let mut command = Command::new(&usdcat);
    command.arg(input).arg("--out").arg(output).args(["--usdFormat", format]);
    let result = command.current_dir(usdcat.parent().unwrap_or(&usdcat)).output()?;
    if result.status.success() {
        return Ok(());
    }
    Err(io::Error::other(String::from_utf8_lossy(&result.stderr).trim().to_owned()))
}

/// Replaces the text files with binary ones if the tool for that is available.
fn convert_to_binary(context: &Context) -> Result<(), ExportError> {
    let Some(usdcat) = &context.session.options.usdcat else { return Ok(()) };
    let files = std::mem::take(&mut *context.written.lock());
    let converted = files.into_par_iter().map(|file| {
        if file.extension().is_none_or(|e| e != "usda") || context.progress.is_cancelled() {
            return file;
        }
        let output = file.with_extension("usd");
        match run_usdcat(usdcat, &file, &output, "usdc") {
            Ok(()) => {
                remove_file(&file);
                output
            }
            Err(e) => {
                log::error(format_args!("Could not convert {} to binary: {e}", file.display()));
                // The other files refer to this name, which is also allowed for text.
                match std::fs::rename(&file, &output) {
                    Ok(()) => output,
                    Err(_) => file,
                }
            }
        }
    });
    let converted = converted.collect();
    *context.written.lock() = converted;
    context.check_cancelled()
}

/// Reads the settings stored in a USD file.
pub fn read_settings(path: &Path) -> io::Result<ExportSettings> {
    let mut file = File::open(path)?;
    let mut start = Vec::new();
    file.by_ref().take(5).read_to_end(&mut start)?;
    if start == b"#usda" {
        file.rewind()?;
        return settings::read(BufReader::new(file));
    }
    let unsupported = || io::Error::new(io::ErrorKind::Unsupported, "usdcat is needed to read binary USD files");
    let usdcat = AppOptions::from_env().usdcat.ok_or_else(unsupported)?;
    let name = format!("miex_settings_{}_{:?}.usda", std::process::id(), std::thread::current().id());
    let text = std::env::temp_dir().join(name);
    let settings = run_usdcat(&usdcat, &std::path::absolute(path)?, &text, "usda")
        .and_then(|()| settings::read(BufReader::new(File::open(&text)?)));
    remove_file(&text);
    settings
}
