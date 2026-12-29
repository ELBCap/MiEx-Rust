use super::eval::{BinaryOp, Expr, Place, Step, Storage};
use super::math::MathFn;
use super::query::QueryFn;
use super::value::{parse_number, Name, Value};
use crate::util::java::JavaRandom;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    message: &'static str,
    /// Offset in bytes.
    position: usize,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at position {}", self.message, self.position)
    }
}

impl std::error::Error for ParseError {}

type Result<T> = std::result::Result<T, ParseError>;

/// How deeply expressions can be nested inside each other.
const MAX_DEPTH: usize = 200;
/// How many operators can follow each other on the same level.
const MAX_CHAIN: usize = 1000;

pub(super) fn parse(source: &str) -> Result<Vec<Expr>> {
    let mut parser = Parser { source, pos: 0, depth: 0 };
    let statements = parser.statements()?;
    parser.space();
    match parser.peek() {
        // A stray closing bracket ends the script.
        None | Some(b'}' | b')' | b']') => Ok(statements),
        Some(_) => parser.error("unexpected character"),
    }
}

struct Parser<'a> {
    source: &'a str,
    pos: usize,
    depth: usize,
}

/// Precedences of the operators, from loose to tight.
mod level {
    pub const ASSIGN: u8 = 1;
    pub const CONDITIONAL: u8 = 2;
    pub const OR: u8 = 3;
    pub const AND: u8 = 4;
    pub const EQUAL: u8 = 5;
    pub const COMPARE: u8 = 6;
    pub const SUM: u8 = 7;
    pub const PRODUCT: u8 = 8;
}

enum Operator {
    Assign,
    Conditional,
    Coalesce,
    Or,
    And,
    Binary(BinaryOp),
}

