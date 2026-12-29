//! Converts the intermediate files of an export to USD. For testing and profiling.
//!
//! `convert <packs folder> <main .miex> <out.usd> [pack...]`

use miex::export::usd;
use miex::options::AppOptions;
use miex::pack::library::PackLibrary;
use miex::pack::PackData;
use miex::session::Session;
use miex::util::log;
use miex::util::progress::Progress;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut options = AppOptions::from_env();
    options.apply_args(["-rpdir".to_owned(), args[0].clone()]).unwrap();
    let packs = PackLibrary::scan(&options.packs).resolve(&args[3..]).unwrap();
    let start = Instant::now();
    let data = PackData::load(Arc::new(options), packs, &Progress::default());
    println!("loaded packs in {:?}", start.elapsed());
    let session = Session::new(Arc::new(data), None);
    let start = Instant::now();
    let result = usd::convert(&session, Path::new(&args[1]), Path::new(&args[2]), &Progress::default());
    println!("converted in {:?}", start.elapsed());
    for entry in log::entries() {
        println!("{:?}: {}", entry.level, entry.text);
    }
    result.unwrap();
}
