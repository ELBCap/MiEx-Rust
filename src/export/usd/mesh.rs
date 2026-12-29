//! The meshes that are converted.

use crate::model::ShadingMode;
use rustc_hash::FxHashMap;
use std::collections::hash_map::Entry;

/// Different values that are referred to by their index. Values that are almost equal share an
/// index.
#[derive(Clone, Debug, Default)]
pub struct Pool {
    /// How many numbers each value has, up to 4.
    pub components: usize,
    pub data: Vec<f32>,
    tolerance: f32,
    /// The index by rounded value. Only filled when a value is added.
    known: FxHashMap<[i64; 4], i32>,
}

/// Above this, only values that round to the same number are considered equal.
const MAX_SEARCH: usize = 4096;

impl Pool {
    pub fn new(components: usize, tolerance: f32) -> Self {
        Self::from_data(components, tolerance, Vec::new())
    }

    pub fn from_data(components: usize, tolerance: f32, data: Vec<f32>) -> Self {
        Self { components, data, tolerance, known: FxHashMap::default() }
    }

    pub fn len(&self) -> usize {
        self.data.len() / self.components
    }

    pub fn iter(&self) -> std::slice::ChunksExact<'_, f32> {
        self.data.chunks_exact(self.components)
    }

    pub fn get(&self, index: i32) -> Option<&[f32]> {
        let start = usize::try_from(index).ok()?.checked_mul(self.components)?;
        self.data.get(start..start + self.components)
    }

    fn key(value: &[f32], tolerance: f32) -> [i64; 4] {
        let mut key = [0; 4];
        for (key, v) in key.iter_mut().zip(value) {
            *key = (v / tolerance).floor() as i64;
        }
        key
    }

    /// The index of a value, which has to have the right number of components.
    pub fn add(&mut self, value: &[f32]) -> i32 {
        let Self { components, data, tolerance, known } = self;
        if known.is_empty() {
            for (i, value) in data.chunks_exact(*components).enumerate() {
                known.entry(Self::key(value, *tolerance)).or_insert(i as i32);
            }
        }
        let entry = match known.entry(Self::key(value, *tolerance)) {
            Entry::Occupied(entry) => return *entry.get(),
            Entry::Vacant(entry) => entry,
        };
        let count = data.len() / *components;
        let similar = |other: &[f32]| value.iter().zip(other).all(|(a, b)| (a - b).abs() < *tolerance);
        let found = if count > MAX_SEARCH { None } else { data.chunks_exact(*components).position(similar) };
        let index = found.unwrap_or_else(|| {
            data.extend_from_slice(value);
            count
        });
        *entry.insert(index as i32)
    }
}

const COLOR_TOLERANCE: f32 = 1e-4;
const COORDINATE_TOLERANCE: f32 = 1e-5;

/// The part of the edge texture for a face of one block without any neighbours.
const OPEN_CORNER_UVS: [[f32; 2]; 4] = {
    let (start, end) = (1.0 / 512.0, 2.0 / 512.0);
    [[start, 1.0 - end], [end, 1.0 - end], [end, 1.0 - start], [start, 1.0 - start]]
};

/// A colour, or any other value with up to four components, for each corner of each face.
#[derive(Clone, Debug)]
pub struct ColorSet {
    pub name: String,
    pub values: Pool,
    pub indices: Vec<i32>,
}

impl ColorSet {
    pub fn new(name: &str, components: usize) -> Self {
        let values = Pool::new(components, COLOR_TOLERANCE);
        Self { name: name.to_owned(), values, indices: Vec::new() }
    }

    pub fn from_data(name: String, components: usize, data: Vec<f32>, indices: Vec<i32>) -> Self {
        Self { name, values: Pool::from_data(components, COLOR_TOLERANCE, data), indices }
    }

    /// Missing values and components are 1.
    fn get(&self, corner: usize) -> [f32; 4] {
        let mut res = [1.0; 4];
        if let Some(value) = self.indices.get(corner).and_then(|i| self.values.get(*i)) {
            res[..value.len()].copy_from_slice(value);
        }
        res
    }

    pub fn first(&self) -> [f32; 4] {
        let mut res = [1.0; 4];
        if let Some(value) = self.values.get(0) {
            res[..value.len()].copy_from_slice(value);
        }
        res
    }

    /// The value of each corner.
    pub fn flat(&self) -> impl Iterator<Item = &[f32]> + Clone {
        const ONES: [f32; 4] = [1.0; 4];
        self.indices.iter().map(|i| self.values.get(*i).unwrap_or(&ONES[..self.values.components]))
    }

