//! Molang, the expression language of Bedrock Edition packs.
//!
//! A [`Script`] is parsed once, with all names resolved, and can then be evaluated any number of
//! times, from any thread, against a [`Context`]. The context borrows everything it needs, so it
//! costs nothing to create one for each evaluation:
//!
//! ```ignore
//! let script = Script::compile("query.is_baby ? 0.5 : variable.scale ?? 1.0");
//! let mut context = Context::new(session, "minecraft:cow", &properties, [0.0; 3], &mut variables, &mut random);
//! let scale = script.number(&mut context);
//! ```
//!
//! For entities, [`Entity::molang`](crate::entity::Entity::molang) builds the context.
//!
//! Temporary variables live as long as one evaluation of the whole script, as they do in the game.
//! An operation that makes no sense, such as reading a field of a number, ends the script or the
//! innermost `{}` block, whose value is then that of the last statement that worked.

mod eval;
mod math;
mod parser;
mod query;
mod value;

pub use eval::{Clock, Context};
pub use parser::ParseError;
pub use value::{Globals, Name, Value, Variables};

use crate::util::json::{self, JsonExt};
use crate::util::log;
use eval::{Exit, Expr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// A compiled script. Cheap to clone.
#[derive(Clone, Debug)]
pub struct Script(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    source: Box<str>,
    statements: Box<[Expr]>,
    /// Whether a problem was already reported, because scripts run for every entity and frame.
    warned: AtomicBool,
}

impl Script {
    pub fn parse(source: &str) -> Result<Self, ParseError> {
        Ok(Self::new(source, parser::parse(source)?))
    }

    /// Like [`Script::parse`], but reports a mistake and replaces the script with one that
    /// evaluates to nothing.
    pub fn compile(source: &str) -> Self {
        Self::parse(source).unwrap_or_else(|e| {
            log::warn_once(format_args!("Invalid Molang expression \"{source}\": {e}"));
            Self::new(source, Vec::new())
        })
    }

    /// Compiles a JSON string, number or boolean.
    pub fn from_json(value: &json::Value) -> Option<Self> {
        match value {
            json::Value::Number(_) => Some(Self::constant(Value::Number(value.f32()?))),
            json::Value::Bool(v) => Some(Self::constant(Value::Bool(*v))),
            _ => value.text().map(|source| Self::compile(&source)),
        }
    }

    /// A script that always has the same result.
    pub fn constant(value: Value) -> Self {
        Self::new(&value.as_text(), vec![Expr::Const(value.clone())])
    }

    fn new(source: &str, statements: Vec<Expr>) -> Self {
        Self(Arc::new(Inner { source: source.into(), statements: statements.into(), warned: AtomicBool::new(false) }))
    }

    pub fn source(&self) -> &str {
        &self.0.source
    }

    /// The result, if it is known without evaluating anything.
    pub fn as_constant(&self) -> Option<&Value> {
        match &self.0.statements[..] {
            [Expr::Const(value)] => Some(value),
            _ => None,
        }
    }

    /// The value that is returned, or that of the last statement.
    pub fn eval(&self, context: &mut Context) -> Value {
        if let Some(value) = self.as_constant() {
            return value.clone();
        }
        context.reset();
        let mut last = Value::Null;
        for statement in &self.0.statements {
            match statement.eval(context) {
                Ok(value) => last = value,
                Err(Exit::Return(value)) => return value,
                Err(Exit::Break | Exit::Continue) => {}
                Err(Exit::Error(message)) => {
                    context.report(message);
                    break;
                }
            }
        }
        if let Some(message) = context.take_problem() {
            if !self.0.warned.swap(true, Ordering::Relaxed) {
                log::warn_once(format_args!("Molang error in \"{}\": {message}", self.0.source));
            }
        }
        last
    }

    pub fn number(&self, context: &mut Context) -> f32 {
        match self.as_constant() {
            Some(value) => value.as_number(),
            None => self.eval(context).as_number(),
        }
    }

    pub fn boolean(&self, context: &mut Context) -> bool {
        match self.as_constant() {
            Some(value) => value.as_bool(),
            None => self.eval(context).as_bool(),
        }
    }

    pub fn text(&self, context: &mut Context) -> String {
        self.eval(context).as_text().into_owned()
    }
}

#[cfg(test)]
mod tests;
