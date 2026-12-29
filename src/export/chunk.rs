//! Turns the blocks of an export chunk into meshes and writes them to a file.

use super::ambient_occlusion::AmbientOcclusion;
use super::area::{is_instanced, kind, Area, Cell, Cover, Lod, Scope, ENCLOSED};
use super::biome_blend::BiomeBlender;
use super::blended_biome::BlendedBiome;
use super::faces::{empty_mesh, face_color, resolve_tint, MeshKey, Placement, Textures};
use super::instances::{time_offset, AnimatedBlock, IndividualBlock, InstanceId};
use super::lighting::LightCache;
use super::mesh::{Face, FaceColors, Mesh, MeshBuilder, MeshEntry, Units, AMBIENT_OCCLUSION};
use super::occlusion::{subdivide, FaceVisibility};
use super::optimise::{merge_materials, Optimiser};
use super::ExportError;
use crate::ctm::CtmTexture;
use crate::entity::Entity;
use crate::math::Vec3;
use crate::model::baked::{BakedBlockState, BlockPos, ModelRef};
use crate::model::{Model, ModelFace};
use crate::modifier::{BlockModifiers, ModifierContext, VertexColor};
use crate::nbt::{Compound, Tag};
use crate::pack::tints::TintLayers;
use crate::util::binary::BinaryWrite;
use crate::util::intern::{intern, resolve};
use crate::util::noise;
use crate::util::progress::Progress;
use indexmap::IndexMap;
use rayon::prelude::*;
use rustc_hash::{FxBuildHasher, FxHashMap};
use smallvec::SmallVec;
use std::io::Write;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;

type OrderedMap<K, V> = IndexMap<K, V, FxBuildHasher>;

/// Height of the parts of a chunk that are handled in parallel. A multiple of the largest [`Lod`].
const SLICE: i32 = 64;

/// The number of world chunks after which the memory usage is checked.
const BATCH: usize = 64;

/// Meshes are written once they need this much memory, even if other parts of them follow.
const MAX_MEMORY: usize = 160 << 20;

/// A part of a region that gets its own file.
pub struct ExportChunk<'a> {
    pub scope: Scope<'a>,
    pub name: String,
    /// The first and the last chunk of the world.
    pub first: (i32, i32),
    pub last: (i32, i32),
    pub foreground: bool,
    /// The folder of the exported file.
    pub folder: &'a Path,
    pub progress: &'a Progress,
}

/// The heights to export, in independent parts. They may start below the region, because blocks
/// with less detail are aligned.
fn slices(scope: &Scope) -> impl Iterator<Item = Range<i32>> {
    let [min, max] = [scope.region().bounds.min[1], scope.region().bounds.max[1]];
    (min.div_euclid(SLICE) * SLICE..max).step_by(SLICE as usize).map(|start| start..start + SLICE)
}

impl<'a> ExportChunk<'a> {
    /// How many steps of the progress the export takes.
    pub fn steps(&self) -> u64 {
        let columns = i64::from(self.last.0 - self.first.0 + 1) * i64::from(self.last.1 - self.first.1 + 1);
        columns.max(0) as u64 * slices(&self.scope).count() as u64
    }

    /// Writes the file and returns the blocks that are referenced in it.
    pub fn export(&self, out: &mut impl Write) -> Result<Vec<InstanceId>, ExportError> {
        let (first, last) = (self.first, self.last);
        let lighting =
            self.scope.session.config.calculate_lighting.then(|| LightCache::new(&self.scope, first, last));
        let (meshes, roots) = Default::default();
        let mut writer = ChunkWriter { chunk: self, out, position: 0, meshes, roots };
        let mut header = Vec::new();
        header.put_str(&self.name)?;
        header.put_bool(self.foreground)?;
        writer.put(&header)?;

        let mut result = Part::default();
        let mut meshes: Vec<Vec<PartMesh>> = Vec::new();
        let mut memory = 0;
        let columns: Vec<(i32, i32)> =
            (first.1..=last.1).flat_map(|z| (first.0..=last.0).map(move |x| (x, z))).collect();
        for batch in columns.chunks(BATCH) {
            let tasks: Vec<_> = batch.iter().flat_map(|c| slices(&self.scope).map(move |slice| (*c, slice))).collect();
            let run = |mesher: &mut Mesher<'a, '_>, ((x, z), slice): ((i32, i32), Range<i32>)| {
                let part = mesher.export_slice(x, z, slice);
                self.progress.advance(1);
                part
            };
            let parts: Vec<Part> =
                tasks.into_par_iter().map_init(|| Mesher::new(self, lighting.as_ref()), run).collect();
            self.check_cancelled()?;
            for mut part in parts {
                memory += part.meshes.iter().map(|mesh| mesh.mesh.size()).sum::<usize>();
                meshes.push(std::mem::take(&mut part.meshes));
                result.append(part);
            }
            if memory >= MAX_MEMORY {
                writer.write_meshes(std::mem::take(&mut meshes))?;
                memory = 0;
            }
        }
        if !self.scope.session.config.export_entity_as_blocks.is_empty() {
            let (min, max) = ((first.0 * 16, first.1 * 16), (last.0 * 16 + 15, last.1 * 16 + 15));
            meshes.push(Mesher::new(self, None).export_entities(min, max).meshes);
        }
        writer.write_meshes(meshes)?;
        writer.finish(&result)?;
        Ok(result.individual.into_keys().collect())
    }

