//! Turns the faces of models into those of meshes.

use super::blended_biome::{BlendedBiome, WeightedColor};
use super::mesh::{FaceColors, Mesh, COLOR};
use crate::atlas::AtlasItem;
use crate::materials::MaterialKey;
use crate::model::{ModelFace, ShadingMode};
use crate::pack::tints::TintLayers;
use crate::pack::PackData;
use rustc_hash::FxHashMap;
use std::borrow::Cow;
use std::path::Path;

/// What the packs say about a texture.
#[derive(Clone, Copy)]
pub struct TextureInfo<'a> {
    pub name: &'static str,
    /// Where it is, if it is part of an atlas.
    pub atlas: Option<&'a AtlasItem>,
    /// Faces with this texture are left out.
    pub is_banned: bool,
    /// Use the colour of the biome even if the model does not.
    pub force_tint: bool,
}

impl<'a> TextureInfo<'a> {
    pub fn new(data: &'a PackData, name: &'static str) -> Self {
        Self {
            name,
            atlas: data.atlas.item(name),
            is_banned: name.is_empty() || data.config.banned_materials.contains(name),
            force_tint: data.config.force_biome_color.contains(name),
        }
    }

    /// The texture that is used in the end.
    pub fn file(&self) -> &'static str {
        self.atlas.map_or(self.name, |item| item.atlas)
    }
}

/// Looks up each texture only once. Names are interned, so their addresses identify them.
#[derive(Default)]
pub struct Textures<'a>(FxHashMap<usize, TextureInfo<'a>>);

impl<'a> Textures<'a> {
    pub fn get(&mut self, data: &'a PackData, name: &'static str) -> TextureInfo<'a> {
        if name.is_empty() {
            return TextureInfo::new(data, name);
        }
        *self.0.entry(name.as_ptr() as usize).or_insert_with(|| TextureInfo::new(data, name))
    }
}

/// Where a face goes and how large it is.
#[derive(Clone, Copy, Debug)]
pub struct Placement {
    /// The corner of the block, in sixteenths of a block.
    pub base: [f32; 3],
    /// Scaling around the centre of the block, separately for the height.
    pub scale: f32,
    pub scale_y: f32,
    /// How often textures are repeated.
    pub uv_scale: f32,
    pub uv_scale_y: f32,
    /// Moves textures by a number of frames.
    pub uv_offset_y: f32,
}

impl Placement {
    pub fn at(base: [f32; 3]) -> Self {
        Self { base, scale: 1.0, scale_y: 1.0, uv_scale: 1.0, uv_scale_y: 1.0, uv_offset_y: 0.0 }
    }

    pub fn points(&self, face: &ModelFace) -> [[f32; 3]; 4] {
        let scale = [self.scale, self.scale_y, self.scale];
        face.points.map(|p| std::array::from_fn(|i| (p[i] - 8.0) * scale[i] + 8.0 + self.base[i]))
    }

    /// `None` if the face shows no area of the texture.
    pub fn uvs(&self, face: &ModelFace, atlas: Option<&AtlasItem>) -> Option<[[f32; 2]; 4]> {
        const EPS: f32 = 1e-5;
        let mut uvs = face.uvs.map(|uv| uv.map(|v| v / 16.0));
        let mut scale = [self.uv_scale, self.uv_scale_y];
        if let Some(item) = atlas {
            uvs = uvs.map(|uv| item.to_atlas(uv));
            // Each texture is only repeated so often in the atlas.
            scale = scale.map(|s| s.min(item.padding as f32));
        }
        if face.direction.is_vertical() {
            scale[1] = scale[0];
        }
        let pivot: [f32; 2] = std::array::from_fn(|i| uvs[0][i].min(uvs[2][i]));
        uvs = uvs.map(|uv| std::array::from_fn(|i| (uv[i] - pivot[i]) * scale[i] + pivot[i]));
        let same = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < EPS && (a[1] - b[1]).abs() < EPS;
        if (0..4).any(|i| (0..i).any(|j| same(uvs[i], uvs[j]))) {
            return None;
        }
        Some(uvs.map(|[u, v]| [u, v + self.uv_offset_y]))
    }
}

/// The colour of a face that depends on the biome.
pub fn resolve_tint<'a>(
    layers: Option<&TintLayers>,
    tint_index: i32,
    texture: &TextureInfo,
    biome: &'a BlendedBiome,
    smooth: bool,
) -> Option<Cow<'a, WeightedColor>> {
    let index = if tint_index < 0 && texture.force_tint { 0 } else { tint_index };
    let color = layers.filter(|_| index >= 0)?.layer(index)?.resolve(biome)?;
    let needed = if smooth { 8 } else { 1 };
    color.weights[..needed].iter().all(|weight| *weight != 0.0).then_some(color)
}

