//! Material templates: which textures they are for, and which networks apply under which conditions.

use super::network::Network;
use super::MaterialKey;
use crate::pack::PackData;
use crate::util::json::{self, JsonExt, ObjectExt};
use crate::util::{files, log};
use std::path::{Path, PathBuf};

const FOLDER: &str = "materials/minecraft/templates";
const MAX_INCLUDE_DEPTH: usize = 32;

#[derive(Clone, Debug, PartialEq)]
enum TextureCheck {
    Exists,
    HasAlpha,
    HasCutout,
    Animated,
    Interpolated,
}

#[derive(Clone, Debug, PartialEq)]
enum Test {
    BiomeColor,
    DoubleSided,
    EmitsBlockLight,
    ColorSet(String),
    ShadingMode(String),
    /// The name can contain `@texture@`.
    Texture(String, Vec<TextureCheck>),
}

/// Tests joined by `&&`. The flag inverts the test.
#[derive(Clone, Debug, PartialEq)]
struct Condition(Vec<(bool, Test)>);

impl Test {
    fn parse(text: &str) -> Self {
        // The name in tests such as `@color.ao@`.
        let argument = |prefix: &str| text.strip_prefix(prefix).map(|name| name.split('@').next().unwrap_or(name));
        match text {
            "@biomeColor@" => return Self::BiomeColor,
            "@doubleSided@" => return Self::DoubleSided,
            "@emitsBlockLight@" => return Self::EmitsBlockLight,
            _ => {}
        }
        if let Some(name) = argument("@color.") {
            return Self::ColorSet(if name == "ao" { "CdAO" } else { name }.to_owned());
        }
        if let Some(name) = argument("@shadingMode.") {
            return Self::ShadingMode(name.to_lowercase());
        }
        let mut path = text;
        let mut checks = Vec::new();
        for (suffix, check) in [
            (".a", TextureCheck::HasAlpha),
            (".cutout", TextureCheck::HasCutout),
            (".animated", TextureCheck::Animated),
            (".interpolated", TextureCheck::Interpolated),
        ] {
            if let Some(rest) = path.strip_suffix(suffix) {
                path = rest;
                checks.push(check);
            }
        }
        if checks.is_empty() {
            checks.push(TextureCheck::Exists);
        }
        Self::Texture(path.to_owned(), checks)
    }

    fn holds(&self, invert: bool, data: &PackData, key: &MaterialKey) -> bool {
        let result = match self {
            Self::BiomeColor => key.biome_color,
            Self::DoubleSided => key.double_sided,
            Self::EmitsBlockLight => key.emits_light,
            Self::ColorSet(name) => key.color_sets.contains(name),
            Self::ShadingMode(name) => key.shading.name() == name,
            Self::Texture(name, checks) => {
                let name = name.replace("@texture@", &key.texture);
                let Some(file) = super::texture_file(data, &name, &key.export_folder) else {
                    // A texture that does not exist fails every other check, inverted or not.
                    return invert && *checks == [TextureCheck::Exists];
                };
                return checks.iter().all(|check| {
                    let animation = |f: fn(bool, bool) -> bool| {
                        data.mcmeta(&name).map_or(invert, |m| f(m.animate, m.interpolate))
                    };
                    let result = match check {
                        TextureCheck::Exists => true,
                        TextureCheck::HasAlpha => data.texture_info(&file).has_alpha,
                        TextureCheck::HasCutout => data.texture_info(&file).has_cutout,
                        TextureCheck::Animated => animation(|animate, interpolate| animate && !interpolate),
                        TextureCheck::Interpolated => animation(|_, interpolate| interpolate),
                    };
                    result != invert
                });
            }
        };
        result != invert
    }
}

impl Condition {
    fn parse(text: &str) -> Self {
        let parse = |test: &str| match test.strip_prefix('!') {
            Some(test) => (true, test.to_owned()),
            None => (false, test.to_owned()),
        };
        let tests = text.split("&&").map(|t| parse(t.trim())).filter(|(_, t)| !t.is_empty());
        Self(tests.map(|(invert, test)| (invert, Test::parse(&test))).collect())
    }

    fn holds(&self, data: &PackData, key: &MaterialKey) -> bool {
        self.0.iter().all(|(invert, test)| test.holds(*invert, data, key))
    }
}

