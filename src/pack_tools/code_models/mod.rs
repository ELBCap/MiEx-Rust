//! Rebuilds the shapes of blocks that mods draw with code instead of model files.

mod animation;
mod class_path;
mod classfile;
mod discover;
mod game;
mod gecko;
mod java;
mod joml;
mod library;
mod names;
mod output;
mod run;
mod shapes;
#[cfg(test)]
mod testing;
mod unfinished;
mod value;
mod vanilla;
mod vanilla_models;
mod vanilla_renderers;
mod vm;

use super::ToolError;
use crate::options::AppOptions;
use crate::util::progress::Progress;
use crate::util::{files, log};
use class_path::ClassPath;
use discover::Outcome;
use output::{Look, Shape};
use rustc_hash::{FxHashMap, FxHashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use value::Value;
use vm::Vm;

/// The programs of mods call each other deeply.
const STACK_SIZE: usize = 256 << 20;
/// How many states of a block are drawn at most.
const MAX_STATES: usize = 1024;

/// What became of the blocks without a model.
#[derive(Default)]
struct Summary {
    rebuilt: usize,
    /// The names of blocks with the reasons why they are not complete.
    problems: Vec<(String, String)>,
    /// Blocks that the mods never register, for example because they need yet another mod.
    unknown: Vec<String>,
}

/// Adds definitions for the blocks in a pack that have no shape in their model files. `mods` are
/// the archives that the pack was made of.
pub fn rebuild(options: &AppOptions, folder: &Path, mods: &[PathBuf], progress: &Progress) -> Result<(), ToolError> {
    let blocks = unfinished::blocks(folder);
    if blocks.is_empty() || mods.is_empty() {
        return Ok(());
    }
    progress.begin("Rebuilding blocks from the code of mods".to_owned(), blocks.len() as u64);
    let run = || Rebuilder::new(options, folder, mods, &blocks).run(progress);
    let result = std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(STACK_SIZE).spawn_scoped(scope, run);
        thread.map(|t| t.join())
    });
    let summary = match result {
        Ok(Ok(summary)) => summary?,
        // The rest of the pack is usable without it.
        _ => {
            log::warn("The code of the mods could not be followed");
            return Ok(());
        }
    };
    if summary.rebuilt > 0 {
        log::info(format_args!("Rebuilt {} blocks from the code of the mods", summary.rebuilt));
    }
    if !summary.unknown.is_empty() {
        let names = summary.unknown.join(", ");
        log::info(format_args!("Found no code that creates these blocks, so only their files are used: {names}"));
    }
    if !summary.problems.is_empty() {
        let names: Vec<String> = summary.problems.iter().map(|(name, reason)| format!("{name} ({reason})")).collect();
        log::warn(format_args!("These blocks could not be rebuilt completely: {}", names.join(", ")));
    }
    Ok(())
}

struct Rebuilder<'a> {
    folder: &'a Path,
    blocks: &'a [String],
    vm: Vm,
    textures: Textures,
    /// The objects that draw block entities by what creates them.
    renderers: FxHashMap<value::Ref, Value>,
}

impl<'a> Rebuilder<'a> {
    fn new(options: &AppOptions, folder: &'a Path, mods: &[PathBuf], blocks: &'a [String]) -> Self {
        let vm = Vm::new(ClassPath::open(mods), Default::default());
        Self { folder, blocks, vm, textures: Textures::new(options, folder), renderers: FxHashMap::default() }
    }

    fn run(mut self, progress: &Progress) -> Result<Summary, ToolError> {
        let namespaces: FxHashSet<&str> = self.blocks.iter().filter_map(|b| b.split(':').next()).collect();
        let is_needed = |jar: &&Rc<class_path::Jar>| {
            let namespace =
                |file: &str| file.strip_prefix("assets/")?.split_once("/blockstates/").map(|(n, _)| n.to_owned());
            jar.files().filter_map(namespace).any(|n| namespaces.contains(&*n))
        };
        let jars: Vec<_> = self.vm.class_path.jars.iter().filter(is_needed).cloned().collect();
        self.vm.start_mods(&jars);
        let mut summary = Summary::default();
        for id in self.blocks {
            super::check_cancelled(progress)?;
            progress.advance(1);
            let Some(block) = self.vm.block(id) else {
                summary.unknown.push(id.clone());
                continue;
            };
            match self.rebuild_block(id, block)? {
                (true, None) => summary.rebuilt += 1,
                (is_rebuilt, Some(problem)) => {
                    summary.rebuilt += usize::from(is_rebuilt);
                    summary.problems.push((id.clone(), problem));
                }
                (false, None) => {}
            }
        }
        Ok(summary)
    }

