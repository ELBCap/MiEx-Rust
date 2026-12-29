//! What the variables and objects of the interpreted programs hold.

use super::classfile::{HandleKind, MemberRef};
use super::game::{DeferredRegister, Holder, Property, State, Variant};
use super::shapes::{Buffer, CubeList, Part, RenderType};
use rustc_hash::FxHashMap;
use std::rc::Rc;

/// The number of an object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ref(pub u32);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Value {
    #[default]
    Null,
    /// Also holds truth values, characters, bytes and shorts.
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    Ref(Ref),
}

impl Value {
    pub fn int(self) -> i32 {
        match self {
            Self::Int(v) => v,
            Self::Long(v) => v as i32,
            Self::Float(v) => v as i32,
            Self::Double(v) => v as i32,
            Self::Null | Self::Ref(_) => 0,
        }
    }

    pub fn long(self) -> i64 {
        match self {
            Self::Long(v) => v,
            Self::Float(v) => v as i64,
            Self::Double(v) => v as i64,
            other => other.int().into(),
        }
    }

    pub fn double(self) -> f64 {
        match self {
            Self::Double(v) => v,
            Self::Float(v) => v.into(),
            Self::Long(v) => v as f64,
            other => other.int().into(),
        }
    }

    pub fn float(self) -> f32 {
        match self {
            Self::Float(v) => v,
            other => other.double() as f32,
        }
    }

    pub fn object(self) -> Option<Ref> {
        match self {
            Self::Ref(object) => Some(object),
            _ => None,
        }
    }

    /// Takes two slots on the stack of a real machine.
    pub fn is_wide(self) -> bool {
        matches!(self, Self::Long(_) | Self::Double(_))
    }
}

impl From<bool> for Value {
    fn from(value: bool) -> Self {
        Self::Int(value.into())
    }
}

impl From<Option<Ref>> for Value {
    fn from(value: Option<Ref>) -> Self {
        value.map_or(Self::Null, Self::Ref)
    }
}

/// Something that can be called: a lambda expression or a reference to a method.
pub struct Function {
    /// The method of the interface that it implements.
    pub method: Rc<str>,
    pub descriptor: Rc<str>,
    pub kind: HandleKind,
    pub target: Rc<MemberRef>,
    pub captured: Vec<Value>,
}

/// What makes two keys of a map equal.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Null,
    /// The contents of a text, number or name.
    Text(String),
    Object(Ref),
}

/// A map or set that remembers the order.
#[derive(Clone, Default)]
pub struct Table {
    index: FxHashMap<Key, usize>,
    entries: Vec<Option<(Value, Value)>>,
}

impl Table {
    pub fn get(&self, key: &Key) -> Option<Value> {
        self.entries[*self.index.get(key)?].map(|(_, value)| value)
    }

    pub fn insert(&mut self, key: Key, entry: (Value, Value)) -> Option<Value> {
        if let Some(index) = self.index.get(&key) {
            let old = self.entries[*index].replace(entry);
            return old.map(|(_, value)| value);
        }
        self.index.insert(key, self.entries.len());
        self.entries.push(Some(entry));
        None
    }

    pub fn remove(&mut self, key: &Key) -> Option<Value> {
        let index = self.index.remove(key)?;
        self.entries[index].take().map(|(_, value)| value)
    }

    pub fn len(&self) -> usize {
        self.index.len()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn keys(&self) -> Vec<Value> {
        self.entries.iter().flatten().map(|(key, _)| *key).collect()
    }

    pub fn values(&self) -> Vec<Value> {
        self.entries.iter().flatten().map(|(_, value)| *value).collect()
    }

    pub fn entries(&self) -> Vec<(Value, Value)> {
        self.entries.iter().flatten().copied().collect()
    }
}

/// The contents of objects whose class is not in a mod.
#[derive(Default)]
pub enum Native {
    /// Nothing is known about it, or it is an object of a mod.
    #[default]
    None,
    Text(Rc<str>),
    /// A number, truth value or character as an object.
    Boxed(Value),
    Array(Vec<Value>),
    /// Lists, and also streams.
    List(Vec<Value>),
    Map(Table),
    Set(Table),
    Entry(Value, Value),
    Iterator(Vec<Value>, usize),
    Optional(Option<Value>),
    TextBuilder(String),
    Class(Rc<str>),
    Function(Rc<Function>),
    /// A function that always returns the same.
    Always(Value),
    /// Runs a function once, or finds something that is registered later.
    Holder(Holder),
    DeferredRegister(DeferredRegister),
    /// A name with a namespace.
    Id(Rc<str>, Rc<str>),
    Property(Rc<Property>),
    State(Rc<State>),
    /// The properties of a block.
    Properties(Vec<Ref>),
    BlockEntityType {
        factory: Value,
        blocks: Vec<Ref>,
    },
    /// One of the constants of an enumeration of the game.
    Variant(Variant),
    /// By columns.
    Matrix([f32; 16]),
    PoseStack(Vec<Ref>),
    Part(Part),
    Cubes(CubeList),
    /// The root and the size of the texture.
    Layer(Ref, [f32; 2]),
    RenderType(Rc<RenderType>),
    Buffer(Buffer),
    /// The number of a texture, see [`super::shapes::Shapes::sprites`].
    Sprite(usize),
    /// The name of a model file.
    ModelFile(Rc<str>),
    StateModel(Ref),
}

/// The owner of the fields of classes that are not in a mod.
pub const GAME: u32 = u32::MAX;

pub struct Object {
    /// The internal name of the class.
    pub class: Rc<str>,
    /// `None` if the class is not in a mod.
    pub id: Option<u32>,
    pub native: Native,
    /// The number of the class that declares it, the name and the value.
    fields: Vec<(u32, Rc<str>, Value)>,
}

impl Object {
    pub fn new(class: Rc<str>, id: Option<u32>, native: Native) -> Self {
        Self { class, id, native, fields: Vec::new() }
    }

    pub fn field(&self, owner: u32, name: &str) -> Option<Value> {
        self.fields.iter().find(|(o, n, _)| *o == owner && **n == *name).map(|(_, _, value)| *value)
    }

    pub fn set_field(&mut self, owner: u32, name: &str, value: Value) {
        match self.fields.iter_mut().find(|(o, n, _)| *o == owner && **n == *name) {
            Some((_, _, old)) => *old = value,
            None => self.fields.push((owner, name.into(), value)),
        }
    }

    /// The values of all fields.
    pub fn values(&self) -> impl Iterator<Item = Value> + '_ {
        self.fields.iter().map(|(_, _, value)| *value)
    }
}
