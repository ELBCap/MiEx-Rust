//! The 64³ blue-noise volume used for every "random but repeatable" decision, such as model
//! variants and block offsets.

use std::sync::LazyLock;

static NOISE: LazyLock<Box<[f32]>> = LazyLock::new(|| {
    include_bytes!("../../assets/noise.dat")
        .chunks_exact(4)
        .map(|b| {
            let v = f32::from_be_bytes([b[0], b[1], b[2], b[3]]);
            if v < 0.0 { v + 1.0 } else { v }
        })
        .collect()
});

#[inline]
pub fn get(x: i32, y: i32, z: i32) -> f32 {
    let (x, y, z) = (x.rem_euclid(64), y.rem_euclid(64), z.rem_euclid(64));
    NOISE[(x + z * 64 + y * 4096) as usize]
}

/// Same distribution as [`get`], but mirrored and swizzled per 64-block cell so that the tiling
/// is not visible over large areas.
pub fn get_large(x: i32, y: i32, z: i32) -> f32 {
    let permute = (get(x >> 6, y >> 6, z >> 6) * 64.0) as i32;
    let (mut x, mut y, mut z) = (x.rem_euclid(64), y.rem_euclid(64), z.rem_euclid(64));
    if permute & 1 != 0 {
        x = 63 - x;
    }
    if permute & 2 != 0 {
        y = 63 - y;
    }
    if permute & 4 != 0 {
        z = 63 - z;
    }
    if permute & 8 != 0 {
        std::mem::swap(&mut x, &mut y);
    }
    if permute & 16 != 0 {
        std::mem::swap(&mut x, &mut z);
    }
    if permute & 32 != 0 {
        std::mem::swap(&mut y, &mut z);
    }
    NOISE[(x + z * 64 + y * 4096) as usize]
}
