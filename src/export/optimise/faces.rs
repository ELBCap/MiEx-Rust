//! Combines neighbouring faces whose textures continue seamlessly into larger ones.

use crate::atlas::{Atlas, AtlasItem};
use crate::config::Config;
use crate::export::mesh::{Mesh, Subset};
use rustc_hash::FxHashMap;

/// Tolerance for UVs, in textures.
const UV_EPS: f32 = 0.001;
/// Tolerance for positions, in sixteenths of a block.
const POINT_EPS: f32 = 0.01;
const NORMAL_EPS: f32 = 0.01;

/// A face while it grows. Corners are numbered as in the mesh, and edge `i` goes from corner `i`
/// to the next one.
#[derive(Clone, Copy)]
struct Quad {
    vertices: [u32; 4],
    /// In textures. For atlases relative to the item.
    uvs: [[f32; 2]; 4],
    /// The original face, which has the attributes that cannot change.
    face: u32,
    /// Index of the subset. Quads in different subsets are never combined.
    subset: u32,
    item: Option<u32>,
    /// Whether it can be combined at all.
    flexible: bool,
}

const NONE: u32 = u32::MAX;

/// The colour indices of the corners of all quads, for one set.
type CornerColors = Vec<[u32; 4]>;

struct Optimiser<'a> {
    mesh: &'a Mesh,
    atlas: &'a [AtlasItem],
    quads: Vec<Quad>,
    colors: Vec<CornerColors>,
}

/// Quads by the vertices of their edges. More than one quad can have the same edge, so they form
/// linked lists.
struct Edges {
    first: FxHashMap<(u32, u32), u32>,
    /// For each edge, the next one with the same vertices.
    next: Vec<u32>,
}

impl Edges {
    fn new(quads: &[Quad]) -> Self {
        let mut first = FxHashMap::default();
        first.reserve(quads.len() * 3);
        let mut next = vec![NONE; quads.len() * 4];
        for (i, quad) in quads.iter().enumerate().rev().filter(|(_, quad)| quad.flexible) {
            for edge in 0..4 {
                let id = (i * 4 + edge) as u32;
                let previous = first.insert((quad.vertices[edge], quad.vertices[(edge + 1) % 4]), id);
                next[id as usize] = previous.unwrap_or(NONE);
            }
        }
        Self { first, next }
    }

    /// The quads and their edges that go from one vertex to the other.
    fn between(&self, from: u32, to: u32) -> impl Iterator<Item = (usize, usize)> + '_ {
        let first = self.first.get(&(from, to)).copied().filter(|id| *id != NONE);
        let next = |id: &u32| Some(self.next[*id as usize]).filter(|id| *id != NONE);
        std::iter::successors(first, next).map(|id| (id as usize / 4, id as usize % 4))
    }
}

fn sub<const N: usize>(a: [f32; N], b: [f32; N]) -> [f32; N] {
    std::array::from_fn(|i| a[i] - b[i])
}

/// Whether `a == b * factor`.
fn is_multiple<const N: usize>(a: [f32; N], b: [f32; N], factor: f32, eps: f32) -> bool {
    a.iter().zip(&b).all(|(a, b)| (a - b * factor).abs() <= eps)
}

/// Whether opposite sides are the same, so that positions and UVs map linearly to each other.
fn is_parallelogram<const N: usize>(p: [[f32; N]; 4], eps: f32) -> bool {
    is_multiple(sub(p[1], p[0]), sub(p[2], p[3]), 1.0, eps)
}

