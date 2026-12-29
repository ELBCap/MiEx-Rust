//! Finds out which faces of a block are hidden, and which edges to highlight.

use super::area::Cover;
use crate::model::baked::ModelRef;
use crate::model::{Direction, ModelFace};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

/// Tolerance for positions, in sixteenths of a block.
const EPS: f32 = 0.001;

/// What is known about the faces of a block, numbered through all of its models.
#[derive(Default)]
pub struct FaceVisibility {
    hidden: Vec<bool>,
    /// Which edges to highlight, a bit for each. Empty when that is turned off.
    edges: Vec<u8>,
}

impl FaceVisibility {
    /// `others` are faces of the neighbours that can hide the faces they touch.
    pub fn update(&mut self, models: &[ModelRef], cover: Cover, others: &[ModelFace], with_edges: bool) {
        let faces = || models.iter().flat_map(|model| &model.faces);
        self.hidden.clear();
        self.hidden.extend(faces().map(|face| {
            face.is_occluded(cover.sides) || face.occluded_by != 0 && others.iter().any(|other| hides(other, face))
        }));
        self.edges.clear();
        if with_edges && self.hidden.contains(&false) {
            let faces: Vec<&ModelFace> = faces().collect();
            self.edges = highlighted_edges(&faces, &self.hidden, cover.leaves);
        }
    }

    pub fn is_hidden(&self, face: usize) -> bool {
        self.hidden[face]
    }

    /// The coordinates of a face in the atlas of highlighted edges, or `None` if they are not
    /// calculated.
    pub fn corner_uvs(&self, index: usize, face: &ModelFace) -> Option<[[f32; 2]; 4]> {
        self.edges.get(index).map(|edges| corner_uvs(face, *edges))
    }
}

/// Whether a face of a neighbour lies on a face and is at least as large.
fn hides(other: &ModelFace, face: &ModelFace) -> bool {
    if other.direction != face.direction && other.direction != face.direction.opposite() {
        return false;
    }
    let range = |face: &ModelFace, axis: usize| {
        let (a, b) = (face.points[0][axis], face.points[2][axis]);
        (a.min(b), a.max(b))
    };
    (0..3).all(|axis| {
        let ((min, max), (other_min, other_max)) = (range(face, axis), range(other, axis));
        if face.direction.offset()[axis] != 0 {
            return (face.points[0][axis] - other.points[0][axis]).abs() <= EPS;
        }
        other_min <= min + EPS && max <= other_max + EPS
    })
}

/// How many edges lie between the first one and the bottom of the texture. Highlights are part of
/// a normal map, which needs the same orientation as the texture.
fn edge_offset(face: &ModelFace) -> usize {
    let [u, v] = [0, 1].map(|i| face.uvs[1][i] - face.uvs[0][i]);
    match (u.abs() >= v.abs(), u > 0.0, v > 0.0) {
        (true, true, _) => 0,
        (true, false, _) => 2,
        (false, _, true) => 1,
        (false, _, false) => 3,
    }
}

/// An edge is highlighted if another visible face with a different direction starts there.
fn highlighted_edges(faces: &[&ModelFace], hidden: &[bool], leaves: u8) -> Vec<u8> {
    let quantise = |v: f32, scale: f32, offset: f32| ((v + offset) * scale + 0.5) as i32;
    let vertex = |p: [f32; 3]| p.map(|v| quantise(v, 4.0, 16.0).clamp(0, 255) as u8);
    let edge = |face: &ModelFace, i: usize| {
        let (a, b) = (vertex(face.points[i]), vertex(face.points[(i + 1) % 4]));
        (a.min(b), a.max(b))
    };
    let center = |face: &ModelFace| face.center().to_array().map(|v| (v * 10.0) as i32);
    let mut by_edge: FxHashMap<_, SmallVec<[usize; 4]>> = FxHashMap::default();
    for (i, face) in faces.iter().enumerate() {
        (0..4).for_each(|side| by_edge.entry(edge(face, side)).or_default().push(i));
    }
    let is_highlighted = |index: usize, side: usize| {
        let face = faces[index];
        let mut res = false;
        for other in by_edge[&edge(face, side)].iter().filter(|other| **other != index) {
            let direction = faces[*other].direction;
            if direction == face.direction || direction == face.direction.opposite() {
                if center(faces[*other]) == center(face) {
                    // The other side of the same face.
                    continue;
                }
                return false;
            }
            if leaves >> direction.id() & 1 != 0 {
                return false;
            }
            res |= !hidden[*other];
        }
        res
    };
    let edges_of = |(i, face): (usize, &&ModelFace)| {
        if hidden[i] {
            return 0;
        }
        let offset = edge_offset(face);
        (0..4).filter(|side| is_highlighted(i, *side)).fold(0, |bits, side| bits | 1 << ((side + offset) % 4))
    };
    faces.iter().enumerate().map(edges_of).collect()
}

