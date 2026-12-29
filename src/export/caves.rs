//! Decides which blocks can only be seen from inside of caves.

use super::area::{kind, Area};
use crate::model::baked::BlockPos;
use crate::model::Direction;

impl Area<'_> {
    /// Whether a position is below the surface and far away from it. Answers are the same for
    /// 2x2x2 blocks.
    pub fn is_in_cave(&mut self, x: i32, y: i32, z: i32) -> bool {
        let pos = [x & !1, y & !1, z & !1];
        if let Some(cached) = self.cave_cache().get(&pos) {
            return *cached;
        }
        let res = self.search_surface(pos);
        self.cave_cache().insert(pos, res);
        res
    }

    /// Whether the block next to `pos` in any direction is outside of the caves or the export.
    pub fn is_at_edge_of_cave(&mut self, [x, y, z]: [i32; 3], size: i32, height: i32) -> bool {
        let fill_borders = self.scope.session.config.fill_world_borders;
        Direction::ALL.into_iter().any(|dir| {
            let [dx, dy, dz] = dir.offset();
            let (x, y, z) = (x + dx * size, y + dy * height, z + dz * size);
            fill_borders && !self.scope.is_in_bounds(x, y, z) || !self.is_in_cave(x, y, z)
        })
    }

    fn search_surface(&mut self, [x, y, z]: [i32; 3]) -> bool {
        let config = &self.scope.session.config;
        let depth = config.remove_caves_search_energy;
        let near = config.remove_caves_surface_radius;
        // Missing chunks are not caves.
        let Some(height) = self.column_height(x, z) else { return false };
        if height - depth < y {
            return false;
        }
        let is_deep = |x, z| self.column_height(x, z).is_none_or(|height| height - depth >= y);
        if !(z - near..=z + near).all(|z| (x - near..=x + near).all(|x| is_deep(x, z))) {
            return false;
        }

        // Go up through air, liquids and typical cave blocks until the energy is used up or there
        // are too many blocks that only exist at the surface.
        let radius = config.remove_caves_search_radius;
        let mut allowed = radius + 1;
        let (air_cost, cave_cost) = (config.remove_caves_air_cost.max(1), config.remove_caves_cave_block_cost.max(1));
        // Everything above this is air.
        let top = self.scope.region().bounds.max[1].saturating_add(2);
        let layers = self.layers();
        let columns = |radius: i32| {
            let range = move |v: i32| ((v - radius) & !1..=(v + radius) & !1).step_by(2);
            range(z).flat_map(move |z| range(x).map(move |x| (x, z)))
        };
        // The column of the block itself decides quickly in most cases.
        for radius in [0, radius] {
            let mut energy = depth * 3;
            for y in (y..top).step_by(2) {
                if energy <= 0 {
                    break;
                }
                let (mut found_liquid, mut found_air) = (false, false);
                for (x, z) in columns(radius) {
                    let Some(height) = self.column_height(x, z) else { continue };
                    if height < y {
                        return false;
                    }
                    for layer in &layers {
                        let id = self.block(x, y, z, *layer);
                        let block = self.kind(id, BlockPos::new(x, y, z, *layer));
                        if block & kind::AIR != 0 {
                            found_air |= *layer == 0;
                        } else if block & kind::LIQUID != 0 {
                            found_liquid = true;
                        } else if block & kind::CAVE == 0 {
                            allowed -= 1;
                            if allowed < 0 {
                                return false;
                            }
                        }
                    }
                }
                energy -= match (found_liquid, found_air) {
                    (true, _) => 0,
                    (false, true) => air_cost,
                    (false, false) => cave_cost,
                };
            }
        }
        true
    }
}
