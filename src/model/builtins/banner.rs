//! Banners. Their patterns are combined into a texture when the export is written.

use crate::math::{Matrix, Vec3};
use crate::model::baked::{AnimationHandler, BakeContext, BakedBlockState};
use crate::model::{Animates, BlockStateHandler, DefaultTexture, Direction, Model};
use crate::nbt::{Compound, Tag};
use crate::util::java;
use crate::util::json::Value;
use std::sync::{Arc, LazyLock};

/// The colours in the order of their old numbers.
pub(super) const COLORS: [&str; 16] = [
    "white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray", "light_gray", "cyan", "purple",
    "blue", "brown", "green", "red", "black",
];
const SCALE: f32 = 2.0 / 3.0;
const DURATION: f32 = 5.0;
/// Degrees between the middle and the end of the swing.
const SWING: f32 = 3.0;

static ANIMATION: LazyLock<Arc<AnimationHandler>> = LazyLock::new(|| {
    Arc::new(AnimationHandler {
        duration: DURATION,
        animates: Animates { points: true, ..Animates::default() },
        ..AnimationHandler::default()
    })
});

pub(super) struct BannerHandler;

/// The colour of a banner by its name, and whether it hangs on a wall.
fn parse_name(name: &str) -> Option<(usize, bool)> {
    let name = name.strip_prefix("minecraft:")?;
    if name == "banner" {
        return Some((0, false));
    }
    let name = name.strip_suffix("_banner")?;
    let color = name.strip_suffix("_wall");
    Some((COLORS.iter().position(|c| *c == color.unwrap_or(name))?, color.is_some()))
}

pub(super) fn is_banner(name: &str) -> bool {
    parse_name(name).is_some()
}

/// The rotation of something that hangs on a wall.
pub(super) fn facing_angle(properties: &Compound) -> f32 {
    match properties.str("facing") {
        Some("east") => 270.0,
        Some("south") | None => 0.0,
        Some("west") => 90.0,
        Some(_) => 180.0,
    }
}

/// Describes the texture for [`super::banner_texture::create`].
fn describe(color: usize, properties: &Compound) -> String {
    let patterns = properties.get("Patterns").or_else(|| properties.get("patterns")).and_then(Tag::as_list);
    let describe_pattern = |tag: &Tag| {
        let pattern = tag.as_compound()?;
        let name = match pattern.get("Pattern").or_else(|| pattern.get("pattern"))? {
            // A pattern that is not registered but defined in place.
            Tag::Compound(definition) => definition.text("asset_id")?,
            name => name.as_string(),
        };
        let color = match (pattern.get("Color"), pattern.text("color")) {
            (Some(number), _) => number.as_string(),
            (None, Some(name)) => Value::from(name).to_string(),
            (None, None) => "0".to_owned(),
        };
        Some(format!(r#" {{ "name": {}, "color": {color}}}"#, Value::from(name)))
    };
    let patterns: Vec<_> = patterns.into_iter().flatten().filter_map(describe_pattern).collect();
    let end = if patterns.is_empty() { "" } else { " " };
    format!(r#"{{ "color": {color}, "patterns": [{}{end}] }}"#, patterns.join(", "))
}

impl BlockStateHandler for BannerHandler {
    fn bake(&self, ctx: &BakeContext) -> BakedBlockState {
        let (color, is_wall) = parse_name(&ctx.state.name).unwrap_or_default();
        let angle = if is_wall {
            facing_angle(ctx.properties)
        } else {
            ctx.properties.i32("rotation").unwrap_or(0) as f32 / 16.0 * 360.0
        };
        let offset = if is_wall { [8.0, 13.0, 1.0] } else { [8.0, 28.666_666, 8.0] };
        let place = |b: [f32; 6]| -> [f32; 6] { std::array::from_fn(|i| b[i] * SCALE + offset[i % 3]) };
        let add_cube = |model: &mut Model, bounds, uv, texture| {
            model.add_entity_cube(place(bounds), uv, texture, 0.0, 0.0, &Direction::ALL);
        };

        let mut base = Model::new("banner_base", false);
        base.add_texture("#base", "minecraft:entity/banner_base");
        add_cube(&mut base, [-10.0, -1.0, -1.0, 10.0, 1.0, 1.0], [0.0, 10.5, 11.0, 11.5], "#base");
        if !is_wall {
            add_cube(&mut base, [-1.0, -43.0, -1.0, 1.0, -1.0, 1.0], [11.0, 0.0, 13.0, 11.0], "#base");
        }
        base.rotate(0.0, angle, 0.0, false);

        let mut cloth = Model::new("banner", false);
        cloth.extra_data = describe(color, ctx.properties);
        cloth.add_texture("#texture", &format!("banner:banner_{:x}", java::string_hash(&cloth.extra_data)));
        let bounds = [-10.0, -39.0, 1.0, 10.0, 1.0, 2.0];
        add_cube(&mut cloth, bounds, [0.0, 0.0, 10.5, 10.25], "#texture");
        if let Some(frame) = ctx.animation {
            let [_, _, z, _, y, _] = place(bounds);
            let swing = (frame.time * std::f32::consts::TAU / DURATION).cos() * -SWING + SWING;
            cloth.transform(&Matrix::rotate_around(Vec3::new(swing, 0.0, 0.0), Vec3::new(0.0, y, z)));
            cloth.animates.points = true;
        }
        cloth.rotate(0.0, angle, 0.0, false);

        let mut models = vec![vec![Arc::new(base)], vec![Arc::new(cloth)]];
        ctx.apply_extra_animation(&mut models);
        let mut res = BakedBlockState::new(ctx, models, Some(ANIMATION.clone()));
        res.tint = None;
        res
    }

    fn default_texture(&self) -> DefaultTexture {
        DefaultTexture { texture: "minecraft:entity/banner_base", apply_tint: false }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json;

    #[test]
    fn describes_the_patterns() {
        assert_eq!(describe(3, &Compound::new()), r#"{ "color": 3, "patterns": [] }"#);
        let pattern = |entries: &[(&str, &str)]| Tag::Compound(entries.iter().copied().collect());
        let mut old = Compound::from_iter([("Pattern", "bs")]);
        old.insert("Color", Tag::Int(4));
        let new = pattern(&[("pattern", "minecraft:cross"), ("color", "red")]);
        let mut banner = Compound::new();
        banner.insert("Patterns", Tag::List(vec![Tag::Compound(old), new]));
        let description = describe(0, &banner);
        assert_eq!(
            description,
            r#"{ "color": 0, "patterns": [ { "name": "bs", "color": 4}, "#.to_owned()
                + r#" { "name": "minecraft:cross", "color": "red"} ] }"#
        );
        assert!(json::parse(&description).is_ok());
    }

    #[test]
    fn knows_the_names() {
        assert_eq!(parse_name("minecraft:light_gray_wall_banner"), Some((8, true)));
        assert_eq!(parse_name("minecraft:red_banner"), Some((14, false)));
        assert_eq!(parse_name("minecraft:banner"), Some((0, false)));
        assert_eq!(parse_name("minecraft:red_bed"), None);
    }
}
