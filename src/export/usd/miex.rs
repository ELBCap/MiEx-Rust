//! Reads the intermediate files of an export.

use super::mesh::{ColorSet, Group, Mesh, Node, Purpose, Subset};
use crate::color::Color;
use crate::export::blended_biome::{BlendedBiome, WeightedColor};
use crate::export::settings::ExportSettings;
use crate::export::MIEX_VERSION;
use crate::model::baked::BlockPos;
use crate::model::ShadingMode;
use crate::pack::color_map_id;
use crate::util::binary::BinaryRead;
use indexmap::IndexMap;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// How deep groups can be nested.
const MAX_DEPTH: usize = 256;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn open(path: &Path) -> io::Result<BufReader<File>> {
    Ok(BufReader::with_capacity(1 << 18, File::open(path)?))
}

/// A block and the position that decided how it looks.
pub type BlockId = (i32, BlockPos);

/// Copies of a block that are exported as instances.
pub struct IndividualBlock {
    pub id: BlockId,
    pub positions: Vec<[f32; 3]>,
    pub color_sets: Vec<ColorSet>,
}

pub struct AnimatedBlock {
    pub name: String,
    pub id: BlockId,
    /// Seconds.
    pub duration: f32,
    pub light_emission: i8,
    pub positions: Vec<[f32; 3]>,
    /// Seconds, one for each position.
    pub time_offsets: Vec<f32>,
    pub biome: BlendedBiome,
    pub color_sets: Vec<ColorSet>,
}

pub struct PointLocator {
    pub name: String,
    pub points: Vec<[f32; 3]>,
}

/// The time in seconds and the value of each keyframe.
pub type Channel = Vec<(f32, [f32; 3])>;

/// Translation, rotation and scale.
pub type Transform = [Channel; 3];

pub struct Bone {
    pub name: String,
    pub transform: Option<Transform>,
    pub visible: bool,
    pub children: Vec<Bone>,
}

/// The file that refers to all others.
pub struct MainFile {
    pub settings: ExportSettings,
    pub entities: String,
    pub chunks: Vec<String>,
    input: BufReader<File>,
}

/// The geometry of blocks that are exported as instances.
pub struct BaseMesh {
    pub id: BlockId,
    pub block: String,
    pub meshes: Vec<Node>,
}

impl MainFile {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut input = open(path)?;
        if input.get_i32()? != MIEX_VERSION {
            return Err(invalid("unknown version of the file"));
        }
        let base_meshes = u64::try_from(input.get_i64()?).map_err(|_| invalid("invalid offset"))?;
        let settings = ExportSettings::read(&mut input)?;
        let entities = input.get_str()?;
        let chunks = input.get_strs()?;
        input.seek(SeekFrom::Start(base_meshes))?;
        Ok(Self { settings, entities, chunks, input })
    }

    /// How many times [`Self::base_mesh`] can be called.
    pub fn base_mesh_count(&mut self) -> io::Result<usize> {
        self.input.get_len()
    }

    pub fn base_mesh(&mut self) -> io::Result<BaseMesh> {
        let id = block_id(&mut self.input, true)?;
        Ok(BaseMesh { id, block: self.input.get_str()?, meshes: nodes(&mut self.input)? })
    }
}

pub struct EntityFile {
    input: BufReader<File>,
}

/// An entity type, followed by the given number of [`EntityFile::instance`].
pub struct EntityInstances {
    pub prototype: String,
    pub count: usize,
}

pub struct EntityInstance {
    pub transform: Transform,
    pub bones: Vec<Bone>,
}

impl EntityFile {
    pub fn open(path: &Path) -> io::Result<Self> {
        Ok(Self { input: open(path)? })
    }

    /// The length of the list that comes next: first the prototypes, then the instances.
    pub fn count(&mut self) -> io::Result<usize> {
        self.input.get_len()
    }

    pub fn prototype(&mut self) -> io::Result<(String, Vec<Node>)> {
        Ok((self.input.get_str()?, nodes(&mut self.input)?))
    }

    pub fn instances(&mut self) -> io::Result<EntityInstances> {
        Ok(EntityInstances { prototype: self.input.get_str()?, count: self.input.get_len()? })
    }

