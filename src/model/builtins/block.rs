//! Blocks that are defined in the `builtins` folders of the packs.

use super::definition::{load_all, Definition, Definitions, Subject};
use crate::expression::{Position, SyntaxError};
use crate::model::baked::{AnimationHandler, BakeContext, BakedBlockState};
use crate::model::{Animates, BlockStateHandler, DefaultTexture, Model};
use crate::pack::tints::Tint;
use crate::pack::PackData;
use crate::util::json::{Object, ObjectExt};
use std::sync::Arc;

pub(super) struct BlockDefinition {
    pub definition: Definition,
    pub tint: Option<Tint>,
    animation: Option<Arc<AnimationHandler>>,
}

impl BlockDefinition {
    pub fn load(data: &PackData) -> Definitions<Self> {
        load_all(data, "blockstates", "blocks", Self::compile)
    }

    fn compile(data: &Object) -> Result<Self, SyntaxError> {
        let definition = Definition::compile(data)?;
        let flag = |name| data.get_bool(name).unwrap_or(false);
        let animation = flag("isAnimated").then(|| {
            Arc::new(AnimationHandler {
                duration: data.get_f32("animationDuration").unwrap_or(1.0),
                position_dependent: definition.uses_location || flag("isLocationDependent"),
                random_offset_xz: flag("animationRandomOffsetXZ"),
                random_offset_y: flag("animationRandomOffsetY"),
                animates: Animates {
                    topology: flag("animatedTopology"),
                    points: flag("animatedPoints"),
                    uvs: flag("animatedUVs"),
                    vertex_colors: flag("animatedVertexColors"),
                },
                ..AnimationHandler::default()
            })
        });
        Ok(Self { definition, tint: data.field("tint").map(Tint::from_json), animation })
    }
}

impl BlockStateHandler for BlockDefinition {
    fn bake(&self, ctx: &BakeContext) -> BakedBlockState {
        let mut model = Model::new(&ctx.state.name, ctx.state.flags.double_sided);
        let subject = Subject {
            position: Position::of_block(ctx.pos),
            time: ctx.animation.map_or(0.0, |frame| frame.time),
            ..Subject::new(&ctx.state.name, ctx.properties)
        };
        let location_dependent = self.definition.build(ctx.session, subject, &mut model);
        let mut models = Vec::new();
        if !model.faces.is_empty() {
            model.calculate_occlusions();
            if let Some(animation) = &self.animation {
                model.animates = animation.animates;
            }
            models.push(vec![Arc::new(model)]);
            ctx.apply_extra_animation(&mut models);
        }
        let mut res = BakedBlockState::new(ctx, models, self.animation.clone());
        res.location_dependent = location_dependent;
        res
    }

    fn default_texture(&self) -> DefaultTexture {
        DefaultTexture { texture: self.definition.default_texture, apply_tint: true }
    }

    fn needs_connection_info(&self) -> bool {
        self.definition.uses_location
    }
}
