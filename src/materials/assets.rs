//! How exported files refer to textures.

use super::texture_file;
use crate::pack::PackData;
use crate::util::log;
use parking_lot::Mutex;
use rustc_hash::FxHashSet;
use std::path::{Path, PathBuf};

/// Finds textures and, for portable exports, copies them next to the exported file.
pub struct AssetPaths<'a> {
    data: &'a PackData,
    export_folder: PathBuf,
    chunks_folder: PathBuf,
    copied: Mutex<FxHashSet<String>>,
}

fn slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

impl<'a> AssetPaths<'a> {
    pub fn new(data: &'a PackData, export_folder: &Path, chunks_folder: &Path) -> Self {
        Self {
            data,
            export_folder: export_folder.to_owned(),
            chunks_folder: chunks_folder.to_owned(),
            copied: Mutex::default(),
        }
    }

    /// The path of a texture, with `prefix` for the folder that contains the packs.
    pub fn resolve(&self, texture: &str, prefix: &str) -> String {
        let Some(file) = texture_file(self.data, texture, &self.export_folder) else {
            log::error_once(format_args!("Missing texture {texture}"));
            return texture.to_owned();
        };
        if let Some(relative) = self.data.options.relative_to_packs(&file) {
            if !self.data.options.portable {
                return format!("{prefix}{relative}");
            }
            self.copy(&file, &relative);
            let chunks_folder = self.chunks_folder.file_name().unwrap_or_default();
            return format!("./{}/resources/{relative}", chunks_folder.to_string_lossy());
        }
        match file.strip_prefix(&self.export_folder) {
            Ok(relative) => format!("./{}", slashes(relative).trim_start_matches("./")),
            Err(_) => slashes(&file),
        }
    }

    fn copy(&self, file: &Path, relative: &str) {
        if !self.copied.lock().insert(relative.to_owned()) {
            return;
        }
        let target = self.chunks_folder.join("resources").join(relative);
        let folder = target.parent().unwrap_or(&target);
        if let Err(e) = std::fs::create_dir_all(folder).and_then(|()| std::fs::copy(file, &target)) {
            log::error(format_args!("Could not copy {} to {}: {e}", file.display(), target.display()));
        }
    }
}
