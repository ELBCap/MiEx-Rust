use super::leveldb::writer::{Change, DatabaseWriter};
use super::*;
use crate::nbt::Tag;
use crate::options::AppOptions;
use crate::pack::PackData;
use crate::world::block::AIR;
use keys::{chunk_prefix, BIOMES, BLOCK_ENTITIES, ENTITIES, SECTION};

const DEFLATE: u8 = 4;

fn compound<const N: usize>(entries: [(&str, Tag); N]) -> Compound {
    let mut res = Compound::default();
    entries.into_iter().for_each(|(name, tag)| res.insert(name, tag));
    res
}

fn string(text: &str) -> Tag {
    Tag::String(text.into())
}

fn write_text(out: &mut Vec<u8>, text: &str) {
    out.extend((text.len() as u16).to_le_bytes());
    out.extend(text.as_bytes());
}

fn write_payload(out: &mut Vec<u8>, tag: &Tag) -> u8 {
    match tag {
        Tag::Int(v) => {
            out.extend(v.to_le_bytes());
            3
        }
        Tag::Float(v) => {
            out.extend(v.to_le_bytes());
            5
        }
        Tag::String(v) => {
            write_text(out, v);
            8
        }
        Tag::List(items) => {
            let mut payload = Vec::new();
            let kind = items.iter().map(|item| write_payload(&mut payload, item)).last().unwrap_or(0);
            out.push(kind);
            out.extend((items.len() as u32).to_le_bytes());
            out.extend(payload);
            9
        }
        Tag::Compound(entries) => {
            for (name, tag) in entries.iter() {
                let mut payload = Vec::new();
                out.push(write_payload(&mut payload, tag));
                write_text(out, name);
                out.extend(payload);
            }
            out.push(0);
            10
        }
        other => panic!("the tests do not need {other:?}"),
    }
}

fn nbt(root: Compound) -> Vec<u8> {
    let mut res = vec![10, 0, 0];
    write_payload(&mut res, &Tag::Compound(root));
    res
}

fn block<const N: usize>(name: &str, states: [(&str, Tag); N]) -> Vec<u8> {
    nbt(compound([("name", string(name)), ("states", Tag::Compound(compound(states)))]))
}

/// Four bits per block. `index` gets the local coordinates.
fn storage(is_runtime: bool, palette: &[Vec<u8>], index: impl Fn(usize, usize, usize) -> u32) -> Vec<u8> {
    let mut res = vec![4 << 1 | u8::from(is_runtime)];
    for word in 0..512 {
        let nibble = |i: usize| index((word * 8 + i) >> 8, (word * 8 + i) & 15, (word * 8 + i) >> 4 & 15) << (i * 4);
        res.extend((0..8).fold(0, |word, i| word | nibble(i)).to_le_bytes());
    }
    res.extend((palette.len() as u32).to_le_bytes());
    res.extend(palette.concat());
    res
}

fn at(position: (usize, usize, usize), block: u32) -> impl Fn(usize, usize, usize) -> u32 {
    move |x, y, z| if (x, y, z) == position { block } else { 0 }
}

