//! Writes meshes and groups.

use super::mesh::{ColorSet, Group, Mesh, Node, Pool, Purpose, Subset};
use super::writer::{Each, List, Raw, Target, Tuple, UsdWriter, Value};
use super::Context;
use crate::color::Color;
use crate::config::Config;
use crate::materials::network::{AttributeValue, Source};
use crate::materials::{make_safe_name, material_name, Material, MaterialKey, UsedMaterial, UsedMaterials};
use crate::util::json::{self, ObjectExt};
use crate::util::log;
use std::sync::Arc;

/// Writes the meshes of one file and collects their materials.
pub struct GeometryWriter<'a> {
    pub context: &'a Context<'a>,
    /// What comes before the name of a material in the target of a relationship.
    pub material_prefix: &'static str,
    pub used: UsedMaterials,
}

/// What changes when an attribute is animated.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AnimatedBy {
    Topology,
    Points,
    Uvs,
    VertexColors,
    Nothing,
}

/// An attribute that describes the geometry of a mesh.
pub struct MeshAttribute<'a> {
    pub kind: &'static str,
    pub name: String,
    face_varying: bool,
    animated_by: AnimatedBy,
    pub value: Box<dyn Value + 'a>,
}

impl MeshAttribute<'_> {
    pub fn is_animated(&self, animates: crate::model::Animates) -> bool {
        match self.animated_by {
            AnimatedBy::Nothing => false,
            _ if animates.topology => true,
            AnimatedBy::Topology => false,
            AnimatedBy::Points => animates.points,
            AnimatedBy::Uvs => animates.uvs,
            AnimatedBy::VertexColors => animates.vertex_colors,
        }
    }

    pub fn write(&self, w: &mut UsdWriter) {
        self.write_value(w, &self.value);
    }

    /// Writes a value that is replaced by an animation.
    pub fn write_placeholder(&self, w: &mut UsdWriter) {
        self.write_value(w, Raw("[]"));
    }

    fn write_value(&self, w: &mut UsdWriter, value: impl Value) {
        if self.face_varying {
            w.face_varying(self.kind, &self.name, value);
        } else {
            w.attribute(self.kind, &self.name, value);
        }
    }
}

impl Value for Box<dyn Value + '_> {
    fn write(&self, out: &mut Vec<u8>) {
        (**self).write(out);
    }
}

/// The type of an array of values with the given number of components.
pub fn color_type(components: usize) -> &'static str {
    match components {
        2 => "float2[]",
        3 => "color3f[]",
        4 => "color4f[]",
        _ => "float[]",
    }
}

/// Writes values as tuples, or as plain numbers if they have only one component.
pub struct Component<'a>(pub &'a [f32]);

impl Value for Component<'_> {
    fn write(&self, out: &mut Vec<u8>) {
        match self.0 {
            [v] => v.write(out),
            values => Tuple(values).write(out),
        }
    }
}

struct Attributes<'a> {
    items: Vec<MeshAttribute<'a>>,
}

impl<'a> Attributes<'a> {
    fn push(&mut self, kind: &'static str, name: impl Into<String>, by: AnimatedBy, value: impl Value + 'a) {
        self.items.push(MeshAttribute {
            kind,
            name: name.into(),
            face_varying: false,
            animated_by: by,
            value: Box::new(value),
        });
    }

    fn push_face_varying(&mut self, kind: &'static str, name: &str, by: AnimatedBy, value: impl Value + 'a) {
        self.push(kind, format!("primvars:{name}"), by, value);
        if let Some(attribute) = self.items.last_mut() {
            attribute.face_varying = true;
        }
    }

