use super::bson::tests::{document, encode};
use super::bson::{Bson, Document};
use super::*;
use crate::color::Color;
use crate::export::blended_biome::BlendedBiome;
use crate::options::AppOptions;
use crate::pack::PackData;
use crate::util::intern::intern;
use crate::util::progress::Progress;
use crate::world::block::AIR;
use crate::world::{open_world, World};

/// Entries of a palette and an index for each block.
fn palette(entries: &[Vec<u8>], index: impl Fn(usize) -> u8) -> Vec<u8> {
    let mut out = vec![1];
    out.extend((entries.len() as u16).to_be_bytes());
    for (i, entry) in entries.iter().enumerate() {
        out.push(i as u8);
        out.extend(entry);
        out.extend([0, 1]);
    }
    out.extend((0..32 * 32 * 16).map(|i| index(i * 2) << 4 | index(i * 2 + 1)));
    out
}

fn text(text: &str) -> Vec<u8> {
    [&(text.len() as u16).to_be_bytes(), text.as_bytes()].concat()
}

fn position(x: usize, y: usize, z: usize) -> usize {
    (y * 32 + z) * 32 + x
}

fn versioned(version: i32, data: &[u8]) -> Bson<'_> {
    Bson::Document(document([("Version", Bson::Int(version)), ("Data", Bson::Binary(data))]))
}

fn wrap<'a>(name: &'a str, value: Bson<'a>) -> Bson<'a> {
    Bson::Document(document([(name, value)]))
}

/// A column with ground, a rotated chest, a large block, water, and two environments.
fn column() -> Vec<u8> {
    let chest = position(20, 5, 3);
    let names = palette(&[text("Empty"), text("Stone"), text("*Chest_State_Definitions_Open")], |i| {
        if i < 32 * 32 { 1 } else if i == chest || i == chest + 1 { 2 } else { 0 }
    });
    let fillers = palette(&[vec![0, 0], vec![0, 1]], |i| (i == chest + 1).into());
    let rotations = palette(&[vec![0], vec![3]], |i| (i == chest).into());
    let ticking = [0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0];
    let blocks = [&[0, 0, 0, 9][..], &names, &ticking, &fillers, &rotations].concat();

    let mut levels = vec![0u8; 32 * 32 * 16];
    levels[position(1, 6, 1) / 2] = 0x80;
    let fluids = palette(&[text("Empty"), text("Water")], |i| (i == position(1, 6, 1)).into());
    let fluids = [fluids, vec![1], levels].concat();

    let mut environments = vec![2];
    environments.extend([text("Env_Zone1"), text("Unknown")].concat());
    // One boundary at y 15 for every column.
    environments.push(1);
    environments.extend([1, 15, 0, 1].repeat(32 * 32));

    // Red everywhere except for the second column of blocks.
    let mut tints = vec![0, 2, 0];
    tints.extend(0xFFFF_0000u32.to_le_bytes());
    tints.extend(0xFF00_FF00u32.to_le_bytes());
    tints.extend(1280u32.to_le_bytes());
    tints.extend([0, 1 << 2]);
    tints.resize(tints.len() + 1278, 0);

    let state = wrap("Components", wrap("Sign", wrap("Text", Bson::Text("hi".into()))));
    let section = document([
        ("Block", versioned(6, &blocks)),
        ("Fluid", versioned(0, &fluids)),
        ("Environment", versioned(0, &environments)),
    ]);
    let sections = Bson::Array(vec![wrap("Components", Bson::Document(section))]);
    let key = chest.to_string();
    let components = document([
        ("ChunkColumn", wrap("Sections", sections)),
        ("BlockChunk", versioned(4, &tints)),
        ("BlockComponents", wrap(&key, state)),
    ]);
    encode(&document([("Components", Bson::Document(components))]))
}

fn write_world(folder: &Path) {
    let world = folder.join("universe/worlds/default");
    std::fs::create_dir_all(world.join("chunks")).unwrap();
    std::fs::write(world.join("config.json"), r#"{"DisplayName": "Orbis", "ChunkStorage": {"Type": "Hytale"}}"#).unwrap();
    // The last column of the region at -1, 0.
    let region = storage::tests::encode(&[(blob_index(-1, 0), column())]);
    std::fs::write(world.join("chunks/-1.0.region.bin"), region).unwrap();
    std::fs::write(world.join("chunks/notes.txt"), "").unwrap();
    let players = folder.join("universe/players");
    std::fs::create_dir_all(&players).unwrap();
    let player = r#"{"Components": {
        "Nameplate": {"Text": "Bram"},
        "Transform": {"Position": {"X": 1, "Y": 2, "Z": 3}},
        "Player": {"PlayerData": {"World": "default", "PerWorldData": {"default": {"LastPosition": {"X": 9.5}}}}}
    }}"#;
    std::fs::write(players.join("0a-b.json"), player).unwrap();
    std::fs::write(players.join("broken.json"), "{").unwrap();
}

