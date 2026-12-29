//! `miex_patches.json`: changes that every version of the base pack needs.

use super::archive::safe_path;
use super::ToolError;
use crate::util::json::{self, ObjectExt, Value};
use crate::util::{files, log};
use std::path::{Path, PathBuf};

/// Problems with single patches are only logged, because they usually mean that the version of
/// the game does not have the file.
pub fn apply_patches(pack: &Path) -> Result<(), ToolError> {
    let Some(patches) = json::read_optional(&pack.join("miex_patches.json")) else { return Ok(()) };
    for patch in patches.as_array().into_iter().flatten() {
        match patch.get_text("type").as_deref() {
            Some("copy") => copy(pack, patch)?,
            Some("patch_json") => patch_json(pack, patch)?,
            other => log::warn(format_args!("Unknown type of patch: {other:?}")),
        }
    }
    Ok(())
}

/// The files that match a path, which can have one `*` in the name of the file, and the part of
/// each name that the `*` stands for.
fn find_files(pack: &Path, pattern: &str) -> Vec<(PathBuf, String)> {
    let (folder, name) = pattern.rsplit_once('/').unwrap_or(("", pattern));
    let safe = |path: &str| path.is_empty() || safe_path(path).is_some();
    if !safe(folder) || !safe(&name.replace('*', "x")) {
        log::warn(format_args!("Invalid path in a patch: {pattern}"));
        return Vec::new();
    }
    let folder = pack.join(folder);
    let Some((start, end)) = name.split_once('*') else {
        return Some((folder.join(name), String::new())).filter(|(file, _)| file.is_file()).into_iter().collect();
    };
    let matching = |file: files::FolderEntry| {
        let part = file.name.strip_prefix(start)?.strip_suffix(end)?.to_owned();
        Some((file.path, part))
    };
    files::files(&folder).into_iter().filter_map(matching).collect()
}

fn copy(pack: &Path, patch: &Value) -> Result<(), ToolError> {
    let (Some(source), Some(target)) = (patch.get_text("src"), patch.get_text("dst")) else { return Ok(()) };
    for (file, part) in find_files(pack, &source) {
        let Some(target) = safe_path(&target.replacen('*', &part, 1)).map(|t| pack.join(t)) else {
            log::warn(format_args!("Invalid path in a patch: {target}"));
            continue;
        };
        let copy = || {
            std::fs::create_dir_all(target.parent().unwrap_or(pack))?;
            std::fs::copy(&file, &target)
        };
        copy().map_err(|e| ToolError::new(format_args!("Could not write {}", target.display()), e))?;
    }
    Ok(())
}

fn patch_json(pack: &Path, patch: &Value) -> Result<(), ToolError> {
    let Some(pattern) = patch.get_text("file") else { return Ok(()) };
    for (file, _) in find_files(pack, &pattern) {
        let mut root = match json::read(&file) {
            Ok(root) => root,
            Err(e) => {
                log::warn(format_args!("Could not patch {}: {e}", file.display()));
                continue;
            }
        };
        for change in patch.get_array("patches").into_iter().flatten() {
            let parent = find_parent(&mut root, &change.get_text("parent").unwrap_or_default());
            if let Some(data) = change.field("set") {
                change_values(parent, data, true);
            } else if let Some(data) = change.field("add") {
                change_values(parent, data, false);
            }
        }
        super::write_json(&file, &root)?;
    }
    Ok(())
}

/// Follows a path such as `elements/[0]/faces`. Parts that do not exist are ignored.
fn find_parent<'a>(root: &'a mut Value, path: &str) -> &'a mut Value {
    let mut value = root;
    for part in path.split('/').filter(|p| !p.is_empty()) {
        let exists = match &*value {
            Value::Object(object) => object.contains_key(part),
            Value::Array(items) => index(part) < items.len(),
            _ => false,
        };
        if exists {
            value = match value {
                Value::Array(items) => &mut items[index(part)],
                object => &mut object[part],
            };
        }
    }
    value
}

fn index(part: &str) -> usize {
    part.trim_start_matches('[').trim_end_matches(']').parse().unwrap_or(0)
}

fn change_values(parent: &mut Value, data: &Value, replace: bool) {
    match (parent, data) {
        (Value::Array(items), Value::Array(data)) => {
            if replace {
                items.clear();
            }
            items.extend(data.iter().cloned());
        }
        (Value::Object(object), Value::Object(data)) => {
            if replace {
                object.clear();
            }
            object.extend(data.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    #[test]
    fn patches_files() {
        let pack = std::env::temp_dir().join("miex_patch_test");
        std::fs::create_dir_all(pack.join("models")).unwrap();
        json::write_pretty(&pack.join("models/bell_a.json"), &json!({ "faces": [{ "uv": [1] }], "textures": { "a": 1 } })).unwrap();
        let patches = json!([
            { "type": "copy", "src": "models/bell_*.json", "dst": "copies/*/x.json" },
            { "type": "copy", "src": "models/bell_*.json", "dst": "../*.json" },
            { "type": "patch_json", "file": "models/bell_*.json", "patches": [
                { "parent": "faces/[0]/uv", "set": [2, 3] },
                { "parent": "textures", "add": { "b": 2 } },
                { "parent": "textures", "add": ["wrong type"] },
            ] },
        ]);
        json::write_pretty(&pack.join("miex_patches.json"), &patches).unwrap();
        apply_patches(&pack).unwrap();
        assert!(pack.join("copies/a/x.json").is_file());
        assert!(!pack.join("../a.json").exists());
        let patched = json::read(&pack.join("models/bell_a.json")).unwrap();
        assert_eq!(patched, json!({ "faces": [{ "uv": [2, 3] }], "textures": { "a": 1, "b": 2 } }));
        std::fs::remove_dir_all(pack).unwrap();
    }
}
