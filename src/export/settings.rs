//! What to export. Saved in every export, so that it can be loaded again.

use crate::util::binary::{BinaryRead, BinaryWrite};
use crate::util::json::{json, JsonExt, Object, ObjectExt, Value};
use std::io::{self, Read, Write};

/// A box of blocks. Both corners are included.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockBox {
    pub min: [i32; 3],
    pub max: [i32; 3],
}

const CORNERS: [(&str, &str); 3] = [("minX", "maxX"), ("minY", "maxY"), ("minZ", "maxZ")];

impl BlockBox {
    pub fn contains(&self, x: i32, y: i32, z: i32) -> bool {
        let pos = [x, y, z];
        (0..3).all(|i| self.min[i] <= pos[i] && pos[i] <= self.max[i])
    }

    fn write(&self, out: &mut dyn Write) -> io::Result<()> {
        out.put_i32s(&self.min)?;
        out.put_i32s(&self.max)
    }

    fn read<R: Read + ?Sized>(input: &mut R) -> io::Result<Self> {
        let mut corner = || Ok::<_, io::Error>([input.get_i32()?, input.get_i32()?, input.get_i32()?]);
        Ok(Self { min: corner()?, max: corner()? })
    }

    fn write_json(&self, out: &mut Object) {
        for (i, (min, max)) in CORNERS.iter().enumerate() {
            out.insert((*min).into(), self.min[i].into());
            out.insert((*max).into(), self.max[i].into());
        }
    }

    /// Changes only the values that are present.
    fn apply_json(&mut self, value: &Value) {
        for (i, (min, max)) in CORNERS.iter().enumerate() {
            self.min[i] = value.get_i32(min).unwrap_or(self.min[i]);
            self.max[i] = value.get_i32(max).unwrap_or(self.max[i]);
        }
    }
}

/// Fewer details far away from a centre.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LodSettings {
    pub enabled: bool,
    pub center_x: i32,
    pub center_z: i32,
    /// Size of the area in full detail.
    pub width: i32,
    pub depth: i32,
    /// How much less the detail is reduced vertically.
    pub y_detail: i32,
    /// The level inside the area.
    pub base_level: i32,
}

impl Default for LodSettings {
    fn default() -> Self {
        Self { enabled: false, center_x: 0, center_z: 0, width: 0, depth: 0, y_detail: 4, base_level: 0 }
    }
}

impl LodSettings {
    pub fn min_x(&self) -> i32 {
        self.center_x - self.width / 2
    }

    pub fn max_x(&self) -> i32 {
        self.center_x + (self.width + 1).div_euclid(2)
    }

    pub fn min_z(&self) -> i32 {
        self.center_z - self.depth / 2
    }

    pub fn max_z(&self) -> i32 {
        self.center_z + (self.depth + 1).div_euclid(2)
    }
}

/// An area to export, which becomes a separate group in the result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Region {
    pub name: String,
    pub bounds: BlockBox,
    /// The block that ends up at the origin.
    pub offset: [i32; 3],
    pub lod: LodSettings,
    /// Indices of the export chunks that are left out.
    pub disabled_chunks: Vec<(i32, i32)>,
    /// Export chunks in the foreground, by name.
    pub foreground_chunks: Vec<String>,
    /// Width of an export chunk in chunks of the world.
    pub chunk_size: i32,
    pub exclude: Vec<BlockBox>,
    /// Treat excluded blocks as air, which shows the faces behind them.
    pub exclude_as_air: bool,
    /// Leave the blocks in here out of the regions before this one.
    pub act_as_exclude: bool,
    pub only_individual_blocks: bool,
}

impl Region {
    pub fn new(name: impl Into<String>, chunk_size: i32) -> Self {
        Self {
            name: name.into(),
            bounds: BlockBox { min: [0, -64, 0], max: [0, 320, 0] },
            offset: [0; 3],
            lod: LodSettings::default(),
            disabled_chunks: Vec::new(),
            foreground_chunks: Vec::new(),
            chunk_size,
            exclude: Vec::new(),
            exclude_as_air: false,
            act_as_exclude: true,
            only_individual_blocks: false,
        }
    }

