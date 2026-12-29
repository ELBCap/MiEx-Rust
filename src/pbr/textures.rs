//! Finds the images that a graph reads and decides where those that it writes go.

use super::lut::{self, Lut};
use super::raster::Raster;
use crate::pack::bedrock::BedrockPack;
use crate::pack::hytale::HytalePack;
use crate::pack::{split_resource_name, PackData, ResourcePack};
use crate::util::log;
use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use std::borrow::Cow;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Stands for the name of the texture that is being processed.
const TEXTURE: &str = "@texture@";
/// In the order in which they are looked for. The last one is for new files.
const EXTENSIONS: [&str; 3] = [".exr", ".tga", ".png"];

/// How the files in a pack are arranged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Java,
    Bedrock,
    Hytale,
}

impl Layout {
    pub fn of(folder: &Path) -> Self {
        if HytalePack::supports(folder) {
            Self::Hytale
        } else if BedrockPack::supports(folder) {
            Self::Bedrock
        } else {
            Self::Java
        }
    }

    fn path(self, folder: &Path, name: &str, extension: &str) -> PathBuf {
        let (kind, namespace, path) = split_resource_name(name, "textures");
        folder.join(match self {
            Self::Java => format!("assets/{namespace}/{kind}/{path}{extension}"),
            Self::Bedrock => format!("{kind}/{path}{extension}"),
            Self::Hytale => format!("Common/{path}{extension}"),
        })
    }
}

pub struct SaveTo {
    pub folder: PathBuf,
    pub layout: Layout,
}

/// What all textures have in common.
pub struct Environment<'a> {
    pub data: &'a PackData,
    /// From highest to lowest priority.
    pub packs: &'a [Arc<dyn ResourcePack>],
    /// Images are saved next to the textures if there is no other pack for them.
    pub save_to: Option<SaveTo>,
    pub luts: Mutex<FxHashMap<String, Option<Arc<Lut>>>>,
}

/// A texture that a graph is applied to.
pub struct Texture {
    pub name: String,
    pub path: PathBuf,
    /// An index into the packs.
    pub pack: usize,
}

enum Content {
    File(PathBuf),
    /// Temporary images never become files.
    Memory(Raster),
}

struct Written {
    name: String,
    extension: String,
    content: Content,
}

/// The images that the graphs for one texture can use.
pub struct Textures<'a> {
    environment: &'a Environment<'a>,
    texture: &'a Texture,
    written: Vec<Written>,
}

/// The parts of a name such as `{pack}minecraft:block/stone_n.png`.
struct ImageName<'n> {
    pack: Option<&'n str>,
    name: &'n str,
    extension: Option<&'n str>,
}

impl<'n> ImageName<'n> {
    fn parse(text: &'n str) -> Self {
        let (pack, text) = match text.strip_prefix('{').and_then(|t| t.split_once('}')) {
            Some((pack, rest)) => (Some(pack), rest),
            None => (None, text),
        };
        match text.rfind('.') {
            Some(dot) => Self { pack, name: &text[..dot], extension: Some(&text[dot..]) },
            None => Self { pack, name: text, extension: None },
        }
    }
}

impl<'a> Textures<'a> {
    pub fn new(environment: &'a Environment<'a>, texture: &'a Texture) -> Self {
        Self { environment, texture, written: Vec::new() }
    }

    /// The files that were created.
    pub fn into_files(self) -> impl Iterator<Item = PathBuf> {
        self.written.into_iter().filter_map(|written| match written.content {
            Content::File(path) => Some(path),
            Content::Memory(_) => None,
        })
    }

    pub fn read(&self, name: &str, linearise: bool) -> Result<Option<Raster>, String> {
        let image = ImageName::parse(name);
        if image.name == TEXTURE && image.pack.is_none() {
            return read(&self.texture.path, linearise).map(Some);
        }
        let name = image.name.replace(TEXTURE, &self.texture.name);
        let written = self.written.iter().rev().find(|written| {
            split_resource_name(&written.name, "textures") == split_resource_name(&name, "textures")
                && image.extension.is_none_or(|e| e.eq_ignore_ascii_case(&written.extension))
        });
        match written.map(|written| &written.content) {
            Some(Content::File(path)) => return read(path, linearise).map(Some),
            Some(Content::Memory(image)) => return Ok(Some(image.clone())),
            None => {}
        }
        let packs = self.environment.packs.iter();
        let mut packs = packs.filter(|p| image.pack.is_none_or(|id| p.info().id == id));
        let path = packs.find_map(|pack| self.find(pack.as_ref(), &name, image.extension));
        path.map(|path| read(&path, linearise)).transpose()
    }

    fn find(&self, pack: &dyn ResourcePack, name: &str, extension: Option<&str>) -> Option<PathBuf> {
        let (kind, category) = match Layout::of(&pack.info().folder) {
            Layout::Hytale => ("", "Common"),
            _ => ("textures", "assets"),
        };
        let find = |extension| pack.resource(self.environment.data, name, kind, category, extension);
        match extension {
            Some(extension) => find(extension),
            None => EXTENSIONS.iter().find_map(|extension| find(extension)),
        }
    }

