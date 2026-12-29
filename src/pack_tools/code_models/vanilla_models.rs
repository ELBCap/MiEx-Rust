//! The models of the game that mods use for their own blocks.

use super::value::{Native, Value};
use super::vm::Vm;

/// The name of a part, the corner in the texture, the origin and size of its cube, how much it is
/// larger than that and its place.
type Description = (&'static str, [f32; 2], [f32; 6], f32, [f32; 3]);

const ORIGIN: [f32; 3] = [0.0; 3];
const LID: [f32; 3] = [0.0, 9.0, 1.0];

const BANNER: &[Description] = &[
    ("flag", [0.0, 0.0], [-10.0, 0.0, -2.0, 20.0, 40.0, 1.0], 0.0, ORIGIN),
    ("pole", [44.0, 0.0], [-1.0, -30.0, -1.0, 2.0, 42.0, 2.0], 0.0, ORIGIN),
    ("bar", [0.0, 42.0], [-10.0, -32.0, -1.0, 20.0, 2.0, 2.0], 0.0, ORIGIN),
];
const HEAD: &[Description] = &[("head", [0.0, 0.0], [-4.0, -8.0, -4.0, 8.0, 8.0, 8.0], 0.0, ORIGIN)];
const CHEST: &[Description] = &[
    ("bottom", [0.0, 19.0], [1.0, 0.0, 1.0, 14.0, 10.0, 14.0], 0.0, ORIGIN),
    ("lid", [0.0, 0.0], [1.0, 0.0, 0.0, 14.0, 5.0, 14.0], 0.0, LID),
    ("lock", [0.0, 0.0], [7.0, -2.0, 14.0, 2.0, 4.0, 1.0], 0.0, LID),
];
const CHEST_LEFT: &[Description] = &[
    ("bottom", [0.0, 19.0], [0.0, 0.0, 1.0, 15.0, 10.0, 14.0], 0.0, ORIGIN),
    ("lid", [0.0, 0.0], [0.0, 0.0, 0.0, 15.0, 5.0, 14.0], 0.0, LID),
    ("lock", [0.0, 0.0], [0.0, -2.0, 14.0, 1.0, 4.0, 1.0], 0.0, LID),
];
const CHEST_RIGHT: &[Description] = &[
    ("bottom", [0.0, 19.0], [1.0, 0.0, 1.0, 15.0, 10.0, 14.0], 0.0, ORIGIN),
    ("lid", [0.0, 0.0], [1.0, 0.0, 0.0, 15.0, 5.0, 14.0], 0.0, LID),
    ("lock", [0.0, 0.0], [15.0, -2.0, 14.0, 1.0, 4.0, 1.0], 0.0, LID),
];

/// The parts of a creature like the player: the name, the corner in the texture, the origin and
/// size of the cube, the place and whether it is mirrored.
const HUMANOID: [(&str, [f32; 2], [f32; 6], [f32; 3], bool); 6] = [
    ("head", [0.0, 0.0], [-4.0, -8.0, -4.0, 8.0, 8.0, 8.0], ORIGIN, false),
    ("body", [16.0, 16.0], [-4.0, 0.0, -2.0, 8.0, 12.0, 4.0], ORIGIN, false),
    ("right_arm", [40.0, 16.0], [-3.0, -2.0, -2.0, 4.0, 12.0, 4.0], [-5.0, 2.0, 0.0], false),
    ("left_arm", [40.0, 16.0], [-1.0, -2.0, -2.0, 4.0, 12.0, 4.0], [5.0, 2.0, 0.0], true),
    ("right_leg", [0.0, 16.0], [-2.0, 0.0, -2.0, 4.0, 12.0, 4.0], [-1.9, 12.0, 0.0], false),
    ("left_leg", [0.0, 16.0], [-2.0, 0.0, -2.0, 4.0, 12.0, 4.0], [1.9, 12.0, 0.0], true),
];

/// The usual parts of a creature with arms and legs. `grow` is an object of the game.
pub fn humanoid(vm: &mut Vm, grow: Value, height: f32) -> Value {
    let grow = grow.object().map_or(0.0, |g| vm.game_field(g, "growX").float());
    let root = vm.create("net/minecraft/client/model/geom/builders/MeshDefinition", Native::Part(Default::default()));
    let hat = ("hat", [32.0, 0.0], HUMANOID[0].2, ORIGIN, false);
    for (name, offset, cube, [x, y, z], is_mirrored) in HUMANOID.into_iter().chain([hat]) {
        let grow = if name == "hat" { grow + 0.5 } else { grow };
        let cubes = vm.new_cube(offset, cube, grow, is_mirrored);
        let pose = vm.new_pose_object([x, y + height, z, 0.0, 0.0, 0.0]);
        vm.add_part(root, name, cubes, pose);
    }
    Value::Ref(root)
}

/// The description of a model of the game by its full name.
pub fn layer(vm: &mut Vm, name: &str) -> Option<Value> {
    let (parts, height) = match name.strip_prefix("minecraft:")?.strip_suffix("#main")? {
        "banner" => (BANNER, 64.0),
        "chest" => (CHEST, 64.0),
        "double_chest_left" => (CHEST_LEFT, 64.0),
        "double_chest_right" => (CHEST_RIGHT, 64.0),
        "skeleton_skull" | "wither_skeleton_skull" | "creeper_head" => (HEAD, 32.0),
        "zombie_head" | "player_head" => (HEAD, 64.0),
        _ => return None,
    };
    let root = vm.create("net/minecraft/client/model/geom/builders/PartDefinition", Native::Part(Default::default()));
    for (name, offset, cube, grow, place) in parts {
        let cubes = vm.new_cube(*offset, *cube, *grow, false);
        let [x, y, z] = *place;
        let pose = vm.new_pose_object([x, y, z, 0.0, 0.0, 0.0]);
        vm.add_part(root, name, cubes, pose);
    }
    Some(Value::Ref(
        vm.create("net/minecraft/client/model/geom/builders/LayerDefinition", Native::Layer(root, [64.0, height])),
    ))
}
