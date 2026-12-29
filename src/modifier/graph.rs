//! Compiles the nodes of a modifier into a list of operations and evaluates them.

use super::context::{ModifierContext, VertexColor};
use super::noise::Fractal;
use super::value::{Arithmetic, Value, ValueType};
use crate::color::Color;
use crate::export::blended_biome::WeightedColor;
use crate::math::Vec3;
use crate::model::Animates;
use crate::pack::color_map_id;
use crate::util::graph::evaluation_order;
use crate::util::intern::intern;
use crate::util::json::{Object, ObjectExt, Value as Json};
use crate::util::log;
use rustc_hash::FxHashMap;
use smallvec::{smallvec, SmallVec};
use std::cmp::Ordering;

/// Evaluation recurses into the inputs of a node, so long chains need a limit.
const MAX_DEPTH: usize = 512;
const CASE_PREFIX: &str = "value_";

#[derive(Clone, Copy, Debug)]
enum Op {
    Arithmetic(Arithmetic),
    And,
    Or,
    Not,
    Equals,
    NotEquals,
    /// Whether comparing the inputs gives the ordering, and if not, whether being equal is enough.
    Compare(Ordering, bool),
    Clamp,
    Lerp,
    Math(fn(f64) -> f64),
    Normalise,
    Swizzle(&'static [usize]),
    MakeFloats,
    If,
    Switch,
    Match,
    Cast,
    AdjustHsv,
    Remap,
    NoiseFloat,
    NoiseFloat3,
    BiomeColor,
    BiomeName,
    BlockName,
    BlockProperty,
    BlockCoordinate(usize),
    BlockPosition,
    FaceCenter,
    FaceDirection,
    FaceNormal,
    FaceTintIndex,
    Time,
    VertexColor,
    VertexPosition,
    VertexTint,
    VertexUv,
    SetBiomeColor,
    SetFaceNormal,
    SetFaceTintIndex,
    SetVertexColor,
    SetVertexPosition,
    SetVertexTint,
    SetVertexUv,
}

type Inputs = &'static [(&'static str, Value<'static>)];

const NULL: Value = Value::Null;
const ZERO: Value = Value::float(0.0);
const ONE: Value = Value::float(1.0);
const FALSE: Value = Value::Bool(false);
const WHITE: Value = Value::float3([1.0; 3]);
const GRASS: Value = Value::text_ref("minecraft:grass");
const CD: Value = Value::text_ref("Cd");

const ADDITIVE: Inputs = &[("a", ZERO), ("b", ZERO)];
const MULTIPLICATIVE: Inputs = &[("a", ZERO), ("b", ONE)];
const LOGIC: Inputs = &[("a", FALSE), ("b", FALSE)];
const COMPARISON: Inputs = &[("a", NULL), ("b", NULL)];
const INPUT_ZERO: Inputs = &[("input", ZERO)];
const INPUT_ONE: Inputs = &[("input", ONE)];
const NOISE: Inputs = &[
    ("position", NULL),
    ("scale", Value::float(32.0)),
    ("minValue", ZERO),
    ("maxValue", ONE),
    ("octaves", Value::Int(4)),
    ("octaveAmplitude", Value::float(0.7)),
    ("octaveScale", Value::float(0.707)),
    ("offset", ZERO),
    ("evolution", ZERO),
    ("evolutionPeriod", ZERO),
    ("evolutionOctaveScale", Value::float(1.5)),
];

/// The types of nodes with the names and the default values of their inputs.
const NODE_TYPES: &[(&str, Op, Inputs)] = &[
    ("add", Op::Arithmetic(Arithmetic::Add), ADDITIVE),
    ("subtract", Op::Arithmetic(Arithmetic::Subtract), ADDITIVE),
    ("multiply", Op::Arithmetic(Arithmetic::Multiply), MULTIPLICATIVE),
    ("divide", Op::Arithmetic(Arithmetic::Divide), MULTIPLICATIVE),
    ("pow", Op::Arithmetic(Arithmetic::Pow), MULTIPLICATIVE),
    ("min", Op::Arithmetic(Arithmetic::Min), ADDITIVE),
    ("max", Op::Arithmetic(Arithmetic::Max), ADDITIVE),
    ("and", Op::And, LOGIC),
    ("or", Op::Or, LOGIC),
    ("not", Op::Not, &[("input", FALSE)]),
    ("equals", Op::Equals, COMPARISON),
    ("notEquals", Op::NotEquals, COMPARISON),
    ("greaterThan", Op::Compare(Ordering::Greater, false), COMPARISON),
    ("greaterThanOrEquals", Op::Compare(Ordering::Greater, true), COMPARISON),
    ("lessThan", Op::Compare(Ordering::Less, false), COMPARISON),
    ("lessThanOrEquals", Op::Compare(Ordering::Less, true), COMPARISON),
    ("clamp", Op::Clamp, &[("input", ZERO), ("min", ZERO), ("max", ONE)]),
    ("lerp", Op::Lerp, &[("a", ZERO), ("b", ONE), ("factor", ZERO)]),
    ("exp", Op::Math(f64::exp), INPUT_ZERO),
    ("exp10", Op::Math(|v| 10f64.powf(v)), INPUT_ZERO),
    ("log", Op::Math(f64::ln), INPUT_ONE),
    ("log10", Op::Math(f64::log10), INPUT_ONE),
    ("normalise", Op::Normalise, INPUT_ONE),
    ("getX", Op::Swizzle(&[0]), INPUT_ZERO),
    ("getY", Op::Swizzle(&[1]), INPUT_ZERO),
    ("getZ", Op::Swizzle(&[2]), INPUT_ZERO),
    ("getW", Op::Swizzle(&[3]), INPUT_ZERO),
    ("getXY", Op::Swizzle(&[0, 1]), INPUT_ZERO),
    ("getXZ", Op::Swizzle(&[0, 2]), INPUT_ZERO),
    ("getYX", Op::Swizzle(&[1, 0]), INPUT_ZERO),
    ("getYZ", Op::Swizzle(&[1, 2]), INPUT_ZERO),
    ("getZX", Op::Swizzle(&[2, 0]), INPUT_ZERO),
    ("getZY", Op::Swizzle(&[2, 1]), INPUT_ZERO),
    ("getZW", Op::Swizzle(&[2, 3]), INPUT_ZERO),
    ("getXYZ", Op::Swizzle(&[0, 1, 2]), INPUT_ZERO),
    ("makeFloat2", Op::MakeFloats, &[("x", ZERO), ("y", ZERO)]),
    ("makeFloat3", Op::MakeFloats, &[("x", ZERO), ("y", ZERO), ("z", ZERO)]),
    ("makeFloat4", Op::MakeFloats, &[("x", ZERO), ("y", ZERO), ("z", ZERO), ("w", ZERO)]),
    ("if", Op::If, &[("condition", FALSE), ("ifFalse", NULL), ("ifTrue", NULL)]),
    ("switch", Op::Switch, &[("index", Value::Int(0)), ("defaultValue", NULL)]),
    ("match", Op::Match, &[("input", NULL), ("defaultValue", NULL)]),
    ("cast", Op::Cast, &[("input", NULL), ("castType", NULL)]),
    ("adjustHSV", Op::AdjustHsv, &[("color", ONE), ("adjustment", ZERO)]),
    (
        "remap",
        Op::Remap,
        &[
            ("input", ZERO),
            ("inMin", ZERO),
            ("inMax", ONE),
            ("outMin", ZERO),
            ("outMax", ONE),
            ("pow", ONE),
            ("clamp", Value::Bool(true)),
        ],
    ),
    ("noiseFloat", Op::NoiseFloat, NOISE),
    ("noiseFloat3", Op::NoiseFloat3, NOISE),
    ("getBiomeColor", Op::BiomeColor, &[("colormap", GRASS)]),
    ("getBiomeName", Op::BiomeName, &[]),
    ("getBlockName", Op::BlockName, &[]),
    ("getBlockProperty", Op::BlockProperty, &[("property", NULL)]),
    ("getBlockX", Op::BlockCoordinate(0), &[]),
    ("getBlockY", Op::BlockCoordinate(1), &[]),
    ("getBlockZ", Op::BlockCoordinate(2), &[]),
    ("getBlockXYZ", Op::BlockPosition, &[]),
    ("getFaceCenter", Op::FaceCenter, &[]),
    ("getFaceDirection", Op::FaceDirection, &[]),
    ("getFaceNormal", Op::FaceNormal, &[]),
    ("getFaceTintIndex", Op::FaceTintIndex, &[]),
    ("getTime", Op::Time, &[]),
    ("getVertexColor", Op::VertexColor, &[("colorset", CD)]),
    ("getVertexPosition", Op::VertexPosition, &[]),
    ("getVertexTint", Op::VertexTint, &[]),
    ("getVertexUVs", Op::VertexUv, &[]),
    ("setBiomeColor", Op::SetBiomeColor, &[("colormap", GRASS), ("color", WHITE)]),
    ("setFaceNormal", Op::SetFaceNormal, &[("normal", Value::float3([0.0, 1.0, 0.0])), ("strength", ONE)]),
    ("setFaceTintIndex", Op::SetFaceTintIndex, &[("tintIndex", Value::Int(-1))]),
    ("setVertexColor", Op::SetVertexColor, &[("colorset", CD), ("color", WHITE)]),
    ("setVertexPosition", Op::SetVertexPosition, &[("position", ZERO)]),
    ("setVertexTint", Op::SetVertexTint, &[("tint", WHITE)]),
    ("setVertexUVs", Op::SetVertexUv, &[("uvs", ZERO)]),
];

#[derive(Clone, Debug)]
enum Input {
    Constant(Value<'static>),
    Node(usize),
}

struct Node {
    op: Op,
    inputs: SmallVec<[Input; 2]>,
    /// The inputs of `switch` and `match` for the index or text that selects them.
    cases: Vec<(Value<'static>, Input)>,
    /// The interned first input, for nodes where that is a constant name.
    name: Option<u32>,
}

/// The nodes that the run nodes depend on.
pub struct Graph {
    nodes: Vec<Node>,
    run: Vec<usize>,
}

/// Creates the nodes on demand, following the connections.
struct Compiler<'a> {
    source: &'a Object,
    indices: FxHashMap<&'a str, usize>,
    names: Vec<&'a str>,
}

impl<'a> Compiler<'a> {
    fn node_index(&mut self, name: &str) -> Option<usize> {
        let (name, data) = self.source.get_key_value(name)?;
        if let Some(index) = self.indices.get(name.as_str()) {
            return Some(*index);
        }
        let node_type = data.get_text("type").unwrap_or_default();
        if !NODE_TYPES.iter().any(|(n, ..)| *n == node_type) {
            log::warn(format_args!("Node {name} has the unknown type \"{node_type}\""));
            return None;
        }
        self.names.push(name);
        self.indices.insert(name, self.names.len() - 1);
        Some(self.names.len() - 1)
    }

