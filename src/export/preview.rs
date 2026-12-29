//! Simple meshes of a single chunk, for other programs that want to show a world before
//! exporting it.

use super::blended_biome::BlendedBiome;
use crate::atlas::AtlasItem;
use crate::color::Color;
use crate::model::baked::{BakedBlockState, BlockPos};
use crate::model::{Direction, Model, ModelFace, ShadingMode};
use crate::session::Session;
use crate::util::json::{json, number, ObjectExt, Value};
use crate::world::block::AIR;
use crate::world::chunk::ChunkData;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::sync::Arc;

const MAX_LOD_SIZE: i32 = 16;

/// What to show of a chunk.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewOptions {
    /// First block, with X and Z relative to the chunk.
    pub min: [i32; 3],
    /// Block behind the last one.
    pub max: [i32; 3],
    /// How many blocks are combined into one along X and Z.
    pub lod_size: i32,
    pub lod_y_size: i32,
    /// The block at the origin of the mesh. By default the corner of the chunk.
    pub world_offset: Option<[i32; 3]>,
    pub origin_on_block_center: bool,
    /// Make one mesh with a colour per face instead of one mesh per texture.
    pub single_mesh: bool,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            min: [0, -64, 0],
            max: [16, 320, 16],
            lod_size: 1,
            lod_y_size: 1,
            world_offset: None,
            origin_on_block_center: false,
            single_mesh: true,
        }
    }
}

impl PreviewOptions {
    /// Reads an entry of the command `chunk_preview`.
    pub fn from_json(value: &Value, chunk_x: i32, chunk_z: i32) -> Self {
        let default = Self::default();
        let vector = |keys: [&str; 3], default: [i32; 3]| -> [i32; 3] {
            std::array::from_fn(|i| value.get_i32(keys[i]).unwrap_or(default[i]))
        };
        let corner = [chunk_x * 16, 0, chunk_z * 16];
        Self {
            min: vector(["minX", "minY", "minZ"], default.min),
            max: vector(["maxX", "maxY", "maxZ"], default.max),
            lod_size: value.get_i32("lodSize").unwrap_or(1),
            lod_y_size: value.get_i32("lodYSize").unwrap_or(1),
            world_offset: Some(vector(["worldOffsetX", "worldOffsetY", "worldOffsetZ"], corner)),
            origin_on_block_center: value.get_bool("originOnBlockCenter").unwrap_or(false),
            single_mesh: value.get_bool("singleMeshNoTextures").unwrap_or(true),
        }
    }
}

/// Everything that needs a mesh of its own.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct MeshKey {
    /// Name of the texture or the atlas.
    texture: String,
    block: Option<Arc<str>>,
    has_tint: bool,
    shading: ShadingMode,
    light_emission: i8,
    double_sided: bool,
    extra_data: String,
}

/// Geometry in sixteenths of a block. Each face has four vertices.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewMesh {
    pub name: String,
    pub texture: String,
    /// The texture that decides which material is used, which differs for atlases.
    pub material_texture: String,
    pub animated: bool,
    pub shading: ShadingMode,
    pub light_emission: i8,
    pub double_sided: bool,
    pub extra_data: String,
    pub vertices: Vec<[f32; 3]>,
    pub face_indices: Vec<u32>,
    pub uvs: Table<2>,
    pub normals: Table<3>,
    /// Empty as long as no face has a colour.
    pub colors: Table<3>,
}

/// Values that are shared by several vertices or faces.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table<const N: usize> {
    pub values: Vec<[f32; N]>,
    pub indices: Vec<u32>,
    lookup: FxHashMap<SmallVec<[i64; 3]>, u32>,
}

impl<const N: usize> Table<N> {
    /// Finds or adds a value.
    fn index(&mut self, value: [f32; N]) -> u32 {
        let value = value.map(|v| if v.is_finite() { v } else { 0.0 });
        let key = value.iter().map(|v| (f64::from(*v) * 100_000.0).round() as i64).collect();
        *self.lookup.entry(key).or_insert_with(|| {
            self.values.push(value);
            self.values.len() as u32 - 1
        })
    }

    fn to_json(&self) -> (Value, Value) {
        (numbers(&self.values), Value::from(self.indices.as_slice()))
    }
}

fn numbers<const N: usize>(values: &[[f32; N]]) -> Value {
    Value::Array(values.as_flattened().iter().map(|v| number(*v)).collect())
}

