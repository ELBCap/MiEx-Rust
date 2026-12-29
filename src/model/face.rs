use super::{Direction, TexId};
use crate::color::Color;
use crate::math::{sin_cos_deg, Matrix, Vec3};
use crate::util::json::{json, number, JsonExt, ObjectExt, Value};

/// How the renderer should light a face.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ShadingMode {
    #[default]
    Standard,
    Flat,
    Fullbright,
    Reflective,
}

impl ShadingMode {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Flat => "flat",
            Self::Fullbright => "fullbright",
            Self::Reflective => "reflective",
        }
    }

    pub fn from_name(name: &str) -> ShadingMode {
        match name {
            "flat" => Self::Flat,
            "fullbright" => Self::Fullbright,
            "reflective" => Self::Reflective,
            _ => Self::Standard,
        }
    }
}

/// The per-side settings of a cuboid element.
#[derive(Clone, Debug)]
pub struct FaceData {
    pub texture: Option<TexId>,
    pub tint_index: i32,
    /// `[u0, v0, u1, v1]` with V pointing down, as in Minecraft's model files.
    pub uv: Option<[f32; 4]>,
    pub rotation: f32,
    /// Rotate the UVs by an arbitrary angle instead of in steps of 90 degrees.
    pub free_rotation: bool,
}

impl Default for FaceData {
    fn default() -> Self {
        Self { texture: None, tint_index: -1, uv: None, rotation: 0.0, free_rotation: false }
    }
}

