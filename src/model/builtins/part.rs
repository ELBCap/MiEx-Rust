//! The tree of elements, textures, loops and transformations that a definition consists of.

use super::definition::{Compiler, Definition};
use super::generators::{Arguments, Generator};
use crate::color::Color;
use crate::expression::{Code, Env, Error, SyntaxError, Value as Computed};
use crate::math::{Matrix, Vec3};
use crate::model::{Direction, FaceData, Model, ModelFace, ShadingMode, TexId};
use crate::util::json::{json, Object, ObjectExt, Value};
use crate::util::log;

const MAX_ITERATIONS: usize = 10000;

pub(super) enum Part {
    Group(Vec<Part>),
    Object(Box<ObjectPart>),
}

impl Default for Part {
    fn default() -> Self {
        Self::Group(Vec::new())
    }
}

#[derive(Default)]
pub(super) struct ObjectPart {
    condition: Option<Code>,
    loop_init: Option<Code>,
    loop_condition: Option<Code>,
    loop_increment: Option<Code>,
    variables: Vec<Code>,
    generators: Vec<GeneratorPart>,
    elements: Vec<Element>,
    meshes: Vec<Mesh>,
    textures: Vec<(String, Code)>,
    children: Option<Part>,
    transformations: Vec<Transformation>,
}

/// Faces with any shape. All values are plain numbers, because these are made by programs.
struct Mesh {
    texture: TexId,
    double_sided: bool,
    color: Option<Color>,
    faces: Vec<ModelFace>,
}

enum GeneratorPart {
    BuiltIn(Generator, Arguments),
    /// A generator of the definition itself, with the variables to set for it.
    Own(usize, Vec<(u16, Code)>),
}

/// A box.
struct Element {
    from: Vec<Code>,
    to: Vec<Code>,
    entity_uv: Vec<Code>,
    rotation: Option<ElementRotation>,
    look: Look,
    faces: Vec<(Direction, Look)>,
}

struct ElementRotation {
    axis: String,
    origin: Vec<Code>,
    angle: Option<Code>,
    rescale: bool,
}

/// How a face looks. What a face leaves out comes from its element.
#[derive(Default)]
struct Look {
    uv: Vec<Code>,
    texture: Option<Code>,
    shading: Option<Code>,
    tint_color: Option<Code>,
    tint_index: Option<Code>,
    rotation: Option<Code>,
    free_rotation: bool,
}

#[derive(Default)]
struct Transformation {
    translate: Vec<Code>,
    rotate: Vec<Code>,
    /// Rotate like the blockstate files of Minecraft do: around the centre, without Z.
    block_rotation: bool,
    uv_lock: bool,
    quaternion: Vec<Code>,
    axis_angle: Vec<Code>,
    scale: Vec<Code>,
    pivot: Vec<Code>,
    /// By rows. Applied after everything else.
    matrix: Option<Matrix>,
}

/// Runs the codes of a vector. If it is too short, its last number is repeated.
fn numbers<'a, const N: usize>(env: &mut Env<'a>, codes: &'a [Code], default: [f32; N]) -> Result<[f32; N], Error> {
    let mut res = default;
    let mut last = None;
    for (i, value) in res.iter_mut().enumerate() {
        if let Some(code) = codes.get(i) {
            last = Some(env.run(code)?.as_float()?);
        }
        *value = last.unwrap_or(*value);
    }
    Ok(res)
}

/// Reads a colour written as an array. Everything else is no colour.
pub(super) fn array_color(value: &Computed) -> Result<Option<Color>, Error> {
    if !value.is_container() {
        return Ok(None);
    }
    let channels = value.children();
    let channel = |name| channels.get(name).map_or(Ok(0.0), Computed::as_float);
    Ok(Some(Color::rgb(channel("0")?, channel("1")?, channel("2")?)))
}

