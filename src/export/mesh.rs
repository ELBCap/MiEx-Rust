//! Quads with their attributes, and how they are stored in `.miex` files.

use crate::model::ShadingMode;
use crate::util::binary::BinaryWrite;
use rustc_hash::FxHashMap;
use std::io::{self, Write};

/// The names of the vertex colours with a special meaning.
pub const COLOR: &str = "Cd";
pub const AMBIENT_OCCLUSION: &str = "CdAO";

/// What a mesh is used for, like the purpose of a USD prim.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Purpose {
    #[default]
    Default,
    Proxy,
    Render,
}

impl Purpose {
    pub const fn id(self) -> i32 {
        self as i32
    }
}

/// Colours for the corners of faces. Has an index for each corner of each face, or for each block
/// when it belongs to instances.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorSet {
    pub name: &'static str,
    /// How many of the four values are used.
    pub components: usize,
    pub values: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
}

impl ColorSet {
    pub fn write(&self, out: &mut impl Write) -> io::Result<()> {
        out.put_str(self.name)?;
        out.put_i32(self.components as i32)?;
        out.put_len(self.values.len())?;
        for value in &self.values {
            out.put_f32s(&value[..self.components])?;
        }
        out.put_len(self.indices.len())?;
        put_words(out, self.indices.iter().map(|i| i.to_le_bytes()))
    }
}

/// Some of the faces of a mesh, optionally with a material of their own.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Subset {
    pub name: String,
    /// The texture and the name that selects the material, if they differ from the mesh.
    pub texture: Option<&'static str>,
    pub mat_texture: Option<&'static str>,
    pub animated_texture: bool,
    pub purpose: Purpose,
    /// Subsets with different ids stay apart when meshes are combined.
    pub unique_id: Option<i64>,
    pub faces: Vec<u32>,
}

impl Subset {
    /// Whether the faces of both can be in the same subset.
    fn is_same(&self, other: &Subset) -> bool {
        self.texture == other.texture
            && self.mat_texture == other.mat_texture
            && self.animated_texture == other.animated_texture
            && self.unique_id == other.unique_id
            && self.purpose == other.purpose
    }

    fn write(&self, out: &mut impl Write) -> io::Result<()> {
        out.put_str(&self.name)?;
        for texture in [self.texture, self.mat_texture] {
            out.put_bool(texture.is_some())?;
            if let Some(texture) = texture {
                out.put_str(texture)?;
            }
        }
        out.put_bool(self.animated_texture)?;
        out.put_bool(self.unique_id.is_some())?;
        out.put_i64(self.unique_id.unwrap_or(0))?;
        out.put_i32(self.purpose.id())?;
        out.put_len(self.faces.len())?;
        put_words(out, self.faces.iter().map(|i| i.to_le_bytes()))
    }
}

/// Quads that share a material. Every attribute has its own indices.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    pub name: String,
    pub double_sided: bool,
    pub purpose: Purpose,
    /// The texture or atlas on the mesh.
    pub texture: &'static str,
    /// The texture that selects the material.
    pub mat_texture: &'static str,
    pub animated_texture: bool,
    pub shading: ShadingMode,
    /// Light level of the blocks.
    pub emission: i8,
    pub extra_data: String,
    pub vertices: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    /// Coordinates in the atlas with highlighted edges. Empty when they are not calculated.
    pub corner_uvs: Vec<[f32; 2]>,
    pub normals: Vec<[f32; 3]>,
    pub faces: Vec<[u32; 4]>,
    pub face_uvs: Vec<[u32; 4]>,
    /// Empty when there are no `corner_uvs`.
    pub face_corner_uvs: Vec<[u32; 4]>,
    pub face_normals: Vec<u32>,
    pub colors: Vec<ColorSet>,
    pub subsets: Vec<Subset>,
}

const MESH: u8 = 1;
const GROUP: u8 = 2;

/// How positions are converted from sixteenths of a block to the units of the exported file.
#[derive(Clone, Copy, Debug)]
pub struct Units {
    pub scale: f32,
    /// Moves the origin from the centre of a block to its corner.
    pub offset_xz: f32,
}

impl Units {
    pub fn new(block_size: f32, centered: bool) -> Self {
        Self { scale: block_size / 16.0, offset_xz: if centered { 0.0 } else { block_size * 0.5 } }
    }

    pub fn apply(self, [x, y, z]: [f32; 3]) -> [f32; 3] {
        [x * self.scale + self.offset_xz, y * self.scale, z * self.scale + self.offset_xz]
    }
}

