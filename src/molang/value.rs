use crate::nbt::{Compound, Tag};
use crate::util::{intern, java};
use rustc_hash::FxHashMap;
use std::borrow::Cow;
use std::sync::Arc;

/// An interned name of a variable or field. Molang ignores case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Name(u32);

impl Name {
    pub fn new(name: &str) -> Self {
        if name.bytes().any(|b| b.is_ascii_uppercase()) {
            Self::exact(&name.to_ascii_lowercase())
        } else {
            Self::exact(name)
        }
    }

    fn exact(name: &str) -> Self {
        Self(intern::intern(name))
    }

    pub fn as_str(self) -> &'static str {
        intern::resolve(self.0)
    }
}

#[derive(Clone, Debug, Default)]
pub enum Value {
    #[default]
    Null,
    Number(f32),
    Bool(bool),
    Text(Arc<str>),
    Array(Arc<Vec<Value>>),
    Object(Arc<Vec<(Name, Value)>>),
}

impl From<f32> for Value {
    fn from(v: f32) -> Self {
        Self::Number(v)
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}

impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Self::Text(v.into())
    }
}

impl From<&Tag> for Value {
    fn from(tag: &Tag) -> Self {
        fn numbers(values: impl Iterator<Item = f32>) -> Value {
            Value::Array(Arc::new(values.map(Value::Number).collect()))
        }
        match tag {
            Tag::String(v) => Self::from(v.as_str()),
            Tag::ByteArray(v) => numbers(v.iter().map(|v| f32::from(*v))),
            Tag::IntArray(v) => numbers(v.iter().map(|v| *v as f32)),
            Tag::LongArray(v) => numbers(v.iter().map(|v| *v as f32)),
            Tag::List(v) => Self::Array(Arc::new(v.iter().map(Self::from).collect())),
            Tag::Compound(v) => Self::from(v),
            number => Self::Number(number.as_f32()),
        }
    }
}

impl From<&Compound> for Value {
    fn from(compound: &Compound) -> Self {
        // Unlike everywhere else, case matters here: a field `Name` cannot be reached.
        Self::object(compound.iter().map(|(name, tag)| (Name::exact(name), Self::from(tag))))
    }
}

