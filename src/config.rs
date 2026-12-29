//! `miex_config.json`: per-block lists and export settings.

use crate::color::Gamut;
use crate::pack::tags::Tags;
use crate::util::json::{self, JsonExt, Object, Value};
use crate::util::{log, with_namespace};
use rustc_hash::{FxHashMap, FxHashSet};

pub type NameSet = FxHashSet<String>;

trait FromConfig: Sized {
    fn from_config(value: &Value) -> Option<Self>;
    fn to_config(&self) -> Value;
}

impl FromConfig for bool {
    fn from_config(value: &Value) -> Option<Self> {
        value.boolean()
    }

    fn to_config(&self) -> Value {
        (*self).into()
    }
}

impl FromConfig for i32 {
    fn from_config(value: &Value) -> Option<Self> {
        value.i32()
    }

    fn to_config(&self) -> Value {
        (*self).into()
    }
}

impl FromConfig for f32 {
    fn from_config(value: &Value) -> Option<Self> {
        value.f32()
    }

    fn to_config(&self) -> Value {
        json::number(*self)
    }
}

impl FromConfig for String {
    fn from_config(value: &Value) -> Option<Self> {
        value.text()
    }

    fn to_config(&self) -> Value {
        self.as_str().into()
    }
}

macro_rules! config {
    (
        lists { $($list:ident = $list_key:literal,)* }
        values { $($(#[$doc:meta])* $value:ident: $type:ty = $default:expr, $value_key:literal;)* }
    ) => {
        #[derive(Clone, Debug)]
        pub struct Config {
            $(pub $list: NameSet,)*
            pub lod_priority: FxHashMap<String, i32>,
            $($(#[$doc])* pub $value: $type,)*
            pub gamut: Gamut,
        }

        impl Default for Config {
            fn default() -> Self {
                Self {
                    $($list: NameSet::default(),)*
                    lod_priority: FxHashMap::default(),
                    $($value: $default,)*
                    gamut: Gamut::AcesCg,
                }
            }
        }

        impl Config {
            /// Applies the contents of a config file on top of the current settings.
            pub fn apply(&mut self, data: &Object, tags: &Tags) {
                $(apply_list(&mut self.$list, data, $list_key, tags);)*
                apply_priorities(&mut self.lod_priority, data, tags);
                $(if let Some(value) = data.get($value_key).and_then(<$type>::from_config) {
                    self.$value = value;
                })*
                match Gamut::from_name(&self.render_gamut) {
                    Some(gamut) => self.gamut = gamut,
                    None => log::warn(format_args!("Unknown render gamut in the config: {}", self.render_gamut)),
                }
            }

            /// All settings other than the lists and priorities, in the order of a config file.
            pub fn values_to_json(&self) -> Object {
                let mut res = Object::new();
                $(res.insert($value_key.to_owned(), self.$value.to_config());)*
                res
            }

            pub fn list_names() -> &'static [&'static str] {
                &[$($list_key,)*]
            }

            pub fn list(&self, name: &str) -> Option<&NameSet> {
                match name {
                    $($list_key => Some(&self.$list),)*
                    _ => None,
                }
            }
        }
    };
}

config! {
    lists {
        liquid = "liquid",
        waterlogged = "waterlogged",
        transparent_occlusion = "transparentOcclusion",
        leaves_occlusion = "leavesOcclusion",
        detailed_occlusion = "detailedOcclusion",
        no_occlusion = "noOcclusion",
        banned_materials = "bannedMaterials",
        individual_blocks = "individualBlocks",
        cave_blocks = "caveBlocks",
        random_offset = "randomOffset",
        random_y_offset = "randomYOffset",
        force_biome_color = "forceBiomeColor",
        force_no_biome_color = "forceNoBiomeColor",
        double_sided = "doubleSided",
        random_animation_xz_offset = "randomAnimationXZOffset",
        random_animation_y_offset = "randomAnimationYOffset",
        lod_no_uv_scale = "lodNoUVScale",
        lod_no_scale = "lodNoScale",
        ignore_atlas = "ignoreAtlas",
        no_face_optimisation = "noFaceOptimisation",
        separate_mesh_for_blocks = "separateMeshForBlocks",
        export_entity_as_blocks = "exportEntityAsBlocks",
    }
    values {
        run_optimiser: bool = true, "runOptimiser";
        run_raytracing_optimiser: bool = true, "runRaytracingOptimiser";
        run_face_optimiser: bool = true, "runFaceOptimiser";
        raytracing_optimiser_use_mesh_subsets: bool = true, "raytracingOptimiserUseMeshSubsets";
        fg_fullness_threshold: f32 = 0.15, "fgFullnessThreshold";
        bg_fullness_threshold: f32 = 0.01, "bgFullnessThreshold";
        /// Width of an exported mesh in chunks, for new export regions.
        chunk_size: i32 = 16, "chunkSize";
        biome_blend_radius: i32 = 8, "biomeBlendRadius";
        smooth_biome_colors: bool = true, "smoothBiomeColors";
        remove_caves_search_radius: i32 = 4, "removeCavesSearchRadius";
        remove_caves_search_energy: i32 = 5, "removeCavesSearchEnergy";
        remove_caves_surface_radius: i32 = 16, "removeCavesSurfaceRadius";
        remove_caves_air_cost: i32 = 1, "removeCavesAirCost";
        remove_caves_cave_block_cost: i32 = 5, "removeCavesCaveBlockCost";
        animated_textures_frame_time_multiplier: f32 = 1.0, "animatedTexturesFrameTimeMultiplier";
        block_size_in_units: f32 = 16.0, "blockSizeInUnits";
        block_centered_xz_on_origin: bool = true, "blockCenteredXZOnOrigin";
        atlas_max_resolution: i32 = 4096, "atlasMaxResolution";
        atlas_max_tile_resolution: i32 = 256, "atlasMaxTileResolution";
        export_vertex_color_as_display_color: bool = false, "exportVertexColorAsDisplayColor";
        export_display_color: bool = true, "exportDisplayColor";
        vertex_color_gamma: f32 = 1.0, "vertexColorGamma";
        calculate_ambient_occlusion: bool = false, "calculateAmbientOcclusion";
        export_ambient_occlusion_as_display_opacity: bool = false, "exportAmbientOcclusionAsDisplayOpacity";
        calculate_corner_uvs: bool = false, "calculateCornerUVs";
        subdivide_models_for_corners: bool = false, "subdivideModelsForCorners";
        render_gamut: String = "ACEScg".into(), "renderGamut";
        /// MiB of memory to set aside for each export thread, for chunks of size 16.
        memory_per_thread: i32 = 1024, "memoryPerThread";
        force_double_sided_on_everything: bool = false, "forceDoubleSidedOnEverything";
        min_cube_size: f32 = -1.0, "minCubeSize";
        prevent_z_fighting: bool = true, "preventZFighting";
        max_material_name_length: i32 = -1, "maxMaterialNameLength";
        use_geometry_subsets: bool = false, "useGeometrySubsets";
        use_indexed_uvs: bool = true, "useIndexedUVs";
        use_indexed_vertex_colors: bool = true, "useIndexedVertexColors";
        use_indexed_normals: bool = true, "useIndexedNormals";
        use_point_instancers_for_individual_blocks: bool = true, "usePointInstancersForIndividualBlocks";
        use_point_instancers_for_animated_blocks: bool = true, "usePointInstancersForAnimatedBlocks";
        animated_blocks_point_instancer_time_offset_merge_radius: i32 = 6,
            "animatedBlocksPointInstancerTimeOffsetMergeRadius";
        use_single_point_instancer: bool = true, "useSinglePointInstancer";
        individual_blocks_occlusion_culling: bool = false, "individualBlocksOcclusionCulling";
        allow_block_animations: bool = true, "allowBlockAnimations";
        animation_frame_rate: f32 = 24.0, "animationFrameRate";
        animation_start_frame: f32 = 0.0, "animationStartFrame";
        animation_end_frame: f32 = 24000.0, "animationEndFrame";
        usd_meters_per_unit: f32 = 1.0, "usdMetersPerUnit";
        default_localisation: String = "en_us".into(), "defaultLocalisation";
        fill_world_borders: bool = false, "fillWorldBorders";
        calculate_lighting: bool = false, "calculateLighting";
        block_lighting_additive: bool = false, "blockLightingAdditive";
        move_transparent_faces: bool = true, "moveTransparentFaces";
    }
}

/// Expands comma-free names and `#tags`. Resources that are not blocks are left as they are.
fn expand(value: &Value, tags: &Tags) -> Vec<String> {
    let names: Vec<String> = match value {
        Value::Array(items) => items.iter().filter_map(JsonExt::text).collect(),
        other => other.text().into_iter().collect(),
    };
    names.iter().flat_map(|n| tags.expand(n)).collect()
}

fn apply_list(list: &mut NameSet, data: &Object, key: &str, tags: &Tags) {
    if let Some(value) = data.get(&format!("{key}.remove")) {
        for name in expand(value, tags) {
            list.remove(&name);
        }
    }
    if let Some(value) = data.get(&format!("{key}.add")) {
        list.extend(expand(value, tags));
    }
    if let Some(value) = data.get(key) {
        *list = expand(value, tags).into_iter().collect();
    }
}

fn apply_priorities(map: &mut FxHashMap<String, i32>, data: &Object, tags: &Tags) {
    let entries = |value: &Value| -> Vec<(String, i32)> {
        let Some(entries) = value.as_object() else { return Vec::new() };
        let entries = entries.iter().filter_map(|(k, v)| Some((k, v.i32()?)));
        entries.flat_map(|(k, v)| tags.expand(k).into_iter().map(move |n| (n, v))).collect()
    };
    if let Some(value) = data.get("lodPriority.remove") {
        let names = match value {
            Value::Object(entries) => entries.keys().map(|k| with_namespace(k)).collect(),
            other => expand(other, tags),
        };
        for name in names {
            map.remove(&name);
        }
    }
    if let Some(value) = data.get("lodPriority.add") {
        map.extend(entries(value));
    }
    if let Some(value) = data.get("lodPriority") {
        *map = entries(value).into_iter().collect();
    }
}

/// Entities that become blocks unless a config says otherwise, with the names of all versions.
pub const ENTITIES_AS_BLOCKS: [&str; 9] = [
    "minecraft:item_frame",
    "minecraft:frame",
    "minecraft:ItemFrame",
    "minecraft:glow_item_frame",
    "minecraft:glow_frame",
    "minecraft:GlowItemFrame",
    "minecraft:painting",
    "minecraft:block_display",
    "minecraft:item_display",
];

const DEFAULTS: &str = include_str!("../assets/default_data/base_resource_pack/miex_config_defaults.json");

impl Config {
    /// The built-in defaults, before any pack changes them.
    pub fn defaults(tags: &Tags) -> Self {
        let mut res = Self::default();
        match json::parse(DEFAULTS) {
            Ok(Value::Object(data)) => res.apply(&data, tags),
            Ok(_) => {}
            Err(e) => log::error(format_args!("Invalid default configuration: {e}")),
        }
        res.export_entity_as_blocks.extend(ENTITIES_AS_BLOCKS.map(str::to_owned));
        // The overlay of the side of grass blocks is composited in the material, so the face
        // needs the biome colour even though its model does not ask for it.
        res.force_biome_color.insert("minecraft:block/grass_block_side".into());
        res
    }

    pub fn apply_value(&mut self, value: &Value, tags: &Tags) {
        if let Value::Object(data) = value {
            self.apply(data, tags);
        } else {
            log::warn("A miex_config.json file does not contain an object");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_lists_in_order() {
        let tags = Tags::default();
        let mut config = Config::defaults(&tags);
        assert!(config.liquid.contains("minecraft:water"));
        assert!(config.force_biome_color.contains("minecraft:block/grass_block_side"));
        let data = json::parse(r#"{"liquid.add": ["mod:oil"], "liquid.remove": ["water"], "chunkSize": 4}"#).unwrap();
        config.apply_value(&data, &tags);
        assert!(config.liquid.contains("mod:oil") && !config.liquid.contains("minecraft:water"));
        assert_eq!(config.chunk_size, 4);
    }
}
