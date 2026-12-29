//! Lets other programs control this one, with commands from the command line, files and stdin.
//!
//! The answer to a command is a line that starts with `[COMMAND]`, followed by JSON. Messages
//! that are meant for the user start with `[MSG]`.

mod input;
mod models;
mod packs;
mod world;

use crate::app::{App, WorldPacks};
use crate::options::AppOptions;
use crate::util::json::{self, json, JsonExt, Object, ObjectExt, Value};
use crate::util::log;
use crate::util::progress::Progress;
use std::io::{BufRead, Write};
use std::path::Path;

/// Files can contain commands that execute files.
const MAX_DEPTH: usize = 32;

/// The fields of the answer, or what went wrong.
type Answer = Result<Object, String>;
type Command = fn(&mut CommandSystem, &Value) -> Answer;

const COMMANDS: &[(&str, Command)] = &[
    ("applyExportSettings", world::apply_export_settings),
    ("chunkPreview", models::chunk_preview),
    ("createAtlases", packs::create_atlases),
    ("downloadExampleResourcePacks", packs::download_examples),
    ("executeFile", execute_file),
    ("export", world::export),
    ("extractModResourcePack", packs::extract_mods),
    ("getActiveResourcePacks", packs::get_active),
    ("getBakedBlockstate", models::get_baked_block_state),
    ("getBiome", world::get_biome),
    ("getBlock", world::get_block),
    ("getChunk", world::get_chunk),
    ("getEntityModel", models::get_entity_model),
    ("getEnvironmentSettings", packs::get_environment),
    ("getExampleResourcePacks", packs::get_examples),
    ("getExportSettings", world::get_export_settings),
    ("getHytaleVersions", packs::get_hytale_versions),
    ("getItemModel", models::get_item_model),
    ("getMinecraftVersions", packs::get_minecraft_versions),
    ("getModel", models::get_model),
    ("getResourcePacks", packs::get_packs),
    ("getWorld", world::get_world),
    ("getWorlds", world::get_worlds),
    ("loadDimension", world::load_dimension),
    ("loadWorld", world::load_world),
    ("pbrGenerator", packs::generate_pbr),
    ("quit", quit),
    ("reloadResourcePacks", packs::reload),
    ("resolveTags", packs::resolve_tags),
    ("setActiveResourcePacks", packs::set_active),
    ("setEnvironmentSettings", packs::set_environment),
    ("updateBaseResourcePack", packs::update_base),
    ("updateBaseResourcePackHytale", packs::update_base_hytale),
    ("updateBuiltInFiles", packs::update_builtin_files),
];

struct CommandSystem {
    app: App,
    progress: Progress,
    quit: bool,
    depth: usize,
}

/// Runs the commands from the options, and after that those from stdin if the options say so.
pub fn run(options: AppOptions) {
    let (world, command, file) = (options.world.clone(), options.command.clone(), options.command_file.clone());
    let read_stdin = options.command_stdin;
    let progress = Progress::default();
    let mut system = CommandSystem { app: App::start(options, &progress), progress, quit: false, depth: 0 };
    if let Some(world) = world {
        let folder = system.app.find_world(&world.to_string_lossy());
        if let Err(e) = system.app.load_world(&folder, &WorldPacks::Ignore, &system.progress) {
            message("Error", &e.to_string());
        }
    }
    if let Some(command) = command {
        system.run_text(&command);
    }
    if let Some(file) = file {
        if let Err(e) = system.run_file(&file) {
            answer(Err(e));
        }
    }
    print_line("[INITIALISED]");
    if read_stdin {
        system.run_stdin();
    }
}

/// Writes a line at once, so that lines of other threads cannot end up inside.
fn print_line(line: &str) {
    let mut out = std::io::stdout().lock();
    // Whoever started this program may have stopped listening.
    let _ = out.write_all(format!("{line}\n").as_bytes()).and_then(|()| out.flush());
}

fn message(title: &str, text: &str) {
    print_line(&format!("[MSG] {title}: {}", text.replace('\n', " ")));
}

fn answer(answer: Answer) {
    let mut res = Object::new();
    match answer {
        Ok(fields) => {
            res.insert("status".into(), "success".into());
            res.extend(fields);
        }
        Err(error) => {
            message("Error", &error);
            res.insert("status".into(), "error".into());
            res.insert("error".into(), error.into());
            res.insert("stacktrace".into(), json!([]));
        }
    }
    print_line(&format!("[COMMAND] {}", Value::Object(res)));
}

impl CommandSystem {
    fn run_stdin(&mut self) {
        let mut input = std::io::stdin().lock();
        let mut line = Vec::new();
        while !self.quit {
            line.clear();
            match input.read_until(b'\n', &mut line) {
                Ok(0) => return,
                Ok(_) => {
                    let line = String::from_utf8_lossy(&line);
                    if !line.trim().is_empty() {
                        self.run_text(line.trim());
                    }
                }
                Err(e) => {
                    log::error(format_args!("Could not read the next command: {e}"));
                    return;
                }
            }
        }
    }

