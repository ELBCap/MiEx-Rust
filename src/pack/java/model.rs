use super::loaders;
use crate::color::Color;
use crate::math::{Matrix, Vec3};
use crate::model::baked::AnimationFrame;
use crate::model::{builtins, Direction, FaceData, Model, ModelFace, ModelSource, ShadingMode, TexId};
use crate::pack::ModelHandler;
use crate::session::Session;
use crate::util::json::{self, JsonExt, ObjectExt, Value};
use crate::util::log;

/// A file in `models`.
pub struct JavaModelHandler {
    data: Value,
}

fn hashed(name: &str) -> String {
    if name.starts_with('#') { name.to_owned() } else { format!("#{name}") }
}

fn vec3(value: &Value, key: &str) -> Option<Vec3> {
    let values = value.get_array(key)?;
    Some(Vec3::new(values.first()?.f32()?, values.get(1)?.f32()?, values.get(2)?.f32()?))
}

/// How faces with these settings are lit, if they glow. Loaders store the settings in an object.
pub fn emission(value: &Value) -> Option<ShadingMode> {
    let extra = ["neoforge_data", "forge_data"].iter().find_map(|key| value.field(key));
    let levels = [value.get_i32("light_emission"), value.get_i32("block_light"), extra.and_then(|e| e.get_i32("block_light"))];
    levels.iter().flatten().any(|level| *level > 7).then_some(ShadingMode::Fullbright)
}

/// The colour that loaders multiply with the texture.
fn extra_color(value: &Value) -> Option<Color> {
    let color = ["neoforge_data", "forge_data"].iter().find_map(|key| value.field(key)?.field("color"))?;
    let argb = match color.as_str() {
        Some(text) => u32::from_str_radix(text.trim_start_matches("0x").trim_start_matches('#'), 16).ok()? as i32,
        None => color.i64()? as i32,
    };
    (argb & 0xFFFFFF != 0xFFFFFF).then(|| Color::from_rgb(argb & 0xFFFFFF))
}

/// The UVs of a face that does not mention any: the texture is as large as the block.
fn default_uv(direction: Direction, [x0, y0, z0, x1, y1, z1]: [f32; 6]) -> [f32; 4] {
    match direction {
        Direction::Down => [x0, 16.0 - z1, x1, 16.0 - z0],
        Direction::Up => [x0, z0, x1, z1],
        Direction::North => [16.0 - x1, 16.0 - y1, 16.0 - x0, 16.0 - y0],
        Direction::South => [x0, 16.0 - y1, x1, 16.0 - y0],
        Direction::West => [z0, 16.0 - y1, z1, 16.0 - y0],
        Direction::East => [16.0 - z1, 16.0 - y1, 16.0 - z0, 16.0 - y0],
    }
}

impl JavaModelHandler {
    pub fn new(data: Value) -> Self {
        Self { data }
    }

    fn read_textures(&self, session: &Session, model: &mut Model) {
        for (name, value) in self.data.get_object("textures").into_iter().flatten() {
            let texture = value.get_text("sprite").or_else(|| value.text()).unwrap_or_default();
            let texture = if texture.starts_with('#') {
                texture
            } else if texture.contains(':') {
                loaders::existing_name(&model.name, texture, |t| session.texture(t).is_some())
            } else {
                format!("minecraft:{texture}")
            };
            model.add_texture(&hashed(name), &texture);
        }
    }

    fn inherit(&self, session: &Session, model: &mut Model, parent: &str) {
        let parent = session.models.get(session, parent, model.double_sided);
        for (key, value) in &parent.textures {
            if !model.textures.iter().any(|(k, _)| k == key) {
                model.textures.push((*key, *value));
            }
        }
        model.deferred_parent = parent.deferred_parent.clone();
        if let Some(builtin) = &parent.deferred_parent {
            builtins::finish_model(session, builtin, model);
        }
        model.display_transforms = parent.display_transforms.clone();
        model.extra_data = parent.extra_data.clone();
        if model.faces.is_empty() && parent.deferred_parent.is_none() {
            model.faces = parent.faces.clone();
            model.custom = parent.custom.clone();
        }
    }