    /// The name with only characters that every program accepts.
    pub fn safe_name(&self) -> String {
        let safe = |c: char| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' };
        self.name.chars().map(safe).collect()
    }

    /// Whether nothing has been selected yet.
    pub fn is_empty(&self) -> bool {
        let BlockBox { min, max } = self.bounds;
        min[0] == max[0] && min[2] == max[2]
    }

    pub fn center(&self) -> (i32, i32) {
        let middle = |i: usize| ((i64::from(self.bounds.min[i]) + i64::from(self.bounds.max[i])) / 2) as i32;
        (middle(0), middle(2))
    }

    /// Whether the block belongs to the region and is not in one of its own excluded boxes.
    pub fn contains(&self, x: i32, y: i32, z: i32) -> bool {
        self.bounds.contains(x, y, z) && !self.exclude.iter().any(|b| b.contains(x, y, z))
    }

    /// The first chunk of the world in the region.
    pub fn first_chunk(&self) -> (i32, i32) {
        (self.bounds.min[0] >> 4, self.bounds.min[2] >> 4)
    }

    /// The number of export chunks along x and z.
    pub fn chunk_count(&self) -> (i32, i32) {
        let count = |i: usize| {
            let chunks = (self.bounds.max[i] >> 4) - (self.bounds.min[i] >> 4) + 1;
            (chunks + self.chunk_size.max(1) - 1) / self.chunk_size.max(1)
        };
        (count(0), count(2))
    }

    pub fn is_chunk_enabled(&self, i: i32, j: i32) -> bool {
        !self.disabled_chunks.contains(&(i, j))
    }

    /// The export chunk that contains a block. It may be outside the region.
    pub fn chunk_at(&self, x: i32, z: i32) -> (i32, i32) {
        let (first_x, first_z) = self.first_chunk();
        let size = self.chunk_size.max(1);
        (((x >> 4) - first_x).div_euclid(size), ((z >> 4) - first_z).div_euclid(size))
    }

    pub fn is_block_in_enabled_chunk(&self, x: i32, z: i32) -> bool {
        let (i, j) = self.chunk_at(x, z);
        self.is_chunk_enabled(i, j)
    }

    /// All enabled export chunks.
    pub fn enabled_chunks(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        let (width, depth) = self.chunk_count();
        (0..depth).flat_map(move |j| (0..width).map(move |i| (i, j))).filter(|(i, j)| self.is_chunk_enabled(*i, *j))
    }

    /// Sets two opposite corners, in any order.
    pub fn set_corners(&mut self, a: [i32; 3], b: [i32; 3]) {
        self.bounds = BlockBox {
            min: std::array::from_fn(|i| a[i].min(b[i])),
            max: std::array::from_fn(|i| a[i].max(b[i])),
        };
    }

    /// Grows or shrinks the region to whole chunks, whichever is nearer.
    pub fn snap_to_chunks(&mut self) {
        for i in [0, 2] {
            let nearest = |v: i32| ((v + 8) >> 4) << 4;
            self.bounds.min[i] = nearest(self.bounds.min[i]);
            // The corner is included, so a chunk ends one block before the next.
            self.bounds.max[i] = (nearest(self.bounds.max[i] + 1) - 1).max(self.bounds.min[i] + 15);
        }
    }

    fn write(&self, out: &mut dyn Write) -> io::Result<()> {
        out.put_str(&self.name)?;
        self.bounds.write(out)?;
        out.put_i32s(&self.offset)?;
        let lod = &self.lod;
        out.put_i32s(&[lod.center_x, lod.center_z, lod.width, lod.depth, lod.y_detail, lod.base_level])?;
        out.put_bool(lod.enabled)?;
        out.put_len(self.disabled_chunks.len())?;
        self.disabled_chunks.iter().try_for_each(|(i, j)| out.put_i32s(&[*i, *j]))?;
        out.put_strs(&self.foreground_chunks)?;
        out.put_i32(self.chunk_size)?;
        out.put_len(self.exclude.len())?;
        self.exclude.iter().try_for_each(|b| b.write(out))?;
        out.put_bool(self.exclude_as_air)?;
        out.put_bool(self.act_as_exclude)?;
        out.put_bool(self.only_individual_blocks)
    }

