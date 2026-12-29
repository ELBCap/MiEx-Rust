//! The `MIEX_*` variables. They come from the environment, or from an env file that overrides it.

use crate::util::json::{JsonExt, Object, Value};
use indexmap::IndexMap;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VariableKind {
    Text,
    File,
    Folder,
    Integer,
    Switch,
    /// Separated by semicolons.
    TextList,
    FolderList,
}

pub struct Variable {
    pub name: &'static str,
    pub kind: VariableKind,
    pub default: Option<&'static str>,
    pub description: &'static str,
}

const fn var(
    name: &'static str,
    kind: VariableKind,
    default: Option<&'static str>,
    description: &'static str,
) -> Variable {
    Variable { name, kind, default, description }
}

use VariableKind::{File, Folder, FolderList, Integer, Switch, Text, TextList};

#[rustfmt::skip]
pub static VARIABLES: &[Variable] = &[
    var("MIEX_HOME_DIR", Folder, Some("./"),
        "The default directory opened up when launching a file browser."),
    var("MIEX_LOG_FILE", File, Some("./log.txt"),
        "The path to the log file where it should write the log into."),
    var("MIEX_LOG_FILE_ADD_DATETIME", Switch, Some("0"),
        "Whether to add the date time at the end of the file name of the log file."),
    var("MIEX_USDCAT_EXE", File, Some("./usdcat/usdcat.exe"),
        "The path to the usdcat executable. If it exists, it will use this to convert the USD files to USDC \
         (binary) files. USDC files are more efficient."),
    var("MIEX_RESOURCEPACK_DIR", Folder, Some("./resources"),
        "The folder containing all of the resource packs."),
    var("MIEX_RESOURCEPACK_JSON_PREFIX", Text, None,
        "The path prefix used when exporting materials to JSON. The internal paths are relative to the \
         MIEX_RESOURCEPACK_DIR folder, and the path prefix is used to construct the final path. By default it \
         is set to the absolute path of MIEX_RESOURCEPACK_DIR"),
    var("MIEX_RESOURCEPACK_USD_PREFIX", Text, None,
        "The path prefix used when exporting materials to USD. The internal paths are relative to the \
         MIEX_RESOURCEPACK_DIR folder, and the path prefix is used to construct the final path. By default it \
         is set to the absolute path of MIEX_RESOURCEPACK_DIR"),
    var("MIEX_RESOURCEPACK_MTLX_PREFIX", Text, None,
        "The path prefix used when exporting materials to MaterialX. The internal paths are relative to the \
         MIEX_RESOURCEPACK_DIR folder, and the path prefix is used to construct the final path. By default it \
         is set to the absolute path of MIEX_RESOURCEPACK_DIR"),
    var("MIEX_ADDITIONAL_SAVE_DIRS", FolderList, None,
        "A semicolon separated list of directories containing world saves. Additionally, each entry can \
         specify a name using the following syntax <name>|<directory_path>"),
    var("MIEX_MINECRAFT_ROOT_DIR", Folder, None,
        "The path to the Minecraft launcher root directory. This allows MiEx to find Minecraft versions and \
         saves from the Minecraft launcher if it is installed somewhere other than the default location."),
    var("MIEX_MODRINTH_ROOT_DIR", Folder, None,
        "The path to the Modrinth root directory. This allows MiEx to find Minecraft versions and saves from \
         the Modrinth launcher."),
    var("MIEX_MULTIMC_ROOT_DIR", Folder, None,
        "The path to a MultiMC (or MultiMC derivative like Prism) root directory. This allows MiEx to find \
         Minecraft versions and saves from the MultiMC launcher."),
    var("MIEX_TECHNIC_ROOT_DIR", Folder, None,
        "The path to the Technic launcher root directory. This allows MiEx to find Minecraft versions and \
         saves from the Technic launcher."),
    var("MIEX_HYTALE_ROOT_DIR", Folder, None,
        "The path to the Hytale launcher root directory. This allows MiEx to find versions and saves from the \
         Hytale launcher."),
    var("MIEX_NUM_UI_THREADS", Integer, Some("4"),
        "The number of threads that MiEx should leave, at the minimum, for the user interface, other \
         programs, and your OS."),
    var("MIEX_PORTABLE_EXPORTS", Switch, Some("0"),
        "Whether MiEx should make exports with all files used inside of the export's chunks folder, making \
         the export fully portable. By default MiEx puts in the paths to the files directly in the resource \
         pack folders, which prevents lots of unnecessary duplicate files, but makes it difficult to share \
         exports."),
    var("MIEX_GITHUB_REPO", TextList, Some("BramStoutProductions/MiEx"),
        "The GitHub repository that MiEx should check for the latest versions of the built-in files. You can \
         change this if, for example, you're working in a team and want to have your own set of built-in \
         files. Multiple repositories can be specified by separating them with a semicolon. In that case, it \
         checks the repositories in order."),
    var("MIEX_OFFLINE_MODE", Switch, Some("0"),
        "Puts MiEx into offline mode where it won't check GitHub for new versions of MiEx or new built-in \
         files."),
    var("MIEX_STORE_GEN_TEX_IN_EXPORT", Switch, Some("0"),
        "If true, textures generated by MiEx (banners, player skins) are stored in the chunks folder of the \
         export. If false, they are stored in a resource pack."),
    var("MIEX_GEN_TEX_RP_NAME", Text, None,
        "The resource pack name to put textures generated by MiEx into. By default they are put into the \
         base_resource_pack."),
    var("MIEX_BUILT_IN_FILES_SHOW_PROMPT", Switch, Some("0"),
        "When built-in files are updated, show a prompt with which files were updated."),
    var("MIEX_SKIP_WORLD_RESOURCEPACK_CHECK", Switch, Some("0"),
        "When a world is opened up, skip checking for any resource packs that the world might need."),
];

