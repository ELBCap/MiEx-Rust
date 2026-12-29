//! The settings of an export are stored in the metadata of the USD file.

use super::writer::{Each, List, UsdWriter};
use crate::export::settings::{BlockBox, ExportSettings, Region};
use std::io::{self, BufRead};

const DICTIONARY: &str = "MiEx";

/// Used for files from before exports could have more than one region.
const OLD_REGION: &str = "region_1";

pub fn write(w: &mut UsdWriter, settings: &ExportSettings) {
    let s = settings;
    w.metadata_dictionary("customLayerData", |w| {
        w.dictionary(DICTIONARY, |w| {
            w.entry("string", "world", s.world.replace('\\', "/"));
            w.entry("string", "dimension", s.dimension.replace('\\', "/"));
            w.entry("int", "chunkSize", s.chunk_size);
            s.regions.iter().for_each(|r| write_region(w, r));
            w.entry("string[]", "resourcePacks", List(&s.packs));
            w.entry("int", "runOptimiser", i32::from(s.optimise));
            w.entry("int", "removeCaves", i32::from(s.remove_caves));
            w.entry("int", "fillInCaves", i32::from(s.fill_in_caves));
            w.entry("int", "exportBlockAnimations", i32::from(s.animate_blocks));
            w.entry("int", "entityStartFrame", s.entities.start_frame);
            w.entry("int", "entityEndFrame", s.entities.end_frame);
            w.entry("int", "entityFPS", s.entities.fps);
            w.entry("int", "entityRandomSeed", s.entities.random_seed);
            w.entry("int", "entitySpawnDensity", s.entities.spawn_density);
            w.entry("int", "entitySunLightLevel", s.entities.sun_light_level);
            w.entry("string[]", "entitySpawnRules", List(&s.entities.spawn));
            w.entry("string[]", "entityExport", List(&s.entities.export));
            w.entry("string[]", "entitySimulate", List(&s.entities.simulate));
        });
    });
}

fn write_region(w: &mut UsdWriter, region: &Region) {
    let safe_name = region.safe_name();
    let r = region;
    let mut entry = |kind: &str, name: &str, value: &dyn super::writer::Value| {
        w.entry(kind, &format!("region_{safe_name}_{name}"), value);
    };
    entry("string", "name", &r.name.as_str());
    entry("string", "safeName", &safe_name.as_str());
    let numbers = [
        ("minX", r.bounds.min[0]),
        ("minY", r.bounds.min[1]),
        ("minZ", r.bounds.min[2]),
        ("maxX", r.bounds.max[0]),
        ("maxY", r.bounds.max[1]),
        ("maxZ", r.bounds.max[2]),
        ("offsetX", r.offset[0]),
        ("offsetY", r.offset[1]),
        ("offsetZ", r.offset[2]),
        ("lodCenterX", r.lod.center_x),
        ("lodCenterZ", r.lod.center_z),
        ("lodWidth", r.lod.width),
        ("lodDepth", r.lod.depth),
        ("lodYDetail", r.lod.y_detail),
        ("lodBaseLevel", r.lod.base_level),
        ("enableLOD", r.lod.enabled.into()),
    ];
    numbers.iter().for_each(|(name, value)| entry("int", name, value));
    entry("int[]", "disabledChunks", &Each(r.disabled_chunks.iter().flat_map(|(x, z)| [*x, *z])));
    entry("string[]", "fgChunks", &List(&r.foreground_chunks));
    entry("int", "chunkSize", &r.chunk_size);
    entry("int[]", "excludeRegions", &Each(r.exclude.iter().flat_map(|b| b.min.into_iter().chain(b.max))));
    entry("int", "excludeRegionsAsAir", &i32::from(r.exclude_as_air));
    entry("int", "actAsExcludeRegion", &i32::from(r.act_as_exclude));
    entry("int", "onlyIndividualBlocks", &i32::from(r.only_individual_blocks));
    entry("int", "defaultValues", &0);
}

