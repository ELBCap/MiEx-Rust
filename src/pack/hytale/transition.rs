//! Blocks such as grass that spread a little onto the tops of the blocks around them.

use super::block::BlockDefinition;
use super::HytalePack;
use crate::color::Color;
use crate::ctm::{BlockMatch, Transition};
use crate::model::Direction;
use crate::pack::PackData;
use crate::session::Session;
use crate::world::block::Block;
use std::sync::Arc;

/// The transitions of all variants of a block, each with the blocks that it spreads onto.
pub fn transitions(data: &PackData, name: &str, definition: &BlockDefinition) -> Vec<(Vec<String>, Transition)> {
    let spreading = definition.variants.iter().filter_map(|(variant_name, variant)| {
        let texture = variant.transition_texture.clone()?;
        let groups = variant.transition_groups.iter();
        let blocks: Vec<String> = groups.flat_map(|g| data.tags.names_in(g)).cloned().collect();
        let mut source = BlockMatch::new(name);
        if definition.variants.len() > 1 {
            if variant_name.is_empty() {
                source.without.push("Definitions".into());
            } else {
                source.properties.push(("Definitions".into(), vec![variant_name.clone()]));
            }
        }
        let up = Direction::Up.id();
        let tint_index = Some(variant.biome_tints[up]).filter(|t| *t >= 0);
        let transition = Transition {
            name: name.to_owned(),
            source,
            texture,
            tint_index,
            tint_block: tint_index.map(|_| name.to_owned()),
            tint: variant.tints[up].filter(|_| tint_index.is_none()).map(Color::from_rgb),
            allowed: Arc::new(is_allowed),
        };
        (!blocks.is_empty()).then_some((blocks, transition))
    });
    spreading.collect()
}

/// Whether `other` may spread onto `this`. When both could spread onto each other, the one
/// whose group is further up in the list of the other one gives way.
fn is_allowed(session: &Session, this: &Block, other: &Block) -> bool {
    let definition = |block: &Block| HytalePack::find_block(session, &block.name);
    let (Some(this), Some(other)) = (definition(this), definition(other)) else { return true };
    let rank = |from: &BlockDefinition, to: &BlockDefinition| {
        let variant = from.variant("").filter(|v| v.transition_texture.is_some())?;
        variant.transition_groups.iter().position(|g| Some(g) == to.group.as_ref())
    };
    match (rank(&this, &other), rank(&other, &this)) {
        (Some(this_rank), Some(other_rank)) => other_rank <= this_rank,
        _ => true,
    }
}
