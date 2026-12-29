//! Vectors and row-major 4×4 matrices.

use crate::util::json::{number, Value};
use std::ops::{Add, Mul, Sub};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const ZERO: Vec3 = Vec3::new(0.0, 0.0, 0.0);
    pub const ONE: Vec3 = Vec3::new(1.0, 1.0, 1.0);

    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    pub const fn from_array(v: [f32; 3]) -> Self {
        Self::new(v[0], v[1], v[2])
    }

    pub const fn to_array(self) -> [f32; 3] {
        [self.x, self.y, self.z]
    }

    pub fn dot(self, o: Vec3) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    pub fn cross(self, o: Vec3) -> Vec3 {
        Vec3::new(self.y * o.z - self.z * o.y, self.z * o.x - self.x * o.z, self.x * o.y - self.y * o.x)
    }

    pub fn length(self) -> f32 {
        self.dot(self).sqrt()
    }

    pub fn component_mul(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x * o.x, self.y * o.y, self.z * o.z)
    }

    pub fn component_div(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x / o.x, self.y / o.y, self.z / o.z)
    }

    pub fn to_json(self) -> Value {
        Value::Array(vec![number(self.x), number(self.y), number(self.z)])
    }
}

impl Add for Vec3 {
    type Output = Vec3;
    fn add(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}

impl Sub for Vec3 {
    type Output = Vec3;
    fn sub(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}

impl Mul<f32> for Vec3 {
    type Output = Vec3;
    fn mul(self, v: f32) -> Vec3 {
        Vec3::new(self.x * v, self.y * v, self.z * v)
    }
}

/// Sine and cosine of an angle in degrees, evaluated in double precision.
pub fn sin_cos_deg(angle: f32) -> (f32, f32) {
    let r = (angle as f64).to_radians();
    (r.sin() as f32, r.cos() as f32)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix(pub [f32; 16]);

impl Default for Matrix {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Matrix {
    pub const IDENTITY: Matrix =
        Matrix([1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]);

    pub fn transform_point(&self, p: Vec3) -> Vec3 {
        let m = &self.0;
        Vec3::new(
            p.x * m[0] + p.y * m[1] + p.z * m[2] + m[3],
            p.x * m[4] + p.y * m[5] + p.z * m[6] + m[7],
            p.x * m[8] + p.y * m[9] + p.z * m[10] + m[11],
        )
    }

    /// Whether it swaps left and right.
    pub fn is_mirrored(&self) -> bool {
        let axis = |i: usize| self.transform_direction(Vec3::new((i == 0).into(), (i == 1).into(), (i == 2).into()));
        axis(0).cross(axis(1)).dot(axis(2)) < 0.0
    }

    pub fn transform_direction(&self, p: Vec3) -> Vec3 {
        let m = &self.0;
        Vec3::new(
            p.x * m[0] + p.y * m[1] + p.z * m[2],
            p.x * m[4] + p.y * m[5] + p.z * m[6],
            p.x * m[8] + p.y * m[9] + p.z * m[10],
        )
    }

    pub const fn translate(v: Vec3) -> Matrix {
        Matrix([1.0, 0.0, 0.0, v.x, 0.0, 1.0, 0.0, v.y, 0.0, 0.0, 1.0, v.z, 0.0, 0.0, 0.0, 1.0])
    }

    pub const fn scale(v: Vec3) -> Matrix {
        Matrix([v.x, 0.0, 0.0, 0.0, 0.0, v.y, 0.0, 0.0, 0.0, 0.0, v.z, 0.0, 0.0, 0.0, 0.0, 1.0])
    }

    /// Quaternion given as `i, j, k, r`. It does not need to be normalised.
    pub fn quaternion(i: f32, j: f32, k: f32, r: f32) -> Matrix {
        let s = 2.0 / (i * i + j * j + k * k + r * r);
        Matrix([
            1.0 - s * (j * j + k * k), s * (i * j - k * r), s * (i * k + j * r), 0.0,
            s * (i * j + k * r), 1.0 - s * (i * i + k * k), s * (j * k - i * r), 0.0,
            s * (i * k - j * r), s * (j * k + i * r), 1.0 - s * (i * i + j * j), 0.0,
            0.0, 0.0, 0.0, 1.0,
        ])
    }

    /// Rotation of `angle` radians around a normalised axis.
    pub fn axis_angle(axis: Vec3, angle: f32) -> Matrix {
        let (sin, cos) = angle.sin_cos();
        let rc = 1.0 - cos;
        let Vec3 { x, y, z } = axis;
        Matrix([
            x * x * rc + cos, x * y * rc - z * sin, x * z * rc + y * sin, 0.0,
            x * y * rc + z * sin, y * y * rc + cos, y * z * rc - x * sin, 0.0,
            x * z * rc - y * sin, y * z * rc + x * sin, z * z * rc + cos, 0.0,
            0.0, 0.0, 0.0, 1.0,
        ])
    }

    pub fn rotate_x(angle: f32) -> Matrix {
        let (sin, cos) = sin_cos_deg(angle);
        Matrix([1.0, 0.0, 0.0, 0.0, 0.0, cos, sin, 0.0, 0.0, -sin, cos, 0.0, 0.0, 0.0, 0.0, 1.0])
    }

    pub fn rotate_y(angle: f32) -> Matrix {
        let (sin, cos) = sin_cos_deg(angle);
        Matrix([cos, 0.0, -sin, 0.0, 0.0, 1.0, 0.0, 0.0, sin, 0.0, cos, 0.0, 0.0, 0.0, 0.0, 1.0])
    }

    pub fn rotate_z(angle: f32) -> Matrix {
        let (sin, cos) = sin_cos_deg(angle);
        Matrix([cos, -sin, 0.0, 0.0, sin, cos, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0])
    }

    /// Rotation in degrees: X first, then Y, then Z.
    pub fn rotate(r: Vec3) -> Matrix {
        Matrix::rotate_z(r.z) * (Matrix::rotate_y(r.y) * Matrix::rotate_x(r.x))
    }

    pub fn rotate_around(r: Vec3, pivot: Vec3) -> Matrix {
        Matrix::translate(pivot) * (Matrix::rotate(r) * Matrix::translate(pivot * -1.0))
    }
}

impl Mul for Matrix {
    type Output = Matrix;
    fn mul(self, other: Matrix) -> Matrix {
        let mut res = [0f32; 16];
        for j in 0..4 {
            for i in 0..4 {
                res[j * 4 + i] = (0..4).map(|k| self.0[j * 4 + k] * other.0[k * 4 + i]).sum();
            }
        }
        Matrix(res)
    }
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a * (1.0 - t) + b * t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_keeps_pivot() {
        let pivot = Vec3::new(8.0, 3.0, 1.0);
        let p = Matrix::rotate_around(Vec3::new(20.0, 40.0, 60.0), pivot).transform_point(pivot);
        assert!((p - pivot).length() < 1e-4);
    }

    #[test]
    fn unnormalised_quaternion_is_a_rotation() {
        let m = Matrix::quaternion(0.0, 2.0, 0.0, 2.0);
        let v = m.transform_direction(Vec3::new(1.0, 0.0, 0.0));
        assert!((v.length() - 1.0).abs() < 1e-5);
    }
}