impl Part {
    /// Everything that is neither an array nor an object is ignored.
    pub fn compile(data: &Value, compiler: &mut Compiler) -> Result<Self, SyntaxError> {
        Ok(match data {
            Value::Array(parts) => Self::Group(parts.iter().map(|p| Self::compile(p, compiler)).collect::<Result<_, _>>()?),
            Value::Object(object) => Self::Object(Box::new(ObjectPart::compile(object, compiler)?)),
            _ => Self::default(),
        })
    }

    pub fn build<'a>(&'a self, definition: &'a Definition, env: &mut Env<'a>, model: &mut Model) -> Result<(), Error> {
        match self {
            Self::Group(parts) => parts.iter().try_for_each(|part| part.build(definition, env, model)),
            Self::Object(part) => part.build(definition, env, model),
        }
    }
}

impl ObjectPart {
    fn compile(data: &Object, compiler: &mut Compiler) -> Result<Self, SyntaxError> {
        let variables = match data.field("variables") {
            Some(Value::Array(_)) => compiler.list(data, "variables")?,
            _ => compiler.optional(data, "variables")?.into_iter().collect(),
        };
        let mut res = Self {
            condition: compiler.optional(data, "condition")?,
            loop_init: compiler.optional(data, "loopInit")?,
            loop_condition: compiler.optional(data, "loopCondition")?,
            loop_increment: compiler.optional(data, "loopIncrement")?,
            variables,
            ..Self::default()
        };
        for (name, code) in data.get_object("textures").into_iter().flatten() {
            let name = if name.starts_with('#') { name.clone() } else { format!("#{name}") };
            res.textures.push((name, compiler.code(code)?));
        }
        if let Some(generators) = data.field("generators") {
            res.add_generators(generators, compiler)?;
        }
        for element in data.get_array("elements").into_iter().flatten().filter_map(Value::as_object) {
            res.elements.push(Element::compile(element, compiler)?);
        }
        res.meshes = data.get_array("meshes").into_iter().flatten().filter_map(Mesh::parse).collect();
        res.children = data.field("children").map(|c| Part::compile(c, compiler)).transpose()?;
        if let Some(transform) = data.field("transform") {
            Transformation::compile(transform, compiler, &mut res.transformations)?;
        }
        Ok(res)
    }

    fn add_generators(&mut self, data: &Value, compiler: &mut Compiler) -> Result<(), SyntaxError> {
        match data {
            Value::Array(generators) => generators.iter().try_for_each(|g| self.add_generators(g, compiler))?,
            Value::Object(object) => self.generators.extend(GeneratorPart::compile(object, compiler)?),
            _ => {}
        }
        Ok(())
    }

    fn build<'a>(&'a self, definition: &'a Definition, env: &mut Env<'a>, model: &mut Model) -> Result<(), Error> {
        let start = model.faces.len();
        if let Some(condition) = &self.condition {
            if !env.run(condition)?.as_bool()? {
                return Ok(());
            }
        }
        if let Some(init) = &self.loop_init {
            env.run(init)?;
        }
        if let Some(condition) = &self.loop_condition {
            let mut iterations = 0;
            while env.run(condition)?.as_bool()? {
                self.build_once(definition, env, model)?;
                if let Some(increment) = &self.loop_increment {
                    env.run(increment)?;
                }
                iterations += 1;
                if iterations > MAX_ITERATIONS {
                    return Err(format!("a loop runs more than {MAX_ITERATIONS} times").into());
                }
            }
        } else {
            self.build_once(definition, env, model)?;
        }
        self.transformations.iter().try_for_each(|t| t.apply(env, &mut model.faces[start..]))
    }

    fn build_once<'a>(&'a self, definition: &'a Definition, env: &mut Env<'a>, model: &mut Model) -> Result<(), Error> {
        for variable in &self.variables {
            env.run(variable)?;
        }
        for generator in &self.generators {
            generator.build(definition, env, model)?;
        }
        for element in &self.elements {
            element.build(env, model)?;
        }
        self.meshes.iter().for_each(|mesh| mesh.build(model));
        for (name, code) in &self.textures {
            let texture = env.run(code)?.as_text()?;
            model.add_texture(name, &texture);
        }
        self.children.iter().try_for_each(|c| c.build(definition, env, model))
    }
}

