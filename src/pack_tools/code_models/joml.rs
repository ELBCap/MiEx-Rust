//! Vectors, rotations and matrices of the library JOML and the similar classes of the game.

use super::classfile::Type;
use super::names;
use super::value::{Native, Ref, Value};
use super::vm::{Signature, Vm};

/// The values of a matrix by columns.
pub type Matrix = [f32; 16];

pub const IDENTITY: Matrix = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];

/// First applies `b`, then `a`.
pub fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|i| (0..4).map(|k| a[k * 4 + i % 4] * b[i / 4 * 4 + k]).sum())
}

pub fn transform(m: &Matrix, [x, y, z, w]: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|i| m[i] * x + m[4 + i] * y + m[8 + i] * z + m[12 + i] * w)
}

pub fn transform_point(m: &Matrix, [x, y, z]: [f32; 3]) -> [f32; 3] {
    let [x, y, z, _] = transform(m, [x, y, z, 1.0]);
    [x, y, z]
}

pub fn translation([x, y, z]: [f32; 3]) -> Matrix {
    let mut res = IDENTITY;
    res[12..15].copy_from_slice(&[x, y, z]);
    res
}

pub fn scaling([x, y, z]: [f32; 3]) -> Matrix {
    [x, 0., 0., 0., 0., y, 0., 0., 0., 0., z, 0., 0., 0., 0., 1.]
}

pub fn transpose(m: &Matrix) -> Matrix {
    std::array::from_fn(|i| m[i % 4 * 4 + i / 4])
}

/// `None` if there is no inverse.
fn invert(m: &Matrix) -> Option<Matrix> {
    let mut rows: [[f64; 8]; 4] = std::array::from_fn(|r| {
        std::array::from_fn(|c| if c < 4 { f64::from(m[c * 4 + r]) } else { f64::from(u8::from(c - 4 == r)) })
    });
    for column in 0..4 {
        let pivot = (column..4).max_by(|a, b| rows[*a][column].abs().total_cmp(&rows[*b][column].abs()))?;
        rows.swap(column, pivot);
        let divisor = rows[column][column];
        if divisor.abs() < 1.0e-12 {
            return None;
        }
        rows[column].iter_mut().for_each(|v| *v /= divisor);
        let source = rows[column];
        for (_, row) in rows.iter_mut().enumerate().filter(|(r, _)| *r != column) {
            let factor = row[column];
            row.iter_mut().zip(source).for_each(|(v, s)| *v -= factor * s);
        }
    }
    Some(std::array::from_fn(|i| rows[i % 4][4 + i / 4] as f32))
}

/// A rotation as x, y, z and w.
pub type Quaternion = [f64; 4];

