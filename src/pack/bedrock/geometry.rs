//! Bedrock Edition geometry: bones with cubes.

use super::super::{ModelHandler, PackData};
use crate::math::Vec3;
use crate::model::baked::AnimationFrame;
use crate::model::{Direction, FaceOptions, Model, ModelBone, ModelLocator, ModelSource};
use crate::session::Session;
use crate::util::json::{JsonExt, ObjectExt, Value};
use crate::util::log;
use std::sync::Arc;

pub const FULL_BLOCK: &str = "minecraft:geometry.full_block";
pub const CROSS: &str = "minecraft:geometry.cross";

const DEFAULT_TEXTURE_SIZE: f32 = 64.0;
/// How many models can inherit from each other.
const MAX_PARENTS: usize = 16;
/// How far a face is moved away from an identical one.
const OVERLAY_OFFSET: f32 = 0.005;

const SIDES: [Direction; 6] =
    [Direction::North, Direction::South, Direction::West, Direction::East, Direction::Up, Direction::Down];

type Vector = [f32; 3];

/// Reads three numbers. With fewer, the first one counts for all axes.
fn vector(value: Option<&Value>) -> Vector {
    match value.and_then(Value::as_array).map(|items| &items[..]) {
        Some([x, y, z, ..]) => [x, y, z].map(|v| v.f32().unwrap_or(0.0)),
        Some([all, ..]) => [all.f32().unwrap_or(0.0); 3],
        _ => [0.0; 3],
    }
}

/// The X axis of the files points the other way.
fn mirrored(value: Option<&Value>) -> Vector {
    let [x, y, z] = vector(value);
    [-x, y, z]
}

/// The texture of one side of a cube.
struct FaceUv {
    direction: Direction,
    corner: [f32; 2],
    size: Option<[f32; 2]>,
    texture: String,
}

enum CubeUv {
    /// All sides next to each other, starting at a corner.
    Box([f32; 2]),
    Faces(Vec<FaceUv>),
}

struct Cube {
    origin: Vector,
    size: Vector,
    /// `None` for that of the bone.
    rotation: Option<Vector>,
    pivot: Vector,
    /// `None` for that of the bone.
    inflate: Option<f32>,
    mirror: Option<bool>,
    uv: CubeUv,
}

fn pair(value: Option<&Value>) -> Option<[f32; 2]> {
    match &value?.as_array()?[..] {
        [a, b, ..] => Some([a.f32()?, b.f32()?]),
        _ => None,
    }
}

impl Cube {
    fn parse(value: &Value) -> Self {
        let mut origin = vector(value.field("origin"));
        let size = vector(value.field("size"));
        origin[0] = -(origin[0] + size[0]);
        let pivot = match value.field("pivot") {
            Some(pivot) => mirrored(Some(pivot)),
            None => std::array::from_fn(|i| origin[i] + size[i] * 0.5),
        };
        let uv = match value.get_object("uv") {
            Some(faces) => {
                let parse = |direction: Direction| {
                    let face = faces.field(direction.name())?;
                    let texture = face.get_text("material_instance");
                    Some(FaceUv {
                        direction,
                        corner: pair(face.field("uv")).unwrap_or_default(),
                        size: pair(face.field("uv_size")),
                        texture: format!("#{}", texture.as_deref().unwrap_or(direction.name())),
                    })
                };
                CubeUv::Faces(SIDES.into_iter().filter_map(parse).collect())
            }
            None => CubeUv::Box(pair(value.field("uv")).unwrap_or_default()),
        };
        Self {
            origin,
            size,
            rotation: value.field("rotation").map(|r| vector(Some(r))),
            pivot,
            inflate: value.get_f32("inflate"),
            mirror: value.get_bool("mirror"),
            uv,
        }
    }

    /// Whether the inside of the cube can be seen, because a side is missing or because it is
    /// turned inside out.
    fn shows_inside(&self, bone: &Bone) -> bool {
        let mirror = self.mirror.unwrap_or(bone.mirror);
        let flips = self.size.iter().filter(|s| **s < 0.0).count() + usize::from(mirror);
        flips % 2 == 1 || matches!(&self.uv, CubeUv::Faces(faces) if faces.len() < 6)
    }

