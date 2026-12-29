//! Writes what mods draw as definitions that the exporter understands.

use super::shapes::{Drawing, Vertex};
use super::value::Native;
use super::vm::Vm;
use crate::color::Color;
use crate::math::{Matrix, Vec3};
use crate::util::json::{self, json, Object, Value};
use rustc_hash::{FxHashMap, FxHashSet};
use std::rc::Rc;

/// The space between something and what is painted onto it, and between the sides of something flat.
const OVERLAY_GAP: f32 = 0.02;

/// The names of properties and their values.
pub type Properties = Vec<(Rc<str>, Rc<str>)>;

/// A state of a block and what is seen of it.
pub struct Look {
    pub properties: Properties,
    pub shape: Shape,
    /// Whether the model from the files is visible, too.
    pub shows_model: bool,
}

/// Drawings that do not depend on the program that made them.
#[derive(Clone, Default)]
pub struct Shape {
    faces: Vec<Face>,
    others: Vec<(Piece, Matrix)>,
}

/// All lengths are in sixteenths of a block.
#[derive(Clone)]
struct Face {
    points: [Vec3; 4],
    uvs: [[f32; 2]; 4],
    color: u32,
    texture: Rc<str>,
    double_sided: bool,
}

#[derive(Clone)]
enum Piece {
    Model(Rc<str>),
    Block(Rc<str>, Properties),
    Item(Rc<str>, Rc<str>),
}

/// The part of the name of a texture that model files use.
fn texture_name(file: &str) -> Rc<str> {
    let (namespace, path) = file.split_once(':').unwrap_or(("minecraft", file));
    let path = path.strip_prefix("textures/").unwrap_or(path);
    format!("{namespace}:{}", path.strip_suffix(".png").unwrap_or(path)).into()
}

/// Matrices of the game are by columns and in blocks.
fn convert_matrix(m: &[f32; 16]) -> Matrix {
    let mut res = Matrix(std::array::from_fn(|i| m[i % 4 * 4 + i / 4]));
    for i in [3, 7, 11] {
        res.0[i] *= 16.0;
    }
    res
}

fn normal(points: &[Vec3; 4]) -> Vec3 {
    // The diagonals also work if two corners are in the same place.
    (points[2] - points[0]).cross(points[3] - points[1])
}

fn round(value: f32) -> f64 {
    let value = (f64::from(value) * 10_000.0).round() / 10_000.0;
    if value == 0.0 {
        0.0
    } else {
        value
    }
}

fn numbers(values: impl IntoIterator<Item = f32>) -> Value {
    let number = |v: f32| {
        let v = round(v);
        if v.fract() == 0.0 {
            json!(v as i64)
        } else {
            json!(v)
        }
    };
    Value::Array(values.into_iter().map(number).collect())
}

fn text_code(text: &str) -> String {
    format!("'{}'", text.replace(['\'', '\\'], ""))
}

impl Shape {
    pub fn new(vm: &Vm, drawings: &[Drawing]) -> Self {
        let mut res = Self::default();
        for drawing in drawings {
            match drawing {
                Drawing::Quad { vertices, texture, double_sided } => {
                    res.faces.extend(Face::new(vertices, texture_name(texture), *double_sided));
                }
                Drawing::Model(name, matrix) => res.others.push((Piece::Model(name.clone()), convert_matrix(matrix))),
                Drawing::State(state, matrix) => {
                    let Native::State(content) = &vm.object(*state).native else { continue };
                    let Some(id) = vm.id_of(super::value::Value::Ref(content.block)) else { continue };
                    if *id != *"minecraft:air" {
                        res.others.push((Piece::Block(id, vm.state_names(*state)), convert_matrix(matrix)));
                    }
                }
                Drawing::Item(name, context, matrix) => {
                    // The game moves the centre of items to the origin.
                    let center = Matrix::translate(Vec3::new(-8.0, -8.0, -8.0));
                    res.others.push((Piece::Item(name.clone(), context.clone()), convert_matrix(matrix) * center));
                }
            }
        }
        res.clean();
        res
    }

    pub fn is_empty(&self) -> bool {
        self.faces.is_empty() && self.others.is_empty()
    }

