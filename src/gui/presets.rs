//! Named sets of export settings that are stored inside the packs.

use crate::export::settings::ExportSettings;
use crate::pack::library::PackLibrary;
use crate::pack::BASE_PACK;
use crate::util::json::{self, json, JsonExt, ObjectExt, Object, Value};
use crate::util::log;
use std::io;
use std::path::Path;

const FILE: &str = "miex_presets.json";

#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub name: String,
    pub pack: String,
    data: Value,
}

impl Preset {
    /// All presets of the installed packs. A name that several packs use gets the pack in front.
    pub fn load_all(library: &PackLibrary) -> Vec<Preset> {
        let mut res = Vec::new();
        for pack in &library.packs {
            let path = pack.folder.join(FILE);
            if !path.exists() {
                continue;
            }
            match read(&path) {
                Ok(presets) => res.extend(presets.into_iter().filter(|(_, data)| data.is_object()).map(
                    |(name, data)| Preset { name, pack: pack.id.clone(), data },
                )),
                Err(e) => log::warn(format_args!("Could not read {}: {e}", path.display())),
            }
        }
        let names: Vec<String> = res.iter().map(|p| p.name.clone()).collect();
        for preset in &mut res {
            if names.iter().filter(|n| **n == preset.name).count() > 1 {
                preset.name = format!("{}/{}", preset.pack, preset.name);
            }
        }
        res.sort_by_key(|p| p.name.to_lowercase());
        res
    }

    pub fn apply(&self, settings: &mut ExportSettings) {
        let switch = |key: &str, slot: &mut bool| *slot = self.data.get_bool(key).unwrap_or(*slot);
        switch("runOptimisers", &mut settings.optimise);
        switch("removeCaves", &mut settings.remove_caves);
        switch("fillInCaves", &mut settings.fill_in_caves);
        for region in &mut settings.regions {
            switch("onlyIndividualBlocks", &mut region.only_individual_blocks);
        }
        if let Some(size) = self.data.get_i32("chunkSize") {
            settings.chunk_size = size.max(1);
            settings.regions.iter_mut().for_each(|r| r.chunk_size = size.max(1));
        }
        if let Some(packs) = self.data.get_array("resourcePacks") {
            settings.packs = packs.iter().filter_map(JsonExt::text).filter(|p| p != BASE_PACK).collect();
            settings.packs.push(BASE_PACK.to_owned());
        }
    }

    /// Stores the current settings in a pack, replacing a preset with the same name.
    pub fn save(settings: &ExportSettings, pack: &Path, name: &str) -> io::Result<()> {
        let path = pack.join(FILE);
        let mut presets = if path.exists() { read(&path)? } else { Object::new() };
        let packs: Vec<_> = settings.packs.iter().filter(|p| *p != BASE_PACK).collect();
        let data = json!({
            "resourcePacks": packs,
            "runOptimisers": settings.optimise,
            "removeCaves": settings.remove_caves,
            "fillInCaves": settings.fill_in_caves,
            "onlyIndividualBlocks": settings.regions.first().is_some_and(|r| r.only_individual_blocks),
            "chunkSize": settings.chunk_size,
        });
        presets.insert(name.to_owned(), data);
        std::fs::write(path, format!("{:#}", Value::Object(presets)))
    }
}

fn read(path: &Path) -> io::Result<Object> {
    let invalid = |e: String| io::Error::new(io::ErrorKind::InvalidData, e);
    match json::parse(&std::fs::read_to_string(path)?).map_err(|e| invalid(e.to_string()))? {
        Value::Object(presets) => Ok(presets),
        _ => Err(invalid("not a JSON object".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_restore_what_was_saved() {
        let folder = std::env::temp_dir().join(format!("miex-presets-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("a")).unwrap();
        let mut settings = ExportSettings { chunk_size: 8, remove_caves: true, ..Default::default() };
        settings.packs = vec!["mods".into(), BASE_PACK.into()];
        settings.add_region();
        Preset::save(&settings, &folder.join("a"), "Far away").unwrap();

        let presets = Preset::load_all(&PackLibrary::scan(&folder));
        assert_eq!(presets.len(), 1);
        let mut restored = ExportSettings::default();
        restored.add_region();
        presets[0].apply(&mut restored);
        assert_eq!((restored.chunk_size, restored.regions[0].chunk_size), (8, 8));
        assert!(restored.remove_caves);
        assert_eq!(restored.packs, settings.packs);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
