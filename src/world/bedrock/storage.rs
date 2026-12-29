//! The blocks or biomes of a section: a palette, and an index into it for each position.

use super::cursor::{invalid, Cursor};
use crate::nbt::{Compound, Tag};
use std::io;

const POSITIONS: usize = 4096;

pub struct Storage<'a, T> {
    /// Never empty.
    pub palette: Vec<T>,
    bits: usize,
    words: &'a [u8],
}

impl<'a, T> Storage<'a, T> {
    /// `read_entry` reads one entry of the palette.
    pub fn read(
        input: &mut Cursor<'a>,
        mut read_entry: impl FnMut(&mut Cursor<'a>) -> io::Result<T>,
    ) -> io::Result<Self> {
        let header = input.u8()?;
        // The lowest bit tells whether the palette has numbers instead of names.
        let has_names = header & 1 == 0;
        let bits = usize::from(header >> 1);
        if bits > 16 {
            return Err(invalid("a palette has too many bits"));
        }
        if bits == 0 {
            // Some versions write the size of the palette here as well.
            if has_names && input.rest().first() != Some(&COMPOUND) {
                input.u32()?;
            }
            return Ok(Self { palette: vec![read_entry(input)?], bits, words: &[] });
        }
        let words = input.take(POSITIONS.div_ceil(32 / bits) * 4)?;
        let size = input.u32()? as usize;
        if size == 0 || size > POSITIONS {
            return Err(invalid("a palette has an impossible size"));
        }
        let palette = (0..size).map(|_| read_entry(input)).collect::<io::Result<_>>()?;
        Ok(Self { palette, bits, words })
    }

    /// The index into the palette.
    pub fn index(&self, x: usize, y: usize, z: usize) -> usize {
        if self.bits == 0 {
            return 0;
        }
        let i = x << 8 | z << 4 | y;
        let per_word = 32 / self.bits;
        let start = i / per_word * 4;
        let word = [0, 1, 2, 3].map(|b| self.words[start + b]);
        let index = u32::from_le_bytes(word) >> (i % per_word * self.bits) & ((1 << self.bits) - 1);
        index as usize % self.palette.len()
    }
}

/// The id of a compound in NBT.
const COMPOUND: u8 = 10;

/// The layers of blocks in a section: the blocks, and usually the water that they are in.
pub fn read_layers(data: &[u8]) -> io::Result<Vec<Storage<'_, Compound>>> {
    let mut input = Cursor::new(data);
    let count = match input.u8()? {
        1 => 1,
        8 => input.u8()?,
        9 => {
            let count = input.u8()?;
            // The height, which the key has as well.
            input.u8()?;
            count
        }
        version => return Err(invalid(&format!("the version {version} of the format is not supported"))),
    };
    let read_block = |input: &mut Cursor| match input.nbt()? {
        Some(Tag::Compound(block)) => Ok(block),
        _ => Ok(Compound::default()),
    };
    (0..count).map(|_| Storage::read(&mut input, read_block)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indices_do_not_cross_words() {
        // Five bits: six indices per word.
        let mut data = vec![5 << 1 | 1];
        let word = |w: usize| (0..6).fold(0, |word, i| word | ((w * 6 + i) as u32 % 20) << (i * 5));
        data.extend((0..POSITIONS.div_ceil(6)).map(word).flat_map(u32::to_le_bytes));
        data.extend(20u32.to_le_bytes());
        data.extend((100..120).flat_map(i32::to_le_bytes));
        let mut input = Cursor::new(&data);
        let storage = Storage::read(&mut input, |i| i.i32()).expect("valid");
        assert!(input.is_at_end());
        assert_eq!((storage.palette[0], storage.palette[19]), (100, 119));
        for (x, y, z) in [(0, 0, 0), (0, 7, 0), (3, 2, 1), (15, 15, 15)] {
            assert_eq!(storage.index(x, y, z), (x * 256 + z * 16 + y) % 20);
        }
    }

    #[test]
    fn damaged_data_is_an_error() {
        let read = |data: &[u8]| Storage::read(&mut Cursor::new(data), |i| i.i32()).map(|s| s.palette);
        assert_eq!(read(&[1, 7, 0, 0, 0]).expect("valid"), [7]);
        assert!(read(&[1, 7]).is_err());
        assert!(read(&[40 << 1 | 1; 9000]).is_err());
        assert!(read(&[1 << 1 | 1; 9000]).is_err());
        assert!(read_layers(&[3, 1, 0]).is_err());
        assert!(read_layers(&[]).is_err());
    }
}