    pub fn textures(&self) -> impl Iterator<Item = &Rc<str>> {
        self.faces.iter().map(|f| &f.texture)
    }

    /// Changes the names of textures.
    pub fn rename_textures(&mut self, names: &FxHashMap<Rc<str>, Rc<str>>) {
        for face in &mut self.faces {
            if let Some(name) = names.get(&face.texture) {
                face.texture = name.clone();
            }
        }
    }

    /// Removes faces that are exactly in the same place. Models without thickness have two that
    /// face away from each other, which then only need one side each and a small gap.
    fn clean(&mut self) {
        let place = |face: &Face| {
            let mut corners = face.points.map(|p| p.to_array().map(|v| (v * 100.0).round() as i32));
            corners.sort_unstable();
            corners
        };
        let mut seen: FxHashMap<_, Vec<(Vec3, usize)>> = FxHashMap::default();
        let mut kept: Vec<Face> = Vec::with_capacity(self.faces.len());
        for face in self.faces.drain(..) {
            let normal = normal(&face.points);
            let same = seen.entry(place(&face)).or_default();
            // What is drawn first stays visible, except for what is meant to be on top of it.
            let duplicate = same.iter().find(|(n, _)| n.dot(normal) > 0.0).map(|(_, i)| *i);
            if let Some(index) = duplicate {
                if kept[index].texture == face.texture {
                    kept[index] = face;
                    continue;
                }
            }
            // Anything else here needs a gap, because programs cannot know which one is in front.
            let gap = normal * (OVERLAY_GAP * same.len() as f32 / normal.length());
            for (_, other) in same.iter().filter(|(n, _)| n.dot(normal) < 0.0) {
                kept[*other].double_sided = false;
            }
            let has_back = same.iter().any(|(n, _)| n.dot(normal) < 0.0);
            same.push((normal, kept.len()));
            let points = face.points.map(|p| p + gap);
            kept.push(Face { points, double_sided: face.double_sided && !has_back, ..face });
        }
        self.faces = kept;
    }

    /// Turned around the vertical axis in the middle of the block, in steps of 90 degrees.
    fn turned(&self, steps: usize) -> Self {
        let matrix = turn(steps);
        let mut res = self.clone();
        for face in &mut res.faces {
            face.points = face.points.map(|p| matrix.transform_point(p));
        }
        for (_, other) in &mut res.others {
            *other = matrix * *other;
        }
        res
    }

    /// The part of a definition that draws it.
    fn to_json(&self) -> Value {
        let mut meshes: Vec<((&str, bool, u32), Vec<&Face>)> = Vec::new();
        for face in &self.faces {
            let key = (&*face.texture, face.double_sided, face.color);
            match meshes.iter_mut().find(|(k, _)| *k == key) {
                Some((_, faces)) => faces.push(face),
                None => meshes.push((key, vec![face])),
            }
        }
        let mesh = |((texture, double_sided, color), faces): &((&str, bool, u32), Vec<&Face>)| {
            let mut mesh = json!({
                "texture": texture,
                "points": numbers(faces.iter().flat_map(|f| f.points).flat_map(Vec3::to_array)),
                "uvs": numbers(faces.iter().flat_map(|f| f.uvs).flatten().map(|v| v * 16.0)),
            });
            if *double_sided {
                mesh["doubleSided"] = Value::Bool(true);
            }
            if *color != 0xff_ff_ff {
                let Color { r, g, b, .. } = Color::decode(*color as i32, false, false);
                mesh["color"] = numbers([r, g, b]);
            }
            mesh
        };
        let mut res = Object::new();
        if !meshes.is_empty() {
            res.insert("meshes".into(), Value::Array(meshes.iter().map(mesh).collect()));
        }
        if !self.others.is_empty() {
            let part = |(piece, matrix): &(Piece, Matrix)| {
                json!({ "generators": piece.to_json(), "transform": { "matrix": numbers(matrix.0) } })
            };
            res.insert("children".into(), Value::Array(self.others.iter().map(part).collect()));
        }
        Value::Object(res)
    }
}

