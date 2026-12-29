//! Draws a map of a world into an image.
//!
//! `map <packs folder> <world> <min x> <min z> <max x> <max z> <image> [pack...]`

use miex::image::Image;
use miex::map::{HeightRange, MapRenderer, TILE_PIXELS};
use miex::options::AppOptions;
use miex::pack::library::PackLibrary;
use miex::pack::PackData;
use miex::session::Session;
use miex::util::progress::Progress;
use miex::world::{open_world, World};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut options = AppOptions::from_env();
    options.packs = (&args[0]).into();
    let packs = PackLibrary::scan(&options.packs).resolve(&args[7..]).unwrap();
    let data = PackData::load(Arc::new(options), packs, &Progress::default());
    let source = open_world(Path::new(&args[1])).unwrap();
    let dimension = source.dimensions()[0].clone();
    let world = World::open(Path::new(&args[1]), source, &dimension).unwrap();
    let session = Arc::new(Session::new(Arc::new(data), Some(world)));
    let renderer = MapRenderer::new(session, HeightRange { min_y: -64, max_y: 320 });

    let bounds: Vec<i32> = args[2..6].iter().map(|a| a.parse::<i32>().unwrap() >> 8).collect();
    let tiles: Vec<_> = (bounds[1]..=bounds[3]).flat_map(|z| (bounds[0]..=bounds[2]).map(move |x| (x, z))).collect();
    let start = Instant::now();
    let images = renderer.render_all(&tiles);
    println!("{} tiles in {:?}", tiles.len(), start.elapsed());
    let width = (bounds[2] - bounds[0] + 1) as usize * TILE_PIXELS;
    let height = (bounds[3] - bounds[1] + 1) as usize * TILE_PIXELS;
    let mut image = Image::new(width as u32, height as u32);
    for ((x, z), pixels) in tiles.iter().zip(images) {
        let origin = (z - bounds[1]) as usize * TILE_PIXELS * width + (x - bounds[0]) as usize * TILE_PIXELS;
        for (row, line) in pixels.into_iter().flat_map(|p| p.chunks(TILE_PIXELS).map(<[_]>::to_vec).collect::<Vec<_>>()).enumerate() {
            image.pixels[origin + row * width..][..TILE_PIXELS].copy_from_slice(&line);
        }
    }
    image.write(Path::new(&args[6])).unwrap();
}
