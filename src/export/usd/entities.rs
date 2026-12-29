//! Writes entities, which are instances of prototypes that can have a pose of their own.

use super::geometry::GeometryWriter;
use super::miex::{Bone, Channel, EntityFile, Transform};
use super::writer::{List, Target, UsdWriter};
use super::{write_material_slots, Context};
use crate::export::ExportError;
use crate::materials::{make_safe_name, UsedMaterials};
use std::path::Path;

const OPERATIONS: [&str; 3] = ["xformOp:translate", "xformOp:rotateXYZ", "xformOp:scale"];

/// Converts the file with the entities, and returns their materials.
pub fn convert(context: &Context, input: &Path, name: &str) -> Result<UsedMaterials, ExportError> {
    let mut input = EntityFile::open(input)?;
    let mut w = context.create(&context.chunks_folder.join(name))?;
    context.write_header(&mut w, "entities");
    let mut geometry = GeometryWriter { context, material_prefix: "/entities/materials.", used: UsedMaterials::new() };
    let mut result = Ok(());
    w.prim("def Xform", "entities", |w| w.metadata("kind", "group"), |w| {
        result = write_entities(&mut input, w, &mut geometry);
    });
    w.finish()?;
    result.map(|()| geometry.used)
}

fn write_entities(input: &mut EntityFile, w: &mut UsdWriter, geometry: &mut GeometryWriter) -> Result<(), ExportError> {
    let mut result = Ok(());
    w.plain_prim("def Scope", "entityPrototypes", |w| result = write_prototypes(input, w, geometry));
    result?;
    write_material_slots(w, &geometry.used);
    let context = geometry.context;
    for _ in 0..input.count()? {
        let instances = input.instances()?;
        if instances.count == 0 {
            continue;
        }
        let name = make_safe_name(&instances.prototype);
        let mut result = Ok(());
        w.prim("def Xform", &name, |w| w.metadata("kind", "component"), |w| {
            result = (0..instances.count).try_for_each(|i| {
                context.check_cancelled()?;
                write_instance(input, w, &name, i, context.session.config.animation_frame_rate)
            });
        });
        result?;
    }
    Ok(())
}

fn write_prototypes(
    input: &mut EntityFile,
    w: &mut UsdWriter,
    geometry: &mut GeometryWriter,
) -> Result<(), ExportError> {
    for _ in 0..input.count()? {
        geometry.context.check_cancelled()?;
        let (name, nodes) = input.prototype()?;
        let name = format!("_class_{}", make_safe_name(&name));
        w.prim("class Xform", &name, |w| w.metadata("kind", "component"), |w| {
            nodes.into_iter().for_each(|node| geometry.write_node(node, w, None));
        });
    }
    Ok(())
}

fn write_instance(
    input: &mut EntityFile,
    w: &mut UsdWriter,
    name: &str,
    index: usize,
    frame_rate: f32,
) -> Result<(), ExportError> {
    let instance = input.instance()?;
    let metadata = |w: &mut UsdWriter| {
        w.metadata("inherits", Target(&format!("/entities/entityPrototypes/_class_{name}")));
        if instance.bones.is_empty() {
            w.metadata("instanceable", true);
        }
    };
    w.prim("def Xform", &format!("{name}_{index}"), metadata, |w| {
        write_transform(w, &instance.transform, [[1.0; 3], [-1.0, -1.0, 1.0], [1.0; 3]], frame_rate);
        instance.bones.iter().for_each(|b| write_bone(w, b, frame_rate));
    });
    Ok(())
}

fn write_bone(w: &mut UsdWriter, bone: &Bone, frame_rate: f32) {
    w.plain_prim("over", &make_safe_name(&bone.name), |w| {
        if let Some(transform) = &bone.transform {
            write_transform(w, transform, [[1.0, 1.0, -1.0], [1.0, -1.0, -1.0], [1.0; 3]], frame_rate);
        }
        if !bone.visible {
            w.attribute("token", "visibility", "invisible");
        }
        bone.children.iter().for_each(|b| write_bone(w, b, frame_rate));
    });
}

/// Writes a transformation whose components have to be multiplied by `signs`.
fn write_transform(w: &mut UsdWriter, transform: &Transform, signs: [[f32; 3]; 3], frame_rate: f32) {
    let mut order = Vec::new();
    for ((channel, signs), operation) in transform.iter().zip(signs).zip(OPERATIONS) {
        let value = |value: [f32; 3]| std::array::from_fn::<f32, 3, _>(|i| value[i] * signs[i]);
        write_channel(w, operation, channel, value, frame_rate);
        if !channel.is_empty() {
            order.push(operation);
        }
    }
    w.attribute("uniform token[]", "xformOpOrder", List(&order));
}

fn write_channel(
    w: &mut UsdWriter,
    name: &str,
    channel: &Channel,
    convert: impl Fn([f32; 3]) -> [f32; 3],
    frame_rate: f32,
) {
    match channel.as_slice() {
        [] => {}
        [(_, value)] => w.attribute("double3", name, convert(*value)),
        keyframes => {
            w.time_samples("double3", name, keyframes.iter().map(|(t, v)| (t * frame_rate, convert(*v))));
        }
    }
}
