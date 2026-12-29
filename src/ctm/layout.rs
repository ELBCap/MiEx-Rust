//! Which way a texture is turned on a face, and which tile fits the connections of a block.

use crate::model::{Direction, ModelFace};

/// Connections of a face to its eight neighbours, as bits.
pub const LEFT: u8 = 1;
pub const DOWN_LEFT: u8 = 1 << 1;
pub const DOWN: u8 = 1 << 2;
pub const DOWN_RIGHT: u8 = 1 << 3;
pub const RIGHT: u8 = 1 << 4;
pub const UP_RIGHT: u8 = 1 << 5;
pub const UP: u8 = 1 << 6;
pub const UP_LEFT: u8 = 1 << 7;

/// The corners, each with the sides next to it.
const CORNERS: [(u8, u8, u8); 4] =
    [(UP_LEFT, UP, LEFT), (UP_RIGHT, UP, RIGHT), (DOWN_RIGHT, DOWN, RIGHT), (DOWN_LEFT, DOWN, LEFT)];

/// The connections that each of the 47 tiles is meant for.
pub const TILES: [u8; 47] = [
    0b0000_0000, 0b0001_0000, 0b0001_0001, 0b0000_0001, 0b0001_0100, 0b0000_0101, 0b0101_0100, 0b0001_0101,
    0b0111_0101, 0b0101_1101, 0b1101_0111, 0b1111_0101, 0b0000_0100, 0b0001_1100, 0b0001_1111, 0b0000_0111,
    0b0101_0000, 0b0100_0001, 0b0101_0001, 0b0100_0101, 0b1101_0101, 0b0101_0111, 0b0101_1111, 0b0111_1101,
    0b0100_0100, 0b0111_1100, 0b1111_1111, 0b1100_0111, 0b0101_1100, 0b0001_0111, 0b0111_0100, 0b0001_1101,
    0b1111_0111, 0b1111_1101, 0b0111_0111, 0b1101_1101, 0b0100_0000, 0b0111_0000, 0b1111_0001, 0b1100_0001,
    0b0111_0001, 0b1100_0101, 0b1101_0001, 0b0100_0111, 0b1101_1111, 0b0111_1111, 0b0101_0101,
];

/// The tile for the given connections. A connected corner only matters when both sides next to it
/// are connected as well.
pub fn full_tile(mut connections: u8) -> usize {
    for (corner, a, b) in CORNERS {
        if connections & a == 0 || connections & b == 0 {
            connections &= !corner;
        }
    }
    TILES.iter().position(|t| *t == connections).unwrap_or(0)
}

/// The overlay tile for the sides from which another block spreads onto this one.
pub fn overlay_tile(connections: u8) -> Option<usize> {
    const SIDES: u8 = LEFT | DOWN | RIGHT | UP;
    Some(match connections & SIDES {
        0 => match connections {
            DOWN_RIGHT => 0,
            DOWN_LEFT => 2,
            UP_RIGHT => 14,
            UP_LEFT => 16,
            _ => return None,
        },
        DOWN => 1,
        RIGHT => 7,
        LEFT => 9,
        UP => 15,
        s if s == DOWN | RIGHT => 3,
        s if s == DOWN | LEFT => 4,
        s if s == UP | RIGHT => 10,
        s if s == UP | LEFT => 11,
        s if s == SIDES & !UP => 5,
        s if s == SIDES & !RIGHT => 6,
        s if s == SIDES & !LEFT => 12,
        s if s == SIDES & !DOWN => 13,
        // The format has no tiles for two opposite sides.
        s if s == UP | DOWN => 1,
        s if s == LEFT | RIGHT => 7,
        _ => 8,
    })
}

/// The tile of a row, from the connections towards its end and its start.
pub fn row_tile(end: bool, start: bool) -> usize {
    match (end, start) {
        (true, true) => 1,
        (true, false) => 0,
        (false, true) => 2,
        (false, false) => 3,
    }
}

/// The directions in the world that are up and left in the texture of a face.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Orientation {
    pub up: Direction,
    pub left: Direction,
}

impl Orientation {
    pub fn of(face: &ModelFace) -> Self {
        Self { up: uv_direction(face, 1), left: uv_direction(face, 0).opposite() }
    }
}

/// The direction in the world in which U (axis 0) or V (axis 1) increases.
fn uv_direction(face: &ModelFace, axis: usize) -> Direction {
    let change = |i: usize| face.uvs[i][axis] - face.uvs[0][axis];
    let end = if change(3).abs() > change(1).abs() { 3 } else { 1 };
    let edge: [f32; 3] = std::array::from_fn(|i| face.points[end][i] - face.points[0][i]);
    // The direction with the smallest angle to the edge; the first one wins ties.
    let mut best = (Direction::Down, f32::NEG_INFINITY);
    for dir in Direction::ALL {
        let dot: f32 = dir.offset().iter().zip(edge).map(|(a, b)| *a as f32 * b).sum();
        if dot > best.1 {
            best = (dir, dot);
        }
    }
    if change(end) < 0.0 { best.0.opposite() } else { best.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FaceData, ShadingMode, TexId};

    fn face(direction: Direction, uv: Option<[f32; 4]>, rotation: f32) -> ModelFace {
        let data = FaceData { texture: Some(TexId::new("#a")), uv, rotation, ..Default::default() };
        ModelFace::from_box([0.0, 0.0, 0.0, 16.0, 16.0, 16.0], direction, &data, false, ShadingMode::Standard)
    }

    #[test]
    fn finds_the_orientation_of_textures() {
        let of = |dir, uv, rotation| {
            let o = Orientation::of(&face(dir, uv, rotation));
            (o.up, o.left)
        };
        assert_eq!(of(Direction::South, None, 0.0), (Direction::Up, Direction::West));
        assert_eq!(of(Direction::North, None, 0.0), (Direction::Up, Direction::East));
        assert_eq!(of(Direction::East, None, 0.0), (Direction::Up, Direction::South));
        assert_eq!(of(Direction::Up, None, 0.0), (Direction::North, Direction::West));
        assert_eq!(of(Direction::South, Some([16.0, 0.0, 0.0, 16.0]), 0.0), (Direction::Up, Direction::East));
        assert_eq!(of(Direction::South, Some([0.0, 16.0, 16.0, 0.0]), 0.0), (Direction::Down, Direction::West));
        assert_eq!(of(Direction::South, None, 90.0), (Direction::East, Direction::Up));
        assert_eq!(of(Direction::South, None, 180.0), (Direction::Down, Direction::East));
        assert_eq!(of(Direction::South, None, 270.0), (Direction::West, Direction::Down));
    }

    #[test]
    fn picks_tiles() {
        for (i, tile) in TILES.iter().enumerate() {
            assert_eq!(full_tile(*tile), i);
        }
        assert_eq!(full_tile(UP_LEFT | DOWN_RIGHT), 0);
        assert_eq!(full_tile(RIGHT | UP_RIGHT), 1);
        assert_eq!(overlay_tile(0), None);
        assert_eq!(overlay_tile(UP | UP_LEFT), Some(15));
        assert_eq!(overlay_tile(LEFT | DOWN | RIGHT), Some(5));
        assert_eq!(overlay_tile(UP_LEFT | DOWN_RIGHT), None);
    }
}
