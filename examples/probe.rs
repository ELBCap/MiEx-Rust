//! Loads packs and part of a world, and prints what was found. For profiling and debugging.
//!
//! `probe <packs folder> <world> <min x> <min z> <max x> <max z> [pack...]`

use miex::model::baked::BlockPos;
use miex::options::AppOptions;
use miex::pack::library::PackLibrary;
use miex::pack::PackData;
use miex::session::Session;
use miex::util::progress::Progress;
use miex::world::{open_world, World};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut options = AppOptions::from_env();
    options.packs = (&args[0]).into();
    let bounds: Vec<i32> = args[2..6].iter().map(|a| a.parse().unwrap()).collect();
    let library = PackLibrary::scan(&options.packs);
    let packs = library.resolve(&args[6..]).unwrap();
    println!("packs: {:?}", packs.iter().map(|p| &p.id).collect::<Vec<_>>());
    let start = Instant::now();
    let data = PackData::load(Arc::new(options), packs, &Progress::default());
    println!("loaded packs in {:?}", start.elapsed());
    let folder = Path::new(&args[1]);
    let source = open_world(folder).unwrap();
    println!("dimensions: {:?}", source.dimensions());
    let dimension = source.dimensions()[0].clone();
    let world = World::open(folder, source, &dimension).unwrap();
    let session = Session::new(Arc::new(data), Some(world));

    let start = Instant::now();
    let mut counts: BTreeMap<i32, u32> = BTreeMap::new();
    for x in bounds[0]..=bounds[2] {
        for z in bounds[1]..=bounds[3] {
            for y in -64..=320 {
                *counts.entry(session.world_block(x, y, z, 0)).or_default() += 1;
            }
        }
    }
    println!("read {} different blocks in {:?}", counts.len(), start.elapsed());
    let start = Instant::now();
    let mut faces = 0;
    let mut empty = Vec::new();
    for (id, count) in &counts {
        let pos = BlockPos { x: bounds[0], y: 64, z: bounds[1], layer: 0 };
        let baked = session.baked(*id, pos);
        let mut models = Vec::new();
        baked.collect_models(&session, pos, &mut models);
        let found: usize = models.iter().map(|m| m.faces.len()).sum();
        faces += found;
        if found == 0 {
            empty.push(format!("{} x{count}", session.blocks.get(*id).name));
        }
    }
    empty.dedup();
    println!("baked {faces} faces in {:?}", start.elapsed());
    empty.sort();
    println!("without faces: {empty:#?}");
    println!("missing: {:?}", session.missing);
}
