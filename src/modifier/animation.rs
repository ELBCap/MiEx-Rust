//! Modifiers that move, tint or change the UVs of the vertices of a block over time.

use super::context::ModifierContext;
use super::graph::Graph;
use crate::math::Vec3;
use crate::model::baked::{AnimationHandler, BakeContext, RandomOffsetMethod};
use crate::model::{Model, ModelFace};
use crate::util::json::{Object, ObjectExt};
use std::sync::Arc;

/// One file with an animation.
pub struct Animation {
    graph: Graph,
    /// Seconds.
    duration: f32,
    position_dependent: bool,
    ignore_biome: bool,
    random_offset_xz: bool,
    random_offset_y: bool,
    random_offset_method: Option<RandomOffsetMethod>,
    random_offset_noise_scale: Option<f32>,
}

impl Animation {
    pub fn new(data: &Object, graph: Graph) -> Self {
        let flag = |name| data.get_bool(name).unwrap_or(false);
        Self {
            graph,
            duration: data.get_f32("duration").unwrap_or(1.0),
            position_dependent: flag("positionDependent"),
            ignore_biome: flag("positionDependentIgnoreBiome"),
            random_offset_xz: flag("randomOffsetXZ"),
            random_offset_y: flag("randomOffsetY"),
            random_offset_method: match data.get_text("randomOffsetMethod").as_deref() {
                Some("random") => Some(RandomOffsetMethod::Random),
                Some("noise") => Some(RandomOffsetMethod::Noise),
                _ => None,
            },
            random_offset_noise_scale: data.get_f32("randomOffsetNoiseScale"),
        }
    }

    /// The time since the animation last started over. Several animations on the same block can
    /// have different durations.
    fn local_time(&self, time: f32) -> f32 {
        if self.duration > 0.0 {
            let loops = time / self.duration;
            (loops - loops.floor()) * self.duration
        } else {
            0.0
        }
    }
}

/// The `animate` modifiers of a block.
pub struct AnimationModifiers {
    pub handler: Arc<AnimationHandler>,
    animations: Vec<Arc<Animation>>,
}

impl AnimationModifiers {
    /// Returns nothing when there are no animations.
    pub fn new(animations: Vec<Arc<Animation>>) -> Option<Self> {
        let duration = animations.iter().map(|a| a.duration).reduce(AnimationHandler::combine_durations)?;
        let mut handler = AnimationHandler { duration, ..AnimationHandler::default() };
        for animation in &animations {
            handler.position_dependent |= animation.position_dependent;
            handler.ignore_biome |= animation.ignore_biome;
            handler.random_offset_xz |= animation.random_offset_xz;
            handler.random_offset_y |= animation.random_offset_y;
            handler.random_offset_method = animation.random_offset_method.unwrap_or(handler.random_offset_method);
            handler.random_offset_noise_scale =
                animation.random_offset_noise_scale.unwrap_or(handler.random_offset_noise_scale);
            let animates = animation.graph.animates();
            handler.animates.points |= animates.points;
            handler.animates.uvs |= animates.uvs;
            handler.animates.vertex_colors |= animates.vertex_colors;
        }
        Some(Self { handler: Arc::new(handler), animations })
    }

    /// Changes the model to how it looks at a time in seconds.
    pub fn apply(&self, ctx: &BakeContext, model: &mut Model, time: f32) {
        model.animates.points |= self.handler.animates.points;
        model.animates.uvs |= self.handler.animates.uvs;
        model.animates.vertex_colors |= self.handler.animates.vertex_colors;

        let position = [ctx.pos.x, ctx.pos.y, ctx.pos.z];
        let mut modifier = ModifierContext::new(&ctx.state.name, ctx.properties, position);
        for face in &mut model.faces {
            self.apply_to_face(&mut modifier, face, time);
        }
    }

    fn apply_to_face(&self, ctx: &mut ModifierContext, face: &mut ModelFace, time: f32) {
        let tint = face.color.unwrap_or([1.0; 3]);
        ctx.face_center = face.center();
        ctx.face_normal = face.normal();
        ctx.face_tint = Vec3::from_array(tint);
        ctx.face_tint_index = face.tint_index;
        ctx.face_direction = face.direction;
        for (point, uv) in face.points.iter_mut().zip(&mut face.uvs) {
            ctx.vertex_position = *point;
            ctx.vertex_uv = *uv;
            ctx.vertex_tint = tint;
            for animation in &self.animations {
                ctx.time = animation.local_time(time);
                animation.graph.run(ctx);
            }
            *point = ctx.vertex_position;
            *uv = ctx.vertex_uv;
            // A face has one colour, so the last vertex that changes it decides.
            if ctx.vertex_tint != tint {
                face.color = Some(ctx.vertex_tint);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Direction, FaceData, ShadingMode};
    use crate::nbt::Compound;
    use crate::util::json::json;

    fn animate(face: &mut ModelFace, data: crate::util::json::Value, time: f32) -> Arc<AnimationHandler> {
        let data = data.as_object().unwrap();
        let graph = Graph::compile(data.get_object("nodes").unwrap(), ["run"]).unwrap();
        let modifiers = AnimationModifiers::new(vec![Arc::new(Animation::new(data, graph))]).unwrap();
        let properties = Compound::default();
        modifiers.apply_to_face(&mut ModifierContext::new("minecraft:stone", &properties, [0; 3]), face, time);
        modifiers.handler
    }

    #[test]
    fn moves_and_tints_vertices() {
        let size = [0.0, 0.0, 0.0, 16.0, 16.0, 16.0];
        let mut face = ModelFace::from_box(size, Direction::Up, &FaceData::default(), false, ShadingMode::default());
        let before = face.clone();
        let handler = animate(
            &mut face,
            json!({"duration": 2, "nodes": {
                "time": {"type": "getTime"},
                "position": {"type": "getVertexPosition"},
                "offset": {"type": "makeFloat3", "y": {"connect": "time"}},
                "moved": {"type": "add", "a": {"connect": "position"}, "b": {"connect": "offset"}},
                "run": {"type": "setVertexPosition", "position": {"connect": "moved"}},
            }}),
            5.0,
        );
        assert!(handler.duration == 2.0 && handler.animates.points && !handler.animates.vertex_colors);
        assert_eq!(face.color, None);
        for (after, before) in face.points.iter().zip(&before.points) {
            assert_eq!(*after, [before[0], before[1] + 1.0, before[2]]);
        }

        face.color = Some([0.5; 3]);
        let darken = json!({"nodes": {
            "tint": {"type": "getVertexTint"},
            "run": {"type": "setVertexTint", "tint": {"connect": "half"}},
            "half": {"type": "multiply", "a": {"connect": "tint"}, "b": 0.5},
        }});
        animate(&mut face, darken, 0.0);
        assert_eq!(face.color, Some([0.25; 3]));
    }
}
