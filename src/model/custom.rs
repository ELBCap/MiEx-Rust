//! Models whose look depends on the data of the block, such as the block that it imitates.

use super::baked::{BakeContext, BlockFlags, ModelRef};
use super::{Direction, Model, ModelFace, TexId, TextureValue};
use crate::math::{Matrix, Vec3};
use crate::nbt::{Compound, Tag};
use crate::pack::tints::{TintLayers, TintValue};
use smallvec::SmallVec;
use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

/// How a blockstate file rotates a model.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Placement {
    /// Degrees around X, Y and Z.
    pub rotation: [f32; 3],
    pub uv_lock: bool,
}

impl Placement {
    pub fn matrix(&self) -> Matrix {
        Matrix::rotate_around(Vec3::from_array(self.rotation), Vec3::new(8.0, 8.0, 8.0))
    }
}

pub trait BuildModel: std::fmt::Debug + Send + Sync {
    /// Adds everything that is visible to `out`. `base` is the model without any data, already
    /// placed like the blockstate file says.
    fn build(&self, base: &Model, out: &mut ModelBuilder);
}

/// Attached to a [`Model`] that has to be built for each block.
#[derive(Clone, Debug)]
pub struct CustomModel {
    pub source: Arc<dyn BuildModel>,
    pub placement: Placement,
}

impl CustomModel {
    pub fn new(source: impl BuildModel + 'static) -> Self {
        Self { source: Arc::new(source), placement: Placement::default() }
    }
}

/// What the blocks inside a block add to it. Shared by all of its models.
#[derive(Debug)]
pub struct Look {
    pub tint: Option<TintLayers>,
    pub flags: BlockFlags,
    borrowed: SmallVec<[TintValue; 2]>,
}

/// Tints of other blocks go into layers that no model uses on its own.
const FIRST_BORROWED_LAYER: i32 = 32;

impl Look {
    pub fn new(tint: Option<TintLayers>, flags: BlockFlags) -> Self {
        Self { tint, flags, borrowed: SmallVec::new() }
    }

    /// The layer that has this tint.
    fn layer(&mut self, value: &TintValue) -> i32 {
        if let Some(index) = self.borrowed.iter().position(|v| v == value) {
            return FIRST_BORROWED_LAYER + index as i32;
        }
        let layer = FIRST_BORROWED_LAYER + self.borrowed.len() as i32;
        self.borrowed.push(value.clone());
        let tint = self.tint.get_or_insert_with(TintLayers::default);
        tint.add_layer(layer, value.clone());
        layer
    }

    fn include(&mut self, other: &BlockFlags) {
        self.flags.transparent_occlusion |= other.transparent_occlusion;
        self.flags.leaves_occlusion |= other.leaves_occlusion;
    }
}

/// A block that is stored in the data of another one.
#[derive(Clone, Debug, PartialEq)]
pub struct StoredBlock {
    pub name: String,
    pub properties: Compound,
}

impl StoredBlock {
    /// Reads `{Name, Properties}` or `minecraft:stone[a=b]`. Air is the same as nothing.
    pub fn from_tag(tag: &Tag) -> Option<Self> {
        let block = match tag {
            Tag::Compound(tag) => {
                let name = tag.str("Name").or_else(|| tag.str("name"))?;
                let properties = tag.compound("Properties").or_else(|| tag.compound("properties"));
                Self { name: crate::util::with_namespace(name), properties: properties.cloned().unwrap_or_default() }
            }
            Tag::String(text) => {
                let (name, properties) = text.split_once('[').unwrap_or((text, ""));
                let properties = properties.trim_end_matches(']').split(',').filter_map(|p| p.split_once('='));
                Self { name: crate::util::with_namespace(name), properties: properties.collect() }
            }
            _ => return None,
        };
        (!super::baked::is_air(&block.name)).then_some(block)
    }

