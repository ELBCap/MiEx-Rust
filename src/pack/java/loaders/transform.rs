//! The `transform` of a model, which is applied to all of it.

use crate::math::{Matrix, Vec3};
use crate::util::json::{JsonExt, ObjectExt, Value};

fn axis_rotation(axis: usize, degrees: f32) -> Matrix {
    let unit = [Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)][axis];
    Matrix::axis_angle(unit, degrees.to_radians())
}

/// A quaternion, three angles, `{"x": 90}` or a list of the latter.
fn rotation(value: &Value) -> Matrix {
    let from_object = |value: &Value| {
        ["x", "y", "z"].iter().enumerate().fold(Matrix::IDENTITY, |matrix, (axis, key)| {
            value.get_f32(key).map_or(matrix, |angle| matrix * axis_rotation(axis, angle))
        })
    };
    let Value::Array(items) = value else { return from_object(value) };
    let numbers: Option<Vec<f32>> = items.iter().map(|v| v.f32()).collect();
    match numbers.as_deref() {
        Some([i, j, k, r]) if i * i + j * j + k * k + r * r > 0.0 => Matrix::quaternion(*i, *j, *k, *r),
        Some([x, y, z]) => axis_rotation(0, *x) * (axis_rotation(1, *y) * axis_rotation(2, *z)),
        _ => items.iter().map(from_object).fold(Matrix::IDENTITY, |a, b| a * b),
    }
}

/// Reads the transformation as a matrix for coordinates in sixteenths of a block.
pub fn root_transform(value: &Value) -> Option<Matrix> {
    let mut matrix = match value {
        Value::Object(_) if value.field("matrix").is_some() => read_matrix(value.field("matrix")?)?,
        Value::Array(_) => read_matrix(value)?,
        Value::Object(_) => {
            let vec = |key: &str| value.get_vec3(key).map(Vec3::from_array);
            let part = |keys: [&str; 2]| {
                keys.iter().find_map(|k| value.field(k)).map_or(Matrix::IDENTITY, rotation)
            };
            let scale = vec("scale").or_else(|| value.get_f32("scale").map(|s| Vec3::new(s, s, s)));
            Matrix::translate(vec("translation").unwrap_or(Vec3::ZERO))
                * (part(["rotation", "left_rotation"])
                    * (Matrix::scale(scale.unwrap_or(Vec3::ONE)) * part(["post-rotation", "right_rotation"])))
        }
        _ => return None,
    };
    for i in [3, 7, 11] {
        matrix.0[i] *= 16.0;
    }
    let origin = match value.field("origin") {
        Some(Value::String(name)) if name == "corner" => [0.0; 3],
        Some(Value::String(name)) if name == "center" => [0.5; 3],
        Some(Value::Array(_)) => value.get_vec3("origin")?,
        _ => [1.0; 3],
    };
    let origin = Vec3::from_array(origin) * 16.0;
    Some(Matrix::translate(origin) * (matrix * Matrix::translate(origin * -1.0)))
}

/// Three rows of four numbers.
fn read_matrix(value: &Value) -> Option<Matrix> {
    let rows = value.as_array()?;
    let mut res = Matrix::IDENTITY;
    for row in 0..3 {
        for column in 0..4 {
            res.0[row * 4 + column] = rows.get(row)?.as_array()?.get(column)?.f32()?;
        }
    }
    Some(res)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    fn check(value: Value, expected: [f32; 3]) {
        let point = root_transform(&value).unwrap().transform_point(Vec3::new(16.0, 0.0, 8.0)).to_array();
        assert!(point.iter().zip(expected).all(|(a, b)| (a - b).abs() < 1e-3), "{value}: {point:?}");
    }

    #[test]
    fn reads_every_notation() {
        check(json!({"translation": [0, 1, 0], "origin": "center"}), [16.0, 16.0, 8.0]);
        check(json!({"scale": 2, "origin": "corner"}), [32.0, 0.0, 16.0]);
        check(json!({"scale": [2, 1, 1]}), [16.0, 0.0, 8.0]);
        for rotation in [json!([0, 90, 0]), json!({"y": 90}), json!([{"y": 45}, {"y": 45}]), json!([0, 0.7071, 0, 0.7071])] {
            check(json!({"rotation": rotation, "origin": "center"}), [8.0, 0.0, 0.0]);
        }
        check(json!({"matrix": [[1, 0, 0, 0.5], [0, 1, 0, 0], [0, 0, 1, 0]]}), [24.0, 0.0, 8.0]);
        assert!(root_transform(&json!("identity")).is_none());
    }
}
