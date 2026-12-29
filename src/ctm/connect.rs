use super::layout;
use super::rule::BlockMatch;
use crate::model::baked::BlockPos;
use crate::model::Direction;
use crate::session::Session;
use crate::world::block::{Block, AIR};
use rustc_hash::FxHashSet;
use std::cell::OnceCell;
use std::sync::Arc;

/// Which neighbours a texture continues on.
#[derive(Clone)]
pub(super) enum Connect {
    SameBlock,
    /// The same block with the same properties.
    SameState,
    /// Blocks that have the same texture on that side.
    SameTexture,
    Textures(FxHashSet<String>),
    Blocks(Vec<BlockMatch>),
    /// See [`super::Transition`].
    Transition { source: BlockMatch, allowed: Arc<dyn Fn(&Session, &Block, &Block) -> bool + Send + Sync> },
}

/// The surroundings of one side of a block.
pub(super) struct Neighbours<'a> {
    session: &'a Session,
    connect: &'a Connect,
    pos: BlockPos,
    pub direction: Direction,
    own_block: i32,
    own_texture: OnceCell<Option<&'static str>>,
}

impl<'a> Neighbours<'a> {
    pub fn new(session: &'a Session, connect: &'a Connect, pos: BlockPos, direction: Direction) -> Self {
        let own_block = session.world_block(pos.x, pos.y, pos.z, pos.layer);
        Self { session, connect, pos, direction, own_block, own_texture: OnceCell::new() }
    }

    /// The same for the block next to this one.
    pub fn moved(&self, dir: Direction) -> Self {
        let [dx, dy, dz] = dir.offset();
        let pos = BlockPos::new(self.pos.x + dx, self.pos.y + dy, self.pos.z + dz, self.pos.layer);
        Self::new(self.session, self.connect, pos, self.direction)
    }

    /// The tile for a row of blocks between the directions of its end and its start.
    pub fn row_tile(&self, end: Direction, start: Direction) -> usize {
        layout::row_tile(self.connects(end.offset()), self.connects(start.offset()))
    }

    pub fn connects(&self, [dx, dy, dz]: [i32; 3]) -> bool {
        let session = self.session;
        let (x, y, z) = (self.pos.x + dx, self.pos.y + dy, self.pos.z + dz);
        let block = |id: i32| session.blocks.get(id);
        session.world_blocks(x, y, z).iter().enumerate().any(|(layer, &id)| match self.connect {
            Connect::SameBlock => id == self.own_block || block(id).name == block(self.own_block).name,
            Connect::SameState => id == self.own_block,
            Connect::SameTexture => {
                let texture = self.texture(id, BlockPos::new(x, y, z, layer));
                texture.is_some() && texture == self.own_texture()
            }
            Connect::Textures(textures) => {
                self.texture(id, BlockPos::new(x, y, z, layer)).is_some_and(|t| textures.contains(t))
            }
            Connect::Blocks(blocks) => blocks.iter().any(|b| b.matches(block(id))),
            Connect::Transition { source, allowed } => {
                let (this, other) = (block(self.own_block), block(id));
                this.name != other.name && source.matches(other) && allowed(session, this, other)
            }
        })
    }

    fn own_texture(&self) -> Option<&'static str> {
        *self.own_texture.get_or_init(|| self.texture(self.own_block, self.pos))
    }

    /// The first texture that a block has on the side that is looked at.
    fn texture(&self, id: i32, pos: BlockPos) -> Option<&'static str> {
        if id == AIR {
            return None;
        }
        let baked = self.session.baked(id, pos);
        let mut models = Vec::new();
        baked.collect_models(self.session, pos, &mut models);
        models.iter().find_map(|model| {
            let face = model.faces.iter().find(|f| f.direction == self.direction)?;
            Some(model.texture(face.texture))
        })
    }
}
