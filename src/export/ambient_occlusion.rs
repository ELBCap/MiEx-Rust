//! Darkens the corners between blocks.

use super::area::{Area, Lod};
use crate::math::lerp;
use crate::model::Direction;

/// How many solid corners surround each point of a block. The points are at the start, middle and
/// end of each axis.
type Points = [f32; 27];

/// Calculated only when a face of the block turns out to be visible.
#[derive(Default)]
pub struct AmbientOcclusion {
    /// The block that the rest belongs to.
    block: Option<([i32; 3], Lod)>,
    /// For each eighth of the blocks around, how many of its three outer sides are covered. In
    /// YZX order.
    corners: Option<Box<[u8; 216]>>,
    /// By direction.
    points: [Option<Points>; 6],
}

impl AmbientOcclusion {
    /// How bright a point of a face is, from 0 to 1. The point is in sixteenths of a block.
    pub fn at(&mut self, area: &mut Area, pos: [i32; 3], lod: Lod, point: [f32; 3], direction: Direction) -> f32 {
        if self.block != Some((pos, lod)) {
            *self = Self { block: Some((pos, lod)), ..Self::default() };
        }
        let corners = self.corners.get_or_insert_with(|| Box::new(load_corners(area, pos, lod)));
        let points = self.points[direction.id()].get_or_insert_with(|| {
            std::array::from_fn(|i| brightness(corners, [i % 3, i / 9, i / 3 % 3], direction))
        });
        interpolate(points, point.map(|v| (v / 16.0).clamp(0.0, 1.0)))
    }
}

fn load_corners(area: &mut Area, [x, y, z]: [i32; 3], lod: Lod) -> [u8; 216] {
    let mut res = [0; 216];
    let layers = area.layers();
    for i in 0..27 {
        let (dx, dz, dy) = (i % 3, i / 3 % 3, i / 9);
        let at = |v: i32, d: usize, size: i32| v + (d as i32 - 1) * size;
        let mut occludes = 0;
        for layer in &layers {
            let cell = area.cell(at(x, dx, lod.size), at(y, dy, lod.height), at(z, dz, lod.size), *layer, lod);
            if cell.id > 0 {
                let baked = area.baked(cell);
                if !baked.flags.transparent_occlusion {
                    occludes |= baked.occludes;
                }
            }
        }
        for corner in 0..8 {
            let (cx, cz, cy) = (corner & 1, corner >> 1 & 1, corner >> 2);
            res[((dy * 2 + cy) * 6 + dz * 2 + cz) * 6 + dx * 2 + cx] = covered_sides(occludes, [cx, cy, cz]);
        }
    }
    res
}

/// How many of the three sides that meet in a corner are covered there.
fn covered_sides(occludes: u32, [x, y, z]: [usize; 3]) -> u8 {
    let sides = [
        (if x == 0 { Direction::West } else { Direction::East }, z + y * 2),
        (if y == 0 { Direction::Down } else { Direction::Up }, x + z * 2),
        (if z == 0 { Direction::North } else { Direction::South }, x + y * 2),
    ];
    sides.iter().map(|(dir, corner)| (occludes >> (dir.id() * 4 + corner) & 1) as u8).sum()
}

/// Looks at the corners in front of a point. Those in the middle of a side of the block have a
/// larger range, because they would never touch a neighbour otherwise.
fn brightness(corners: &[u8; 216], point: [usize; 3], direction: Direction) -> f32 {
    let axis_of = |axis: [i32; 3]| axis.iter().position(|v| *v != 0).unwrap_or(0);
    let (right, up) = (axis_of(direction.right_axis()), axis_of(direction.up_axis()));
    let range = |axis: usize| if point[axis] == 1 { 0..4 } else { 1..3 };
    let depth = axis_of(direction.offset());
    let mut at = point;
    at[depth] = point[depth] + if direction.offset()[depth] < 0 { 1 } else { 2 };
    let (mut covered, mut total) = (0.0, 0.0);
    for r in range(right) {
        for u in range(up) {
            at[right] = point[right] + r;
            at[up] = point[up] + u;
            covered += f32::from(corners[(at[1] * 6 + at[2]) * 6 + at[0]]);
            total += 3.0;
        }
    }
    1.0 - covered / total
}

fn interpolate(points: &Points, position: [f32; 3]) -> f32 {
    // The first of the two points around the position, and where it is between them.
    let [(x, tx), (y, ty), (z, tz)] = position.map(|v| if v <= 0.5 { (0, v * 2.0) } else { (1, v * 2.0 - 1.0) });
    let along_x = |y: usize, z: usize| lerp(points[(y * 3 + z) * 3 + x], points[(y * 3 + z) * 3 + x + 1], tx);
    let along_z = |y: usize| lerp(along_x(y, z), along_x(y, z + 1), tz);
    lerp(along_z(y), along_z(y + 1), ty)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walls_darken_only_the_floor_next_to_them() {
        let mut corners = [0; 216];
        // A solid block to the east and one block up.
        for (y, z, x) in (4..6).flat_map(|y| (2..4).flat_map(move |z| (4..6).map(move |x| (y, z, x)))) {
            corners[(y * 6 + z) * 6 + x] = 3;
        }
        let points: Points = std::array::from_fn(|i| brightness(&corners, [i % 3, i / 9, i / 3 % 3], Direction::Up));
        let at = |x, y, z| interpolate(&points, [x, y, z]);
        assert_eq!(at(0.0, 1.0, 0.5), 1.0);
        assert_eq!(at(1.0, 1.0, 0.5), 0.75);
        assert!(at(0.9, 1.0, 0.5) > at(1.0, 1.0, 0.5));
    }

    #[test]
    fn counts_covered_sides() {
        assert_eq!(covered_sides(0xFF_FFFF, [1, 0, 1]), 3);
        let half_slab = 0xF << (Direction::Down.id() * 4) | 0b0011 << (Direction::North.id() * 4);
        assert_eq!(covered_sides(half_slab, [0, 0, 0]), 2);
        assert_eq!(covered_sides(half_slab, [0, 1, 0]), 0);
    }
}
