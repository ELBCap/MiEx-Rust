//! JSON, resource files and the libraries that mods find each other with.

use super::classfile::{MemberRef, Type};
use super::names;
use super::value::{Native, Ref, Value};
use super::vm::{Flow, Result, Signature, Vm};
use crate::util::json;
use std::rc::Rc;

const GSON: &str = "com/google/gson/";

impl Vm {
    // Files

    /// A file in the assets of one of the mods.
    pub fn asset(&self, id: &str) -> Option<Vec<u8>> {
        let (namespace, path) = id.split_once(':')?;
        self.class_path.file(&format!("assets/{namespace}/{path}"))
    }

    /// A stream or reader with the contents of a file.
    fn open_asset(&mut self, id: &str, class: &str) -> Option<Value> {
        let data = self.asset(id)?;
        let text = String::from_utf8_lossy(&data);
        Some(Value::Ref(self.create(class, Native::TextBuilder(text.into_owned()))))
    }

    /// The text that a reader or stream still has.
    fn read_all(&self, value: Value) -> Option<Rc<str>> {
        let object = value.object()?;
        match &self.object(object).native {
            Native::Text(text) => Some(text.clone()),
            Native::TextBuilder(text) => {
                let position = self.game_field(object, "position").int().max(0) as usize;
                text.get(position..).map(Rc::from)
            }
            // A reader around another one.
            _ => self.read_all(self.game_field(object, "argument0")),
        }
    }

    fn reader_method(&mut self, name: &str, this: Ref) -> Option<Value> {
        let text = self.read_all(Value::Ref(this))?;
        Some(match name {
            "readLine" => {
                // The place is remembered in the object with the text.
                let mut source = this;
                while let Some(inner) = self.game_field(source, "argument0").object() {
                    source = inner;
                }
                let line = text.lines().next().map(str::to_owned);
                let length = text.find('\n').map_or(text.len(), |i| i + 1);
                let position = self.game_field(source, "position").int();
                self.set_game_field(source, "position", Value::Int(position.saturating_add(length as i32)));
                line.map_or(Value::Null, |l| self.text(&l))
            }
            "lines" => {
                let lines = text.lines().map(|l| self.text(l)).collect();
                self.list(lines)
            }
            "close" => Value::Null,
            _ => return None,
        })
    }

    // JSON

    fn json_object(&mut self, value: &json::Value) -> Value {
        let (class, native) = match value {
            json::Value::Null => ("JsonNull", Native::None),
            json::Value::Bool(v) => ("JsonPrimitive", Native::Boxed((*v).into())),
            json::Value::Number(v) => ("JsonPrimitive", Native::Boxed(Value::Double(v.as_f64().unwrap_or(0.0)))),
            json::Value::String(v) => ("JsonPrimitive", Native::Text(v.as_str().into())),
            json::Value::Array(items) => {
                ("JsonArray", Native::List(items.iter().map(|i| self.json_object(i)).collect()))
            }
            json::Value::Object(entries) => {
                let entries: Vec<_> = entries.iter().map(|(k, v)| (self.text(k), self.json_object(v))).collect();
                ("JsonObject", Native::Map(self.table(entries)))
            }
        };
        Value::Ref(self.create(&format!("{GSON}{class}"), native))
    }

    fn parse_json(&mut self, source: Value) -> Result<Value> {
        let text = self.read_all(source).unwrap_or_default();
        match json::parse(&text) {
            Ok(value) => Ok(self.json_object(&value)),
            Err(_) => Err(self.throw("com/google/gson/JsonSyntaxException")),
        }
    }

    fn is_json(&self, value: Value) -> bool {
        value.object().is_some_and(|v| names::class(&self.object(v).class).starts_with("Json"))
    }

    fn json_field(&self, object: Value, name: Value) -> Option<Value> {
        match self.native(object) {
            Native::Map(entries) => entries.get(&self.key(name)),
            _ => None,
        }
    }

