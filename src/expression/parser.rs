use super::native::{Class, Native};
use super::{Arithmetic, Constant, Node, Operator, Value};
use std::fmt;

const MAX_DEPTH: u32 = 100;
/// Functions find their arguments in the first variables.
pub(super) const MAX_ARGUMENTS: usize = 8;

#[derive(Debug)]
pub struct SyntaxError {
    source: String,
    /// In bytes.
    position: usize,
    message: &'static str,
}

impl SyntaxError {
    pub(super) fn new(source: &str, position: usize, message: &'static str) -> Self {
        Self { source: source.to_owned(), position, message }
    }
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at position {} of \"{}\"", self.message, self.position, self.source)
    }
}

impl std::error::Error for SyntaxError {}

/// The names that the code of one definition can refer to.
#[derive(Debug, Default)]
pub struct Scope {
    functions: Vec<String>,
    variables: Vec<String>,
}

impl Scope {
    /// `functions` are the functions of the definition itself.
    pub fn new(functions: impl IntoIterator<Item = String>) -> Self {
        let functions: Vec<_> = functions.into_iter().collect();
        let arguments = if functions.is_empty() { 0 } else { MAX_ARGUMENTS };
        Self { functions, variables: (0..arguments).map(|i| format!("arg{i}")).collect() }
    }

    /// The slot of a variable, which is created the first time it is mentioned.
    pub fn variable(&mut self, name: &str) -> u16 {
        let index = self.variables.iter().position(|v| v == name).unwrap_or_else(|| {
            self.variables.push(name.to_owned());
            self.variables.len() - 1
        });
        index as u16
    }

    pub fn variable_count(&self) -> usize {
        self.variables.len()
    }

    fn resolve(&mut self, name: &str) -> Option<Node> {
        const THIS: [&str; 3] = ["thisBlock", "thisEntity", "thisAttachment"];
        if THIS.iter().any(|this| this.eq_ignore_ascii_case(name)) {
            return Some(Node::This);
        }
        if name.eq_ignore_ascii_case("global") {
            return Some(Node::Globals);
        }
        if let Some(class) = Class::from_name(name) {
            return Some(Node::Class(class));
        }
        if let Some(index) = self.functions.iter().position(|f| f == name) {
            return Some(Node::Function(index as u16));
        }
        let slot = self.variable(name);
        (self.variables.len() < usize::from(u16::MAX)).then_some(Node::Variable(slot))
    }
}

pub(super) fn parse(source: &str, scope: &mut Scope) -> Result<Box<[Node]>, SyntaxError> {
    let mut parser = Parser { source, position: 0, depth: 0, scope };
    let mut statements = Vec::new();
    parser.skip_space();
    loop {
        while parser.accept(";") {}
        if parser.at_end() {
            return Ok(statements.into());
        }
        statements.push(parser.expression()?);
        if !parser.at_end() && parser.peek() != Some(';') {
            return parser.error("unexpected character");
        }
    }
}

struct Parser<'a> {
    source: &'a str,
    position: usize,
    depth: u32,
    scope: &'a mut Scope,
}

type Parsed<T> = Result<T, SyntaxError>;

impl<'a> Parser<'a> {
    fn error<T>(&self, message: &'static str) -> Parsed<T> {
        Err(SyntaxError::new(self.source, self.position, message))
    }

