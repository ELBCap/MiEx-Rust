//! Node graphs in packs that change blocks, faces and animations.

mod animation;
mod context;
mod graph;
mod noise;
mod value;

pub use animation::AnimationModifiers;
pub use context::{ModifierContext, VertexColor};
pub(crate) use noise::value_noise;

use crate::pack::PackData;
use crate::util::json::{self, JsonExt, Object, ObjectExt, Value};
use crate::util::{files, log};
use animation::Animation;
use graph::Graph;
use rustc_hash::FxHashMap;
use std::sync::Arc;

/// Matches every block.
const ALL_BLOCKS: &str = "*";

/// The modifiers of a block that change it while it is exported.
#[derive(Default)]
pub struct BlockModifiers {
    block: Vec<Arc<Graph>>,
    face: Vec<Arc<Graph>>,
    animation: Option<Arc<AnimationModifiers>>,
}

impl BlockModifiers {
    pub fn has_block(&self) -> bool {
        !self.block.is_empty()
    }

    pub fn has_face(&self) -> bool {
        !self.face.is_empty()
    }

    /// Runs the modifiers for a block, before those for its faces.
    pub fn run_block(&self, ctx: &mut ModifierContext) {
        self.block.iter().for_each(|graph| graph.run(ctx));
    }

    /// Runs the modifiers for one face.
    pub fn run_face(&self, ctx: &mut ModifierContext) {
        self.face.iter().for_each(|graph| graph.run(ctx));
    }
}

/// Modifiers of which only the most important one of each group is used.
struct Groups<T>(Vec<Grouped<T>>);

struct Grouped<T> {
    group: String,
    priority: i32,
    item: Arc<T>,
}

impl<T> Default for Groups<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> Clone for Grouped<T> {
    fn clone(&self) -> Self {
        Self { group: self.group.clone(), priority: self.priority, item: self.item.clone() }
    }
}

impl<T> Groups<T> {
    /// The one that is already there wins a tie.
    fn add(&mut self, new: &Grouped<T>) {
        match self.0.iter_mut().find(|existing| existing.group == new.group) {
            Some(existing) if new.priority > existing.priority => *existing = new.clone(),
            Some(_) => {}
            None => self.0.push(new.clone()),
        }
    }

    fn add_all(&mut self, other: &Self) {
        other.0.iter().for_each(|new| self.add(new));
    }

    fn into_items(self) -> Vec<Arc<T>> {
        self.0.into_iter().map(|grouped| grouped.item).collect()
    }
}

/// The modifiers for a block while the packs are still being read.
#[derive(Default)]
struct Collected {
    block: Groups<Graph>,
    face: Groups<Graph>,
    animation: Groups<Animation>,
}

impl Collected {
    fn add(&mut self, modifier: &Modifier) {
        match modifier {
            Modifier::Block(graph) => self.block.add(graph),
            Modifier::Face(graph) => self.face.add(graph),
            Modifier::Animation(animation) => self.animation.add(animation),
        }
    }

    fn finish(mut self, defaults: Option<&Self>) -> BlockModifiers {
        if let Some(defaults) = defaults {
            self.block.add_all(&defaults.block);
            self.face.add_all(&defaults.face);
            self.animation.add_all(&defaults.animation);
        }
        BlockModifiers {
            block: self.block.into_items(),
            face: self.face.into_items(),
            animation: AnimationModifiers::new(self.animation.into_items()).map(Arc::new),
        }
    }
}

enum Modifier {
    Block(Grouped<Graph>),
    Face(Grouped<Graph>),
    Animation(Grouped<Animation>),
}

/// The folders with modifiers in a namespace.
#[derive(Clone, Copy)]
enum Kind {
    Block,
    Face,
    Animation,
}

