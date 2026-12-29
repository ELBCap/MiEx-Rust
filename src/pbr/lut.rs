//! Lookup tables that change colours, from `.cube`, `.spi1d` and `.spi3d` files.

use std::path::Path;

/// The file extensions of the supported formats.
pub const EXTENSIONS: [&str; 3] = [".cube", ".spi1d", ".spi3d"];

const MAX_SIZE_1D: usize = 1 << 20;
const MAX_SIZE_3D: usize = 256;

type Rgb = [f32; 3];

#[derive(Debug)]
enum Table {
    /// Each channel is looked up on its own.
    Curves(Vec<Rgb>),
    /// Red changes fastest. The starts are some positions and their colours, from all over the
    /// cube, from which the search for a colour begins.
    Cube { size: usize, colors: Vec<Rgb>, starts: Vec<(Rgb, Rgb)> },
}

#[derive(Debug)]
pub struct Lut {
    /// The colours that the first and the last entries stand for.
    min: Rgb,
    max: Rgb,
    table: Table,
}

fn dot(a: Rgb, b: Rgb) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Rgb, b: Rgb) -> Rgb {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn zip(a: Rgb, b: Rgb, f: impl Fn(f32, f32) -> f32) -> Rgb {
    std::array::from_fn(|i| f(a[i], b[i]))
}

fn sub(a: Rgb, b: Rgb) -> Rgb {
    zip(a, b, |a, b| a - b)
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    zip(a, b, |a, b| a * (1.0 - t) + b * t)
}

/// The entry before a position and how far the position is towards the next one.
fn split(position: f32, len: usize) -> (usize, f32) {
    let index = (position as usize).min(len.saturating_sub(2));
    (index, position - index as f32)
}

/// Interpolates inside a cube. Also returns how the colour changes along each axis.
fn sample_cube(colors: &[Rgb], size: usize, position: Rgb) -> (Rgb, [Rgb; 3]) {
    let [(r, tr), (g, tg), (b, tb)] = position.map(|p| split(p, size));
    let at = |dr: usize, dg: usize, db: usize| colors[(r + dr) + ((g + dg) + (b + db) * size) * size];
    // Indices are green, then blue.
    let low = [[at(0, 0, 0), at(0, 0, 1)], [at(0, 1, 0), at(0, 1, 1)]];
    let high = [[at(1, 0, 0), at(1, 0, 1)], [at(1, 1, 0), at(1, 1, 1)]];
    let face = |c: [[Rgb; 2]; 2]| mix(mix(c[0][0], c[0][1], tb), mix(c[1][0], c[1][1], tb), tg);
    let (from, to) = (face(low), face(high));
    let edge = |dg: usize, db: usize| mix(low[dg][db], high[dg][db], tr);
    let slope_g = sub(mix(edge(1, 0), edge(1, 1), tb), mix(edge(0, 0), edge(0, 1), tb));
    let slope_b = sub(mix(edge(0, 1), edge(1, 1), tg), mix(edge(0, 0), edge(1, 0), tg));
    (mix(from, to, tr), [sub(to, from), slope_g, slope_b])
}

/// Searches for the position with a colour, or the closest one, with damped least squares.
fn find_in_cube(colors: &[Rgb], size: usize, starts: &[(Rgb, Rgb)], color: Rgb) -> Rgb {
    let distance = |c: Rgb| {
        let d = sub(color, c);
        dot(d, d)
    };
    let start = starts.iter().min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)));
    let mut position = start.map_or([0.0; 3], |(position, _)| *position);
    let (mut found, mut slopes) = sample_cube(colors, size, position);
    let mut damping = 1e-6;
    for _ in 0..60 {
        let missing = sub(color, found);
        let mut rows: [Rgb; 3] = std::array::from_fn(|i| std::array::from_fn(|j| dot(slopes[i], slopes[j])));
        (0..3).for_each(|i| rows[i][i] += damping);
        let target = slopes.map(|slope| dot(slope, missing));
        // The matrix is symmetric, so its rows are also its columns.
        let determinant = dot(rows[0], cross(rows[1], rows[2]));
        if determinant == 0.0 || dot(missing, missing) < 1e-14 {
            break;
        }
        let step = [
            dot(target, cross(rows[1], rows[2])) / determinant,
            dot(rows[0], cross(target, rows[2])) / determinant,
            dot(rows[0], cross(rows[1], target)) / determinant,
        ];
        let next = zip(position, step, |p, s| (p + s).clamp(0.0, (size - 1) as f32));
        let (next_found, next_slopes) = sample_cube(colors, size, next);
        if distance(next_found) < distance(found) {
            (position, found, slopes) = (next, next_found, next_slopes);
            damping *= 0.1;
        } else if damping > 1e6 {
            break;
        } else {
            damping *= 10.0;
        }
    }
    position
}

