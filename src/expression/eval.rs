use super::parser::MAX_ARGUMENTS;
use super::value::{Entries, Error};
use super::{native, Arithmetic, Code, Node, Program, Value};
use crate::model::baked::BlockPos;
use crate::nbt::Compound;
use crate::session::Session;
use smallvec::SmallVec;

const MAX_CALL_DEPTH: u32 = 64;

/// Why code stopped early.
enum Flow<'a> {
    Return(Value<'a>),
    Error(Error),
}

impl From<Error> for Flow<'_> {
    fn from(error: Error) -> Self {
        Self::Error(error)
    }
}

type Evaluated<'a> = Result<Value<'a>, Flow<'a>>;

/// Where the block or entity is. Entities are not aligned to blocks.
#[derive(Clone, Copy, Debug, Default)]
pub struct Position {
    pub block: BlockPos,
    pub exact: [f32; 3],
}

impl Position {
    pub fn of_block(block: BlockPos) -> Self {
        Self { block, exact: [block.x as f32, block.y as f32, block.z as f32] }
    }
}

/// The state of one evaluation.
pub struct Env<'a> {
    pub session: &'a Session,
    pub program: &'a Program,
    pub name: &'a str,
    pub properties: &'a Compound,
    pub position: Position,
    /// Seconds.
    pub time: f32,
    pub pitch: f32,
    pub yaw: f32,
    pub globals: Value<'a>,
    /// Set when something has asked for the position or the surroundings.
    pub used_location: bool,
    variables: Vec<Value<'a>>,
    depth: u32,
}

impl<'a> Env<'a> {
    pub fn new(session: &'a Session, program: &'a Program, name: &'a str, properties: &'a Compound) -> Self {
        Self {
            session,
            program,
            name,
            properties,
            position: Position::default(),
            time: 0.0,
            pitch: 0.0,
            yaw: 0.0,
            globals: Value::dict(Entries::default()),
            used_location: false,
            variables: vec![Value::Null; program.variables],
            depth: 0,
        }
    }