    fn run_text(&mut self, text: &str) {
        match input::parse(text) {
            Ok(command) => self.run(&command),
            Err(e) => answer(Err(e)),
        }
    }

    fn run_file(&mut self, file: &Path) -> Result<(), String> {
        if !file.is_file() {
            return Err(format!("The file {} does not exist", file.display()));
        }
        let commands = json::read(file).map_err(|e| format!("Could not read {}: {e}", file.display()))?;
        if self.depth >= MAX_DEPTH {
            return Err(format!("{} executes itself", file.display()));
        }
        self.depth += 1;
        self.run(&commands);
        self.depth -= 1;
        Ok(())
    }

    /// Runs one command or a list of them.
    fn run(&mut self, command: &Value) {
        match command {
            Value::Array(commands) => commands.iter().for_each(|c| self.run(c)),
            Value::String(text) => self.run_text(text),
            Value::Object(_) => answer(self.execute(command)),
            _ => answer(Err("A command has to be an object or a text".to_owned())),
        }
    }

    fn execute(&mut self, command: &Value) -> Answer {
        let name = command.get_text("command").unwrap_or_default();
        match COMMANDS.iter().find(|(n, _)| *n == name) {
            Some((_, run)) => run(self, command),
            None => Err(format!("Command {name} not found")),
        }
    }
}

fn execute_file(system: &mut CommandSystem, command: &Value) -> Answer {
    system.run_file(Path::new(&command.get_text("path").unwrap_or_default()))?;
    nothing()
}

fn quit(system: &mut CommandSystem, _: &Value) -> Answer {
    system.quit = true;
    nothing()
}

fn nothing() -> Answer {
    Ok(Object::new())
}

/// An answer with a single field.
fn field(name: &str, value: impl Into<Value>) -> Answer {
    Ok(Object::from_iter([(name.to_owned(), value.into())]))
}

/// The items of a list in a command, or none if it is missing.
fn list<'a>(command: &'a Value, name: &str) -> &'a [Value] {
    command.get_array(name).map_or(&[], |v| v.as_slice())
}

fn texts(command: &Value, name: &str) -> Vec<String> {
    list(command, name).iter().filter_map(JsonExt::text).collect()
}

fn switch(command: &Value, name: &str) -> bool {
    command.get_bool(name).unwrap_or(false)
}

fn position(value: &Value) -> [i32; 3] {
    ["x", "y", "z"].map(|axis| value.get_i32(axis).unwrap_or(0))
}

/// A path as the system writes it.
fn path_text(path: &Path) -> String {
    path.components().collect::<std::path::PathBuf>().to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn works_without_a_world() {
        let folder = std::env::temp_dir().join(format!("miex_commands_{}", std::process::id()));
        for pack in ["base_resource_pack", "Mine"] {
            std::fs::create_dir_all(folder.join(pack)).unwrap();
            std::fs::write(folder.join(pack).join("packInfo.json"), "{}").unwrap();
        }
        let mut options = AppOptions::from_environment(&Default::default());
        options.packs.clone_from(&folder);
        options.offline = true;
        let progress = Progress::default();
        let mut system = CommandSystem { app: App::start(options, &progress), progress, quit: false, depth: 0 };

        let active = |system: &mut CommandSystem| get(system, json!({ "command": "getActiveResourcePacks" }));
        fn get(system: &mut CommandSystem, command: Value) -> Value {
            Value::Object(system.execute(&command).unwrap())
        }
        assert_eq!(active(&mut system), json!({ "resourcePacks": ["base_resource_pack"] }));
        get(&mut system, json!({ "command": "setActiveResourcePacks", "resourcePacks": ["Mine"] }));
        assert_eq!(active(&mut system), json!({ "resourcePacks": ["Mine", "base_resource_pack"] }));

        let settings = json!({
            "chunkSize": 4, "world": "C:/other", "resourcePacks": [],
            "exportRegions": { "Region 1": null, "House": { "maxX": 5 } },
        });
        get(&mut system, json!({ "command": "applyExportSettings", "settings": settings }));
        let settings = &get(&mut system, json!({ "command": "getExportSettings" }))["settings"];
        assert_eq!(settings["chunkSize"], 4);
        assert_eq!((&settings["world"], &settings["exportRegions"]["House"]["maxX"]), (&json!(""), &json!(5)));
        assert_eq!(settings["exportRegions"].as_object().unwrap().len(), 1);
        assert_eq!(settings["resourcePacks"], json!(["base_resource_pack"]));

        assert_eq!(get(&mut system, json!({ "command": "getWorld" })), json!({ "world": {} }));
        assert!(system.execute(&json!({ "command": "export", "path": "x" })).is_err());
        assert!(system.execute(&json!({ "command": "loadWorld", "world": folder.to_string_lossy() })).is_err());
        assert!(system.execute(&json!({ "command": "nothing" })).is_err());

        let file = folder.join("commands.json");
        std::fs::write(&file, json!([{ "command": "quit" }]).to_string()).unwrap();
        get(&mut system, json!({ "command": "executeFile", "path": file.to_string_lossy() }));
        assert!(system.quit);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
