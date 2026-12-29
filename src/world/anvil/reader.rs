//! Turns the NBT data of a chunk into [`ChunkData`], for every version of the format.

use crate::nbt::{Compound, Tag};
use crate::session::Session;
use crate::translation::BlockTranslator;
use crate::util::log;
use crate::world::block::{AIR, WATER_SOURCE};
use crate::world::chunk::{ChunkData, Section, SECTION_BLOCKS};

/// 21w43a (1.18) removed the `Level` tag.
const FLAT_LAYOUT: i32 = 2844;
/// 21w37a (1.18) moved the biomes into the sections.
const SECTION_BIOMES: i32 = 2836;
/// 20w17a (1.16): palette indices no longer continue in the next long.
const PADDED_INDICES: i32 = 2529;
/// 19w36a (1.15) introduced biomes that change with the height.
const VERTICAL_BIOMES: i32 = 2203;
/// 1.13 replaced numeric block ids.
const PALETTES: i32 = 1444;
/// 18w19a (1.13) stores the biomes as ints.
const INT_BIOMES: i32 = 1466;

struct ChunkReader<'a> {
    session: &'a Session,
    translator: BlockTranslator<'a>,
    data_version: i32,
}

/// Returns `None` when the chunk is not completely generated.
pub fn read_chunk(session: &Session, root: &Compound, chunk_x: i32, chunk_z: i32) -> Option<ChunkData> {
    let data_version = root.i32("DataVersion").unwrap_or(0);
    let translator = session.translations.java_blocks.translator(data_version);
    let reader = ChunkReader { session, translator, data_version };
    if data_version >= FLAT_LAYOUT {
        reader.read(root, "sections", "block_entities", chunk_x, chunk_z)
    } else {
        let level = root.compound("Level")?;
        let block_entities = if level.contains("block_entities") { "block_entities" } else { "TileEntities" };
        reader.read(level, "Sections", block_entities, chunk_x, chunk_z)
    }
}

fn section_y(section: &Compound) -> Option<i32> {
    // Some mods write the height as an int.
    Some(section.get("Y")?.as_i32())
}

