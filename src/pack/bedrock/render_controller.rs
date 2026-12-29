//! Render controllers: which geometry, textures and materials an entity uses at the moment.

use crate::color::Color;
use crate::molang::{Context, Globals, Script, Value as MolangValue, Variables};
use crate::nbt::Compound;
use crate::session::Session;
use crate::util::java::JavaRandom;
use crate::util::json::{ObjectExt, Value};
use std::sync::Arc;

/// Lists that the scripts can choose from, such as `Array.skins`.
type Arrays = Vec<(String, Vec<Script>)>;

pub struct RenderController {
    geometry_arrays: Arrays,
    texture_arrays: Arrays,
    material_arrays: Arrays,
    geometry: Option<Script>,
    textures: Vec<Script>,
    /// Patterns for the names of bones, from low to high priority, and their materials.
    materials: Vec<(String, Script)>,
    /// `color` and `overlay_color`.
    tints: [Option<[Script; 4]>; 2],
}

impl Default for RenderController {
    fn default() -> Self {
        Self {
            geometry_arrays: Vec::new(),
            texture_arrays: Vec::new(),
            material_arrays: Vec::new(),
            geometry: Some(Script::compile("Geometry.default")),
            textures: vec![Script::compile("Texture.default")],
            materials: vec![("*".to_owned(), Script::compile("Material.default"))],
            tints: [None, None],
        }
    }
}

fn parse_arrays(value: &Value, kind: &str) -> Arrays {
    let arrays = value.field("arrays").and_then(|a| a.get_object(kind)).into_iter().flatten();
    let scripts = |list: &Value| list.as_array().into_iter().flatten().filter_map(Script::from_json).collect();
    arrays.map(|(name, list)| (name.clone(), scripts(list))).collect()
}

/// The entity that the scripts are about. They work on copies of its variables and random numbers.
pub struct Subject<'a> {
    pub session: &'a Session,
    pub name: &'a str,
    pub properties: &'a Compound,
    pub position: [f32; 3],
    pub variables: Variables,
    pub random: JavaRandom,
}

impl Subject<'_> {
    pub fn context<'a>(&'a mut self, globals: &'a Globals) -> Context<'a> {
        let Self { session, name, properties, position, variables, random } = self;
        let mut context = Context::new(session, name, properties, *position, variables, random);
        context.globals = Some(globals);
        context
    }

    fn with_arrays(&mut self, globals: &Globals, arrays: &Arrays) -> Globals {
        let mut res = globals.clone();
        for (name, scripts) in arrays {
            let values = scripts.iter().map(|s| s.eval(&mut self.context(globals))).collect();
            res.set(name, MolangValue::Array(Arc::new(values)));
        }
        res
    }
}

impl RenderController {
    pub fn parse(value: &Value) -> Self {
        let materials = value.get_array("materials").into_iter().flatten().filter_map(Value::as_object).flatten();
        let mut materials: Vec<(String, Script)> =
            materials.filter_map(|(bones, m)| Some((bones.clone(), Script::from_json(m)?))).collect();
        if materials.is_empty() {
            materials = Self::default().materials;
        }
        let tint = |key: &str| {
            let color = value.field(key)?;
            let channel = |name| color.field(name).and_then(Script::from_json);
            Some(["r", "g", "b", "a"].map(|c| channel(c).unwrap_or_else(|| Script::constant(1.0.into()))))
        };
        let textures = value.get_array("textures").into_iter().flatten();
        Self {
            geometry_arrays: parse_arrays(value, "geometries"),
            texture_arrays: parse_arrays(value, "textures"),
            material_arrays: parse_arrays(value, "materials"),
            geometry: value.field("geometry").and_then(Script::from_json),
            textures: textures.filter_map(Script::from_json).collect(),
            materials,
            tints: [tint("color"), tint("overlay_color")],
        }
    }

