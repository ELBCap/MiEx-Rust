//! Log files: a sequence of records, split over blocks of a fixed size. The database keeps its
//! latest changes in them, and the history of its tables.

use super::super::cursor::{invalid, Cursor};
use super::{Bytes, Version};
use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

pub const BLOCK_SIZE: usize = 32 << 10;

/// The kinds of pieces that a record consists of.
pub const FULL: u8 = 1;
pub const FIRST: u8 = 2;
pub const MIDDLE: u8 = 3;
pub const LAST: u8 = 4;

const CRC_TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut value = i as u32;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 != 0 { value >> 1 ^ 0x82F6_3B78 } else { value >> 1 };
            bit += 1;
        }
        table[i] = value;
        i += 1;
    }
    table
};

/// CRC-32C, changed so that data may contain checksums itself.
pub fn checksum(data: &[u8]) -> u32 {
    let crc = !data.iter().fold(!0, |crc, b| CRC_TABLE[((crc ^ u32::from(*b)) & 0xFF) as usize] ^ crc >> 8);
    crc.rotate_right(15).wrapping_add(0xA282_EAD8)
}

/// Calls `f` for every complete record. The game can stop in the middle of writing, so anything
/// damaged is left out.
pub fn for_each_record(data: &[u8], mut f: impl FnMut(&[u8])) {
    let mut record = Vec::new();
    let mut is_open = false;
    for block in data.chunks(BLOCK_SIZE) {
        let mut input = Cursor::new(block);
        while let Some((kind, piece)) = read_piece(&mut input) {
            match kind {
                FULL => f(piece),
                FIRST => {
                    record.clear();
                    record.extend_from_slice(piece);
                }
                MIDDLE | LAST if is_open => {
                    record.extend_from_slice(piece);
                    if kind == LAST {
                        f(&record);
                    }
                }
                _ => {}
            }
            is_open = kind == FIRST || kind == MIDDLE && is_open;
        }
    }
}

/// `None` at the end of the block or when the rest of it is damaged.
fn read_piece<'a>(input: &mut Cursor<'a>) -> Option<(u8, &'a [u8])> {
    let expected = input.u32().ok()?;
    let len = input.u16().ok()?;
    // The checksum includes the kind.
    let piece = input.take(usize::from(len) + 1).ok()?;
    let (kind, data) = piece.split_first()?;
    (*kind != 0 && checksum(piece) == expected).then_some((*kind, data))
}

/// Adds the changes in a log to those of older logs.
pub(super) fn read_batches(data: Arc<Vec<u8>>, out: &mut BTreeMap<Vec<u8>, Version<Bytes>>) {
    for_each_record(&data, |record| {
        // A damaged batch keeps the changes before the damage.
        read_batch(record, out).ok();
    });
}

fn read_batch(record: &[u8], out: &mut BTreeMap<Vec<u8>, Version<Bytes>>) -> io::Result<()> {
    let mut input = Cursor::new(record);
    let first_sequence = input.u64()?;
    let count = input.u32()?;
    for i in 0..u64::from(count) {
        let is_value = match input.u8()? {
            0 => false,
            1 => true,
            _ => return Err(invalid("unknown kind of change")),
        };
        let key = input.slice()?.to_vec();
        let value = is_value.then(|| input.slice()).transpose()?.map(|value| {
            let data = Arc::new(value.to_vec());
            Bytes { range: 0..data.len(), data }
        });
        let sequence = first_sequence + i;
        if out.get(&key).map_or(true, |v| v.sequence <= sequence) {
            out.insert(key, Version { sequence, value });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::writer::LogWriter;
    use super::*;

    #[test]
    fn checksums() {
        // From the specification of CRC-32C.
        let crc = |data: &[u8]| checksum(data).wrapping_sub(0xA282_EAD8).rotate_left(15);
        assert_eq!(crc(&[0; 32]), 0x8A91_36AA);
        assert_eq!(crc(b"123456789"), 0xE306_9283);
    }

    #[test]
    fn records_can_span_blocks_and_be_cut_off() {
        let records: Vec<Vec<u8>> = [10, BLOCK_SIZE - 20, 0, 100_000, 5].iter().map(|n| vec![*n as u8; *n]).collect();
        let mut writer = LogWriter::default();
        records.iter().for_each(|r| writer.add(r));
        let read = |data: &[u8]| {
            let mut res = Vec::new();
            for_each_record(data, |r| res.push(r.to_vec()));
            res
        };
        assert_eq!(read(&writer.data), records);
        assert_eq!(read(&writer.data[..writer.data.len() - 20]), records[..3]);
    }
}