/// The position of a value in a curve that only rises or only falls.
fn find_in_curve(curve: &[Rgb], channel: usize, value: f32) -> f32 {
    let at = |i: usize| curve[i][channel];
    let rises = at(curve.len() - 1) >= at(0);
    let next = curve.partition_point(|c| if rises { c[channel] < value } else { c[channel] > value });
    let next = next.clamp(1, curve.len() - 1);
    let (from, to) = (at(next - 1), at(next));
    let t = if from == to { 0.0 } else { ((value - from) / (to - from)).clamp(0.0, 1.0) };
    (next - 1) as f32 + t
}

impl Lut {
    pub fn read(path: &Path) -> Result<Self, String> {
        let text = std::fs::read(path).map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&text);
        match path.extension().map(|e| e.to_string_lossy().to_lowercase()).as_deref() {
            Some("cube") => Self::parse_cube(&text),
            Some("spi1d") => Self::parse_spi1d(&text),
            Some("spi3d") => Self::parse_spi3d(&text),
            _ => Err("unknown format of a lookup table".to_owned()),
        }
    }

    fn new(min: Rgb, max: Rgb, size: usize, is_cube: bool, entries: Vec<Rgb>) -> Result<Self, String> {
        let (limit, expected) = if is_cube { (MAX_SIZE_3D, size.pow(3)) } else { (MAX_SIZE_1D, size) };
        if size < 2 || size > limit {
            return Err(format!("the size {size} is not supported"));
        }
        if entries.len() != expected {
            return Err(format!("it has {} entries instead of {expected}", entries.len()));
        }
        let table = if is_cube {
            let step = (size / 8).max(1);
            let axis = || (0..size).step_by(step);
            let positions = axis().flat_map(|b| axis().flat_map(move |g| axis().map(move |r| [r, g, b])));
            let starts = positions.map(|[r, g, b]| ([r, g, b].map(|v| v as f32), entries[r + (g + b * size) * size]));
            Table::Cube { size, starts: starts.collect(), colors: entries }
        } else {
            Table::Curves(entries)
        };
        Ok(Self { min, max, table })
    }

    fn parse_cube(text: &str) -> Result<Self, String> {
        let (mut min, mut max) = ([0.0; 3], [1.0; 3]);
        let (mut size, mut is_cube) = (0, false);
        let mut entries = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            let (keyword, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            match keyword {
                "LUT_1D_SIZE" | "LUT_3D_SIZE" => {
                    size = parse_size(rest)?;
                    is_cube = keyword == "LUT_3D_SIZE";
                }
                "LUT_1D_INPUT_RANGE" | "LUT_3D_INPUT_RANGE" => {
                    if let [from, to, ..] = numbers(rest)[..] {
                        (min, max) = ([from; 3], [to; 3]);
                    }
                }
                "DOMAIN_MIN" => min = color(rest).unwrap_or(min),
                "DOMAIN_MAX" => max = color(rest).unwrap_or(max),
                _ => entries.extend(color(line)),
            }
        }
        Self::new(min, max, size, is_cube, entries)
    }

    fn parse_spi1d(text: &str) -> Result<Self, String> {
        let (mut min, mut max, mut size) = (0.0, 1.0, 0);
        let mut entries = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            let (keyword, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            match keyword.to_lowercase().as_str() {
                "from" => {
                    if let [from, to, ..] = numbers(rest)[..] {
                        (min, max) = (from, to);
                    }
                }
                "length" => size = parse_size(rest)?,
                _ => entries.extend(color(line)),
            }
        }
        Self::new([min; 3], [max; 3], size, false, entries)
    }

    fn parse_spi3d(text: &str) -> Result<Self, String> {
        // The first two lines are a title and the numbers of channels.
        let mut lines = text.lines().map(numbers).skip(1).filter(|line| line.len() >= 3);
        let size = lines.next().map_or(0, |sizes| sizes[0] as usize);
        if size > MAX_SIZE_3D {
            return Err(format!("the size {size} is not supported"));
        }
        let mut entries = vec![None; size.pow(3)];
        for line in lines {
            let [r, g, b, red, green, blue, ..] = line[..] else { continue };
            let [r, g, b] = [r, g, b].map(|v| v as usize);
            if r.max(g).max(b) >= size {
                return Err("an entry is outside of the table".to_owned());
            }
            entries[r + (g + b * size) * size] = Some([red, green, blue]);
        }
        Self::new([0.0; 3], [1.0; 3], size, true, entries.into_iter().flatten().collect())
    }

    fn len(&self) -> usize {
        match &self.table {
            Table::Curves(curves) => curves.len(),
            Table::Cube { size, .. } => *size,
        }
    }

    pub fn apply(&self, color: Rgb) -> Rgb {
        let last = (self.len() - 1) as f32;
        let position: Rgb = std::array::from_fn(|i| {
            ((color[i] - self.min[i]) / (self.max[i] - self.min[i])).clamp(0.0, 1.0) * last
        });
        // The conversion of a position that is not a number to an index gives the first entry.
        let position = position.map(|p| if p.is_nan() { 0.0 } else { p });
        match &self.table {
            Table::Curves(curves) => std::array::from_fn(|i| {
                let (index, t) = split(position[i], curves.len());
                curves[index][i] * (1.0 - t) + curves[index + 1][i] * t
            }),
            Table::Cube { size, colors, .. } => sample_cube(colors, *size, position).0,
        }
    }

    /// The colour that [`Lut::apply`] turns into the given one, or into the closest one possible.
    pub fn apply_inverse(&self, color: Rgb) -> Rgb {
        let position = match &self.table {
            Table::Curves(curves) => std::array::from_fn(|i| find_in_curve(curves, i, color[i])),
            Table::Cube { size, colors, starts } => find_in_cube(colors, *size, starts, color),
        };
        let last = (self.len() - 1) as f32;
        std::array::from_fn(|i| self.min[i] + (self.max[i] - self.min[i]) * position[i] / last)
    }
}