    pub fn add(&mut self, value: [f32; 4]) {
        let value = value.map(|v| if v.is_finite() { v } else { 0.0 });
        let index = self.values.add(&value[..self.values.components]);
        self.indices.push(index);
    }

    /// Adds white until there are values for the given number of corners.
    fn fill(&mut self, corners: usize) {
        if self.indices.len() < corners {
            let white = self.values.add(&[1.0; 4][..self.values.components]);
            self.indices.resize(corners, white);
        }
    }

    fn expand(&mut self, components: usize) {
        if components <= self.values.components {
            return;
        }
        let mut data = Vec::with_capacity(self.values.len() * components);
        for value in self.values.iter() {
            data.extend_from_slice(value);
            data.resize(data.len() + components - value.len(), 0.0);
        }
        self.values = Pool::from_data(components, COLOR_TOLERANCE, data);
    }
}

/// When something is visible: always, or only while working or rendering.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Purpose {
    #[default]
    Undefined,
    Proxy,
    Render,
}

impl Purpose {
    pub fn from_id(id: i32) -> Self {
        match id {
            1 => Self::Proxy,
            2 => Self::Render,
            _ => Self::Undefined,
        }
    }
}

/// Faces that can have a material of their own.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Subset {
    pub name: String,
    /// `None` if it is the same as that of the mesh.
    pub texture: Option<String>,
    pub mat_texture: Option<String>,
    pub animated_texture: bool,
    /// Subsets with different ids are kept apart even if everything else is equal.
    pub unique_id: Option<i64>,
    pub purpose: Purpose,
    pub faces: Vec<i32>,
}

impl Subset {
    fn is_same_kind(&self, other: &Subset) -> bool {
        self.texture == other.texture
            && self.mat_texture == other.mat_texture
            && self.animated_texture == other.animated_texture
            && self.unique_id == other.unique_id
            && self.purpose == other.purpose
    }
}

/// Quads with a material.
#[derive(Clone, Debug)]
pub struct Mesh {
    pub name: String,
    pub purpose: Purpose,
    /// The texture that the material shows.
    pub texture: String,
    /// The texture that selects the material.
    pub mat_texture: String,
    pub animated_texture: bool,
    pub double_sided: bool,
    pub shading: ShadingMode,
    pub light_emission: i8,
    pub extra_data: String,
    pub points: Vec<[f32; 3]>,
    pub uvs: Pool,
    pub corner_uvs: Pool,
    pub normals: Pool,
    /// Four for each face, like all indices except for those of the normals.
    pub face_indices: Vec<i32>,
    pub uv_indices: Vec<i32>,
    pub corner_uv_indices: Vec<i32>,
    /// One for each face.
    pub normal_indices: Vec<i32>,
    pub colors: Option<ColorSet>,
    pub ambient_occlusion: Option<ColorSet>,
    pub color_sets: Vec<ColorSet>,
    pub subsets: Vec<Subset>,
}

impl Default for Mesh {
    fn default() -> Self {
        Self {
            name: String::new(),
            purpose: Purpose::Undefined,
            texture: String::new(),
            mat_texture: String::new(),
            animated_texture: false,
            double_sided: false,
            shading: ShadingMode::Standard,
            light_emission: 0,
            extra_data: String::new(),
            points: Vec::new(),
            uvs: Self::coordinates(2, Vec::new()),
            corner_uvs: Self::coordinates(2, Vec::new()),
            normals: Self::coordinates(3, Vec::new()),
            face_indices: Vec::new(),
            uv_indices: Vec::new(),
            corner_uv_indices: Vec::new(),
            normal_indices: Vec::new(),
            colors: None,
            ambient_occlusion: None,
            color_sets: Vec::new(),
            subsets: Vec::new(),
        }
    }
}

impl Mesh {
    pub fn coordinates(components: usize, data: Vec<f32>) -> Pool {
        Pool::from_data(components, COORDINATE_TOLERANCE, data)
    }

    pub fn face_count(&self) -> usize {
        self.normal_indices.len()
    }

    /// The names of all vertex colours.
    pub fn color_set_names(&self) -> Vec<String> {
        let sets = self.colors.iter().chain(&self.ambient_occlusion).chain(&self.color_sets);
        let mut names: Vec<_> = sets.map(|s| s.name.clone()).collect();
        names.sort_unstable();
        names
    }

    pub fn has_purpose(&self, purpose: Purpose) -> bool {
        self.purpose == purpose || self.subsets.iter().any(|s| s.purpose == purpose)
    }

