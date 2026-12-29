//! Rules in the format of OptiFine: `assets/<namespace>/optifine/ctm/**/*.properties`.

use super::compact;
use super::connect::Connect;
use super::rule::{BiomeFilter, BlockMatch, ConnectedTexture, Method, Symmetry};
use crate::model::Direction;
use crate::pack::PackData;
use crate::util::{files, intern, log, split_namespace, with_namespace};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

struct Source {
    pack: usize,
    namespace: String,
    /// Relative to the folder of OptiFine, without the extension.
    path: String,
    file: PathBuf,
}

/// All rules with the blocks they are for, from the lowest to the highest pack.
pub fn load(data: &PackData) -> Vec<(ConnectedTexture, Vec<BlockMatch>)> {
    let sources = sources(data);
    let rules: Vec<_> = sources.par_iter().filter_map(|source| read(data, source)).collect();
    if rules.iter().any(|(_, _, wrote_files)| *wrote_files) {
        data.files.clear();
    }
    rules.into_iter().map(|(rule, blocks, _)| (rule, blocks)).collect()
}

fn sources(data: &PackData) -> Vec<Source> {
    let mut all = Vec::new();
    for (index, pack) in data.packs_bottom_up().enumerate() {
        for folder in pack.folders() {
            for namespace in files::folders(&folder.join("assets")) {
                let mut found = files::walk(&namespace.path.join("optifine/ctm"), &["properties"]);
                // Rules that are equally important are used in the order of a file manager.
                found.sort_by_cached_key(|(path, _)| {
                    format!("{path}.properties").to_uppercase().split('/').map(str::to_owned).collect::<Vec<_>>()
                });
                all.extend(found.into_iter().map(|(path, file)| Source {
                    pack: index,
                    namespace: namespace.name.clone(),
                    path: format!("ctm/{path}"),
                    file,
                }));
            }
        }
    }
    // A pack replaces the files of the packs below it.
    let last: FxHashMap<_, _> =
        all.iter().enumerate().map(|(i, s)| ((s.namespace.clone(), s.path.clone()), i)).collect();
    let is_last = |(i, s): &(usize, Source)| last[&(s.namespace.clone(), s.path.clone())] == *i;
    all.into_iter().enumerate().filter(is_last).map(|(_, s)| s).collect()
}

fn read(data: &PackData, source: &Source) -> Option<(ConnectedTexture, Vec<BlockMatch>, bool)> {
    let text = match std::fs::read(&source.file) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) => {
            log::warn(format_args!("Could not read {}: {e}", source.file.display()));
            return None;
        }
    };
    let properties = Properties::parse(&text);
    match rule(data, source, &properties) {
        Ok(res) => res,
        Err(reason) => {
            log::warn(format_args!("Ignored the connected texture {}: {reason}", source.file.display()));
            None
        }
    }
}

type Rule = (ConnectedTexture, Vec<BlockMatch>, bool);

