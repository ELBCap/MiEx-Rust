//! Converts one chunk of the exported world.

use super::geometry::GeometryWriter;
use super::miex::{ChunkFile, IndividualBlock, PointLocator};
use super::writer::{List, UsdWriter};
use super::{write_material_slots, Context};
use crate::export::ExportError;
use crate::materials::{make_safe_name, UsedMaterials};
use std::path::Path;

/// What the file that refers to a chunk has to know about it.
pub struct ConvertedChunk {
    pub name: String,
    pub is_foreground: bool,
    pub materials: UsedMaterials,
    pub individual_blocks: Vec<IndividualBlock>,
}

/// Writes a file with everything that is visible while working, and one with what is different
/// for rendering.
pub fn convert(context: &Context, input: &Path) -> Result<ConvertedChunk, ExportError> {
    let mut chunk = ChunkFile::open(input)?;
    let name = chunk.name.clone();
    let mut geometry = GeometryWriter { context, material_prefix: "/chunk/materials.", used: UsedMaterials::new() };
    let mut proxy = context.create(&context.chunks_folder.join(format!("{name}.usd")))?;
    let mut render = context.create(&context.chunks_folder.join(format!("{name}_render.usd")))?;
    context.write_header(&mut proxy, "chunk");
    context.write_header(&mut render, "chunk");
    let animations = geometry.write_animations(&name, &chunk.animated_blocks)?;

    let kind = |w: &mut UsdWriter| w.metadata("kind", "component");
    let mut result = Ok(());
    proxy.prim("def Xform", "chunk", kind, |proxy| {
        render.prim("def Xform", "chunk", kind, |render| {
            for w in [&mut *proxy, &mut *render] {
                write_point_locators(w, &chunk.point_locators);
            }
            result = write_meshes(&mut chunk, &mut geometry, proxy, render);
            for w in [proxy, render] {
                geometry.write_animated_blocks(w, &name, &chunk.animated_blocks, &animations);
                write_material_slots(w, &geometry.used);
            }
        });
    });
    proxy.finish()?;
    render.finish()?;
    result?;
    Ok(ConvertedChunk {
        name,
        is_foreground: chunk.is_foreground,
        materials: geometry.used,
        individual_blocks: chunk.individual_blocks,
    })
}

fn write_meshes(
    chunk: &mut ChunkFile,
    geometry: &mut GeometryWriter,
    proxy: &mut UsdWriter,
    render: &mut UsdWriter,
) -> Result<(), ExportError> {
    for name in std::mem::take(&mut chunk.root_meshes) {
        geometry.context.check_cancelled()?;
        if let Some(node) = chunk.node(&name)? {
            geometry.write_node(node, proxy, Some(render));
        }
    }
    Ok(())
}

fn write_point_locators(w: &mut UsdWriter, locators: &[PointLocator]) {
    if locators.is_empty() {
        return;
    }
    w.plain_prim("def Scope", "pointLocators", |w| {
        for locator in locators {
            w.plain_prim("def Points", &make_safe_name(&locator.name), |w| {
                w.attribute("point3f[]", "points", List(&locator.points));
                w.attribute("token", "visibility", "invisible");
            });
        }
    });
}
