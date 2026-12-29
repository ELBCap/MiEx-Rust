//! A reader for BSON documents that borrows from the encoded data, because most of a chunk is
//! binary blobs.

use super::bytes::{invalid, ByteReader};
use crate::nbt::{Compound, Tag};
use std::borrow::Cow;
use std::io;

#[derive(Clone, Debug, PartialEq)]
pub enum Bson<'a> {
    Double(f64),
    Text(Cow<'a, str>),
    Document(Document<'a>),
    Array(Vec<Bson<'a>>),
    Binary(&'a [u8]),
    Bool(bool),
    Int(i32),
    Long(i64),
    /// Null and the types that the game does not use.
    Other,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Document<'a> {
    entries: Vec<(Cow<'a, str>, Bson<'a>)>,
}

const MAX_DEPTH: u32 = 128;

fn cstring<'a>(reader: &mut ByteReader<'a>) -> io::Result<Cow<'a, str>> {
    Ok(String::from_utf8_lossy(reader.until_zero()?))
}

fn text<'a>(reader: &mut ByteReader<'a>) -> io::Result<Cow<'a, str>> {
    let len = reader.i32_le()?;
    let bytes = reader.take(reader.checked_len(len, 1)?)?;
    Ok(String::from_utf8_lossy(bytes.strip_suffix(&[0]).unwrap_or(bytes)))
}

fn value<'a>(reader: &mut ByteReader<'a>, kind: u8, depth: u32) -> io::Result<Bson<'a>> {
    Ok(match kind {
        0x01 => Bson::Double(f64::from_le_bytes(reader.array()?)),
        0x02 | 0x0D | 0x0E => Bson::Text(text(reader)?),
        0x03 => Bson::Document(Document { entries: entries(reader, depth + 1)? }),
        0x04 => Bson::Array(entries(reader, depth + 1)?.into_iter().map(|(_, v)| v).collect()),
        0x05 => {
            let len = reader.i32_le()?;
            let subtype = reader.u8()?;
            let mut data = reader.take(reader.checked_len(len, 1)?)?;
            // The old binary subtype repeats the length.
            if subtype == 2 {
                data = data.get(4..).ok_or(io::ErrorKind::UnexpectedEof)?;
            }
            Bson::Binary(data)
        }
        0x08 => Bson::Bool(reader.u8()? != 0),
        0x10 => Bson::Int(reader.i32_le()?),
        0x12 => Bson::Long(i64::from_le_bytes(reader.array()?)),
        // Null, undefined, and the smallest and largest key.
        0x0A | 0x06 | 0xFF | 0x7F => Bson::Other,
        0x07 => skip(reader, 12)?,
        0x09 | 0x11 => skip(reader, 8)?,
        0x13 => skip(reader, 16)?,
        0x0B => {
            cstring(reader)?;
            cstring(reader)?;
            Bson::Other
        }
        0x0C => {
            text(reader)?;
            skip(reader, 12)?
        }
        0x0F => {
            let len = reader.i32_le()?;
            skip(reader, reader.checked_len(len.saturating_sub(4), 1)?)?
        }
        other => return Err(invalid(format!("Unknown BSON type {other:#x}"))),
    })
}

fn skip<'a>(reader: &mut ByteReader<'a>, len: usize) -> io::Result<Bson<'a>> {
    reader.take(len).map(|_| Bson::Other)
}

fn entries<'a>(reader: &mut ByteReader<'a>, depth: u32) -> io::Result<Vec<(Cow<'a, str>, Bson<'a>)>> {
    if depth > MAX_DEPTH {
        return Err(invalid("BSON document is nested too deeply"));
    }
    // The size of the document, which the terminator makes redundant.
    reader.i32_le()?;
    let mut res = Vec::new();
    loop {
        match reader.u8()? {
            0 => return Ok(res),
            kind => {
                let name = cstring(reader)?;
                res.push((name, value(reader, kind, depth)?));
            }
        }
    }
}

impl<'a> Document<'a> {
    pub fn parse(data: &'a [u8]) -> io::Result<Self> {
        Ok(Self { entries: entries(&mut ByteReader::new(data), 0)? })
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Bson<'a>)> {
        self.entries.iter().map(|(k, v)| (&**k, v))
    }