    /// Runs code and describes what went wrong if it fails.
    pub fn run(&mut self, code: &'a Code) -> Result<Value<'a>, Error> {
        let mut res = Value::Null;
        for statement in &code.statements {
            match self.eval(statement) {
                Ok(value) => res = value,
                Err(Flow::Return(value)) => return Ok(value),
                Err(Flow::Error(e)) => return Err(format!("{e}, in \"{}\"", code.source).into()),
            }
        }
        Ok(res)
    }

    /// Runs `body` with fresh variables, of which some have a value.
    pub fn with_frame<T>(
        &mut self,
        variables: impl IntoIterator<Item = (u16, Value<'a>)>,
        body: impl FnOnce(&mut Self) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if self.depth >= MAX_CALL_DEPTH {
            return Err("too many nested calls".into());
        }
        let mut frame = vec![Value::Null; self.program.variables];
        for (slot, value) in variables {
            frame[usize::from(slot)] = value;
        }
        let saved = std::mem::replace(&mut self.variables, frame);
        self.depth += 1;
        let res = body(self);
        self.depth -= 1;
        self.variables = saved;
        res
    }

    fn eval(&mut self, node: &'a Node) -> Evaluated<'a> {
        Ok(match node {
            Node::Constant(constant) => Value::from(constant),
            Node::Variable(slot) => self.variables[usize::from(*slot)].clone(),
            Node::This => Value::This,
            Node::Globals => self.globals.clone(),
            Node::Function(index) => Value::Function(*index),
            Node::Class(class) => Value::Class(*class),
            Node::Native(native) => Value::Native(*native),
            Node::Member(parent, name) => {
                let parent = self.eval(parent)?;
                self.member(&parent, name)?
            }
            Node::Index(parts) => {
                let parent = self.eval(&parts[0])?;
                let index = self.eval(&parts[1])?.as_text()?;
                self.member(&parent, &index)?
            }
            Node::Call(function, args) => {
                let args = args.iter().map(|a| self.eval(a)).collect::<Result<SmallVec<[_; 4]>, _>>()?;
                match self.eval(function)? {
                    Value::Native(native) => native::call(self, native, &Value::Null, &args)?,
                    Value::Method(native, this) => native::call(self, native, &this, &args)?,
                    Value::Function(index) => self.call(index, args)?,
                    other => return Err(Error::from(format!("a value of type {} is not a function", other.type_name())).into()),
                }
            }
            Node::Dict(entries) => {
                let mut res = Entries::default();
                for (key, value) in entries {
                    res.insert(key.as_ref().into(), self.eval(value)?);
                }
                Value::dict(res)
            }
            Node::Array(values) => {
                Value::array(values.iter().map(|v| self.eval(v)).collect::<Result<SmallVec<[_; 4]>, _>>()?)
            }
            Node::Binary(op, sides) => {
                let left = self.eval(&sides[0])?;
                left.operate(*op, &self.eval(&sides[1])?)?
            }
            Node::And(sides) => Value::Bool(self.truth(&sides[0])? && self.truth(&sides[1])?),
            Node::Or(sides) => Value::Bool(self.truth(&sides[0])? || self.truth(&sides[1])?),
            Node::Not(node) => Value::Bool(!self.truth(node)?),
            Node::Negate(node) => match self.eval(node)? {
                Value::Int(v) => Value::Int(v.wrapping_neg()),
                other => Value::Float(-other.as_float()?),
            },
            Node::Choice(parts) => {
                let chosen = if self.truth(&parts[0])? { &parts[1] } else { &parts[2] };
                self.eval(chosen)?
            }
            Node::Store(op, parts) => self.store(*op, &parts[0], &parts[1])?,
            Node::Return(node) => {
                let value = self.eval(node)?;
                return Err(Flow::Return(value));
            }
        })
    }

    fn truth(&mut self, node: &'a Node) -> Result<bool, Flow<'a>> {
        Ok(self.eval(node)?.as_bool()?)
    }

    fn call(&mut self, index: u16, args: SmallVec<[Value<'a>; 4]>) -> Result<Value<'a>, Error> {
        let program = self.program;
        let Some(code) = program.functions.get(usize::from(index)) else {
            return Err("the function does not exist".into());
        };
        let args = args.into_iter().take(MAX_ARGUMENTS).enumerate().map(|(i, v)| (i as u16, v));
        self.with_frame(args, |env| env.run(code))
    }

    /// The member of a container, or null if it does not exist.
    pub fn member(&mut self, parent: &Value<'a>, name: &str) -> Result<Value<'a>, Error> {
        Ok(match parent {
            Value::Dict(entries) => entries.borrow().get(name).cloned().unwrap_or(Value::Null),
            Value::Compound(compound) => compound.get(name).map_or(Value::Null, Value::from),
            Value::List(list) => match name.parse::<usize>() {
                Ok(index) => list.get(index).map_or(Value::Null, Value::from),
                Err(_) => native::method(parent, name),
            },
            Value::Text(_) => native::method(parent, name),
            Value::This => self.this_member(name),
            Value::Block(block, pos) => match name {
                "name" => Value::Text((&*block.name).into()),
                "state" => Value::Compound(&block.properties),
                "x" => Value::Int(pos.x.into()),
                "y" => Value::Int(pos.y.into()),
                "z" => Value::Int(pos.z.into()),
                _ => Value::Null,
            },
            Value::Class(class) => native::Native::of_class(*class, name).map_or(Value::Null, Value::Native),
            _ => return Err(format!("a value of type {} has no member {name}", parent.type_name()).into()),
        })
    }

    fn this_member(&mut self, name: &str) -> Value<'a> {
        let Position { block, exact } = self.position;
        let value = match name {
            "name" => return Value::Text(self.name.into()),
            "state" => return Value::Compound(self.properties),
            "time" => return Value::Float(self.time),
            "pitch" => return Value::Float(self.pitch),
            "yaw" => return Value::Float(self.yaw),
            "x" => Value::Int(block.x.into()),
            "y" => Value::Int(block.y.into()),
            "z" => Value::Int(block.z.into()),
            "fx" => Value::Float(exact[0]),
            "fy" => Value::Float(exact[1]),
            "fz" => Value::Float(exact[2]),
            _ => return Value::Null,
        };
        self.used_location = true;
        value
    }

    fn store(&mut self, op: Option<Arithmetic>, target: &'a Node, value: &'a Node) -> Evaluated<'a> {
        let (parent, key) = match target {
            Node::Member(parent, name) => (self.eval(parent)?, name.as_ref().into()),
            Node::Index(parts) => (self.eval(&parts[0])?, self.eval(&parts[1])?.as_text()?),
            _ => {
                let value = self.combined(op, target, value)?;
                match target {
                    Node::Variable(slot) => self.variables[usize::from(*slot)] = value.clone(),
                    _ => self.globals = value.clone(),
                }
                return Ok(value);
            }
        };
        let Value::Dict(entries) = parent else {
            return Err(Error::from(format!("cannot change a value of type {}", parent.type_name())).into());
        };
        let mut value = self.eval(value)?;
        if let Some(op) = op {
            let old = entries.borrow().get(&key).cloned().unwrap_or(Value::Null);
            value = old.arithmetic(op, &value)?;
        }
        entries.borrow_mut().insert(key, value.clone());
        Ok(value)
    }

    fn combined(&mut self, op: Option<Arithmetic>, target: &'a Node, value: &'a Node) -> Evaluated<'a> {
        let Some(op) = op else { return self.eval(value) };
        let old = self.eval(target)?;
        Ok(old.arithmetic(op, &self.eval(value)?)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expression::Scope;
    use crate::options::AppOptions;
    use crate::pack::PackData;
    use crate::util::progress::Progress;
    use std::sync::Arc;

    /// Runs statements one after the other and returns the last result as text.
    fn run_with(functions: &[(&str, &str)], code: &[&str]) -> Result<String, String> {
        let data = PackData::load(Arc::new(AppOptions::from_env()), Vec::new(), &Progress::default());
        let session = Session::new(Arc::new(data), None);
        let mut scope = Scope::new(functions.iter().map(|f| f.0.to_owned()));
        let mut compile = |code: &str| Code::compile(code, &mut scope).map_err(|e| e.to_string());
        let functions = functions.iter().map(|f| compile(f.1)).collect::<Result<_, _>>()?;
        let code = code.iter().map(|c| compile(c)).collect::<Result<Vec<_>, _>>()?;
        let program = Program { functions, variables: scope.variable_count() };
        let properties = Compound::from_iter([("facing", "north"), ("rotation", "4")]);
        let mut env = Env::new(&session, &program, "minecraft:test", &properties);
        let mut res = Value::Null;
        for code in &code {
            res = env.run(code).map_err(|e| e.to_string())?;
        }
        res.as_text().map(|t| t.into_owned()).map_err(|e| e.to_string())
    }

    fn run(code: &[&str]) -> String {
        run_with(&[], code).unwrap()
    }

    #[test]
    fn evaluates_from_left_to_right() {
        assert_eq!(run(&["1 + 2 * 3"]), "9");
        assert_eq!(run(&["a = 5", "a -1"]), "4");
        assert_eq!(run(&["x = 2; x += 3; -x * 2.0"]), "-10");
        assert_eq!(run(&["7.0 / 2 - -1"]), "4.5");
        assert_eq!(run(&["0x1F + 0b11"]), "34");
    }

    #[test]
    fn chooses_between_values() {
        assert_eq!(run(&["r = thisBlock.state.facing == 'north' ? 180.0 : 0"]), "180.0");
        assert_eq!(run(&["thisBlock.state.missing != null ? 'a' : (22.5 * thisBlock.state.rotation + 180.0)"]), "270.0");
        assert_eq!(run(&["b = false ? 1", "b == null"]), "true");
        assert_eq!(run(&["b = null", "b != null && b.c == 1"]), "false");
        assert_eq!(run(&["THISBLOCK.name.contains('test') || missing.member"]), "true");
    }

    #[test]
    fn containers_are_shared() {
        assert_eq!(run(&["a = [1, 2, {'b': 'x\\'y'}]", "c = a", "c[0] = 7", "a['0'] + a['2'].b.length()"]), "10");
        assert_eq!(run(&["global.n = 1", "global.n += 2", "Dict.hasKey(global, 'n') ? global.n : 0"]), "3");
        assert_eq!(run(&["Dict.length(Dict.keys(thisBlock.state))"]), "2");
    }

    #[test]
    fn functions_have_their_own_variables() {
        let functions = [("twice", "x = arg0; return x + x; 5"), ("forever", "forever()")];
        assert_eq!(run_with(&functions, &["x = 1", "twice(4) + x"]).unwrap(), "9");
        assert!(run_with(&functions, &["forever()"]).unwrap_err().contains("too many nested calls"));
    }

    #[test]
    fn reports_syntax_errors() {
        for code in ["a b", "(1", "'abc", "f(1", "1 = 2", "a ? : b", "1x", "&", "[1", &"(".repeat(1000)] {
            assert!(run_with(&[], &[code]).is_err(), "{code}");
        }
        assert_eq!(run(&["", ";;", " true ;"]), "true");
    }
}
