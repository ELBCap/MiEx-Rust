//! ReFramed: blocks with the shape of a model and the textures of the blocks inside. The mod
//! creates its models in code, so there are no files for the names in its blockstate files.

use crate::model::custom::{CustomModel, FrameModel, FrameSlot};
use crate::model::{Model, TexId};
use crate::session::Session;

const FRAME: &str = "reframed:block/framed_block";
const ACCENT: &str = "reframed:block/framed_accent_block";

/// The names of the models with the shapes for the first and for the second block. `~` stands
/// for the folder of the mod.
#[rustfmt::skip]
const SHAPES: &[(&str, &str, &str)] = &[
    ("cube", "block/cube", ""),
    ("small_cube", "~small_cube/base", ""),
    ("small_cubes_step", "~small_cube/base", "~small_cube/step/base"),
    ("small_cubes_step_reverse", "~small_cube/step/base", "~small_cube/base"),
    ("slab", "block/slab", ""),
    ("double_slab", "block/slab", "block/slab_top"),
    ("stair", "~stair/straight", ""),
    ("outers_stair", "~stair/double_outer", ""),
    ("inner_stair", "~stair/inner", ""),
    ("outer_stair", "~stair/outer", ""),
    ("outer_side_stair", "~stair/outer_side", ""),
    ("stairs_cube", "~stair/straight", "~stair/cube/straight"),
    ("outers_stairs_cube", "~stair/double_outer", "~stair/cube/double_outer"),
    ("inner_stairs_cube", "~stair/inner", "~stair/cube/inner"),
    ("outer_stairs_cube", "~stair/outer", "~stair/cube/outer"),
    ("outer_side_stairs_cube", "~stair/outer_side", "~stair/cube/outer_side"),
    ("half_stair_down", "~half_stair/down", ""),
    ("half_stair_side", "~half_stair/side", ""),
    ("half_stairs_slab_down", "~half_stair/down", "~half_stair/slab/down"),
    ("half_stairs_slab_side", "~half_stair/side", "~half_stair/slab/side"),
    ("half_stairs_stair_down", "~half_stair/down", "~half_stair/stair/down"),
    ("half_stairs_stair_side", "~half_stair/side", "~half_stair/stair/side"),
    ("half_stairs_stair_reverse", "~half_stair/stair/side", "~half_stair/side"),
    ("step", "~step/down", ""),
    ("steps_slab", "~step/down", "~step/slab/down"),
    ("steps_slab_side", "~step/side", "~step/slab/side"),
    ("pillar", "~pillar", ""),
    ("wall_inventory", "~wall/inventory/default", ""),
    ("wall_core", "~wall/pillar/core", ""),
    ("wall_pillar_low", "~wall/pillar/low", ""),
    ("wall_pillar_tall", "~wall/pillar/tall", ""),
    ("wall_pillar_none", "~wall/pillar/none", ""),
    ("wall_side_low", "~wall/side/low", ""),
    ("wall_side_tall", "~wall/side/tall", ""),
    ("wall_low_e", "~wall/junction/low", ""),
    ("wall_tall_e", "~wall/junction/tall", ""),
    ("wall_low_i", "~wall/junction/low_i", ""),
    ("wall_tall_i", "~wall/junction/tall_i", ""),
    ("wall_low_tall_i", "~wall/junction/low_tall_i", ""),
    ("wall_low_c", "~wall/junction/low_c", ""),
    ("wall_tall_c", "~wall/junction/tall_c", ""),
    ("wall_low_tall_c", "~wall/junction/low_tall_c", ""),
    ("wall_tall_low_c", "~wall/junction/tall_low_c", ""),
    ("wall_low_t", "~wall/junction/low_t", ""),
    ("wall_tall_t", "~wall/junction/tall_t", ""),
    ("wall_tall_low_c_t", "~wall/junction/tall_low_c_t", ""),
    ("wall_tall_i_low_t", "~wall/junction/tall_i_low_t", ""),
    ("wall_low_i_tall_t", "~wall/junction/low_i_tall_t", ""),
    ("wall_low_tall_c_t", "~wall/junction/low_tall_c_t", ""),
    ("wall_low_c_tall_t", "~wall/junction/low_c_tall_t", ""),
    ("wall_tall_c_low_t", "~wall/junction/tall_c_low_t", ""),
    ("wall_low_x", "~wall/junction/low_x", ""),
    ("wall_tall_x", "~wall/junction/tall_x", ""),
    ("wall_tall_i_low_i_x", "~wall/junction/tall_i_low_i_x", ""),
    ("wall_tall_low_t_x", "~wall/junction/tall_low_t_x", ""),
    ("wall_tall_c_low_c_x", "~wall/junction/tall_c_low_c_x", ""),
    ("wall_tall_t_low_x", "~wall/junction/tall_t_low_x", ""),
    ("pillars_wall_inventory", "~pillar", "~wall/full/inventory/sides"),
    ("pillars_wall_low", "~wall/full/pillar/low", "~wall/full/side/low"),
    ("pillars_wall_tall", "~wall/full/pillar/tall", "~wall/full/side/tall"),
    ("pane_inventory", "~pane", ""),
    ("pane_post", "block/glass_pane_post", ""),
    ("pane_side", "block/glass_pane_side", ""),
    ("pane_side_alt", "block/glass_pane_side_alt", ""),
    ("pane_noside", "block/glass_pane_noside", ""),
    ("pane_noside_alt", "block/glass_pane_noside_alt", ""),
    ("trapdoor_open", "block/oak_trapdoor_open", ""),
    ("trapdoor_bottom", "block/oak_trapdoor_bottom", ""),
    ("trapdoor_top", "block/oak_trapdoor_top", ""),
    ("door_inventory", "~door", ""),
    ("button_inventory", "block/button_inventory", ""),
    ("button", "block/button", ""),
    ("button_pressed", "block/button_pressed", ""),
    ("post", "~post", ""),
    ("fence_inventory", "~fence/inventory", ""),
    ("fence_core", "~fence/core", ""),
    ("fence_side_off", "~fence/side_off", ""),
    ("fence_side_on", "~fence/side_on", ""),
    ("post_fence_inventory", "~post", "~fence/full/inventory"),
    ("post_fence_side", "~fence/full/side_core", "~fence/full/side_bars"),
    ("slabs_stair", "~slabs_stair/slab", "~slabs_stair/step"),
    ("slabs_stair_side", "~slabs_stair/side/slab", "~slabs_stair/side/step"),
    ("slabs_outer_stair", "~slabs_stair/outer/slab", "~slabs_stair/outer/cube"),
    ("slabs_outer_stair_side", "~slabs_stair/outer/side/slab", "~slabs_stair/outer/side/cube"),
    ("slabs_inner_stair", "~slabs_stair/inner/slab", "~slabs_stair/inner/half_stair"),
    ("slabs_inner_stair_side", "~slabs_stair/inner/side/slab", "~slabs_stair/inner/side/half_stair"),
    ("steps_cross", "~step/down", "~step/cross"),
    ("half_stairs_cube_stair", "~half_stair/base", "~half_stair/stair/cube"),
    ("half_stairs_cube_stair_side", "~half_stair/base_side", "~half_stair/stair/cube_side"),
    ("half_stairs_step_stair_1", "~half_stair/base", "~half_stair/stair/step_1"),
    ("half_stairs_step_stair_side_1", "~half_stair/base_side", "~half_stair/stair/step_side_1"),
    ("half_stairs_step_stair_2", "~half_stair/base", "~half_stair/stair/step_2"),
    ("half_stairs_step_stair_side_2", "~half_stair/base_side", "~half_stair/stair/step_side_2"),
    ("slabs_half_inventory", "block/slab", "~half_layer/slab/east/layer_4"),
    ("steps_half_inventory", "~step/down", "~half_layer/slab/east/layer_4"),
    ("half_slab", "~half_slab/default", ""),
    ("half_slabs_slab", "~half_slab/default", "~half_slab/complement"),
];