impl PreviewMesh {
    fn new(name: String, key: &MeshKey, material_texture: &str) -> Self {
        Self {
            name,
            texture: key.texture.clone(),
            material_texture: material_texture.to_owned(),
            animated: false,
            shading: key.shading,
            light_emission: key.light_emission,
            double_sided: key.double_sided,
            extra_data: key.extra_data.clone(),
            vertices: Vec::new(),
            face_indices: Vec::new(),
            uvs: Table::default(),
            normals: Table::default(),
            colors: Table::default(),
        }
    }

    fn add_face(&mut self, face: &ModelFace, placement: &Placement, atlas: Option<&AtlasItem>, tint: Option<Color>) {
        let mut uvs = face.uvs.map(|uv| uv.map(|c| c / 16.0));
        if let Some(atlas) = atlas {
            uvs = uvs.map(|uv| atlas.to_atlas(uv));
        }
        let pivot: [f32; 2] = std::array::from_fn(|i| uvs[0][i].min(uvs[2][i]));
        let uvs = uvs.map(|uv| std::array::from_fn(|i| (uv[i] - pivot[i]) * placement.uv_scale[i] + pivot[i]));
        let uvs = uvs.map(|uv| self.uvs.index(uv));
        // Such a face has no tangents.
        if (1..4).any(|i| uvs[..i].contains(&uvs[i])) {
            return;
        }
        let color = match face.color {
            Some([r, g, b]) => Some(multiply(Color::rgba(r, g, b, 1.0), tint.unwrap_or(Color::WHITE))),
            None => tint,
        };
        if let Some(color) = color {
            // Faces before the first coloured one are white.
            if self.colors.indices.len() < self.face_indices.len() {
                let white = self.colors.index([1.0; 3]);
                self.colors.indices.resize(self.face_indices.len(), white);
            }
            let index = self.colors.index([color.r, color.g, color.b]);
            self.colors.indices.extend([index; 4]);
        } else if !self.colors.indices.is_empty() {
            let white = self.colors.index([1.0; 3]);
            self.colors.indices.extend([white; 4]);
        }
        self.uvs.indices.extend(uvs);
        for point in face.points {
            self.face_indices.push(self.vertices.len() as u32);
            self.vertices.push(placement.apply(point));
        }
        let normal = self.normals.index(face.normal().to_array());
        self.normals.indices.push(normal);
        self.double_sided |= face.double_sided;
    }

    pub fn to_json(&self) -> Value {
        let (uvs, uv_indices) = self.uvs.to_json();
        let (normals, normal_indices) = self.normals.to_json();
        let mut res = json!({
            "name": self.name,
            "doubleSided": self.double_sided,
            "texture": self.texture,
            "matTexture": self.material_texture,
            "animatedTexture": self.animated,
            "shadingMode": self.shading.name(),
            "blockLightEmission": self.light_emission,
            "extraData": self.extra_data,
            "vertices": numbers(&self.vertices),
            "uvs": uvs,
            "normals": normals,
            "faceIndices": self.face_indices,
            "uvIndices": uv_indices,
            "normalIndices": normal_indices,
        });
        if !self.colors.indices.is_empty() {
            (res["colors"], res["colorIndices"]) = self.colors.to_json();
        }
        res
    }
}

fn multiply(mut a: Color, b: Color) -> Color {
    a.mult(b);
    a
}

/// Where a block is in the mesh, and how much larger than a normal one.
struct Placement {
    offset: [f32; 3],
    scale: [f32; 3],
    uv_scale: [f32; 2],
}

impl Placement {
    fn apply(&self, point: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|i| (point[i] - 8.0) * self.scale[i] + 8.0 + self.offset[i] * 16.0)
    }
}

/// Runs the command `chunk_preview` for the entries of its `chunks`. Chunks that do not exist
/// are left out.
pub fn previews(session: &Session, chunks: &[Value]) -> Value {
    let preview = |chunk: &Value| {
        let (x, z) = (chunk.get_i32("chunkX").unwrap_or(0), chunk.get_i32("chunkZ").unwrap_or(0));
        let meshes = chunk_meshes(session, x, z, &PreviewOptions::from_json(chunk, x, z))?;
        let meshes: Vec<Value> = meshes.iter().map(PreviewMesh::to_json).collect();
        Some(json!({ "chunkX": x, "chunkZ": z, "meshes": meshes }))
    };
    let chunks: Vec<Value> = chunks.par_iter().filter_map(preview).collect();
    json!({ "chunks": chunks })
}

