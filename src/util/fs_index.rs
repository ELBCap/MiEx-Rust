//! Caches directory listings. Resolving one texture can probe dozens of paths across resource
//! packs, and asking Windows whether each of them exists dominates load times.

use parking_lot::RwLock;
use rustc_hash::{FxHashMap, FxHashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Default)]
pub struct FsIndex {
    dirs: RwLock<FxHashMap<PathBuf, Option<Arc<FxHashSet<String>>>>>,
}

fn key(name: &str) -> String {
    if cfg!(windows) { name.to_lowercase() } else { name.to_owned() }
}

impl FsIndex {
    fn listing(&self, dir: &Path) -> Option<Arc<FxHashSet<String>>> {
        if let Some(found) = self.dirs.read().get(dir) {
            return found.clone();
        }
        let listing = std::fs::read_dir(dir).ok().map(|entries| {
            Arc::new(entries.flatten().map(|e| key(&e.file_name().to_string_lossy())).collect())
        });
        self.dirs.write().insert(dir.to_owned(), listing.clone());
        listing
    }

    /// Whether `root/relative` exists. `relative` uses forward slashes.
    pub fn exists(&self, root: &Path, relative: &str) -> bool {
        let relative = relative.trim_start_matches('/');
        let (parent, name) = match relative.rsplit_once('/') {
            Some((parent, name)) => (root.join(parent), name),
            None => (root.to_owned(), relative),
        };
        if name.is_empty() || name == "." || name == ".." {
            return root.join(relative).exists();
        }
        self.listing(&parent).is_some_and(|l| l.contains(&key(name)))
    }

    pub fn clear(&self) {
        self.dirs.write().clear();
    }
}
