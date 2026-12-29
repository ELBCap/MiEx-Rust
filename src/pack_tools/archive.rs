//! Copies files from archives and folders into a pack.

use super::{check_cancelled, ToolError};
use crate::util::json::{self, Object, Value};
use crate::util::progress::Progress;
use crate::util::{files, log};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Whether every system accepts the character in the name of a file.
pub fn is_allowed(c: char) -> bool {
    !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\')
}

/// The path of an entry with forward slashes. `None` if it could end up outside of the folder or
/// if Windows gives the name a special meaning.
pub fn safe_path(name: &str) -> Option<String> {
    let name = name.replace('\\', "/");
    let is_safe = |part: &str| {
        let device = part.split('.').next().unwrap_or(part).to_ascii_lowercase();
        let is_device = matches!(device.as_str(), "con" | "prn" | "aux" | "nul")
            || (device.len() == 4 && (device.starts_with("com") || device.starts_with("lpt")) && device.ends_with(|c: char| c.is_ascii_digit()));
        !part.is_empty() && !part.ends_with(['.', ' ']) && part.chars().all(is_allowed) && !is_device
    };
    name.split('/').all(is_safe).then_some(name)
}

#[derive(Clone, Copy)]
enum Origin {
    /// The numbers of the archive and the entry.
    Entry(usize, usize),
    /// The number of a file on disk.
    File(usize),
}

struct Target {
    path: String,
    /// All files with this path, from lowest to highest priority.
    origins: Vec<Origin>,
}

type Archive = zip::ZipArchive<BufReader<File>>;

fn open(path: &Path) -> io::Result<Archive> {
    Ok(zip::ZipArchive::new(BufReader::new(File::open(path)?))?)
}

/// Collects what to copy first. This way files that are overridden later are not even read, and
/// the rest can be copied in any order.
pub struct Installer {
    folder: PathBuf,
    archives: Vec<PathBuf>,
    files: Vec<PathBuf>,
    /// By lower case path, because not all systems see a difference.
    targets: FxHashMap<String, Target>,
}

impl Installer {
    pub fn new(folder: &Path) -> Self {
        Self { folder: folder.to_owned(), archives: Vec::new(), files: Vec::new(), targets: FxHashMap::default() }
    }

    pub fn is_empty(&self) -> bool {
        self.targets.is_empty()
    }

    fn add(&mut self, path: String, origin: Origin) {
        let target = self.targets.entry(path.to_lowercase());
        target.or_insert_with(|| Target { path, origins: Vec::new() }).origins.push(origin);
    }

    /// Adds the entries for which `select` returns a path. An archive that cannot be read is
    /// skipped.
    pub fn add_archive(&mut self, file: &Path, select: impl Fn(&str) -> Option<&str>) {
        let archive = match open(file) {
            Ok(archive) => archive,
            Err(e) => {
                log::warn(format_args!("Could not open {}: {e}", file.display()));
                return;
            }
        };
        let number = self.archives.len();
        self.archives.push(file.to_owned());
        for (i, name) in archive.file_names().enumerate() {
            if name.ends_with(['/', '\\']) {
                continue;
            }
            let Some(name) = select(name) else { continue };
            match safe_path(name) {
                Some(path) => self.add(path, Origin::Entry(number, i)),
                None => log::warn(format_args!("Skipped the file {name:?} in {}", file.display())),
            }
        }
    }

    pub fn add_folder(&mut self, folder: &Path) {
        // Links can form loops.
        self.add_subfolder(folder, "", 32);
    }

    fn add_subfolder(&mut self, folder: &Path, parent: &str, depth: usize) {
        for file in files::files(folder) {
            self.files.push(file.path);
            self.add(format!("{parent}{}", file.name), Origin::File(self.files.len() - 1));
        }
        if depth > 0 {
            for sub in files::folders(folder) {
                self.add_subfolder(&sub.path, &format!("{parent}{}/", sub.name), depth - 1);
            }
        }
    }

