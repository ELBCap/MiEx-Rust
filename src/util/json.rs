//! JSON as Minecraft packs actually write it. Gson's lenient mode accepts comments, unquoted or
//! single-quoted strings, stray separators and trailing data, and plenty of mods rely on that.

use serde_json::{Map, Number};
use std::fmt;
use std::path::Path;
use std::str::FromStr;

pub use serde_json::{json, Value};
pub type Object = Map<String, Value>;

#[derive(Debug)]
pub enum JsonError {
    Io(std::io::Error),
    Syntax { line: usize, message: &'static str },
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Syntax { line, message } => write!(f, "{message} (line {line})"),
        }
    }
}

impl std::error::Error for JsonError {}

impl From<std::io::Error> for JsonError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

pub fn parse(text: &str) -> Result<Value, JsonError> {
    parse_bytes(text.as_bytes())
}

pub fn parse_bytes(bytes: &[u8]) -> Result<Value, JsonError> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if let Ok(value) = serde_json::from_slice(bytes) {
        return Ok(value);
    }
    let mut parser = Parser { src: bytes, pos: 0, depth: 0 };
    parser.skip_space();
    if parser.pos >= bytes.len() {
        return Ok(Value::Null);
    }
    parser.value()
}

pub fn read(path: &Path) -> Result<Value, JsonError> {
    parse_bytes(&std::fs::read(path)?)
}

/// Reads a file that may be absent. Problems with an existing file are logged.
pub fn read_optional(path: &Path) -> Option<Value> {
    match read(path) {
        Ok(value) => Some(value),
        Err(JsonError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            super::log::warn_once(format_args!("Could not read {}: {e}", path.display()));
            None
        }
    }
}

pub fn write_pretty(path: &Path, value: &Value) -> std::io::Result<()> {
    std::fs::write(path, to_pretty(value))
}

pub fn to_pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

struct Parser<'a> {
    src: &'a [u8],
    pos: usize,
    depth: u32,
}

const MAX_DEPTH: u32 = 256;

impl Parser<'_> {
    fn error<T>(&self, message: &'static str) -> Result<T, JsonError> {
        let end = self.pos.min(self.src.len());
        let line = self.src[..end].iter().filter(|b| **b == b'\n').count() + 1;
        Err(JsonError::Syntax { line, message })
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn skip_space(&mut self) {
        while let Some(c) = self.peek() {
            match c {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                b'#' => self.skip_line(),
                b'/' if self.src.get(self.pos + 1) == Some(&b'/') => self.skip_line(),
                b'/' if self.src.get(self.pos + 1) == Some(&b'*') => {
                    let rest = &self.src[self.pos + 2..];
                    let len = rest.windows(2).position(|w| w == b"*/").map_or(rest.len(), |p| p + 2);
                    self.pos += 2 + len;
                }
                _ => break,
            }
        }
    }

    fn skip_line(&mut self) {
        while self.peek().is_some_and(|c| c != b'\n') {
            self.pos += 1;
        }
    }

    fn value(&mut self) -> Result<Value, JsonError> {
        self.skip_space();
        match self.peek() {
            Some(b'{') => self.nested(Self::object),
            Some(b'[') => self.nested(Self::array),
            Some(q @ (b'"' | b'\'')) => Ok(Value::String(self.quoted(q)?)),
            Some(_) => self.literal(),
            None => self.error("unexpected end of file"),
        }
    }

    fn nested(&mut self, f: fn(&mut Self) -> Result<Value, JsonError>) -> Result<Value, JsonError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.error("nested too deeply");
        }
        self.pos += 1;
        let value = f(self);
        self.depth -= 1;
        value
    }

    fn skip_separators(&mut self) {
        loop {
            self.skip_space();
            match self.peek() {
                Some(b',' | b';') => self.pos += 1,
                _ => return,
            }
        }
    }

    fn object(&mut self) -> Result<Value, JsonError> {
        let mut map = Map::new();
        loop {
            self.skip_separators();
            let key = match self.peek() {
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Value::Object(map));
                }
                Some(q @ (b'"' | b'\'')) => self.quoted(q)?,
                Some(_) => self.unquoted()?.to_owned(),
                None => return self.error("object is not closed"),
            };
            self.skip_space();
            match self.peek() {
                Some(b':') => self.pos += 1,
                Some(b'=') => {
                    self.pos += 1;
                    if self.peek() == Some(b'>') {
                        self.pos += 1;
                    }
                }
                _ => return self.error("expected ':' after a name"),
            }
            let value = self.value()?;
            map.insert(key, value);
        }
    }

    fn array(&mut self) -> Result<Value, JsonError> {
        let mut items = Vec::new();
        loop {
            self.skip_separators();
            match self.peek() {
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Value::Array(items));
                }
                Some(_) => items.push(self.value()?),
                None => return self.error("array is not closed"),
            }
        }
    }

    fn unquoted(&mut self) -> Result<&str, JsonError> {
        let start = self.pos;
        while let Some(c) = self.peek() {
            match c {
                b'{' | b'}' | b'[' | b']' | b':' | b',' | b';' | b'=' | b'#' | b'/' | b' ' | b'\t' | b'\r'
                | b'\n' | b'\x0C' => break,
                _ => self.pos += 1,
            }
        }
        if start == self.pos {
            return self.error("unexpected character");
        }
        std::str::from_utf8(&self.src[start..self.pos])
            .map_err(|_| JsonError::Syntax { line: 0, message: "invalid UTF-8" })
    }

    fn literal(&mut self) -> Result<Value, JsonError> {
        let word = self.unquoted()?;
        Ok(if word.eq_ignore_ascii_case("null") {
            Value::Null
        } else if word.eq_ignore_ascii_case("true") {
            Value::Bool(true)
        } else if word.eq_ignore_ascii_case("false") {
            Value::Bool(false)
        } else if let Ok(number) = Number::from_str(word) {
            Value::Number(number)
        } else {
            Value::String(word.to_owned())
        })
    }

    fn quoted(&mut self, quote: u8) -> Result<String, JsonError> {
        self.pos += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let Some(c) = self.peek() else {
                return self.error("string is not closed");
            };
            self.pos += 1;
            if c == quote {
                return Ok(String::from_utf8(out)
                    .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()));
            }
            if c != b'\\' {
                out.push(c);
                continue;
            }
            let Some(escape) = self.peek() else {
                return self.error("string is not closed");
            };
            self.pos += 1;
            match escape {
                b'n' => out.push(b'\n'),
                b't' => out.push(b'\t'),
                b'r' => out.push(b'\r'),
                b'b' => out.push(8),
                b'f' => out.push(12),
                b'u' => {
                    let mut code = self.hex4()?;
                    if (0xD800..0xDC00).contains(&code) && self.src[self.pos..].starts_with(b"\\u") {
                        self.pos += 2;
                        let low = self.hex4()?;
                        code = 0x10000 + ((code - 0xD800) << 10) + (low.wrapping_sub(0xDC00) & 0x3FF);
                    }
                    let ch = char::from_u32(code).unwrap_or('\u{FFFD}');
                    out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                }
                other => out.push(other),
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, JsonError> {
        let digits = self.src.get(self.pos..self.pos + 4).and_then(|d| std::str::from_utf8(d).ok());
        match digits.and_then(|d| u32::from_str_radix(d, 16).ok()) {
            Some(code) => {
                self.pos += 4;
                Ok(code)
            }
            None => self.error("invalid unicode escape"),
        }
    }
}

