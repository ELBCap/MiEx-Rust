//! Folders and switches that come from environment variables and the command line.

use crate::environment::Environment;
use crate::util::log;
use std::path::{Path, PathBuf};

/// A folder with worlds that no launcher manages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavesFolder {
    pub name: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug)]
pub struct AppOptions {
    pub home: PathBuf,
    /// The folder that holds the installed resource packs.
    pub packs: PathBuf,
    /// What exported files write in front of the path of a texture. End with a slash.
    pub usd_prefix: String,
    pub mtlx_prefix: String,
    pub json_prefix: String,
    pub minecraft_root: Option<PathBuf>,
    pub multimc_root: Option<PathBuf>,
    pub technic_root: Option<PathBuf>,
    pub modrinth_root: Option<PathBuf>,
    pub hytale_root: Option<PathBuf>,
    pub additional_saves: Vec<SavesFolder>,
    pub usdcat: Option<PathBuf>,
    pub log_file: PathBuf,
    pub default_packs: Vec<String>,
    /// Copy the textures into the export folder instead of referring to the installed packs.
    pub portable: bool,
    /// Never use the network.
    pub offline: bool,
    pub github_repositories: Vec<String>,
    pub store_generated_in_export: bool,
    /// The pack that receives generated textures.
    pub generated_pack: String,
    pub skip_world_pack_check: bool,
    /// Tell the user which built-in files were updated.
    pub show_updated_files: bool,
    pub output: Option<PathBuf>,
    pub world: Option<PathBuf>,
    pub cli: bool,
    pub command_stdin: bool,
    pub command: Option<String>,
    pub command_file: Option<PathBuf>,
    pub cli_auto_quit: bool,
}

/// The path as other programs expect it: absolute, with forward slashes and a final slash.
pub fn url_prefix(path: &Path) -> String {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    with_slash(absolute.to_string_lossy().replace('\\', "/"))
}

fn with_slash(mut path: String) -> String {
    if !path.ends_with('/') {
        path.push('/');
    }
    path
}

fn default_log_file(env: &Environment) -> PathBuf {
    let path = env.path("MIEX_LOG_FILE").unwrap_or_else(|| "./log.txt".into());
    if !env.switch("MIEX_LOG_FILE_ADD_DATETIME") {
        return path;
    }
    let seconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let extension = path.extension().map_or("txt".into(), |e| e.to_string_lossy().into_owned());
    path.with_file_name(format!("{stem}_{}.{extension}", timestamp(seconds)))
}

/// UTC time as `2024_01_31T23_59_59`.
fn timestamp(seconds: u64) -> String {
    let (days, time) = ((seconds / 86400) as i64, seconds % 86400);
    // Days to civil date, with years that start in March so that leap days come last.
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}_{month:02}_{day:02}T{:02}_{:02}_{:02}", time / 3600, time / 60 % 60, time % 60)
}

impl AppOptions {
    /// The options from the env file and the variables of the process.
    pub fn from_env() -> Self {
        let file = Environment::default_file();
        let env = Environment::load(&file).unwrap_or_else(|e| {
            log::warn(format_args!("Could not read {}: {e}", file.display()));
            Environment::default()
        });
        Self::from_environment(&env)
    }

