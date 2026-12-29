//! The types of nodes and what they calculate.

use super::blur::{blur, everything, Kernel, Shape};
use super::raster::{
    divide, lerp, map_rgb, pow, premultiply, unpremultiply, zip, Boundary, Interpolation, Raster, Rgba, Sampling, BLACK,
    GAMMA,
};
use super::textures::Textures;
use crate::util::java::float_to_string;
use crate::util::json::{JsonExt, Value as Json};
use smallvec::SmallVec;
use std::borrow::Cow;
use std::sync::Arc;

/// Comparisons treat values that are this close as equal.
const EPSILON: f32 = 0.000_001;

/// The type of an input, with its default value.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Image(Rgba),
    Color(Rgba),
    Number(f32),
    Flag(bool),
    Text(&'static str),
    /// One of several names. The default is an index.
    Choice(&'static [&'static str], usize),
}

/// The value of an input. Everything but a text is an image, because an input of any type can be
/// connected to the output of a node. Single values and colours are images with one pixel, and
/// choices are stored as their index.
#[derive(Clone, Debug, PartialEq)]
pub struct Value {
    pub image: Arc<Raster>,
    pub text: Option<Arc<str>>,
}

impl Value {
    pub fn image(image: Raster) -> Self {
        Self { image: Arc::new(image), text: None }
    }

    fn color(color: Rgba) -> Self {
        Self::image(Raster::constant(color))
    }

    fn text(text: &str) -> Self {
        Self { text: Some(text.into()), ..Self::color(BLACK) }
    }
}

impl Kind {
    pub fn default_value(self) -> Value {
        match self {
            Self::Image(color) | Self::Color(color) => Value::color(color),
            Self::Number(v) => Value::color([v; 4]),
            Self::Flag(v) => Value::color([f32::from(u8::from(v)); 4]),
            Self::Text(v) => Value::text(v),
            Self::Choice(_, index) => Value::color([index as f32; 4]),
        }
    }

    pub fn parse(self, data: &Json) -> Result<Value, String> {
        if let Json::Array(items) = data {
            let numbers: Vec<f32> = items.iter().filter_map(JsonExt::f32).collect();
            return Ok(Value::color(match numbers[..] {
                [] => BLACK,
                [v] => [v; 4],
                [r, g] => [r, g, 0.0, 1.0],
                [r, g, b] => [r, g, b, 1.0],
                [r, g, b, a, ..] => [r, g, b, a],
            }));
        }
        let text = data.text().ok_or("it has to be a number, a text, an array or a connection")?;
        self.convert(Value::text(&text))
    }

    /// Converts the value of an input with another type.
    pub fn convert(self, value: Value) -> Result<Value, String> {
        let Some(text) = &value.text else { return Ok(value) };
        let number = match self {
            Self::Text(_) => return Ok(value),
            Self::Choice(names, _) if names.iter().any(|name| name.eq_ignore_ascii_case(text)) => {
                names.iter().take_while(|name| !name.eq_ignore_ascii_case(text)).count() as f32
            }
            _ => match text.trim().parse::<f32>() {
                Ok(v) if matches!(self, Self::Flag(_)) => f32::from(u8::from(v >= 1.0)),
                Ok(v) => v,
                Err(_) => match text.chars().next() {
                    Some('t' | 'T' | 'y' | 'Y') if !matches!(self, Self::Choice(..)) => 1.0,
                    Some('f' | 'F' | 'n' | 'N') if !matches!(self, Self::Choice(..)) => 0.0,
                    _ => return Err(format!("\"{text}\" is not a valid value")),
                },
            },
        };
        Ok(Value::color([number; 4]))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    AlphaMode,
    Blend,
    BlendNormals,
    Blur,
    Composite,
    Condition,
    GamutMap,
    Lut,
    Math,
    Matrix,
    NormalFromBump,
    NormaliseColor,
    Read,
    Remap,
    Resize,
    Shuffle,
    Transform,
    Write,
}

pub struct NodeType {
    pub name: &'static str,
    pub op: Op,
    pub inputs: &'static [(&'static str, Kind)],
}

impl NodeType {
    /// The index and the type of an input.
    pub fn input(&self, name: &str) -> Option<(usize, Kind)> {
        self.inputs.iter().position(|(n, _)| *n == name).map(|index| (index, self.inputs[index].1))
    }
}