impl Mesh {
    /// A mesh with the same description but without geometry.
    pub fn empty_like(&self) -> Mesh {
        Mesh {
            name: self.name.clone(),
            double_sided: self.double_sided,
            purpose: self.purpose,
            texture: self.texture,
            mat_texture: self.mat_texture,
            animated_texture: self.animated_texture,
            shading: self.shading,
            emission: self.emission,
            extra_data: self.extra_data.clone(),
            ..Mesh::default()
        }
    }

    /// Approximate size in memory.
    pub fn size(&self) -> usize {
        let colors: usize = self.colors.iter().map(|c| c.values.len() * 16 + c.indices.len() * 4).sum();
        self.vertices.len() * 12
            + self.uvs.len() * 8
            + self.faces.len() * 36
            + self.corner_uvs.len() * 8
            + self.face_corner_uvs.len() * 16
            + colors
    }

    /// Merges vertices at the same position and removes unused ones. Positions are compared with
    /// a precision of 20 bits per axis of the bounding box.
    pub fn weld(&mut self) {
        let Some(first) = self.vertices.first() else { return };
        let (mut min, mut max) = (*first, *first);
        for v in &self.vertices {
            for i in 0..3 {
                min[i] = min[i].min(v[i]);
                max[i] = max[i].max(v[i]);
            }
        }
        const STEPS: f32 = ((1 << 20) - 1) as f32;
        let scale: [f32; 3] = std::array::from_fn(|i| STEPS / (max[i] - min[i]).max(1.0));
        let mut known: FxHashMap<u64, u32> = FxHashMap::default();
        known.reserve(self.vertices.len() / 2);
        let mut welded = Vec::with_capacity(self.vertices.len() / 2);
        for index in self.faces.iter_mut().flatten() {
            let v = self.vertices[*index as usize];
            let key = (0..3).fold(0, |key, i| key << 21 | ((v[i] - min[i]) * scale[i]) as u64 & 0x1F_FFFF);
            *index = *known.entry(key).or_insert_with(|| {
                welded.push(v);
                welded.len() as u32 - 1
            });
        }
        self.vertices = welded;
    }

    /// Replaces the UVs of all faces.
    pub fn set_face_uvs(&mut self, uvs: impl Iterator<Item = [[f32; 2]; 4]>) {
        let mut index = Dedup::<2>::default();
        self.uvs.clear();
        self.face_uvs.clear();
        self.face_uvs.extend(uvs.map(|uvs| uvs.map(|uv| index.index(&mut self.uvs, uv, UV_STEPS))));
    }

    /// Adds a subset after making its name unique.
    pub fn add_subset(&mut self, mut subset: Subset) -> usize {
        let taken = |name: &str| self.subsets.iter().any(|s| s.name == name);
        if taken(&subset.name) {
            let names = (1..).map(|i| format!("{}_{i}", subset.name));
            subset.name = names.into_iter().find(|name| !taken(name)).unwrap_or_default();
        }
        self.subsets.push(subset);
        self.subsets.len() - 1
    }

    pub fn write(&self, out: &mut impl Write, units: Units) -> io::Result<()> {
        out.put_u8(MESH)?;
        out.put_str(&self.name)?;
        out.put_i32(self.double_sided.into())?;
        out.put_i32(self.purpose.id())?;
        out.put_str(self.texture)?;
        out.put_str(self.mat_texture)?;
        out.put_i32(self.animated_texture.into())?;
        out.put_str(self.shading.name())?;
        out.put_u8(self.emission as u8)?;
        out.put_str(&self.extra_data)?;
        out.put_len(self.vertices.len())?;
        out.put_len(self.uvs.len())?;
        out.put_len(self.corner_uvs.len())?;
        out.put_len(self.normals.len())?;
        out.put_len(self.faces.len())?;
        put_words(out, self.vertices.iter().flat_map(|v| units.apply(*v)).map(f32::to_le_bytes))?;
        put_words(out, self.uvs.iter().chain(&self.corner_uvs).flatten().map(|v| v.to_le_bytes()))?;
        put_words(out, self.normals.iter().flatten().map(|v| v.to_le_bytes()))?;
        let indices = self.faces.iter().chain(&self.face_uvs).chain(&self.face_corner_uvs).flatten();
        put_words(out, indices.chain(&self.face_normals).map(|i| i.to_le_bytes()))?;
        // The special sets have to come first.
        out.put_len(self.colors.len())?;
        let rank = |set: &ColorSet| match set.name {
            COLOR => 0,
            AMBIENT_OCCLUSION => 1,
            _ => 2,
        };
        for wanted in 0..3 {
            self.colors.iter().filter(|set| rank(set) == wanted).try_for_each(|set| set.write(out))?;
        }
        out.put_len(self.subsets.len())?;
        self.subsets.iter().try_for_each(|subset| subset.write(out))
    }
}

