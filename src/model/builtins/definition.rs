//! Reads the files in the `builtins` folders of the packs.

use super::part::Part;
use crate::expression::{Code, Env, Error, Position, Program, Scope, SyntaxError};
use crate::model::Model;
use crate::nbt::Compound;
use crate::pack::PackData;
use crate::session::Session;
use crate::util::json::{self, JsonExt, Object, ObjectExt, Value};
use crate::util::{files, intern, log, with_namespace};
use rustc_hash::FxHashMap;
use std::cell::Cell;
use std::sync::Arc;

/// How deeply definitions can include each other.
const MAX_INCLUDE_DEPTH: u32 = 16;

/// The definitions of one kind by the names they apply to, with the index of their pack.
pub(super) type Definitions<T> = FxHashMap<String, (Arc<T>, usize)>;

/// Loads all files in `builtins/<namespace>/<kind>`. The key `names` of a file lists what it
/// defines. Packs with a higher priority replace the definitions of others.
pub(super) fn load_all<T>(
    data: &PackData,
    kind: &str,
    names: &str,
    compile: impl Fn(&Object) -> Result<T, SyntaxError>,
) -> Definitions<T> {
    let mut res = Definitions::default();
    let source = Source { data, kind, names };
    for (pack_index, pack) in data.packs.iter().enumerate().rev() {
        for namespace in files::folders(&pack.info().folder.join("builtins")) {
            for (path, file) in files::walk(&namespace.path.join(kind), &["json"]) {
                let name = format!("{}:{path}", namespace.name);
                let Some((object, _)) = source.read(&name, pack_index, 0) else { continue };
                match compile(&object) {
                    Ok(definition) => {
                        let definition = Arc::new(definition);
                        let names = object.get_array(names).into_iter().flatten().filter_map(Value::text);
                        res.extend(names.map(|name| (name, (definition.clone(), pack_index))));
                    }
                    Err(e) => log::warn(format_args!("Skipped {}: {e}", file.display())),
                }
            }
        }
    }
    res
}

struct Source<'a> {
    data: &'a PackData,
    kind: &'a str,
    names: &'a str,
}

impl Source<'_> {
    /// Reads a definition from the first pack that has it, starting at `first_pack`, and combines
    /// it with what it includes. Also returns the index of that pack.
    fn read(&self, name: &str, first_pack: usize, depth: u32) -> Option<(Object, usize)> {
        let (namespace, path) = name.split_once(':')?;
        let relative = format!("builtins/{namespace}/{}/{path}.json", self.kind);
        let (pack_index, file) = self.data.packs.iter().enumerate().skip(first_pack).find_map(|(i, pack)| {
            Some((i, pack.info().folder.join(&relative))).filter(|(_, file)| file.is_file())
        })?;
        let Value::Object(mut own) = json::read_optional(&file)? else {
            log::warn(format_args!("{} has to contain an object", file.display()));
            return None;
        };
        if depth >= MAX_INCLUDE_DEPTH {
            log::warn(format_args!("The definition {name} includes itself"));
            return None;
        }
        let mut res = Object::new();
        let mut included_names = Vec::new();
        for include in own.get_array("include").into_iter().flatten().filter_map(Value::text) {
            let include = with_namespace(&include);
            // Including itself means extending what a pack below defines.
            let first_pack = if include.eq_ignore_ascii_case(name) { pack_index + 1 } else { 0 };
            let Some((mut included, _)) = self.read(&include, first_pack, depth + 1) else { continue };
            if let Some(Value::Array(names)) = included.remove(self.names) {
                included_names.extend(names);
            }
            for flag in ["isLocationDependent", "isAnimated"] {
                if res.get_bool(flag) == Some(true) {
                    included.insert(flag.to_owned(), Value::Bool(true));
                }
            }
            merge(&mut res, included);
        }
        let names = match own.remove(self.names) {
            Some(Value::Array(names)) => names.iter().filter_map(|n| Some(with_namespace(&n.text()?).into())).collect(),
            _ => included_names,
        };
        own.remove("include");
        merge(&mut res, own);
        res.insert(self.names.to_owned(), Value::Array(names));
        Some((res, pack_index))
    }
}