const TRANSPARENT: Rgba = [0.0; 4];
const WHITE: Rgba = [1.0; 4];
const FLAT_NORMAL: Rgba = [0.5, 0.5, 1.0, 1.0];

const INPUT: (&str, Kind) = ("input", Kind::Image(BLACK));
const A: (&str, Kind) = ("a", Kind::Image(BLACK));
const B: (&str, Kind) = ("b", Kind::Image(BLACK));
const INTERPOLATION: (&str, Kind) = ("interpolation", Kind::Choice(&["nearest", "linear", "bicubic"], 0));
const BOUNDARY: (&str, Kind) = ("boundary", Kind::Choice(&["empty", "clip", "repeat"], 2));
const CHANNELS: &[&str] = &[
    "a.r",
    "a.g",
    "a.b",
    "a.a",
    "b.r",
    "b.g",
    "b.b",
    "b.a",
    "0",
    "1",
    "a.luminance",
    "a.maxComponent",
    "a.minComponent",
    "a.saturation",
    "b.luminance",
    "b.maxComponent",
    "b.minComponent",
    "b.saturation",
];

pub const NODE_TYPES: &[NodeType] = &[
    NodeType {
        name: "AlphaMode",
        op: Op::AlphaMode,
        inputs: &[
            INPUT,
            ("conversion", Kind::Choice(&["un-associated to associated", "associated to un-associated"], 0)),
        ],
    },
    NodeType {
        name: "Blend",
        op: Op::Blend,
        inputs: &[
            ("bottom", Kind::Image(BLACK)),
            ("top", Kind::Image(BLACK)),
            ("factor", Kind::Image(BLACK)),
            INTERPOLATION,
            BOUNDARY,
        ],
    },
    NodeType {
        name: "BlendNormals",
        op: Op::BlendNormals,
        inputs: &[
            ("bottom", Kind::Image(FLAT_NORMAL)),
            ("top", Kind::Image(FLAT_NORMAL)),
            ("factor", Kind::Image(BLACK)),
            INTERPOLATION,
            BOUNDARY,
        ],
    },
    NodeType {
        name: "Blur",
        op: Op::Blur,
        inputs: &[
            INPUT,
            ("radiusX", Kind::Number(1.0)),
            ("radiusY", Kind::Number(1.0)),
            ("radiusMode", Kind::Choice(&["pixels", "0-1", "everything"], 0)),
            ("radiusShape", Kind::Choice(&["round", "square"], 0)),
            ("kernel", Kind::Choice(&["box", "gaussian", "min", "max", "median", "standardDeviation"], 0)),
            BOUNDARY,
        ],
    },
    NodeType {
        name: "Composite",
        op: Op::Composite,
        inputs: &[
            ("blendMode", Kind::Choice(&["over", "add", "subtract", "multiply", "divide", "screen"], 0)),
            ("bottom", Kind::Image(BLACK)),
            ("top", Kind::Image(BLACK)),
            ("factor", Kind::Image(WHITE)),
            INTERPOLATION,
            BOUNDARY,
        ],
    },
    NodeType {
        name: "Condition",
        op: Op::Condition,
        inputs: &[
            A,
            B,
            ("ifFalse", Kind::Image(BLACK)),
            ("ifTrue", Kind::Image(BLACK)),
            ("condition", Kind::Choice(&["==", "!=", "<", "<=", ">", ">="], 0)),
            ("mode", Kind::Choice(&["r", "g", "b", "a", "individually"], 0)),
            INTERPOLATION,
            BOUNDARY,
        ],
    },
    NodeType {
        name: "GamutMap",
        op: Op::GamutMap,
        inputs: &[INPUT, ("luminance", Kind::Color([0.25, 0.625, 0.125, 0.0]))],
    },
    NodeType {
        name: "LUT",
        op: Op::Lut,
        inputs: &[INPUT, ("lutPath", Kind::Text("")), ("inverse", Kind::Flag(false))],
    },
    NodeType {
        name: "Math",
        op: Op::Math,
        inputs: &[
            (
                "operator",
                Kind::Choice(
                    &[
                        "add", "subtract", "multiply", "divide", "pow", "expn", "exp2", "exp10", "logn", "log2",
                        "log10", "min", "max", "normalise", "dot", "cross", "floor", "ceil", "fract", "modulo",
                    ],
                    0,
                ),
            ),
            A,
            B,
            INTERPOLATION,
            BOUNDARY,
        ],
    },
    NodeType {
        name: "Matrix",
        op: Op::Matrix,
        inputs: &[
            INPUT,
            ("outR", Kind::Color([1.0, 0.0, 0.0, 0.0])),
            ("outG", Kind::Color([0.0, 1.0, 0.0, 0.0])),
            ("outB", Kind::Color([0.0, 0.0, 1.0, 0.0])),
            ("outA", Kind::Color([0.0, 0.0, 0.0, 1.0])),
        ],
    },
    NodeType {
        name: "NormalFromBump",
        op: Op::NormalFromBump,
        inputs: &[
            INPUT,
            ("imageSizeInUnits", Kind::Number(16.0)),
            ("bumpHeightInUnits", Kind::Number(1.0)),
            BOUNDARY,
            ("derivativeMode", Kind::Choice(&["left", "right", "both"], 2)),
            ("ignoreTransparentPixels", Kind::Flag(true)),
        ],
    },
    NodeType {
        name: "NormaliseColor",
        op: Op::NormaliseColor,
        inputs: &[
            INPUT,
            ("outMin", Kind::Color(TRANSPARENT)),
            ("outMax", Kind::Color(WHITE)),
            ("outMidMode", Kind::Choice(&["none", "average", "median"], 0)),
        ],
    },
    NodeType {
        name: "Read",
        op: Op::Read,
        inputs: &[
            ("imageName", Kind::Text("@texture@")),
            ("linearise", Kind::Flag(false)),
            ("colorIfMissing", Kind::Color([-1.0; 4])),
        ],
    },
    NodeType {
        name: "Remap",
        op: Op::Remap,
        inputs: &[
            INPUT,
            ("inMin", Kind::Color(TRANSPARENT)),
            ("inMax", Kind::Color(WHITE)),
            ("outMin", Kind::Color(TRANSPARENT)),
            ("outMax", Kind::Color(WHITE)),
            ("gamma", Kind::Color(WHITE)),
            ("clamp", Kind::Flag(false)),
        ],
    },
    NodeType {
        name: "Resize",
        op: Op::Resize,
        inputs: &[
            INPUT,
            ("scaleWidth", Kind::Number(1.0)),
            ("scaleHeight", Kind::Number(1.0)),
            INTERPOLATION,
            BOUNDARY,
        ],
    },
    NodeType {
        name: "Shuffle",
        op: Op::Shuffle,
        inputs: &[
            A,
            B,
            ("outR", Kind::Choice(CHANNELS, 0)),
            ("outG", Kind::Choice(CHANNELS, 1)),
            ("outB", Kind::Choice(CHANNELS, 2)),
            ("outA", Kind::Choice(CHANNELS, 3)),
            INTERPOLATION,
            BOUNDARY,
        ],
    },
    NodeType {
        name: "Transform",
        op: Op::Transform,
        inputs: &[
            INPUT,
            ("translateX", Kind::Number(0.0)),
            ("translateY", Kind::Number(0.0)),
            ("rotate", Kind::Number(0.0)),
            ("scaleX", Kind::Number(1.0)),
            ("scaleY", Kind::Number(1.0)),
            ("pivotX", Kind::Number(0.5)),
            ("pivotY", Kind::Number(0.5)),
            ("coordinateSpace", Kind::Choice(&["pixels", "0-1"], 1)),
            INTERPOLATION,
            BOUNDARY,
        ],
    },
    NodeType {
        name: "Write",
        op: Op::Write,
        inputs: &[
            INPUT,
            ("imageName", Kind::Text("@texture@_pbr")),
            ("applyGamma", Kind::Flag(false)),
            ("isTemporary", Kind::Flag(false)),
        ],
    },
];

