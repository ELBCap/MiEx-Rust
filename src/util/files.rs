//! Listing folders in a stable order.

use std::path::{Path, PathBuf};

pub struct FolderEntry {
    pub name: String,
    pub path: PathBuf,
}

fn entries(folder: &Path, folders: bool) -> Vec<FolderEntry> {
    let mut res: Vec<FolderEntry> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.metadata().is_ok_and(|m| m.is_dir() == folders))
        .filter_map(|e| Some(FolderEntry { name: e.file_name().into_string().ok()?, path: e.path() }))
        .collect();
    res.sort_by(|a, b| a.name.cmp(&b.name));
    res
}

/// The folders directly inside a folder. Empty if it does not exist.
pub fn folders(folder: &Path) -> Vec<FolderEntry> {
    entries(folder, true)
}

/// The files directly inside a folder. Empty if it does not exist.
pub fn files(folder: &Path) -> Vec<FolderEntry> {
    entries(folder, false)
}

/// All files with one of the extensions, at any depth. The first item is the path relative to
/// `folder`, with forward slashes and without the extension.
pub fn walk(folder: &Path, extensions: &[&str]) -> Vec<(String, PathBuf)> {
    let mut res = Vec::new();
    walk_into(folder, "", extensions, 0, &mut res);
    res
}

fn walk_into(folder: &Path, parent: &str, extensions: &[&str], depth: usize, out: &mut Vec<(String, PathBuf)>) {
    // Links can form loops.
    if depth > 32 {
        return;
    }
    for file in files(folder) {
        if let Some((stem, extension)) = file.name.rsplit_once('.') {
            if extensions.iter().any(|e| extension.eq_ignore_ascii_case(e)) {
                out.push((format!("{parent}{stem}"), file.path));
            }
        }
    }
    for sub in folders(folder) {
        walk_into(&sub.path, &format!("{parent}{}/", sub.name), extensions, depth + 1, out);
    }
}
