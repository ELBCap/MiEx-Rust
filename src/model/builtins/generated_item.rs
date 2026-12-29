//! `builtin/generated`: items whose shape comes from the pixels of their textures.

use crate::image::Image;
use crate::model::{Direction, FaceData, Model, ModelFace, ShadingMode, TexId};
use crate::session::Session;
use crate::util::log;

pub(super) const NAME: &str = "minecraft:builtin/generated";

struct Layer {
    index: i32,
    texture: TexId,
    image: Image,
}

impl Layer {
    /// `x` and `y` are pixels of an image with the given size.
    fn is_visible(&self, x: u32, y: u32, width: u32, height: u32) -> bool {
        let resample = |v: u32, from: u32, to: u32| (v as f32 / from as f32 * to as f32) as u32;
        let (x, y) = if (width, height) == (self.image.width, self.image.height) {
            (x, y)
        } else {
            (resample(x, width, self.image.width), resample(y, height, self.image.height))
        };
        self.image.get(x, y)[3] != 0
    }
}

/// An empty model that others inherit from.
pub(super) fn model() -> Model {
    let mut model = Model::new(NAME, false);
    model.deferred_parent = Some(NAME.into());
    model.extra_data = r#"{"item":"true"}"#.to_owned();
    model
}

/// The layers of the item, the uppermost one first.
fn load_layers(session: &Session, model: &Model) -> Vec<Layer> {
    let load = |key: TexId| {
        let index = key.name().strip_prefix("#layer")?.parse::<u16>().ok()?;
        let path = session.texture(model.texture(key))?;
        match Image::read(&path) {
            Ok(image) => Some(Layer { index: index.into(), texture: key, image }),
            Err(e) => {
                log::warn_once(format_args!("Could not read {}: {e}", path.display()));
                None
            }
        }
    };
    let mut layers: Vec<_> = model.textures.iter().filter_map(|(key, _)| load(*key)).collect();
    layers.sort_by_key(|layer| -layer.index);
    layers
}

/// Turns each visible pixel into a small box, without the sides between them.
pub(super) fn add_faces(session: &Session, model: &mut Model) {
    let layers = load_layers(session, model);
    let width = layers.iter().map(|l| l.image.width).max().unwrap_or(0);
    let height = layers.iter().map(|l| l.image.height).max().unwrap_or(0);
    let visible_layer = |x: u32, y: u32| layers.iter().find(|layer| layer.is_visible(x, y, width, height));
    let mask: Vec<bool> =
        (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).map(|(x, y)| visible_layer(x, y).is_some()).collect();
    let is_visible = |x: i64, y: i64| {
        (0..i64::from(width)).contains(&x)
            && (0..i64::from(height)).contains(&y)
            && mask[y as usize * width as usize + x as usize]
    };
    let (pixel_width, pixel_height) = (16.0 / width as f32, 16.0 / height as f32);
    for y in 0..height {
        for x in 0..width {
            let Some(layer) = visible_layer(x, y) else { continue };
            let (left, top) = (x as f32 * pixel_width, y as f32 * pixel_height);
            let bottom = (height - y - 1) as f32 * pixel_height;
            let bounds = [left, bottom, 7.5, left + pixel_width, bottom + pixel_height, 8.5];
            let data = FaceData {
                texture: Some(layer.texture),
                tint_index: layer.index,
                uv: Some([left, top, left + pixel_width, top + pixel_height]),
                ..FaceData::default()
            };
            let (x, y) = (i64::from(x), i64::from(y));
            for (direction, is_hidden) in [
                (Direction::South, false),
                (Direction::North, false),
                (Direction::East, is_visible(x + 1, y)),
                (Direction::West, is_visible(x - 1, y)),
                (Direction::Up, is_visible(x, y - 1)),
                (Direction::Down, is_visible(x, y + 1)),
            ] {
                if !is_hidden {
                    model.push_face(ModelFace::from_box(bounds, direction, &data, false, ShadingMode::Standard));
                }
            }
        }
    }
}
