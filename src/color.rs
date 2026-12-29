//! Linear colours in the configured render gamut.

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Gamut {
    Srgb,
    AcesCg,
    LoocSg2,
}

impl Gamut {
    pub fn from_name(name: &str) -> Option<Gamut> {
        [Gamut::Srgb, Gamut::AcesCg, Gamut::LoocSg2].into_iter().find(|g| g.name().eq_ignore_ascii_case(name))
    }

    pub fn name(self) -> &'static str {
        match self {
            Gamut::Srgb => "sRGB",
            Gamut::AcesCg => "ACEScg",
            Gamut::LoocSg2 => "LOOCSG2",
        }
    }

    /// Rows of the matrix that converts linear sRGB to this gamut.
    pub fn matrix(self) -> [[f32; 3]; 3] {
        match self {
            Gamut::Srgb => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            Gamut::AcesCg => [[0.6131, 0.3395, 0.0474], [0.0702, 0.9164, 0.0134], [0.0206, 0.1096, 0.8698]],
            Gamut::LoocSg2 => [
                [0.634_533_54, 0.329_776_34, 0.035_690_116],
                [0.065_059_175, 0.900_002_26, 0.034_938_57],
                [0.016_500_176, 0.089_410_02, 0.894_089_8],
            ],
        }
    }
}

static GAMUT: AtomicU8 = AtomicU8::new(Gamut::AcesCg as u8);

/// The gamut is a user preference that applies to the whole process.
pub fn set_gamut(gamut: Gamut) {
    GAMUT.store(gamut as u8, Ordering::Relaxed);
}

pub fn gamut() -> Gamut {
    match GAMUT.load(Ordering::Relaxed) {
        0 => Gamut::Srgb,
        2 => Gamut::LoocSg2,
        _ => Gamut::AcesCg,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const WHITE: Color = Color::rgb(1.0, 1.0, 1.0);

    pub const fn rgb(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// Decodes an opaque `0xRRGGBB` sRGB colour into the render gamut.
    pub fn from_rgb(rgb: i32) -> Self {
        Self::decode(rgb, false, true)
    }

    pub fn decode(argb: i32, has_alpha: bool, to_render_gamut: bool) -> Self {
        let channel = |shift: i32| (((argb >> shift) & 0xFF) as f32 / 255.0).powf(2.2);
        let c = [channel(16), channel(8), channel(0)];
        let [r, g, b] = if to_render_gamut {
            gamut().matrix().map(|m| c[0] * m[0] + c[1] * m[1] + c[2] * m[2])
        } else {
            c
        };
        let a = if has_alpha { ((argb >> 24) & 0xFF) as f32 / 255.0 } else { 1.0 };
        Self { r, g, b, a }
    }

    /// Encodes with a 2.2 gamma to `0xAARRGGBB`.
    pub fn to_argb(self) -> i32 {
        let channel = |v: f32| (v.max(0.0).powf(1.0 / 2.2) * 255.0) as i32 & 0xFF;
        ((self.a * 255.0) as i32) << 24 | channel(self.r) << 16 | channel(self.g) << 8 | channel(self.b)
    }

    /// Converts from the render gamut to linear sRGB, for showing the colour on screen.
    pub fn to_linear_srgb(self) -> [f32; 3] {
        let [a, b, c] = gamut().matrix();
        let cross = |a: [f32; 3], b: [f32; 3]| {
            [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
        };
        // The columns of the inverse, times the determinant.
        let columns = [cross(b, c), cross(c, a), cross(a, b)];
        let determinant: f32 = (0..3).map(|i| a[i] * columns[0][i]).sum();
        std::array::from_fn(|i| {
            (columns[0][i] * self.r + columns[1][i] * self.g + columns[2][i] * self.b) / determinant
        })
    }

    pub fn add(&mut self, o: Color) {
        self.r += o.r;
        self.g += o.g;
        self.b += o.b;
        self.a = 1.0 - (1.0 - self.a) * (1.0 - o.a);
    }

    pub fn add_weighted(&mut self, o: Color, weight: f32) {
        self.r += o.r * weight;
        self.g += o.g * weight;
        self.b += o.b * weight;
    }

    pub fn mult(&mut self, o: Color) {
        self.r *= o.r;
        self.g *= o.g;
        self.b *= o.b;
        self.a *= o.a;
    }

    pub fn scale(&mut self, v: f32) {
        self.r *= v;
        self.g *= v;
        self.b *= v;
        self.a *= v;
    }

    pub fn composite(&mut self, o: Color) {
        let inv = 1.0 - o.a;
        self.r = self.r * inv + o.r * o.a;
        self.g = self.g * inv + o.g * o.a;
        self.b = self.b * inv + o.b * o.a;
        self.a = 1.0 - (1.0 - self.a) * inv;
    }

    pub fn pow(&mut self, v: f32) {
        self.r = self.r.powf(v);
        self.g = self.g.powf(v);
        self.b = self.b.powf(v);
    }

    pub fn lerp(self, o: Color, t: f32) -> Color {
        let f = |a: f32, b: f32| a * (1.0 - t) + b * t;
        Color::rgba(f(self.r, o.r), f(self.g, o.g), f(self.b, o.b), f(self.a, o.a))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_back_to_srgb() {
        let expected = Color::decode(0x3F76E4, false, false);
        let [r, g, b] = Color::from_rgb(0x3F76E4).to_linear_srgb();
        for (a, b) in [(r, expected.r), (g, expected.g), (b, expected.b)] {
            assert!((a - b).abs() < 1e-3, "{a} {b}");
        }
    }
}