impl Variable {
    /// The value with the type that fits the variable. `None` if the text is not valid.
    pub fn to_json(&self, value: &str) -> Option<Value> {
        Some(match self.kind {
            Text | File | Folder => value.into(),
            Integer => value.trim().parse::<i32>().ok()?.into(),
            Switch => is_on(value).into(),
            TextList | FolderList => value.split(';').collect(),
        })
    }
}

fn is_on(value: &str) -> bool {
    value.starts_with(['t', 'T', '1'])
}

/// The variables that are set in the env file. All others are looked up in the process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Environment {
    pub values: IndexMap<String, String>,
}

impl Environment {
    /// `MIEX_ENV_FILE`, or `miex.env` in the working directory.
    pub fn default_file() -> PathBuf {
        std::env::var_os("MIEX_ENV_FILE").filter(|v| !v.is_empty()).map_or_else(|| "./miex.env".into(), PathBuf::from)
    }

    pub fn load(file: &Path) -> io::Result<Self> {
        match std::fs::read_to_string(file) {
            Ok(text) => Ok(Self::parse(&text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    fn parse(text: &str) -> Self {
        let entries = text.lines().filter_map(parse_line);
        Self { values: entries.map(|(k, v)| (k.to_owned(), v.to_owned())).collect() }
    }

    /// Writes the values. Comments that are in the file stay where they are.
    pub fn save(&self, file: &Path) -> io::Result<()> {
        let old = match std::fs::read_to_string(file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            other => other?,
        };
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(file, self.merge_into(&old))
    }

    fn merge_into(&self, old: &str) -> String {
        let mut remaining = self.values.clone();
        let mut res = String::new();
        for line in old.lines() {
            match parse_line(line) {
                None => res += &format!("{line}\n"),
                Some((key, _)) => {
                    if let Some(value) = remaining.shift_remove(key) {
                        res += &format!("{key}={value}\n");
                    }
                }
            }
        }
        res.extend(remaining.iter().map(|(key, value)| format!("{key}={value}\n")));
        res
    }

    pub fn get(&self, name: &str) -> Option<String> {
        self.values.get(name).cloned().or_else(|| std::env::var(name).ok()).filter(|v| !v.is_empty())
    }

    pub fn switch(&self, name: &str) -> bool {
        self.get(name).is_some_and(|v| is_on(&v))
    }

    pub fn path(&self, name: &str) -> Option<PathBuf> {
        self.get(name).map(PathBuf::from)
    }

    /// An empty value removes the variable, so that the one of the process counts again.
    pub fn set(&mut self, name: &str, value: &str) {
        // A line break would add another variable to the file.
        let value = value.lines().next().unwrap_or_default();
        if value.is_empty() {
            self.values.shift_remove(name);
        } else if !name.is_empty() && !name.contains(['=', '\n', '\r']) {
            self.values.insert(name.to_owned(), value.to_owned());
        }
    }

    pub fn to_json(&self, only_in_file: bool, with_defaults: bool) -> Value {
        let mut res = Object::new();
        for variable in VARIABLES {
            if only_in_file && !self.values.contains_key(variable.name) {
                continue;
            }
            let value = self.get(variable.name).or_else(|| variable.default.filter(|_| with_defaults).map(str::to_owned));
            if let Some(value) = value.and_then(|v| variable.to_json(&v)) {
                res.insert(variable.name.to_owned(), value);
            }
        }
        Value::Object(res)
    }

    pub fn apply_json(&mut self, settings: &Object) {
        for (name, value) in settings {
            let text = match value {
                Value::Array(items) => items.iter().filter_map(JsonExt::text).collect::<Vec<_>>().join(";"),
                other => other.text().unwrap_or_default(),
            };
            self.set(name, &text);
        }
    }
}

fn parse_line(line: &str) -> Option<(&str, &str)> {
    line.split_once('=').filter(|(key, _)| !key.is_empty() && !key.starts_with('#'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    #[test]
    fn keeps_comments_when_saving() {
        let old = "# paths\nMIEX_HOME_DIR=C:/a=b\nMIEX_LOG_FILE=x\n";
        let mut env = Environment::parse(old);
        assert_eq!(env.get("MIEX_HOME_DIR").as_deref(), Some("C:/a=b"));
        env.set("MIEX_LOG_FILE", "");
        env.apply_json(json!({ "MIEX_ADDITIONAL_SAVE_DIRS": ["a|C:/x", "D:/y"], "MIEX_OFFLINE_MODE": true }).as_object().unwrap());
        let saved = env.merge_into(old);
        assert_eq!(
            saved,
            "# paths\nMIEX_HOME_DIR=C:/a=b\nMIEX_ADDITIONAL_SAVE_DIRS=a|C:/x;D:/y\nMIEX_OFFLINE_MODE=true\n"
        );
        assert_eq!(Environment::parse(&saved), env);
        let json = env.to_json(true, false);
        assert_eq!(json["MIEX_ADDITIONAL_SAVE_DIRS"], json!(["a|C:/x", "D:/y"]));
        assert_eq!(json["MIEX_OFFLINE_MODE"], true);
    }

    #[test]
    fn values_cannot_add_lines() {
        let mut env = Environment::default();
        env.set("A", "1\nB=2");
        env.set("X=Y", "1");
        assert_eq!(env.merge_into(""), "A=1\n");
    }
}