/// Turns the visible faces of a chunk into meshes. `None` if the chunk does not exist.
pub fn chunk_meshes(
    session: &Session,
    chunk_x: i32,
    chunk_z: i32,
    options: &PreviewOptions,
) -> Option<Vec<PreviewMesh>> {
    let chunk = session.chunk(chunk_x, chunk_z)?;
    let corner = [chunk_x * 16, 0, chunk_z * 16];
    let mut previewer = Previewer {
        session,
        options,
        lod: [options.lod_size, options.lod_y_size].map(|s| s.clamp(1, MAX_LOD_SIZE)),
        origin: options.world_offset.unwrap_or(corner),
        cells: FxHashMap::default(),
        meshes: Vec::new(),
        mesh_index: FxHashMap::default(),
    };
    let [lod, lod_y] = previewer.lod;
    let steps = |axis: usize, size: i32| (options.min[axis].max(0)..options.max[axis].min(16)).step_by(size as usize);
    let (min_y, max_y) = (chunk.section_offset * 16, (chunk.section_offset + chunk.section_count() as i32) * 16);
    let heights = (options.min[1]..options.max[1].min(max_y)).step_by(lod_y as usize);
    for y in heights.filter(|y| y + lod_y > min_y) {
        for z in steps(2, lod) {
            for x in steps(0, lod) {
                for layer in 0..chunk.layers.len() {
                    previewer.add_block(&chunk, BlockPos::new(corner[0] + x, y, corner[2] + z, layer));
                }
            }
        }
    }
    Some(previewer.meshes)
}

struct Previewer<'a> {
    session: &'a Session,
    options: &'a PreviewOptions,
    /// Size along X and Z, and along Y.
    lod: [i32; 2],
    origin: [i32; 3],
    /// Block and position that stand for a group of blocks.
    cells: FxHashMap<(i32, i32, i32, usize), Option<(i32, BlockPos)>>,
    meshes: Vec<PreviewMesh>,
    mesh_index: FxHashMap<MeshKey, usize>,
}