fn position(x: i32, y: i32, z: i32) -> [(&'static str, Tag); 3] {
    [("x", Tag::Int(x)), ("y", Tag::Int(y)), ("z", Tag::Int(z))]
}

fn block_entity<const N: usize>(id: &str, pos: [(&str, Tag); 3], more: [(&str, Tag); N]) -> Vec<u8> {
    let mut res = compound(pos);
    res.insert("id", string(id));
    more.into_iter().for_each(|(name, tag)| res.insert(name, tag));
    nbt(res)
}

fn write_world(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-worlds").join(name);
    if folder.is_dir() {
        std::fs::remove_dir_all(&folder).expect("can delete the last test");
    }
    let entry = |dimension, kind: &[u8], data: Vec<u8>| -> Change {
        // The chunk at -2, 40.
        ([&chunk_prefix(dimension, -2, 40)[..], kind].concat(), Some(data))
    };
    let air = block("minecraft:air", []);
    let stone = block("minecraft:stone", []);
    let chest = block("minecraft:chest", [("facing", string("south"))]);
    let frame = block("minecraft:frame", [("facing_direction", Tag::Int(3))]);
    let water = block("minecraft:water", [("liquid_depth", Tag::Int(0))]);

    let mut low = vec![9, 2, -4i8 as u8];
    low.extend(storage(false, &[air.clone(), stone.clone()], at((1, 2, 3), 1)));
    low.extend(storage(false, &[air.clone(), water], at((1, 2, 3), 1)));
    let uniform = [vec![9, 1, -3i8 as u8, 0], stone.clone()].concat();
    let uniform_with_size = [vec![9, 1, -2i8 as u8, 0, 1, 0, 0, 0], stone.clone()].concat();
    let mut high = vec![8, 1];
    let blocks = |x, y, z| match (x, y, z) {
        (4, 5, 6) => 1,
        (7, 8, 9) => 2,
        _ => 0,
    };
    high.extend(storage(false, &[air.clone(), chest, frame], blocks));

    let mut biomes = vec![0; 512];
    let number = |id: i32| id.to_le_bytes().to_vec();
    biomes.extend(storage(true, &[number(1), number(2)], |x, y, _| u32::from(x >= 8 && y < 4)));
    biomes.push(0xFF);
    biomes.extend([&[1][..], &number(2)].concat());

    let pair = [("pairx", Tag::Int(-27)), ("pairz", Tag::Int(646))];
    let mut block_entities = block_entity("Chest", position(-28, 85, 646), pair);
    block_entities.extend(block_entity("GlowItemFrame", position(-25, 88, 649), [("ItemRotation", Tag::Float(90.0))]));
    block_entities.extend(block_entity("Chest", position(500, 85, 646), []));

    let entity = |name: &str| nbt(compound([("identifier", string(name))]));
    let mut writer = DatabaseWriter::new(&folder.join("db"));
    let overworld = Dimension::Overworld;
    writer.add_table(
        vec![
            entry(overworld, &[SECTION, -4i8 as u8], low),
            entry(overworld, &[SECTION, -3i8 as u8], uniform),
            entry(overworld, &[SECTION, -2i8 as u8], uniform_with_size),
            entry(overworld, &[SECTION, 5], high),
            entry(overworld, &[BIOMES], biomes),
            entry(overworld, &[BLOCK_ENTITIES], block_entities),
            entry(overworld, &[ENTITIES], entity("minecraft:pig")),
            entry(Dimension::Nether, &[SECTION, 0], [vec![1], storage(false, &[stone], |_, _, _| 0)].concat()),
        ],
        DEFLATE,
    );
    let player = |dimension: i32| {
        let position = Tag::List([1.5, 70.0, -3.0].map(Tag::Float).to_vec());
        nbt(compound([("Pos", position), ("DimensionId", Tag::Int(dimension))]))
    };
    let list = [b"digp", &chunk_prefix(overworld, -2, 40)[..]].concat();
    writer.finish(vec![
        (list, Some(b"\x01\0\0\0\0\0\0\x02".to_vec())),
        (b"actorprefix\x01\0\0\0\0\0\0\x02".to_vec(), Some(entity("minecraft:cow"))),
        (b"~local_player".to_vec(), Some(player(0))),
        (b"player_server_12".to_vec(), Some(player(1))),
        (b"player_34".to_vec(), Some(nbt(compound([("ServerId", string("player_server_12"))])))),
    ]);
    folder
}

fn session() -> Session {
    let mut data = PackData::empty(Arc::new(AppOptions::from_env()));
    data.bedrock.biome_names.insert(1, "minecraft:plains".to_owned());
    data.bedrock.biome_names.insert(2, "minecraft:desert".to_owned());
    Session::new(Arc::new(data), None)
}

#[test]
fn reads_chunks() {
    let folder = write_world("chunks");
    assert!(BedrockWorld::supports(&folder));
    let world = BedrockWorld::open(&folder).expect("valid");
    let overworld = world.open_dimension("overworld").expect("exists");
    assert!(overworld.has_chunk(-2, 40) && !overworld.has_chunk(-1, 40) && !overworld.has_chunk(-2, 8));
    assert_eq!(overworld.region_bounds(), Some(((-1, 1), (-1, 1))));

    let session = session();
    let chunk = overworld.load_chunk(&session, -2, 40).expect("readable").expect("exists");
    let name = |x, y, z, layer| session.blocks.get(chunk.block(x, y, z, layer)).name.to_string();
    assert_eq!((chunk.section_offset, chunk.section_count(), chunk.layers.len()), (-4, 10, 2));
    assert_eq!((name(1, -62, 3, 0), name(1, -62, 3, 1)), ("minecraft:stone".into(), "minecraft:water".into()));
    assert_eq!((chunk.block(3, -62, 1, 0), chunk.block(3, -62, 1, 1)), (AIR, AIR));
    // Both ways of writing a section with a single kind of block.
    assert_eq!((name(0, -48, 0, 0), name(15, -17, 15, 0)), ("minecraft:stone".into(), "minecraft:stone".into()));

    let chest = session.blocks.get(chunk.block(4, 85, 6, 0));
    assert_eq!(&*chest.name, "minecraft:chest");
    assert_eq!(chest.properties.str("type"), Some("right"));

    let biome = |x, y, z| session.biomes.get(chunk.biome(x, y, z)).name.to_string();
    assert_eq!((biome(0, -64, 0), biome(8, -64, 0)), ("minecraft:plains".into(), "minecraft:desert".into()));
    assert_eq!((biome(8, -60, 0), biome(8, -48, 0)), ("minecraft:plains".into(), "minecraft:desert".into()));
    assert_eq!((biome(0, -32, 0), chunk.biome(0, -16, 0)), ("minecraft:desert".into(), -1));

    let nether = world.open_dimension("the_nether").expect("exists");
    let chunk = nether.load_chunk(&session, -2, 40).expect("readable").expect("exists");
    assert_eq!(chunk.section_count(), 1);
    assert_ne!(chunk.block(9, 9, 9, 0), AIR);
    assert!(world.open_dimension("the_end").expect("exists").region_bounds().is_none());
}

#[test]
fn reads_entities_and_players() {
    let folder = write_world("entities");
    let world = BedrockWorld::open(&folder).expect("valid");
    let entities = world.open_dimension("overworld").expect("exists").load_entities(-2, 40).expect("readable");
    let names: Vec<_> = entities.iter().filter_map(|e| e.str("id")).collect();
    assert_eq!(names, ["minecraft:item_frame", "minecraft:pig", "minecraft:cow"]);
    assert_eq!((entities[0].i32("facing_direction"), entities[0].f32("ItemRotation")), (Some(3), Some(90.0)));

    let players = world.players();
    let summary: Vec<_> = players.iter().map(|p| (&*p.name, &*p.dimension, p.position[1])).collect();
    assert_eq!(summary, [("Local Player", "minecraft:overworld", 70.0), ("12", "minecraft:the_nether", 70.0)]);
}

#[test]
fn halves_of_chests() {
    use super::chunk::chest_half;
    assert_eq!(chest_half("north", 1, 0), Some("left"));
    assert_eq!(chest_half("south", 1, 0), Some("right"));
    assert_eq!(chest_half("east", 0, -1), Some("right"));
    assert_eq!(chest_half("west", 0, -1), Some("left"));
    assert_eq!(chest_half("north", 0, 1), None);
}