impl Mesh {
    /// `points` has the corners of all faces, `uvs` their places in the texture (between 0 and 16,
    /// from the top left).
    fn parse(data: &Value) -> Option<Self> {
        let floats = |name: &str| -> Vec<f32> {
            data.get_array(name).into_iter().flatten().filter_map(Value::as_f64).map(|v| v as f32).collect()
        };
        let texture = TexId::new(&format!("#{}", data.get_text("texture")?));
        let double_sided = data.get_bool("doubleSided").unwrap_or(false);
        let color = match floats("color")[..] {
            [r, g, b] => Some(Color::rgb(r, g, b)),
            _ => None,
        };
        let (points, uvs) = (floats("points"), floats("uvs"));
        let faces = points.chunks_exact(12).zip(uvs.chunks_exact(8)).map(|(p, uv)| {
            let points = std::array::from_fn(|i| std::array::from_fn(|k| p[i * 3 + k]));
            let uvs = std::array::from_fn(|i| [uv[i * 2], 16.0 - uv[i * 2 + 1]]);
            let mut face =
                ModelFace::from_points(points, uvs, texture, -1, Direction::Up, double_sided, ShadingMode::Standard);
            face.calculate_occlusion();
            face
        });
        Some(Self { texture, double_sided, color, faces: faces.collect() })
    }

    fn build(&self, model: &mut Model) {
        model.add_texture(self.texture.name(), self.texture.name().trim_start_matches('#'));
        for face in &self.faces {
            let mut face = face.clone();
            face.double_sided = self.double_sided || model.double_sided;
            if let Some(color) = self.color {
                face.set_color(color);
            }
            model.push_face(face);
        }
    }
}

impl GeneratorPart {
    fn compile(data: &Object, compiler: &mut Compiler) -> Result<Option<Self>, SyntaxError> {
        let name = data.get_text("type").unwrap_or_default();
        let arguments = data.get_object("args").into_iter().flatten();
        if let Some(index) = compiler.generator(&name) {
            let compile = |(name, code): (&String, &Value)| Ok((compiler.scope.variable(name), compiler.code(code)?));
            return Ok(Some(Self::Own(index, arguments.map(compile).collect::<Result<_, _>>()?)));
        }
        let Some(generator) = Generator::from_name(&name) else {
            log::warn(format_args!("There is no generator with the name \"{name}\""));
            return Ok(None);
        };
        compiler.uses_location |= matches!(generator, Generator::Block | Generator::BlockTextures);
        let compile = |(name, code): (&String, &Value)| Ok((name.clone(), compiler.code(code)?));
        Ok(Some(Self::BuiltIn(generator, Arguments::new(arguments.map(compile).collect::<Result<_, _>>()?))))
    }

    fn build<'a>(&'a self, definition: &'a Definition, env: &mut Env<'a>, model: &mut Model) -> Result<(), Error> {
        match self {
            Self::BuiltIn(generator, arguments) => generator.build(arguments, env, model),
            Self::Own(index, arguments) => {
                let mut variables = Vec::with_capacity(arguments.len());
                for (slot, code) in arguments {
                    variables.push((*slot, env.run(code)?));
                }
                env.with_frame(variables, |env| definition.generator(*index).build(definition, env, model))
            }
        }
    }
}

impl Element {
    fn compile(data: &Object, compiler: &mut Compiler) -> Result<Self, SyntaxError> {
        let rotation = match data.get_object("rotation") {
            Some(rotation) => Some(ElementRotation {
                axis: rotation.get_text("axis").unwrap_or_default(),
                origin: compiler.list(rotation, "origin")?,
                angle: compiler.optional(rotation, "angle")?,
                rescale: rotation.get_bool("rescale").unwrap_or(false),
            }),
            None => None,
        };
        let look = Look {
            texture: compiler.optional(data, "texture")?,
            shading: compiler.optional(data, "shadingMode")?,
            tint_color: compiler.optional(data, "tintcolor")?,
            ..Look::default()
        };
        let mut faces = Vec::new();
        match data.get_object("faces") {
            Some(object) => {
                for (name, face) in object {
                    if let (Some(direction), Value::Object(face)) = (Direction::from_name(name), face) {
                        faces.push((direction, Look::compile(face, compiler)?));
                    }
                }
            }
            None => faces.extend(Direction::ALL.map(|direction| (direction, Look::default()))),
        }
        let entity_uv = compiler.list(data, "entityUVs")?;
        Ok(Self {
            from: compiler.list(data, "from")?,
            to: compiler.list(data, "to")?,
            entity_uv: if entity_uv.len() == 4 { entity_uv } else { Vec::new() },
            rotation: rotation.filter(|r| matches!(r.axis.as_str(), "x" | "y" | "z")),
            look,
            faces,
        })
    }

