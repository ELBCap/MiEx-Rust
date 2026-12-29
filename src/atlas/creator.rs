use super::{is_excluded, AtlasItem, FILE_NAME};
use crate::image::{FloatImage, Image};
use crate::pack::PackData;
use crate::util::json::{self, json, Object, Value};
use crate::util::progress::Progress;
use crate::util::{files, java, log, split_namespace};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

pub const DEFAULT_UTILITY_SUFFIXES: [&str; 9] =
    ["_emission", "_emissionMask", "_bump", "_normal", "_specular", "_roughness", "_metalness", "_n", "_s"];

const START_SIZE: u32 = 256;
const MAX_IMAGE_SIZE: u32 = 16 * 1024;
/// Atlases with fewer textures than this are not worth it.
const MIN_ITEMS: usize = 4;

#[derive(Clone, Debug)]
pub struct AtlasOptions {
    /// The resource pack to save the atlases to, which is created if it does not exist.
    pub resource_pack: String,
    /// Textures that must not be in an atlas. `stone` stands for `minecraft:block/stone`.
    pub exclude: Vec<String>,
    /// Endings of textures such as normal maps, which get atlases with the same layout.
    pub utility_suffixes: Vec<String>,
    /// How often each texture is repeated, so that faces can be merged.
    pub repeats: u32,
    /// How many copies are around it, so that no other texture bleeds in.
    pub padding: u32,
}

