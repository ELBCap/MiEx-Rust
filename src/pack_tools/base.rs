//! The base packs, which are made from the files of the game.

use super::archive::Installer;
use super::{download, infer, patcher, read_object, write_json, TemporaryFile, ToolError};
use crate::config::Config;
use crate::launcher::{GameVersion, VersionSource};
use crate::options::AppOptions;
use crate::pack::BASE_PACK;
use crate::util::json::{self, json, JsonExt, Object, ObjectExt, Value};
use crate::util::progress::Progress;
use crate::util::{log, with_namespace};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

pub const HYTALE_BASE_PACK: &str = "base_resource_pack_hytale";

/// Whether the pack was made completely. The folder alone does not say that, because the built-in
/// files are installed first.
pub fn is_installed(options: &AppOptions) -> bool {
    options.packs.join(BASE_PACK).join("packInfo.json").is_file()
}

/// Writes all settings that `miex_config.json` of the base pack does not have yet, so that users
/// find everything they can change in there.
pub fn complete_config(options: &AppOptions, progress: &Progress) -> Result<(), ToolError> {
    let folder = options.packs.join(BASE_PACK);
    std::fs::create_dir_all(&folder)
        .map_err(|e| ToolError::new(format_args!("Could not create {}", folder.display()), e))?;
    let file = folder.join("miex_config.json");
    let is_new = !file.is_file();
    let mut root = read_object(&file)?;
    let defaults = json::read_optional(&folder.join("miex_config_defaults.json"));
    if add_missing(&mut root, defaults.as_ref().unwrap_or(&Value::Null)) {
        write_json(&file, &Value::Object(root))?;
    }
    if is_new && is_installed(options) {
        infer::infer_config(options, &folder, false, progress)?;
    }
    Ok(())
}

/// Returns whether something was missing.
fn add_missing(root: &mut Object, defaults: &Value) -> bool {
    let len = root.len();
    let mut add = |key: &str, value: &dyn Fn() -> Value| {
        if !root.contains_key(key) {
            root.insert(key.to_owned(), value());
        }
    };
    for key in Config::list_names() {
        add(key, &|| match defaults.get_array(key) {
            Some(names) => names.iter().filter_map(JsonExt::text).map(|n| with_namespace(&n)).collect(),
            None if *key == "exportEntityAsBlocks" => crate::config::ENTITIES_AS_BLOCKS.iter().copied().collect(),
            None => Value::Array(Vec::new()),
        });
    }
    add("lodPriority", &|| {
        let priorities = defaults.get_object("lodPriority").into_iter().flatten();
        Value::Object(priorities.map(|(name, priority)| (with_namespace(name), priority.clone())).collect())
    });
    for (key, value) in Config::default().values_to_json() {
        add(&key, &|| defaults.field(&key).unwrap_or(&value).clone());
    }
    root.len() > len
}

/// Creates the base pack, or replaces the files of the game in it with those of another version.
pub fn update(options: &AppOptions, version: &GameVersion, progress: &Progress) -> Result<(), ToolError> {
    log::info(format_args!("Installing {BASE_PACK} from {}", version.name));
    progress.begin("Updating the base resource pack", 0);
    let downloaded;
    let jar: &Path = match &version.source {
        VersionSource::File(file) => file,
        VersionSource::Manifest(_) => {
            downloaded = download_version(options, version, progress)?;
            &downloaded.0
        }
    };
    let world_version = read_world_version(jar)
        .map_err(|e| ToolError::new(format_args!("{} is not a version of Minecraft", jar.display()), e))?;
    complete_config(options, progress)?;
    let folder = options.packs.join(BASE_PACK);
    let mut installer = Installer::new(&folder);
    installer.add_archive(jar, |name| Some(name).filter(|n| n.starts_with("assets/") || n.starts_with("data/")));
    progress.begin("Updating the base resource pack", 0);
    installer.run(progress)?;
    patcher::apply_patches(&folder)?;
    infer::infer_config(options, &folder, false, progress)?;
    write_json(&folder.join("packInfo.json"), &json!({ "version": version.name, "worldVersion": world_version }))?;
    progress.finish();
    log::info(format_args!("{BASE_PACK} was updated successfully"));
    Ok(())
}

