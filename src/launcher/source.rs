//! Files that resource packs can be made from: mods, resource packs and data packs.

use super::Launcher;
use crate::util::java::string_hash;
use crate::util::json::{self, JsonExt, ObjectExt, Value};
use crate::util::{files, log};
use crate::world::WorldKind;
use parking_lot::Mutex;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Files that belong together, such as all mods of an instance.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackSource {
    pub name: String,
    /// The name of the launcher, or `None` for files inside a world.
    pub launcher: Option<String>,
    pub files: Vec<PathBuf>,
}

impl PackSource {
    /// What identifies the files in `packInfo.json`. Reads all of them the first time.
    pub fn hashes(&self) -> Vec<String> {
        self.files.par_iter().map(|f| hash(f)).collect()
    }
}

type Stamp = (Option<SystemTime>, u64);

/// Hashes of files that were read before, with the time and size they had.
static KNOWN: Mutex<Option<FxHashMap<PathBuf, (Stamp, i64)>>> = Mutex::new(None);

/// The hash of a file or folder. Empty if it does not exist.
pub fn hash(path: &Path) -> String {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => format!("{:x}", folder_hash(path)),
        Ok(_) => format!("{:x}", file_hash(path)),
        Err(_) => String::new(),
    }
}

/// Files that cannot be read count as 0, so that the rest of a folder can still be compared.
fn file_hash(path: &Path) -> i64 {
    let stamp = std::fs::metadata(path).map(|m| (m.modified().ok(), m.len())).unwrap_or_default();
    if let Some((_, hash)) = KNOWN.lock().as_ref().and_then(|k| k.get(path)).filter(|(s, _)| *s == stamp) {
        return *hash;
    }
    let hash = File::open(path).and_then(hash_stream).unwrap_or_else(|e| {
        log::warn_once(format_args!("Could not read {}: {e}", path.display()));
        0
    });
    KNOWN.lock().get_or_insert_with(FxHashMap::default).insert(path.to_owned(), (stamp, hash));
    hash
}

fn hash_stream(mut input: impl Read) -> io::Result<i64> {
    let mut buffer = vec![0; 1 << 18];
    let mut hash = 0;
    loop {
        match input.read(&mut buffer)? {
            0 => return Ok(hash),
            count => hash = hash_bytes(hash, &buffer[..count]),
        }
    }
}

/// `hash * 31 + byte` for every byte, with signed bytes. Eight bytes at a time, because otherwise
/// each byte has to wait for the multiplication of the one before.
fn hash_bytes(mut hash: i64, bytes: &[u8]) -> i64 {
    const POWERS: [i64; 9] = {
        let mut powers = [1; 9];
        let mut i = 1;
        while i < 9 {
            powers[i] = powers[i - 1] * 31;
            i += 1;
        }
        powers
    };
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        let sum: i64 = (0..8).map(|i| i64::from(chunk[i] as i8) * POWERS[7 - i]).sum();
        hash = hash.wrapping_mul(POWERS[8]).wrapping_add(sum);
    }
    chunks.remainder().iter().fold(hash, |h, b| h.wrapping_mul(31).wrapping_add(i64::from(*b as i8)))
}

fn folder_hash(folder: &Path) -> i64 {
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    let mut children = files::files(folder);
    let first_folder = children.len();
    children.extend(files::folders(folder));
    // The order in which Windows lists files. The hash depends on it.
    let mut order: Vec<usize> = (0..children.len()).collect();
    order.sort_by_cached_key(|i| children[*i].name.to_uppercase());
    order.iter().fold(i64::from(string_hash(&name)), |hash, i| {
        let path = &children[*i].path;
        let child = if *i < first_folder { file_hash(path) } else { folder_hash(path) };
        hash.wrapping_mul(31).wrapping_add(child)
    })
}

fn is_archive(name: &str, extension: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, e)| e.eq_ignore_ascii_case(extension))
}

/// Folders with a file called `marker`, and zip files.
pub(super) fn packs_in(folder: &Path, marker: &str) -> Vec<files::FolderEntry> {
    let mut res = files::folders(folder);
    res.retain(|f| f.path.join(marker).is_file());
    res.extend(files::files(folder).into_iter().filter(|f| is_archive(&f.name, "zip")));
    res
}

/// All mods in a folder, at any depth. Later ones override the files of earlier ones, and authors
/// name addons so that they come after the mod in a list, whatever the case of the letters.
pub fn jars_in(folder: &Path) -> Vec<PathBuf> {
    let mut jars: Vec<PathBuf> = files::walk(folder, &["jar"]).into_iter().map(|(_, path)| path).collect();
    jars.sort_by_cached_key(|path| path.to_string_lossy().to_lowercase());
    jars
}

