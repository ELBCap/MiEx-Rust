//! Writes small databases for tests.

use super::log::{checksum, BLOCK_SIZE, FIRST, FULL, LAST, MIDDLE};
use super::table::{DEFLATE, FOOTER_SIZE, MAGIC, UNCOMPRESSED, ZLIB};
use flate2::write::{DeflateEncoder, ZlibEncoder};
use flate2::Compression;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The checksum, the length and the kind of a piece.
const HEADER_SIZE: usize = 7;

#[derive(Default)]
pub struct LogWriter {
    pub data: Vec<u8>,
}

impl LogWriter {
    pub fn add(&mut self, mut record: &[u8]) {
        let mut is_first = true;
        loop {
            let space = BLOCK_SIZE - self.data.len() % BLOCK_SIZE;
            if space < HEADER_SIZE {
                self.data.resize(self.data.len() + space, 0);
                continue;
            }
            let (piece, rest) = record.split_at(record.len().min(space - HEADER_SIZE));
            let kind = match (is_first, rest.is_empty()) {
                (true, true) => FULL,
                (true, false) => FIRST,
                (false, false) => MIDDLE,
                (false, true) => LAST,
            };
            let checked = [&[kind], piece].concat();
            self.data.extend(checksum(&checked).to_le_bytes());
            self.data.extend((piece.len() as u16).to_le_bytes());
            self.data.extend(checked);
            (record, is_first) = (rest, false);
            if rest.is_empty() {
                return;
            }
        }
    }
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn put_slice(out: &mut Vec<u8>, data: &[u8]) {
    put_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

/// A key with its new value, or `None` to delete it.
pub type Change = (Vec<u8>, Option<Vec<u8>>);

/// A database that is written by calling the functions in the order in which things happened.
pub struct DatabaseWriter {
    folder: PathBuf,
    manifest: LogWriter,
    sequence: u64,
    next_file: u64,
}

fn build_block(entries: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
    let mut block = Vec::new();
    let mut restarts = Vec::new();
    let mut previous: &[u8] = &[];
    for (i, (key, value)) in entries.iter().enumerate() {
        let mut shared = 0;
        if i % 16 == 0 {
            restarts.push(block.len() as u32);
        } else {
            shared = key.iter().zip(previous).take_while(|(a, b)| a == b).count();
        }
        put_varint(&mut block, shared as u64);
        put_varint(&mut block, (key.len() - shared) as u64);
        put_varint(&mut block, value.len() as u64);
        block.extend_from_slice(&key[shared..]);
        block.extend_from_slice(value);
        previous = key;
    }
    let count = restarts.len() as u32;
    block.extend(restarts.into_iter().chain([count]).flat_map(u32::to_le_bytes));
    block
}

fn put_block(file: &mut Vec<u8>, entries: &[(Vec<u8>, Vec<u8>)], compression: u8) -> Vec<u8> {
    let block = build_block(entries);
    let mut data = match compression {
        UNCOMPRESSED => block,
        ZLIB => {
            let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
            encoder.write_all(&block).and_then(|()| encoder.finish()).expect("writing to memory")
        }
        DEFLATE => {
            let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
            encoder.write_all(&block).and_then(|()| encoder.finish()).expect("writing to memory")
        }
        other => panic!("cannot write compression {other}"),
    };
    let mut handle = Vec::new();
    put_varint(&mut handle, file.len() as u64);
    put_varint(&mut handle, data.len() as u64);
    data.push(compression);
    let sum = checksum(&data);
    file.extend(data);
    file.extend(sum.to_le_bytes());
    handle
}

impl DatabaseWriter {
    pub fn new(folder: &Path) -> Self {
        std::fs::create_dir_all(folder).expect("can create the folder");
        let mut manifest = LogWriter::default();
        let mut edit = vec![1];
        put_slice(&mut edit, b"leveldb.BytewiseComparator");
        manifest.add(&edit);
        Self { folder: folder.to_owned(), manifest, sequence: 1, next_file: 2 }
    }

    fn write(&self, name: &str, data: &[u8]) {
        std::fs::write(self.folder.join(name), data).expect("can write");
    }

    /// Writes the changes into a table and returns its number.
    pub fn add_table(&mut self, mut changes: Vec<Change>, compression: u8) -> u64 {
        changes.sort();
        let mut entries = Vec::new();
        for (mut key, value) in changes {
            key.extend((self.sequence << 8 | u64::from(value.is_some())).to_le_bytes());
            self.sequence += 1;
            entries.push((key, value.unwrap_or_default()));
        }
        let mut file = Vec::new();
        let mut index = Vec::new();
        for entries in entries.chunks(20) {
            let handle = put_block(&mut file, entries, compression);
            index.push((entries[entries.len() - 1].0.clone(), handle));
        }
        let mut footer = put_block(&mut file, &[], UNCOMPRESSED);
        footer.extend(put_block(&mut file, &index, compression));
        footer.resize(FOOTER_SIZE - 8, 0);
        footer.extend(MAGIC.to_le_bytes());
        file.extend(footer);

        let number = self.next_file;
        self.next_file += 1;
        self.write(&format!("{number:06}.ldb"), &file);
        let mut edit = vec![7, 0];
        put_varint(&mut edit, number);
        put_varint(&mut edit, file.len() as u64);
        put_slice(&mut edit, &entries[0].0);
        put_slice(&mut edit, &entries[entries.len() - 1].0);
        self.manifest.add(&edit);
        number
    }

    /// Takes a table out of the database but leaves its file.
    pub fn remove_table(&mut self, number: u64) {
        let mut edit = vec![6, 0];
        put_varint(&mut edit, number);
        self.manifest.add(&edit);
    }

    /// Writes the last changes into a log and completes the database.
    pub fn finish(mut self, changes: Vec<Change>) {
        let number = self.next_file;
        let mut log = LogWriter::default();
        for (key, value) in changes {
            let mut batch = self.sequence.to_le_bytes().to_vec();
            self.sequence += 1;
            batch.extend(1u32.to_le_bytes());
            batch.push(u8::from(value.is_some()));
            put_slice(&mut batch, &key);
            if let Some(value) = value {
                put_slice(&mut batch, &value);
            }
            log.add(&batch);
        }
        self.write(&format!("{number:06}.log"), &log.data);
        let mut edit = Vec::new();
        for (tag, value) in [(2, number), (9, 0), (3, number + 1), (4, self.sequence)] {
            edit.push(tag);
            put_varint(&mut edit, value);
        }
        self.manifest.add(&edit);
        self.write("MANIFEST-000001", &self.manifest.data);
        self.write("CURRENT", b"MANIFEST-000001\n");
    }
}