/// Reads the settings from a file in text form.
pub fn read(input: impl BufRead) -> io::Result<ExportSettings> {
    let mut settings = ExportSettings { regions: Vec::new(), ..ExportSettings::default() };
    // The regions, which are identified by the part of the names that they share.
    let mut names: Vec<String> = Vec::new();
    let mut found = false;
    for line in input.split(b'\n') {
        let line = String::from_utf8_lossy(&line?).into_owned();
        let line = line.trim();
        if line == ")" || found && line == "}" {
            break;
        }
        if line.starts_with(&format!("dictionary {DICTIONARY} ")) {
            found = true;
            continue;
        }
        let Some((declaration, value)) = line.split_once('=').filter(|_| found) else { continue };
        let Some(name) = declaration.split_whitespace().next_back() else { continue };
        let value = Values::parse(value);
        if apply(&mut settings, name, &value) {
            continue;
        }
        let (region, field) = match name.strip_prefix("region_").and_then(|n| n.rsplit_once('_')) {
            Some((region, field)) => (region, field),
            None => (OLD_REGION, name),
        };
        let index = names.iter().position(|n| n == region).unwrap_or_else(|| {
            names.push(region.to_owned());
            settings.regions.push(Region::new("Region 1", settings.chunk_size));
            names.len() - 1
        });
        apply_to_region(&mut settings.regions[index], field, &value);
    }
    if !found {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "the file was not made by MiEx"));
    }
    Ok(settings)
}

/// One or more numbers or strings.
struct Values {
    items: Vec<String>,
}

impl Values {
    fn parse(text: &str) -> Self {
        let mut items = Vec::new();
        let mut item = String::new();
        let mut is_quoted = false;
        let mut chars = text.trim().trim_start_matches('[').chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => is_quoted = !is_quoted,
                '\\' if is_quoted => match chars.next() {
                    Some('n') => item.push('\n'),
                    Some('r') => item.push('\r'),
                    Some(c) => item.push(c),
                    None => {}
                },
                ',' if !is_quoted => items.push(std::mem::take(&mut item)),
                ']' if !is_quoted => break,
                c if !is_quoted && c.is_whitespace() => {}
                c => item.push(c),
            }
        }
        items.push(item);
        items.retain(|i| !i.is_empty());
        Self { items }
    }

    fn text(&self) -> String {
        self.items.first().cloned().unwrap_or_default()
    }

    fn numbers(&self) -> Vec<i32> {
        self.items.iter().filter_map(|i| i.parse().ok()).collect()
    }

    fn number(&self) -> i32 {
        self.numbers().first().copied().unwrap_or(0)
    }

    fn switch(&self) -> bool {
        self.number() > 0
    }
}

/// Changes a setting that does not belong to a region. Returns false if there is none.
fn apply(settings: &mut ExportSettings, name: &str, value: &Values) -> bool {
    let s = settings;
    match name {
        "world" => s.world = value.text(),
        "dimension" => s.dimension = value.text(),
        "chunkSize" => s.chunk_size = value.number(),
        "resourcePacks" => s.packs.clone_from(&value.items),
        "runOptimiser" => s.optimise = value.switch(),
        "removeCaves" => s.remove_caves = value.switch(),
        "fillInCaves" => s.fill_in_caves = value.switch(),
        "exportBlockAnimations" => s.animate_blocks = value.switch(),
        "entityStartFrame" => s.entities.start_frame = value.number(),
        "entityEndFrame" => s.entities.end_frame = value.number(),
        "entityFPS" => s.entities.fps = value.number(),
        "entityRandomSeed" => s.entities.random_seed = value.number(),
        "entitySpawnDensity" => s.entities.spawn_density = value.number(),
        "entitySunLightLevel" => s.entities.sun_light_level = value.number(),
        "entitySpawnRules" => s.entities.spawn.clone_from(&value.items),
        "entityExport" => s.entities.export.clone_from(&value.items),
        "entitySimulate" => s.entities.simulate.clone_from(&value.items),
        _ => return false,
    }
    true
}

