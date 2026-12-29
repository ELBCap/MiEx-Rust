//! `locators/<namespace>/points`: named points inside blocks, exported for scattering effects.

use crate::math::Vec3;
use crate::nbt::Compound;
use crate::pack::PackData;
use crate::util::files;
use crate::util::json::{self, JsonExt, ObjectExt, Value};
use rustc_hash::FxHashMap;
use std::sync::Arc;

struct Selection {
    names: Vec<String>,
    state: Vec<(String, Vec<String>)>,
}

impl Selection {
    fn parse(data: &PackData, value: &Value) -> Self {
        let name = value.get_text("id").or_else(|| value.text());
        let values = |v: &Value| match v {
            Value::Array(items) => items.iter().filter_map(JsonExt::text).collect(),
            other => other.text().into_iter().collect(),
        };
        let state = value.get_object("state").into_iter().flatten();
        Self {
            names: name.map(|n| data.tags.expand(&n)).unwrap_or_default(),
            state: state.map(|(k, v)| (k.clone(), values(v))).collect(),
        }
    }

    fn contains(&self, name: &str, properties: &Compound) -> bool {
        self.names.iter().any(|n| n == name)
            && self.state.iter().all(|(key, values)| {
                properties.get(key).is_some_and(|tag| values.iter().any(|v| tag.matches_text(v)))
            })
    }
}

pub struct PointLocators {
    pub name: String,
    selections: Vec<Selection>,
    pub points: Vec<Vec3>,
}

#[derive(Default)]
pub struct Locators {
    blocks: FxHashMap<String, Vec<Arc<PointLocators>>>,
}

impl Locators {
    pub fn load(data: &PackData) -> Self {
        let mut res = Self::default();
        for pack in data.packs_bottom_up() {
            for namespace in files::folders(&pack.info().folder.join("locators")) {
                for (path, file) in files::walk(&namespace.path.join("points"), &["json"]) {
                    let Some(Value::Array(entries)) = json::read_optional(&file) else { continue };
                    for entry in &entries {
                        res.add(PointLocators::parse(data, format!("{}:{path}", namespace.name), entry));
                    }
                }
            }
        }
        res
    }

    fn add(&mut self, locators: PointLocators) {
        let locators = Arc::new(locators);
        for name in locators.selections.iter().flat_map(|s| &s.names) {
            let list = self.blocks.entry(name.clone()).or_default();
            if !list.iter().any(|l| Arc::ptr_eq(l, &locators)) {
                list.push(locators.clone());
            }
        }
    }

    pub fn has_locators(&self, name: &str) -> bool {
        self.blocks.contains_key(name)
    }

    pub fn for_block<'a>(
        &'a self,
        name: &'a str,
        properties: &'a Compound,
    ) -> impl Iterator<Item = &'a PointLocators> + 'a {
        let all = self.blocks.get(name).into_iter().flatten();
        all.filter(move |l| l.selections.iter().any(|s| s.contains(name, properties))).map(|l| &**l)
    }
}

impl PointLocators {
    fn parse(data: &PackData, name: String, value: &Value) -> Self {
        let points = value.get_array("points").into_iter().flatten().filter_map(|p| {
            let p = p.as_array()?;
            Some(Vec3::new(p.first()?.f32()?, p.get(1)?.f32()?, p.get(2)?.f32()?))
        });
        Self {
            name,
            selections: value.get_array("blocks").into_iter().flatten().map(|b| Selection::parse(data, b)).collect(),
            points: points.collect(),
        }
    }
}
