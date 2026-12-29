//! Textures that the exporter creates or downloads, such as signs, banners and player skins.

use crate::image::Image;
use crate::options::AppOptions;
use crate::util::log;
use parking_lot::RwLock;
use std::io;
use std::path::PathBuf;

/// Where generated textures go. By default they are kept in a pack, which makes them available to
/// later exports. They can also be saved next to each export.
#[derive(Default)]
pub struct GeneratedTextures {
    /// The `_chunks` folder of the export that is running, if textures are saved with it.
    export_folder: RwLock<Option<PathBuf>>,
}

impl GeneratedTextures {
    /// Has to be called when an export starts. Ids of textures from before are not valid in the
    /// new export when they are saved with it.
    pub fn set_export_folder(&self, options: &AppOptions, chunks_folder: Option<PathBuf>) {
        *self.export_folder.write() = chunks_folder.filter(|_| options.store_generated_in_export);
    }

    /// The resource name of a generated texture.
    pub fn id(&self, name: &str) -> String {
        let name = name.replace(':', "/");
        let folder = self.export_folder.read();
        match folder.as_ref().and_then(|f| f.file_name()) {
            Some(folder) => format!("./{}/textures/{name}", folder.to_string_lossy()),
            None => format!("miex:{name}"),
        }
    }

    pub fn file(&self, options: &AppOptions, name: &str) -> PathBuf {
        let mut name = name.replace(':', "/");
        if !name.rsplit('/').next().is_some_and(|n| n.contains('.')) {
            name.push_str(".png");
        }
        match self.export_folder.read().as_ref() {
            Some(folder) => folder.join("textures").join(name),
            None => options.packs.join(&options.generated_pack).join("assets/miex/textures").join(name),
        }
    }

    pub fn exists(&self, options: &AppOptions, name: &str) -> bool {
        self.file(options, name).is_file()
    }

    /// Saves the image and returns the id of the texture. The caller has to pass the file to
    /// [`crate::pack::PackData::file_changed`], or use [`crate::session::Session::write_texture`].
    pub fn write(&self, options: &AppOptions, name: &str, image: &Image) -> io::Result<String> {
        let file = self.file(options, name);
        std::fs::create_dir_all(file.parent().unwrap_or(&file))?;
        image.write(&file)?;
        Ok(self.id(name))
    }

    /// Downloads the texture if it does not exist yet. Returns the id in any case, so that the
    /// export refers to where the texture should be.
    pub fn download(&self, options: &AppOptions, name: &str, url: &str) -> String {
        let file = self.file(options, name);
        if !file.is_file() {
            if options.offline {
                log::warn_once(format_args!("Not downloading the texture {url} in offline mode"));
            } else if let Err(e) = download(url, &file) {
                log::warn_once(format_args!("Could not download the texture {url}: {e}"));
            }
        }
        self.id(name)
    }
}

const MAX_DOWNLOAD: u64 = 32 << 20;

fn download(url: &str, file: &std::path::Path) -> io::Result<()> {
    let response = ureq::get(url).timeout(std::time::Duration::from_secs(20)).call().map_err(io::Error::other)?;
    let mut data = Vec::new();
    io::Read::read_to_end(&mut io::Read::take(response.into_reader(), MAX_DOWNLOAD), &mut data)?;
    std::fs::create_dir_all(file.parent().unwrap_or(file))?;
    // Other threads may be looking for the file, so it has to appear with all of its content.
    let partial = file.with_extension(format!("{:?}.part", std::thread::current().id()));
    std::fs::write(&partial, data)?;
    std::fs::rename(partial, file)
}
