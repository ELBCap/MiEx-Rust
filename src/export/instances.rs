//! Blocks that are exported once and then referenced from every place where they are.

use super::area::Cell;
use super::blended_biome::BlendedBiome;
use super::lighting::LightCache;
use super::mesh::{ColorSet, ColorSetBuilder, FaceColors, Units};
use crate::model::baked::{AnimationFrame, BakedBlockState, BlockPos, RandomOffsetMethod};
use crate::model::AnimationHandler;
use crate::modifier::value_noise;
use crate::session::Session;
use crate::util::binary::BinaryWrite;
use crate::util::intern::resolve;
use crate::util::noise;
use std::io::{self, Write};

/// Identifies the geometry. The position is zero if it makes no difference.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InstanceId {
    pub block: i32,
    pub pos: BlockPos,
}

impl InstanceId {
    pub fn new(cell: Cell, depends_on_position: bool) -> Self {
        Self { block: cell.id, pos: if depends_on_position { cell.pos } else { BlockPos::default() } }
    }

    pub fn write(&self, out: &mut impl Write) -> io::Result<()> {
        let BlockPos { x, y, z, layer } = self.pos;
        out.put_i32s(&[self.block, x, y, z, layer as i32])
    }
}

/// Lighting for each instance.
#[derive(Default)]
struct InstanceColors {
    sets: Vec<ColorSetBuilder>,
    count: usize,
}

impl InstanceColors {
    fn add(&mut self, lighting: Option<&LightCache>, pos: [i32; 3]) {
        for FaceColors { name, components, values } in lighting.map(|l| l.block_colors(pos)).unwrap_or_default() {
            let index = self.sets.iter().position(|s| s.set.name == name).unwrap_or_else(|| {
                self.sets.push(ColorSetBuilder::new(name, components, self.count));
                self.sets.len() - 1
            });
            self.sets[index].add(values[0]);
        }
        self.count += 1;
    }

    /// Both have the same sets, because every instance has a colour in each of them.
    fn append(&mut self, other: Self) {
        for new in other.sets {
            let set: ColorSet = new.set;
            let index = self.sets.iter().position(|s| s.set.name == set.name).unwrap_or_else(|| {
                self.sets.push(ColorSetBuilder::new(set.name, set.components, self.count));
                self.sets.len() - 1
            });
            set.indices.iter().for_each(|i| self.sets[index].add(set.values[*i as usize]));
        }
        self.count += other.count;
    }

    fn write(&self, out: &mut impl Write) -> io::Result<()> {
        out.put_len(self.sets.len())?;
        self.sets.iter().try_for_each(|s| s.set.write(out))
    }
}

/// The places of a block that never changes. Positions are in sixteenths of a block.
#[derive(Default)]
pub struct IndividualBlock {
    positions: Vec<[f32; 3]>,
    colors: InstanceColors,
}

impl IndividualBlock {
    pub fn add(&mut self, [x, y, z]: [f32; 3], pos: [i32; 3], lighting: Option<&LightCache>) {
        // Prototypes have their origin in the centre of the block.
        self.positions.push([x, y + 8.0, z]);
        self.colors.add(lighting, pos);
    }

    pub fn append(&mut self, other: Self) {
        self.positions.extend(other.positions);
        self.colors.append(other.colors);
    }

    pub fn write(&self, id: &InstanceId, out: &mut impl Write) -> io::Result<()> {
        id.write(out)?;
        put_positions(out, &self.positions)?;
        self.colors.write(out)
    }
}

/// The places of an animated block, and when the animation starts at each of them.
pub struct AnimatedBlock {
    name: String,
    duration: f32,
    emission: i8,
    /// The colours for all places. Blocks with a tint are not shared unless they ignore biomes.
    biome: BlendedBiome,
    positions: Vec<[f32; 3]>,
    blocks: Vec<[i32; 3]>,
    /// Seconds.
    time_offsets: Vec<f32>,
    colors: InstanceColors,
}

impl AnimatedBlock {
    pub fn new(
        session: &Session,
        id: InstanceId,
        state: &BakedBlockState,
        handler: &AnimationHandler,
        biome: BlendedBiome,
    ) -> Self {
        let first_frame = session.bake_frame(id.block, id.pos, AnimationFrame { handler, time: 0.0 });
        Self {
            name: state.name.to_string(),
            duration: handler.duration,
            emission: first_frame.light.emission.max(0),
            biome,
            positions: Vec::new(),
            blocks: Vec::new(),
            time_offsets: Vec::new(),
            colors: InstanceColors::default(),
        }
    }

    pub fn add(&mut self, position: [f32; 3], pos: [i32; 3], time_offset: f32, lighting: Option<&LightCache>) {
        self.positions.push(position);
        self.blocks.push(pos);
        self.time_offsets.push(time_offset);
        self.colors.add(lighting, pos);
    }

