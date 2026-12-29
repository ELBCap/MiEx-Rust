//! Writes blocks that are copies of the same geometry.

use super::geometry::{color_type, Component};
use super::mesh::ColorSet;
use super::miex::{BlockId, IndividualBlock};
use super::writer::{Each, List, Target, UsdWriter};
use crate::config::Config;
use crate::util::log;
use rustc_hash::FxHashMap;

pub const BASE_MESHES: &str = "individualBlocksBaseMeshes";

/// The names of the prims with the geometry of the instances.
pub type BaseMeshes = FxHashMap<BlockId, String>;

/// Instances of any number of prototypes.
#[derive(Default)]
pub struct Instances {
    pub prototypes: Vec<String>,
    positions: Vec<[f32; 3]>,
    indices: Vec<i32>,
    colors: Vec<InstanceColors>,
}

struct InstanceColors {
    name: String,
    components: usize,
    values: Vec<f32>,
}

impl Instances {
    /// Adds instances. `prototypes` are indices into the list of prototypes.
    pub fn add(&mut self, positions: &[[f32; 3]], prototypes: impl Iterator<Item = i32>, colors: &[ColorSet]) {
        for set in colors {
            if !self.colors.iter().any(|c| c.name == set.name) {
                let components = set.values.components;
                self.colors.push(InstanceColors { name: set.name.clone(), components, values: Vec::new() });
            }
        }
        let start = self.positions.len();
        self.positions.extend_from_slice(positions);
        self.indices.extend(prototypes);
        for InstanceColors { name, components, values } in &mut self.colors {
            values.resize(start * *components, 1.0);
            if let Some(set) = colors.iter().find(|c| c.name == *name) {
                for value in set.flat().take(positions.len()) {
                    values.extend((0..*components).map(|i| value.get(i).copied().unwrap_or(1.0)));
                }
            }
            values.resize(self.positions.len() * *components, 1.0);
        }
    }

    pub fn write(&self, w: &mut UsdWriter, name: &str, content: impl FnOnce(&mut UsdWriter)) {
        w.prim("def PointInstancer", name, |w| w.metadata("kind", "subcomponent"), |w| {
            w.attribute("rel", "prototypes", Each(self.prototypes.iter().map(|p| Target(p))));
            w.attribute("point3f[]", "positions", List(&self.positions));
            w.attribute("int[]", "protoIndices", List(&self.indices));
            for InstanceColors { name, components, values } in &self.colors {
                let values = Each(values.chunks_exact(*components).map(Component));
                w.face_varying(color_type(*components), &format!("primvars:{name}"), values);
            }
            content(w);
        });
    }
}

/// Moves a prim.
pub fn write_position(w: &mut UsdWriter, position: [f32; 3]) {
    w.attribute("double3", "xformOp:translate", position);
    w.attribute("uniform token[]", "xformOpOrder", List(&["xformOp:translate"]));
}

pub fn write_individual_blocks(w: &mut UsdWriter, config: &Config, blocks: &[IndividualBlock], base: &BaseMeshes) {
    let known = blocks.iter().filter_map(|block| match base.get(&block.id) {
        Some(name) => Some((block, name)),
        None => {
            log::error_once(format_args!("The geometry of the individual block {:?} is missing", block.id));
            None
        }
    });
    let prototype = |name: &str| format!("/world/{BASE_MESHES}/{name}");
    let instance_name = |name: &str| name.trim_start_matches("_class_").to_owned();
    if !config.use_point_instancers_for_individual_blocks {
        for (block, name) in known {
            for (i, position) in block.positions.iter().enumerate() {
                let metadata = |w: &mut UsdWriter| {
                    w.metadata("inherits", Target(&prototype(name)));
                    w.metadata("instanceable", true);
                    w.metadata("kind", "subcomponent");
                };
                let name = format!("{}_{i}", instance_name(name));
                w.prim("def Xform", &name, metadata, |w| write_position(w, *position));
            }
        }
        return;
    }
    let mut all = Instances::default();
    for (block, name) in known {
        let index = all.prototypes.len() as i32;
        all.prototypes.push(prototype(name));
        all.add(&block.positions, block.positions.iter().map(|_| index), &block.color_sets);
        if !config.use_single_point_instancer {
            std::mem::take(&mut all).write(w, &instance_name(name), |_| {});
        }
    }
    if config.use_single_point_instancer {
        all.write(w, "individual_blocks", |_| {});
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instances_without_colors_are_white() {
        let mut instances = Instances::default();
        let positions = [[0.0; 3], [1.0; 3]];
        let light = ColorSet::from_data("light".into(), 2, vec![0.25, 0.5], vec![0]);
        instances.add(&positions[..1], [0].into_iter(), &[]);
        instances.add(&positions, [1, 1].into_iter(), &[light]);
        instances.add(&positions[..1], [2].into_iter(), &[]);
        assert_eq!(instances.indices, [0, 1, 1, 2]);
        assert_eq!(instances.colors[0].values, [1.0, 1.0, 0.25, 0.5, 1.0, 1.0, 1.0, 1.0]);
    }
}