    pub fn instance(&mut self) -> io::Result<EntityInstance> {
        let transform = transform(&mut self.input)?;
        Ok(EntityInstance { transform, bones: self.input.get_list(|i| bone(i, 0))? })
    }
}

fn nodes<R: Read>(input: &mut R) -> io::Result<Vec<Node>> {
    let nodes = input.get_list(|i| node(i, false, 0))?;
    Ok(nodes.into_iter().flatten().collect())
}

/// A part of the exported world.
pub struct ChunkFile {
    pub name: String,
    pub is_foreground: bool,
    /// Where the parts of each mesh are.
    locations: IndexMap<String, Vec<u64>>,
    pub root_meshes: Vec<String>,
    pub animated_blocks: Vec<AnimatedBlock>,
    pub individual_blocks: Vec<IndividualBlock>,
    pub point_locators: Vec<PointLocator>,
    input: BufReader<File>,
}

impl ChunkFile {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut input = open(path)?;
        let name = input.get_str()?;
        let is_foreground = input.get_bool()?;
        input.seek(SeekFrom::End(-8))?;
        let metadata = u64::try_from(input.get_i64()?).map_err(|_| invalid("invalid offset"))?;
        input.seek(SeekFrom::Start(metadata))?;
        let locations = input.get_list(|i| Ok((i.get_str()?, i.get_list(|i| Ok(i.get_i64()? as u64))?)))?;
        Ok(Self {
            name,
            is_foreground,
            locations: locations.into_iter().collect(),
            root_meshes: input.get_strs()?,
            animated_blocks: input.get_list(animated_block)?,
            individual_blocks: input.get_list(individual_block)?,
            point_locators: input.get_list(point_locator)?,
            input,
        })
    }

    /// Reads all parts of a mesh or group and combines them.
    pub fn node(&mut self, name: &str) -> io::Result<Option<Node>> {
        self.node_at_depth(name, 0)
    }

    fn node_at_depth(&mut self, name: &str, depth: usize) -> io::Result<Option<Node>> {
        if depth > MAX_DEPTH {
            return Err(invalid("a group contains itself"));
        }
        let locations = self.locations.get(name).cloned().unwrap_or_default();
        let mut res: Option<Node> = None;
        let mut has_parts = false;
        for location in locations {
            self.input.seek(SeekFrom::Start(location))?;
            let Some(part) = node(&mut self.input, true, 0)? else { continue };
            match (&mut res, part) {
                (None, part) => res = Some(part),
                (Some(Node::Mesh(mesh)), Node::Mesh(part)) => {
                    mesh.append(&part);
                    has_parts = true;
                }
                (Some(Node::Group(group)), Node::Group(part)) => {
                    for child in part.child_names {
                        if !group.child_names.contains(&child) {
                            group.child_names.push(child);
                        }
                    }
                }
                _ => return Err(invalid("a mesh and a group have the same name")),
            }
        }
        match &mut res {
            Some(Node::Mesh(mesh)) if has_parts => mesh.merge_points(),
            Some(Node::Group(group)) => {
                for child in std::mem::take(&mut group.child_names) {
                    group.children.extend(self.node_at_depth(&child, depth + 1)?);
                }
            }
            _ => {}
        }
        Ok(res)
    }
}

fn block_id<R: Read>(input: &mut R, has_layer: bool) -> io::Result<BlockId> {
    let id = input.get_i32()?;
    let (x, y, z) = (input.get_i32()?, input.get_i32()?, input.get_i32()?);
    let layer = if has_layer { input.get_len()? } else { 0 };
    Ok((id, BlockPos::new(x, y, z, layer)))
}

/// Reads numbers of four bytes. The count may be garbage, so memory is only reserved in steps.
fn numbers<R: Read, T>(input: &mut R, count: usize, convert: fn([u8; 4]) -> T) -> io::Result<Vec<T>> {
    let mut buffer = [0; 1 << 14];
    let mut res = Vec::with_capacity(count.min(1 << 20));
    while res.len() < count {
        let bytes = &mut buffer[..((count - res.len()) * 4).min(1 << 14)];
        input.read_exact(bytes)?;
        res.extend(bytes.chunks_exact(4).map(|b| convert([b[0], b[1], b[2], b[3]])));
    }
    Ok(res)
}