    /// Copies everything. Damaged entries are skipped, but if a file cannot be written, the pack
    /// would be incomplete.
    pub fn run(self, progress: &Progress) -> Result<(), ToolError> {
        progress.add_total(self.targets.len() as u64);
        let mut by_archive: BTreeMap<usize, Vec<(usize, &str)>> = BTreeMap::new();
        let mut files: Vec<(&Path, &str)> = Vec::new();
        let mut merged: Vec<&Target> = Vec::new();
        for target in self.targets.values() {
            let Some(last) = target.origins.last() else { continue };
            if Merge::of(&target.path).is_some_and(|_| target.origins.len() > 1 || self.folder.join(&target.path).is_file()) {
                merged.push(target);
                continue;
            }
            match *last {
                Origin::Entry(archive, entry) => by_archive.entry(archive).or_default().push((entry, &target.path)),
                Origin::File(file) => files.push((&self.files[file], &target.path)),
            }
        }
        let skipped = AtomicUsize::new(0);
        files.par_iter().try_for_each(|(source, path)| {
            check_cancelled(progress)?;
            match File::open(source) {
                Ok(input) => self.write(path, input, &skipped)?,
                Err(e) => skip(source.display(), e, &skipped),
            }
            progress.advance(1);
            Ok::<_, ToolError>(())
        })?;
        // Opening an archive means reading the list of its files, so a thread takes many at once.
        const ENTRIES: usize = 256;
        let parts: Vec<(usize, &[(usize, &str)])> = by_archive
            .iter_mut()
            .flat_map(|(archive, entries)| {
                entries.sort_unstable();
                entries.chunks(ENTRIES).map(|part| (*archive, part))
            })
            .collect();
        parts.par_iter().try_for_each(|(archive, entries)| {
            let source = &self.archives[*archive];
            let mut archive = open(source).map_err(|e| ToolError::new(format_args!("Could not read {}", source.display()), e))?;
            for (entry, path) in *entries {
                check_cancelled(progress)?;
                match archive.by_index(*entry) {
                    Ok(input) => self.write(path, input, &skipped)?,
                    Err(e) => skip(format_args!("{path} in {}", source.display()), e, &skipped),
                }
                progress.advance(1);
            }
            Ok::<_, ToolError>(())
        })?;
        for target in merged {
            check_cancelled(progress)?;
            self.merge(target, &skipped)?;
            progress.advance(1);
        }
        let skipped = skipped.into_inner();
        if skipped > 0 {
            log::warn(format_args!("{skipped} files could not be read and were skipped"));
        }
        Ok(())
    }

    fn write(&self, path: &str, mut input: impl Read, skipped: &AtomicUsize) -> Result<(), ToolError> {
        let file = self.folder.join(path);
        let failed = |e: io::Error| ToolError::new(format_args!("Could not write {}", file.display()), e);
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder).map_err(failed)?;
        }
        let mut output = File::create(&file).map_err(failed)?;
        let mut buffer = [0; 1 << 14];
        loop {
            let count = match input.read(&mut buffer) {
                Ok(0) => return Ok(()),
                Ok(count) => count,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    skip(path, e, skipped);
                    drop(output);
                    return std::fs::remove_file(&file).map_err(failed);
                }
            };
            io::Write::write_all(&mut output, &buffer[..count]).map_err(failed)?;
        }
    }

    fn read(&self, origin: Origin) -> io::Result<Vec<u8>> {
        match origin {
            Origin::File(file) => std::fs::read(&self.files[file]),
            Origin::Entry(archive, entry) => {
                let mut data = Vec::new();
                open(&self.archives[archive])?.by_index(entry)?.read_to_end(&mut data)?;
                Ok(data)
            }
        }
    }

    /// Adds the contents of all versions of a file to what the pack already has.
    fn merge(&self, target: &Target, skipped: &AtomicUsize) -> Result<(), ToolError> {
        let Some(merge) = Merge::of(&target.path) else { return Ok(()) };
        let file = self.folder.join(&target.path);
        let mut result = if file.is_file() { json::read(&file).unwrap_or_default() } else { Value::Null };
        for origin in &target.origins {
            let data = self.read(*origin).map_err(json::JsonError::Io).and_then(|d| json::parse_bytes(&d));
            match data {
                Ok(data) => merge.apply(&mut result, data),
                Err(e) => skip(&target.path, e, skipped),
            }
        }
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder).map_err(|e| ToolError::new(format_args!("Could not create {}", folder.display()), e))?;
        }
        super::write_json(&file, &result)
    }
}

