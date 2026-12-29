//! Stands in for the game: registries, blocks and their states, and everything that programs need
//! to get to the renderers of their blocks.

use super::classfile::{MemberRef, Type};
use super::joml;
use super::names;
use super::shapes::Drawing;
use super::value::{Native, Ref, Value};
use super::vanilla::{self, PropertyKind};
use super::vm::{Result, Signature, Vm};
use rustc_hash::FxHashMap;
use std::rc::Rc;

pub struct Property {
    pub name: Rc<str>,
    /// The names in files and the objects.
    pub values: Vec<(Rc<str>, Value)>,
}

pub struct State {
    pub block: Ref,
    /// The properties and the numbers of their values.
    pub values: Vec<(Ref, usize)>,
}

/// A constant of an enumeration of the game. Its other data is in the fields.
pub struct Variant {
    /// The name in files.
    pub name: &'static str,
}

/// Something that is registered later.
pub struct Holder {
    pub registry: Rc<str>,
    pub id: Rc<str>,
    supplier: Value,
    arguments: Vec<Value>,
    value: Option<Value>,
}

pub struct DeferredRegister {
    registry: Rc<str>,
    namespace: Rc<str>,
    entries: Vec<Ref>,
}

#[derive(Default)]
pub struct Game {
    /// What was registered, by the name of the registry and its own name.
    objects: FxHashMap<(Rc<str>, Rc<str>), Value>,
    ids: FxHashMap<Ref, Rc<str>>,
    /// The properties of each block.
    definitions: FxHashMap<Ref, Vec<Ref>>,
    states: FxHashMap<(Ref, Vec<(Ref, usize)>), Ref>,
    variants: FxHashMap<Box<str>, Vec<Value>>,
    properties: FxHashMap<&'static str, Value>,
    singletons: FxHashMap<Box<str>, Ref>,
    /// The block that is drawn. The world consists only of it.
    pub scene: Option<Scene>,
    /// The types of block entities (or what supplies them) with what creates their renderers.
    pub renderers: Vec<(Value, Value)>,
    /// What waits for an event, by the class of the event.
    pub listeners: Vec<Value>,
    pub deferred_registers: Vec<Ref>,
    /// The mod that is running.
    pub namespace: Rc<str>,
}

#[derive(Clone, Copy)]
pub struct Scene {
    pub state: Value,
    pub entity: Value,
}

/// The registries whose contents matter.
pub const BLOCK: &str = "block";
pub const BLOCK_ENTITY_TYPE: &str = "block_entity_type";

pub fn direction_step(direction: i32) -> [i32; 3] {
    match direction {
        0 => [0, -1, 0],
        1 => [0, 1, 0],
        2 => [0, 0, -1],
        3 => [0, 0, 1],
        4 => [-1, 0, 0],
        5 => [1, 0, 0],
        _ => [0; 3],
    }
}

/// The colors of dyes by their numbers.
const DYES: [i32; 16] = [
    0xf9_ff_fe, 0xf9_80_1d, 0xc7_4e_bd, 0x3a_b3_da, 0xfe_d8_3d, 0x80_c7_1f, 0xf3_8b_aa, 0x47_4f_52, 0x9d_9d_97,
    0x16_9c_9c, 0x89_32_b8, 0x3c_44_aa, 0x83_54_32, 0x5e_7c_16, 0xb0_2e_26, 0x1d_1d_21,
];
/// The color of water in most places.
pub const WATER_COLOR: i32 = 0x3f_76_e4;
/// Clockwise from the south, like in the game.
const HORIZONTAL: [i32; 4] = [3, 4, 2, 5];

fn split_id(id: &str) -> (&str, &str) {
    id.split_once(':').unwrap_or(("minecraft", id))
}

impl DeferredRegister {
    pub fn entries(&self) -> &[Ref] {
        &self.entries
    }
}

impl Vm {
    // Names

    pub fn new_id(&mut self, id: &str) -> Value {
        let (namespace, path) = split_id(id);
        Value::Ref(self.create("net/minecraft/resources/ResourceLocation", Native::Id(namespace.into(), path.into())))
    }

    /// The full name in an identifier, a key or a text.
    pub fn id_text(&self, value: Value) -> Option<Rc<str>> {
        match self.native(value) {
            Native::Id(namespace, path) => Some(format!("{namespace}:{path}").into()),
            Native::Text(text) if text.contains(':') => Some(text.clone()),
            Native::Text(text) => Some(format!("minecraft:{text}").into()),
            Native::Holder(holder) => Some(holder.id.clone()),
            _ => {
                let object = value.object()?;
                let location = self.game_field(object, "location");
                if location == Value::Null {
                    None
                } else {
                    self.id_text(location)
                }
            }
        }
    }