/// `None` for rules that are not meant to be used.
fn rule(data: &PackData, source: &Source, properties: &Properties) -> Result<Option<Rule>, String> {
    // Rules for one specific resource pack cannot be told apart from the general ones.
    if properties.get("resourceCondition").is_some_and(|c| c.contains('@')) {
        return Ok(None);
    }
    let Some(method_name) = properties.get("method").map(str::to_lowercase) else {
        return Err("it has no method".into());
    };
    let (parent, file_name) = source.path.rsplit_once('/').unwrap_or(("ctm", &source.path));
    let base_name = file_name.split('.').next().unwrap_or(file_name);
    let namespace = &source.namespace;

    let mut tiles = tiles(properties.get("tiles").unwrap_or(""), namespace, parent);
    let compact = method_name == "ctm_compact";
    if compact {
        let folder = source.file.parent().unwrap_or(Path::new(""));
        let prefix = format!("{base_name}_");
        let names = compact::full_tiles(data, &tiles, &format!("optifine;{namespace}:{parent}/"), folder, &prefix)
            .map_err(|e| e.to_string())?;
        let mut full: Vec<_> = names.iter().map(|n| Some(intern::intern_str(n))).collect();
        for (index, replacement) in properties.with_prefix("ctm.") {
            let index = index.parse().ok().and_then(|i: usize| full.get_mut(i));
            let replacement = replacement.parse().ok().and_then(|i: usize| tiles.get(i));
            if let (Some(tile), Some(replacement)) = (index, replacement) {
                *tile = *replacement;
            }
        }
        tiles = full;
    }
    if tiles.is_empty() {
        return Err("it has no tiles".into());
    }
    let (method_name, overlay) = match method_name.as_str() {
        "overlay" => ("overlay", true),
        name => name.strip_prefix("overlay_").map_or((name, false), |name| (name, true)),
    };
    let method = method(method_name, properties, tiles.len())?;

    let mut textures = properties.get("matchTiles").map(texture_names);
    let mut blocks = properties.get("matchBlocks").map(block_list);
    if textures.is_none() && blocks.is_none() {
        match base_name.strip_prefix("block_") {
            Some(name) => blocks = Some(block_list(name)),
            None => textures = Some(texture_names(base_name)),
        }
    }
    let connect = connect(properties, blocks.is_some());
    let rule = ConnectedTexture {
        tint_index: properties.get("tintIndex").and_then(|v| v.parse().ok()),
        tint_block: properties.get("tintBlock").map(with_namespace),
        tint: None,
        uv_rotation: 0.0,
        name: format!("{}.properties", source.path),
        overlay,
        priority: properties.get("weight").and_then(|v| v.parse().ok()).unwrap_or(0),
        pack: source.pack,
        method,
        tiles,
        faces: faces(properties.get("faces").unwrap_or("all")),
        connect,
        textures: textures.map(|t| t.into_iter().collect()),
        biomes: properties.get("biomes").map(|v| BiomeFilter {
            names: tokens(v.replace('!', " ").as_str()).map(with_namespace).collect(),
            invert: v.starts_with('!'),
        }),
        heights: properties.get("heights").map(|v| tokens(v).filter_map(height_range).collect()),
    };
    Ok(Some((rule, blocks.unwrap_or_default(), compact)))
}

fn method(name: &str, properties: &Properties, tile_count: usize) -> Result<Method, String> {
    let flag = |name: &str| properties.get(name).is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let size = |name: &str| match properties.get(name).map_or(Ok(1), str::parse::<i32>) {
        Ok(size) if size > 0 => Ok(size),
        _ => Err(format!("its {name} is not a positive number")),
    };
    Ok(match name {
        "ctm" | "ctm_compact" => Method::Full { inner_seams: flag("innerSeams") },
        "horizontal" => Method::Horizontal,
        "vertical" => Method::Vertical,
        "horizontal+vertical" => Method::HorizontalVertical,
        "vertical+horizontal" => Method::VerticalHorizontal,
        "top" => Method::Top,
        "random" => Method::Random {
            weights: weights(properties.get("weights").unwrap_or(""), tile_count),
            symmetry: match properties.get("symmetry").map(str::to_lowercase).as_deref() {
                Some("opposite") => Symmetry::Opposite,
                Some("all") => Symmetry::All,
                _ => Symmetry::None,
            },
            linked: flag("linked"),
        },
        "repeat" => Method::Repeat { width: size("width")?, height: size("height")? },
        "fixed" => Method::Fixed,
        "overlay" => Method::Overlay,
        other => return Err(format!("the method {other} is not known")),
    })
}

fn connect(properties: &Properties, by_block: bool) -> Connect {
    if let Some(blocks) = properties.get("connectBlocks") {
        return Connect::Blocks(block_list(blocks));
    }
    if let Some(textures) = properties.get("connectTiles") {
        return Connect::Textures(texture_names(textures).into_iter().collect());
    }
    match properties.get("connect").map(str::to_lowercase).as_deref() {
        Some("block") => Connect::SameBlock,
        Some("tile") => Connect::SameTexture,
        Some("state") => Connect::SameState,
        _ if by_block => Connect::SameBlock,
        _ => Connect::SameTexture,
    }
}

fn tokens(list: &str) -> impl Iterator<Item = &str> {
    list.split(|c: char| c == ',' || c.is_whitespace()).filter(|t| !t.is_empty())
}

fn tiles(list: &str, namespace: &str, parent: &str) -> Vec<Option<&'static str>> {
    let mut res = Vec::new();
    for token in tokens(list) {
        if token.eq_ignore_ascii_case("<skip>") || token.eq_ignore_ascii_case("<default>") {
            res.push(None);
            continue;
        }
        let range = token.split_once('-').and_then(|(a, b)| Some((a.parse::<u16>().ok()?, b.parse::<u16>().ok()?)));
        if let Some((first, last)) = range {
            let name = |i| Some(intern::intern_str(&format!("optifine;{namespace}:{parent}/{i}")));
            res.extend((first..=last).map(name));
        } else {
            res.push(Some(intern::intern_str(&tile_name(token, namespace, parent))));
        }
    }
    res
}

