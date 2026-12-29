//! Attribute values that depend on the texture, such as `${frameId(offset=1)}`.

use crate::color::Color;
use crate::pack::mcmeta::McMeta;
use crate::pack::{color_map_id, PackData};
use crate::util::json::{json, number, Value};
use crate::util::with_namespace;
use std::sync::Arc;

/// Samples are not looped by USD, so they have to cover any range that a scene could use.
pub const LAST_FRAME: f32 = 10000.0;

/// How much earlier than its frame a sample is, so that it is outside of the motion blur of that
/// frame. A second sample just before it prevents interpolation.
const SAMPLE_OFFSETS: [f32; 2] = [0.301, 0.3];

#[derive(Clone, Debug, PartialEq)]
pub enum Evaluated {
    Number(f32),
    Numbers(Vec<f32>),
    Text(String),
    /// The time and value of each keyframe.
    Samples(Vec<(f32, f32)>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Function {
    FrameId,
    FrameScale,
    InterpFactor,
    BiomeColor,
    AnimData,
}

pub struct Expression {
    function: Function,
    arguments: Vec<(String, String)>,
    meta: Arc<McMeta>,
}

struct Step {
    time: f32,
    duration: f32,
    frame: i32,
}

impl Expression {
    pub fn parse(data: &PackData, text: &str, texture: &str) -> Option<Self> {
        let text = text.trim().strip_prefix("${")?.strip_suffix('}')?;
        let (function, arguments) = text.split_once('(').unwrap_or((text, ""));
        let arguments = arguments.trim_end().trim_end_matches(')').split(',').filter_map(|a| a.split_once('='));
        let arguments = arguments.map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_lowercase())).collect();
        // The function can be for another texture, as in `@texture@_overlay.frameId`.
        let function = function.trim().replace("@texture@", texture);
        let (texture, function) = function.rsplit_once('.').unwrap_or((texture, &function));
        let function = match function.to_ascii_lowercase().as_str() {
            "frameid" => Function::FrameId,
            "framescale" => Function::FrameScale,
            "interpfactor" => Function::InterpFactor,
            "biomecolor" => Function::BiomeColor,
            "animdata" => Function::AnimData,
            _ => return None,
        };
        Some(Self { function, arguments, meta: data.mcmeta(texture).unwrap_or_default() })
    }

    fn argument(&self, name: &str) -> Option<&str> {
        self.arguments.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    fn switch(&self, name: &str) -> bool {
        self.argument(name) == Some("true")
    }

    fn power_of_two(&self) -> f32 {
        if self.switch("powerof2") { self.meta.power_of_two_scale_compensation() } else { 1.0 }
    }

    fn offset(&self) -> usize {
        let offset: i64 = self.argument("offset").and_then(|v| v.parse().ok()).unwrap_or(0);
        offset.rem_euclid(self.meta.frames.len().max(1) as i64) as usize
    }

    fn steps(&self, offset: usize, frame_time: f32) -> impl Iterator<Item = Step> + '_ {
        let mut frames = self.meta.frames.iter().cycle().skip(offset);
        let mut time = 0.0;
        std::iter::from_fn(move || {
            if time > LAST_FRAME {
                return None;
            }
            let (frame, ticks) = *frames.next().unwrap_or(&(0, 1));
            // Broken files must not lead to an endless number of steps.
            let duration = (ticks as f32 * frame_time).max(0.05);
            let step = Step { time, duration, frame };
            time += duration;
            Some(step)
        })
    }

    /// The value for an attribute of the given type.
    pub fn evaluate(&self, data: &PackData, kind: &str) -> Evaluated {
        let frame_time = data.config.animated_textures_frame_time_multiplier;
        match self.function {
            Function::FrameId => {
                let mut previous = 0.0;
                let samples = self.steps(self.offset(), frame_time).flat_map(|step| {
                    let value = self.frame_offset(step.frame);
                    let values = [std::mem::replace(&mut previous, value), value];
                    [0, 1].map(|i| (step.time - SAMPLE_OFFSETS[i], values[i]))
                });
                Evaluated::Samples(samples.collect())
            }
            // Rises over the duration of each frame, and falls back when the next frame starts.
            Function::InterpFactor => {
                let samples = self.steps(0, frame_time).flat_map(|step| {
                    [(step.time - SAMPLE_OFFSETS[0], 1.0), (step.time - SAMPLE_OFFSETS[1], 0.0)]
                });
                Evaluated::Samples(samples.collect())
            }
            Function::FrameScale => {
                let scale = self.meta.frame_count as f32 / self.power_of_two();
                let scale = if self.switch("inverse") { 1.0 / scale } else { scale };
                if is_pair(kind) { Evaluated::Numbers(vec![1.0, scale]) } else { Evaluated::Number(scale) }
            }
            Function::BiomeColor => self.biome_color(data, kind),
            Function::AnimData => Evaluated::Text(self.animation_data(frame_time)),
        }
    }