impl Kind {
    const ALL: [(Kind, &'static str); 3] =
        [(Kind::Block, "block"), (Kind::Face, "face"), (Kind::Animation, "animation")];
}

impl Modifier {
    /// Modifiers of higher packs always have a higher priority.
    fn new(kind: Kind, data: &Object, pack_priority: i32) -> Result<Self, String> {
        let run = texts(data, "runNodes");
        let empty = Object::new();
        let graph = Graph::compile(data.get_object("nodes").unwrap_or(&empty), run.iter().map(String::as_str))?;
        let group = data.get_text("group").unwrap_or_default();
        let priority = (pack_priority << 16).wrapping_add(data.get_i32("priority").unwrap_or(0));
        Ok(match kind {
            Kind::Block => Self::Block(Grouped { group, priority, item: Arc::new(graph) }),
            Kind::Face => Self::Face(Grouped { group, priority, item: Arc::new(graph) }),
            Kind::Animation => {
                Self::Animation(Grouped { group, priority, item: Arc::new(Animation::new(data, graph)) })
            }
        })
    }
}

/// A text or an array of texts.
fn texts(data: &Object, name: &str) -> Vec<String> {
    match data.field(name) {
        Some(Value::Array(items)) => items.iter().filter_map(JsonExt::text).collect(),
        Some(value) => value.text().into_iter().collect(),
        None => Vec::new(),
    }
}

/// The modifiers of all packs.
#[derive(Default)]
pub struct ModifierLibrary {
    /// These already include the modifiers for all blocks.
    blocks: FxHashMap<String, BlockModifiers>,
    default: BlockModifiers,
}

impl ModifierLibrary {
    pub fn load(data: &PackData) -> Self {
        let mut blocks: FxHashMap<String, Collected> = FxHashMap::default();
        let mut default = Collected::default();
        for (pack, priority) in data.packs_bottom_up().zip(1..) {
            for namespace in files::folders(&pack.info().folder.join("modifiers")) {
                for (kind, folder) in Kind::ALL {
                    for (_, path) in files::walk(&namespace.path.join(folder), &["json"]) {
                        let Some(json) = json::read_optional(&path) else { continue };
                        let modifier = match json.as_object() {
                            Some(json) => Modifier::new(kind, json, priority),
                            None => Err("not a JSON object".to_owned()),
                        };
                        let modifier = match modifier {
                            Ok(modifier) => modifier,
                            Err(e) => {
                                log::warn(format_args!("Ignoring the modifier {}: {e}", path.display()));
                                continue;
                            }
                        };
                        for name in json.as_object().map(|json| texts(json, "blocks")).unwrap_or_default() {
                            if name == ALL_BLOCKS {
                                default.add(&modifier);
                                continue;
                            }
                            for name in data.tags.expand(&name) {
                                blocks.entry(name).or_default().add(&modifier);
                            }
                        }
                    }
                }
            }
        }
        Self {
            blocks: blocks.into_iter().map(|(name, found)| (name, found.finish(Some(&default)))).collect(),
            default: default.finish(None),
        }
    }

    fn get(&self, name: &str) -> &BlockModifiers {
        self.blocks.get(name).unwrap_or(&self.default)
    }

    /// The block and face modifiers of a block, if it has any.
    pub fn for_block(&self, name: &str) -> Option<&BlockModifiers> {
        Some(self.get(name)).filter(|modifiers| modifiers.has_block() || modifiers.has_face())
    }

    pub fn animation_for_block(&self, name: &str) -> Option<Arc<AnimationModifiers>> {
        self.get(name).animation.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_keep_the_most_important_modifier() {
        let grouped = |group: &str, priority, item| Grouped { group: group.to_owned(), priority, item: Arc::new(item) };
        let mut groups = Groups::default();
        for (group, priority, item) in [("a", 1, 'a'), ("b", 1, 'b'), ("a", 1, 'c'), ("a", 2, 'd'), ("b", 0, 'e')] {
            groups.add(&grouped(group, priority, item));
        }
        assert_eq!(groups.into_items().iter().map(|c| **c).collect::<String>(), "db");
    }
}