/// The sizes for which the atlas has an image, with one pixel of padding around each. There is a
/// page for each combination of highlighted edges.
const SIZES: [u8; 12] = [1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 14, 16];
const PAGE_SIZE: usize = 128;
const PAGES_PER_ROW: usize = 4;

/// The start of the image for the nearest size, and that size.
fn image_for(size: f32) -> (usize, usize) {
    let index = SIZES.windows(2).take_while(|s| size >= f32::from(s[0] + s[1]) / 2.0).count();
    let start: usize = SIZES[..index].iter().map(|size| usize::from(*size) + 2).sum();
    (start + 1, usize::from(SIZES[index]))
}

fn corner_uvs(face: &ModelFace, edges: u8) -> [[f32; 2]; 4] {
    let offset = edge_offset(face);
    let length = |to: usize| {
        let (a, b) = (face.points[offset], face.points[(offset + to) % 4]);
        a.iter().zip(&b).map(|(a, b)| (a - b).powi(2)).sum::<f32>().sqrt()
    };
    let page = usize::from(edges);
    let range = |size: f32, page: usize| {
        let (start, size) = image_for(size);
        let pixel = |v: usize| (page * PAGE_SIZE + v) as f32 / (PAGES_PER_ROW * PAGE_SIZE) as f32;
        (pixel(start), pixel(start + size))
    };
    let (left, right) = range(length(1), page % PAGES_PER_ROW);
    let (top, bottom) = range(length(3), page / PAGES_PER_ROW);
    let (top, bottom) = (1.0 - top, 1.0 - bottom);
    let mut res = [[left, bottom], [right, bottom], [right, top], [left, top]];
    res.rotate_left(offset);
    res
}

/// Splits faces in the middle of the block where the neighbours cover only a part of a side.
/// Otherwise an edge would be highlighted along its whole length even if only half of it can be
/// seen.
pub fn subdivide(models: &mut [ModelRef], cover: Cover) {
    let side = |dir: Direction| cover.sides >> (dir.id() * 4);
    let (mut rows, mut columns) = ([false; 6], [false; 6]);
    for dir in Direction::ALL {
        rows[dir.id()] = side(dir) & 3 != side(dir) >> 2 & 3;
        columns[dir.id()] = side(dir) & 5 != side(dir) >> 1 & 5;
    }
    // Whether to split at the middle of each axis. This has to be the same for all sides, or else
    // edges would not match.
    let mut split = [false; 3];
    for dir in Direction::ALL {
        for (axis, uses) in [(dir.right_axis(), &columns), (dir.up_axis(), &rows)] {
            if uses[dir.id()] {
                split[axis.iter().position(|v| *v != 0).unwrap_or(0)] = true;
            }
        }
    }
    if split == [false; 3] {
        return;
    }
    for model in models {
        let mut faces = model.faces.clone();
        for axis in (0..3).filter(|axis| split[*axis]) {
            for i in 0..faces.len() {
                if faces[i].direction.offset()[axis] == 0 {
                    if let Some([a, b]) = split_face(&faces[i], axis) {
                        faces[i] = a;
                        faces.push(b);
                    }
                }
            }
        }
        if faces.len() != model.faces.len() {
            let mut copy = (**model).clone();
            copy.faces = faces;
            *model = ModelRef::Owned(copy.into());
        }
    }
}

const MIDDLE: f32 = 8.0;