    fn rest(&self) -> &'a str {
        &self.source[self.position..]
    }

    fn at_end(&self) -> bool {
        self.position >= self.source.len()
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn skip_space(&mut self) {
        let rest = self.rest();
        self.position += rest.len() - rest.trim_start().len();
    }

    fn accept(&mut self, symbol: &str) -> bool {
        let found = self.rest().starts_with(symbol);
        if found {
            self.position += symbol.len();
            self.skip_space();
        }
        found
    }

    fn expect(&mut self, symbol: &str, message: &'static str) -> Parsed<()> {
        if self.accept(symbol) { Ok(()) } else { self.error(message) }
    }

    /// Letters, digits and underscores. Does not skip the space behind them.
    fn word(&mut self) -> &'a str {
        let rest = self.rest();
        let word = &rest[..rest.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(rest.len())];
        self.position += word.len();
        word
    }

    /// An operand followed by any number of operators.
    fn expression(&mut self) -> Parsed<Node> {
        let mut left = self.operand()?;
        while let Some(next) = self.operator(&mut left)? {
            left = next;
        }
        Ok(left)
    }

    /// Applies the next operator to `left`, or returns `None` if there is no operator.
    fn operator(&mut self, left: &mut Node) -> Parsed<Option<Node>> {
        // Longer operators come before the ones they start with.
        const OPERATORS: [(&str, Operator); 10] = [
            ("==", Operator::Equal),
            ("!=", Operator::NotEqual),
            ("<=", Operator::LessOrEqual),
            (">=", Operator::GreaterOrEqual),
            ("<", Operator::Less),
            (">", Operator::Greater),
            ("+", Operator::Arithmetic(Arithmetic::Add)),
            ("-", Operator::Arithmetic(Arithmetic::Sub)),
            ("*", Operator::Arithmetic(Arithmetic::Mul)),
            ("/", Operator::Arithmetic(Arithmetic::Div)),
        ];
        const ASSIGNMENTS: [(&str, Option<Arithmetic>); 4] = [
            ("+=", Some(Arithmetic::Add)),
            ("-=", Some(Arithmetic::Sub)),
            ("*=", Some(Arithmetic::Mul)),
            ("/=", Some(Arithmetic::Div)),
        ];
        let known = truth(left);
        let mut take = || std::mem::replace(left, Node::Constant(Constant::Null));
        for (symbol, op) in ASSIGNMENTS {
            if self.accept(symbol) {
                return self.assignment(take(), op).map(Some);
            }
        }
        for (symbol, op) in OPERATORS {
            if self.accept(symbol) {
                return Ok(Some(binary(op, take(), self.operand()?)));
            }
        }
        if self.accept("=") {
            return self.assignment(take(), None).map(Some);
        }
        if self.accept("&&") {
            return Ok(Some(Node::And(Box::new([take(), self.operand()?]))));
        }
        if self.accept("||") {
            return Ok(Some(Node::Or(Box::new([take(), self.operand()?]))));
        }
        if self.accept("?") {
            let if_true = self.nested(Self::expression)?;
            let if_false = if self.accept(":") { self.operand()? } else { Node::Constant(Constant::Null) };
            return Ok(Some(match known {
                Some(true) => if_true,
                Some(false) => if_false,
                None => Node::Choice(Box::new([take(), if_true, if_false])),
            }));
        }
        Ok(None)
    }

    fn assignment(&mut self, target: Node, op: Option<Arithmetic>) -> Parsed<Node> {
        if !matches!(target, Node::Variable(_) | Node::Globals | Node::Member(..) | Node::Index(_)) {
            return self.error("cannot assign to this");
        }
        let value = self.nested(Self::expression)?;
        Ok(Node::Store(op, Box::new([target, value])))
    }

    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        if self.depth >= MAX_DEPTH {
            return self.error("too deeply nested");
        }
        self.depth += 1;
        let res = parse(self);
        self.depth -= 1;
        res
    }

    /// A value with the members, indices and calls behind it.
    fn operand(&mut self) -> Parsed<Node> {
        let mut node = self.nested(Self::value)?;
        loop {
            if self.accept(".") {
                let name = self.word();
                if name.is_empty() {
                    return self.error("expected a name");
                }
                self.skip_space();
                node = match node {
                    Node::Class(class) => {
                        Native::of_class(class, name).map_or(Node::Constant(Constant::Null), Node::Native)
                    }
                    parent => Node::Member(Box::new(parent), name.into()),
                };
            } else if self.accept("[") {
                let index = self.nested(Self::expression)?;
                self.expect("]", "expected `]`")?;
                node = Node::Index(Box::new([node, index]));
            } else if self.accept("(") {
                node = Node::Call(Box::new(node), self.list(")")?);
            } else {
                return Ok(node);
            }
        }
    }

    /// Values separated by commas, up to `end`.
    fn list(&mut self, end: &str) -> Parsed<Box<[Node]>> {
        let mut res = Vec::new();
        loop {
            while self.accept(",") {}
            if self.accept(end) {
                return Ok(res.into());
            }
            if self.at_end() {
                return self.error("unexpected end");
            }
            res.push(self.nested(Self::expression)?);
        }
    }

    fn dict(&mut self) -> Parsed<Node> {
        let mut entries = Vec::new();
        loop {
            while self.accept(",") {}
            if self.accept("}") {
                return Ok(Node::Dict(entries.into()));
            }
            let key = match self.peek() {
                Some(quote @ ('"' | '\'')) => self.text(quote)?,
                _ => self.word().to_owned(),
            };
            if key.is_empty() {
                return self.error("expected a key");
            }
            self.skip_space();
            self.expect(":", "expected `:`")?;
            entries.push((key.into(), self.nested(Self::expression)?));
        }
    }

    fn value(&mut self) -> Parsed<Node> {
        let Some(first) = self.peek() else { return self.error("unexpected end") };
        match first {
            '!' => {
                self.accept("!");
                let node = self.operand()?;
                Ok(match truth(&node) {
                    Some(v) => Node::Constant(Constant::Bool(!v)),
                    None => Node::Not(Box::new(node)),
                })
            }
            '-' => {
                self.accept("-");
                Ok(match self.operand()? {
                    Node::Constant(Constant::Int(v)) => Node::Constant(Constant::Int(v.wrapping_neg())),
                    Node::Constant(Constant::Float(v)) => Node::Constant(Constant::Float(-v)),
                    node => Node::Negate(Box::new(node)),
                })
            }
            '(' => {
                self.accept("(");
                let node = self.expression()?;
                self.expect(")", "expected `)`")?;
                Ok(node)
            }
            '[' => {
                self.accept("[");
                Ok(Node::Array(self.list("]")?))
            }
            '{' => {
                self.accept("{");
                self.dict()
            }
            '"' | '\'' => {
                let text = self.text(first)?;
                self.skip_space();
                Ok(Node::Constant(Constant::Text(text.into())))
            }
            '0'..='9' | '.' => self.number(),
            _ => self.name(),
        }
    }

    fn name(&mut self) -> Parsed<Node> {
        let start = self.position;
        let word = self.word();
        self.skip_space();
        let constant = match word {
            "" => return self.error("unexpected character"),
            "true" => Constant::Bool(true),
            "false" => Constant::Bool(false),
            "null" => Constant::Null,
            "return" if self.at_end() || self.peek() == Some(';') => {
                return Ok(Node::Return(Box::new(Node::Constant(Constant::Null))));
            }
            "return" => return Ok(Node::Return(Box::new(self.expression()?))),
            _ => {
                return match self.scope.resolve(word) {
                    Some(node) => Ok(node),
                    None => Err(SyntaxError::new(self.source, start, "too many variables")),
                };
            }
        };
        Ok(Node::Constant(constant))
    }

    fn number(&mut self) -> Parsed<Node> {
        let start = self.position;
        let word = self.word();
        let prefix = word.get(..2).unwrap_or_default().to_ascii_lowercase();
        let radix = match prefix.as_str() {
            "0x" => Some(16),
            "0b" => Some(2),
            _ => None,
        };
        let constant = if let Some(radix) = radix {
            u64::from_str_radix(&word[2..], radix).ok().map(|v| Constant::Int(v as i64))
        } else if self.rest().starts_with('.') {
            self.position += 1;
            self.word();
            float(&self.source[start..self.position])
        } else {
            word.parse().ok().map(Constant::Int).or_else(|| float(word))
        };
        self.skip_space();
        match constant {
            Some(constant) => Ok(Node::Constant(constant)),
            None => Err(SyntaxError::new(self.source, start, "invalid number")),
        }
    }

    /// The content of a string that starts here.
    fn text(&mut self, quote: char) -> Parsed<String> {
        let mut res = String::new();
        let mut chars = self.rest().char_indices().skip(1);
        while let Some((i, c)) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some((_, 'n')) => res.push('\n'),
                    Some((_, 't')) => res.push('\t'),
                    Some((_, c @ ('\\' | '\n' | '\'' | '"'))) => res.push(c),
                    Some((_, c)) => res.extend(['\\', c]),
                    None => break,
                },
                c if c == quote => {
                    self.position += i + 1;
                    return Ok(res);
                }
                c => res.push(c),
            }
        }
        self.error("the string has no end")
    }
}

fn float(text: &str) -> Option<Constant> {
    let text = text.strip_suffix(['f', 'F', 'd', 'D']).unwrap_or(text);
    text.parse().ok().map(Constant::Float)
}

fn truth(node: &Node) -> Option<bool> {
    match node {
        Node::Constant(constant) => Value::from(constant).as_bool().ok(),
        _ => None,
    }
}

fn binary(op: Operator, left: Node, right: Node) -> Node {
    if let (Node::Constant(a), Node::Constant(b)) = (&left, &right) {
        let folded = match Value::from(a).operate(op, &Value::from(b)) {
            Ok(Value::Int(v)) => Some(Constant::Int(v)),
            Ok(Value::Float(v)) => Some(Constant::Float(v)),
            Ok(Value::Bool(v)) => Some(Constant::Bool(v)),
            Ok(Value::Text(v)) => Some(Constant::Text(v.into())),
            _ => None,
        };
        if let Some(constant) = folded {
            return Node::Constant(constant);
        }
    }
    Node::Binary(op, Box::new([left, right]))
}