fn turn(steps: usize) -> Matrix {
    let (sin, cos) = [(0.0, 1.0), (1.0, 0.0), (0.0, -1.0), (-1.0, 0.0)][steps % 4];
    let rotation = Matrix([cos, 0.0, sin, 0.0, 0.0, 1.0, 0.0, 0.0, -sin, 0.0, cos, 0.0, 0.0, 0.0, 0.0, 1.0]);
    let center = Vec3::new(8.0, 8.0, 8.0);
    Matrix::translate(center) * rotation * Matrix::translate(Vec3::ZERO - center)
}

impl Face {
    /// `None` if nothing can be seen of it.
    fn new(vertices: &[Vertex; 4], texture: Rc<str>, double_sided: bool) -> Option<Self> {
        let points = vertices.map(|v| Vec3::from_array(v.point) * 16.0);
        let is_finite =
            points.iter().flat_map(|p| p.to_array()).chain(vertices.iter().flat_map(|v| v.uv)).all(f32::is_finite);
        let normal = normal(&points);
        if !is_finite || normal.length() < 1.0e-4 {
            return None;
        }
        let mut res = Self { points, uvs: vertices.map(|v| v.uv), color: vertices[0].color, texture, double_sided };
        // The program says where the outside is, but not all of them care if both sides are drawn.
        if double_sided && vertices.iter().any(|v| Vec3::from_array(v.normal).dot(normal) < -1.0e-6) {
            res.points.reverse();
            res.uvs.reverse();
        }
        Some(res)
    }
}

impl Piece {
    fn to_json(&self) -> Value {
        match self {
            Self::Model(name) => json!({ "type": "model", "args": { "model": text_code(name) } }),
            Self::Block(name, properties) => {
                let entries: Vec<String> = properties
                    .iter()
                    .map(|(name, value)| format!("{}: {}", text_code(name), text_code(value)))
                    .collect();
                let properties = format!("{{{}}}", entries.join(", "));
                // Mods do not draw what belongs to the entity of a block this way.
                let kind = if name.starts_with("minecraft:") { "block" } else { "blockState" };
                json!({ "type": kind, "args": { "name": text_code(name), "properties": properties } })
            }
            Self::Item(name, context) => {
                json!({ "type": "item", "args": { "id": text_code(name), "displayContext": text_code(context) } })
            }
        }
    }
}

/// The properties that make a difference, by their position.
fn influences(looks: &[(&Properties, usize)]) -> Vec<usize> {
    let count = looks.first().map_or(0, |(p, _)| p.len());
    let differs = |without: &[usize]| {
        let mut known: FxHashMap<Vec<&str>, usize> = FxHashMap::default();
        looks.iter().any(|(properties, look)| {
            let rest =
                properties.iter().enumerate().filter(|(i, _)| !without.contains(i)).map(|(_, (_, v))| &**v).collect();
            *known.entry(rest).or_insert(*look) != *look
        })
    };
    let mut ignored = Vec::new();
    for i in 0..count {
        ignored.push(i);
        if differs(&ignored) {
            ignored.pop();
        }
    }
    (0..count).filter(|i| !ignored.contains(i)).collect()
}

/// The code that is true for some states. `None` if it is for all.
fn condition(states: &[&Properties], all: &[&Properties], relevant: &[usize]) -> Option<String> {
    let distinct = |i: usize, states: &[&Properties]| {
        let mut values: Vec<Rc<str>> = Vec::new();
        for state in states {
            if !values.contains(&state[i].1) {
                values.push(state[i].1.clone());
            }
        }
        values
    };
    // The language of the definitions has no precedence between operators.
    let is = |i: usize, value: &str| format!("(thisBlock.state.{} == {})", all[0][i].0, text_code(value));
    let combinations: FxHashSet<Vec<&str>> =
        states.iter().map(|s| relevant.iter().map(|i| &*s[*i].1).collect()).collect();
    let values: Vec<_> = relevant.iter().map(|i| (*i, distinct(*i, states))).collect();
    if values.iter().map(|(_, v)| v.len()).product::<usize>() == combinations.len() {
        // All combinations of these values.
        let limited = values.iter().filter(|(i, v)| v.len() < distinct(*i, all).len());
        let parts: Vec<String> = limited
            .map(|(i, values)| {
                let options: Vec<String> = values.iter().map(|v| is(*i, v)).collect();
                if options.len() == 1 {
                    options[0].clone()
                } else {
                    format!("({})", options.join(" || "))
                }
            })
            .collect();
        return if parts.is_empty() { None } else { Some(parts.join(" && ")) };
    }
    let mut options: Vec<String> = combinations
        .iter()
        .map(|c| {
            let parts: Vec<String> = relevant.iter().zip(c).map(|(i, value)| is(*i, value)).collect();
            format!("({})", parts.join(" && "))
        })
        .collect();
    options.sort_unstable();
    Some(options.join(" || "))
}