    fn read_display(&self, model: &mut Model) {
        for (context, value) in self.data.get_object("display").into_iter().flatten() {
            let mut matrix = Matrix::translate(Vec3::new(-8.0, -8.0, -8.0));
            if let Some(scale) = vec3(value, "scale") {
                matrix = Matrix::scale(scale) * matrix;
            }
            if let Some(rotation) = vec3(value, "rotation") {
                matrix = Matrix::rotate(rotation) * matrix;
            }
            if let Some(t) = vec3(value, "translation") {
                matrix = Matrix::translate(Vec3::new(-t.x, t.y, -t.z)) * matrix;
            }
            model.set_display_transform(context, Matrix::translate(Vec3::new(8.0, 8.0, 8.0)) * matrix);
        }
    }

    fn read_element(min_size: f32, model: &mut Model, element: &Value) -> Option<()> {
        let (from, mut to) = (vec3(element, "from")?, vec3(element, "to")?);
        if min_size > 0.0 {
            for (from, to) in [(from.x, &mut to.x), (from.y, &mut to.y), (from.z, &mut to.z)] {
                let size = *to - from;
                if size != 0.0 && size.abs() < min_size {
                    *to = from + min_size * size.signum();
                }
            }
        }
        let faces = element.get_object("faces");
        let has = |dir: Direction| faces.is_none_or(|f| f.contains_key(dir.name()));
        let double_sided = model.double_sided;
        let first_texture = model.textures.first().map(|(name, _)| *name);
        let from_axis = [from.x, from.y, from.z];
        let flat = [to.x - from.x, to.y - from.y, to.z - from.z].map(|size| size < 0.01);
        if double_sided && flat.iter().filter(|f| **f).count() > 1 {
            return None;
        }
        // One side of a flat, double-sided element is enough: keep the one that faces the
        // outside of the block.
        let is_duplicate = |dir: Direction| {
            let axis = match dir {
                Direction::West | Direction::East => 0,
                Direction::Down | Direction::Up => 1,
                Direction::North | Direction::South => 2,
            };
            let positive = matches!(dir, Direction::East | Direction::Up | Direction::South);
            double_sided && flat[axis] && has(dir.opposite()) && has(dir) && positive != (from_axis[axis] > 8.0)
        };

        let shading = |value: &Value| {
            let mode = value.get_text("shadingMode").map(|s| ShadingMode::from_name(&s.to_lowercase()));
            mode.or_else(|| emission(value))
        };
        let color = extra_color(element);
        let is_vanilla = model.name.starts_with("minecraft:");
        let element_shading = shading(element).unwrap_or_default();
        let bounds = [from.x, from.y, from.z, to.x, to.y, to.z];
        let extra_rotation = element.get_f32("extra_rotation").filter(|angle| *angle != 0.0);
        let rotation = extra_rotation.and_then(|extra| {
            let mut rotation = element.field("rotation")?.clone();
            rotation["angle"] = json::number(rotation.get_f32("angle").unwrap_or(0.0) - extra);
            Some(rotation)
        });
        let rotation = rotation.as_ref().or_else(|| element.field("rotation"));
        let mut add = |dir: Direction, mut data: FaceData, shading, color: Option<Color>| {
            if is_duplicate(dir) {
                return;
            }
            if data.uv.is_none() {
                data.uv = Some(default_uv(dir, bounds));
            }
            let mut face = ModelFace::from_box(bounds, dir, &data, double_sided, shading);
            if !face.is_valid() {
                return;
            }
            if let Some(rotation) = rotation {
                face.rotate_json(rotation);
            }
            if let Some(color) = color {
                face.set_color(color);
            }
            // The game draws coinciding faces in order, which is used for overlays. Renderers
            // cannot do that, so move later ones out a little.
            for other in &model.faces {
                if face.is_on_top(other) {
                    face.translate(face.normal() * 0.005);
                }
            }
            model.faces.push(face);
        };
        match faces {
            None => {
                let data = FaceData { texture: first_texture, ..Default::default() };
                Direction::ALL.into_iter().for_each(|dir| add(dir, data.clone(), element_shading, color));
            }
            Some(faces) => {
                for (name, value) in faces {
                    let Some(dir) = Direction::from_name(name) else { continue };
                    let mut data = FaceData::from_json(value);
                    let texture = value.get_text("texture").map(|t| hashed(&t));
                    // This is what editors write for faces that the author left out.
                    if !is_vanilla && texture.as_deref() == Some("#missing") {
                        continue;
                    }
                    data.texture = texture.map(|t| TexId::new(&t));
                    add(dir, data, shading(value).unwrap_or(element_shading), extra_color(value).or(color));
                }
            }
        }
        Some(())
    }
}