    /// Adds the faces of a mesh with the same material.
    pub fn append(&mut self, other: &Mesh) {
        let offset = self.face_count();
        let corners = offset * 4;
        let has_corner_uvs = other.corner_uv_indices.len() == other.face_indices.len();
        for (corner, (point, uv)) in other.face_indices.iter().zip(&other.uv_indices).enumerate() {
            self.face_indices.push(self.points.len() as i32);
            self.points.push(other.points[*point as usize]);
            let uv = other.uvs.get(*uv).unwrap_or(&[0.0; 2]);
            self.uv_indices.push(self.uvs.add(uv));
            if has_corner_uvs {
                let uv = other.corner_uvs.get(other.corner_uv_indices[corner]).unwrap_or(&[0.0; 2]);
                self.corner_uv_indices.push(self.corner_uvs.add(uv));
            }
        }
        for normal in &other.normal_indices {
            let normal = other.normals.get(*normal).unwrap_or(&[0.0; 3]);
            self.normal_indices.push(self.normals.add(normal));
        }
        let added = other.face_indices.len();
        append_colors(&mut self.colors, other.colors.as_ref(), corners, added);
        append_colors(&mut self.ambient_occlusion, other.ambient_occlusion.as_ref(), corners, added);
        for set in &other.color_sets {
            if !self.color_sets.iter().any(|s| s.name == set.name) {
                self.color_sets.push(ColorSet::new(&set.name, set.values.components));
            }
        }
        for set in &mut self.color_sets {
            append_color_set(set, other.color_sets.iter().find(|s| s.name == set.name), corners, added);
        }
        if !self.subsets.is_empty() || !other.subsets.is_empty() {
            self.append_subsets(other, offset);
        }
    }

    fn append_subsets(&mut self, other: &Mesh, offset: usize) {
        // The template of the subset for the faces that are in no subset, and of all others.
        let mut templates = vec![Subset {
            name: "section_0".into(),
            texture: Some(other.texture.clone()),
            mat_texture: Some(other.mat_texture.clone()),
            animated_texture: other.animated_texture,
            ..Subset::default()
        }];
        for subset in &other.subsets {
            let own_material = subset.texture.is_some() && subset.mat_texture.is_some();
            let material = if own_material { subset } else { &templates[0] };
            let render_only = subset.purpose == Purpose::Render && self.purpose == Purpose::Proxy;
            templates.push(Subset {
                name: subset.name.clone(),
                texture: material.texture.clone(),
                mat_texture: material.mat_texture.clone(),
                animated_texture: material.animated_texture,
                unique_id: subset.unique_id,
                purpose: if render_only { Purpose::Undefined } else { subset.purpose },
                faces: Vec::new(),
            });
        }
        for template in &mut templates {
            template.texture.take_if(|t| *t == self.texture);
            template.mat_texture.take_if(|t| *t == self.mat_texture);
        }
        let assigned = other.assign_faces();
        for (i, (proxy, render)) in assigned.proxy.into_iter().zip(assigned.render).enumerate() {
            let face = offset + i;
            match (proxy, render) {
                (None, None) => self.add_to_subset(&templates[0], face),
                (None, Some(render)) => {
                    let template = &templates[render + 1];
                    self.add_to_subset(template, face);
                    let has_proxies = self.subsets.iter().any(|s| s.purpose == Purpose::Proxy);
                    if self.purpose != Purpose::Render && (template.mat_texture.is_some() || has_proxies) {
                        if !has_proxies && face > 0 {
                            let subset = Subset { name: "section_0".into(), purpose: Purpose::Proxy, ..Subset::default() };
                            self.add_subset(Subset { faces: (0..face as i32).collect(), ..subset });
                        }
                        let proxy = Subset { purpose: Purpose::Proxy, unique_id: None, ..template.clone() };
                        self.add_to_subset(&proxy, face);
                    }
                }
                (Some(proxy), render) => {
                    self.add_to_subset(&templates[proxy + 1], face);
                    if let Some(render) = render.filter(|r| *r != proxy) {
                        self.add_to_subset(&templates[render + 1], face);
                    }
                }
            }
        }
    }

    fn add_to_subset(&mut self, template: &Subset, face: usize) {
        match self.subsets.iter_mut().find(|s| s.is_same_kind(template)) {
            Some(subset) => subset.faces.push(face as i32),
            None => self.add_subset(Subset { faces: vec![face as i32], ..template.clone() }),
        }
    }

    /// Adds a subset under a name that is not in use yet.
    fn add_subset(&mut self, mut subset: Subset) {
        let name = subset.name.clone();
        for i in 1.. {
            if !self.subsets.iter().any(|s| s.name == subset.name) {
                break;
            }
            subset.name = format!("{name}_{i}");
        }
        self.subsets.push(subset);
    }