fn skip(what: impl std::fmt::Display, error: impl std::fmt::Display, skipped: &AtomicUsize) {
    log::warn(format_args!("Could not read {what}: {error}"));
    skipped.fetch_add(1, Ordering::Relaxed);
}

/// Files of Bedrock Edition of which there can be only one, but to which every pack adds.
enum Merge {
    /// Entries of the object in the field.
    Field(&'static str),
    Entries,
    Items,
}

impl Merge {
    fn of(path: &str) -> Option<Self> {
        Some(match path {
            "textures/terrain_texture.json" | "textures/item_texture.json" => Self::Field("texture_data"),
            "biomes_client.json" => Self::Field("biomes"),
            "blocks.json" => Self::Entries,
            "textures/flipbook_textures.json" => Self::Items,
            _ => return None,
        })
    }

    fn apply(&self, target: &mut Value, source: Value) {
        if target.is_null() {
            *target = source;
            return;
        }
        match (self, target, source) {
            (Self::Items, Value::Array(target), Value::Array(source)) => target.extend(source),
            (Self::Entries, Value::Object(target), Value::Object(source)) => target.extend(source),
            (Self::Field(field), Value::Object(target), Value::Object(mut source)) => {
                if let Some(Value::Object(source)) = source.remove(*field) {
                    match target.entry(*field).or_insert_with(|| Value::Object(Object::new())) {
                        Value::Object(target) => target.extend(source),
                        other => *other = Value::Object(source),
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;
    use std::io::Write;

    #[test]
    fn rejects_paths_that_leave_the_folder() {
        assert_eq!(safe_path("assets/a\\b.json").as_deref(), Some("assets/a/b.json"));
        for path in ["../a", "a/../../b", "/etc/passwd", "C:/a", "C:a", "\\\\server\\a", "a/./b", "a/b ", "a:stream", "aux.txt", "a//b"] {
            assert_eq!(safe_path(path), None, "{path}");
        }
    }

    fn write_zip(path: &Path, entries: &[(&str, &str)]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, text) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn later_sources_override_and_merge() {
        let root = std::env::temp_dir().join("miex_archive_test");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("folder")).unwrap();
        write_zip(
            &root.join("a.zip"),
            &[("x.txt", "a"), ("only_a.txt", "a"), ("../evil.txt", "a"), ("blocks.json", r#"{"one": 1, "two": 1}"#)],
        );
        write_zip(&root.join("b.zip"), &[("X.txt", "b"), ("blocks.json", r#"{"two": 2}"#), ("no.class", "")]);
        std::fs::write(root.join("folder/deep.txt"), "f").unwrap();
        std::fs::write(root.join("broken.zip"), "not a zip").unwrap();

        let pack = root.join("out/pack");
        let mut installer = Installer::new(&pack);
        installer.add_archive(&root.join("a.zip"), |name| Some(name));
        installer.add_archive(&root.join("broken.zip"), |name| Some(name));
        installer.add_archive(&root.join("b.zip"), |name| Some(name).filter(|n| !n.ends_with(".class")));
        installer.add_folder(&root.join("folder"));
        installer.run(&Progress::default()).unwrap();

        let read = |name: &str| std::fs::read_to_string(pack.join(name)).unwrap();
        assert_eq!((read("x.txt"), read("only_a.txt"), read("deep.txt")), ("b".into(), "a".into(), "f".into()));
        assert_eq!(json::read(&pack.join("blocks.json")).unwrap(), json!({ "one": 1, "two": 2 }));
        assert_eq!(files::files(&pack).len(), 4);
        assert!(!root.join("out/evil.txt").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stops_when_cancelled() {
        let progress = Progress::default();
        progress.cancel();
        let mut installer = Installer::new(Path::new("unused"));
        installer.files.push("missing".into());
        installer.add("a".into(), Origin::File(0));
        assert!(matches!(installer.run(&progress), Err(ToolError::Cancelled)));
    }
}