fn tile_name(token: &str, namespace: &str, parent: &str) -> String {
    let token = token.strip_suffix(".png").unwrap_or(token);
    if let Some(path) = token.strip_prefix("~/") {
        return format!("optifine;minecraft:{path}");
    }
    if let Some((namespace, path)) = token.split_once(':') {
        return match path.split_once('/') {
            Some(("optifine", path)) => format!("optifine;{namespace}:{path}"),
            Some(("textures", path)) => format!("{namespace}:{path}"),
            _ => token.to_owned(),
        };
    }
    let relative = token.strip_prefix("./").unwrap_or(token);
    match token.split_once('/') {
        Some((kind, path)) if kind != "." => format!("{kind};{namespace}:{path}"),
        _ => format!("optifine;{namespace}:{parent}/{relative}"),
    }
}

/// The names that models use for the textures in a list. Names without a folder are blocks.
fn texture_names(list: &str) -> Vec<String> {
    let name = |token: &str| {
        let token = token.strip_suffix(".png").unwrap_or(token);
        let (namespace, path) = split_namespace(token);
        if let Some(path) = path.strip_prefix("optifine/") {
            return format!("optifine;{namespace}:{path}");
        }
        let path = path.strip_prefix("textures/").unwrap_or(path);
        if token.contains(':') || path.contains('/') {
            format!("{namespace}:{path}")
        } else {
            format!("minecraft:block/{path}")
        }
    };
    tokens(list).map(name).collect()
}

/// Reads a list such as `stone minecraft:oak_stairs:facing=east,west:half=bottom`.
fn block_list(list: &str) -> Vec<BlockMatch> {
    let mut res: Vec<BlockMatch> = Vec::new();
    for group in list.split_whitespace() {
        // The comma separates blocks, but also the values of a property.
        let mut in_property = false;
        for token in group.split(',').filter(|t| !t.is_empty()) {
            let mut parts = token.split(':').peekable();
            let continues = in_property && token.split(':').nth(1).is_none_or(|p| p.contains('='));
            if continues {
                let last = res.last_mut().and_then(|b| b.properties.last_mut());
                if let (Some((_, values)), Some(value)) = (last, parts.next()) {
                    values.push(value.to_owned());
                }
            } else {
                let first = parts.next().unwrap_or(token);
                let name = match parts.next_if(|p| !p.contains('=')) {
                    Some(path) => format!("{first}:{path}"),
                    None => with_namespace(first),
                };
                res.push(BlockMatch::new(&name));
                in_property = false;
            }
            for (name, value) in parts.filter_map(|p| p.split_once('=')) {
                if let Some(block) = res.last_mut() {
                    block.properties.push((name.to_owned(), vec![value.to_owned()]));
                }
                in_property = true;
            }
        }
    }
    res
}

/// By [`Direction::id`].
fn faces(list: &str) -> [bool; 6] {
    let mut res = [false; 6];
    for token in tokens(list) {
        let token = token.to_lowercase();
        for dir in Direction::ALL {
            res[dir.id()] |= match token.as_str() {
                "all" => true,
                "sides" => !dir.is_vertical(),
                "top" => dir == Direction::Up,
                "bottom" => dir == Direction::Down,
                name => Direction::from_name(name) == Some(dir),
            };
        }
    }
    res
}

/// Reads `5`, `0-64`, `-64-20` or `(-3)-20`.
fn height_range(token: &str) -> Option<RangeInclusive<i32>> {
    let number = |text: &str| text.trim_matches(['(', ')']).parse::<i32>().ok();
    if let Some(height) = number(token) {
        return Some(height..=height);
    }
    let separator = token.char_indices().skip(1).find(|(i, c)| *c == '-' && !token[..*i].ends_with('('))?.0;
    Some(number(&token[..separator])?..=number(&token[separator + 1..])?)
}

/// One weight per tile. Missing ones are as large as the average of the others.
fn weights(list: &str, count: usize) -> Vec<f32> {
    let weight = |t: &str| t.parse().ok().filter(|w: &f32| w.is_finite()).unwrap_or(1.0).max(0.0);
    let mut res: Vec<f32> = tokens(list).map(weight).take(count).collect();
    let total: f32 = res.iter().sum();
    if total <= 0.0 {
        return vec![1.0; count];
    }
    res.resize(count, total / res.len() as f32);
    res
}

