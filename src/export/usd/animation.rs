//! Writes animated blocks. The geometry of all frames is in a file of its own, and value clips
//! play it with a different time offset for each block.

use super::geometry::{binding_schema, mesh_attributes, GeometryWriter, MeshAttribute};
use super::instances::{write_position, Instances};
use super::mesh::Mesh;
use super::miex::AnimatedBlock;
use super::Context;
use super::writer::{Asset, Each, List, Target, UsdWriter, Value};
use crate::export::ExportError;
use crate::materials::{make_safe_name, MaterialKey};
use crate::model::baked::AnimationFrame;
use crate::model::ShadingMode;
use crate::model::{Animates, ModelFace};
use crate::pack::tints::TintLayers;
use indexmap::IndexMap;
use rustc_hash::{FxHashMap, FxHashSet};

/// Limits what broken durations can lead to.
const MAX_FRAMES: f32 = 100_000.0;

/// How an animated block can be referred to.
pub struct AnimatedPrim {
    /// The name of the prim in the files with the animation.
    name: String,
    /// The name and the bound material of each mesh.
    meshes: Vec<(String, Option<String>)>,
}

struct AnimatedMesh {
    name: String,
    animates: Animates,
    /// `None` for the frames in which the mesh does not exist.
    frames: Vec<Option<Mesh>>,
}

/// Decides which faces share a mesh.
#[derive(Clone, PartialEq, Eq, Hash)]
struct FaceKind {
    texture: &'static str,
    has_tint: bool,
    double_sided: bool,
    shading: ShadingMode,
    emits_light: bool,
}

struct FrameCollector<'a> {
    geometry: &'a GeometryWriter<'a>,
    block: &'a AnimatedBlock,
    block_name: String,
    meshes: IndexMap<(String, i32), AnimatedMesh>,
    by_kind: FxHashMap<FaceKind, usize>,
}

impl FrameCollector<'_> {
    /// The mesh for faces of the given kind.
    fn mesh_index(&mut self, kind: FaceKind) -> usize {
        if let Some(index) = self.by_kind.get(&kind) {
            return *index;
        }
        let context = self.geometry.context;
        let session = context.session;
        let key = MaterialKey {
            texture: kind.texture.to_owned(),
            biome_color: kind.has_tint,
            double_sided: kind.double_sided,
            emits_light: kind.emits_light,
            shading: kind.shading,
            color_sets: Vec::new(),
            export_folder: context.export_folder.clone(),
        };
        let hash = session.materials.material(session, &key).map_or(0, |m| m.hash);
        let texture = session.atlas.item(kind.texture).map_or(kind.texture, |item| item.atlas);
        let entry = self.meshes.entry((texture.to_owned(), hash));
        let index = entry.index();
        entry.or_insert_with(|| AnimatedMesh {
            name: make_safe_name(&format!("{texture}_{hash:x}")),
            animates: Animates::default(),
            frames: Vec::new(),
        });
        self.by_kind.insert(kind, index);
        index
    }

    fn add_frame(&mut self, frame: usize, animation: AnimationFrame) {
        let session = self.geometry.context.session;
        let (id, pos) = self.block.id;
        let baked = session.bake_frame(id, pos, animation);
        let mut models = Vec::new();
        baked.collect_models(session, pos, &mut models);
        for model in &models {
            for face in &model.faces {
                let texture = model.texture(face.texture);
                if texture.is_empty() {
                    continue;
                }
                let tint = self.tint(baked.tint.as_ref(), face, texture);
                let index = self.mesh_index(FaceKind {
                    texture,
                    has_tint: tint.is_some(),
                    double_sided: face.double_sided,
                    shading: face.shading,
                    emits_light: baked.light.emission > 0,
                });
                let mesh = &mut self.meshes[index];
                let animates = &mut mesh.animates;
                animates.topology |= model.animates.topology;
                animates.points |= model.animates.points;
                animates.uvs |= model.animates.uvs;
                animates.vertex_colors |= model.animates.vertex_colors;
                mesh.frames.resize_with(mesh.frames.len().max(frame + 1), || None);
                let mesh = mesh.frames[frame].get_or_insert_with(|| {
                    let atlas = session.atlas.item(texture);
                    Mesh {
                        texture: atlas.map_or(texture, |a| a.atlas).to_owned(),
                        mat_texture: texture.to_owned(),
                        double_sided: model.double_sided,
                        shading: face.shading,
                        light_emission: self.block.light_emission,
                        extra_data: model.extra_data.clone(),
                        ..Mesh::default()
                    }
                });
                mesh.double_sided |= face.double_sided;
                self.geometry.add_face(mesh, face, texture, tint);
            }
        }
    }

    fn tint(&self, layers: Option<&TintLayers>, face: &ModelFace, texture: &str) -> Option<[f32; 3]> {
        let config = &self.geometry.context.session.config;
        let index = if face.tint_index < 0 && config.force_biome_color.contains(texture) { 0 } else { face.tint_index };
        if index < 0 || config.force_no_biome_color.contains(&self.block_name) {
            return None;
        }
        let color = layers?.layer(index)?.resolve(&self.block.biome)?.colors[0];
        Some([color.r, color.g, color.b])
    }
}

