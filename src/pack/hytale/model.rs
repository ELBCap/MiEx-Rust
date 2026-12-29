//! `.blockymodel` files: a tree of boxes and quads.

use super::animation::{HytaleAnimation, NodeAnimation};
use super::ModelAsset;
use crate::math::{Matrix, Vec3};
use crate::model::baked::AnimationFrame;
use crate::model::{Direction, FaceData, Model, ModelFace, ModelSource, ShadingMode, TexId};
use crate::pack::ModelHandler;
use crate::session::Session;
use crate::util::json::{Object, ObjectExt, Value};

/// The texture variable of each side, by [`Direction::id`]. The files do not name the texture.
pub const SIDE_TEXTURES: [&str; 6] = ["#down", "#up", "#north", "#south", "#west", "#east"];

/// The sides with their names in `textureLayout` and in `normal`, in the order of the faces.
const SIDES: [(Direction, &str, &str); 6] = [
    (Direction::South, "front", "+Z"),
    (Direction::North, "back", "-Z"),
    (Direction::East, "right", "+X"),
    (Direction::West, "left", "-X"),
    (Direction::Up, "top", "+Y"),
    (Direction::Down, "bottom", "-Y"),
];

/// Smaller sizes count as flat.
const FLAT: f32 = 0.001;

/// Where a side is in the texture, in pixels.
#[derive(Clone, Copy, Debug, Default)]
struct SideUv {
    offset: [f32; 2],
    mirror: [bool; 2],
    angle: f32,
}

#[derive(Debug)]
struct Shape {
    stretch: Vec3,
    size: Vec3,
    visible: bool,
    double_sided: bool,
    shading: ShadingMode,
    sides: Vec<(Direction, SideUv)>,
}

#[derive(Debug)]
struct Node {
    name: String,
    position: Vec3,
    orientation: Matrix,
    /// Moves the shape and all children.
    offset: Vec3,
    shape: Option<Shape>,
    children: Vec<Node>,
}

#[derive(Debug, Default)]
pub struct HytaleModel {
    nodes: Vec<Node>,
}

fn vec3(value: Option<&Value>, default: f32) -> Vec3 {
    let axis = |name| value.and_then(|v| v.get_f32(name)).unwrap_or(default);
    Vec3::new(axis("x"), axis("y"), axis("z"))
}

/// The rotation of a quaternion, or none if it is all zero.
pub fn quaternion([x, y, z, w]: [f32; 4]) -> Matrix {
    if [x, y, z, w] == [0.0; 4] { Matrix::IDENTITY } else { Matrix::quaternion(x, y, z, w) }
}

impl SideUv {
    fn parse(value: &Value) -> Self {
        let offset = |axis| value.field("offset").and_then(|o| o.get_f32(axis)).unwrap_or(0.0);
        let mirror = |axis| value.field("mirror").and_then(|m| m.get_bool(axis)).unwrap_or(false);
        Self {
            offset: [offset("x"), offset("y")],
            mirror: [mirror("x"), mirror("y")],
            angle: value.get_f32("angle").unwrap_or(0.0),
        }
    }
}

impl Shape {
    fn parse(value: &Value) -> Self {
        let settings = value.field("settings");
        let mut res = Self {
            stretch: vec3(value.field("stretch"), 1.0),
            size: vec3(settings.and_then(|s| s.field("size")), 0.0),
            visible: value.get_bool("visible").unwrap_or(true),
            double_sided: value.get_bool("doubleSided").unwrap_or(false),
            shading: ShadingMode::from_name(&value.get_text("shadingMode").unwrap_or_default().to_lowercase()),
            sides: Vec::new(),
        };
        let layout = value.get_object("textureLayout");
        match value.get_text("type").as_deref() {
            Some("box") => res.add_box(layout),
            Some("quad") => {
                let normal = settings.and_then(|s| s.get_text("normal")).unwrap_or_else(|| "+Z".into());
                res.add_quad(&normal, layout);
            }
            _ => {}
        }
        res
    }

