//! Collects what renderers draw, and the parts that models of entities are made of.

use super::classfile::Type;
use super::joml::{self, Matrix};
use super::names;
use super::value::{Native, Ref, Value};
use super::vm::{Result, Signature, Vm};
use std::rc::Rc;

/// The largest number of things that a block can consist of.
const MAX_DRAWINGS: usize = 20_000;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vertex {
    pub point: [f32; 3],
    /// Between 0 and 1, from the top left corner.
    pub uv: [f32; 2],
    /// Red, green and blue, one byte each.
    pub color: u32,
    /// Where the outside is. Not necessarily of length 1, and zero if it is not known.
    pub normal: [f32; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub enum Drawing {
    Quad {
        vertices: [Vertex; 4],
        /// The path of the file, for example `minecraft:textures/block/stone.png`.
        texture: Rc<str>,
        double_sided: bool,
    },
    /// A model file, moved by a matrix.
    Model(Rc<str>, Matrix),
    /// The usual model of a block.
    State(Ref, Matrix),
    /// The name of an item and the way it is held.
    Item(Rc<str>, Rc<str>, Matrix),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Texture {
    /// All textures of blocks. See [`Shapes::sprites`].
    Atlas,
    File(Rc<str>),
    /// Only colors, for example of light and of lines.
    None,
}

#[derive(Debug)]
pub struct RenderType {
    pub texture: Texture,
    pub double_sided: bool,
}

pub struct Buffer {
    pub kind: Rc<RenderType>,
    vertices: Vec<Vertex>,
}

impl Buffer {
    pub fn new(kind: Rc<RenderType>) -> Self {
        Self { kind, vertices: Vec::new() }
    }
}

#[derive(Clone)]
pub struct Cube {
    origin: [f32; 3],
    size: [f32; 3],
    /// How much larger it is than the texture says, in each direction.
    grow: [f32; 3],
    /// The upper left corner in the texture.
    offset: [f32; 2],
    mirror: bool,
    /// The size of the texture.
    texture: [f32; 2],
    /// A bit for each direction.
    faces: u8,
}

/// A cube that is being described.
#[derive(Clone, Default)]
pub struct CubeList {
    cubes: Vec<Cube>,
    offset: [f32; 2],
    mirror: bool,
}

/// A part of a model. Its place is in the fields of the object.
#[derive(Clone, Default)]
pub struct Part {
    pub cubes: Vec<Cube>,
    pub children: Vec<(Rc<str>, Ref)>,
    pose: [f32; 6],
}

#[derive(Default)]
pub struct Shapes {
    /// The textures that parts of the texture with all blocks were asked for. The first coordinate
    /// of a vertex says which one it is: each takes [`SPRITE_STEP`].
    pub sprites: Vec<Rc<str>>,
    pub drawings: Vec<Drawing>,
    /// Buffers that may still have vertices.
    buffers: Vec<Ref>,
    /// The descriptions of models by their names.
    pub layers: Vec<(Rc<str>, Value)>,
    /// What renderers needed but is not known.
    pub missing: Vec<String>,
}

const SPRITE_STEP: f32 = 4.0;
const WHITE: u32 = 0xff_ff_ff;

const POSE: [&str; 6] = ["x", "y", "z", "xRot", "yRot", "zRot"];
const SCALE: [&str; 3] = ["xScale", "yScale", "zScale"];

impl Cube {
    /// The corners of the sides with their places in the texture, in the same order as the game.
    fn sides(&self) -> Vec<[Vertex; 4]> {
        let mut from: [f32; 3] = std::array::from_fn(|i| self.origin[i] - self.grow[i]);
        let mut to: [f32; 3] = std::array::from_fn(|i| self.origin[i] + self.size[i] + self.grow[i]);
        if self.mirror {
            std::mem::swap(&mut from[0], &mut to[0]);
        }
        let [dx, dy, dz] = self.size;
        let [u, v] = self.offset;
        let corner = |x: bool, y: bool, z: bool| {
            [x, y, z].into_iter().enumerate().map(|(i, far)| if far { to[i] } else { from[i] } / 16.0)
        };
        let side = |corners: [(bool, bool, bool); 4], [u1, v1, u2, v2]: [f32; 4]| {
            let uvs = [[u2, v1], [u1, v1], [u1, v2], [u2, v2]];
            let mut vertices: [Vertex; 4] = std::array::from_fn(|i| {
                let (x, y, z) = corners[i];
                let mut point = [0.0; 3];
                point.iter_mut().zip(corner(x, y, z)).for_each(|(p, c)| *p = c);
                Vertex {
                    point,
                    uv: [uvs[i][0] / self.texture[0], uvs[i][1] / self.texture[1]],
                    color: WHITE,
                    normal: [0.0; 3],
                }
            });
            if self.mirror {
                vertices.reverse();
            }
            let normal = diagonal_normal(&vertices);
            vertices.iter_mut().for_each(|v| v.normal = normal);
            vertices
        };
        let (o, i) = (false, true);
        let sides = [
            side([(i, o, i), (o, o, i), (o, o, o), (i, o, o)], [u + dz, v, u + dz + dx, v + dz]),
            side([(i, i, o), (o, i, o), (o, i, i), (i, i, i)], [u + dz + dx, v + dz, u + dz + dx + dx, v]),
            side([(i, o, o), (o, o, o), (o, i, o), (i, i, o)], [u + dz, v + dz, u + dz + dx, v + dz + dy]),
            side(
                [(o, o, i), (i, o, i), (i, i, i), (o, i, i)],
                [u + dz * 2. + dx, v + dz, u + (dz + dx) * 2., v + dz + dy],
            ),
            side([(o, o, o), (o, o, i), (o, i, i), (o, i, o)], [u, v + dz, u + dz, v + dz + dy]),
            side([(i, o, i), (i, o, o), (i, i, o), (i, i, i)], [u + dz + dx, v + dz, u + dz * 2. + dx, v + dz + dy]),
        ];
        sides.into_iter().enumerate().filter(|(i, _)| self.faces & 1 << i != 0).map(|(_, side)| side).collect()
    }
}

impl Vm {
    // Matrices

    pub fn new_pose_stack(&mut self, matrix: Matrix) -> Value {
        let pose = self.new_pose(matrix);
        Value::Ref(self.create("com/mojang/blaze3d/vertex/PoseStack", Native::PoseStack(vec![pose])))
    }

    fn new_pose(&mut self, matrix: Matrix) -> Ref {
        let pose = self.create("com/mojang/blaze3d/vertex/PoseStack$Pose", Native::None);
        let matrix = self.create("org/joml/Matrix4f", Native::Matrix(matrix));
        self.set_game_field(pose, "pose", Value::Ref(matrix));
        pose
    }

    /// The matrix of a stack, one of its entries or a matrix itself.
    pub fn pose_of(&self, value: Value) -> Matrix {
        match (self.native(value), value.object()) {
            (Native::Matrix(matrix), _) => *matrix,
            (Native::PoseStack(poses), _) => poses.last().map_or(joml::IDENTITY, |p| self.pose_of(Value::Ref(*p))),
            (_, Some(pose)) => match self.game_field(pose, "pose") {
                Value::Null => joml::IDENTITY,
                matrix => self.matrix(matrix),
            },
            _ => joml::IDENTITY,
        }
    }

    fn change_pose(&mut self, value: Value, change: &Matrix) {
        let pose = match (self.native(value), value.object()) {
            (Native::PoseStack(poses), _) => poses.last().copied(),
            (_, pose) => pose,
        };
        let matrix = pose.and_then(|p| self.game_field(p, "pose").object());
        if let Some(Native::Matrix(matrix)) = matrix.map(|m| &mut self.object_mut(m).native) {
            *matrix = joml::multiply(matrix, change);
        }
    }

    fn pose_stack_method(&mut self, name: &str, this: Ref, args: &[Value]) -> Option<Value> {
        let value = Value::Ref(this);
        let number = |i: usize| args.get(i).copied().unwrap_or_default().float();
        match name {
            "pushPose" => {
                let copy = self.new_pose(self.pose_of(value));
                if let Native::PoseStack(poses) = &mut self.object_mut(this).native {
                    if poses.len() < 1000 {
                        poses.push(copy);
                    }
                }
            }
            "popPose" => {
                if let Native::PoseStack(poses) = &mut self.object_mut(this).native {
                    if poses.len() > 1 {
                        poses.pop();
                    }
                }
            }
            "last" => {
                let Native::PoseStack(poses) = self.native(value) else { return None };
                return poses.last().map(|p| Value::Ref(*p));
            }
            "clear" => return Some(Value::Int(1)),
            "setIdentity" => {
                let pose = self.new_pose(joml::IDENTITY);
                if let Some(last) = match &mut self.object_mut(this).native {
                    Native::PoseStack(poses) => poses.last_mut(),
                    _ => None,
                } {
                    *last = pose;
                }
            }
            "translate" if args.len() == 1 => self.change_pose(value, &joml::translation(self.point(args[0]))),
            "translate" => self.change_pose(value, &joml::translation([number(0), number(1), number(2)])),
            "scale" => self.change_pose(value, &joml::scaling([number(0), number(1), number(2)])),
            "mulPose" | "mulPoseMatrix" | "rotate" => {
                let first = args.first().copied()?;
                let change = match self.native(first) {
                    Native::Matrix(matrix) => *matrix,
                    _ => joml::rotation(self.vector(first)),
                };
                self.change_pose(value, &change);
            }
            "rotateAround" => {
                let [x, y, z] = [number(1), number(2), number(3)];
                self.change_pose(value, &joml::translation([x, y, z]));
                self.change_pose(value, &joml::rotation(self.vector(*args.first()?)));
                self.change_pose(value, &joml::translation([-x, -y, -z]));
            }
            _ => return None,
        }
        Some(Value::Null)
    }

    // Textures

    pub fn new_render_type(&mut self, texture: Texture, double_sided: bool) -> Value {
        let kind = Rc::new(RenderType { texture, double_sided });
        Value::Ref(self.create("net/minecraft/client/renderer/RenderType", Native::RenderType(kind)))
    }

    /// What a method of the class with all the ways to draw returns.
    fn render_type(&mut self, name: &str, args: &[Value]) -> Value {
        let texture = args.iter().find_map(|a| self.texture_in(*a, 5));
        let lower = name.to_ascii_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
        let texture = match texture {
            Some(texture) => self.texture_file(texture),
            None if has(&["solid", "cutout", "translucent", "tripwire", "smooth", "sheet"]) => Texture::Atlas,
            None => Texture::None,
        };
        // Two-sided unless the game hides the back.
        let has_culling = has(&["solid", "cull", "cutout", "translucent", "tripwire"]) && !has(&["nocull"]);
        let is_two_sided = has(&["entitytranslucent"]) && !has(&["cull"]) || has(&["emissive"]);
        self.new_render_type(texture, !has_culling || is_two_sided)
    }

    fn texture_file(&self, name: Rc<str>) -> Texture {
        if name.contains("textures/atlas/") {
            Texture::Atlas
        } else {
            Texture::File(name)
        }
    }

    /// Finds the name of a texture in the values that an object was created with.
    pub fn texture_in(&self, value: Value, depth: usize) -> Option<Rc<str>> {
        let object = value.object()?;
        match &self.object(object).native {
            Native::Id(namespace, path) if path.ends_with(".png") => return Some(format!("{namespace}:{path}").into()),
            Native::Optional(Some(inner)) => return self.texture_in(*inner, depth.checked_sub(1)?),
            Native::RenderType(kind) => match &kind.texture {
                Texture::File(name) => return Some(name.clone()),
                Texture::Atlas => return Some("minecraft:textures/atlas/blocks.png".into()),
                Texture::None => {}
            },
            _ => {}
        }
        let depth = depth.checked_sub(1)?;
        self.object(object).values().find_map(|v| self.texture_in(v, depth))
    }

    /// Part of the texture with all blocks. `name` has no folder and extension.
    pub fn new_sprite(&mut self, name: &str) -> Value {
        let index = self.shapes.sprites.iter().position(|s| **s == *name).unwrap_or_else(|| {
            self.shapes.sprites.push(name.into());
            self.shapes.sprites.len() - 1
        });
        Value::Ref(self.create("net/minecraft/client/renderer/texture/TextureAtlasSprite", Native::Sprite(index)))
    }

    fn sprite_method(&mut self, index: usize, name: &str, args: &[Value]) -> Option<Value> {
        let start = index as f32 * SPRITE_STEP;
        // Older versions count to 16.
        let place = |vm: &Self| {
            args.first().map_or(0.0, |a| match a {
                Value::Double(v) => *v as f32 / 16.0,
                v => vm.unboxed(*v).float(),
            })
        };
        Some(match name {
            "getU0" => Value::Float(start),
            "getU1" => Value::Float(start + 1.0),
            "getV0" => Value::Float(0.0),
            "getV1" => Value::Float(1.0),
            "getU" => Value::Float(start + place(self)),
            "getV" => Value::Float(place(self)),
            "contents" => {
                let sprite = self.shapes.sprites.get(index)?.clone();
                let contents = self.create("net/minecraft/client/renderer/texture/SpriteContents", Native::None);
                let name = self.new_id(&sprite);
                self.set_game_field(contents, "name", name);
                Value::Ref(contents)
            }
            "atlasLocation" => self.new_id("minecraft:textures/atlas/blocks.png"),
            "wrap" => args.first().copied()?,
            _ => return None,
        })
    }

    // Vertices

    pub fn new_buffer(&mut self, kind: Rc<RenderType>) -> Value {
        let buffer = self.create("com/mojang/blaze3d/vertex/VertexConsumer", Native::Buffer(Buffer::new(kind)));
        self.shapes.buffers.push(buffer);
        Value::Ref(buffer)
    }

    fn buffer_method(&mut self, name: &str, this: Ref, args: &[Value]) -> Option<Value> {
        let number = |i: usize| args.get(i).copied().unwrap_or_default();
        match name {
            "addVertex" | "vertex" => {
                let (matrix, rest) = match args {
                    [first @ Value::Ref(_), rest @ ..] if !matches!(rest, []) => (self.pose_of(*first), rest),
                    _ => (joml::IDENTITY, args),
                };
                let point = match rest {
                    [point @ Value::Ref(_), ..] => self.point(*point),
                    [x, y, z, ..] => [x.float(), y.float(), z.float()],
                    _ => return None,
                };
                let mut vertex = Vertex {
                    point: joml::transform_point(&matrix, point),
                    uv: [0.0; 2],
                    color: WHITE,
                    normal: [0.0; 3],
                };
                match rest {
                    // Position, color, texture, overlay, light and normal at once.
                    [_, _, _, color, u, v, _, _, nx, ny, nz] => {
                        vertex.normal = [nx.float(), ny.float(), nz.float()];
                        vertex.color = color.int() as u32 & 0xff_ff_ff;
                        vertex.uv = [u.float(), v.float()];
                    }
                    [_, _, _, r, g, b, _, u, v, ..] => {
                        vertex.color = pack_color([r.float(), g.float(), b.float()]);
                        vertex.uv = [u.float(), v.float()];
                    }
                    _ => {}
                }
                self.flush(this, false);
                if let Native::Buffer(buffer) = &mut self.object_mut(this).native {
                    buffer.vertices.push(vertex);
                }
            }
            "setColor" | "color" | "setWhiteAlpha" | "setUv" | "uv" => {
                let color = match args {
                    _ if name == "setWhiteAlpha" => 0xff_ff_ff,
                    [color] => color.int() as u32 & 0xff_ff_ff,
                    [Value::Float(r), Value::Float(g), Value::Float(b), ..] => pack_color([*r, *g, *b]),
                    [r, g, b, ..] => {
                        (r.int() as u32 & 0xff) << 16 | (g.int() as u32 & 0xff) << 8 | (b.int() as u32 & 0xff)
                    }
                    _ => 0xff_ff_ff,
                };
                let Native::Buffer(buffer) = &mut self.object_mut(this).native else { return None };
                let vertex = buffer.vertices.last_mut()?;
                if name.ends_with(['v']) {
                    vertex.uv = [number(0).float(), number(1).float()];
                } else {
                    vertex.color = color;
                }
            }
            "endVertex" => return Some(Value::Null),
            "setNormal" | "normal" => {
                let (matrix, rest) = match args {
                    [first @ Value::Ref(_), rest @ ..] => (self.pose_of(*first), rest),
                    _ => (joml::IDENTITY, args),
                };
                let [x, y, z] = rest else { return Some(Value::Ref(this)) };
                let [x, y, z, _] = joml::transform(&matrix, [x.float(), y.float(), z.float(), 0.0]);
                let Native::Buffer(buffer) = &mut self.object_mut(this).native else { return None };
                buffer.vertices.last_mut()?.normal = [x, y, z];
            }
            "setLight" | "setOverlay" | "setUv1" | "setUv2" | "uv2" | "overlayCoords" => {}
            _ => return None,
        }
        Some(Value::Ref(this))
    }

    /// Draws a quad when all its corners are there. `is_last` is for the end of the drawing.
    fn flush(&mut self, buffer: Ref, is_last: bool) {
        let Native::Buffer(content) = &mut self.object_mut(buffer).native else { return };
        let vertices = match <[Vertex; 4]>::try_from(&content.vertices[..]) {
            Ok(vertices) => vertices,
            Err(_) => {
                if is_last {
                    content.vertices.clear();
                }
                return;
            }
        };
        content.vertices.clear();
        let kind = content.kind.clone();
        self.draw_quad(vertices, &kind);
    }

    fn draw_quad(&mut self, mut vertices: [Vertex; 4], kind: &RenderType) {
        let texture = match &kind.texture {
            Texture::File(name) => name.clone(),
            Texture::Atlas => {
                let average = vertices.iter().map(|v| v.uv[0]).sum::<f32>() / 4.0;
                let index = (average / SPRITE_STEP + 0.25).floor().max(0.0);
                let Some(sprite) = self.shapes.sprites.get(index as usize) else { return };
                vertices.iter_mut().for_each(|v| v.uv[0] -= index * SPRITE_STEP);
                sprite_file(sprite).into()
            }
            Texture::None => return,
        };
        self.draw(Drawing::Quad { vertices, texture, double_sided: kind.double_sided });
    }

    pub fn draw(&mut self, drawing: Drawing) {
        if self.shapes.drawings.len() < MAX_DRAWINGS {
            self.shapes.drawings.push(drawing);
        }
    }

    /// Everything that was drawn since the last time.
    pub fn take_drawings(&mut self) -> Vec<Drawing> {
        for buffer in std::mem::take(&mut self.shapes.buffers) {
            self.flush(buffer, true);
        }
        std::mem::take(&mut self.shapes.drawings)
    }

    // Parts of models

    fn new_part(&mut self, part: Part) -> Ref {
        let pose = part.pose;
        let object = self.create("net/minecraft/client/model/geom/ModelPart", Native::Part(part));
        self.set_pose(object, pose);
        for name in SCALE {
            self.set_game_field(object, name, Value::Float(1.0));
        }
        self.set_game_field(object, "visible", Value::Int(1));
        object
    }

    fn set_pose(&mut self, object: Ref, pose: [f32; 6]) {
        for (name, value) in POSE.into_iter().zip(pose) {
            self.set_game_field(object, name, Value::Float(value));
        }
    }

    fn pose(&self, value: Value) -> [f32; 6] {
        POSE.map(|name| value.object().map_or(0.0, |v| self.game_field(v, name).float()))
    }

    pub fn new_pose_object(&mut self, pose: [f32; 6]) -> Value {
        let object = self.create("net/minecraft/client/model/geom/PartPose", Native::None);
        self.set_pose(object, pose);
        Value::Ref(object)
    }

    /// The model with a name. Notes it if there is none.
    pub fn bake_layer(&mut self, location: Value) -> Result<Value> {
        let name = self.layer_name(location);
        let provider = self.shapes.layers.iter().rev().find(|(n, _)| *n == name).map(|(_, p)| *p);
        let layer = match provider {
            Some(provider) => self.call_function(provider, &[])?,
            None => match super::vanilla_models::layer(self, &name) {
                Some(layer) => layer,
                None => {
                    self.shapes.missing.push(format!("the model {name}"));
                    Value::Ref(self.new_part(Part::default()))
                }
            },
        };
        Ok(self.bake_root(layer))
    }

    pub fn layer_name(&mut self, location: Value) -> Rc<str> {
        let Some(location) = location.object() else { return "".into() };
        let [model, layer] = ["model", "layer"].map(|f| self.game_field(location, f));
        let layer = self.as_text(layer).unwrap_or_else(|| "main".into());
        match self.native(model) {
            Native::Id(namespace, path) => format!("{namespace}:{path}#{layer}").into(),
            _ => "".into(),
        }
    }

    pub fn bake_root(&mut self, layer: Value) -> Value {
        match self.native(layer) {
            Native::Layer(root, size) => {
                let (root, size) = (*root, *size);
                Value::Ref(self.copy_part(root, size, 0))
            }
            Native::Part(_) => layer,
            _ => Value::Ref(self.new_part(Part::default())),
        }
    }

    fn copy_part(&mut self, part: Ref, size: [f32; 2], depth: usize) -> Ref {
        let mut copy = match &self.object(part).native {
            Native::Part(part) => part.clone(),
            _ => Part::default(),
        };
        // Parts cannot be inside of themselves in the game, but a broken mod could try it.
        if depth > 64 {
            copy.children.clear();
        }
        for cube in &mut copy.cubes {
            cube.texture = [cube.texture[0] * size[0], cube.texture[1] * size[1]];
        }
        for (_, child) in &mut copy.children {
            *child = self.copy_part(*child, size, depth + 1);
        }
        self.new_part(copy)
    }

    /// The matrix of a part relative to the one around it.
    fn part_matrix(&self, part: Ref) -> Matrix {
        let [x, y, z, rx, ry, rz] = self.pose(Value::Ref(part));
        let place = joml::translation([x / 16.0, y / 16.0, z / 16.0]);
        let turned = joml::rotation(joml::euler("ZYX", &[rz.into(), ry.into(), rx.into()]));
        let scale = joml::scaling(SCALE.map(|name| self.game_field(part, name).float()));
        joml::multiply(&joml::multiply(&place, &turned), &scale)
    }

    fn draw_part(&mut self, part: Ref, matrix: &Matrix, kind: &RenderType, color: u32, depth: usize) {
        if self.game_field(part, "visible").int() == 0 || depth > 64 {
            return;
        }
        let matrix = joml::multiply(matrix, &self.part_matrix(part));
        let Native::Part(content) = &self.object(part).native else { return };
        let children = content.children.clone();
        if self.game_field(part, "skipDraw").int() == 0 {
            for mut side in content.cubes.iter().flat_map(Cube::sides).collect::<Vec<_>>() {
                for vertex in &mut side {
                    vertex.point = joml::transform_point(&matrix, vertex.point);
                    let [x, y, z] = vertex.normal;
                    let [x, y, z, _] = joml::transform(&matrix, [x, y, z, 0.0]);
                    vertex.normal = [x, y, z];
                    vertex.color = color;
                }
                self.draw_quad(side, kind);
            }
        }
        for (_, child) in children {
            self.draw_part(child, &matrix, kind, color, depth + 1);
        }
    }

    fn all_parts(&self, part: Ref, out: &mut Vec<Value>) {
        if let Native::Part(content) = &self.object(part).native {
            if out.len() < 10_000 {
                out.push(Value::Ref(part));
                content.children.iter().for_each(|(_, child)| self.all_parts(*child, out));
            }
        }
    }

    fn child(&self, part: Ref, name: &str) -> Option<Ref> {
        let Native::Part(content) = &self.object(part).native else { return None };
        content.children.iter().find(|(n, _)| **n == *name).map(|(_, child)| *child)
    }

    pub fn add_part(&mut self, parent: Ref, name: &str, cubes: Value, pose: Value) -> Ref {
        let mut part = Part { pose: self.pose(pose), ..Part::default() };
        match self.native(cubes) {
            Native::Cubes(list) => part.cubes.clone_from(&list.cubes),
            Native::Part(other) => part = other.clone(),
            _ => {}
        }
        if let Some(Native::Part(old)) = self.child(parent, name).map(|c| &self.object(c).native) {
            part.children.clone_from(&old.children);
        }
        let child = self.new_part(part);
        if let Native::Part(content) = &mut self.object_mut(parent).native {
            content.children.retain(|(n, _)| **n != *name);
            content.children.push((name.into(), child));
        }
        child
    }

    /// A list with one cube. `place` has its origin and size.
    pub fn new_cube(&mut self, offset: [f32; 2], place: [f32; 6], grow: f32, mirror: bool) -> Value {
        let [x, y, z, dx, dy, dz] = place;
        let cube = Cube {
            origin: [x, y, z],
            size: [dx, dy, dz],
            grow: [grow; 3],
            offset,
            mirror,
            texture: [1.0; 2],
            faces: 0x3f,
        };
        let list = CubeList { cubes: vec![cube], ..CubeList::default() };
        Value::Ref(self.create("net/minecraft/client/model/geom/builders/CubeListBuilder", Native::Cubes(list)))
    }

    pub(super) fn part_method(&mut self, name: &str, this: Ref, args: &[Value]) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        Ok(Some(match name {
            "getChild" | "getChildPart" => {
                let wanted = self.as_text(arg(0)).unwrap_or_default();
                match self.child(this, &wanted) {
                    Some(child) => Value::Ref(child),
                    None => {
                        self.shapes.missing.push(format!("the part {wanted}"));
                        return Err(self.throw("java/util/NoSuchElementException"));
                    }
                }
            }
            "hasChild" => {
                let wanted = self.as_text(arg(0)).unwrap_or_default();
                self.child(this, &wanted).is_some().into()
            }
            "addOrReplaceChild" => {
                let wanted = self.as_text(arg(0)).unwrap_or_default();
                Value::Ref(self.add_part(this, &wanted, arg(1), arg(2)))
            }
            "clearChild" => self.child(this, &self.as_text(arg(0)).unwrap_or_default()).into(),
            "getRoot" | "root" => Value::Ref(this),
            "bake" => Value::Ref(self.copy_part(this, [arg(0).float(), arg(1).float()], 0)),
            "render" => {
                let matrix = self.pose_of(arg(0));
                let kind = match self.native(arg(1)) {
                    Native::Buffer(buffer) => buffer.kind.clone(),
                    _ => return Ok(Some(Value::Null)),
                };
                let color = match args.get(4..).unwrap_or_default() {
                    [color] => color.int() as u32 & 0xff_ff_ff,
                    [r, g, b, ..] => pack_color([r.float(), g.float(), b.float()]),
                    _ => 0xff_ff_ff,
                };
                self.draw_part(this, &matrix, &kind, color, 0);
                Value::Null
            }
            "translateAndRotate" => {
                let matrix = self.part_matrix(this);
                self.change_pose(arg(0), &matrix);
                Value::Null
            }
            "setPos" | "setRotation" | "setInitialPose" | "loadPose" | "resetPose" | "copyFrom" | "offsetPos"
            | "offsetRotation" | "offsetScale" => {
                let initial = match &self.object(this).native {
                    Native::Part(part) => part.pose,
                    _ => [0.0; 6],
                };
                let mut pose = self.pose(Value::Ref(this));
                let numbers = [arg(0).float(), arg(1).float(), arg(2).float()];
                match name {
                    "setPos" => pose[..3].copy_from_slice(&numbers),
                    "setRotation" => pose[3..].copy_from_slice(&numbers),
                    "loadPose" | "copyFrom" => pose = self.pose(arg(0)),
                    "resetPose" => pose = initial,
                    "offsetPos" => pose.iter_mut().zip(self.point(arg(0))).for_each(|(p, o)| *p += o),
                    "offsetRotation" => pose[3..].iter_mut().zip(self.point(arg(0))).for_each(|(p, o)| *p += o),
                    "offsetScale" => {
                        for (field, offset) in SCALE.into_iter().zip(self.point(arg(0))) {
                            let value = self.game_field(this, field).float() + offset;
                            self.set_game_field(this, field, Value::Float(value));
                        }
                    }
                    _ => {
                        let new = self.pose(arg(0));
                        if let Native::Part(part) = &mut self.object_mut(this).native {
                            part.pose = new;
                        }
                    }
                }
                self.set_pose(this, pose);
                Value::Null
            }
            "storePose" => self.new_pose_object(self.pose(Value::Ref(this))),
            "getInitialPose" => {
                let Native::Part(part) = &self.object(this).native else { return Ok(None) };
                self.new_pose_object(part.pose)
            }
            "getAllParts" => {
                let mut parts = Vec::new();
                self.all_parts(this, &mut parts);
                self.list(parts)
            }
            "isEmpty" => matches!(&self.object(this).native, Native::Part(part) if part.cubes.is_empty()).into(),
            _ => return Ok(None),
        }))
    }

    fn cubes_method(&mut self, name: &str, signature: &Signature, this: Ref, args: &[Value]) -> Option<Value> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        let Native::Cubes(list) = &self.object(this).native else { return None };
        let mut list = list.clone();
        match name {
            "texOffs" => list.offset = [arg(0).float(), arg(1).float()],
            "mirror" => list.mirror = args.first().is_none_or(|a| a.int() != 0),
            "addBox" => {
                let is_named = matches!(arg(0), Value::Ref(_) | Value::Null);
                let values = if is_named { args.get(1..)? } else { args };
                let mut cube = Cube {
                    origin: std::array::from_fn(|i| values.get(i).map_or(0.0, |v| v.float())),
                    size: std::array::from_fn(|i| values.get(i + 3).map_or(0.0, |v| v.float())),
                    grow: [0.0; 3],
                    offset: list.offset,
                    mirror: list.mirror,
                    texture: [1.0, 1.0],
                    faces: 0x3f,
                };
                let mut rest = values.get(6..).unwrap_or_default();
                let is_mirror = signature.parameters.last().is_some_and(|p| **p == *"Z");
                if let [first @ Value::Ref(object), others @ ..] = rest {
                    if matches!(self.object(*object).native, Native::Set(_)) {
                        let sides = self.items(*first);
                        let bit =
                            |side: Value| 1 << side.object().map_or(0, |s| self.game_field(s, "ordinal").int() & 7);
                        cube.faces = sides.into_iter().fold(0, |bits, side| bits | bit(side));
                    } else {
                        cube.grow = ["growX", "growY", "growZ"].map(|f| self.game_field(*object, f).float());
                    }
                    rest = others;
                }
                match rest {
                    [mirror] if is_mirror => cube.mirror = mirror.int() != 0,
                    [u @ Value::Int(_), v @ Value::Int(_)] => {
                        list.offset = [u.float(), v.float()];
                        cube.offset = list.offset;
                    }
                    [u, v] => cube.texture = [u.float(), v.float()],
                    _ => {}
                }
                list.cubes.push(cube);
            }
            _ => return None,
        }
        self.object_mut(this).native = Native::Cubes(list);
        Some(Value::Ref(this))
    }

    // Everything together

    pub(super) fn shapes_static(&mut self, class: &str, name: &str, args: &[Value]) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        let number = |i: usize| arg(i).float();
        Ok(Some(match (class, name) {
            ("CubeListBuilder", "create") => Value::Ref(self.create(
                "net/minecraft/client/model/geom/builders/CubeListBuilder",
                Native::Cubes(CubeList::default()),
            )),
            ("PartPose", "offset") => self.new_pose_object([number(0), number(1), number(2), 0.0, 0.0, 0.0]),
            ("PartPose", "rotation") => self.new_pose_object([0.0, 0.0, 0.0, number(0), number(1), number(2)]),
            ("PartPose", "offsetAndRotation") => self.new_pose_object(std::array::from_fn(number)),
            ("LayerDefinition", "create") => {
                let Some(root) = arg(0).object() else { return Ok(None) };
                let layer = Native::Layer(root, [number(1), number(2)]);
                Value::Ref(self.create("net/minecraft/client/model/geom/builders/LayerDefinition", layer))
            }
            ("RenderType" | "Sheets" | "RenderTypes" | "ItemBlockRenderTypes", _)
                if !matches!(name, "createBannerMaterial" | "createSignMaterial" | "chooseMaterial")
                    && !name.ends_with("Material") =>
            {
                match name {
                    // The texture is always the one with all blocks.
                    "getRenderType"
                    | "getChunkRenderType"
                    | "getMovingBlockRenderType"
                    | "bannerSheet"
                    | "shieldSheet"
                    | "bedSheet"
                    | "chestSheet"
                    | "signSheet"
                    | "hangingSignSheet" => self.new_render_type(Texture::Atlas, false),
                    _ => self.render_type(name, args),
                }
            }
            _ => return Ok(None),
        }))
    }

    pub(super) fn shapes_construct(&mut self, class: &str, this: Ref, args: &[Value]) -> Option<()> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        match class {
            "PoseStack" => {
                let pose = self.new_pose(joml::IDENTITY);
                self.object_mut(this).native = Native::PoseStack(vec![pose]);
            }
            "MeshDefinition" => self.object_mut(this).native = Native::Part(Part::default()),
            "CubeDeformation" => {
                let grow = if args.len() == 3 { [arg(0), arg(1), arg(2)] } else { [arg(0); 3] };
                for (field, value) in ["growX", "growY", "growZ"].into_iter().zip(grow) {
                    self.set_game_field(this, field, value);
                }
            }
            "ModelLayerLocation" => {
                self.set_game_field(this, "model", arg(0));
                self.set_game_field(this, "layer", arg(1));
            }
            "Material" => {
                self.set_game_field(this, "atlasLocation", arg(0));
                self.set_game_field(this, "texture", arg(1));
            }
            // Old names of the constructor take the texture as argument, too.
            _ => return None,
        }
        Some(())
    }

    pub(super) fn shapes_method(
        &mut self,
        class: &str,
        name: &str,
        signature: &Signature,
        this: Ref,
        args: &[Value],
    ) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        let found = match &self.object(this).native {
            Native::PoseStack(_) => self.pose_stack_method(name, this, args),
            Native::Buffer(_) => self.buffer_method(name, this, args),
            Native::Part(_) => return self.part_method(name, this, args),
            Native::Cubes(_) => self.cubes_method(name, signature, this, args),
            Native::Layer(..) if name == "bakeRoot" => Some(self.bake_root(Value::Ref(this))),
            Native::Sprite(index) => {
                let index = *index;
                self.sprite_method(index, name, args)
            }
            _ => None,
        };
        if found.is_some() {
            return Ok(found);
        }
        Ok(Some(match (class, name) {
            ("PoseStack$Pose", "translate" | "scale" | "rotate" | "mulPose") => {
                let numbers = [arg(0).float(), arg(1).float(), arg(2).float()];
                let change = match name {
                    "translate" => joml::translation(numbers),
                    "scale" => joml::scaling(numbers),
                    _ => match self.native(arg(0)) {
                        Native::Matrix(matrix) => *matrix,
                        _ => joml::rotation(self.vector(arg(0))),
                    },
                };
                self.change_pose(Value::Ref(this), &change);
                Value::Null
            }
            ("PoseStack$Pose", "pose") => self.game_field(this, "pose"),
            ("PoseStack$Pose", "normal") => {
                let matrix = self.pose_of(Value::Ref(this));
                Value::Ref(self.create("org/joml/Matrix3f", Native::Matrix(matrix)))
            }
            ("PoseStack$Pose", "copy") => Value::Ref(self.new_pose(self.pose_of(Value::Ref(this)))),
            ("CubeDeformation", "extend") => {
                let grow = if args.len() == 3 { [arg(0), arg(1), arg(2)] } else { [arg(0); 3] };
                let object = self.create("net/minecraft/client/model/geom/builders/CubeDeformation", Native::None);
                for (field, value) in ["growX", "growY", "growZ"].into_iter().zip(grow) {
                    let sum = self.game_field(this, field).float() + value.float();
                    self.set_game_field(object, field, Value::Float(sum));
                }
                Value::Ref(object)
            }
            // Methods of all sources of buffers, also those of mods.
            (_, "getBuffer") if matches!(signature.result(), Type::Class(c) if names::class(c) == "VertexConsumer") => {
                match self.native(arg(0)) {
                    Native::RenderType(kind) => {
                        let kind = kind.clone();
                        self.new_buffer(kind)
                    }
                    _ => {
                        let texture = self.texture_in(arg(0), 5);
                        let texture = texture.map_or(Texture::None, |t| self.texture_file(t));
                        self.new_buffer(Rc::new(RenderType { texture, double_sided: true }))
                    }
                }
            }
            ("Material", "buffer") => {
                let texture = match self.native(self.game_field(this, "texture")) {
                    Native::Id(namespace, path) => sprite_file(&format!("{namespace}:{path}")),
                    _ => return Ok(None),
                };
                self.new_buffer(Rc::new(RenderType { texture: Texture::File(texture.into()), double_sided: true }))
            }
            ("Material", "sprite") => {
                let name = self.game_field(this, "texture");
                let name = self.display(name, Type::Class("java/lang/Object"))?;
                self.new_sprite(&name)
            }
            _ => return Ok(None),
        }))
    }
}