/// An entry of a chunk file.
#[derive(Clone, Debug, PartialEq)]
pub enum MeshEntry {
    Mesh(Mesh),
    Group(MeshGroup),
}

/// Meshes that belong together. They are separate entries, found by their names.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshGroup {
    pub name: String,
    pub purpose: Purpose,
    pub children: Vec<String>,
}

impl MeshEntry {
    pub fn name(&self) -> &str {
        match self {
            Self::Mesh(mesh) => &mesh.name,
            Self::Group(group) => &group.name,
        }
    }

    pub fn write(&self, out: &mut impl Write, units: Units) -> io::Result<()> {
        match self {
            Self::Mesh(mesh) => mesh.write(out, units),
            Self::Group(group) => {
                out.put_u8(GROUP)?;
                out.put_str(&group.name)?;
                out.put_i32(group.purpose.id())?;
                // Groups have no extra data.
                out.put_str("")?;
                out.put_strs(&group.children)
            }
        }
    }
}

/// Writes many values at once, because meshes contain millions of them.
fn put_words(out: &mut impl Write, words: impl Iterator<Item = [u8; 4]>) -> io::Result<()> {
    let mut buffer = [0; 4096];
    let mut len = 0;
    for word in words {
        buffer[len..len + 4].copy_from_slice(&word);
        len += 4;
        if len == buffer.len() {
            out.write_all(&buffer)?;
            len = 0;
        }
    }
    out.write_all(&buffer[..len])
}

/// Finds equal values by rounding them.
#[derive(Default)]
struct Dedup<const N: usize>(FxHashMap<[i32; N], u32>);

impl<const N: usize> Dedup<N> {
    fn index<const M: usize>(&mut self, values: &mut Vec<[f32; M]>, value: [f32; M], steps_per_unit: f32) -> u32 {
        let key = std::array::from_fn(|i| (value[i] * steps_per_unit).round() as i32);
        *self.0.entry(key).or_insert_with(|| {
            values.push(value);
            values.len() as u32 - 1
        })
    }
}

const UV_STEPS: f32 = 65536.0;
const NORMAL_STEPS: f32 = 65536.0;
const COLOR_STEPS: f32 = 4096.0;

/// A colour for each corner of a face.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceColors {
    pub name: &'static str,
    pub components: usize,
    pub values: [[f32; 4]; 4],
}

#[derive(Clone, Copy, Debug)]
pub struct Face<'a> {
    pub points: [[f32; 3]; 4],
    pub uvs: [[f32; 2]; 4],
    pub corner_uvs: Option<[[f32; 2]; 4]>,
    pub normal: [f32; 3],
    pub colors: &'a [FaceColors],
}

/// Collects faces and shares equal attributes between them.
#[derive(Default)]
pub struct MeshBuilder {
    pub mesh: Mesh,
    uvs: Dedup<2>,
    corner_uvs: Dedup<2>,
    normals: Dedup<3>,
    colors: Vec<ColorIndex>,
}

/// Collects the values of a [`ColorSet`].
#[derive(Default)]
struct ColorIndex(Dedup<4>);

impl ColorIndex {
    fn add(&mut self, set: &mut ColorSet, value: [f32; 4], count: usize) {
        let value = value.map(|v| if v.is_finite() { v } else { 0.0 });
        let index = self.0.index(&mut set.values, value, COLOR_STEPS);
        set.indices.extend(std::iter::repeat(index).take(count));
    }
}

/// Collects one colour per block.
pub struct ColorSetBuilder {
    pub set: ColorSet,
    index: ColorIndex,
}

impl ColorSetBuilder {
    /// Everything that was added before the set existed is white.
    pub fn new(name: &'static str, components: usize, before: usize) -> Self {
        let set = ColorSet { name, components, values: Vec::new(), indices: Vec::new() };
        let mut res = Self { set, index: ColorIndex::default() };
        if before > 0 {
            res.index.add(&mut res.set, [1.0; 4], before);
        }
        res
    }

    pub fn add(&mut self, value: [f32; 4]) {
        self.index.add(&mut self.set, value, 1);
    }
}

impl MeshBuilder {
    /// Starts with the description of a mesh that has no geometry yet.
    pub fn new(mesh: Mesh) -> Self {
        Self { mesh, ..Self::default() }
    }