    /// Values with an index for each corner of each face, or the values of all corners.
    fn push_primvar(
        &mut self,
        (kind, name, by): (&'static str, &str, AnimatedBy),
        values: &'a Pool,
        indices: impl Iterator<Item = i32> + Clone + 'a,
        indexed: bool,
    ) {
        if indexed {
            self.push_face_varying(kind, name, by, Each(values.iter().map(Component)));
            self.push("int[]", format!("primvars:{name}:indices"), by, Each(indices));
        } else {
            let value = move |i| Component(values.get(i).unwrap_or(&[1.0; 4][..values.components]));
            self.push_face_varying(kind, name, by, Each(indices.map(value)));
        }
    }

    fn push_colors(&mut self, kind: &'static str, name: &str, by: AnimatedBy, set: &'a ColorSet, config: &Config) {
        let indexed = config.use_indexed_vertex_colors;
        self.push_primvar((kind, name, by), &set.values, set.indices.iter().copied(), indexed);
    }
}

/// The geometry of a mesh as USD attributes.
pub fn mesh_attributes<'a>(context: &Context, mesh: &'a Mesh) -> Vec<MeshAttribute<'a>> {
    let config = &context.session.config;
    let mut res = Attributes { items: Vec::new() };
    res.push("point3f[]", "points", AnimatedBy::Points, List(&mesh.points));
    res.push("int[]", "faceVertexIndices", AnimatedBy::Topology, List(&mesh.face_indices));
    let counts = Each(std::iter::repeat(4).take(mesh.face_count()));
    res.push("int[]", "faceVertexCounts", AnimatedBy::Topology, counts);
    let uvs = ("texCoord2f[]", "st", AnimatedBy::Uvs);
    res.push_primvar(uvs, &mesh.uvs, mesh.uv_indices.iter().copied(), config.use_indexed_uvs);
    if config.calculate_corner_uvs {
        let uvs = ("texCoord2f[]", "uvCornerST", AnimatedBy::Uvs);
        res.push_primvar(uvs, &mesh.corner_uvs, mesh.corner_uv_indices.iter().copied(), config.use_indexed_uvs);
    }
    let normals = ("normal3f[]", "normals", AnimatedBy::Points);
    let indices = mesh.normal_indices.iter().flat_map(|i| [*i; 4]);
    res.push_primvar(normals, &mesh.normals, indices, config.use_indexed_normals);

    let as_display_color = config.export_vertex_color_as_display_color;
    if let Some(colors) = &mesh.colors {
        if !as_display_color {
            res.push_colors("color3f[]", "Cd", AnimatedBy::VertexColors, colors, config);
        } else if config.export_display_color {
            res.push_colors("color3f[]", "displayColor", AnimatedBy::VertexColors, colors, config);
        }
    }
    if config.export_display_color && !as_display_color {
        let mut color = Color::from_rgb(context.session.default_color(&mesh.texture));
        if let Some(colors) = &mesh.colors {
            let [r, g, b, _] = colors.first();
            color.mult(Color::rgb(r, g, b));
        }
        let color = Each(std::iter::once([color.r, color.g, color.b]));
        res.push("color3f[]", "primvars:displayColor", AnimatedBy::Nothing, color);
    }
    if let Some(values) = &mesh.ambient_occlusion {
        let name = if config.export_ambient_occlusion_as_display_opacity { "displayOpacity" } else { "CdAO" };
        res.push_colors("float[]", name, AnimatedBy::Points, values, config);
    }
    for set in &mesh.color_sets {
        res.push_colors(color_type(set.values.components), &set.name, AnimatedBy::VertexColors, set, config);
    }
    res.items
}

fn name_or<'a>(name: &'a str, default: &'a str) -> String {
    make_safe_name(if name.is_empty() { default } else { name })
}

