//! Little-endian streams for the `.miex` files between exporting and converting.

use std::io::{self, Read, Write};

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Adds typed writes to any [`Write`]. Wrap files in a `BufWriter` first.
pub trait BinaryWrite: Write {
    fn put_u8(&mut self, v: u8) -> io::Result<()> {
        self.write_all(&[v])
    }

    fn put_bool(&mut self, v: bool) -> io::Result<()> {
        self.put_u8(v.into())
    }

    fn put_u16(&mut self, v: u16) -> io::Result<()> {
        self.write_all(&v.to_le_bytes())
    }

    fn put_i32(&mut self, v: i32) -> io::Result<()> {
        self.write_all(&v.to_le_bytes())
    }

    fn put_i64(&mut self, v: i64) -> io::Result<()> {
        self.write_all(&v.to_le_bytes())
    }

    fn put_f32(&mut self, v: f32) -> io::Result<()> {
        self.write_all(&v.to_le_bytes())
    }

    fn put_f64(&mut self, v: f64) -> io::Result<()> {
        self.write_all(&v.to_le_bytes())
    }

    /// The number of items in the list that follows.
    fn put_len(&mut self, len: usize) -> io::Result<()> {
        self.put_i32(i32::try_from(len).map_err(|_| invalid("list is too long"))?)
    }

    fn put_str(&mut self, v: &str) -> io::Result<()> {
        self.put_u16(u16::try_from(v.len()).map_err(|_| invalid("string is too long"))?)?;
        self.write_all(v.as_bytes())
    }

    fn put_strs<S: AsRef<str>>(&mut self, items: &[S]) -> io::Result<()> {
        self.put_len(items.len())?;
        items.iter().try_for_each(|s| self.put_str(s.as_ref()))
    }

    /// The values without their number.
    fn put_i32s(&mut self, values: &[i32]) -> io::Result<()> {
        values.iter().try_for_each(|v| self.put_i32(*v))
    }

    /// The values without their number.
    fn put_f32s(&mut self, values: &[f32]) -> io::Result<()> {
        values.iter().try_for_each(|v| self.put_f32(*v))
    }
}

impl<W: Write + ?Sized> BinaryWrite for W {}

/// Adds typed reads to any [`Read`]. Wrap files in a `BufReader` first.
pub trait BinaryRead: Read {
    fn array<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let mut bytes = [0; N];
        self.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    fn get_u8(&mut self) -> io::Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    fn get_bool(&mut self) -> io::Result<bool> {
        Ok(self.get_u8()? != 0)
    }

    fn get_u16(&mut self) -> io::Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    fn get_i32(&mut self) -> io::Result<i32> {
        Ok(i32::from_le_bytes(self.array()?))
    }

    fn get_i64(&mut self) -> io::Result<i64> {
        Ok(i64::from_le_bytes(self.array()?))
    }

    fn get_f32(&mut self) -> io::Result<f32> {
        Ok(f32::from_le_bytes(self.array()?))
    }

    fn get_f64(&mut self) -> io::Result<f64> {
        Ok(f64::from_le_bytes(self.array()?))
    }

    fn get_len(&mut self) -> io::Result<usize> {
        usize::try_from(self.get_i32()?).map_err(|_| invalid("negative length"))
    }

    fn get_str(&mut self) -> io::Result<String> {
        let mut bytes = vec![0; usize::from(self.get_u16()?)];
        self.read_exact(&mut bytes)?;
        Ok(String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
    }

    /// A list written with a preceding length.
    fn get_list<T>(&mut self, mut read: impl FnMut(&mut Self) -> io::Result<T>) -> io::Result<Vec<T>> {
        let len = self.get_len()?;
        // The length may be garbage, so do not trust it with memory.
        let mut res = Vec::with_capacity(len.min(1 << 16));
        for _ in 0..len {
            res.push(read(self)?);
        }
        Ok(res)
    }

    fn get_strs(&mut self) -> io::Result<Vec<String>> {
        self.get_list(Self::get_str)
    }
}

impl<R: Read + ?Sized> BinaryRead for R {}