    /// Looks for the first of `paths` that holds a block. The steps of a path are separated by
    /// dots.
    pub fn find(properties: &Compound, paths: &[&str]) -> Option<Self> {
        let lookup = |path: &&str| {
            let mut steps = path.split('.');
            let first = properties.get(steps.next()?)?;
            steps.try_fold(first, |tag, step| tag.as_compound()?.get(step))
        };
        paths.iter().filter_map(lookup).find_map(Self::from_tag)
    }

    /// A block as it is placed when the player uses its item.
    pub fn from_item(id: &str) -> Self {
        Self { name: crate::util::with_namespace(id), properties: Compound::new() }
    }

    pub fn with(mut self, name: &str, value: &str) -> Self {
        self.properties.set_str(name, value);
        self
    }
}

/// Collects the parts of one custom model. Coordinates are in sixteenths of a block.
pub struct ModelBuilder<'a> {
    pub ctx: &'a BakeContext<'a>,
    pub placement: Placement,
    pub model: Model,
    look: &'a mut Look,
}

impl<'a> ModelBuilder<'a> {
    /// Builds `base` for a block. Models that are not custom stay as they are.
    pub fn run(base: &Model, ctx: &'a BakeContext<'a>, look: &'a mut Look) -> Option<Model> {
        let custom = base.custom.as_ref()?;
        let mut model = Model::new(&base.name, base.double_sided);
        model.weight = base.weight;
        model.source = base.source;
        let mut builder = Self { ctx, placement: custom.placement, model, look };
        custom.source.build(base, &mut builder);
        let mut model = builder.model;
        for (face, offset) in model.coinciding_backs() {
            model.faces[face].translate(offset);
        }
        model.update_occludes();
        Some(model)
    }

    pub fn properties(&self) -> &'a Compound {
        self.ctx.properties
    }

    /// Converts a transformation in blocks around the centre of the block, before the rotation
    /// of the blockstate file.
    pub fn centred(&self, matrix: Matrix) -> Matrix {
        self.placement.matrix() * around_center(matrix)
    }

    /// Adds a model that is already placed.
    pub fn add(&mut self, model: &Model) -> Range<usize> {
        let mut model = Cow::Borrowed(model);
        if model.id != 0 {
            model.to_mut().resolve_textures();
        }
        let added = self.model.add_model(&model, None);
        // Renderers cannot tell which one of two coinciding faces was drawn last.
        let (before, after) = self.model.faces.split_at_mut(added.start);
        for face in after {
            let covers = |face: &ModelFace| before.iter().any(|other| face.is_on_top(other));
            for _ in 0..3 {
                if !covers(face) {
                    break;
                }
                face.translate(face.normal() * 0.005);
            }
        }
        added
    }

    pub fn add_at(&mut self, model: &Model, matrix: &Matrix) -> Range<usize> {
        let mut model = model.clone();
        model.transform(matrix);
        self.add(&model)
    }

    /// Adds a model of this block, rotated like the blockstate file says.
    pub fn add_placed(&mut self, model: &Model) -> Range<usize> {
        let [x, y, z] = self.placement.rotation;
        if [x, y, z] == [0.0; 3] {
            return self.add(model);
        }
        let mut model = model.clone();
        model.rotate(x, y, z, self.placement.uv_lock);
        self.add(&model)
    }

    /// The models of another block with the tint layers of this one.
    pub fn block_models(&mut self, block: &StoredBlock) -> Vec<Model> {
        let session = self.ctx.session;
        let mut properties = block.properties.clone();
        for (key, value) in session.translations.java_defaults.for_block(&block.name).into_iter().flat_map(Compound::iter) {
            if !properties.contains(key) {
                properties.insert(key, value.clone());
            }
        }
        let id = session.blocks.id(session, &block.name, &properties, self.ctx.state.data_version);
        let baked = session.baked_plain(id, self.ctx.pos);
        self.look.include(&baked.flags);
        let mut models = Vec::new();
        baked.collect_models(session, self.ctx.pos, &mut models);
        let mut adopt = |model: &ModelRef| {
            let mut model = Model::clone(model);
            model.resolve_textures();
            for face in &mut model.faces {
                let tint = baked.tint.as_ref().filter(|_| face.tint_index >= 0).and_then(|t| t.layer(face.tint_index));
                face.tint_index = tint.map_or(-1, |t| self.look.layer(t));
            }
            model
        };
        models.iter().map(&mut adopt).collect()
    }

    /// Adds another block, which keeps its own orientation.
    pub fn add_block(&mut self, block: &StoredBlock) {
        for model in self.block_models(block) {
            self.add(&model);
        }
    }

    pub fn add_block_at(&mut self, block: &StoredBlock, matrix: &Matrix) {
        for model in self.block_models(block) {
            self.add_at(&model, matrix);
        }
    }

    /// Gives faces that were added before a texture and a tint.
    pub fn paint(&mut self, faces: Range<usize>, texture: &str, tint: Option<&TintValue>) {
        self.model.add_texture(texture, texture);
        let layer = tint.map_or(-1, |t| self.look.layer(t));
        for face in &mut self.model.faces[faces] {
            (face.texture, face.tint_index) = (TexId::new(texture), layer);
        }
    }

    /// Adds faces that show the sides of another block instead of their own texture. Sides that
    /// the other block does not have keep their texture.
    pub fn add_dressed(&mut self, shape: &Model, block: &StoredBlock) {
        let theme = Theme::new(&self.block_models(block));
        for (key, value) in &theme.textures {
            self.model.set_texture(*key, *value);
        }
        let mut plain = shape.clone();
        plain.faces.clear();
        for face in &shape.faces {
            match &theme.sides[face.direction.id()][..] {
                [] => plain.faces.push(face.clone()),
                sides => sides.iter().filter_map(|s| s.dress(face, self.placement.uv_lock)).for_each(|f| {
                    self.model.push_face(f);
                }),
            }
        }
        self.add(&plain);
    }
}