impl ChunkReader<'_> {
    fn is_complete(&self, level: &Compound) -> bool {
        let Some(status) = level.str("Status") else { return true };
        status.contains("full") || (self.data_version < PADDED_INDICES && status.contains("post"))
    }

    fn read(&self, level: &Compound, sections: &str, block_entities: &str, cx: i32, cz: i32) -> Option<ChunkData> {
        if self.data_version >= PALETTES && !self.is_complete(level) {
            return None;
        }
        let sections: Vec<(i32, &Compound)> = level
            .list(sections)?
            .iter()
            .filter_map(|s| s.as_compound().and_then(|s| Some((section_y(s)?, s))))
            .collect();
        let (mut min, mut max) = (i32::MAX, i32::MIN);
        for (y, _) in &sections {
            (min, max) = (min.min(*y), max.max(*y));
        }
        if self.data_version >= FLAT_LAYOUT {
            min = level.i32("yPos").unwrap_or(min);
            max = max.max(min);
        }
        if min > max || max - min > 4096 {
            return None;
        }
        let mut chunk = ChunkData::new(self.data_version, min, (max - min + 1) as usize);
        for (y, section) in sections {
            let Ok(index) = usize::try_from(y - min) else { continue };
            if self.data_version < PALETTES {
                self.read_numeric_blocks(&mut chunk, index, section);
            } else {
                self.read_palette_blocks(&mut chunk, index, section);
            }
            chunk.biomes[index] = self.read_biomes(level, section, y);
        }
        for entity in level.list(block_entities).into_iter().flatten() {
            if let Some(entity) = entity.as_compound() {
                self.read_block_entity(&mut chunk, entity, cx, cz);
            }
        }
        Some(chunk)
    }

    fn block_id(&self, name: &str, properties: &Compound) -> i32 {
        if self.translator.has(name) {
            let mut properties = properties.clone();
            let new_name = self.translator.map(name, &mut properties);
            let name = new_name.as_deref().unwrap_or(name);
            return self.session.blocks.id(self.session, name, &properties, self.data_version);
        }
        self.session.blocks.id(self.session, name, properties, self.data_version)
    }

    fn palette_id(&self, entry: &Tag) -> i32 {
        const EMPTY: &Compound = &Compound::new();
        let (name, properties) = match entry {
            Tag::Compound(block) => (
                block.str("Name").or_else(|| block.str("id")).unwrap_or_default(),
                block.compound("Properties").or_else(|| block.compound("properties")),
            ),
            Tag::String(name) => (name.as_str(), None),
            _ => return AIR,
        };
        let name = crate::util::with_namespace(name);
        if crate::model::baked::is_air(&name) {
            return AIR;
        }
        let properties = properties.or_else(|| self.session.translations.java_defaults.for_block(&name));
        self.block_id(&name, properties.unwrap_or(EMPTY))
    }

    fn read_palette_blocks(&self, chunk: &mut ChunkData, index: usize, section: &Compound) {
        let (container, data_name) = if self.data_version >= SECTION_BIOMES {
            (section.compound("block_states"), "data")
        } else {
            (Some(section), "BlockStates")
        };
        let Some(container) = container else { return };
        let palette = container.list("palette").or_else(|| container.list("Palette"));
        let Some(palette) = palette.filter(|p| !p.is_empty()) else { return };
        let ids: Vec<i32> = palette.iter().map(|b| self.palette_id(b)).collect();
        let waterlogged: Vec<bool> = ids.iter().map(|id| self.session.blocks.get(*id).waterlogged).collect();
        let Some(Tag::LongArray(data)) = container.get(data_name).filter(|_| palette.len() > 1) else {
            chunk.set_section(0, index, Section::Uniform(ids[0]));
            if waterlogged[0] {
                chunk.set_section(1, index, Section::Uniform(WATER_SOURCE));
            }
            return;
        };
        let mut indices = [0u32; SECTION_BLOCKS];
        if self.data_version >= PADDED_INDICES {
            unpack_padded(data, bits_for(palette.len()).max(4), &mut indices);
        } else {
            unpack_dense(data, &mut indices);
        }
        let mut blocks = Box::new([AIR; SECTION_BLOCKS]);
        for (block, i) in blocks.iter_mut().zip(&indices) {
            *block = ids.get(*i as usize).copied().unwrap_or(AIR);
        }
        chunk.set_section(0, index, Section::from_ids(blocks));
        if waterlogged.contains(&true) {
            let mut fluids = Box::new([AIR; SECTION_BLOCKS]);
            for (fluid, i) in fluids.iter_mut().zip(&indices) {
                if waterlogged.get(*i as usize) == Some(&true) {
                    *fluid = WATER_SOURCE;
                }
            }
            let fluids = Section::from_ids(fluids);
            if !fluids.is_air() {
                chunk.set_section(1, index, fluids);
            }
        }
    }

    fn read_numeric_blocks(&self, chunk: &mut ChunkData, index: usize, section: &Compound) {
        let array = |name| match section.get(name) {
            Some(Tag::ByteArray(data)) => Some(data),
            _ => None,
        };
        let Some(blocks) = array("Blocks").filter(|b| b.len() == SECTION_BLOCKS) else { return };
        let (add, data) = (array("Add"), array("Data"));
        let nibble = |data: Option<&Vec<i8>>, i: usize| {
            data.and_then(|d| d.get(i / 2)).map_or(0, |b| i32::from((*b as u8 >> ((i % 2) * 4)) & 0xF))
        };
        // Sections contain few different blocks, so a small table avoids most lookups.
        let mut known = vec![-1; 1 << 16];
        let mut ids = Box::new([AIR; SECTION_BLOCKS]);
        let mut fluids = Box::new([AIR; SECTION_BLOCKS]);
        for i in 0..SECTION_BLOCKS {
            let id = i32::from(blocks[i] as u8) | nibble(add, i) << 8;
            let value = nibble(data, i);
            let slot = &mut known[(id << 4 | value) as usize];
            if *slot < 0 {
                *slot = self.numeric_id(id, value);
            }
            ids[i] = *slot;
            if self.session.blocks.get(*slot).waterlogged {
                fluids[i] = WATER_SOURCE;
            }
        }
        chunk.set_section(0, index, Section::from_ids(ids));
        let fluids = Section::from_ids(fluids);
        if !fluids.is_air() {
            chunk.set_section(1, index, fluids);
        }
    }

    fn numeric_id(&self, id: i32, data: i32) -> i32 {
        match self.session.block_ids.get(id, data, self.data_version) {
            Some(definition) => self.block_id(&definition.name, &definition.properties),
            None => {
                log::warn_once(format_args!("No block is known for the id {id}:{data} (version {})", self.data_version));
                AIR
            }
        }
    }

    fn read_biomes(&self, level: &Compound, section: &Compound, section_y: i32) -> Option<Box<[i32; 64]>> {
        let session = self.session;
        let mut res = Box::new([0; 64]);
        if self.data_version >= SECTION_BIOMES {
            let biomes = section.compound("biomes")?;
            let palette = biomes.list("palette").filter(|p| !p.is_empty())?;
            let ids: Vec<i32> = palette.iter().map(|b| session.biome_id(b.as_str().unwrap_or_default())).collect();
            match biomes.get("data") {
                Some(Tag::LongArray(data)) if ids.len() > 1 => {
                    let mut indices = [0; 64];
                    unpack_padded(data, bits_for(ids.len()).max(1), &mut indices);
                    for (biome, i) in res.iter_mut().zip(&indices) {
                        *biome = ids.get(*i as usize).copied().unwrap_or(0);
                    }
                }
                _ => res.fill(ids[0]),
            }
            return Some(res);
        }
        let data = level.get("Biomes")?;
        let numeric = |index: i32| -> Option<i32> {
            let index = usize::try_from(index).ok()?;
            match data {
                Tag::IntArray(data) => data.get(index).copied(),
                Tag::ByteArray(data) => data.get(index).map(|b| i32::from(*b as u8)),
                _ => None,
            }
        };
        debug_assert!(self.data_version >= INT_BIOMES || matches!(data, Tag::ByteArray(_)));
        let mut last = (i32::MIN, 0);
        for (i, biome) in res.iter_mut().enumerate() {
            let (x, z, y) = (i as i32 & 3, i as i32 >> 2 & 3, i as i32 >> 4);
            let index = if self.data_version >= VERTICAL_BIOMES {
                (section_y * 4 + y) * 16 + z * 4 + x
            } else {
                (z * 4 + 2) * 16 + x * 4 + 2
            };
            let id = numeric(index)?;
            if id != last.0 {
                let name = session.biome_ids.get(id, self.data_version).unwrap_or("minecraft:plains");
                last = (id, session.biome_id(session.translations.java_biomes.map(name)));
            }
            *biome = last.1;
        }
        Some(res)
    }

    /// Adds the data of a block entity to the properties of its block.
    fn read_block_entity(&self, chunk: &mut ChunkData, entity: &Compound, cx: i32, cz: i32) {
        // The tag is missing in block entities that the game has not finished converting.
        if entity.i32("keepPacked").is_none_or(|v| v > 0) {
            return;
        }
        let (Some(x), Some(y), Some(z)) = (entity.i32("x"), entity.i32("y"), entity.i32("z")) else { return };
        let (Some(lx), Some(lz)) = (local(x, cx), local(z, cz)) else { return };
        let current = self.session.blocks.get(chunk.block(lx, y, lz, 0));
        let mut properties = entity.clone();
        properties.extend_from(&current.properties);
        let name = if current.id > 0 { &*current.name } else { entity.str("id").unwrap_or_default() };
        let id = self.block_id(name, &properties);
        chunk.set_block(lx, y, lz, 0, id);
    }
}