pub fn quaternion_product([ax, ay, az, aw]: Quaternion, [bx, by, bz, bw]: Quaternion) -> Quaternion {
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

/// A rotation around an axis, which has length 1.
pub fn axis_rotation(angle: f64, [x, y, z]: [f64; 3]) -> Quaternion {
    let (sin, cos) = (angle / 2.0).sin_cos();
    [x * sin, y * sin, z * sin, cos]
}

const X: [f64; 3] = [1.0, 0.0, 0.0];
const Y: [f64; 3] = [0.0, 1.0, 0.0];
const Z: [f64; 3] = [0.0, 0.0, 1.0];

pub fn rotation(q: Quaternion) -> Matrix {
    let length = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    if length < 1.0e-12 {
        return IDENTITY;
    }
    let [x, y, z, w] = q.map(|v| v / length);
    let m = [
        1.0 - 2.0 * (y * y + z * z),
        2.0 * (x * y + z * w),
        2.0 * (x * z - y * w),
        0.0,
        2.0 * (x * y - z * w),
        1.0 - 2.0 * (x * x + z * z),
        2.0 * (y * z + x * w),
        0.0,
        2.0 * (x * z + y * w),
        2.0 * (y * z - x * w),
        1.0 - 2.0 * (x * x + y * y),
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
    ];
    m.map(|v| v as f32)
}

/// A rotation around several axes. The angles have the same order as the letters in `order`.
pub fn euler(order: &str, angles: &[f64]) -> Quaternion {
    order.chars().zip(angles).fold([0.0, 0.0, 0.0, 1.0], |res, (axis, angle)| {
        let axis = match axis {
            'X' => X,
            'Y' => Y,
            _ => Z,
        };
        quaternion_product(res, axis_rotation(*angle, axis))
    })
}

const FIELDS: [&str; 4] = ["x", "y", "z", "w"];

/// How many numbers a class of vectors has. 0 for other classes.
fn dimensions(class: &str) -> usize {
    match class {
        "Vector2f" | "Vector2d" | "Vector2i" | "Vec2" => 2,
        "Vector3f" | "Vector3d" | "Vector3i" | "Vec3" | "BlockPos" | "BlockPos$MutableBlockPos" | "Vec3i" => 3,
        "Vector4f" | "Vector4d" | "Vector4i" | "Quaternionf" | "Quaterniond" => 4,
        _ => 0,
    }
}

impl Vm {
    /// The numbers of a vector or rotation.
    pub fn vector(&self, value: Value) -> [f64; 4] {
        FIELDS.map(|name| value.object().map_or(0.0, |v| self.game_field(v, name).double()))
    }

    pub fn point(&self, value: Value) -> [f32; 3] {
        let [x, y, z, _] = self.vector(value);
        [x as f32, y as f32, z as f32]
    }

    pub fn set_vector(&mut self, object: Ref, values: [f64; 4]) {
        let class = self.object(object).class.clone();
        let class = names::class(&class);
        let is_whole = class.ends_with('i') || class.contains("BlockPos");
        let is_double = class.ends_with('d') || class == "Vec3";
        for (name, value) in FIELDS.into_iter().zip(values).take(dimensions(class).max(2)) {
            let value = match () {
                () if is_whole => Value::Int(value.floor() as i32),
                () if is_double => Value::Double(value),
                () => Value::Float(value as f32),
            };
            self.set_game_field(object, name, value);
        }
    }

    pub fn new_vector(&mut self, class: &str, [x, y, z]: [f64; 3]) -> Value {
        let object = self.create(class, Native::None);
        self.set_vector(object, [x, y, z, 1.0]);
        Value::Ref(object)
    }

    pub fn new_quaternion(&mut self, q: Quaternion) -> Value {
        let object = self.create("org/joml/Quaternionf", Native::None);
        self.set_vector(object, q);
        Value::Ref(object)
    }

    pub fn matrix(&self, value: Value) -> Matrix {
        match self.native(value) {
            Native::Matrix(matrix) => *matrix,
            _ => IDENTITY,
        }
    }

    fn is_vector(&self, value: Value) -> bool {
        value.object().is_some_and(|v| dimensions(names::class(&self.object(v).class)) > 0)
    }

    /// Reads a vector that is given as an object or as single numbers, and returns the arguments
    /// after it. A single number counts for all directions.
    fn operand<'a>(&self, args: &'a [Value], count: usize) -> ([f64; 4], &'a [Value]) {
        match args {
            [first @ Value::Ref(_), rest @ ..] => (self.vector(*first), rest),
            _ => {
                let numbers = args.iter().take_while(|a| a.object().is_none()).count();
                if numbers >= count {
                    let mut res = [0.0, 0.0, 0.0, 1.0];
                    res.iter_mut().zip(&args[..count]).for_each(|(r, a)| *r = a.double());
                    (res, &args[count..])
                } else {
                    let value = args.first().map_or(0.0, |a| a.double());
                    ([value; 4], args.get(1..).unwrap_or_default())
                }
            }
        }
    }

    pub(super) fn joml_construct(&mut self, class: &str, this: Ref, args: &[Value]) -> bool {
        match class {
            "Matrix4f" | "Matrix3f" | "Matrix4d" | "Matrix4x3f" | "Matrix3d" => {
                let matrix = args.first().map_or(IDENTITY, |a| match self.native(*a) {
                    Native::Matrix(_) => self.matrix(*a),
                    _ if self.is_vector(*a) => rotation(self.vector(*a)),
                    _ => IDENTITY,
                });
                self.object_mut(this).native = Native::Matrix(matrix);
            }
            "AxisAngle4f" | "AxisAngle4d" => {
                let angle = args.first().copied().unwrap_or_default().double();
                let ([x, y, z, _], _) = self.operand(args.get(1..).unwrap_or_default(), 3);
                self.object_mut(this).native = Native::Matrix(rotation(axis_rotation(angle, [x, y, z])));
                let q = axis_rotation(angle, [x, y, z]);
                self.set_vector_fields(this, q);
            }
            _ => {
                let count = dimensions(class);
                if count == 0 {
                    return false;
                }
                let values = match args {
                    [] => [0.0, 0.0, 0.0, 1.0],
                    [value]
                        if value.object().is_some_and(|v| dimensions(names::class(&self.object(v).class)) < count) =>
                    {
                        let [x, y, z, _] = self.vector(*value);
                        [x, y, z, 1.0]
                    }
                    [vector @ Value::Ref(_), w] if count == 4 => {
                        let [x, y, z, _] = self.vector(*vector);
                        [x, y, z, w.double()]
                    }
                    _ => self.operand(args, count).0,
                };
                self.set_vector(this, values);
            }
        }
        true
    }

    fn set_vector_fields(&mut self, object: Ref, values: Quaternion) {
        for (name, value) in FIELDS.into_iter().zip(values) {
            self.set_game_field(object, name, Value::Double(value));
        }
    }

    pub(super) fn joml_method(
        &mut self,
        class: &str,
        name: &str,
        signature: &Signature,
        this: Ref,
        args: &[Value],
    ) -> Option<Value> {
        match class {
            "Quaternionf" | "Quaterniond" => {
                if let Some(value) = self.quaternion_method(name, this, args) {
                    return Some(value);
                }
            }
            _ if matches!(self.object(this).native, Native::Matrix(_)) => return self.matrix_method(name, this, args),
            _ if dimensions(class) == 0 => return None,
            _ => {}
        }
        self.vector_method(class, name, signature, this, args)
    }

    fn vector_method(
        &mut self,
        class: &str,
        name: &str,
        signature: &Signature,
        this: Ref,
        args: &[Value],
    ) -> Option<Value> {
        let count = dimensions(class);
        let is_game = matches!(class, "Vec3" | "BlockPos" | "BlockPos$MutableBlockPos" | "Vec3i");
        let v = self.vector(Value::Ref(this));
        let number = |value: f64| match signature.result() {
            Type::Primitive(b'F') => Value::Float(value as f32),
            Type::Primitive(b'I') => Value::Int(value.floor() as i32),
            _ => Value::Double(value),
        };
        let used = &v[..count.min(4)];
        let square = used.iter().map(|x| x * x).sum::<f64>();
        match name {
            "x" | "getX" => return Some(number(v[0])),
            "y" | "getY" => return Some(number(v[1])),
            "z" | "getZ" => return Some(number(v[2])),
            "w" if count == 4 => return Some(number(v[3])),
            "get" if args.len() == 1 && args[0].object().is_none() => {
                return Some(number(v[args[0].int().clamp(0, 3) as usize]));
            }
            "length" => return Some(number(square.sqrt())),
            "lengthSquared" | "lengthSqr" => return Some(number(square)),
            "horizontalDistance" => return Some(number(v[0].hypot(v[2]))),
            "isFinite" => return Some(v.iter().all(|v| v.is_finite()).into()),
            _ => {}
        }
        let (o, rest) = self.operand(args, count);
        let each = |f: fn(f64, f64) -> f64| std::array::from_fn(|i| f(v[i], o[i]));
        let result: [f64; 4] = match name {
            "distance" | "distanceTo" | "distanceSquared" | "distanceToSqr" | "distSqr" => {
                let square = (0..count).map(|i| (v[i] - o[i]).powi(2)).sum::<f64>();
                return Some(number(if name.contains('S') && name != "distanceTo" { square } else { square.sqrt() }));
            }
            "dot" => return Some(number((0..count).map(|i| v[i] * o[i]).sum())),
            "set" => o,
            "setX" => [o[0], v[1], v[2], v[3]],
            "setY" => [v[0], o[0], v[2], v[3]],
            "setZ" => [v[0], v[1], o[0], v[3]],
            "add" | "offset" => each(|a, b| a + b),
            "sub" | "subtract" => each(|a, b| a - b),
            "mul" | "multiply" | "scale"
                if args.first().is_some_and(|a| matches!(self.native(*a), Native::Matrix(_))) =>
            {
                let m = self.matrix(args[0]);
                let w = if count == 4 { v[3] } else { 0.0 };
                transform(&m, [v[0] as f32, v[1] as f32, v[2] as f32, w as f32]).map(f64::from)
            }
            "mul" | "multiply" | "scale" => each(|a, b| a * b),
            "div" => each(|a, b| a / b),
            "min" => each(f64::min),
            "max" => each(f64::max),
            "negate" | "reverse" => v.map(|x| -x),
            "absolute" => v.map(f64::abs),
            "zero" => [0.0; 4],
            "normalize" => {
                let length = square.sqrt();
                if length < 1.0e-9 {
                    v
                } else {
                    v.map(|x| x / length)
                }
            }
            "cross" => [v[1] * o[2] - v[2] * o[1], v[2] * o[0] - v[0] * o[2], v[0] * o[1] - v[1] * o[0], v[3]],
            "lerp" => {
                let t = rest.first().map_or(0.0, |t| t.double());
                std::array::from_fn(|i| v[i] + (o[i] - v[i]) * t)
            }
            "fma" => {
                let factor = args.first().map_or(0.0, |a| a.double());
                let (o, _) = self.operand(args.get(1..).unwrap_or_default(), count);
                std::array::from_fn(|i| v[i] + factor * o[i])
            }
            "rotate" | "mulPosition" | "mulDirection" | "mulTransposeDirection" if !args.is_empty() => {
                let m = match self.native(args[0]) {
                    Native::Matrix(matrix) => *matrix,
                    _ => rotation(o),
                };
                let w = if name == "mulPosition" { 1.0 } else { 0.0 };
                let [x, y, z, _] = transform(&m, [v[0] as f32, v[1] as f32, v[2] as f32, w]);
                [x.into(), y.into(), z.into(), v[3]]
            }
            "rotateX" | "rotateY" | "rotateZ" => {
                let m = rotation(euler(&name[6..], &[args.first().map_or(0.0, |a| a.double())]));
                let [x, y, z, _] = transform(&m, [v[0] as f32, v[1] as f32, v[2] as f32, 0.0]);
                [x.into(), y.into(), z.into(), v[3]]
            }
            "xRot" | "yRot" | "zRot" => {
                let m = rotation(euler(&name[..1].to_uppercase(), &[args.first().map_or(0.0, |a| a.double())]));
                let [x, y, z, _] = transform(&m, [v[0] as f32, v[1] as f32, v[2] as f32, 0.0]);
                [x.into(), y.into(), z.into(), v[3]]
            }
            "above" | "below" | "north" | "south" | "east" | "west" | "relative" if is_game => {
                let (direction, amount) = match (name, args) {
                    ("relative", [direction, rest @ ..]) => {
                        let index = direction.object().map_or(0, |d| self.game_field(d, "ordinal").int());
                        (index, rest.first().map_or(1.0, |a| a.double()))
                    }
                    _ => {
                        let names = ["below", "above", "north", "south", "west", "east"];
                        let index = names.iter().position(|n| *n == name).unwrap_or(0);
                        (index as i32, args.first().map_or(1.0, |a| a.double()))
                    }
                };
                let step = super::game::direction_step(direction);
                std::array::from_fn(|i| v[i] + step.get(i).map_or(0.0, |s| f64::from(*s) * amount))
            }
            "getCenter" => {
                let [x, y, z, _] = v;
                return Some(self.new_vector("net/minecraft/world/phys/Vec3", [x + 0.5, y + 0.5, z + 0.5]));
            }
            "asLong" => {
                let [x, y, z, _] = v.map(|x| x as i64);
                return Some(Value::Long((x & 0x3ff_ffff) << 38 | (z & 0x3ff_ffff) << 12 | (y & 0xfff)));
            }
            "immutable" | "mutable" | "toVector3f" | "toImmutable" => v,
            _ => return None,
        };
        // The game never changes its vectors, except for one class.
        let is_mutable =
            !is_game || (class == "BlockPos$MutableBlockPos" && (name.starts_with("set") || name == "move"));
        let target = rest.iter().rev().find(|a| self.is_vector(**a)).and_then(|a| a.object());
        let target = match (target, is_mutable) {
            (Some(target), true) => target,
            (None, true) => this,
            _ => {
                let class = match signature.result() {
                    Type::Class(class) => class.to_owned(),
                    _ => self.object(this).class.to_string(),
                };
                self.create(&class, Native::None)
            }
        };
        self.set_vector(target, result);
        Some(Value::Ref(target))
    }

    fn quaternion_method(&mut self, name: &str, this: Ref, args: &[Value]) -> Option<Value> {
        let q = self.vector(Value::Ref(this));
        let numbers: Vec<f64> = args.iter().map(|a| a.double()).collect();
        let result = match name {
            "identity" => [0.0, 0.0, 0.0, 1.0],
            "conjugate" | "invert" => [-q[0], -q[1], -q[2], q[3]],
            "mul" | "premul" if args.first().is_some_and(|a| a.object().is_some()) => {
                let other = self.vector(args[0]);
                if name == "mul" {
                    quaternion_product(q, other)
                } else {
                    quaternion_product(other, q)
                }
            }
            "rotationAxis" | "fromAxisAngleRad" | "fromAxisAngleDeg" | "rotateAxis" => {
                let (angle, axis) = match args {
                    [axis @ Value::Ref(_), angle, ..] => (angle.double(), self.vector(*axis)),
                    [_, _, _, angle] if name.starts_with("from") => (angle.double(), self.operand(args, 3).0),
                    [angle, axis @ ..] => (angle.double(), self.operand(axis, 3).0),
                    [] => return None,
                };
                let angle = if name.ends_with("Deg") { angle.to_radians() } else { angle };
                let [x, y, z, _] = axis;
                let turned = axis_rotation(angle, [x, y, z]);
                if name == "rotateAxis" {
                    quaternion_product(q, turned)
                } else {
                    turned
                }
            }
            "slerp" | "nlerp" => {
                let other = self.vector(*args.first()?);
                slerp(q, other, *numbers.get(1)?)
            }
            _ => {
                let order = name.strip_prefix("rotation").or_else(|| name.strip_prefix("rotate"))?;
                if order.is_empty() || !order.chars().all(|c| matches!(c, 'X' | 'Y' | 'Z')) {
                    return None;
                }
                let turned = euler(order, &numbers);
                if name.starts_with("rotation") {
                    turned
                } else {
                    quaternion_product(q, turned)
                }
            }
        };
        self.set_vector(this, result);
        Some(Value::Ref(this))
    }

    fn matrix_method(&mut self, name: &str, this: Ref, args: &[Value]) -> Option<Value> {
        let m = self.matrix(Value::Ref(this));
        let first = args.first().copied().unwrap_or_default();
        let other = match self.native(first) {
            Native::Matrix(matrix) => Some(*matrix),
            _ => None,
        };
        let vector = |vm: &Self| {
            let ([x, y, z, _], _) = vm.operand(args, 3);
            [x as f32, y as f32, z as f32]
        };
        let numbers: Vec<f64> = args.iter().map(|a| a.double()).collect();
        let result = match (name, other) {
            ("identity", _) => IDENTITY,
            ("set", Some(other)) => other,
            ("set" | "rotation", None) if self.is_vector(first) => rotation(self.vector(first)),
            ("mul" | "mulAffine" | "mulPose", Some(other)) => multiply(&m, &other),
            ("mulLocal", Some(other)) => multiply(&other, &m),
            ("translate", _) => multiply(&m, &translation(vector(self))),
            ("translation", _) => translation(vector(self)),
            ("scale", _) => multiply(&m, &scaling(vector(self))),
            ("scaling", _) => scaling(vector(self)),
            ("rotate", _) if args.len() == 1 => multiply(&m, &rotation(self.vector(first))),
            ("rotate", _) => {
                let ([x, y, z, _], _) = self.operand(args.get(1..)?, 3);
                multiply(&m, &rotation(axis_rotation(first.double(), [x, y, z])))
            }
            ("rotateAround", _) => {
                let ([x, y, z, _], _) = self.operand(args.get(1..)?, 3);
                let [x, y, z] = [x as f32, y as f32, z as f32];
                let turned = multiply(&multiply(&m, &translation([x, y, z])), &rotation(self.vector(first)));
                multiply(&turned, &translation([-x, -y, -z]))
            }
            ("invert" | "invertAffine", _) => invert(&m).unwrap_or(IDENTITY),
            ("transpose", _) => transpose(&m),
            ("normal", _) => m,
            ("transform" | "transformPosition" | "transformDirection" | "transformAffine", _) => {
                let v = self.vector(first);
                let w = match name {
                    "transformPosition" => 1.0,
                    "transformDirection" => 0.0,
                    _ if self.is_4d(first) => v[3] as f32,
                    _ => 0.0,
                };
                let res = transform(&m, [v[0] as f32, v[1] as f32, v[2] as f32, w]).map(f64::from);
                let target = args.get(1).copied().filter(|a| self.is_vector(*a)).unwrap_or(first).object()?;
                self.set_vector(target, res);
                return Some(Value::Ref(target));
            }
            ("getColumn", _) => {
                let column = first.int().clamp(0, 3) as usize * 4;
                let target = args.get(1)?.object()?;
                self.set_vector(target, std::array::from_fn(|i| m[column + i].into()));
                return Some(Value::Ref(target));
            }
            ("getTranslation", _) => {
                let target = first.object()?;
                self.set_vector(target, [m[12].into(), m[13].into(), m[14].into(), 1.0]);
                return Some(first);
            }
            _ => {
                let bytes = name.as_bytes();
                if let [b'm', column @ b'0'..=b'3', row @ b'0'..=b'3'] = bytes {
                    let index = usize::from(column - b'0') * 4 + usize::from(row - b'0');
                    if args.is_empty() {
                        return Some(Value::Float(m[index]));
                    }
                    let mut res = m;
                    res[index] = first.float();
                    self.object_mut(this).native = Native::Matrix(res);
                    return Some(Value::Ref(this));
                }
                let order = name.strip_prefix("rotation").or_else(|| name.strip_prefix("rotate"))?;
                if order.is_empty() || !order.chars().all(|c| matches!(c, 'X' | 'Y' | 'Z')) {
                    return None;
                }
                let turned = rotation(euler(order, &numbers));
                if name.starts_with("rotation") {
                    turned
                } else {
                    multiply(&m, &turned)
                }
            }
        };
        // Some methods can write the result to another matrix.
        let target = match args.last().and_then(|a| a.object()) {
            Some(last)
                if args.len() > 1 || name == "invert" && matches!(self.object(last).native, Native::Matrix(_)) =>
            {
                if matches!(self.object(last).native, Native::Matrix(_)) {
                    last
                } else {
                    this
                }
            }
            _ => this,
        };
        self.object_mut(target).native = Native::Matrix(result);
        Some(Value::Ref(target))
    }

    fn is_4d(&self, value: Value) -> bool {
        value.object().is_some_and(|v| dimensions(names::class(&self.object(v).class)) == 4)
    }
}