fn apply_to_region(r: &mut Region, name: &str, value: &Values) {
    match name {
        "name" => r.name = value.text(),
        "minX" | "exportMinX" => r.bounds.min[0] = value.number(),
        "minY" | "exportMinY" => r.bounds.min[1] = value.number(),
        "minZ" | "exportMinZ" => r.bounds.min[2] = value.number(),
        "maxX" | "exportMaxX" => r.bounds.max[0] = value.number(),
        "maxY" | "exportMaxY" => r.bounds.max[1] = value.number(),
        "maxZ" | "exportMaxZ" => r.bounds.max[2] = value.number(),
        "offsetX" => r.offset[0] = value.number(),
        "offsetY" | "exportOffsetY" => r.offset[1] = value.number(),
        "offsetZ" => r.offset[2] = value.number(),
        "lodCenterX" => r.lod.center_x = value.number(),
        "lodCenterZ" => r.lod.center_z = value.number(),
        "lodWidth" => r.lod.width = value.number(),
        "lodDepth" => r.lod.depth = value.number(),
        "lodYDetail" => r.lod.y_detail = value.number(),
        "lodBaseLevel" => r.lod.base_level = value.number(),
        "enableLOD" | "hasLOD" => r.lod.enabled = value.switch(),
        "disabledChunks" => r.disabled_chunks = value.numbers().chunks_exact(2).map(|c| (c[0], c[1])).collect(),
        "fgChunks" => r.foreground_chunks.clone_from(&value.items),
        "chunkSize" => r.chunk_size = value.number(),
        "excludeRegions" => {
            let boxes = value.numbers();
            let boxes = boxes.chunks_exact(6);
            r.exclude = boxes.map(|b| BlockBox { min: [b[0], b[1], b[2]], max: [b[3], b[4], b[5]] }).collect();
        }
        "excludeRegionsAsAir" => r.exclude_as_air = value.switch(),
        "actAsExcludeRegion" => r.act_as_exclude = value.switch(),
        "onlyIndividualBlocks" => r.only_individual_blocks = value.switch(),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive() {
        let mut settings = ExportSettings { world: "C:/a \"b\", c".into(), chunk_size: 3, ..Default::default() };
        settings.packs = vec!["one, two".into(), "three]".into()];
        settings.remove_caves = !settings.remove_caves;
        settings.entities.fps = 30;
        let mut region = Region::new("North side", 5);
        region.bounds = BlockBox { min: [-5, 1, 2], max: [3, 4, 5] };
        region.exclude = vec![region.bounds; 2];
        region.disabled_chunks = vec![(-1, 2), (3, 4)];
        region.foreground_chunks = vec!["x".into()];
        region.lod.enabled = true;
        region.only_individual_blocks = true;
        settings.regions = vec![region, Region::new("Region 2", 8)];
        let path = std::env::temp_dir().join(format!("miex_settings_{}.usd", std::process::id()));
        let mut w = UsdWriter::create(&path).unwrap();
        w.header(|w| write(w, &settings));
        w.finish().unwrap();
        let text = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read(text.as_slice()).unwrap(), settings);
    }

    #[test]
    fn reads_old_files() {
        let text = "#usda 1.0\n(\n customLayerData = {\n dictionary MiEx = {\n string world = \"w\"\n \
                    int exportMinX = -7\n int hasLOD = 1\n int exportOffsetY = 3\n int[] disabledChunks = [1, 2]\n }\n";
        let settings = read(text.as_bytes()).unwrap();
        assert_eq!(settings.world, "w");
        let region = &settings.regions[0];
        assert_eq!((region.bounds.min[0], region.offset[1], region.lod.enabled), (-7, 3, true));
        assert_eq!((region.name.as_str(), region.disabled_chunks.as_slice()), ("Region 1", &[(1, 2)][..]));
        assert!(read("#usda 1.0\n(\n)\n".as_bytes()).is_err());
    }
}