    /// The content of a JSON value as a type, for methods like `getAsInt`.
    fn json_as(&mut self, value: Value, name: &str) -> Option<Value> {
        let number = match self.native(value) {
            Native::Boxed(number) => *number,
            Native::Text(text) => Value::Double(text.parse().unwrap_or(0.0)),
            _ => Value::Int(0),
        };
        Some(match name {
            "getAsInt" | "getAsByte" | "getAsShort" => Value::Int(number.int()),
            "getAsLong" => Value::Long(number.long()),
            "getAsFloat" => Value::Float(number.float()),
            "getAsDouble" => Value::Double(number.double()),
            "getAsBoolean" => match self.native(value) {
                Native::Text(text) => (**text == *"true").into(),
                _ => (number.double() != 0.0).into(),
            },
            "getAsString" => {
                let text = match self.native(value) {
                    Native::Text(text) => text.to_string(),
                    Native::Boxed(Value::Double(v)) if v.fract() == 0.0 => format!("{}", *v as i64),
                    Native::Boxed(Value::Double(v)) => v.to_string(),
                    Native::Boxed(v) => (v.int() != 0).to_string(),
                    _ => return None,
                };
                self.text(&text)
            }
            "getAsJsonObject" | "getAsJsonArray" | "getAsJsonPrimitive" => value,
            _ => return None,
        })
    }

    fn json_method(&mut self, class: &str, name: &str, this: Ref, args: &[Value]) -> Option<Value> {
        let value = Value::Ref(this);
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        if name.starts_with("getAs") {
            // Objects have methods that also look for the value.
            let value = if args.is_empty() { value } else { self.json_field(value, arg(0)).unwrap_or_default() };
            return if value == Value::Null { Some(value) } else { self.json_as(value, name) };
        }
        let is_text = matches!(self.native(value), Native::Text(_));
        let is_bool = matches!(self.native(value), Native::Boxed(Value::Int(_)));
        Some(match name {
            "isJsonObject" => (class == "JsonObject").into(),
            "isJsonArray" => (class == "JsonArray").into(),
            "isJsonPrimitive" => (class == "JsonPrimitive").into(),
            "isJsonNull" => (class == "JsonNull").into(),
            "isString" => is_text.into(),
            "isBoolean" => is_bool.into(),
            "isNumber" => (class == "JsonPrimitive" && !is_text && !is_bool).into(),
            "has" => self.json_field(value, arg(0)).is_some().into(),
            "deepCopy" => value,
            _ => return None,
        })
    }

    /// Creates an object of a class from JSON with the functions that were registered for it.
    fn from_json(&mut self, gson: Value, source: Value, class: Value) -> Result<Value> {
        let source = if self.is_json(source) { source } else { self.parse_json(source)? };
        let name = match self.native(class) {
            Native::Class(name) => name.clone(),
            _ => return Ok(source),
        };
        if source == Value::Null || matches!(source.object(), Some(s) if self.object(s).class.ends_with("JsonNull")) {
            return Ok(Value::Null);
        }
        let adapters = gson.object().map_or(Value::Null, |g| self.game_field(g, "adapters"));
        if let Native::Map(adapters) = self.native(adapters) {
            if let Some(adapter) = adapters.get(&self.key(class)).and_then(Value::object) {
                let arguments = [source, class, gson];
                return match self.call_named(adapter, "deserialize", &arguments) {
                    Some(result) => result,
                    None => self.call_function(Value::Ref(adapter), &arguments),
                };
            }
        }
        if let Type::Array(item) = Type::parse(&name) {
            let item = match Type::parse(item) {
                Type::Class(class) => class.to_owned(),
                _ => item.to_owned(),
            };
            let class = Value::Ref(self.class_object(&item));
            let mut items = Vec::new();
            for element in self.items(source) {
                items.push(self.from_json(gson, element, class)?);
            }
            return Ok(Value::Ref(self.create(&name, Native::Array(items))));
        }
        Ok(match names::class(&name) {
            "JsonObject" | "JsonElement" | "JsonArray" | "JsonPrimitive" => source,
            "String" => self.json_as(source, "getAsString").unwrap_or_default(),
            "Double" | "Number" => self.json_boxed(source, "getAsDouble", b'D'),
            "Float" => self.json_boxed(source, "getAsFloat", b'F'),
            "Integer" => self.json_boxed(source, "getAsInt", b'I'),
            "Boolean" => self.json_boxed(source, "getAsBoolean", b'Z'),
            "D" => self.json_as(source, "getAsDouble").unwrap_or_default(),
            "F" => self.json_as(source, "getAsFloat").unwrap_or_default(),
            "I" => self.json_as(source, "getAsInt").unwrap_or_default(),
            _ => Value::Null,
        })
    }