    fn check_cancelled(&self) -> Result<(), ExportError> {
        if self.progress.is_cancelled() { Err(ExportError::Cancelled) } else { Ok(()) }
    }
}

struct ChunkWriter<'a, 'b, W> {
    chunk: &'b ExportChunk<'a>,
    out: &'b mut W,
    position: i64,
    /// Where the parts of each mesh are in the file.
    meshes: OrderedMap<String, Vec<i64>>,
    /// The meshes that are not part of a group.
    roots: Vec<String>,
}

impl<W: Write> ChunkWriter<'_, '_, W> {
    fn put(&mut self, bytes: &[u8]) -> Result<(), ExportError> {
        self.out.write_all(bytes)?;
        self.position += bytes.len() as i64;
        Ok(())
    }

    /// Combines the parts of each mesh, optimises the meshes and writes them.
    fn write_meshes(&mut self, parts: Vec<Vec<PartMesh>>) -> Result<(), ExportError> {
        let (chunk, data) = (self.chunk, &**self.chunk.scope.session);
        let mut names: FxHashMap<MeshKey, String> = FxHashMap::default();
        let mut by_name: OrderedMap<String, Vec<Mesh>> = OrderedMap::default();
        for part in parts.into_iter().flatten() {
            let name = names.entry(part.key).or_insert_with(|| part.key.mesh_name(data, &part.mesh, chunk.folder));
            match by_name.get_mut(name) {
                Some(meshes) => meshes.push(part.mesh),
                None => {
                    by_name.insert(name.clone(), vec![part.mesh]);
                }
            }
        }
        let optimiser = Optimiser { data, enabled: chunk.scope.settings.optimise, foreground: chunk.foreground };
        let optimise = |(name, meshes): (String, Vec<Mesh>)| {
            if chunk.progress.is_cancelled() {
                return Vec::new();
            }
            let mut mesh = combine(meshes);
            mesh.name = name;
            mesh.weld();
            optimiser.run(mesh)
        };
        let by_name: Vec<_> = by_name.into_iter().collect();
        let units = Units::new(data.config.block_size_in_units, data.config.block_centered_xz_on_origin);
        let serialise = |entry: &MeshEntry| {
            let mut bytes = Vec::new();
            entry.write(&mut bytes, units).map(|()| bytes)
        };
        if data.config.use_geometry_subsets {
            let entries: Vec<Vec<MeshEntry>> = by_name.into_par_iter().map(optimise).collect();
            let prefix = format!("mesh_chunk_{}_{}", chunk.first.0, chunk.first.1);
            for entry in merge_materials(entries.into_iter().flatten().collect(), &prefix) {
                let bytes = serialise(&entry)?;
                self.write_entry(&entry, true, &bytes)?;
            }
        } else {
            // The largest meshes take most of the time, so they must not wait for each other.
            let run = |mesh| {
                let entries = optimise(mesh).into_iter().map(|entry| Ok((serialise(&entry)?, entry)));
                entries.collect::<Result<Vec<_>, std::io::Error>>()
            };
            let written: Vec<_> = by_name.into_par_iter().with_max_len(1).map(run).collect();
            for entries in written {
                let entries = entries?;
                let groups = entries.iter().filter_map(|(_, entry)| match entry {
                    MeshEntry::Group(group) => Some(group),
                    MeshEntry::Mesh(_) => None,
                });
                let is_child = |name: &str| groups.clone().flat_map(|group| &group.children).any(|c| c == name);
                for (bytes, entry) in &entries {
                    self.write_entry(entry, !is_child(entry.name()), bytes)?;
                }
            }
        }
        chunk.check_cancelled()
    }

