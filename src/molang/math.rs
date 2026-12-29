use super::value::Value;
use crate::util::java::{round_half_up, JavaRandom};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MathFn {
    Abs,
    Acos,
    Asin,
    Atan,
    Atan2,
    Ceil,
    Clamp,
    Cos,
    DieRoll,
    DieRollInteger,
    Exp,
    Floor,
    HermiteBlend,
    Lerp,
    LerpRotate,
    Ln,
    Max,
    Min,
    MinAngle,
    Mod,
    Pi,
    Pow,
    Random,
    RandomInteger,
    Round,
    Sin,
    Sqrt,
    Trunc,
}

/// More dice than anybody needs, but few enough to survive garbage.
const MAX_ROLLS: f32 = 10_000.0;

impl MathFn {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "abs" => Self::Abs,
            "acos" => Self::Acos,
            "asin" => Self::Asin,
            "atan" => Self::Atan,
            "atan2" => Self::Atan2,
            "ceil" => Self::Ceil,
            "clamp" => Self::Clamp,
            "cos" => Self::Cos,
            "die_roll" => Self::DieRoll,
            "die_roll_integer" => Self::DieRollInteger,
            "exp" => Self::Exp,
            "floor" => Self::Floor,
            "hermite_blend" => Self::HermiteBlend,
            "lerp" => Self::Lerp,
            "lerprotate" => Self::LerpRotate,
            "ln" => Self::Ln,
            "max" => Self::Max,
            "min" => Self::Min,
            "min_angle" => Self::MinAngle,
            "mod" => Self::Mod,
            "pi" => Self::Pi,
            "pow" => Self::Pow,
            "random" => Self::Random,
            "random_integer" => Self::RandomInteger,
            "round" => Self::Round,
            "sin" => Self::Sin,
            "sqrt" => Self::Sqrt,
            "trunc" => Self::Trunc,
            _ => return None,
        })
    }

    pub fn is_random(self) -> bool {
        matches!(self, Self::DieRoll | Self::DieRollInteger | Self::Random | Self::RandomInteger)
    }

    /// Angles are in degrees. Missing arguments count as zero.
    pub fn eval(self, args: &[Value], random: &mut JavaRandom) -> f32 {
        let arg = |i: usize| args.get(i).map_or(0.0, Value::as_number);
        let (a, b, c) = (arg(0), arg(1), arg(2));
        let wide = f64::from(a);
        match self {
            Self::Abs => a.abs(),
            Self::Acos => wide.acos().to_degrees() as f32,
            Self::Asin => wide.asin().to_degrees() as f32,
            Self::Atan => wide.atan().to_degrees() as f32,
            Self::Atan2 => wide.atan2(b.into()).to_degrees() as f32,
            Self::Ceil => a.ceil(),
            Self::Clamp => a.min(c).max(b),
            Self::Cos => wide.to_radians().cos() as f32,
            Self::DieRoll => rolls(a).map(|_| random.next_float() * (c - b) + b).sum(),
            Self::DieRollInteger => rolls(a).map(|_| random_integer(random, b, c)).sum(),
            Self::Exp => wide.exp() as f32,
            Self::Floor => a.floor(),
            Self::HermiteBlend => 3.0 * a * a - 2.0 * a * a * a,
            Self::Lerp => b * c + a * (1.0 - c),
            Self::LerpRotate => a + wrap_angle(b - a) * c,
            Self::Ln => wide.ln() as f32,
            Self::Max => a.max(b),
            Self::Min => a.min(b),
            Self::MinAngle => wrap_angle(a),
            Self::Mod => {
                let v = a / b;
                (v - v.floor()) * b
            }
            Self::Pi => std::f32::consts::PI,
            Self::Pow => wide.powf(b.into()) as f32,
            Self::Random => random.next_float() * (b - a) + a,
            Self::RandomInteger => random_integer(random, a, b),
            Self::Round => round_half_up(a) as f32,
            Self::Sin => wide.to_radians().sin() as f32,
            Self::Sqrt => wide.sqrt() as f32,
            Self::Trunc => a.trunc(),
        }
    }
}

fn rolls(count: f32) -> std::ops::Range<u32> {
    0..count.clamp(0.0, MAX_ROLLS).ceil() as u32
}

/// Both ends can be returned.
fn random_integer(random: &mut JavaRandom, low: f32, high: f32) -> f32 {
    let (low, high) = (low as i32, high as i32);
    random.next_int_range(low, high.saturating_add(1)) as f32
}

/// Moves an angle into -180..180.
fn wrap_angle(angle: f32) -> f32 {
    let v = (angle + 180.0) / 360.0;
    (v - v.floor()) * 360.0 - 180.0
}
