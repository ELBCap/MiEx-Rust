//! Bakes every state of the blocks in packs. Lists the blocks without faces and the textures that
//! do not exist.
//!
//! `audit <packs folder> <pack...>` looks at all blocks in the first pack.
//! `audit <packs folder> <pack...> --obj <file> <block...>` writes some blocks side by side, such
//! as `mod:lamp[lit=true]`.

use miex::model::baked::BlockPos;
use miex::model::Model;
use miex::nbt::Compound;
use miex::options::AppOptions;
use miex::pack::library::PackLibrary;
use miex::pack::PackData;
use miex::session::Session;
use miex::util::files;
use miex::util::json::{self, JsonExt, ObjectExt, Value};
use miex::util::progress::Progress;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::Path;
use std::sync::Arc;

const DATA_VERSION: i32 = 3955;
const MAX_STATES: usize = 20_000;

type Properties = BTreeMap<String, BTreeSet<String>>;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (args, gallery) = match args.iter().position(|a| a == "--obj") {
        Some(i) => (&args[..i], &args[i + 1..]),
        None => (&args[..], &[][..]),
    };
    let mut options = AppOptions::from_env();
    options.packs = (&args[0]).into();
    let folder = options.packs.join(&args[1]);
    let packs = PackLibrary::scan(&options.packs).resolve(&args[1..]).unwrap();
    let data = PackData::load(Arc::new(options), packs, &Progress::default());
    let session = Session::new(Arc::new(data), None);
    match gallery {
        [file, blocks @ ..] => write_gallery(&session, Path::new(file), blocks),
        [] => audit(&session, &folder),
    }
}

fn models(session: &Session, name: &str, properties: &Compound) -> Vec<Model> {
    let pos = BlockPos::new(1, 2, 3, 0);
    let baked = session.baked_plain(session.blocks.id(session, name, properties, DATA_VERSION), pos);
    let mut models = Vec::new();
    baked.collect_models(session, pos, &mut models);
    models.iter().map(|m| Model::clone(m)).collect()
}

/// The values of all properties that a condition of a blockstate file mentions.
fn collect_condition(condition: &Value, out: &mut Properties) {
    for (key, value) in condition.as_object().into_iter().flatten() {
        match value {
            Value::Array(parts) => parts.iter().for_each(|part| collect_condition(part, out)),
            value => {
                let values = out.entry(key.clone()).or_default();
                values.extend(value.text().iter().flat_map(|v| v.split('|')).map(str::to_owned));
            }
        }
    }
}

fn properties_of(file: &Value) -> Properties {
    let mut res = Properties::new();
    for (key, _) in file.get_object("variants").into_iter().flatten() {
        for (name, value) in key.split(',').filter_map(|p| p.split_once('=')) {
            res.entry(name.to_owned()).or_default().insert(value.to_owned());
        }
    }
    for part in file.get_array("multipart").into_iter().flatten() {
        part.field("when").into_iter().for_each(|when| collect_condition(when, &mut res));
    }
    res
}

/// The values that the conditions of a definition ask for.
fn collect_definition(definition: &Value, out: &mut Properties) {
    for part in definition["handler"].as_array().into_iter().flatten() {
        let condition = part.get_text("condition").unwrap_or_default();
        for comparison in condition.split("thisBlock.state.").skip(1) {
            if let Some((name, value)) = comparison.split_once(" == '") {
                let value = value.split('\'').next().unwrap_or_default();
                out.entry(name.to_owned()).or_default().insert(value.to_owned());
            }
        }
    }
}

fn combinations(properties: &Properties) -> Vec<Vec<(&str, &str)>> {
    let mut res = vec![Vec::new()];
    for (name, values) in properties {
        if res.len() * values.len() > MAX_STATES {
            continue;
        }
        let with = |state: &Vec<_>, value| [&state[..], &[(name.as_str(), value)]].concat();
        res = res.iter().flat_map(|state| values.iter().map(move |v| with(state, v.as_str()))).collect();
    }
    res
}