    /// Either a plain value, or an object with a `value` or the name of a node to `connect` to.
    fn input(&mut self, data: &Json) -> Input {
        if let Some(source) = data.get_text("connect") {
            return self.node_index(&source).map_or_else(
                || {
                    log::warn(format_args!("There is no usable node {source} to connect to"));
                    Input::Constant(Value::Null)
                },
                Input::Node,
            );
        }
        Input::Constant(Value::from_json(data.field("value").unwrap_or(data)))
    }

    fn node(&mut self, index: usize) -> Option<Node> {
        let data = self.source.get(self.names[index])?;
        let node_type = data.get_text("type")?;
        let (_, op, defaults) = NODE_TYPES.iter().find(|(name, ..)| *name == node_type)?;
        let inputs: SmallVec<[Input; 2]> = defaults
            .iter()
            .map(|(name, default)| match data.get(name) {
                Some(value) => self.input(value),
                None => Input::Constant(default.clone()),
            })
            .collect();
        let mut cases = Vec::new();
        if matches!(op, Op::Switch | Op::Match) {
            for (key, value) in data.as_object()? {
                let Some(case) = key.strip_prefix(CASE_PREFIX) else { continue };
                let case = match op {
                    Op::Switch => match case.parse() {
                        Ok(index) => Value::Int(index),
                        Err(_) => continue,
                    },
                    _ => Value::from_json(&Json::from(case)),
                };
                cases.push((case, self.input(value)));
            }
        }
        let name = match (op, inputs.first()) {
            (Op::BiomeColor | Op::SetBiomeColor, Some(Input::Constant(name))) => Some(color_map_id(&name.text())),
            (Op::VertexColor | Op::SetVertexColor, Some(Input::Constant(name))) => Some(intern(&name.text())),
            _ => None,
        };
        Some(Node { op: *op, inputs, cases, name })
    }
}

impl Node {
    fn sources(&self) -> impl Iterator<Item = usize> + '_ {
        self.inputs.iter().chain(self.cases.iter().map(|(_, input)| input)).filter_map(|input| match input {
            Input::Node(index) => Some(*index),
            Input::Constant(_) => None,
        })
    }
}

impl Graph {
    /// Fails when the nodes depend on themselves or are nested too deeply. Missing nodes and nodes
    /// of unknown types are logged and act like null.
    pub fn compile<'a>(nodes: &Object, run: impl IntoIterator<Item = &'a str>) -> Result<Self, String> {
        let mut compiler = Compiler { source: nodes, indices: FxHashMap::default(), names: Vec::new() };
        let mut run_indices = Vec::new();
        for name in run {
            match compiler.node_index(name) {
                Some(index) => run_indices.push(index),
                None => log::warn(format_args!("There is no usable node {name} to run")),
            }
        }
        let mut compiled = Vec::new();
        while compiled.len() < compiler.names.len() {
            let index = compiled.len();
            let node = compiler.node(index);
            compiled.push(node.ok_or_else(|| format!("node {} is not valid", compiler.names[index]))?);
        }

        let order = evaluation_order(compiled.len(), run_indices.iter().copied(), |i, out| {
            out.extend(compiled[i].sources());
        })
        .map_err(|cycle| format!("node {} depends on itself", compiler.names[cycle.0]))?;
        let mut depths = vec![0; compiled.len()];
        for index in order {
            depths[index] = 1 + compiled[index].sources().map(|i| depths[i]).max().unwrap_or(0);
            if depths[index] > MAX_DEPTH {
                return Err(format!("more than {MAX_DEPTH} nodes are connected in a row"));
            }
        }
        Ok(Self { nodes: compiled, run: run_indices })
    }