/// Groups the states of a block with the same number.
fn group<'a>(looks: &'a [Look], numbers: &[usize]) -> Vec<(usize, Vec<&'a Properties>)> {
    let mut groups: Vec<(usize, Vec<&Properties>)> = Vec::new();
    for (look, number) in looks.iter().zip(numbers) {
        match groups.iter_mut().find(|(n, _)| n == number) {
            Some((_, states)) => states.push(&look.properties),
            None => groups.push((*number, vec![&look.properties])),
        }
    }
    groups
}

/// The definition of a block. `None` if nothing is drawn.
pub fn definition(id: &str, looks: &[Look]) -> Option<Value> {
    if looks.iter().all(|look| look.shape.is_empty()) {
        return None;
    }
    let all: Vec<&Properties> = looks.iter().map(|l| &l.properties).collect();
    let mut generators = Object::new();
    // Each shape is only written once, even if it is turned.
    let mut shapes: FxHashMap<String, usize> = FxHashMap::default();
    let mut numbers_of_looks = Vec::new();
    for look in looks {
        let turned = |steps: usize| json::to_pretty(&look.shape.turned((4 - steps) % 4).to_json());
        let found = (0..4).find_map(|steps| shapes.get(&turned(steps)).map(|shape| shape * 4 + steps));
        numbers_of_looks.push(found.unwrap_or_else(|| {
            let shape = shapes.len();
            shapes.insert(turned(0), shape);
            generators.insert(format!("shape{shape}"), look.shape.to_json());
            shape * 4
        }));
    }
    let empty: FxHashSet<usize> =
        looks.iter().zip(&numbers_of_looks).filter(|(look, _)| look.shape.is_empty()).map(|(_, n)| *n).collect();
    let mut handler = Vec::new();
    let mut add = |numbers: &[usize], part: &dyn Fn(usize) -> Option<Value>| {
        let with_numbers: Vec<(&Properties, usize)> = all.iter().copied().zip(numbers.iter().copied()).collect();
        let relevant = influences(&with_numbers);
        for (number, states) in group(looks, numbers) {
            let Some(mut part) = part(number) else { continue };
            if let Some(condition) = condition(&states, &all, &relevant) {
                part["condition"] = Value::String(condition);
            }
            handler.push(part);
        }
    };
    let models: Vec<usize> = looks.iter().map(|look| look.shows_model.into()).collect();
    add(&models, &|number| (number == 1).then(|| json!({ "generators": { "type": "blockState" } })));
    add(&numbers_of_looks, &|number| {
        if empty.contains(&number) {
            return None;
        }
        let mut part = json!({ "generators": { "type": format!("shape{}", number / 4) } });
        if number % 4 != 0 {
            part["transform"] = json!({ "matrix": numbers(turn(number % 4).0) });
        }
        Some(part)
    });
    for number in &empty {
        generators.remove(&format!("shape{}", number / 4));
    }
    let texture = looks.iter().find_map(|look| look.shape.faces.first()).map(|f| f.texture.to_string());
    let mut res = json!({ "blocks": [id], "generators": generators, "handler": handler });
    if let Some(texture) = texture {
        res["defaultTexture"] = Value::String(texture);
    }
    Some(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn properties(values: &[(&str, &str)]) -> Properties {
        values.iter().map(|(name, value)| ((*name).into(), (*value).into())).collect()
    }

    fn quad(z: f32, texture: &str) -> Face {
        let point = |x: f32, y: f32| Vec3::new(x, y, z);
        Face {
            points: [point(0.0, 0.0), point(16.0, 0.0), point(16.0, 16.0), point(0.0, 16.0)],
            uvs: [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
            color: 0xff_ff_ff,
            texture: texture.into(),
            double_sided: false,
        }
    }

    fn shape(faces: Vec<Face>) -> Shape {
        Shape { faces, others: Vec::new() }
    }

    #[test]
    fn turned_shapes_are_written_once() {
        let door = shape(vec![quad(2.0, "mod:door")]);
        let mut looks = Vec::new();
        for (steps, facing) in ["south", "east", "north", "west"].into_iter().enumerate() {
            for half in ["lower", "upper"] {
                looks.push(Look {
                    properties: properties(&[("facing", facing), ("half", half), ("powered", "false")]),
                    shape: if half == "lower" { door.turned(steps) } else { Shape::default() },
                    shows_model: false,
                });
            }
        }
        let res = definition("mod:door", &looks).unwrap();
        assert_eq!(res["blocks"], json!(["mod:door"]));
        assert_eq!(res["generators"].as_object().unwrap().len(), 1);
        let parts = res["handler"].as_array().unwrap();
        let conditions: Vec<&str> = parts.iter().filter_map(|p| p["condition"].as_str()).collect();
        assert_eq!(conditions[0], "(thisBlock.state.facing == 'south') && (thisBlock.state.half == 'lower')");
        assert_eq!(conditions[1], "(thisBlock.state.facing == 'east') && (thisBlock.state.half == 'lower')");
        assert_eq!(parts.len(), 4);
        assert!(parts[0].get("transform").is_none());
        assert_eq!(parts[2]["transform"]["matrix"], json!([-1, 0, 0, 16, 0, 1, 0, 0, 0, 0, -1, 16, 0, 0, 0, 1]));
    }

    #[test]
    fn blocks_without_drawings_have_no_definition() {
        let look = Look { properties: Properties::new(), shape: Shape::default(), shows_model: true };
        assert_eq!(definition("mod:air", &[look]), None);
    }

    #[test]
    fn the_same_look_needs_no_condition() {
        let look = |powered| Look {
            properties: properties(&[("powered", powered)]),
            shape: shape(vec![quad(0.0, "mod:a")]),
            shows_model: true,
        };
        let res = definition("mod:a", &[look("true"), look("false")]).unwrap();
        let expected = json!([{ "generators": { "type": "blockState" } }, { "generators": { "type": "shape0" } }]);
        assert_eq!(res["handler"], expected);
        assert_eq!(res["defaultTexture"], "mod:a");
    }

    #[test]
    fn hidden_faces_are_removed() {
        let mut back = quad(3.0, "mod:a");
        back.points.reverse();
        let mut both = shape(vec![quad(3.0, "mod:a"), quad(3.0, "mod:a"), back]);
        both.faces.iter_mut().for_each(|f| f.double_sided = true);
        both.clean();
        assert_eq!(both.faces.iter().map(|f| f.double_sided).collect::<Vec<_>>(), [false, false]);
        assert_eq!(both.faces[1].points[0].z, 3.0 - OVERLAY_GAP);
    }

    #[test]
    fn overlays_are_in_front() {
        let mut head = shape(vec![quad(3.0, "mod:head"), quad(3.0, "mod:eyes")]);
        head.clean();
        assert_eq!(head.faces.iter().map(|f| f.points[0].z).collect::<Vec<_>>(), [3.0, 3.0 + OVERLAY_GAP]);
    }

    #[test]
    fn names_of_textures() {
        assert_eq!(&*texture_name("mod:textures/block/a.png"), "mod:block/a");
        assert_eq!(&*texture_name("textures/entity/b.png"), "minecraft:entity/b");
    }

    #[test]
    fn matrices_are_converted() {
        let mut matrix = super::super::joml::IDENTITY;
        matrix[12] = 0.5;
        assert_eq!(convert_matrix(&matrix), Matrix::translate(Vec3::new(8.0, 0.0, 0.0)));
    }
}
