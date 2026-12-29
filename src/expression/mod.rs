//! The small language in which the built-in models of packs compute their values.
//!
//! Operators have no precedence: an expression is evaluated strictly from left to right, so
//! `a + b * c` means `(a + b) * c`. Code is compiled once, when a definition is loaded; running
//! it only touches the state in [`Env`].

mod eval;
mod native;
mod parser;
mod profile;
mod value;

pub use eval::{Env, Position};
pub use parser::{Scope, SyntaxError};
pub use profile::ProfileCache;
pub use value::{index_name, Entries, Error, Value};

use crate::util::json;
use native::{Class, Native};

/// Compiled code: statements of which the last one gives the result.
#[derive(Debug)]
pub struct Code {
    source: Box<str>,
    statements: Box<[Node]>,
}

/// Everything the code of one definition shares.
#[derive(Debug, Default)]
pub struct Program {
    pub functions: Vec<Code>,
    /// The number of variables of each call.
    pub variables: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arithmetic {
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operator {
    Arithmetic(Arithmetic),
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

#[derive(Clone, Debug, PartialEq)]
enum Constant {
    Null,
    Int(i64),
    Float(f32),
    Bool(bool),
    Text(Box<str>),
}

#[derive(Debug)]
enum Node {
    Constant(Constant),
    Variable(u16),
    This,
    Globals,
    Function(u16),
    Class(Class),
    Native(Native),
    Member(Box<Node>, Box<str>),
    Index(Box<[Node; 2]>),
    Call(Box<Node>, Box<[Node]>),
    Dict(Box<[(Box<str>, Node)]>),
    Array(Box<[Node]>),
    Binary(Operator, Box<[Node; 2]>),
    And(Box<[Node; 2]>),
    Or(Box<[Node; 2]>),
    Not(Box<Node>),
    Negate(Box<Node>),
    /// Condition, value if true, value if false.
    Choice(Box<[Node; 3]>),
    Store(Option<Arithmetic>, Box<[Node; 2]>),
    Return(Box<Node>),
}

impl Node {
    /// Whether the result can depend on where the block is or on the blocks around it.
    fn uses_location(&self) -> bool {
        let any = |nodes: &[Node]| nodes.iter().any(Self::uses_location);
        match self {
            Self::This | Self::Native(Native::BlockRelative) => true,
            Self::Constant(_) | Self::Variable(_) | Self::Globals | Self::Function(_) | Self::Class(_) | Self::Native(_) => {
                false
            }
            Self::Member(parent, name) => match **parent {
                Self::This => matches!(&**name, "x" | "y" | "z" | "fx" | "fy" | "fz"),
                Self::Class(class) => matches!(Native::of_class(class, name), Some(Native::BlockRelative)),
                _ => parent.uses_location(),
            },
            Self::Call(function, arguments) => function.uses_location() || any(arguments),
            Self::Dict(entries) => entries.iter().any(|(_, value)| value.uses_location()),
            Self::Array(values) => any(values),
            Self::Index(nodes) | Self::Binary(_, nodes) | Self::And(nodes) | Self::Or(nodes) | Self::Store(_, nodes) => {
                any(&**nodes)
            }
            Self::Choice(nodes) => any(&**nodes),
            Self::Not(node) | Self::Negate(node) | Self::Return(node) => node.uses_location(),
        }
    }
}

impl Code {
    pub fn uses_location(&self) -> bool {
        self.statements.iter().any(Node::uses_location)
    }

    pub fn compile(source: &str, scope: &mut Scope) -> Result<Self, SyntaxError> {
        Ok(Self { source: source.into(), statements: parser::parse(source, scope)? })
    }

    /// Compiles a JSON value. Only strings hold code; the others stand for themselves.
    pub fn from_json(value: &json::Value, scope: &mut Scope) -> Result<Self, SyntaxError> {
        let constant = match value {
            json::Value::String(source) => return Self::compile(source, scope),
            json::Value::Bool(v) => Constant::Bool(*v),
            json::Value::Number(n) => match n.as_i64() {
                Some(v) => Constant::Int(v),
                None => Constant::Float(n.as_f64().unwrap_or(0.0) as f32),
            },
            _ => return Err(SyntaxError::new(&value.to_string(), 0, "expected code or a number")),
        };
        Ok(Self { source: value.to_string().into(), statements: Box::new([Node::Constant(constant)]) })
    }
}