    pub fn write(&mut self, name: &str, image: Cow<Raster>, temporary: bool) -> Result<(), String> {
        let target = ImageName::parse(name);
        let name = target.name.replace(TEXTURE, &self.texture.name);
        let path_for = |extension: &str| match &self.environment.save_to {
            Some(save_to) => save_to.layout.path(&save_to.folder, &name, extension),
            None => self.path_in_pack(&target, &name, extension),
        };
        let own_extension = self.texture.path.extension().map(|e| format!(".{}", e.to_string_lossy()));
        let extension = match (target.extension, own_extension) {
            (Some(extension), _) => extension.to_owned(),
            (None, Some(extension)) if target.name == TEXTURE => extension,
            _ => {
                let [others @ .., default] = EXTENSIONS;
                others.into_iter().find(|e| path_for(e).exists()).unwrap_or(default).to_owned()
            }
        };
        let path = path_for(&extension);
        if path == self.texture.path {
            return Err("a texture cannot replace itself, choose another name or a pack to save to".to_owned());
        }
        if path.components().any(|c| c == Component::ParentDir) {
            return Err(format!("the image {name} is outside of the pack"));
        }
        let content = if temporary {
            Content::Memory(image.into_owned())
        } else {
            image.write(&path).map_err(|e| format!("could not write {}: {e}", path.display()))?;
            Content::File(path)
        };
        self.written.push(Written { name, extension, content });
        Ok(())
    }

    /// Images whose name starts with that of the texture are saved in the same folder.
    fn path_in_pack(&self, target: &ImageName, name: &str, extension: &str) -> PathBuf {
        let packs = self.environment.packs;
        let forced = target.pack.and_then(|id| packs.iter().find(|p| p.info().id == id));
        if let (None, Some(suffix)) = (forced, target.name.strip_prefix(TEXTURE)) {
            let mut file = self.texture.path.file_stem().map(OsString::from).unwrap_or_default();
            file.push(format!("{suffix}{extension}"));
            return self.texture.path.with_file_name(file);
        }
        let folder = &forced.unwrap_or(&packs[self.texture.pack]).info().folder;
        Layout::of(folder).path(folder, name, extension)
    }

    /// Either the path of a file or the name of a table in the `pbr/<namespace>/luts` folders.
    pub fn lut(&self, name: &str) -> Result<Arc<Lut>, String> {
        let mut luts = self.environment.luts.lock();
        let lut = luts.entry(name.to_owned()).or_insert_with(|| {
            let path = self.find_lut(name).ok_or_else(|| "there is no such file".to_owned());
            match path.and_then(|path| Lut::read(&path)) {
                Ok(lut) => Some(Arc::new(lut)),
                Err(e) => {
                    log::warn(format_args!("Could not read the lookup table {name}: {e}"));
                    None
                }
            }
        });
        lut.clone().ok_or_else(|| format!("the lookup table {name} is not usable"))
    }

    fn find_lut(&self, name: &str) -> Option<PathBuf> {
        let file = PathBuf::from(name);
        if file.is_file() {
            return Some(file);
        }
        let (kind, namespace, name) = split_resource_name(name, "luts");
        let path = |extension| format!("pbr/{namespace}/{kind}/{name}{extension}");
        let packs = self.environment.packs.iter().map(|pack| &pack.info().folder);
        let mut files = packs.flat_map(|folder| lut::EXTENSIONS.map(|extension| folder.join(path(extension))));
        files.find(|file| file.is_file())
    }
}

fn read(path: &Path, linearise: bool) -> Result<Raster, String> {
    Raster::read(path, linearise).map_err(|e| format!("could not read {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_have_optional_parts() {
        let name = ImageName::parse("{my pack}@texture@_emission.exr");
        assert_eq!((name.pack, name.name, name.extension), (Some("my pack"), "@texture@_emission", Some(".exr")));
        let name = ImageName::parse("minecraft:block/stone");
        assert_eq!((name.pack, name.name, name.extension), (None, "minecraft:block/stone", None));
    }

    #[test]
    fn layouts() {
        let path = |layout: Layout, name| layout.path(Path::new("pack"), name, ".png");
        assert_eq!(path(Layout::Java, "a:block/b"), Path::new("pack/assets/a/textures/block/b.png"));
        assert_eq!(path(Layout::Java, "optifine;ctm/b"), Path::new("pack/assets/minecraft/optifine/ctm/b.png"));
        assert_eq!(path(Layout::Bedrock, "blocks/b"), Path::new("pack/textures/blocks/b.png"));
        assert_eq!(path(Layout::Hytale, "Blocks/b"), Path::new("pack/Common/Blocks/b.png"));
    }
}