    fn build<'a>(&'a self, env: &mut Env<'a>, model: &mut Model) -> Result<(), Error> {
        let [x0, y0, z0] = numbers(env, &self.from, [0.0; 3])?;
        let [x1, y1, z1] = numbers(env, &self.to, [0.0; 3])?;
        let bounds = [x0, y0, z0, x1, y1, z1];
        let rotation = match &self.rotation {
            Some(rotation) => {
                let origin = numbers(env, &rotation.origin, [8.0; 3])?;
                let [angle] = numbers(env, rotation.angle.as_slice(), [0.0])?;
                Some(json!({ "axis": rotation.axis, "origin": origin, "angle": angle, "rescale": rotation.rescale }))
            }
            None => None,
        };
        let entity_uv = if self.entity_uv.is_empty() { None } else { Some(numbers(env, &self.entity_uv, [0.0; 4])?) };
        for (direction, look) in &self.faces {
            let uv = if look.uv.is_empty() {
                entity_uv.map(|area| unfolded_uv(bounds, *direction, area))
            } else {
                Some(numbers(env, &look.uv, [0.0; 4])?)
            };
            let texture = match look.texture.as_ref().or(self.look.texture.as_ref()) {
                Some(code) => {
                    let name = env.run(code)?.as_text()?;
                    Some(if name.starts_with('#') { TexId::new(&name) } else { TexId::new(&format!("#{name}")) })
                }
                None => None,
            };
            let data = FaceData {
                texture,
                uv,
                rotation: look.rotation.as_ref().map_or(Ok(0), |code| env.run(code)?.as_int())? as f32,
                free_rotation: look.free_rotation,
                tint_index: look.tint_index.as_ref().map_or(Ok(-1), |code| env.run(code)?.as_int())? as i32,
            };
            let shading = match look.shading.as_ref().or(self.look.shading.as_ref()) {
                Some(code) => ShadingMode::from_name(&env.run(code)?.as_text()?.to_lowercase()),
                None => ShadingMode::Standard,
            };
            let mut face = ModelFace::from_box(bounds, *direction, &data, model.double_sided, shading);
            if !face.is_valid() {
                continue;
            }
            if let Some(code) = look.tint_color.as_ref().or(self.look.tint_color.as_ref()) {
                if let Some(color) = array_color(&env.run(code)?)? {
                    face.set_color(color);
                }
            }
            if let Some(rotation) = &rotation {
                face.rotate_json(rotation);
            }
            model.push_face(face);
        }
        Ok(())
    }
}

/// Where a side is on the texture of an entity. `area` holds the unfolded box.
fn unfolded_uv(b: [f32; 6], direction: Direction, area: [f32; 4]) -> [f32; 4] {
    let [width, height, depth] = [b[3] - b[0], b[4] - b[1], b[5] - b[2]].map(f32::abs);
    let (x, y, w, h) = match direction {
        Direction::Down => (depth + width, 0.0, width, depth),
        Direction::Up => (depth, 0.0, width, depth),
        Direction::North => (depth + width + depth, depth, width, height),
        Direction::South => (depth, depth, width, height),
        Direction::East => (depth + width, depth, depth, height),
        Direction::West => (0.0, depth, depth, height),
    };
    let [u0, v0, u1, v1] = area;
    let scale_u = (u1 - u0) / (depth + width + depth + width);
    let scale_v = (v1 - v0) / (depth + height);
    let (u, v) = (x * scale_u + u0, y * scale_v + v0);
    [u, v, u + w * scale_u, v + h * scale_v]
}