fn diagonal_normal(vertices: &[Vertex; 4]) -> [f32; 3] {
    let along =
        |a: usize, b: usize| -> [f32; 3] { std::array::from_fn(|i| vertices[b].point[i] - vertices[a].point[i]) };
    let ([ax, ay, az], [bx, by, bz]) = (along(0, 2), along(1, 3));
    [ay * bz - az * by, az * bx - ax * bz, ax * by - ay * bx]
}

/// The file with a texture of a block.
fn sprite_file(name: &str) -> String {
    let (namespace, path) = name.split_once(':').unwrap_or(("minecraft", name));
    format!("{namespace}:textures/{path}.png")
}

fn pack_color(color: [f32; 3]) -> u32 {
    color.iter().fold(0, |res, c| res << 8 | (c * 255.0).round().clamp(0.0, 255.0) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cubes_have_the_texture_of_the_game() {
        let mut cube = Cube {
            origin: [0.0; 3],
            size: [16.0, 32.0, 8.0],
            grow: [0.0; 3],
            offset: [0.0; 2],
            mirror: false,
            texture: [64.0, 64.0],
            faces: 0x3f,
        };
        let sides = cube.sides();
        assert_eq!(sides.len(), 6);
        // The side to the north shows the part of the texture after the one to the east.
        assert_eq!(sides[2][0].point, [1.0, 0.0, 0.0]);
        assert_eq!(sides[2][0].uv, [24.0 / 64.0, 8.0 / 64.0]);
        assert_eq!(sides[2][1].uv, [8.0 / 64.0, 8.0 / 64.0]);
        assert_eq!(sides[2][2].uv, [8.0 / 64.0, 40.0 / 64.0]);
        cube.faces = 1 << 2;
        cube.mirror = true;
        let sides = cube.sides();
        assert_eq!(sides.len(), 1);
        assert_eq!(sides[0][3].point, [0.0, 0.0, 0.0]);
        assert_eq!(sides[0][3].uv, [24.0 / 64.0, 8.0 / 64.0]);
    }

    #[test]
    fn finds_the_files_of_sprites() {
        assert_eq!(sprite_file("mod:block/a"), "mod:textures/block/a.png");
        assert_eq!(sprite_file("block/a"), "minecraft:textures/block/a.png");
        assert_eq!(pack_color([1.0, 0.0, 0.5]), 0xff_00_80);
    }
}