    fn read<R: Read + ?Sized>(input: &mut R) -> io::Result<Self> {
        Ok(Self {
            name: input.get_str()?,
            bounds: BlockBox::read(input)?,
            offset: [input.get_i32()?, input.get_i32()?, input.get_i32()?],
            lod: LodSettings {
                center_x: input.get_i32()?,
                center_z: input.get_i32()?,
                width: input.get_i32()?,
                depth: input.get_i32()?,
                y_detail: input.get_i32()?,
                base_level: input.get_i32()?,
                enabled: input.get_bool()?,
            },
            disabled_chunks: input.get_list(|i| Ok((i.get_i32()?, i.get_i32()?)))?,
            foreground_chunks: input.get_strs()?,
            chunk_size: input.get_i32()?,
            exclude: input.get_list(BlockBox::read)?,
            exclude_as_air: input.get_bool()?,
            act_as_exclude: input.get_bool()?,
            only_individual_blocks: input.get_bool()?,
        })
    }

    /// Reads the fields of the first version of the settings, which had a single region.
    fn read_v1<R: Read + ?Sized>(input: &mut R, chunk_size: i32) -> io::Result<Self> {
        let mut res = Self::new("Region 1", chunk_size);
        res.bounds = BlockBox::read(input)?;
        let (center_x, center_z) = res.center();
        res.offset = [center_x, input.get_i32()?, center_z];
        res.lod.enabled = input.get_bool()?;
        res.lod.center_x = input.get_i32()?;
        res.lod.center_z = input.get_i32()?;
        res.lod.width = input.get_i32()?;
        res.lod.depth = input.get_i32()?;
        res.lod.y_detail = input.get_i32()?;
        res.foreground_chunks = input.get_strs()?;
        res.disabled_chunks = input.get_list(|i| Ok((i.get_i32()?, i.get_i32()?)))?;
        Ok(res)
    }

    pub fn to_json(&self) -> Value {
        let mut res = Object::new();
        res.insert("name".into(), json!(self.name));
        res.insert("safeName".into(), json!(self.safe_name()));
        self.bounds.write_json(&mut res);
        for (key, value) in ["offsetX", "offsetY", "offsetZ"].iter().zip(self.offset) {
            res.insert((*key).into(), value.into());
        }
        let boxes = self.exclude.iter().map(|b| {
            let mut value = Object::new();
            b.write_json(&mut value);
            Value::Object(value)
        });
        let disabled = self.disabled_chunks.iter().map(|(i, j)| json!({ "key": i, "value": j }));
        let rest = json!({
            "lodCenterX": self.lod.center_x,
            "lodCenterZ": self.lod.center_z,
            "lodWidth": self.lod.width,
            "lodDepth": self.lod.depth,
            "lodYDetail": self.lod.y_detail,
            "lodBaseLevel": self.lod.base_level,
            "enableLOD": self.lod.enabled,
            "disabledChunks": disabled.collect::<Vec<_>>(),
            "fgChunks": self.foreground_chunks,
            "chunkSize": self.chunk_size,
            "excludeRegions": boxes.collect::<Vec<_>>(),
            "excludeRegionsAsAir": self.exclude_as_air,
            "actAsExcludeRegion": self.act_as_exclude,
            "onlyIndividualBlocks": self.only_individual_blocks,
        });
        if let Value::Object(rest) = rest {
            res.extend(rest);
        }
        Value::Object(res)
    }

