//! The dynamically typed values that flow through a modifier graph.

use crate::nbt::Tag;
use crate::util::intern::intern_str;
use crate::util::java::float_to_string;
use crate::util::json::{JsonExt, ObjectExt, Value as Json};
use std::borrow::Cow;
use std::sync::Arc;

/// Repeating a text or an array never makes it longer than this.
const MAX_REPEATED_LEN: usize = 1 << 16;

#[derive(Clone, Debug)]
pub enum Value<'a> {
    Null,
    /// One to four numbers. The components beyond `len` hold what reading them yields: a copy of
    /// the last component, or 1 for the fourth one.
    Floats { len: u8, v: [f32; 4] },
    Int(i32),
    Long(i64),
    Bool(bool),
    Text(Cow<'a, str>),
    Array(Arc<[Value<'a>]>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueType {
    Null,
    Floats(u8),
    Int,
    Long,
    Bool,
    Text,
    Array,
}

impl ValueType {
    pub fn from_name(name: &str) -> Option<Self> {
        const NAMES: [(&str, ValueType); 10] = [
            ("null", ValueType::Null),
            ("float", ValueType::Floats(1)),
            ("float2", ValueType::Floats(2)),
            ("float3", ValueType::Floats(3)),
            ("float4", ValueType::Floats(4)),
            ("int", ValueType::Int),
            ("long", ValueType::Long),
            ("bool", ValueType::Bool),
            ("string", ValueType::Text),
            ("array", ValueType::Array),
        ];
        NAMES.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, t)| *t)
    }
}

/// Operations whose result has the type of the first operand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arithmetic {
    Add,
    Subtract,
    Multiply,
    Divide,
    Pow,
    Min,
    Max,
}

/// Unlike `f32::min`, this keeps a NaN from either side.
fn min(a: f32, b: f32) -> f32 {
    if a < b || a.is_nan() { a } else { b }
}

fn max(a: f32, b: f32) -> f32 {
    if a > b || a.is_nan() { a } else { b }
}

impl Arithmetic {
    fn floats(self, a: f32, b: f32) -> f32 {
        match self {
            Self::Add => a + b,
            Self::Subtract => a - b,
            Self::Multiply => a * b,
            Self::Divide => a / b,
            Self::Pow => f64::from(a).powf(f64::from(b)) as f32,
            Self::Min => min(a, b),
            Self::Max => max(a, b),
        }
    }

    /// Dividing by zero gives zero.
    fn integers(self, a: i64, b: i64) -> i64 {
        match self {
            Self::Add => a.wrapping_add(b),
            Self::Subtract => a.wrapping_sub(b),
            Self::Multiply => a.wrapping_mul(b),
            Self::Divide => a.checked_div(b).unwrap_or(0),
            Self::Pow => (a as f64).powf(b as f64) as i64,
            Self::Min => a.min(b),
            Self::Max => a.max(b),
        }
    }

    fn bools(self, a: bool, b: bool) -> bool {
        match self {
            Self::Add | Self::Divide | Self::Max => a || b,
            Self::Subtract => a && !b,
            Self::Multiply | Self::Pow | Self::Min => a && b,
        }
    }

    fn texts<'a>(self, a: &Cow<'a, str>, b: &Value<'a>) -> Cow<'a, str> {
        match self {
            Self::Add => Cow::Owned(format!("{a}{}", b.text())),
            Self::Subtract => Cow::Owned(a.replace(&*b.text(), "")),
            Self::Multiply | Self::Pow => Cow::Owned(a.repeat(repeats(a.len(), b))),
            Self::Divide => {
                let len = shortened(a.chars().count(), b);
                Cow::Owned(a.chars().take(len).collect())
            }
            Self::Min | Self::Max => {
                let b = b.text();
                let take_other = if self == Self::Min { b.len() < a.len() } else { b.len() > a.len() };
                if take_other { b } else { a.clone() }
            }
        }
    }

