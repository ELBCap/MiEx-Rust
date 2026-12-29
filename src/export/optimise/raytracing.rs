//! Splits meshes that are mostly empty space, so that ray tracers can skip more of them.
//!
//! Ray tracers only look at the faces of a mesh when a ray passes through its bounding box. For a
//! mesh with, say, all doors of a village, that box is huge and almost empty. Building a bounding
//! volume hierarchy shows where the empty space is.

use crate::export::mesh::{Mesh, MeshBuilder, MeshEntry, MeshGroup, Purpose, Subset};
use crate::util::java::string_hash;
use std::ops::Range;

/// Size of a block. Faces are treated as if they were at least this large.
const BLOCK: f32 = 16.0;

/// The bounds of a face, as a cube.
#[derive(Clone, Copy)]
struct Item {
    face: u32,
    min: [f32; 3],
    size: f32,
}

struct Node {
    volume: f32,
    /// How much of the bounds is not empty, from 0 to 1.
    fullness: f32,
    /// Range of the items, which are sorted such that this works for every node.
    items: Range<usize>,
    children: Option<Box<[Node; 2]>>,
}

fn items(mesh: &Mesh) -> Vec<Item> {
    let item = |(face, corners): (u32, &[u32; 4])| {
        let a = mesh.vertices[corners[0] as usize];
        let b = mesh.vertices[corners[2] as usize];
        let size = (0..3).map(|i| (a[i] - b[i]).abs()).fold(BLOCK, f32::max);
        Item { face, min: std::array::from_fn(|i| (a[i] + b[i]) / 2.0), size }
    };
    (0..).zip(&mesh.faces).map(item).collect()
}

fn build(items: &mut [Item], first: usize) -> Node {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for item in items.iter() {
        for i in 0..3 {
            min[i] = min[i].min(item.min[i]);
            max[i] = max[i].max(item.min[i] + item.size);
        }
    }
    let size: [f32; 3] = std::array::from_fn(|i| max[i] - min[i]);
    let volume = size.iter().product();
    let leaf = Node { volume, fullness: 1.0, items: first..first + items.len(), children: None };
    if items.len() <= 1 || volume <= BLOCK * BLOCK * BLOCK {
        return leaf;
    }
    let (axis, average) = split_plane(items, min, max, size);
    // Stable, so that the result does not depend on the sorting algorithm.
    items.sort_by_key(|item| item.min[axis] >= average);
    let middle = items.partition_point(|item| item.min[axis] < average);
    if middle == 0 || middle == items.len() {
        return leaf;
    }
    let (left, right) = items.split_at_mut(middle);
    let children = if left.len() + right.len() > 10_000 {
        rayon::join(|| build(left, first), || build(right, first + middle))
    } else {
        (build(left, first), build(right, first + middle))
    };
    let children = [children.0, children.1];
    let fullness = children.iter().map(|c| c.volume * c.fullness).sum::<f32>() / volume;
    Node { fullness, children: Some(Box::new(children)), ..leaf }
}

/// The axis along which the items are the most spread out or unevenly distributed, and the
/// average position on it.
fn split_plane(items: &[Item], min: [f32; 3], max: [f32; 3], size: [f32; 3]) -> (usize, f32) {
    let mean = |f: &dyn Fn(&Item) -> f32| {
        (items.iter().map(|item| f64::from(f(item))).sum::<f64>() / items.len() as f64) as f32
    };
    let longest = size.iter().copied().fold(0.0, f32::max);
    let average: [f32; 3] = std::array::from_fn(|i| mean(&|item| item.min[i]));
    let spread: [f32; 3] = std::array::from_fn(|i| {
        let center = (min[i] + max[i] - BLOCK) * 0.5;
        let variance = mean(&|item| (item.min[i] - center).powi(2));
        (variance.sqrt() + (average[i] - center).abs()) / size[i] * (size[i] / longest).powf(0.25)
    });
    let axis = if spread[2] > spread[0] && spread[2] > spread[1] {
        2
    } else if spread[1] > spread[0] {
        1
    } else {
        0
    };
    (axis, average[axis])
}

/// The faces of each part that is at least as full as the threshold.
fn sections(mesh: &Mesh, threshold: f32) -> Vec<Vec<u32>> {
    let mut items = items(mesh);
    let root = build(&mut items, 0);
    let mut res = Vec::new();
    let mut stack = vec![&root];
    while let Some(node) = stack.pop() {
        match &node.children {
            Some(children) if node.fullness < threshold => stack.extend(children.iter()),
            _ => res.push(items[node.items.clone()].iter().map(|item| item.face).collect()),
        }
    }
    res
}