    fn write_entry(&mut self, entry: &MeshEntry, is_root: bool, bytes: &[u8]) -> Result<(), ExportError> {
        let name = entry.name();
        let positions = self.meshes.entry(name.to_owned()).or_default();
        if positions.is_empty() && is_root {
            self.roots.push(name.to_owned());
        }
        positions.push(self.position);
        self.put(bytes)
    }

    /// Writes everything except for the meshes, and where they are.
    fn finish(&mut self, content: &Part) -> Result<(), ExportError> {
        let config = &self.chunk.scope.session.config;
        let units = Units::new(config.block_size_in_units, config.block_centered_xz_on_origin);
        let mut end = Vec::new();
        end.put_len(self.meshes.len())?;
        for (name, positions) in &self.meshes {
            end.put_str(name)?;
            end.put_len(positions.len())?;
            positions.iter().try_for_each(|position| end.put_i64(*position))?;
        }
        end.put_strs(&self.roots)?;
        end.put_len(content.animated.len())?;
        content.animated.iter().try_for_each(|(id, block)| block.write(id, &mut end, units))?;
        end.put_len(content.individual.len())?;
        content.individual.iter().try_for_each(|(id, block)| block.write(id, &mut end))?;
        end.put_len(content.locators.len())?;
        for (name, points) in &content.locators {
            end.put_str(name)?;
            end.put_len(points.len())?;
            points.iter().try_for_each(|point| end.put_f32s(point))?;
        }
        end.put_i64(self.position)?;
        self.put(&end)
    }
}

/// Combines meshes with the same material.
fn combine(meshes: Vec<Mesh>) -> Mesh {
    let mut meshes = meshes.into_iter();
    let first = meshes.next().unwrap_or_default();
    if meshes.len() == 0 {
        return first;
    }
    let mut builder = MeshBuilder::new(first.empty_like());
    builder.append(&first);
    for mesh in meshes {
        builder.mesh.double_sided |= mesh.double_sided;
        builder.append(&mesh);
    }
    builder.mesh
}

/// The faces of one [`MeshKey`] in a part of a chunk.
struct PartMesh {
    key: MeshKey,
    mesh: Mesh,
}

/// What a part of a chunk contains.
#[derive(Default)]
struct Part {
    meshes: Vec<PartMesh>,
    individual: OrderedMap<InstanceId, IndividualBlock>,
    animated: OrderedMap<InstanceId, AnimatedBlock>,
    locators: OrderedMap<String, Vec<[f32; 3]>>,
}

impl Part {
    /// Adds everything except for the meshes.
    fn append(&mut self, other: Part) {
        for (id, block) in other.individual {
            self.individual.entry(id).or_default().append(block);
        }
        for (id, block) in other.animated {
            match self.animated.get_mut(&id) {
                Some(own) => own.append(block),
                None => {
                    self.animated.insert(id, block);
                }
            }
        }
        for (name, points) in other.locators {
            self.locators.entry(name).or_default().extend(points);
        }
    }
}

/// What all faces of a block have in common.
struct BlockFaces<'a> {
    id: i32,
    name: &'a str,
    /// Where the block is, which can differ from where it was found with a lower level of detail.
    pos: [i32; 3],
    layer: usize,
    lod: Lod,
    placement: Placement,
    emission: i8,
    separate_mesh: bool,
    /// Never use the colour of the biome.
    is_untinted: bool,
    has_ambient_occlusion: bool,
    biome_id: i32,
    biome: Rc<BlendedBiome>,
    modifiers: Option<&'a BlockModifiers>,
    vertex_colors: SmallVec<[VertexColor; 2]>,
}

/// What faces of the same model have in common.
struct Source<'a> {
    model: &'a Model,
    tints: Option<&'a TintLayers>,
    corner_uvs: Option<[[f32; 2]; 4]>,
    /// Whether neighbours can change the texture.
    connects: bool,
}

