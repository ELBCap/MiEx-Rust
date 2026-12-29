//! Combines the patterns of a banner into one texture.

use super::banner::COLORS;
use crate::color::Color;
use crate::image::Image;
use crate::pack::PackData;
use crate::session::Session;
use crate::util::json::{self, JsonExt, ObjectExt, Value};
use crate::util::log;
use rustc_hash::FxHashMap;

/// The textures of banner patterns by their id.
#[derive(Default)]
pub(super) struct BannerPatterns(FxHashMap<String, String>);

const BASE: &str = "minecraft:entity/banner/base";

/// The colour of each dye, in the order of [`COLORS`].
const DYES: [i32; 16] = [
    0xFFFFFF, 0xD87F33, 0xB24CD8, 0x6699D8, 0xE5E533, 0x7FCC19, 0xF27FA5, 0x4C4C4C, 0x999999, 0x4C7F99, 0x7F3FB2,
    0x334CB2, 0x664C33, 0x667F33, 0x993333, 0x191919,
];

/// The names of the textures that the codes from before 1.20.5 stand for.
const CODES: [(&str, &str); 41] = [
    ("b", "base"),
    ("bs", "stripe_bottom"),
    ("ts", "stripe_top"),
    ("ls", "stripe_left"),
    ("rs", "stripe_right"),
    ("cs", "stripe_center"),
    ("ms", "stripe_middle"),
    ("drs", "stripe_downright"),
    ("dls", "stripe_downleft"),
    ("ss", "small_stripes"),
    ("cr", "cross"),
    ("sc", "straight_cross"),
    ("ld", "diagonal_left"),
    ("rud", "diagonal_right"),
    ("lud", "diagonal_up_left"),
    ("rd", "diagonal_up_right"),
    ("vh", "half_vertical"),
    ("vhr", "half_vertical_right"),
    ("hh", "half_horizontal"),
    ("hhb", "half_horizontal_bottom"),
    ("bl", "square_bottom_left"),
    ("br", "square_bottom_right"),
    ("tl", "square_top_left"),
    ("tr", "square_top_right"),
    ("bt", "triangle_bottom"),
    ("tt", "triangle_top"),
    ("bts", "triangles_bottom"),
    ("tts", "triangles_top"),
    ("mc", "circle"),
    ("mr", "rhombus"),
    ("bo", "border"),
    ("cbo", "curly_border"),
    ("bri", "bricks"),
    ("gra", "gradient"),
    ("gru", "gradient_up"),
    ("cre", "creeper"),
    ("sku", "skull"),
    ("flo", "flower"),
    ("moj", "mojang"),
    ("glb", "globe"),
    ("pig", "piglin"),
];

impl BannerPatterns {
    pub fn load(data: &PackData) -> Self {
        let mut res = FxHashMap::default();
        for pack in data.packs_bottom_up() {
            pack.banner_patterns(&mut res);
        }
        Self(res)
    }

    fn texture(&self, name: &str) -> Option<String> {
        if let Some(texture) = self.0.get(name) {
            return Some(texture.clone());
        }
        if let Some((_, texture)) = CODES.iter().find(|(code, _)| *code == name) {
            return Some(format!("minecraft:entity/banner/{texture}"));
        }
        let (namespace, path) = name.split_once(':')?;
        Some(format!("{namespace}:entity/banner/{path}"))
    }
}

/// Reads the number or the name of a colour. Unknown ones are white.
fn dye(value: &Value) -> Color {
    let name = value.text().unwrap_or_default();
    let index = name.parse().ok().or_else(|| COLORS.iter().position(|c| *c == name));
    index.and_then(|i: usize| DYES.get(i)).map_or(Color::WHITE, |rgb| Color::decode(*rgb, false, false))
}

fn read_texture(session: &Session, texture: &str) -> Option<Image> {
    let path = session.texture(texture)?;
    Image::read(&path).map_err(|e| log::warn_once(format_args!("Could not read {}: {e}", path.display()))).ok()
}

/// Creates the texture that the extra data of a banner's model describes, unless it exists
/// already, and returns its resource name. `name` should contain a hash of the description.
pub fn create(session: &Session, description: &str, name: &str) -> String {
    let id = session.generated.id(name);
    if session.generated.exists(&session.options, name) {
        return id;
    }
    let data = match json::parse(description) {
        Ok(data) => data,
        Err(e) => {
            log::warn(format_args!("Could not read the description of the banner {name}: {e}"));
            return id;
        }
    };
    let Some(mut image) = read_texture(session, BASE) else { return id };
    if let Some(color) = data.field("color") {
        let color = dye(color);
        for pixel in &mut image.pixels {
            let mut tinted = decode(*pixel);
            tinted.mult(color);
            *pixel = encode(tinted);
        }
    }
    for pattern in data.get_array("patterns").into_iter().flatten() {
        let texture = pattern.get_text("name").and_then(|n| session.builtins.patterns.texture(&n));
        let Some(overlay) = texture.and_then(|t| read_texture(session, &t)) else { continue };
        composite(&mut image, &overlay, pattern.field("color").map_or(Color::WHITE, dye));
    }
    session.write_texture(name, &image)
}

fn decode([r, g, b, a]: [u8; 4]) -> Color {
    Color::decode(i32::from_be_bytes([a, r, g, b]), true, false)
}

fn encode(color: Color) -> [u8; 4] {
    let [a, r, g, b] = color.to_argb().to_be_bytes();
    [r, g, b, a]
}

fn composite(image: &mut Image, overlay: &Image, tint: Color) {
    for y in 0..image.height.min(overlay.height) {
        for x in 0..image.width.min(overlay.width) {
            let mut color = decode(overlay.get(x, y));
            color.mult(tint);
            let mut result = decode(image.get(x, y));
            result.composite(color);
            image.set(x, y, encode(result));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_textures_of_old_and_new_patterns() {
        let mut patterns = BannerPatterns::default();
        patterns.0.insert("mod:star".to_owned(), "mod:entity/banner/big_star".to_owned());
        assert_eq!(patterns.texture("bs").unwrap(), "minecraft:entity/banner/stripe_bottom");
        assert_eq!(patterns.texture("mod:star").unwrap(), "mod:entity/banner/big_star");
        assert_eq!(patterns.texture("mod:sun").unwrap(), "mod:entity/banner/sun");
        assert_eq!(patterns.texture("nothing"), None);
    }

    #[test]
    fn covers_the_whole_image() {
        let mut image = Image { width: 1, height: 2, pixels: vec![[255; 4]; 2] };
        let overlay = Image { width: 1, height: 2, pixels: vec![[0, 0, 0, 0], [255; 4]] };
        composite(&mut image, &overlay, dye(&Value::from("red")));
        assert_eq!(image.pixels[0], [255; 4]);
        let [r, g, b, a] = image.pixels[1];
        assert!(r.abs_diff(0x99) <= 1 && g.abs_diff(0x33) <= 1 && g == b && a == 255);
        assert_eq!(dye(&Value::from(14)), dye(&Value::from("red")));
    }
}
