use super::native::{Class, Native};
use super::{Arithmetic, Constant, Operator};
use crate::model::baked::BlockPos;
use crate::nbt::{Compound, Tag};
use crate::util::java;
use crate::world::block::Block;
use indexmap::IndexMap;
use rustc_hash::FxBuildHasher;
use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

/// Containers can contain themselves, so comparing and converting them stops at some depth.
const MAX_DEPTH: u32 = 32;

pub type Entries<'a> = IndexMap<Cow<'a, str>, Value<'a>, FxBuildHasher>;

/// A value while code runs. Tags and strings are borrowed from the block and from the code.
#[derive(Clone)]
pub enum Value<'a> {
    Null,
    Int(i64),
    Float(f32),
    Bool(bool),
    Text(Cow<'a, str>),
    /// Also used for arrays, whose keys are `0`, `1` and so on. Copies share the content.
    Dict(Rc<RefCell<Entries<'a>>>),
    Compound(&'a Compound),
    List(&'a [Tag]),
    /// The block or entity that is being built.
    This,
    Block(&'a Block, BlockPos),
    Function(u16),
    Class(Class),
    Native(Native),
    /// A function together with the value it was taken from.
    Method(Native, Rc<Value<'a>>),
}

pub type Error = Cow<'static, str>;

impl<'a> Value<'a> {
    pub fn dict(entries: Entries<'a>) -> Self {
        Self::Dict(Rc::new(RefCell::new(entries)))
    }

    pub fn array(values: impl IntoIterator<Item = Value<'a>>) -> Self {
        Self::dict(values.into_iter().enumerate().map(|(i, v)| (index_name(i), v)).collect())
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub fn is_container(&self) -> bool {
        matches!(self, Self::Dict(_) | Self::Compound(_) | Self::List(_) | Self::This)
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Int(_) => "int",
            Self::Float(_) => "float",
            Self::Bool(_) => "bool",
            Self::Text(_) => "string",
            Self::Dict(_) | Self::Compound(_) => "dict",
            Self::List(_) => "list",
            Self::This => "thisBlock",
            Self::Block(..) => "block",
            Self::Function(_) | Self::Native(_) | Self::Method(..) => "function",
            Self::Class(_) => "class",
        }
    }

    fn unsupported<T>(&self, what: &str) -> Result<T, Error> {
        Err(format!("a value of type {} {what}", self.type_name()).into())
    }

    pub fn as_bool(&self) -> Result<bool, Error> {
        Ok(match self {
            Self::Null => false,
            Self::Int(v) => *v > 0,
            Self::Float(v) => *v >= 0.5,
            Self::Bool(v) => *v,
            Self::Text(v) => v.starts_with(['t', 'T', 'y', 'Y', '1']) || parse_float(v) > 0.5,
            Self::Dict(v) => !v.borrow().is_empty(),
            Self::Compound(v) => !v.is_empty(),
            Self::List(v) => !v.is_empty(),
            Self::This | Self::Function(_) => true,
            _ => return self.unsupported("is neither true nor false"),
        })
    }

    pub fn as_int(&self) -> Result<i64, Error> {
        Ok(match self {
            Self::Null => 0,
            Self::Int(v) => *v,
            Self::Float(v) => *v as i64,
            Self::Bool(v) => i64::from(*v),
            Self::Text(v) => v.parse().unwrap_or_else(|_| parse_float(v) as i64),
            _ => return self.unsupported("is not a number"),
        })
    }

    pub fn as_float(&self) -> Result<f32, Error> {
        Ok(match self {
            Self::Null => 0.0,
            Self::Int(v) => *v as f32,
            Self::Float(v) => *v,
            Self::Bool(v) => f32::from(u8::from(*v)),
            Self::Text(v) => parse_float(v),
            _ => return self.unsupported("is not a number"),
        })
    }

    pub fn as_text(&self) -> Result<Cow<'a, str>, Error> {
        Ok(match self {
            Self::Null => Cow::Borrowed(""),
            Self::Int(v) => v.to_string().into(),
            Self::Float(v) => java::float_to_string(*v).into(),
            Self::Bool(v) => Cow::Borrowed(if *v { "true" } else { "false" }),
            Self::Text(v) => v.clone(),
            _ => return self.unsupported("is not text"),
        })
    }

    /// The type on the left decides how to calculate.
    pub(super) fn arithmetic(&self, op: Arithmetic, other: &Self) -> Result<Self, Error> {
        let float = |a: f32, b: f32| match op {
            Arithmetic::Add => a + b,
            Arithmetic::Sub => a - b,
            Arithmetic::Mul => a * b,
            Arithmetic::Div => a / b,
        };
        Ok(match self {
            Self::Int(a) => {
                let b = other.as_int()?;
                Self::Int(match op {
                    Arithmetic::Add => a.wrapping_add(b),
                    Arithmetic::Sub => a.wrapping_sub(b),
                    Arithmetic::Mul => a.wrapping_mul(b),
                    Arithmetic::Div if b == 0 => return Err("division by zero".into()),
                    Arithmetic::Div => a.wrapping_div(b),
                })
            }
            Self::Float(a) => Self::Float(float(*a, other.as_float()?)),
            Self::Bool(_) => Self::Bool(float(self.as_float()?, other.as_float()?) > 0.5),
            Self::Text(a) if op == Arithmetic::Add => Self::Text(format!("{a}{}", other.as_text()?).into()),
            _ => return self.unsupported("cannot be calculated with"),
        })
    }

    pub(super) fn operate(&self, op: Operator, other: &Self) -> Result<Self, Error> {
        Ok(Self::Bool(match op {
            Operator::Arithmetic(op) => return self.arithmetic(op, other),
            Operator::Equal => self.equals(other)?,
            Operator::NotEqual => !self.equals(other)?,
            Operator::Less => self.compare(other, |a, b| a < b, |a, b| a < b)?,
            Operator::Greater => self.compare(other, |a, b| a > b, |a, b| a > b)?,
            Operator::LessOrEqual => self.equals(other)? || self.compare(other, |a, b| a < b, |a, b| a < b)?,
            Operator::GreaterOrEqual => self.equals(other)? || self.compare(other, |a, b| a > b, |a, b| a > b)?,
        }))
    }

    pub fn equals(&self, other: &Self) -> Result<bool, Error> {
        self.equals_within(other, MAX_DEPTH)
    }

    fn equals_within(&self, other: &Self, depth: u32) -> Result<bool, Error> {
        if self.is_null() || other.is_null() {
            return Ok(self.is_null() && other.is_null());
        }
        Ok(match (self, other) {
            (Self::Int(a), _) => *a == other.as_int()?,
            (Self::Float(a), _) => *a == other.as_float()?,
            (Self::Bool(a), _) => *a == other.as_bool()?,
            (Self::Text(a), _) => *a == other.as_text()?,
            (Self::Dict(a), Self::Dict(b)) => {
                if Rc::ptr_eq(a, b) {
                    return Ok(true);
                }
                let (a, b) = (a.borrow(), b.borrow());
                if a.len() != b.len() || depth == 0 {
                    return Ok(false);
                }
                for (key, value) in a.iter() {
                    match b.get(key) {
                        Some(other) if other.equals_within(value, depth - 1)? => {}
                        _ => return Ok(false),
                    }
                }
                true
            }
            (Self::Compound(a), Self::Compound(b)) => a == b,
            (Self::List(a), Self::List(b)) => a == b,
            (Self::This, Self::This) => true,
            (Self::Block(a, _), Self::Block(b, _)) => std::ptr::eq(*a, *b),
            _ => false,
        })
    }

    fn compare(&self, other: &Self, int: fn(i64, i64) -> bool, float: fn(f32, f32) -> bool) -> Result<bool, Error> {
        if self.is_null() || other.is_null() {
            return Ok(false);
        }
        match self {
            Self::Int(a) => Ok(int(*a, other.as_int()?)),
            Self::Float(_) | Self::Bool(_) => Ok(float(self.as_float()?, other.as_float()?)),
            _ => self.unsupported("cannot be ordered"),
        }
    }

    /// The members of a container, in order. Everything else has none.
    pub fn children(&self) -> Entries<'a> {
        match self {
            Self::Dict(v) => v.borrow().clone(),
            Self::Compound(v) => v.iter().map(|(k, t)| (Cow::Borrowed(k), Self::from(t))).collect(),
            Self::List(v) => v.iter().enumerate().map(|(i, t)| (index_name(i), Self::from(t))).collect(),
            _ => Entries::default(),
        }
    }

    /// `None` if there is no tag that could represent the value.
    pub fn to_tag(&self) -> Option<Tag> {
        self.to_tag_within(MAX_DEPTH)
    }

    fn to_tag_within(&self, depth: u32) -> Option<Tag> {
        Some(match self {
            Self::Int(v) => Tag::Long(*v),
            Self::Float(v) => Tag::Float(*v),
            Self::Bool(v) => Tag::Byte(i8::from(*v)),
            Self::Text(v) => Tag::String(v.to_string()),
            Self::Dict(v) if depth > 0 => {
                let mut res = Compound::new();
                for (key, value) in v.borrow().iter() {
                    if let Some(tag) = value.to_tag_within(depth - 1) {
                        res.insert(key.as_ref(), tag);
                    }
                }
                Tag::Compound(res)
            }
            Self::Compound(v) => Tag::Compound((*v).clone()),
            Self::List(v) => Tag::List(v.to_vec()),
            Self::Block(block, pos) => {
                let mut res = Compound::new();
                res.insert("x", Tag::Int(pos.x));
                res.insert("y", Tag::Int(pos.y));
                res.insert("z", Tag::Int(pos.z));
                res.set_str("name", &*block.name);
                res.insert("properties", Tag::Compound(block.properties.clone()));
                Tag::Compound(res)
            }
            _ => return None,
        })
    }

    /// The value as the properties of a block, item or entity.
    pub fn to_compound(&self) -> Option<Cow<'a, Compound>> {
        match self {
            Self::Compound(v) => Some(Cow::Borrowed(v)),
            _ => match self.to_tag()? {
                Tag::Compound(v) => Some(Cow::Owned(v)),
                _ => None,
            },
        }
    }
}

impl<'a> From<&'a Tag> for Value<'a> {
    fn from(tag: &'a Tag) -> Self {
        match tag {
            Tag::Byte(v) => Self::Int(i64::from(*v)),
            Tag::Short(v) => Self::Int(i64::from(*v)),
            Tag::Int(v) => Self::Int(i64::from(*v)),
            Tag::Long(v) => Self::Int(*v),
            Tag::Float(v) => Self::Float(*v),
            Tag::Double(v) => Self::Float(*v as f32),
            Tag::String(v) => Self::Text(Cow::Borrowed(v)),
            Tag::List(v) => Self::List(v),
            Tag::Compound(v) => Self::Compound(v),
            Tag::ByteArray(v) => Self::array(v.iter().map(|v| Self::Int(i64::from(*v)))),
            Tag::IntArray(v) => Self::array(v.iter().map(|v| Self::Int(i64::from(*v)))),
            Tag::LongArray(v) => Self::array(v.iter().map(|v| Self::Int(*v))),
        }
    }
}

impl<'a> From<&'a Constant> for Value<'a> {
    fn from(constant: &'a Constant) -> Self {
        match constant {
            Constant::Null => Self::Null,
            Constant::Int(v) => Self::Int(*v),
            Constant::Float(v) => Self::Float(*v),
            Constant::Bool(v) => Self::Bool(*v),
            Constant::Text(v) => Self::Text(Cow::Borrowed(v)),
        }
    }
}