/// Turns blocks into faces. Each thread has its own.
struct Mesher<'a, 'b> {
    chunk: &'b ExportChunk<'a>,
    lighting: Option<&'b LightCache<'a>>,
    area: Area<'a>,
    biomes: BiomeBlender,
    ambient_occlusion: AmbientOcclusion,
    visibility: FaceVisibility,
    textures: Textures<'a>,
    /// Faces of neighbours that may hide faces of the current block.
    neighbour_faces: Vec<ModelFace>,
    has_exclusions: bool,
    /// The block that shows the position of the region's origin.
    origin: [i32; 3],
    meshes: Vec<(MeshKey, MeshBuilder)>,
    mesh_indices: FxHashMap<MeshKey, usize>,
    part: Part,
}

impl<'a, 'b> Mesher<'a, 'b> {
    fn new(chunk: &'b ExportChunk<'a>, lighting: Option<&'b LightCache<'a>>) -> Self {
        let scope = chunk.scope;
        let config = &scope.session.config;
        Self {
            chunk,
            lighting,
            area: Area::new(scope),
            biomes: BiomeBlender::new(config.biome_blend_radius, config.smooth_biome_colors),
            ambient_occlusion: AmbientOcclusion::default(),
            visibility: FaceVisibility::default(),
            textures: Textures::default(),
            neighbour_faces: Vec::new(),
            has_exclusions: scope.has_exclusions(),
            // The regions have to fit together.
            origin: scope.settings.regions[0].offset,
            meshes: Vec::new(),
            mesh_indices: FxHashMap::default(),
            part: Part::default(),
        }
    }

    fn take_part(&mut self) -> Part {
        self.mesh_indices.clear();
        let mut part = std::mem::take(&mut self.part);
        let meshes = self.meshes.drain(..).map(|(key, builder)| PartMesh { key, mesh: builder.mesh });
        part.meshes = meshes.collect();
        part
    }

    fn export_slice(&mut self, chunk_x: i32, chunk_z: i32, slice: Range<i32>) -> Part {
        let scope = self.chunk.scope;
        let lod = Lod::of_chunk(scope.region(), chunk_x, chunk_z);
        let bounds = &scope.region().bounds;
        let (min_x, min_y, min_z) = lod.align(
            bounds.min[0].max(chunk_x * 16),
            bounds.min[1],
            bounds.min[2].max(chunk_z * 16),
        );
        let (max_x, max_y, max_z) = lod.align(
            bounds.max[0].saturating_add(1).min(chunk_x * 16 + 16),
            bounds.max[1],
            bounds.max[2].saturating_add(1).min(chunk_z * 16 + 16),
        );
        let ys = slice.start.max(min_y)..slice.end.min(max_y);
        if ys.is_empty() || self.chunk.progress.is_cancelled() || !self.area.enter(chunk_x, chunk_z, ys.clone()) {
            return Part::default();
        }
        self.biomes.clear();
        let layers = self.area.layers();
        // Filling caves replaces air, and the search for them looks at every block anyway.
        let can_skip = lod == Lod::FULL && !scope.settings.fill_in_caves;
        for y in ys.step_by(lod.height as usize) {
            if self.chunk.progress.is_cancelled() {
                break;
            }
            for z in (min_z..max_z).step_by(lod.size as usize) {
                for x in (min_x..max_x).step_by(lod.size as usize) {
                    for layer in &layers {
                        if can_skip && self.area.is_hidden(x, y, z, *layer) {
                            continue;
                        }
                        if self.has_exclusions && scope.is_excluded(x, y, z) {
                            break;
                        }
                        self.add_block([x, y, z], *layer, lod);
                    }
                }
            }
        }
        self.take_part()
    }

