//! Named Binary Tags, used for block properties everywhere, not only for reading worlds.

use crate::util::java;
use crate::util::json::{Object, Value};
use std::fmt;
use std::io::{self, Read, Write};

#[derive(Clone, Debug, PartialEq)]
pub enum Tag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<i8>),
    String(String),
    List(Vec<Tag>),
    Compound(Compound),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

/// An ordered set of named tags. Compounds are small, so a linear scan beats hashing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Compound {
    entries: Vec<(String, Tag)>,
}

impl Compound {
    pub const fn new() -> Self {
        Self { entries: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, name: &str) -> Option<&Tag> {
        self.entries.iter().find(|(n, _)| n == name).map(|(_, t)| t)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut Tag> {
        self.entries.iter_mut().find(|(n, _)| n == name).map(|(_, t)| t)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Adds a tag, replacing one with the same name.
    pub fn insert(&mut self, name: impl Into<String>, tag: Tag) {
        let name = name.into();
        match self.get_mut(&name) {
            Some(slot) => *slot = tag,
            None => self.entries.push((name, tag)),
        }
    }

    pub fn set_str(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.insert(name, Tag::String(value.into()));
    }

    pub fn remove(&mut self, name: &str) -> Option<Tag> {
        let index = self.entries.iter().position(|(n, _)| n == name)?;
        Some(self.entries.remove(index).1)
    }

    /// Copies every tag of `other`, replacing existing ones.
    pub fn extend_from(&mut self, other: &Compound) {
        for (name, tag) in other.iter() {
            self.insert(name, tag.clone());
        }
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&str, &Tag)> {
        self.entries.iter().map(|(n, t)| (n.as_str(), t))
    }

    pub fn str(&self, name: &str) -> Option<&str> {
        match self.get(name)? {
            Tag::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn text(&self, name: &str) -> Option<String> {
        self.get(name).map(Tag::as_string)
    }

    pub fn i32(&self, name: &str) -> Option<i32> {
        self.get(name).map(Tag::as_i32)
    }

    pub fn f32(&self, name: &str) -> Option<f32> {
        self.get(name).map(Tag::as_f32)
    }

    pub fn bool(&self, name: &str) -> Option<bool> {
        self.get(name).map(Tag::as_bool)
    }

    pub fn compound(&self, name: &str) -> Option<&Compound> {
        self.get(name)?.as_compound()
    }

    pub fn list(&self, name: &str) -> Option<&[Tag]> {
        self.get(name)?.as_list()
    }

    /// Appends a representation that is equal for equal contents regardless of tag order.
    pub fn write_key(&self, out: &mut String) {
        let mut order: Vec<usize> = (0..self.entries.len()).collect();
        order.sort_unstable_by(|a, b| self.entries[*a].0.cmp(&self.entries[*b].0));
        out.push('{');
        for i in order {
            let (name, tag) = &self.entries[i];
            out.push_str(name);
            out.push('\u{1}');
            tag.write_key(out);
            out.push('\u{2}');
        }
        out.push('}');
    }

    pub fn from_json(object: &Object) -> Self {
        let entries = object.iter().filter_map(|(k, v)| Some((k.clone(), Tag::from_json(v)?))).collect();
        Self { entries }
    }

    pub fn to_json(&self) -> Value {
        Value::Object(self.iter().map(|(n, t)| (n.to_owned(), t.to_json())).collect())
    }
}

impl<'a> FromIterator<(&'a str, &'a str)> for Compound {
    fn from_iter<T: IntoIterator<Item = (&'a str, &'a str)>>(iter: T) -> Self {
        let mut res = Self::new();
        for (name, value) in iter {
            res.set_str(name, value);
        }
        res
    }
}

impl Tag {
    /// Text form used to compare block properties. `None`-like tags give an empty string.
    pub fn as_string(&self) -> String {
        match self {
            Tag::Byte(v) => v.to_string(),
            Tag::Short(v) => v.to_string(),
            Tag::Int(v) => v.to_string(),
            Tag::Long(v) => v.to_string(),
            Tag::Float(v) => java::float_to_string(*v),
            Tag::Double(v) => java::double_to_string(*v),
            Tag::String(v) => v.clone(),
            _ => String::new(),
        }
    }

    pub fn as_f64(&self) -> f64 {
        match self {
            Tag::Byte(v) => *v as f64,
            Tag::Short(v) => *v as f64,
            Tag::Int(v) => *v as f64,
            Tag::Long(v) => *v as f64,
            Tag::Float(v) => *v as f64,
            Tag::Double(v) => *v,
            Tag::String(v) => v.trim().parse().unwrap_or(0.0),
            _ => 0.0,
        }
    }

    pub fn as_f32(&self) -> f32 {
        self.as_f64() as f32
    }

    pub fn as_i64(&self) -> i64 {
        match self {
            Tag::Long(v) => *v,
            Tag::String(v) => v.trim().parse().unwrap_or(0),
            other => other.as_f64() as i64,
        }
    }

    pub fn as_i32(&self) -> i32 {
        match self {
            Tag::Float(_) | Tag::Double(_) => self.as_f64() as i32,
            _ => self.as_i64() as i32,
        }
    }

    pub fn as_bool(&self) -> bool {
        match self {
            Tag::Byte(v) => *v > 0,
            Tag::Short(v) => *v > 0,
            Tag::Int(v) => *v > 0,
            Tag::Long(v) => *v > 0,
            Tag::Float(v) => *v >= 0.5,
            Tag::Double(v) => *v >= 0.5,
            Tag::String(v) => !v.starts_with(['f', 'F', '0']),
            _ => false,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Tag::String(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_compound(&self) -> Option<&Compound> {
        match self {
            Tag::Compound(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[Tag]> {
        match self {
            Tag::List(v) => Some(v),
            _ => None,
        }
    }

    /// Compares a property with the text used in a resource pack, where `true`/`1` and
    /// `false`/`0` are interchangeable.
    pub fn matches_text(&self, expected: &str) -> bool {
        match self {
            Tag::String(v) => text_matches(v, expected),
            _ => text_matches(&self.as_string(), expected),
        }
    }

    fn write_key(&self, out: &mut String) {
        use fmt::Write;
        let _ = match self {
            Tag::Compound(v) => {
                v.write_key(out);
                Ok(())
            }
            Tag::List(v) => {
                out.push('[');
                for tag in v {
                    tag.write_key(out);
                    out.push('\u{2}');
                }
                out.push(']');
                Ok(())
            }
            Tag::ByteArray(v) => write!(out, "{v:?}"),
            Tag::IntArray(v) => write!(out, "{v:?}"),
            Tag::LongArray(v) => write!(out, "{v:?}"),
            other => {
                out.push_str(&other.as_string());
                Ok(())
            }
        };
    }

    pub fn from_json(value: &Value) -> Option<Tag> {
        Some(match value {
            Value::Null => return None,
            Value::Bool(b) => Tag::Byte(*b as i8),
            Value::Number(n) => Tag::Double(n.as_f64()?),
            Value::String(s) => Tag::String(s.clone()),
            Value::Array(a) => Tag::List(a.iter().filter_map(Tag::from_json).collect()),
            Value::Object(o) => Tag::Compound(Compound::from_json(o)),
        })
    }

    pub fn to_json(&self) -> Value {
        fn numbers<T: Copy + Into<i64>>(v: &[T]) -> Value {
            Value::Array(v.iter().map(|x| Value::from((*x).into())).collect())
        }
        match self {
            Tag::Byte(v) => Value::from(*v),
            Tag::Short(v) => Value::from(*v),
            Tag::Int(v) => Value::from(*v),
            Tag::Long(v) => Value::from(*v),
            Tag::Float(v) => crate::util::json::number(*v),
            Tag::Double(v) => Value::from(*v),
            Tag::String(v) => Value::from(v.as_str()),
            Tag::ByteArray(v) => numbers(v),
            Tag::IntArray(v) => numbers(v),
            Tag::LongArray(v) => numbers(v),
            Tag::List(v) => Value::Array(v.iter().map(Tag::to_json).collect()),
            Tag::Compound(v) => v.to_json(),
        }
    }
}

/// `true`/`1` and `false`/`0` mean the same thing in block properties.
pub fn text_matches(value: &str, expected: &str) -> bool {
    value == expected
        || matches!(
            (value, expected),
            ("0", "false") | ("false", "0") | ("1", "true") | ("true", "1")
        )
}

// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Endian {
    /// Java Edition.
    Big,
    /// Bedrock Edition.
    Little,
}

const MAX_DEPTH: u32 = 512;

/// Reads tags straight out of a decompressed buffer.
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    endian: Endian,
}

/// Since 1.21.5, lists can contain values of different types. They are saved as compounds, with the
/// values that are not compounds wrapped as `{"": value}`.
fn unwrap_item(item: Tag) -> Tag {
    match item {
        Tag::Compound(mut c) if c.entries.len() == 1 && c.entries[0].0.is_empty() => {
            c.entries.pop().map_or(Tag::Compound(c), |(_, value)| value)
        }
        other => other,
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

macro_rules! read_number {
    ($name:ident, $ty:ty) => {
        fn $name(&mut self) -> io::Result<$ty> {
            let bytes = self.take(size_of::<$ty>())?.try_into().unwrap_or_default();
            Ok(match self.endian {
                Endian::Big => <$ty>::from_be_bytes(bytes),
                Endian::Little => <$ty>::from_le_bytes(bytes),
            })
        }
    };
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8], endian: Endian) -> Self {
        Self { data, pos: 0, endian }
    }

    /// How many bytes were consumed so far.
    pub fn position(&self) -> usize {
        self.pos
    }

    pub fn is_at_end(&self) -> bool {
        self.pos >= self.data.len()
    }

    fn take(&mut self, len: usize) -> io::Result<&'a [u8]> {
        let end = self.pos.checked_add(len).filter(|e| *e <= self.data.len());
        let end = end.ok_or_else(|| invalid("truncated NBT data"))?;
        let bytes = &self.data[self.pos..end];
        self.pos = end;
        Ok(bytes)
    }

    read_number!(i16, i16);
    read_number!(i32, i32);
    read_number!(i64, i64);
    read_number!(f32, f32);
    read_number!(f64, f64);

    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn string(&mut self) -> io::Result<String> {
        let len = self.i16()? as u16 as usize;
        Ok(decode_modified_utf8(self.take(len)?))
    }

    fn len(&mut self) -> io::Result<usize> {
        usize::try_from(self.i32()?).map_err(|_| invalid("negative NBT length"))
    }

    fn array<T, const N: usize>(&mut self, be: fn([u8; N]) -> T, le: fn([u8; N]) -> T) -> io::Result<Vec<T>> {
        let len = self.len()?;
        let bytes = self.take(len.checked_mul(N).ok_or_else(|| invalid("NBT array too large"))?)?;
        let convert = if self.endian == Endian::Big { be } else { le };
        Ok(bytes.chunks_exact(N).map(|c| convert(c.try_into().unwrap_or([0; N]))).collect())
    }

    /// Reads a complete named tag. Returns `None` at an end tag.
    pub fn read_named(&mut self) -> io::Result<Option<(String, Tag)>> {
        let id = self.u8()?;
        if id == 0 {
            return Ok(None);
        }
        let name = self.string()?;
        Ok(Some((name, self.payload(id, 0)?)))
    }

    /// Reads a named root tag and expects it to be a compound.
    pub fn read_root(&mut self) -> io::Result<Compound> {
        match self.read_named()? {
            Some((_, Tag::Compound(root))) => Ok(root),
            Some(_) => Err(invalid("the root tag is not a compound")),
            None => Ok(Compound::new()),
        }
    }

    fn payload(&mut self, id: u8, depth: u32) -> io::Result<Tag> {
        if depth > MAX_DEPTH {
            return Err(invalid("NBT is nested too deeply"));
        }
        Ok(match id {
            1 => Tag::Byte(self.u8()? as i8),
            2 => Tag::Short(self.i16()?),
            3 => Tag::Int(self.i32()?),
            4 => Tag::Long(self.i64()?),
            5 => Tag::Float(self.f32()?),
            6 => Tag::Double(self.f64()?),
            7 => {
                let len = self.len()?;
                Tag::ByteArray(self.take(len)?.iter().map(|b| *b as i8).collect())
            }
            8 => Tag::String(self.string()?),
            9 => {
                let item = self.u8()?;
                let len = self.i32()?.max(0) as usize;
                if item == 0 {
                    return Ok(Tag::List(Vec::new()));
                }
                let mut items = Vec::with_capacity(len.min(self.data.len() - self.pos));
                for _ in 0..len {
                    items.push(unwrap_item(self.payload(item, depth + 1)?));
                }
                Tag::List(items)
            }
            10 => {
                let mut entries = Vec::new();
                loop {
                    let id = self.u8()?;
                    if id == 0 {
                        break;
                    }
                    let name = self.string()?;
                    entries.push((name, self.payload(id, depth + 1)?));
                }
                Tag::Compound(Compound { entries })
            }
            11 => Tag::IntArray(self.array(i32::from_be_bytes, i32::from_le_bytes)?),
            12 => Tag::LongArray(self.array(i64::from_be_bytes, i64::from_le_bytes)?),
            _ => return Err(invalid("unknown NBT tag type")),
        })
    }
}

/// Java writes strings as "modified UTF-8": NUL takes two bytes and characters outside the basic
/// plane are stored as two encoded surrogates.
pub fn decode_modified_utf8(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_owned();
    }
    let mut units: Vec<u16> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let at = |i: usize| bytes.get(i).copied().unwrap_or(0) as u16 & 0x3F;
    while i < bytes.len() {
        let b = bytes[i] as u16;
        match b {
            0x00..=0x7F => {
                units.push(b);
                i += 1;
            }
            0xC0..=0xDF => {
                units.push((b & 0x1F) << 6 | at(i + 1));
                i += 2;
            }
            _ => {
                units.push((b & 0x0F) << 12 | at(i + 1) << 6 | at(i + 2));
                i += 3;
            }
        }
    }
    String::from_utf16_lossy(&units)
}

/// Inverse of [`decode_modified_utf8`].
pub fn encode_modified_utf8(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for unit in text.encode_utf16() {
        match unit {
            1..=0x7F => out.push(unit as u8),
            0 | 0x80..=0x7FF => out.extend([0xC0 | (unit >> 6) as u8, 0x80 | (unit & 0x3F) as u8]),
            _ => out.extend([
                0xE0 | (unit >> 12) as u8,
                0x80 | ((unit >> 6) & 0x3F) as u8,
                0x80 | (unit & 0x3F) as u8,
            ]),
        }
    }
    out
}

/// Reads a whole gzip, zlib or uncompressed NBT file such as `level.dat`.
pub fn read_file(path: &std::path::Path) -> io::Result<Compound> {
    let raw = std::fs::read(path)?;
    let mut data = Vec::new();
    match raw.get(..2) {
        Some([0x1F, 0x8B]) => {
            flate2::read::MultiGzDecoder::new(&raw[..]).read_to_end(&mut data)?;
        }
        Some([0x78, _]) => {
            flate2::read::ZlibDecoder::new(&raw[..]).read_to_end(&mut data)?;
        }
        _ => data = raw,
    }
    Reader::new(&data, Endian::Big).read_root()
}

/// Writes a named root compound in Java Edition's byte order. Used by tests and tools.
pub fn write_root(out: &mut impl Write, name: &str, root: &Compound) -> io::Result<()> {
    fn text(out: &mut impl Write, s: &str) -> io::Result<()> {
        let bytes = encode_modified_utf8(s);
        out.write_all(&(bytes.len() as u16).to_be_bytes())?;
        out.write_all(&bytes)
    }
    fn id(tag: &Tag) -> u8 {
        match tag {
            Tag::Byte(_) => 1,
            Tag::Short(_) => 2,
            Tag::Int(_) => 3,
            Tag::Long(_) => 4,
            Tag::Float(_) => 5,
            Tag::Double(_) => 6,
            Tag::ByteArray(_) => 7,
            Tag::String(_) => 8,
            Tag::List(_) => 9,
            Tag::Compound(_) => 10,
            Tag::IntArray(_) => 11,
            Tag::LongArray(_) => 12,
        }
    }
    fn payload(out: &mut dyn Write, tag: &Tag) -> io::Result<()> {
        let mut out = out;
        match tag {
            Tag::Byte(v) => out.write_all(&v.to_be_bytes()),
            Tag::Short(v) => out.write_all(&v.to_be_bytes()),
            Tag::Int(v) => out.write_all(&v.to_be_bytes()),
            Tag::Long(v) => out.write_all(&v.to_be_bytes()),
            Tag::Float(v) => out.write_all(&v.to_be_bytes()),
            Tag::Double(v) => out.write_all(&v.to_be_bytes()),
            Tag::String(v) => text(&mut out, v),
            Tag::ByteArray(v) => {
                out.write_all(&(v.len() as i32).to_be_bytes())?;
                v.iter().try_for_each(|x| out.write_all(&x.to_be_bytes()))
            }
            Tag::IntArray(v) => {
                out.write_all(&(v.len() as i32).to_be_bytes())?;
                v.iter().try_for_each(|x| out.write_all(&x.to_be_bytes()))
            }
            Tag::LongArray(v) => {
                out.write_all(&(v.len() as i32).to_be_bytes())?;
                v.iter().try_for_each(|x| out.write_all(&x.to_be_bytes()))
            }
            Tag::List(v) => {
                let first = v.first().map_or(0, id);
                let mixed = v.iter().any(|x| id(x) != first);
                out.write_all(&[if mixed { 10 } else { first }])?;
                out.write_all(&(v.len() as i32).to_be_bytes())?;
                v.iter().try_for_each(|x| {
                    if !mixed || matches!(x, Tag::Compound(_)) {
                        return payload(out, x);
                    }
                    let entries = vec![(String::new(), x.clone())];
                    payload(out, &Tag::Compound(Compound { entries }))
                })
            }
            Tag::Compound(v) => {
                for (name, tag) in v.iter() {
                    out.write_all(&[id(tag)])?;
                    text(&mut out, name)?;
                    payload(out, tag)?;
                }
                out.write_all(&[0])
            }
        }
    }
    out.write_all(&[10])?;
    text(out, name)?;
    payload(out, &Tag::Compound(root.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Compound {
        let mut c = Compound::new();
        c.insert("n", Tag::Int(-7));
        c.insert("s", Tag::String("ñ\u{1F600}\0".into()));
        c.insert("l", Tag::List(vec![Tag::Float(1.5), Tag::Float(2.0)]));
        c.insert("mixed", Tag::List(vec![Tag::Compound(Compound::new()), Tag::Int(2)]));
        c.insert("a", Tag::LongArray(vec![i64::MIN, 3]));
        let mut inner = Compound::new();
        inner.insert("b", Tag::Byte(1));
        c.insert("c", Tag::Compound(inner));
        c
    }

    #[test]
    fn round_trip() {
        let mut bytes = Vec::new();
        write_root(&mut bytes, "root", &sample()).unwrap();
        assert_eq!(Reader::new(&bytes, Endian::Big).read_root().unwrap(), sample());
    }

    #[test]
    fn truncated_data_is_an_error() {
        let mut bytes = Vec::new();
        write_root(&mut bytes, "", &sample()).unwrap();
        for len in 0..bytes.len() {
            assert!(Reader::new(&bytes[..len], Endian::Big).read_root().is_err());
        }
    }

    #[test]
    fn key_ignores_order() {
        let a: Compound = [("x", "1"), ("y", "2")].into_iter().collect();
        let b: Compound = [("y", "2"), ("x", "1")].into_iter().collect();
        let (mut ka, mut kb) = (String::new(), String::new());
        a.write_key(&mut ka);
        b.write_key(&mut kb);
        assert_eq!(ka, kb);
    }
}