/// The most pixels that resizing can produce.
const MAX_PIXELS: usize = 1 << 27;

/// The values of the inputs of a node, in the order of its type.
pub struct Inputs<'a>(pub SmallVec<[&'a Value; 12]>);

impl<'a> Inputs<'a> {
    fn image(&self, index: usize) -> &'a Raster {
        &self.0[index].image
    }

    fn color(&self, index: usize) -> Rgba {
        self.image(index).first()
    }

    fn number(&self, index: usize) -> f32 {
        self.color(index)[0]
    }

    fn flag(&self, index: usize) -> bool {
        self.number(index) >= 0.5
    }

    fn text(&self, index: usize) -> Cow<'a, str> {
        match &self.0[index].text {
            Some(text) => Cow::Borrowed(text),
            None => Cow::Owned(float_to_string(self.number(index))),
        }
    }

    fn choice<T: Copy>(&self, index: usize, options: &[T]) -> T {
        options[(self.number(index) as usize).min(options.len() - 1)]
    }

    fn boundary(&self, index: usize) -> Boundary {
        self.choice(index, &[Boundary::Empty, Boundary::Clip, Boundary::Repeat])
    }

    /// Reads two inputs: the interpolation, and the boundary after it.
    fn sampling(&self, index: usize) -> Sampling {
        let interpolation = [Interpolation::Nearest, Interpolation::Linear, Interpolation::Cubic];
        Sampling { interpolation: self.choice(index, &interpolation), boundary: self.boundary(index + 1) }
    }
}

