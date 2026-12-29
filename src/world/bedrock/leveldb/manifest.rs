//! The list of the files that belong to a database.

use super::super::cursor::{invalid, Cursor};
use super::log::for_each_record;
use super::split_internal_key;
use rustc_hash::FxHashMap;
use std::io;
use std::path::Path;

/// The smallest and the largest key in a table.
pub type KeyRange = (Vec<u8>, Vec<u8>);

#[derive(Default)]
pub struct Manifest {
    /// By the number of the file.
    pub tables: FxHashMap<u64, KeyRange>,
    log: u64,
    previous_log: u64,
}

impl Manifest {
    pub fn read(folder: &Path) -> io::Result<Self> {
        let name = std::fs::read_to_string(folder.join("CURRENT"))?;
        let name = name.trim();
        if !name.starts_with("MANIFEST-") || name.contains(['/', '\\']) {
            return Err(invalid("the name of the manifest is not valid"));
        }
        let data = std::fs::read(folder.join(name))?;
        let mut res = Self::default();
        let mut result = Err(invalid("the manifest is empty"));
        for_each_record(&data, |record| {
            if !matches!(&result, Err(e) if e.kind() != io::ErrorKind::InvalidData) {
                result = res.apply(record);
            }
        });
        result.map(|()| res)
    }

    /// Whether the changes in the log are not in any table yet.
    pub fn uses_log(&self, number: u64) -> bool {
        number >= self.log || number == self.previous_log
    }

    /// Applies the changes that the database made at once.
    fn apply(&mut self, record: &[u8]) -> io::Result<()> {
        let mut input = Cursor::new(record);
        // Files move between levels by being deleted and added in the same record.
        let mut added = Vec::new();
        while !input.is_at_end() {
            match input.varint()? {
                // The order of the keys, which is always the same.
                1 => _ = input.slice()?,
                2 => self.log = input.varint()?,
                // The numbers of the next file and of the last change.
                3 | 4 => _ = input.varint()?,
                // Where to continue compacting a level.
                5 => {
                    input.varint()?;
                    input.slice()?;
                }
                6 => {
                    input.varint()?;
                    self.tables.remove(&input.varint()?);
                }
                7 => {
                    input.varint()?;
                    let number = input.varint()?;
                    input.varint()?;
                    let mut key = || {
                        let key = split_internal_key(input.slice()?).map(|(key, ..)| key.to_vec());
                        key.ok_or_else(|| invalid("a key is too short"))
                    };
                    added.push((number, (key()?, key()?)));
                }
                9 => self.previous_log = input.varint()?,
                _ => return Err(invalid("unknown entry in the manifest")),
            }
        }
        self.tables.extend(added);
        Ok(())
    }
}