fn floats<R: Read>(input: &mut R, count: usize) -> io::Result<Vec<f32>> {
    numbers(input, count, f32::from_le_bytes)
}

fn ints<R: Read>(input: &mut R, count: usize) -> io::Result<Vec<i32>> {
    numbers(input, count, i32::from_le_bytes)
}

fn vectors<R: Read>(input: &mut R, count: usize) -> io::Result<Vec<[f32; 3]>> {
    let values = floats(input, count.checked_mul(3).ok_or_else(|| invalid("list is too long"))?)?;
    Ok(values.chunks_exact(3).map(|v| [v[0], v[1], v[2]]).collect())
}

/// Positions with the number of coordinates in front of them.
fn positions<R: Read>(input: &mut R) -> io::Result<Vec<[f32; 3]>> {
    let count = input.get_len()?;
    vectors(input, count / 3)
}

/// Indices into a list with `count` items.
fn indices<R: Read>(input: &mut R, len: usize, count: usize) -> io::Result<Vec<i32>> {
    let res = ints(input, len)?;
    if res.iter().any(|i| usize::try_from(*i).map_or(true, |i| i >= count)) {
        return Err(invalid("index out of bounds"));
    }
    Ok(res)
}

fn color_set<R: Read>(input: &mut R) -> io::Result<ColorSet> {
    let name = input.get_str()?;
    let components = input.get_len()?;
    if !(1..=4).contains(&components) {
        return Err(invalid("invalid number of components"));
    }
    let count = input.get_len()?;
    let values = floats(input, count.checked_mul(components).ok_or_else(|| invalid("list is too long"))?)?;
    let len = input.get_len()?;
    Ok(ColorSet::from_data(name, components, values, indices(input, len, count)?))
}

fn optional_str<R: Read>(input: &mut R) -> io::Result<Option<String>> {
    if input.get_bool()? { input.get_str().map(Some) } else { Ok(None) }
}

fn subset<R: Read>(input: &mut R) -> io::Result<Subset> {
    let name = input.get_str()?;
    let texture = optional_str(input)?;
    let mat_texture = optional_str(input)?;
    let animated_texture = input.get_bool()?;
    let is_unique = input.get_bool()?;
    let unique_id = Some(input.get_i64()?).filter(|_| is_unique);
    let purpose = Purpose::from_id(input.get_i32()?);
    let count = input.get_len()?;
    Ok(Subset { name, texture, mat_texture, animated_texture, unique_id, purpose, faces: ints(input, count)? })
}

fn mesh<R: Read>(input: &mut R) -> io::Result<Mesh> {
    let name = input.get_str()?;
    let double_sided = input.get_i32()? > 0;
    let purpose = Purpose::from_id(input.get_i32()?);
    let texture = input.get_str()?;
    let mat_texture = input.get_str()?;
    let animated_texture = input.get_i32()? > 0;
    let shading = ShadingMode::from_name(&input.get_str()?);
    let light_emission = input.get_u8()? as i8;
    let extra_data = input.get_str()?;
    let [point_count, uv_count, corner_uv_count, normal_count, face_count] =
        [input.get_len()?, input.get_len()?, input.get_len()?, input.get_len()?, input.get_len()?];
    let points = vectors(input, point_count)?;
    let coordinates = |input: &mut R, components: usize, count: usize| {
        let len = count.checked_mul(components).ok_or_else(|| invalid("list is too long"))?;
        Ok::<_, io::Error>(Mesh::coordinates(components, floats(input, len)?))
    };
    let uvs = coordinates(input, 2, uv_count)?;
    let corner_uvs = coordinates(input, 2, corner_uv_count)?;
    let normals = coordinates(input, 3, normal_count)?;
    let corner_count = face_count.checked_mul(4).ok_or_else(|| invalid("list is too long"))?;
    let mut res = Mesh {
        name,
        purpose,
        texture,
        mat_texture,
        animated_texture,
        double_sided,
        shading,
        light_emission,
        extra_data,
        points,
        uvs,
        corner_uvs,
        normals,
        face_indices: indices(input, corner_count, point_count)?,
        uv_indices: indices(input, corner_count, uv_count)?,
        corner_uv_indices: if corner_uv_count > 0 {
            indices(input, corner_count, corner_uv_count)?
        } else {
            Vec::new()
        },
        normal_indices: indices(input, face_count, normal_count)?,
        ..Mesh::default()
    };
    for set in input.get_list(color_set)? {
        match set.name.as_str() {
            "Cd" => res.colors = Some(set),
            "CdAO" => res.ambient_occlusion = Some(set),
            _ => res.color_sets.push(set),
        }
    }
    res.subsets = input.get_list(subset)?;
    Ok(res)
}