/// Puts each section into a subset, or into meshes of their own if `use_subsets` is false. In
/// that case the whole mesh becomes the proxy.
pub fn optimise(mut mesh: Mesh, threshold: f32, use_subsets: bool) -> Vec<MeshEntry> {
    if threshold <= 0.0 || mesh.faces.is_empty() {
        return vec![MeshEntry::Mesh(mesh)];
    }
    let sections = sections(&mesh, threshold.min(0.99));
    if use_subsets {
        split_subsets(&mut mesh, &sections);
        return vec![MeshEntry::Mesh(mesh)];
    }
    let children = (1..).zip(&sections).map(|(number, faces)| {
        let name = format!("{}{number}", mesh.name);
        let description = Mesh { name, purpose: Purpose::Render, ..mesh.empty_like() };
        let mut builder = MeshBuilder::new(description);
        builder.append_faces(&mesh, faces.iter().map(|face| *face as usize));
        MeshEntry::Mesh(builder.mesh)
    });
    let children: Vec<_> = children.collect();
    let group = MeshGroup {
        name: format!("{}_Render", mesh.name),
        purpose: Purpose::Render,
        children: children.iter().map(|child| child.name().to_owned()).collect(),
    };
    mesh.purpose = Purpose::Proxy;
    [MeshEntry::Mesh(mesh), MeshEntry::Group(group)].into_iter().chain(children).collect()
}

fn split_subsets(mesh: &mut Mesh, sections: &[Vec<u32>]) {
    let original = std::mem::take(&mut mesh.subsets);
    let mut subset_of_face = vec![0; mesh.faces.len()];
    for (i, subset) in (1..).zip(&original) {
        subset.faces.iter().for_each(|face| subset_of_face[*face as usize] = i);
    }
    let mesh_id = i64::from(string_hash(&mesh.name) as u32) << 32;
    for (number, section) in (1..).zip(sections) {
        let mut parts: Vec<Vec<u32>> = vec![Vec::new(); original.len() + 1];
        section.iter().for_each(|face| parts[subset_of_face[*face as usize]].push(*face));
        for (i, faces) in parts.into_iter().enumerate().filter(|(_, faces)| !faces.is_empty()) {
            let old = i.checked_sub(1).map(|i| &original[i]);
            mesh.add_subset(Subset {
                name: format!("{}_{number}", old.map_or("section", |s| &s.name)),
                texture: old.and_then(|s| s.texture),
                mat_texture: old.and_then(|s| s.mat_texture),
                animated_texture: old.is_some_and(|s| s.animated_texture),
                purpose: Purpose::Render,
                unique_id: Some(mesh_id | number),
                faces,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::mesh::Face;

    /// Two groups of adjacent faces, far away from each other.
    fn doors() -> Mesh {
        let mut builder = MeshBuilder::new(Mesh { name: "door".into(), ..Mesh::default() });
        for x in [0.0, 16.0, 1600.0, 1616.0, 1632.0] {
            builder.add_face(&Face {
                points: [[x, x, 0.0], [x + 16.0, x, 0.0], [x + 16.0, x + 16.0, 0.0], [x, x + 16.0, 0.0]],
                uvs: [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
                corner_uvs: None,
                normal: [0.0, 0.0, 1.0],
                colors: &[],
            });
        }
        builder.mesh
    }

    #[test]
    fn splits_at_empty_space() {
        let entries = optimise(doors(), 0.3, true);
        let [MeshEntry::Mesh(mesh)] = &entries[..] else { panic!("expected one mesh") };
        let mut faces: Vec<_> = mesh.subsets.iter().map(|s| s.faces.clone()).collect();
        faces.iter_mut().for_each(|f| f.sort());
        faces.sort();
        assert_eq!(faces, [vec![0, 1], vec![2, 3, 4]]);
        assert_eq!(mesh.subsets[0].name, "section_1");
    }

    #[test]
    fn separate_meshes() {
        let entries = optimise(doors(), 0.3, false);
        let names: Vec<_> = entries.iter().map(|e| e.name()).collect();
        assert_eq!(names, ["door", "door_Render", "door1", "door2"]);
        let faces = |i: usize| match &entries[i] {
            MeshEntry::Mesh(mesh) => mesh.faces.len(),
            MeshEntry::Group(_) => 0,
        };
        assert_eq!((faces(0), faces(2) + faces(3)), (5, 5));
    }
}
