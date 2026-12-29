//! Table files: sorted entries in compressed blocks, with an index at the end.

use super::super::cursor::{invalid, Cursor};
use super::cache::BlockCache;
use super::manifest::KeyRange;
use super::{split_internal_key, Bytes, Version};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

pub const MAGIC: u64 = 0xDB47_7524_8B80_FB57;
pub const FOOTER_SIZE: usize = 48;
/// The kind of compression and a checksum follow each block.
pub const TRAILER_SIZE: usize = 5;
/// No block is anywhere near this large.
const MAX_BLOCK_SIZE: u64 = 1 << 30;

pub const UNCOMPRESSED: u8 = 0;
pub const ZLIB: u8 = 2;
pub const DEFLATE: u8 = 4;

/// Where a block is in the file.
#[derive(Clone, Copy)]
struct BlockHandle {
    offset: u64,
    size: u64,
}

impl BlockHandle {
    fn read(input: &mut Cursor) -> io::Result<Self> {
        let res = Self { offset: input.varint()?, size: input.varint()? };
        if res.size > MAX_BLOCK_SIZE || res.offset > i64::MAX as u64 {
            return Err(invalid("a block is too large"));
        }
        Ok(res)
    }
}

struct IndexEntry {
    /// Not smaller than any key in the block.
    last_key: Vec<u8>,
    block: BlockHandle,
}

pub struct Table {
    pub path: PathBuf,
    range: Option<KeyRange>,
    index: OnceLock<Vec<IndexEntry>>,
}

fn decompress(mut data: Vec<u8>) -> io::Result<Vec<u8>> {
    // The checksum is of no use here: compressed data has its own ways of being invalid.
    let end = data.len().checked_sub(TRAILER_SIZE).ok_or_else(|| invalid("a block is too short"))?;
    let kind = data[end];
    data.truncate(end);
    let mut out = Vec::with_capacity(data.len() * 4);
    match kind {
        UNCOMPRESSED => return Ok(data),
        ZLIB => flate2::read::ZlibDecoder::new(&data[..]).read_to_end(&mut out)?,
        DEFLATE => flate2::read::DeflateDecoder::new(&data[..]).read_to_end(&mut out)?,
        other => return Err(invalid(&format!("unknown compression {other}"))),
    };
    Ok(out)
}

/// Calls `f` with the key and the position of the value of each entry, until it returns `false`.
fn for_each_entry(block: &[u8], mut f: impl FnMut(&[u8], Range<usize>) -> io::Result<bool>) -> io::Result<()> {
    // The keys repeat a part of the previous one. The offsets of complete keys are at the end.
    let (rest, count) = block.split_last_chunk::<4>().ok_or_else(|| invalid("a block is too short"))?;
    let restarts = (u32::from_le_bytes(*count) as usize).checked_mul(4);
    let end = restarts.and_then(|r| rest.len().checked_sub(r)).ok_or_else(|| invalid("a block is too short"))?;
    let mut input = Cursor::new(&rest[..end]);
    let mut key = Vec::new();
    while !input.is_at_end() {
        let (shared, unshared, value_len) = (input.varint_len()?, input.varint_len()?, input.varint_len()?);
        if shared > key.len() {
            return Err(invalid("a key is damaged"));
        }
        key.truncate(shared);
        key.extend_from_slice(input.take(unshared)?);
        let start = end - input.rest().len();
        input.take(value_len)?;
        if !f(&key, start..start + value_len)? {
            break;
        }
    }
    Ok(())
}

fn split_key(key: &[u8]) -> io::Result<(&[u8], u64, bool)> {
    split_internal_key(key).ok_or_else(|| invalid("a key is too short"))
}

impl Table {
    pub fn new(path: PathBuf, range: Option<KeyRange>) -> Self {
        Self { path, range, index: OnceLock::new() }
    }

    /// Whether there can be keys that start with `prefix`.
    pub fn may_contain(&self, prefix: &[u8]) -> bool {
        let Some((first, last)) = &self.range else { return true };
        &last[..] >= prefix && (&first[..] <= prefix || first.starts_with(prefix))
    }

    fn read_block(&self, file: &mut File, handle: BlockHandle) -> io::Result<Vec<u8>> {
        file.seek(SeekFrom::Start(handle.offset))?;
        let size = handle.size + TRAILER_SIZE as u64;
        let mut data = Vec::new();
        file.take(size).read_to_end(&mut data)?;
        if data.len() as u64 != size {
            return Err(invalid("the file is truncated"));
        }
        decompress(data)
    }

    fn read_index(&self) -> io::Result<Vec<IndexEntry>> {
        let mut file = File::open(&self.path)?;
        let size = file.metadata()?.len();
        let start = size.checked_sub(FOOTER_SIZE as u64).ok_or_else(|| invalid("the file is too short"))?;
        file.seek(SeekFrom::Start(start))?;
        let mut footer = [0; FOOTER_SIZE];
        file.read_exact(&mut footer)?;
        let (handles, magic) = footer.split_at(FOOTER_SIZE - 8);
        if Cursor::new(magic).u64()? != MAGIC {
            return Err(invalid("not a table file"));
        }
        let mut handles = Cursor::new(handles);
        BlockHandle::read(&mut handles)?;
        let index = self.read_block(&mut file, BlockHandle::read(&mut handles)?)?;
        let mut res = Vec::new();
        for_each_entry(&index, |key, value| {
            let block = BlockHandle::read(&mut Cursor::new(&index[value]))?;
            res.push(IndexEntry { last_key: split_key(key)?.0.to_vec(), block });
            Ok(true)
        })?;
        Ok(res)
    }

    fn index(&self) -> io::Result<&[IndexEntry]> {
        if let Some(index) = self.index.get() {
            return Ok(index);
        }
        let index = self.read_index()?;
        Ok(self.index.get_or_init(|| index))
    }

    /// Calls `f` for all entries whose keys start with `prefix`. `number` identifies the table in
    /// the cache.
    pub fn scan(
        &self,
        prefix: &[u8],
        number: usize,
        cache: &BlockCache,
        mut f: impl FnMut(&[u8], Version<Bytes>),
    ) -> io::Result<()> {
        let index = self.index()?;
        let first = index.partition_point(|e| &e.last_key[..] < prefix);
        for entry in &index[first..] {
            let load = || self.read_block(&mut File::open(&self.path)?, entry.block);
            let block = cache.get((number, entry.block.offset), load)?;
            let mut is_last = false;
            for_each_entry(&block, |key, value| {
                let (key, sequence, exists) = split_key(key)?;
                if key.starts_with(prefix) {
                    let value = exists.then(|| Bytes { data: Arc::clone(&block), range: value });
                    f(key, Version { sequence, value });
                } else if key > prefix {
                    is_last = true;
                }
                Ok(!is_last)
            })?;
            if is_last {
                break;
            }
        }
        Ok(())
    }

    /// Calls `f` with every key, its sequence number and whether it exists.
    pub fn for_each_key(&self, mut f: impl FnMut(&[u8], u64, bool)) -> io::Result<()> {
        let mut file = File::open(&self.path)?;
        for entry in self.index()? {
            let block = self.read_block(&mut file, entry.block)?;
            for_each_entry(&block, |key, _| {
                let (key, sequence, exists) = split_key(key)?;
                f(key, sequence, exists);
                Ok(true)
            })?;
        }
        Ok(())
    }
}