#[test]
fn reads_a_world() {
    let folder = std::env::temp_dir().join(format!("miex_hytale_world_{}", std::process::id()));
    write_world(&folder);
    let source = open_world(&folder).unwrap();
    assert_eq!(source.kind(), WorldKind::Hytale);
    assert_eq!(source.dimensions(), ["Orbis"]);
    let players = source.players();
    assert_eq!((players.len(), &*players[0].uuid, &*players[0].name), (1, "0a-b", "Bram"));
    assert_eq!((players[0].position, &*players[0].dimension), ([9.5, 2.0, 3.0], "Orbis"));

    let world = World::open(&folder, source, "Orbis").unwrap();
    let packs = PackData::load(Arc::new(AppOptions::from_env()), Vec::new(), &Progress::default());
    let session = Session::new(Arc::new(packs), Some(world));
    let chunks = &session.world.as_ref().unwrap().chunks;
    assert_eq!(chunks.region_bounds(), Some(((-2, 0), (-1, 1))));
    assert!(chunks.has_chunk(-1, 1) && !chunks.has_chunk(-3, 0) && !chunks.has_chunk(0, 0));
    assert!(session.chunk(-3, 0).is_none());

    // The column goes from -32 to -1.
    let block = |x, y, z, layer| session.world_block(x, y, z, layer);
    assert_eq!(&*session.blocks.get(block(-32, 0, 31, 0)).name, "hytale:Stone");
    assert_eq!(block(-32, 1, 31, 0), AIR);
    let chest = session.blocks.get(block(-12, 5, 3, 0));
    assert_eq!(&*chest.name, "hytale:Chest");
    assert_eq!(chest.properties.text("Definitions").as_deref(), Some("Open"));
    assert_eq!(chest.properties.text("Text").as_deref(), Some("hi"));
    assert_eq!(chest.properties.i32("rotation"), Some(3));
    assert_eq!(block(-11, 5, 3, 0), AIR);
    let water = session.blocks.get(block(-31, 6, 1, 1));
    assert_eq!((&*water.name, water.properties.i32("level")), ("hytale:Water", Some(8)));
    assert_eq!(session.chunk(-1, 0).unwrap().layers.len(), 1);

    assert_eq!(session.world_biome(-1, 11, 0), session.biome_id("hytale:Env_Zone1"));
    assert_eq!(session.world_biome(-1, 16, 0), session.biome_id("hytale:Env_Default_Void"));

    let tint = |x| {
        let mut biome = BlendedBiome::new();
        session.chunk(-2, 0).unwrap().tints.as_ref().unwrap().add(&mut biome, x, 0, 0, 0);
        biome.color(intern("hytale:tint")).unwrap().colors[0]
    };
    assert_eq!(tint(0), Color::from_rgb(0xFF0000));
    assert_eq!(tint(1), Color::from_rgb(0x00FF00));

    drop(session);
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn keeps_reading_after_the_chunks_are_used_up() {
    let cache: ColumnCache<u32> = ColumnCache::new(2);
    let first = cache.get((1, 0, 0));
    first.set(Some(5)).unwrap();
    assert_eq!(cache.get((1, 0, 0)).get(), Some(&Some(5)));
    cache.get((1, 1, 0));
    cache.get((1, 2, 0));
    assert_eq!(cache.get((1, 0, 0)).get(), None);
}

#[test]
fn rejects_damaged_columns() {
    let packs = PackData::load(Arc::new(AppOptions::from_env()), Vec::new(), &Progress::default());
    let session = Session::new(Arc::new(packs), None);
    let data = column();
    assert!(column::read_column(&session, &data).is_ok());
    for len in (0..data.len()).step_by(997) {
        assert!(column::read_column(&session, &data[..len]).is_err());
    }
    // Every part that is damaged is left out on its own.
    let damaged = Bson::Document(document([("Version", Bson::Int(6)), ("Data", Bson::Binary(&[0; 9]))]));
    let sections = Bson::Array(vec![wrap("Components", wrap("Block", damaged)), Bson::Other]);
    let components: Document = document([("ChunkColumn", wrap("Sections", sections))]);
    let data = encode(&document([("Components", Bson::Document(components))]));
    assert_eq!(column::read_column(&session, &data).unwrap()[0].block(0, 0, 0, 0), AIR);
}
