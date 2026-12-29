//! Block, item and entity geometry.

pub mod baked;
pub mod builtins;
pub mod custom;
mod direction;
mod face;
pub mod registry;

pub use baked::{AnimationHandler, BakedBlockState, BlockState, BlockStateHandler, DefaultTexture};
pub use custom::CustomModel;
pub use direction::Direction;
pub use face::{FaceData, ModelFace, ShadingMode};

use crate::color::Color;
use crate::math::{Matrix, Vec3};
use crate::util::intern;
use crate::util::json::{json, Object, Value};
use rustc_hash::FxHashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

/// An interned texture name. Variables keep their leading `#`, and variables of a model that was
/// merged into another carry the id of the original model in the upper half.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TexId(u64);

impl TexId {
    pub const NONE: TexId = TexId(0);

    pub fn new(name: &str) -> Self {
        Self(intern::intern(name) as u64)
    }

    pub fn name(self) -> &'static str {
        intern::resolve(self.0 as u32)
    }

    fn with_prefix(self, prefix: u32) -> Self {
        if self == Self::NONE { self } else { Self(self.0 | (prefix as u64) << 32) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureValue {
    /// A real texture, such as `minecraft:block/stone`.
    Texture(&'static str),
    /// Another variable of the same model.
    Variable(TexId),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModelSource {
    #[default]
    Undefined,
    JavaModel,
    JavaObj,
    BedrockFullBlock,
    BedrockCross,
    BedrockModel,
    HytaleModel,
    Builtin,
}

#[derive(Clone, Debug)]
pub struct ModelBone {
    /// Always lowercase.
    pub name: String,
    pub translation: Vec3,
    pub pivot: Vec3,
    pub rotation: Vec3,
    pub scaling: Vec3,
    pub visible: bool,
    pub faces: Vec<u32>,
    /// Index into [`Model::bones`].
    pub parent: Option<usize>,
}

impl ModelBone {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_lowercase(),
            translation: Vec3::ZERO,
            pivot: Vec3::ZERO,
            rotation: Vec3::ZERO,
            scaling: Vec3::ONE,
            visible: true,
            faces: Vec::new(),
            parent: None,
        }
    }

    pub fn is_identity(&self) -> bool {
        self.translation == Vec3::ZERO && self.rotation == Vec3::ZERO && self.scaling == Vec3::ONE && self.visible
    }

    pub fn local_matrix(&self) -> Matrix {
        Matrix::translate(self.translation)
            * (Matrix::rotate_around(self.rotation, self.pivot) * Matrix::scale(self.scaling))
    }
}

#[derive(Clone, Debug)]
pub struct ModelLocator {
    /// Always lowercase.
    pub name: String,
    pub offset: Vec3,
    pub rotation: Vec3,
    pub ignore_inherited_scale: bool,
    pub bone: Option<usize>,
}

impl ModelLocator {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_lowercase(),
            offset: Vec3::ZERO,
            rotation: Vec3::ZERO,
            ignore_inherited_scale: false,
            bone: None,
        }
    }

    pub fn local_matrix(&self) -> Matrix {
        Matrix::translate(self.offset) * Matrix::rotate(self.rotation)
    }
}

/// Which attributes change over time in an animated model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Animates {
    pub topology: bool,
    pub points: bool,
    pub uvs: bool,
    pub vertex_colors: bool,
}

/// Where and how an item is displayed.
pub mod display {
    pub const NONE: &str = "none";
    pub const THIRDPERSON_LEFTHAND: &str = "thirdperson_lefthand";
    pub const THIRDPERSON_RIGHTHAND: &str = "thirdperson_righthand";
    pub const FIRSTPERSON_LEFTHAND: &str = "firstperson_lefthand";
    pub const FIRSTPERSON_RIGHTHAND: &str = "firstperson_righthand";
    pub const HEAD: &str = "head";
    pub const GUI: &str = "gui";
    pub const GROUND: &str = "ground";
    pub const FIXED: &str = "fixed";
}

