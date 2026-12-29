use super::math::MathFn;
use super::query::QueryFn;
use super::value::{Globals, Name, Value, Variables};
use crate::entity::animation::Pose;
use crate::nbt::Compound;
use crate::session::Session;
use crate::util::java::JavaRandom;
use smallvec::SmallVec;

/// The times that queries report while an animation plays. All in seconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Clock {
    /// Since the start of the scene.
    pub global_time: f32,
    /// Since the start of the animation or of the state of a controller.
    pub anim_time: f32,
    /// Between this frame and the one before.
    pub delta_time: f32,
    /// Position between the previous and the next key frame, from 0 to 1.
    pub lerp_time: f32,
    /// Whether all animations of the current controller state have played through at least once.
    pub all_finished: bool,
    pub any_finished: bool,
}

/// What a script can see and change.
pub struct Context<'a> {
    pub session: &'a Session,
    /// The name of the entity or block that `query` is about.
    pub name: &'a str,
    pub properties: &'a Compound,
    /// World coordinates in blocks.
    pub position: [f32; 3],
    pub variables: &'a mut Variables,
    pub random: &'a mut JavaRandom,
    pub globals: Option<&'a Globals>,
    /// The animated entity, for queries about its bones and rotation.
    pub pose: Option<&'a Pose>,
    /// Only set while animations play.
    pub clock: Option<Clock>,
    /// The value that an animation channel or colour has before the script changes it.
    pub this: Option<f32>,
    /// Stands in for the position of the camera.
    pub camera: [f32; 3],
    temporaries: Vec<(Name, Value)>,
    problem: Option<&'static str>,
}

impl<'a> Context<'a> {
    pub fn new(
        session: &'a Session,
        name: &'a str,
        properties: &'a Compound,
        position: [f32; 3],
        variables: &'a mut Variables,
        random: &'a mut JavaRandom,
    ) -> Self {
        Self {
            session,
            name,
            properties,
            position,
            variables,
            random,
            globals: None,
            pose: None,
            clock: None,
            this: None,
            camera: [0.0; 3],
            temporaries: Vec::new(),
            problem: None,
        }
    }

    pub(super) fn reset(&mut self) {
        self.temporaries.clear();
        self.problem = None;
    }

    /// Remembers the first problem of a script.
    pub(super) fn report(&mut self, message: &'static str) {
        self.problem.get_or_insert(message);
    }

    pub(super) fn take_problem(&mut self) -> Option<&'static str> {
        self.problem.take()
    }
}