/// Runs a node. Nodes that write files have no result.
pub fn evaluate(op: Op, inputs: &Inputs, textures: &mut Textures) -> Result<Option<Raster>, String> {
    Ok(Some(match op {
        Op::AlphaMode => {
            let associate = inputs.choice(1, &[true, false]);
            inputs.image(0).map(|c| match associate {
                true => premultiply(c),
                false if c[3] > 0.000_000_001 => map_rgb(c, |v| v / c[3]),
                false => c,
            })
        }
        Op::Blend => {
            let images = [inputs.image(0), inputs.image(1), inputs.image(2)];
            Raster::combine(images, 2, inputs.sampling(3), |[bottom, top, factor]| lerp(bottom, top, factor[0]))
        }
        Op::BlendNormals => {
            let images = [inputs.image(0), inputs.image(1), inputs.image(2)];
            Raster::combine(images, 2, inputs.sampling(3), |[bottom, top, factor]| {
                blend_normals(bottom, top, factor[0])
            })
        }
        Op::Blur => blur_node(inputs),
        Op::Composite => {
            let mode = inputs.choice(0, &BLEND_MODES);
            let images = [inputs.image(1), inputs.image(2), inputs.image(3)];
            Raster::combine(images, 2, inputs.sampling(4), |[bottom, top, factor]| {
                composite(mode, bottom, top, factor[0])
            })
        }
        Op::Condition => {
            let comparison = inputs.choice(4, &COMPARISONS);
            let channel = inputs.choice(5, &[Some(0), Some(1), Some(2), Some(3), None]);
            let images = [inputs.image(0), inputs.image(1), inputs.image(2), inputs.image(3)];
            Raster::combine(images, 4, inputs.sampling(6), |[a, b, if_false, if_true]| match channel {
                Some(channel) if comparison.holds(a[channel], b[channel]) => if_true,
                Some(_) => if_false,
                None => std::array::from_fn(|i| if comparison.holds(a[i], b[i]) { if_true[i] } else { if_false[i] }),
            })
        }
        Op::GamutMap => {
            let factors = inputs.color(1);
            inputs.image(0).map(|c| gamut_map(c, factors))
        }
        Op::Lut => {
            let lut = textures.lut(&inputs.text(1))?;
            let inverse = inputs.flag(2);
            inputs.image(0).map(|[r, g, b, a]| {
                let [r, g, b] = if inverse { lut.apply_inverse([r, g, b]) } else { lut.apply([r, g, b]) };
                [r, g, b, a]
            })
        }
        Op::Math => {
            let operator = inputs.choice(0, &OPERATORS);
            Raster::combine([inputs.image(1), inputs.image(2)], 2, inputs.sampling(3), |[a, b]| operator.apply(a, b))
        }
        Op::Matrix => {
            let rows = [inputs.color(1), inputs.color(2), inputs.color(3), inputs.color(4)];
            inputs.image(0).map(|c| rows.map(|row| zip(row, c, |a, b| a * b).iter().sum()))
        }
        Op::NormalFromBump => normal_from_bump(inputs),
        Op::NormaliseColor => normalise_color(inputs),
        Op::Read => textures.read(&inputs.text(0), inputs.flag(1))?.unwrap_or(Raster::constant(inputs.color(2))),
        Op::Remap => remap_node(inputs),
        Op::Resize => {
            let (image, sampling) = (inputs.image(0), inputs.sampling(3));
            let size = |old: usize, scale: f32| (old as f32 * scale).max(1.0) as usize;
            let (width, height) = (size(image.width, inputs.number(1)), size(image.height, inputs.number(2)));
            if width.saturating_mul(height) > MAX_PIXELS {
                return Err(format!("an image with {width} x {height} pixels is too large"));
            }
            let scaled = |i: i32, from: usize, to: usize| i as f32 / from as f32 * to as f32;
            Raster::from_fn(width, height, |x, y| {
                image.sample(scaled(x, width, image.width), scaled(y, height, image.height), sampling)
            })
        }
        Op::Shuffle => {
            let channels = [2, 3, 4, 5].map(|i| (inputs.number(i) as usize).min(CHANNELS.len() - 1));
            Raster::combine([inputs.image(0), inputs.image(1)], 2, inputs.sampling(6), |[a, b]| {
                channels.map(|channel| shuffled_channel(channel, a, b))
            })
        }
        Op::Transform => transform(inputs),
        Op::Write => {
            let image = inputs.image(0);
            let image = match inputs.flag(2) {
                true => Cow::Owned(image.map(|c| map_rgb(c, |v| pow(v, 1.0 / GAMMA)))),
                false => Cow::Borrowed(image),
            };
            textures.write(&inputs.text(1), image, inputs.flag(3))?;
            return Ok(None);
        }
    }))
}

