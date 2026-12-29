//! Exports with settings from a JSON file or from an earlier export, and prints how long it took.
//!
//! `export <packs folder> <world> <settings.json | export.miex> <output>`

use miex::export::settings::ExportSettings;
use miex::export::{export, read_settings};
use miex::options::AppOptions;
use miex::pack::library::PackLibrary;
use miex::pack::PackData;
use miex::session::Session;
use miex::util::json;
use miex::util::progress::Progress;
use miex::world::{open_world, World};
use std::error::Error;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [packs, folder, settings, output] = args.as_slice() else {
        return Err("usage: export <packs folder> <world> <settings.json | export.miex> <output>".into());
    };
    let start = Instant::now();
    let settings_file = Path::new(settings);
    let settings = if settings_file.extension().is_some_and(|e| e == "json") {
        let mut settings = ExportSettings::default();
        settings.apply_json(&json::read(settings_file)?);
        settings
    } else {
        read_settings(settings_file)?
    };
    let mut options = AppOptions::from_env();
    options.packs = packs.into();
    let library = PackLibrary::scan(&options.packs);
    let packs = library.resolve(&settings.packs)?;
    let progress = Progress::default();
    let data = PackData::load(Arc::new(options), packs, &progress);
    println!("packs  {:?}", start.elapsed());

    let folder = Path::new(folder);
    let source = open_world(folder)?;
    let dimensions = source.dimensions();
    let dimension = dimensions.iter().find(|d| **d == settings.dimension).or(dimensions.first());
    let dimension = dimension.ok_or("the world has no dimensions")?.clone();
    let session = Session::new(Arc::new(data), Some(World::open(folder, source, &dimension)?));
    println!("world  {:?}", start.elapsed());

    let export_start = Instant::now();
    let report = export(&session, &settings, Path::new(output), &progress)?;
    println!("export {:?}", export_start.elapsed());
    println!("total  {:?}", start.elapsed());
    for (kind, names) in report.missing {
        println!("missing {kind}: {}", names.join(", "));
    }
    Ok(())
}