fn local(position: i32, chunk: i32) -> Option<usize> {
    usize::try_from(position.wrapping_sub(chunk.wrapping_mul(16))).ok().filter(|v| *v < 16)
}

fn bits_for(palette: usize) -> u32 {
    usize::BITS - (palette - 1).leading_zeros()
}

/// Each long holds as many whole indices as fit.
fn unpack_padded(data: &[i64], bits: u32, out: &mut [u32]) {
    let per_long = (64 / bits) as usize;
    let mask = (1u64 << bits) - 1;
    for (chunk, long) in out.chunks_mut(per_long).zip(data) {
        let mut long = *long as u64;
        for index in chunk {
            *index = (long & mask) as u32;
            long >>= bits;
        }
    }
}

/// The indices form one stream of bits.
fn unpack_dense(data: &[i64], out: &mut [u32]) {
    let bits = data.len() * 64 / out.len();
    if bits == 0 || bits > 32 {
        return;
    }
    let mask = (1u64 << bits) - 1;
    for (i, index) in out.iter_mut().enumerate() {
        let (long, shift) = (i * bits / 64, i * bits % 64);
        let mut value = data[long] as u64 >> shift;
        if shift + bits > 64 {
            value |= (data[long + 1] as u64) << (64 - shift);
        }
        *index = (value & mask) as u32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpacks_both_layouts() {
        let values: Vec<u32> = (0..64).map(|i| i * 7 % 32).collect();
        let mut dense = vec![0i64; 5];
        let mut padded = vec![0i64; 6];
        for (i, v) in values.iter().enumerate() {
            let v = u64::from(*v);
            dense[i * 5 / 64] |= (v << (i * 5 % 64)) as i64;
            if i * 5 % 64 > 59 {
                dense[i * 5 / 64 + 1] |= (v >> (64 - i * 5 % 64)) as i64;
            }
            padded[i / 12] |= (v << (i % 12 * 5)) as i64;
        }
        let mut out = [0; 64];
        unpack_dense(&dense, &mut out);
        assert_eq!(out[..], values);
        unpack_padded(&padded, 5, &mut out);
        assert_eq!(out[..], values);
        assert_eq!(bits_for(16), 4);
        assert_eq!(bits_for(17), 5);
        assert_eq!(bits_for(1), 0);
    }
}
