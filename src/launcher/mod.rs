//! Finds installed versions of the game, worlds and mods. Only ever reads.

pub mod source;
pub mod version;

pub use source::{jars_in, sources_of_world, PackSource};
pub use version::{GameVersion, VersionSource};

use crate::options::{AppOptions, SavesFolder};
use crate::util::json::{self, ObjectExt};
use crate::util::{files, http, log};
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A world that a launcher knows about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldSave {
    /// What to show, with the name of the instance if there are several.
    pub name: String,
    pub folder: PathBuf,
    /// May not exist.
    pub icon: PathBuf,
    pub launcher: String,
    pub last_played: Option<SystemTime>,
}

/// Launchers that keep separate copies of the game, called instances, profiles or modpacks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstanceKind {
    MultiMc,
    Technic,
    Modrinth,
}

impl InstanceKind {
    const fn name(self) -> &'static str {
        match self {
            Self::MultiMc => "MultiMC",
            Self::Technic => "Technic",
            Self::Modrinth => "Modrinth",
        }
    }

    const fn versions_folder(self) -> &'static str {
        match self {
            Self::MultiMc => "libraries/com/mojang/minecraft",
            Self::Technic => "modpacks",
            Self::Modrinth => "meta/versions",
        }
    }

    const fn instances_folder(self) -> &'static str {
        match self {
            Self::MultiMc => "instances",
            Self::Technic => "modpacks",
            Self::Modrinth => "profiles",
        }
    }

    /// The folder of an instance that has `saves` and `mods`.
    fn game_folder(self, instance: &Path) -> PathBuf {
        match self {
            Self::MultiMc => {
                let folder = instance.join("minecraft");
                if folder.is_dir() { folder } else { instance.join(".minecraft") }
            }
            Self::Technic | Self::Modrinth => instance.to_owned(),
        }
    }
}

pub enum Launcher {
    /// Versions that can be downloaded. The list is only requested once.
    Online { versions: Mutex<Option<Vec<GameVersion>>> },
    Java { root: PathBuf },
    /// There is one folder for each account.
    Bedrock { roots: Vec<PathBuf> },
    Instances { kind: InstanceKind, root: PathBuf },
    Hytale { root: PathBuf },
    Saves(SavesFolder),
}

/// The launchers on this machine.
pub fn find(options: &AppOptions) -> Vec<Launcher> {
    let mut res = Vec::new();
    if !options.offline {
        res.push(Launcher::Online { versions: Mutex::default() });
    }
    let java = app_folder(".minecraft", "minecraft", ".minecraft");
    res.extend(root(&options.minecraft_root, &[java]).map(|root| Launcher::Java { root }));
    let roots = bedrock_roots();
    if !roots.is_empty() {
        res.push(Launcher::Bedrock { roots });
    }
    let technic = app_folder(".technic", "technic", ".config/.technic");
    let modrinth = [
        app_folder("ModrinthApp", "ModrinthApp", ".local/share/ModrinthApp"),
        app_folder("com.modrinth.theseus", "com.modrinth.theseus", ".config/com.modrinth.theseus"),
    ];
    let instances = [
        (InstanceKind::MultiMc, root(&options.multimc_root, &[])),
        (InstanceKind::Technic, root(&options.technic_root, &[technic])),
        (InstanceKind::Modrinth, root(&options.modrinth_root, &modrinth)),
    ];
    res.extend(instances.into_iter().filter_map(|(kind, root)| Some(Launcher::Instances { kind, root: root? })));
    let hytale = app_folder("Hytale", "hytale", "hytale");
    res.extend(root(&options.hytale_root, &[hytale]).map(|root| Launcher::Hytale { root }));
    for saves in &options.additional_saves {
        if saves.path.is_dir() {
            res.push(Launcher::Saves(saves.clone()));
        } else {
            log::warn(format_args!("The folder with worlds {} does not exist", saves.path.display()));
        }
    }
    res
}

/// The configured folder of a launcher, or the first of the usual ones that exists.
fn root(configured: &Option<PathBuf>, usual: &[Option<PathBuf>]) -> Option<PathBuf> {
    let Some(root) = configured else {
        return usual.iter().flatten().find(|f| f.is_dir()).cloned();
    };
    if root.is_dir() {
        return Some(root.clone());
    }
    log::warn(format_args!("The launcher folder {} does not exist", root.display()));
    None
}