/// The colours of the corners, or `None` if the face has neither a colour nor a tint.
pub fn face_color(face: &ModelFace, tint: Option<&WeightedColor>, smooth: bool) -> Option<FaceColors> {
    if face.color.is_none() && tint.is_none() {
        return None;
    }
    let own = face.color.unwrap_or([1.0; 3]);
    let values = face.points.map(|point| {
        let tint = tint.map_or([1.0; 3], |tint| {
            let [x, y, z] = point.map(|v| (v / 16.0).clamp(0.0, 1.0));
            let color = if smooth { tint.sample(x, y, z) } else { tint.colors[0] };
            [color.r, color.g, color.b]
        });
        [own[0] * tint[0], own[1] * tint[1], own[2] * tint[2], 1.0]
    });
    Some(FaceColors { name: COLOR, components: 3, values })
}

/// Faces with the same key can always be in the same mesh.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MeshKey {
    /// The address of the interned name.
    texture: usize,
    /// Interned name of the block, for blocks that get their own meshes.
    pub block: Option<u32>,
    pub is_tinted: bool,
    pub double_sided: bool,
    pub shading: ShadingMode,
    pub emission: i8,
}

impl MeshKey {
    pub fn new(texture: &TextureInfo, face: &ModelFace, block: Option<u32>, is_tinted: bool, emission: i8) -> Self {
        let texture = texture.name.as_ptr() as usize;
        Self { texture, block, is_tinted, double_sided: face.double_sided, shading: face.shading, emission }
    }

    /// The name of the mesh. Meshes whose materials turn out to be the same have the same name.
    pub fn mesh_name(&self, data: &PackData, mesh: &Mesh, export_folder: &Path) -> String {
        let material = MaterialKey {
            texture: mesh.mat_texture.to_owned(),
            biome_color: self.is_tinted,
            double_sided: self.double_sided,
            emits_light: self.emission > 0,
            shading: self.shading,
            color_sets: Vec::new(),
            export_folder: export_folder.to_owned(),
        };
        let hash = data.materials.material(data, &material).map_or(0, |material| material.hash);
        let block = self.block.map(|id| crate::util::intern::resolve(id).replace(':', "_") + "_");
        format!("{}{}_{hash:x}", block.unwrap_or_default(), mesh.texture)
    }
}

/// A mesh without faces for a texture. Its material uses the name before it was replaced by an
/// atlas.
pub fn empty_mesh(data: &PackData, texture: &TextureInfo, face: &ModelFace, extra_data: &str) -> Mesh {
    let file = texture.file();
    Mesh {
        texture: file,
        mat_texture: texture.name,
        animated_texture: data.mcmeta(file).is_some_and(|meta| meta.animate || meta.interpolate),
        shading: face.shading,
        extra_data: extra_data.to_owned(),
        ..Mesh::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Direction, FaceData};

    fn face() -> ModelFace {
        let data = FaceData { uv: Some([0.0, 0.0, 16.0, 16.0]), ..FaceData::from_json(&serde_json::json!({})) };
        ModelFace::from_box([0.0, 0.0, 0.0, 16.0, 16.0, 16.0], Direction::North, &data, false, ShadingMode::Standard)
    }

    #[test]
    fn scales_around_the_centre() {
        let placement = Placement { scale: 2.0, uv_scale: 2.0, ..Placement::at([16.0, 0.0, 0.0]) };
        let points = placement.points(&face());
        let range = |axis: usize| {
            points.iter().fold((f32::MAX, f32::MIN), |(min, max), p| (min.min(p[axis]), max.max(p[axis])))
        };
        assert_eq!((range(0), range(1)), ((8.0, 40.0), (0.0, 16.0)));
        let uvs = placement.uvs(&face(), None).unwrap();
        assert_eq!(uvs.iter().map(|uv| uv[0]).fold(0.0, f32::max), 2.0);
        assert_eq!(uvs.iter().map(|uv| uv[1]).fold(0.0, f32::max), 1.0);
    }

    #[test]
    fn faces_without_texture_are_dropped() {
        let mut face = face();
        face.uvs = [[3.0, 0.0]; 4];
        assert!(Placement::at([0.0; 3]).uvs(&face, None).is_none());
    }
}
