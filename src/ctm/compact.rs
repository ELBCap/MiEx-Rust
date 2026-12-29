use super::layout::{self, TILES};
use crate::image::Image;
use crate::pack::PackData;
use std::io;
use std::path::Path;

/// The corners of a tile clockwise from the top left, with the connections that decide them.
const CORNERS: [u8; 4] = [
    layout::LEFT | layout::UP_LEFT | layout::UP,
    layout::UP | layout::UP_RIGHT | layout::RIGHT,
    layout::RIGHT | layout::DOWN_RIGHT | layout::DOWN,
    layout::DOWN | layout::DOWN_LEFT | layout::LEFT,
];

/// The connections that the five compact tiles show.
const COMPACT: [u8; 5] = [
    0,
    0xFF,
    layout::UP | layout::DOWN,
    layout::LEFT | layout::RIGHT,
    layout::UP | layout::DOWN | layout::LEFT | layout::RIGHT,
];

/// The names of the 47 tiles made from the five compact ones. The images are written into
/// `folder` as `<prefix><number>.png`, unless they exist already.
pub fn full_tiles(
    data: &PackData,
    compact: &[Option<&'static str>],
    namespace: &str,
    folder: &Path,
    prefix: &str,
) -> io::Result<Vec<String>> {
    let names: Vec<String> = (0..TILES.len()).map(|i| format!("{namespace}{prefix}{i}")).collect();
    if data.texture(&names[0]).is_some() {
        return Ok(names);
    }
    let invalid = |text: String| io::Error::new(io::ErrorKind::InvalidData, text);
    let mut images = Vec::new();
    let mut first = None;
    for name in compact.iter().take(COMPACT.len()) {
        let name = name.ok_or_else(|| invalid("a compact tile cannot be skipped".into()))?;
        let file = data.texture(name).ok_or_else(|| invalid(format!("the texture {name} does not exist")))?;
        images.push(Image::read(&file)?);
        first.get_or_insert((name, file));
    }
    let Some((name, file)) = first.filter(|_| images.len() == COMPACT.len()) else {
        return Err(invalid("five tiles are needed".into()));
    };
    if images.iter().any(|i| (i.width, i.height) != (images[0].width, images[0].height)) {
        return Err(invalid("the tiles have different sizes".into()));
    }
    let frames = data.mcmeta(name).map_or(1, |m| m.frame_count.max(1) as u32);
    let mut meta = file.into_os_string();
    meta.push(".mcmeta");
    let meta = std::fs::read(meta).ok();
    for (i, connections) in TILES.iter().enumerate() {
        let target = folder.join(format!("{prefix}{i}.png"));
        compose(&images, *connections, frames).write(&target)?;
        if let Some(meta) = &meta {
            std::fs::write(folder.join(format!("{prefix}{i}.png.mcmeta")), meta)?;
        }
    }
    Ok(names)
}

fn compose(images: &[Image], connections: u8, frames: u32) -> Image {
    let source = CORNERS.map(|mask| {
        let shows = |tile: &u8| tile & mask == connections & mask;
        &images[COMPACT.iter().position(shows).unwrap_or(0)]
    });
    let mut res = Image::new(images[0].width, images[0].height);
    let frame_height = (res.height / frames).max(1);
    for y in 0..res.height {
        let bottom = y % frame_height >= frame_height / 2;
        for x in 0..res.width {
            let corner = match (x >= res.width / 2, bottom) {
                (false, false) => 0,
                (true, false) => 1,
                (true, true) => 2,
                (false, true) => 3,
            };
            res.set(x, y, source[corner].get(x, y));
        }
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combines_corners() {
        let images: Vec<Image> = (0..5u8)
            .map(|i| Image { width: 2, height: 4, pixels: vec![[i, 0, 0, 255]; 8] })
            .collect();
        let corners = |connections| compose(&images, connections, 2).pixels.iter().map(|p| p[0]).collect::<Vec<_>>();
        assert_eq!(corners(0), [0; 8]);
        assert_eq!(corners(0xFF), [1; 8]);
        assert_eq!(corners(layout::RIGHT), [0, 3, 0, 3, 0, 3, 0, 3]);
        assert_eq!(corners(layout::RIGHT | layout::DOWN), [0, 3, 2, 4, 0, 3, 2, 4]);
        for tile in TILES {
            for mask in CORNERS {
                assert!(COMPACT.iter().any(|c| c & mask == tile & mask));
            }
        }
    }
}
