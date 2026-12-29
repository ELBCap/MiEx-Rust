//! Biome colours averaged over an area, kept separately for the eight corners of a block so that
//! they can be interpolated.

use crate::color::Color;
use crate::pack::biome::Biome;

/// A colour for each corner of a block. The corner index is `x | z << 1 | y << 2`.
#[derive(Clone, Debug, PartialEq)]
pub struct WeightedColor {
    pub colors: [Color; 8],
    pub weights: [f32; 8],
}

impl Default for WeightedColor {
    fn default() -> Self {
        Self { colors: [Color::rgba(0.0, 0.0, 0.0, 0.0); 8], weights: [0.0; 8] }
    }
}

impl WeightedColor {
    pub fn uniform(color: Color) -> Self {
        Self { colors: [color; 8], weights: [1.0; 8] }
    }

    fn normalise(&mut self) {
        for (color, weight) in self.colors.iter_mut().zip(&self.weights) {
            if *weight > 0.0 {
                color.scale(1.0 / weight);
            } else {
                *color = Color::WHITE;
            }
        }
    }

    fn total_weight(&self) -> f32 {
        self.weights.iter().sum()
    }

    pub fn add_weighted(&mut self, color: Color, weights: &[f32; 8]) {
        for i in 0..8 {
            self.colors[i].add_weighted(color, weights[i]);
            self.weights[i] += weights[i];
        }
    }

    pub fn set(&mut self, corner: usize, color: Color) {
        self.colors[corner] = color;
        self.weights[corner] = 1.0;
    }

    /// Trilinear interpolation with coordinates from 0 to 1 inside the block.
    pub fn sample(&self, x: f32, y: f32, z: f32) -> Color {
        let c = &self.colors;
        let bottom = c[0].lerp(c[1], x).lerp(c[2].lerp(c[3], x), z);
        let top = c[4].lerp(c[5], x).lerp(c[6].lerp(c[7], x), z);
        bottom.lerp(top, y)
    }
}

/// The colours of all colour maps, identified by their interned names.
#[derive(Clone, Debug, Default)]
pub struct BlendedBiome {
    colors: Vec<(u32, WeightedColor)>,
    empty: bool,
}

impl BlendedBiome {
    pub fn new() -> Self {
        Self { colors: Vec::new(), empty: true }
    }

    pub fn is_empty(&self) -> bool {
        self.empty
    }

    pub fn clear(&mut self) {
        self.empty = true;
        self.colors.iter_mut().for_each(|(_, c)| *c = WeightedColor::default());
    }

    pub fn normalise(&mut self) {
        self.colors.iter_mut().for_each(|(_, c)| c.normalise());
    }

    pub fn color(&self, name: u32) -> Option<&WeightedColor> {
        self.colors.iter().find(|(n, _)| *n == name).map(|(_, c)| c).filter(|c| c.total_weight() != 0.0)
    }

    pub fn iter(&self) -> impl Iterator<Item = (u32, &WeightedColor)> {
        self.colors.iter().map(|(n, c)| (*n, c))
    }

    fn entry(&mut self, name: u32) -> &mut WeightedColor {
        self.empty = false;
        let index = self.colors.iter().position(|(n, _)| *n == name).unwrap_or_else(|| {
            self.colors.push((name, WeightedColor::default()));
            self.colors.len() - 1
        });
        &mut self.colors[index].1
    }

    pub fn set_color(&mut self, name: u32, corner: usize, color: Color) {
        self.entry(name).set(corner, color);
    }

    pub fn insert(&mut self, name: u32, color: WeightedColor) {
        *self.entry(name) = color;
    }

    pub fn add_biome(&mut self, biome: &Biome, weights: &[f32; 8]) {
        self.empty = false;
        for (name, color) in &biome.colors {
            self.entry(*name).add_weighted(*color, weights);
        }
    }
}