    /// What an animation with this graph changes.
    pub fn animates(&self) -> Animates {
        Animates {
            topology: false,
            points: self.nodes.iter().any(|n| matches!(n.op, Op::SetVertexPosition)),
            uvs: self.nodes.iter().any(|n| matches!(n.op, Op::SetVertexUv)),
            vertex_colors: self.nodes.iter().any(|n| matches!(n.op, Op::SetVertexTint)),
        }
    }

    pub fn run(&self, ctx: &mut ModifierContext) {
        let mut evaluation = Evaluation { graph: self, ctx, values: smallvec![None; self.nodes.len()] };
        for index in &self.run {
            evaluation.node(*index);
        }
    }
}

struct Evaluation<'g, 'c, 'a> {
    graph: &'g Graph,
    ctx: &'c mut ModifierContext<'a>,
    values: SmallVec<[Option<Value<'g>>; 16]>,
}

impl<'g, 'a: 'g> Evaluation<'g, '_, 'a> {
    /// Nodes run when something needs them for the first time, so that the nodes behind the
    /// branches that are not taken change nothing.
    fn node(&mut self, index: usize) -> Value<'g> {
        if let Some(value) = &self.values[index] {
            return value.clone();
        }
        let value = self.evaluate(&self.graph.nodes[index]);
        self.values[index] = Some(value.clone());
        value
    }

    fn value(&mut self, input: &'g Input) -> Value<'g> {
        match input {
            Input::Constant(value) => value.clone(),
            Input::Node(index) => self.node(*index),
        }
    }

    fn colormap(&mut self, node: &'g Node) -> u32 {
        node.name.unwrap_or_else(|| color_map_id(&self.value(&node.inputs[0]).text()))
    }

    fn colorset(&mut self, node: &'g Node) -> u32 {
        node.name.unwrap_or_else(|| intern(&self.value(&node.inputs[0]).text()))
    }

    fn noise<const N: usize>(&mut self, node: &'g Node, offsets: [[f32; 3]; N]) -> [f32; N] {
        let mut get = |i: usize| self.value(&node.inputs[i]);
        let position = get(0);
        let (scale, min, max) = (get(1).xyz(), get(2).xyz(), get(3).xyz());
        let fractal = Fractal {
            octaves: get(4).int(),
            amplitude: get(5).x(),
            scale: get(6).x(),
            evolution: get(8).x(),
            evolution_period: get(9).x(),
            evolution_octave_scale: get(10).x(),
        };
        let offset = get(7).xyz();
        let position = if position.is_null() { self.ctx.block_pos.map(|v| v as f32) } else { position.xyz() };
        let position: [f32; 3] = std::array::from_fn(|i| (position[i] + offset[i]) / scale[i]);
        let noise = fractal.sample(offsets.map(|o| std::array::from_fn(|i| position[i] + o[i])));
        std::array::from_fn(|i| noise[i] * (max[i] - min[i]) + min[i])
    }

    fn evaluate(&mut self, node: &'g Node) -> Value<'g> {
        let mut input = |i: usize| self.value(&node.inputs[i]);
        match node.op {
            Op::Arithmetic(operation) => operation.apply(&input(0), &input(1)),
            Op::And => {
                let (a, b) = (input(0), input(1));
                Value::Bool(a.bool() && b.bool())
            }
            Op::Or => {
                let (a, b) = (input(0), input(1));
                Value::Bool(a.bool() || b.bool())
            }
            Op::Not => Value::Bool(!input(0).bool()),
            Op::Equals => Value::Bool(input(0).equals(&input(1))),
            Op::NotEquals => Value::Bool(!input(0).equals(&input(1))),
            Op::Compare(wanted, or_equal) => {
                let ordering = input(0).x().partial_cmp(&input(1).x());
                Value::Bool(ordering == Some(wanted) || (or_equal && ordering == Some(Ordering::Equal)))
            }
            Op::Clamp => {
                let (value, min, max) = (input(0), input(1), input(2));
                Arithmetic::Max.apply(&Arithmetic::Min.apply(&value, &max), &min)
            }
            Op::Lerp => input(0).lerp(&input(1), &input(2)),
            Op::Math(function) => input(0).map(function),
            Op::Normalise => input(0).normalise(),
            Op::Swizzle(components) => {
                let from = input(0).rgba();
                let mut to = [0.0; 4];
                for (to, component) in to.iter_mut().zip(components) {
                    *to = from[*component];
                }
                Value::floats(components.len() as u8, to)
            }
            Op::MakeFloats => {
                let mut v = [0.0; 4];
                for (i, v) in v.iter_mut().enumerate().take(node.inputs.len()) {
                    *v = input(i).x();
                }
                Value::floats(node.inputs.len() as u8, v)
            }
            Op::If => {
                let selected = if input(0).bool() { 2 } else { 1 };
                input(selected)
            }
            Op::Switch => {
                let index = input(0).int();
                let case = node.cases.iter().find(|(case, _)| case.int() == index);
                self.value(case.map_or(&node.inputs[1], |(_, input)| input))
            }
            Op::Match => {
                let value = input(0);
                let text = value.text();
                let case = node.cases.iter().find(|(case, _)| matches!(case, Value::Text(case) if *case == text));
                self.value(case.map_or(&node.inputs[1], |(_, input)| input))
            }
            Op::Cast => {
                let value = input(0);
                value.cast(ValueType::from_name(&input(1).text()).unwrap_or(ValueType::Null))
            }
            Op::AdjustHsv => {
                let (color, adjustment) = (input(0).xyz(), input(1).xyz());
                Value::float3(adjust_hsv(color, adjustment))
            }
            Op::Remap => {
                let value = input(0);
                let (in_min, in_max, out_min, out_max) = (input(1), input(2), input(3), input(4));
                let (pow, clamp) = (input(5), input(6).bool());
                let in_range = Arithmetic::Subtract.apply(&in_max, &in_min);
                let out_range = Arithmetic::Subtract.apply(&out_max, &out_min);
                let mut value = Arithmetic::Divide.apply(&Arithmetic::Subtract.apply(&value, &in_min), &in_range);
                if clamp {
                    value = Arithmetic::Max.apply(&Arithmetic::Min.apply(&value, &ONE), &ZERO);
                }
                let value = Arithmetic::Pow.apply(&value, &pow);
                Arithmetic::Add.apply(&Arithmetic::Multiply.apply(&value, &out_range), &out_min)
            }
            Op::NoiseFloat => {
                let [value] = self.noise(node, [[0.0; 3]]);
                Value::float(value)
            }
            Op::NoiseFloat3 => {
                Value::float3(self.noise(node, [[0.0; 3], [160.0, 0.0, 0.0], [0.0, 400.0, 0.0]]))
            }
            Op::BiomeColor => {
                let name = self.colormap(node);
                match self.ctx.biome.as_ref().and_then(|biome| biome.color(name)) {
                    Some(WeightedColor { colors: [color, ..], .. }) => Value::float3([color.r, color.g, color.b]),
                    None => Value::Null,
                }
            }
            Op::BiomeName => self.ctx.biome_instance.map_or(Value::Null, |biome| Value::text_ref(&biome.name)),
            Op::BlockName => Value::text_ref(self.ctx.block_name),
            Op::BlockProperty => {
                let name = input(0);
                self.ctx.block_properties.get(&name.text()).map_or(Value::Null, Value::from_tag)
            }
            Op::BlockCoordinate(axis) => Value::Int(self.ctx.block_pos[axis]),
            Op::BlockPosition => Value::float3(self.ctx.block_pos.map(|v| v as f32)),
            Op::FaceCenter => Value::float3(self.ctx.face_center.to_array()),
            Op::FaceDirection => Value::Int(self.ctx.face_direction as i32),
            Op::FaceNormal => Value::float3(self.ctx.face_normal.to_array()),
            Op::FaceTintIndex => Value::Int(self.ctx.face_tint_index),
            Op::Time => Value::float(self.ctx.time),
            Op::VertexColor => {
                let name = self.colorset(node);
                let color = self.ctx.vertex_colors.iter().find(|c| c.name == name);
                color.map_or(Value::Null, |c| Value::floats(c.components, c.color))
            }
            Op::VertexPosition => Value::float3(self.ctx.vertex_position),
            Op::VertexTint => Value::float3(self.ctx.vertex_tint),
            Op::VertexUv => {
                let [u, v] = self.ctx.vertex_uv;
                Value::floats(2, [u, v, v, 1.0])
            }
            Op::SetBiomeColor => {
                let name = self.colormap(node);
                let value = self.value(&node.inputs[1]);
                if let Some(biome) = &mut self.ctx.biome {
                    let [r, g, b] = value.xyz();
                    biome.insert(name, WeightedColor::uniform(Color::rgb(r, g, b)));
                }
                value
            }
            Op::SetFaceNormal => {
                let (normal, strength) = (Vec3::from_array(input(0).xyz()), input(1).x());
                let blended = normal * strength + self.ctx.face_normal * (1.0 - strength);
                let length = f64::from(blended.dot(blended)).sqrt();
                self.ctx.face_normal = if length < 0.000001 {
                    Vec3::new(0.0, 1.0, 0.0)
                } else {
                    let divide = |v: f32| (f64::from(v) / length) as f32;
                    Vec3::new(divide(blended.x), divide(blended.y), divide(blended.z))
                };
                Value::float3(self.ctx.face_normal.to_array())
            }
            Op::SetFaceTintIndex => {
                self.ctx.face_tint_index = input(0).int();
                Value::Int(self.ctx.face_tint_index)
            }
            Op::SetVertexColor => {
                let name = self.colorset(node);
                let value = self.value(&node.inputs[1]);
                let components = if let Value::Floats { len, .. } = value { len } else { 1 };
                let color = VertexColor { name, components, color: value.rgba() };
                match self.ctx.vertex_colors.iter_mut().find(|c| c.name == name) {
                    Some(existing) => *existing = color,
                    None => self.ctx.vertex_colors.push(color),
                }
                value
            }
            Op::SetVertexPosition => {
                self.ctx.vertex_position = input(0).xyz();
                Value::float3(self.ctx.vertex_position)
            }
            Op::SetVertexTint => {
                self.ctx.vertex_tint = input(0).xyz();
                Value::float3(self.ctx.vertex_tint)
            }
            Op::SetVertexUv => {
                let [u, v, ..] = input(0).rgba();
                self.ctx.vertex_uv = [u, v];
                Value::floats(2, [u, v, v, 1.0])
            }
        }
    }
}

/// The remainder of a division that is never negative.
fn wrap(x: f32, y: f32) -> f32 {
    let x = x / y;
    (x - x.floor()) * y
}

/// Adds to the hue in degrees, the saturation and the value of a colour.
fn adjust_hsv([r, g, b]: [f32; 3], adjustment: [f32; 3]) -> [f32; 3] {
    let max = r.max(g).max(b);
    let chroma = max - r.min(g).min(b);
    let (hue, saturation) = if max < 0.000001 {
        (0.0, 0.0)
    } else {
        let hue = if chroma == 0.0 {
            0.0
        } else if max == r {
            wrap((g - b) / chroma, 6.0)
        } else if max == g {
            (b - r) / chroma + 2.0
        } else {
            (r - g) / chroma + 4.0
        };
        (hue * 60.0, chroma / max)
    };

    let hue = wrap(hue + adjustment[0], 360.0) / 60.0;
    let saturation = (saturation + adjustment[1]).clamp(0.0, 1.0);
    let value = (max + adjustment[2]).clamp(0.0, 1.0);
    let chroma = value * saturation;
    let second = chroma * (1.0 - (wrap(hue, 2.0) - 1.0).abs());
    let rgb = match hue as i32 {
        0 => [chroma, second, 0.0],
        1 => [second, chroma, 0.0],
        2 => [0.0, chroma, second],
        3 => [0.0, second, chroma],
        4 => [second, 0.0, chroma],
        _ => [chroma, 0.0, second],
    };
    rgb.map(|v| v + value - chroma)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nbt::Compound;
    use crate::util::json::json;

    fn compile(nodes: Json, run: &[&str]) -> Result<Graph, String> {
        Graph::compile(nodes.as_object().unwrap(), run.iter().copied())
    }

    #[test]
    fn only_the_taken_branch_runs() {
        let graph = compile(
            json!({
                "wrong": {"type": "setFaceTintIndex", "tintIndex": 1},
                "right": {"type": "setFaceTintIndex", "tintIndex": 2},
                "name": {"type": "getBlockName"},
                "matched": {
                    "type": "match",
                    "input": {"connect": "name"},
                    "value_minecraft:dirt": {"connect": "wrong"},
                    "value_minecraft:stone": {"connect": "right"},
                },
            }),
            &["matched"],
        )
        .unwrap();
        let properties = Compound::default();
        let mut ctx = ModifierContext::new("minecraft:stone", &properties, [0; 3]);
        graph.run(&mut ctx);
        assert_eq!(ctx.face_tint_index, 2);
    }

    #[test]
    fn nodes_run_once() {
        let graph = compile(
            json!({
                "position": {"type": "getVertexPosition"},
                "moved": {"type": "add", "a": {"connect": "position"}, "b": {"value": {"x": 1, "y": 2, "z": 3}}},
                "set": {"type": "setVertexPosition", "position": {"connect": "moved"}},
            }),
            &["set", "set"],
        )
        .unwrap();
        let properties = Compound::default();
        let mut ctx = ModifierContext::new("minecraft:stone", &properties, [0; 3]);
        graph.run(&mut ctx);
        assert_eq!(ctx.vertex_position, [1.0, 2.0, 3.0]);
        assert_eq!(graph.animates(), Animates { points: true, ..Animates::default() });
    }

    #[test]
    fn rejects_cycles_but_not_missing_nodes() {
        let cycle = json!({
            "a": {"type": "add", "a": {"connect": "b"}},
            "b": {"type": "not", "input": {"connect": "a"}},
        });
        assert!(compile(cycle, &["a"]).is_err());
        assert!(compile(json!({"a": {"type": "add", "a": {"connect": "b"}}}), &["a", "c"]).is_ok());
    }

    #[test]
    fn hue_wraps_around() {
        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
        assert!(close(adjust_hsv([1.0, 0.0, 0.0], [-120.0, 0.0, 0.0]), [0.0, 0.0, 1.0]));
        assert!(close(adjust_hsv([0.2, 0.6, 0.4], [360.0, 0.0, 0.0]), [0.2, 0.6, 0.4]));
        assert!(close(adjust_hsv([0.5, 0.5, 0.5], [0.0, 1.0, 0.0]), [0.5, 0.0, 0.0]));
    }
}