    fn id_static(&mut self, name: &str, args: &[Value]) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        let texts: Vec<Rc<str>> = args.iter().filter_map(|a| self.as_text(*a)).collect();
        Ok(Some(match (name, &texts[..]) {
            ("isValidPath" | "isValidNamespace" | "isValidResourceLocation", _) => Value::Int(1),
            ("withDefaultNamespace", [path]) => self.new_id(&format!("minecraft:{path}")),
            (_, [namespace, path]) => self.new_id(&format!("{namespace}:{path}")),
            ("bySeparator" | "tryBySeparator", [text]) => {
                let separator = char::from_u32(arg(1).int() as u32).unwrap_or(':');
                self.new_id(&text.replacen(separator, ":", 1))
            }
            (_, [text]) => self.new_id(text),
            _ => return Ok(None),
        }))
    }

    fn id_method(&mut self, name: &str, this: Ref, args: &[Value]) -> Result<Option<Value>> {
        let Native::Id(namespace, path) = &self.object(this).native else { return Ok(None) };
        let (namespace, path) = (namespace.clone(), path.clone());
        let argument = args.first().copied().unwrap_or_default();
        let text = self.as_text(argument).unwrap_or_default();
        Ok(Some(match name {
            "getNamespace" => self.text(&namespace),
            "getPath" => self.text(&path),
            "withPath" if self.as_text(argument).is_some() => self.new_id(&format!("{namespace}:{text}")),
            "withPath" => {
                let old = self.text(&path);
                let new = self.call_function(argument, &[old])?;
                let new = self.as_text(new).unwrap_or(path);
                self.new_id(&format!("{namespace}:{new}"))
            }
            "withPrefix" => self.new_id(&format!("{namespace}:{text}{path}")),
            "withSuffix" => self.new_id(&format!("{namespace}:{path}{text}")),
            "toLanguageKey" if args.is_empty() => self.text(&format!("{namespace}.{path}")),
            "toLanguageKey" => self.text(&format!("{text}.{namespace}.{path}")),
            "toDebugFileName" => self.text(&format!("{namespace}_{path}")),
            "compareTo" => {
                let other = self.id_text(argument).unwrap_or_default();
                Value::Int((*format!("{namespace}:{path}")).cmp(&*other) as i32)
            }
            _ => return Ok(None),
        }))
    }

    // Registries

    /// The name of a registry or its key.
    fn registry_name(&self, value: Value) -> Rc<str> {
        let name = value.object().map_or(Value::Null, |v| self.game_field(v, "name"));
        if let Some(name) = self.as_text(name) {
            return name;
        }
        self.id_text(value).map_or_else(|| "".into(), |id| split_id(&id).1.into())
    }

    pub fn register(&mut self, registry: &Rc<str>, id: Rc<str>, value: Value) {
        if let Some(object) = value.object() {
            self.game.ids.entry(object).or_insert_with(|| id.clone());
        }
        self.game.objects.insert((registry.clone(), id), value);
    }

    pub fn registered(&self, registry: &str, id: &str) -> Option<Value> {
        self.game.objects.get(&(registry.into(), id.into())).copied()
    }

    pub fn id_of(&self, value: Value) -> Option<Rc<str>> {
        self.game.ids.get(&value.object()?).cloned()
    }

    /// A block, item or other thing of the game itself.
    fn vanilla_object(&mut self, registry: &str, class: &str, path: &str) -> Value {
        let id = format!("minecraft:{path}");
        if let Some(value) = self.registered(registry, &id) {
            return value;
        }
        let object = self.create(class, Native::None);
        self.register(&registry.into(), id.into(), Value::Ref(object));
        Value::Ref(object)
    }

    fn find_in_registry(&mut self, registry: &str, id: &str) -> Option<Value> {
        let found = self.registered(registry, id);
        found.or_else(|| {
            let (namespace, path) = split_id(id);
            let class = match registry {
                _ if namespace != "minecraft" => return None,
                "block" => "net/minecraft/world/level/block/Block",
                "item" => "net/minecraft/world/item/Item",
                _ => return None,
            };
            Some(self.vanilla_object(registry, class, path))
        })
    }

    fn registry_method(&mut self, name: &str, this: Ref, args: &[Value]) -> Option<Value> {
        let registry = self.registry_name(Value::Ref(this));
        let argument = args.first().copied().unwrap_or_default();
        Some(match name {
            "getKey" | "getKeyOrNull" => {
                let id = self.id_of(argument).unwrap_or_else(|| "minecraft:air".into());
                self.new_id(&id)
            }
            "getResourceKey" => {
                let id = self.id_of(argument);
                let key = id.map(|id| self.new_key(&registry, &id));
                Value::Ref(self.create("java/util/Optional", Native::Optional(key)))
            }
            "register" | "registerForHolder" if args.len() >= 2 => {
                let id = self.id_text(argument)?;
                self.register(&registry, id.clone(), args[1]);
                let supplier = Value::Null;
                let holder = Holder { registry, id, supplier, arguments: Vec::new(), value: Some(args[1]) };
                Value::Ref(self.create("net/minecraft/core/Holder$Reference", Native::Holder(holder)))
            }
            // The registry of all registries.
            "get" | "getValue" | "getOrThrow" if *registry == *"registry" => {
                let id = self.id_text(argument)?;
                self.new_registry("net/minecraft/core/Registry", split_id(&id).1)
            }
            "get" | "getValue" | "getOrThrow" | "getOptional" | "getHolder" | "byNameCodec" => {
                let id = self.id_text(argument)?;
                let found = self.find_in_registry(&registry, &id);
                if matches!(name, "getOptional" | "getHolder") {
                    Value::Ref(self.create("java/util/Optional", Native::Optional(found)))
                } else {
                    found.unwrap_or_default()
                }
            }
            "containsKey" => {
                let id = self.id_text(argument)?;
                self.registered(&registry, &id).is_some().into()
            }
            "stream" | "iterator" | "spliterator" | "holders" => {
                let mut entries: Vec<_> = self.game.objects.iter().filter(|((r, _), _)| *r == registry).collect();
                entries.sort_by(|a, b| a.0 .1.cmp(&b.0 .1));
                let items = entries.into_iter().map(|(_, value)| *value).collect();
                if name == "iterator" {
                    Value::Ref(self.create("java/util/Iterator", Native::Iterator(items, 0)))
                } else {
                    self.list(items)
                }
            }
            "wrapAsHolder" => argument,
            "key" => Value::Ref(this),
            "location" => self.new_id(&registry),
            _ => return None,
        })
    }

    fn new_key(&mut self, registry: &str, id: &str) -> Value {
        let key = self.create("net/minecraft/resources/ResourceKey", Native::None);
        let location = self.new_id(id);
        let registry = self.text(registry);
        self.set_game_field(key, "location", location);
        self.set_game_field(key, "registry", registry);
        Value::Ref(key)
    }

    fn new_registry(&mut self, class: &str, name: &str) -> Value {
        let registry = self.create(class, Native::None);
        let path = name.to_ascii_lowercase();
        let name = self.text(&path);
        self.set_game_field(registry, "name", name);
        let location = self.new_id(&format!("minecraft:{path}"));
        self.set_game_field(registry, "location", location);
        Value::Ref(registry)
    }

    fn new_deferred_register(&mut self, class: &str, name: &str, args: &[Value]) -> Value {
        let namespace = args.iter().rev().find_map(|a| self.as_text(*a)).unwrap_or_else(|| self.game.namespace.clone());
        let registry = args.iter().find(|a| self.as_text(**a).is_none()).map(|a| self.registry_name(*a));
        let registry = match name {
            "createBlocks" => BLOCK.into(),
            "createItems" => "item".into(),
            _ => registry.unwrap_or_default(),
        };
        let native = Native::DeferredRegister(DeferredRegister { registry, namespace, entries: Vec::new() });
        let register = self.create(class, native);
        self.game.deferred_registers.push(register);
        Value::Ref(register)
    }

    fn deferred_register_method(
        &mut self,
        name: &str,
        signature: &Signature,
        this: Ref,
        args: &[Value],
    ) -> Result<Option<Value>> {
        let Native::DeferredRegister(register) = &self.object(this).native else { return Ok(None) };
        let (registry, namespace, entries) =
            (register.registry.clone(), register.namespace.clone(), register.entries.clone());
        Ok(Some(match name {
            "getRegistrar" => Value::Ref(this),
            "getEntries" | "iterator" => {
                let items: Vec<Value> = entries.into_iter().map(Value::Ref).collect();
                if name == "iterator" {
                    Value::Ref(self.create("java/util/Iterator", Native::Iterator(items, 0)))
                } else {
                    self.list(items)
                }
            }
            "register" if args.len() < 2 => {
                for entry in entries {
                    self.resolve_holder(entry)?;
                }
                Value::Null
            }
            _ if name.starts_with("register") => {
                let Some((first, rest)) = args.split_first() else { return Ok(None) };
                let id: Rc<str> = match self.native(*first) {
                    Native::Text(path) if !path.contains(':') => format!("{namespace}:{path}").into(),
                    _ => match self.id_text(*first) {
                        Some(id) => id,
                        None => return Ok(None),
                    },
                };
                let is_simple = name.contains("Simple");
                let (supplier, arguments) = match rest {
                    [supplier, arguments @ ..] if !is_simple => (*supplier, arguments.to_vec()),
                    _ => (Value::Null, rest.to_vec()),
                };
                let class = match signature.result() {
                    Type::Class(class) => class,
                    _ => "java/util/function/Supplier",
                };
                let holder = Holder { registry, id, supplier, arguments, value: None };
                let holder = self.create(class, Native::Holder(holder));
                if let Native::DeferredRegister(register) = &mut self.object_mut(this).native {
                    register.entries.push(holder);
                }
                Value::Ref(holder)
            }
            _ => return Ok(None),
        }))
    }

    /// The object that a holder stands for. Creates it if necessary.
    pub fn resolve_holder(&mut self, holder: Ref) -> Result<Value> {
        let Native::Holder(content) = &self.object(holder).native else { return Ok(Value::Null) };
        if let Some(value) = content.value {
            return Ok(value);
        }
        let (registry, id, supplier) = (content.registry.clone(), content.id.clone(), content.supplier);
        let arguments = content.arguments.clone();
        if let Some(value) = self.registered(&registry, &id) {
            return Ok(value);
        }
        let value =
            match supplier {
                Value::Null if registry.is_empty() => Value::Null,
                Value::Null if *registry == *BLOCK => {
                    let block = self.create("net/minecraft/world/level/block/Block", Native::None);
                    self.create_block(block)?;
                    Value::Ref(block)
                }
                Value::Null => Value::Ref(self.create("net/minecraft/world/item/Item", Native::None)),
                supplier => {
                    let count = self.function_parameters(supplier);
                    let mut arguments = arguments;
                    if count == Some(0) {
                        arguments.clear();
                    } else if arguments.is_empty() {
                        arguments.push(match *registry == *BLOCK {
                            true => Value::Ref(self.create(
                                "net/minecraft/world/level/block/state/BlockBehaviour$Properties",
                                Native::None,
                            )),
                            false => self.new_id(&id),
                        });
                    }
                    self.call_function(supplier, &arguments)?
                }
            };
        if let Native::Holder(content) = &mut self.object_mut(holder).native {
            content.value = Some(value);
        }
        if value != Value::Null && !id.is_empty() {
            self.register(&registry, id, value);
        }
        Ok(value)
    }

    /// How many arguments a function takes, if that is known.
    fn function_parameters(&mut self, function: Value) -> Option<usize> {
        let Native::Function(function) = self.native(function) else { return None };
        let descriptor = function.descriptor.clone();
        Some(self.signature(&descriptor).parameters.len())
    }

    /// The value of holders and suppliers, and of everything else itself.
    pub fn resolved(&mut self, value: Value) -> Result<Value> {
        match (self.native(value), value.object()) {
            (Native::Holder(_), Some(object)) => self.resolve_holder(object),
            (Native::Function(_) | Native::Always(_), _) => self.call_function(value, &[]),
            _ => Ok(value),
        }
    }

    // States of blocks

    pub fn variants(&mut self, class: &str) -> Vec<Value> {
        if let Some(values) = self.game.variants.get(class) {
            return values.clone();
        }
        let mut res = Vec::new();
        for (i, (name, serialized)) in vanilla::constants(class).unwrap_or_default().iter().enumerate() {
            let object = self.create(class, Native::Variant(Variant { name: serialized }));
            let name = self.text(name);
            self.set_game_field(object, "name", name);
            self.set_game_field(object, "ordinal", Value::Int(i as i32));
            res.push(Value::Ref(object));
        }
        self.game.variants.insert(class.into(), res.clone());
        res
    }

    pub fn direction(&mut self, index: i32) -> Value {
        self.variants("Direction").get(index.clamp(0, 5) as usize).copied().unwrap_or_default()
    }

    /// One of the properties that the game has.
    fn vanilla_property(&mut self, field: &str) -> Option<Value> {
        let (name, kind) = vanilla::property(field)?;
        if let Some(property) = self.game.properties.get(name).filter(|_| !matches!(kind, PropertyKind::Int(..))) {
            // Different properties can have the same name, but then their values differ.
            let same = match self.native(*property) {
                Native::Property(p) => match kind {
                    PropertyKind::Enum(_, values) => p.values.iter().map(|(n, _)| &**n).eq(values.iter().copied()),
                    _ => true,
                },
                _ => false,
            };
            if same {
                return Some(*property);
            }
        }
        let values = match kind {
            PropertyKind::Bool => self.bool_values(),
            PropertyKind::Int(min, max) => self.int_values(*min, *max),
            PropertyKind::Enum(class, names) => {
                let constants = vanilla::constants(class).unwrap_or_default();
                let objects = self.variants(class);
                let find = |n: &&str| constants.iter().position(|(_, c)| c == n).and_then(|i| objects.get(i));
                names.iter().filter_map(|n| find(n).map(|o| (Rc::from(*n), *o))).collect()
            }
        };
        let class = match kind {
            PropertyKind::Bool => "BooleanProperty",
            PropertyKind::Int(..) => "IntegerProperty",
            PropertyKind::Enum("Direction", _) => "DirectionProperty",
            PropertyKind::Enum(..) => "EnumProperty",
        };
        let property = self.new_property(class, name, values);
        self.game.properties.insert(name, property);
        Some(property)
    }

    fn new_property(&mut self, class: &str, name: &str, values: Vec<(Rc<str>, Value)>) -> Value {
        let property = Native::Property(Rc::new(Property { name: name.into(), values }));
        Value::Ref(self.create(&format!("net/minecraft/world/level/block/state/properties/{class}"), property))
    }

    fn bool_values(&mut self) -> Vec<(Rc<str>, Value)> {
        [true, false].map(|b| (Rc::from(b.to_string()), self.boxed_bool(b))).to_vec()
    }

    fn int_values(&mut self, min: i32, max: i32) -> Vec<(Rc<str>, Value)> {
        (min..=max.min(min.saturating_add(1000)))
            .map(|i| (i.to_string().into(), self.boxed(Value::Int(i), b'I')))
            .collect()
    }

    /// The name of a value of a property in files.
    fn serialized_name(&mut self, value: Value) -> Result<Rc<str>> {
        let Some(object) = value.object() else { return Ok("".into()) };
        if let Native::Variant(variant) = &self.object(object).native {
            return Ok(variant.name.into());
        }
        let name = match self.call_named(object, "getSerializedName", &[]) {
            Some(name) => name?,
            None => self.game_field(object, "name"),
        };
        Ok(self.as_text(name).unwrap_or_default().to_lowercase().into())
    }

    fn property_static(&mut self, class: &str, args: &[Value]) -> Result<Option<Value>> {
        let Some(name) = args.first().and_then(|a| self.as_text(*a)) else { return Ok(None) };
        let rest = &args[1..];
        let values = match (class, rest) {
            ("BooleanProperty", _) => self.bool_values(),
            ("IntegerProperty", [min, max]) => self.int_values(min.int(), max.int()),
            _ => {
                let (all, filter) = match rest {
                    [first, filter @ ..] => match self.native(*first) {
                        Native::Class(class) => {
                            let class = class.clone();
                            (self.enum_constants(&class)?, filter.first().copied())
                        }
                        _ => (self.variants("Direction"), Some(*first)),
                    },
                    [] => (self.variants("Direction"), None),
                };
                let chosen = match filter {
                    None => all,
                    Some(filter) => match self.native(filter) {
                        Native::Array(_) | Native::List(_) | Native::Set(_) => self.items(filter),
                        _ => {
                            let mut chosen = Vec::new();
                            for value in all {
                                if self.call_function(filter, &[value])?.int() != 0 {
                                    chosen.push(value);
                                }
                            }
                            chosen
                        }
                    },
                };
                let mut values = Vec::new();
                for value in chosen {
                    values.push((self.serialized_name(value)?, value));
                }
                values
            }
        };
        Ok(Some(self.new_property(class, &name, values)))
    }

    /// Does what the constructor of all blocks does.
    fn create_block(&mut self, block: Ref) -> Result<()> {
        let builder = self
            .create("net/minecraft/world/level/block/state/StateDefinition$Builder", Native::Properties(Vec::new()));
        let argument = Value::Ref(builder);
        match self.call_named(block, "createBlockStateDefinition", &[argument]) {
            Some(result) => {
                result?;
            }
            None => {
                let class = self.game_class_of(block);
                self.add_vanilla_properties(names::class(&class), builder);
            }
        }
        let properties = match &self.object(builder).native {
            Native::Properties(properties) => properties.clone(),
            _ => Vec::new(),
        };
        let first = properties.iter().map(|p| (*p, 0)).collect();
        self.game.definitions.insert(block, properties);
        let state = self.state(block, first);
        self.set_game_field(block, "defaultBlockState", state);
        Ok(())
    }

    fn add_vanilla_properties(&mut self, class: &str, builder: Ref) {
        for field in vanilla::state_properties(class) {
            if let Some(property) = self.vanilla_property(field).and_then(Value::object) {
                self.add_property(builder, property);
            }
        }
    }

    fn property_name(&self, property: Ref) -> Rc<str> {
        match &self.object(property).native {
            Native::Property(property) => property.name.clone(),
            _ => "".into(),
        }
    }

    fn add_property(&mut self, builder: Ref, property: Ref) {
        let name = self.property_name(property);
        let Native::Properties(old) = &self.object(builder).native else { return };
        if old.iter().all(|p| self.property_name(*p) != name) {
            if let Native::Properties(properties) = &mut self.object_mut(builder).native {
                properties.push(property);
            }
        }
    }

    /// The object for a state. There is only one for each.
    pub fn state(&mut self, block: Ref, values: Vec<(Ref, usize)>) -> Value {
        let key = (block, values);
        if let Some(state) = self.game.states.get(&key) {
            return Value::Ref(*state);
        }
        let native = Native::State(Rc::new(State { block, values: key.1.clone() }));
        let state = self.create("net/minecraft/world/level/block/state/BlockState", native);
        self.game.states.insert(key, state);
        Value::Ref(state)
    }

    pub fn default_state(&mut self, block: Ref) -> Value {
        match self.game_field(block, "defaultBlockState") {
            Value::Null => {
                let state = self.state(block, Vec::new());
                self.set_game_field(block, "defaultBlockState", state);
                state
            }
            state => state,
        }
    }

    /// The state of a block with the values from a file. Unknown names are ignored.
    pub fn state_from_names<'a>(&mut self, block: Ref, names: impl Fn(&str) -> Option<&'a str>) -> Value {
        let default = self.default_state(block);
        let Native::State(state) = self.native(default) else { return default };
        let mut values = state.values.clone();
        for (property, index) in &mut values {
            let Native::Property(property) = &self.object(*property).native else { continue };
            let wanted = names(&property.name);
            if let Some(found) = property.values.iter().position(|(n, _)| Some(&**n) == wanted) {
                *index = found;
            }
        }
        self.state(block, values)
    }

    /// All states of a block. If there are too many, the properties with the most values keep
    /// their default.
    pub fn all_states(&mut self, block: Ref, limit: usize) -> Vec<Ref> {
        let default = self.default_state(block);
        let Native::State(state) = self.native(default) else { return Vec::new() };
        let state = state.clone();
        let mut counts: Vec<usize> = Vec::new();
        for (property, _) in &state.values {
            counts.push(match &self.object(*property).native {
                Native::Property(property) => property.values.len().max(1),
                _ => 1,
            });
        }
        let mut choices: Vec<Vec<usize>> = counts.iter().map(|count| (0..*count).collect()).collect();
        while choices.iter().map(Vec::len).product::<usize>() > limit {
            let Some(largest) = (0..choices.len()).max_by_key(|i| choices[*i].len()) else { break };
            choices[largest] = vec![state.values[largest].1];
        }
        let mut combinations = vec![Vec::new()];
        for ((property, _), choices) in state.values.iter().zip(&choices) {
            let extend = |c: &Vec<(Ref, usize)>| {
                let c = c.clone();
                choices.iter().map(move |i| [&c[..], &[(*property, *i)]].concat()).collect::<Vec<_>>()
            };
            combinations = combinations.iter().flat_map(extend).collect();
        }
        combinations.into_iter().filter_map(|values| self.state(block, values).object()).collect()
    }

    /// The names of the properties of a state and their values.
    pub fn state_names(&self, state: Ref) -> Vec<(Rc<str>, Rc<str>)> {
        let Native::State(state) = &self.object(state).native else { return Vec::new() };
        let name = |(property, index): &(Ref, usize)| match &self.object(*property).native {
            Native::Property(p) => p.values.get(*index).map(|(value, _)| (p.name.clone(), value.clone())),
            _ => None,
        };
        state.values.iter().filter_map(name).collect()
    }

    fn state_method(&mut self, name: &str, this: Ref, args: &[Value]) -> Result<Option<Value>> {
        let Native::State(state) = &self.object(this).native else { return Ok(None) };
        let state = state.clone();
        let argument = args.first().copied().unwrap_or_default();
        let wanted = argument.object().map_or_else(|| "".into(), |p| self.property_name(p));
        let position = state.values.iter().position(|(p, _)| self.property_name(*p) == wanted);
        Ok(Some(match name {
            "getBlock" => Value::Ref(state.block),
            "getValue" | "getOptionalValue" => {
                let found = position.map(|i| state.values[i]);
                let property = found.map_or(argument.object(), |(p, _)| Some(p));
                let value = match property.map(|p| &self.object(p).native) {
                    // Blocks of the game have no known default values.
                    Some(Native::Property(p)) => p.values.get(found.map_or(0, |(_, i)| i)).map(|(_, v)| *v),
                    _ => None,
                };
                if name == "getValue" {
                    value.unwrap_or_default()
                } else {
                    Value::Ref(self.create("java/util/Optional", Native::Optional(value.filter(|_| found.is_some()))))
                }
            }
            "hasProperty" => position.is_some().into(),
            "setValue" | "trySetValue" | "cycle" => {
                let Some(property) = position.map(|i| state.values[i].0).or(argument.object()) else {
                    return Ok(Some(Value::Ref(this)));
                };
                let Native::Property(content) = &self.object(property).native else { return Ok(None) };
                let content = content.clone();
                let mut index = None;
                if name == "cycle" {
                    index = position.map(|i| (state.values[i].1 + 1) % content.values.len().max(1));
                } else {
                    let wanted = args.get(1).copied().unwrap_or_default();
                    for (i, (_, value)) in content.values.iter().enumerate() {
                        if self.equal(*value, wanted)? {
                            index = Some(i);
                            break;
                        }
                    }
                }
                let Some(index) = index else { return Ok(Some(Value::Ref(this))) };
                let mut values = state.values.clone();
                match position {
                    Some(position) => values[position].1 = index,
                    None if self.game.definitions.contains_key(&state.block) => return Ok(Some(Value::Ref(this))),
                    None => values.push((property, index)),
                }
                self.state(state.block, values)
            }
            "is" => match self.native(argument) {
                Native::Holder(_) => (self.resolved(argument)? == Value::Ref(state.block)).into(),
                _ => (argument == Value::Ref(state.block)).into(),
            },
            "getProperties" => {
                let items = state.values.iter().map(|(p, _)| Value::Ref(*p)).collect();
                self.list(items)
            }
            "isAir" => (self.id_of(Value::Ref(state.block)).as_deref() == Some("minecraft:air")).into(),
            "getRenderShape" => self.render_shape(Value::Ref(this))?,
            "rotate" | "mirror" => match self.call_named(state.block, name, &[Value::Ref(this), argument]) {
                Some(result) => result?,
                None => Value::Ref(this),
            },
            _ => return Ok(None),
        }))
    }

    /// Whether the game draws the model file of a state, its renderer or both.
    pub fn render_shape(&mut self, state: Value) -> Result<Value> {
        let Native::State(content) = self.native(state) else { return Ok(Value::Null) };
        let block = content.block;
        if let Some(shape) = self.call_named(block, "getRenderShape", &[state]) {
            return shape;
        }
        let class = self.game_class_of(block);
        Ok(self.default_render_shape(names::class(&class)))
    }

    fn default_render_shape(&mut self, class: &str) -> Value {
        // Blocks of the game with an entity have a model unless they say otherwise. So do those of
        // mods, but only by extending the class directly.
        let name = if class == "BaseEntityBlock" { "INVISIBLE" } else { "MODEL" };
        self.shared_constant("RenderShape", name)
    }

    /// A constant whose only known part is its name.
    fn shared_constant(&mut self, class: &str, name: &str) -> Value {
        let known = self.variants(class).into_iter().find(|v| {
            let text = v.object().map_or(Value::Null, |v| self.game_field(v, "name"));
            self.as_text(text).as_deref() == Some(name)
        });
        if let Some(value) = known {
            return value;
        }
        let object = self.singleton(&format!("{class}/{name}"));
        self.object_mut(object).class = class.into();
        let name = self.text(name);
        self.set_game_field(object, "name", name);
        Value::Ref(object)
    }

    pub fn constant_name(&self, value: Value) -> Option<Rc<str>> {
        self.as_text(self.game_field(value.object()?, "name"))
    }

    /// The only object of a class.
    pub fn singleton(&mut self, class: &str) -> Ref {
        if let Some(object) = self.game.singletons.get(class) {
            return *object;
        }
        let object = self.create(class, Native::None);
        self.game.singletons.insert(class.into(), object);
        object
    }

    pub fn level(&mut self) -> Value {
        let level = self.singleton("net/minecraft/client/multiplayer/ClientLevel");
        self.set_game_field(level, "isClientSide", Value::Int(1));
        Value::Ref(level)
    }

    // Constants

    pub(super) fn game_constant(&mut self, class: &str, name: &str) -> Option<Value> {
        if vanilla::constants(class).is_some() {
            return Some(self.shared_constant(class, name));
        }
        Some(match class {
            "Blocks" => self.vanilla_object(BLOCK, "net/minecraft/world/level/block/Block", &name.to_ascii_lowercase()),
            "Items" => self.vanilla_object("item", "net/minecraft/world/item/Item", &name.to_ascii_lowercase()),
            "Fluids" => {
                self.vanilla_object("fluid", "net/minecraft/world/level/material/Fluid", &name.to_ascii_lowercase())
            }
            "BlockEntityType" => {
                let class = "net/minecraft/world/level/block/entity/BlockEntityType";
                self.vanilla_object(BLOCK_ENTITY_TYPE, class, &name.to_ascii_lowercase())
            }
            "BlockStateProperties" => self.vanilla_property(name)?,
            "BuiltInRegistries" | "ForgeRegistries" | "NeoForgeRegistries" => {
                self.new_registry("net/minecraft/core/Registry", name.trim_end_matches('S'))
            }
            "Registries" | "ForgeRegistries$Keys" => self.new_registry("net/minecraft/resources/ResourceKey", name),
            "RenderShape" => self.shared_constant(class, name),
            "ModelBakery" if name == "BANNER_BASE" => {
                let material = self.create("net/minecraft/client/resources/model/Material", Native::None);
                let texture = self.new_id("minecraft:entity/banner_base");
                self.set_game_field(material, "texture", texture);
                Value::Ref(material)
            }
            "Axis" => {
                let mut letters = name.chars();
                let axis = match letters.next() {
                    Some('X') => [1.0, 0.0, 0.0],
                    Some('Y') => [0.0, 1.0, 0.0],
                    _ => [0.0, 0.0, 1.0],
                };
                let sign = if letters.next() == Some('N') { -1.0 } else { 1.0 };
                self.new_axis(axis.map(|v| v * sign))
            }
            "PartPose" => self.new_pose_object([0.0; 6]),
            "CubeDeformation" => {
                Value::Ref(self.create("net/minecraft/client/model/geom/builders/CubeDeformation", Native::None))
            }
            "ModelLayers" => {
                let (name, layer) = match name.strip_suffix("_ARMOR").and_then(|n| n.rsplit_once('_')) {
                    Some((name, layer)) => (name, format!("{}_armor", layer.to_ascii_lowercase())),
                    None => (name, "main".to_owned()),
                };
                let location = self.create("net/minecraft/client/model/geom/ModelLayerLocation", Native::None);
                let model = self.new_id(&name.to_ascii_lowercase());
                let layer = self.text(&layer);
                self.set_game_field(location, "model", model);
                self.set_game_field(location, "layer", layer);
                Value::Ref(location)
            }
            "Sheets" | "TextureAtlas" | "InventoryMenu"
                if name.contains("ATLAS") || name.contains("SHEET") || name.contains("LOCATION") =>
            {
                self.new_id("minecraft:textures/atlas/blocks.png")
            }
            "BlockPos" | "Vec3i" => self.new_vector(&format!("net/minecraft/core/{class}"), [0.0; 3]),
            "Vec3" => self.new_vector("net/minecraft/world/phys/Vec3", [0.0; 3]),
            "Minecraft" => return None,
            "Boolean" => self.boxed_bool(name == "TRUE"),
            "Character" | "Integer" | "Long" | "Float" | "Double" | "Math" => match name {
                "PI" => Value::Double(std::f64::consts::PI),
                "MAX_VALUE" if class == "Integer" => Value::Int(i32::MAX),
                "MIN_VALUE" if class == "Integer" => Value::Int(i32::MIN),
                "MAX_VALUE" if class == "Float" => Value::Float(f32::MAX),
                _ => return None,
            },
            "Direction$Plane" => {
                let plane = self.shared_constant(class, name);
                let sides = if name == "VERTICAL" { vec![1, 0] } else { vec![2, 5, 3, 4] };
                let sides = sides.into_iter().map(|s| self.direction(s)).collect();
                self.object_mut(plane.object()?).native = Native::List(sides);
                plane
            }
            _ => {
                let field = vanilla::property_field(class, name)?;
                self.vanilla_property(field)?
            }
        })
    }

    fn new_axis(&mut self, axis: [f64; 3]) -> Value {
        let object = self.create("com/mojang/math/Axis", Native::None);
        for (field, value) in ["x", "y", "z"].into_iter().zip(axis) {
            self.set_game_field(object, field, Value::Double(value));
        }
        Value::Ref(object)
    }

    /// The value of a field that nothing was written to.
    pub(super) fn unknown_field(&mut self, object: Ref, member: &MemberRef) -> Value {
        let class = self.game_class_of(object);
        match (names::class(&class), &*member.name) {
            ("Minecraft", "level") => self.level(),
            ("Minecraft", "player" | "cameraEntity" | "hitResult" | "crosshairPickEntity" | "screen") => Value::Null,
            ("ClientLevel" | "Level", "isClientSide") => Value::Int(1),
            (class, "stateDefinition") if vanilla::extends(class, "Block") => Value::Ref(object),
            (class, _) if vanilla::extends(class, "BlockEntity") => Value::Null,
            _ => self.placeholder(Type::parse(&member.descriptor)),
        }
    }

    // Everything else

    /// Notes when a program says how to draw something.
    fn note_registration(&mut self, signature: &Signature, args: &[Value]) {
        let class = |i: usize| match signature.parameter(i) {
            Type::Class(class) => names::class(class),
            _ => "",
        };
        let count = signature.parameters.len();
        let Some(provider) = args.last().copied().filter(|_| count >= 2 && args.len() == count) else { return };
        if class(count - 1) == "BlockEntityRendererProvider" {
            self.game.renderers.push((args[count - 2], provider));
        } else if class(count - 2) == "ModelLayerLocation" && provider.object().is_some() {
            let name = self.layer_name(args[count - 2]);
            self.shapes.layers.push((name, provider));
        }
    }

    pub(super) fn game_static(
        &mut self,
        class: &str,
        name: &str,
        signature: &Signature,
        args: &[Value],
    ) -> Result<Value> {
        if let Some(value) = self.java_static(class, name, signature, args)? {
            return Ok(value);
        }
        if let Some(value) = self.shapes_static(class, name, args)? {
            return Ok(value);
        }
        if let Some(value) = self.animation_static(class, name, args)? {
            return Ok(value);
        }
        if let Some(value) = self.renderer_static(class, name, args)? {
            return Ok(value);
        }
        if let Some(value) = self.library_static(class, name, signature, args)? {
            return Ok(value);
        }
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        let value = match (class, name) {
            ("ResourceLocation", _) => self.id_static(name, args)?,
            ("ResourceKey", "create") => {
                let registry = self.registry_name(arg(0));
                self.id_text(arg(1)).map(|id| self.new_key(&registry, &id))
            }
            ("ResourceKey", "createRegistryKey") => {
                self.id_text(arg(0)).map(|id| self.new_registry("net/minecraft/resources/ResourceKey", split_id(&id).1))
            }
            ("Registry", "register" | "registerForHolder") if args.len() == 3 => {
                let registry = self.registry_name(arg(0));
                if let Some(id) = self.id_text(arg(1)) {
                    self.register(&registry, id, arg(2));
                }
                Some(arg(2))
            }
            ("BooleanProperty" | "IntegerProperty" | "EnumProperty" | "DirectionProperty", "create") => {
                self.property_static(class, args)?
            }
            ("BlockEntityType$Builder", "of") | ("FabricBlockEntityTypeBuilder", "create") => Some(
                self.new_block_entity_type("net/minecraft/world/level/block/entity/BlockEntityType$Builder", args)?,
            ),
            ("DeferredRegister" | "DeferredRegister$Blocks" | "DeferredRegister$Items", _)
                if name.starts_with("create") =>
            {
                let class = match signature.result() {
                    Type::Class(class) => class,
                    _ => "DeferredRegister",
                };
                Some(self.new_deferred_register(class, name, args))
            }
            ("RegistrySupplier" | "DeferredHolder" | "DeferredBlock" | "RegistryObject", "create" | "createBlock") => {
                let id = args.iter().find_map(|a| self.id_text(*a)).unwrap_or_default();
                let registry = if name == "createBlock" { BLOCK.into() } else { self.registry_name(arg(0)) };
                let holder = Holder { registry, id, supplier: Value::Null, arguments: Vec::new(), value: None };
                Some(Value::Ref(self.create("java/util/function/Supplier", Native::Holder(holder))))
            }
            ("Minecraft", "getInstance") => Some(Value::Ref(self.singleton("net/minecraft/client/Minecraft"))),
            ("FabricLoader", "getInstance") => Some(Value::Ref(self.singleton("net/fabricmc/loader/api/FabricLoader"))),
            ("Axis", "of") => {
                let [x, y, z, _] = self.vector(arg(0));
                Some(self.new_axis([x, y, z]))
            }
            ("Block", "byItem") => {
                let id = self.id_of(arg(0));
                id.and_then(|id| self.registered(BLOCK, &id)).or(Some(Value::Null))
            }
            ("Vec3" | "BlockPos", "atCenterOf" | "atLowerCornerOf" | "atBottomCenterOf" | "containing" | "of") => {
                let [x, y, z] = match args {
                    [x, y, z] => [x.double(), y.double(), z.double()],
                    _ => {
                        let [x, y, z, _] = self.vector(arg(0));
                        [x, y, z]
                    }
                };
                let (side, height) = match name {
                    "atCenterOf" => (0.5, 0.5),
                    "atBottomCenterOf" => (0.5, 0.0),
                    _ => (0.0, 0.0),
                };
                let class =
                    if class == "Vec3" { "net/minecraft/world/phys/Vec3" } else { "net/minecraft/core/BlockPos" };
                Some(self.new_vector(class, [x + side, y + height, z + side]))
            }
            ("Direction", _) if name != "values" && name != "valueOf" => self.direction_static(name, args),
            ("RotationSegment", "convertToDegrees") => Some(Value::Float(arg(0).float() * 22.5)),
            ("EventFactory", _) => Some(Value::Ref(self.create("net/fabricmc/fabric/api/event/Event", Native::None))),
            _ if vanilla::constants(class).is_some() => match name {
                "values" => {
                    let values = self.variants(class);
                    Some(Value::Ref(self.create("[", Native::Array(values))))
                }
                "valueOf" => self.as_text(arg(0)).map(|n| self.shared_constant(class, &n)),
                "byId" | "byIndex" => {
                    let values = self.variants(class);
                    values.get(arg(0).int().max(0) as usize).copied()
                }
                _ => None,
            },
            _ => None,
        };
        if let Some(value) = value {
            return Ok(value);
        }
        self.note_registration(signature, args);
        Ok(self.fallback(name, signature, None, args))
    }

    fn direction_static(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        let index = match name {
            "from3DDataValue" => arg(0).int().rem_euclid(6),
            "from2DDataValue" => HORIZONTAL[arg(0).int().rem_euclid(4) as usize],
            "fromYRot" => HORIZONTAL[((arg(0).double() / 90.0 + 0.5).floor() as i64).rem_euclid(4) as usize],
            "getNearest" | "fromDelta" | "getApproximateNearest" => {
                let v = match args {
                    [x, y, z] => [x.double(), y.double(), z.double()],
                    _ => {
                        let [x, y, z, _] = self.vector(arg(0));
                        [x, y, z]
                    }
                };
                let along = |i: &i32| direction_step(*i).iter().zip(v).map(|(a, b)| f64::from(*a) * b).sum::<f64>();
                (0..6).max_by(|a, b| along(a).total_cmp(&along(b)))?
            }
            "get" | "fromAxisAndDirection" => {
                let ordinal = |v: Value| v.object().map_or(0, |v| self.game_field(v, "ordinal").int());
                // Each axis starts with the negative direction. The first argument can be either.
                let is_axis = |v: Value| self.game_class_name(v).ends_with("Axis");
                let (axis, sign) = if is_axis(arg(0)) { (arg(0), arg(1)) } else { (arg(1), arg(0)) };
                let is_positive = self.constant_name(sign).as_deref() == Some("POSITIVE");
                [4, 0, 2][ordinal(axis).clamp(0, 2) as usize] + i32::from(is_positive)
            }
            "byName" => {
                let name = self.as_text(arg(0))?;
                vanilla::constants("Direction")?.iter().position(|(_, n)| **n == *name)? as i32
            }
            _ => return None,
        };
        Some(self.direction(index))
    }

    fn game_class_name(&self, value: Value) -> Rc<str> {
        value.object().map_or_else(|| "".into(), |v| names::class(&self.game_class_of(v)).into())
    }

    fn variant_method(&mut self, class: &str, name: &str, this: Ref, args: &[Value]) -> Option<Value> {
        let Native::Variant(variant) = &self.object(this).native else { return None };
        let serialized = variant.name;
        let index = self.game_field(this, "ordinal").int();
        match name {
            "getSerializedName" | "getName" | "asString" | "toString" => return Some(self.text(serialized)),
            "getId" => return Some(Value::Int(index)),
            _ => {}
        }
        let angle = HORIZONTAL.iter().position(|d| *d == index);
        let turn = |by: usize| angle.map(|a| HORIZONTAL[(a + by) % 4]);
        let step = direction_step(index);
        Some(match (class, name) {
            ("DyeColor", "getTextureDiffuseColor") => Value::Int(DYES[index.clamp(0, 15) as usize] | 0xff << 24),
            ("DyeColor", "getTextureDiffuseColors") => {
                let [_, color @ ..] = DYES[index.clamp(0, 15) as usize].to_be_bytes();
                let parts = color.iter().map(|c| Value::Float(f32::from(*c) / 255.0)).collect();
                Value::Ref(self.create("[F", Native::Array(parts)))
            }
            ("Direction", "getOpposite") => self.direction(index ^ 1),
            ("Direction", "getClockWise") if args.is_empty() => self.direction(turn(1)?),
            ("Direction", "getCounterClockWise") if args.is_empty() => self.direction(turn(3)?),
            ("Direction", "toYRot") => Value::Float(angle.map_or(-90.0, |a| a as f32 * 90.0)),
            ("Direction", "get2DDataValue") => Value::Int(angle.map_or(-1, |a| a as i32)),
            ("Direction", "get3DDataValue") => Value::Int(index),
            ("Direction", "getStepX") => Value::Int(step[0]),
            ("Direction", "getStepY") => Value::Int(step[1]),
            ("Direction", "getStepZ") => Value::Int(step[2]),
            ("Direction", "getNormal" | "getUnitVec3i") => {
                self.new_vector("net/minecraft/core/Vec3i", step.map(f64::from))
            }
            ("Direction", "step") => self.new_vector("org/joml/Vector3f", step.map(f64::from)),
            ("Direction", "getAxis") => {
                let axis = ["Y", "Z", "X"][(index / 2).clamp(0, 2) as usize];
                self.shared_constant("Direction$Axis", axis)
            }
            ("Direction", "getAxisDirection") => {
                let sign = if index % 2 == 0 { "NEGATIVE" } else { "POSITIVE" };
                self.shared_constant("Direction$AxisDirection", sign)
            }
            ("Direction", "getRotation") => {
                use std::f64::consts::{FRAC_PI_2 as QUARTER, PI};
                let angles = match index {
                    0 => [PI, 0.0, 0.0],
                    1 => [0.0; 3],
                    2 => [QUARTER, 0.0, PI],
                    3 => [QUARTER, 0.0, 0.0],
                    4 => [QUARTER, 0.0, QUARTER],
                    _ => [QUARTER, 0.0, -QUARTER],
                };
                self.new_quaternion(joml::euler("XYZ", &angles))
            }
            ("Direction$Axis", "isHorizontal") => (index != 1).into(),
            ("Direction$Axis", "isVertical") => (index == 1).into(),
            ("Direction$Axis", "choose") => args.get(index.clamp(0, 2) as usize).copied()?,
            ("Direction$Axis", "test") => {
                let direction = args.first()?.object()?;
                let axis = [1, 2, 0][(self.game_field(direction, "ordinal").int() / 2).clamp(0, 2) as usize];
                (axis == index).into()
            }
            _ => return None,
        })
    }

    fn new_block_entity_type(&mut self, class: &str, args: &[Value]) -> Result<Value> {
        let factory = args.first().copied().unwrap_or_default();
        let mut blocks = Vec::new();
        for argument in args.iter().skip(1) {
            let items = self.items(*argument);
            for block in if items.is_empty() { vec![*argument] } else { items } {
                blocks.extend(self.resolved(block)?.object());
            }
        }
        Ok(Value::Ref(self.create(class, Native::BlockEntityType { factory, blocks })))
    }

    pub(super) fn construct(&mut self, class: &str, this: Ref, signature: &Signature, args: &[Value]) -> Result<()> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        if self.java_construct(class, this, signature, args)?
            || self.joml_construct(class, this, args)
            || self.shapes_construct(class, this, args).is_some()
            || self.renderer_construct(class, this, args)
        {
            return Ok(());
        }
        match class {
            "ResourceLocation" => {
                let id = self.id_static("parse", args)?;
                if let Native::Id(namespace, path) = self.native(id.unwrap_or_default()) {
                    self.object_mut(this).native = Native::Id(namespace.clone(), path.clone());
                }
            }
            "ModelResourceLocation" => {
                self.set_game_field(this, "id", arg(0));
                self.set_game_field(this, "variant", arg(1));
            }
            "ItemStack" => {
                let item = self.resolved(arg(0))?;
                self.set_game_field(this, "item", item);
            }
            "BlockEntityType" => {
                let made =
                    self.new_block_entity_type("net/minecraft/world/level/block/entity/BlockEntityType", args)?;
                if let Some(made) = made.object() {
                    self.object_mut(this).native = std::mem::take(&mut self.object_mut(made).native);
                }
            }
            "BlockItem" => self.set_game_field(this, "block", arg(0)),
            _ if vanilla::extends(class, "Block") => {
                self.create_block(this)?;
                // Banners, beds and some others have a color.
                if let Some(dye) = args.iter().find(|a| &*self.game_class_name(**a) == "DyeColor") {
                    self.set_game_field(this, "color", *dye);
                }
            }
            _ if vanilla::extends(class, "BlockEntity") => {
                for argument in args {
                    let field = match (self.native(*argument), &*self.game_class_name(*argument)) {
                        (Native::State(_), _) => "blockState",
                        (_, "BlockPos" | "BlockPos$MutableBlockPos") => "worldPosition",
                        (Native::BlockEntityType { .. }, _) | (_, "BlockEntityType") => "type",
                        _ => continue,
                    };
                    self.set_game_field(this, field, *argument);
                }
            }
            _ if vanilla::extends(class, "Model") => {
                let given = args.iter().find(|a| matches!(self.native(**a), Native::Function(_))).copied();
                let function = given.unwrap_or_else(|| self.render_type_function());
                self.set_game_field(this, "renderType", function);
            }
            _ => {
                for (i, value) in args.iter().enumerate() {
                    self.set_game_field(this, &format!("argument{i}"), *value);
                }
            }
        }
        Ok(())
    }

    /// How models are drawn if they do not say it.
    fn render_type_function(&mut self) -> Value {
        let descriptor = "(Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/client/renderer/RenderType;";
        self.new_static_function("net/minecraft/client/renderer/RenderType", "entityCutoutNoCull", descriptor)
    }

    pub(super) fn game_method(
        &mut self,
        class: &str,
        name: &str,
        signature: &Signature,
        this: Ref,
        args: &[Value],
    ) -> Result<Value> {
        if let Some(value) = self.shapes_method(class, name, signature, this, args)? {
            return Ok(value);
        }
        if let Some(value) = self.joml_method(class, name, signature, this, args) {
            return Ok(value);
        }
        if let Some(value) = self.renderer_method(class, name, this, args)? {
            return Ok(value);
        }
        if class.starts_with("Animation") || vanilla::extends(class, "Model") {
            if let Some(value) = self.animation_method(class, name, this, args)? {
                return Ok(value);
            }
        }
        if let Some(value) = self.library_method(class, name, signature, this, args)? {
            return Ok(value);
        }
        if let Some(value) = self.known_method(class, name, signature, this, args)? {
            return Ok(value);
        }
        if let Some(value) = self.java_method(class, name, signature, this, args)? {
            return Ok(value);
        }
        self.note_registration(signature, args);
        Ok(self.fallback(name, signature, Some(this), args))
    }

    fn known_method(
        &mut self,
        class: &str,
        name: &str,
        signature: &Signature,
        this: Ref,
        args: &[Value],
    ) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        match &self.object(this).native {
            Native::Id(..) => return self.id_method(name, this, args),
            Native::State(_) => return self.state_method(name, this, args),
            Native::Variant(_) => return Ok(self.variant_method(class, name, this, args)),
            Native::DeferredRegister(_) => return self.deferred_register_method(name, signature, this, args),
            Native::Holder(holder) => {
                let id = holder.id.clone();
                let registry = holder.registry.clone();
                return Ok(Some(match name {
                    "get" | "value" | "unwrap" | "getOrNull" => self.resolve_holder(this)?,
                    "getId" => self.new_id(&id),
                    "getKey" => self.new_key(&registry, &id),
                    "isPresent" | "isBound" => (self.resolve_holder(this)? != Value::Null).into(),
                    "listen" | "ifPresent" => {
                        let value = self.resolve_holder(this)?;
                        self.call_function(arg(0), &[value])?;
                        Value::Null
                    }
                    "asItem" => self.item_of(Value::Ref(this))?,
                    _ => return Ok(None),
                }));
            }
            Native::Property(property) => {
                let property = property.clone();
                return Ok(Some(match name {
                    "getName" => self.text(&property.name),
                    "getPossibleValues" | "getValues" => {
                        let items = property.values.iter().map(|(_, value)| *value).collect();
                        self.list(items)
                    }
                    _ => return Ok(None),
                }));
            }
            Native::Properties(_) => {
                return Ok(Some(match name {
                    "add" => {
                        for property in self.items(arg(0)) {
                            if let Some(property) = property.object() {
                                self.add_property(this, property);
                            }
                        }
                        Value::Ref(this)
                    }
                    _ => return Ok(None),
                }))
            }
            Native::BlockEntityType { factory, blocks } => {
                let factory = *factory;
                match name {
                    "build" => {
                        let blocks = blocks.clone();
                        let native = Native::BlockEntityType { factory, blocks };
                        let class = "net/minecraft/world/level/block/entity/BlockEntityType";
                        return Ok(Some(Value::Ref(self.create(class, native))));
                    }
                    "create" => return self.call_function(factory, args).map(Some),
                    "addBlock" | "addBlocks" | "addSupportedBlock" => {
                        let mut added = Vec::new();
                        for block in args {
                            let items = self.items(*block);
                            for block in if items.is_empty() { vec![*block] } else { items } {
                                added.extend(self.resolved(block)?.object());
                            }
                        }
                        if let Native::BlockEntityType { blocks, .. } = &mut self.object_mut(this).native {
                            blocks.extend(added);
                        }
                        return Ok(Some(Value::Ref(this)));
                    }
                    _ => return Ok(None),
                }
            }
            _ => {}
        }
        if vanilla::extends(class, "Block") {
            return self.block_method(class, name, this, args);
        }
        if vanilla::extends(class, "BlockEntity") {
            return Ok(self.block_entity_method(name, this, args));
        }
        Ok(match (class, name) {
            ("Registry" | "DefaultedRegistry" | "WritableRegistry" | "MappedRegistry", _) => {
                self.registry_method(name, this, args)
            }
            ("ResourceKey", "location" | "identifier") => Some(self.game_field(this, "location")),
            ("Axis", "rotationDegrees" | "rotation") => {
                let angle = arg(0).double();
                let angle = if name == "rotation" { angle } else { angle.to_radians() };
                let [x, y, z, _] = self.vector(Value::Ref(this));
                Some(self.new_quaternion(joml::axis_rotation(angle, [x, y, z])))
            }
            (_, "bakeLayer") => Some(self.bake_layer(arg(0))?),
            ("ClientLevel" | "Level", _) => self.level_method(name, args),
            (_, "getBlockState") if class.ends_with("Getter") || class.ends_with("Reader") => {
                self.level_method(name, args)
            }
            ("BakedModel", "getParticleIcon" | "getParticleSprite") => self.particle_sprite(this),
            ("Biome", "getWaterColor") => Some(Value::Int(WATER_COLOR)),
            ("ItemStack", "getItem") => Some(match self.game_field(this, "item") {
                Value::Null => self.vanilla_object("item", "net/minecraft/world/item/Item", "air"),
                item => item,
            }),
            ("ItemStack", "isEmpty") => Some(self.item_name(Value::Ref(this))?.is_none().into()),
            ("ItemStack", "copy" | "copyWithCount" | "split") => Some(Value::Ref(this)),
            ("ItemStack", "is") => Some((arg(0) != Value::Null && self.game_field(this, "item") == arg(0)).into()),
            ("BlockItem", "getBlock") => {
                let block = self.game_field(this, "block");
                Some(self.resolved(block)?)
            }
            (_, "getModel") if signature.result() != Type::Void && !args.is_empty() => self.find_model(arg(0)),
            ("BlockModelShaper", "getBlockModel") | ("BlockRenderDispatcher", "getBlockModel") => {
                let state = arg(0).object().filter(|_| matches!(self.native(arg(0)), Native::State(_)));
                let native = state.map_or(Native::None, Native::StateModel);
                Some(Value::Ref(self.create("net/minecraft/client/resources/model/BakedModel", native)))
            }
            ("ModelBlockRenderer" | "BlockRenderDispatcher", _)
                if name.starts_with("render") || name.starts_with("tesselate") =>
            {
                self.draw_model(args);
                Some(Value::Null)
            }
            ("ItemRenderer" | "ItemInHandRenderer", _) if name.starts_with("render") => {
                self.draw_item(args)?;
                Some(Value::Null)
            }
            ("Event", "register") => {
                self.game.listeners.push(arg(args.len().saturating_sub(1)));
                Some(Value::Null)
            }
            ("Model" | "HierarchicalModel" | "EntityModel", "renderType") => {
                let function = self.game_field(this, "renderType");
                Some(self.call_function(function, args)?)
            }
            _ => None,
        })
    }

    fn block_method(&mut self, class: &str, name: &str, this: Ref, args: &[Value]) -> Result<Option<Value>> {
        let argument = args.first().copied().unwrap_or_default();
        Ok(Some(match name {
            "defaultBlockState" => self.default_state(this),
            "registerDefaultState" => {
                self.set_game_field(this, "defaultBlockState", argument);
                Value::Null
            }
            "getStateDefinition" => Value::Ref(this),
            // This and the next ones are methods of the definition of the states.
            "any" => match self.game.definitions.get(&this) {
                Some(properties) => {
                    let first = properties.iter().map(|p| (*p, 0)).collect();
                    self.state(this, first)
                }
                None => self.default_state(this),
            },
            "getProperties" => {
                let properties = self.game.definitions.get(&this).cloned().unwrap_or_default();
                self.list(properties.into_iter().map(Value::Ref).collect())
            }
            "getPossibleStates" => {
                let state = self.default_state(this);
                self.list(vec![state])
            }
            "createBlockStateDefinition" => {
                if let Some(builder) = argument.object() {
                    self.add_vanilla_properties(class, builder);
                }
                Value::Null
            }
            "getRenderShape" => self.default_render_shape(class),
            "newBlockEntity" | "getTicker" | "getStateForPlacement" => Value::Null,
            "asItem" => self.item_of(Value::Ref(this))?,
            "asBlock" => Value::Ref(this),
            "getDescriptionId" => {
                let id = self.id_of(Value::Ref(this)).unwrap_or_default();
                self.text(&format!("block.{}", id.replace(':', ".")))
            }
            "rotate" | "mirror" | "updateShape" => argument,
            _ => return Ok(None),
        }))
    }

    /// The item that has the same name as a block.
    fn item_of(&mut self, block: Value) -> Result<Value> {
        let block = self.resolved(block)?;
        let id = self.id_of(block).unwrap_or_else(|| "minecraft:air".into());
        if let Some(item) = self.registered("item", &id) {
            return self.resolved(item);
        }
        let item = Value::Ref(self.create("net/minecraft/world/item/BlockItem", Native::None));
        self.register(&"item".into(), id, item);
        Ok(item)
    }

    fn block_entity_method(&mut self, name: &str, this: Ref, args: &[Value]) -> Option<Value> {
        let argument = args.first().copied().unwrap_or_default();
        let field = match name {
            "getLevel" | "setLevel" => "level",
            "getBlockPos" => "worldPosition",
            "getBlockState" | "setBlockState" => "blockState",
            "getType" => "type",
            "hasLevel" => return Some((self.game_field(this, "level") != Value::Null).into()),
            "setChanged" => return Some(Value::Null),
            _ => return None,
        };
        if name.starts_with("set") {
            self.set_game_field(this, field, argument);
            return Some(Value::Null);
        }
        Some(self.game_field(this, field))
    }

    fn level_method(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        let argument = args.first().copied().unwrap_or_default();
        let is_here = self.vector(argument)[..3] == [0.0; 3];
        let scene = self.game.scene.filter(|_| is_here);
        Some(match name {
            "getBlockState" => match scene {
                Some(scene) => scene.state,
                None => {
                    let air = self.vanilla_object(BLOCK, "net/minecraft/world/level/block/Block", "air").object()?;
                    self.default_state(air)
                }
            },
            "getBlockEntity" if args.len() == 1 => scene.map_or(Value::Null, |s| s.entity),
            "isClientSide" => Value::Int(1),
            "getBrightness" | "getMaxLocalRawBrightness" | "getRawBrightness" => Value::Int(15),
            _ => return None,
        })
    }

    /// The texture for the particles of a block. Those of other blocks are only in their files.
    fn particle_sprite(&mut self, model: Ref) -> Option<Value> {
        let Native::StateModel(state) = self.object(model).native else { return None };
        let Native::State(content) = &self.object(state).native else { return None };
        match &*self.id_of(Value::Ref(content.block))? {
            "minecraft:water" => Some(self.new_sprite("minecraft:block/water_still")),
            "minecraft:lava" => Some(self.new_sprite("minecraft:block/lava_still")),
            _ => None,
        }
    }

    /// The model with a name. The names of models of blocks and items have a second part.
    fn find_model(&mut self, name: Value) -> Option<Value> {
        let object = name.object()?;
        let name = match self.native(name) {
            Native::Id(namespace, path) => Native::ModelFile(format!("{namespace}:{path}").into()),
            _ => {
                let id = self.id_text(self.game_field(object, "id"))?;
                let variant = self.as_text(self.game_field(object, "variant")).unwrap_or_default();
                let (namespace, path) = split_id(&id);
                match &*variant {
                    "inventory" => Native::ModelFile(format!("{namespace}:item/{path}").into()),
                    "standalone" | "fabric_resource" => Native::ModelFile(id.clone()),
                    variant => {
                        let block = self.registered(BLOCK, &id)?.object()?;
                        let values: FxHashMap<&str, &str> =
                            variant.split(',').filter_map(|v| v.split_once('=')).collect();
                        let state = self.state_from_names(block, |n| values.get(n).copied());
                        Native::StateModel(state.object()?)
                    }
                }
            }
        };
        Some(Value::Ref(self.create("net/minecraft/client/resources/model/BakedModel", name)))
    }

    /// Draws the first model or state among the arguments of a method that does that.
    fn draw_model(&mut self, args: &[Value]) {
        let is_pose = |v: &&Value| match self.native(**v) {
            Native::PoseStack(_) => true,
            _ => &*self.game_class_name(**v) == "PoseStack$Pose",
        };
        let matrix = args.iter().find(is_pose).map_or(joml::IDENTITY, |p| self.pose_of(*p));
        let model = args.iter().find_map(|a| match self.native(*a) {
            Native::ModelFile(name) => Some(Drawing::Model(name.clone(), matrix)),
            Native::StateModel(state) => Some(Drawing::State(*state, matrix)),
            _ => None,
        });
        let state = || args.iter().find(|a| matches!(self.native(**a), Native::State(_))).and_then(|a| a.object());
        if let Some(drawing) = model.or_else(|| state().map(|s| Drawing::State(s, matrix))) {
            self.draw(drawing);
        }
    }

    /// The name of the item in a stack. `None` if it is empty.
    fn item_name(&mut self, stack: Value) -> Result<Option<Rc<str>>> {
        let item = stack.object().map_or(Value::Null, |s| self.game_field(s, "item"));
        let mut id = self.id_of(item);
        if id.is_none() && item != Value::Null {
            // A block can be given instead.
            let item = self.item_of(item)?;
            id = self.id_of(item);
        }
        Ok(id.filter(|id| **id != *"minecraft:air"))
    }

    fn draw_item(&mut self, args: &[Value]) -> Result<()> {
        let find = |class: &str| args.iter().copied().find(|a| &*self.game_class_name(*a) == class);
        let (stack, context, pose) = (find("ItemStack"), find("ItemDisplayContext"), find("PoseStack"));
        if let Some(name) = self.item_name(stack.unwrap_or_default())? {
            let context = context.and_then(|c| self.constant_name(c)).unwrap_or_else(|| "FIXED".into());
            let matrix = pose.map_or(joml::IDENTITY, |p| self.pose_of(p));
            self.draw(Drawing::Item(name, context.to_lowercase().into(), matrix));
        }
        Ok(())
    }

    /// The result of a method that is not known.
    fn fallback(&mut self, name: &str, signature: &Signature, this: Option<Ref>, args: &[Value]) -> Value {
        let result = signature.result();
        let class = match result {
            Type::Class(class) => class,
            Type::Primitive(b'Z') => return (name == "isEmpty" || name == "isClientSide").into(),
            _ => return self.placeholder(result),
        };
        if name.starts_with("getNearest") || name.starts_with("getBlockEntity") || name == "getEntity" {
            return Value::Null;
        }
        if let Some(this) = this {
            if self.is_subclass(&self.object(this).class.clone(), class) && class != "java/lang/Object" {
                // Most likely a method that changes the object and can be chained.
                for (i, value) in args.iter().enumerate().filter(|(_, v)| v.object().is_some()) {
                    self.set_game_field(this, &format!("{name}{i}"), *value);
                }
                return Value::Ref(this);
            }
            let key = format!("{name}()");
            if args.is_empty() {
                if let Some(value) = self.object(this).field(super::value::GAME, &key) {
                    return value;
                }
            }
            let value = self.placeholder(result);
            if args.is_empty() {
                self.set_game_field(this, &key, value);
            } else {
                self.keep_arguments(value, args);
            }
            return value;
        }
        let value = self.placeholder(result);
        self.keep_arguments(value, args);
        value
    }

    /// Remembers what an unknown object was made of, because there may be a texture in it.
    fn keep_arguments(&mut self, value: Value, args: &[Value]) {
        let Some(object) = value.object().filter(|v| matches!(self.object(*v).native, Native::None)) else { return };
        for (i, value) in args.iter().enumerate().filter(|(_, v)| v.object().is_some()) {
            self.set_game_field(object, &format!("argument{i}"), *value);
        }
    }
}
