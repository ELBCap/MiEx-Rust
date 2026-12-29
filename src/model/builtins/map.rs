//! Maps in item frames. Each pixel becomes a face with its own colour.

use crate::color::{gamut, Color};
use crate::model::{Direction, FaceOptions, Model};
use crate::nbt::{Compound, Tag};
use crate::session::Session;

const SIZE: usize = 128;
const PIXEL: f32 = 16.0 / SIZE as f32;

/// The colours that maps of the Java edition refer to. Each has four shades.
const PALETTE: [[u8; 3]; 61] = [
    [127, 178, 56], [247, 233, 163], [199, 199, 199], [255, 0, 0], [160, 160, 255], [167, 167, 167],
    [0, 124, 0], [255, 255, 255], [164, 168, 184], [151, 109, 77], [112, 112, 112], [64, 64, 255],
    [143, 119, 72], [255, 252, 245], [216, 127, 51], [178, 76, 216], [102, 153, 216], [229, 229, 51],
    [127, 204, 25], [242, 127, 165], [76, 76, 76], [153, 153, 153], [76, 127, 153], [127, 63, 178],
    [51, 76, 178], [102, 76, 51], [102, 127, 51], [153, 51, 51], [25, 25, 25], [250, 238, 77],
    [92, 219, 213], [74, 128, 255], [0, 217, 58], [129, 86, 49], [112, 2, 0], [209, 177, 161],
    [159, 82, 36], [149, 87, 108], [112, 108, 138], [186, 133, 36], [103, 117, 53], [160, 77, 78],
    [57, 41, 35], [135, 107, 98], [87, 92, 92], [122, 73, 88], [76, 62, 92], [76, 50, 35],
    [76, 82, 42], [142, 60, 46], [37, 22, 16], [189, 48, 49], [148, 63, 97], [92, 25, 29],
    [22, 126, 134], [58, 142, 140], [86, 44, 62], [20, 180, 133], [100, 100, 100], [216, 175, 147],
    [127, 167, 150],
];

/// The number that identifies the saved data of a map.
fn map_id(item: &Compound) -> Option<i64> {
    let components = item.compound("components").and_then(|c| c.get("minecraft:map_id"));
    let tag = item.compound("tag").and_then(|t| t.get("map_uuid").or_else(|| t.get("map")));
    components.or(tag).map(Tag::as_i64)
}

/// The front of a map, just in front of the item frame.
pub(super) fn model(session: &Session, item: &Compound) -> Option<Model> {
    let data = session.world.as_ref()?.source.map(map_id(item)?)?;
    let Some(Tag::ByteArray(pixels)) = data.get("colors") else { return None };
    let mut model = Model::new("map", false);
    model.add_texture("#VertexColor", "vertexcolor:vertexcolor");
    for y in 0..SIZE {
        for x in 0..SIZE {
            let Some(color) = pixel_color(pixels, x + y * SIZE) else { continue };
            let (left, bottom) = (x as f32 * PIXEL, (SIZE - 1 - y) as f32 * PIXEL);
            let bounds = [left, bottom, 8.05, left + PIXEL, bottom + PIXEL, 8.05];
            let options = FaceOptions { uv: Some([0.0, 0.0, 16.0, 16.0]), ..Default::default() };
            if let Some(index) = model.add_box_face(bounds, Direction::South, "#VertexColor", options) {
                model.faces[index].set_color(color);
            }
        }
    }
    Some(model)
}

/// Bedrock saves four bytes for each pixel, Java an index. `None` for transparent pixels.
fn pixel_color(pixels: &[i8], index: usize) -> Option<Color> {
    let byte = |i: usize| pixels.get(i).map(|v| *v as u8);
    let rgb = if pixels.len() >= SIZE * SIZE * 4 {
        let start = index * 4;
        byte(start + 3).filter(|alpha| *alpha >= 127)?;
        [byte(start)?, byte(start + 1)?, byte(start + 2)?].map(f32::from)
    } else {
        let id = byte(index)?;
        let shade = [0.71, 0.86, 1.0, 0.53][usize::from(id % 4)];
        PALETTE.get(usize::from(id / 4).checked_sub(1)?)?.map(|v| f32::from(v) * shade)
    };
    let linear = rgb.map(|v| (v / 255.0).powf(2.2));
    let [r, g, b] = gamut().matrix().map(|m| linear[0] * m[0] + linear[1] * m[1] + linear[2] * m[2]);
    Some(Color::rgb(r, g, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_formats() {
        let mut java = vec![0; SIZE * SIZE];
        java[1] = 8 * 4 + 2;
        assert!(pixel_color(&java, 0).is_none());
        let white = pixel_color(&java, 1).unwrap();
        assert!((white.r - 1.0).abs() < 0.01 && (white.g - 1.0).abs() < 0.01);
        let mut bedrock = vec![0; SIZE * SIZE * 4];
        bedrock[4..8].fill(-1);
        assert!(pixel_color(&bedrock, 0).is_none());
        assert_eq!(pixel_color(&bedrock, 1).unwrap(), white);
    }

    #[test]
    fn finds_the_id() {
        let mut components = Compound::new();
        components.insert("minecraft:map_id", Tag::Int(7));
        let mut item = Compound::new();
        assert_eq!(map_id(&item), None);
        item.insert("components", Tag::Compound(components));
        assert_eq!(map_id(&item), Some(7));
    }
}
