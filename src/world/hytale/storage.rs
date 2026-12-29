//! The `.region.bin` files: a table of compressed blobs, one for each column of 32x32 blocks.

use super::bytes::{invalid, ByteReader};
use crate::world::anvil::region::read_at;
use std::fs::File;
use std::io;
use std::path::Path;

const MAGIC: &[u8] = b"HytaleIndexedStorage";
const HEADER: u64 = 32;
/// Blobs are stored after their original and their compressed size.
const BLOB_HEADER: u64 = 8;
/// Far more than any column needs.
const MAX_BLOB: usize = 256 << 20;

pub struct IndexedStorage {
    file: File,
    size: u64,
    /// Where each blob starts, or 0 if there is none.
    offsets: Vec<u64>,
}

impl IndexedStorage {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        let mut header = [0; HEADER as usize];
        read_at(&file, &mut header, 0)?;
        let mut reader = ByteReader::new(&header);
        if reader.take(MAGIC.len())? != MAGIC {
            return Err(invalid("Not a Hytale region file"));
        }
        let version = reader.i32()?;
        if version != 1 {
            return Err(invalid(format!("Unsupported region file version {version}")));
        }
        let count = u64::try_from(reader.i32()?).unwrap_or(0);
        let segment_size = u64::try_from(reader.i32()?).unwrap_or(0);
        let start = HEADER + count * 4;
        if start > size {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let mut table = vec![0; (count * 4) as usize];
        read_at(&file, &mut table, HEADER)?;
        let offsets = table.chunks_exact(4).map(|entry| {
            // Segments are counted from 1.
            let segment = u64::from(u32::from_be_bytes([entry[0], entry[1], entry[2], entry[3]]));
            segment.checked_sub(1).map_or(0, |s| s * segment_size + start)
        });
        Ok(Self { size, offsets: offsets.collect(), file })
    }

    pub fn has_blob(&self, index: usize) -> bool {
        self.offsets.get(index).is_some_and(|o| *o > 0)
    }

    pub fn read_blob(&self, index: usize) -> io::Result<Option<Vec<u8>>> {
        let Some(offset) = self.offsets.get(index).copied().filter(|o| *o > 0) else { return Ok(None) };
        let mut header = [0; BLOB_HEADER as usize];
        read_at(&self.file, &mut header, offset)?;
        let mut reader = ByteReader::new(&header);
        let (original, compressed) = (reader.i32()?, reader.i32()?);
        let original = usize::try_from(original).ok().filter(|s| *s > 0 && *s <= MAX_BLOB);
        let compressed = usize::try_from(compressed).ok().filter(|s| *s > 0);
        let (Some(original), Some(compressed)) = (original, compressed) else {
            return Err(invalid("Damaged chunk"));
        };
        if offset + BLOB_HEADER + compressed as u64 > self.size {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let mut data = vec![0; compressed];
        read_at(&self.file, &mut data, offset + BLOB_HEADER)?;
        zstd::bulk::decompress(&data, original).map(Some)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Builds a region file with the given blobs.
    pub fn encode(blobs: &[(usize, Vec<u8>)]) -> Vec<u8> {
        const SEGMENT: usize = 4096;
        let mut table = vec![0u8; 1024 * 4];
        let mut segments = Vec::new();
        for (index, blob) in blobs {
            let segment = (segments.len() / SEGMENT + 1) as u32;
            table[index * 4..index * 4 + 4].copy_from_slice(&segment.to_be_bytes());
            let data = zstd::bulk::compress(blob, 3).unwrap();
            segments.extend_from_slice(&(blob.len() as u32).to_be_bytes());
            segments.extend_from_slice(&(data.len() as u32).to_be_bytes());
            segments.extend_from_slice(&data);
            segments.resize(segments.len().next_multiple_of(SEGMENT), 0);
        }
        let numbers = [1u32, 1024, SEGMENT as u32].map(u32::to_be_bytes);
        [MAGIC, &numbers.concat(), &table, &segments].concat()
    }

    #[test]
    fn reads_blobs() {
        let folder = std::env::temp_dir().join(format!("miex_hytale_storage_{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("0.0.region.bin");
        let noise: Vec<u8> = (0..20_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        std::fs::write(&path, encode(&[(3, noise.clone()), (1023, b"last".to_vec())])).unwrap();
        let storage = IndexedStorage::open(&path).unwrap();
        assert!(storage.has_blob(3) && !storage.has_blob(4) && !storage.has_blob(5000));
        assert_eq!(storage.read_blob(3).unwrap(), Some(noise));
        assert_eq!(storage.read_blob(1023).unwrap().as_deref(), Some(&b"last"[..]));
        assert_eq!(storage.read_blob(0).unwrap(), None);
        std::fs::write(&path, b"something else that is long enough").unwrap();
        assert!(IndexedStorage::open(&path).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
