use crate::image::TextureInfo;
use crate::util::json::{JsonExt, ObjectExt, Value};

/// How a texture is animated.
#[derive(Clone, Debug, PartialEq)]
pub struct McMeta {
    pub animate: bool,
    pub interpolate: bool,
    /// In ticks.
    pub frame_time: i32,
    /// Index and duration in ticks of each frame, in the order they are shown.
    pub frames: Vec<(i32, i32)>,
    /// How many frames the image contains.
    pub frame_count: i32,
    /// The size of a frame, or 1 by 1 if frames are square.
    pub tile_width: i32,
    pub tile_height: i32,
    pub image_width: i32,
    pub image_height: i32,
}

impl Default for McMeta {
    fn default() -> Self {
        Self {
            animate: false,
            interpolate: false,
            frame_time: 1,
            frames: Vec::new(),
            frame_count: 1,
            tile_width: 1,
            tile_height: 1,
            image_width: 16,
            image_height: 16,
        }
    }
}

impl McMeta {
    /// Reads a `.png.mcmeta` file. `info` is only called for animated textures.
    pub fn from_java(value: Option<&Value>, info: impl FnOnce() -> TextureInfo) -> Self {
        let mut res = Self::default();
        let Some(animation) = value.and_then(|v| v.field("animation")) else { return res };
        let info = info();
        res.animate = true;
        res.interpolate = animation.get_bool("interpolate").unwrap_or(false);
        res.frame_time = animation.get_i32("frametime").unwrap_or(1);
        if info.width > 0 && info.height > 0 {
            (res.image_width, res.image_height) = (info.width as i32, info.height as i32);
        }
        // Without a size, frames are square. With only one of the two, the other one is that
        // of the image. The size is relative to the width of the image, because packs with a
        // higher resolution often keep the size of the pack they are based on.
        let size = |key| animation.get_i32(key).filter(|size| *size > 0);
        (res.tile_width, res.tile_height) = match (size("width"), size("height")) {
            (None, None) => (1, 1),
            (width, height) => (width.unwrap_or(res.image_width), height.unwrap_or(res.image_height)),
        };
        let (width, height) = (i64::from(res.image_width), i64::from(res.image_height));
        let count = height * i64::from(res.tile_width) / (width * i64::from(res.tile_height));
        res.frame_count = count.clamp(1, 1 << 16) as i32;
        for (i, frame) in animation.get_array("frames").into_iter().flatten().enumerate() {
            let index = frame.get_i32("index").or_else(|| frame.i32()).unwrap_or(i as i32);
            res.frames.push((index, frame.get_i32("time").unwrap_or(res.frame_time)));
        }
        if res.frames.is_empty() {
            res.frames = (0..res.frame_count).map(|i| (i, res.frame_time)).collect();
        }
        res
    }

    /// Some renderers scale textures up to a power of two. This is how much of the height is
    /// left for the image.
    pub fn power_of_two_scale_compensation(&self) -> f32 {
        self.image_height as f32 / (self.image_height as u32).next_power_of_two() as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::json::json;

    #[test]
    fn reads_frames() {
        let info = TextureInfo { width: 16, height: 64, ..Default::default() };
        let meta = McMeta::from_java(Some(&json!({"animation": {"frametime": 3}})), || info);
        assert_eq!(meta.frames, [(0, 3), (1, 3), (2, 3), (3, 3)]);
        let value = json!({"animation": {"frames": [2, {"index": 1, "time": 9}]}});
        assert_eq!(McMeta::from_java(Some(&value), || info).frames, [(2, 1), (1, 9)]);
        assert!(!McMeta::from_java(None, || info).animate);
    }

    #[test]
    fn counts_frames_of_any_size() {
        let count = |animation: Value| {
            let info = TextureInfo { width: 16, height: 64, ..Default::default() };
            McMeta::from_java(Some(&json!({ "animation": animation })), || info).frame_count
        };
        assert_eq!(count(json!({"width": 16, "height": 32})), 2);
        assert_eq!(count(json!({"width": 8, "height": 8})), 4);
        assert_eq!(count(json!({"height": 32})), 2);
        assert_eq!(count(json!({"width": 16})), 1);
    }
}
