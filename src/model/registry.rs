//! Caches of block states and models. They belong to a [`Session`], so changing the resource
//! packs or the world starts with empty ones.

use super::baked::{BakeContext, BakedBlockState, BakedRef, BlockPos, BlockState};
use super::{builtins, Model};
use crate::nbt::Compound;
use crate::pack::java;
use crate::session::Session;
use crate::util::{log, with_namespace};
use crate::world::block::Block;
use parking_lot::{Mutex, RwLock};
use rustc_hash::FxHashMap;
use std::collections::BTreeSet;
use std::sync::Arc;

/// Names that a pack should have provided. Shown to the user after an export.
#[derive(Debug, Default)]
pub struct MissingAssets {
    pub block_states: Mutex<BTreeSet<String>>,
    pub models: Mutex<BTreeSet<String>>,
    pub biomes: Mutex<BTreeSet<String>>,
    pub entities: Mutex<BTreeSet<String>>,
}

type Slot<T> = Arc<std::sync::OnceLock<Arc<T>>>;

/// Loads each key once. Unlike a lock around the whole map, this lets a value load others while
/// it is being created (a model loads its parent).
struct OnceMap<K, T> {
    slots: RwLock<FxHashMap<K, Slot<T>>>,
}

impl<K: std::hash::Hash + Eq + Clone, T> Default for OnceMap<K, T> {
    fn default() -> Self {
        Self { slots: RwLock::new(FxHashMap::default()) }
    }
}

impl<K: std::hash::Hash + Eq + Clone, T> OnceMap<K, T> {
    fn get_or_init(&self, key: &K, create: impl FnOnce() -> Arc<T>) -> Arc<T> {
        if let Some(value) = self.slots.read().get(key).and_then(|s| s.get().cloned()) {
            return value;
        }
        let slot = self.slots.write().entry(key.clone()).or_default().clone();
        // Created without blocking other threads: two of them may do the same work once, but a
        // model that includes itself can never deadlock.
        let value = create();
        slot.get_or_init(|| value).clone()
    }
}

#[derive(Default)]
pub struct ModelRegistry {
    models: OnceMap<(Arc<str>, bool), Model>,
}