/// A folder that an environment variable points to.
fn base_folder(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute())
}

/// Where a program keeps its data: `windows` in `%APPDATA%`, `mac` in `Application Support` or
/// `linux` in the home folder.
fn app_folder(windows: &str, mac: &str, linux: &str) -> Option<PathBuf> {
    if cfg!(windows) {
        Some(base_folder("APPDATA")?.join(windows))
    } else if cfg!(target_os = "macos") {
        Some(base_folder("HOME")?.join("Library/Application Support").join(mac))
    } else {
        Some(base_folder("HOME")?.join(linux))
    }
}

fn bedrock_roots() -> Vec<PathBuf> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let users = base_folder("APPDATA").map(|b| files::folders(&b.join("Minecraft Bedrock/Users"))).unwrap_or_default();
    let mut res: Vec<PathBuf> = users.into_iter().map(|u| u.path.join("games/com.mojang")).collect();
    // Older versions were store apps.
    res.extend(base_folder("LOCALAPPDATA").map(|b| {
        b.join("Packages/Microsoft.MinecraftUWP_8wekyb3d8bbwe/LocalState/games/com.mojang")
    }));
    res.retain(|f| f.is_dir());
    res
}

/// The version to use when nobody chooses one.
pub fn newest_version(launchers: &[Launcher]) -> Option<GameVersion> {
    launchers.iter().flat_map(Launcher::versions).max_by(GameVersion::cmp_age)
}

/// The release version of Hytale, which comes after the one for testing.
pub fn default_hytale_version(launchers: &[Launcher]) -> Option<GameVersion> {
    let mut versions: Vec<GameVersion> = launchers.iter().flat_map(Launcher::hytale_versions).collect();
    versions.truncate(2);
    versions.pop()
}

impl Launcher {
    pub fn name(&self) -> &str {
        match self {
            Self::Online { .. } => "MC",
            Self::Java { .. } => "Java Edition",
            Self::Bedrock { .. } => "Bedrock Edition",
            Self::Instances { kind, .. } => kind.name(),
            Self::Hytale { .. } => "Hytale",
            Self::Saves(saves) => &saves.name,
        }
    }

    fn roots(&self) -> &[PathBuf] {
        match self {
            Self::Online { .. } => &[],
            Self::Bedrock { roots } => roots,
            Self::Java { root } | Self::Instances { root, .. } | Self::Hytale { root } => std::slice::from_ref(root),
            Self::Saves(saves) => std::slice::from_ref(&saves.path),
        }
    }

    /// Whether the world is in one of the folders of the launcher.
    pub fn owns(&self, world: &Path) -> bool {
        self.roots().iter().any(|root| is_inside(world, root))
    }

    /// The versions of Minecraft, newest first.
    pub fn versions(&self) -> Vec<GameVersion> {
        let mut res = match self {
            Self::Online { versions } => {
                let mut versions = versions.lock();
                if versions.is_none() {
                    match online_versions() {
                        Ok(found) => *versions = Some(found),
                        Err(e) => log::warn(format_args!("Could not get the list of Minecraft versions: {e}")),
                    }
                }
                versions.clone().unwrap_or_default()
            }
            Self::Java { root } => self.versions_in(&root.join("versions"), "MC", |folder| {
                Some(folder.path.join(format!("{}.jar", folder.name))).filter(|f| f.is_file())
            }),
            Self::Instances { kind, root } => {
                self.versions_in(&root.join(kind.versions_folder()), kind.name(), find_jar)
            }
            Self::Bedrock { .. } | Self::Hytale { .. } | Self::Saves(_) => Vec::new(),
        };
        res.sort_by(|a, b| b.cmp_age(a));
        res
    }

    fn versions_in(
        &self,
        folder: &Path,
        prefix: &str,
        jar: impl Fn(&files::FolderEntry) -> Option<PathBuf>,
    ) -> Vec<GameVersion> {
        let version = |folder: files::FolderEntry| {
            let jar = jar(&folder)?;
            let info = json::read_optional(&jar.with_extension("json"));
            Some(GameVersion {
                name: format!("{prefix}/{}", folder.name),
                released: info.and_then(|i| i.get_text("releaseTime")),
                source: VersionSource::File(jar),
                launcher: self.name().to_owned(),
            })
        };
        files::folders(folder).into_iter().filter_map(version).collect()
    }