    /// Changes only the values that are present, except for the name.
    fn apply_json(&mut self, value: &Value) {
        let set = |key: &str, slot: &mut i32| *slot = value.get_i32(key).unwrap_or(*slot);
        let switch = |key: &str, slot: &mut bool| *slot = value.get_bool(key).unwrap_or(*slot);
        self.bounds.apply_json(value);
        set("offsetX", &mut self.offset[0]);
        set("offsetY", &mut self.offset[1]);
        set("offsetZ", &mut self.offset[2]);
        set("lodCenterX", &mut self.lod.center_x);
        set("lodCenterZ", &mut self.lod.center_z);
        set("lodWidth", &mut self.lod.width);
        set("lodDepth", &mut self.lod.depth);
        set("lodYDetail", &mut self.lod.y_detail);
        set("lodBaseLevel", &mut self.lod.base_level);
        switch("enableLOD", &mut self.lod.enabled);
        set("chunkSize", &mut self.chunk_size);
        switch("excludeRegionsAsAir", &mut self.exclude_as_air);
        switch("actAsExcludeRegion", &mut self.act_as_exclude);
        switch("onlyIndividualBlocks", &mut self.only_individual_blocks);
        if let Some(chunks) = value.get_array("disabledChunks") {
            let index = |c: &Value, key| c.get_i32(key).unwrap_or(0);
            self.disabled_chunks = chunks.iter().map(|c| (index(c, "key"), index(c, "value"))).collect();
        }
        if let Some(names) = value.get_array("fgChunks") {
            self.foreground_chunks = names.iter().filter_map(JsonExt::text).collect();
        }
        if let Some(boxes) = value.get_array("excludeRegions") {
            let read = |b: &Value| {
                let mut res = BlockBox::default();
                res.apply_json(b);
                res
            };
            self.exclude = boxes.iter().map(read).collect();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntitySettings {
    pub start_frame: i32,
    pub end_frame: i32,
    pub fps: i32,
    pub random_seed: i32,
    /// Spawn attempts per 32x32x32 blocks, times 1000.
    pub spawn_density: i32,
    pub sun_light_level: i32,
    /// Entity types to add with the spawn rules of the packs.
    pub spawn: Vec<String>,
    pub export: Vec<String>,
    pub simulate: Vec<String>,
}

impl Default for EntitySettings {
    fn default() -> Self {
        Self {
            start_frame: 1,
            end_frame: 1,
            fps: 24,
            random_seed: 0,
            spawn_density: 1000,
            sun_light_level: 15,
            spawn: Vec::new(),
            export: Vec::new(),
            simulate: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportSettings {
    /// The folder of the world.
    pub world: String,
    pub dimension: String,
    /// Size of the export chunks of new regions.
    pub chunk_size: i32,
    pub regions: Vec<Region>,
    /// Ids of the active packs. The first one has the highest priority.
    pub packs: Vec<String>,
    /// Merge neighbouring faces and remove hidden ones.
    pub optimise: bool,
    pub remove_caves: bool,
    /// Leave out the walls of caves as well.
    pub fill_in_caves: bool,
    pub animate_blocks: bool,
    pub entities: EntitySettings,
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            world: String::new(),
            dimension: String::new(),
            chunk_size: 16,
            regions: Vec::new(),
            packs: Vec::new(),
            optimise: true,
            remove_caves: false,
            fill_in_caves: false,
            animate_blocks: false,
            entities: EntitySettings::default(),
        }
    }
}

const VERSION: i32 = 2;

impl ExportSettings {
    pub fn region_mut(&mut self, name: &str) -> Option<&mut Region> {
        self.regions.iter_mut().find(|r| r.name == name)
    }

    /// A name that no region has yet. Two names that are the same in a file name count as equal.
    pub fn unique_name(&self, wanted: &str) -> String {
        let taken = |name: &str| {
            let safe = Region::new(name, 1).safe_name();
            self.regions.iter().any(|r| r.safe_name() == safe)
        };
        if !taken(wanted) {
            return wanted.to_owned();
        }
        let base = wanted.trim_end_matches(|c: char| c.is_ascii_digit());
        (1..).map(|i| format!("{base}{i}")).find(|name| !taken(name)).unwrap_or_default()
    }

    /// Adds an empty region and returns its index.
    pub fn add_region(&mut self) -> usize {
        let name = self.unique_name(&format!("Region {}", self.regions.len() + 1));
        self.regions.push(Region::new(name, self.chunk_size));
        self.regions.len() - 1
    }

    /// Makes sure that no two regions write to the same files.
    pub fn make_names_unique(&mut self) {
        for region in std::mem::take(&mut self.regions) {
            let name = self.unique_name(&region.name);
            self.regions.push(Region { name, ..region });
        }
    }

    /// Whether another region takes over a block of the region at `index`, or the region
    /// itself excludes it.
    pub fn is_excluded(&self, index: usize, x: i32, y: i32, z: i32) -> bool {
        self.regions[index].exclude.iter().any(|b| b.contains(x, y, z))
            || self.regions[index + 1..].iter().any(|r| r.act_as_exclude && r.contains(x, y, z))
    }

    pub fn write(&self, out: &mut dyn Write) -> io::Result<()> {
        out.put_i32(VERSION)?;
        out.put_str(&self.world)?;
        out.put_str(&self.dimension)?;
        out.put_i32(self.chunk_size)?;
        out.put_len(self.regions.len())?;
        self.regions.iter().try_for_each(|r| r.write(out))?;
        out.put_strs(&self.packs)?;
        for value in [self.optimise, self.remove_caves, self.fill_in_caves, self.animate_blocks] {
            out.put_bool(value)?;
        }
        let e = &self.entities;
        out.put_i32s(&[e.start_frame, e.end_frame, e.fps, e.random_seed, e.spawn_density, e.sun_light_level])?;
        out.put_strs(&e.spawn)?;
        out.put_strs(&e.export)?;
        out.put_strs(&e.simulate)
    }

    pub fn read<R: Read + ?Sized>(input: &mut R) -> io::Result<Self> {
        let version = input.get_i32()?;
        if !(1..=VERSION).contains(&version) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "unknown version of the export settings"));
        }
        let mut res = Self {
            world: input.get_str()?,
            dimension: input.get_str()?,
            chunk_size: input.get_i32()?,
            ..Self::default()
        };
        res.regions = if version >= 2 {
            input.get_list(Region::read)?
        } else {
            vec![Region::read_v1(input, res.chunk_size)?]
        };
        res.packs = input.get_strs()?;
        res.optimise = input.get_bool()?;
        res.remove_caves = input.get_bool()?;
        res.fill_in_caves = input.get_bool()?;
        res.animate_blocks = input.get_bool()?;
        res.entities = EntitySettings {
            start_frame: input.get_i32()?,
            end_frame: input.get_i32()?,
            fps: input.get_i32()?,
            random_seed: input.get_i32()?,
            spawn_density: input.get_i32()?,
            sun_light_level: input.get_i32()?,
            spawn: input.get_strs()?,
            export: input.get_strs()?,
            simulate: input.get_strs()?,
        };
        Ok(res)
    }

    pub fn to_json(&self) -> Value {
        let regions: Object = self.regions.iter().map(|r| (r.name.clone(), r.to_json())).collect();
        json!({
            "world": self.world,
            "dimension": self.dimension,
            "chunkSize": self.chunk_size,
            "exportRegions": regions,
            "resourcePacks": self.packs,
            "runOptimiser": self.optimise,
            "removeCaves": self.remove_caves,
            "fillInCaves": self.fill_in_caves,
            "exportBlockAnimations": self.animate_blocks,
            "entityStartFrame": self.entities.start_frame,
            "entityEndFrame": self.entities.end_frame,
            "entityFPS": self.entities.fps,
            "entityRandomSeed": self.entities.random_seed,
            "entitySpawnDensity": self.entities.spawn_density,
            "entitySunLightLevel": self.entities.sun_light_level,
            "entitySpawnRules": self.entities.spawn,
            "entityExport": self.entities.export,
            "entitySimulate": self.entities.simulate,
        })
    }

    /// Changes only the values that are present. A region set to `null` is removed.
    pub fn apply_json(&mut self, value: &Value) {
        let text = |key: &str, slot: &mut String| *slot = value.get_text(key).unwrap_or(std::mem::take(slot));
        let set = |key: &str, slot: &mut i32| *slot = value.get_i32(key).unwrap_or(*slot);
        let switch = |key: &str, slot: &mut bool| *slot = value.get_bool(key).unwrap_or(*slot);
        let list = |key: &str, slot: &mut Vec<String>| {
            if let Some(items) = value.get_array(key) {
                *slot = items.iter().filter_map(JsonExt::text).collect();
            }
        };
        text("world", &mut self.world);
        text("dimension", &mut self.dimension);
        set("chunkSize", &mut self.chunk_size);
        list("resourcePacks", &mut self.packs);
        switch("runOptimiser", &mut self.optimise);
        switch("removeCaves", &mut self.remove_caves);
        switch("fillInCaves", &mut self.fill_in_caves);
        switch("exportBlockAnimations", &mut self.animate_blocks);
        let e = &mut self.entities;
        set("entityStartFrame", &mut e.start_frame);
        set("entityEndFrame", &mut e.end_frame);
        set("entityFPS", &mut e.fps);
        set("entityRandomSeed", &mut e.random_seed);
        set("entitySpawnDensity", &mut e.spawn_density);
        set("entitySunLightLevel", &mut e.sun_light_level);
        list("entitySpawnRules", &mut e.spawn);
        list("entityExport", &mut e.export);
        list("entitySimulate", &mut e.simulate);
        for (name, region) in value.get_object("exportRegions").into_iter().flatten() {
            if region.is_null() {
                self.regions.retain(|r| r.name != *name);
                continue;
            }
            let index = self.regions.iter().position(|r| r.name == *name).unwrap_or_else(|| {
                self.regions.push(Region::new(self.unique_name(name), self.chunk_size));
                self.regions.len() - 1
            });
            self.regions[index].apply_json(region);
            if let Some(new_name) = region.get_text("name").filter(|n| n != name) {
                self.regions[index].name = self.unique_name(&new_name);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ExportSettings {
        let mut settings = ExportSettings { world: "C:/Wörld".into(), chunk_size: 4, ..Default::default() };
        settings.add_region();
        settings.regions[0].set_corners([95, 320, -592], [-32, -64, -497]);
        settings.regions[0].disabled_chunks.push((1, 0));
        settings.regions[0].exclude.push(BlockBox { min: [0; 3], max: [1; 3] });
        settings.entities.export.push("minecraft:cow".into());
        settings
    }

    #[test]
    fn round_trips() {
        let settings = sample();
        let mut bytes = Vec::new();
        settings.write(&mut bytes).unwrap();
        assert_eq!(ExportSettings::read(&mut bytes.as_slice()).unwrap(), settings);
        let mut from_json = ExportSettings::default();
        from_json.apply_json(&settings.to_json());
        assert_eq!(from_json, settings);
        assert!(ExportSettings::read(&mut &bytes[..40]).is_err());
    }

    #[test]
    fn finds_export_chunks() {
        let region = &sample().regions[0];
        assert_eq!(region.first_chunk(), (-2, -37));
        assert_eq!(region.chunk_count(), (2, 2));
        assert_eq!(region.enabled_chunks().collect::<Vec<_>>(), [(0, 0), (0, 1), (1, 1)]);
        assert_eq!(region.chunk_at(-33, -592), (-1, 0));
        assert!(!region.is_block_in_enabled_chunk(32, -592));
    }

    #[test]
    fn snaps_to_the_nearest_chunk() {
        let mut region = Region::new("a", 16);
        region.set_corners([3, 0, -20], [17, 0, 30]);
        region.snap_to_chunks();
        assert_eq!((region.bounds.min[0], region.bounds.max[0]), (0, 15));
        assert_eq!((region.bounds.min[2], region.bounds.max[2]), (-16, 31));
    }

    #[test]
    fn edits_regions_by_name() {
        let mut settings = sample();
        settings.apply_json(&json!({ "exportRegions": { "Region 1": { "minX": 0 }, "new": {} } }));
        assert_eq!(settings.regions[0].bounds.min, [0, -64, -592]);
        assert_eq!(settings.regions[1].name, "new");
        settings.apply_json(&json!({ "exportRegions": { "new": null, "Region 1": { "name": "x" } } }));
        assert_eq!(settings.regions.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["x"]);
        assert_eq!(settings.unique_name("X"), "X1");
    }
}