const BLOCK_CENTER: [f32; 3] = [8.0; 3];

#[derive(Clone, Debug)]
pub struct Model {
    pub name: Arc<str>,
    pub id: u32,
    /// The built-in model this one inherits from, when the parent has to see the final textures
    /// before it can build its geometry (`item/generated`).
    pub deferred_parent: Option<Arc<str>>,
    pub textures: Vec<(TexId, TextureValue)>,
    pub faces: Vec<ModelFace>,
    pub bones: Vec<ModelBone>,
    pub locators: Vec<ModelLocator>,
    pub weight: f32,
    pub occludes: u32,
    pub extra_data: String,
    pub double_sided: bool,
    pub display_transforms: Vec<(String, Matrix)>,
    pub animates: Animates,
    pub source: ModelSource,
    pub animation: Option<String>,
    /// The faces are only what the model looks like without any data.
    pub custom: Option<CustomModel>,
}

/// Every model gets a number of its own, so that merged models can keep their textures apart.
fn next_model_id() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Model {
    pub fn new(name: &str, double_sided: bool) -> Self {
        Self {
            name: name.into(),
            id: next_model_id(),
            deferred_parent: None,
            textures: Vec::new(),
            faces: Vec::new(),
            bones: Vec::new(),
            locators: Vec::new(),
            weight: 1.0,
            occludes: 0,
            extra_data: String::new(),
            double_sided,
            display_transforms: Vec::new(),
            animates: Animates::default(),
            source: ModelSource::Undefined,
            animation: None,
            custom: None,
        }
    }

    // --- Textures ---

    /// Assigns `value` (a texture or a `#variable`) to the variable `name`.
    pub fn add_texture(&mut self, name: &str, value: &str) {
        let value = if value.starts_with('#') {
            TextureValue::Variable(TexId::new(value))
        } else {
            TextureValue::Texture(intern::intern_str(value))
        };
        self.set_texture(TexId::new(name), value);
    }

    pub fn set_texture(&mut self, key: TexId, value: TextureValue) {
        match self.textures.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => self.textures.push((key, value)),
        }
    }

    /// Follows variables until an actual texture is found. An entry named `*` stands in for
    /// everything that is not defined.
    pub fn texture(&self, mut id: TexId) -> &'static str {
        let wildcard = TexId::new("*");
        for _ in 0..32 {
            let find = |id| self.textures.iter().find(|(k, _)| *k == id).map(|(_, v)| *v);
            match find(id).or_else(|| find(wildcard)) {
                Some(TextureValue::Texture(name)) => return name,
                Some(TextureValue::Variable(next)) => id = next,
                None => break,
            }
        }
        id.name()
    }

    /// Replaces variables by what they stand for, so that the model can be merged into others any
    /// number of times.
    pub fn resolve_textures(&mut self) {
        let mut textures: Vec<(TexId, TextureValue)> = Vec::new();
        for i in 0..self.faces.len() {
            let name = self.texture(self.faces[i].texture);
            let id = TexId::new(name);
            if !name.starts_with('#') && !textures.iter().any(|(key, _)| *key == id) {
                textures.push((id, TextureValue::Texture(name)));
            }
            self.faces[i].texture = id;
        }
        self.textures = textures;
        self.id = 0;
    }

    /// The texture that best represents the model on the map.
    pub fn default_texture(&self) -> DefaultTexture {
        let Some((first, _)) = self.textures.first() else {
            return DefaultTexture::default();
        };
        let up = self.faces.iter().find(|f| f.direction == Direction::Up).or(self.faces.first());
        match up {
            Some(face) => DefaultTexture { texture: self.texture(face.texture), apply_tint: face.tint_index >= 0 },
            None => DefaultTexture { texture: self.texture(*first), apply_tint: true },
        }
    }

    // --- Bones ---

    pub fn bone_index(&self, name: &str) -> Option<usize> {
        self.bones.iter().position(|b| b.name.eq_ignore_ascii_case(name))
    }

    pub fn locator(&self, name: &str) -> Option<&ModelLocator> {
        self.locators.iter().find(|l| l.name.eq_ignore_ascii_case(name))
    }

    pub fn bone_matrix(&self, index: usize) -> Matrix {
        let mut matrix = Matrix::IDENTITY;
        let mut current = Some(index);
        // The bound protects against bones that are their own ancestor.
        for _ in 0..=self.bones.len() {
            let Some(bone) = current.and_then(|i| self.bones.get(i)) else { break };
            matrix = bone.local_matrix() * matrix;
            current = bone.parent;
        }
        matrix
    }

    pub fn locator_matrix(&self, locator: &ModelLocator) -> Matrix {
        locator.bone.map_or(Matrix::IDENTITY, |b| self.bone_matrix(b)) * locator.local_matrix()
    }

    pub fn world_space_pivot(&self, index: usize) -> Vec3 {
        let bone = &self.bones[index];
        let pivot = bone.translation + bone.pivot;
        bone.parent.map_or(pivot, |p| self.bone_matrix(p).transform_point(pivot))
    }

    /// Bakes the transformation of the bones into the faces.
    pub fn apply_bones(&mut self) {
        for i in 0..self.bones.len() {
            let matrix = self.bone_matrix(i);
            for face in &self.bones[i].faces {
                if let Some(face) = self.faces.get_mut(*face as usize) {
                    face.transform(&matrix);
                }
            }
        }
        self.update_occludes();
    }

    pub fn add_root_bone(&mut self) {
        if self.bones.is_empty() {
            let mut bone = ModelBone::new("root");
            bone.faces = (0..self.faces.len() as u32).collect();
            self.bones.push(bone);
        }
    }

    /// Moves faces apart that have the same place as another one and look in the other direction.
    pub fn separate_backs(&mut self, faces: std::ops::Range<usize>) {
        for (face, offset) in self.coinciding_backs() {
            if faces.contains(&face) {
                self.faces[face].translate(offset);
            }
        }
    }

    /// The faces that lie exactly behind another one, each with the way to move it so that light
    /// reaches both. Flat elements with a texture on two sides are made like this.
    pub fn coinciding_backs(&self) -> Vec<(usize, Vec3)> {
        const DISTANCE: f32 = 0.005;
        let mut fronts = FxHashMap::default();
        let mut res = Vec::new();
        for (index, face) in self.faces.iter().enumerate().filter(|(_, f)| !f.double_sided) {
            let mut points = face.points.map(|p| p.map(|v| (v * 1000.0).round() as i32));
            points.sort_unstable();
            let normal = face.normal();
            let Some(front) = fronts.insert(points, index) else { continue };
            if self.faces[front].normal().dot(normal) < -0.9 {
                // Faces on the border of the block have to stay there to be hidden by neighbours.
                let from_center = Vec3::from_array(face.points[0]) + Vec3::new(-8.0, -8.0, -8.0);
                let leaves_block = from_center.dot(normal) > 7.99;
                res.push(if leaves_block { (front, normal * -DISTANCE) } else { (index, normal * DISTANCE) });
            }
        }
        res
    }

    // --- Transformations ---

    pub fn update_occludes(&mut self) {
        self.occludes = self.faces.iter().fold(0, |acc, f| acc | f.occludes);
    }

    pub fn calculate_occlusions(&mut self) {
        self.faces.iter_mut().for_each(ModelFace::calculate_occlusion);
        self.update_occludes();
    }

    pub fn allow_occlusion_if_fully_occluded(&mut self) {
        self.faces.iter_mut().for_each(ModelFace::allow_occlusion_if_fully_occluded);
    }

    pub fn display_transform(&self, context: &str) -> Option<&Matrix> {
        self.display_transforms.iter().find(|(name, _)| name == context).map(|(_, m)| m)
    }

    pub fn set_display_transform(&mut self, context: &str, matrix: Matrix) {
        self.display_transforms.retain(|(name, _)| name != context);
        self.display_transforms.push((context.to_owned(), matrix));
    }

    pub fn apply_display_transform(&mut self, context: &str) {
        if let Some(matrix) = self.display_transform(context).copied() {
            self.transform(&matrix);
        }
    }

    pub fn transform(&mut self, matrix: &Matrix) {
        self.faces.iter_mut().for_each(|f| f.transform(matrix));
        self.update_occludes();
    }

    /// Rotates around the centre of the block.
    pub fn rotate(&mut self, x: f32, y: f32, z: f32, uv_lock: bool) {
        self.faces.iter_mut().for_each(|f| f.rotate([x, y, z], BLOCK_CENTER, uv_lock));
        self.update_occludes();
    }

    /// Scales around the centre of the block.
    pub fn scale(&mut self, x: f32, y: f32, z: f32) {
        self.scale_around(Vec3::new(x, y, z), Vec3::from_array(BLOCK_CENTER));
    }

    /// Scaled models no longer hide their neighbours.
    pub fn scale_around(&mut self, scale: Vec3, pivot: Vec3) {
        self.occludes = 0;
        self.faces.iter_mut().for_each(|f| f.scale(scale, pivot));
    }

    pub fn flip(&mut self, x: bool, y: bool, z: bool) {
        let sign = |flip: bool| if flip { -1.0 } else { 1.0 };
        let scale = Vec3::new(sign(x), sign(y), sign(z));
        self.faces.iter_mut().for_each(|f| f.scale(scale, Vec3::from_array(BLOCK_CENTER)));
        self.update_occludes();
    }

    /// Moved models no longer hide their neighbours.
    pub fn translate(&mut self, x: f32, y: f32, z: f32) {
        self.occludes = 0;
        self.faces.iter_mut().for_each(|f| f.translate(Vec3::new(x, y, z)));
    }

    pub fn has_faces_on_border(&self) -> bool {
        self.faces.iter().any(ModelFace::lies_on_border)
    }

    pub fn move_faces_from_border(&mut self) {
        self.faces.iter_mut().for_each(|f| f.move_from_border(false, true));
    }

    /// `[min x, min y, min z, max x, max y, max z]`, all zero for an empty model.
    pub fn bounding_box(&self) -> [f32; 6] {
        if self.faces.is_empty() {
            return [0.0; 6];
        }
        let mut res = [f32::INFINITY, f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        for p in self.faces.iter().flat_map(|f| &f.points) {
            for i in 0..3 {
                res[i] = res[i].min(p[i]);
                res[i + 3] = res[i + 3].max(p[i]);
            }
        }
        res
    }

    // --- Building ---

    /// Adds a face unless it has no texture, and returns its index.
    pub fn push_face(&mut self, face: ModelFace) -> Option<usize> {
        if !face.is_valid() {
            return None;
        }
        self.occludes |= face.occludes;
        self.faces.push(face);
        Some(self.faces.len() - 1)
    }

    /// Adds one side of the box `[x0, y0, z0, x1, y1, z1]`.
    pub fn add_box_face(&mut self, b: [f32; 6], dir: Direction, texture: &str, options: FaceOptions) -> Option<usize> {
        let data = FaceData {
            texture: Some(TexId::new(texture)),
            tint_index: options.tint_index,
            uv: options.uv,
            rotation: options.uv_rotation,
            free_rotation: true,
        };
        let mut face = ModelFace::from_box(b, dir, &data, self.double_sided, options.shading);
        if options.rotate_x != 0.0 || options.rotate_y != 0.0 {
            face.rotate([options.rotate_x, options.rotate_y, 0.0], BLOCK_CENTER, false);
        }
        self.push_face(face)
    }

    /// Adds a box with the UV layout that entity textures use. `uv` is the area of the texture
    /// that holds the unfolded box.
    pub fn add_entity_cube(
        &mut self,
        b: [f32; 6],
        uv: [f32; 4],
        texture: &str,
        rotate_x: f32,
        rotate_y: f32,
        directions: &[Direction],
    ) {
        let width = (b[3] - b[0]).abs();
        let height = (b[4] - b[1]).abs();
        let depth = (b[5] - b[2]).abs();
        let su = (uv[2] - uv[0]) / (depth + width + depth + width);
        let sv = (uv[3] - uv[1]) / (depth + height);
        for dir in [Direction::Up, Direction::Down, Direction::West, Direction::South, Direction::East, Direction::North] {
            if !directions.contains(&dir) {
                continue;
            }
            let (x, y, w, h) = match dir {
                Direction::Up => (depth, 0.0, width, depth),
                // The bottom is stored upside down.
                Direction::Down => (depth + width, depth, width, -depth),
                Direction::West => (0.0, depth, depth, height),
                Direction::South => (depth, depth, width, height),
                Direction::East => (depth + width, depth, depth, height),
                Direction::North => (depth + width + depth, depth, width, height),
            };
            let (u, v) = (x * su + uv[0], y * sv + uv[1]);
            let options = FaceOptions {
                uv: Some([u, v, u + w * su, v + h * sv]),
                rotate_x,
                rotate_y,
                ..Default::default()
            };
            self.add_box_face(b, dir, texture, options);
        }
    }

    fn make_single_sided(&mut self) {
        self.double_sided = false;
        for i in 0..self.faces.len() {
            self.faces[i].double_sided = false;
            let mut back = self.faces[i].clone();
            back.reverse_direction();
            self.faces.push(back);
        }
    }

    /// Merges the geometry and textures of `other` into this model. A double-sided mesh can be
    /// written as a single-sided one with twice the faces, so mixed models become single-sided.
    /// With `tints`, tinted faces get their colour baked in. Returns the range of added faces.
    pub fn add_model(&mut self, other: &Model, tints: Option<&[Color]>) -> std::ops::Range<usize> {
        if other.faces.is_empty() {
            return self.faces.len()..self.faces.len();
        }
        if self.faces.is_empty() {
            self.double_sided = other.double_sided;
        }
        if self.double_sided && !other.double_sided {
            self.make_single_sided();
        }
        let duplicate = !self.double_sided && other.double_sided;
        for (key, value) in &other.textures {
            let value = match value {
                TextureValue::Variable(v) => TextureValue::Variable(v.with_prefix(other.id)),
                texture => *texture,
            };
            self.set_texture(key.with_prefix(other.id), value);
        }
        let start = self.faces.len();
        for face in &other.faces {
            let mut face = face.clone();
            face.texture = face.texture.with_prefix(other.id);
            if let Some(tint) = tints.zip(usize::try_from(face.tint_index).ok()).and_then(|(t, i)| t.get(i)) {
                face.set_color(*tint);
                face.tint_index = -1;
            }
            if duplicate {
                face.double_sided = false;
                let mut back = face.clone();
                back.reverse_direction();
                self.faces.push(face);
                self.faces.push(back);
            } else {
                self.faces.push(face);
            }
        }
        start..self.faces.len()
    }

    pub fn to_json(&self) -> Value {
        let textures: Object = self
            .textures
            .iter()
            .map(|(k, v)| {
                let value = match v {
                    TextureValue::Texture(name) => name,
                    TextureValue::Variable(id) => id.name(),
                };
                (k.name().to_owned(), Value::from(value))
            })
            .collect();
        let bone_name = |i: Option<usize>| i.and_then(|i| self.bones.get(i)).map_or("", |b| b.name.as_str());
        let bones: Vec<Value> = self
            .bones
            .iter()
            .map(|b| {
                json!({
                    "name": b.name,
                    "translation": b.translation.to_json(),
                    "pivot": b.pivot.to_json(),
                    "rotation": b.rotation.to_json(),
                    "scaling": b.scaling.to_json(),
                    "visiblity": b.visible,
                    "parent": bone_name(b.parent),
                    "faceIds": b.faces,
                })
            })
            .collect();
        let locators: Vec<Value> = self
            .locators
            .iter()
            .map(|l| {
                json!({
                    "name": l.name,
                    "offset": l.offset.to_json(),
                    "rotation": l.rotation.to_json(),
                    "ignoreInheritedScale": l.ignore_inherited_scale,
                    "bone": bone_name(l.bone),
                })
            })
            .collect();
        let mut res = json!({
            "name": &*self.name,
            "id": self.id,
            "occludes": self.occludes,
            "extraData": self.extra_data,
            "doubleSided": self.double_sided,
            "textures": textures,
            "faces": self.faces.iter().map(ModelFace::to_json).collect::<Vec<_>>(),
            "bones": bones,
            "locators": locators,
        });
        if let Some(animation) = &self.animation {
            res["animation"] = Value::from(animation.as_str());
        }
        res
    }
}

