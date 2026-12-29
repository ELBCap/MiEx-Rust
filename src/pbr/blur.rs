//! Calculations over all pixels in an area.

use super::raster::{divide, map_rgb, premultiply, unpremultiply, zip, Boundary, Raster, Rgba, BLACK};
use std::f32::consts::E;

/// Pixels that are more transparent than this have no colour.
const TRANSPARENT: f32 = 0.000_01;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kernel {
    Box,
    Gaussian,
    Min,
    Max,
    Median,
    StandardDeviation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Round,
    Square,
}

/// A pixel in the area with its offset and weight.
#[derive(Clone, Copy)]
struct Tap {
    x: i32,
    y: i32,
    weight: f32,
}

/// The offsets of the pixels in the area, which are the same for every pixel of the image.
fn taps(radius: [f32; 2], shape: Shape, kernel: Kernel) -> Vec<Tap> {
    let [rx, ry] = radius.map(|r| r.max(0.1));
    let [width, height] = radius.map(|r| r.ceil().max(0.0) as i32);
    let mut taps = Vec::new();
    for y in -height..=height {
        for x in -width..=width {
            let (fx, fy) = (x as f32, y as f32);
            let distance = match shape {
                Shape::Round => (fx / rx).hypot(fy / ry),
                Shape::Square => (fx / rx).abs().max((fy / ry).abs()),
            };
            if distance <= 1.0 {
                taps.push(Tap { x, y, weight: weight(kernel, distance) });
            }
        }
    }
    taps
}

fn weight(kernel: Kernel, distance: f32) -> f32 {
    if kernel == Kernel::Gaussian { (-2.0 * E * distance * distance).exp() } else { 1.0 }
}

/// Blurs every pixel with those around it. The radius is in pixels.
pub fn blur(image: &Raster, kernel: Kernel, radius: [f32; 2], shape: Shape, boundary: Boundary) -> Raster {
    // An area larger than the image only repeats what it contains.
    let largest = 2.0 * image.width.max(image.height) as f32;
    let radius = radius.map(|r| r.clamp(0.0, largest));
    let taps = taps(radius, shape, kernel);
    let mut area = Vec::with_capacity(taps.len());
    Raster::from_fn(image.width, image.height, |x, y| {
        area.clear();
        area.extend(taps.iter().map(|tap| (image.pixel(x + tap.x, y + tap.y, boundary), tap.weight)));
        summarise(&mut area, kernel)
    })
}

/// The result for the whole image at once.
pub fn everything(image: &Raster, kernel: Kernel) -> Rgba {
    summarise(&mut image.pixels.iter().map(|p| (*p, 1.0)).collect::<Vec<_>>(), kernel)
}

fn summarise(area: &mut [(Rgba, f32)], kernel: Kernel) -> Rgba {
    match kernel {
        Kernel::Box | Kernel::Gaussian => {
            let (mut sum, mut total) = ([0.0; 4], 0.0);
            for (color, weight) in area.iter() {
                sum = zip(sum, premultiply(*color), |sum, v| sum + v * weight);
                total += weight;
            }
            unpremultiply(sum.map(|v| divide(v, total)))
        }
        Kernel::Min => extreme(area, f32::min),
        Kernel::Max => extreme(area, f32::max),
        Kernel::Median => median(area),
        Kernel::StandardDeviation => deviation(area),
    }
}

/// Pixels that can be seen come first. Returns how many those are.
fn partition_visible(area: &mut [(Rgba, f32)]) -> usize {
    let mut visible = 0;
    for i in 0..area.len() {
        if area[i].0[3] >= TRANSPARENT {
            area.swap(i, visible);
            visible += 1;
        }
    }
    visible
}

fn extreme(area: &[(Rgba, f32)], f: fn(f32, f32) -> f32) -> Rgba {
    let visible = area.iter().map(|(c, _)| *c).filter(|c| c[3] >= TRANSPARENT);
    let color = visible.reduce(|a, b| zip(a, b, f)).unwrap_or_default();
    let alpha = area.iter().map(|(c, _)| c[3]).reduce(f).unwrap_or_default();
    [color[0], color[1], color[2], alpha]
}

fn median(area: &mut [(Rgba, f32)]) -> Rgba {
    let visible = partition_visible(area);
    std::array::from_fn(|channel| {
        let area = if channel == 3 { &mut *area } else { &mut area[..visible] };
        if area.is_empty() {
            return 0.0;
        }
        let middle = area.len() / 2;
        area.select_nth_unstable_by(middle, |a, b| a.0[channel].total_cmp(&b.0[channel])).1 .0[channel]
    })
}

fn deviation(area: &[(Rgba, f32)]) -> Rgba {
    let visible = |c: &Rgba| c[3] > TRANSPARENT;
    let count = area.len() as f32;
    let visible_count = area.iter().filter(|(c, _)| visible(c)).count() as f32;
    let counts = [visible_count, visible_count, visible_count, count];

    let sum = |f: &dyn Fn(Rgba) -> Rgba| {
        area.iter().fold([0.0; 4], |sum, (color, _)| {
            let value = f(*color);
            let value = if visible(color) { value } else { map_rgb(value, |_| 0.0) };
            zip(sum, value, |sum, v| sum + v)
        })
    };
    // Opaque areas would have a deviation without any alpha, and compositing it would do nothing.
    // Starting at one gives it some.
    let average = zip(zip(sum(&|c| c), BLACK, |sum, start| sum + start), counts, divide);
    let squares = sum(&|c| zip(c, average, |v, average| (v - average) * (v - average)));
    zip(squares, counts, |v, count| (v / (count - 1.0).max(1.0)).sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Rgba, b: Rgba) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5)
    }

    #[test]
    fn transparent_pixels_have_no_colour() {
        let pixels = vec![[1.0; 4], [0.5, 0.5, 0.5, 1.0], [9.0, 9.0, 9.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
        let image = Raster { width: 4, height: 1, pixels };
        assert!(close(everything(&image, Kernel::Box), [0.5, 0.5, 0.5, 0.75]));
        assert!(close(everything(&image, Kernel::Median), [0.5, 0.5, 0.5, 1.0]));
        assert!(close(everything(&image, Kernel::Max), [1.0; 4]));
        assert!(close(everything(&image, Kernel::Min), [0.0; 4]));
        assert!(close(everything(&image, Kernel::StandardDeviation), [0.5, 0.5, 0.5, (1.0f32 / 3.0).sqrt()]));
    }

    #[test]
    fn blurs_the_pixels_in_the_radius() {
        let image = Raster::from_fn(5, 5, |x, y| [f32::from(u8::from((x, y) == (2, 2))), 0.0, 0.0, 1.0]);
        let round = blur(&image, Kernel::Box, [1.0; 2], Shape::Round, Boundary::Clip);
        assert!(close(round.pixel(2, 1, Boundary::Clip), [0.2, 0.0, 0.0, 1.0]));
        assert_eq!(round.pixel(1, 1, Boundary::Clip)[0], 0.0);
        let square = blur(&image, Kernel::Box, [1.0; 2], Shape::Square, Boundary::Clip);
        assert!(close(square.pixel(1, 1, Boundary::Clip), [1.0 / 9.0, 0.0, 0.0, 1.0]));
    }
}