impl Optimiser<'_> {
    fn point(&self, vertex: u32) -> [f32; 3] {
        self.mesh.vertices[vertex as usize]
    }

    /// How to put `other` next to `quad` such that edge `other_edge` touches `edge`: the offset
    /// for its UVs.
    fn fits(&self, quad: usize, edge: usize, other: usize, other_edge: usize) -> Option<[f32; 2]> {
        let (a, b) = (&self.quads[quad], &self.quads[other]);
        if a.subset != b.subset || a.item != b.item {
            return None;
        }
        let normal = |quad: &Quad| self.mesh.normals[self.mesh.face_normals[quad.face as usize] as usize];
        if !is_multiple(normal(a), normal(b), 1.0, NORMAL_EPS) {
            return None;
        }
        // Corners of `a` at the edge and across from it, and those of `b` at the same positions.
        let corner = |offset: usize| (edge + offset) % 4;
        let other_corner = |offset: usize| (other_edge + offset) % 4;
        let (near, near2, far) = (corner(0), corner(1), corner(3));
        let (b_near, b_near2, b_far, b_far2) = (other_corner(1), other_corner(0), other_corner(2), other_corner(3));

        // `b` has to continue in the same direction, and its texture at the same rate.
        let inward = sub(self.point(a.vertices[far]), self.point(a.vertices[near]));
        let outward = sub(self.point(b.vertices[b_far]), self.point(b.vertices[b_near]));
        let dot = |a: [f32; 3], b: [f32; 3]| a.iter().zip(&b).map(|(a, b)| a * b).sum::<f32>();
        let factor = dot(outward, inward) / dot(inward, inward);
        if factor.is_nan() || factor > -1e-4 || !is_multiple(outward, inward, factor, POINT_EPS) {
            return None;
        }
        if !is_multiple(sub(b.uvs[b_far], b.uvs[b_near]), sub(a.uvs[far], a.uvs[near]), factor, UV_EPS) {
            return None;
        }
        // Textures repeat, so UVs may differ by whole numbers.
        let offset = sub(a.uvs[near], b.uvs[b_near]).map(f32::round);
        let matches = |a: [f32; 2], b: [f32; 2]| is_multiple(sub(a, b), offset, 1.0, UV_EPS);
        if !matches(a.uvs[near], b.uvs[b_near]) || !matches(a.uvs[near2], b.uvs[b_near2]) {
            return None;
        }
        // Colours may vary along the edge but not across it.
        for colors in &self.colors {
            let (a, b) = (colors[quad], colors[other]);
            let same = a[near] == a[far]
                && a[near] == b[b_near]
                && a[near] == b[b_far]
                && a[near2] == a[corner(2)]
                && a[near2] == b[b_near2]
                && a[near2] == b[b_far2];
            if !same {
                return None;
            }
        }
        // Otherwise edges would be highlighted in the wrong places.
        let edges = &self.mesh.face_corner_uvs;
        if !edges.is_empty() {
            let sorted = |quad: &Quad| {
                let mut corners = edges[quad.face as usize];
                corners.sort_unstable();
                corners
            };
            if sorted(a) != sorted(b) {
                return None;
            }
        }
        if let Some(item) = a.item {
            let range = |axis: usize| {
                let far_uvs = [b_far, b_far2].map(|i| b.uvs[i][axis] + offset[axis]);
                let uvs = a.uvs.iter().map(|uv| uv[axis]).chain(far_uvs);
                uvs.fold((f32::INFINITY, f32::NEG_INFINITY), |(min, max), v| (min.min(v), max.max(v)))
            };
            let repetitions = self.atlas[item as usize].padding as f32;
            let fits = |(min, max): (f32, f32)| max - (min + UV_EPS).floor() <= repetitions + UV_EPS;
            if !fits(range(0)) || !fits(range(1)) {
                return None;
            }
        }
        Some(offset)
    }

    /// Combines each quad with those next to the two edges.
    fn run_pass(&mut self, edges: [usize; 2]) {
        let index = Edges::new(&self.quads);
        let mut used = vec![false; self.quads.len()];
        for quad in 0..self.quads.len() {
            if used[quad] || !self.quads[quad].flexible {
                continue;
            }
            for edge in edges {
                loop {
                    let vertices = self.quads[quad].vertices;
                    let (from, to) = (vertices[(edge + 1) % 4], vertices[edge]);
                    let next = index.between(from, to).find_map(|(other, other_edge)| {
                        if used[other] || other == quad {
                            return None;
                        }
                        Some((other, other_edge, self.fits(quad, edge, other, other_edge)?))
                    });
                    let Some((other, other_edge, offset)) = next else { break };
                    used[other] = true;
                    let other = self.quads[other];
                    let quad = &mut self.quads[quad];
                    for (corner, other_corner) in [(edge, other_edge + 2), ((edge + 1) % 4, other_edge + 3)] {
                        quad.vertices[corner] = other.vertices[other_corner % 4];
                        let [u, v] = other.uvs[other_corner % 4];
                        quad.uvs[corner] = [u + offset[0], v + offset[1]];
                    }
                }
            }
        }
        let mut keep = used.iter().map(|used| !used);
        self.quads.retain(|_| keep.next().unwrap_or(true));
        for colors in &mut self.colors {
            let mut keep = used.iter().map(|used| !used);
            colors.retain(|_| keep.next().unwrap_or(true));
        }
    }
}

