//! The animations of models of the game. Blocks are drawn at rest, so an animation that ends is
//! always over and one that repeats is always at its beginning.

use super::value::{Native, Ref, Value};
use super::vm::{Result, Vm};

impl Vm {
    pub(super) fn animation_static(&mut self, class: &str, name: &str, args: &[Value]) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        let [x, y, z] = [0, 1, 2].map(|i| arg(i).double());
        Ok(Some(match (class, name) {
            ("KeyframeAnimations", "posVec") => self.new_vector("org/joml/Vector3f", [x, -y, z]),
            ("KeyframeAnimations", "degreeVec") => self.new_vector("org/joml/Vector3f", [x, y, z].map(f64::to_radians)),
            ("KeyframeAnimations", "scaleVec") => self.new_vector("org/joml/Vector3f", [x - 1.0, y - 1.0, z - 1.0]),
            ("KeyframeAnimations", "animate") => {
                self.animate(arg(0), arg(1))?;
                Value::Null
            }
            ("AnimationDefinition$Builder", "withLength") => {
                let class = "net/minecraft/client/animation/AnimationDefinition";
                let definition = self.create(class, Native::None);
                self.set_game_field(definition, "argument0", arg(0));
                let channels = self.create("java/util/ArrayList", Native::List(Vec::new()));
                self.set_game_field(definition, "channels", Value::Ref(channels));
                Value::Ref(definition)
            }
            _ => return Ok(None),
        }))
    }

    pub(super) fn animation_method(
        &mut self,
        class: &str,
        name: &str,
        this: Ref,
        args: &[Value],
    ) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        Ok(Some(match (class, name) {
            ("AnimationDefinition", "looping") => {
                self.set_game_field(this, "argument1", Value::Int(1));
                Value::Ref(this)
            }
            ("AnimationDefinition", "addAnimation") => {
                let entry = Value::Ref(self.create("java/util/Map$Entry", Native::Entry(arg(0), arg(1))));
                let channels = self.game_field(this, "channels").object().map(|c| &mut self.object_mut(c).native);
                if let Some(Native::List(channels)) = channels {
                    channels.push(entry);
                }
                Value::Ref(this)
            }
            ("AnimationDefinition", "build") => Value::Ref(this),
            ("AnimationState", "start" | "startIfStopped" | "stop" | "animateWhen") => {
                let is_started = match name {
                    "stop" => Value::Int(0),
                    "animateWhen" => arg(0),
                    _ => Value::Int(1),
                };
                self.set_game_field(this, "started", is_started);
                Value::Null
            }
            ("AnimationState", "isStarted") => Value::Int(self.game_field(this, "started").int()),
            ("AnimationState", "ifStarted") => {
                if self.game_field(this, "started").int() != 0 {
                    self.call_function(arg(0), &[Value::Ref(this)])?;
                }
                Value::Null
            }
            ("AnimationState", "updateTime" | "fastForward" | "copyFrom") => Value::Null,
            // From here on, the class is one of the models.
            (_, "animate") => {
                let is_started = arg(0).object().is_some_and(|s| self.game_field(s, "started").int() != 0);
                if is_started {
                    self.animate(Value::Ref(this), arg(1))?;
                }
                Value::Null
            }
            (_, "applyStatic") => {
                self.animate(Value::Ref(this), arg(0))?;
                Value::Null
            }
            (_, "getAnyDescendantWithName") => {
                let wanted = self.as_text(arg(0)).unwrap_or_default();
                let part = self.model_root(this)?.and_then(|root| self.descendant(root, &wanted));
                Value::Ref(self.create("java/util/Optional", Native::Optional(part.map(Value::Ref))))
            }
            _ => return Ok(None),
        }))
    }

    fn model_root(&mut self, model: Ref) -> Result<Option<Ref>> {
        let root = self.call_named(model, "root", &[]).transpose()?;
        Ok(root.and_then(Value::object))
    }

    pub(super) fn descendant(&self, part: Ref, name: &str) -> Option<Ref> {
        if name == "root" {
            return Some(part);
        }
        let Native::Part(content) = &self.object(part).native else { return None };
        let direct = content.children.iter().find(|(n, _)| **n == *name).map(|(_, child)| *child);
        direct.or_else(|| content.children.iter().find_map(|(_, child)| self.descendant(*child, name)))
    }

    /// Moves the parts of a model.
    fn animate(&mut self, model: Value, definition: Value) -> Result<()> {
        let (Some(model), Some(definition)) = (model.object(), definition.object()) else { return Ok(()) };
        let Some(root) = self.model_root(model)? else { return Ok(()) };
        let is_looping = self.game_field(definition, "argument1").int() != 0;
        let time = if is_looping { 0.0 } else { self.game_field(definition, "argument0").float() };
        let mut channels = Vec::new();
        for entry in self.items(self.game_field(definition, "channels")) {
            if let Native::Entry(bone, channel) = self.native(entry) {
                channels.push((*bone, *channel));
            }
        }
        // Without the builder, there is a map with lists.
        if let Native::Map(bones) = self.native(self.game_field(definition, "argument2")) {
            for (bone, list) in bones.entries() {
                channels.extend(self.items(list).into_iter().map(|channel| (bone, channel)));
            }
        }
        for (bone, channel) in channels {
            let name = self.as_text(bone).unwrap_or_default();
            let (Some(part), Some(channel)) = (self.descendant(root, &name), channel.object()) else { continue };
            let method = match self.constant_name(self.game_field(channel, "argument0")).as_deref() {
                Some("POSITION") => "offsetPos",
                Some("ROTATION") => "offsetRotation",
                Some("SCALE") => "offsetScale",
                _ => continue,
            };
            let frames: Vec<Ref> =
                self.items(self.game_field(channel, "argument1")).into_iter().filter_map(Value::object).collect();
            let is_over = |frame: &&Ref| self.game_field(**frame, "argument0").float() <= time;
            if let Some(frame) = frames.iter().rfind(is_over).or(frames.first()) {
                let target = self.game_field(*frame, "argument1");
                self.part_method(method, part, &[target])?;
            }
        }
        Ok(())
    }
}
