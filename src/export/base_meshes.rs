//! Writes the geometry of blocks that are referenced.

use super::area::Cover;
use super::blended_biome::BlendedBiome;
use super::faces::{empty_mesh, face_color, resolve_tint, Placement, TextureInfo};
use super::instances::InstanceId;
use super::mesh::{Face, MeshBuilder, Units};
use super::occlusion::FaceVisibility;
use super::settings::Region;
use crate::model::baked::ModelRef;
use crate::session::Session;
use crate::util::binary::BinaryWrite;
use indexmap::{IndexMap, IndexSet};
use std::io::{self, Write};

/// All places share the same geometry, so they all get the colours in the middle of the region.
fn default_biome(session: &Session, region: &Region) -> BlendedBiome {
    let (x, z) = region.center();
    let height = session.world_height(x, z, region.bounds.min[1], region.bounds.max[1]);
    let mut res = BlendedBiome::new();
    res.add_biome(session.biomes.get(session.world_biome(x, height.unwrap_or(0), z)), &[1.0; 8]);
    res
}

pub fn write(session: &Session, region: &Region, ids: &IndexSet<InstanceId>, out: &mut impl Write) -> io::Result<()> {
    let biome = default_biome(session, region);
    let mut visibility = FaceVisibility::default();
    out.put_len(ids.len())?;
    ids.iter().try_for_each(|id| write_block(session, id, &biome, &mut visibility, out))
}

fn write_block(
    session: &Session,
    id: &InstanceId,
    biome: &BlendedBiome,
    visibility: &mut FaceVisibility,
    out: &mut impl Write,
) -> io::Result<()> {
    let config = &session.config;
    let state = session.baked(id.block, id.pos);
    let mut models: Vec<ModelRef> = Vec::new();
    state.collect_models(session, id.pos, &mut models);
    visibility.update(&models, Cover::default(), &[], config.calculate_corner_uvs);
    let tints = state.tint.as_ref().filter(|_| !config.force_no_biome_color.contains(&*state.name));
    // The origin is in the centre of the block.
    let placement = Placement::at([-8.0; 3]);

    let mut meshes: IndexMap<&'static str, MeshBuilder> = IndexMap::new();
    let faces = models.iter().flat_map(|model| model.faces.iter().map(move |face| (model, face)));
    for (i, (model, face)) in faces.enumerate() {
        let texture = TextureInfo::new(session, model.texture(face.texture));
        if texture.is_banned {
            continue;
        }
        let Some(uvs) = placement.uvs(face, texture.atlas) else { continue };
        let tint = resolve_tint(tints, face.tint_index, &texture, biome, false);
        let color = face_color(face, tint.as_deref(), false);
        let builder = meshes.entry(texture.name).or_insert_with(|| {
            let mut mesh = empty_mesh(session, &texture, face, &model.extra_data);
            (mesh.name, mesh.animated_texture) = (texture.name.to_owned(), false);
            MeshBuilder::new(mesh)
        });
        builder.mesh.double_sided |= model.double_sided || face.double_sided;
        builder.add_face(&Face {
            points: placement.points(face),
            uvs,
            corner_uvs: visibility.corner_uvs(i, face),
            normal: face.normal().to_array(),
            colors: color.as_slice(),
        });
    }

    id.write(out)?;
    out.put_str(&state.name)?;
    out.put_len(meshes.len())?;
    let units = Units::new(config.block_size_in_units, config.block_centered_xz_on_origin);
    for mut builder in meshes.into_values() {
        builder.mesh.weld();
        builder.mesh.write(out, units)?;
    }
    Ok(())
}
