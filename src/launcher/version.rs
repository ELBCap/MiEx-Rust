//! Installed or downloadable versions of the game, and which of them is newer.

use crate::util::http;
use crate::util::json::ObjectExt;
use std::cmp::Ordering;
use std::io;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VersionSource {
    /// The jar of Minecraft, or `Assets.zip` of Hytale.
    File(PathBuf),
    /// The address of a JSON file that says where the jar is.
    Manifest(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameVersion {
    /// Unique across all launchers.
    pub name: String,
    pub source: VersionSource,
    /// When it was released, as in `2024-08-08T12:24:45Z`.
    pub released: Option<String>,
    pub launcher: String,
}

pub struct ClientDownload {
    pub url: String,
    pub sha1: Option<String>,
}

impl GameVersion {
    /// Asks where the jar is, if it is not on this machine.
    pub fn client_download(&self) -> io::Result<Option<ClientDownload>> {
        let VersionSource::Manifest(url) = &self.source else { return Ok(None) };
        let manifest = http::get_json(url)?;
        let client = manifest.field("downloads").and_then(|d| d.field("client"));
        let download = client.and_then(|c| Some(ClientDownload { url: c.get_text("url")?, sha1: c.get_text("sha1") }));
        download.map(Some).ok_or_else(|| io::Error::other("there is no client to download"))
    }

    /// Orders versions from older to newer.
    pub fn cmp_age(&self, other: &Self) -> Ordering {
        VersionKey::parse(&self.name)
            .cmp(&VersionKey::parse(&other.name))
            .then_with(|| self.released.cmp(&other.released))
            .then_with(|| self.name.cmp(&other.name))
    }
}

/// Names of modded versions also contain the version of the mod loader, and their files have the
/// date of the loader. So neither the text nor the date says which game is newer.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum VersionKey<'a> {
    /// Names without a recognisable version, such as those of modpacks.
    Unknown,
    /// Weekly snapshots, such as `24w14a`. These come before all releases, because what a pack
    /// needs is rarely an unfinished version.
    Snapshot(u32, u32, &'a str),
    /// The numbers of the game, whether it is finished, and the rest of the name.
    Release(Vec<u32>, Stage, Vec<u32>),
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    Snapshot(u32),
    Preview(u32),
    Candidate(u32),
    Final,
}

impl<'a> VersionKey<'a> {
    fn parse(name: &'a str) -> Self {
        let name = name.rsplit('/').next().unwrap_or(name);
        let parts: Vec<&str> = name.split(['-', ' ', '_']).filter(|p| !p.is_empty()).collect();
        if let Some((year, rest)) = parts.first().and_then(|p| p.split_once('w')) {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if let (Ok(year), Ok(week)) = (year.parse(), rest[..digits].parse()) {
                return Self::Snapshot(year, week, &rest[digits..]);
            }
        }
        let versions: Vec<(usize, Vec<u32>)> =
            parts.iter().enumerate().filter_map(|(i, p)| Some((i, numbers(p)?))).collect();
        // Fabric and Quilt put the version of the loader first in the official launcher.
        let loader_first = parts.get(1).is_some_and(|p| *p == "loader");
        let Some(game) = (if loader_first { versions.last() } else { versions.first() }) else {
            return Self::Unknown;
        };
        let stage = parts.get(game.0 + 1).map_or(Stage::Final, |p| {
            let digits = p.trim_start_matches(|c: char| c.is_ascii_alphabetic());
            let kind = &p[..p.len() - digits.len()];
            let number = || digits.parse().ok().or_else(|| parts.get(game.0 + 2)?.parse().ok()).unwrap_or(0);
            match kind {
                "snapshot" => Stage::Snapshot(number()),
                "pre" => Stage::Preview(number()),
                "rc" => Stage::Candidate(number()),
                _ => Stage::Final,
            }
        });
        let loader = versions.iter().find(|(i, _)| *i != game.0).map_or(Vec::new(), |(_, v)| v.clone());
        Self::Release(game.1.clone(), stage, loader)
    }
}

/// Reads `1.21.1`. A single number is not a version.
fn numbers(text: &str) -> Option<Vec<u32>> {
    let numbers: Vec<u32> = text.split('.').map(|n| n.parse().ok()).collect::<Option<_>>()?;
    (numbers.len() > 1).then_some(numbers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_by_the_version_of_the_game() {
        let sorted = [
            "Technic/some-pack",
            "MC/24w14a",
            "MC/25w02a",
            "MC/1.9.4",
            "MC/1.20.1-forge-47.2.0",
            "MC/fabric-loader-0.16.9-1.20.4",
            "MC/1.21.1-pre2",
            "MC/1.21.1-rc1",
            "Modrinth/1.21.1-0.19.5",
            "Modrinth/1.21.1-0.20.1",
            "MC/26.2-snapshot-3",
            "MC/26.2",
            "Modrinth/26.2-0.19.5",
            "Modrinth/26.4-0.20.1",
        ];
        let version = |name: &str| GameVersion {
            name: name.into(),
            source: VersionSource::Manifest(String::new()),
            released: None,
            launcher: String::new(),
        };
        let mut versions: Vec<GameVersion> = sorted.iter().rev().map(|n| version(n)).collect();
        versions.sort_by(GameVersion::cmp_age);
        assert_eq!(versions.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), sorted);
    }
}
