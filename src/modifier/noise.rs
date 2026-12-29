//! Smooth fractal noise that can change over time.

use crate::util::noise::get_large;

const MAX_OCTAVES: usize = 64;

pub struct Fractal {
    pub octaves: i32,
    /// How much weaker each octave is than the one before.
    pub amplitude: f32,
    /// How much smaller each octave is than the one before.
    pub scale: f32,
    pub evolution: f32,
    /// The noise repeats after this much evolution. Periods below 1 never repeat.
    pub evolution_period: f32,
    pub evolution_octave_scale: f32,
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a * (1.0 - t) + b * t
}

fn smoothstep(x: f32) -> f32 {
    x * x * (3.0 - 2.0 * x)
}

pub fn value_noise([x, y, z]: [f32; 3]) -> f32 {
    let (x0, y0, z0) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
    let (tx, ty, tz) = (smoothstep(x - x0 as f32), smoothstep(y - y0 as f32), smoothstep(z - z0 as f32));
    let (x1, y1, z1) = (x0.wrapping_add(1), y0.wrapping_add(1), z0.wrapping_add(1));
    let edge = |x, y| lerp(get_large(x, y, z0), get_large(x, y, z1), tz);
    let side = |x| lerp(edge(x, y0), edge(x, y1), ty);
    lerp(side(x0), side(x1), tx)
}

/// Moves the noise somewhere else for every step of the evolution and blends between the steps.
struct Evolution {
    from: [f32; 3],
    to: [f32; 3],
    blend: f32,
}

impl Evolution {
    fn new(mut evolution: f32, period: f32) -> Self {
        // Only whole numbers of steps can repeat.
        let steps = period.floor();
        let repeats = steps > 0.0;
        if repeats {
            evolution = (evolution / period * steps) % steps;
            if evolution < 0.0 {
                evolution += steps;
            }
        }
        let step = evolution.floor();
        let next = if repeats { (step + 1.0) % steps } else { step + 1.0 };
        let offset = |step: f32| [(0, 0), (1, 0), (0, 1)].map(|(y, z)| get_large(step as i32, y, z) * 256.0);
        Self { from: offset(step), to: offset(next), blend: smoothstep(evolution - step) }
    }

    fn sample(&self, position: [f32; 3]) -> f32 {
        let at = |offset: [f32; 3]| value_noise(std::array::from_fn(|i| position[i] + offset[i]));
        if self.blend == 0.0 {
            at(self.from)
        } else {
            lerp(at(self.from), at(self.to), self.blend)
        }
    }
}

impl Fractal {
    /// The noise at several positions, from 0 to 1.
    pub fn sample<const N: usize>(&self, positions: [[f32; 3]; N]) -> [f32; N] {
        let mut sums = [0.0; N];
        let mut total = 0.0;
        for octave in 0..usize::try_from(self.octaves).unwrap_or(0).min(MAX_OCTAVES) as i32 {
            let power = |base: f32, exponent: i32| f64::from(base).powi(exponent) as f32;
            let weight = power(self.amplitude, octave);
            let scale = power(self.scale, -octave);
            let speed = power(self.evolution_octave_scale, octave);
            let evolution = Evolution::new(self.evolution * speed, self.evolution_period * speed);
            for (sum, position) in sums.iter_mut().zip(&positions) {
                *sum += evolution.sample(position.map(|v| v * scale)) * weight;
            }
            total += weight;
        }
        sums.map(|sum| if total == 0.0 { 0.0 } else { sum / total })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fractal(evolution: f32, evolution_period: f32) -> Fractal {
        let (amplitude, scale, evolution_octave_scale) = (0.7, 0.707, 1.5);
        Fractal { octaves: 4, amplitude, scale, evolution, evolution_period, evolution_octave_scale }
    }

    #[test]
    fn evolves_without_jumps_and_repeats() {
        let at = |evolution, period| fractal(evolution, period).sample([[0.3, 7.9, -2.4]])[0];
        for step in 0..40 {
            let evolution = step as f32 * 0.25;
            assert!((at(evolution, 0.0) - at(evolution + 0.001, 0.0)).abs() < 0.01);
            assert!((at(evolution, 4.0) - at(evolution + 4.0, 4.0)).abs() < 0.001);
        }
    }

    #[test]
    fn bad_settings_are_harmless() {
        let mut noise = fractal(0.0, 0.0);
        noise.octaves = -1;
        assert_eq!(noise.sample([[0.0; 3]]), [0.0]);
        noise.octaves = i32::MAX;
        noise.sample([[f32::NAN, f32::INFINITY, f32::MAX]]);
    }
}