thread_local! {
    static LOADING: std::cell::RefCell<Vec<Arc<str>>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl ModelRegistry {
    pub fn get(&self, session: &Session, name: &str, double_sided: bool) -> Arc<Model> {
        let name: Arc<str> =
            if name.contains("geometry.") { name.into() } else { with_namespace(name).into() };
        self.models.get_or_init(&(name.clone(), double_sided), || {
            if LOADING.with_borrow(|l| l.contains(&name)) {
                log::warn_once(format_args!("The model {name} is its own parent"));
                return Arc::new(Model::new(&name, double_sided));
            }
            LOADING.with_borrow_mut(|l| l.push(name.clone()));
            let model = load_model(session, &name, double_sided);
            LOADING.with_borrow_mut(|l| l.pop());
            Arc::new(model)
        })
    }
}

fn load_model(session: &Session, name: &str, double_sided: bool) -> Model {
    if let Some(model) = builtins::model(session, name) {
        if !session.has_override(name, "models", ".json", "assets", usize::MAX) {
            return model;
        }
    }
    let mut model = Model::new(name, double_sided);
    match session.model_handler(name) {
        Some(handler) => handler.geometry(session, &mut model, None),
        None => {
            if let Some(model) = java::generated_model(session, name, double_sided) {
                return model;
            }
            if session.missing.models.lock().insert(name.to_owned()) {
                log::warn(format_args!("No model file for {name}"));
            }
        }
    }
    model.update_occludes();
    model
}

#[derive(Default)]
pub struct BlockStateRegistry {
    states: OnceMap<(Arc<str>, i32), BlockState>,
}

impl BlockStateRegistry {
    pub fn get(&self, session: &Session, name: &Arc<str>, data_version: i32) -> Arc<BlockState> {
        self.states.get_or_init(&(name.clone(), data_version), || Arc::new(load_state(session, name, data_version)))
    }
}

/// Blocks that got another name in newer versions of the game.
const RENAMED: [[&str; 2]; 3] = [
    ["minecraft:chain", "minecraft:iron_chain"],
    ["minecraft:grass", "minecraft:short_grass"],
    ["minecraft:grass_path", "minecraft:dirt_path"],
];

fn load_state(session: &Session, name: &str, data_version: i32) -> BlockState {
    if name == "miex:invalid" {
        return BlockState::new(session, name, data_version, None);
    }
    if let Some((handler, pack_index)) = builtins::block_state_handler(session, name) {
        if !session.has_override(name, "blockstates", ".json", "assets", pack_index) {
            return BlockState::new(session, name, data_version, Some(handler));
        }
    }
    let handler = session.block_state_handler(name).or_else(|| {
        // The packs can be of another version of the game than the world.
        let is_known = |names: &&[&str; 2]| names.contains(&name);
        let [old, new] = RENAMED.iter().find(is_known)?;
        session.block_state_handler(if name == *old { new } else { old })
    });
    if handler.is_none() && session.missing.block_states.lock().insert(name.to_owned()) {
        log::warn(format_args!("No blockstate file for {name}"));
    }
    BlockState::new(session, name, data_version, handler)
}

/// Cached outcome of baking a block.
pub(crate) enum Baked {
    Fixed(BakedBlockState),
    DependsOnLocation,
}

const MAX_CONNECTION_DEPTH: u32 = 4;

impl Session {
    pub fn block_state(&self, block: &Block) -> Arc<BlockState> {
        block.state.get_or_init(|| self.block_states.get(self, &block.name, block.data_version)).clone()
    }

    /// The look of a block at a position in the world.
    pub fn baked(&self, block_id: i32, pos: BlockPos) -> BakedRef<'_> {
        self.baked_with_connections(self.blocks.get(block_id), pos, 0)
    }

    /// The look of a block without changing its properties based on its neighbours.
    pub fn baked_plain(&self, block_id: i32, pos: BlockPos) -> BakedRef<'_> {
        self.bake_cached(self.blocks.get(block_id), pos)
    }

    fn baked_with_connections<'a>(&'a self, block: &'a Block, pos: BlockPos, depth: u32) -> BakedRef<'a> {
        if let Some(Baked::Fixed(baked)) = block.baked.get() {
            if block.state.get().is_none_or(|s| s.connections.is_none()) {
                return BakedRef::Cached(baked);
            }
        }
        let state = self.block_state(block);
        let Some(connections) = state.connections.as_ref().filter(|_| depth < MAX_CONNECTION_DEPTH) else {
            return self.bake_cached(block, pos);
        };
        let mut properties = block.properties.clone();
        let new_name = connections.map(self, &mut properties, pos);
        let renamed = new_name.as_deref().is_some_and(|n| *n != *block.name);
        if !renamed && properties == block.properties {
            return self.bake_cached(block, pos);
        }
        let name = new_name.as_deref().filter(|_| renamed).unwrap_or(&block.name);
        let mapped = self.blocks.get(self.blocks.id(self, name, &properties, block.data_version));
        if renamed {
            self.baked_with_connections(mapped, pos, depth + 1)
        } else {
            self.bake_cached(mapped, pos)
        }
    }

    fn bake_cached<'a>(&'a self, block: &'a Block, pos: BlockPos) -> BakedRef<'a> {
        match block.baked.get() {
            Some(Baked::Fixed(baked)) => return BakedRef::Cached(baked),
            Some(Baked::DependsOnLocation) => {
                return BakedRef::Owned(Arc::new(self.bake(block, &block.properties, pos, false, None)));
            }
            None => {}
        }
        let baked = self.bake(block, &block.properties, pos, false, None);
        if baked.location_dependent {
            let _ = block.baked.set(Baked::DependsOnLocation);
            return BakedRef::Owned(Arc::new(baked));
        }
        // Another thread may have stored something in the meantime.
        match block.baked.set(Baked::Fixed(baked)) {
            Err(Baked::Fixed(baked)) => BakedRef::Owned(Arc::new(baked)),
            _ => self.bake_cached(block, pos),
        }
    }

    /// Bakes a block shown as an item or inside another block, with explicit properties.
    pub fn bake_item(&self, name: &str, properties: &Compound, data_version: i32) -> Arc<BakedBlockState> {
        let block = self.blocks.get(self.blocks.id(self, name, properties, data_version));
        Arc::new(self.bake(block, properties, BlockPos::default(), true, None))
    }

    /// Bakes one frame of an animated block, after resolving its connections.
    pub fn bake_frame(&self, block_id: i32, pos: BlockPos, frame: super::baked::AnimationFrame) -> Arc<BakedBlockState> {
        let block = self.blocks.get(block_id);
        let state = self.block_state(block);
        let mut properties = block.properties.clone();
        if let Some(connections) = &state.connections {
            if let Some(name) = connections.map(self, &mut properties, pos).filter(|n| **n != *block.name) {
                let mapped = self.blocks.get(self.blocks.id(self, &name, &properties, block.data_version));
                return Arc::new(self.bake(mapped, &mapped.properties, pos, false, Some(frame)));
            }
        }
        Arc::new(self.bake(block, &properties, pos, false, Some(frame)))
    }

    fn bake(
        &self,
        block: &Block,
        properties: &Compound,
        pos: BlockPos,
        as_item: bool,
        animation: Option<super::baked::AnimationFrame>,
    ) -> BakedBlockState {
        let state = self.block_state(block);
        match &state.handler {
            Some(handler) => handler.bake(&BakeContext { session: self, state: &state, properties, pos, as_item, animation }),
            None => BakedBlockState::empty(state.name.clone()),
        }
    }
}
