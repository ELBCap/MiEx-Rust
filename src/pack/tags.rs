use super::PackData;
use crate::util::with_namespace;
use rustc_hash::{FxHashMap, FxHashSet};

/// Tag name → entries, which may be references to other tags starting with `#`.
pub type RawTags = FxHashMap<String, Vec<String>>;

/// The tags of all active packs, with references to other tags already resolved. Tag names
/// include their type: `minecraft:block/logs`.
#[derive(Default)]
pub struct Tags {
    names: FxHashMap<String, Vec<String>>,
    tags: FxHashMap<String, Vec<String>>,
}

impl Tags {
    pub fn load(data: &PackData) -> Self {
        let mut raw = RawTags::default();
        for pack in data.packs_bottom_up() {
            pack.parse_tags(data, &mut raw);
        }
        Self::resolve(&raw)
    }

    fn resolve(raw: &RawTags) -> Self {
        let mut names = FxHashMap::default();
        for tag in raw.keys() {
            let mut out = Vec::new();
            collect(raw, tag, &mut out, &mut FxHashSet::default(), &mut FxHashSet::default());
            names.insert(tag.clone(), out);
        }
        let mut tags: FxHashMap<String, Vec<String>> = FxHashMap::default();
        for (tag, entries) in &names {
            for entry in entries {
                tags.entry(entry.clone()).or_default().push(tag.clone());
            }
        }
        tags.values_mut().for_each(|t| t.sort_unstable());
        Self { names, tags }
    }

    /// The resources in a tag, given with or without the leading `#`.
    pub fn names_in(&self, tag: &str) -> &[String] {
        let tag = with_namespace(tag.strip_prefix('#').unwrap_or(tag));
        self.names.get(&tag).map_or(&[], |n| n)
    }

    pub fn tags_of(&self, resource: &str) -> &[String] {
        self.tags.get(resource).map_or(&[], |t| t)
    }

    /// A `#tag` becomes everything in it; a plain name gets its namespace.
    pub fn expand(&self, name: &str) -> Vec<String> {
        if name.starts_with('#') { self.names_in(name).to_vec() } else { vec![with_namespace(name)] }
    }
}

fn collect<'a>(
    raw: &'a RawTags,
    tag: &'a str,
    out: &mut Vec<String>,
    visited: &mut FxHashSet<&'a str>,
    seen: &mut FxHashSet<&'a str>,
) {
    if !visited.insert(tag) {
        return;
    }
    for entry in &raw[tag] {
        let Some(reference) = entry.strip_prefix('#') else {
            if seen.insert(entry) {
                out.push(entry.clone());
            }
            continue;
        };
        // Tags refer to others of the same type without repeating it: inside
        // `minecraft:block/logs`, `#minecraft:oak_logs` means `minecraft:block/oak_logs`.
        let (namespace, path) = reference.split_once(':').unwrap_or(("minecraft", reference));
        let folder = tag.split_once(':').map_or(tag, |t| t.1).split_once('/').map_or("", |t| t.0);
        let relative = format!("{namespace}:{folder}/{path}");
        if let Some((key, _)) = raw.get_key_value(&relative).or_else(|| raw.get_key_value(reference)) {
            collect(raw, key, out, visited, seen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_nested_and_cyclic_tags() {
        let list = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let raw = RawTags::from_iter([
            ("minecraft:block/a".to_owned(), list(&["minecraft:stone", "#minecraft:b"])),
            ("minecraft:block/b".to_owned(), list(&["minecraft:dirt", "#minecraft:a"])),
        ]);
        let tags = Tags::resolve(&raw);
        assert_eq!(tags.names_in("#minecraft:block/a"), ["minecraft:stone", "minecraft:dirt"]);
        assert_eq!(tags.names_in("block/b"), ["minecraft:dirt", "minecraft:stone"]);
        assert_eq!(tags.tags_of("minecraft:dirt").len(), 2);
    }
}