impl GeometryWriter<'_> {
    /// Finds the material and returns the path to bind, unless there is no template for it.
    fn use_material(&mut self, mesh: &Mesh, texture: &str, mat_texture: &str) -> Option<(String, Arc<Material>)> {
        let session = self.context.session;
        let key = MaterialKey {
            texture: mat_texture.to_owned(),
            biome_color: mesh.colors.is_some(),
            double_sided: mesh.double_sided,
            emits_light: mesh.light_emission > 0,
            shading: mesh.shading,
            color_sets: mesh.color_set_names(),
            export_folder: self.context.export_folder.clone(),
        };
        let material = session.materials.material(session, &key)?;
        let name = material_name(session, texture, &material);
        let path = format!("{}{name}", self.material_prefix);
        let used = || UsedMaterial { texture: texture.to_owned(), material: material.clone() };
        self.used.entry(name).or_insert_with(used);
        Some((path, material))
    }

    /// The path to bind for the material of the mesh.
    pub fn material_path(&mut self, mesh: &Mesh) -> Option<String> {
        self.use_material(mesh, &mesh.texture, &mesh.mat_texture).map(|(path, _)| path)
    }

    /// Writes the attributes that do not depend on the geometry.
    pub fn write_settings(&mut self, w: &mut UsdWriter, mesh: &Mesh) {
        let material = self.use_material(mesh, &mesh.texture, &mesh.mat_texture);
        let nodes = material.iter().flat_map(|(_, m)| &m.network.nodes);
        // Such a node contains attributes for the meshes that use the material.
        for attribute in nodes.filter(|n| n.kind.as_deref() == Some("MESH:Attributes")).flat_map(|n| &n.attributes) {
            let (Some(kind), Source::Value(value)) = (&attribute.kind, &attribute.source) else { continue };
            match value {
                AttributeValue::Text(text) => w.attribute(kind, &attribute.name, Raw(text)),
                AttributeValue::Bool(v) => w.attribute(kind, &attribute.name, *v),
                AttributeValue::Number(v) => w.attribute(kind, &attribute.name, *v),
                AttributeValue::Numbers(v) if kind.ends_with("[]") => w.attribute(kind, &attribute.name, List(v)),
                AttributeValue::Numbers(v) => w.attribute(kind, &attribute.name, Tuple(v)),
                AttributeValue::Texts(v) => {
                    w.attribute(kind, &attribute.name, Raw(&format!("[{}]", v.join(", "))));
                }
            }
        }
        w.attribute("uniform bool", "doubleSided", mesh.double_sided);
        // RenderMan ignores the attribute above.
        w.attribute("int", "primvars:ri:attributes:Ri:Sides", if mesh.double_sided { 2 } else { 1 });
        w.attribute("uniform token", "subdivisionScheme", "none");
    }

    /// Writes what is visible while working to `proxy`, and what is added or replaced for
    /// rendering to `render`.
    pub fn write_node(&mut self, mut node: Node, proxy: &mut UsdWriter, render: Option<&mut UsdWriter>) {
        self.prepare(&mut node);
        self.write_for(&node, proxy, Purpose::Proxy);
        if let Some(render) = render {
            self.write_for(&node, render, Purpose::Render);
        }
    }

    fn prepare(&self, node: &mut Node) {
        match node {
            Node::Mesh(mesh) => {
                mesh.validate_subsets();
                self.context.banners.resolve(self.context.session, mesh);
            }
            Node::Group(group) => group.children.iter_mut().for_each(|c| self.prepare(c)),
        }
    }

    fn write_for(&mut self, node: &Node, w: &mut UsdWriter, purpose: Purpose) {
        let (name, own_purpose) = match node {
            Node::Mesh(mesh) => (name_or(&mesh.name, "mesh"), mesh.purpose),
            Node::Group(group) => (name_or(&group.name, "group"), group.purpose),
        };
        if purpose == Purpose::Render && own_purpose == Purpose::Proxy {
            // It is already in the other file. This hides it when rendering.
            w.plain_prim("over", &name, |w| w.attribute("uniform token", "purpose", "proxy"));
            return;
        }
        if own_purpose != purpose && own_purpose != Purpose::Undefined {
            return;
        }
        let is_addition = purpose == Purpose::Render && own_purpose == Purpose::Undefined;
        if is_addition && !node.has_purpose(Purpose::Render) {
            return;
        }
        match node {
            Node::Mesh(mesh) if is_addition => {
                w.plain_prim("over", &name, |w| self.write_subsets(w, mesh, purpose));
            }
            Node::Mesh(mesh) => self.write_mesh(w, mesh, &name, purpose),
            Node::Group(group) => {
                let specifier = if is_addition { "over" } else { "def Xform" };
                w.plain_prim(specifier, &name, |w| {
                    if group.purpose == Purpose::Render {
                        w.attribute("uniform token", "purpose", "render");
                    }
                    if !is_addition {
                        write_transform(w, group);
                    }
                    group.children.iter().for_each(|child| self.write_for(child, w, purpose));
                });
            }
        }
    }

    fn write_mesh(&mut self, w: &mut UsdWriter, mesh: &Mesh, name: &str, purpose: Purpose) {
        w.prim("def Mesh", name, binding_schema, |w| {
            if mesh.purpose == Purpose::Render {
                w.attribute("uniform token", "purpose", "render");
            }
            self.write_settings(w, mesh);
            mesh_attributes(self.context, mesh).iter().for_each(|a| a.write(w));
            if !mesh.subsets.is_empty() {
                w.attribute("uniform token", "subsetFamily:materialBind:familyType", "partition");
            }
            if let Some(path) = self.material_path(mesh) {
                w.attribute("rel", "material:binding", Target(&path));
            }
            self.write_subsets(w, mesh, purpose);
        });
    }

    fn write_subsets(&mut self, w: &mut UsdWriter, mesh: &Mesh, purpose: Purpose) {
        for subset in &mesh.subsets {
            let name = name_or(&subset.name, "subset");
            if purpose == Purpose::Render && subset.purpose == Purpose::Proxy {
                w.prim("over", &name, |w| w.metadata("active", false), |_| {});
            } else if subset.purpose == purpose || subset.purpose == Purpose::Undefined {
                self.write_subset(w, mesh, subset, &name);
            }
        }
    }

    fn write_subset(&mut self, w: &mut UsdWriter, mesh: &Mesh, subset: &Subset, name: &str) {
        let metadata = |w: &mut UsdWriter| {
            if subset.mat_texture.is_some() {
                binding_schema(w);
                w.metadata("customData", Raw("{\ndictionary Maya = {\nbool generated = 1\n}\n}"));
            }
        };
        w.prim("def GeomSubset", name, metadata, |w| {
            w.attribute("uniform token", "elementType", "face");
            if subset.mat_texture.is_some() {
                w.attribute("uniform token", "familyName", "materialBind");
            }
            w.attribute("int[]", "indices", List(&subset.faces));
            if let Some(mat_texture) = &subset.mat_texture {
                let texture = subset.texture.as_deref().unwrap_or(&mesh.texture);
                if let Some((path, _)) = self.use_material(mesh, texture, mat_texture) {
                    w.attribute("rel", "material:binding", Target(&path));
                }
            }
        });
    }
}

/// Allows a prim to have a material.
pub fn binding_schema(w: &mut UsdWriter) {
    w.metadata("apiSchemas", List(&["MaterialBindingAPI"]));
}

/// Groups can have a JSON object with the transformation of the model that they came from.
fn write_transform(w: &mut UsdWriter, group: &Group) {
    if group.extra_data.is_empty() {
        return;
    }
    let data = match json::parse(&group.extra_data) {
        Ok(data) => data,
        Err(e) => return log::warn(format_args!("Invalid extra data of {}: {e}", group.name)),
    };
    let mut order = Vec::new();
    let operations = [
        ("translate", "xformOp:translate", 1.0),
        ("pivot", "xformOp:translate:pivot", 1.0),
        ("rotate", "xformOp:rotateXYZ", 1.0),
        ("scale", "xformOp:scale", 1.0),
        ("pivot", "xformOp:translate:pivotInverse", -1.0),
    ];
    for (key, operation, sign) in operations {
        if let Some(value) = data.get_vec3(key) {
            w.attribute("double3", operation, value.map(|v| v * sign));
            order.push(operation);
        }
    }
    w.attribute("uniform token[]", "xformOpOrder", List(&order));
}