impl Default for AtlasOptions {
    fn default() -> Self {
        Self {
            resource_pack: crate::pack::BASE_PACK.to_owned(),
            exclude: Vec::new(),
            utility_suffixes: DEFAULT_UTILITY_SUFFIXES.map(str::to_owned).to_vec(),
            repeats: 4,
            padding: 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AtlasSummary {
    pub atlases: usize,
    pub textures: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Blocks,
    Items,
}

/// A texture in an atlas, in pixels.
#[derive(Clone, Debug, PartialEq)]
struct Item {
    name: String,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    repeats: u32,
}

impl Item {
    /// Position and size including the padding.
    fn outer(&self, padding: u32) -> [u32; 4] {
        let copies = self.repeats + 2 * padding;
        let (x, y) = (self.x.saturating_sub(self.width * padding), self.y.saturating_sub(self.height * padding));
        [x, y, self.width * copies, self.height * copies]
    }
}

#[derive(Debug)]
struct Layout {
    name: String,
    size: u32,
    /// Existing atlases keep their size, so that scenes that use them stay valid.
    locked: bool,
    items: Vec<Item>,
    /// The row in which a texture of this size was placed last. Nothing fits above it.
    last_row: Option<(u32, u32, u32)>,
}

impl Layout {
    fn new(name: String) -> Self {
        Self { name, size: START_SIZE, locked: false, items: Vec::new(), last_row: None }
    }

    /// Adds a texture where nothing else is, making the atlas larger if needed.
    fn place(&mut self, name: &str, [width, height]: [u32; 2], options: &AtlasOptions, max_size: u32) -> bool {
        loop {
            if let Some([x, y]) = self.find_space(width, height, options) {
                self.last_row = Some((width, height, y));
                self.items.push(Item {
                    name: name.to_owned(),
                    x: x + width * options.padding,
                    y: y + height * options.padding,
                    width,
                    height,
                    repeats: options.repeats,
                });
                return true;
            }
            if self.locked || self.size * 2 > max_size {
                return false;
            }
            self.size *= 2;
            self.last_row = None;
        }
    }

    fn find_space(&self, width: u32, height: u32, options: &AtlasOptions) -> Option<[u32; 2]> {
        let copies = options.repeats + 2 * options.padding;
        let (width, height) = (width * copies, height * copies);
        let taken: Vec<_> = self.items.iter().map(|i| i.outer(options.padding)).collect();
        let row = |(w, h, y): (u32, u32, u32)| (w * copies == width && h * copies == height).then_some(y);
        let mut y = self.last_row.and_then(row).unwrap_or(0);
        while y + height <= self.size {
            let mut next_y = u32::MAX;
            let mut x = 0;
            while x + width <= self.size {
                let overlaps = |[ox, oy, w, h]: &&[u32; 4]| {
                    x < ox + w && ox < &(x + width) && y < oy + h && oy < &(y + height)
                };
                let Some([ox, oy, w, h]) = taken.iter().find(overlaps) else { return Some([x, y]) };
                x = ox + w;
                next_y = next_y.min(oy + h);
            }
            y = next_y.max(y + 1);
        }
        None
    }

    fn to_json(&self, item: &Item) -> Value {
        let size = self.size as f32;
        let (width, height) = (size / item.width as f32, size / item.height as f32);
        json!({
            "atlas": self.name,
            "x": json::number(item.x as f32 / size * width),
            "y": json::number(item.y as f32 / size * height),
            "width": json::number(width),
            "height": json::number(height),
            "padding": item.repeats,
        })
    }
}

/// Combines the block and item textures of the loaded packs into atlases, and adds them to a
/// resource pack. Textures that are in an atlas of that pack already stay where they are. The
/// packs have to be loaded again to use the result.
pub fn create(data: &PackData, options: &AtlasOptions, progress: &Progress) -> io::Result<AtlasSummary> {
    let options = AtlasOptions { repeats: options.repeats.max(1), ..options.clone() };
    let name = &options.resource_pack;
    if name.is_empty() || name.contains(['/', '\\', ':']) || name.starts_with('.') {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("\"{name}\" is not a valid resource pack")));
    }
    let folder = data.options.packs.join(name);
    std::fs::create_dir_all(&folder)?;
    let max_size = data.config.atlas_max_resolution.max(1) as u32;

    progress.begin("Generating atlases: Finding textures", 0);
    let (found, mut excluded) = find_textures(data, &options);
    let mut layouts = read_existing(data, &folder, &mut excluded, max_size)?;
    check_cancelled(progress)?;

    progress.set_text("Generating atlases: Creating atlases");
    let used: FxHashSet<String> = layouts.values().flatten().map(|l| l.name.clone()).collect();
    let prefix = format!("miex:block/atlas_{:x}_", java::string_hash(name));
    let mut new_names = (0..).map(|i| format!("{prefix}{i}")).filter(|n| !used.contains(n));
    for (group, textures) in &found {
        let layouts = layouts.entry(*group).or_default();
        let present: FxHashSet<String> = layouts.iter().flat_map(|l| &l.items).map(|i| i.name.clone()).collect();
        let is_new = |t: &&String| !present.contains(*t) && !excluded.contains(*t);
        let new: Vec<&String> = textures.iter().filter(is_new).collect();
        if textures.len() < MIN_ITEMS {
            excluded.extend(new.into_iter().cloned());
            continue;
        }
        let tile_size = |name: &&String| Some(((*name).clone(), tile_size(data, name)?));
        let mut sizes: Vec<(String, [u32; 2])> = new.par_iter().filter_map(tile_size).collect();
        sizes.sort_by_key(|(_, [width, height])| Reverse((*height, *width)));
        for name in place_all(layouts, sizes, &options, max_size) {
            excluded.insert(name);
        }
        for layout in layouts.iter_mut().filter(|l| l.name.is_empty()) {
            layout.name = new_names.next().unwrap_or_default();
        }
    }
    check_cancelled(progress)?;

    let mut names: Vec<(&Layout, &str)> = Vec::new();
    for layout in layouts.values().flatten().filter(|l| !l.items.is_empty()) {
        names.push((layout, ""));
        names.extend(options.utility_suffixes.iter().map(|s| (layout, s.as_str())));
    }
    progress.begin("Generating atlases: Writing images", names.len() as u64);
    for (layout, suffix) in names {
        check_cancelled(progress)?;
        write_image(data, layout, suffix, &options, &folder)?;
        progress.advance(1);
    }

    let mut root: Object = excluded.into_iter().map(|name| (name, Value::Null)).collect();
    let mut summary = AtlasSummary::default();
    for layout in layouts.values().flatten().filter(|l| !l.items.is_empty()) {
        summary.atlases += 1;
        summary.textures += layout.items.len();
        root.extend(layout.items.iter().map(|item| (item.name.clone(), layout.to_json(item))));
    }
    json::write_pretty(&folder.join(FILE_NAME), &Value::Object(root))?;
    data.files.clear();
    progress.finish();
    log::info(format_args!("Created {} atlases with {} textures in {name}", summary.atlases, summary.textures));
    Ok(summary)
}

fn check_cancelled(progress: &Progress) -> io::Result<()> {
    if progress.is_cancelled() {
        progress.finish();
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled"));
    }
    Ok(())
}

/// Gives a texture that a user has typed its full name.
fn full_name(name: &str) -> String {
    let (namespace, path) = split_namespace(name.trim());
    if name.contains(':') || path.starts_with("block/") || path.starts_with("item/") {
        format!("{namespace}:{path}")
    } else {
        format!("{namespace}:block/{path}")
    }
}

/// All textures that can be in an atlas, and those that must not.
fn find_textures(data: &PackData, options: &AtlasOptions) -> (BTreeMap<Group, BTreeSet<String>>, BTreeSet<String>) {
    let mut names: BTreeMap<String, Group> = BTreeMap::new();
    let mut add = |folder: PathBuf, prefix: String, group: Group| {
        for (path, _) in files::walk(&folder, &["png", "exr"]) {
            names.insert(format!("{prefix}/{path}"), group);
        }
    };
    for folder in data.packs_bottom_up().flat_map(|p| p.folders()) {
        for namespace in files::folders(&folder.join("assets")) {
            let (name, path) = (&namespace.name, &namespace.path);
            // This is where the atlases are.
            if name.eq_ignore_ascii_case("miex") {
                continue;
            }
            add(path.join("textures/block"), format!("{name}:block"), Group::Blocks);
            add(path.join("textures/custom"), format!("{name}:custom"), Group::Blocks);
            add(path.join("optifine/ctm"), format!("optifine;{name}:ctm"), Group::Blocks);
            add(path.join("textures/item"), format!("{name}:item"), Group::Items);
        }
        for (name, group) in [("blocks", Group::Blocks), ("custom", Group::Blocks), ("items", Group::Items)] {
            add(folder.join("textures").join(name), format!("minecraft:{name}"), group);
        }
        for name in ["Blocks", "BlockTextures", "Resources"] {
            add(folder.join("Common").join(name), format!("hytale:{name}"), Group::Blocks);
        }
    }

    let exclude: FxHashSet<String> = options.exclude.iter().map(|n| full_name(n).to_lowercase()).collect();
    let suffixes: Vec<String> = options.utility_suffixes.iter().map(|s| s.to_lowercase()).collect();
    let (mut found, mut excluded) = (BTreeMap::<Group, BTreeSet<String>>::new(), BTreeSet::new());
    for (name, group) in names {
        let lower = name.to_lowercase();
        let animated = data.mcmeta(&name).is_some_and(|m| m.animate);
        if animated || exclude.contains(&lower) {
            excluded.insert(name);
        } else if !suffixes.iter().any(|s| lower.ends_with(s)) {
            found.entry(group).or_default().insert(name);
        }
    }
    (found, excluded)
}

/// Reads the atlases that the pack already has. Textures that are not in an atlas on purpose are
/// added to `excluded`.
fn read_existing(
    data: &PackData,
    folder: &Path,
    excluded: &mut BTreeSet<String>,
    max_size: u32,
) -> io::Result<BTreeMap<Group, Vec<Layout>>> {
    let mut res: BTreeMap<Group, Vec<Layout>> = BTreeMap::new();
    let path = folder.join(FILE_NAME);
    if !path.exists() {
        return Ok(res);
    }
    // Overwriting a file that cannot be read would lose the positions of all textures.
    let entries = match json::read(&path) {
        Ok(Value::Object(entries)) => entries,
        Ok(_) => Object::new(),
        Err(e) => return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", path.display()))),
    };
    let mut atlases: FxHashMap<&'static str, (Group, Vec<AtlasItem>)> = FxHashMap::default();
    for (name, value) in &entries {
        if is_excluded(value) {
            excluded.insert(name.clone());
        } else if let Some(item) = AtlasItem::from_json(name, value).filter(|_| !excluded.contains(name)) {
            let group = if name.contains(":item") { Group::Items } else { Group::Blocks };
            atlases.entry(item.atlas).or_insert_with(|| (group, Vec::new())).1.push(item);
        }
    }
    let mut atlases: Vec<_> = atlases.into_iter().collect();
    atlases.sort_by_key(|(name, _)| (name.len(), *name));
    for (name, (group, items)) in atlases {
        let texture_size = |i: &AtlasItem| data.texture(&i.name).map(|p| data.texture_info(&p)).filter(|t| t.width > 0);
        let items: Vec<_> = items.into_iter().filter_map(|i| texture_size(&i).map(|t| (i, t))).collect();
        let existing = ["png", "exr"].map(|e| image_path(folder, name, e)).into_iter().find(|p| p.exists());
        let size = match existing.map(|p| data.texture_info(&p).width).filter(|w| *w > 0) {
            Some(size) => size,
            // The image is lost, but the textures tell how large it was.
            None => {
                let sizes = items.iter().map(|(i, t)| (i.width * t.width as f32).ceil() as u32);
                sizes.max().unwrap_or(START_SIZE).clamp(1, max_size)
            }
        };
        let pixels = |v: f32| (v * size as f32).round() as u32;
        let to_item = |(item, _): (AtlasItem, _)| Item {
            x: pixels(item.x / item.width),
            y: pixels(item.y / item.height),
            width: pixels(1.0 / item.width).max(1),
            height: pixels(1.0 / item.height).max(1),
            repeats: item.padding.max(1) as u32,
            name: item.name,
        };
        let items = items.into_iter().map(to_item).collect();
        let layout = Layout { name: name.to_owned(), size, locked: true, items, last_row: None };
        res.entry(group).or_default().push(layout);
    }
    Ok(res)
}

/// The size of a texture in an atlas, where large ones are scaled down.
fn tile_size(data: &PackData, texture: &str) -> Option<[u32; 2]> {
    let info = data.texture_info(&data.texture(texture)?);
    if info.width == 0 || info.height == 0 {
        return None;
    }
    let scale = info.width.max(info.height).div_ceil(data.config.atlas_max_tile_resolution.max(1) as u32);
    Some([(info.width / scale).max(1), (info.height / scale).max(1)])
}

/// Places textures sorted by size, and returns the ones that are too large.
fn place_all(
    layouts: &mut Vec<Layout>,
    textures: Vec<(String, [u32; 2])>,
    options: &AtlasOptions,
    max_size: u32,
) -> Vec<String> {
    let mut too_large = Vec::new();
    // Atlases in front of this one have no space left for textures of this size.
    let (mut first, mut last_size) = (0, [0; 2]);
    for (name, size) in textures {
        if size != last_size {
            (first, last_size) = (0, size);
        }
        let mut fits = false;
        while let Some(layout) = layouts.get_mut(first) {
            fits = layout.place(&name, size, options, max_size);
            // If only a few textures fit into an atlas, then they are too large for one.
            if fits || !layout.locked && layout.items.len() < MIN_ITEMS {
                break;
            }
            first += 1;
        }
        if first == layouts.len() {
            let mut layout = Layout::new(String::new());
            fits = layout.place(&name, size, options, max_size);
            if fits {
                layouts.push(layout);
            }
        }
        if !fits {
            too_large.push(name);
        }
    }
    too_large
}

fn image_path(folder: &Path, atlas: &str, extension: &str) -> PathBuf {
    let (namespace, path) = split_namespace(atlas);
    folder.join(format!("assets/{namespace}/textures/{path}.{extension}"))
}

/// Draws an atlas or, with a suffix, the one for a kind of utility textures.
fn write_image(
    data: &PackData,
    layout: &Layout,
    suffix: &str,
    options: &AtlasOptions,
    folder: &Path,
) -> io::Result<()> {
    let source = |item: &Item| data.texture(&format!("{}{suffix}", item.name));
    let sources: Vec<(&Item, PathBuf)> = layout.items.iter().filter_map(|i| Some((i, source(i)?))).collect();
    if sources.is_empty() {
        return Ok(());
    }
    // The atlas can have a higher resolution than the layout, for utility textures that are more
    // detailed than their texture. Textures that were scaled down on purpose stay that way.
    let limit = if suffix.is_empty() { data.config.atlas_max_tile_resolution.max(1) as u32 } else { u32::MAX };
    let scale = |(item, path): &(&Item, PathBuf)| {
        let info = data.texture_info(path);
        info.width.max(info.height).min(limit).div_ceil(item.width.max(item.height))
    };
    let scale = sources.iter().map(scale).max().unwrap_or(1).clamp(1, (MAX_IMAGE_SIZE / layout.size).max(1));
    let size = layout.size * scale;

    let float = sources.iter().any(|(_, p)| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exr")));
    // Where there is no utility texture, the transparent pixels can serve as a mask.
    let alpha = if suffix.is_empty() { 1 } else { 0 };
    let atlas = format!("{}{suffix}", layout.name);
    let (path, other) = (image_path(folder, &atlas, "exr"), image_path(folder, &atlas, "png"));
    let (path, other) = if float { (path, other) } else { (other, path) };
    if float {
        let read = |p: &Path| FloatImage::read(p).map(|i| (i.width, i.height, i.pixels));
        let background = [0.0, 0.0, 0.0, alpha as f32];
        let pixels = draw(&sources, size, scale, options.padding, background, read, |p| p[3] < 0.001);
        FloatImage { width: size, height: size, pixels }.write(&path)?;
    } else {
        let read = |p: &Path| Image::read(p).map(|i| (i.width, i.height, i.pixels));
        let background = [0, 0, 0, alpha * 255];
        let pixels = draw(&sources, size, scale, options.padding, background, read, |p| p[3] == 0);
        Image { width: size, height: size, pixels }.write(&path)?;
    }
    // Left over from before the format changed.
    if other.exists() {
        std::fs::remove_file(other)?;
    }
    data.file_changed(&path);
    Ok(())
}

type Pixels<P> = (u32, u32, Vec<P>);

fn draw<P: Copy + Default + Send>(
    sources: &[(&Item, PathBuf)],
    size: u32,
    scale: u32,
    padding: u32,
    background: P,
    read: impl Fn(&Path) -> io::Result<Pixels<P>> + Sync,
    is_transparent: impl Fn(P) -> bool,
) -> Vec<P> {
    let mut res = vec![background; size as usize * size as usize];
    let read = |(item, path): &(&Item, PathBuf)| match read(path) {
        Ok(image) if image.0 > 0 && image.1 > 0 => Some(((*item).clone(), image)),
        Ok(_) => None,
        Err(e) => {
            log::warn(format_args!("Could not read {}: {e}", path.display()));
            None
        }
    };
    // In parts, so that not all textures are in memory at once.
    for part in sources.chunks(256) {
        let images: Vec<_> = part.par_iter().filter_map(read).collect();
        for (item, (width, height, pixels)) in images {
            let [x, y, outer_width, outer_height] = item.outer(padding).map(|v| v * scale);
            let (tile_width, tile_height) = (item.width * scale, item.height * scale);
            for j in 0..outer_height.min(size.saturating_sub(y)) {
                let source_row = ((j % tile_height) * height / tile_height * width) as usize;
                let row = (y + j) as usize * size as usize + x as usize;
                for i in 0..outer_width.min(size.saturating_sub(x)) {
                    let pixel = pixels[source_row + ((i % tile_width) * width / tile_width) as usize];
                    // Invisible colours can still show up in some applications.
                    res[row + i as usize] = if is_transparent(pixel) { P::default() } else { pixel };
                }
            }
        }
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    fn textures(count: usize, size: u32) -> Vec<(String, [u32; 2])> {
        (0..count).map(|i| (format!("t{size}_{i}"), [size, size])).collect()
    }

    #[test]
    fn places_without_overlaps() {
        let options = AtlasOptions::default();
        let mut layouts = Vec::new();
        let all = [textures(5, 64), textures(40, 32), textures(300, 16)].concat();
        assert!(place_all(&mut layouts, all, &options, 1024).is_empty());
        assert_eq!(layouts.iter().map(|l| l.items.len()).sum::<usize>(), 345);
        for layout in &layouts {
            let outer: Vec<_> = layout.items.iter().map(|i| i.outer(1)).collect();
            for (i, [ax, ay, aw, ah]) in outer.iter().enumerate() {
                assert!(ax + aw <= layout.size && ay + ah <= layout.size);
                for [bx, by, bw, bh] in &outer[..i] {
                    assert!(ax >= &(bx + bw) || bx >= &(ax + aw) || ay >= &(by + bh) || by >= &(ay + ah));
                }
            }
        }
    }

    #[test]
    fn leaves_out_what_is_too_large() {
        let options = AtlasOptions::default();
        assert_eq!(place_all(&mut Vec::new(), textures(3, 256), &options, 1024).len(), 3);
        let mut locked = Layout::new("a".into());
        locked.locked = true;
        assert!(!locked.place("big", [64, 64], &options, 4096));
        assert!(locked.place("small", [16, 16], &options, 4096));
        assert_eq!(locked.items[0].x, 16);
    }

    #[test]
    fn completes_names() {
        assert_eq!(full_name("stone"), "minecraft:block/stone");
        assert_eq!(full_name("item/stick"), "minecraft:item/stick");
        assert_eq!(full_name("a:block/b"), "a:block/b");
    }
}