    /// The sides with their texture and UVs in pixels: left, top, right, bottom.
    fn faces(&self) -> Vec<(Direction, &str, [f32; 4])> {
        let [x, y, z] = self.size;
        match &self.uv {
            CubeUv::Box([u, v]) => vec![
                (Direction::North, "#north", [u + z * 2.0 + x, v + z, u + z * 2.0 + x * 2.0, v + z + y]),
                (Direction::South, "#south", [u + z, v + z, u + z + x, v + z + y]),
                (Direction::West, "#west", [*u, v + z, u + z, v + z + y]),
                (Direction::East, "#east", [u + z + x, v + z, u + z * 2.0 + x, v + z + y]),
                (Direction::Down, "#down", [u + z + x, v + z, u + z + x * 2.0, *v]),
                (Direction::Up, "#up", [u + z, *v, u + z + x, v + z]),
            ],
            CubeUv::Faces(faces) => {
                let uvs = |face: &FaceUv| {
                    let [u, v] = face.corner;
                    let [width, height] = face.size.unwrap_or(match face.direction {
                        Direction::North | Direction::South => [x, y],
                        Direction::West | Direction::East => [z, y],
                        Direction::Up | Direction::Down => [x, z],
                    });
                    match face.direction {
                        Direction::Up => [u, v + height, u + width, v],
                        _ => [u, v, u + width, v + height],
                    }
                };
                faces.iter().map(|f| (f.direction, f.texture.as_str(), uvs(f))).collect()
            }
        }
    }
}

struct Locator {
    name: String,
    offset: Vector,
    rotation: Vector,
    ignore_inherited_scale: bool,
}

impl Locator {
    fn parse(name: &str, value: &Value) -> Self {
        let offset = if value.is_array() { Some(value) } else { value.field("offset") };
        Self {
            name: name.to_owned(),
            offset: mirrored(offset),
            rotation: vector(value.field("rotation")),
            ignore_inherited_scale: value.get_bool("ignore_inherited_scale").unwrap_or(false),
        }
    }
}

struct Bone {
    name: String,
    parent: Option<String>,
    pivot: Option<Vector>,
    rotation: Option<Vector>,
    /// The rotation of cubes without their own.
    cube_rotation: Vector,
    mirror: bool,
    inflate: f32,
    /// Removes the cubes that the parent model has in this bone.
    reset: bool,
    cubes: Vec<Cube>,
    locators: Vec<Locator>,
}

impl Bone {
    fn parse(value: &Value) -> Option<Self> {
        let locators = value.get_object("locators").into_iter().flatten();
        Some(Self {
            name: value.get_text("name")?,
            parent: value.get_text("parent"),
            pivot: value.field("pivot").map(|p| mirrored(Some(p))),
            rotation: value.field("rotation").map(|r| vector(Some(r))),
            cube_rotation: vector(value.field("bind_pose_rotation")),
            mirror: value.get_bool("mirror").unwrap_or(false),
            inflate: value.get_f32("inflate").unwrap_or(0.0),
            reset: value.get_bool("reset").unwrap_or(false),
            cubes: value.get_array("cubes").into_iter().flatten().map(Cube::parse).collect(),
            locators: locators.map(|(name, value)| Locator::parse(name, value)).collect(),
        })
    }
}

/// A `minecraft:geometry` entry.
pub struct BedrockModelHandler {
    parent: Option<String>,
    texture_width: Option<f32>,
    texture_height: Option<f32>,
    animation: Option<String>,
    bones: Vec<Bone>,
}