/// The entries of a `.properties` file. Names are compared without case.
struct Properties(Vec<(String, String)>);

impl Properties {
    fn parse(text: &str) -> Self {
        let mut entries = Vec::new();
        let mut lines = text.trim_start_matches('\u{feff}').lines();
        while let Some(line) = lines.next() {
            let mut line = line.trim().to_owned();
            if line.is_empty() || line.starts_with(['#', '!']) {
                continue;
            }
            // An odd number of backslashes at the end continues the line.
            while (line.len() - line.trim_end_matches('\\').len()) % 2 == 1 {
                line.pop();
                match lines.next() {
                    Some(next) => line.push_str(next.trim()),
                    None => break,
                }
            }
            let separator = line.find('=').or_else(|| line.find([':', ' ', '\t'])).unwrap_or(line.len());
            let (name, value) = line.split_at(separator);
            let value = value.strip_prefix(['=', ':']).unwrap_or(value);
            entries.push((unescape(name.trim()), unescape(value.trim())));
        }
        Self(entries)
    }

    /// The last entry with the name.
    fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().rev().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    fn with_prefix<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.0.iter().filter_map(move |(n, v)| Some((n.strip_prefix(prefix)?, v.as_str())))
    }
}

fn unescape(text: &str) -> String {
    let mut res = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            res.push(c);
            continue;
        }
        match chars.next() {
            Some('u') => {
                let code: String = chars.by_ref().take(4).collect();
                res.extend(u32::from_str_radix(&code, 16).ok().and_then(char::from_u32));
            }
            Some('t') => res.push('\t'),
            Some('n') => res.push('\n'),
            other => res.extend(other),
        }
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_properties() {
        let p = Properties::parse("# comment\nMethod = ctm\ntiles=0-3 \\\n  5\nmatchBlocks=minecraft\\:stone\nctm.4=1\n");
        assert_eq!(p.get("method"), Some("ctm"));
        assert_eq!(p.get("tiles"), Some("0-3 5"));
        assert_eq!(p.get("matchblocks"), Some("minecraft:stone"));
        assert_eq!(p.with_prefix("ctm.").collect::<Vec<_>>(), [("4", "1")]);
    }

    #[test]
    fn reads_tiles() {
        let read = |list| tiles(list, "ns", "ctm/a").into_iter().map(|t| t.unwrap_or("-")).collect::<Vec<_>>();
        assert_eq!(read("1-2, <skip>"), ["optifine;ns:ctm/a/1", "optifine;ns:ctm/a/2", "-"]);
        assert_eq!(read("dark-oak.png ./x"), ["optifine;ns:ctm/a/dark-oak", "optifine;ns:ctm/a/x"]);
        assert_eq!(read("textures/block/dirt b:block/c"), ["textures;ns:block/dirt", "b:block/c"]);
        assert_eq!(read("~/ctm/x"), ["optifine;minecraft:ctm/x"]);
    }

    #[test]
    fn reads_textures_and_blocks() {
        assert_eq!(
            texture_names("stone block/dirt a:item/b textures/block/clay.png"),
            ["minecraft:block/stone", "minecraft:block/dirt", "a:item/b", "minecraft:block/clay"]
        );
        let blocks = block_list("stone,dirt a:stairs:facing=east,west:half=top,b:c d:x=1");
        let names: Vec<_> = blocks.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["minecraft:stone", "minecraft:dirt", "a:stairs", "b:c", "minecraft:d"]);
        let list = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let expected = [("facing".to_owned(), list(&["east", "west"])), ("half".to_owned(), list(&["top"]))];
        assert_eq!(blocks[2].properties, expected);
    }

    #[test]
    fn reads_heights_and_weights() {
        assert_eq!(height_range("5"), Some(5..=5));
        assert_eq!(height_range("-5"), Some(-5..=-5));
        assert_eq!(height_range("-64-20"), Some(-64..=20));
        assert_eq!(height_range("(-64)-(-20)"), Some(-64..=-20));
        assert_eq!(height_range("x"), None);
        assert_eq!(weights("1, 3", 3), [1.0, 3.0, 2.0]);
        assert_eq!(weights("", 2), [1.0, 1.0]);
    }
}
