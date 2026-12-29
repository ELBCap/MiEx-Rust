//! Signs of the versions of the game that draw them in code. Later versions have model files,
//! whose names the definitions of the signs use, and other textures.

use crate::math::{Matrix, Vec3};
use crate::model::{Direction, FaceData, Model, ModelFace, ShadingMode, TexId};
use crate::session::Session;

const TEXTURE: &str = "#sign";

struct Sign<'a> {
    namespace: &'a str,
    wood: &'a str,
    is_hanging: bool,
    on_wall: bool,
}

impl<'a> Sign<'a> {
    fn from_name(name: &'a str) -> Option<Self> {
        let (namespace, path) = name.split_once(':')?;
        let (path, is_hanging) = match path.strip_suffix("_hanging_sign") {
            Some(path) => (path, true),
            None => (path.strip_suffix("_sign")?, false),
        };
        let (wood, on_wall) = path.strip_suffix("_wall").map_or((path, false), |wood| (wood, true));
        Some(Self { namespace, wood, is_hanging, on_wall })
    }

    /// The texture, if the packs are of a version that has it.
    fn texture(&self, session: &Session) -> Option<String> {
        let folder = if self.is_hanging { "hanging/" } else { "" };
        let texture = format!("{}:entity/signs/{folder}{}", self.namespace, self.wood);
        session.texture(&texture).map(|_| texture)
    }
}

/// The sign of the game that is drawn like a sign of a mod, which has no model for it.
pub fn game_sign(session: &Session, name: &str) -> Option<&'static str> {
    let sign = Sign::from_name(name).filter(|s| s.namespace != "minecraft")?;
    sign.texture(session)?;
    Some(match (sign.is_hanging, sign.on_wall) {
        (false, false) => "minecraft:oak_sign",
        (false, true) => "minecraft:oak_wall_sign",
        (true, false) => "minecraft:oak_hanging_sign",
        (true, true) => "minecraft:oak_wall_hanging_sign",
    })
}

/// Creates models such as `minecraft:block/oak_sign_rot_1`.
pub fn model(session: &Session, name: &str, double_sided: bool) -> Option<Model> {
    let (path, rotation) = name.rsplit_once("_rot_").unwrap_or((name, "0"));
    let (path, attached) = path.strip_suffix("_attached").map_or((path, false), |path| (path, true));
    let path = path.replacen(":block/", ":", 1);
    let sign = Sign::from_name(&path)?;
    let texture = sign.texture(session)?;
    let mut model = Model::new(name, double_sided);
    model.add_texture(TEXTURE, &texture);
    add_shape(&mut model, &sign, attached);
    let angle = 22.5 * rotation.parse::<f32>().ok()?;
    if angle != 0.0 {
        model.transform(&Matrix::rotate_around(Vec3::new(0.0, angle, 0.0), Vec3::new(8.0, 8.0, 8.0)));
    }
    Some(model)
}

fn add_shape(model: &mut Model, sign: &Sign, attached: bool) {
    if !sign.is_hanging {
        // The game draws these signs at two thirds of the size of their model.
        const T: f32 = 2.0 / 3.0;
        let (y, z) = if sign.on_wall { (6.5 * T, 1.0) } else { (14.0 * T, 8.0) };
        add_box(model, [0.0, y, z - T, 16.0, y + 8.0, z + T], [0.0, 0.0], [24.0, 12.0, 2.0]);
        if !sign.on_wall {
            add_box(model, [8.0 - T, 0.0, z - T, 8.0 + T, y, z + T], [0.0, 14.0], [2.0, 14.0, 2.0]);
        }
        return;
    }
    add_box(model, [1.0, 0.0, 7.0, 15.0, 10.0, 9.0], [0.0, 12.0], [14.0, 10.0, 2.0]);
    if sign.on_wall {
        add_box(model, [0.0, 14.0, 6.0, 16.0, 16.0, 10.0], [0.0, 0.0], [16.0, 2.0, 4.0]);
    }
    if attached {
        add_chain(model, 8.0, 12.0, 0.0, [14.0, 6.0]);
        return;
    }
    for x in [3.0, 13.0] {
        add_chain(model, x, 3.0, -45.0, [0.0, 6.0]);
        add_chain(model, x, 3.0, 45.0, [6.0, 6.0]);
    }
}