    /// The options from the environment and the command line. Opens the log file as well.
    pub fn from_process() -> Result<Self, String> {
        let mut options = Self::from_env();
        options.apply_args(std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()))?;
        if let Err(e) = log::set_file(&options.log_file) {
            log::warn(format_args!("Could not write to {}: {e}", options.log_file.display()));
        }
        Ok(options)
    }

    pub fn from_environment(env: &Environment) -> Self {
        let packs = env.path("MIEX_RESOURCEPACK_DIR").unwrap_or_else(|| "./resources".into());
        let prefix = |name| env.get(name).map_or_else(|| url_prefix(&packs), with_slash);
        let usdcat = env.path("MIEX_USDCAT_EXE").unwrap_or_else(|| "./usdcat/usdcat.exe".into());
        Self {
            home: env.path("MIEX_HOME_DIR").unwrap_or_else(|| "./".into()),
            usd_prefix: prefix("MIEX_RESOURCEPACK_USD_PREFIX"),
            mtlx_prefix: prefix("MIEX_RESOURCEPACK_MTLX_PREFIX"),
            json_prefix: prefix("MIEX_RESOURCEPACK_JSON_PREFIX"),
            packs,
            minecraft_root: env.path("MIEX_MINECRAFT_ROOT_DIR"),
            multimc_root: env.path("MIEX_MULTIMC_ROOT_DIR"),
            technic_root: env.path("MIEX_TECHNIC_ROOT_DIR"),
            modrinth_root: env.path("MIEX_MODRINTH_ROOT_DIR"),
            hytale_root: env.path("MIEX_HYTALE_ROOT_DIR"),
            additional_saves: env.get("MIEX_ADDITIONAL_SAVE_DIRS").map_or(Vec::new(), |v| split_saves(&v)),
            usdcat: Some(usdcat).filter(|p| p.is_file()),
            log_file: default_log_file(env),
            default_packs: Vec::new(),
            portable: env.switch("MIEX_PORTABLE_EXPORTS"),
            offline: env.switch("MIEX_OFFLINE_MODE"),
            github_repositories: env.get("MIEX_GITHUB_REPO").map_or_else(
                || vec!["BramStoutProductions/MiEx".to_owned()],
                |v| split_list(&v),
            ),
            store_generated_in_export: env.switch("MIEX_STORE_GEN_TEX_IN_EXPORT"),
            generated_pack: env.get("MIEX_GEN_TEX_RP_NAME").unwrap_or_else(|| "base_resource_pack".into()),
            skip_world_pack_check: env.switch("MIEX_SKIP_WORLD_RESOURCEPACK_CHECK"),
            show_updated_files: env.switch("MIEX_BUILT_IN_FILES_SHOW_PROMPT"),
            output: None,
            world: None,
            cli: false,
            command_stdin: false,
            command: None,
            command_file: None,
            cli_auto_quit: false,
        }
    }

    /// Applies command line arguments. Names are not case-sensitive.
    pub fn apply_args(&mut self, args: impl IntoIterator<Item = String>) -> Result<(), String> {
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
            match arg.to_ascii_lowercase().as_str() {
                "-homedir" => self.home = value()?.into(),
                "-rpdir" => {
                    let old = url_prefix(&self.packs);
                    self.packs = value()?.into();
                    for prefix in [&mut self.usd_prefix, &mut self.mtlx_prefix, &mut self.json_prefix] {
                        if *prefix == old {
                            *prefix = url_prefix(&self.packs);
                        }
                    }
                }
                "-rpusdprefix" => self.usd_prefix = with_slash(value()?),
                "-rpmtlxprefix" => self.mtlx_prefix = with_slash(value()?),
                "-rpjsonprefix" => self.json_prefix = with_slash(value()?),
                "-mcrootdir" => self.minecraft_root = Some(value()?.into()),
                "-multimcrootdir" => self.multimc_root = Some(value()?.into()),
                "-technicrootdir" => self.technic_root = Some(value()?.into()),
                "-modrinthrootdir" => self.modrinth_root = Some(value()?.into()),
                "-hytalerootdir" => self.hytale_root = Some(value()?.into()),
                "-additionalsavedirs" => self.additional_saves = split_saves(&value()?),
                "-usdcatexe" => self.usdcat = Some(PathBuf::from(value()?)).filter(|p| p.is_file()),
                "-log" => self.log_file = value()?.into(),
                "-resourcepack" => self.default_packs.push(value()?),
                // Only made sense when the map was drawn by a fixed set of threads.
                "-numuithreads" => drop(value()?),
                "-portableexports" => self.portable = true,
                "-offlinemode" => self.offline = true,
                "-githubrepo" => self.github_repositories = split_list(&value()?),
                "-storegentexinexport" => self.store_generated_in_export = true,
                "-gentexrpname" => self.generated_pack = value()?,
                "-skipworldresourcepackcheck" => self.skip_world_pack_check = true,
                "-output" => self.output = Some(value()?.into()),
                "-world" => self.world = Some(value()?.into()),
                "-cli" => self.cli = true,
                "-commandstdin" => self.command_stdin = true,
                "-command" => self.command = Some(value()?),
                "-commandfile" => self.command_file = Some(value()?.into()),
                "-cliautoquit" => self.cli_auto_quit = true,
                // What the system does when a folder is dropped onto the program.
                _ if Path::new(&arg).is_dir() => self.world = Some(arg.into()),
                _ => log::warn(format_args!("Unknown argument {arg}")),
            }
        }
        Ok(())
    }

    /// The path of a file inside the packs folder, relative to it and with forward slashes.
    pub fn relative_to_packs(&self, path: &Path) -> Option<String> {
        Some(path.strip_prefix(&self.packs).ok()?.to_string_lossy().replace('\\', "/"))
    }
}

fn split_list(value: &str) -> Vec<String> {
    value.split(';').filter(|v| !v.is_empty()).map(str::to_owned).collect()
}

/// Reads `<name>|<folder>;<folder>`.
fn split_saves(value: &str) -> Vec<SavesFolder> {
    let folder = |entry: &str| {
        let (name, path) = entry.split_once('|').unwrap_or(("Save Dir", entry));
        SavesFolder { name: name.to_owned(), path: path.into() }
    };
    value.split(';').filter(|v| !v.is_empty()).map(folder).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_timestamps() {
        assert_eq!(timestamp(0), "1970_01_01T00_00_00");
        assert_eq!(timestamp(1_709_210_096), "2024_02_29T12_34_56");
    }

    #[test]
    fn parses_arguments() {
        let mut options = AppOptions::from_env();
        let args = ["-RPDIR", "D:/packs", "-offlineMode", "-mcRootDir", "C:/mc"].map(String::from);
        options.apply_args(args).unwrap();
        assert!(options.offline && options.usd_prefix.ends_with("/packs/"));
        assert_eq!(options.minecraft_root, Some("C:/mc".into()));
        assert!(options.apply_args(["-world".to_owned()]).is_err());
        options.apply_args(["-additionalSaveDirs", "Mine|C:/a;D:/b"].map(String::from)).unwrap();
        assert_eq!(options.additional_saves[0], SavesFolder { name: "Mine".into(), path: "C:/a".into() });
        assert_eq!(options.additional_saves[1].name, "Save Dir");
    }
}