/// Whether the text matches a pattern in which `*` stands for any number of characters.
fn matches(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = text.strip_prefix(first) else { return false };
    let Some(last) = parts.next_back() else { return rest.is_empty() };
    for part in parts {
        match rest.find(part) {
            Some(index) => rest = &rest[index + part.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

#[derive(Clone, Debug)]
pub struct Template {
    /// The full path of the file.
    path: String,
    pub priority: i32,
    selection: Vec<String>,
    pub shading_group: Vec<(String, String)>,
    networks: Vec<(Condition, Network)>,
}

/// The path that identifies a file no matter how it was reached.
fn canonical(path: &Path) -> String {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let text = path.to_string_lossy();
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
}

impl Template {
    /// Reads a template from the pack at `index` in `packs`.
    fn read(packs: &[PathBuf], index: usize, name: &str, depth: usize) -> Option<Self> {
        let path = packs[index].join(FOLDER).join(format!("{name}.json"));
        if depth > MAX_INCLUDE_DEPTH {
            log::error_once(format_args!("The material template {} includes itself", path.display()));
            return None;
        }
        let data = json::read_optional(&path)?;
        let mut template: Option<Self> = None;
        for include in data.get_array("include").into_iter().flatten().filter_map(JsonExt::text) {
            // A template that includes its own name extends the one of the packs behind it.
            let start = if include.eq_ignore_ascii_case(name) { index + 1 } else { 0 };
            let exists = |i: &usize| packs[*i].join(FOLDER).join(format!("{include}.json")).is_file();
            let Some(included) = (start..packs.len()).find(exists) else {
                log::warn(format_args!("{} includes {include}, which does not exist", path.display()));
                continue;
            };
            let Some(included) = Self::read(packs, included, &include, depth + 1) else { continue };
            match &mut template {
                Some(template) => {
                    included.shading_group.into_iter().for_each(|(k, v)| template.set_terminal(k, v));
                    template.networks.extend(included.networks);
                }
                None => template = Some(included),
            }
        }
        let mut res = template.unwrap_or_else(|| Self {
            path: String::new(),
            priority: 0,
            selection: Vec::new(),
            shading_group: Vec::new(),
            networks: Vec::new(),
        });
        res.path = canonical(&path);
        res.priority = data.get_i32("priority").unwrap_or(res.priority);
        if let Some(selection) = data.get_array("selection") {
            res.selection = selection.iter().filter_map(JsonExt::text).filter(|s| !s.is_empty()).collect();
        }
        for (name, value) in data.get_object("shadingGroup").into_iter().flatten() {
            if let Some(value) = value.text() {
                res.set_terminal(name.clone(), value);
            }
        }
        for (condition, network) in data.get_object("network").into_iter().flatten() {
            if let Some(network) = network.as_object() {
                res.networks.push((Condition::parse(condition), Network::from_json(network)));
            }
        }
        Some(res)
    }

    fn set_terminal(&mut self, name: String, value: String) {
        match self.shading_group.iter_mut().find(|(k, _)| *k == name) {
            Some(slot) => slot.1 = value,
            None => self.shading_group.push((name, value)),
        }
    }

    pub fn selects(&self, texture: &str) -> bool {
        !texture.is_empty() && self.selection.iter().any(|s| matches(s, texture))
    }

    /// Combines all networks whose conditions hold.
    pub fn flatten(&self, data: &PackData, key: &MaterialKey) -> Network {
        let mut res = Network::default();
        for (_, network) in self.networks.iter().filter(|(condition, _)| condition.holds(data, key)) {
            for reference in res.merge_resolved(network) {
                log::warn_once(format_args!("{}: {reference} does not exist for {}", self.path, key.texture));
            }
        }
        res
    }

    /// Identifies the template together with the network that was made from it.
    pub fn hash(&self, network: &Network) -> i32 {
        let path = crate::util::java::string_hash(&self.path);
        path.wrapping_mul(31).wrapping_add(31i32.wrapping_add(network.hash()))
    }
}

/// The templates of each pack and the nodes that all materials share.
pub fn load(packs: &[PathBuf]) -> (Vec<Vec<Template>>, Network) {
    let mut shared = Vec::new();
    let mut read_pack = |index: usize| {
        let mut templates = Vec::new();
        for (name, path) in files::walk(&packs[index].join(FOLDER), &["json"]) {
            if name == "shared" || name.ends_with("/shared") {
                let network = json::read_optional(&path).and_then(|v| Some(Network::from_json(v.as_object()?)));
                shared.extend(network);
            } else {
                templates.extend(Template::read(packs, index, &name, 0));
            }
        }
        templates
    };
    let templates = (0..packs.len()).map(&mut read_pack).collect();
    let mut network = Network::default();
    shared.iter().rev().for_each(|n| network.merge(n));
    (templates, network)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        assert!(matches("*", "minecraft:block/stone"));
        assert!(matches("minecraft:block/fire_0", "minecraft:block/fire_0"));
        assert!(!matches("minecraft:block/fire_0", "minecraft:block/fire_01"));
        assert!(matches("*:block/*_log", "mod:block/oak_log_log"));
        assert!(!matches("*:block/*_log", "mod:block/oak_log_top"));
        assert!(!matches("a*a", "a"));
        assert!(matches("a*a", "aa"));
    }

    #[test]
    fn parses_conditions() {
        let condition = Condition::parse("!@texture@_n&&@texture@.a&&@color.ao@&&@shadingMode.Flat@&&");
        let texture = |name: &str, check| Test::Texture(name.into(), vec![check]);
        assert_eq!(
            condition.0,
            [
                (true, texture("@texture@_n", TextureCheck::Exists)),
                (false, texture("@texture@", TextureCheck::HasAlpha)),
                (false, Test::ColorSet("CdAO".into())),
                (false, Test::ShadingMode("flat".into())),
            ]
        );
    }
}