    /// Finds or creates the set, in which all faces so far are white.
    fn color_set(&mut self, name: &'static str, components: usize) -> usize {
        if let Some(i) = self.mesh.colors.iter().position(|set| set.name == name) {
            let set = &mut self.mesh.colors[i];
            set.components = set.components.max(components);
            return i;
        }
        let builder = ColorSetBuilder::new(name, components, self.mesh.faces.len() * 4);
        self.mesh.colors.push(builder.set);
        self.colors.push(builder.index);
        self.colors.len() - 1
    }

    pub fn add_face(&mut self, face: &Face) {
        for colors in face.colors {
            let i = self.color_set(colors.name, colors.components);
            for value in colors.values {
                self.colors[i].add(&mut self.mesh.colors[i], value, 1);
            }
        }
        let mesh = &mut self.mesh;
        let first = mesh.vertices.len() as u32;
        mesh.vertices.extend(face.points);
        mesh.faces.push([first, first + 1, first + 2, first + 3]);
        mesh.face_uvs.push(face.uvs.map(|uv| self.uvs.index(&mut mesh.uvs, uv, UV_STEPS)));
        if let Some(uvs) = face.corner_uvs {
            mesh.face_corner_uvs.push(uvs.map(|uv| self.corner_uvs.index(&mut mesh.corner_uvs, uv, UV_STEPS)));
        }
        mesh.face_normals.push(self.normals.index(&mut mesh.normals, face.normal, NORMAL_STEPS));
        self.fill_colors();
    }

    /// Faces are white in the sets that they have no colours for.
    fn fill_colors(&mut self) {
        let corners = self.mesh.faces.len() * 4;
        for (index, set) in self.colors.iter_mut().zip(&mut self.mesh.colors) {
            let missing = corners - set.indices.len();
            if missing > 0 {
                index.add(set, [1.0; 4], missing);
            }
        }
    }

    /// Appends all faces, without their subsets.
    pub fn append(&mut self, other: &Mesh) {
        self.append_faces(other, 0..other.faces.len());
    }

    /// Appends some of the faces, without their subsets.
    pub fn append_faces(&mut self, other: &Mesh, faces: impl Iterator<Item = usize> + Clone) {
        /// Translates indices of the other mesh when they are first used.
        struct Remap(Vec<u32>);
        impl Remap {
            fn new(len: usize) -> Self {
                Self(vec![u32::MAX; len])
            }

            fn get(&mut self, index: u32, add: impl FnOnce(usize) -> u32) -> u32 {
                let slot = &mut self.0[index as usize];
                if *slot == u32::MAX {
                    *slot = add(index as usize);
                }
                *slot
            }
        }
        for set in &other.colors {
            let i = self.color_set(set.name, set.components);
            let mut remap = Remap::new(set.values.len());
            let (index, own) = (&mut self.colors[i], &mut self.mesh.colors[i]);
            let corners = faces.clone().flat_map(|face| face * 4..face * 4 + 4);
            for i in corners.map(|corner| set.indices[corner]) {
                let value = remap.get(i, |i| index.0.index(&mut own.values, set.values[i], COLOR_STEPS));
                own.indices.push(value);
            }
        }
        let mesh = &mut self.mesh;
        let mut vertices = Remap::new(other.vertices.len());
        let mut uvs = Remap::new(other.uvs.len());
        let mut corner_uvs = Remap::new(other.corner_uvs.len());
        let mut normals = Remap::new(other.normals.len());
        for face in faces {
            mesh.faces.push(other.faces[face].map(|i| {
                vertices.get(i, |i| {
                    mesh.vertices.push(other.vertices[i]);
                    mesh.vertices.len() as u32 - 1
                })
            }));
            mesh.face_uvs.push(
                other.face_uvs[face].map(|i| uvs.get(i, |i| self.uvs.index(&mut mesh.uvs, other.uvs[i], UV_STEPS))),
            );
            if let Some(face) = other.face_corner_uvs.get(face) {
                mesh.face_corner_uvs.push(face.map(|i| {
                    corner_uvs.get(i, |i| self.corner_uvs.index(&mut mesh.corner_uvs, other.corner_uvs[i], UV_STEPS))
                }));
            }
            let normal = normals.get(other.face_normals[face], |i| {
                self.normals.index(&mut mesh.normals, other.normals[i], NORMAL_STEPS)
            });
            mesh.face_normals.push(normal);
        }
        self.fill_colors();
    }

