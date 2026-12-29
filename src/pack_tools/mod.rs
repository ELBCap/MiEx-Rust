//! Creates and updates resource packs.

mod archive;
pub mod base;
pub mod builtin_files;
mod code_models;
pub mod examples;
mod infer;
mod patcher;

use crate::launcher::{jars_in, PackSource};
use crate::options::AppOptions;
use crate::util::json::{self, json, Value};
use crate::util::progress::Progress;
use crate::util::log;
use archive::Installer;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum ToolError {
    Cancelled,
    Failed(String),
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Cancelled"),
            Self::Failed(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ToolError {}

impl ToolError {
    /// Says what was being done when the error happened.
    fn new(what: impl std::fmt::Display, error: impl std::fmt::Display) -> Self {
        Self::Failed(format!("{what}: {error}"))
    }
}

fn check_cancelled(progress: &Progress) -> Result<(), ToolError> {
    if progress.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    Ok(())
}

/// Downloads into memory. Fails right away in offline mode.
fn download(options: &AppOptions, url: &str, limit: u64, progress: &Progress) -> Result<Vec<u8>, ToolError> {
    if options.offline {
        return Err(ToolError::Failed(format!("Cannot download {url} in offline mode")));
    }
    crate::util::http::get(url, limit, progress).map_err(|e| match e.kind() {
        std::io::ErrorKind::Interrupted => ToolError::Cancelled,
        _ => ToolError::new(format_args!("Could not download {url}"), e),
    })
}

fn download_json(options: &AppOptions, url: &str) -> Result<Value, ToolError> {
    let data = download(options, url, 64 << 20, &Progress::default())?;
    json::parse_bytes(&data).map_err(|e| ToolError::new(format_args!("Could not read {url}"), e))
}

/// Whether the name can be the folder of a pack.
pub fn is_valid_pack_name(name: &str) -> bool {
    archive::safe_path(name).is_some_and(|p| p == name && !p.contains('/')) && !name.starts_with('.')
}

/// Counts up when newer packs of the same mods have more in them. Since 1 they contain the
/// blocks that mods draw in code.
pub const FORMAT: i32 = 1;

/// The name for a new pack with the resources of a world.
pub fn unused_pack_name(options: &AppOptions, wanted: &str) -> String {
    let cleaned: String = wanted.chars().map(|c| if archive::is_allowed(c) && c != '/' { c } else { '_' }).collect();
    let cleaned = cleaned.trim_matches([' ', '.']);
    let base = if is_valid_pack_name(cleaned) { cleaned } else { "World" };
    let free = |name: &String| !options.packs.join(name).exists();
    let numbered = (2..).map(|i| format!("{base}_{i}"));
    std::iter::once(base.to_owned()).chain(numbered).find(free).unwrap_or_default()
}

/// All mods in a folder, to make a pack of.
pub fn mods_in_folder(folder: &Path) -> Result<PackSource, ToolError> {
    if !folder.is_dir() {
        return Err(ToolError::Failed(format!("The modpack folder {} does not exist", folder.display())));
    }
    let files = jars_in(folder);
    if files.is_empty() {
        return Err(ToolError::Failed(format!("There are no mods in {}", folder.display())));
    }
    Ok(PackSource { name: "Mods".to_owned(), launcher: None, files })
}

/// Which files of a mod or pack belong into a resource pack, and where.
fn pack_entry(name: &str, is_mod: bool) -> Option<&str> {
    if name.starts_with("__MACOSX") || name.contains(".DS_Store") {
        return None;
    }
    if !is_mod || name.starts_with("assets/") || name.starts_with("data/") {
        return Some(name);
    }
    // Some mods come with a pack that players can turn off. Most leave it on.
    name.strip_prefix("resourcepacks/default/").filter(|n| !n.is_empty())
}

/// Copies the resources of all sources into a pack. Later sources override earlier ones.
pub fn install_sources(
    options: &AppOptions,
    sources: &[PackSource],
    pack: &str,
    progress: &Progress,
) -> Result<(), ToolError> {
    if !is_valid_pack_name(pack) {
        return Err(ToolError::Failed(format!("\"{pack}\" is not a valid name for a resource pack")));
    }
    log::info(format_args!("Installing the resource pack {pack}"));
    let folder = options.packs.join(pack);
    progress.begin(format!("Installing {pack}"), 0);
    let mut installer = Installer::new(&folder);
    for file in sources.iter().flat_map(|s| &s.files) {
        check_cancelled(progress)?;
        let has_extension = |e: &str| file.extension().is_some_and(|x| x.eq_ignore_ascii_case(e));
        if file.is_dir() {
            installer.add_folder(file);
        } else if has_extension("jar") {
            installer.add_archive(file, |name| pack_entry(name, true));
        } else if has_extension("zip") {
            installer.add_archive(file, |name| pack_entry(name, false));
        } else {
            log::warn(format_args!("{} is not a resource pack or mod", file.display()));
        }
    }
    installer.run(progress)?;
    let is_mod = |file: &&PathBuf| file.extension().is_some_and(|x| x.eq_ignore_ascii_case("jar"));
    let mods: Vec<PathBuf> = sources.iter().flat_map(|s| &s.files).filter(is_mod).cloned().collect();
    code_models::rebuild(options, &folder, &mods, progress)?;
    infer::infer_config(options, &folder, true, progress)?;
    let hashes: Vec<String> = sources.iter().flat_map(PackSource::hashes).collect();
    write_json(&folder.join("packInfo.json"), &json!({ "sources": hashes, "format": FORMAT }))?;
    progress.finish();
    log::info(format_args!("The resource pack {pack} was installed successfully"));
    Ok(())
}

fn write_json(path: &Path, value: &Value) -> Result<(), ToolError> {
    json::write_pretty(path, value).map_err(|e| ToolError::new(format_args!("Could not write {}", path.display()), e))
}

/// Reads a file that the tools add to. Nothing is lost if it is damaged: the tool stops instead.
fn read_object(path: &Path) -> Result<json::Object, ToolError> {
    match json::read(path) {
        Ok(Value::Object(object)) => Ok(object),
        Ok(Value::Null) => Ok(json::Object::new()),
        Err(json::JsonError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(json::Object::new()),
        Ok(_) => Err(ToolError::Failed(format!("{} does not contain an object", path.display()))),
        Err(e) => Err(ToolError::new(format_args!("Could not read {}", path.display()), e)),
    }
}

/// A file that is removed again at the end.
struct TemporaryFile(PathBuf);

impl TemporaryFile {
    fn new(name: &str, data: &[u8]) -> Result<Self, ToolError> {
        let path = std::env::temp_dir().join(format!("miex_{}_{name}", std::process::id()));
        let file = Self(path);
        std::fs::write(&file.0, data).map_err(|e| ToolError::new("Could not save the download", e))?;
        Ok(file)
    }
}

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        // If this fails, the system cleans it up some day.
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_the_resources_of_mods() {
        assert_eq!(pack_entry("assets/a/b.json", true), Some("assets/a/b.json"));
        assert_eq!(pack_entry("resourcepacks/default/assets/a.png", true), Some("assets/a.png"));
        assert_eq!(pack_entry("com/mod/Main.class", true), None);
        assert_eq!(pack_entry("pack.mcmeta", false), Some("pack.mcmeta"));
        assert_eq!(pack_entry("__MACOSX/assets/a", false), None);
    }

    #[test]
    fn pack_names_are_single_folders() {
        assert!(is_valid_pack_name("My World (2)"));
        for name in ["", "..", "a/b", "a\\b", "C:", "nul", "a.", ".git"] {
            assert!(!is_valid_pack_name(name), "{name}");
        }
        let mut options = AppOptions::from_env();
        options.packs = std::env::temp_dir().join("miex_pack_names");
        std::fs::create_dir_all(options.packs.join("A_B")).unwrap();
        assert_eq!(unused_pack_name(&options, "A:B"), "A_B_2");
        assert_eq!(unused_pack_name(&options, "..."), "World");
        std::fs::remove_dir_all(&options.packs).unwrap();
    }
}
