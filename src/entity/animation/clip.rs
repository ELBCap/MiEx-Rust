use super::{PlayState, Stage, Track};
use crate::math::lerp;
use crate::molang::{Name, Script};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Interpolation {
    #[default]
    Linear,
    CatmullRom,
}

#[derive(Clone, Debug)]
pub enum KeyValue {
    Number(f32),
    Script(Script),
}

impl KeyValue {
    fn eval(&self, stage: &mut Stage, this: f32) -> f32 {
        match self {
            Self::Number(v) => *v,
            Self::Script(script) => {
                let mut context = stage.molang();
                context.this = Some(this);
                script.number(&mut context)
            }
        }
    }
}

/// A key frame. The value can jump, so there is one for each side.
#[derive(Clone, Debug)]
pub struct Key {
    pub time: f32,
    pub before: KeyValue,
    pub after: KeyValue,
    /// How to get to the next key.
    pub interpolation: Interpolation,
}

/// The keys of one attribute of a bone, in order.
#[derive(Clone, Debug, Default)]
pub struct Channel {
    keys: Vec<Key>,
}

impl Channel {
    /// Adds a key or replaces the one at the same time.
    pub fn insert(&mut self, key: Key) {
        let index = self.keys.partition_point(|k| k.time < key.time);
        match self.keys.get_mut(index) {
            Some(slot) if slot.time == key.time => *slot = key,
            _ => self.keys.insert(index, key),
        }
    }

    pub fn last_time(&self) -> f32 {
        self.keys.last().map_or(0.0, |k| k.time)
    }

    fn eval(&self, stage: &mut Stage, time: f32, this: f32) -> f32 {
        let Some(last) = self.keys.len().checked_sub(1) else { return 0.0 };
        let end = self.keys.partition_point(|k| k.time < time);
        let (start, end) = (end.saturating_sub(1).min(last), end.min(last));
        let (k1, k2) = (&self.keys[start], &self.keys[end]);
        if k1.time == k2.time {
            stage.clock.lerp_time = time - k1.time;
            return k1.after.eval(stage, this);
        }
        let t = (time - k1.time) / (k2.time - k1.time);
        stage.clock.lerp_time = t;
        let v1 = k1.after.eval(stage, this);
        let v2 = k2.before.eval(stage, this);
        if k1.interpolation == Interpolation::Linear {
            return lerp(v1, v2, t);
        }
        let k0 = &self.keys[start.saturating_sub(1)];
        let k3 = &self.keys[(end + 1).min(last)];
        // At the ends, the missing neighbours need a time of their own.
        let t0 = k0.time - if start == 0 { 0.1 } else { 0.0 };
        let t3 = k3.time + if end == last { 0.1 } else { 0.0 };
        let v0 = k0.after.eval(stage, this);
        let v3 = k3.before.eval(stage, this);
        catmull_rom([v0, v1, v2, v3], [t0, k1.time, k2.time, t3], time)
    }
}

fn catmull_rom(p: [f32; 4], t: [f32; 4], time: f32) -> f32 {
    let mix = |a: f32, b: f32, start: f32, end: f32| {
        ((end - time) / (end - start)) * a + ((time - start) / (end - start)) * b
    };
    let a1 = mix(p[0], p[1], t[0], t[1]);
    let a2 = mix(p[1], p[2], t[1], t[2]);
    let a3 = mix(p[2], p[3], t[2], t[3]);
    let b1 = mix(a1, a2, t[0], t[2]);
    let b2 = mix(a2, a3, t[1], t[3]);
    mix(b1, b2, t[1], t[2])
}

/// The animation of a bone. Attributes without channels are not touched.
#[derive(Clone, Debug)]
pub struct BoneClip {
    pub bone: Name,
    pub position: Option<[Channel; 3]>,
    pub rotation: Option<[Channel; 3]>,
    pub scale: Option<[Channel; 3]>,
}

impl BoneClip {
    pub fn new(bone: &str) -> Self {
        Self { bone: Name::new(bone), position: None, rotation: None, scale: None }
    }

    pub(super) fn length(&self) -> f32 {
        let channels = [&self.position, &self.rotation, &self.scale].into_iter().flatten().flatten();
        channels.map(Channel::last_time).fold(0.0, f32::max)
    }
}

#[derive(Clone, Debug)]
pub enum Event {
    /// Triggers an event of the entity's AI.
    Trigger(String),
    Script(Script),
}

impl Event {
    pub(super) fn run(&self, stage: &mut Stage) {
        match self {
            Self::Trigger(name) => stage.entity.fire_event(stage.session, name),
            Self::Script(script) => {
                script.eval(&mut stage.molang());
            }
        }
    }
}

