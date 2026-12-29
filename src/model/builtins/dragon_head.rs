//! The head of the ender dragon, whose parts are not simple boxes in one place.

use super::banner::facing_angle;
use crate::model::baked::{BakeContext, BakedBlockState, BlockFlags};
use crate::model::{BlockStateHandler, DefaultTexture, Direction, Model};
use std::sync::Arc;

/// Box, area of the texture (with V pointing up) and rotation around X and Y.
type Cube = ([f32; 6], [f32; 4], f32, f32);

const CUBES: [Cube; 7] = [
    // The skull.
    ([-8.0, 0.0, -8.0, 8.0, 16.0, 8.0], [7.0, 12.125, 11.0, 14.125], 0.0, 0.0),
    // The upper and lower jaw.
    ([-6.0, 4.0, 6.0, 6.0, 9.0, 22.0], [11.0, 11.9375, 14.5, 13.25], 0.0, 0.0),
    ([-6.0, -1.5, 5.5, 6.0, 2.5, 21.5], [11.0, 10.6875, 14.5, 11.9375], -10.0, 0.0),
    // The nostrils.
    ([3.0, 9.0, 18.0, 5.0, 11.0, 22.0], [7.0, 15.625, 7.75, 16.0], 0.0, 0.0),
    ([-5.0, 9.0, 18.0, -3.0, 11.0, 22.0], [7.0, 15.625, 7.75, 16.0], 0.0, 180.0),
    // The ears.
    ([3.0, 16.0, -4.0, 5.0, 20.0, 2.0], [0.0, 15.375, 1.0, 16.0], 0.0, 0.0),
    ([-5.0, 16.0, -4.0, -3.0, 20.0, 2.0], [3.0, 15.375, 4.0, 16.0], 0.0, 0.0),
];
const SCALE: f32 = 0.75;

pub(super) struct DragonHeadHandler;

pub(super) fn is_dragon_head(name: &str) -> bool {
    matches!(name, "minecraft:dragon_head" | "minecraft:dragon_wall_head")
}

impl BlockStateHandler for DragonHeadHandler {
    fn bake(&self, ctx: &BakeContext) -> BakedBlockState {
        let is_wall = ctx.state.name.contains("_wall_");
        let offset = if is_wall { [8.0, 4.0, 6.0] } else { [8.0, 0.0, 9.5] };
        let mut model = Model::new("skull", false);
        model.add_texture("#texture", "minecraft:entity/enderdragon/dragon");
        for (bounds, [u0, v0, u1, v1], rotate_x, rotate_y) in CUBES {
            let bounds = std::array::from_fn(|i| bounds[i] * SCALE + offset[i % 3]);
            let uv = [u0, 16.0 - v1, u1, 16.0 - v0];
            model.add_entity_cube(bounds, uv, "#texture", rotate_x, rotate_y, &Direction::ALL);
        }
        let angle = if is_wall {
            facing_angle(ctx.properties)
        } else {
            ctx.properties.i32("rotation").unwrap_or(0) as f32 / 16.0 * 360.0 + 180.0
        };
        model.rotate(0.0, angle % 360.0, 0.0, false);

        let mut res = BakedBlockState::new(ctx, vec![vec![Arc::new(model)]], None);
        res.tint = None;
        res.flags = BlockFlags {
            random_offset: false,
            random_y_offset: false,
            double_sided: false,
            random_animation_xz_offset: false,
            random_animation_y_offset: false,
            lod_no_uv_scale: true,
            lod_no_scale: true,
            lod_priority: 0,
            ..ctx.state.flags
        };
        res
    }

    fn default_texture(&self) -> DefaultTexture {
        DefaultTexture { texture: "minecraft:entity/enderdragon/dragon", apply_tint: false }
    }
}