impl ModelHandler for JavaModelHandler {
    fn geometry(&self, session: &Session, model: &mut Model, _animation: Option<AnimationFrame>) {
        model.source = ModelSource::JavaModel;
        self.read_textures(session, model);
        if let Some(parent) = self.data.get_text("parent") {
            self.inherit(session, model, &parent);
        }
        self.read_display(model);
        if let Some(elements) = self.data.get_array("elements") {
            model.faces.clear();
            model.custom = None;
            for element in elements {
                if element.field("from").is_none() || element.field("to").is_none() {
                    log::warn_once(format_args!("The model {} has an element without a size", model.name));
                    continue;
                }
                Self::read_element(session.config.min_cube_size, model, element);
            }
        }
        if let Some(loader) = loaders::loader(&self.data) {
            loaders::apply(session, &loader, &self.data, model);
        }
        if let Some(matrix) = self.data.field("transform").and_then(loaders::root_transform) {
            model.transform(&matrix);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    fn read(double_sided: bool, element: &Value) -> Vec<Direction> {
        let mut model = Model::new("test", double_sided);
        JavaModelHandler::read_element(0.0, &mut model, element);
        model.faces.iter().map(|f| f.direction).collect()
    }

    #[test]
    fn keeps_the_order_of_faces() {
        let faces = json!({"up": {"texture": "#a"}, "north": {"texture": "#a"}, "west": {"texture": "#a"}, "sideways": {}});
        let element = json!({"from": [0, 0, 0], "to": [16, 16, 16], "faces": faces});
        assert_eq!(read(false, &element), [Direction::Up, Direction::North, Direction::West]);
    }

    #[test]
    fn settings_of_loaders() {
        let element = json!({
            "from": [0, 0, 0], "to": [4, 8, 16], "light_emission": 15,
            "faces": {"north": {}, "up": {"neoforge_data": {"color": "0xFF00FF00"}}, "east": {"light_emission": 1}},
        });
        let mut model = Model::new("mod:test", false);
        model.add_texture("#a", "mod:a");
        let faces = json!({"north": {"texture": "#a"}, "up": element["faces"]["up"]});
        assert!(emission(&element).is_some() && emission(&element["faces"]["east"]).is_none());
        let mut element = element.clone();
        element["faces"] = faces;
        element["faces"]["up"]["texture"] = json!("#a");
        JavaModelHandler::read_element(0.0, &mut model, &element);
        assert_eq!(model.faces[0].shading, ShadingMode::Fullbright);
        // North is seen from behind, so its texture starts at the opposite corner.
        assert_eq!(model.faces[0].uvs[0], [12.0, 0.0]);
        let green = Color::from_rgb(0x00FF00);
        assert_eq!((model.faces[0].color, model.faces[1].color), (None, Some([green.r, green.g, green.b])));
    }

    #[test]
    fn extra_rotation_is_subtracted() {
        let element = |angle: f32, extra: f32| {
            json!({
                "from": [0, 8, 0], "to": [16, 8, 16], "extra_rotation": extra,
                "rotation": {"angle": angle, "axis": "x", "origin": [0, 8, 16]},
            })
        };
        let points = |element: &Value| {
            let mut model = Model::new("mod:test", false);
            model.add_texture("#a", "mod:a");
            JavaModelHandler::read_element(0.0, &mut model, element);
            model.faces.iter().map(|f| f.points).collect::<Vec<_>>()
        };
        assert_eq!(points(&element(22.5, 32.5)), points(&element(-10.0, 0.0)));
    }

    #[test]
    fn flat_double_sided_elements_have_one_face() {
        let faces = json!({"north": {"texture": "#a"}, "south": {"texture": "#a"}});
        let element = json!({"from": [0, 0, 1], "to": [16, 16, 1], "faces": faces});
        assert_eq!(read(true, &element), [Direction::North]);
        assert_eq!(read(false, &element).len(), 2);
        let double = json!({"from": [0, 0, 0], "to": [0, 9, 0], "faces": faces});
        let mut model = Model::new("test", false);
        JavaModelHandler::read_element(0.0, &mut model, &double);
        JavaModelHandler::read_element(0.0, &mut model, &double);
        assert_eq!(model.faces.len(), 4);
        assert!(model.faces.iter().flat_map(|f| f.points.iter().flatten()).all(|v| v.is_finite()));
        let line = json!({"from": [0, 1, 1], "to": [16, 1, 1]});
        assert!(read(true, &line).is_empty());
    }
}
