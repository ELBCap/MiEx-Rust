//! Turns the entries of a chunk into [`ChunkData`].

use super::cursor::Cursor;
use super::keys::{self, Dimension};
use super::leveldb::Bytes;
use super::storage::{read_layers, Storage};
use crate::model::baked::is_air;
use crate::nbt::{Compound, Tag};
use crate::session::Session;
use crate::translation::BlockTranslator;
use crate::util::{log, with_namespace};
use crate::world::block::AIR;
use crate::world::chunk::{ChunkData, Section, SECTION_BLOCKS};
use std::io;

/// Blocks do not have the data versions of Java Edition.
pub const DATA_VERSION: i32 = 0;
const HEIGHTMAP_SIZE: usize = 512;
const DEFAULT_BIOME: &str = "minecraft:plains";

type Biomes = Box<[i32; 64]>;

/// Everything that the database has about a chunk, except for the entities with their own entry.
#[derive(Default)]
pub struct ChunkEntries {
    /// With their heights.
    sections: Vec<(i32, Bytes)>,
    biomes: Option<Bytes>,
    flat_biomes: Option<Bytes>,
    block_entities: Option<Bytes>,
    entities: Option<Bytes>,
}

impl ChunkEntries {
    /// Adds an entry, given the end of its key.
    pub fn add(&mut self, kind: &[u8], data: Bytes) {
        match *kind {
            [keys::SECTION, y] => self.sections.push((i32::from(y as i8), data)),
            [keys::BIOMES] => self.biomes = Some(data),
            [keys::FLAT_BIOMES] => self.flat_biomes = Some(data),
            [keys::BLOCK_ENTITIES] => self.block_entities = Some(data),
            [keys::ENTITIES] => self.entities = Some(data),
            _ => {}
        }
    }

    pub fn entities(&self) -> Vec<Compound> {
        compounds(self.entities.as_ref())
    }

    /// Item frames, which are blocks here but entities in the definitions.
    pub fn item_frames(&self, chunk_x: i32, chunk_z: i32) -> Vec<Compound> {
        let mut block_entities = compounds(self.block_entities.as_ref());
        block_entities.retain(|e| e.str("id").is_some_and(|id| id.ends_with("ItemFrame")));
        let to_frame = |mut entity: Compound| {
            let (x, y, z) = local_position(&entity, chunk_x, chunk_z)?;
            let (_, section) = self.sections.iter().find(|(section, _)| *section == y >> 4)?;
            let layers = read_layers(section).ok()?;
            let layer = layers.first()?;
            let block = &layer.palette[layer.index(x, (y & 15) as usize, z)];
            let name = frame_entity(&with_namespace(block.str("name")?))?;
            if let Some(states) = block.compound("states") {
                entity.extend_from(states);
            }
            entity.set_str("identifier", name);
            Some(entity)
        };
        block_entities.into_iter().filter_map(to_frame).collect()
    }
}

fn compounds(data: Option<&Bytes>) -> Vec<Compound> {
    data.map(|d| Cursor::new(d).compounds()).unwrap_or_default()
}

/// The entity that shows a block.
fn frame_entity(block: &str) -> Option<&'static str> {
    match block {
        "minecraft:frame" => Some("minecraft:item_frame"),
        "minecraft:glow_frame" => Some("minecraft:glow_item_frame"),
        _ => None,
    }
}

/// `None` if the block entity is not in the chunk.
fn local_position(entity: &Compound, chunk_x: i32, chunk_z: i32) -> Option<(usize, i32, usize)> {
    let local = |name, chunk: i32| {
        let position = entity.i32(name)?.wrapping_sub(chunk.wrapping_mul(16));
        usize::try_from(position).ok().filter(|p| *p < 16)
    };
    Some((local("x", chunk_x)?, entity.i32("y")?, local("z", chunk_z)?))
}

/// Which half of a double chest a chest is, given the offset to the other one.
pub(super) fn chest_half(facing: &str, dx: i32, dz: i32) -> Option<&'static str> {
    let offset = match facing {
        "north" => dx,
        "south" => -dx,
        "east" => dz,
        "west" => -dz,
        _ => 0,
    };
    match offset.signum() {
        1 => Some("left"),
        -1 => Some("right"),
        _ => None,
    }
}

struct ChunkReader<'a> {
    session: &'a Session,
    translator: BlockTranslator<'a>,
    x: i32,
    z: i32,
}

/// Returns `None` when the chunk has no sections.
pub fn read_chunk(
    session: &Session,
    entries: &ChunkEntries,
    dimension: Dimension,
    x: i32,
    z: i32,
) -> Option<ChunkData> {
    let heights = || entries.sections.iter().map(|(y, _)| *y);
    let (min, max) = (heights().min()?, heights().max()?);
    let translator = session.translations.bedrock_blocks.translator(DATA_VERSION);
    let reader = ChunkReader { session, translator, x, z };
    let mut chunk = ChunkData::new(DATA_VERSION, min, (max - min + 1) as usize);
    for (y, data) in &entries.sections {
        if let Err(e) = reader.read_section(&mut chunk, (y - min) as usize, data) {
            log::error_once(format_args!("Could not read the section {y} of the chunk {x}, {z}: {e}"));
        }
    }
    if let Some(data) = &entries.biomes {
        if let Err(e) = reader.read_biomes(&mut chunk, dimension.lowest_section(), data) {
            log::error_once(format_args!("Could not read all biomes of the chunk {x}, {z}: {e}"));
        }
    } else if let Some(data) = &entries.flat_biomes {
        if let Some(biomes) = data.get(HEIGHTMAP_SIZE..HEIGHTMAP_SIZE + 256) {
            reader.read_flat_biomes(&mut chunk, biomes);
        }
    }
    for entity in compounds(entries.block_entities.as_ref()) {
        reader.read_block_entity(&mut chunk, entity);
    }
    Some(chunk)
}