/// Why the evaluation of a statement stopped early.
#[derive(Debug)]
pub(super) enum Exit {
    Error(&'static str),
    Return(Value),
    Break,
    Continue,
}

impl From<&'static str> for Exit {
    fn from(message: &'static str) -> Self {
        Self::Error(message)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BinaryOp {
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Equal,
    NotEqual,
    Add,
    Subtract,
    Multiply,
    Divide,
}

impl BinaryOp {
    pub fn apply(self, left: &Value, right: &Value) -> Value {
        let (a, b) = match self {
            Self::Equal => return left.equals(right).into(),
            Self::NotEqual => return (!left.equals(right)).into(),
            _ => (left.as_number(), right.as_number()),
        };
        match self {
            Self::Less => (a < b).into(),
            Self::LessEqual => (a <= b).into(),
            Self::Greater => (a > b).into(),
            Self::GreaterEqual => (a >= b).into(),
            Self::Add => (a + b).into(),
            Self::Subtract => (a - b).into(),
            Self::Multiply => (a * b).into(),
            Self::Divide => (a / b).into(),
            Self::Equal | Self::NotEqual => Value::Null,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Storage {
    Variable,
    Temporary,
}

#[derive(Debug)]
pub(super) enum Step {
    Field(Name),
    Index(Expr),
}

/// Something that a value can be assigned to.
#[derive(Debug)]
pub(super) struct Place {
    pub storage: Storage,
    pub name: Name,
    pub path: Vec<Step>,
}

#[derive(Debug)]
pub(super) enum Expr {
    Const(Value),
    Variable(Name),
    Temporary(Name),
    Global(Name),
    This,
    Query(QueryFn, Box<[Expr]>),
    Math(MathFn, Box<[Expr]>),
    Field(Box<Expr>, Name),
    Index(Box<(Expr, Expr)>),
    Not(Box<Expr>),
    Negate(Box<Expr>),
    Binary(BinaryOp, Box<(Expr, Expr)>),
    And(Box<(Expr, Expr)>),
    Or(Box<(Expr, Expr)>),
    /// `a ?? b`
    Coalesce(Box<(Expr, Expr)>),
    Conditional(Box<(Expr, Expr, Expr)>),
    Assign(Box<(Place, Expr)>),
    Block(Vec<Expr>),
    Loop(Box<(Expr, Expr)>),
    ForEach(Box<(Place, Expr, Expr)>),
    Return(Box<Expr>),
    Break,
    Continue,
}

/// The limit of the game.
const MAX_ITERATIONS: f32 = 1024.0;

fn get(values: &[(Name, Value)], name: Name) -> Value {
    values.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone()).unwrap_or_default()
}

impl Expr {
    pub fn eval(&self, ctx: &mut Context) -> Result<Value, Exit> {
        Ok(match self {
            Self::Const(value) => value.clone(),
            Self::Variable(name) => ctx.variables.get(*name).cloned().unwrap_or_default(),
            Self::Temporary(name) => get(&ctx.temporaries, *name),
            Self::Global(name) => match ctx.globals.and_then(|g| g.get(*name)) {
                Some(value) => value.clone(),
                None => return Err(Exit::Error("a name is not available here")),
            },
            Self::This => match ctx.this {
                Some(value) => value.into(),
                None => return Err(Exit::Error("'this' is not available here")),
            },
            Self::Query(query, args) => {
                let args = eval_all(args, ctx)?;
                query.eval(&args, ctx)
            }
            Self::Math(function, args) => {
                let args = eval_all(args, ctx)?;
                function.eval(&args, ctx.random).into()
            }
            Self::Field(object, name) => object.eval(ctx)?.field(*name)?,
            Self::Index(e) => {
                let index = e.1.eval(ctx)?.as_number();
                e.0.eval(ctx)?.item(index)?
            }
            Self::Not(e) => (!e.eval(ctx)?.as_bool()).into(),
            Self::Negate(e) => (-e.eval(ctx)?.as_number()).into(),
            Self::Binary(op, e) => {
                let left = e.0.eval(ctx)?;
                let right = e.1.eval(ctx)?;
                op.apply(&left, &right)
            }
            Self::And(e) => (e.0.eval(ctx)?.as_bool() && e.1.eval(ctx)?.as_bool()).into(),
            Self::Or(e) => (e.0.eval(ctx)?.as_bool() || e.1.eval(ctx)?.as_bool()).into(),
            Self::Coalesce(e) => match e.0.eval(ctx)? {
                Value::Null => e.1.eval(ctx)?,
                value => value,
            },
            Self::Conditional(e) => {
                if e.0.eval(ctx)?.as_bool() {
                    e.1.eval(ctx)?
                } else {
                    e.2.eval(ctx)?
                }
            }
            Self::Assign(e) => {
                let value = e.1.eval(ctx)?;
                e.0.assign(value.clone(), ctx)?;
                value
            }
            Self::Block(statements) => return eval_block(statements, ctx),
            Self::Loop(e) => {
                let count = e.0.eval(ctx)?.as_number().clamp(0.0, MAX_ITERATIONS) as u32;
                for _ in 0..count {
                    match e.1.eval(ctx) {
                        Ok(_) | Err(Exit::Continue) => {}
                        Err(Exit::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
                Value::Null
            }
            Self::ForEach(e) => {
                let Value::Array(items) = e.1.eval(ctx)? else {
                    return Err(Exit::Error("for_each needs an array"));
                };
                for item in items.iter() {
                    e.0.assign(item.clone(), ctx)?;
                    match e.2.eval(ctx) {
                        Ok(_) | Err(Exit::Continue) => {}
                        Err(Exit::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
                Value::Null
            }
            Self::Return(e) => return Err(Exit::Return(e.eval(ctx)?)),
            Self::Break => return Err(Exit::Break),
            Self::Continue => return Err(Exit::Continue),
        })
    }
}

fn eval_all(args: &[Expr], ctx: &mut Context) -> Result<SmallVec<[Value; 4]>, Exit> {
    args.iter().map(|e| e.eval(ctx)).collect()
}

fn eval_block(statements: &[Expr], ctx: &mut Context) -> Result<Value, Exit> {
    let mut last = Value::Null;
    for statement in statements {
        match statement.eval(ctx) {
            Ok(value) => last = value,
            Err(Exit::Error(message)) => {
                ctx.report(message);
                break;
            }
            Err(other) => return Err(other),
        }
    }
    Ok(last)
}

impl Place {
    fn assign(&self, value: Value, ctx: &mut Context) -> Result<(), Exit> {
        // The indices can themselves use the variable that is about to change.
        let mut indices: SmallVec<[f32; 2]> = SmallVec::new();
        for step in &self.path {
            if let Step::Index(e) = step {
                indices.push(e.eval(ctx)?.as_number());
            }
        }
        let mut slot = match self.storage {
            Storage::Variable => ctx.variables.get_mut(self.name),
            Storage::Temporary => {
                let found = ctx.temporaries.iter().position(|(n, _)| *n == self.name);
                let index = found.unwrap_or_else(|| {
                    ctx.temporaries.push((self.name, Value::Null));
                    ctx.temporaries.len() - 1
                });
                &mut ctx.temporaries[index].1
            }
        };
        let mut indices = indices.into_iter();
        for step in &self.path {
            slot = match step {
                Step::Field(name) => slot.field_mut(*name)?,
                Step::Index(_) => slot.item_mut(indices.next().unwrap_or(0.0))?,
            };
        }
        *slot = value;
        Ok(())
    }
}
