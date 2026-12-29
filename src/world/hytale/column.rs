//! Turns the saved data of a column into chunks. Hytale's columns are 32x32 blocks wide and have
//! sections that are 32 blocks high, so each one becomes four chunks of the usual size.

use super::bson::Document;
use super::bytes::{invalid, ByteReader};
use super::names::{split_block_name, with_hytale_namespace};
use crate::color::Color;
use crate::export::blended_biome::BlendedBiome;
use crate::nbt::{Compound, Tag};
use crate::session::Session;
use crate::translation::BlockTranslator;
use crate::util::{intern, log};
use crate::world::block::AIR;
use crate::world::chunk::{ChunkData, ChunkTints, Section, SECTION_BLOCKS};
use rustc_hash::FxHashMap;
use std::hash::Hash;
use std::io;

/// Worlds always go from 0 to 320.
const COLUMN_SECTIONS: usize = 10;
/// Blocks in a section of 32x32x32.
const VOLUME: usize = 32 * 32 * 32;
/// Columns of blocks in a section.
const AREA: usize = 32 * 32;
/// Biomes are only kept for every fourth block of each axis.
const BIOME_SIZE: usize = 8;
const COLUMN_BIOMES: usize = COLUMN_SECTIONS * BIOME_SIZE;
const DATA_VERSION: i32 = 0;

/// Per block or biome cell, in YZX order.
#[derive(Default)]
struct ColumnSection {
    blocks: Option<Vec<i32>>,
    fluids: Option<Vec<i32>>,
    biomes: Option<Vec<i32>>,
}

struct Decoder<'a> {
    session: &'a Session,
    translator: BlockTranslator<'a>,
}

/// Reads the four chunks of a column, in ZX order.
pub fn read_column(session: &Session, data: &[u8]) -> io::Result<[ChunkData; 4]> {
    let root = Document::parse(data)?;
    let decoder = Decoder { session, translator: session.translations.hytale_blocks.translator(DATA_VERSION) };
    let components = root.document("Components").ok_or_else(|| invalid("The chunk has no components"))?;
    let saved = components.document("ChunkColumn").map(|c| c.array("Sections")).unwrap_or_default();
    let mut sections: Vec<ColumnSection> = saved
        .iter()
        .take(COLUMN_SECTIONS)
        .map(|s| s.as_document().and_then(|s| s.document("Components")).map(|c| decoder.section(c)).unwrap_or_default())
        .collect();
    if let Some(block_components) = components.document("BlockComponents") {
        decoder.add_block_components(&mut sections, block_components);
    }
    let environments = component(components, "EnvironmentChunk", &[0], |_, data| decoder.environments(data));
    let tints = component(components, "BlockChunk", &[3, 4], read_tints);
    Ok(std::array::from_fn(|i| {
        let (x, z) = (i % 2, i / 2);
        let mut chunk = ChunkData::new(DATA_VERSION, 0, COLUMN_SECTIONS * 2);
        for (index, section) in sections.iter().enumerate() {
            for (layer, ids) in [&section.blocks, &section.fluids].into_iter().enumerate() {
                let Some(ids) = ids else { continue };
                for half in 0..2 {
                    let section = quadrant(ids, x, half, z);
                    if !section.is_air() {
                        chunk.set_section(layer, index * 2 + half, section);
                    }
                }
            }
        }
        for (index, biomes) in chunk.biomes.iter_mut().enumerate() {
            *biomes = match (sections.get(index / 2).and_then(|s| s.biomes.as_ref()), &environments) {
                (Some(cells), _) => Some(chunk_biomes(cells, x, index % 2, z)),
                (None, Some(cells)) => Some(chunk_biomes(cells, x, index, z)),
                (None, None) => None,
            };
        }
        chunk.tints = Some(Box::new(Tints::new(tints.as_deref(), x, z)));
        chunk
    }))
}