impl ChunkReader<'_> {
    fn block_id(&self, name: &str, properties: &Compound) -> i32 {
        self.session.blocks.id(self.session, name, properties, DATA_VERSION)
    }

    fn palette_id(&self, block: &Compound) -> i32 {
        let Some(name) = block.str("name").map(with_namespace) else { return AIR };
        if is_air(&name) {
            return AIR;
        }
        let mut properties = block.compound("states").cloned().unwrap_or_default();
        let translated = self.translator.map(&name, &mut properties);
        self.block_id(translated.as_deref().unwrap_or(&name), &properties)
    }

    fn read_section(&self, chunk: &mut ChunkData, index: usize, data: &[u8]) -> io::Result<()> {
        for (layer, storage) in read_layers(data)?.iter().enumerate() {
            let ids: Vec<i32> = storage.palette.iter().map(|b| self.palette_id(b)).collect();
            if ids.iter().all(|id| *id == ids[0]) {
                if ids[0] != AIR {
                    chunk.set_section(layer, index, Section::Uniform(ids[0]));
                }
                continue;
            }
            let mut blocks = Box::new([AIR; SECTION_BLOCKS]);
            for (i, block) in blocks.iter_mut().enumerate() {
                *block = ids[storage.index(i & 15, i >> 8, i >> 4 & 15)];
            }
            chunk.set_section(layer, index, Section::from_ids(blocks));
        }
        Ok(())
    }

    fn biome_id(&self, id: i32) -> i32 {
        let name = self.session.bedrock.biome_name(id).unwrap_or_else(|| {
            log::warn_once(format_args!("No biome is known for the id {id}"));
            DEFAULT_BIOME
        });
        self.session.biome_id(self.session.translations.bedrock_biomes.map(name))
    }

    /// Reads one storage per section, starting at the bottom of the dimension.
    fn read_biomes(&self, chunk: &mut ChunkData, lowest_section: i32, data: &[u8]) -> io::Result<()> {
        const SAME_AS_BELOW: u8 = 0xFF;
        const UNKNOWN: u8 = 0;
        let mut input = Cursor::new(data);
        input.take(HEIGHTMAP_SIZE)?;
        let mut below: Option<Biomes> = None;
        for y in lowest_section.. {
            let biomes = match input.rest().first() {
                None => break,
                Some(&SAME_AS_BELOW) => {
                    input.u8()?;
                    below
                }
                Some(&UNKNOWN) => {
                    input.u8()?;
                    Some(Box::new([self.session.biome_id(DEFAULT_BIOME); 64]))
                }
                Some(_) => {
                    let storage = Storage::read(&mut input, |i| i.i32())?;
                    let ids: Vec<i32> = storage.palette.iter().map(|id| self.biome_id(*id)).collect();
                    let id = |i: usize| ids[storage.index((i & 3) * 4, (i >> 4) * 4, (i >> 2 & 3) * 4)];
                    Some(Box::new(std::array::from_fn(id)))
                }
            };
            if let Some(index) = chunk.section_index(y * 16) {
                chunk.biomes[index].clone_from(&biomes);
            }
            below = biomes;
        }
        Ok(())
    }

    /// Reads one biome for each column.
    fn read_flat_biomes(&self, chunk: &mut ChunkData, data: &[u8]) {
        let columns: [i32; 16] = std::array::from_fn(|i| self.biome_id(i32::from(data[(i >> 2) * 64 + (i & 3) * 4])));
        chunk.biomes.fill(Some(Box::new(std::array::from_fn(|i| columns[i & 15]))));
    }

    /// Adds the data of a block entity to the properties of its block.
    fn read_block_entity(&self, chunk: &mut ChunkData, mut entity: Compound) {
        let Some((x, y, z)) = local_position(&entity, self.x, self.z) else { return };
        let block = self.session.blocks.get(chunk.block(x, y, z, 0));
        // The names of block entities are not those of blocks, so without a block there is nothing.
        if block.id == AIR {
            return;
        }
        if frame_entity(&block.name).is_some_and(|name| self.session.entity_handler(name).is_some()) {
            chunk.set_block(x, y, z, 0, AIR);
            return;
        }
        entity.extend_from(&block.properties);
        let translated = self.translator.map(&block.name, &mut entity);
        let name = translated.as_deref().unwrap_or(&block.name);
        if matches!(name, "minecraft:chest" | "minecraft:trapped_chest" | "minecraft:ender_chest") {
            self.connect_chest(&mut entity);
        }
        chunk.set_block(x, y, z, 0, self.block_id(name, &entity));
    }

    fn connect_chest(&self, chest: &mut Compound) {
        let offset = |other, own| Some(chest.i32(other)?.wrapping_sub(chest.i32(own)?));
        let (Some(dx), Some(dz)) = (offset("pairx", "x"), offset("pairz", "z")) else { return };
        let facing = chest.text("facing").unwrap_or_default();
        if let Some(half) = chest_half(&facing, dx, dz) {
            chest.insert("type", Tag::String(half.into()));
        }
    }
}
