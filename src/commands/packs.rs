//! Commands about resource packs, versions of the game and the environment.

use super::{field, message, nothing, path_text, switch, texts, Answer, CommandSystem};
use crate::atlas::AtlasOptions;
use crate::environment::Environment;
use crate::launcher::{GameVersion, Launcher, VersionSource};
use crate::pack_tools::{examples, ToolError};
use crate::pbr::PbrOptions;
use crate::util::json::{json, JsonExt, ObjectExt, Value};
use std::path::Path;

/// Ends a command that has nothing to say if it worked.
pub fn done(result: Result<(), ToolError>) -> Answer {
    result.map_err(|e| e.to_string())?;
    nothing()
}

fn done_with(result: Result<(), ToolError>, text: &str) -> Answer {
    let res = done(result)?;
    message("Done", text);
    Ok(res)
}

pub fn get_active(system: &mut CommandSystem, _: &Value) -> Answer {
    field("resourcePacks", system.app.settings.packs.clone())
}

pub fn get_packs(system: &mut CommandSystem, _: &Value) -> Answer {
    let packs = system.app.session.packs.iter().map(|pack| {
        let info = pack.info();
        json!({
            "uuid": info.id,
            "name": info.id,
            "folder": path_text(&info.folder),
            "folders": pack.folders().iter().map(|f| path_text(f)).collect::<Vec<_>>(),
            "sourceUuids": info.sources,
        })
    });
    field("resourcePacks", packs.collect::<Vec<_>>())
}

pub fn set_active(system: &mut CommandSystem, command: &Value) -> Answer {
    done(system.app.set_active_packs(&texts(command, "resourcePacks"), &system.progress))
}

pub fn reload(system: &mut CommandSystem, _: &Value) -> Answer {
    done(system.app.reload(&system.progress))
}

pub fn resolve_tags(system: &mut CommandSystem, command: &Value) -> Answer {
    let tags = texts(command, "tags").into_iter().map(|tag| {
        let names = Value::from(system.app.session.tags.names_in(&tag).to_vec());
        (tag, names)
    });
    field("tags", Value::Object(tags.collect()))
}

fn version_file(version: &GameVersion) -> String {
    match &version.source {
        VersionSource::File(file) => path_text(file),
        VersionSource::Manifest(url) => url.clone(),
    }
}

pub fn get_minecraft_versions(system: &mut CommandSystem, _: &Value) -> Answer {
    let versions = system.app.launchers.iter().flat_map(Launcher::versions).map(|version| {
        json!({
            "name": version.name,
            "path": version_file(&version),
            "releaseDate": version.released,
            "launcher": version.launcher,
        })
    });
    field("versions", versions.collect::<Vec<_>>())
}

pub fn get_hytale_versions(system: &mut CommandSystem, _: &Value) -> Answer {
    let versions = system.app.launchers.iter().flat_map(Launcher::hytale_versions).map(|version| {
        json!({ "name": version.name, "assetsFile": version_file(&version), "launcher": version.launcher })
    });
    field("versions", versions.collect::<Vec<_>>())
}

pub fn update_base(system: &mut CommandSystem, command: &Value) -> Answer {
    let result = system.app.update_base_pack(command.get_text("version").as_deref(), &system.progress);
    done_with(result, "Base resource pack successfully installed")
}

pub fn update_base_hytale(system: &mut CommandSystem, command: &Value) -> Answer {
    let result = system.app.update_hytale_base_pack(command.get_text("version").as_deref(), &system.progress);
    done_with(result, "Base resource pack successfully installed")
}

pub fn update_builtin_files(system: &mut CommandSystem, _: &Value) -> Answer {
    done_with(
        system.app.update_builtin_files(&system.progress).map(drop),
        "Built in files successfully installed",
    )
}

pub fn extract_mods(system: &mut CommandSystem, command: &Value) -> Answer {
    let folder = command.get_text("modpack").unwrap_or_default();
    let pack = command.get_text("resourcePack").unwrap_or_else(|| "Mods".to_owned());
    done(system.app.install_mods(Path::new(&folder), &pack, &system.progress))
}

pub fn get_examples(system: &mut CommandSystem, _: &Value) -> Answer {
    let packs = examples::list(&system.app.options).map_err(|e| e.to_string())?;
    field("resourcePacks", packs.into_iter().map(|p| p.name).collect::<Vec<_>>())
}

pub fn download_examples(system: &mut CommandSystem, command: &Value) -> Answer {
    done(system.app.download_examples(&texts(command, "resourcePacks"), &system.progress))
}

/// The endings of the textures that are not colours.
fn utility_suffixes(command: &Value, default: Vec<String>) -> Vec<String> {
    match command.get_array("utilityTextures") {
        Some(suffixes) => suffixes.iter().filter_map(JsonExt::text).collect(),
        None => default,
    }
}

pub fn create_atlases(system: &mut CommandSystem, command: &Value) -> Answer {
    let default = AtlasOptions::default();
    let number = |name: &str, default: u32| {
        command.get_i32(name).map_or(default, |v| u32::try_from(v).unwrap_or(0))
    };
    let options = AtlasOptions {
        resource_pack: command.get_text("saveToResourcePack").unwrap_or_default(),
        exclude: texts(command, "excludeTextures"),
        utility_suffixes: utility_suffixes(command, default.utility_suffixes),
        repeats: number("repeats", default.repeats),
        padding: number("padding", default.padding),
    };
    let result = system.app.create_atlases(&texts(command, "resourcePacks"), &options, &system.progress);
    done_with(result.map(drop), "Atlases created successfully")
}

pub fn generate_pbr(system: &mut CommandSystem, command: &Value) -> Answer {
    let options = PbrOptions {
        packs: texts(command, "resourcePacks"),
        pack: command.get_text("saveToResourcePack"),
        utility_suffixes: utility_suffixes(command, PbrOptions::default().utility_suffixes),
    };
    let result = system.app.generate_pbr(&options, &system.progress);
    done_with(result.map(drop), "PBR textures created successfully")
}

pub fn get_environment(system: &mut CommandSystem, command: &Value) -> Answer {
    let settings = system.app.environment.to_json(switch(command, "onlySetInEnvFile"), switch(command, "includeDefaults"));
    field("settings", settings)
}

pub fn set_environment(system: &mut CommandSystem, command: &Value) -> Answer {
    if let Some(settings) = command.get_object("settings") {
        system.app.environment.apply_json(settings);
    }
    if switch(command, "saveToFile") {
        let file = Environment::default_file();
        let result = system.app.environment.save(&file);
        result.map_err(|e| format!("Could not write {}: {e}", file.display()))?;
    }
    nothing()
}
