//! Resource packs that show what the program can do, from the repositories.

use super::archive::Installer;
use super::{download, download_json, TemporaryFile, ToolError};
use crate::options::AppOptions;
use crate::util::json::ObjectExt;
use crate::util::log;
use crate::util::progress::Progress;

const FOLDER: &str = "extras/example_resource_packs";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExamplePack {
    pub name: String,
    pub repository: String,
}

/// The packs that can be downloaded. Fails if no repository can be reached.
pub fn list(options: &AppOptions) -> Result<Vec<ExamplePack>, ToolError> {
    let mut res: Vec<ExamplePack> = Vec::new();
    let mut error = None;
    let mut success = false;
    for repository in &options.github_repositories {
        match download_json(options, &format!("https://api.github.com/repos/{repository}/contents/{FOLDER}")) {
            Ok(entries) => {
                success = true;
                for name in entries.as_array().into_iter().flatten().filter_map(|e| e.get_text("name")) {
                    if !res.iter().any(|p| p.name == name) {
                        res.push(ExamplePack { name, repository: repository.clone() });
                    }
                }
            }
            Err(e) => error = error.or(Some(e)),
        }
    }
    match error {
        Some(e) if !success => Err(e),
        _ => Ok(res),
    }
}

/// Downloads packs by name. Files that a pack already has are replaced.
pub fn install(options: &AppOptions, names: &[String], progress: &Progress) -> Result<(), ToolError> {
    progress.begin("Downloading example resource packs", 0);
    let available = list(options)?;
    if let Some(unknown) = names.iter().find(|n| !available.iter().any(|p| p.name == **n)) {
        return Err(ToolError::Failed(format!("There is no example resource pack {unknown}")));
    }
    for repository in &options.github_repositories {
        let wanted: Vec<&str> = available
            .iter()
            .filter(|p| p.repository == *repository && names.contains(&p.name))
            .map(|p| p.name.as_str())
            .collect();
        if wanted.is_empty() {
            continue;
        }
        progress.begin("Downloading example resource packs", 0);
        let url = format!("https://api.github.com/repos/{repository}/zipball");
        let archive = TemporaryFile::new("examples.zip", &download(options, &url, 1 << 30, progress)?)?;
        progress.begin("Installing example resource packs", 0);
        let mut installer = Installer::new(&options.packs);
        installer.add_archive(&archive.0, |entry| select(entry, &wanted));
        installer.run(progress)?;
        wanted.iter().for_each(|name| log::info(format_args!("Installed the example resource pack {name}")));
    }
    progress.finish();
    Ok(())
}

/// The path in the packs folder. All entries are inside of a folder with the name of the commit.
fn select<'a>(entry: &'a str, wanted: &[&str]) -> Option<&'a str> {
    let (_, path) = entry.split_once('/')?;
    let path = path.strip_prefix(FOLDER)?.strip_prefix('/')?;
    let (pack, _) = path.split_once('/')?;
    wanted.contains(&pack).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_wanted_packs() {
        let entry = "Repo-abc/extras/example_resource_packs/PBR/assets/a.json";
        assert_eq!(select(entry, &["PBR"]), Some("PBR/assets/a.json"));
        assert_eq!(select(entry, &["Other"]), None);
        assert_eq!(select("Repo-abc/extras/example_resource_packs/readme.md", &["readme.md"]), None);
        assert_eq!(select("Repo-abc/src/PBR/a", &["PBR"]), None);
    }
}