/// Reads the binary data of a component if its version is supported.
fn component<'a, T>(
    components: &Document<'a>,
    name: &str,
    versions: &[i32],
    read: impl FnOnce(i32, &'a [u8]) -> io::Result<Option<T>>,
) -> Option<T> {
    let component = components.document(name)?;
    let version = component.i32("Version").unwrap_or(0);
    if !versions.contains(&version) {
        log::warn_once(format_args!("Version {version} of {name} in Hytale worlds is not supported"));
        return None;
    }
    read(version, component.binary("Data")?).unwrap_or_else(|e| {
        log::error_once(format_args!("Could not read the {name} data of a chunk: {e}"));
        None
    })
}

/// 16x16x16 blocks out of a section of 32x32x32.
fn quadrant(ids: &[i32], x: usize, y: usize, z: usize) -> Section {
    let mut res = Box::new([AIR; SECTION_BLOCKS]);
    for (row, to) in res.chunks_exact_mut(16).enumerate() {
        let (from_y, from_z) = (row / 16 + y * 16, row % 16 + z * 16);
        let start = (from_y * 32 + from_z) * 32 + x * 16;
        to.copy_from_slice(&ids[start..start + 16]);
    }
    Section::from_ids(res)
}

/// 4x4x4 biomes out of cells that are 8 wide.
fn chunk_biomes(cells: &[i32], x: usize, section: usize, z: usize) -> Box<[i32; 64]> {
    Box::new(std::array::from_fn(|i| {
        let (cx, cz, cy) = (i % 4 + x * 4, i / 4 % 4 + z * 4, i / 16 + section * 4);
        cells[(cy * BIOME_SIZE + cz) * BIOME_SIZE + cx]
    }))
}

/// The different values in a section and which of them each block has.
struct Palette<T> {
    /// Entries can be missing if the game removed a block again.
    entries: Vec<Option<T>>,
    indices: Vec<u16>,
}

impl<T> Palette<T> {
    /// `None` when the section only has the default value.
    fn read<'a>(reader: &mut ByteReader<'a>, decode: fn(&mut ByteReader<'a>) -> io::Result<T>) -> io::Result<Option<Self>> {
        let kind = reader.u8()?;
        if kind == 0 {
            return Ok(None);
        }
        if kind > 3 {
            return Err(invalid(format!("Unknown palette type {kind}")));
        }
        let mut entries = Vec::new();
        for _ in 0..reader.u16()? {
            let index = usize::from(if kind == 3 { reader.u16()? } else { reader.u8()?.into() });
            let value = decode(reader)?;
            // How often the value is used.
            reader.u16()?;
            if index >= entries.len() {
                entries.resize_with(index + 1, || None);
            }
            entries[index] = Some(value);
        }
        let mut indices: Vec<u16> = match kind {
            1 => reader.take(VOLUME / 2)?.iter().flat_map(|b| [u16::from(b >> 4), u16::from(b & 0xF)]).collect(),
            2 => reader.take(VOLUME)?.iter().map(|b| u16::from(*b)).collect(),
            _ => reader.take(VOLUME * 2)?.chunks_exact(2).map(|b| u16::from_be_bytes([b[0], b[1]])).collect(),
        };
        for index in &mut indices {
            if usize::from(*index) >= entries.len() {
                *index = 0;
            }
        }
        Ok(Some(Self { entries, indices }))
    }

    fn get(&self, position: usize) -> Option<&T> {
        self.entries.get(usize::from(self.indices[position]))?.as_ref()
    }
}

/// Remembers the ids of blocks. Neighbouring blocks are usually the same, so the last one is
/// checked first.
struct IdCache<K> {
    ids: FxHashMap<K, i32>,
    last: Option<(K, i32)>,
}

impl<K: Copy + Eq + Hash> IdCache<K> {
    fn new() -> Self {
        Self { ids: FxHashMap::default(), last: None }
    }

