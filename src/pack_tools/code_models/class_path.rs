//! Finds classes and other files in the installed mods, including mods inside of mods.

use super::classfile::ClassFile;
use crate::util::{json, log};
use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// How deep mods can be inside of each other.
const MAX_DEPTH: usize = 4;
/// Larger archives inside of mods hold native libraries.
const MAX_NESTED_SIZE: u64 = 64 << 20;
const MAX_FILE_SIZE: u64 = 16 << 20;

trait Source: Read + Seek {}
impl<T: Read + Seek> Source for T {}

type Archive = zip::ZipArchive<Box<dyn Source>>;

/// The files of one mod.
pub struct Jar {
    pub name: String,
    pub metadata: Metadata,
    archive: RefCell<Archive>,
    files: Vec<String>,
}

impl Jar {
    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.files.iter().map(String::as_str)
    }

    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        read_entry(&mut self.archive.borrow_mut(), name, MAX_FILE_SIZE)
    }
}

/// What a mod says about itself.
#[derive(Default)]
pub struct Metadata {
    /// The short name. Only known for Fabric.
    pub name: Option<String>,
    pub is_forge: bool,
    /// The classes or methods that start the mod, first for all sides, then only for the client.
    pub entry_points: [Vec<String>; 2],
}

impl Metadata {
    fn read(archive: &mut Archive, files: &[String]) -> Self {
        let has = |name: &str| files.iter().any(|f| f == name);
        if !has("fabric.mod.json") {
            let is_forge = has("META-INF/neoforge.mods.toml") || has("META-INF/mods.toml");
            return Self { is_forge, ..Self::default() };
        }
        let data = read_entry(archive, "fabric.mod.json", MAX_FILE_SIZE).unwrap_or_default();
        let json = json::parse_bytes(&data).unwrap_or_default();
        let entry_points = ["main", "client"].map(|kind| {
            let entries = json["entrypoints"][kind].as_array().map(Vec::as_slice).unwrap_or_default();
            entries.iter().filter_map(|e| e.as_str().or_else(|| e["value"].as_str())).map(str::to_owned).collect()
        });
        Self { name: json["id"].as_str().map(str::to_owned), is_forge: false, entry_points }
    }
}

fn read_entry(archive: &mut Archive, name: &str, limit: u64) -> Option<Vec<u8>> {
    let entry = archive.by_name(name).ok()?;
    if entry.size() > limit {
        return None;
    }
    let mut data = Vec::new();
    // The size in the archive can be wrong.
    entry.take(limit).read_to_end(&mut data).ok()?;
    Some(data)
}

#[derive(Default)]
pub struct ClassPath {
    pub jars: Vec<Rc<Jar>>,
    /// The number of the archive with each class. The last one counts.
    classes: FxHashMap<String, usize>,
}

impl ClassPath {
    /// From archives in memory.
    #[cfg(test)]
    pub fn from_archives(archives: impl IntoIterator<Item = Vec<u8>>) -> Self {
        let mut res = Self::default();
        archives.into_iter().for_each(|data| res.add("test.jar", Box::new(Cursor::new(data)), 0));
        res
    }

    pub fn open(files: &[PathBuf]) -> Self {
        let mut res = Self::default();
        for file in files {
            match File::open(file) {
                Ok(data) => res.add(&label(file), Box::new(BufReader::new(data)), 0),
                Err(e) => log::warn(format_args!("Could not open {}: {e}", file.display())),
            }
        }
        res
    }

    fn add(&mut self, name: &str, data: Box<dyn Source>, depth: usize) {
        let Ok(mut archive) = zip::ZipArchive::new(data) else { return };
        let files: Vec<String> = archive.file_names().map(str::to_owned).collect();
        let nested = files.iter().filter(|f| depth < MAX_DEPTH && f.ends_with(".jar"));
        for file in nested {
            if let Some(data) = read_entry(&mut archive, file, MAX_NESTED_SIZE) {
                self.add(file, Box::new(Cursor::new(data)), depth + 1);
            }
        }
        let index = self.jars.len();
        let classes = files.iter().filter_map(|f| f.strip_suffix(".class"));
        self.classes.extend(classes.map(|class| (class.to_owned(), index)));
        let metadata = Metadata::read(&mut archive, &files);
        self.jars.push(Rc::new(Jar { name: name.to_owned(), metadata, archive: RefCell::new(archive), files }));
    }

    pub fn class(&self, name: &str) -> Option<ClassFile> {
        let jar = &self.jars[*self.classes.get(name)?];
        let data = jar.read(&format!("{name}.class"))?;
        ClassFile::parse(&data)
            .inspect_err(|e| log::warn(format_args!("Could not read the class {name}: {}", e.0)))
            .ok()
    }

    /// The contents of a file in the last mod that has it.
    pub fn file(&self, name: &str) -> Option<Vec<u8>> {
        self.jars.iter().rev().find_map(|jar| jar.read(name))
    }

    /// The contents of the files with a name in all mods.
    pub fn files<'a>(&'a self, name: &'a str) -> impl Iterator<Item = Vec<u8>> + 'a {
        self.jars.iter().filter_map(move |jar| jar.read(name))
    }

    pub fn has_mod(&self, name: &str) -> bool {
        self.jars.iter().any(|jar| jar.metadata.name.as_deref() == Some(name))
    }

    /// Whether the mods are made for Forge or NeoForge instead of Fabric.
    pub fn is_forge(&self) -> bool {
        self.jars.iter().filter(|jar| jar.metadata.is_forge).count() * 2 > self.jars.len()
    }
}

fn label(file: &Path) -> String {
    file.file_name().unwrap_or_default().to_string_lossy().into_owned()
}