/// Reads a mesh or a group. Groups in chunks only have the names of their children.
fn node<R: Read>(input: &mut R, in_chunk: bool, depth: usize) -> io::Result<Option<Node>> {
    match input.get_u8()? {
        0 => Ok(None),
        1 => Ok(Some(Node::Mesh(Box::new(mesh(input)?)))),
        2 if depth < MAX_DEPTH => {
            let mut group = Group {
                name: input.get_str()?,
                purpose: Purpose::from_id(input.get_i32()?),
                extra_data: input.get_str()?,
                ..Group::default()
            };
            if in_chunk {
                group.child_names = input.get_strs()?;
            } else {
                while let Some(child) = node(input, false, depth + 1)? {
                    group.children.push(child);
                }
            }
            Ok(Some(Node::Group(group)))
        }
        _ => Err(invalid("unknown type of mesh")),
    }
}

fn point_locator<R: Read>(input: &mut R) -> io::Result<PointLocator> {
    let name = input.get_str()?;
    let count = input.get_len()?;
    Ok(PointLocator { name, points: vectors(input, count)? })
}

fn individual_block<R: Read>(input: &mut R) -> io::Result<IndividualBlock> {
    let id = block_id(input, true)?;
    Ok(IndividualBlock { id, positions: positions(input)?, color_sets: input.get_list(color_set)? })
}

fn animated_block<R: Read>(input: &mut R) -> io::Result<AnimatedBlock> {
    let name = input.get_str()?;
    let id = block_id(input, false)?;
    let duration = input.get_f32()?;
    let light_emission = input.get_u8()? as i8;
    let positions = positions(input)?;
    // The positions in the world are not needed.
    input.get_list(R::get_i32)?;
    let count = input.get_len()?;
    let mut time_offsets = floats(input, count)?;
    time_offsets.resize(positions.len(), 0.0);
    Ok(AnimatedBlock {
        name,
        id,
        duration,
        light_emission,
        positions,
        time_offsets,
        biome: biome(input)?,
        color_sets: input.get_list(color_set)?,
    })
}

fn biome<R: Read>(input: &mut R) -> io::Result<BlendedBiome> {
    /// Files have the corners sorted by X, Y and Z, in memory it is Y, Z and X.
    const CORNERS: [usize; 8] = [0, 2, 4, 6, 1, 3, 5, 7];
    let mut res = BlendedBiome::new();
    input.get_bool()?;
    for _ in 0..input.get_len()? {
        let name = color_map_id(&input.get_str()?);
        let mut color = WeightedColor::default();
        for corner in CORNERS {
            let [r, g, b, a] = [input.get_f32()?, input.get_f32()?, input.get_f32()?, input.get_f32()?];
            color.colors[corner] = Color::rgba(r, g, b, a);
            color.weights[corner] = input.get_f32()?;
        }
        res.insert(name, color);
    }
    Ok(res)
}

fn transform<R: Read>(input: &mut R) -> io::Result<Transform> {
    let mut channel = || {
        input.get_list(|i| Ok((i.get_f32()?, [i.get_f32()?, i.get_f32()?, i.get_f32()?])))
    };
    Ok([channel()?, channel()?, channel()?])
}

fn bone<R: Read>(input: &mut R, depth: usize) -> io::Result<Bone> {
    if depth > MAX_DEPTH {
        return Err(invalid("too many nested bones"));
    }
    Ok(Bone {
        name: input.get_str()?,
        transform: if input.get_i32()? == 1 { Some(transform(input)?) } else { None },
        visible: input.get_bool()?,
        children: input.get_list(|i| bone(i, depth + 1))?,
    })
}
