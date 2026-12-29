use super::{Entity, EntityHandler};
use crate::model::Model;
use crate::pack::PackData;
use crate::session::Session;
use crate::util::json::{self, JsonExt, ObjectExt, Value};
use crate::util::{files, log, with_namespace};
use rustc_hash::FxHashMap;
use std::sync::Arc;

/// Entities that are defined in the `builtins/<namespace>/entities` folders of the packs.
#[derive(Default)]
pub struct EntityBuiltins(FxHashMap<String, Arc<BuiltinEntity>>);

/// A definition with everything that it includes.
struct BuiltinEntity {
    entities: Vec<String>,
}

/// How deeply definitions can include each other.
const MAX_DEPTH: usize = 16;

impl EntityBuiltins {
    pub fn load(data: &PackData) -> Self {
        let mut res = Self::default();
        for (index, pack) in data.packs.iter().enumerate().rev() {
            for namespace in files::folders(&pack.info().folder.join("builtins")) {
                for (path, _) in files::walk(&namespace.path.join("entities"), &["json"]) {
                    let name = format!("{}:{path}", namespace.name);
                    let Some(definition) = BuiltinEntity::load(data, &name, index, 0) else { continue };
                    let definition = Arc::new(definition);
                    res.0.extend(definition.entities.iter().map(|e| (e.clone(), definition.clone())));
                }
            }
        }
        res
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn EntityHandler>> {
        self.0.get(name).map(|e| e.clone() as Arc<dyn EntityHandler>)
    }
}

impl BuiltinEntity {
    /// Reads the definition from the first pack that has it, starting at an index.
    fn load(data: &PackData, name: &str, first_pack: usize, depth: usize) -> Option<Self> {
        let (namespace, path) = name.split_once(':')?;
        let relative = format!("builtins/{namespace}/entities/{path}.json");
        let (index, value) = data.packs.iter().enumerate().skip(first_pack).find_map(|(i, pack)| {
            Some((i, json::read_optional(&pack.info().folder.join(&relative))?))
        })?;
        if depth >= MAX_DEPTH {
            log::warn(format_args!("The built-in entity {name} includes itself"));
            return None;
        }
        let mut res = Self { entities: Vec::new() };
        for include in value.get_array("include").into_iter().flatten().filter_map(Value::text) {
            let include = with_namespace(&include);
            // Including itself means extending what a pack below defines.
            let first = if include.eq_ignore_ascii_case(name) { index + 1 } else { 0 };
            if let Some(other) = Self::load(data, &include, first, depth + 1) {
                res.entities.extend(other.entities);
            }
        }
        if let Some(entities) = value.get_array("entities") {
            res.entities = entities.iter().filter_map(Value::text).map(|e| with_namespace(&e)).collect();
        }
        Some(res)
    }
}

impl EntityHandler for BuiltinEntity {
    fn model(&self, _session: &Session, _entity: &Entity) -> Option<Arc<Model>> {
        None
    }

    fn setup(&self, _session: &Session, entity: &mut Entity) {
        entity.read_placement();
    }
}