    /// The scripts see `globals` and the arrays of the controller.
    pub fn evaluate(&self, subject: &mut Subject, globals: &Globals) -> Option<Appearance> {
        let with_arrays = subject.with_arrays(globals, &self.geometry_arrays);
        let geometry = self.geometry.as_ref()?.text(&mut subject.context(&with_arrays));
        if geometry.is_empty() {
            return None;
        }
        let with_arrays = subject.with_arrays(globals, &self.texture_arrays);
        let textures = self.textures.iter().map(|t| t.text(&mut subject.context(&with_arrays)));
        let textures = textures.filter(|t| !t.is_empty()).collect();
        let with_arrays = subject.with_arrays(globals, &self.material_arrays);
        let material = |(bones, m): &(String, Script)| (bones.clone(), m.text(&mut subject.context(&with_arrays)));
        let materials = self.materials.iter().map(material).collect();
        let mut context = subject.context(globals);
        context.this = Some(1.0);
        let tints = self.tints.each_ref().map(|tint| match tint {
            Some(scripts) => {
                let [r, g, b, a] = scripts.each_ref().map(|s| s.number(&mut context));
                Color::rgba(r, g, b, a)
            }
            None => Color::WHITE,
        });
        Some(Appearance { geometry, textures, materials, tints })
    }
}

/// What a render controller decided.
#[derive(Debug, PartialEq)]
pub struct Appearance {
    pub geometry: String,
    pub textures: Vec<String>,
    /// Patterns for the names of bones and their materials. The last match counts.
    pub materials: Vec<(String, String)>,
    /// For the first texture and for the overlay.
    pub tints: [Color; 2],
}

/// Whether a name matches a pattern with `*` for any text, ignoring case.
pub fn matches_pattern(pattern: &str, name: &str) -> bool {
    let (pattern, name) = (pattern.to_lowercase(), name.to_lowercase());
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = name.strip_prefix(first) else { return false };
    let Some(last) = parts.next_back() else { return rest.is_empty() };
    for part in parts {
        let Some(index) = rest.find(part) else { return false };
        rest = &rest[index + part.len()..];
    }
    rest.ends_with(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nbt::Tag;
    use crate::options::AppOptions;
    use crate::pack::PackData;
    use crate::util::json::json;

    #[test]
    fn patterns() {
        assert!(matches_pattern("*", "body"));
        assert!(matches_pattern("Body", "body"));
        assert!(!matches_pattern("body", "body2"));
        assert!(matches_pattern("leg*", "leg0") && matches_pattern("*g0", "leg0") && matches_pattern("l*g*0", "leg0"));
        assert!(!matches_pattern("ab*ba", "aba"));
    }

    #[test]
    fn evaluates_arrays() {
        let controller = RenderController::parse(&json!({
            "arrays": {"textures": {"Array.skins": ["Texture.white", "Texture.brown"]}},
            "geometry": "Geometry.default",
            "materials": [{"*": "Material.default"}, {"saddle": "Material.saddle"}],
            "textures": ["Array.skins[query.variant]"],
            "color": {"r": 0.5, "a": "this"}
        }));
        let mut globals = Globals::default();
        for (name, value) in [
            ("geometry.default", "geometry.cow"),
            ("material.default", "entity"),
            ("material.saddle", "entity_alphatest"),
            ("texture.white", "w"),
            ("texture.brown", "b"),
        ] {
            globals.set(name, value.into());
        }
        let session = Session::new(Arc::new(PackData::empty(Arc::new(AppOptions::from_env()))), None);
        let mut properties = Compound::default();
        properties.insert("Variant", Tag::Int(1));
        let mut subject = Subject {
            session: &session,
            name: "a:b",
            properties: &properties,
            position: [0.0; 3],
            variables: Variables::default(),
            random: JavaRandom::new(0),
        };
        let appearance = controller.evaluate(&mut subject, &globals).expect("a geometry");
        assert_eq!(appearance.geometry, "geometry.cow");
        assert_eq!(appearance.textures, ["b"]);
        assert_eq!(appearance.materials[1], ("saddle".to_owned(), "entity_alphatest".to_owned()));
        assert_eq!(appearance.tints, [Color::rgba(0.5, 1.0, 1.0, 1.0), Color::WHITE]);
    }
}