    fn arrays<'a>(self, a: &Arc<[Value<'a>]>, b: &Value<'a>) -> Value<'a> {
        Value::Array(match self {
            Self::Add => a.iter().cloned().chain(b.items().iter().cloned()).collect(),
            Self::Subtract => {
                let removed = b.items();
                a.iter().filter(|v| !removed.iter().any(|r| v.equals(r))).cloned().collect()
            }
            Self::Multiply | Self::Pow => {
                std::iter::repeat_n(a, repeats(a.len(), b)).flat_map(|a| a.iter().cloned()).collect()
            }
            Self::Divide => a[..shortened(a.len(), b)].into(),
            Self::Min | Self::Max => return Value::Null,
        })
    }

    pub fn apply<'a>(self, a: &Value<'a>, b: &Value<'a>) -> Value<'a> {
        match a {
            Value::Null => b.clone(),
            Value::Floats { len, v } => {
                let other = b.rgba();
                Value::floats(*len, std::array::from_fn(|i| self.floats(v[i], other[i])))
            }
            // Raising to a power saturates, everything else wraps around.
            Value::Int(a) if self == Self::Pow => Value::Int(f64::from(*a).powf(f64::from(b.int())) as i32),
            Value::Int(a) => Value::Int(self.integers(i64::from(*a), i64::from(b.int())) as i32),
            Value::Long(a) => Value::Long(self.integers(*a, b.long())),
            Value::Bool(a) => Value::Bool(self.bools(*a, b.bool())),
            Value::Text(a) => Value::Text(self.texts(a, b)),
            Value::Array(a) => self.arrays(a, b),
        }
    }
}

fn repeats(len: usize, count: &Value) -> usize {
    usize::try_from(count.int()).unwrap_or(0).min(MAX_REPEATED_LEN / len.max(1))
}

fn shortened(len: usize, divisor: &Value) -> usize {
    usize::try_from(divisor.int()).ok().and_then(|d| len.checked_div(d)).unwrap_or(0)
}

impl<'a> Value<'a> {
    pub const fn float(v: f32) -> Self {
        Self::Floats { len: 1, v: [v, v, v, 1.0] }
    }

    pub const fn text_ref(text: &'a str) -> Self {
        Self::Text(Cow::Borrowed(text))
    }

    /// Only the first `len` components of `v` are used.
    pub const fn floats(len: u8, v: [f32; 4]) -> Self {
        let [r, g, b, _] = v;
        let v = match len {
            0 | 1 => [r, r, r, 1.0],
            2 => [r, g, g, 1.0],
            3 => [r, g, b, 1.0],
            _ => v,
        };
        Self::Floats { len, v }
    }

    pub const fn float3([x, y, z]: [f32; 3]) -> Self {
        Self::floats(3, [x, y, z, 1.0])
    }

    pub fn from_tag(tag: &'a Tag) -> Self {
        match tag {
            Tag::Byte(_) | Tag::Short(_) | Tag::Int(_) => Self::Int(tag.as_i32()),
            Tag::Long(v) => Self::Long(*v),
            Tag::Float(_) | Tag::Double(_) => Self::float(tag.as_f32()),
            Tag::String(v) => Self::text_ref(v),
            Tag::List(items) => Self::Array(items.iter().map(Self::from_tag).collect()),
            Tag::Compound(_) | Tag::ByteArray(_) | Tag::IntArray(_) | Tag::LongArray(_) => Self::Null,
        }
    }