    /// The installed versions of Hytale.
    pub fn hytale_versions(&self) -> Vec<GameVersion> {
        let Self::Hytale { root } = self else { return Vec::new() };
        let version = |folder: files::FolderEntry| {
            let assets = folder.path.join("package/game/latest/Assets.zip");
            assets.is_file().then(|| GameVersion {
                name: folder.name,
                source: VersionSource::File(assets),
                released: None,
                launcher: self.name().to_owned(),
            })
        };
        files::folders(&root.join("install")).into_iter().filter_map(version).collect()
    }

    pub fn worlds(&self) -> Vec<WorldSave> {
        match self {
            Self::Online { .. } => Vec::new(),
            Self::Java { root } => self.worlds_in(&root.join("saves"), ""),
            Self::Bedrock { roots } => {
                roots.iter().flat_map(|root| self.worlds_in(&root.join("minecraftWorlds"), "")).collect()
            }
            Self::Instances { kind, root } => files::folders(&root.join(kind.instances_folder()))
                .into_iter()
                .flat_map(|i| self.worlds_in(&kind.game_folder(&i.path).join("saves"), &format!("{}/", i.name)))
                .collect(),
            Self::Hytale { root } => self.worlds_in(&root.join("UserData/Saves"), ""),
            Self::Saves(saves) => self.worlds_in(&saves.path, ""),
        }
    }

    fn worlds_in(&self, saves: &Path, prefix: &str) -> Vec<WorldSave> {
        let world = |entry: files::FolderEntry| {
            let folder = entry.path;
            let modified = |file: &str| std::fs::metadata(folder.join(file)).and_then(|m| m.modified()).ok();
            // Both editions of Minecraft have a `level.dat`, but only one has a file with the name.
            let (name, icon, last_played) = if let Ok(name) = std::fs::read(folder.join("levelname.txt")) {
                let name = String::from_utf8_lossy(&name).lines().next().unwrap_or_default().to_owned();
                (name, "world_icon.jpeg", modified("level.dat"))
            } else if folder.join("universe").is_dir() {
                (entry.name, "preview.png", modified("config.json").or_else(|| modified("")))
            } else {
                (entry.name, "icon.png", Some(modified("level.dat")?))
            };
            Some(WorldSave {
                name: format!("{prefix}{name}"),
                icon: folder.join(icon),
                folder,
                launcher: self.name().to_owned(),
                last_played,
            })
        };
        files::folders(saves).into_iter().filter_map(world).collect()
    }

    /// Everything that packs can be made from.
    pub fn sources(&self) -> Vec<PackSource> {
        let single = |name: String, file: PathBuf| PackSource {
            name,
            launcher: Some(self.name().to_owned()),
            files: vec![file],
        };
        let packs = |folder: &Path, marker: &str, prefix: &str| -> Vec<PackSource> {
            let packs = source::packs_in(folder, marker).into_iter();
            packs.map(|p| single(format!("{prefix}{}", p.name), p.path)).collect()
        };
        match self {
            Self::Online { .. } | Self::Saves(_) => Vec::new(),
            Self::Java { root } => {
                let mut res = packs(&root.join("resourcepacks"), "pack.mcmeta", "");
                let mods = files::walk(&root.join("mods"), &["jar"]);
                res.extend(mods.into_iter().map(|(name, path)| single(format!("{name}.jar"), path)));
                res
            }
            Self::Bedrock { roots } => {
                const FOLDERS: [&str; 4] =
                    ["resource_packs", "behavior_packs", "development_resource_packs", "development_behavior_packs"];
                let all = roots.iter().flat_map(|root| FOLDERS.iter().map(move |f| (root, f)));
                all.flat_map(|(root, f)| packs(&root.join(f), "manifest.json", &format!("{f}/"))).collect()
            }
            Self::Instances { kind, root } => {
                let mut res = Vec::new();
                for instance in files::folders(&root.join(kind.instances_folder())) {
                    let game = kind.game_folder(&instance.path);
                    res.extend(packs(&game.join("resourcepacks"), "pack.mcmeta", &format!("{}/", instance.name)));
                    res.extend(self.mods(&game, format!("{} Mods", instance.name)));
                }
                res
            }
            Self::Hytale { root } => self.with_name(source::hytale_mods(&root.join("UserData/Mods"))),
        }
    }