fn blend_normals(bottom: Rgba, top: Rgba, factor: f32) -> Rgba {
    let unpack = |[x, y, z, _]: Rgba| [x * 2.0 - 1.0, y * 2.0 - 1.0, z, 1.0];
    let [x, y, z, _] = lerp(unpack(bottom), unpack(top), factor);
    let length = (x * x + y * y + z * z).sqrt();
    let [x, y, z] = [x, y, z].map(|v| divide(v, length));
    [(x + 1.0) / 2.0, (y + 1.0) / 2.0, z, 1.0]
}

fn blur_node(inputs: &Inputs) -> Raster {
    let image = inputs.image(0);
    if image.is_constant() {
        return image.clone();
    }
    let kernel = inputs.choice(
        5,
        &[Kernel::Box, Kernel::Gaussian, Kernel::Min, Kernel::Max, Kernel::Median, Kernel::StandardDeviation],
    );
    // Pixels are square, so both radii depend on the width.
    let scale = match inputs.choice(3, &[Some(1.0), Some(image.width as f32), None]) {
        Some(scale) => scale,
        None => return Raster::constant(everything(image, kernel)),
    };
    let radius = [inputs.number(1) * scale, inputs.number(2) * scale];
    blur(image, kernel, radius, inputs.choice(4, &[Shape::Round, Shape::Square]), inputs.boundary(6))
}

#[derive(Clone, Copy)]
enum BlendMode {
    Over,
    Add,
    Subtract,
    Multiply,
    Divide,
    Screen,
}

const BLEND_MODES: [BlendMode; 6] = [
    BlendMode::Over,
    BlendMode::Add,
    BlendMode::Subtract,
    BlendMode::Multiply,
    BlendMode::Divide,
    BlendMode::Screen,
];

fn composite(mode: BlendMode, bottom: Rgba, top: Rgba, factor: f32) -> Rgba {
    let bottom = premultiply(bottom);
    let cover = top[3];
    let mixed = |b: f32, t: f32| t * cover + b * (1.0 - cover);
    let mut out = zip(bottom, top, |b, t| match mode {
        BlendMode::Over => mixed(b, t),
        BlendMode::Add => b + t * cover,
        BlendMode::Subtract => b - t * cover,
        BlendMode::Multiply => mixed(b, b * t),
        BlendMode::Divide => mixed(b, b / t),
        BlendMode::Screen => mixed(b, 1.0 - (1.0 - b) * (1.0 - t)),
    });
    out[3] = 1.0 - (1.0 - bottom[3]) * (1.0 - cover);
    lerp(bottom, unpremultiply(out), factor)
}