    fn add_block(&mut self, pos: [i32; 3], layer: usize, lod: Lod) {
        let [x, y, z] = pos;
        let scope = self.chunk.scope;
        let session = scope.session;
        let config = &session.config;
        let mut cell = self.area.cell(x, y, z, layer, lod);
        if cell.id < 0 {
            return;
        }
        let kind = self.area.kind(cell.id, cell.pos);
        if kind & (kind::AIR | kind::LIQUID) != 0 {
            if scope.settings.fill_in_caves && layer == 0 && self.closes_cave(pos) {
                cell.id = session.blocks.id(session, "minecraft:stone", &Compound::new(), self.area.data_version());
            } else if kind & kind::AIR != 0 {
                return;
            }
        }
        let state = self.area.baked(cell);
        let cover = self.area.cover(pos, &state, lod, &mut self.neighbour_faces);
        if scope.settings.remove_caves
            && (state.flags.cave_block || state.flags.liquid)
            && (cover.sides == ENCLOSED || self.is_removed_with_cave(pos, lod))
        {
            return;
        }

        let flags = &state.flags;
        let mut offset = [0.0; 3];
        if flags.random_offset {
            offset[0] = (noise::get(x, 0, z) - 0.5) * 5.0;
            offset[2] = (noise::get(x, 1, z) - 0.5) * 5.0;
        }
        if flags.random_y_offset {
            offset[1] = noise::get(x, 2, z) * -3.0;
        }
        let biome = if state.tint.is_some() { self.biomes.blend(&self.area, pos) } else { self.biomes.empty() };
        let biome_id = self.area.with_chunk(x, z, |chunk| {
            chunk.map_or(0, |c| c.biome((x & 15) as usize, y, (z & 15) as usize))
        });
        let block = session.blocks.get(cell.id);
        let mut faces = BlockFaces {
            id: cell.id,
            name: &state.name,
            pos,
            layer,
            lod,
            placement: self.placement(pos, offset, &state, lod),
            emission: state.light.emission,
            separate_mesh: flags.separate_mesh,
            is_untinted: state.tint.is_some() && config.force_no_biome_color.contains(&*state.name),
            has_ambient_occlusion: config.calculate_ambient_occlusion,
            biome_id,
            biome,
            modifiers: self.area.modifiers(cell.id),
            vertex_colors: SmallVec::new(),
        };
        if let Some(modifiers) = faces.modifiers.filter(|m| m.has_block()) {
            let mut context = ModifierContext::new(&block.name, &block.properties, pos);
            context.biome = Some(Rc::make_mut(&mut faces.biome));
            context.biome_instance = Some(session.biomes.get(biome_id));
            modifiers.run_block(&mut context);
            faces.vertex_colors = context.vertex_colors;
        }

        if is_instanced(&scope, &state) {
            if config.individual_blocks_occlusion_culling && cover.sides == ENCLOSED {
                return;
            }
            self.add_instance(cell, pos, offset, &state, &faces.biome);
        } else {
            self.add_models(cell.pos, &state, cover, &mut faces);
        }
        if flags.has_locators {
            let base = self.relative(pos, offset, [-0.5, 0.0, -0.5]);
            for locator in session.locators.for_block(&block.name, &block.properties) {
                let points = locator.points.iter().map(|p| [p.x + base[0], p.y + base[1], p.z + base[2]]);
                self.part.locators.entry(locator.name.clone()).or_default().extend(points);
            }
        }
    }

    /// Whether air in a cave has to be replaced, because one could look into the cave there.
    fn closes_cave(&mut self, [x, y, z]: [i32; 3]) -> bool {
        self.area.is_in_cave(x, y, z)
            && (y <= self.chunk.scope.region().bounds.min[1] || self.area.is_at_edge_of_cave([x, y, z], 1, 1))
    }

    fn is_removed_with_cave(&mut self, [x, y, z]: [i32; 3], lod: Lod) -> bool {
        // The highest blocks decide about the whole volume.
        let middle = (lod.size - 1) / 2;
        let pos = [x + middle, y + lod.height - 1, z + middle];
        if !self.area.is_in_cave(pos[0], pos[1], pos[2]) {
            return false;
        }
        let scope = &self.chunk.scope;
        let keeps_edges = scope.settings.fill_in_caves || scope.session.config.fill_world_borders;
        !keeps_edges || !self.area.is_at_edge_of_cave(pos, lod.size, lod.height)
    }

