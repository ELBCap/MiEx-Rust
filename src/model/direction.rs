use crate::math::{Matrix, Vec3};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Direction {
    Down,
    Up,
    North,
    South,
    West,
    East,
}

impl Direction {
    pub const ALL: [Direction; 6] =
        [Direction::Down, Direction::Up, Direction::North, Direction::South, Direction::West, Direction::East];

    /// Position in [`Direction::ALL`]; also selects the four occlusion bits of a side.
    pub const fn id(self) -> usize {
        self as usize
    }

    pub fn from_id(id: usize) -> Direction {
        Self::ALL[id % 6]
    }

    pub const fn offset(self) -> [i32; 3] {
        match self {
            Self::Down => [0, -1, 0],
            Self::Up => [0, 1, 0],
            Self::North => [0, 0, -1],
            Self::South => [0, 0, 1],
            Self::West => [-1, 0, 0],
            Self::East => [1, 0, 0],
        }
    }

    pub fn vec(self) -> Vec3 {
        let [x, y, z] = self.offset();
        Vec3::new(x as f32, y as f32, z as f32)
    }

    /// Unit step along the horizontal axis of this side.
    pub const fn right_axis(self) -> [i32; 3] {
        match self {
            Self::West | Self::East => [0, 0, 1],
            _ => [1, 0, 0],
        }
    }

    /// Unit step along the vertical axis of this side.
    pub const fn up_axis(self) -> [i32; 3] {
        match self {
            Self::Down | Self::Up => [0, 0, 1],
            _ => [0, 1, 0],
        }
    }

    /// Degrees around X and Y that turn a south-facing model towards this side.
    pub const fn rotation(self) -> (f32, f32) {
        match self {
            Self::Down => (-90.0, 0.0),
            Self::Up => (90.0, 180.0),
            Self::North => (0.0, 180.0),
            Self::South => (0.0, 0.0),
            Self::West => (0.0, 90.0),
            Self::East => (0.0, 270.0),
        }
    }

    pub const fn opposite(self) -> Direction {
        match self {
            Self::Down => Self::Up,
            Self::Up => Self::Down,
            Self::North => Self::South,
            Self::South => Self::North,
            Self::West => Self::East,
            Self::East => Self::West,
        }
    }

    pub const fn right(self) -> Direction {
        match self {
            Self::Down | Self::Up | Self::North => Self::East,
            Self::South => Self::West,
            Self::West => Self::North,
            Self::East => Self::South,
        }
    }

    pub const fn left(self) -> Direction {
        self.right().opposite()
    }

    pub const fn is_vertical(self) -> bool {
        matches!(self, Self::Down | Self::Up)
    }

    /// The direction that is closest to this one after applying `matrix`.
    pub fn transform(self, matrix: &Matrix) -> Direction {
        let v = matrix.transform_direction(self.vec());
        let mut best = (Self::Down, f32::NEG_INFINITY);
        for dir in Self::ALL {
            let dot = dir.vec().dot(v);
            if dot > best.1 {
                best = (dir, dot);
            }
        }
        best.0
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Down => "down",
            Self::Up => "up",
            Self::North => "north",
            Self::South => "south",
            Self::West => "west",
            Self::East => "east",
        }
    }

    /// Accepts the names used by Java and Bedrock packs, including `top` and `bottom`.
    pub fn from_name(name: &str) -> Option<Direction> {
        Some(match name.to_ascii_lowercase().as_str() {
            "down" | "bottom" => Self::Down,
            "up" | "top" => Self::Up,
            "north" => Self::North,
            "south" => Self::South,
            "west" => Self::West,
            "east" => Self::East,
            _ => return None,
        })
    }
}