/// Turns a transformation in blocks around the centre of the block into one of model coordinates.
pub fn around_center(matrix: Matrix) -> Matrix {
    let center = Vec3::new(8.0, 8.0, 8.0);
    Matrix::translate(center) * (in_blocks(matrix) * Matrix::translate(center * -1.0))
}

/// Turns a transformation in blocks into one of model coordinates.
pub fn in_blocks(mut matrix: Matrix) -> Matrix {
    for i in [3, 7, 11] {
        matrix.0[i] *= 16.0;
    }
    matrix
}

/// The outer faces of a block, sorted by side.
struct Theme {
    textures: Vec<(TexId, TextureValue)>,
    sides: [Vec<ThemeFace>; 6],
}

struct ThemeFace {
    face: ModelFace,
    /// `[min a, min b, max a, max b]` along the axes of the side.
    area: [f32; 4],
}

/// The axes that lie in a side of the block, followed by the one that points out of it.
const fn axes(direction: Direction) -> [usize; 3] {
    match direction {
        Direction::Down | Direction::Up => [0, 2, 1],
        Direction::North | Direction::South => [0, 1, 2],
        Direction::West | Direction::East => [2, 1, 0],
    }
}

const fn is_positive(direction: Direction) -> bool {
    matches!(direction, Direction::Up | Direction::South | Direction::East)
}

/// The place on a side of the block where a texture that covers the side has these UVs.
fn unlocked_position(direction: Direction, [u, v]: [f32; 2]) -> [f32; 2] {
    match direction {
        Direction::Up => [u, 16.0 - v],
        Direction::North | Direction::East => [16.0 - u, v],
        Direction::Down | Direction::South | Direction::West => [u, v],
    }
}

impl Theme {
    fn new(models: &[Model]) -> Self {
        let mut res = Self { textures: Vec::new(), sides: Default::default() };
        for model in models {
            res.textures.extend_from_slice(&model.textures);
            // Only the outside of a block has sides that belong to a direction.
            for face in model.faces.iter().filter(|f| f.occluded_by != 0) {
                let [a, b, _] = axes(face.direction);
                let edge = |axis: usize, pick: fn(f32, f32) -> f32| face.points.iter().map(|p| p[axis]).reduce(pick);
                let area = [edge(a, f32::min), edge(b, f32::min), edge(a, f32::max), edge(b, f32::max)];
                let area = area.map(Option::unwrap_or_default);
                if area[2] - area[0] > 0.001 && area[3] - area[1] > 0.001 {
                    res.sides[face.direction.id()].push(ThemeFace { face: face.clone(), area });
                }
            }
        }
        res
    }
}