/// The shapes of the model `reframed:<name>_special`.
fn shapes(name: &str) -> Option<[String; 2]> {
    if let Some((_, first, second)) = SHAPES.iter().find(|(n, _, _)| *n == name) {
        return Some([first, second].map(|s| s.replacen('~', "reframed:block/", 1)));
    }
    let (kind, size) = name.rsplit_once('_')?;
    let size: u32 = size.parse().ok()?;
    let layer = |folder: &str| format!("reframed:block/half_layer/{folder}/layer_{size}");
    let none = String::new;
    Some(match kind {
        "layer" if size == 8 => ["block/cube".to_owned(), none()],
        "layer" => [format!("block/snow_height{}", size * 2), none()],
        "half_layer" => [layer("east"), none()],
        "half_layer_side" => [layer("side"), none()],
        "second_half_layer" => [none(), layer("slab/east")],
        "second_half_layer_side" => [none(), layer("slab/side")],
        "slabs_layer" => ["block/slab".to_owned(), format!("reframed:block/layer_top/layer_{size}")],
        _ => return None,
    })
}

pub fn model(session: &Session, name: &str, double_sided: bool) -> Option<Model> {
    let shapes = shapes(name.strip_prefix("reframed:")?.strip_suffix("_special")?)?;
    let mut model = Model::new(name, double_sided);
    for (shape, texture) in shapes.iter().zip([FRAME, ACCENT]).filter(|(shape, _)| !shape.is_empty()) {
        let mut shape = (*session.models.get(session, shape, double_sided)).clone();
        shape.resolve_textures();
        shape.textures.clear();
        for face in &mut shape.faces {
            (face.texture, face.tint_index) = (TexId::new(texture), -1);
        }
        model.add_texture(texture, texture);
        model.add_model(&shape, None);
    }
    let slot = |texture, paths| FrameSlot { texture, paths };
    model.custom = Some(CustomModel::new(FrameModel { slots: vec![slot(FRAME, &["s1"]), slot(ACCENT, &["s2"])] }));
    model.update_occludes();
    Some(model)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_shapes() {
        assert_eq!(shapes("stairs_cube").unwrap(), ["reframed:block/stair/straight", "reframed:block/stair/cube/straight"]);
        assert_eq!(shapes("layer_3").unwrap()[0], "block/snow_height6");
        assert_eq!(shapes("half_layer_side_12").unwrap()[0], "reframed:block/half_layer/side/layer_12");
        assert_eq!(shapes("second_half_layer_2").unwrap(), ["", "reframed:block/half_layer/slab/east/layer_2"]);
        assert!(shapes("layer_x").is_none() && shapes("other_2").is_none());
    }
}