    pub fn append(&mut self, other: Self) {
        self.positions.extend(other.positions);
        self.blocks.extend(other.blocks);
        self.time_offsets.extend(other.time_offsets);
        self.colors.append(other.colors);
    }

    pub fn write(&self, id: &InstanceId, out: &mut impl Write, units: Units) -> io::Result<()> {
        out.put_str(&self.name)?;
        // Without the layer, unlike for individual blocks.
        out.put_i32s(&[id.block, id.pos.x, id.pos.y, id.pos.z])?;
        out.put_f32(self.duration)?;
        out.put_u8(self.emission as u8)?;
        let positions: Vec<_> = self.positions.iter().map(|p| units.apply(*p)).collect();
        put_positions(out, &positions)?;
        out.put_len(self.blocks.len() * 3)?;
        self.blocks.iter().try_for_each(|pos| out.put_i32s(pos))?;
        out.put_len(self.time_offsets.len())?;
        out.put_f32s(&self.time_offsets)?;
        write_biome(&self.biome, out)?;
        self.colors.write(out)
    }
}

/// The file has the number of floats instead of the number of positions.
fn put_positions(out: &mut impl Write, positions: &[[f32; 3]]) -> io::Result<()> {
    out.put_len(positions.len() * 3)?;
    positions.iter().try_for_each(|p| out.put_f32s(p))
}

fn write_biome(biome: &BlendedBiome, out: &mut impl Write) -> io::Result<()> {
    out.put_bool(biome.is_empty())?;
    out.put_len(biome.iter().count())?;
    for (name, color) in biome.iter() {
        out.put_str(resolve(name))?;
        // Files have the height as the second and not as the third bit of the corner.
        for corner in [0, 2, 4, 6, 1, 3, 5, 7] {
            let c = color.colors[corner];
            out.put_f32s(&[c.r, c.g, c.b, c.a, color.weights[corner]])?;
        }
    }
    Ok(())
}

/// When the animation of a block starts, so that not all blocks move in the same way.
pub fn time_offset(state: &BakedBlockState, handler: &AnimationHandler, pos: [i32; 3], frame_rate: f32) -> f32 {
    let uses_xz = state.flags.random_animation_xz_offset || handler.random_offset_xz;
    let uses_y = state.flags.random_animation_y_offset || handler.random_offset_y;
    let used = [uses_xz, uses_y, uses_xz];
    if used == [false; 3] {
        return 0.0;
    }
    let random = match handler.random_offset_method {
        RandomOffsetMethod::Random => {
            // The position is moved because the same noise already decides about the model.
            const MOVED: [i32; 3] = [7, 9, 11];
            let [x, y, z] = std::array::from_fn(|i| if used[i] { pos[i].wrapping_add(MOVED[i]) } else { 0 });
            noise::get(x, y, z)
        }
        RandomOffsetMethod::Noise => {
            let scale = Some(handler.random_offset_noise_scale).filter(|scale| *scale > 0.0001).unwrap_or(1.0);
            value_noise(std::array::from_fn(|i| if used[i] { pos[i] as f32 / scale } else { 0.0 }))
        }
    };
    let frame_rate = if frame_rate > 0.0 { frame_rate } else { 24.0 };
    (random * handler.duration * frame_rate).floor() / frame_rate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animations_start_at_frames() {
        let mut state = BakedBlockState::empty("a".into());
        let handler = AnimationHandler { duration: 3.0, ..AnimationHandler::default() };
        assert_eq!(time_offset(&state, &handler, [5, 6, 7], 24.0), 0.0);
        state.flags.random_animation_y_offset = true;
        let offset = time_offset(&state, &handler, [5, 6, 7], 24.0);
        assert_eq!(offset * 24.0, (offset * 24.0).round());
        assert_eq!(offset, time_offset(&state, &handler, [50, 6, 70], 24.0));
    }

    #[test]
    fn file_has_the_number_of_floats() {
        let mut block = IndividualBlock::default();
        block.add([1.0, 2.0, 3.0], [0; 3], None);
        let mut other = IndividualBlock::default();
        other.add([4.0, 5.0, 6.0], [1; 3], None);
        block.append(other);
        let mut bytes = Vec::new();
        let id = InstanceId { block: 9, pos: BlockPos::default() };
        block.write(&id, &mut bytes).unwrap();
        assert_eq!(bytes.len(), 5 * 4 + 4 + 6 * 4 + 4);
        assert_eq!(bytes[20..24], 6i32.to_le_bytes());
        assert_eq!(bytes[28..32], 10f32.to_le_bytes());
    }
}