    fn get(&mut self, key: K, create: impl FnOnce() -> i32) -> i32 {
        if let Some((_, id)) = self.last.filter(|(k, _)| *k == key) {
            return id;
        }
        let id = *self.ids.entry(key).or_insert_with(create);
        self.last = Some((key, id));
        id
    }
}

/// The name and properties of each palette entry, or `None` for air.
fn read_names(palette: &Palette<&str>) -> Vec<Option<(String, Compound)>> {
    let read = |name: &Option<&str>| name.filter(|n| !n.is_empty() && *n != "Empty").map(split_block_name);
    palette.entries.iter().map(read).collect()
}

impl Decoder<'_> {
    fn section(&self, components: &Document) -> ColumnSection {
        ColumnSection {
            blocks: component(components, "Block", &[6, 7], |_, data| self.blocks(data)),
            fluids: component(components, "Fluid", &[0], |_, data| self.fluids(data)),
            biomes: component(components, "Environment", &[0], |_, data| self.section_environments(data)),
        }
    }

    fn block_id(&self, name: &str, mut properties: Compound) -> i32 {
        let mapped = self.translator.map(name, &mut properties);
        match mapped.as_deref().unwrap_or(name) {
            "minecraft:air" => AIR,
            name => self.session.blocks.id(self.session, name, &properties, DATA_VERSION),
        }
    }

    fn blocks(&self, data: &[u8]) -> io::Result<Option<Vec<i32>>> {
        let mut reader = ByteReader::new(data);
        // The version of the block migrations that the game has applied.
        reader.i32()?;
        let Some(names) = Palette::read(&mut reader, |r| r.text())? else { return Ok(None) };
        // Which blocks are ticking: their number and a bit set.
        reader.u16()?;
        let words = usize::from(reader.u16()?);
        reader.take(words * 8)?;
        let fillers = Palette::read(&mut reader, |r| r.u16())?;
        let rotations = Palette::read(&mut reader, |r| r.u8())?;

        let blocks = read_names(&names);
        let mut ids = IdCache::new();
        let res = (0..VOLUME).map(|i| {
            // A block that is larger than one cell occupies the others with fillers, which say how
            // far away the real one is. The model of that one already covers them.
            if fillers.as_ref().and_then(|f| f.get(i)).is_some_and(|f| *f != 0) {
                return AIR;
            }
            let rotation = rotations.as_ref().and_then(|r| r.get(i)).copied().unwrap_or(0);
            let index = names.indices[i];
            ids.get((index, rotation), || match blocks.get(usize::from(index)) {
                Some(Some((name, properties))) => {
                    let mut properties = properties.clone();
                    properties.insert("filler", Tag::Int(0));
                    properties.insert("rotation", Tag::Int(rotation.into()));
                    self.block_id(name, properties)
                }
                _ => AIR,
            })
        });
        Ok(Some(res.collect()))
    }

    fn fluids(&self, data: &[u8]) -> io::Result<Option<Vec<i32>>> {
        let mut reader = ByteReader::new(data);
        let Some(names) = Palette::read(&mut reader, |r| r.text())? else { return Ok(None) };
        let levels = if reader.u8()? != 0 { Some(reader.take(VOLUME / 2)?) } else { None };
        let fluids = read_names(&names);
        if fluids.iter().all(Option::is_none) {
            return Ok(None);
        }
        let mut ids = IdCache::new();
        let res = (0..VOLUME).map(|i| {
            let index = names.indices[i];
            let level = levels.map_or(0, |l| l[i / 2] >> (i % 2 * 4) & 0xF);
            ids.get((index, level), || match fluids.get(usize::from(index)) {
                Some(Some((name, properties))) => {
                    let mut properties = properties.clone();
                    properties.insert("level", Tag::Int(level.into()));
                    self.block_id(name, properties)
                }
                _ => AIR,
            })
        });
        Ok(Some(res.collect()))
    }

    /// Adds the data of block entities to the properties of their blocks.
    fn add_block_components(&self, sections: &mut [ColumnSection], components: &Document) {
        for (key, value) in components.iter() {
            let Ok(position) = key.parse::<usize>() else { continue };
            let section = sections.get_mut(position / VOLUME).and_then(|s| s.blocks.as_mut());
            let (Some(blocks), Some(data)) = (section, value.as_document().and_then(|v| v.document("Components"))) else {
                continue;
            };
            let id = &mut blocks[position % VOLUME];
            let mut properties = Compound::new();
            for component in data.iter().filter_map(|(_, c)| c.as_document()) {
                properties.extend_from(&component.to_compound());
            }
            if *id == AIR || properties.is_empty() {
                continue;
            }
            let block = self.session.blocks.get(*id);
            properties.extend_from(&block.properties);
            *id = self.session.blocks.id(self.session, &block.name, &properties, block.data_version);
        }
    }

    fn biome_id(&self, name: &str) -> i32 {
        let name = with_hytale_namespace(if name == "Unknown" { "Env_Default_Void" } else { name });
        self.session.biome_id(self.session.translations.hytale_biomes.map(&name))
    }

    /// The biomes of a section, in cells of 4x4x4 blocks.
    fn section_environments(&self, data: &[u8]) -> io::Result<Option<Vec<i32>>> {
        let mut reader = ByteReader::new(data);
        let count = reader.var_int()?;
        if count == 0 {
            return Ok(None);
        }
        let mut palette = Vec::new();
        for _ in 0..count {
            palette.push(self.biome_id(reader.text()?));
        }
        let mut cells = vec![0; BIOME_SIZE * BIOME_SIZE * BIOME_SIZE];
        let mut set = |column: usize, biomes: &[i32; 32]| {
            let (x, z) = (column % 32, column / 32);
            if x % 4 == 0 && z % 4 == 0 {
                for (y, biome) in biomes.iter().step_by(4).enumerate() {
                    cells[(y * BIOME_SIZE + z / 4) * BIOME_SIZE + x / 4] = *biome;
                }
            }
        };
        match reader.u8()? {
            // The same everywhere.
            0 => {
                let biome = palette.get(reader.var_int()? as usize).copied().unwrap_or(0);
                (0..AREA).for_each(|column| set(column, &[biome; 32]));
            }
            // Every column on its own.
            1 => {
                for column in 0..AREA {
                    set(column, &read_environment_column(&mut reader, &palette)?);
                }
            }
            // The different columns, and which of them is used where.
            2 => {
                let count = reader.var_int()? as usize;
                if !(1..=AREA).contains(&count) {
                    return Err(invalid("Invalid number of environment columns"));
                }
                let columns: Vec<_> =
                    (0..count).map(|_| read_environment_column(&mut reader, &palette)).collect::<io::Result<_>>()?;
                let bits = usize::BITS - (count - 1).leading_zeros();
                let (mut buffer, mut available) = (0u32, 0);
                for column in 0..AREA {
                    while available < bits {
                        buffer = buffer << 8 | u32::from(reader.u8()?);
                        available += 8;
                    }
                    available -= bits;
                    let index = (buffer >> available & ((1 << bits) - 1)) as usize;
                    set(column, columns.get(index).unwrap_or(&columns[0]));
                }
            }
            mode => return Err(invalid(format!("Unknown environment storage {mode}"))),
        }
        Ok(Some(cells))
    }

    /// The biomes of the whole column in older worlds, in the same cells.
    fn environments(&self, data: &[u8]) -> io::Result<Option<Vec<i32>>> {
        let mut reader = ByteReader::new(data);
        let mut palette = FxHashMap::default();
        for _ in 0..reader.i32()? {
            let index = reader.i32()?;
            palette.insert(index, self.biome_id(reader.text()?));
        }
        let fallback = palette.get(&0).copied().unwrap_or(0);
        let mut cells = vec![fallback; BIOME_SIZE * BIOME_SIZE * COLUMN_BIOMES];
        for column in 0..AREA {
            let (x, z) = (column % 32, column / 32);
            let count = reader.i32()?;
            let tops = reader.take(reader.checked_len(count, 4)? * 4)?;
            let mut bottom = 0;
            for i in 0..=tops.len() / 4 {
                let top = tops.get(i * 4..i * 4 + 4).map_or(i64::MAX, |t| i32::from_be_bytes([t[0], t[1], t[2], t[3]]).into());
                let biome = palette.get(&reader.i32()?);
                if let Some(biome) = biome.filter(|_| x % 4 == 0 && z % 4 == 0) {
                    for y in (0..COLUMN_BIOMES).filter(|y| (bottom..=top).contains(&(*y as i64 * 4))) {
                        cells[(y * BIOME_SIZE + z / 4) * BIOME_SIZE + x / 4] = *biome;
                    }
                }
                bottom = top.saturating_add(1);
            }
        }
        Ok(Some(cells))
    }
}