fn split_face(face: &ModelFace, axis: usize) -> Option<[ModelFace; 2]> {
    let position = |corner: usize| face.points[corner][axis];
    let crosses = |edge: &usize| {
        let (a, b) = (position(*edge), position(edge + 1));
        (a >= MIDDLE) != (b >= MIDDLE) && (a - b).abs() > 0.01
    };
    let edge = [0, 1].into_iter().find(crosses)?;
    let t = (MIDDLE - position(edge)) / (position(edge + 1) - position(edge));
    // Moves the end of an edge and of the one across from it.
    let cut = |edge: usize, t: f32| {
        let mut res = face.clone();
        for (from, to) in [(edge, edge + 1), (edge + 3, edge + 2)] {
            let (from, to) = (from % 4, to % 4);
            res.points[to] = lerp(face.points[from], face.points[to], t);
            res.uvs[to] = lerp(face.uvs[from], face.uvs[to], t);
        }
        res.calculate_occlusion();
        res.direction = face.direction;
        res
    };
    Some([cut(edge, t), cut(edge + 2, 1.0 - t)])
}

fn lerp<const N: usize>(a: [f32; N], b: [f32; N], t: f32) -> [f32; N] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FaceOptions, Model};

    fn cube(b: [f32; 6]) -> Model {
        let mut model = Model::new("cube", false);
        for dir in Direction::ALL {
            model.add_box_face(b, dir, "#t", FaceOptions::default());
        }
        model
    }

    #[test]
    fn highlights_only_edges_between_visible_faces() {
        let model = cube([0.0, 0.0, 0.0, 16.0, 16.0, 16.0]);
        let mut visibility = FaceVisibility::default();
        visibility.update(&[ModelRef::Cached(&model)], Cover::default(), &[], true);
        assert!(visibility.edges.iter().all(|edges| *edges == 0b1111));
        let covered = Cover { sides: 0xF << (Direction::Up.id() * 4), leaves: 0 };
        visibility.update(&[ModelRef::Cached(&model)], covered, &[], true);
        for (i, face) in model.faces.iter().enumerate() {
            assert_eq!(visibility.is_hidden(i), face.direction == Direction::Up);
            let expected = match face.direction {
                Direction::Up => 0,
                Direction::Down => 4,
                _ => 3,
            };
            assert_eq!(visibility.edges[i].count_ones(), expected);
        }
    }

    #[test]
    fn images_do_not_overlap() {
        assert_eq!(image_for(1.0), (1, 1));
        assert_eq!(image_for(2.0), (4, 2));
        assert_eq!(image_for(9.5), (image_for(8.0).0 + 10, 10));
        let (start, size) = image_for(100.0);
        assert_eq!(size, 16);
        assert!(start + size < PAGE_SIZE);
    }

    #[test]
    fn neighbours_hide_smaller_faces() {
        let large = cube([0.0, 0.0, 0.0, 16.0, 16.0, 16.0]);
        let small = cube([4.0, 4.0, 0.0, 12.0, 12.0, 16.0]);
        let face = |model: &Model, dir| model.faces.iter().find(|f| f.direction == dir).unwrap().clone();
        let mut other = face(&large, Direction::South);
        other.translate(Direction::North.vec() * 16.0);
        assert!(hides(&other, &face(&small, Direction::North)));
        assert!(!hides(&other, &face(&small, Direction::South)));
        assert!(!hides(&face(&small, Direction::North), &face(&large, Direction::North)));
    }

    #[test]
    fn splits_sides_next_to_slabs() {
        let model = cube([0.0, 0.0, 0.0, 16.0, 16.0, 16.0]);
        let mut models = [ModelRef::Cached(&model)];
        subdivide(&mut models, Cover { sides: 0b0011 << (Direction::North.id() * 4), leaves: 0 });
        // Four sides are split horizontally, while the top and the bottom stay the same.
        assert_eq!(models[0].faces.len(), 10);
        let hidden = models[0].faces.iter().filter(|f| f.is_occluded(0b0011 << (Direction::North.id() * 4)));
        assert_eq!(hidden.count(), 1);
    }
}
