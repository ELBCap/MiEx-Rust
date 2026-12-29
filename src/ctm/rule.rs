use super::connect::{Connect, Neighbours};
use super::layout::{self, Orientation};
use crate::color::Color;
use crate::model::baked::BlockPos;
use crate::model::{Direction, ModelFace};
use crate::pack::biome::Biome;
use crate::session::Session;
use crate::util::{intern, noise};
use crate::world::block::Block;
use rustc_hash::FxHashSet;
use std::ops::RangeInclusive;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CtmTexture {
    /// The rule does not change this face.
    Keep,
    Replace(&'static str),
    /// The overlay has nothing to draw here.
    DeleteFace,
}

/// A block, optionally only with specific properties.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockMatch {
    pub name: String,
    /// Each of these has to have one of the values.
    pub properties: Vec<(String, Vec<String>)>,
    pub without: Vec<String>,
}

impl BlockMatch {
    pub fn new(name: &str) -> Self {
        Self { name: name.to_owned(), ..Self::default() }
    }

    pub fn matches(&self, block: &Block) -> bool {
        *self.name == *block.name && self.matches_properties(block)
    }

    pub fn matches_properties(&self, block: &Block) -> bool {
        let has = |(name, values): &(String, Vec<String>)| {
            block.properties.get(name).is_some_and(|tag| values.iter().any(|v| tag.matches_text(v)))
        };
        self.properties.iter().all(has) && !self.without.iter().any(|name| block.properties.contains(name))
    }
}