impl ThemeFace {
    /// The UVs at a place on the side.
    fn uv(&self, position: [f32; 2]) -> [f32; 2] {
        let [a, b, _] = axes(self.face.direction);
        let [p0, p1, _, p3] = self.face.points.map(|p| [p[a], p[b]]);
        let along = |end: [f32; 2]| {
            let edge = [end[0] - p0[0], end[1] - p0[1]];
            let offset = [position[0] - p0[0], position[1] - p0[1]];
            (offset[0] * edge[0] + offset[1] * edge[1]) / (edge[0] * edge[0] + edge[1] * edge[1]).max(1e-6)
        };
        let (s, t) = (along(p1), along(p3));
        let [uv0, uv1, _, uv3] = self.face.uvs;
        std::array::from_fn(|i| uv0[i] + s * (uv1[i] - uv0[i]) + t * (uv3[i] - uv0[i]))
    }

    fn dress(&self, shape: &ModelFace, uv_lock: bool) -> Option<ModelFace> {
        let [a, b, out] = axes(shape.direction);
        let covers_side = self.area.iter().zip([0.01, 0.01, 15.99, 15.99]).enumerate();
        let covers_side = covers_side.into_iter().all(|(i, (v, limit))| if i < 2 { *v <= limit } else { *v >= limit });
        let mut points = shape.points;
        if !covers_side {
            for p in &mut points {
                p[a] = p[a].clamp(self.area[0], self.area[2]);
                p[b] = p[b].clamp(self.area[1], self.area[3]);
            }
            let size = |axis: usize| points.iter().map(|p| (p[axis] - points[0][axis]).abs()).fold(0.0, f32::max);
            if size(a) < 0.001 || size(b) < 0.001 {
                return None;
            }
        }
        let uvs = std::array::from_fn(|i| match uv_lock || !covers_side {
            true => self.uv([points[i][a], points[i][b]]),
            false => self.uv(unlocked_position(shape.direction, shape.uvs[i])),
        });
        // Overlays lie slightly above the texture below them.
        let border = if is_positive(shape.direction) { 16.0 } else { 0.0 };
        let raised = self.face.points[0][out] - border;
        points.iter_mut().for_each(|p| p[out] += raised);
        let theme = &self.face;
        let mut face = ModelFace::from_points(
            points,
            uvs,
            theme.texture,
            theme.tint_index,
            shape.direction,
            shape.double_sided,
            theme.shading,
        );
        face.color = theme.color;
        Some(face)
    }
}

/// Imitates blocks by showing their textures on the faces of the model.
#[derive(Debug)]
pub struct FrameModel {
    pub slots: Vec<FrameSlot>,
}

#[derive(Debug)]
pub struct FrameSlot {
    /// The texture of the empty frame. Faces with another one never change.
    pub texture: &'static str,
    /// Where the block is stored. See [`StoredBlock::find`].
    pub paths: &'static [&'static str],
}

