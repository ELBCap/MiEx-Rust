use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

const SECTOR: u64 = 4096;

/// A `.mca` file. Only the table of chunk locations stays in memory.
pub struct RegionFile {
    path: PathBuf,
    file: File,
    locations: Box<[u32; 1024]>,
}

#[cfg(windows)]
pub fn read_at(file: &File, mut buffer: &mut [u8], mut offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buffer.is_empty() {
        match file.seek_read(buffer, offset)? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            n => {
                buffer = &mut buffer[n..];
                offset += n as u64;
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
pub fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buffer, offset)
}

fn invalid(text: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text)
}

impl RegionFile {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let mut locations = Box::new([0; 1024]);
        let mut header = [0; SECTOR as usize];
        // The game creates empty files, which is fine: they have no chunks.
        if file.metadata()?.len() >= SECTOR {
            read_at(&file, &mut header, 0)?;
        }
        for (to, from) in locations.iter_mut().zip(header.chunks_exact(4)) {
            *to = u32::from_be_bytes([from[0], from[1], from[2], from[3]]);
        }
        Ok(Self { path: path.to_owned(), file, locations })
    }

    pub fn has_chunk(&self, chunk_x: i32, chunk_z: i32) -> bool {
        self.locations[((chunk_x & 31) | (chunk_z & 31) << 5) as usize] & 0xFF != 0
    }

    /// Reads and decompresses the NBT data of a chunk.
    pub fn read_chunk(&self, chunk_x: i32, chunk_z: i32) -> io::Result<Option<Vec<u8>>> {
        // The game may be running with the world and write the chunk at this moment.
        for _ in 0..3 {
            if let Ok(data) = self.try_read_chunk(chunk_x, chunk_z) {
                return Ok(data);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.try_read_chunk(chunk_x, chunk_z)
    }

    fn try_read_chunk(&self, chunk_x: i32, chunk_z: i32) -> io::Result<Option<Vec<u8>>> {
        if !self.has_chunk(chunk_x, chunk_z) {
            return Ok(None);
        }
        // The game moves chunks that it saves, so the location is read again.
        let mut location = [0; 4];
        read_at(&self.file, &mut location, (((chunk_x & 31) | (chunk_z & 31) << 5) * 4) as u64)?;
        let location = u32::from_be_bytes(location);
        if location & 0xFF == 0 {
            return Ok(None);
        }
        let offset = u64::from(location >> 8) * SECTOR;
        let mut header = [0; 5];
        read_at(&self.file, &mut header, offset)?;
        let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let compression = header[4];
        // The top bit marks chunks over 1 MiB, which live in a file of their own.
        if compression & 0x80 != 0 {
            let data = std::fs::read(self.path.with_file_name(format!("c.{chunk_x}.{chunk_z}.mcc")))?;
            return decompress(compression & 0x7F, &data).map(Some);
        }
        if length == 0 || length as u64 > (u64::from(location & 0xFF) + 1) * SECTOR {
            return Err(invalid(format!("Chunk {chunk_x}, {chunk_z} in {} is damaged", self.path.display())));
        }
        let mut data = vec![0; length - 1];
        read_at(&self.file, &mut data, offset + 5)?;
        decompress(compression, &data).map(Some)
    }
}

fn decompress(compression: u8, data: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() * 8);
    match compression {
        1 => flate2::read::GzDecoder::new(data).read_to_end(&mut out)?,
        2 => flate2::read::ZlibDecoder::new(data).read_to_end(&mut out)?,
        3 => return Ok(data.to_vec()),
        4 => return decompress_lz4_blocks(data),
        other => return Err(invalid(format!("Unknown chunk compression {other}"))),
    };
    Ok(out)
}

/// The block stream format of the lz4-java library: each block has the header `LZ4Block`, a token
/// with the method, the compressed size, the original size and a checksum.
fn decompress_lz4_blocks(mut data: &[u8]) -> io::Result<Vec<u8>> {
    const HEADER: usize = 21;
    let mut out = Vec::new();
    while data.len() >= HEADER {
        if &data[..8] != b"LZ4Block" {
            return Err(invalid("Invalid LZ4 block".into()));
        }
        let size = |at: usize| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as usize;
        let (method, compressed, original) = (data[8] & 0xF0, size(9), size(13));
        if original == 0 {
            break;
        }
        let block = data.get(HEADER..HEADER + compressed).ok_or_else(|| invalid("Truncated LZ4 block".into()))?;
        match method {
            0x10 => out.extend_from_slice(block),
            0x20 => out.extend(lz4_flex::block::decompress(block, original).map_err(|e| invalid(e.to_string()))?),
            _ => return Err(invalid("Unknown LZ4 method".into())),
        }
        data = &data[HEADER + compressed..];
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lz4_block_streams() {
        let original = b"hello hello hello hello hello hello".repeat(20);
        let block = lz4_flex::block::compress(&original);
        let mut data = Vec::new();
        for (method, bytes) in [(0x20u8, &block[..]), (0x10, b"tail")] {
            let size = if method == 0x20 { original.len() } else { 4 };
            data.extend_from_slice(b"LZ4Block");
            data.push(method | 6);
            data.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            data.extend_from_slice(&(size as u32).to_le_bytes());
            data.extend_from_slice(&[0; 4]);
            data.extend_from_slice(bytes);
        }
        let mut expected = original;
        expected.extend_from_slice(b"tail");
        assert_eq!(decompress(4, &data).unwrap(), expected);
    }
}