/// How a block spreads over the tops of the blocks around it.
#[derive(Clone)]
pub struct Transition {
    pub name: String,
    /// The block that spreads.
    pub source: BlockMatch,
    pub texture: String,
    pub tint_index: Option<i32>,
    pub tint_block: Option<String>,
    pub tint: Option<Color>,
    /// Decides whether the second block may spread onto the first one.
    pub allowed: Arc<dyn Fn(&Session, &Block, &Block) -> bool + Send + Sync>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Symmetry {
    None,
    Opposite,
    All,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Method {
    Full { inner_seams: bool },
    Horizontal,
    Vertical,
    HorizontalVertical,
    VerticalHorizontal,
    Top,
    Random { weights: Vec<f32>, symmetry: Symmetry, linked: bool },
    Repeat { width: i32, height: i32 },
    Fixed,
    /// Tiles for the edges of a neighbour that spreads onto this block.
    Overlay,
    /// The edge of only one neighbour: the one above in the texture after rotating it.
    Transition,
}

pub struct ConnectedTexture {
    pub tint_index: Option<i32>,
    /// Use the tint of this block instead.
    pub tint_block: Option<String>,
    pub tint: Option<Color>,
    pub uv_rotation: f32,
    pub(super) name: String,
    pub(super) overlay: bool,
    pub(super) priority: i32,
    /// Position of the pack among the active ones; higher packs win.
    pub(super) pack: usize,
    pub(super) method: Method,
    /// `None` stands for the original texture.
    pub(super) tiles: Vec<Option<&'static str>>,
    /// By [`Direction::id`].
    pub(super) faces: [bool; 6],
    pub(super) connect: Connect,
    /// The textures that are replaced, or `None` for all textures of the block.
    pub(super) textures: Option<FxHashSet<String>>,
    pub(super) biomes: Option<BiomeFilter>,
    pub(super) heights: Option<Vec<RangeInclusive<i32>>>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct BiomeFilter {
    pub names: Vec<String>,
    pub invert: bool,
}

impl ConnectedTexture {
    pub(super) fn transition(source: &Transition, rotation: f32) -> Self {
        Self {
            tint_index: source.tint_index,
            tint_block: source.tint_block.clone(),
            tint: source.tint,
            uv_rotation: rotation,
            name: source.name.clone(),
            overlay: true,
            priority: 0,
            pack: 0,
            method: Method::Transition,
            tiles: vec![Some(intern::intern_str(&source.texture))],
            faces: Direction::ALL.map(|d| d == Direction::Up),
            connect: Connect::Transition { source: source.source.clone(), allowed: source.allowed.clone() },
            textures: None,
            biomes: None,
            heights: None,
        }
    }

    pub(super) fn applies_to(&self, pos: BlockPos, biome: &Biome, texture: &str) -> bool {
        self.textures.as_ref().is_none_or(|t| t.contains(texture))
            && self.biomes.as_ref().is_none_or(|b| b.names.contains(&biome.name) != b.invert)
            && self.heights.as_ref().is_none_or(|h| h.iter().any(|h| h.contains(&pos.y)))
    }

    /// The texture of a face at a position. `Keep` when the direction of the face is not one
    /// that the rule applies to.
    pub fn texture(&self, session: &Session, pos: BlockPos, face: &ModelFace) -> CtmTexture {
        if !self.faces[face.direction.id()] {
            return CtmTexture::Keep;
        }
        match self.tile(session, pos, face).and_then(|i| self.tiles.get(i).copied().flatten()) {
            Some(texture) => CtmTexture::Replace(texture),
            None if self.overlay => CtmTexture::DeleteFace,
            None => CtmTexture::Keep,
        }
    }

    fn tile(&self, session: &Session, pos: BlockPos, face: &ModelFace) -> Option<usize> {
        let Orientation { up, left } = Orientation::of(face);
        let (down, right) = (up.opposite(), left.opposite());
        let at = Neighbours::new(session, &self.connect, pos, face.direction);
        match &self.method {
            Method::Full { inner_seams } => Some(layout::full_tile(connections(&at, up, left, *inner_seams))),
            Method::Horizontal => Some(at.row_tile(right, left)),
            Method::Vertical => Some(at.row_tile(up, down)),
            Method::HorizontalVertical => Some(two_way_tile(&at, (right, left), (up, down))),
            Method::VerticalHorizontal => Some(two_way_tile(&at, (up, down), (right, left))),
            Method::Top => (!face.direction.is_vertical() && at.connects(up.offset())).then_some(0),
            Method::Random { weights, symmetry, linked } => {
                random_tile(random_value(session, pos, face.direction, *symmetry, *linked), weights)
            }
            Method::Repeat { width, height } => {
                // Tiles are listed from left to right and from top to bottom.
                let u = along(pos, right).rem_euclid(*width);
                let v = along(pos, down).rem_euclid(*height);
                Some((v * width + u) as usize)
            }
            Method::Fixed => Some(0),
            Method::Overlay => layout::overlay_tile(connections(&at, up, left, false)),
            Method::Transition => {
                let side = match (self.uv_rotation / 90.0).round() as i32 {
                    1 => right,
                    2 => down,
                    3 => left,
                    _ => up,
                };
                transition_is_visible(session, pos, side).then(|| at.connects(side.offset())).filter(|c| *c).map(|_| 0)
            }
        }
    }
}

fn connections(at: &Neighbours, up: Direction, left: Direction, inner_seams: bool) -> u8 {
    let (up, left, front) = (up.offset(), left.offset(), at.direction.offset());
    let sides = [
        (layout::LEFT, 0, 1),
        (layout::DOWN_LEFT, -1, 1),
        (layout::DOWN, -1, 0),
        (layout::DOWN_RIGHT, -1, -1),
        (layout::RIGHT, 0, -1),
        (layout::UP_RIGHT, 1, -1),
        (layout::UP, 1, 0),
        (layout::UP_LEFT, 1, 1),
    ];
    let mut res = 0;
    for (bit, vertical, horizontal) in sides {
        let offset: [i32; 3] = std::array::from_fn(|i| up[i] * vertical + left[i] * horizontal);
        // In an inner corner, the texture continues on the block in front of the neighbour.
        if at.connects(offset) || !inner_seams && at.connects(std::array::from_fn(|i| offset[i] + front[i])) {
            res |= bit;
        }
    }
    res
}

/// Connects along the first axis, and along the second one where the first has no connections.
fn two_way_tile(at: &Neighbours, first: (Direction, Direction), second: (Direction, Direction)) -> usize {
    const ALONE: usize = 3;
    let tile = at.row_tile(first.0, first.1);
    if tile != ALONE {
        return tile;
    }
    let connects = |dir: Direction| at.connects(dir.offset()) && at.moved(dir).row_tile(first.0, first.1) == ALONE;
    match layout::row_tile(connects(second.0), connects(second.1)) {
        ALONE => ALONE,
        tile => tile + 4,
    }
}

/// The coordinate that increases by one for each block in the direction.
fn along(pos: BlockPos, dir: Direction) -> i32 {
    let coordinate = match dir {
        Direction::West | Direction::East => pos.x,
        Direction::Down | Direction::Up => pos.y,
        Direction::North | Direction::South => pos.z,
    };
    if matches!(dir, Direction::East | Direction::Up | Direction::South) { coordinate } else { -coordinate - 1 }
}

fn random_value(session: &Session, pos: BlockPos, side: Direction, symmetry: Symmetry, linked: bool) -> f32 {
    let [dx, dy, dz] = match symmetry {
        Symmetry::None => side.offset(),
        Symmetry::Opposite => side.offset().map(i32::abs).map(|v| if side_is_z(side) { -v } else { v }),
        Symmetry::All => [0; 3],
    }
    .map(|v| v * 26);
    // Both halves of a tall block use the value of the lower one.
    let y = if linked && is_upper_half(session, pos) { pos.y - 1 } else { pos.y };
    noise::get(pos.x + dx, y + dy, pos.z + dz)
}

fn side_is_z(side: Direction) -> bool {
    matches!(side, Direction::North | Direction::South)
}

fn is_upper_half(session: &Session, pos: BlockPos) -> bool {
    let this = session.world_block(pos.x, pos.y, pos.z, 0);
    let below = session.world_block(pos.x, pos.y - 1, pos.z, 0);
    if this == below {
        return true;
    }
    let (this, below) = (&session.blocks.get(this).name, &session.blocks.get(below).name);
    this == below || this.contains("upper") && this.replace("upper", "lower") == **below
}

fn random_tile(value: f32, weights: &[f32]) -> Option<usize> {
    let mut rest = value * weights.iter().sum::<f32>();
    for (i, weight) in weights.iter().enumerate() {
        rest -= weight;
        if rest <= 0.0 {
            return Some(i);
        }
    }
    weights.len().checked_sub(1)
}

/// The top of a neighbour can only be seen when nothing is above it.
fn transition_is_visible(session: &Session, pos: BlockPos, side: Direction) -> bool {
    let [dx, _, dz] = side.offset();
    let above = BlockPos::new(pos.x + dx, pos.y + side.offset()[1] + 1, pos.z + dz, 0);
    let baked = session.baked(session.world_block(above.x, above.y, above.z, 0), above);
    baked.air || baked.flags.transparent_occlusion
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_random_tiles_by_weight() {
        assert_eq!(random_tile(0.0, &[1.0, 3.0]), Some(0));
        assert_eq!(random_tile(0.25, &[1.0, 3.0]), Some(0));
        assert_eq!(random_tile(0.26, &[1.0, 3.0]), Some(1));
        assert_eq!(random_tile(1.0, &[1.0, 3.0]), Some(1));
        assert_eq!(random_tile(0.5, &[]), None);
    }

    #[test]
    fn repeats_from_the_top_left() {
        let pos = BlockPos::new(5, 7, -1, 0);
        assert_eq!(along(pos, Direction::East), 5);
        assert_eq!(along(pos, Direction::West), -6);
        assert_eq!(along(pos, Direction::Down), -8);
        assert_eq!(along(pos, Direction::South), -1);
    }
}
