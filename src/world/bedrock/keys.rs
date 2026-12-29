//! The keys of the database that belong to chunks.

use super::cursor::Cursor;

/// The kinds of entries that a chunk consists of.
pub const BIOMES: u8 = 0x2B;
/// One biome per column, from before 1.18.
pub const FLAT_BIOMES: u8 = 0x2D;
/// The height of the section follows.
pub const SECTION: u8 = 0x2F;
pub const BLOCK_ENTITIES: u8 = 0x31;
/// From before 1.18.30, which gave each entity an entry of its own.
pub const ENTITIES: u8 = 0x32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dimension {
    Overworld,
    Nether,
    End,
}

impl Dimension {
    pub const ALL: [Self; 3] = [Self::Overworld, Self::Nether, Self::End];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Overworld => "overworld",
            Self::Nether => "the_nether",
            Self::End => "the_end",
        }
    }

    pub fn from_id(id: i32) -> Option<Self> {
        Self::ALL.into_iter().find(|d| *d as i32 == id)
    }

    /// Where the biomes start.
    pub const fn lowest_section(self) -> i32 {
        match self {
            Self::Overworld => -4,
            Self::Nether | Self::End => 0,
        }
    }
}

/// What all keys of a chunk start with. Those of the overworld are also the start of the keys in
/// the other dimensions.
pub fn chunk_prefix(dimension: Dimension, x: i32, z: i32) -> Vec<u8> {
    let mut key = [x.to_le_bytes(), z.to_le_bytes()].concat();
    if dimension != Dimension::Overworld {
        key.extend((dimension as i32).to_le_bytes());
    }
    key
}

/// The dimension, the position and what is left of the key: the kind of the entry and, for
/// sections, the height.
pub fn parse_chunk_key(key: &[u8]) -> Option<(Dimension, i32, i32, &[u8])> {
    let mut input = Cursor::new(key);
    let (x, z) = (input.i32().ok()?, input.i32().ok()?);
    let dimension = match key.len() {
        9 | 10 => Dimension::Overworld,
        13 | 14 => Dimension::from_id(input.i32().ok()?).filter(|d| *d != Dimension::Overworld)?,
        _ => return None,
    };
    let kind = input.rest();
    (kind.len() == 1 || kind[0] == SECTION).then_some((dimension, x, z, kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_told_apart() {
        for dimension in Dimension::ALL {
            let mut key = chunk_prefix(dimension, -3, 70_000);
            key.extend([SECTION, 0xFC]);
            assert_eq!(parse_chunk_key(&key), Some((dimension, -3, 70_000, &[SECTION, 0xFC][..])));
        }
        for other in [&b"~local_player"[..], b"scoreboard", b"Overworld_", b"digp\0\0\0\0\0\0\0\0"] {
            assert_eq!(parse_chunk_key(other), None);
        }
    }
}