impl Look {
    fn compile(data: &Object, compiler: &mut Compiler) -> Result<Self, SyntaxError> {
        let uv = compiler.list(data, "uv")?;
        Ok(Self {
            uv: if uv.len() == 4 { uv } else { Vec::new() },
            texture: compiler.optional(data, "texture")?,
            shading: compiler.optional(data, "shadingMode")?,
            tint_color: compiler.optional(data, "tintcolor")?,
            tint_index: compiler.optional(data, "tintindex")?,
            rotation: compiler.optional(data, "rotation")?,
            free_rotation: data.get_bool("affineRotation").unwrap_or(false),
        })
    }
}

impl Transformation {
    /// Arrays hold transformations that are applied one after the other.
    fn compile(data: &Value, compiler: &mut Compiler, out: &mut Vec<Self>) -> Result<(), SyntaxError> {
        match data {
            Value::Array(items) => items.iter().try_for_each(|item| Self::compile(item, compiler, out))?,
            Value::Object(data) => out.push(Self {
                translate: compiler.list(data, "translate")?,
                rotate: compiler.list(data, "rotate")?,
                block_rotation: data.get_bool("mcRotationMode").unwrap_or(false),
                uv_lock: data.get_bool("uvLock").unwrap_or(false),
                quaternion: compiler.list(data, "quaternion")?,
                axis_angle: compiler.list(data, "axisAngle")?,
                scale: compiler.list(data, "scale")?,
                pivot: compiler.list(data, "pivot")?,
                matrix: data.get_array("matrix").and_then(|values| {
                    let values: Vec<f32> = values.iter().filter_map(Value::as_f64).map(|v| v as f32).collect();
                    values.try_into().ok().map(Matrix)
                }),
            }),
            _ => {}
        }
        Ok(())
    }

    fn apply<'a>(&'a self, env: &mut Env<'a>, faces: &mut [ModelFace]) -> Result<(), Error> {
        let translate = Vec3::from_array(numbers(env, &self.translate, [0.0; 3])?);
        let rotate = numbers(env, &self.rotate, [0.0; 3])?;
        let quaternion = numbers(env, &self.quaternion, [0.0, 0.0, 0.0, 1.0])?;
        let axis_angle = numbers(env, &self.axis_angle, [0.0; 4])?;
        let scale = Vec3::from_array(numbers(env, &self.scale, [1.0; 3])?);
        let pivot = numbers(env, &self.pivot, [8.0; 3])?;

        let center = Vec3::from_array(pivot);
        let around_pivot = |m: Matrix| Matrix::translate(center) * m * Matrix::translate(Vec3::ZERO - center);
        let [x, y, z, w] = quaternion;
        // Definitions leave all of it at zero when there is no rotation.
        let quaternion = ([x, y, z] != [0.0; 3]).then(|| around_pivot(Matrix::quaternion(x, y, z, w)));
        let [x, y, z, angle] = axis_angle;
        let axis_angle =
            (axis_angle != [0.0; 4]).then(|| around_pivot(Matrix::axis_angle(Vec3::new(x, y, z), angle)));
        for face in faces {
            if scale != Vec3::new(1.0, 1.0, 1.0) {
                face.scale(scale, center);
            }
            if self.block_rotation {
                face.rotate([rotate[0], rotate[1], 0.0], [8.0; 3], self.uv_lock);
            } else {
                face.rotate(rotate, pivot, false);
            }
            if let Some(matrix) = &quaternion {
                face.transform(matrix);
            }
            if let Some(matrix) = &axis_angle {
                face.transform(matrix);
            }
            face.translate(translate);
            if let Some(matrix) = &self.matrix {
                face.transform(matrix);
                if matrix.is_mirrored() {
                    face.reverse_direction();
                }
            }
        }
        Ok(())
    }
}