fn parse_size(text: &str) -> Result<usize, String> {
    text.trim().parse().map_err(|_| format!("the size \"{}\" is not a number", text.trim()))
}

/// The numbers at the start of a line.
fn numbers(line: &str) -> Vec<f32> {
    line.split_whitespace().map_while(|v| v.parse().ok()).collect()
}

/// A line with one number for all channels or with three numbers.
fn color(line: &str) -> Option<Rgb> {
    match numbers(line)[..] {
        [] => None,
        [r, g, b, ..] => Some([r, g, b]),
        [v, ..] => Some([v; 3]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Rgb, b: Rgb) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3)
    }

    /// Mixes the channels and applies a curve.
    fn cube() -> Lut {
        let mut text = String::from("TITLE \"1 test\"\n# comment\nLUT_3D_SIZE 9\nLUT_3D_INPUT_RANGE 0.0 1.0\n");
        for i in 0..9 * 9 * 9 {
            let [r, g, b] = [i % 9, i / 9 % 9, i / 81].map(|v| (v as f32 / 8.0).powi(2));
            text += &format!("{} {} {}\n", r * 0.8 + g * 0.2, g * 0.9 + b * 0.1, b * 0.7 + r * 0.3);
        }
        Lut::parse_cube(&text).unwrap()
    }

    #[test]
    fn cubes_have_red_first() {
        let lut = cube();
        assert!(close(lut.apply([1.0, 0.0, 0.0]), [0.8, 0.0, 0.3]));
        assert!(close(lut.apply([0.5, 5.0, 0.25]), [0.4, 0.90625, 0.11875]));
    }

    #[test]
    fn inverse_undoes_the_table() {
        let lut = cube();
        for color in [[0.1, 0.2, 0.3], [0.9, 0.05, 0.6], [1.0, 1.0, 0.0], [0.33, 0.77, 0.51]] {
            assert!(close(lut.apply_inverse(lut.apply(color)), color), "{color:?}");
        }
        let curve = Lut::parse_spi1d("Version 1\nFrom 0 2\nLength 3\nComponents 1\n{\n0\n0.1\n1\n}\n").unwrap();
        assert!(close(curve.apply([1.5; 3]), [0.55; 3]));
        assert!(close(curve.apply_inverse([0.55, 0.0, 3.0]), [1.5, 0.0, 2.0]));
    }

    #[test]
    fn rejects_broken_files() {
        assert!(Lut::parse_cube("LUT_3D_SIZE 2\n0 0 0\n").is_err());
        assert!(Lut::parse_cube("LUT_1D_SIZE x\n").is_err());
        assert!(Lut::parse_spi3d("SPILUT 1.0\n3 3\n2 2 2\n9 0 0 1 1 1\n").is_err());
        assert!(Lut::parse_spi3d("").is_err());
    }
}