/// Animates bones with key frames.
#[derive(Clone, Debug)]
pub struct Clip {
    pub looping: bool,
    /// Stay at the end instead of going back to the bind pose.
    pub hold: bool,
    /// Seconds before the animation starts for the first time.
    pub start_delay: Script,
    /// Seconds between the end and the next start.
    pub loop_delay: Script,
    pub blend_weight: Script,
    /// Calculates the next value of `query.anim_time`. By default time simply passes.
    pub time_update: Option<Script>,
    /// Starts from the bind pose instead of adding to the animations before this one.
    pub override_previous: bool,
    pub bones: Vec<BoneClip>,
    pub events: Vec<(f32, Event)>,
}

impl Default for Clip {
    fn default() -> Self {
        Self {
            looping: false,
            hold: false,
            start_delay: Script::constant(0.0.into()),
            loop_delay: Script::constant(0.0.into()),
            blend_weight: Script::constant(1.0.into()),
            time_update: None,
            override_previous: false,
            bones: Vec::new(),
            events: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Combine {
    Add,
    Multiply,
}

impl Clip {
    pub(super) fn play(&self, length: f32, stage: &mut Stage, state: &mut PlayState, time: f32, weight: f32) {
        if state.started.is_none() {
            stage.clock.anim_time = time;
            let delay = stage.number(&self.start_delay);
            state.started = Some(delay);
            state.anim_time = time - delay;
        }
        stage.clock.anim_time = state.anim_time;
        if !self.looping && !self.hold && state.anim_time > length {
            self.advance(length, stage, state);
            return;
        }
        let frame = state.anim_time..state.anim_time + stage.clock.delta_time;
        for (_, event) in self.events.iter().filter(|(time, _)| frame.contains(time)) {
            event.run(stage);
        }
        let weight = weight * stage.number(&self.blend_weight);
        if weight > 0.0 {
            for bone in &self.bones {
                self.play_bone(bone, stage, state.anim_time, weight);
            }
        }
        self.advance(length, stage, state);
    }

    fn play_bone(&self, clip: &BoneClip, stage: &mut Stage, anim_time: f32, weight: f32) {
        let Some(index) = stage.entity.pose.as_ref().and_then(|p| p.bone_index(clip.bone)) else { return };
        let parts = [
            (&clip.position, Combine::Add),
            (&clip.rotation, Combine::Add),
            (&clip.scale, Combine::Multiply),
        ];
        let now = stage.clock.global_time;
        for (part, (channels, combine)) in parts.into_iter().enumerate() {
            for (axis, channel) in channels.iter().flatten().enumerate() {
                let Some((bind, track)) = attribute(stage, index, part, axis) else { return };
                let previous = track.exact(now).unwrap_or(bind);
                let base = if self.override_previous { bind } else { previous };
                let value = channel.eval(stage, anim_time, base);
                let value = if combine == Combine::Add { base + value } else { base * value };
                if let Some((_, track)) = attribute(stage, index, part, axis) {
                    track.set(now, value * weight + previous * (1.0 - weight));
                }
            }
        }
    }

    /// Moves on to the next frame.
    fn advance(&self, length: f32, stage: &mut Stage, state: &mut PlayState) {
        if state.anim_time >= length {
            state.finished = true;
            if self.looping {
                let delay = match state.loop_delay {
                    Some(delay) => delay,
                    None => stage.number(&self.loop_delay),
                };
                state.loop_delay = Some(delay);
                if state.anim_time >= length + delay {
                    state.anim_time = 0.0;
                    // Evaluated again at the end of the next loop.
                    state.loop_delay = None;
                }
            }
        }
        stage.clock.anim_time = state.anim_time;
        state.anim_time = match &self.time_update {
            Some(script) => stage.number(script),
            None => state.anim_time + stage.clock.delta_time,
        };
        if self.hold {
            state.anim_time = state.anim_time.min(length);
        }
    }
}

/// The bind value and the track of one attribute: `part` is position, rotation or scale.
fn attribute<'a>(stage: &'a mut Stage, bone: usize, part: usize, axis: usize) -> Option<(f32, &'a mut Track)> {
    let bone = stage.entity.pose.as_mut()?.bones.get_mut(bone)?;
    Some(match part {
        0 => (bone.bind.position[axis], &mut bone.tracks.position[axis]),
        1 => (bone.bind.rotation[axis], &mut bone.tracks.rotation[axis]),
        _ => (bone.bind.scale[axis], &mut bone.tracks.scale[axis]),
    })
}