impl GeometryWriter<'_> {
    fn add_face(&self, mesh: &mut Mesh, face: &ModelFace, texture: &str, tint: Option<[f32; 3]>) {
        let session = self.context.session;
        // The origin of an instance is at the centre of the bottom of its block.
        let scale = session.config.block_size_in_units / 16.0;
        let points = face.points.map(|[x, y, z]| [(x - 8.0) * scale, y * scale, (z - 8.0) * scale]);
        let uvs = match session.atlas.item(texture) {
            None => face.uvs,
            Some(a) => face.uvs.map(|[u, v]| {
                let bottom = a.height - a.y - a.padding as f32;
                [(u + a.x * 16.0) / a.width, (v + bottom * 16.0) / a.height]
            }),
        };
        let color = match (face.color, tint) {
            (Some(a), Some(b)) => Some(std::array::from_fn(|i| a[i] * b[i])),
            (a, b) => a.or(b),
        };
        let normal = face.normal();
        mesh.add_face(&points, &uvs.map(|uv| uv.map(|v| v / 16.0)), [normal.x, normal.y, normal.z], color);
    }

    fn collect_meshes(&self, block: &AnimatedBlock) -> Result<Vec<AnimatedMesh>, ExportError> {
        let session = self.context.session;
        let (id, pos) = block.id;
        let Some(handler) = session.baked(id, pos).animation.clone() else { return Ok(Vec::new()) };
        let mut collector = FrameCollector {
            geometry: self,
            block,
            block_name: session.block_state(session.blocks.get(id)).name.to_string(),
            meshes: IndexMap::new(),
            by_kind: FxHashMap::default(),
        };
        let frame_rate = session.config.animation_frame_rate;
        let count = (block.duration * frame_rate).floor().clamp(0.0, MAX_FRAMES) as usize + 1;
        for frame in 0..count {
            self.context.check_cancelled()?;
            collector.add_frame(frame, AnimationFrame { handler: &handler, time: frame as f32 / frame_rate });
        }
        let finish = |mut mesh: AnimatedMesh| {
            mesh.frames.resize_with(count, || None);
            mesh.animates.topology |= mesh.frames.iter().any(Option::is_none);
            mesh
        };
        Ok(collector.meshes.into_values().map(finish).collect())
    }

    /// Writes the files with the geometry of all animated blocks of a chunk.
    pub fn write_animations(
        &mut self,
        chunk: &str,
        blocks: &[AnimatedBlock],
    ) -> Result<Vec<AnimatedPrim>, ExportError> {
        if blocks.is_empty() {
            return Ok(Vec::new());
        }
        let context = self.context;
        let create = |suffix: &str| context.create(&context.chunks_folder.join(format!("{chunk}_anim{suffix}.usd")));
        let (mut clips, mut manifest, mut topology) = (create("")?, create(".manifest")?, create(".topology")?);
        let mut prims = Vec::with_capacity(blocks.len());
        for block in blocks {
            let (id, pos) = block.id;
            let name = format!("{}_{id:x}_{:x}_{:x}_{:x}_", block.name, pos.x, pos.y, pos.z);
            let mut prim = AnimatedPrim { name: make_safe_name(&name), meshes: Vec::new() };
            let mut meshes = self.collect_meshes(block)?;
            if let [mesh] = meshes.as_mut_slice() {
                mesh.name.clone_from(&prim.name);
                write_animated_mesh(context, mesh, &mut clips, &mut manifest);
                topology.plain_prim("def Mesh", &prim.name, |w| prim.meshes.push(self.write_topology(w, mesh)));
            } else if !meshes.is_empty() {
                clips.plain_prim("def Xform", &prim.name, |clips| {
                    manifest.plain_prim("def Xform", &prim.name, |manifest| {
                        for mesh in meshes.iter().filter(|m| m.animates != Animates::default()) {
                            write_animated_mesh(context, mesh, clips, manifest);
                        }
                    });
                });
                topology.plain_prim("def Xform", &prim.name, |w| {
                    for mesh in &mut meshes {
                        let name = mesh.name.clone();
                        w.prim("def Mesh", &name, binding_schema, |w| prim.meshes.push(self.write_topology(w, mesh)));
                    }
                });
            }
            prims.push(prim);
        }
        clips.finish()?;
        manifest.finish()?;
        topology.finish()?;
        Ok(prims)
    }

    /// Writes everything that is not animated. Returns the name and the material.
    fn write_topology(&mut self, w: &mut UsdWriter, mesh: &mut AnimatedMesh) -> (String, Option<String>) {
        let context = self.context;
        let mut material = None;
        if let Some(first) = mesh.frames.iter_mut().flatten().next() {
            context.banners.resolve(context.session, first);
            self.write_settings(w, first);
            material = self.material_path(first);
            for attribute in mesh_attributes(context, first) {
                if attribute.is_animated(mesh.animates) {
                    attribute.write_placeholder(w);
                } else {
                    attribute.write(w);
                }
            }
        }
        (mesh.name.clone(), material)
    }

    /// Writes the animated blocks of a chunk into the file of that chunk.
    pub fn write_animated_blocks(
        &self,
        w: &mut UsdWriter,
        chunk: &str,
        blocks: &[AnimatedBlock],
        prims: &[AnimatedPrim],
    ) {
        let config = &self.context.session.config;
        let blocks = blocks.iter().zip(prims).filter(|(_, prim)| !prim.meshes.is_empty());
        if !config.use_point_instancers_for_animated_blocks {
            for (block, prim) in blocks {
                for (i, (position, offset)) in block.positions.iter().zip(&block.time_offsets).enumerate() {
                    let name = format!("{}_{i}", prim.name);
                    self.write_reference(w, chunk, &name, (block, prim), *offset, Some(*position));
                }
            }
            return;
        }
        let mut instances = Instances::default();
        let mut prototypes = Vec::new();
        for (block, prim) in blocks {
            // Blocks with similar offsets share a prototype. Otherwise there would hardly be any
            // blocks with the same one.
            let radius = config.animated_blocks_point_instancer_time_offset_merge_radius.max(1) as f32;
            let group = |offset: &f32| (offset * config.animation_frame_rate / radius).floor() as i32;
            let mut groups: Vec<i32> = Vec::new();
            let mut seen = FxHashSet::default();
            groups.extend(block.time_offsets.iter().map(group).filter(|g| seen.insert(*g)));
            let first = instances.prototypes.len();
            let indices: FxHashMap<i32, i32> = groups.iter().zip(first as i32..).map(|(g, i)| (*g, i)).collect();
            for group in &groups {
                let name = format!("{}_{group}", prim.name).replace('-', "N");
                instances.prototypes.push(format!("Prototypes/{name}"));
                prototypes.push((name, (block, prim), *group as f32 * radius / config.animation_frame_rate));
            }
            let prototype = block.time_offsets.iter().map(|offset| indices[&group(offset)]);
            instances.add(&block.positions, prototype, &block.color_sets);
            if !config.use_single_point_instancer {
                let instances = std::mem::take(&mut instances);
                self.write_instancer(w, chunk, &prim.name, &instances, &std::mem::take(&mut prototypes));
            }
        }
        if config.use_single_point_instancer {
            self.write_instancer(w, chunk, "animated_blocks", &instances, &prototypes);
        }
    }

    fn write_instancer(
        &self,
        w: &mut UsdWriter,
        chunk: &str,
        name: &str,
        instances: &Instances,
        prototypes: &[(String, (&AnimatedBlock, &AnimatedPrim), f32)],
    ) {
        instances.write(w, name, |w| {
            w.plain_prim("over", "Prototypes", |w| {
                for (name, block, offset) in prototypes {
                    self.write_reference(w, chunk, name, *block, *offset, None);
                }
            });
        });
    }

    fn write_reference(
        &self,
        w: &mut UsdWriter,
        chunk: &str,
        name: &str,
        (block, prim): (&AnimatedBlock, &AnimatedPrim),
        time_offset: f32,
        position: Option<[f32; 3]>,
    ) {
        let single = matches!(prim.meshes.as_slice(), [_]);
        let metadata = |w: &mut UsdWriter| {
            let topology = format!("./{chunk}_anim.topology.usd");
            w.metadata("references", (Asset(&topology), Target(&format!("/{}", prim.name))));
            w.metadata_dictionary("clips", |w| {
                w.dictionary("default", |w| {
                    w.entry("asset[]", "assetPaths", List(&[Asset(&format!("./{chunk}_anim.usd"))]));
                    w.entry("asset", "manifestAssetPath", Asset(&format!("./{chunk}_anim.manifest.usd")));
                    w.entry("double2[]", "active", List(&[[0.0, 0.0]]));
                    w.entry("string", "primPath", format!("/{}", prim.name));
                    w.entry("double2[]", "times", Each(self.clip_times(block.duration, time_offset)));
                });
            });
            w.metadata("clipSets", List(&["default"]));
            w.metadata("kind", "subcomponent");
            if single {
                binding_schema(w);
            }
        };
        w.prim(if single { "def Mesh" } else { "def Xform" }, name, metadata, |w| {
            if let Some(position) = position {
                write_position(w, position);
            }
            let bind = |w: &mut UsdWriter, material: &Option<String>| {
                if let Some(path) = material {
                    w.attribute("rel", "material:binding", Target(path));
                }
            };
            match prim.meshes.as_slice() {
                [(_, material)] => bind(w, material),
                meshes => {
                    for (name, material) in meshes {
                        w.prim("def Mesh", name, binding_schema, |w| bind(w, material));
                    }
                }
            }
        });
    }

    /// The times of the scene and the frames of the animation that belong to them, for enough
    /// loops to fill the whole animation range.
    fn clip_times(&self, duration: f32, time_offset: f32) -> impl Iterator<Item = [f32; 2]> + Clone {
        let config = &self.context.session.config;
        let (start, rate) = (config.animation_start_frame, config.animation_frame_rate);
        let loops = (config.animation_end_frame - start) / rate / duration + 1.0;
        (0..loops.clamp(1.0, MAX_FRAMES) as i32).flat_map(move |i| {
            let time = |i: i32| {
                let time = (i as f32 * duration - time_offset) * rate + start;
                ((f64::from(time) * 100.0).floor() / 100.0) as f32
            };
            [[time(i), 0.0], [time(i + 1), duration * rate]]
        })
    }
}