    /// Finds the first subset of each face for each purpose.
    fn assign_faces(&self) -> Assigned {
        let mut res = Assigned { proxy: vec![None; self.face_count()], render: vec![None; self.face_count()] };
        for (i, subset) in self.subsets.iter().enumerate() {
            for face in subset.faces.iter().filter_map(|f| usize::try_from(*f).ok()) {
                if let Some(slot) = res.proxy.get_mut(face).filter(|_| subset.purpose != Purpose::Render) {
                    slot.get_or_insert(i);
                }
                if let Some(slot) = res.render.get_mut(face).filter(|_| subset.purpose != Purpose::Proxy) {
                    slot.get_or_insert(i);
                }
            }
        }
        res
    }

    /// Makes sure that every face is in exactly one of the subsets that are used together.
    pub fn validate_subsets(&mut self) {
        if self.subsets.is_empty() {
            return;
        }
        let Assigned { proxy, render } = self.assign_faces();
        let has_proxy = proxy.iter().any(Option::is_some);
        let has_render = render.iter().any(Option::is_some);
        self.subsets.iter_mut().for_each(|s| s.faces.clear());
        let mut left_over = [None; 3];
        for (face, (proxy, render)) in proxy.into_iter().zip(render).enumerate() {
            let missing = match (has_proxy && proxy.is_none(), has_render && render.is_none()) {
                (true, true) => Some((0, "subset00", Purpose::Undefined)),
                (true, false) => Some((1, "subset00_proxy", Purpose::Proxy)),
                (false, true) => Some((2, "subset00_render", Purpose::Render)),
                (false, false) => None,
            };
            let missing = missing.map(|(slot, name, purpose)| {
                *left_over[slot].get_or_insert_with(|| {
                    self.add_subset(Subset {
                        name: name.into(),
                        texture: Some(self.texture.clone()),
                        mat_texture: Some(self.mat_texture.clone()),
                        animated_texture: self.animated_texture,
                        purpose,
                        ..Subset::default()
                    });
                    self.subsets.len() - 1
                })
            });
            for subset in proxy.into_iter().chain(render.filter(|r| Some(*r) != proxy)).chain(missing) {
                self.subsets[subset].faces.push(face as i32);
            }
        }
    }

    /// Lets faces share the points that are at the same place.
    pub fn merge_points(&mut self) {
        let Some(first) = self.points.first() else { return };
        let (mut min, mut max) = (*first, *first);
        for point in &self.points {
            for i in 0..3 {
                min[i] = min[i].min(point[i]);
                max[i] = max[i].max(point[i]);
            }
        }
        // The position inside the bounds, with 20 bits for each axis.
        let scale: [f32; 3] = std::array::from_fn(|i| 1_048_575.0 / (max[i] - min[i]).max(1.0));
        let mut known = FxHashMap::with_capacity_and_hasher(self.points.len(), Default::default());
        let mut largest = 0;
        for index in &mut self.face_indices {
            let point = self.points[*index as usize];
            let key = (0..3).fold(0u64, |key, i| key << 21 | ((point[i] - min[i]) * scale[i]) as u64 & 0x1F_FFFF);
            *index = *known.entry(key).or_insert(*index);
            largest = largest.max(*index as usize);
        }
        self.points.truncate(largest + 1);
    }

    /// Adds a face unless it is degenerate.
    pub fn add_face(&mut self, points: &[[f32; 3]; 4], uvs: &[[f32; 2]; 4], normal: [f32; 3], color: Option<[f32; 3]>) {
        let uv_indices = uvs.map(|uv| self.uvs.add(&uv));
        if (0..4).any(|i| uv_indices[..i].contains(&uv_indices[i])) {
            return;
        }
        let corners = self.face_indices.len();
        self.face_indices.extend((0..4).map(|i| (self.points.len() + i) as i32));
        self.points.extend_from_slice(points);
        self.uv_indices.extend_from_slice(&uv_indices);
        self.corner_uv_indices.extend(OPEN_CORNER_UVS.map(|uv| self.corner_uvs.add(&uv)));
        self.normal_indices.push(self.normals.add(&normal));
        if self.colors.is_none() && color.is_some() {
            self.colors = Some(ColorSet::new("Cd", 3));
        }
        if let Some(colors) = &mut self.colors {
            colors.fill(corners);
            let [r, g, b] = color.unwrap_or([1.0; 3]);
            (0..4).for_each(|_| colors.add([r, g, b, 1.0]));
        }
    }
}

struct Assigned {
    proxy: Vec<Option<usize>>,
    render: Vec<Option<usize>>,
}