impl BedrockModelHandler {
    pub fn new(geometry: &Value) -> Self {
        let size = |new: &str, old: &str| match geometry.field("description") {
            Some(description) => description.get_f32(new),
            None => geometry.get_f32(old),
        };
        Self {
            parent: None,
            texture_width: size("texture_width", "texturewidth").filter(|v| *v > 0.0),
            texture_height: size("texture_height", "textureheight").filter(|v| *v > 0.0),
            animation: geometry.get_text("animation"),
            bones: geometry.get_array("bones").into_iter().flatten().filter_map(Bone::parse).collect(),
        }
    }

    /// Reads all models of a file. Their names have a namespace.
    pub fn read_file(value: &Value) -> Vec<(String, Arc<Self>)> {
        let modern = value.get_array("minecraft:geometry").into_iter().flatten();
        let modern = modern.filter_map(|g| Some((g.field("description")?.get_text("identifier")?, g)));
        let old = value.as_object().into_iter().flatten().filter(|(name, _)| name.starts_with("geometry."));
        let models = modern.chain(old.map(|(name, geometry)| (name.clone(), geometry)));
        let parse = |(identifier, geometry): (String, &Value)| {
            let (name, parent) = match identifier.split_once(':') {
                Some((name, parent)) if name.starts_with("geometry.") => (name, Some(parent)),
                _ => (identifier.as_str(), None),
            };
            let model = Self { parent: parent.map(crate::util::with_namespace), ..Self::new(geometry) };
            (crate::util::with_namespace(name), Arc::new(model))
        };
        models.map(parse).collect()
    }

    /// This model and those it inherits from, starting with the most basic one.
    fn ancestry<'a>(&'a self, data: &'a PackData) -> Vec<&'a Self> {
        let mut res = vec![self];
        let mut current = self;
        while let Some(name) = &current.parent {
            let parent = data.packs.iter().find_map(|p| p.bedrock()?.geometry(name));
            let Some(parent) = parent.filter(|_| res.len() < MAX_PARENTS) else {
                log::warn_once(format_args!("The parent model {name} is missing or has too many parents"));
                break;
            };
            res.push(parent);
            current = parent;
        }
        res.reverse();
        res
    }
}

fn add_bones(model: &mut Model, bones: &[&Bone]) {
    for bone in bones {
        let index = model.bone_index(&bone.name).unwrap_or_else(|| {
            model.bones.push(ModelBone::new(&bone.name));
            model.bones.len() - 1
        });
        let target = &mut model.bones[index];
        if let Some(pivot) = bone.pivot {
            target.pivot = Vec3::from_array(pivot);
        }
        if let Some(rotation) = bone.rotation {
            target.rotation = Vec3::from_array(rotation);
        }
        for locator in &bone.locators {
            let mut new = ModelLocator::new(&locator.name);
            new.offset = Vec3::from_array(locator.offset);
            new.rotation = Vec3::from_array(locator.rotation);
            new.ignore_inherited_scale = locator.ignore_inherited_scale;
            new.bone = Some(index);
            model.locators.retain(|l| l.name != new.name);
            model.locators.push(new);
        }
    }
    // A parent can come after its children.
    for bone in bones {
        let parent = bone.parent.as_deref().and_then(|p| model.bone_index(p));
        if let (Some(index), Some(parent)) = (model.bone_index(&bone.name), parent) {
            model.bones[index].parent = Some(parent);
        }
    }
}