    fn json_boxed(&mut self, value: Value, name: &str, letter: u8) -> Value {
        let number = self.json_as(value, name).unwrap_or_default();
        self.boxed(number, letter)
    }

    /// The helper class of the game for JSON.
    fn json_helper(&mut self, name: &str, args: &[Value]) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        if name == "fromJson" {
            return self.from_json(arg(0), arg(1), arg(2)).map(Some);
        }
        if name == "getAsObject" {
            // The last two arguments are what reads it and its class.
            let [context, class] = args.last_chunk().copied().unwrap_or_default();
            return match self.json_field(arg(0), arg(1)) {
                Some(value) => self.from_json(context, value, class).map(Some),
                None => Ok(Some(if args.len() > 4 { arg(2) } else { Value::Null })),
            };
        }
        if name == "parse" || name == "parseArray" {
            return self.parse_json(arg(0)).map(Some);
        }
        if name == "isValidNode" {
            return Ok(Some(self.json_field(arg(0), arg(1)).is_some().into()));
        }
        if let Some(kind) = name.strip_prefix("convertTo") {
            return Ok(self.json_as(arg(0), &format!("getAs{kind}")));
        }
        if !name.starts_with("getAs") {
            return Ok(None);
        }
        match self.json_field(arg(0), arg(1)) {
            Some(value) => Ok(self.json_as(value, name)),
            None if args.len() > 2 => Ok(Some(arg(2))),
            None => Err(self.throw("com/google/gson/JsonSyntaxException")),
        }
    }

    // Classes that are only known by their name

    fn new_instance(&mut self, class: &str) -> Result<Value> {
        let member = MemberRef { owner: class.into(), name: "<init>".into(), descriptor: "()V".into() };
        self.instantiate(&member, Vec::new())
    }

    /// The implementations of an interface that the mods declare.
    fn services(&mut self, interface: &str) -> Result<Vec<Value>> {
        let name = format!("META-INF/services/{}", interface.replace('/', "."));
        let mut res = Vec::new();
        for data in self.class_path.files(&name).collect::<Vec<_>>() {
            for line in String::from_utf8_lossy(&data).lines() {
                let class = line.split('#').next().unwrap_or_default().trim().replace('.', "/");
                if self.class_id(&class).is_some() {
                    match self.new_instance(&class) {
                        Ok(service) => res.push(service),
                        Err(Flow::Stopped) => return Err(Flow::Stopped),
                        Err(Flow::Thrown(_)) => {}
                    }
                }
            }
        }
        Ok(res)
    }

    fn class_name(&self, value: Value) -> Option<Rc<str>> {
        match self.native(value) {
            Native::Class(name) => Some(name.clone()),
            _ => None,
        }
    }

    pub(super) fn library_static(
        &mut self,
        class: &str,
        name: &str,
        signature: &Signature,
        args: &[Value],
    ) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        Ok(Some(match (class, name) {
            ("GsonHelper", _) => return self.json_helper(name, args),
            ("JsonParser", "parseReader" | "parseString") => self.parse_json(arg(0))?,
            ("IOUtils", "toString") => {
                let text = self.read_all(arg(0)).unwrap_or_default();
                self.text(&text)
            }
            ("ServiceLoader", "load") => {
                let Some(interface) = self.class_name(arg(0)) else { return Ok(None) };
                let services = self.services(&interface)?;
                self.list(services)
            }
            ("Class", "forName") => {
                let name = self.as_text(arg(0)).unwrap_or_default().replace('.', "/");
                if self.class_id(&name).is_none() {
                    return Err(self.throw("java/lang/ClassNotFoundException"));
                }
                Value::Ref(self.class_object(&name))
            }
            ("FluidStackHooks", "getStillTexture" | "getFlowingTexture") => {
                self.new_sprite("minecraft:block/water_still")
            }
            ("FluidStackHooks", "getColor") => Value::Int(super::game::WATER_COLOR),
            ("Platform", "isModLoaded") => self.has_mod(arg(0)).into(),
            ("Platform", "isFabric") => (!self.class_path.is_forge()).into(),
            ("Platform", "getEnvironment" | "getEnv") | ("FMLEnvironment", _) => self.client_constant(signature),
            _ => return Ok(None),
        }))
    }

    fn client_constant(&mut self, signature: &Signature) -> Value {
        let value = self.placeholder(signature.result());
        let name = self.text("CLIENT");
        if let Some(object) = value.object() {
            self.set_game_field(object, "name", name);
        }
        value
    }

    fn has_mod(&self, name: Value) -> bool {
        self.as_text(name).is_some_and(|name| self.class_path.has_mod(&name))
    }

    pub(super) fn library_method(
        &mut self,
        class: &str,
        name: &str,
        signature: &Signature,
        this: Ref,
        args: &[Value],
    ) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        if class.starts_with("Json") && class != "JsonParser" {
            return Ok(self.json_method(class, name, this, args));
        }
        if class.ends_with("Reader") || class.ends_with("InputStream") {
            return Ok(self.reader_method(name, this));
        }
        Ok(Some(match (class, name) {
            ("JsonParser", "parse") => self.parse_json(arg(0))?,
            ("GsonBuilder", "registerTypeAdapter" | "registerTypeHierarchyAdapter") => {
                let entry = (self.key(arg(0)), (arg(0), arg(1)));
                let adapters = self.game_field(this, "adapters").object();
                let adapters =
                    adapters.unwrap_or_else(|| self.create("java/util/HashMap", Native::Map(Default::default())));
                self.set_game_field(this, "adapters", Value::Ref(adapters));
                if let Native::Map(adapters) = &mut self.object_mut(adapters).native {
                    adapters.insert(entry.0, entry.1);
                }
                Value::Ref(this)
            }
            ("GsonBuilder", "create") => {
                let gson = self.create("com/google/gson/Gson", Native::None);
                let adapters = self.game_field(this, "adapters");
                self.set_game_field(gson, "adapters", adapters);
                Value::Ref(gson)
            }
            // The object itself is given to functions as the context.
            ("Gson", "fromJson" | "deserialize") => self.from_json(Value::Ref(this), arg(0), arg(1))?,
            (_, "getResource" | "getResourceOrThrow") if signature.parameters.len() == 1 => {
                let Some(id) = self.id_text(arg(0)) else { return Ok(None) };
                let found = self.asset(&id).is_some().then(|| {
                    let resource = self.create("net/minecraft/server/packs/resources/Resource", Native::None);
                    let id = self.new_id(&id);
                    self.set_game_field(resource, "id", id);
                    Value::Ref(resource)
                });
                match (name, found) {
                    ("getResource", found) => Value::Ref(self.create("java/util/Optional", Native::Optional(found))),
                    (_, Some(found)) => found,
                    (_, None) => return Err(self.throw("java/io/FileNotFoundException")),
                }
            }
            ("Resource", "open" | "openAsReader") => {
                let Some(id) = self.id_text(self.game_field(this, "id")) else { return Ok(None) };
                let class = if name == "open" { "java/io/InputStream" } else { "java/io/BufferedReader" };
                return Ok(self.open_asset(&id, class));
            }
            ("FabricLoader" | "ModList", "isModLoaded" | "isLoaded") => self.has_mod(arg(0)).into(),
            ("FabricLoader", "getModContainer") => {
                let container = self.has_mod(arg(0)).then(|| self.singleton("net/fabricmc/loader/api/ModContainer"));
                Value::Ref(self.create("java/util/Optional", Native::Optional(container.map(Value::Ref))))
            }
            ("FabricLoader", "getEnvironmentType") => self.client_constant(signature),
            ("Constructor", "newInstance") => {
                let Some(class) = self.class_name(self.game_field(this, "class")) else { return Ok(None) };
                self.new_instance(&class)?
            }
            ("Class", "getDeclaredConstructor" | "getConstructor") => {
                let constructor = self.create("java/lang/reflect/Constructor", Native::None);
                self.set_game_field(constructor, "class", Value::Ref(this));
                Value::Ref(constructor)
            }
            // Models are drawn through the most general of their methods.
            (_, "renderToBuffer") if super::vanilla::extends(class, "Model") => {
                let mut arguments = args.to_vec();
                if arguments.len() == 4 {
                    arguments.push(Value::Int(-1));
                    self.call_named(this, name, &arguments).transpose()?;
                } else if let Some(root) = self.call_named(this, "root", &[]) {
                    if let Some(root) = root?.object() {
                        self.shapes_method("ModelPart", "render", signature, root, &arguments)?;
                    }
                }
                Value::Null
            }
            _ => return Ok(None),
        }))
    }
}