/// Adds the settings of `other`, which take precedence.
fn merge(target: &mut Object, other: Object) {
    for (key, value) in other {
        match (target.get_mut(&key), key.as_str(), value) {
            (Some(Value::Array(handlers)), "handler", value) => handlers.push(value),
            (None, "handler", value) => {
                target.insert(key, Value::Array(vec![value]));
            }
            (Some(Value::Object(old)), "generators" | "functions", Value::Object(new)) => old.extend(new),
            (Some(Value::Object(old)), location, Value::Object(new)) if super::Location::from_name(location).is_some() => {
                merge(old, new);
            }
            (_, location, Value::Object(new)) if super::Location::from_name(location).is_some() => {
                let mut object = Object::new();
                merge(&mut object, new);
                target.insert(key, Value::Object(object));
            }
            (_, _, value) => {
                target.insert(key, value);
            }
        }
    }
}

/// What the code of a definition can refer to while it is compiled.
pub(super) struct Compiler {
    pub scope: Scope,
    generators: Vec<String>,
    /// Whether something in the definition can depend on the position of a block.
    pub uses_location: bool,
}

impl Compiler {
    pub fn code(&mut self, value: &Value) -> Result<Code, SyntaxError> {
        let code = Code::from_json(value, &mut self.scope)?;
        self.uses_location |= code.uses_location();
        Ok(code)
    }

    pub fn optional(&mut self, data: &Object, key: &str) -> Result<Option<Code>, SyntaxError> {
        data.field(key).map(|value| self.code(value)).transpose()
    }

    /// The codes of an array, or none if it does not exist.
    pub fn list(&mut self, data: &Object, key: &str) -> Result<Vec<Code>, SyntaxError> {
        data.get_array(key).into_iter().flatten().map(|value| self.code(value)).collect()
    }

    /// The index of a generator that the definition itself contains.
    pub fn generator(&self, name: &str) -> Option<usize> {
        self.generators.iter().position(|g| g == name)
    }
}

/// A compiled description of how to build a model.
pub struct Definition {
    program: Program,
    root: Part,
    generators: Vec<Part>,
    pub default_texture: &'static str,
    /// The definition is only for versions of the game that have this texture.
    pub required_texture: Option<String>,
    pub double_sided: bool,
    pub uses_location: bool,
}

/// What a model is built for.
#[derive(Clone, Copy)]
pub(super) struct Subject<'a> {
    pub name: &'a str,
    pub properties: &'a Compound,
    pub position: Position,
    pub time: f32,
    pub pitch: f32,
    pub yaw: f32,
}

impl<'a> Subject<'a> {
    pub fn new(name: &'a str, properties: &'a Compound) -> Self {
        Self { name, properties, position: Position::default(), time: 0.0, pitch: 0.0, yaw: 0.0 }
    }
}

impl Definition {
    pub(super) fn compile(data: &Object) -> Result<Self, SyntaxError> {
        Self::compile_with(data, []).map(|(definition, [])| definition)
    }

    /// Also compiles some values of the definition that are not part of the model.
    pub(super) fn compile_with<const N: usize>(
        data: &Object,
        extra: [&str; N],
    ) -> Result<(Self, [Option<Code>; N]), SyntaxError> {
        let functions = data.get_object("functions");
        let generators = data.get_object("generators");
        let mut compiler = Compiler {
            scope: Scope::new(functions.into_iter().flat_map(|f| f.keys().cloned())),
            generators: generators.into_iter().flat_map(|g| g.keys().cloned()).collect(),
            uses_location: false,
        };
        let mut compile_function = |code: &Value| match code {
            Value::Array(lines) => {
                let lines: Vec<_> = lines.iter().filter_map(Value::text).collect();
                compiler.code(&lines.join(";").into())
            }
            code => compiler.code(code),
        };
        let functions = functions.into_iter().flat_map(|f| f.values()).map(&mut compile_function).collect::<Result<_, _>>()?;
        let generators =
            generators.into_iter().flat_map(|g| g.values()).map(|g| Part::compile(g, &mut compiler)).collect::<Result<_, _>>()?;
        let root = match data.field("handler") {
            Some(handler) => Part::compile(handler, &mut compiler)?,
            None => Part::default(),
        };
        let mut codes = [const { None }; N];
        for (code, key) in codes.iter_mut().zip(extra) {
            *code = compiler.optional(data, key)?;
        }
        let default_texture = data.get_text("defaultTexture").filter(|t| !t.is_empty()).map(|t| with_namespace(&t));
        let definition = Self {
            program: Program { functions, variables: compiler.scope.variable_count() },
            root,
            generators,
            default_texture: default_texture.map_or("", |t| intern::intern_str(&t)),
            required_texture: data.get_text("requiredTexture"),
            double_sided: data.get_bool("doubleSided").unwrap_or(false),
            uses_location: compiler.uses_location,
        };
        Ok((definition, codes))
    }

