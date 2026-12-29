//! The packs installed in the packs folder.

use super::{PackInfo, BASE_PACK};
use crate::util::json::{self, JsonExt, ObjectExt};
use crate::util::{files, log};
use std::path::Path;

impl PackInfo {
    pub fn read(folder: &Path) -> Self {
        let mut res = Self {
            id: folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            folder: folder.to_owned(),
            ..Default::default()
        };
        let manifest = json::read_optional(&folder.join("manifest.json"));
        res.uuid = manifest.and_then(|m| m.field("header")?.get_text("uuid")).map(Into::into);
        if let Some(value) = json::read_optional(&folder.join("packInfo.json")) {
            let list = |key| -> Vec<String> {
                value.get_array(key).into_iter().flatten().filter_map(JsonExt::text).collect()
            };
            res.world_version = value.get_i32("worldVersion").unwrap_or(0);
            res.sources = list("sources");
            res.format = value.get_i32("format").unwrap_or(0);
            res.dependencies = list("dependencies");
            res.soft_dependencies = list("softDependencies");
        }
        res
    }
}

/// All installed packs, sorted by name.
#[derive(Clone, Debug, Default)]
pub struct PackLibrary {
    pub packs: Vec<PackInfo>,
}

impl PackLibrary {
    pub fn scan(folder: &Path) -> Self {
        Self { packs: files::folders(folder).iter().map(|f| PackInfo::read(&f.path)).collect() }
    }

    pub fn get(&self, id: &str) -> Option<&PackInfo> {
        let by_uuid = || self.packs.iter().find(|p| p.uuid.as_deref() == Some(id));
        self.packs.iter().find(|p| p.id == id).or_else(by_uuid)
    }

    /// The packs to load for a selection: with their dependencies, in the right order and with
    /// the base pack at the end.
    pub fn resolve(&self, ids: &[String]) -> Result<Vec<PackInfo>, String> {
        let mut order: Vec<&PackInfo> = Vec::new();
        for id in ids {
            match self.get(id) {
                Some(pack) if !order.iter().any(|p| p.id == pack.id) => order.push(pack),
                Some(_) => {}
                None => log::warn(format_args!("The resource pack {id} is not installed")),
            }
        }
        // New packs can have dependencies of their own. Packs can depend on each other, so the
        // number of rounds is limited.
        for _ in 0..=self.packs.len() {
            let next = self.resolve_once(&order)?;
            let same = next.len() == order.len() && next.iter().zip(&order).all(|(a, b)| a.id == b.id);
            order = next;
            if same {
                break;
            }
        }
        order.retain(|p| p.id != BASE_PACK);
        order.extend(self.get(BASE_PACK));
        Ok(order.into_iter().cloned().collect())
    }

    /// Puts the dependencies of each pack below it.
    fn resolve_once<'a>(&'a self, packs: &[&'a PackInfo]) -> Result<Vec<&'a PackInfo>, String> {
        let mut bottom_up: Vec<&PackInfo> = Vec::new();
        for pack in packs.iter().rev() {
            if bottom_up.iter().any(|p| p.id == pack.id) {
                continue;
            }
            for id in &pack.dependencies {
                let dependency = self.get(id).ok_or_else(|| {
                    format!("The resource pack {} needs the pack {id}, which is not installed", pack.id)
                })?;
                if dependency.id != pack.id && !bottom_up.iter().any(|p| p.id == dependency.id) {
                    bottom_up.push(dependency);
                }
            }
            // Soft dependencies only change the order of packs that are active anyway.
            for id in &pack.soft_dependencies {
                let active = packs.iter().find(|p| p.id == *id && p.id != pack.id);
                if let Some(dependency) = active.filter(|d| !bottom_up.iter().any(|p| p.id == d.id)) {
                    bottom_up.push(dependency);
                }
            }
            bottom_up.push(pack);
        }
        bottom_up.reverse();
        Ok(bottom_up)
    }

    /// The fewest packs that together were made from all of the given sources, or `None` if some
    /// source is missing.
    pub fn for_sources(&self, sources: &[String]) -> Option<Vec<&PackInfo>> {
        let (packs, missing) = self.match_sources(sources);
        missing.is_empty().then_some(packs)
    }

    /// The fewest packs that together were made from as many of the given sources as possible,
    /// and the sources that none of the packs was made from.
    pub fn match_sources<'a>(&self, sources: &'a [String]) -> (Vec<&PackInfo>, Vec<&'a String>) {
        let mut remaining: Vec<&String> = sources.iter().collect();
        let mut res: Vec<&PackInfo> = Vec::new();
        while !remaining.is_empty() {
            let score = |p: &PackInfo| p.sources.iter().filter(|s| remaining.contains(s)).count();
            let best = self.packs.iter().rev().map(|p| (score(p), p)).max_by_key(|(count, _)| *count);
            let Some((_, best)) = best.filter(|(count, _)| *count > 0) else { break };
            remaining.retain(|s| !best.sources.contains(s));
            res.push(best);
        }
        (res, remaining)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(id: &str, dependencies: &[&str], sources: &[&str]) -> PackInfo {
        let list = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        PackInfo { id: id.into(), dependencies: list(dependencies), sources: list(sources), ..Default::default() }
    }

    fn ids(packs: &[PackInfo]) -> Vec<&str> {
        packs.iter().map(|p| p.id.as_str()).collect()
    }

    #[test]
    fn adds_dependencies_below() {
        let library = PackLibrary {
            packs: vec![pack("a", &["b"], &[]), pack("b", &["c", "a"], &[]), pack(BASE_PACK, &[], &[]), pack("c", &[], &[])],
        };
        let order = library.resolve(&["base_resource_pack".into(), "a".into()]).unwrap();
        assert_eq!(ids(&order).last(), Some(&BASE_PACK));
        let position = |id| ids(&order).iter().position(|i| *i == id).unwrap();
        assert!(position("b") < position("c") && order.len() == 4);
        assert!(PackLibrary { packs: vec![pack("x", &["y"], &[])] }.resolve(&["x".into()]).is_err());
    }

    #[test]
    fn finds_packs_by_uuid() {
        let bedrock = PackInfo { uuid: Some("12-ab".into()), ..pack("bedrock", &[], &[]) };
        let library = PackLibrary { packs: vec![bedrock, pack(BASE_PACK, &[], &[])] };
        assert_eq!(ids(&library.resolve(&["12-ab".into(), "bedrock".into()]).unwrap()), ["bedrock", BASE_PACK]);
    }

    #[test]
    fn covers_sources_with_few_packs() {
        let library = PackLibrary {
            packs: vec![pack("one", &[], &["1"]), pack("both", &[], &["1", "2"]), pack("three", &[], &["3"])],
        };
        let found = library.for_sources(&["1".into(), "2".into(), "3".into()]).unwrap();
        assert_eq!(found.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["both", "three"]);
        assert!(library.for_sources(&["4".into()]).is_none());
        let sources = ["1".into(), "4".into()];
        let (packs, missing) = library.match_sources(&sources);
        assert_eq!((packs.len(), missing), (1, vec![&sources[1]]));
    }
}
