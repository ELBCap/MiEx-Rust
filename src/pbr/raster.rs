//! Images with floating point colours, and how to sample them.

use crate::image::{FloatImage, Image};
use std::io;
use std::path::Path;

/// Red, green, blue and alpha. The colour is not multiplied by the alpha.
pub type Rgba = [f32; 4];

pub const BLACK: Rgba = [0.0, 0.0, 0.0, 1.0];

pub const GAMMA: f32 = 2.2;

/// An image of one pixel stands for a constant colour.
#[derive(Clone, Debug, PartialEq)]
pub struct Raster {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Rgba>,
}

/// What lies outside of an image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Boundary {
    Empty,
    Clip,
    Repeat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interpolation {
    Nearest,
    Linear,
    Cubic,
}

#[derive(Clone, Copy, Debug)]
pub struct Sampling {
    pub interpolation: Interpolation,
    pub boundary: Boundary,
}

pub fn zip(a: Rgba, b: Rgba, f: impl Fn(f32, f32) -> f32) -> Rgba {
    std::array::from_fn(|i| f(a[i], b[i]))
}

pub fn lerp(a: Rgba, b: Rgba, t: f32) -> Rgba {
    zip(a, b, |a, b| a * (1.0 - t) + b * t)
}

/// Divides, but leaves the value alone when the divisor is about zero.
pub fn divide(a: f32, b: f32) -> f32 {
    if b.abs() > 0.000_000_1 { a / b } else { a }
}

pub fn pow(a: f32, b: f32) -> f32 {
    f64::from(a).powf(f64::from(b)) as f32
}

/// Changes the colour and keeps the alpha.
pub fn map_rgb([r, g, b, a]: Rgba, f: impl Fn(f32) -> f32) -> Rgba {
    [f(r), f(g), f(b), a]
}

pub fn premultiply(c: Rgba) -> Rgba {
    map_rgb(c, |v| v * c[3])
}

pub fn unpremultiply(c: Rgba) -> Rgba {
    if c[3].abs() > 0.000_001 { map_rgb(c, |v| v / c[3]) } else { c }
}

fn is_float(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exr"))
}

impl Boundary {
    fn index(self, i: i32, len: usize) -> Option<usize> {
        match self {
            Self::Empty => usize::try_from(i).ok().filter(|i| *i < len),
            Self::Clip => Some(usize::try_from(i).unwrap_or(0).min(len - 1)),
            Self::Repeat => Some(i64::from(i).rem_euclid(len as i64) as usize),
        }
    }
}

/// How much the four values around a position count in a cubic interpolation.
fn cubic_weights(t: f32) -> [f32; 4] {
    let (t2, t3) = (t * t, t * t * t);
    let (from, to) = (2.0 * t3 - 3.0 * t2 + 1.0, -2.0 * t3 + 3.0 * t2);
    // The slopes at both ends are the differences to the outer values.
    let (slope_from, slope_to) = (t3 - 2.0 * t2 + t, t3 - t2);
    [-slope_from, from + slope_from, to - slope_to, slope_to]
}

impl Raster {
    pub fn constant(color: Rgba) -> Self {
        Self { width: 1, height: 1, pixels: vec![color] }
    }

    pub fn is_constant(&self) -> bool {
        self.pixels.len() == 1
    }

    /// The pixel in the top left corner.
    pub fn first(&self) -> Rgba {
        self.pixels.first().copied().unwrap_or_default()
    }

    pub fn map(&self, f: impl Fn(Rgba) -> Rgba) -> Self {
        Self { width: self.width, height: self.height, pixels: self.pixels.iter().map(|p| f(*p)).collect() }
    }

    /// Creates an image from a function of the pixel position.
    pub fn from_fn(width: usize, height: usize, mut f: impl FnMut(i32, i32) -> Rgba) -> Self {
        let mut pixels = Vec::with_capacity(width * height);
        for y in 0..height as i32 {
            pixels.extend((0..width as i32).map(|x| f(x, y)));
        }
        Self { width, height, pixels }
    }

    /// The value of a pixel exactly at its centre. Interpolating takes the colour away from
    /// transparent pixels.
    fn at_center(&self, index: usize, interpolation: Interpolation) -> Rgba {
        let color = self.pixels[if self.is_constant() { 0 } else { index }];
        if interpolation == Interpolation::Nearest { color } else { unpremultiply(premultiply(color)) }
    }

    pub fn pixel(&self, x: i32, y: i32, boundary: Boundary) -> Rgba {
        if self.is_constant() {
            return self.pixels[0];
        }
        match (boundary.index(x, self.width), boundary.index(y, self.height)) {
            (Some(x), Some(y)) => self.pixels[y * self.width + x],
            _ => [0.0; 4],
        }
    }