    pub(super) fn generator(&self, index: usize) -> &Part {
        &self.generators[index]
    }

    pub(super) fn env<'a>(&'a self, session: &'a Session, subject: Subject<'a>) -> Env<'a> {
        let mut env = Env::new(session, &self.program, subject.name, subject.properties);
        env.position = subject.position;
        env.time = subject.time;
        env.pitch = subject.pitch;
        env.yaw = subject.yaw;
        env
    }

    /// Adds the faces to `model`. If something fails, the faces up to that point are kept.
    /// Returns whether the result depends on where the subject is.
    pub(super) fn build(&self, session: &Session, subject: Subject, model: &mut Model) -> bool {
        let mut env = self.env(session, subject);
        if let Err(e) = self.build_nested(&mut env, model) {
            log::error_once(format_args!("Could not build the whole model of {}: {e}", subject.name));
        }
        env.used_location
    }

    fn build_nested<'a>(&'a self, env: &mut Env<'a>, model: &mut Model) -> Result<(), Error> {
        /// How deeply the models of blocks, items and entities can contain each other.
        const MAX_DEPTH: u32 = 16;
        thread_local!(static DEPTH: Cell<u32> = const { Cell::new(0) });
        if DEPTH.get() >= MAX_DEPTH {
            return Err("the model contains itself".into());
        }
        DEPTH.set(DEPTH.get() + 1);
        let res = self.root.build(self, env, model);
        DEPTH.set(DEPTH.get() - 1);
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Direction;
    use crate::options::AppOptions;
    use crate::nbt::Tag;
    use crate::util::json::{self, json};
    use crate::util::progress::Progress;
    use std::path::Path;

    fn build(data: Value, properties: &Compound) -> Model {
        let packs = PackData::load(Arc::new(AppOptions::from_env()), Vec::new(), &Progress::default());
        let session = Session::new(Arc::new(packs), None);
        let definition = Definition::compile(data.as_object().unwrap()).unwrap();
        let mut model = Model::new("test", false);
        definition.build(&session, Subject::new("minecraft:test", properties), &mut model);
        model
    }

    #[test]
    fn builds_elements_in_loops() {
        let data = json!({
            "functions": { "double": ["value = arg0 * 2", "value"] },
            "handler": {
                "loopInit": "i = 0", "loopCondition": "i < 3", "loopIncrement": "i += 1",
                "textures": { "side": "'minecraft:block/' + thisBlock.state.kind" },
                "elements": [{
                    "from": ["i"], "to": ["double(i) + 1", 2], "texture": "'side'",
                    "faces": { "up": { "uv": [0, 0, 16, 16], "tintcolor": "[1, 0.5, 0]" }, "north": {} }
                }],
                "transform": [{ "translate": [0, 1, 0] }, { "scale": [2], "pivot": [0] }]
            }
        });
        let model = build(data, &Compound::from_iter([("kind", "stone")]));
        assert_eq!(model.faces.len(), 6);
        assert_eq!(model.texture(model.faces[0].texture), "minecraft:block/stone");
        assert_eq!(model.faces[0].color, Some([1.0, 0.5, 0.0]));
        assert_eq!(model.faces[4].points[1], [10.0, 6.0, 4.0]);
    }

    #[test]
    fn own_generators_have_their_own_variables() {
        let element = json!([{ "from": [0], "to": ["size"], "texture": "'a'", "faces": { "up": {} } }]);
        let data = json!({
            "generators": { "cube": { "variables": "size = size + other", "elements": element } },
            "handler": [
                { "variables": ["size = 3", "other = null"] },
                { "generators": { "type": "cube", "args": { "size": "size + 1", "other": 2 } } },
                { "elements": element }
            ]
        });
        let model = build(data, &Compound::new());
        let heights: Vec<_> = model.faces.iter().map(|f| f.points[0][1]).collect();
        assert_eq!(heights, [6.0, 3.0]);
    }

    #[test]
    fn builds_meshes() {
        let mesh = json!({
            "texture": "mod:block/a", "color": [1, 0.5, 0],
            "points": [0, 0, 8, 16, 0, 8, 16, 16, 8, 0, 16, 8, 1, 2],
            "uvs": [0, 16, 16, 16, 16, 0, 0, 0],
        });
        let mirror = json!([-1, 0, 0, 16, 0, 1, 0, 0, 0, 0, 1, 4, 0, 0, 0, 1]);
        let data = json!({ "handler": [{ "meshes": [mesh] }, { "meshes": [mesh], "transform": { "matrix": mirror } }] });
        let model = build(data, &Compound::new());
        assert_eq!(model.faces.len(), 2);
        assert_eq!(model.texture(model.faces[0].texture), "mod:block/a");
        assert_eq!(model.faces[0].color, Some([1.0, 0.5, 0.0]));
        assert_eq!(model.faces[0].uvs[0], [0.0, 0.0]);
        // Mirrored faces still face the same way.
        for (face, z) in model.faces.iter().zip([8.0, 12.0]) {
            assert_eq!(face.direction, Direction::South);
            assert_eq!(face.points[2][2], z);
        }
    }

    #[test]
    fn pots_show_their_sherds() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/default_data/base_resource_pack/builtins/minecraft");
        let data = json::read(&Path::new(folder).join("blockstates/decorated_pot.json")).unwrap();
        let mut properties = Compound::from_iter([("facing", "north")]);
        let sherds = ["minecraft:brick", "minecraft:angler_pottery_sherd"].map(|name| Tag::String(name.into()));
        properties.insert("sherds", Tag::List(sherds.to_vec()));
        let model = build(data, &properties);
        let side = |direction| {
            let face = model.faces.iter().rfind(|face| face.direction == direction).unwrap();
            model.texture(face.texture).to_owned()
        };
        assert_eq!(side(Direction::North), "minecraft:entity/decorated_pot/decorated_pot_side");
        assert_eq!(side(Direction::West), "minecraft:entity/decorated_pot/angler_pottery_pattern");
        assert_eq!(side(Direction::East), "minecraft:entity/decorated_pot/decorated_pot_side");
    }

    #[test]
    fn keeps_what_works() {
        let element = json!([{ "from": [0], "to": [1], "texture": "'a'" }]);
        let endless = json!({ "loopCondition": true, "elements": element });
        let data = json!({ "handler": [{ "elements": element }, { "condition": "1 / 0" }, { "elements": element }] });
        assert_eq!(build(data, &Compound::new()).faces.len(), 6);
        assert!(!build(json!({ "handler": endless }), &Compound::new()).faces.is_empty());
        assert!(Definition::compile(json!({ "handler": { "condition": "(" } }).as_object().unwrap()).is_err());
    }

    #[test]
    fn combines_included_definitions() {
        let object = |value: Value| value.as_object().unwrap().clone();
        let mut target = Object::new();
        merge(&mut target, object(json!({ "handler": 1, "functions": { "a": "1", "b": "1" }, "head": { "handler": 1 } })));
        merge(&mut target, object(json!({ "handler": 2, "functions": { "b": "2" }, "head": { "handler": 2 }, "body": 0 })));
        assert_eq!(
            Value::Object(target),
            json!({ "handler": [1, 2], "functions": { "a": "1", "b": "2" }, "head": { "handler": [1, 2] }, "body": 0 })
        );
    }

    #[test]
    fn knows_what_depends_on_the_location() {
        let uses_location = |code: &str| {
            let data = json!({ "handler": { "condition": code } });
            Definition::compile(data.as_object().unwrap()).unwrap().uses_location
        };
        assert!(uses_location("thisBlock.x > 0"));
        assert!(uses_location("Block.getBlockRelative(0, 1, 0).name == 'a'"));
        assert!(!uses_location("thisBlock.state.x > 0 && Math.max(1, 2) > 1"));
    }
}