pub fn index_name(index: usize) -> Cow<'static, str> {
    const SMALL: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    SMALL.get(index).map_or_else(|| index.to_string().into(), |s| Cow::Borrowed(*s))
}

fn parse_float(text: &str) -> f32 {
    let text = text.trim();
    text.strip_suffix(['f', 'F', 'd', 'D']).unwrap_or(text).parse().unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn left_side_decides_the_type() {
        let (int, float, text) = (Value::Int(3), Value::Float(1.5), Value::Text("a".into()));
        assert!(matches!(int.arithmetic(Arithmetic::Add, &float), Ok(Value::Int(4))));
        assert!(matches!(float.arithmetic(Arithmetic::Add, &int), Ok(Value::Float(v)) if v == 4.5));
        assert!(matches!(text.arithmetic(Arithmetic::Add, &float), Ok(Value::Text(v)) if v == "a1.5"));
        assert!(int.arithmetic(Arithmetic::Div, &Value::Null).is_err());
    }

    #[test]
    fn cyclic_values_are_cut_off() {
        let dict = || {
            let value = Value::dict(Entries::default());
            if let Value::Dict(entries) = &value {
                entries.borrow_mut().insert("self".into(), value.clone());
            }
            value
        };
        let (a, b) = (dict(), dict());
        assert!(!a.equals(&b).unwrap());
        assert!(a.to_tag().is_some());
    }
}