/// `Float.parseFloat`: does not know words like `inf`, but allows a type suffix.
pub(super) fn parse_number(text: &str) -> Option<f32> {
    let text = text.trim();
    let digits = text.strip_suffix(['f', 'F', 'd', 'D']).unwrap_or(text);
    digits.bytes().all(|b| matches!(b, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')).then(|| digits.parse().ok())?
}

impl Value {
    pub fn object(fields: impl IntoIterator<Item = (Name, Value)>) -> Self {
        Self::Object(Arc::new(fields.into_iter().collect()))
    }

    pub(super) fn vector(v: [f32; 3]) -> Self {
        Self::object(["x", "y", "z"].into_iter().zip(v).map(|(name, v)| (Name::exact(name), Self::Number(v))))
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub fn as_number(&self) -> f32 {
        match self {
            Self::Number(v) => *v,
            Self::Bool(v) => f32::from(u8::from(*v)),
            Self::Text(v) => parse_number(v).unwrap_or(0.0),
            _ => 0.0,
        }
    }

    pub fn as_bool(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Number(v) => *v != 0.0,
            Self::Bool(v) => *v,
            // Any text with a zero counts as false, and the empty text as true.
            Self::Text(v) => !v.contains("false") && !v.contains('0'),
            Self::Array(v) => !v.is_empty(),
            Self::Object(_) => true,
        }
    }

    pub fn as_text(&self) -> Cow<'_, str> {
        match self {
            Self::Number(v) => java::float_to_string(*v).into(),
            Self::Bool(v) => if *v { "true" } else { "false" }.into(),
            Self::Text(v) => Cow::Borrowed(v),
            _ => "".into(),
        }
    }

    /// The `==` operator, which converts the right side to the type of the left one.
    pub fn equals(&self, other: &Value) -> bool {
        match self {
            Self::Null => other.is_null(),
            Self::Number(v) => *v == other.as_number(),
            Self::Bool(v) => *v == other.as_bool(),
            // Block properties are often saved as text, even when they are numbers.
            Self::Text(v) => match other {
                Self::Number(n) => parse_number(v) == Some(*n),
                _ => **v == *other.as_text(),
            },
            Self::Array(a) => match other {
                Self::Array(b) => a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| a.equals(b)),
                _ => false,
            },
            Self::Object(a) => match other {
                Self::Object(b) => {
                    let find = |name| b.iter().find(|(n, _)| *n == name).map(|(_, v)| v);
                    a.len() == b.len() && a.iter().all(|(name, v)| find(*name).is_some_and(|o| v.equals(o)))
                }
                _ => false,
            },
        }
    }

    /// Reads a field. Fields that do not exist are null.
    pub(super) fn field(&self, name: Name) -> Result<Value, &'static str> {
        match self {
            Self::Object(fields) => {
                Ok(fields.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone()).unwrap_or_default())
            }
            Self::Array(_) => Ok(Self::Null),
            _ => Err("only objects have fields"),
        }
    }

    /// Reads an item of an array. Indices wrap around at the end.
    pub(super) fn item(&self, index: f32) -> Result<Value, &'static str> {
        match self {
            Self::Array(items) if items.is_empty() => Ok(Self::Null),
            Self::Array(items) => Ok(items[wrap_index(index, items.len())].clone()),
            Self::Object(_) => Ok(Self::Null),
            _ => Err("only arrays have items"),
        }
    }

    /// The field, created if necessary.
    pub(super) fn field_mut(&mut self, name: Name) -> Result<&mut Value, &'static str> {
        if self.is_null() {
            *self = Self::object([]);
        }
        let Self::Object(fields) = self else { return Err("only objects have fields") };
        let fields = Arc::make_mut(fields);
        let index = fields.iter().position(|(n, _)| *n == name).unwrap_or_else(|| {
            fields.push((name, Self::Null));
            fields.len() - 1
        });
        Ok(&mut fields[index].1)
    }

    pub(super) fn item_mut(&mut self, index: f32) -> Result<&mut Value, &'static str> {
        match self {
            Self::Array(items) if !items.is_empty() => {
                let index = wrap_index(index, items.len());
                Ok(&mut Arc::make_mut(items)[index])
            }
            _ => Err("only arrays have items"),
        }
    }
}

fn wrap_index(index: f32, len: usize) -> usize {
    index.max(0.0) as usize % len
}

/// The `variable.*` values of an entity.
#[derive(Clone, Debug, Default)]
pub struct Variables(FxHashMap<Name, Value>);

impl Variables {
    pub fn get(&self, name: Name) -> Option<&Value> {
        self.0.get(&name)
    }

    pub fn set(&mut self, name: Name, value: impl Into<Value>) {
        self.0.insert(name, value.into());
    }

    pub(super) fn get_mut(&mut self, name: Name) -> &mut Value {
        self.0.entry(name).or_default()
    }
}

/// Names that only exist for some scripts, such as `texture` and `array` in render controllers.
#[derive(Clone, Debug, Default)]
pub struct Globals(Vec<(Name, Value)>);

impl Globals {
    pub fn get(&self, name: Name) -> Option<&Value> {
        self.0.iter().find(|(n, _)| *n == name).map(|(_, v)| v)
    }

    /// Sets a value given by its path, for example `texture.default`. Returns whether that was possible.
    pub fn set(&mut self, path: &str, value: Value) -> bool {
        let mut parts = path.split('.').map(Name::new);
        let Some(root) = parts.next() else { return false };
        let index = self.0.iter().position(|(n, _)| *n == root).unwrap_or_else(|| {
            self.0.push((root, Value::Null));
            self.0.len() - 1
        });
        let mut slot = &mut self.0[index].1;
        for part in parts {
            match slot.field_mut(part) {
                Ok(next) => slot = next,
                Err(_) => return false,
            }
        }
        *slot = value;
        true
    }
}
