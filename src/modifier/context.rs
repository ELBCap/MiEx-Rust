//! What the nodes of a modifier can read and change.

use crate::export::blended_biome::BlendedBiome;
use crate::math::Vec3;
use crate::model::Direction;
use crate::nbt::Compound;
use crate::pack::biome::Biome;
use smallvec::SmallVec;

/// A named colour for all vertices of a face.
#[derive(Clone, Debug, PartialEq)]
pub struct VertexColor {
    /// The interned name of the colour set.
    pub name: u32,
    /// How many components of `color` are used, from 1 to 4.
    pub components: u8,
    pub color: [f32; 4],
}

/// Block modifiers use the fields about the block. Face modifiers also use the fields about the
/// face, and animation modifiers those about the vertex as well.
pub struct ModifierContext<'a> {
    /// Colours of the biomes around the block. Can be changed.
    pub biome: Option<&'a mut BlendedBiome>,
    /// The biome that the block is in.
    pub biome_instance: Option<&'a Biome>,
    pub block_name: &'a str,
    pub block_properties: &'a Compound,
    pub block_pos: [i32; 3],
    /// Empty before the modifiers of the block run. What those add applies to all of its faces.
    pub vertex_colors: SmallVec<[VertexColor; 2]>,
    pub face_center: Vec3,
    /// Can be changed.
    pub face_normal: Vec3,
    /// The colour of the face in the model, or white.
    pub face_tint: Vec3,
    /// Can be changed.
    pub face_tint_index: i32,
    pub face_direction: Direction,
    /// Can be changed.
    pub vertex_position: [f32; 3],
    /// Can be changed.
    pub vertex_uv: [f32; 2],
    /// Can be changed.
    pub vertex_tint: [f32; 3],
    /// Seconds since the start of the animation.
    pub time: f32,
}

impl<'a> ModifierContext<'a> {
    pub fn new(block_name: &'a str, block_properties: &'a Compound, block_pos: [i32; 3]) -> Self {
        Self {
            biome: None,
            biome_instance: None,
            block_name,
            block_properties,
            block_pos,
            vertex_colors: SmallVec::new(),
            face_center: Vec3::ZERO,
            face_normal: Vec3::new(0.0, 1.0, 0.0),
            face_tint: Vec3::ONE,
            face_tint_index: -1,
            face_direction: Direction::Up,
            vertex_position: [0.0; 3],
            vertex_uv: [0.0; 2],
            vertex_tint: [1.0; 3],
            time: 0.0,
        }
    }
}
