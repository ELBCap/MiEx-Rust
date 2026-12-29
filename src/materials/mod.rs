//! Material templates and the material networks made from them.

pub mod assets;
pub mod expression;
pub mod network;
mod template;

use crate::model::ShadingMode;
use crate::pack::PackData;
use crate::util::java::string_hash;
use network::Network;
use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use template::Template;

/// Everything that decides how a material looks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct MaterialKey {
    pub texture: String,
    pub biome_color: bool,
    pub double_sided: bool,
    pub emits_light: bool,
    pub shading: ShadingMode,
    /// The names of the vertex colours of the mesh, such as `CdAO`.
    pub color_sets: Vec<String>,
    /// The folder of the exported file. Textures that start with a dot are relative to it.
    pub export_folder: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Material {
    /// Which output of which node is connected to each terminal.
    pub shading_group: Vec<(String, String)>,
    pub network: Network,
    pub hash: i32,
}

/// A material together with the texture that it shows.
#[derive(Clone, Debug)]
pub struct UsedMaterial {
    pub texture: String,
    pub material: Arc<Material>,
}

/// The materials of an export by the names of their prims.
pub type UsedMaterials = BTreeMap<String, UsedMaterial>;

#[derive(Default)]
pub struct MaterialLibrary {
    /// By pack, with the highest priority first.
    templates: Vec<Vec<Template>>,
    /// Nodes that exist once and can be used by all materials.
    pub shared: Network,
    cache: RwLock<FxHashMap<MaterialKey, Option<Arc<Material>>>>,
}

impl MaterialLibrary {
    pub fn load(data: &PackData) -> Self {
        let folders: Vec<_> = data.packs.iter().map(|p| p.info().folder.clone()).collect();
        let (templates, shared) = template::load(&folders);
        Self { templates, shared, cache: RwLock::default() }
    }

    /// Materials depend on which textures exist, so this has to be called when an export starts.
    pub fn clear_cache(&self) {
        self.cache.write().clear();
    }

    /// The material for a mesh, or `None` if no template is meant for the texture.
    pub fn material(&self, data: &PackData, key: &MaterialKey) -> Option<Arc<Material>> {
        if let Some(material) = self.cache.read().get(key) {
            return material.clone();
        }
        let material = self.create(data, key).map(Arc::new);
        self.cache.write().entry(key.clone()).or_insert(material).clone()
    }

    fn create(&self, data: &PackData, key: &MaterialKey) -> Option<Material> {
        // Templates select textures and cannot know the names of atlases.
        let texture = data.atlas.template_texture(&key.texture).unwrap_or(&key.texture);
        let template = self.templates.iter().find_map(|templates| {
            let selected = templates.iter().filter(|t| t.selects(texture));
            selected.reduce(|best, t| if t.priority > best.priority { t } else { best })
        })?;
        let network = template.flatten(data, key);
        Some(Material { shading_group: template.shading_group.clone(), hash: template.hash(&network), network })
    }
}

/// The name of the USD prim of a material.
pub fn material_name(data: &PackData, texture: &str, material: &Material) -> String {
    let name = format!("{}_{:x}", make_safe_name(texture), material.hash);
    let limit = usize::try_from(data.config.max_material_name_length).unwrap_or(0);
    shorten(name, limit)
}

fn shorten(name: String, limit: usize) -> String {
    let len = name.chars().count();
    if limit == 0 || len + 5 < limit {
        return format!("MAT_{name}");
    }
    let mut hash = format!("{:x}", string_hash(&name));
    hash.truncate(limit / 2);
    let keep = limit.saturating_sub(hash.len() + 5);
    let end: String = name.chars().skip(len.saturating_sub(keep)).collect();
    format!("MAT_{end}{hash}")
}

/// Replaces everything that cannot be in the name of a prim.
pub fn make_safe_name(name: &str) -> String {
    if name.is_empty() {
        return "empty".to_owned();
    }
    name.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect()
}

/// The file of a texture. Names may have an extension, and those that start with a dot are paths
/// relative to the exported file.
pub fn texture_file(data: &PackData, name: &str, export_folder: &Path) -> Option<PathBuf> {
    if name.starts_with('.') {
        let file = |extension| export_folder.join(format!("{name}.{extension}"));
        return ["exr", "tga", "png"].map(file).into_iter().find(|f| f.is_file());
    }
    let explicit = name.rsplit_once('.').filter(|(_, e)| matches!(*e, "png" | "tga" | "exr"));
    explicit
        .and_then(|(stem, extension)| data.resource(stem, "textures", "assets", extension))
        .or_else(|| data.texture(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(make_safe_name("minecraft:block/oak-log.2"), "minecraft_block_oak_log_2");
        assert_eq!(make_safe_name(""), "empty");
        assert_eq!(shorten("stone_1".into(), 0), "MAT_stone_1");
        assert_eq!(shorten("stone_1".into(), 13), "MAT_stone_1");
        let long = shorten("minecraft_block_stone_2a4c6df3".into(), 20);
        let hash = format!("{:x}", string_hash("minecraft_block_stone_2a4c6df3"));
        assert_eq!(long, format!("MAT_{}{hash}", &"minecraft_block_stone_2a4c6df3"[30 - (15 - hash.len())..]));
    }
}
