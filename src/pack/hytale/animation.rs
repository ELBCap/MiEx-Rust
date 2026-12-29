//! `.blockyanim` files, which animate the nodes of a model.

use crate::math::Vec3;
use crate::model::baked::AnimationHandler;
use crate::model::Animates;
use crate::util::json::{JsonExt, ObjectExt, Value};
use rustc_hash::FxHashMap;
use std::sync::Arc;

/// Times in the files are in frames.
const FRAME_RATE: f32 = 60.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Interpolation {
    Hold,
    Linear,
    Smooth,
}

#[derive(Clone, Copy, Debug)]
struct Keyframe {
    /// Seconds.
    time: f32,
    value: [f32; 4],
    interpolation: Interpolation,
}

/// A value that changes over time.
#[derive(Debug)]
pub struct Channel {
    /// Never empty.
    keyframes: Vec<Keyframe>,
    duration: f32,
    /// Stay on the last keyframe instead of starting again.
    hold_last: bool,
}

#[derive(Debug, Default)]
pub struct NodeAnimation {
    pub position: Option<Channel>,
    pub orientation: Option<Channel>,
    pub stretch: Option<Channel>,
    pub visible: Option<Channel>,
    pub uv_offset: Option<Channel>,
}

#[derive(Debug)]
pub struct HytaleAnimation {
    /// Seconds.
    pub duration: f32,
    /// By the name of the node.
    pub nodes: FxHashMap<String, NodeAnimation>,
}

impl Keyframe {
    fn parse(value: &Value) -> Self {
        let delta = value.field("delta");
        let axis = |name, default| delta.and_then(|d| d.get_f32(name)).unwrap_or(default);
        let value_at = match delta.and_then(|d| d.boolean()) {
            Some(visible) => [f32::from(u8::from(visible)), 0.0, 0.0, 1.0],
            None => [axis("x", 0.0), axis("y", 0.0), axis("z", 0.0), axis("w", 1.0)],
        };
        Self {
            time: value.get_f32("time").unwrap_or(0.0) / FRAME_RATE,
            value: value_at,
            interpolation: match value.get_text("interpolationType").as_deref() {
                Some("linear") => Interpolation::Linear,
                Some("smooth") => Interpolation::Smooth,
                _ => Interpolation::Hold,
            },
        }
    }
}

/// A rotation has two quaternions, and interpolation only takes the short way between those that
/// point in the same direction.
fn align(value: [f32; 4], reference: [f32; 4]) -> [f32; 4] {
    let dot: f32 = value.iter().zip(reference).map(|(a, b)| a * b).sum();
    if dot < 0.0 { value.map(|v| -v) } else { value }
}

impl Channel {
    fn parse(value: Option<&Value>, duration: f32, hold_last: bool) -> Option<Self> {
        let keyframes = value?.as_array()?.iter().filter(|k| k.is_object());
        let keyframes: Vec<_> = keyframes.map(Keyframe::parse).collect();
        (!keyframes.is_empty()).then_some(Self { keyframes, duration, hold_last })
    }

    pub fn vector(&self, time: f32) -> Vec3 {
        let [x, y, z, _] = self.sample(time, |value, _| value);
        Vec3::new(x, y, z)
    }

    /// A quaternion, which is not normalised.
    pub fn rotation(&self, time: f32) -> [f32; 4] {
        self.sample(time, align)
    }

    fn sample(&self, time: f32, align: fn([f32; 4], [f32; 4]) -> [f32; 4]) -> [f32; 4] {
        let (frames, duration) = (&self.keyframes, self.duration);
        let last = frames.len() - 1;
        if self.hold_last && time >= frames[last].time || duration <= 0.0 {
            return frames[last].value;
        }
        let mut time = time.rem_euclid(duration);
        let at = |i: usize| frames[i % frames.len()];
        let current = (0..frames.len()).find(|i| {
            let (this, next) = (at(*i), at(i + 1));
            this.time <= time && (next.time > time || next.time < this.time)
        });
        let i = current.unwrap_or_else(|| {
            // Before the first keyframe, which is on the way there from the last one.
            time += duration;
            last
        });
        let (from, to) = (at(i), at(i + 1));
        let end = if to.time < from.time { to.time + duration } else { to.time };
        let t = (time - from.time) / (end - from.time).max(0.00001);
        let target = align(to.value, from.value);
        match from.interpolation {
            Interpolation::Hold => from.value,
            Interpolation::Linear => std::array::from_fn(|c| from.value[c] + (target[c] - from.value[c]) * t),
            Interpolation::Smooth => {
                let before = align(at(i + frames.len() - 1).value, from.value);
                let after = align(at(i + 2).value, target);
                let (t2, t3) = (t * t, t * t * t);
                std::array::from_fn(|c| {
                    let start_slope = (target[c] - before[c]) / 2.0;
                    let end_slope = (after[c] - from.value[c]) / 2.0;
                    (2.0 * t3 - 3.0 * t2 + 1.0) * from.value[c]
                        + (t3 - 2.0 * t2 + t) * start_slope
                        + (3.0 * t2 - 2.0 * t3) * target[c]
                        + (t3 - t2) * end_slope
                })
            }
        }
    }
}