fn face(bounds: [f32; 6], direction: Direction, [u, v, width, height]: [f32; 4], double_sided: bool) -> ModelFace {
    // The textures have 64 by 32 pixels.
    let uv = [u / 4.0, v / 2.0, (u + width) / 4.0, (v + height) / 2.0];
    let data = FaceData { texture: Some(TexId::new(TEXTURE)), uv: Some(uv), ..FaceData::default() };
    ModelFace::from_box(bounds, direction, &data, double_sided, ShadingMode::Standard)
}

/// Adds a box whose faces lie unfolded in the texture, beginning at `u` and `v`.
fn add_box(model: &mut Model, bounds: [f32; 6], [u, v]: [f32; 2], [width, height, depth]: [f32; 3]) {
    let areas = [
        (Direction::Up, [u + depth, v, width, depth]),
        (Direction::Down, [u + depth + width, v, width, depth]),
        (Direction::West, [u, v + depth, depth, height]),
        (Direction::South, [u + depth, v + depth, width, height]),
        (Direction::East, [u + depth + width, v + depth, depth, height]),
        (Direction::North, [u + depth + width + depth, v + depth, width, height]),
    ];
    let double_sided = model.double_sided;
    model.faces.extend(areas.map(|(direction, area)| face(bounds, direction, area, double_sided)));
}

/// Adds a flat piece of chain that can be seen from both sides.
fn add_chain(model: &mut Model, x: f32, width: f32, angle: f32, [u, v]: [f32; 2]) {
    let bounds = [x - width / 2.0, 10.0, 8.0, x + width / 2.0, 16.0, 8.0];
    let mut chain = face(bounds, Direction::South, [u, v, width, 6.0], true);
    chain.transform(&Matrix::rotate_around(Vec3::new(0.0, angle, 0.0), Vec3::new(x, 8.0, 8.0)));
    model.faces.push(chain);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(name: &str, attached: bool) -> Vec<[f32; 6]> {
        let mut model = Model::new(name, false);
        add_shape(&mut model, &Sign::from_name(name).unwrap(), attached);
        let bounds = |faces: &[ModelFace]| {
            let points = || faces.iter().flat_map(|f| f.points);
            let limit = |axis: usize, pick: fn(f32, f32) -> f32| {
                (points().map(|p| p[axis]).reduce(pick).unwrap() * 100.0).round() / 100.0
            };
            [limit(0, f32::min), limit(1, f32::min), limit(2, f32::min), limit(0, f32::max), limit(1, f32::max), limit(2, f32::max)]
        };
        model.faces.chunks(6).map(bounds).collect()
    }

    #[test]
    fn has_the_size_of_the_signs_of_the_game() {
        let board = [0.0, 9.33, 7.33, 16.0, 17.33, 8.67];
        assert_eq!(bounds("minecraft:oak_sign", false), [board, [7.33, 0.0, 7.33, 8.67, 9.33, 8.67]]);
        assert_eq!(bounds("minecraft:oak_wall_sign", false), [[0.0, 4.33, 0.33, 16.0, 12.33, 1.67]]);
        assert_eq!(bounds("minecraft:oak_hanging_sign", true), [[1.0, 0.0, 7.0, 15.0, 10.0, 9.0], [2.0, 10.0, 8.0, 14.0, 16.0, 8.0]]);
    }

    #[test]
    fn reads_names() {
        let sign = Sign::from_name("mod:dark_oak_wall_hanging_sign").unwrap();
        assert_eq!((sign.namespace, sign.wood, sign.is_hanging, sign.on_wall), ("mod", "dark_oak", true, true));
        assert!(Sign::from_name("mod:signal").is_none());
    }
}