/// Which subset each face is in, or `subsets.len()`.
fn subset_of_faces(mesh: &Mesh) -> Vec<u32> {
    let mut res = vec![mesh.subsets.len() as u32; mesh.faces.len()];
    for (i, subset) in (0..).zip(&mesh.subsets) {
        subset.faces.iter().for_each(|face| res[*face as usize] = i);
    }
    res
}

pub fn optimise(config: &Config, atlas: &Atlas, mesh: &mut Mesh) {
    // Combining the faces of animated textures would prevent giving them offsets in time.
    let is_fixed = |animated: bool, texture: &str| animated || config.no_face_optimisation.contains(texture);
    let mesh_fixed = is_fixed(mesh.animated_texture, mesh.mat_texture);
    let subset_fixed = |s: &Subset| s.mat_texture.map_or(mesh_fixed, |texture| is_fixed(s.animated_texture, texture));
    let fixed: Vec<bool> = mesh.subsets.iter().map(subset_fixed).chain([mesh_fixed]).collect();
    if fixed.iter().all(|fixed| *fixed) {
        return;
    }
    let atlas = atlas.items(mesh.texture);
    let mut known_items: FxHashMap<[u32; 2], Option<u32>> = FxHashMap::default();
    let mut item_at = |corners: [u32; 4]| {
        if atlas.is_empty() {
            return None;
        }
        *known_items.entry([corners[0], corners[2]]).or_insert_with(|| {
            let (a, b) = (mesh.uvs[corners[0] as usize], mesh.uvs[corners[2] as usize]);
            let center = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
            atlas.iter().position(|item| item.contains(center)).map(|i| i as u32)
        })
    };
    let subsets = subset_of_faces(mesh);
    let quads = (0..).zip(&mesh.faces).map(|(face, vertices)| {
        let corners = mesh.face_uvs[face as usize];
        let mut uvs = corners.map(|i| mesh.uvs[i as usize]);
        let item = item_at(corners);
        if let Some(item) = item {
            uvs = uvs.map(|uv| atlas[item as usize].to_local(uv));
        }
        let subset = subsets[face as usize];
        let flexible = !fixed[subset as usize]
            && is_parallelogram(vertices.map(|i| mesh.vertices[i as usize]), POINT_EPS)
            && is_parallelogram(uvs, UV_EPS);
        Quad { vertices: *vertices, uvs, face, subset, item, flexible }
    });
    let quads: Vec<Quad> = quads.collect();
    let corner_colors = |indices: &[u32]| indices.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]).collect();
    let colors = mesh.colors.iter().map(|set| corner_colors(&set.indices)).collect();
    let mut optimiser = Optimiser { mesh, atlas, quads, colors };
    optimiser.run_pass([0, 2]);
    optimiser.run_pass([1, 3]);
    let Optimiser { quads, colors, .. } = optimiser;
    if quads.len() == mesh.faces.len() {
        return;
    }

    for (set, colors) in mesh.colors.iter_mut().zip(colors) {
        set.indices = colors.into_iter().flatten().collect();
    }
    mesh.faces = quads.iter().map(|quad| quad.vertices).collect();
    mesh.face_normals = quads.iter().map(|quad| mesh.face_normals[quad.face as usize]).collect();
    if !mesh.face_corner_uvs.is_empty() {
        mesh.face_corner_uvs = quads.iter().map(|quad| mesh.face_corner_uvs[quad.face as usize]).collect();
    }
    mesh.set_face_uvs(quads.iter().map(|quad| match quad.item {
        Some(item) => {
            // Faces that grew to the left or down can have left the range of the item.
            let min = |axis: usize| (quad.uvs.iter().map(|uv| uv[axis]).fold(f32::INFINITY, f32::min) + UV_EPS).floor();
            let (u, v) = (min(0), min(1));
            quad.uvs.map(|uv| atlas[item as usize].to_atlas([uv[0] - u.min(0.0), uv[1] - v.min(0.0)]))
        }
        None => quad.uvs,
    }));
    mesh.subsets.iter_mut().for_each(|subset| subset.faces.clear());
    for (i, quad) in (0..).zip(&quads) {
        if let Some(subset) = mesh.subsets.get_mut(quad.subset as usize) {
            subset.faces.push(i);
        }
    }
    mesh.weld();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::mesh::{Face, FaceColors, MeshBuilder, COLOR};

    /// A floor of `width` × `depth` tiles facing up.
    fn floor(width: i32, depth: i32, mut change: impl FnMut(i32, i32, &mut Face)) -> Mesh {
        let mut builder = MeshBuilder::default();
        for (x, z) in (0..width).flat_map(|x| (0..depth).map(move |z| (x, z))) {
            let (x0, z0) = (x as f32 * 16.0, z as f32 * 16.0);
            let (x1, z1) = (x0 + 16.0, z0 + 16.0);
            let mut face = Face {
                points: [[x0, 0.0, z1], [x1, 0.0, z1], [x1, 0.0, z0], [x0, 0.0, z0]],
                uvs: [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
                corner_uvs: None,
                normal: [0.0, 1.0, 0.0],
                colors: &[],
            };
            change(x, z, &mut face);
            builder.add_face(&face);
        }
        builder.mesh.weld();
        builder.mesh
    }

    fn optimised(mut mesh: Mesh) -> Mesh {
        optimise(&Config::default(), &Atlas::default(), &mut mesh);
        mesh
    }

    #[test]
    fn combines_in_both_directions() {
        let mesh = optimised(floor(3, 4, |_, _, _| {}));
        assert_eq!((mesh.faces.len(), mesh.vertices.len()), (1, 4));
        let size = |values: Vec<[f32; 2]>, axis: usize| {
            let (min, max) = values.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(v[axis]), b.max(v[axis])));
            max - min
        };
        assert_eq!((size(mesh.uvs.clone(), 0), size(mesh.uvs.clone(), 1)), (3.0, 4.0));
        let points: Vec<[f32; 2]> = mesh.vertices.iter().map(|v| [v[0], v[2]]).collect();
        assert_eq!((size(points.clone(), 0), size(points, 1)), (48.0, 64.0));
    }

    #[test]
    fn keeps_different_textures_apart() {
        let rotated = floor(2, 2, |x, _, face| {
            if x == 1 {
                face.uvs.rotate_left(1);
            }
        });
        assert_eq!(optimised(rotated).faces.len(), 2);
        let mirrored = floor(1, 2, |_, z, face| {
            if z == 1 {
                face.uvs.swap(0, 1);
                face.uvs.swap(2, 3);
            }
        });
        assert_eq!(optimised(mirrored).faces.len(), 2);
    }

    #[test]
    fn colors_have_to_match() {
        const RED: [FaceColors; 1] = [FaceColors { name: COLOR, components: 3, values: [[1.0, 0.0, 0.0, 1.0]; 4] }];
        let mesh = floor(4, 4, |x, _, face| {
            if x >= 2 {
                face.colors = &RED;
            }
        });
        let mesh = optimised(mesh);
        assert_eq!(mesh.faces.len(), 2);
        assert_eq!(mesh.colors[0].indices.len(), 8);
    }

    #[test]
    fn respects_subsets() {
        let mut mesh = floor(4, 1, |_, _, _| {});
        let subset = |name: &str, faces| Subset { name: name.into(), faces, ..Subset::default() };
        mesh.subsets = vec![subset("a", vec![0]), subset("b", vec![1, 2, 3])];
        let mesh = optimised(mesh);
        let faces: Vec<_> = mesh.subsets.iter().map(|s| s.faces.clone()).collect();
        assert_eq!(faces, [[0], [1]]);
    }

    #[test]
    fn stays_inside_of_an_atlas_item() {
        let item = |name: &str, x| AtlasItem {
            name: name.into(),
            atlas: "atlas",
            x,
            y: 0.0,
            width: 8.0,
            height: 8.0,
            padding: 2,
        };
        let atlas = [item("a", 0.0), item("b", 2.0)];
        let mesh = floor(4, 1, |_, _, face| face.uvs = face.uvs.map(|uv| atlas[1].to_atlas(uv)));
        let quads = mesh.faces.iter().enumerate().map(|(i, vertices)| Quad {
            vertices: *vertices,
            uvs: mesh.face_uvs[i].map(|uv| atlas[1].to_local(mesh.uvs[uv as usize])),
            face: i as u32,
            subset: 0,
            item: Some(1),
            flexible: true,
        });
        let quads = quads.collect();
        let mut optimiser = Optimiser { mesh: &mesh, atlas: &atlas, quads, colors: Vec::new() };
        optimiser.run_pass([1, 3]);
        assert_eq!(optimiser.quads.len(), 2);
    }
}