impl HytaleAnimation {
    pub fn parse(value: &Value) -> Self {
        let duration = value.get_f32("duration").unwrap_or(0.0) / FRAME_RATE;
        let hold_last = value.get_bool("holdLastKeyframe").unwrap_or(false);
        let nodes = value.get_object("nodeAnimations").into_iter().flatten().filter(|(_, n)| n.is_object());
        let nodes = nodes.map(|(name, node)| {
            let channel = |name| Channel::parse(node.field(name), duration, hold_last);
            let node = NodeAnimation {
                position: channel("position"),
                orientation: channel("orientation"),
                stretch: channel("shapeStretch"),
                visible: channel("shapeVisible"),
                uv_offset: channel("shapeUvOffset"),
            };
            (name.clone(), node)
        });
        Self { duration, nodes: nodes.collect() }
    }

    /// How the exporter sees the animation.
    pub fn handler(self: Arc<Self>) -> AnimationHandler {
        let any = |test: fn(&NodeAnimation) -> bool| self.nodes.values().any(test);
        AnimationHandler {
            duration: self.duration,
            animates: Animates {
                topology: any(|n| n.visible.is_some()),
                points: any(|n| n.position.is_some() || n.orientation.is_some() || n.stretch.is_some()),
                uvs: any(|n| n.uv_offset.is_some()),
                vertex_colors: false,
            },
            source: Some(self),
            ..AnimationHandler::default()
        }
    }

    /// The animation behind a handler, if it comes from one of these files.
    pub fn of(handler: &AnimationHandler) -> Option<&Self> {
        handler.source.as_ref()?.downcast_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    fn channel(keyframes: Value, hold_last: bool) -> Channel {
        Channel::parse(Some(&keyframes), 1.0, hold_last).unwrap()
    }

    #[test]
    fn interpolates_and_loops() {
        let linear = channel(
            json!([
                { "time": 15, "delta": { "x": 1.0 }, "interpolationType": "linear" },
                { "time": 45, "delta": { "x": 3.0 }, "interpolationType": "linear" },
            ]),
            false,
        );
        let at = |time: f32| linear.vector(time).x;
        assert_eq!((at(0.25), at(0.5), at(0.75)), (1.0, 2.0, 3.0));
        // Halfway back to the first one, seen from both ends of the loop.
        assert!((at(1.0) - 2.0).abs() < 1e-5 && (at(0.0) - 2.0).abs() < 1e-5);
        assert!((at(-0.5) - 2.0).abs() < 1e-5);
        let held = channel(json!([{ "time": 0, "delta": { "x": 1 } }, { "time": 30, "delta": { "x": 2 } }]), true);
        assert_eq!((held.vector(0.4).x, held.vector(5.0).x), (1.0, 2.0));
        assert!(Channel::parse(Some(&json!([])), 1.0, false).is_none());
    }

    #[test]
    fn rotates_the_short_way() {
        let rotation = channel(
            json!([
                { "time": 0, "delta": { "w": 1.0 }, "interpolationType": "smooth" },
                { "time": 30, "delta": { "y": -0.1, "w": -0.99 }, "interpolationType": "smooth" },
            ]),
            false,
        );
        let [_, y, _, w] = rotation.rotation(0.25);
        assert!(w > 0.9 && (y - 0.05).abs() < 0.01);
    }

    #[test]
    fn survives_an_animation_without_duration() {
        let keyframes = json!([{ "time": 5, "delta": true, "interpolationType": "linear" }]);
        let channel = Channel::parse(Some(&keyframes), 0.0, false).unwrap();
        assert_eq!(channel.vector(3.0).x, 1.0);
    }
}