    fn with_name(&self, mut sources: Vec<PackSource>) -> Vec<PackSource> {
        sources.iter_mut().for_each(|s| s.launcher = Some(self.name().to_owned()));
        sources
    }

    fn mods(&self, game: &Path, name: String) -> Option<PackSource> {
        let files = jars_in(&game.join("mods"));
        (!files.is_empty()).then(|| PackSource { name, launcher: Some(self.name().to_owned()), files })
    }

    /// The mods of the instance that a world belongs to.
    fn sources_of_world(&self, world: &Path) -> Vec<PackSource> {
        match self {
            Self::Instances { kind, root } => {
                let instances = files::folders(&root.join(kind.instances_folder()));
                let Some(instance) = instances.into_iter().find(|i| is_inside(world, &i.path)) else {
                    return Vec::new();
                };
                let name = format!("{} {} Mods", self.name(), instance.name);
                self.mods(&kind.game_folder(&instance.path), name).into_iter().collect()
            }
            Self::Hytale { root } => {
                let enabled = source::enabled_hytale_mods(world);
                if enabled.is_empty() {
                    return Vec::new();
                }
                let mut mods = source::hytale_mods(&root.join("UserData/Mods"));
                mods.retain(|m| enabled.contains(&m.name));
                self.with_name(mods)
            }
            Self::Online { .. } | Self::Java { .. } | Self::Bedrock { .. } | Self::Saves(_) => Vec::new(),
        }
    }
}

fn is_inside(path: &Path, folder: &Path) -> bool {
    let absolute = |p: &Path| std::path::absolute(p).unwrap_or_else(|_| p.to_owned());
    absolute(path).starts_with(absolute(folder))
}

/// The jar of the game in the folder of a version or modpack.
fn find_jar(folder: &files::FolderEntry) -> Option<PathBuf> {
    let usual = [folder.path.join(format!("{}.jar", folder.name)), folder.path.join("bin/minecraft.jar")];
    let is_game = |jar: &PathBuf| {
        let archive = std::fs::File::open(jar).ok().and_then(|f| zip::ZipArchive::new(f).ok());
        archive.is_some_and(|a| a.index_for_name("version.json").is_some())
    };
    let found = usual.into_iter().find(|f| f.is_file());
    found.or_else(|| jars_in(&folder.path).into_iter().find(is_game))
}

fn online_versions() -> std::io::Result<Vec<GameVersion>> {
    let manifest = http::get_json("https://piston-meta.mojang.com/mc/game/version_manifest.json")?;
    let mut has_snapshot = false;
    let version = |entry: &json::Value| {
        // One snapshot is enough: there are hundreds of them.
        if entry.get_text("type").as_deref() == Some("snapshot") && std::mem::replace(&mut has_snapshot, true) {
            return None;
        }
        Some(GameVersion {
            name: entry.get_text("id")?,
            source: VersionSource::Manifest(entry.get_text("url")?),
            released: entry.get_text("releaseTime"),
            launcher: "MC".to_owned(),
        })
    };
    Ok(manifest.get_array("versions").into_iter().flatten().filter_map(version).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::WorldKind;

    fn write(path: PathBuf, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn finds_worlds_and_mods_of_instances() {
        let root = std::env::temp_dir().join("miex_launcher_test");
        write(root.join("profiles/Pack/saves/One/level.dat"), "");
        write(root.join("profiles/Pack/saves/not a world/readme.txt"), "");
        write(root.join("profiles/Pack/mods/sub/a.jar"), "a");
        write(root.join("profiles/Pack 2/mods/b.jar"), "b");
        write(root.join("profiles/Pack 2/saves/Two/levelname.txt"), "Named\nx");
        let launcher = Launcher::Instances { kind: InstanceKind::Modrinth, root: root.clone() };
        let names: Vec<String> = launcher.worlds().into_iter().map(|w| w.name).collect();
        assert_eq!(names, ["Pack/One", "Pack 2/Named"]);
        assert_eq!(launcher.sources().len(), 2);

        let world = root.join("profiles/Pack 2/saves/Two");
        let sources = sources_of_world(&world, WorldKind::Java, &[launcher]);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].name, "Modrinth Pack 2 Mods");
        assert_eq!(sources[0].hashes(), ["62"]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