impl FaceData {
    pub fn from_json(data: &Value) -> Self {
        let uv = data.get_array("uv").and_then(|uv| {
            Some([uv.first()?.f32()?, uv.get(1)?.f32()?, uv.get(2)?.f32()?, uv.get(3)?.f32()?])
        });
        Self {
            texture: data.get_text("texture").map(|t| TexId::new(&t)),
            tint_index: data.get_i32("tintindex").unwrap_or(-1),
            uv,
            rotation: data.get_f32("rotation").unwrap_or(0.0),
            free_rotation: data.get_bool("rotationMiEx").unwrap_or(false),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    X,
    Y,
    Z,
}

/// A quad. Positions are in sixteenths of a block and UVs in sixteenths of a texture, with V
/// pointing up.
#[derive(Clone, Debug)]
pub struct ModelFace {
    pub points: [[f32; 3]; 4],
    pub uvs: [[f32; 2]; 4],
    pub color: Option<[f32; 3]>,
    /// Four bits per side of the block; each bit is a quarter of that side.
    pub occludes: u32,
    pub occluded_by: u32,
    pub texture: TexId,
    pub direction: Direction,
    pub double_sided: bool,
    pub tint_index: i32,
    pub shading: ShadingMode,
}

impl ModelFace {
    pub fn from_points(
        points: [[f32; 3]; 4],
        uvs: [[f32; 2]; 4],
        texture: TexId,
        tint_index: i32,
        direction: Direction,
        double_sided: bool,
        shading: ShadingMode,
    ) -> Self {
        let mut face = Self {
            points,
            uvs,
            color: None,
            occludes: 0,
            occluded_by: 0,
            texture,
            direction,
            double_sided,
            tint_index,
            shading,
        };
        face.update_occlusion_bits();
        face
    }

    /// One side of the box `[x0, y0, z0, x1, y1, z1]`.
    pub fn from_box(b: [f32; 6], direction: Direction, data: &FaceData, double_sided: bool, shading: ShadingMode) -> Self {
        let [x0, y0, z0, x1, y1, z1] = b;
        let (points, mut uv) = match direction {
            Direction::Down => ([[x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1]], [x0, z0, x1, z1]),
            Direction::Up => ([[x0, y1, z1], [x1, y1, z1], [x1, y1, z0], [x0, y1, z0]], [x0, z0, x1, z1]),
            Direction::North => ([[x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0]], [x0, y0, x1, y1]),
            Direction::South => ([[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]], [x0, y0, x1, y1]),
            Direction::West => ([[x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0]], [z0, y0, z1, y1]),
            Direction::East => ([[x1, y0, z1], [x1, y0, z0], [x1, y1, z0], [x1, y1, z1]], [z0, y0, z1, y1]),
        };
        if let Some([u0, v0, u1, v1]) = data.uv {
            uv = [u0, 16.0 - v1, u1, 16.0 - v0];
        }
        let [u0, v0, u1, v1] = uv;
        let uvs = [[u0, v0], [u1, v0], [u1, v1], [u0, v1]];
        let texture = data.texture.unwrap_or(TexId::NONE);
        let mut face = Self::from_points(points, uvs, texture, data.tint_index, direction, double_sided, shading);
        if data.rotation != 0.0 {
            if data.free_rotation {
                let center = |i: usize| face.uvs.iter().map(|uv| uv[i]).sum::<f32>() / 4.0;
                let pivot = [center(0), center(1)];
                face.rotate_uvs_affine(data.rotation, pivot);
            } else {
                face.rotate_uvs(data.rotation);
            }
        }
        face
    }

    pub fn is_valid(&self) -> bool {
        self.texture != TexId::NONE
    }

    /// Whether everything that could be seen of this face is covered by `occlusion`.
    #[inline]
    pub fn is_occluded(&self, occlusion: u32) -> bool {
        self.occluded_by != 0 && occlusion & self.occluded_by == self.occluded_by
    }

    fn cross(&self) -> Vec3 {
        let p = self.points.map(Vec3::from_array);
        (p[1] - p[0]).cross(p[3] - p[0])
    }

    /// Zero for faces without an area.
    pub fn normal(&self) -> Vec3 {
        let n = self.cross();
        if n.length() == 0.0 {
            return Vec3::ZERO;
        }
        let len = 1.0 / n.length();
        let round = |v: f32| (v * len * 1_000_000.0 + 0.5).floor() / 1_000_000.0;
        Vec3::new(round(n.x), round(n.y), round(n.z))
    }

    pub fn center(&self) -> Vec3 {
        let axis = |i: usize| self.points.iter().map(|p| p[i]).sum::<f32>() / 4.0;
        Vec3::new(axis(0), axis(1), axis(2))
    }

    /// Recomputes which side of the block this face points to and what it can hide.
    pub fn calculate_occlusion(&mut self) {
        let p = self.points.map(Vec3::from_array);
        let normalise = |v: Vec3| v * (1.0 / v.length());
        let n = normalise(p[1] - p[0]).cross(normalise(p[3] - p[0]));
        let (ax, ay, az) = (n.x.abs(), n.y.abs(), n.z.abs());
        self.direction = if ax >= ay && ax >= az {
            if n.x >= 0.0 { Direction::East } else { Direction::West }
        } else if ay >= az {
            if n.y >= 0.0 { Direction::Up } else { Direction::Down }
        } else if n.z >= 0.0 {
            Direction::South
        } else {
            Direction::North
        };
        self.update_occlusion_bits();
    }

    fn update_occlusion_bits(&mut self) {
        self.occludes = 0;
        self.occluded_by = 0;
        let (a, b) = (self.points[0], self.points[2]);
        let min: [f32; 3] = std::array::from_fn(|i| a[i].min(b[i]));
        let max: [f32; 3] = std::array::from_fn(|i| a[i].max(b[i]));
        // A face that is not aligned to an axis can neither hide anything nor be hidden.
        if (0..3).all(|i| max[i] - min[i] > 0.01) {
            return;
        }
        let (axis, u) = match self.direction {
            Direction::Down | Direction::Up => (1, 0),
            Direction::North | Direction::South => (2, 0),
            Direction::West | Direction::East => (0, 2),
        };
        let v = if axis == 1 { 2 } else { 1 };
        let on_border = match self.direction {
            Direction::Down | Direction::North | Direction::West => min[axis] > -0.02 && min[axis] < 0.001,
            _ => max[axis] > 15.999 && max[axis] < 16.02,
        };
        if !on_border {
            return;
        }
        let (u0, v0, u1, v1) = (min[u], min[v], max[u], max[v]);
        let covers = |lo: f32, hi: f32| [lo <= 0.01 && hi >= 7.99, lo <= 8.01 && hi >= 15.99];
        let touches = |lo: f32, hi: f32| [lo < 7.99, hi > 8.01];
        let bits = |u: [bool; 2], v: [bool; 2]| {
            (u[0] && v[0]) as u32
                | ((u[1] && v[0]) as u32) << 1
                | ((u[0] && v[1]) as u32) << 2
                | ((u[1] && v[1]) as u32) << 3
        };
        let shift = self.direction.id() * 4;
        self.occludes = bits(covers(u0, u1), covers(v0, v1)) << shift;
        self.occluded_by = bits(touches(u0, u1), touches(v0, v1)) << shift;
    }

    pub fn transform(&mut self, matrix: &Matrix) {
        for p in &mut self.points {
            *p = matrix.transform_point(Vec3::from_array(*p)).to_array();
        }
        self.calculate_occlusion();
    }

    /// Rotates the texture in steps of 90 degrees.
    pub fn rotate_uvs(&mut self, mut rotation: f32) {
        while rotation > 45.0 {
            self.uvs.rotate_left(1);
            rotation -= 90.0;
        }
    }

    pub fn rotate_uvs_affine(&mut self, rotation: f32, pivot: [f32; 2]) {
        let (sin, cos) = sin_cos_deg(rotation);
        for uv in &mut self.uvs {
            let (u, v) = (uv[0] - pivot[0], uv[1] - pivot[1]);
            *uv = [u * cos - v * sin + pivot[0], u * sin + v * cos + pivot[1]];
        }
    }

    /// Applies the `rotation` object of a Java model element.
    pub fn rotate_json(&mut self, data: &Value) {
        let origin = data.get_vec3("origin").unwrap_or([8.0; 3]);
        let rescale = data.get_bool("rescale").unwrap_or(false);
        if let (Some(axis), Some(angle)) = (data.get_text("axis"), data.get_f32("angle")) {
            match axis.as_str() {
                "x" => self.rotate_element(Axis::X, -angle, rescale, origin),
                "y" => self.rotate_element(Axis::Y, -angle, rescale, origin),
                "z" => self.rotate_element(Axis::Z, angle, rescale, origin),
                _ => {}
            }
        } else {
            let angle = |key| data.get_f32(key).unwrap_or(0.0);
            for (axis, angle) in [(Axis::X, -angle("x")), (Axis::Y, -angle("y")), (Axis::Z, angle("z"))] {
                if angle != 0.0 {
                    self.rotate_element(axis, angle, rescale, origin);
                }
            }
        }
        self.calculate_occlusion();
    }

    fn rotate_element(&mut self, axis: Axis, angle: f32, rescale: bool, origin: [f32; 3]) {
        let (sin, cos) = sin_cos_deg(angle);
        let scaling = if rescale { 1.0 / cos.max(sin) } else { 1.0 };
        // `a` turns towards `b`.
        let (a, b) = match axis {
            Axis::X => (2, 1),
            Axis::Y => (0, 2),
            Axis::Z => (0, 1),
        };
        for p in &mut self.points {
            let (pa, pb) = (p[a] - origin[a], p[b] - origin[b]);
            p[a] = (pa * cos - pb * sin) * scaling + origin[a];
            p[b] = (pa * sin + pb * cos) * scaling + origin[b];
        }
    }

    /// Rotates around `pivot` in degrees. With `uv_lock` the texture stays aligned to the block.
    pub fn rotate(&mut self, rotation: [f32; 3], pivot: [f32; 3], uv_lock: bool) {
        const CENTER: [f32; 2] = [8.0, 8.0];
        let [rx, ry, rz] = rotation;
        if rx != 0.0 {
            self.rotate_element(Axis::X, rx, false, pivot);
            if uv_lock {
                match self.direction {
                    Direction::West => self.rotate_uvs_affine(rx, CENTER),
                    Direction::East => self.rotate_uvs_affine(-rx, CENTER),
                    _ => {}
                }
                self.flip_uvs_for_x_rotation(rx);
            }
            self.calculate_occlusion();
        }
        if ry != 0.0 {
            self.rotate_element(Axis::Y, ry, false, pivot);
            if uv_lock {
                match self.direction {
                    Direction::Down => self.rotate_uvs_affine(ry, CENTER),
                    Direction::Up => self.rotate_uvs_affine(-ry, CENTER),
                    _ => {}
                }
            }
            self.calculate_occlusion();
        }
        if rz != 0.0 {
            self.rotate_element(Axis::Z, rz, false, pivot);
            if uv_lock {
                match self.direction {
                    Direction::North => self.rotate_uvs_affine(rz, CENTER),
                    Direction::South => self.rotate_uvs_affine(-rz, CENTER),
                    _ => {}
                }
            }
        }
        self.calculate_occlusion();
    }

    /// The north and bottom sides are mirrored with respect to the others, so a face that passes
    /// through them has to be turned upside down.
    fn flip_uvs_for_x_rotation(&mut self, mut rotation: f32) {
        if rotation < 0.0 {
            rotation += 360.0;
        }
        let mut direction = self.direction;
        while rotation > 45.0 {
            rotation -= 90.0;
            direction = match direction {
                Direction::Down => Direction::South,
                Direction::South => Direction::Up,
                Direction::Up => Direction::North,
                Direction::North => Direction::Down,
                other => other,
            };
            if matches!(direction, Direction::North | Direction::Down) {
                for uv in &mut self.uvs {
                    *uv = [16.0 - uv[0], 16.0 - uv[1]];
                }
            }
        }
    }

    pub fn translate(&mut self, offset: Vec3) {
        for p in &mut self.points {
            *p = (Vec3::from_array(*p) + offset).to_array();
        }
    }

    /// Scales without updating the occlusion.
    pub fn scale(&mut self, scale: Vec3, pivot: Vec3) {
        for p in &mut self.points {
            *p = ((Vec3::from_array(*p) - pivot).component_mul(scale) + pivot).to_array();
        }
    }

    /// Turns the face around so that it is seen from behind.
    pub fn reverse_direction(&mut self) {
        self.points.swap(1, 3);
        self.uvs.swap(1, 3);
        self.calculate_occlusion();
    }

    pub fn set_color(&mut self, color: Color) {
        self.color = Some([color.r, color.g, color.b]);
    }

    pub fn multiply_color(&mut self, color: Color) {
        let [r, g, b] = self.color.unwrap_or([1.0; 3]);
        self.color = Some([r * color.r, g * color.g, b * color.b]);
    }

    pub fn no_occlusion(&mut self) {
        self.occluded_by = 0;
    }

    /// Faces inside a block are normally always visible. This hides them when all six sides of
    /// the block are covered.
    pub fn allow_occlusion_if_fully_occluded(&mut self) {
        if self.occluded_by == 0 {
            self.occluded_by = 0xFF_FFFF;
        }
    }

    pub fn is_on_top(&self, other: &ModelFace) -> bool {
        let snap = |v: f32| (v as f64 * 1000.0 + 0.5).floor();
        self.direction == other.direction
            && self.points.iter().flatten().zip(other.points.iter().flatten()).all(|(a, b)| snap(*a) == snap(*b))
    }

    /// Which border of the unit cube this face lies on: `Some(false)` for 0, `Some(true)` for 16.
    fn border(&self) -> Option<(usize, bool)> {
        let axis = match self.direction {
            Direction::Down | Direction::Up => 1,
            Direction::North | Direction::South => 2,
            Direction::West | Direction::East => 0,
        };
        let on = |value: f32| self.points.iter().all(|p| (p[axis] - value).abs() < 0.001);
        if on(0.0) {
            Some((axis, false))
        } else if on(16.0) {
            Some((axis, true))
        } else {
            None
        }
    }

    pub fn lies_on_border(&self) -> bool {
        self.border().is_some()
    }

    /// Nudges a face that sits exactly on the unit cube, so that two transparent blocks next to
    /// each other do not fight for the same depth.
    pub fn move_from_border(&mut self, inwards: bool, use_direction: bool) {
        let Some((axis, far)) = self.border() else { return };
        let mut amount = if inwards { 0.01 } else { -0.01 };
        let positive = matches!(self.direction, Direction::Up | Direction::South | Direction::East);
        if use_direction && positive != far {
            amount = -amount;
        }
        for p in &mut self.points {
            p[axis] += if far { -amount } else { amount };
        }
    }

    pub fn to_json(&self) -> Value {
        let flat = |v: &mut dyn Iterator<Item = f32>| Value::Array(v.map(number).collect());
        let mut res = json!({
            "points": flat(&mut self.points.iter().flatten().copied()),
            "uvs": flat(&mut self.uvs.iter().flatten().copied()),
            "occludes": self.occludes,
            "occludedBy": self.occluded_by,
            "texture": self.texture.name(),
            "direction": self.direction.name().to_uppercase(),
            "doubleSided": self.double_sided,
            "tintIndex": self.tint_index,
            "shadingMode": self.shading.name(),
        });
        if let Some(c) = self.color {
            res["vertexColor"] = flat(&mut c.into_iter());
        }
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube_face(direction: Direction) -> ModelFace {
        let data = FaceData { texture: Some(TexId::new("#all")), ..Default::default() };
        ModelFace::from_box([0.0, 0.0, 0.0, 16.0, 16.0, 16.0], direction, &data, false, ShadingMode::Standard)
    }

    #[test]
    fn full_faces_occlude_their_side() {
        for dir in Direction::ALL {
            let mut face = cube_face(dir);
            assert_eq!(face.occludes, 0xF << (dir.id() * 4));
            face.calculate_occlusion();
            assert_eq!(face.direction, dir);
        }
    }

    #[test]
    fn rotations_match_minecraft() {
        let mut face = cube_face(Direction::North);
        face.rotate([0.0, 90.0, 0.0], [8.0; 3], false);
        assert_eq!(face.direction, Direction::East);
        let mut face = cube_face(Direction::Down);
        face.rotate([90.0, 0.0, 0.0], [8.0; 3], false);
        assert_eq!(face.direction, Direction::South);
    }

    #[test]
    fn border_faces_move_apart() {
        let mut face = cube_face(Direction::East);
        assert!(face.lies_on_border());
        face.move_from_border(false, true);
        assert!(!face.lies_on_border());
    }
}