    /// A position in sixteenths of a block, relative to the origin of the export.
    fn relative(&self, pos: [i32; 3], offset: [f32; 3], blocks: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|i| (pos[i].wrapping_sub(self.origin[i]) as f32 + blocks[i]) * 16.0 + offset[i])
    }

    fn placement(&self, pos: [i32; 3], offset: [f32; 3], state: &BakedBlockState, lod: Lod) -> Placement {
        let flags = &state.flags;
        let scales = if flags.lod_no_scale { Lod::FULL } else { lod };
        let uv_scales = if flags.lod_no_uv_scale { Lod::FULL } else { scales };
        // Models grow around their centre.
        let middle = (scales.size - 1) as f32 / 2.0;
        let base = self.relative(pos, offset, [middle - 0.5, (lod.height - 1) as f32 / 2.0, middle - 0.5]);
        let [x, y, z] = pos;
        let frame = match (flags.random_animation_xz_offset, flags.random_animation_y_offset) {
            (true, true) => noise::get(x, y, z),
            (true, false) => noise::get(x, 0, z),
            (false, true) => noise::get(0, y, 0),
            (false, false) => 0.0,
        };
        Placement {
            base,
            scale: scales.size as f32,
            scale_y: scales.height as f32,
            uv_scale: uv_scales.size as f32,
            uv_scale_y: uv_scales.height as f32,
            uv_offset_y: (frame * 32.0).floor(),
        }
    }

    fn add_instance(
        &mut self,
        cell: Cell,
        pos: [i32; 3],
        offset: [f32; 3],
        state: &BakedBlockState,
        biome: &BlendedBiome,
    ) {
        let session = self.chunk.scope.session;
        let position = self.relative(pos, offset, [0.0; 3]);
        let handler = state.animation.as_ref().filter(|_| self.chunk.scope.animates_blocks());
        let Some(handler) = handler else {
            let id = InstanceId::new(cell, state.flags.needs_connection_info);
            self.part.individual.entry(id).or_default().add(position, pos, self.lighting);
            return;
        };
        let has_own_colors = state.tint.is_some() && !handler.ignore_biome;
        let id = InstanceId::new(cell, handler.position_dependent || has_own_colors);
        let time_offset = time_offset(state, handler, pos, session.config.animation_frame_rate);
        let block = self.part.animated.entry(id);
        let block = block.or_insert_with(|| AnimatedBlock::new(session, id, state, handler, biome.clone()));
        block.add(position, pos, time_offset, self.lighting);
    }

    fn add_models(&mut self, pos: BlockPos, state: &BakedBlockState, cover: Cover, faces: &mut BlockFaces) {
        let session = self.chunk.scope.session;
        let config = &session.config;
        let mut models: Vec<ModelRef> = Vec::with_capacity(4);
        state.collect_models(session, pos, &mut models);
        if config.subdivide_models_for_corners {
            subdivide(&mut models, cover);
        }
        self.visibility.update(&models, cover, &self.neighbour_faces, config.calculate_corner_uvs);
        let numbered = models.iter().flat_map(|model| model.faces.iter().map(move |face| (&**model, face)));
        for (i, (model, face)) in numbered.enumerate() {
            if self.visibility.is_hidden(i) {
                continue;
            }
            let corner_uvs = self.visibility.corner_uvs(i, face);
            let source = Source { model, tints: state.tint.as_ref(), corner_uvs, connects: true };
            self.add_face(face, model.texture(face.texture), &source, faces);
        }
    }

    fn add_face(&mut self, face: &ModelFace, texture: &'static str, source: &Source, block: &mut BlockFaces) {
        let session = self.chunk.scope.session;
        let mut texture = self.textures.get(session, texture);
        if texture.is_banned {
            return;
        }
        if source.connects && !session.connected_textures.is_empty() {
            match self.connect_texture(face, texture.name, source, block) {
                CtmTexture::Keep => {}
                CtmTexture::Replace(name) => texture = self.textures.get(session, name),
                CtmTexture::DeleteFace => return,
            }
        }
        let Some(uvs) = block.placement.uvs(face, texture.atlas) else { return };

        let mut normal = face.normal().to_array();
        let mut tint_index = face.tint_index;
        let mut colors: SmallVec<[FaceColors; 4]> = SmallVec::new();
        if let Some(modifiers) = block.modifiers {
            let block_data = session.blocks.get(block.id);
            let mut context = ModifierContext::new(&block_data.name, &block_data.properties, block.pos);
            context.vertex_colors = block.vertex_colors.clone();
            if modifiers.has_face() {
                context.biome = Some(Rc::make_mut(&mut block.biome));
                context.biome_instance = Some(session.biomes.get(block.biome_id));
                context.face_center = face.center();
                context.face_normal = Vec3::from_array(normal);
                context.face_tint = face.color.map_or(Vec3::ONE, Vec3::from_array);
                context.face_tint_index = tint_index;
                context.face_direction = face.direction;
                modifiers.run_face(&mut context);
                (normal, tint_index) = (context.face_normal.to_array(), context.face_tint_index);
            }
            colors.extend(context.vertex_colors.iter().map(|color| FaceColors {
                name: resolve(color.name),
                components: color.components.into(),
                values: [color.color; 4],
            }));
        }
        if let Some(lighting) = self.lighting {
            for new in lighting.face_colors(&face.points, face.direction, block.pos) {
                colors.retain(|color| color.name != new.name);
                colors.push(new);
            }
        }
        if block.has_ambient_occlusion {
            let at = |point| {
                let value = self.ambient_occlusion.at(&mut self.area, block.pos, block.lod, point, face.direction);
                // Rounded so that more faces can share values.
                [(value * 100.0).round() / 100.0, 1.0, 1.0, 1.0]
            };
            colors.push(FaceColors { name: AMBIENT_OCCLUSION, components: 1, values: face.points.map(at) });
        }
        let smooth = session.config.smooth_biome_colors;
        let tints = source.tints.filter(|_| !block.is_untinted);
        let tint = resolve_tint(tints, tint_index, &texture, &block.biome, smooth);
        colors.extend(face_color(face, tint.as_deref(), smooth));

        let name = block.separate_mesh.then(|| intern(block.name));
        let key = MeshKey::new(&texture, face, name, tint.is_some(), block.emission);
        let index = match self.mesh_indices.get(&key) {
            Some(index) => *index,
            None => {
                let mut mesh = empty_mesh(session, &texture, face, &source.model.extra_data);
                (mesh.double_sided, mesh.emission) = (source.model.double_sided, block.emission);
                self.meshes.push((key, MeshBuilder::new(mesh)));
                self.mesh_indices.insert(key, self.meshes.len() - 1);
                self.meshes.len() - 1
            }
        };
        let builder = &mut self.meshes[index].1;
        builder.mesh.double_sided |= face.double_sided;
        let points = block.placement.points(face);
        builder.add_face(&Face { points, uvs, corner_uvs: source.corner_uvs, normal, colors: &colors });
    }

    /// Finds the texture that fits to the neighbours, and adds the faces that are drawn on top.
    fn connect_texture(
        &mut self,
        face: &ModelFace,
        texture: &str,
        source: &Source,
        block: &mut BlockFaces,
    ) -> CtmTexture {
        let session = self.chunk.scope.session;
        let pos = BlockPos::new(block.pos[0], block.pos[1], block.pos[2], block.layer);
        let (block_data, biome) = (session.blocks.get(block.id), session.biomes.get(block.biome_id));
        let Some(found) = session.connected_textures.find(session, block_data, pos, biome, texture) else {
            return CtmTexture::Keep;
        };
        let base = found.base.map_or(CtmTexture::Keep, |base| base.texture(session, pos, face));
        if matches!(base, CtmTexture::DeleteFace) {
            return base;
        }
        /// Distance between faces on top of each other, in sixteenths of a block.
        const GAP: f32 = 0.0125;
        let mut distance = GAP;
        for overlay in found.overlays {
            let CtmTexture::Replace(texture) = overlay.texture(session, pos, face) else { continue };
            let mut new_face = face.clone();
            new_face.translate(face.direction.vec() * distance);
            distance += GAP;
            if overlay.uv_rotation != 0.0 {
                new_face.rotate_uvs(overlay.uv_rotation);
            }
            if let Some(tint) = overlay.tint {
                new_face.multiply_color(tint);
            }
            if let Some(index) = overlay.tint_index {
                new_face.tint_index = index;
            }
            // The texture of another block needs the colours of that block.
            let other = overlay.tint_block.as_ref().map(|name| {
                let id = session.blocks.id(session, name, &Compound::new(), block_data.data_version);
                self.area.baked(Cell { id, pos })
            });
            let tints = match (overlay.tint_index, &other) {
                (None, _) => None,
                (Some(_), Some(other)) => other.tint.as_ref(),
                (Some(_), None) => source.tints,
            };
            if tints.is_some() && block.biome.is_empty() {
                block.biome = self.biomes.blend(&self.area, block.pos);
            }
            let source = Source { tints, connects: false, ..*source };
            let separate_mesh = std::mem::replace(&mut block.separate_mesh, false);
            self.add_face(&new_face, texture, &source, block);
            block.separate_mesh = separate_mesh;
        }
        base
    }

    /// Adds the entities that the configuration treats like blocks.
    fn export_entities(&mut self, min: (i32, i32), max: (i32, i32)) -> Part {
        let session = self.chunk.scope.session;
        for mut entity in crate::entity::export::entities_as_blocks(session, min, max) {
            if self.chunk.progress.is_cancelled() {
                break;
            }
            if let Some(handler) = session.entity_handler(&entity.id) {
                handler.setup(session, &mut entity);
                if let Some(model) = handler.model(session, &entity) {
                    self.add_entity(&entity, &model);
                }
            }
        }
        self.take_part()
    }

    fn add_entity(&mut self, entity: &Entity, model: &Model) {
        let Some(position) = entity_position(&entity.properties) else { return };
        let pos = position.map(|v| v.floor() as i32);
        if !self.chunk.scope.region().contains(pos[0], pos[1], pos[2]) {
            return;
        }
        let offset = std::array::from_fn(|i| ((position[i] - f64::from(pos[i])) * 16.0) as f32);
        let mut block = BlockFaces {
            id: crate::world::block::AIR,
            name: &entity.id,
            pos,
            layer: 0,
            lod: Lod::FULL,
            placement: Placement::at(self.relative(pos, offset, [-0.5, 0.0, -0.5])),
            emission: 0,
            separate_mesh: false,
            is_untinted: true,
            has_ambient_occlusion: false,
            biome_id: 0,
            biome: self.biomes.empty(),
            modifiers: None,
            vertex_colors: SmallVec::new(),
        };
        let with_edges = self.chunk.scope.session.config.calculate_corner_uvs;
        self.visibility.update(&[ModelRef::Cached(model)], Cover::default(), &[], with_edges);
        let [yaw, pitch] = entity_rotation(&entity.properties);
        for (i, face) in model.faces.iter().enumerate() {
            let mut rotated = face.clone();
            if yaw != 0.0 || pitch != 0.0 {
                rotated.rotate([pitch, yaw, 0.0], [0.0; 3], false);
            }
            let corner_uvs = self.visibility.corner_uvs(i, face);
            let source = Source { model, tints: None, corner_uvs, connects: false };
            self.add_face(&rotated, model.texture(face.texture), &source, &mut block);
        }
    }
}

