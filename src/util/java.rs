//! Re-implementations of the Java library behaviour that affects exported data.

/// `java.util.Random`, including the extra helpers MiEx adds on top.
#[derive(Clone, Debug)]
pub struct JavaRandom {
    seed: i64,
}

const MULTIPLIER: i64 = 0x5DEECE66D;
const MASK: i64 = (1 << 48) - 1;

impl JavaRandom {
    pub fn new(seed: i64) -> Self {
        Self { seed: (seed ^ MULTIPLIER) & MASK }
    }

    pub fn set_seed(&mut self, seed: i64) {
        *self = Self::new(seed);
    }

    pub fn next(&mut self, bits: u32) -> i32 {
        self.seed = (self.seed.wrapping_mul(MULTIPLIER).wrapping_add(0xB)) & MASK;
        (self.seed >> (48 - bits)) as i32
    }

    pub fn next_int(&mut self) -> i32 {
        self.next(32)
    }

    /// Uniform in `0..bound`. Returns 0 for a bound that Java would reject.
    pub fn next_int_bound(&mut self, bound: i32) -> i32 {
        if bound <= 0 {
            return 0;
        }
        let mut r = self.next(31);
        let m = bound - 1;
        if bound & m == 0 {
            return ((bound as i64).wrapping_mul(r as i64) >> 31) as i32;
        }
        let mut u = r;
        loop {
            r = u % bound;
            if u.wrapping_sub(r).wrapping_add(m) >= 0 {
                return r;
            }
            u = self.next(31);
        }
    }

    pub fn next_int_range(&mut self, min: i32, max: i32) -> i32 {
        self.next_int_bound(max.wrapping_sub(min)).wrapping_add(min)
    }

    pub fn next_long(&mut self) -> i64 {
        ((self.next(32) as i64) << 32).wrapping_add(self.next(32) as i64)
    }

    pub fn next_unsigned_long(&mut self) -> i64 {
        ((self.next(31) as i64) << 32) | ((self.next(16) as i64) << 16) | self.next(16) as i64
    }

    pub fn next_long_bound(&mut self, bound: i64) -> i64 {
        if bound <= 0 {
            return 0;
        }
        self.next_unsigned_long() % bound
    }

    pub fn next_float(&mut self) -> f32 {
        self.next(24) as f32 / (1 << 24) as f32
    }

    pub fn next_float_range(&mut self, min: f32, max: f32) -> f32 {
        self.next_float() * (max - min) + min
    }

    pub fn next_double(&mut self) -> f64 {
        (((self.next(26) as i64) << 27) + self.next(27) as i64) as f64 * (1.0 / (1i64 << 53) as f64)
    }

    pub fn next_boolean(&mut self) -> bool {
        self.next(1) != 0
    }
}

/// `String.hashCode()`.
pub fn string_hash(s: &str) -> i32 {
    s.encode_utf16().fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(c as i32))
}

/// `Float.toString()`: always keeps a decimal point, switches to `1.0E10` style outside
/// `1e-3..1e7`.
pub fn float_to_string(v: f32) -> String {
    java_float(v as f64, format!("{v:e}"), v.is_nan())
}

/// `Double.toString()`.
pub fn double_to_string(v: f64) -> String {
    java_float(v, format!("{v:e}"), v.is_nan())
}

fn java_float(v: f64, exp_form: String, nan: bool) -> String {
    if nan {
        return "NaN".into();
    }
    if v.is_infinite() {
        return if v > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if v == 0.0 {
        return if v.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    let (mantissa, exp) = exp_form.split_once('e').unwrap_or((&exp_form, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", mantissa),
    };
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    if !(-3..7).contains(&exp) {
        let frac = if digits.len() > 1 { &digits[1..] } else { "0" };
        return format!("{sign}{}.{frac}E{exp}", &digits[..1]);
    }
    if exp < 0 {
        return format!("{sign}0.{}{digits}", "0".repeat((-exp - 1) as usize));
    }
    let int_len = exp as usize + 1;
    if digits.len() <= int_len {
        format!("{sign}{digits}{}.0", "0".repeat(int_len - digits.len()))
    } else {
        format!("{sign}{}.{}", &digits[..int_len], &digits[int_len..])
    }
}

/// `Math.round(float)`: rounds half up.
pub fn round_half_up(v: f32) -> i32 {
    (v as f64 + 0.5).floor() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_matches_java() {
        let mut r = JavaRandom::new(42);
        assert_eq!(r.next_int(), -1170105035);
        assert_eq!(r.next_int(), 234785527);
        let mut r = JavaRandom::new(0);
        assert_eq!(r.next_int_bound(10), 0);
        assert_eq!(r.next_int_bound(10), 8);
        assert_eq!(JavaRandom::new(0).next_float(), 0.73096776);
    }

    #[test]
    fn hash_and_floats_match_java() {
        assert_eq!(string_hash("minecraft:stone"), {
            let mut h = 0i32;
            for b in b"minecraft:stone" {
                h = h.wrapping_mul(31).wrapping_add(*b as i32);
            }
            h
        });
        assert_eq!(float_to_string(1.0), "1.0");
        assert_eq!(float_to_string(0.1), "0.1");
        assert_eq!(float_to_string(12345678.0), "1.2345678E7");
        assert_eq!(float_to_string(0.0001), "1.0E-4");
        assert_eq!(double_to_string(-100.25), "-100.25");
        assert_eq!(float_to_string(0.001), "0.001");
    }
}