impl Previewer<'_> {
    fn add_block(&mut self, chunk: &ChunkData, pos: BlockPos) {
        let session = self.session;
        let Some((id, block_pos)) = self.cell(pos).filter(|(id, _)| *id != AIR) else { return };
        let baked = session.baked(id, block_pos);
        let mut models = Vec::new();
        baked.collect_models(session, block_pos, &mut models);
        if models.iter().all(|m| m.faces.is_empty()) {
            return;
        }
        let occlusion = self.occlusion(&baked, pos);
        let mut biome = BlendedBiome::new();
        if baked.tint.is_some() {
            let (x, z) = ((pos.x & 15) as usize, (pos.z & 15) as usize);
            biome.add_biome(session.biomes.get(chunk.biome(x, pos.y, z)), &[1.0; 8]);
            if let Some(tints) = &chunk.tints {
                tints.add(&mut biome, x, pos.y, z, 0);
            }
            biome.normalise();
        }
        for model in &models {
            for face in model.faces.iter().filter(|f| !f.is_occluded(occlusion)) {
                self.add_face(&baked, model, face, pos, &biome);
            }
        }
    }

    fn add_face(
        &mut self,
        baked: &BakedBlockState,
        model: &Model,
        face: &ModelFace,
        pos: BlockPos,
        biome: &BlendedBiome,
    ) {
        let session = self.session;
        let texture = model.texture(face.texture);
        if texture.is_empty() || session.config.banned_materials.contains(texture) {
            return;
        }
        let forced = session.config.force_biome_color.contains(texture);
        let tint = if (face.tint_index < 0 && !forced) || session.config.force_no_biome_color.contains(&*baked.name) {
            None
        } else {
            let layer = if forced { face.tint_index.max(0) } else { face.tint_index };
            let value = baked.tint.as_ref().and_then(|t| t.layer(layer));
            value.and_then(|v| v.resolve(biome)).map(|c| c.colors[0])
        };

        let lod = if baked.flags.lod_no_scale { [1, 1] } else { self.lod }.map(|s| s as f32);
        let mut uv_scale = if baked.flags.lod_no_uv_scale { [1.0; 2] } else { lod };
        let atlas = session.atlas.item(texture).filter(|_| !self.options.single_mesh);
        if let Some(atlas) = atlas {
            // The texture is only repeated a few times in the atlas.
            uv_scale = uv_scale.map(|s| s.min(atlas.padding as f32));
        }
        if face.direction.is_vertical() {
            uv_scale[1] = uv_scale[0];
        }
        // Blocks that are not scaled are in the middle of the space, but on the ground.
        let center = (lod[0] - 1.0) / 2.0 - if self.options.origin_on_block_center { 0.5 } else { 0.0 };
        let placement = Placement {
            offset: [
                (pos.x - self.origin[0]) as f32 + center,
                (pos.y - self.origin[1]) as f32 + (lod[1] - 1.0) / 2.0,
                (pos.z - self.origin[2]) as f32 + center,
            ],
            scale: [lod[0], lod[1], lod[0]],
            uv_scale,
        };

        if self.options.single_mesh {
            let average = Color::decode(session.default_color(texture), false, false);
            let color = multiply(average, tint.unwrap_or(Color::WHITE));
            if self.meshes.is_empty() {
                let key = MeshKey {
                    texture: "vertexcolor:vertexcolor".to_owned(),
                    block: None,
                    has_tint: true,
                    shading: ShadingMode::Standard,
                    light_emission: 0,
                    double_sided: false,
                    extra_data: String::new(),
                };
                self.meshes.push(PreviewMesh::new("ChunkMesh".to_owned(), &key, &key.texture));
            }
            self.meshes[0].add_face(face, &placement, None, Some(color));
            return;
        }
        let key = MeshKey {
            texture: atlas.map_or(texture, |a| a.atlas).to_owned(),
            block: baked.flags.separate_mesh.then(|| baked.name.clone()),
            has_tint: tint.is_some(),
            shading: face.shading,
            light_emission: baked.light.emission,
            double_sided: face.double_sided,
            extra_data: model.extra_data.clone(),
        };
        let index = *self.mesh_index.entry(key).or_insert_with_key(|key| {
            let block = key.block.as_ref().map_or(String::new(), |b| b.replace(':', "_") + "_");
            let name = format!("{block}{}_{}", key.texture, self.meshes.len());
            let mut mesh = PreviewMesh::new(name, key, texture);
            mesh.animated = session.mcmeta(&key.texture).is_some_and(|m| m.animate);
            self.meshes.push(mesh);
            self.meshes.len() - 1
        });
        self.meshes[index].add_face(face, &placement, atlas, tint);
    }

    /// The sides of a block that are covered by its neighbours, 4 bits each.
    fn occlusion(&mut self, baked: &BakedBlockState, pos: BlockPos) -> u32 {
        let session = self.session;
        let [lod, lod_y] = self.lod;
        let mut res = 0;
        for dir in Direction::ALL {
            let [dx, dy, dz] = dir.offset();
            let (x, y, z) = (pos.x + dx * lod, pos.y + dy * lod_y, pos.z + dz * lod);
            let shift = dir.id() * 4;
            // This hides the sides of the world.
            let Some(neighbour) = session.chunk(x >> 4, z >> 4) else {
                res |= 0xF << shift;
                continue;
            };
            for layer in 0..neighbour.layers.len() {
                let Some((id, pos)) = self.cell(BlockPos::new(x, y, z, layer)).filter(|(id, _)| *id != AIR) else {
                    continue;
                };
                res |= covered(baked, &session.baked(id, pos), dir) << shift;
            }
        }
        res
    }

    /// The block to show for a group of blocks. `None` if the chunk is missing.
    fn cell(&mut self, pos: BlockPos) -> Option<(i32, BlockPos)> {
        let session = self.session;
        let [lod, lod_y] = self.lod;
        if lod == 1 {
            let blocks = session.world_blocks(pos.x, pos.y, pos.z);
            return Some((*blocks.get(pos.layer)?, pos));
        }
        // The groups start at the first block of the chunk that is shown.
        let start = |v: i32, min: i32, size: i32| (v - min).div_euclid(size) * size + min;
        let corner = |v: i32, min: i32| (v & !15) + start(v & 15, min.rem_euclid(lod), lod);
        let (x, z) = (corner(pos.x, self.options.min[0]), corner(pos.z, self.options.min[2]));
        let y = start(pos.y, self.options.min[1], lod_y);
        let find = || most_common_block(session, BlockPos::new(x, y, z, pos.layer), lod, lod_y);
        *self.cells.entry((x, y, z, pos.layer)).or_insert_with(find)
    }
}