fn download_version(options: &AppOptions, version: &GameVersion, progress: &Progress) -> Result<TemporaryFile, ToolError> {
    if options.offline {
        return Err(ToolError::Failed(format!("Cannot download {} in offline mode", version.name)));
    }
    let failed = |e| ToolError::new(format_args!("Could not download {}", version.name), e);
    let Some(client) = version.client_download().map_err(failed)? else {
        return Err(ToolError::Failed(format!("{} cannot be downloaded", version.name)));
    };
    progress.begin(format!("Downloading Minecraft {}", version.name), 0);
    let data = download(options, &client.url, 1 << 30, progress)?;
    if client.sha1.is_some_and(|sha1| sha1_smol::Sha1::from(&data).digest().to_string() != sha1) {
        return Err(ToolError::Failed(format!("The download of Minecraft {} is damaged", version.name)));
    }
    TemporaryFile::new("client.jar", &data)
}

/// The number that worlds are marked with. Versions before 1.14 do not have it in the jar.
fn read_world_version(jar: &Path) -> Result<i32, Box<dyn std::error::Error>> {
    let mut archive = zip::ZipArchive::new(BufReader::new(File::open(jar)?))?;
    let Ok(file) = archive.by_name("version.json") else { return Ok(0) };
    let mut data = Vec::new();
    file.take(1 << 20).read_to_end(&mut data)?;
    Ok(json::parse_bytes(&data)?.get_i32("world_version").unwrap_or(0))
}

/// The folders of `Assets.zip` that matter for blocks, items and entities.
const HYTALE_FOLDERS: [&str; 13] = [
    "Common/Blocks/",
    "Common/BlockTextures/",
    "Common/Characters/",
    "Common/Cosmetics/",
    "Common/Items/",
    "Common/NPC/",
    "Common/Resources/",
    "Common/TintGradients/",
    "Server/BlockTypeList/",
    "Server/Entity/",
    "Server/Environments/",
    "Server/Item/",
    "Server/Models/",
];

fn is_used_by_hytale_pack(name: &str) -> bool {
    name.starts_with("manifest") || HYTALE_FOLDERS.iter().any(|f| name.starts_with(f))
}

/// Creates or updates the base pack for worlds of Hytale.
pub fn update_hytale(options: &AppOptions, version: &GameVersion, progress: &Progress) -> Result<(), ToolError> {
    let VersionSource::File(assets) = &version.source else {
        return Err(ToolError::Failed(format!("Hytale {} is not installed", version.name)));
    };
    log::info(format_args!("Installing {HYTALE_BASE_PACK} from {}", assets.display()));
    progress.begin("Updating the Hytale base resource pack", 0);
    let folder = options.packs.join(HYTALE_BASE_PACK);
    let mut installer = Installer::new(&folder);
    installer.add_archive(assets, |name| Some(name).filter(|n| is_used_by_hytale_pack(n)));
    if installer.is_empty() {
        return Err(ToolError::Failed(format!("{} does not have the files of Hytale", assets.display())));
    }
    installer.run(progress)?;
    infer::infer_config(options, &folder, false, progress)?;
    progress.finish();
    log::info(format_args!("{HYTALE_BASE_PACK} was updated successfully"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completes_the_config() {
        let defaults = json!({ "liquid": ["water"], "lodPriority": { "dirt": 2 }, "chunkSize": 8 });
        let mut root = json!({ "chunkSize": 4, "waterlogged": [] });
        let root = root.as_object_mut().unwrap();
        assert!(add_missing(root, &defaults));
        assert_eq!(root["liquid"], json!(["minecraft:water"]));
        assert_eq!(root["lodPriority"], json!({ "minecraft:dirt": 2 }));
        assert_eq!(root["chunkSize"], 4);
        assert_eq!(root["fgFullnessThreshold"].to_string(), "0.15");
        assert_eq!(root["renderGamut"], "ACEScg");
        assert!(!add_missing(root, &defaults));
    }

    #[test]
    fn selects_the_files_of_hytale() {
        assert!(is_used_by_hytale_pack("Common/Blocks/a.png") && is_used_by_hytale_pack("manifest.json"));
        assert!(!is_used_by_hytale_pack("Common/Sounds/a.ogg"));
    }
}