/// Optional settings for [`Model::add_box_face`].
#[derive(Clone, Copy, Debug)]
pub struct FaceOptions {
    pub uv: Option<[f32; 4]>,
    pub rotate_x: f32,
    pub rotate_y: f32,
    pub uv_rotation: f32,
    pub tint_index: i32,
    pub shading: ShadingMode,
}

impl Default for FaceOptions {
    fn default() -> Self {
        Self { uv: None, rotate_x: 0.0, rotate_y: 0.0, uv_rotation: 0.0, tint_index: -1, shading: ShadingMode::Standard }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube(double_sided: bool) -> Model {
        let mut model = Model::new("test", double_sided);
        model.add_texture("#all", "minecraft:block/stone");
        for dir in Direction::ALL {
            model.add_box_face([0.0, 0.0, 0.0, 16.0, 16.0, 16.0], dir, "#all", FaceOptions::default());
        }
        model
    }

    #[test]
    fn separates_both_sides_of_flat_elements() {
        let mut model = Model::new("test", false);
        for (bounds, sides) in [
            ([0.0, 0.0, 8.0, 16.0, 16.0, 8.0], [Direction::North, Direction::South]),
            ([0.0, 16.0, 0.0, 16.0, 16.0, 16.0], [Direction::Down, Direction::Up]),
        ] {
            for dir in sides {
                model.add_box_face(bounds, dir, "#a", FaceOptions::default());
            }
        }
        let moved = model.coinciding_backs();
        assert_eq!(moved, [(1, Vec3::new(0.0, 0.0, 0.005)), (2, Vec3::new(0.0, -0.005, 0.0))]);
        assert!(cube(false).coinciding_backs().is_empty());
    }

    #[test]
    fn merged_models_keep_their_textures() {
        let mut a = cube(false);
        let mut b = cube(false);
        b.add_texture("#all", "#other");
        b.add_texture("#other", "minecraft:block/dirt");
        a.add_model(&b, None);
        assert_eq!(a.texture(a.faces[0].texture), "minecraft:block/stone");
        assert_eq!(a.texture(a.faces[6].texture), "minecraft:block/dirt");
    }

    #[test]
    fn mixed_sidedness_duplicates_faces() {
        let mut a = cube(false);
        assert_eq!(a.add_model(&cube(true), None), 6..18);
        let mut b = cube(true);
        b.add_model(&cube(false), None);
        assert_eq!(b.faces.len(), 18);
        assert!(!b.double_sided);
    }

    #[test]
    fn cyclic_variables_terminate() {
        let mut m = Model::new("m", false);
        m.add_texture("#a", "#b");
        m.add_texture("#b", "#a");
        m.texture(TexId::new("#a"));
    }

    #[test]
    fn a_full_cube_occludes_every_side() {
        assert_eq!(cube(false).occludes, 0xFF_FFFF);
    }
}
