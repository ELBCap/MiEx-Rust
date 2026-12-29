//! Reads the binary data in Hytale's files, which mixes both byte orders.

use std::io;

pub fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

pub struct ByteReader<'a> {
    data: &'a [u8],
}

impl<'a> ByteReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    pub fn remaining(&self) -> usize {
        self.data.len()
    }

    pub fn take(&mut self, len: usize) -> io::Result<&'a [u8]> {
        if len > self.data.len() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let (head, tail) = self.data.split_at(len);
        self.data = tail;
        Ok(head)
    }

    pub fn array<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let mut res = [0; N];
        res.copy_from_slice(self.take(N)?);
        Ok(res)
    }

    /// The bytes before the next zero, which is skipped.
    pub fn until_zero(&mut self) -> io::Result<&'a [u8]> {
        let len = self.data.iter().position(|b| *b == 0).ok_or(io::ErrorKind::UnexpectedEof)?;
        let res = self.take(len)?;
        self.take(1)?;
        Ok(res)
    }

    pub fn u8(&mut self) -> io::Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    pub fn u16(&mut self) -> io::Result<u16> {
        Ok(u16::from_be_bytes(self.array()?))
    }

    pub fn i32(&mut self) -> io::Result<i32> {
        Ok(i32::from_be_bytes(self.array()?))
    }

    pub fn u16_le(&mut self) -> io::Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub fn i32_le(&mut self) -> io::Result<i32> {
        Ok(i32::from_le_bytes(self.array()?))
    }

    /// Seven bits per byte, the lowest ones first.
    pub fn var_int(&mut self) -> io::Result<u32> {
        let mut value = 0;
        for shift in (0..35).step_by(7) {
            let byte = self.u8()?;
            value |= u32::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                break;
            }
        }
        Ok(value)
    }

    /// UTF-8 text after its length.
    pub fn text(&mut self) -> io::Result<&'a str> {
        let len = self.u16()?;
        std::str::from_utf8(self.take(len.into())?).map_err(|_| invalid("Invalid UTF-8"))
    }

    /// The number of items in a list. Every item needs at least `item_size` bytes, which keeps
    /// damaged data from asking for a lot of memory.
    pub fn checked_len(&self, len: i32, item_size: usize) -> io::Result<usize> {
        let len = usize::try_from(len).ok();
        len.filter(|l| l.saturating_mul(item_size) <= self.remaining()).ok_or_else(|| invalid("Invalid list length"))
    }
}