    fn add_box(&mut self, layout: Option<&Object>) {
        let uv = |name: &str| layout.and_then(|l| l.get(name)).map(SideUv::parse).unwrap_or_default();
        self.sides = match layout {
            // Only the sides that have a texture exist.
            Some(layout) if layout.len() != SIDES.len() => {
                let find = |key: &String| SIDES.iter().find(|(_, name, _)| name == key);
                layout.keys().filter_map(find).map(|(dir, name, _)| (*dir, uv(name))).collect()
            }
            _ => SIDES.iter().map(|(dir, name, _)| (*dir, uv(name))).collect(),
        };
        let Vec3 { x, y, z } = self.size;
        self.sides.retain(|(dir, _)| match dir {
            Direction::North | Direction::South => x >= FLAT && y >= FLAT,
            Direction::West | Direction::East => y >= FLAT && z >= FLAT,
            Direction::Down | Direction::Up => x >= FLAT && z >= FLAT,
        });
        if x < FLAT || y < FLAT || z < FLAT {
            // Both sides of something flat would coincide with the backs of each other.
            if self.sides.len() >= 2 {
                self.double_sided = false;
            }
        } else if self.sides.len() < SIDES.len() {
            // The inside of an open box can be seen, whatever the file says.
            self.double_sided = true;
        }
    }

    fn add_quad(&mut self, normal: &str, layout: Option<&Object>) {
        let Vec3 { x, y, .. } = self.size;
        let Some((dir, name, _)) = SIDES.iter().find(|(_, _, n)| *n == normal) else { return };
        if x < FLAT || y < FLAT {
            return;
        }
        self.size = match dir {
            Direction::North | Direction::South => self.size,
            Direction::West | Direction::East => Vec3::new(0.0, y, x),
            Direction::Down | Direction::Up => Vec3::new(x, 0.0, y),
        };
        let uv = layout.and_then(|l| l.get(*name).or_else(|| l.values().next()));
        self.sides = vec![(*dir, uv.map(SideUv::parse).unwrap_or_default())];
    }

    fn add_faces(&self, model: &mut Model, transform: &Matrix, animation: Option<(&NodeAnimation, f32)>, backs: bool) {
        let animated = |channel: fn(&NodeAnimation) -> Option<&super::animation::Channel>| {
            animation.and_then(|(a, time)| Some(channel(a)?.vector(time)))
        };
        let stretch = animated(|a| a.stretch.as_ref()).map_or(self.stretch, |s| self.stretch.component_mul(s));
        let uv_offset = animated(|a| a.uv_offset.as_ref()).unwrap_or(Vec3::ZERO);
        let mirrored = [self.stretch.x, self.stretch.y, self.stretch.z].iter().filter(|s| **s < 0.0).count() % 2 == 1;
        let half = self.size.component_mul(stretch) * 0.5;
        let bounds = [-half.x, -half.y, -half.z, half.x, half.y, half.z];
        for (dir, uv) in &self.sides {
            let (width, height) = match dir {
                Direction::North | Direction::South => (self.size.x, self.size.y),
                Direction::West | Direction::East => (self.size.z, self.size.y),
                Direction::Down | Direction::Up => (self.size.x, self.size.z),
            };
            let sign = |mirror: bool| if mirror { -1.0 } else { 1.0 };
            let u0 = uv.offset[0] + uv_offset.x;
            let v1 = uv.offset[1] + uv_offset.y;
            let mut u1 = u0 + width * sign(uv.mirror[0]);
            let v0 = v1 + height * sign(uv.mirror[1]);
            if u0 == u1 {
                u1 = u0 + 1.0;
            }
            let top = if v0 == v1 { v0 + 1.0 } else { v1 };

            let data = FaceData { texture: Some(TexId::new(SIDE_TEXTURES[dir.id()])), ..FaceData::default() };
            let mut face = ModelFace::from_box(bounds, *dir, &data, model.double_sided, self.shading);
            face.uvs = [[u0, v0], [u1, v0], [u1, top], [u0, top]];
            if uv.angle != 0.0 {
                face.rotate_uvs_affine(uv.angle, [u0, top]);
            }
            if mirrored {
                face.reverse_direction();
            }
            face.transform(transform);
            let back = (backs && self.double_sided).then(|| {
                let mut back = face.clone();
                back.reverse_direction();
                back
            });
            model.faces.push(face);
            model.faces.extend(back);
        }
    }
}

