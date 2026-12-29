//! Reads LevelDB databases the way Bedrock Edition writes them. Never changes any file.

mod cache;
mod log;
mod manifest;
mod table;
#[cfg(test)]
pub mod writer;

use super::cursor::Cursor;
use cache::BlockCache;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::collections::BTreeMap;
use std::hash::Hash;
use std::io;
use std::ops::{Deref, Range};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use table::Table;

/// A part of a shared block of memory.
#[derive(Clone, Debug)]
pub struct Bytes {
    data: Arc<Vec<u8>>,
    range: Range<usize>,
}

impl Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.data[self.range.clone()]
    }
}

/// The state of a key at some moment. Newer versions have a higher sequence number.
#[derive(Clone, Debug)]
struct Version<T> {
    sequence: u64,
    /// `None` if the key was deleted.
    value: Option<T>,
}

/// Keeps the newer one of two versions of a key.
fn keep_newest<K: Hash + Eq, T>(map: &mut FxHashMap<K, Version<T>>, key: K, version: Version<T>) {
    match map.get_mut(&key) {
        Some(current) if current.sequence >= version.sequence => {}
        Some(current) => *current = version,
        None => {
            map.insert(key, version);
        }
    }
}

pub struct Database {
    tables: Vec<Table>,
    /// What was not moved into a table yet.
    recent: BTreeMap<Vec<u8>, Version<Bytes>>,
    cache: BlockCache,
}

/// The number and the extension of a file such as `000123.ldb`.
fn numbered_file(path: &Path) -> Option<(u64, &str)> {
    let (number, extension) = path.file_name()?.to_str()?.split_once('.')?;
    Some((number.parse().ok()?, extension))
}

impl Database {
    pub fn open(folder: &Path) -> io::Result<Self> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(folder)?.flatten().map(|e| e.path()).collect();
        files.sort();
        let manifest = match manifest::Manifest::read(folder) {
            Ok(manifest) => Some(manifest),
            Err(e) => {
                let folder = folder.display();
                crate::util::log::warn(format_args!("The index of {folder} is damaged ({e}). Reading all files."));
                None
            }
        };
        let mut tables = Vec::new();
        let mut recent = BTreeMap::new();
        for path in files {
            match numbered_file(&path) {
                Some((number, "ldb" | "sst")) => match &manifest {
                    Some(manifest) => {
                        let range = manifest.tables.get(&number);
                        tables.extend(range.map(|r| Table::new(path, Some(r.clone()))));
                    }
                    None => tables.push(Table::new(path, None)),
                },
                Some((number, "log")) if manifest.as_ref().map_or(true, |m| m.uses_log(number)) => {
                    log::read_batches(Arc::new(std::fs::read(&path)?), &mut recent);
                }
                _ => {}
            }
        }
        if let Some(missing) = manifest.map(|m| m.tables.len() - tables.len()).filter(|n| *n > 0) {
            crate::util::log::warn(format_args!("{missing} files of {} are missing", folder.display()));
        }
        Ok(Self { tables, recent, cache: BlockCache::default() })
    }

    pub fn get(&self, key: &[u8]) -> io::Result<Option<Bytes>> {
        Ok(self.scan(key, |k| k == key)?.pop().map(|(_, value)| value))
    }

    /// The entries whose keys start with `prefix` and are wanted, sorted by key.
    pub fn scan(&self, prefix: &[u8], wanted: impl Fn(&[u8]) -> bool) -> io::Result<Vec<(Vec<u8>, Bytes)>> {
        let mut found: FxHashMap<Vec<u8>, Version<Bytes>> = FxHashMap::default();
        for (i, table) in self.tables.iter().enumerate().filter(|(_, t)| t.may_contain(prefix)) {
            table.scan(prefix, i, &self.cache, |key, version| {
                if wanted(key) {
                    keep_newest(&mut found, key.to_vec(), version);
                }
            })?;
        }
        let recent = self.recent.range(prefix.to_vec()..).take_while(|(key, _)| key.starts_with(prefix));
        for (key, version) in recent.filter(|(key, _)| wanted(key)) {
            keep_newest(&mut found, key.clone(), version.clone());
        }
        let mut res: Vec<_> = found.into_iter().filter_map(|(key, version)| Some((key, version.value?))).collect();
        res.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        Ok(res)
    }

    /// Goes through the whole database and returns what `parse` makes of the keys, without those
    /// it returns `None` for. Files that cannot be read are reported and skipped.
    pub fn collect_keys<K: Hash + Eq + Send>(&self, parse: impl Fn(&[u8]) -> Option<K> + Sync) -> Vec<K> {
        let read = |table: &Table| {
            let mut found = FxHashMap::default();
            let result = table.for_each_key(|key, sequence, exists| {
                if let Some(key) = parse(key) {
                    keep_newest(&mut found, key, Version { sequence, value: exists.then_some(()) });
                }
            });
            if let Err(e) = result {
                crate::util::log::error(format_args!("Could not read all of {}: {e}", table.path.display()));
            }
            found
        };
        let merge = |mut a: FxHashMap<K, Version<()>>, mut b: FxHashMap<K, Version<()>>| {
            if a.len() < b.len() {
                std::mem::swap(&mut a, &mut b);
            }
            b.into_iter().for_each(|(key, version)| keep_newest(&mut a, key, version));
            a
        };
        let mut found = self.tables.par_iter().map(read).reduce(FxHashMap::default, merge);
        for (key, version) in &self.recent {
            if let Some(key) = parse(key) {
                let value = version.value.as_ref().map(|_| ());
                keep_newest(&mut found, key, Version { sequence: version.sequence, value });
            }
        }
        found.into_iter().filter(|(_, v)| v.value.is_some()).map(|(key, _)| key).collect()
    }
}

/// Splits the sequence number and the kind of entry off the end of a key in a table.
fn split_internal_key(key: &[u8]) -> Option<(&[u8], u64, bool)> {
    let (user_key, tag) = key.split_last_chunk::<8>()?;
    let tag = Cursor::new(tag).u64().ok()?;
    Some((user_key, tag >> 8, tag & 0xFF != 0))
}

#[cfg(test)]
mod tests;