/// Writes the values of the animated attributes for each frame.
fn write_animated_mesh(
    context: &Context,
    mesh: &AnimatedMesh,
    clips: &mut UsdWriter,
    manifest: &mut UsdWriter,
) {
    let frames: Vec<_> = mesh.frames.iter().map(|m| m.as_ref().map(|m| mesh_attributes(context, m))).collect();
    let animated = || frames.iter().flatten().next().into_iter().flatten().filter(|a| a.is_animated(mesh.animates));
    manifest.plain_prim("def Mesh", &mesh.name, |w| animated().for_each(|a| w.declare(a.kind, &a.name)));
    clips.plain_prim("def Mesh", &mesh.name, |w| {
        for attribute in animated() {
            let samples = frames.iter().enumerate();
            w.time_samples(attribute.kind, &attribute.name, samples.map(|(i, frame)| (i as f32, find(frame, attribute))));
        }
    });
}

/// The value that an attribute has in a frame.
fn find<'a, 'b>(frame: &'a Option<Vec<MeshAttribute<'b>>>, attribute: &MeshAttribute) -> OrEmpty<&'a MeshAttribute<'b>> {
    OrEmpty(frame.iter().flatten().find(|a| a.name == attribute.name))
}

/// An array that does not have to exist.
struct OrEmpty<T>(Option<T>);

impl Value for OrEmpty<&MeshAttribute<'_>> {
    fn write(&self, out: &mut Vec<u8>) {
        match self.0 {
            Some(attribute) => attribute.value.write(out),
            None => out.extend_from_slice(b"[]"),
        }
    }
}