    pub fn get(&self, name: &str) -> Option<&Bson<'a>> {
        self.entries.iter().find(|(k, _)| k == name).map(|(_, v)| v)
    }

    pub fn document(&self, name: &str) -> Option<&Document<'a>> {
        self.get(name)?.as_document()
    }

    pub fn array(&self, name: &str) -> &[Bson<'a>] {
        match self.get(name) {
            Some(Bson::Array(items)) => items,
            _ => &[],
        }
    }

    pub fn binary(&self, name: &str) -> Option<&'a [u8]> {
        match self.get(name)? {
            Bson::Binary(data) => Some(data),
            _ => None,
        }
    }

    pub fn i32(&self, name: &str) -> Option<i32> {
        match self.get(name)? {
            Bson::Int(v) => Some(*v),
            Bson::Long(v) => i32::try_from(*v).ok(),
            Bson::Double(v) => Some(*v as i32),
            _ => None,
        }
    }

    pub fn to_compound(&self) -> Compound {
        let mut res = Compound::new();
        for (name, value) in self.iter() {
            if let Some(tag) = value.to_tag() {
                res.insert(name, tag);
            }
        }
        res
    }
}

impl<'a> Bson<'a> {
    pub fn as_document(&self) -> Option<&Document<'a>> {
        match self {
            Self::Document(document) => Some(document),
            _ => None,
        }
    }

    fn to_tag(&self) -> Option<Tag> {
        Some(match self {
            Self::Double(v) => Tag::Double(*v),
            Self::Text(v) => Tag::String(v.to_string()),
            Self::Document(v) => Tag::Compound(v.to_compound()),
            Self::Array(v) => Tag::List(v.iter().filter_map(Self::to_tag).collect()),
            Self::Binary(v) => Tag::ByteArray(v.iter().map(|b| *b as i8).collect()),
            Self::Bool(v) => Tag::Byte((*v).into()),
            Self::Int(v) => Tag::Int(*v),
            Self::Long(v) => Tag::Long(*v),
            Self::Other => return None,
        })
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Encodes a value the way the game does. `Other` becomes null.
    pub fn encode(document: &Document) -> Vec<u8> {
        encode_entries(document.entries.iter().map(|(k, v)| (k.to_string(), v)))
    }

    fn encode_entries<'a>(entries: impl Iterator<Item = (String, &'a Bson<'a>)>) -> Vec<u8> {
        let mut out = vec![0; 4];
        for (name, value) in entries {
            let (kind, data) = encode_value(value);
            out.push(kind);
            out.extend_from_slice(name.as_bytes());
            out.push(0);
            out.extend(data);
        }
        out.push(0);
        let len = out.len() as i32;
        out[..4].copy_from_slice(&len.to_le_bytes());
        out
    }

    fn encode_value(value: &Bson) -> (u8, Vec<u8>) {
        let sized = |extra: i32, prefix: &[u8], data: &[u8]| {
            [&(data.len() as i32 + extra).to_le_bytes(), prefix, data].concat()
        };
        match value {
            Bson::Double(v) => (0x01, v.to_le_bytes().to_vec()),
            Bson::Text(v) => (0x02, [sized(1, &[], v.as_bytes()), vec![0]].concat()),
            Bson::Document(v) => (0x03, encode(v)),
            Bson::Array(v) => (0x04, encode_entries(v.iter().enumerate().map(|(i, v)| (i.to_string(), v)))),
            Bson::Binary(v) => (0x05, sized(0, &[0], v)),
            Bson::Bool(v) => (0x08, vec![(*v).into()]),
            Bson::Int(v) => (0x10, v.to_le_bytes().to_vec()),
            Bson::Long(v) => (0x12, v.to_le_bytes().to_vec()),
            Bson::Other => (0x0A, Vec::new()),
        }
    }

    pub fn document<'a>(entries: impl IntoIterator<Item = (&'a str, Bson<'a>)>) -> Document<'a> {
        Document { entries: entries.into_iter().map(|(k, v)| (k.into(), v)).collect() }
    }

    #[test]
    fn reads_every_type() {
        let original = document([
            ("d", Bson::Double(1.5)),
            ("s", Bson::Text("ñ".into())),
            ("b", Bson::Binary(&[1, 255])),
            ("n", Bson::Other),
            ("l", Bson::Array(vec![Bson::Int(-3), Bson::Long(1 << 40), Bson::Bool(true)])),
            ("o", Bson::Document(document([("x", Bson::Int(7))]))),
        ]);
        let data = encode(&original);
        let read = Document::parse(&data).unwrap();
        assert_eq!(read, original);
        let compound = read.to_compound();
        assert_eq!(compound.compound("o").and_then(|o| o.i32("x")), Some(7));
        assert_eq!(compound.get("b"), Some(&Tag::ByteArray(vec![1, -1])));
        assert!(!compound.contains("n"));
    }

    #[test]
    fn rejects_damaged_data() {
        let data = encode(&document([("a", Bson::Text("text".into())), ("b", Bson::Binary(&[0; 9]))]));
        for len in 0..data.len() {
            assert!(Document::parse(&data[..len]).is_err());
        }
        let mut nested = [0, 0, 0, 0, 3, b'a', 0].repeat(100_000);
        nested.push(0);
        assert!(Document::parse(&nested).is_err());
    }
}
