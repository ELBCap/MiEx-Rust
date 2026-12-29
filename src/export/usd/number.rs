//! Writes numbers without allocating. Exports consist mostly of numbers.

/// Writes an integer.
pub fn write_int(out: &mut Vec<u8>, v: i64) {
    let mut digits = [0; 20];
    let mut start = digits.len();
    let mut rest = v.unsigned_abs();
    loop {
        start -= 1;
        digits[start] = b'0' + (rest % 10) as u8;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    if v < 0 {
        out.push(b'-');
    }
    out.extend_from_slice(&digits[start..]);
}

/// Writes the shortest text that reads back as the same value, always with a decimal point. Uses
/// an exponent outside of `1e-3..1e7`.
pub fn write_float(out: &mut Vec<u8>, v: f32) {
    let abs = v.abs();
    // Most values have only a few decimals. The number of decimals is chosen so that adjacent
    // candidates are further apart than adjacent floats, which makes the result the shortest one.
    let decimals = match abs {
        a if a < 1e-3 => None,
        a if a < 512.0 => Some((4, 10_000)),
        a if a < 65536.0 => Some((2, 100)),
        a if a < 1e7 => Some((0, 1)),
        _ => None,
    };
    if let Some((decimals, scale)) = decimals {
        let scaled = (f64::from(abs) * scale as f64).round();
        if (scaled / scale as f64) as f32 == abs {
            let scaled = scaled as i64;
            if v < 0.0 {
                out.push(b'-');
            }
            write_int(out, scaled / scale);
            return write_fraction(out, scaled % scale, decimals);
        }
    }
    write_any_float(out, v);
}

fn write_fraction(out: &mut Vec<u8>, mut fraction: i64, mut decimals: usize) {
    out.push(b'.');
    while decimals > 1 && fraction % 10 == 0 {
        fraction /= 10;
        decimals -= 1;
    }
    let mut digits = [b'0'; 4];
    for i in (0..decimals).rev() {
        digits[i] = b'0' + (fraction % 10) as u8;
        fraction /= 10;
    }
    out.extend_from_slice(&digits[..decimals.max(1)]);
}

fn write_any_float(out: &mut Vec<u8>, v: f32) {
    use std::io::Write;
    if !v.is_finite() {
        let name: &[u8] = if v.is_nan() { b"nan" } else if v > 0.0 { b"inf" } else { b"-inf" };
        return out.extend_from_slice(name);
    }
    // The text is at most `-1.17549435e-38`. Writing to a buffer that is large enough cannot fail.
    let mut buffer = [0; 32];
    let mut rest = &mut buffer[..];
    let unused = write!(rest, "{:e}", v.abs()).map_or(0, |()| rest.len());
    let text = &buffer[..buffer.len() - unused];
    let exponent_at = text.iter().position(|b| *b == b'e').unwrap_or(text.len());
    let exponent: i32 = std::str::from_utf8(&text[(exponent_at + 1).min(text.len())..])
        .ok()
        .and_then(|e| e.parse().ok())
        .unwrap_or(0);
    let mut digits = [0; 32];
    let mut len = 0;
    for digit in text[..exponent_at].iter().filter(|b| **b != b'.') {
        digits[len] = *digit;
        len += 1;
    }
    let digits = &digits[..len];
    if v.is_sign_negative() {
        out.push(b'-');
    }
    let or_zero = |out: &mut Vec<u8>, digits: &[u8]| {
        out.push(b'.');
        out.extend_from_slice(if digits.is_empty() { b"0" } else { digits });
    };
    if v == 0.0 {
        out.extend_from_slice(b"0.0");
    } else if !(-3..7).contains(&exponent) {
        out.push(digits[0]);
        or_zero(out, &digits[1..]);
        out.push(b'E');
        write_int(out, exponent.into());
    } else if exponent < 0 {
        out.extend_from_slice(b"0.");
        out.extend(std::iter::repeat(b'0').take((-exponent - 1) as usize));
        out.extend_from_slice(digits);
    } else {
        let whole = exponent as usize + 1;
        out.extend_from_slice(&digits[..whole.min(len)]);
        out.extend(std::iter::repeat(b'0').take(whole.saturating_sub(len)));
        or_zero(out, &digits[whole.min(len)..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::java::float_to_string;

    fn text(v: f32) -> String {
        let mut out = Vec::new();
        write_float(&mut out, v);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn same_as_the_general_formatting() {
        let values = [
            0.0, -0.0, 1.0, -0.5, 0.1, 0.001, 0.0009, 1e7, 9_999_999.0, 511.9999, 512.01, 65535.99, 70000.5, 1e-10,
            f32::MAX, f32::MIN_POSITIVE, 0.4375, 0.003_906_25, 123_456.0, 100.0, 1e6, 0.0625, -907.4,
        ];
        for v in values {
            assert_eq!(text(v), float_to_string(v));
        }
        // A simple generator is enough to reach numbers of all kinds.
        let mut state = 1u32;
        for _ in 0..600_000 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let bits = state ^ state >> 15;
            for v in [f32::from_bits(bits), (bits % 2_000_000) as f32 / 160.0 - 5000.0, bits as f32 / 2e6] {
                if v.is_finite() {
                    assert_eq!(text(v), float_to_string(v));
                }
            }
        }
        assert_eq!(text(f32::NEG_INFINITY), "-inf");
    }

    #[test]
    fn integers() {
        let mut out = Vec::new();
        [0, -7, 1203, i64::MIN].iter().for_each(|v| write_int(&mut out, *v));
        assert_eq!(out, b"0-71203-9223372036854775808");
    }
}