/// Gson-style conversions: numbers can be read from strings, single-element arrays unwrap, and
/// numbers keep their original spelling when read as text.
pub trait JsonExt {
    fn text(&self) -> Option<String>;
    fn f64(&self) -> Option<f64>;
    fn boolean(&self) -> Option<bool>;

    fn f32(&self) -> Option<f32> {
        self.f64().map(|v| v as f32)
    }
    fn i64(&self) -> Option<i64> {
        self.f64().map(|v| v as i64)
    }
    fn i32(&self) -> Option<i32> {
        self.f64().map(|v| v as i64 as i32)
    }
}

impl JsonExt for Value {
    fn text(&self) -> Option<String> {
        match self {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            Value::Array(a) if a.len() == 1 => a[0].text(),
            _ => None,
        }
    }

    fn f64(&self) -> Option<f64> {
        match self {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse().ok(),
            Value::Array(a) if a.len() == 1 => a[0].f64(),
            _ => None,
        }
    }

    fn boolean(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            Value::String(s) => Some(s.eq_ignore_ascii_case("true")),
            Value::Array(a) if a.len() == 1 => a[0].boolean(),
            _ => None,
        }
    }
}

/// Typed access to the fields of an object. Missing or mistyped fields are `None`.
pub trait ObjectExt {
    fn field(&self, key: &str) -> Option<&Value>;

    fn get_text(&self, key: &str) -> Option<String> {
        self.field(key)?.text()
    }
    fn get_f32(&self, key: &str) -> Option<f32> {
        self.field(key)?.f32()
    }
    fn get_i32(&self, key: &str) -> Option<i32> {
        self.field(key)?.i32()
    }
    fn get_bool(&self, key: &str) -> Option<bool> {
        self.field(key)?.boolean()
    }
    fn get_object(&self, key: &str) -> Option<&Object> {
        self.field(key)?.as_object()
    }
    fn get_array(&self, key: &str) -> Option<&Vec<Value>> {
        self.field(key)?.as_array()
    }
    /// The first three numbers of an array field.
    fn get_vec3(&self, key: &str) -> Option<[f32; 3]> {
        let a = self.get_array(key)?;
        Some([a.first()?.f32()?, a.get(1)?.f32()?, a.get(2)?.f32()?])
    }
}

impl ObjectExt for Object {
    fn field(&self, key: &str) -> Option<&Value> {
        self.get(key)
    }
}

impl ObjectExt for Value {
    fn field(&self, key: &str) -> Option<&Value> {
        self.as_object()?.get(key)
    }
}

/// A JSON number that is always written, even for values serde would reject.
pub fn number(v: f32) -> Value {
    if v.is_finite() {
        Number::from_str(&super::java::float_to_string(v)).map_or(Value::Null, Value::Number)
    } else {
        Value::Null
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lenient_input() {
        let v = parse("// hi\n{a: 'b', \"c\": [1, 2.50,], /* x */ d = TRUE; e: some_word} trailing").unwrap();
        assert_eq!(v["a"], "b");
        assert_eq!(v["c"][1].text().unwrap(), "2.50");
        assert_eq!(v["c"].as_array().unwrap().len(), 2);
        assert_eq!(v["d"], true);
        assert_eq!(v["e"], "some_word");
    }

    #[test]
    fn rejects_garbage_without_hanging() {
        assert!(parse("{\"a\": ").is_err());
        assert!(parse(&"[".repeat(100_000)).is_err());
        assert!(parse("{]").is_err());
    }

    #[test]
    fn keeps_order() {
        let v = parse(r#"{"z":1,"a":2,"m":3}"#).unwrap();
        assert_eq!(v.as_object().unwrap().keys().collect::<Vec<_>>(), ["z", "a", "m"]);
    }
}