    /// Appends a mesh and keeps its texture, material and subsets in subsets of this mesh.
    pub fn append_with_subsets(&mut self, other: &Mesh) {
        let first = self.mesh.faces.len() as u32;
        self.append(other);
        self.mesh.double_sided |= other.double_sided;
        let mut in_subset = [vec![false; other.faces.len()], vec![false; other.faces.len()]];
        for subset in &other.subsets {
            for face in &subset.faces {
                in_subset[usize::from(subset.purpose == Purpose::Proxy)][*face as usize] = true;
            }
            self.extend_subset(other, subset, first);
        }
        // Whatever is not shown by the subsets with sections for rendering still needs a subset.
        let rest = |shown: &[bool]| (0..).zip(shown).filter(|(_, shown)| !**shown).map(|(i, _)| i).collect();
        let section = |purpose, faces| Subset { name: "section_0".into(), purpose, faces, ..Subset::default() };
        let has_render = other.subsets.iter().any(|s| s.purpose == Purpose::Render);
        let has_proxy = other.subsets.iter().any(|s| s.purpose == Purpose::Proxy);
        let faces: Vec<u32> = rest(&in_subset[0]);
        if !faces.is_empty() {
            let purpose = if has_render || has_proxy { Purpose::Render } else { Purpose::Default };
            self.extend_subset(other, &section(purpose, faces), first);
        }
        if has_render {
            let faces: Vec<u32> = rest(&in_subset[1]);
            if !faces.is_empty() {
                self.extend_subset(other, &section(Purpose::Proxy, faces), first);
            }
        }
    }

    fn extend_subset(&mut self, other: &Mesh, subset: &Subset, first: u32) {
        let own_material = subset.texture.is_some() && subset.mat_texture.is_some();
        let (texture, mat_texture, animated_texture) = if own_material {
            (subset.texture, subset.mat_texture, subset.animated_texture)
        } else {
            (Some(other.texture), Some(other.mat_texture), other.animated_texture)
        };
        let new = Subset {
            name: subset.name.clone(),
            texture: texture.filter(|t| *t != self.mesh.texture),
            mat_texture: mat_texture.filter(|t| *t != self.mesh.mat_texture),
            animated_texture,
            purpose: subset.purpose,
            unique_id: subset.unique_id,
            faces: Vec::new(),
        };
        let existing = self.mesh.subsets.iter().position(|s| s.is_same(&new));
        let index = existing.unwrap_or_else(|| self.mesh.add_subset(new));
        self.mesh.subsets[index].faces.extend(subset.faces.iter().map(|face| face + first));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(x: f32) -> Face<'static> {
        Face {
            points: [[x, 0.0, 0.0], [x + 16.0, 0.0, 0.0], [x + 16.0, 16.0, 0.0], [x, 16.0, 0.0]],
            uvs: [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            corner_uvs: None,
            normal: [0.0, 0.0, 1.0],
            colors: &[],
        }
    }

    #[test]
    fn shares_attributes() {
        let mut builder = MeshBuilder::default();
        builder.add_face(&face(0.0));
        let red = FaceColors { name: COLOR, components: 3, values: [[1.0, 0.0, 0.0, 1.0]; 4] };
        builder.add_face(&Face { colors: &[red], ..face(16.0) });
        builder.add_face(&face(32.0));
        let mut mesh = builder.mesh;
        assert_eq!((mesh.uvs.len(), mesh.normals.len()), (4, 1));
        assert_eq!(mesh.colors[0].values, [[1.0; 4], [1.0, 0.0, 0.0, 1.0]]);
        assert_eq!(mesh.colors[0].indices, [0, 0, 0, 0, 1, 1, 1, 1, 0, 0, 0, 0]);
        mesh.weld();
        assert_eq!(mesh.vertices.len(), 8);
        assert_eq!(mesh.faces[2].map(|i| mesh.vertices[i as usize]), face(32.0).points);
    }

    #[test]
    fn appending_keeps_materials_apart() {
        let mesh = |texture| {
            let mut builder = MeshBuilder::new(Mesh { texture, mat_texture: texture, ..Mesh::default() });
            builder.add_face(&face(0.0));
            builder.add_face(&face(16.0));
            builder.mesh
        };
        let mut merged = MeshBuilder::default();
        let mut with_sections = mesh("a");
        with_sections.subsets = vec![Subset {
            name: "section_1".into(),
            purpose: Purpose::Render,
            unique_id: Some(1),
            faces: vec![0, 1],
            ..Subset::default()
        }];
        merged.append_with_subsets(&mesh("b"));
        merged.append_with_subsets(&with_sections);
        let subsets: Vec<_> = merged.mesh.subsets.iter().map(|s| (s.texture, s.purpose, &s.faces[..])).collect();
        assert_eq!(
            subsets,
            [
                (Some("b"), Purpose::Default, &[0, 1][..]),
                (Some("a"), Purpose::Render, &[2, 3]),
                (Some("a"), Purpose::Proxy, &[2, 3])
            ]
        );
    }
}