fn slerp(a: Quaternion, b: Quaternion, t: f64) -> Quaternion {
    let dot: f64 = (0..4).map(|i| a[i] * b[i]).sum();
    let sign = if dot < 0.0 { -1.0 } else { 1.0 };
    let angle = dot.abs().min(1.0).acos();
    let (from, to) = if angle < 1.0e-4 {
        (1.0 - t, t)
    } else {
        (((1.0 - t) * angle).sin() / angle.sin(), (t * angle).sin() / angle.sin())
    };
    std::array::from_fn(|i| a[i] * from + b[i] * to * sign)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_PI_2;

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1.0e-5)
    }

    #[test]
    fn turns_points() {
        let y = rotation(euler("Y", &[FRAC_PI_2]));
        assert!(close(transform_point(&y, [1.0, 0.0, 0.0]), [0.0, 0.0, -1.0]));
        // The last axis is applied first.
        let zyx = rotation(euler("ZYX", &[FRAC_PI_2, 0.0, FRAC_PI_2]));
        assert!(close(transform_point(&zyx, [0.0, 1.0, 0.0]), [0.0, 0.0, 1.0]));
        assert!(close(transform_point(&zyx, [1.0, 0.0, 0.0]), [0.0, 1.0, 0.0]));
    }

    #[test]
    fn multiplies_and_inverts() {
        let m = multiply(&translation([1.0, 2.0, 3.0]), &scaling([2.0, 2.0, 2.0]));
        assert_eq!(transform_point(&m, [1.0, 1.0, 1.0]), [3.0, 4.0, 5.0]);
        let back = invert(&m).unwrap();
        assert!(close(transform_point(&back, [3.0, 4.0, 5.0]), [1.0, 1.0, 1.0]));
        assert_eq!(invert(&scaling([0.0, 1.0, 1.0])), None);
    }
}