    /// Returns whether there is something to see and what is missing.
    fn rebuild_block(&mut self, id: &str, block: value::Ref) -> Result<(bool, Option<String>), ToolError> {
        let mut looks = Vec::new();
        let (mut problem, mut is_drawn) = (None, false);
        for state in self.vm.all_states(block, MAX_STATES) {
            let outcome = self.vm.draw_state(Value::Ref(state), &mut self.renderers);
            let Outcome { drawings, shows_model, has_renderer, problem: new_problem } = outcome;
            is_drawn |= has_renderer;
            problem = problem.or(new_problem);
            let mut shape = Shape::new(&self.vm, &drawings);
            self.textures.add_from_mods(&self.vm.class_path, shape.textures());
            shape.rename_textures(&self.textures.find_missing(shape.textures()));
            let missing = shape.textures().find(|t| !t.starts_with("minecraft:") && !self.textures.exists(t));
            problem = problem.or(missing.map(|t| format!("the texture {t} is missing")));
            looks.push(Look {
                properties: self.vm.state_names(state),
                shows_model: shows_model || shape.is_empty(),
                shape,
            });
        }
        let Some(definition) = output::definition(id, &looks) else {
            let nothing = is_drawn.then(|| "its code draws nothing".to_owned());
            return Ok((false, problem.or(nothing)));
        };
        let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
        let file = self.folder.join("builtins").join(namespace).join("blockstates").join(format!("{path}.json"));
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).map_err(|e| ToolError::new("Could not create a folder", e))?;
        }
        // Not indented, because most of it is numbers.
        std::fs::write(&file, definition.to_string())
            .map_err(|e| ToolError::new(format_args!("Could not write {}", file.display()), e))?;
        Ok((true, problem))
    }
}

/// Finds the files of textures.
struct Textures {
    folders: Vec<PathBuf>,
    /// The names of all textures of the pack by the last part of the name.
    by_file: FxHashMap<String, Vec<String>>,
}

impl Textures {
    fn new(options: &AppOptions, folder: &Path) -> Self {
        let mut by_file: FxHashMap<String, Vec<String>> = FxHashMap::default();
        for namespace in files::folders(&folder.join("assets")) {
            for (path, _) in files::walk(&namespace.path.join("textures"), &["png"]) {
                let file = path.rsplit('/').next().unwrap_or(&path).to_owned();
                by_file.entry(file).or_default().push(format!("{}:{path}", namespace.name));
            }
        }
        Self { folders: vec![folder.to_owned(), options.packs.join("base_resource_pack")], by_file }
    }

    fn exists(&self, name: &str) -> bool {
        let (namespace, path) = name.split_once(':').unwrap_or(("minecraft", name));
        self.folders
            .iter()
            .any(|f| f.join("assets").join(namespace).join("textures").join(format!("{path}.png")).is_file())
    }

    /// Copies textures that mods keep outside of the usual folder into it.
    fn add_from_mods<'n>(&self, mods: &ClassPath, names: impl Iterator<Item = &'n Rc<str>>) {
        for name in names.filter(|name| !self.exists(name)) {
            let Some((namespace, path)) = name.split_once(':') else { continue };
            let is_plain =
                |part: &str| !part.is_empty() && !part.contains(['\\', ':']) && part.chars().any(|c| c != '.');
            if !is_plain(namespace) || namespace.contains('/') || !path.split('/').all(is_plain) {
                continue;
            }
            let Some(data) = mods.file(&format!("assets/{namespace}/{path}.png")) else { continue };
            let file = self.folders[0].join("assets").join(namespace).join("textures").join(format!("{path}.png"));
            let result =
                file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, data));
            if let Err(e) = result {
                log::warn(format_args!("Could not write {}: {e}", file.display()));
            }
        }
    }

    /// Other names for textures that do not exist. Some mods moved a file and forgot the code.
    fn find_missing<'n>(&self, names: impl Iterator<Item = &'n Rc<str>>) -> FxHashMap<Rc<str>, Rc<str>> {
        let mut res = FxHashMap::default();
        for name in names {
            if res.contains_key(name) || self.exists(name) {
                continue;
            }
            let namespace = name.split(':').next().unwrap_or_default();
            let file = name.rsplit(['/', ':']).next().unwrap_or_default();
            let options = self.by_file.get(file).into_iter().flatten();
            let mut options = options.filter(|o| o.split(':').next() == Some(namespace));
            // Only if there is no doubt.
            if let (Some(only), None) = (options.next(), options.next()) {
                res.insert(name.clone(), only.as_str().into());
            }
        }
        res
    }
}
