//! Paintings of any size.

use crate::expression::Error;
use crate::model::{Direction, FaceOptions, Model};
use crate::nbt::{Compound, Tag};
use crate::pack::PaintingVariant;
use crate::session::Session;
use crate::util::with_namespace;

/// The size in blocks of the paintings that exist without a definition in a data pack.
fn default_size(id: &str) -> Option<(i32, i32)> {
    Some(match id.strip_prefix("minecraft:")? {
        "alban" | "aztec" | "aztec2" | "bomb" | "kebab" | "plant" | "wasteland" => (1, 1),
        "courbet" | "pool" | "sea" | "creebet" | "sunset" => (2, 1),
        "graham" | "wanderer" => (1, 2),
        "bust" | "match" | "skull_and_roses" | "stage" | "void" | "wither" => (2, 2),
        "fighters" => (4, 2),
        "donkey_kong" | "skeleton" => (4, 3),
        "burning_skull" | "pigscene" | "pointer" => (4, 4),
        _ => return None,
    })
}

fn variant(session: &Session, properties: &Compound) -> Result<PaintingVariant, Error> {
    let id = match properties.get("Motive").or_else(|| properties.get("variant")) {
        Some(Tag::Compound(data)) => {
            let id = data.text("asset_id").ok_or("the painting has no asset_id")?;
            let size = |name| data.i32(name).unwrap_or(1);
            return Ok(PaintingVariant { id: id.clone(), asset_id: id, width: size("width"), height: size("height") });
        }
        Some(tag) => with_namespace(&tag.as_string()),
        None => return Err("the painting does not say what it shows".into()),
    };
    if let Some(variant) = session.painting_variant(&id) {
        return Ok(variant.clone());
    }
    let (width, height) = default_size(&id).ok_or_else(|| format!("there is no painting {id}"))?;
    Ok(PaintingVariant { asset_id: id.clone(), id, width, height })
}

/// The painting in the first pixel of a block, with its front to the south.
pub(super) fn model(session: &Session, properties: &Compound) -> Result<Model, Error> {
    const FULL: [f32; 4] = [0.0, 0.0, 16.0, 16.0];
    const HORIZONTAL: [f32; 4] = [0.0, 0.0, 16.0, 1.0];
    const VERTICAL: [f32; 4] = [0.0, 0.0, 1.0, 16.0];
    let variant = variant(session, properties)?;
    let mut model = Model::new("painting", false);
    model.add_texture("#back", "minecraft:painting/back");
    model.add_texture("#front", &variant.texture());
    let start = |size: i32| -((size - 1) / 2).max(0) as f32 * 16.0;
    let (x, y) = (start(variant.width), start(variant.height));
    let bounds = [x, y, 0.0, x + variant.width as f32 * 16.0, y + variant.height as f32 * 16.0, 1.0];
    for (direction, texture, uv) in [
        (Direction::South, "#front", FULL),
        (Direction::North, "#back", FULL),
        (Direction::Up, "#back", HORIZONTAL),
        (Direction::Down, "#back", HORIZONTAL),
        (Direction::East, "#back", VERTICAL),
        (Direction::West, "#back", VERTICAL),
    ] {
        model.add_box_face(bounds, direction, texture, FaceOptions { uv: Some(uv), ..Default::default() });
    }
    Ok(model)
}