/// The biome of each block in a vertical line, saved as runs.
fn read_environment_column(reader: &mut ByteReader, palette: &[i32]) -> io::Result<[i32; 32]> {
    let boundaries = usize::from(reader.u8()?);
    let mut tops = [31; 32];
    for top in tops.get_mut(..boundaries).ok_or_else(|| invalid("Too many environments in a column"))? {
        *top = usize::from(reader.u8()?).min(31);
    }
    let mut res = [0; 32];
    let mut start = 0;
    for top in tops.iter().take(boundaries + 1) {
        let biome = palette.get(reader.var_int()? as usize).copied().unwrap_or(0);
        if start <= *top {
            res[start..=*top].fill(biome);
        }
        // Boundaries belong to the run above them.
        start = *top;
    }
    Ok(res)
}

/// Reads the ground colour of each block column as sRGB.
fn read_tints(version: i32, data: &[u8]) -> io::Result<Option<Vec<i32>>> {
    let mut reader = ByteReader::new(data);
    // Whether the physics have to be updated.
    reader.u8()?;
    if version == 3 {
        // The height map, which later versions no longer save.
        let entries = usize::from(reader.u16_le()?);
        reader.take(entries * 2)?;
        let len = reader.i32_le()?;
        reader.take(reader.checked_len(len, 1)?)?;
    }
    let entries = reader.u16_le()?;
    let palette: Vec<i32> = (0..entries).map(|_| reader.i32_le()).collect::<io::Result<_>>()?;
    let len = reader.i32_le()?;
    let data = reader.take(reader.checked_len(len, 1)?)?;
    let index = |i: usize| {
        // Ten bits for each column, the lowest ones first.
        let bit = i * 10;
        let byte = |at: usize| usize::from(data.get(at).copied().unwrap_or(0));
        (byte(bit / 8) | byte(bit / 8 + 1) << 8) >> (bit % 8) & 0x3FF
    };
    Ok(Some((0..AREA).map(|i| palette.get(index(i)).copied().unwrap_or(-1)).collect()))
}

struct Tints {
    name: u32,
    /// In ZX order.
    colors: Box<[Color; 256]>,
}

impl Tints {
    fn new(column: Option<&[i32]>, x: usize, z: usize) -> Self {
        let mut last = (-1, Color::from_rgb(-1));
        let colors = std::array::from_fn(|i| {
            let position = (z * 16 + i / 16) * 32 + x * 16 + i % 16;
            let rgb = column.map_or(-1, |c| c[position]);
            if rgb != last.0 {
                last = (rgb, Color::from_rgb(rgb));
            }
            last.1
        });
        Self { name: intern::intern("hytale:tint"), colors: Box::new(colors) }
    }
}

impl ChunkTints for Tints {
    fn add(&self, biome: &mut BlendedBiome, x: usize, _y: i32, z: usize, corner: usize) {
        biome.set_color(self.name, corner, self.colors[z * 16 + x]);
    }
}