impl BuildModel for FrameModel {
    fn build(&self, base: &Model, out: &mut ModelBuilder) {
        let mut rest = base.clone();
        for slot in &self.slots {
            let Some(block) = StoredBlock::find(out.properties(), slot.paths) else { continue };
            let mut shape = rest.clone();
            shape.faces.retain(|f| base.texture(f.texture) == slot.texture);
            rest.faces.retain(|f| base.texture(f.texture) != slot.texture);
            out.add_dressed(&shape, &block);
        }
        out.add(&rest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FaceData, ShadingMode};

    fn face(b: [f32; 6], direction: Direction, uv: Option<[f32; 4]>) -> ModelFace {
        let data = FaceData { texture: Some(TexId::new("a:b")), uv, ..Default::default() };
        ModelFace::from_box(b, direction, &data, false, ShadingMode::Standard)
    }

    const FULL: [f32; 6] = [0.0, 0.0, 0.0, 16.0, 16.0, 16.0];

    fn theme(faces: Vec<ModelFace>) -> Theme {
        let mut model = Model::new("theme", false);
        model.faces = faces;
        Theme::new(&[model])
    }

    #[test]
    fn frames_show_the_part_of_the_texture_at_their_position() {
        for direction in Direction::ALL {
            let theme = theme(vec![face(FULL, direction, Some([0.0, 0.0, 16.0, 16.0]))]);
            let shape = face([2.0, 4.0, 6.0, 10.0, 12.0, 14.0], direction, Some([0.0, 0.0, 1.0, 1.0]));
            let dressed = theme.sides[direction.id()][0].dress(&shape, true).unwrap();
            assert_eq!(dressed.points, shape.points);
            let [x, y, z] = shape.points[0];
            let expected = match direction {
                Direction::Up => [x, 16.0 - z],
                Direction::Down => [x, z],
                Direction::North => [16.0 - x, y],
                Direction::South => [x, y],
                Direction::West => [z, y],
                Direction::East => [16.0 - z, y],
            };
            assert_eq!(dressed.uvs[0], expected, "{direction:?}");
            let unlocked = theme.sides[direction.id()][0].dress(&shape, false).unwrap();
            assert_eq!(unlocked.uvs, shape.uvs, "{direction:?}");
        }
    }

    #[test]
    fn partial_themes_are_cut_to_the_frame() {
        let half = [0.0, 0.0, 0.0, 16.0, 8.0, 16.0];
        let theme = theme(vec![face(half, Direction::North, None)]);
        let side = &theme.sides[Direction::North.id()][0];
        let dressed = side.dress(&face([4.0, 4.0, 2.0, 12.0, 16.0, 16.0], Direction::North, None), false).unwrap();
        assert_eq!(dressed.points, [[12.0, 4.0, 2.0], [4.0, 4.0, 2.0], [4.0, 8.0, 2.0], [12.0, 8.0, 2.0]]);
        assert!(side.dress(&face([0.0, 9.0, 0.0, 16.0, 16.0, 16.0], Direction::North, None), false).is_none());
        // Faces inside the block belong to no side.
        assert!(self::theme(vec![face([4.0; 6], Direction::Up, None)]).sides.iter().all(Vec::is_empty));
    }

    #[test]
    fn reads_stored_blocks() {
        let mut block = Compound::new();
        block.set_str("Name", "stone_slab");
        let mut properties = Compound::new();
        properties.set_str("type", "top");
        block.insert("Properties", Tag::Compound(properties));
        let text = StoredBlock::from_tag(&Tag::String("minecraft:stone_slab[type=top]".into()));
        assert_eq!(StoredBlock::from_tag(&Tag::Compound(block.clone())), text);
        assert_eq!(text.unwrap().properties.str("type"), Some("top"));
        assert_eq!(StoredBlock::from_tag(&Tag::String("minecraft:air".into())), None);
        let mut camo = Compound::new();
        camo.insert("state", Tag::Compound(block));
        let mut data = Compound::new();
        data.insert("camo", Tag::Compound(camo));
        assert_eq!(StoredBlock::find(&data, &["x.y", "camo.state"]).unwrap().name, "minecraft:stone_slab");
        assert_eq!(StoredBlock::find(&data, &["camo.state.deep", "camo"]), None);
    }

    #[test]
    fn borrowed_tints_share_layers() {
        let mut look = Look::new(None, BlockFlags::default());
        let (grass, water) = (TintValue::biome("minecraft:grass"), TintValue::biome("minecraft:water"));
        let layers = [look.layer(&grass), look.layer(&water), look.layer(&grass)];
        assert_eq!(layers[0], layers[2]);
        let tint = look.tint.unwrap();
        assert_eq!(tint.layer(layers[1]), Some(&water));
        assert_eq!(tint.layer(0), None);
    }
}