    /// Samples at a position in pixels. The centres of the pixels are at 0.5.
    pub fn sample(&self, x: f32, y: f32, sampling: Sampling) -> Rgba {
        let Sampling { interpolation, boundary } = sampling;
        if self.is_constant() {
            return self.at_center(0, interpolation);
        }
        if interpolation == Interpolation::Nearest {
            return self.pixel(x.floor() as i32, y.floor() as i32, boundary);
        }
        let (x, y) = (x - 0.5, y - 0.5);
        let (left, top) = (x.floor(), y.floor());
        let (tx, ty) = (x - left, y - top);
        let at = |dx: i32, dy: i32| {
            premultiply(self.pixel((left as i32).saturating_add(dx), (top as i32).saturating_add(dy), boundary))
        };
        unpremultiply(if interpolation == Interpolation::Linear {
            lerp(lerp(at(0, 0), at(1, 0), tx), lerp(at(0, 1), at(1, 1), tx), ty)
        } else {
            let (columns, rows) = (cubic_weights(tx), cubic_weights(ty));
            let mut sum = [0.0; 4];
            for (row, dy) in rows.iter().zip(-1..) {
                for (column, dx) in columns.iter().zip(-1..) {
                    sum = zip(sum, at(dx, dy), |sum, v| sum + v * row * column);
                }
            }
            sum
        })
    }

    /// Calculates every pixel from the pixels at the same place in other images. The first `sized`
    /// images decide the size of the result, and all are stretched to it.
    pub fn combine<const N: usize>(
        images: [&Raster; N],
        sized: usize,
        sampling: Sampling,
        f: impl Fn([Rgba; N]) -> Rgba,
    ) -> Self {
        let size = |get: fn(&Raster) -> usize| images[..sized].iter().map(|i| get(i)).max().unwrap_or(1);
        let (width, height) = (size(|i| i.width), size(|i| i.height));
        if images.iter().all(|i| i.is_constant() || (i.width, i.height) == (width, height)) {
            // No pixel falls between the pixels of an image.
            let calculate = |i: usize| f(images.map(|image| image.at_center(i, sampling.interpolation)));
            return Self { width, height, pixels: (0..width * height).map(calculate).collect() };
        }
        let scaled = |i: i32, from: usize, to: usize| (i as f32 + 0.5) / from as f32 * to as f32;
        Self::from_fn(width, height, |x, y| {
            f(images.map(|i| i.sample(scaled(x, width, i.width), scaled(y, height, i.height), sampling)))
        })
    }

    /// Only 8 bit images can be linearised. Images with floating point values are linear.
    pub fn read(path: &Path, linearise: bool) -> io::Result<Self> {
        let (width, height, pixels) = if is_float(path) {
            let image = FloatImage::read(path)?;
            (image.width, image.height, image.pixels)
        } else {
            let image = Image::read(path)?;
            let decode = |p: &[u8; 4]| {
                let color = p.map(|v| f32::from(v) / 255.0);
                if linearise { map_rgb(color, |v| pow(v, GAMMA)) } else { color }
            };
            (image.width, image.height, image.pixels.iter().map(decode).collect())
        };
        if pixels.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the image is empty"));
        }
        Ok(Self { width: width as usize, height: height as usize, pixels })
    }

    /// The format depends on the extension of the file. Creates missing folders.
    pub fn write(&self, path: &Path) -> io::Result<()> {
        let (width, height) = (self.width as u32, self.height as u32);
        if is_float(path) {
            return FloatImage { width, height, pixels: self.pixels.clone() }.write(path);
        }
        let encode = |p: &Rgba| p.map(|v| (v * 255.0 + 0.5) as u8);
        Image { width, height, pixels: self.pixels.iter().map(encode).collect() }.write(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient() -> Raster {
        Raster::from_fn(4, 4, |x, y| [x as f32, y as f32, 0.0, 1.0])
    }

    #[test]
    fn boundaries() {
        let image = gradient();
        assert_eq!(image.pixel(-1, 0, Boundary::Repeat)[0], 3.0);
        assert_eq!(image.pixel(-9, 0, Boundary::Clip)[0], 0.0);
        assert_eq!(image.pixel(0, 4, Boundary::Empty), [0.0; 4]);
        assert_eq!(Raster::constant(BLACK).pixel(5, 5, Boundary::Empty), BLACK);
    }

    #[test]
    fn interpolation_reproduces_gradients() {
        for interpolation in [Interpolation::Linear, Interpolation::Cubic] {
            let sampling = Sampling { interpolation, boundary: Boundary::Clip };
            let [x, y, _, a] = gradient().sample(2.0, 1.75, sampling);
            assert!((x - 1.5).abs() < 1e-5 && (y - 1.25).abs() < 0.1 && (a - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn combining_stretches_smaller_images() {
        let sampling = Sampling { interpolation: Interpolation::Nearest, boundary: Boundary::Repeat };
        let small = Raster::from_fn(2, 1, |x, _| [x as f32; 4]);
        let result = Raster::combine([&small, &gradient()], 2, sampling, |[a, b]| zip(a, b, |a, b| a * 10.0 + b));
        assert_eq!((result.width, result.height), (4, 4));
        assert_eq!(result.pixels.iter().take(4).map(|p| p[0]).collect::<Vec<_>>(), [0.0, 1.0, 12.0, 13.0]);
    }
}