    /// Objects such as `{"x": 1, "y": 2}` or `{"r": 1, "g": 1, "b": 0}` are vectors. Texts are
    /// interned, so that copying them does not allocate.
    pub fn from_json(json: &Json) -> Value<'static> {
        match json {
            Json::Null => Value::Null,
            Json::Bool(v) => Value::Bool(*v),
            Json::Number(_) => Value::float(json.f32().unwrap_or(0.0)),
            Json::String(v) => Value::text_ref(intern_str(v)),
            Json::Array(items) => Value::Array(items.iter().map(Value::from_json).collect()),
            Json::Object(_) => {
                let v = [["x", "r"], ["y", "g"], ["z", "b"], ["w", "a"]]
                    .map(|names| names.iter().find_map(|n| json.get_f32(n)));
                let len = v.iter().rposition(Option::is_some).map_or(0, |i| i + 1);
                let [x, y, z, w] = v;
                match len {
                    0 => Value::Null,
                    _ => {
                        let or_zero = |v: Option<f32>| v.unwrap_or(0.0);
                        Value::floats(len as u8, [or_zero(x), or_zero(y), or_zero(z), w.unwrap_or(1.0)])
                    }
                }
            }
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub fn rgba(&self) -> [f32; 4] {
        let same = |v: f32| [v, v, v, 1.0];
        match self {
            Self::Null => [0.0; 4],
            Self::Floats { v, .. } => *v,
            Self::Int(v) => same(*v as f32),
            Self::Long(v) => same(*v as f32),
            Self::Bool(v) => same(f32::from(u8::from(*v))),
            Self::Text(v) => same(v.trim().parse().unwrap_or(0.0)),
            Self::Array(items) => {
                let item = |i: usize| items.get(i.min(items.len().wrapping_sub(1))).map_or(0.0, Self::x);
                [item(0), item(1), item(2), items.get(3).map_or(1.0, Self::x)]
            }
        }
    }

    pub fn xyz(&self) -> [f32; 3] {
        let [x, y, z, _] = self.rgba();
        [x, y, z]
    }

    pub fn x(&self) -> f32 {
        self.rgba()[0]
    }

    pub fn int(&self) -> i32 {
        match self {
            Self::Null => 0,
            Self::Floats { v, .. } => v[0] as i32,
            Self::Int(v) => *v,
            Self::Long(v) => *v as i32,
            Self::Bool(v) => i32::from(*v),
            Self::Text(v) => v.parse().unwrap_or(0),
            Self::Array(items) => items.first().map_or(0, Self::int),
        }
    }

    pub fn long(&self) -> i64 {
        match self {
            Self::Floats { v, .. } => v[0] as i64,
            Self::Long(v) => *v,
            Self::Text(v) => v.parse().unwrap_or(0),
            Self::Array(items) => items.first().map_or(0, Self::long),
            other => i64::from(other.int()),
        }
    }

    pub fn bool(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Floats { v, .. } => v[0] >= 0.5,
            Self::Int(v) => *v > 0,
            Self::Long(v) => *v > 0,
            Self::Bool(v) => *v,
            Self::Text(v) => v.eq_ignore_ascii_case("true") || v == "1",
            Self::Array(items) => items.first().is_some_and(Self::bool),
        }
    }

