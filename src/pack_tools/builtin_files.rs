//! Keeps the files that come with the program up to date in the packs folder, without losing
//! changes that the user made to them.

use super::{archive::safe_path, check_cancelled, download, download_json, read_object, write_json, ToolError};
use crate::options::AppOptions;
use crate::util::json::{json, JsonExt, Object, ObjectExt, Value};
use crate::util::log;
use crate::util::progress::Progress;
use include_dir::{include_dir, Dir};
use rayon::prelude::*;
use rustc_hash::FxHashSet;
use std::borrow::Cow;
use std::path::Path;

static EMBEDDED: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/assets/default_data");
/// A hash in the manifest that users can write to keep their file forever.
const KEEP: &str = "NO_OVERWRITE";

enum Contents {
    Embedded(&'static [u8]),
    Url(String),
}

struct BuiltInFile {
    /// The path in the packs folder.
    name: String,
    contents: Contents,
    /// What Git calls the file, see [`git_hash`].
    hash: String,
}

/// What has to be done to get the newest files.
#[derive(Default)]
pub struct Plan {
    install: Vec<BuiltInFile>,
    changed_by_user: Vec<BuiltInFile>,
}

impl Plan {
    /// Files with a new version that the user has changed. Someone has to decide about them.
    pub fn changed_by_user(&self) -> impl Iterator<Item = &str> {
        self.changed_by_user.iter().map(|f| f.name.as_str())
    }
}

/// Compares the installed files with the newest ones. With `force`, files that were changed or
/// that the user wants to keep are offered as well.
pub fn check(options: &AppOptions, force: bool, progress: &Progress) -> Result<Plan, ToolError> {
    progress.begin("Checking the built-in files", 0);
    let files = if options.offline { None } else { from_repositories(options) };
    let files = files.unwrap_or_else(embedded_files);
    let manifest = read_object(&options.packs.join("manifest.json"))?;
    let mut plan = Plan::default();
    for file in files {
        let stored = manifest.get(&file.name).and_then(|m| m.get_text("hash")).unwrap_or_default();
        let installed = std::fs::read(options.packs.join(&file.name)).ok();
        match action(&stored, installed.as_deref(), &file.hash, force) {
            Action::None => {}
            Action::Install => plan.install.push(file),
            Action::Ask => plan.changed_by_user.push(file),
        }
    }
    progress.finish();
    Ok(plan)
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    None,
    Install,
    Ask,
}

/// `stored` is the hash of the version that was installed last, or empty.
fn action(stored: &str, installed: Option<&[u8]>, newest: &str, force: bool) -> Action {
    let Some(installed) = installed else {
        return if stored.eq_ignore_ascii_case(KEEP) && !force { Action::None } else { Action::Install };
    };
    if !force && (stored == newest || stored.eq_ignore_ascii_case(KEEP)) {
        return Action::None;
    }
    let is = |hash: &str| git_hash(installed) == hash || raw_hash(installed) == hash;
    if is(newest) {
        // Only the manifest needs to change.
        if stored == newest { Action::None } else { Action::Install }
    } else if stored.is_empty() || is(stored) {
        Action::Install
    } else {
        Action::Ask
    }
}

impl Plan {
    /// Installs the files, including those the user has changed if their names are in
    /// `overwrite`. Returns the names of all files that were written.
    pub fn apply(
        self,
        options: &AppOptions,
        overwrite: &[String],
        progress: &Progress,
    ) -> Result<Vec<String>, ToolError> {
        let manifest_file = options.packs.join("manifest.json");
        let mut manifest = read_object(&manifest_file)?;
        let (chosen, kept): (Vec<_>, Vec<_>) =
            self.changed_by_user.into_iter().partition(|f| overwrite.contains(&f.name));
        let mut install = self.install;
        install.extend(chosen);
        if install.is_empty() && kept.is_empty() {
            return Ok(Vec::new());
        }
        // Remembered as well, so that the same question does not come up at every start.
        for file in kept {
            log::info(format_args!("Kept the changed file {}", file.name));
            set_hash(&mut manifest, &file);
        }
        progress.begin("Installing the built-in files", install.len() as u64);
        let results: Vec<Result<(), ToolError>> = install
            .par_iter()
            .map(|file| {
                check_cancelled(progress)?;
                let contents = match &file.contents {
                    Contents::Embedded(data) => Cow::Borrowed(*data),
                    Contents::Url(url) => Cow::Owned(download(options, url, 64 << 20, &Progress::default())?),
                };
                write_file(&options.packs.join(&file.name), &contents)?;
                progress.advance(1);
                Ok(())
            })
            .collect();
        let mut updated = Vec::new();
        let mut first_error = None;
        for (file, result) in install.into_iter().zip(results) {
            match result {
                Ok(()) => {
                    set_hash(&mut manifest, &file);
                    log::info(format_args!("Installed {}", file.name));
                    updated.push(file.name);
                }
                Err(e) => first_error = first_error.or(Some(e)),
            }
        }
        // Files that were written have to be in the manifest, even if others failed.
        std::fs::create_dir_all(&options.packs).map_err(|e| ToolError::new("Could not create the packs folder", e))?;
        write_json(&manifest_file, &Value::Object(manifest))?;
        progress.finish();
        first_error.map_or(Ok(updated), Err)
    }
}

fn set_hash(manifest: &mut Object, file: &BuiltInFile) {
    match manifest.get_mut(&file.name) {
        Some(Value::Object(entry)) => {
            entry.insert("hash".into(), Value::from(file.hash.as_str()));
        }
        _ => {
            manifest.insert(file.name.clone(), json!({ "hash": file.hash }));
        }
    }
}

fn write_file(path: &Path, data: &[u8]) -> Result<(), ToolError> {
    let write = || {
        std::fs::create_dir_all(path.parent().unwrap_or(path))?;
        std::fs::write(path, data)
    };
    write().map_err(|e| ToolError::new(format_args!("Could not write {}", path.display()), e))
}

fn embedded_files() -> Vec<BuiltInFile> {
    fn collect(dir: &'static Dir<'static>, out: &mut Vec<BuiltInFile>) {
        out.extend(dir.files().map(|f| BuiltInFile {
            name: f.path().to_string_lossy().replace('\\', "/"),
            hash: git_hash(f.contents()),
            contents: Contents::Embedded(f.contents()),
        }));
        dir.dirs().for_each(|d| collect(d, out));
    }
    let mut res = Vec::new();
    collect(&EMBEDDED, &mut res);
    res
}

/// The files of all repositories. For files that are in several, the first one counts. `None` if
/// no repository can be reached.
fn from_repositories(options: &AppOptions) -> Option<Vec<BuiltInFile>> {
    let mut res = Vec::new();
    let mut names = FxHashSet::default();
    let mut success = false;
    for repository in &options.github_repositories {
        match from_repository(options, repository) {
            Ok(files) => {
                success = true;
                res.extend(files.into_iter().filter(|f| names.insert(f.name.clone())));
            }
            Err(e) => log::warn(format_args!("Could not check {repository} for built-in files: {e}")),
        }
    }
    success.then_some(res)
}

fn from_repository(options: &AppOptions, repository: &str) -> Result<Vec<BuiltInFile>, ToolError> {
    let root = download_json(options, &format!("https://api.github.com/repos/{repository}/git/trees/main"))?;
    let entries = |tree: &Value| tree.get_array("tree").cloned().unwrap_or_default();
    let folder = entries(&root).into_iter().find(|e| e.get_text("path").as_deref() == Some("builtin_files"));
    let Some(url) = folder.and_then(|f| f.get_text("url")) else {
        return Err(ToolError::Failed("it has no folder with built-in files".to_owned()));
    };
    let tree = download_json(options, &format!("{url}?recursive=1"))?;
    let file = |entry: Value| {
        if entry.field("type").and_then(JsonExt::text).as_deref() != Some("blob") {
            return None;
        }
        let name = safe_path(&entry.get_text("path")?)?;
        let url = format!("https://raw.githubusercontent.com/{repository}/main/builtin_files/{name}");
        Some(BuiltInFile { name, contents: Contents::Url(url), hash: entry.get_text("sha")? })
    };
    Ok(entries(&tree).into_iter().filter_map(file).collect())
}

fn raw_hash(data: &[u8]) -> String {
    let mut sha1 = sha1_smol::Sha1::from(format!("blob {}\0", data.len()));
    sha1.update(data);
    sha1.digest().to_string()
}

/// The hash that Git gives to a file. Text always has the line breaks of Unix there.
fn git_hash(data: &[u8]) -> String {
    if data.contains(&0) || !data.contains(&b'\r') {
        return raw_hash(data);
    }
    raw_hash(&data.iter().copied().filter(|b| *b != b'\r').collect::<Vec<u8>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_like_git() {
        assert_eq!(git_hash(b"hello\r\n"), "ce013625030ba8dba906f756967f9e9ca394464a");
        assert_eq!(raw_hash(b"hello\n"), "ce013625030ba8dba906f756967f9e9ca394464a");
        assert_ne!(git_hash(b"\0\r\n"), git_hash(b"\0\n"));
    }

    #[test]
    fn asks_only_about_changed_files() {
        let (old, new) = (git_hash(b"old"), git_hash(b"new"));
        assert_eq!(action("", None, &new, false), Action::Install);
        assert_eq!(action(KEEP, None, &new, false), Action::None);
        assert_eq!(action(&old, Some(b"old"), &new, false), Action::Install);
        assert_eq!(action(&old, Some(b"mine"), &new, false), Action::Ask);
        assert_eq!(action(&new, Some(b"mine"), &new, false), Action::None);
        assert_eq!(action(&new, Some(b"mine"), &new, true), Action::Ask);
        assert_eq!(action(KEEP, Some(b"mine"), &new, true), Action::Ask);
        assert_eq!(action(&new, Some(b"new"), &new, true), Action::None);
    }

    #[test]
    fn installs_and_keeps_files() {
        let mut options = AppOptions::from_env();
        options.offline = true;
        options.packs = std::env::temp_dir().join("miex_builtin_test");
        let _ = std::fs::remove_dir_all(&options.packs);
        let progress = Progress::default();
        let written = check(&options, false, &progress).unwrap().apply(&options, &[], &progress).unwrap();
        assert!(written.iter().any(|f| f == "base_resource_pack/miex_patches.json"));
        assert_eq!(check(&options, false, &progress).unwrap().install.len(), 0);

        let file = options.packs.join("base_resource_pack/miex_patches.json");
        std::fs::write(&file, "mine").unwrap();
        let plan = check(&options, true, &progress).unwrap();
        assert_eq!(plan.changed_by_user().collect::<Vec<_>>(), ["base_resource_pack/miex_patches.json"]);
        assert!(plan.apply(&options, &[], &progress).unwrap().is_empty());
        assert_eq!(std::fs::read(&file).unwrap(), b"mine");
        let plan = check(&options, true, &progress).unwrap();
        plan.apply(&options, &["base_resource_pack/miex_patches.json".to_owned()], &progress).unwrap();
        assert_ne!(std::fs::read(&file).unwrap(), b"mine");
        std::fs::remove_dir_all(&options.packs).unwrap();
    }
}