fn most_common_block(session: &Session, start: BlockPos, lod: i32, lod_y: i32) -> Option<(i32, BlockPos)> {
    let mut found: SmallVec<[(i32, i32, BlockPos); 8]> = SmallVec::new();
    // Looking at some of the blocks is good enough for large groups.
    let steps = |start: i32, size: i32| (start..start + size).step_by((size / 4).max(1) as usize);
    for y in steps(start.y, lod_y) {
        for z in steps(start.z, lod) {
            for x in steps(start.x, lod) {
                let pos = BlockPos::new(x, y, z, start.layer);
                let id = *session.world_blocks(x, y, z).get(start.layer)?;
                if id == AIR {
                    continue;
                }
                let baked = session.baked(id, pos);
                if baked.air || baked.flags.lod_priority <= 0 {
                    continue;
                }
                match found.iter_mut().find(|(other, ..)| *other == id) {
                    Some((_, amount, top)) => {
                        *amount += baked.flags.lod_priority;
                        // The upper side of liquids depends on what is above them.
                        if y > top.y {
                            *top = pos;
                        }
                    }
                    None => found.push((id, baked.flags.lod_priority, pos)),
                }
            }
        }
    }
    let best = found.iter().rev().max_by_key(|(_, amount, _)| *amount);
    Some(best.map_or((AIR, start), |(id, _, pos)| (*id, *pos)))
}

/// The parts of a side that a neighbour hides.
fn covered(block: &BakedBlockState, neighbour: &BakedBlockState, dir: Direction) -> u32 {
    let (this, other) = (&block.flags, &neighbour.flags);
    if other.transparent_occlusion && (!this.transparent_occlusion || this.liquid) {
        return 0;
    }
    if other.leaves_occlusion {
        if !this.leaves_occlusion && !this.transparent_occlusion {
            return 0;
        }
        // Between two blocks of leaves, only one of the two sides is needed.
        let keep = !other.double_sided || matches!(dir, Direction::Down | Direction::South | Direction::West);
        if this.leaves_occlusion && keep {
            return 0;
        }
    }
    neighbour.occludes >> (dir.opposite().id() * 4) & 0xF
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FaceData, TexId};

    #[test]
    fn builds_meshes() {
        let key = MeshKey {
            texture: "minecraft:block/stone".into(),
            block: None,
            has_tint: false,
            shading: ShadingMode::Standard,
            light_emission: 0,
            double_sided: false,
            extra_data: String::new(),
        };
        let mut mesh = PreviewMesh::new("m".into(), &key, &key.texture);
        let data = FaceData { texture: Some(TexId::new("#a")), ..Default::default() };
        let bounds = [0.0, 0.0, 0.0, 16.0, 16.0, 16.0];
        let face = ModelFace::from_box(bounds, Direction::Up, &data, false, ShadingMode::Standard);
        let placement = Placement { offset: [1.5, 0.5, 0.5], scale: [2.0; 3], uv_scale: [2.0; 2] };
        mesh.add_face(&face, &placement, None, None);
        assert!(mesh.to_json().get("colors").is_none());
        mesh.add_face(&face, &placement, None, Some(Color::rgba(0.5, 0.5, 0.5, 1.0)));
        assert_eq!(mesh.colors.indices, [0, 0, 0, 0, 1, 1, 1, 1]);
        assert_eq!(mesh.uvs.values.len(), 4);
        assert_eq!(mesh.normals.values, [[0.0, 1.0, 0.0]]);
        let max = mesh.vertices.iter().fold([f32::MIN; 3], |m, v| std::array::from_fn(|i| m[i].max(v[i])));
        assert_eq!(max, [48.0, 32.0, 32.0]);
        assert_eq!(mesh.to_json()["colorIndices"].as_array().unwrap().len(), 8);
    }

    #[test]
    fn reads_options() {
        let value = json!({"minY": 0, "lodSize": 2, "worldOffsetX": 5});
        let options = PreviewOptions::from_json(&value, 1, 2);
        assert_eq!((options.min, options.lod_size), ([0, 0, 0], 2));
        assert_eq!(options.world_offset, Some([5, 0, 32]));
        assert!(options.single_mesh);
    }
}
