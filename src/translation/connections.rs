use super::PropertyConditions;
use crate::model::baked::BlockPos;
use crate::nbt::Compound;
use crate::pack::PackData;
use crate::session::Session;
use crate::util::json::{self, ObjectExt, Value};
use crate::util::json::JsonExt;
use crate::util::{log, with_namespace};
use crate::world::block::Block;
use rustc_hash::FxHashMap;
use std::sync::Arc;

enum BlockMatch {
    Name(String),
    ThisBlock,
    ThisGroup,
    SolidBlock,
}

struct Pattern {
    blocks: Vec<BlockMatch>,
    conditions: PropertyConditions,
}

impl Pattern {
    fn parse(data: &PackData, text: &str) -> Self {
        let (name, conditions) = match text.split_once('[') {
            Some((name, rest)) => (name, rest.strip_suffix(']').unwrap_or(rest)),
            None => (text, ""),
        };
        let block = |name: &str| match name {
            "minecraft:this_block" => BlockMatch::ThisBlock,
            "minecraft:this_group" => BlockMatch::ThisGroup,
            "minecraft:$solid_block" => BlockMatch::SolidBlock,
            name => BlockMatch::Name(name.to_owned()),
        };
        let blocks = if name.starts_with('#') {
            data.tags.names_in(name).iter().map(|n| block(n)).collect()
        } else {
            vec![block(&with_namespace(name))]
        };
        Self { blocks, conditions: PropertyConditions::parse(conditions) }
    }

    fn matches(&self, session: &Session, other: &Block, this: &Block, group: &[String], pos: BlockPos) -> bool {
        let block_matches = self.blocks.iter().any(|m| match m {
            BlockMatch::Name(name) => **name == *other.name,
            BlockMatch::ThisBlock => other.name == this.name,
            BlockMatch::ThisGroup => group.iter().any(|n| **n == *other.name),
            BlockMatch::SolidBlock => session.baked_plain(other.id, pos).is_solid(),
        });
        block_matches && self.conditions.matches(&other.properties)
    }
}

struct Check {
    offset: [i32; 3],
    patterns: Vec<Pattern>,
    invert: bool,
}

impl Check {
    fn parse(data: &PackData, text: &str) -> Option<Self> {
        let (offset, pattern) = text.split_once('=')?;
        let mut offset = offset.split('_').map(|v| v.trim().parse::<i32>().ok());
        let offset = [offset.next()??, offset.next()??, offset.next()??];
        let (invert, pattern) = match pattern.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, pattern),
        };
        let patterns = pattern.split('|').map(|p| Pattern::parse(data, p)).collect();
        Some(Self { offset, patterns, invert })
    }

    fn matches(&self, session: &Session, this: &Block, group: &[String], pos: BlockPos) -> bool {
        let [dx, dy, dz] = self.offset;
        let (x, y, z) = (pos.x + dx, pos.y + dy, pos.z + dz);
        session.world_blocks(x, y, z).iter().any(|id| {
            let other = session.blocks.get(*id);
            let other_pos = BlockPos::new(x, y, z, 0);
            self.patterns.iter().any(|p| p.matches(session, other, this, group, other_pos)) != self.invert
        })
    }
}

struct Part {
    checks: Vec<Check>,
    properties: Vec<(String, String)>,
    new_name: Option<Arc<str>>,
}

struct Connection {
    conditions: PropertyConditions,
    parts: Vec<Part>,
}

/// Rules that change the properties of a block based on its neighbours. Old versions of the
/// game did not store the shape of fences, stairs and the like.
pub struct BlockConnections {
    group: Vec<String>,
    connections: Vec<Connection>,
    min_data_version: i32,
    max_data_version: i32,
}

impl BlockConnections {
    /// Updates `properties` and returns the new name when the block turns into another.
    pub fn map(&self, session: &Session, properties: &mut Compound, pos: BlockPos) -> Option<Arc<str>> {
        let this = session.blocks.get(session.world_block(pos.x, pos.y, pos.z, pos.layer));
        let mut name = None;
        for connection in &self.connections {
            if !connection.conditions.matches(properties) {
                continue;
            }
            for part in &connection.parts {
                if part.checks.iter().all(|c| c.matches(session, this, &self.group, pos)) {
                    for (key, value) in &part.properties {
                        properties.set_str(key.clone(), value.clone());
                    }
                    name = part.new_name.clone().or(name);
                }
            }
        }
        name
    }
}

/// `miex_block_connections.json` of every active pack.
#[derive(Default)]
pub struct BlockConnectionsTranslation {
    blocks: FxHashMap<String, Vec<Arc<BlockConnections>>>,
}

impl BlockConnectionsTranslation {
    pub(super) fn load(data: &PackData, source: &str) -> Self {
        let mut res = Self::default();
        for pack in data.packs_bottom_up() {
            let path = pack.info().folder.join(format!("translation/minecraft/{source}/miex_block_connections.json"));
            let Some(Value::Array(entries)) = json::read_optional(&path) else { continue };
            for entry in &entries {
                res.add_mappings(data, entry);
            }
        }
        res
    }

    fn add_mappings(&mut self, data: &PackData, entry: &Value) {
        let Some(mappings) = entry.get_object("mappings") else { return };
        for (names, connections) in mappings {
            let group: Vec<String> = names.split(',').flat_map(|n| data.tags.expand(n.trim())).collect();
            let connections = connections.as_array().into_iter().flatten().map(|c| parse_connection(data, c)).collect();
            let connections = Arc::new(BlockConnections {
                group: group.clone(),
                connections,
                min_data_version: entry.get_i32("minDataVersion").unwrap_or(i32::MIN),
                max_data_version: entry.get_i32("maxDataVersion").unwrap_or(i32::MAX),
            });
            for name in group {
                self.blocks.entry(name).or_default().insert(0, connections.clone());
            }
        }
    }

    pub fn get(&self, name: &str, data_version: i32) -> Option<Arc<BlockConnections>> {
        self.blocks
            .get(name)?
            .iter()
            .find(|c| (c.min_data_version..=c.max_data_version).contains(&data_version))
            .cloned()
    }
}

fn parse_connection(data: &PackData, value: &Value) -> Connection {
    let conditions = PropertyConditions::parse(&value.get_text("condition").unwrap_or_default());
    let mut parts = Vec::new();
    for (checks, result) in value.get_object("connections").into_iter().flatten() {
        let mut parsed = Vec::new();
        for check in checks.split('&').filter(|c| !c.is_empty()) {
            match Check::parse(data, check) {
                Some(check) => parsed.push(check),
                None => log::warn_once(format_args!("Invalid block connection check: {check}")),
            }
        }
        let properties = result.get_object("blockState").into_iter().flatten();
        parts.push(Part {
            checks: parsed,
            properties: properties.filter_map(|(k, v)| Some((k.clone(), v.text()?))).collect(),
            new_name: result.get_text("name").map(|n| with_namespace(&n).into()),
        });
    }
    Connection { conditions, parts }
}