    pub fn text(&self) -> Cow<'a, str> {
        match self {
            Self::Null => Cow::Borrowed("null"),
            Self::Floats { v, .. } => Cow::Owned(float_to_string(v[0])),
            Self::Int(v) => Cow::Owned(v.to_string()),
            Self::Long(v) => Cow::Owned(v.to_string()),
            Self::Bool(v) => Cow::Borrowed(if *v { "true" } else { "false" }),
            Self::Text(v) => v.clone(),
            Self::Array(items) => items.first().map_or(Cow::Borrowed(""), Self::text),
        }
    }

    /// The items of an array. Anything else but null is an array with one item.
    fn items(&self) -> Arc<[Value<'a>]> {
        match self {
            Self::Null => Arc::new([]),
            Self::Array(items) => items.clone(),
            other => Arc::new([other.clone()]),
        }
    }

    fn type_of(&self) -> ValueType {
        match self {
            Self::Null => ValueType::Null,
            Self::Floats { len, .. } => ValueType::Floats(*len),
            Self::Int(_) => ValueType::Int,
            Self::Long(_) => ValueType::Long,
            Self::Bool(_) => ValueType::Bool,
            Self::Text(_) => ValueType::Text,
            Self::Array(_) => ValueType::Array,
        }
    }

    pub fn cast(&self, to: ValueType) -> Value<'a> {
        match to {
            ValueType::Null => Value::Null,
            ValueType::Floats(len) => Value::floats(len, self.rgba()),
            ValueType::Int => Value::Int(self.int()),
            ValueType::Long => Value::Long(self.long()),
            ValueType::Bool => Value::Bool(self.bool()),
            ValueType::Text => Value::Text(self.text()),
            ValueType::Array => Value::Array(self.items()),
        }
    }

    /// Compares after converting `other` to the type of this value.
    pub fn equals(&self, other: &Value<'a>) -> bool {
        if self.type_of() != other.type_of() {
            return self.equals(&other.cast(self.type_of()));
        }
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Floats { v: a, .. }, Self::Floats { v: b, .. }) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Long(a), Self::Long(b)) => a == b,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Text(a), Self::Text(b)) => a == b,
            (Self::Array(a), Self::Array(b)) => a.len() == b.len() && a.iter().zip(&**b).all(|(a, b)| a.equals(b)),
            _ => false,
        }
    }

    /// Applies a function to every number. Values that are not numbers become null.
    pub fn map(&self, f: impl Fn(f64) -> f64) -> Value<'a> {
        match self {
            Self::Floats { len, v } => Value::floats(*len, v.map(|v| f(f64::from(v)) as f32)),
            Self::Int(v) => Value::Int(f(f64::from(*v)) as i32),
            Self::Long(v) => Value::Long(f(*v as f64) as i64),
            _ => Value::Null,
        }
    }

    pub fn normalise(&self) -> Value<'a> {
        match self {
            Self::Floats { len: 1, .. } => Value::float(1.0),
            Self::Floats { len, v } => {
                let sum: f32 = v[..usize::from(*len)].iter().map(|v| v * v).sum();
                let length = f64::from(sum).sqrt().max(0.00001);
                Value::floats(*len, v.map(|v| (f64::from(v) / length) as f32))
            }
            Self::Int(_) => Value::Int(1),
            Self::Long(_) => Value::Long(1),
            _ => Value::Null,
        }
    }

    pub fn lerp(&self, other: &Value<'a>, factor: &Value<'a>) -> Value<'a> {
        let [tx, ty, tz, _] = factor.rgba();
        let mix = |a: f32, b: f32, t: f32| a * (1.0 - t) + b * t;
        match self {
            Self::Floats { len, v } => {
                // The alpha follows the first factor, because reading it from a single number
                // would always give 1.
                let (o, t) = (other.rgba(), [tx, ty, tz, tx]);
                Value::floats(*len, std::array::from_fn(|i| mix(v[i], o[i], t[i])))
            }
            Self::Int(v) => Value::Int(mix(*v as f32, other.int() as f32, tx) as i32),
            Self::Long(v) => Value::Long(mix(*v as f32, other.long() as f32, tx) as i64),
            _ => Value::Null,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    #[test]
    fn missing_components_repeat() {
        assert_eq!(Value::from_json(&json!({"x": 1, "y": 2})).rgba(), [1.0, 2.0, 2.0, 1.0]);
        assert_eq!(Value::from_json(&json!({"b": 3})).rgba(), [0.0, 0.0, 3.0, 1.0]);
        assert_eq!(Value::from_json(&json!([4, 5])).rgba(), [4.0, 5.0, 5.0, 1.0]);
        assert_eq!(Value::from_json(&json!([])).rgba(), [0.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn results_have_the_type_of_the_first_operand() {
        let text = |s| Value::text_ref(s);
        let int = Arithmetic::Add.apply(&Value::Int(3), &Value::float(1.9));
        assert!(matches!(int, Value::Int(4)));
        assert_eq!(Arithmetic::Add.apply(&text("a"), &Value::float(1.0)).text(), "a1.0");
        assert_eq!(Arithmetic::Multiply.apply(&text("ab"), &Value::Int(2)).text(), "abab");
        assert_eq!(Arithmetic::Divide.apply(&text("abcd"), &Value::Int(2)).text(), "ab");
        assert!(matches!(Arithmetic::Divide.apply(&Value::Int(3), &Value::Int(0)), Value::Int(0)));
        assert!(matches!(Arithmetic::Multiply.apply(&text("a"), &Value::Int(i32::MAX)), Value::Text(_)));
    }

    #[test]
    fn equality_converts() {
        assert!(Value::Bool(false).equals(&Value::Bool(false)));
        assert!(Value::text_ref("1.0").equals(&Value::float(1.0)));
        assert!(!Value::Int(2).equals(&Value::Null));
    }
}