/// Mods of Hytale are packs as well. Each has its own name, which worlds use to refer to it.
pub(super) fn hytale_mods(folder: &Path) -> Vec<PackSource> {
    let named = |entry: files::FolderEntry| {
        let manifest = read_hytale_manifest(&entry.path)?;
        let name = manifest.get_text("Name").unwrap_or(entry.name);
        let name = match manifest.get_text("Group").filter(|g| !g.is_empty()) {
            Some(group) => format!("{group}:{name}"),
            None => name,
        };
        Some(PackSource { name, launcher: None, files: vec![entry.path] })
    };
    packs_in(folder, "manifest.json").into_iter().filter_map(named).collect()
}

fn read_hytale_manifest(path: &Path) -> Option<Value> {
    if path.is_dir() {
        return json::read_optional(&path.join("manifest.json"));
    }
    let read = || -> Result<Value, Box<dyn std::error::Error>> {
        let mut archive = zip::ZipArchive::new(File::open(path)?)?;
        let mut data = Vec::new();
        archive.by_name("manifest.json")?.take(16 << 20).read_to_end(&mut data)?;
        Ok(json::parse_bytes(&data)?)
    };
    match read() {
        Ok(manifest) => Some(manifest),
        Err(e) => {
            log::warn_once(format_args!("{} is not a mod: {e}", path.display()));
            None
        }
    }
}

/// The packs and mods that a world was made with, as far as they can be found.
pub fn sources_of_world(folder: &Path, kind: WorldKind, launchers: &[Launcher]) -> Vec<PackSource> {
    let mut res = Vec::new();
    let mut add = |name: &str, files: Vec<PathBuf>| {
        if !files.is_empty() {
            res.push(PackSource { name: name.to_owned(), launcher: None, files });
        }
    };
    let paths = |entries: Vec<files::FolderEntry>| entries.into_iter().map(|e| e.path).collect();
    match kind {
        WorldKind::Java => {
            add("World's resources.zip", Some(folder.join("resources.zip")).filter(|f| f.is_file()).into_iter().collect());
            add("World's resourcepacks", paths(packs_in(&folder.join("resourcepacks"), "pack.mcmeta")));
            // Only the biomes of data packs matter.
            let mut data_packs = files::folders(&folder.join("datapacks"));
            data_packs.retain(|f| f.path.join("data/minecraft/worldgen/biome").is_dir());
            data_packs.extend(files::files(&folder.join("datapacks")).into_iter().filter(|f| is_archive(&f.name, "zip")));
            add("World's datapacks", paths(data_packs));
        }
        WorldKind::Bedrock => {
            for (name, packs) in [("World's Resource Packs", "resource_packs"), ("World's Behavior Packs", "behavior_packs")] {
                let mut packs = files::folders(&folder.join(packs));
                packs.retain(|f| f.path.join("manifest.json").is_file());
                add(name, paths(packs));
            }
        }
        WorldKind::Hytale => {
            for entry in packs_in(&folder.join("mods"), "manifest.json") {
                add(&entry.name, vec![entry.path]);
            }
        }
    }
    if let Some(launcher) = launchers.iter().find(|l| l.owns(folder)) {
        res.extend(launcher.sources_of_world(folder));
    }
    res
}

/// The names of the mods that are turned on in a Hytale world.
pub(super) fn enabled_hytale_mods(world: &Path) -> Vec<String> {
    let config = json::read_optional(&world.join("config.json")).unwrap_or_default();
    let mods = config.get_object("Mods").into_iter().flatten();
    mods.filter(|(_, m)| m.field("Enabled").and_then(JsonExt::boolean) == Some(true)).map(|(name, _)| name.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_in_blocks() {
        let bytes: Vec<u8> = (0..1003u32).map(|i| (i * 37 % 251) as u8).collect();
        let simple = |b: &[u8]| b.iter().fold(0i64, |h, b| h.wrapping_mul(31).wrapping_add(i64::from(*b as i8)));
        for len in [0, 1, 7, 8, 9, 1003] {
            assert_eq!(hash_stream(&bytes[..len]).unwrap(), simple(&bytes[..len]));
        }
    }

    #[test]
    fn hashes_folders_in_order() {
        let folder = std::env::temp_dir().join("miex_hash_test");
        std::fs::create_dir_all(folder.join("b")).unwrap();
        std::fs::write(folder.join("a.txt"), "a").unwrap();
        std::fs::write(folder.join("C.txt"), "c").unwrap();
        let hash_of = |name: &str, children: &[i64]| {
            children.iter().fold(i64::from(string_hash(name)), |h, c| h.wrapping_mul(31).wrapping_add(*c))
        };
        assert_eq!(folder_hash(&folder), hash_of("miex_hash_test", &[97, hash_of("b", &[]), 99]));
        assert_eq!(hash(&folder.join("missing")), "");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn addons_come_after_their_mod() {
        let folder = std::env::temp_dir().join("miex_jars_test");
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["wathe-1.4.jar", "WatheExtended-4.0.jar", "zebra.txt", "Alpha.jar"] {
            std::fs::write(folder.join(name), "").unwrap();
        }
        assert_eq!(jars_in(&folder), ["Alpha.jar", "wathe-1.4.jar", "WatheExtended-4.0.jar"].map(|n| folder.join(n)));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
