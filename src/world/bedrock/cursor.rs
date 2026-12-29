//! Reading little endian data from a slice.

use crate::nbt::{Compound, Endian, Reader, Tag};
use std::io;

pub fn invalid(text: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text)
}

#[derive(Clone, Copy)]
pub struct Cursor<'a> {
    data: &'a [u8],
}

impl<'a> Cursor<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    pub fn is_at_end(&self) -> bool {
        self.data.is_empty()
    }

    /// Everything that was not read yet.
    pub fn rest(&self) -> &'a [u8] {
        self.data
    }

    pub fn take(&mut self, len: usize) -> io::Result<&'a [u8]> {
        let (taken, rest) = self.data.split_at_checked(len).ok_or_else(|| invalid("the data is truncated"))?;
        self.data = rest;
        Ok(taken)
    }

    pub fn array<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let (taken, rest) = self.data.split_first_chunk().ok_or_else(|| invalid("the data is truncated"))?;
        self.data = rest;
        Ok(*taken)
    }

    pub fn u8(&mut self) -> io::Result<u8> {
        self.array().map(u8::from_le_bytes)
    }

    pub fn u16(&mut self) -> io::Result<u16> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn u32(&mut self) -> io::Result<u32> {
        self.array().map(u32::from_le_bytes)
    }

    pub fn i32(&mut self) -> io::Result<i32> {
        self.array().map(i32::from_le_bytes)
    }

    pub fn u64(&mut self) -> io::Result<u64> {
        self.array().map(u64::from_le_bytes)
    }

    /// A number with seven bits per byte.
    pub fn varint(&mut self) -> io::Result<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.u8()?;
            value |= u64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(invalid("a number is too long"))
    }

    pub fn varint_len(&mut self) -> io::Result<usize> {
        usize::try_from(self.varint()?).map_err(|_| invalid("a length is too large"))
    }

    /// Bytes with their length in front of them.
    pub fn slice(&mut self) -> io::Result<&'a [u8]> {
        let len = self.varint_len()?;
        self.take(len)
    }

    /// A named NBT tag.
    pub fn nbt(&mut self) -> io::Result<Option<Tag>> {
        let mut reader = Reader::new(self.data, Endian::Little);
        let tag = reader.read_named()?.map(|(_, tag)| tag);
        let len = reader.position();
        self.take(len)?;
        Ok(tag)
    }

    /// All compounds until the end. Stops at the first damaged one.
    pub fn compounds(mut self) -> Vec<Compound> {
        let mut res = Vec::new();
        while !self.is_at_end() {
            match self.nbt() {
                Ok(Some(Tag::Compound(compound))) => res.push(compound),
                Ok(_) => {}
                Err(_) => break,
            }
        }
        res
    }
}