fn add_cube(model: &mut Model, bone: &Bone, cube: &Cube, texture_scale: [f32; 2], min_size: f32) {
    if cube.size.iter().all(|s| *s <= 1.0e-7) {
        return;
    }
    let inflate = cube.inflate.unwrap_or(bone.inflate);
    let origin = cube.origin.map(|v| v - inflate);
    let size = cube.size.map(|v| {
        let v = v + inflate * 2.0;
        if v != 0.0 && v.abs() < min_size { min_size.copysign(v) } else { v }
    });
    let corner: Vector = std::array::from_fn(|i| origin[i] + size[i]);
    let center: Vector = std::array::from_fn(|i| origin[i] + size[i] / 2.0);
    let bounds = [origin[0], origin[1], origin[2], corner[0], corner[1], corner[2]];
    let mirror = cube.mirror.unwrap_or(bone.mirror);
    let rotation = cube.rotation.unwrap_or(bone.cube_rotation);

    let first = model.faces.len();
    for (direction, texture, [u0, v0, u1, v1]) in cube.faces() {
        let [su, sv] = texture_scale;
        let options = FaceOptions { uv: Some([u0 * su, v0 * sv, u1 * su, v1 * sv]), ..Default::default() };
        model.add_box_face(bounds, direction, texture, options);
    }
    let (others, faces) = model.faces.split_at_mut(first);
    for face in faces {
        if mirror {
            face.scale(Vec3::new(-1.0, 1.0, 1.0), Vec3::from_array(center));
        }
        if rotation != [0.0; 3] {
            face.rotate(rotation, cube.pivot, false);
        }
        // Overlays often have exactly the same shape as what they cover.
        for other in others.iter() {
            if face.is_on_top(other) {
                face.translate(face.normal() * OVERLAY_OFFSET);
            }
        }
    }
    if let Some(index) = model.bone_index(&bone.name) {
        model.bones[index].faces.extend(first as u32..model.faces.len() as u32);
    }
}

impl ModelHandler for BedrockModelHandler {
    fn geometry(&self, session: &Session, model: &mut Model, _: Option<AnimationFrame>) {
        let ancestry = self.ancestry(session);
        let size = |get: fn(&Self) -> Option<f32>| {
            16.0 / ancestry.iter().rev().find_map(|m| get(m)).unwrap_or(DEFAULT_TEXTURE_SIZE)
        };
        let texture_scale = [size(|m| m.texture_width), size(|m| m.texture_height)];
        let bones: Vec<&Bone> = ancestry.iter().flat_map(|m| &m.bones).collect();
        // The game always shows both sides. That is only visible when a cube has a hole.
        model.double_sided |= bones.iter().any(|b| b.cubes.iter().any(|c| c.shows_inside(b)));
        add_bones(model, &bones);
        for (i, bone) in bones.iter().enumerate() {
            let replaced = bones[i + 1..].iter().any(|b| b.reset && b.name.eq_ignore_ascii_case(&bone.name));
            for cube in bone.cubes.iter().filter(|_| !replaced) {
                add_cube(model, bone, cube, texture_scale, session.config.min_cube_size);
            }
        }
        model.source = ModelSource::BedrockModel;
        model.animation = self.animation.clone();
    }
}

/// Models that the game itself defines.
pub enum VanillaModel {
    FullBlock,
    Cross,
}