    /// The value for every frame of the scene up to [`LAST_FRAME`], where that is different from
    /// [`Self::evaluate`].
    pub fn curve(&self, data: &PackData) -> Option<Vec<f32>> {
        let frame_time = data.config.animated_textures_frame_time_multiplier;
        let count = |step: &Step| step.duration.ceil() as usize;
        match self.function {
            Function::FrameId => {
                let values = self.steps(self.offset(), frame_time).flat_map(|step| {
                    let last = self.meta.frame_count - 1;
                    let frame = if self.switch("reverse") { last - step.frame } else { step.frame };
                    let value = frame as f32 / self.meta.frame_count as f32 * self.power_of_two();
                    std::iter::repeat(value).take(count(&step))
                });
                Some(values.collect())
            }
            Function::InterpFactor => {
                let values = self.steps(0, frame_time);
                Some(values.flat_map(|step| (0..count(&step)).map(move |i| i as f32 / step.duration)).collect())
            }
            _ => None,
        }
    }

    /// How far to move the texture coordinates to show a frame. The first frame is at the top of
    /// the image, and textures move in the opposite direction of their coordinates.
    fn frame_offset(&self, frame: i32) -> f32 {
        let last = self.meta.frame_count - 1;
        let mut value = -((if self.switch("reverse") { frame } else { last - frame }) as f32);
        if self.switch("negative") {
            value = -value;
        }
        if self.argument("normalised").unwrap_or("true") == "true" {
            value /= self.meta.frame_count as f32;
        }
        value * self.power_of_two()
    }

    fn biome_color(&self, data: &PackData, kind: &str) -> Evaluated {
        let map = color_map_id(&with_namespace(self.argument("type").unwrap_or("grass")));
        let biome = data.biome(&with_namespace(self.argument("biome").unwrap_or("plains")));
        let Color { r, g, b, a } = biome.color(map).unwrap_or(Color::WHITE);
        let kind = kind.to_ascii_lowercase();
        if kind.contains('2') {
            Evaluated::Numbers(vec![r, g])
        } else if kind.contains('4') || kind.contains("rgba") {
            Evaluated::Numbers(vec![r, g, b, a])
        } else if kind.contains('3') || kind.contains("rgb") || kind.contains("color") {
            Evaluated::Numbers(vec![r, g, b])
        } else {
            Evaluated::Number(r)
        }
    }

    fn animation_data(&self, frame_time: f32) -> String {
        let keyframe = |(frame, duration): &(i32, i32)| json!({ "frame": frame, "duration": duration });
        let keyframes: Value = self.meta.frames.iter().map(keyframe).collect();
        json!({
            "fps": number(20.0 / frame_time),
            "frameCount": self.meta.frame_count,
            "interpolate": self.meta.interpolate,
            "keyframes": keyframes,
        })
        .to_string()
    }
}

/// Whether the type has two components, of which only the second one is animated.
pub fn is_pair(kind: &str) -> bool {
    matches!(kind, "float2" | "half2" | "double2")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expression(function: Function, arguments: &[(&str, &str)]) -> Expression {
        let arguments = arguments.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        let meta = McMeta { frames: vec![(0, 2), (1, 3)], frame_count: 4, ..Default::default() };
        Expression { function, arguments, meta: Arc::new(meta) }
    }

    #[test]
    fn frame_offsets() {
        assert_eq!(expression(Function::FrameId, &[]).frame_offset(0), -0.75);
        assert_eq!(expression(Function::FrameId, &[("reverse", "true")]).frame_offset(1), -0.25);
        let arguments = [("negative", "true"), ("normalised", "false")];
        assert_eq!(expression(Function::FrameId, &arguments).frame_offset(1), 2.0);
    }

    #[test]
    fn steps_repeat_and_wrap() {
        let frames = |offset: &str| {
            let expression = expression(Function::FrameId, &[("offset", offset)]);
            let steps = expression.steps(expression.offset(), 1.0).take(3);
            steps.map(|s| (s.time, s.frame)).collect::<Vec<_>>()
        };
        assert_eq!(frames("0"), [(0.0, 0), (2.0, 1), (5.0, 0)]);
        assert_eq!(frames("-1"), [(0.0, 1), (3.0, 0), (5.0, 1)]);
        let empty = Expression { meta: Arc::default(), ..expression(Function::FrameId, &[]) };
        assert_eq!(empty.steps(0, 0.0).nth(1).unwrap().time, 0.05);
    }
}