#[derive(Clone, Copy)]
enum Comparison {
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

const COMPARISONS: [Comparison; 6] = [
    Comparison::Equal,
    Comparison::NotEqual,
    Comparison::Less,
    Comparison::LessOrEqual,
    Comparison::Greater,
    Comparison::GreaterOrEqual,
];

impl Comparison {
    fn holds(self, a: f32, b: f32) -> bool {
        let same = (a - b).abs() < EPSILON;
        match self {
            Self::Equal => same,
            Self::NotEqual => !same,
            Self::Less => a < b && !same,
            Self::LessOrEqual => a <= b || same,
            Self::Greater => a > b && !same,
            Self::GreaterOrEqual => a >= b || same,
        }
    }
}

/// Moves colours with negative channels towards grey until they are not negative any more, without
/// changing the luminance.
fn gamut_map([r, g, b, a]: Rgba, factors: Rgba) -> Rgba {
    let luminance = |[r, g, b]: [f32; 3]| r * factors[0] + g * factors[1] + b * factors[2];
    let lowest = r.min(g).min(b).min(0.0);
    let raised = [r - lowest, g - lowest, b - lowest];
    let scale = luminance([r, g, b]).max(0.0) / luminance(raised).max(0.000_01);
    let [r, g, b] = if lowest < 0.0 { raised.map(|v| v * scale) } else { raised };
    [r, g, b, a]
}

#[derive(Clone, Copy)]
enum Operator {
    Each(fn(f32, f32) -> f32),
    Normalise,
    Dot,
    Cross,
}

const OPERATORS: [Operator; 20] = [
    Operator::Each(|a, b| a + b),
    Operator::Each(|a, b| a - b),
    Operator::Each(|a, b| a * b),
    Operator::Each(divide),
    Operator::Each(pow),
    Operator::Each(|a, _| pow(std::f32::consts::E, a)),
    Operator::Each(|a, _| pow(2.0, a)),
    Operator::Each(|a, _| pow(10.0, a)),
    Operator::Each(|a, _| a.ln()),
    Operator::Each(|a, _| a.log2()),
    Operator::Each(|a, _| a.log10()),
    Operator::Each(f32::min),
    Operator::Each(f32::max),
    Operator::Normalise,
    Operator::Dot,
    Operator::Cross,
    Operator::Each(|a, _| a.floor()),
    Operator::Each(|a, _| a.ceil()),
    Operator::Each(|a, _| a - a.floor()),
    Operator::Each(|a, b| {
        let quotient = divide(a, b);
        (quotient - quotient.floor()) * b
    }),
];

impl Operator {
    /// Operators on vectors keep the alpha of the first one.
    fn apply(self, a: Rgba, b: Rgba) -> Rgba {
        let dot = |a: Rgba, b: Rgba| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        match self {
            Self::Each(f) => zip(a, b, f),
            Self::Normalise => {
                let length = dot(a, a).sqrt();
                map_rgb(a, |v| if length > 0.000_000_01 { v / length } else { 0.0 })
            }
            Self::Dot => {
                let value = dot(a, b);
                map_rgb(a, |_| value)
            }
            Self::Cross => {
                [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0], a[3]]
            }
        }
    }
}

fn normal_from_bump(inputs: &Inputs) -> Raster {
    let image = inputs.image(0);
    let boundary = inputs.boundary(3);
    // Which neighbours are used: the one before the pixel, and the one after it.
    let (before, after) = inputs.choice(4, &[(true, false), (false, true), (true, true)]);
    let ignore_transparent = inputs.flag(5);
    // Pixels are square, so the width decides the size in both directions.
    let scale = inputs.number(2) / (inputs.number(1) / image.width as f32);

    Raster::from_fn(image.width, image.height, |x, y| {
        let center = image.pixel(x, y, boundary)[0];
        let height = |x: i32, y: i32| {
            let [height, .., alpha] = image.pixel(x, y, boundary);
            if ignore_transparent && alpha <= 0.01 { center } else { height }
        };
        let slope = |dx: i32, dy: i32| {
            let from = if before { height(x - dx, y - dy) } else { center };
            let to = if after { height(x + dx, y + dy) } else { center };
            (to - from) / if before && after { 2.0 } else { 1.0 } * scale
        };
        // Images start at the top, but in normal maps up is positive.
        let (nx, ny) = (-slope(1, 0), slope(0, 1));
        let length = (nx * nx + ny * ny + 1.0).sqrt();
        [(nx / length + 1.0) / 2.0, (ny / length + 1.0) / 2.0, (1.0 / length + 1.0) / 2.0, 1.0]
    })
}