impl Node {
    fn parse(value: &Value) -> Self {
        let shape = value.field("shape").filter(|s| s.is_object());
        let orientation = value.field("orientation");
        let axis = |name, default| orientation.and_then(|o| o.get_f32(name)).unwrap_or(default);
        Self {
            name: value.get_text("name").unwrap_or_default(),
            position: vec3(value.field("position"), 0.0),
            orientation: quaternion([axis("x", 0.0), axis("y", 0.0), axis("z", 0.0), axis("w", 1.0)]),
            offset: vec3(shape.and_then(|s| s.field("offset")), 0.0),
            shape: shape.map(Shape::parse),
            children: parse_nodes(value.get_array("children")),
        }
    }

    /// Calls `f` for every shape in the tree.
    fn shapes(&self, f: &mut impl FnMut(&Shape)) {
        self.shape.iter().for_each(&mut *f);
        self.children.iter().for_each(|c| c.shapes(f));
    }

    fn add_faces(&self, model: &mut Model, parent: &Matrix, animation: Option<(&HytaleAnimation, f32)>, backs: bool) {
        let node = animation.and_then(|(a, time)| Some((a.nodes.get(&self.name)?, time)));
        let hidden = node.and_then(|(n, time)| Some(n.visible.as_ref()?.vector(time).x < 0.999));
        if hidden == Some(true) || self.shape.as_ref().is_some_and(|s| !s.visible) {
            return;
        }
        let mut matrix = Matrix::translate(self.position) * self.orientation;
        if let Some((animation, time)) = node {
            if let Some(position) = &animation.position {
                matrix = Matrix::translate(position.vector(time)) * matrix;
            }
            if let Some(orientation) = &animation.orientation {
                matrix = matrix * quaternion(orientation.rotation(time));
            }
        }
        let matrix = *parent * (matrix * Matrix::translate(self.offset));
        if let Some(shape) = &self.shape {
            shape.add_faces(model, &matrix, node, backs);
        }
        self.children.iter().for_each(|c| c.add_faces(model, &matrix, animation, backs));
    }
}

fn parse_nodes(nodes: Option<&Vec<Value>>) -> Vec<Node> {
    nodes.into_iter().flatten().filter(|n| n.is_object()).map(Node::parse).collect()
}

impl HytaleModel {
    pub fn parse(value: &Value) -> Self {
        Self { nodes: parse_nodes(value.get_array("nodes")) }
    }
}

impl ModelHandler for HytaleModel {
    fn geometry(&self, session: &Session, model: &mut Model, animation: Option<AnimationFrame>) {
        // Only a whole model can be double-sided. When the shapes differ, the model becomes
        // single-sided and the shapes that need it get faces for their backs.
        let (mut single, mut double) = (false, false);
        let mut check = |shape: &Shape| {
            single |= !shape.double_sided;
            double |= shape.double_sided;
        };
        self.nodes.iter().for_each(|n| n.shapes(&mut check));
        model.double_sided = double && !single;
        model.source = ModelSource::HytaleModel;
        let backs = single && !session.config.force_double_sided_on_everything;

        let animation = animation.and_then(|frame| Some((HytaleAnimation::of(frame.handler)?, frame.time)));
        // Models have 32 units per block and are centred on the origin.
        let root = Matrix::translate(Vec3::new(8.0, 0.0, 8.0)) * Matrix::scale(Vec3::new(0.5, 0.5, 0.5));
        self.nodes.iter().for_each(|n| n.add_faces(model, &root, animation, backs));
    }
}

/// Gives a model that was read from a `.blockymodel` file its texture. The files have the UVs in
/// pixels, so they depend on the size of the texture.
pub fn apply_texture(session: &Session, model: &mut Model, texture: &str) {
    let info = session.texture(texture).map(|file| session.texture_info(&file)).unwrap_or_default();
    let scale = |pixels: u32| 16.0 / if pixels == 0 { 32.0 } else { pixels as f32 };
    let (su, sv) = (scale(info.width), scale(info.height));
    for variable in SIDE_TEXTURES {
        model.add_texture(variable, texture);
    }
    for [u, v] in model.faces.iter_mut().flat_map(|f| &mut f.uvs) {
        *u *= su;
        *v = 16.0 - *v * sv;
    }
}

/// The model of an item or entity with its texture.
pub fn load_asset(session: &Session, asset: &ModelAsset) -> Option<Model> {
    let mut model = (*session.models.get(session, asset.model.as_deref()?, false)).clone();
    apply_texture(session, &mut model, asset.texture.as_deref().unwrap_or_default());
    Some(model)
}
