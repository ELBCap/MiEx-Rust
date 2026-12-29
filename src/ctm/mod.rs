//! Textures that change with the neighbours of a block.

mod compact;
mod connect;
mod layout;
mod optifine;
mod rule;

pub use rule::{BlockMatch, ConnectedTexture, CtmTexture, Transition};

use crate::model::baked::BlockPos;
use crate::pack::biome::Biome;
use crate::pack::PackData;
use crate::session::Session;
use crate::world::block::Block;
use rustc_hash::FxHashMap;
use std::cmp::Reverse;

/// All rules, indexed by what they apply to.
#[derive(Default)]
pub struct ConnectedTextures {
    rules: Vec<ConnectedTexture>,
    by_texture: FxHashMap<String, Vec<usize>>,
    by_block: FxHashMap<String, Vec<(BlockMatch, usize)>>,
}

/// The rules that apply to a texture of a block.
#[derive(Default)]
pub struct CtmMatch<'a> {
    /// Replaces the texture.
    pub base: Option<&'a ConnectedTexture>,
    /// Drawn on top, in this order.
    pub overlays: Vec<&'a ConnectedTexture>,
}

impl ConnectedTextures {
    pub fn load(data: &PackData) -> Self {
        let mut res = Self::default();
        for (rule, blocks) in optifine::load(data) {
            res.add(rule, blocks);
        }
        res
    }

    /// Without `blocks`, the rule applies to every block that uses one of its textures.
    fn add(&mut self, rule: ConnectedTexture, blocks: Vec<BlockMatch>) {
        let index = self.rules.len();
        if blocks.is_empty() {
            for texture in rule.textures.iter().flatten() {
                self.by_texture.entry(texture.clone()).or_default().push(index);
            }
        }
        for block in blocks {
            self.by_block.entry(block.name.clone()).or_default().push((block, index));
        }
        self.rules.push(rule);
    }

    /// Draws the edge of a block over the tops of all `blocks` next to it.
    pub fn add_transition(&mut self, blocks: &[String], transition: &Transition) {
        for rotation in [0.0, 90.0, 180.0, 270.0] {
            let blocks = blocks.iter().map(|name| BlockMatch::new(name)).collect();
            self.add(ConnectedTexture::transition(transition, rotation), blocks);
        }
    }

    /// Lets callers skip the lookup when no pack has connected textures.
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn find(
        &self,
        _session: &Session,
        block: &Block,
        pos: BlockPos,
        biome: &Biome,
        texture: &str,
    ) -> Option<CtmMatch<'_>> {
        let by_block = self.by_block.get(&*block.name);
        let by_texture = self.by_texture.get(texture);
        if by_block.is_none() && by_texture.is_none() {
            return None;
        }
        let by_block = by_block.into_iter().flatten().filter(|(b, _)| b.matches_properties(block)).map(|(_, i)| i);
        let mut res = CtmMatch::default();
        for index in by_block.chain(by_texture.into_iter().flatten()) {
            let rule = &self.rules[*index];
            if !rule.applies_to(pos, biome, texture) {
                continue;
            }
            if rule.overlay {
                if !res.overlays.iter().any(|o| std::ptr::eq(*o, rule)) {
                    res.overlays.push(rule);
                }
                continue;
            }
            // Specific rules tend to have longer names than general ones, which makes the
            // shortest name the least surprising choice between equal ones.
            let rank = |r: &ConnectedTexture| (r.priority, r.pack, Reverse(r.name.len()));
            if res.base.is_none_or(|base| rank(rule) > rank(base)) {
                res.base = Some(rule);
            }
        }
        // The most important one ends up on top.
        res.overlays.sort_by_key(|o| o.priority);
        (res.base.is_some() || !res.overlays.is_empty()).then_some(res)
    }
}