/// Stretches the range of each channel. Without a median, the range always includes opaque black.
fn normalise_color(inputs: &Inputs) -> Raster {
    let image = inputs.image(0);
    let count = image.pixels.len();
    let (mut min, mut max) = (BLACK, BLACK);
    let mut middle = None;
    match inputs.choice(3, &[MiddleMode::None, MiddleMode::Average, MiddleMode::Median]) {
        MiddleMode::Median => {
            let sorted: [Vec<f32>; 4] = std::array::from_fn(|channel| {
                let mut values: Vec<f32> = image.pixels.iter().map(|p| p[channel]).collect();
                values.sort_unstable_by(f32::total_cmp);
                values
            });
            let at = |index: usize| std::array::from_fn(|channel| sorted[channel][index]);
            (min, max, middle) = (at(0), at(count - 1), Some(at(count / 2)));
        }
        mode => {
            let (mut sum, mut visible) = ([0.0; 4], 0.0);
            for pixel in &image.pixels {
                min = zip(min, *pixel, f32::min);
                max = zip(max, *pixel, f32::max);
                if pixel[3] > 0.0 {
                    sum = zip(sum, *pixel, |sum, v| sum + v);
                    visible += 1.0;
                }
            }
            if let MiddleMode::Average = mode {
                middle = Some(zip(sum, [visible, visible, visible, count as f32], divide));
            }
        }
    }

    let scale = zip(max, min, |max, min| max - min);
    let gamma = middle.map(|middle| {
        let middle = zip(zip(middle, min, |v, min| v - min), scale, divide);
        middle.map(|v| (0.5f32.ln() / v.ln()).clamp(0.1, 10.0))
    });
    let (out_min, out_max) = (inputs.color(1), inputs.color(2));
    let out_scale = zip(out_max, out_min, |max, min| max - min);
    image.map(|color| {
        let color = zip(zip(color, min, |v, min| v - min), scale, divide);
        let color = gamma.map_or(color, |gamma| zip(color, gamma, pow));
        zip(zip(color, out_scale, |v, scale| v * scale), out_min, |v, min| v + min)
    })
}

/// Which value ends up in the middle between the darkest and the brightest one.
#[derive(Clone, Copy)]
enum MiddleMode {
    None,
    Average,
    Median,
}

fn remap_node(inputs: &Inputs) -> Raster {
    let [in_min, in_max, out_min, out_max, gamma] = [1, 2, 3, 4, 5].map(|i| inputs.color(i));
    let clamp = inputs.flag(6);
    inputs.image(0).map(|color| {
        std::array::from_fn(|i| {
            let mut v = divide(color[i] - in_min[i], in_max[i] - in_min[i]);
            if clamp {
                v = v.clamp(0.0, 1.0);
            }
            pow(v, gamma[i]) * (out_max[i] - out_min[i]) + out_min[i]
        })
    })
}

/// `channel` is an index into [`CHANNELS`].
fn shuffled_channel(channel: usize, a: Rgba, b: Rgba) -> f32 {
    let from = if matches!(channel, 0..=3 | 10..=13) { a } else { b };
    let [red, green, blue, _] = from;
    let (min, max) = (red.min(green).min(blue), red.max(green).max(blue));
    match channel {
        0..=7 => from[channel % 4],
        8 => 0.0,
        9 => 1.0,
        10 | 14 => red * 0.2126 + green * 0.7152 + blue * 0.0722,
        11 | 15 => max,
        12 | 16 => min,
        _ => (max - min) / max.max(0.000_01),
    }
}

fn transform(inputs: &Inputs) -> Raster {
    let image = inputs.image(0);
    let (width, height) = (image.width as f32, image.height as f32);
    let [unit_x, unit_y] = inputs.choice(8, &[[1.0, 1.0], [width, height]]);
    let (translate_x, translate_y) = (inputs.number(1) * unit_x, inputs.number(2) * unit_y);
    let (pivot_x, pivot_y) = (inputs.number(6) * unit_x, inputs.number(7) * unit_y);
    let (scale_x, scale_y) = (inputs.number(4), inputs.number(5));
    let (sin, cos) = inputs.number(3).to_radians().sin_cos();
    let sampling = inputs.sampling(9);
    Raster::from_fn(image.width, image.height, |x, y| {
        let x = (x as f32 + 0.5 - pivot_x) / scale_x;
        let y = (y as f32 + 0.5 - pivot_y) / scale_y;
        let (x, y) = (x * cos - y * sin, x * sin + y * cos);
        image.sample(x + pivot_x - translate_x, y + pivot_y - translate_y, sampling)
    })
}