fn audit(session: &Session, folder: &Path) {
    let (mut blocks, mut empty, mut partly) = (0, Vec::new(), Vec::new());
    let mut textures: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for namespace in files::folders(&folder.join("assets")) {
        for (name, path) in files::walk(&namespace.path.join("blockstates"), &["json"]) {
            let Some(file) = json::read_optional(&path) else { continue };
            let id = format!("{}:{name}", namespace.name);
            let mut properties = properties_of(&file);
            let definition =
                folder.join("builtins").join(&namespace.name).join("blockstates").join(format!("{name}.json"));
            if let Some(definition) = json::read_optional(&definition) {
                collect_definition(&definition, &mut properties);
            }
            let states = combinations(&properties);
            let mut without = Vec::new();
            for state in &states {
                let models = models(session, &id, &state.iter().copied().collect());
                if models.iter().all(|m| m.faces.is_empty()) {
                    without.push(state.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(","));
                }
                for texture in models.iter().flat_map(|m| m.faces.iter().map(|f| m.texture(f.texture))) {
                    if texture.starts_with('#') || session.texture(texture).is_none() {
                        textures.entry(texture.to_owned()).or_default().insert(id.clone());
                    }
                }
            }
            blocks += 1;
            if without.len() == states.len() {
                empty.push(id);
            } else if !without.is_empty() {
                partly.push(format!("{id}: {} of {}, such as {}", without.len(), states.len(), without[0]));
            }
        }
    }
    println!("{blocks} blocks, {} without faces, {} without faces in some states", empty.len(), partly.len());
    empty.iter().for_each(|b| println!("empty {b}"));
    partly.iter().for_each(|b| println!("partly {b}"));
    textures.iter().for_each(|(texture, blocks)| println!("texture {texture} of {blocks:?}"));
}

fn write_gallery(session: &Session, file: &Path, blocks: &[String]) {
    let (mut obj, mut mtl) = ("mtllib gallery.mtl\n".to_owned(), String::new());
    let mut materials: BTreeMap<String, usize> = BTreeMap::new();
    let mut count = 0;
    let columns = (blocks.len() as f32).sqrt().ceil() as usize;
    for (i, block) in blocks.iter().enumerate() {
        let (name, state) = block.trim_end_matches(']').split_once('[').unwrap_or((block, ""));
        let models = models(session, name, &state.split(',').filter_map(|p| p.split_once('=')).collect());
        println!("{block}: {} faces", models.iter().map(|m| m.faces.len()).sum::<usize>());
        let (x, z) = ((i % columns) as f32 * 2.5, (i / columns) as f32 * 2.5);
        for (model, face) in models.iter().flat_map(|m| m.faces.iter().map(move |f| (m, f))) {
            let texture = model.texture(face.texture);
            let color = face.color.unwrap_or([1.0; 3]);
            let next = materials.len();
            let id = *materials.entry(format!("{texture} {color:?}")).or_insert_with(|| {
                writeln!(mtl, "newmtl m{next}\nKd {} {} {}", color[0], color[1], color[2]).unwrap();
                match session.texture(texture).and_then(|p| std::path::absolute(p).ok()) {
                    Some(path) => writeln!(mtl, "map_Kd {0}\nmap_d {0}", path.display()).unwrap(),
                    None => println!("  {texture} does not exist"),
                }
                next
            });
            writeln!(obj, "usemtl m{id}").unwrap();
            for (p, uv) in face.points.iter().zip(&face.uvs) {
                let [px, py, pz] = p.map(|v| v / 16.0);
                writeln!(obj, "v {} {py} {}\nvt {} {}", px + x, pz + z, uv[0] / 16.0, uv[1] / 16.0).unwrap();
            }
            writeln!(obj, "f {0}/{0} {1}/{1} {2}/{2} {3}/{3}", count + 1, count + 2, count + 3, count + 4).unwrap();
            count += 4;
        }
    }
    std::fs::write(file, obj).unwrap();
    std::fs::write(file.with_file_name("gallery.mtl"), mtl).unwrap();
}