/// The position in blocks. Entities that hang on a block have the position of that block.
fn entity_position(properties: &Compound) -> Option<[f64; 3]> {
    let numbers = |name: &str| -> Option<[f64; 3]> {
        let list = properties.list(name)?;
        (list.len() >= 3).then(|| std::array::from_fn(|i| list[i].as_f64()))
    };
    let fields = |names: [&str; 3]| -> Option<[f64; 3]> {
        let [x, y, z] = names.map(|name| properties.get(name).map(Tag::as_f64));
        Some([x?, y?, z?])
    };
    let in_block = |[x, y, z]: [f64; 3]| [x + 0.5, y, z + 0.5];
    numbers("Pos")
        .or_else(|| fields(["TileX", "TileY", "TileZ"]).map(in_block))
        .or_else(|| fields(["x", "y", "z"]))
        .or_else(|| match properties.get("block_pos")? {
            Tag::IntArray(v) if v.len() >= 3 => Some(in_block([v[0].into(), v[1].into(), v[2].into()])),
            _ => None,
        })
}

/// Yaw and pitch in degrees.
fn entity_rotation(properties: &Compound) -> [f32; 2] {
    let list = properties.list("Rotation").unwrap_or_default();
    [0, 1].map(|i| list.get(i).map_or(0.0, Tag::as_f32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_position_of_entities() {
        let mut properties = Compound::new();
        assert_eq!(entity_position(&properties), None);
        properties.insert("TileX", Tag::Int(4));
        properties.insert("TileY", Tag::Int(5));
        properties.insert("TileZ", Tag::Int(-6));
        assert_eq!(entity_position(&properties), Some([4.5, 5.0, -5.5]));
        properties.insert("Pos", Tag::List(vec![Tag::Double(1.0), Tag::Double(2.0), Tag::Double(3.0)]));
        assert_eq!(entity_position(&properties), Some([1.0, 2.0, 3.0]));
        assert_eq!(entity_rotation(&properties), [0.0, 0.0]);
    }
}
