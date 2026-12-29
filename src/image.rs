//! Reading and writing textures.

use image::{DynamicImage, ImageFormat, ImageReader, Rgba32FImage, RgbaImage};
use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::path::Path;

/// 8 bits per channel, in sRGB.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[u8; 4]>,
}

/// Linear values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FloatImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[f32; 4]>,
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

fn decode(path: &Path) -> io::Result<DynamicImage> {
    let mut reader = ImageReader::new(BufReader::new(File::open(path)?)).with_guessed_format()?;
    // Targa files have no signature.
    if reader.format().is_none() {
        reader.set_format(ImageFormat::from_path(path).map_err(invalid)?);
    }
    reader.decode().map_err(invalid)
}

pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

pub fn linear_to_srgb(v: f32) -> f32 {
    if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

impl Image {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height, pixels: vec![[0; 4]; width as usize * height as usize] }
    }

    pub fn read(path: &Path) -> io::Result<Self> {
        let image = decode(path)?;
        if let DynamicImage::ImageRgba32F(_) | DynamicImage::ImageRgb32F(_) = image {
            let image = image.into_rgba32f();
            let encode = |p: &[f32]| {
                let c = |v: f32| (linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0 + 0.5) as u8;
                [c(p[0]), c(p[1]), c(p[2]), (p[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8]
            };
            let (width, height) = image.dimensions();
            return Ok(Self { width, height, pixels: image.as_raw().chunks_exact(4).map(encode).collect() });
        }
        let image = image.into_rgba8();
        let (width, height) = image.dimensions();
        let pixels = image.as_raw().chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]).collect();
        Ok(Self { width, height, pixels })
    }

    #[inline]
    pub fn get(&self, x: u32, y: u32) -> [u8; 4] {
        self.pixels[(y * self.width + x) as usize]
    }

    #[inline]
    pub fn set(&mut self, x: u32, y: u32, pixel: [u8; 4]) {
        self.pixels[(y * self.width + x) as usize] = pixel;
    }

    /// The pixel as `0xAARRGGBB`.
    pub fn argb(&self, x: u32, y: u32) -> i32 {
        let [r, g, b, a] = self.get(x, y);
        i32::from_be_bytes([a, r, g, b])
    }

    /// The format depends on the extension of the file.
    pub fn write(&self, path: &Path) -> io::Result<()> {
        if is_exr(path) {
            return self.to_float().write(path);
        }
        let bytes = self.pixels.as_flattened().to_vec();
        let image = RgbaImage::from_raw(self.width, self.height, bytes).ok_or_else(|| invalid("Wrong image size"))?;
        save(DynamicImage::ImageRgba8(image), path)
    }

    pub fn to_float(&self) -> FloatImage {
        let decode = |p: &[u8; 4]| {
            let c = |v: u8| srgb_to_linear(f32::from(v) / 255.0);
            [c(p[0]), c(p[1]), c(p[2]), f32::from(p[3]) / 255.0]
        };
        FloatImage { width: self.width, height: self.height, pixels: self.pixels.iter().map(decode).collect() }
    }
}

impl FloatImage {
    pub fn read(path: &Path) -> io::Result<Self> {
        if !is_exr(path) {
            return Image::read(path).map(|i| i.to_float());
        }
        let image = decode(path)?.into_rgba32f();
        let (width, height) = image.dimensions();
        let pixels = image.as_raw().chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]).collect();
        Ok(Self { width, height, pixels })
    }

    pub fn write(&self, path: &Path) -> io::Result<()> {
        let values = self.pixels.as_flattened().to_vec();
        let image = Rgba32FImage::from_raw(self.width, self.height, values).ok_or_else(|| invalid("Wrong image size"))?;
        save(DynamicImage::ImageRgba32F(image), path)
    }
}

fn is_exr(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exr"))
}

fn save(image: DynamicImage, path: &Path) -> io::Result<()> {
    let format = ImageFormat::from_path(path).map_err(invalid)?;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut file = BufWriter::new(File::create(path)?);
    image.write_to(&mut file, format).map_err(invalid)
}

/// What the exporter needs to know about a texture without keeping its pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextureInfo {
    pub width: u32,
    pub height: u32,
    /// Some pixel is not opaque.
    pub has_alpha: bool,
    /// Has transparent pixels, and all others are opaque.
    pub has_cutout: bool,
    /// The average of all visible pixels as `0xFFRRGGBB`.
    pub average: i32,
}

impl TextureInfo {
    pub fn of(image: &Image) -> Self {
        let (mut sum, mut visible) = ([0u64; 3], 0u64);
        let (mut has_alpha, mut translucent) = (false, false);
        for [r, g, b, a] in &image.pixels {
            has_alpha |= *a < 255;
            translucent |= (1..255).contains(a);
            if *a > 0 {
                visible += 1;
                for (sum, c) in sum.iter_mut().zip([r, g, b]) {
                    *sum += u64::from(*c);
                }
            }
        }
        let [r, g, b] = sum.map(|s| (s / visible.max(1)) as u8);
        Self {
            width: image.width,
            height: image.height,
            has_alpha,
            has_cutout: has_alpha && !translucent,
            average: i32::from_be_bytes([255, r, g, b]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarises_textures() {
        let mut image = Image::new(2, 1);
        image.set(0, 0, [10, 20, 30, 255]);
        let info = TextureInfo::of(&image);
        assert!(info.has_alpha && info.has_cutout);
        assert_eq!(info.average as u32, 0xFF0A_141E);
        image.set(1, 0, [30, 20, 10, 128]);
        assert!(!TextureInfo::of(&image).has_cutout);
    }
}