fn append_colors(target: &mut Option<ColorSet>, source: Option<&ColorSet>, corners: usize, added: usize) {
    if target.is_none() {
        *target = source.map(|s| ColorSet::new(&s.name, s.values.components));
    }
    if let Some(target) = target {
        append_color_set(target, source, corners, added);
    }
}

fn append_color_set(target: &mut ColorSet, source: Option<&ColorSet>, corners: usize, added: usize) {
    target.fill(corners);
    if let Some(source) = source {
        target.expand(source.values.components);
        (0..added).for_each(|corner| target.add(source.get(corner)));
    }
    target.fill(corners + added);
}

/// A mesh, or a group that can be moved.
#[derive(Clone, Debug)]
pub enum Node {
    Mesh(Box<Mesh>),
    Group(Group),
}

#[derive(Clone, Debug, Default)]
pub struct Group {
    pub name: String,
    pub purpose: Purpose,
    pub extra_data: String,
    pub children: Vec<Node>,
    /// The names of children that are stored elsewhere in the file.
    pub child_names: Vec<String>,
}

impl Node {
    pub fn has_purpose(&self, purpose: Purpose) -> bool {
        match self {
            Self::Mesh(mesh) => mesh.has_purpose(purpose),
            Self::Group(group) => group.has_purpose(purpose),
        }
    }
}

impl Group {
    pub fn has_purpose(&self, purpose: Purpose) -> bool {
        self.purpose == purpose || self.children.iter().any(|c| c.has_purpose(purpose))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UVS: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];

    fn quad(x: f32, texture: &str, color: Option<[f32; 3]>) -> Mesh {
        let mut mesh = Mesh { texture: texture.into(), mat_texture: texture.into(), ..Mesh::default() };
        let points = [[x, 0.0, 0.0], [x + 1.0, 0.0, 0.0], [x + 1.0, 1.0, 0.0], [x, 1.0, 0.0]];
        mesh.add_face(&points, &UVS, [0.0, 0.0, 1.0], color);
        mesh
    }

    #[test]
    fn appending_fills_missing_colors() {
        let mut mesh = quad(0.0, "a", None);
        mesh.append(&quad(1.0, "a", Some([0.5, 0.25, 0.0])));
        mesh.append(&quad(2.0, "a", None));
        mesh.merge_points();
        assert_eq!(mesh.face_indices, [0, 1, 2, 3, 1, 5, 6, 2, 5, 9, 10, 6]);
        assert_eq!(mesh.points.len(), 11);
        assert_eq!(mesh.uvs.len(), 4);
        assert_eq!(mesh.normal_indices, [0, 0, 0]);
        let colors = mesh.colors.unwrap();
        assert_eq!(colors.indices, [0, 0, 0, 0, 1, 1, 1, 1, 0, 0, 0, 0]);
        assert_eq!(colors.values.data, [1.0, 1.0, 1.0, 0.5, 0.25, 0.0]);
    }

    #[test]
    fn appending_keeps_subsets_apart() {
        let mut mesh = quad(0.0, "a", None);
        let mut other = quad(1.0, "a", None);
        let subset = |purpose| Subset {
            name: "s".into(),
            texture: Some("b".into()),
            mat_texture: Some("b".into()),
            purpose,
            faces: vec![0],
            ..Subset::default()
        };
        other.subsets.push(subset(Purpose::Render));
        mesh.append(&other);
        mesh.validate_subsets();
        let subsets = |mesh: &Mesh| -> Vec<_> {
            mesh.subsets.iter().map(|s| (s.name.clone(), s.purpose, s.faces.clone())).collect()
        };
        let expected = [
            ("s".into(), Purpose::Render, vec![1]),
            ("section_0".into(), Purpose::Proxy, vec![0]),
            ("s_1".into(), Purpose::Proxy, vec![1]),
            ("subset00_render".into(), Purpose::Render, vec![0]),
        ];
        assert_eq!(subsets(&mesh), expected);

        let mut mesh = quad(0.0, "a", None);
        mesh.subsets.push(subset(Purpose::Undefined));
        mesh.validate_subsets();
        assert_eq!(subsets(&mesh), [("s".into(), Purpose::Undefined, vec![0])]);
    }

    #[test]
    fn color_sets_expand() {
        let mut set = ColorSet::from_data("x".into(), 1, vec![0.5], vec![0]);
        let other = ColorSet::from_data("x".into(), 3, vec![0.1, 0.2, 0.3], vec![0]);
        append_color_set(&mut set, Some(&other), 1, 1);
        assert_eq!(set.values.data, [0.5, 0.0, 0.0, 0.1, 0.2, 0.3]);
        assert_eq!(set.indices, [0, 1]);
    }
}
