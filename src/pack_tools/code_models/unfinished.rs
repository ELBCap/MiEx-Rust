//! Finds the blocks of a pack whose model files have no shape.

use crate::util::files;
use crate::util::json::{self, JsonExt, Object, ObjectExt, Value};
use crate::util::with_namespace;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::path::Path;

/// How many parents a model can have.
const MAX_PARENTS: usize = 32;

/// The models of the game that have no shape, but which blocks of mods use.
const EMPTY_MODELS: [&str; 15] = [
    "air",
    "banner",
    "barrier",
    "bed",
    "block",
    "chest",
    "conduit",
    "decorated_pot",
    "end_gateway",
    "end_portal",
    "moving_piston",
    "skull",
    "structure_void",
    "template_bed",
    "thin_block",
];
/// The ends of the names of more of them.
const EMPTY_FAMILIES: [&str; 3] = ["_sign", "shulker_box", "_chest"];

/// The names of all blocks with a state for which the files show nothing.
pub fn blocks(folder: &Path) -> Vec<String> {
    let mut files: Vec<(String, std::path::PathBuf)> = Vec::new();
    for namespace in files::folders(&folder.join("assets")) {
        for (path, file) in files::walk(&namespace.path.join("blockstates"), &["json"]) {
            files.push((format!("{}:{path}", namespace.name), file));
        }
    }
    let is_unfinished = |(_, file): &&(String, std::path::PathBuf)| {
        let Some(Value::Object(data)) = json::read_optional(file) else { return false };
        let mut models = Models { folder, known: FxHashMap::default() };
        !models.are_complete(&data)
    };
    let mut res: Vec<String> = files.par_iter().filter(is_unfinished).map(|(name, _)| name.clone()).collect();
    res.sort_unstable();
    res
}

struct Models<'a> {
    folder: &'a Path,
    known: FxHashMap<String, bool>,
}

impl Models<'_> {
    /// Whether all variants of a blockstate file show something.
    fn are_complete(&mut self, data: &Object) -> bool {
        if let Some(variants) = data.get_object("variants") {
            return !variants.is_empty() && variants.values().all(|v| self.any_has_shape(v));
        }
        // Some parts are there for all states in the usual case, so one with a shape is enough.
        data.get_array("multipart").into_iter().flatten().any(|part| self.any_has_shape(&part["apply"]))
    }

    /// Several models for one variant are chosen randomly.
    fn any_has_shape(&mut self, variant: &Value) -> bool {
        match variant {
            Value::Array(models) => models.iter().any(|m| self.any_has_shape(m)),
            variant => variant["model"].text().is_some_and(|name| self.has_shape(&with_namespace(&name))),
        }
    }

    fn has_shape(&mut self, name: &str) -> bool {
        if let Some(known) = self.known.get(name) {
            return *known;
        }
        let res = self.find_shape(name);
        self.known.insert(name.to_owned(), res);
        res
    }

    fn find_shape(&self, name: &str) -> bool {
        let mut name = name.to_owned();
        for _ in 0..MAX_PARENTS {
            let Some((namespace, path)) = name.split_once(':') else { return false };
            let file = self.folder.join("assets").join(namespace).join("models").join(format!("{path}.json"));
            if !file.is_file() {
                // The models of the game are in another pack.
                return namespace == "minecraft"
                    && path.strip_prefix("block/").is_none_or(|name| {
                        !EMPTY_MODELS.contains(&name) && !EMPTY_FAMILIES.iter().any(|end| name.ends_with(end))
                    })
                    && !path.starts_with("builtin/");
            }
            let Some(Value::Object(model)) = json::read_optional(&file) else { return false };
            if let Some(elements) = model.get_array("elements") {
                return !elements.is_empty();
            }
            // Other programs know what to do with these.
            if ["loader", "fabric:type", "model"].iter().any(|key| model.contains_key(*key)) || path.ends_with(".obj") {
                return true;
            }
            match model.get_text("parent") {
                Some(parent) => name = with_namespace(&parent).into(),
                None => return false,
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    #[test]
    fn finds_blocks_without_shape() {
        let folder = std::env::temp_dir().join(format!("miex_unfinished_{}", std::process::id()));
        let write = |path: &str, value: Value| {
            let file = folder.join("assets/mod").join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, value.to_string()).unwrap();
        };
        write("models/block/box.json", json!({ "elements": [{ "from": [0, 0, 0], "to": [16, 16, 16] }] }));
        write("models/block/child.json", json!({ "parent": "mod:block/box" }));
        write("models/block/dust.json", json!({ "textures": { "particle": "block/stone" } }));
        let variants = |model: &str| json!({ "variants": { "": { "model": model } } });
        write("blockstates/full.json", variants("mod:block/child"));
        write("blockstates/dust.json", variants("mod:block/dust"));
        write("blockstates/lost.json", variants("mod:block/lost"));
        write("blockstates/stone.json", variants("block/stone"));
        write("blockstates/parts.json", json!({ "multipart": [{ "apply": { "model": "mod:block/dust" } }] }));
        assert_eq!(blocks(&folder), ["mod:dust", "mod:lost", "mod:parts"]);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
