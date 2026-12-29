//! What happens to meshes before they are written.

mod faces;
mod raytracing;

use super::mesh::{Mesh, MeshBuilder, MeshEntry, Purpose};
use crate::model::ShadingMode;
use crate::pack::PackData;
use indexmap::IndexMap;
use rustc_hash::FxBuildHasher;

/// Which optimisations to run on the meshes of an export chunk.
#[derive(Clone, Copy)]
pub struct Optimiser<'a> {
    pub data: &'a PackData,
    pub enabled: bool,
    /// Nearby chunks are split into smaller sections than those in the background.
    pub foreground: bool,
}

impl Optimiser<'_> {
    /// The entries to write for a mesh. The first one represents the whole mesh for viewports, and
    /// a group with the parts to render may follow it.
    pub fn run(&self, mesh: Mesh) -> Vec<MeshEntry> {
        let config = &self.data.config;
        if !self.enabled {
            return vec![MeshEntry::Mesh(mesh)];
        }
        let mut entries = if config.run_raytracing_optimiser {
            let threshold =
                if self.foreground { config.fg_fullness_threshold } else { config.bg_fullness_threshold };
            raytracing::optimise(mesh, threshold, config.raytracing_optimiser_use_mesh_subsets)
        } else {
            vec![MeshEntry::Mesh(mesh)]
        };
        if config.run_face_optimiser {
            for entry in &mut entries {
                if let MeshEntry::Mesh(mesh) = entry {
                    faces::optimise(config, &self.data.atlas, mesh);
                }
            }
        }
        entries
    }
}

/// Combines meshes that are drawn in the same way into one. The materials end up in subsets.
pub fn merge_materials(entries: Vec<MeshEntry>, name_prefix: &str) -> Vec<MeshEntry> {
    type Key = (Purpose, bool, ShadingMode, i8, String);
    let mut merged: IndexMap<Key, MeshBuilder, FxBuildHasher> = IndexMap::default();
    for entry in entries {
        // Groups consist of meshes that are in the list as well.
        let MeshEntry::Mesh(mesh) = entry else { continue };
        let key = (mesh.purpose, mesh.double_sided, mesh.shading, mesh.emission, mesh.extra_data.clone());
        let builder = merged.entry(key).or_insert_with(|| MeshBuilder::new(mesh.empty_like()));
        builder.append_with_subsets(&mesh);
    }
    let mut res: Vec<MeshEntry> = Vec::with_capacity(merged.len());
    for ((purpose, double_sided, ..), builder) in merged {
        let mut mesh = builder.mesh;
        mesh.name = format!("{name_prefix}_{}", purpose.id() * 2 + i32::from(double_sided));
        if res.iter().any(|other| other.name() == mesh.name) {
            mesh.name = format!("{}_{}_{}_{}", mesh.name, mesh.shading.name(), mesh.emission, res.len());
        }
        res.push(MeshEntry::Mesh(mesh));
    }
    res
}
