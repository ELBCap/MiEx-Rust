//! How entity materials combine several textures into one.

use super::super::PackData;
use crate::color::Color;
use crate::image::Image;
use crate::session::Session;
use crate::util::json::{self, ObjectExt, Value};
use crate::util::log;
use rustc_hash::{FxHashMap, FxHasher};
use std::hash::{Hash, Hasher};

/// How many materials can inherit from each other.
const MAX_PARENTS: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum BlendMode {
    #[default]
    Overlay,
    OverlayTint,
    Additive,
    AdditiveTint,
}

impl BlendMode {
    fn is_tinted(self) -> bool {
        matches!(self, Self::OverlayTint | Self::AdditiveTint)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct Layer {
    blend_mode: BlendMode,
    /// `None` for the tint with the same index as the texture.
    tint: Option<usize>,
}

impl Layer {
    fn parse(value: &Value) -> Self {
        let blend_mode = value.get_text("blendMode").unwrap_or_default().to_ascii_uppercase();
        let blend_mode = match blend_mode.as_str() {
            "" | "OVERLAY" => BlendMode::Overlay,
            "OVERLAY_TINT" => BlendMode::OverlayTint,
            "ADDITIVE" => BlendMode::Additive,
            "ADDITIVE_TINT" => BlendMode::AdditiveTint,
            other => {
                log::warn_once(format_args!("Unknown blend mode {other} in bedrock_materials.json"));
                BlendMode::Overlay
            }
        };
        Self { blend_mode, tint: value.get_i32("tintIndex").and_then(|i| usize::try_from(i).ok()) }
    }

    /// The colour for the texture with the given index.
    fn color(&self, index: usize, tints: &[Color]) -> Color {
        let tint = tints.get(self.tint.unwrap_or(index)).or(tints.last()).filter(|_| self.blend_mode.is_tinted());
        tint.copied().unwrap_or(Color::WHITE)
    }
}

/// `bedrock_materials.json`: the layers of each material.
#[derive(Default)]
pub struct Materials(FxHashMap<String, Vec<Layer>>);

impl Materials {
    pub fn load(data: &PackData) -> Self {
        const FILE: &str = "translation/minecraft/bedrock/bedrock_materials.json";
        let files = data.packs_bottom_up().map(|p| p.info().folder.join(FILE));
        Self::read(files.filter_map(|f| json::read_optional(&f)))
    }

    /// Reads files that go from low to high priority.
    fn read(files: impl Iterator<Item = Value>) -> Self {
        let mut raw: FxHashMap<String, (Option<String>, Vec<Layer>)> = FxHashMap::default();
        for file in files {
            for (key, value) in file.as_object().into_iter().flatten() {
                let (name, parent) = key.split_once(':').map_or((key.as_str(), None), |(n, p)| (n, Some(p)));
                let layers = value.get_array("layers").into_iter().flatten().map(Layer::parse).collect();
                raw.insert(name.to_owned(), (parent.map(str::to_owned), layers));
            }
        }
        let resolve = |name: &String| {
            let mut chain = Vec::new();
            let mut current = raw.get(name);
            while let Some((parent, layers)) = current.filter(|_| chain.len() < MAX_PARENTS) {
                chain.push(layers);
                current = parent.as_ref().and_then(|p| raw.get(p));
            }
            (name.clone(), chain.into_iter().rev().flatten().copied().collect())
        };
        Self(raw.keys().map(resolve).collect())
    }

    /// The texture that results from drawing all textures on top of each other.
    pub fn texture(&self, session: &Session, material: &str, textures: &[String], tints: &[Color]) -> String {
        let Some(first) = textures.first() else { return String::new() };
        const DEFAULT: &[Layer] = &[Layer { blend_mode: BlendMode::Overlay, tint: None }];
        let layers = self.0.get(material).filter(|l| !l.is_empty()).map_or(DEFAULT, |l| l);
        if let [layer] = layers {
            if layer.color(0, tints) == Color::WHITE {
                return first.clone();
            }
        }
        let files: Vec<_> = textures.iter().map(|t| session.texture(t)).collect();
        let name = {
            let mut hasher = FxHasher::default();
            (textures, &files, layers).hash(&mut hasher);
            for Color { r, g, b, a } in tints {
                [r, g, b, a].map(|v| v.to_bits()).hash(&mut hasher);
            }
            format!("entity/img_{:016x}", hasher.finish())
        };
        if session.generated.exists(&session.options, &name) {
            return session.generated.id(&name);
        }
        let mut result: Option<Image> = None;
        for (i, file) in files.iter().enumerate() {
            let Some(file) = file else { continue };
            let image = match Image::read(file) {
                Ok(image) => image,
                Err(e) => {
                    log::warn_once(format_args!("Could not read {}: {e}", file.display()));
                    continue;
                }
            };
            let layer = layers[i.min(layers.len() - 1)];
            let is_first = result.is_none();
            let target = result.get_or_insert_with(|| Image::new(image.width, image.height));
            blend(target, &image, layer.blend_mode, layer.color(i, tints), is_first);
        }
        let image = result.unwrap_or_else(|| {
            log::warn_once(format_args!("No textures for the material {material}: {}", textures.join(", ")));
            Image::new(64, 64)
        });
        session.write_texture(&name, &image)
    }
}

fn blend(target: &mut Image, image: &Image, mode: BlendMode, tint: Color, is_first: bool) {
    for y in 0..target.height.min(image.height) {
        for x in 0..target.width.min(image.width) {
            let mut color = Color::decode(target.argb(x, y), true, false);
            let mut added = Color::decode(image.argb(x, y), true, false);
            added.mult(tint);
            match mode {
                BlendMode::Overlay | BlendMode::OverlayTint => color.composite(added),
                BlendMode::Additive | BlendMode::AdditiveTint => {
                    let alpha = if is_first { 1.0 } else { color.a };
                    color.add_weighted(added, added.a);
                    color.a = alpha;
                }
            }
            let [a, r, g, b] = Color {
                r: color.r.min(1.0),
                g: color.g.min(1.0),
                b: color.b.min(1.0),
                a: color.a.clamp(0.0, 1.0),
            }
            .to_argb()
            .to_be_bytes();
            target.set(x, y, [r, g, b, a]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    #[test]
    fn materials_inherit_layers() {
        let base = json!({
            "base": {"layers": [{"blendMode": "OVERLAY"}]},
            "glint:base": {"layers": [{"blendMode": "ADDITIVE_TINT", "tintIndex": 1}]},
            "loop:loop": {"layers": []}
        });
        let materials = Materials::read(std::iter::once(base));
        let glint = [
            Layer::default(),
            Layer { blend_mode: BlendMode::AdditiveTint, tint: Some(1) },
        ];
        assert_eq!(materials.0["glint"], glint);
        assert!(materials.0["loop"].is_empty());
    }

    #[test]
    fn blends() {
        let pixel = |p: [u8; 4]| Image { width: 1, height: 1, pixels: vec![p] };
        let mut target = pixel([0; 4]);
        blend(&mut target, &pixel([200, 100, 50, 255]), BlendMode::Overlay, Color::WHITE, true);
        assert_eq!(target.get(0, 0)[3], 255);
        assert!(target.get(0, 0)[0].abs_diff(200) <= 1);
        blend(&mut target, &pixel([255, 0, 0, 0]), BlendMode::Overlay, Color::WHITE, false);
        assert!(target.get(0, 0)[0].abs_diff(200) <= 2);
        blend(&mut target, &pixel([255, 255, 255, 255]), BlendMode::Additive, Color::WHITE, false);
        assert_eq!(target.get(0, 0), [255; 4]);
        let green = Color::rgb(0.0, 1.0, 0.0);
        blend(&mut target, &pixel([255, 255, 255, 255]), BlendMode::OverlayTint, green, false);
        assert_eq!(target.get(0, 0), [0, 255, 0, 255]);
    }
}
