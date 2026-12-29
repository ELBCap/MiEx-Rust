//! The code of the game that draws banners and heads. Mods extend or call it.

use super::game::direction_step;
use super::shapes::{RenderType, Texture};
use super::value::{Native, Ref, Value};
use super::vm::{Result, Signature, Vm};
use super::{joml, names, vanilla, vanilla_models};
use std::rc::Rc;

impl Vm {
    pub(super) fn renderer_static(&mut self, class: &str, name: &str, args: &[Value]) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        Ok(Some(match (class, name) {
            ("SkullBlockRenderer", "renderSkull") => {
                self.draw_skull(args)?;
                Value::Null
            }
            // The patterns are only in the world, so this is the cloth alone.
            ("BannerRenderer", "renderPatterns") => {
                let color = match arg(7).object() {
                    Some(dye) => self.send(dye, "getTextureDiffuseColor", &[])?,
                    None => Value::Int(-1),
                };
                let texture = Texture::File("minecraft:textures/entity/banner/base.png".into());
                let buffer = self.new_buffer(Rc::new(RenderType { texture, double_sided: true }));
                if let Some(flag) = arg(4).object() {
                    self.part_method("render", flag, &[arg(0), buffer, arg(2), arg(3), color])?;
                }
                Value::Null
            }
            ("HumanoidModel" | "PlayerModel", "createMesh") => vanilla_models::humanoid(self, arg(0), arg(1).float()),
            _ => return Ok(None),
        }))
    }

    /// Sets the fields that classes of mods find in those of the game that they extend.
    pub(super) fn renderer_construct(&mut self, class: &str, this: Ref, args: &[Value]) -> bool {
        let (root, parts): (_, &[&str]) = match class {
            "BannerRenderer" => (vanilla_models::layer(self, "minecraft:banner#main"), &["flag", "pole", "bar"]),
            "SkullModel" => (args.first().copied(), &["root", "head"]),
            _ => return false,
        };
        let Some(root) = root.map(|r| self.bake_root(r)).and_then(Value::object) else { return true };
        for part in parts {
            if let Some(found) = self.descendant(root, part) {
                self.set_game_field(this, part, Value::Ref(found));
            }
        }
        class == "BannerRenderer"
    }

    pub(super) fn renderer_method(
        &mut self,
        class: &str,
        name: &str,
        this: Ref,
        args: &[Value],
    ) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        Ok(Some(match (class, name) {
            ("SkullModel", "setupAnim") if args.len() == 3 => {
                if let Some(head) = self.game_field(this, "head").object() {
                    let [turn, tilt] = [arg(1), arg(2)].map(|angle| Value::Float(angle.float().to_radians()));
                    self.part_method("setRotation", head, &[tilt, turn, Value::Float(0.0)])?;
                }
                Value::Null
            }
            ("SkullModel", "renderToBuffer") => {
                if let Some(root) = self.game_field(this, "root").object() {
                    self.part_method("render", root, args)?;
                }
                Value::Null
            }
            (_, "getColor") if vanilla::extends(class, "Block") && args.is_empty() => self.game_field(this, "color"),
            (_, "getBaseColor") if vanilla::extends(class, "BannerBlockEntity") => {
                let Native::State(state) = self.native(self.game_field(this, "blockState")) else { return Ok(None) };
                let block = state.block;
                self.send(block, "getColor", &[])?
            }
            _ => return Ok(None),
        }))
    }

    /// Draws a head like one on the ground or, with a direction, on a wall.
    fn draw_skull(&mut self, args: &[Value]) -> Result<()> {
        let [direction, turn, mouth, pose, _, light, model, kind] = args else { return Ok(()) };
        let (Some(model), Native::RenderType(kind)) = (model.object(), self.native(*kind)) else { return Ok(()) };
        let kind = kind.clone();
        let step = direction.object().map(|d| direction_step(self.game_field(d, "ordinal").int()));
        let place = step.map_or([0.5, 0.0, 0.5], |[x, _, z]| [0.5 - x as f32 * 0.25, 0.25, 0.5 - z as f32 * 0.25]);
        let turned = joml::multiply(&joml::translation(place), &joml::scaling([-1.0, -1.0, 1.0]));
        let pose = self.new_pose_stack(joml::multiply(&self.pose_of(*pose), &turned));
        let buffer = self.new_buffer(kind);
        self.send(model, "setupAnim", &[*mouth, *turn, Value::Float(0.0)])?;
        self.send(model, "renderToBuffer", &[pose, buffer, *light, Value::Int(0), Value::Int(-1)])?;
        Ok(())
    }

    /// Calls a method of a mod or of the game.
    fn send(&mut self, object: Ref, name: &str, args: &[Value]) -> Result<Value> {
        if let Some(result) = self.call_named(object, name, args) {
            return result;
        }
        let class = self.game_class_of(object);
        self.game_method(names::class(&class), name, &Signature::default(), object, args)
    }
}