impl ModelHandler for VanillaModel {
    fn geometry(&self, _: &Session, model: &mut Model, _: Option<AnimationFrame>) {
        const BOUNDS: [f32; 6] = [-8.0, 0.0, -8.0, 8.0, 16.0, 8.0];
        let add = |model: &mut Model, direction: Direction| {
            let options = FaceOptions { uv: Some([0.0, 0.0, 16.0, 16.0]), ..Default::default() };
            model.add_box_face(BOUNDS, direction, &format!("#{}", direction.name()), options)
        };
        match self {
            Self::FullBlock => {
                for direction in SIDES {
                    add(model, direction);
                }
                model.source = ModelSource::BedrockFullBlock;
            }
            Self::Cross => {
                // From one corner of the block to the opposite one.
                let planes = [
                    (Direction::North, [-8.0, -8.0], [8.0, 8.0]),
                    (Direction::South, [8.0, -8.0], [-8.0, 8.0]),
                    (Direction::East, [8.0, 8.0], [-8.0, -8.0]),
                    (Direction::West, [-8.0, 8.0], [8.0, -8.0]),
                ];
                let count = if model.double_sided { 2 } else { 4 };
                for (direction, [x0, z0], [x1, z1]) in planes.into_iter().take(count) {
                    if let Some(face) = add(model, direction).and_then(|i| model.faces.get_mut(i)) {
                        face.points = [[x0, 0.0, z0], [x1, 0.0, z1], [x1, 16.0, z1], [x0, 16.0, z0]];
                        face.calculate_occlusion();
                    }
                }
                model.source = ModelSource::BedrockCross;
            }
        }
        model.update_occludes();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::AppOptions;
    use crate::util::json::json;

    fn build(handler: &dyn ModelHandler, double_sided: bool) -> Model {
        let data = PackData::empty(Arc::new(AppOptions::from_env()));
        let mut model = Model::new("test", double_sided);
        handler.geometry(&Session::new(Arc::new(data), None), &mut model, None);
        model
    }

    fn geometry(bones: Value) -> BedrockModelHandler {
        BedrockModelHandler::new(&json!({
            "description": {"identifier": "geometry.test", "texture_width": 32, "texture_height": 16},
            "bones": bones
        }))
    }

    #[test]
    fn mirrors_the_x_axis() {
        let model = build(&geometry(json!([{
            "name": "Body", "pivot": [1, 2, 3], "locators": {"Hand": [4, 5, 6]},
            "cubes": [{"origin": [1, 0, 0], "size": [2, 4, 6], "uv": [0, 0]}]
        }])), false);
        assert_eq!(model.bounding_box(), [-3.0, 0.0, 0.0, -1.0, 4.0, 6.0]);
        assert_eq!(model.bones[0].name, "body");
        assert_eq!(model.bones[0].pivot, Vec3::new(-1.0, 2.0, 3.0));
        assert_eq!(model.bones[0].faces, [0, 1, 2, 3, 4, 5]);
        assert_eq!(model.locator("hand").map(|l| l.offset), Some(Vec3::new(-4.0, 5.0, 6.0)));
        assert!(!model.double_sided);
        // The north side starts at (14, 6) and is 2x4 pixels large, in a texture of 32x16.
        let north = &model.faces[0];
        assert_eq!(north.direction, Direction::North);
        assert_eq!(north.uvs[0], [7.0, 6.0]);
        assert_eq!(north.uvs[2], [8.0, 10.0]);
    }

    #[test]
    fn sides_can_be_missing_or_have_their_own_material() {
        let model = build(&geometry(json!([{"name": "a", "cubes": [{
            "origin": [-8, 0, -8], "size": [16, 16, 16],
            "uv": {"up": {"uv": [0, 0], "uv_size": [16, 16], "material_instance": "lid"}}
        }]}])), false);
        assert_eq!(model.faces.len(), 1);
        assert_eq!(model.faces[0].texture.name(), "#lid");
        assert!(model.double_sided);
    }

    #[test]
    fn identical_faces_are_separated() {
        let cube = json!({"origin": [0, 0, 0], "size": [1, 1, 1], "uv": [0, 0]});
        let model = build(&geometry(json!([{"name": "a", "cubes": [cube, cube]}])), false);
        assert_eq!(model.faces[0].points[0][2], 0.0);
        assert_eq!(model.faces[6].points[0][2], -OVERLAY_OFFSET);
    }

    #[test]
    fn reads_both_file_formats() {
        let file = json!({
            "format_version": "1.8.0",
            "geometry.child:geometry.parent": {"texturewidth": 128},
            "minecraft:geometry": [{"description": {"identifier": "geometry.new"}}]
        });
        let models = BedrockModelHandler::read_file(&file);
        let find = |name: &str| models.iter().find(|(n, _)| n == name).map(|(_, m)| m);
        let child = find("minecraft:geometry.child").expect("the old format");
        assert_eq!(child.parent.as_deref(), Some("minecraft:geometry.parent"));
        assert_eq!(child.texture_width, Some(128.0));
        assert!(find("minecraft:geometry.new").is_some());
    }

    #[test]
    fn vanilla_models() {
        let cube = build(&VanillaModel::FullBlock, false);
        assert_eq!(cube.bounding_box(), [-8.0, 0.0, -8.0, 8.0, 16.0, 8.0]);
        assert_eq!(build(&VanillaModel::Cross, false).faces.len(), 4);
        assert_eq!(build(&VanillaModel::Cross, true).faces.len(), 2);
    }
}