impl Parser<'_> {
    fn error<T>(&self, message: &'static str) -> Result<T> {
        Err(ParseError { message, position: self.pos })
    }

    fn peek(&self) -> Option<u8> {
        self.source.as_bytes().get(self.pos).copied()
    }

    fn space(&mut self) {
        while self.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        self.space();
        let found = self.peek() == Some(c);
        self.pos += usize::from(found);
        found
    }

    /// Reads a closing bracket, which can be missing at the end of the script.
    fn close(&mut self, c: u8) -> Result<()> {
        if self.eat(c) || self.peek().is_none() { Ok(()) } else { self.error("a bracket is not closed") }
    }

    fn word(&mut self) -> &str {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_' || !c.is_ascii()) {
            self.pos += 1;
        }
        &self.source[start..self.pos]
    }

    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.depth >= MAX_DEPTH {
            return self.error("nested too deeply");
        }
        self.depth += 1;
        let result = f(self);
        self.depth -= 1;
        result
    }

    /// Reads up to a closing bracket or the end.
    fn statements(&mut self) -> Result<Vec<Expr>> {
        let mut statements = Vec::new();
        loop {
            self.space();
            match self.peek() {
                None | Some(b'}' | b')' | b']') => return Ok(statements),
                Some(b';') => self.pos += 1,
                Some(_) => {
                    let previous = statements.last();
                    let after_block = matches!(previous, Some(Expr::Block(_) | Expr::Loop(_) | Expr::ForEach(_)));
                    if !statements.is_empty() && !after_block && !self.follows_separator() {
                        return self.error("a ';' is missing");
                    }
                    statements.push(self.expression(0)?);
                }
            }
        }
    }

    fn follows_separator(&self) -> bool {
        self.source[..self.pos].trim_end().ends_with(';')
    }

    fn operator(&self) -> Option<(Operator, u8, usize)> {
        use BinaryOp::*;
        let rest = &self.source.as_bytes()[self.pos..];
        let binary = |op, level, len| Some((Operator::Binary(op), level, len));
        match rest {
            [b'?', b'?', ..] => Some((Operator::Coalesce, level::CONDITIONAL, 2)),
            [b'?', ..] => Some((Operator::Conditional, level::CONDITIONAL, 1)),
            [b'|', b'|', ..] => Some((Operator::Or, level::OR, 2)),
            [b'&', b'&', ..] => Some((Operator::And, level::AND, 2)),
            [b'=', b'=', ..] => binary(Equal, level::EQUAL, 2),
            [b'!', b'=', ..] => binary(NotEqual, level::EQUAL, 2),
            [b'<', b'=', ..] => binary(LessEqual, level::COMPARE, 2),
            [b'>', b'=', ..] => binary(GreaterEqual, level::COMPARE, 2),
            [b'=', ..] => Some((Operator::Assign, level::ASSIGN, 1)),
            [b'<', ..] => binary(Less, level::COMPARE, 1),
            [b'>', ..] => binary(Greater, level::COMPARE, 1),
            [b'+', ..] => binary(Add, level::SUM, 1),
            [b'-', ..] => binary(Subtract, level::SUM, 1),
            [b'*', ..] => binary(Multiply, level::PRODUCT, 1),
            [b'/', ..] => binary(Divide, level::PRODUCT, 1),
            _ => None,
        }
    }

    fn expression(&mut self, min_level: u8) -> Result<Expr> {
        self.nested(|p| {
            let mut left = p.unary()?;
            for _ in 0..MAX_CHAIN {
                p.space();
                let Some((operator, level, len)) = p.operator().filter(|(_, level, _)| *level >= min_level) else {
                    return Ok(left);
                };
                p.pos += len;
                left = match operator {
                    Operator::Assign => {
                        let right = p.expression(level)?;
                        match into_place(left) {
                            Some(place) => Expr::Assign(Box::new((place, right))),
                            None => return p.error("cannot assign to this"),
                        }
                    }
                    Operator::Conditional => {
                        let yes = p.expression(0)?;
                        let no = if p.eat(b':') { p.expression(0)? } else { Expr::Const(Value::Null) };
                        match left {
                            Expr::Const(condition) => if condition.as_bool() { yes } else { no },
                            condition => Expr::Conditional(Box::new((condition, yes, no))),
                        }
                    }
                    Operator::Coalesce => Expr::Coalesce(Box::new((left, p.expression(level + 1)?))),
                    Operator::Or => Expr::Or(Box::new((left, p.expression(level + 1)?))),
                    Operator::And => Expr::And(Box::new((left, p.expression(level + 1)?))),
                    Operator::Binary(op) => match (left, p.expression(level + 1)?) {
                        (Expr::Const(a), Expr::Const(b)) => Expr::Const(op.apply(&a, &b)),
                        operands => Expr::Binary(op, Box::new(operands)),
                    },
                };
            }
            p.error("too many operators")
        })
    }

    fn unary(&mut self) -> Result<Expr> {
        self.space();
        let Some(c @ (b'!' | b'-' | b'+')) = self.peek() else { return self.postfix() };
        self.pos += 1;
        let operand = self.nested(Self::unary)?;
        Ok(match (c, operand) {
            (b'!', Expr::Const(v)) => Expr::Const((!v.as_bool()).into()),
            (b'!', e) => Expr::Not(Box::new(e)),
            (b'-', Expr::Const(v)) => Expr::Const((-v.as_number()).into()),
            (b'-', e) => Expr::Negate(Box::new(e)),
            (_, e) => e,
        })
    }

    fn postfix(&mut self) -> Result<Expr> {
        let mut e = self.primary()?;
        for _ in 0..MAX_CHAIN {
            self.space();
            match self.peek() {
                Some(b'.') => {
                    let name = self.field_name()?;
                    e = Expr::Field(Box::new(e), name);
                }
                Some(b'[') => {
                    self.pos += 1;
                    let index = self.expression(0)?;
                    self.close(b']')?;
                    e = Expr::Index(Box::new((e, index)));
                }
                // Calling something that is not a function has no effect.
                Some(b'(') if !matches!(e, Expr::Const(_)) => {
                    self.arguments()?;
                }
                _ => return Ok(e),
            }
        }
        self.error("too many fields")
    }

    fn field_name(&mut self) -> Result<Name> {
        if !self.eat(b'.') {
            return self.error("expected '.' and a name");
        }
        self.space();
        let name = Name::new(self.word());
        if name.as_str().is_empty() { self.error("expected a name") } else { Ok(name) }
    }

    /// Reads `(a, b, c)`.
    fn arguments(&mut self) -> Result<Vec<Expr>> {
        let mut args = Vec::new();
        self.pos += 1;
        loop {
            self.space();
            match self.peek() {
                None => return Ok(args),
                Some(b')') => {
                    self.pos += 1;
                    return Ok(args);
                }
                // Some packs separate the arguments with semicolons.
                Some(b',' | b';') => self.pos += 1,
                Some(_) => {
                    args.push(self.expression(0)?);
                    self.space();
                    if !matches!(self.peek(), None | Some(b',' | b';' | b')')) {
                        return self.error("expected ',' or ')'");
                    }
                }
            }
        }
    }

    fn optional_arguments(&mut self) -> Result<Vec<Expr>> {
        self.space();
        if self.peek() == Some(b'(') { self.arguments() } else { Ok(Vec::new()) }
    }

    fn primary(&mut self) -> Result<Expr> {
        let next = self.source.as_bytes().get(self.pos + 1);
        match self.peek() {
            Some(b'0'..=b'9') => self.number(),
            Some(b'.') if next.is_some_and(u8::is_ascii_digit) => self.number(),
            Some(b'\'') => {
                self.pos += 1;
                let rest = &self.source[self.pos..];
                let len = rest.find('\'').unwrap_or(rest.len());
                self.pos = (self.pos + len + 1).min(self.source.len());
                Ok(Expr::Const(rest[..len].into()))
            }
            Some(b'(') => {
                self.pos += 1;
                let e = self.expression(0)?;
                self.close(b')')?;
                Ok(e)
            }
            Some(b'{') => {
                self.pos += 1;
                let statements = self.nested(Self::statements)?;
                self.close(b'}')?;
                Ok(Expr::Block(statements))
            }
            Some(c) if c.is_ascii_alphabetic() || c == b'_' || !c.is_ascii() => self.name(),
            Some(_) => self.error("unexpected character"),
            None => self.error("unexpected end"),
        }
    }

    fn number(&mut self) -> Result<Expr> {
        let start = self.pos;
        let mut previous = b'0';
        while let Some(c) = self.peek() {
            let part = match c {
                b'0'..=b'9' | b'.' | b'e' | b'E' | b'f' | b'F' => true,
                b'+' | b'-' => matches!(previous, b'e' | b'E'),
                _ => false,
            };
            if !part {
                break;
            }
            previous = c;
            self.pos += 1;
        }
        match parse_number(&self.source[start..self.pos]) {
            Some(number) => Ok(Expr::Const(number.into())),
            None => self.error("invalid number"),
        }
    }

    fn name(&mut self) -> Result<Expr> {
        let word = self.word().to_owned();
        Ok(match word.to_ascii_lowercase().as_str() {
            "true" => Expr::Const(true.into()),
            "false" => Expr::Const(false.into()),
            "this" => Expr::This,
            "variable" | "v" => Expr::Variable(self.field_name()?),
            "temp" | "t" => Expr::Temporary(self.field_name()?),
            "context" | "c" => Expr::Global(Name::new("context")),
            "geometry" => Expr::Global(Name::new("geometry")),
            "material" => Expr::Global(Name::new("material")),
            "texture" => Expr::Global(Name::new("texture")),
            "array" => Expr::Global(Name::new("array")),
            "query" | "q" => {
                let name = self.field_name()?;
                let args = self.optional_arguments()?;
                QueryFn::from_name(name.as_str()).map_or(Expr::Const(Value::Null), |q| Expr::Query(q, args.into()))
            }
            "math" => {
                let name = self.field_name()?;
                let args = self.optional_arguments()?;
                math_call(name, args)
            }
            "return" => {
                self.space();
                match self.peek() {
                    None | Some(b';' | b')' | b'}') => Expr::Return(Box::new(Expr::Const(Value::Null))),
                    Some(_) => Expr::Return(Box::new(self.expression(0)?)),
                }
            }
            "break" => Expr::Break,
            "continue" => Expr::Continue,
            "loop" => {
                let mut args = self.optional_arguments()?.into_iter();
                match (args.next(), args.next()) {
                    (Some(count), Some(body)) => Expr::Loop(Box::new((count, body))),
                    _ => return self.error("loop needs a number and a body"),
                }
            }
            "for_each" => {
                let mut args = self.optional_arguments()?.into_iter();
                match (args.next().and_then(into_place), args.next(), args.next()) {
                    (Some(place), Some(array), Some(body)) => Expr::ForEach(Box::new((place, array, body))),
                    _ => return self.error("for_each needs a variable, an array and a body"),
                }
            }
            // Text without quotes.
            _ => Expr::Const(word.as_str().into()),
        })
    }
}

fn math_call(name: Name, args: Vec<Expr>) -> Expr {
    let Some(function) = MathFn::from_name(name.as_str()) else { return Expr::Const(Value::Null) };
    if !function.is_random() {
        let known: Option<Vec<Value>> =
            args.iter().map(|e| if let Expr::Const(v) = e { Some(v.clone()) } else { None }).collect();
        if let Some(values) = known {
            return Expr::Const(function.eval(&values, &mut JavaRandom::new(0)).into());
        }
    }
    Expr::Math(function, args.into())
}

fn into_place(e: Expr) -> Option<Place> {
    let mut path = Vec::new();
    let mut e = e;
    let (storage, name) = loop {
        match e {
            Expr::Variable(name) => break (Storage::Variable, name),
            Expr::Temporary(name) => break (Storage::Temporary, name),
            Expr::Field(object, name) => {
                path.push(Step::Field(name));
                e = *object;
            }
            Expr::Index(parts) => {
                path.push(Step::Index(parts.1));
                e = parts.0;
            }
            _ => return None,
        }
    };
    path.reverse();
    Some(Place { storage, name, path })
}
