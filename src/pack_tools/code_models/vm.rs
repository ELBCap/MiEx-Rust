//! Interprets the code of mods without running it: the machine has no access to files, the
//! network or the time, and knows only as much of the game as is needed to find out what a mod
//! draws. Everything else is a placeholder: calls into the unknown return zero, an empty list or
//! an object without contents, so that the code around them still works.

use super::class_path::ClassPath;
use super::classfile::{parse_descriptor, ClassFile, HandleKind, MemberRef, Type, ABSTRACT, BRIDGE, INTERFACE, STATIC};
use super::game::Game;
use super::names;
use super::shapes::Shapes;
use super::value::{Function, Key, Native, Object, Ref, Table, Value, GAME};
use rustc_hash::{FxHashMap, FxHashSet};
use std::rc::Rc;

/// How deeply methods can call each other.
const MAX_DEPTH: u32 = 160;
const MAX_OBJECTS: usize = 6_000_000;

/// Why a method did not return.
#[derive(Clone, Copy, Debug)]
pub enum Flow {
    Thrown(Ref),
    /// It takes too long or needs too much memory.
    Stopped,
}

pub type Result<T> = std::result::Result<T, Flow>;

#[derive(Default)]
pub struct Signature {
    /// The descriptors of the parameters.
    pub parameters: Vec<Box<str>>,
    pub result: Box<str>,
}

impl Signature {
    pub fn parameter(&self, index: usize) -> Type<'_> {
        self.parameters.get(index).map_or(Type::Void, |d| Type::parse(d))
    }

    pub fn result(&self) -> Type<'_> {
        Type::parse(&self.result)
    }
}

pub struct Class {
    pub file: ClassFile,
    pub parent: Option<u32>,
}

/// The packages that are not interpreted even if a mod contains them, because the machine has
/// its own version.
const OWN_PACKAGES: [&str; 9] = [
    "net/minecraft/",
    "com/mojang/",
    "net/fabricmc/",
    "net/neoforged/",
    "net/minecraftforge/",
    "dev/architectury/",
    "org/joml/",
    "java/",
    "com/google/common/",
];

pub struct Vm {
    pub class_path: ClassPath,
    classes: Vec<Rc<Class>>,
    class_ids: FxHashMap<Rc<str>, Option<u32>>,
    /// Statics have their own place, because the classes themselves are shared.
    statics: FxHashMap<(u32, Rc<str>), Value>,
    initialised: FxHashSet<u32>,
    objects: Vec<Object>,
    texts: FxHashMap<Rc<str>, Ref>,
    signatures: FxHashMap<Rc<str>, Rc<Signature>>,
    /// The constants of classes that are not in a mod.
    game_statics: FxHashMap<(Box<str>, Box<str>), Value>,
    /// How many instructions may still run.
    pub steps: u64,
    depth: u32,
    /// How many methods that are running would catch an exception.
    pub(super) catchers: u32,
    /// Methods that ran at least once, by class and index.
    pub ran: FxHashSet<(u32, usize)>,
    pub game: Game,
    pub shapes: Shapes,
}

impl Vm {
    pub fn new(class_path: ClassPath, game: Game) -> Self {
        Self {
            class_path,
            classes: Vec::new(),
            class_ids: FxHashMap::default(),
            statics: FxHashMap::default(),
            initialised: FxHashSet::default(),
            objects: Vec::new(),
            texts: FxHashMap::default(),
            signatures: FxHashMap::default(),
            game_statics: FxHashMap::default(),
            steps: 0,
            depth: 0,
            catchers: 0,
            ran: FxHashSet::default(),
            game,
            shapes: Shapes::default(),
        }
    }

    // Classes

    /// The number of a class if it is in a mod.
    pub fn class_id(&mut self, name: &str) -> Option<u32> {
        if let Some(id) = self.class_ids.get(name) {
            return *id;
        }
        let file = if OWN_PACKAGES.iter().any(|p| name.starts_with(p)) { None } else { self.class_path.class(name) };
        let name: Rc<str> = name.into();
        let Some(file) = file else {
            self.class_ids.insert(name, None);
            return None;
        };
        // Known before its parents are loaded, so that circles end.
        let id = self.classes.len() as u32;
        self.class_ids.insert(name, Some(id));
        let parent_name = file.super_name.clone();
        self.classes.push(Rc::new(Class { file, parent: None }));
        let parent = parent_name.and_then(|p| self.class_id(&p)).filter(|p| *p != id);
        if let Some(class) = Rc::get_mut(&mut self.classes[id as usize]) {
            class.parent = parent;
        }
        Some(id)
    }

    pub fn class(&self, id: u32) -> Rc<Class> {
        self.classes[id as usize].clone()
    }

    /// The class itself and those that it extends, as far as they are in mods.
    fn lineage(&self, id: u32) -> impl Iterator<Item = u32> + '_ {
        std::iter::successors(Some(id), |id| self.classes[*id as usize].parent).take(64)
    }

    /// The first class above a class of a mod that is not in a mod.
    pub fn game_class(&self, id: u32) -> Rc<str> {
        let last = self.lineage(id).last().unwrap_or(id);
        self.classes[last as usize].file.super_name.clone().unwrap_or_else(|| "java/lang/Object".into())
    }

    /// All interfaces of a class of a mod, including those of its parents.
    fn interfaces(&mut self, id: u32) -> Vec<Rc<str>> {
        let mut res: Vec<Rc<str>> = Vec::new();
        for class in self.lineage(id).collect::<Vec<_>>() {
            res.extend(self.classes[class as usize].file.interfaces.iter().cloned());
        }
        let mut next = 0;
        while next < res.len() && res.len() < 256 {
            if let Some(interface) = self.class_id(&res[next].clone()) {
                for parent in &self.classes[interface as usize].file.interfaces {
                    if !res.contains(parent) {
                        res.push(parent.clone());
                    }
                }
            }
            next += 1;
        }
        res
    }

    /// Finds a method in a class or what it inherits from.
    pub fn find_method(&mut self, id: u32, name: &str, descriptor: &str) -> Option<(u32, usize)> {
        let found = self.lineage(id).find_map(|class| {
            let index = self.classes[class as usize].file.method(name, descriptor)?;
            Some((class, index)).filter(|_| self.classes[class as usize].file.methods[index].access & ABSTRACT == 0)
        });
        found.or_else(|| {
            self.interfaces(id).iter().find_map(|interface| {
                let class = self.class_id(interface)?;
                let index = self.classes[class as usize].file.method(name, descriptor)?;
                Some((class, index)).filter(|_| self.classes[class as usize].file.methods[index].code.is_some())
            })
        })
    }

    /// Finds a method of which only the name and the number of parameters are known.
    pub fn find_by_name(&mut self, id: u32, name: &str, parameters: usize) -> Option<(u32, usize)> {
        let mut classes: Vec<u32> = self.lineage(id).collect();
        for interface in self.interfaces(id) {
            classes.extend(self.class_id(&interface));
        }
        let fits = |class: u32, index: usize, bridge: bool| {
            let method = &self.classes[class as usize].file.methods[index];
            *method.name == *name
                && method.code.is_some()
                && (method.access & BRIDGE != 0) == bridge
                && parse_descriptor(&method.descriptor).0.len() == parameters
        };
        // The class closest to the object counts, and there the method that was really written.
        classes.into_iter().find_map(|class| {
            let count = self.classes[class as usize].file.methods.len();
            [false, true]
                .into_iter()
                .find_map(|bridge| (0..count).find(|i| fits(class, *i, bridge)).map(|i| (class, i)))
        })
    }

    /// Whether a class is another one or inherits from it.
    pub fn is_subclass(&mut self, class: &str, of: &str) -> bool {
        if class == of || of == "java/lang/Object" {
            return true;
        }
        if let Some(id) = self.class_id(class) {
            if self.lineage(id).any(|c| *self.classes[c as usize].file.name == *of) {
                return true;
            }
            if self.interfaces(id).iter().any(|i| **i == *of) {
                return true;
            }
            let game = self.game_class(id);
            return *game != *"java/lang/Object" && self.is_subclass(&game, of);
        }
        let of = names::class(of);
        super::vanilla::lineage(names::class(class)).any(|c| c == of)
            || super::java::is_kind_of(names::class(class), of)
    }

    pub(super) fn initialise(&mut self, id: u32) -> Result<()> {
        if !self.initialised.insert(id) {
            return Ok(());
        }
        let class = self.class(id);
        if let Some(parent) = class.parent {
            self.initialise(parent)?;
        }
        for field in class.file.fields.iter().filter(|f| f.access & STATIC != 0) {
            let value = match class.file.constant(field.value) {
                super::classfile::Constant::Integer(v) => Value::Int(*v),
                super::classfile::Constant::Long(v) => Value::Long(*v),
                super::classfile::Constant::Float(v) => Value::Float(*v),
                super::classfile::Constant::Double(v) => Value::Double(*v),
                super::classfile::Constant::String(v) => self.text(v),
                _ => zero(Type::parse(&field.descriptor)),
            };
            self.statics.insert((id, field.name.clone()), value);
        }
        if let Some(index) = class.file.method("<clinit>", "()V") {
            // Without its constants the rest of the class may still be useful.
            match self.run_method(id, index, Vec::new()) {
                Err(Flow::Stopped) => return Err(Flow::Stopped),
                Err(Flow::Thrown(_)) | Ok(_) => {}
            }
        }
        Ok(())
    }

    // Objects

    pub fn object(&self, object: Ref) -> &Object {
        &self.objects[object.0 as usize]
    }

    pub fn object_mut(&mut self, object: Ref) -> &mut Object {
        &mut self.objects[object.0 as usize]
    }

    pub fn native(&self, value: Value) -> &Native {
        match value {
            Value::Ref(object) => &self.object(object).native,
            _ => &Native::None,
        }
    }

    /// Creates an object. `class` is the internal name.
    pub fn create(&mut self, class: &str, native: Native) -> Ref {
        let id = self.class_id(class);
        self.push(Object::new(class.into(), id, native))
    }

    fn push(&mut self, object: Object) -> Ref {
        if self.objects.len() >= MAX_OBJECTS {
            // The next instruction notices it.
            self.steps = 0;
        }
        self.objects.push(object);
        Ref((self.objects.len() - 1) as u32)
    }

    pub fn text(&mut self, text: &str) -> Value {
        if let Some(object) = self.texts.get(text) {
            return Value::Ref(*object);
        }
        let shared: Rc<str> = text.into();
        let object = self.push(Object::new("java/lang/String".into(), None, Native::Text(shared.clone())));
        self.texts.insert(shared, object);
        Value::Ref(object)
    }

    pub fn list(&mut self, items: Vec<Value>) -> Value {
        Value::Ref(self.create("java/util/ArrayList", Native::List(items)))
    }

    /// The text of an object that is one.
    pub fn as_text(&self, value: Value) -> Option<Rc<str>> {
        match self.native(value) {
            Native::Text(text) => Some(text.clone()),
            _ => None,
        }
    }

    /// The simple name of the class of an object, for objects of mods that of the game.
    pub fn game_class_of(&self, object: Ref) -> Rc<str> {
        let object = self.object(object);
        match object.id {
            Some(id) => self.game_class(id),
            None => object.class.clone(),
        }
    }

    pub fn game_field(&self, object: Ref, name: &str) -> Value {
        self.object(object).field(GAME, name).unwrap_or_default()
    }

    pub fn set_game_field(&mut self, object: Ref, name: &str, value: Value) {
        self.object_mut(object).set_field(GAME, name, value);
    }

    /// Finds the class that declares a field, starting at a class of a mod.
    fn field_owner(&self, id: u32, name: &str) -> u32 {
        let declares = |class: &u32| self.classes[*class as usize].file.fields.iter().any(|f| *f.name == *name);
        self.lineage(id).find(declares).unwrap_or(GAME)
    }

    pub fn get_field(&mut self, object: Ref, member: &MemberRef) -> Value {
        let owner = self.class_id(&member.owner).map_or(GAME, |id| self.field_owner(id, &member.name));
        if let Some(value) = self.object(object).field(owner, &member.name) {
            return value;
        }
        if owner != GAME {
            return zero(Type::parse(&member.descriptor));
        }
        let value = self.unknown_field(object, member);
        self.object_mut(object).set_field(GAME, &member.name, value);
        value
    }

    pub fn put_field(&mut self, object: Ref, member: &MemberRef, value: Value) {
        let owner = self.class_id(&member.owner).map_or(GAME, |id| self.field_owner(id, &member.name));
        self.object_mut(object).set_field(owner, &member.name, value);
    }

    pub fn get_static(&mut self, member: &MemberRef) -> Result<Value> {
        let mut owner = self.class_id(&member.owner);
        if let Some(id) = owner {
            self.initialise(id)?;
            let class = self.static_owner(id, &member.name);
            owner = class;
            if let Some(class) = class {
                self.initialise(class)?;
                return Ok(self.statics.get(&(class, member.name.clone())).copied().unwrap_or_default());
            }
        }
        // Constants that a class of a mod inherits from one of the game.
        let class = match owner.or_else(|| self.class_id(&member.owner)) {
            Some(id) => self.game_class(id),
            None => member.owner.clone(),
        };
        let class = names::class(&class);
        let key = (Box::from(class), Box::from(&*member.name));
        if let Some(value) = self.game_statics.get(&key) {
            return Ok(*value);
        }
        let value = match self.game_constant(class, &member.name) {
            Some(value) => value,
            None => {
                let value = self.placeholder(Type::parse(&member.descriptor));
                if let Some(object) = value.object().filter(|o| matches!(self.object(*o).native, Native::None)) {
                    let name = self.text(&member.name);
                    self.set_game_field(object, "name", name);
                }
                value
            }
        };
        self.game_statics.insert(key, value);
        Ok(value)
    }

    fn static_owner(&mut self, id: u32, name: &str) -> Option<u32> {
        let declares = |vm: &Self, class: u32| {
            vm.classes[class as usize].file.fields.iter().any(|f| f.access & STATIC != 0 && *f.name == *name)
        };
        if let Some(class) = self.lineage(id).find(|c| declares(self, *c)) {
            return Some(class);
        }
        let interfaces = self.interfaces(id);
        interfaces.iter().filter_map(|i| self.class_id(i)).collect::<Vec<_>>().into_iter().find(|c| declares(self, *c))
    }

    pub fn put_static(&mut self, member: &MemberRef, value: Value) -> Result<()> {
        if let Some(id) = self.class_id(&member.owner) {
            self.initialise(id)?;
            let owner = self.static_owner(id, &member.name).unwrap_or(id);
            self.statics.insert((owner, member.name.clone()), value);
        }
        Ok(())
    }

    /// Something that stands in for a value that nobody knows.
    pub fn placeholder(&mut self, class: Type) -> Value {
        let class = match class {
            Type::Class(class) => class,
            Type::Array(_) => return Value::Ref(self.create("[", Native::Array(Vec::new()))),
            other => return zero(other),
        };
        let native = match names::class(class) {
            "Void" => return Value::Null,
            "String" => return self.text(""),
            _ => super::java::placeholder(class),
        };
        Value::Ref(self.create(class, native))
    }

    // Exceptions

    pub fn throw(&mut self, class: &str) -> Flow {
        Flow::Thrown(self.create(class, Native::None))
    }

    // Calls

    pub fn signature(&mut self, descriptor: &Rc<str>) -> Rc<Signature> {
        if let Some(signature) = self.signatures.get(descriptor) {
            return signature.clone();
        }
        let text = |t: Type| -> Box<str> {
            match t {
                Type::Void => "V".into(),
                Type::Primitive(letter) => char::from(letter).to_string().into(),
                Type::Class(name) => format!("L{name};").into(),
                Type::Array(item) => format!("[{item}").into(),
            }
        };
        let (parameters, result) = parse_descriptor(descriptor);
        let signature =
            Rc::new(Signature { parameters: parameters.into_iter().map(text).collect(), result: text(result) });
        self.signatures.insert(descriptor.clone(), signature.clone());
        signature
    }

    /// Runs a method of a mod. For methods of objects, the first argument is the object.
    pub fn run_method(&mut self, class: u32, method: usize, arguments: Vec<Value>) -> Result<Value> {
        if self.depth >= MAX_DEPTH {
            return Err(self.throw("java/lang/StackOverflowError"));
        }
        self.ran.insert((class, method));
        let file = self.class(class);
        if file.file.name.starts_with(super::gecko::PACKAGE) {
            if let Some(value) = self.replace_gecko(&file.file.methods[method].name, &arguments)? {
                return Ok(value);
            }
        }
        self.depth += 1;
        let res = self.interpret(&file, method, arguments);
        self.depth -= 1;
        res
    }

    pub fn call_static(&mut self, member: &MemberRef, arguments: Vec<Value>) -> Result<Value> {
        if let Some(id) = self.class_id(&member.owner) {
            self.initialise(id)?;
            if let Some((class, method)) = self.find_method(id, &member.name, &member.descriptor) {
                return self.run_method(class, method, arguments);
            }
        }
        let owner = match self.class_id(&member.owner) {
            Some(id) => self.game_class(id),
            None => member.owner.clone(),
        };
        let signature = self.signature(&member.descriptor);
        self.game_static(names::class(&owner), &member.name, &signature, &arguments)
    }

    /// Calls a method of an object, or the one that its class has instead.
    pub fn call_virtual(&mut self, member: &MemberRef, arguments: Vec<Value>) -> Result<Value> {
        let Some(this) = arguments.first().and_then(|a| a.object()) else {
            return Err(self.throw("java/lang/NullPointerException"));
        };
        if let Native::Function(function) = &self.object(this).native {
            let function = function.clone();
            if function.method == member.name {
                let signature = self.signature(&member.descriptor);
                return self.call_with_types(&function, &signature, &arguments[1..]);
            }
            // Other methods of the interface use this one.
            if let Some(id) = self.class_id(&member.owner) {
                if let Some((class, method)) = self.find_method(id, &member.name, &member.descriptor) {
                    return self.run_method(class, method, arguments);
                }
            }
        }
        if let Some(id) = self.object(this).id {
            if let Some((class, method)) = self.find_method(id, &member.name, &member.descriptor) {
                return self.run_method(class, method, arguments);
            }
        } else if let Some(id) = self.class_id(&member.owner) {
            // A placeholder that a mod sees as one of its own classes.
            if let Some((class, method)) = self.find_method(id, &member.name, &member.descriptor) {
                return self.run_method(class, method, arguments);
            }
        }
        let class = self.game_class_of(this);
        let signature = self.signature(&member.descriptor);
        self.game_method(names::class(&class), &member.name, &signature, this, &arguments[1..])
    }

    /// Calls a constructor, a private method or a method of the parent class.
    pub fn call_special(&mut self, member: &MemberRef, arguments: Vec<Value>) -> Result<Value> {
        let Some(this) = arguments.first().and_then(|a| a.object()) else {
            return Err(self.throw("java/lang/NullPointerException"));
        };
        let mut owner = member.owner.clone();
        if let Some(id) = self.class_id(&owner) {
            if let Some((class, method)) = self.find_method(id, &member.name, &member.descriptor) {
                return self.run_method(class, method, arguments);
            }
            owner = self.game_class(id);
        }
        let signature = self.signature(&member.descriptor);
        if &*member.name == "<init>" {
            self.construct(names::class(&owner), this, &signature, &arguments[1..])?;
            return Ok(Value::Null);
        }
        self.game_method(names::class(&owner), &member.name, &signature, this, &arguments[1..])
    }

    /// Creates an object of a mod or the game.
    pub fn instantiate(&mut self, member: &MemberRef, arguments: Vec<Value>) -> Result<Value> {
        if let Some(id) = self.class_id(&member.owner) {
            self.initialise(id)?;
        }
        let object = Value::Ref(self.create(&member.owner, Native::None));
        self.call_special(member, [vec![object], arguments].concat())?;
        Ok(object)
    }

    /// Calls a method of an object by its name. `None` if the object has no such method in a mod.
    pub fn call_named(&mut self, this: Ref, name: &str, arguments: &[Value]) -> Option<Result<Value>> {
        let id = self.object(this).id?;
        let (class, method) = self.find_by_name(id, name, arguments.len())?;
        Some(self.run_method(class, method, [&[Value::Ref(this)], arguments].concat()))
    }

    /// Calls something that implements an interface with a single method.
    pub fn call_function(&mut self, function: Value, arguments: &[Value]) -> Result<Value> {
        let Some(object) = function.object() else {
            return Err(self.throw("java/lang/NullPointerException"));
        };
        match &self.object(object).native {
            Native::Function(function) => {
                let function = function.clone();
                let descriptor = function.descriptor.clone();
                let signature = self.signature(&descriptor);
                self.call_with_types(&function, &signature, arguments)
            }
            Native::Always(value) => Ok(*value),
            Native::Holder(_) => self.resolve_holder(object),
            _ => {
                let Some(id) = self.object(object).id else { return Ok(Value::Null) };
                let Some((class, method)) = self.only_method(id, arguments.len()) else { return Ok(Value::Null) };
                self.run_method(class, method, [&[function], arguments].concat())
            }
        }
    }

    /// The method that a class has because of the interface it implements.
    fn only_method(&mut self, id: u32, parameters: usize) -> Option<(u32, usize)> {
        const NAMES: [&str; 12] = [
            "apply",
            "get",
            "accept",
            "create",
            "test",
            "run",
            "call",
            "register",
            "createModelData",
            "applyAsInt",
            "render",
            "invoke",
        ];
        if let Some(found) = NAMES.iter().find_map(|name| self.find_by_name(id, name, parameters)) {
            return Some(found);
        }
        let class = self.class(id);
        let fits = |m: &super::classfile::Method| {
            m.access & (STATIC | BRIDGE | ABSTRACT) == 0
                && !m.name.starts_with('<')
                && parse_descriptor(&m.descriptor).0.len() == parameters
        };
        class.file.methods.iter().position(fits).map(|method| (id, method))
    }

    fn call_with_types(&mut self, function: &Function, signature: &Signature, arguments: &[Value]) -> Result<Value> {
        let target = self.signature(&function.target.descriptor);
        let has_receiver = !matches!(function.kind, HandleKind::Static | HandleKind::New | HandleKind::Field);
        let captured = function.captured.len();
        let mut all = function.captured.clone();
        for (i, argument) in arguments.iter().enumerate() {
            let position = captured + i;
            let to = match (has_receiver, position) {
                (true, 0) => Type::Class("java/lang/Object"),
                (true, position) => target.parameter(position - 1),
                (false, position) => target.parameter(position),
            };
            all.push(self.adapt(*argument, signature.parameter(i), to));
        }
        let result = self.call_handle(function.kind, &function.target, all)?;
        let from = if function.kind == HandleKind::New { Type::Class(&function.target.owner) } else { target.result() };
        Ok(self.adapt(result, from, signature.result()))
    }

    pub fn call_handle(&mut self, kind: HandleKind, target: &Rc<MemberRef>, arguments: Vec<Value>) -> Result<Value> {
        match kind {
            HandleKind::Static => self.call_static(target, arguments),
            HandleKind::Virtual => self.call_virtual(target, arguments),
            HandleKind::Special => self.call_special(target, arguments),
            HandleKind::New => self.instantiate(target, arguments),
            HandleKind::Field => match arguments.first().and_then(|a| a.object()) {
                Some(object) => Ok(self.get_field(object, target)),
                None => self.get_static(target),
            },
        }
    }

    /// Turns a number into an object or back if the types ask for it.
    fn adapt(&mut self, value: Value, from: Type, to: Type) -> Value {
        match (value, to) {
            (Value::Ref(object), Type::Primitive(letter)) => match self.object(object).native {
                Native::Boxed(value) => convert(value, letter),
                _ => zero(to),
            },
            (Value::Null, Type::Primitive(_)) => zero(to),
            (Value::Null | Value::Ref(_), _) => value,
            (_, Type::Class(_) | Type::Array(_)) => {
                let Type::Primitive(letter) = from else { return value };
                self.boxed(value, letter)
            }
            _ => value,
        }
    }

    /// A number as an object. `letter` is its type in a descriptor.
    pub fn boxed(&mut self, value: Value, letter: u8) -> Value {
        let class = match letter {
            b'Z' => "java/lang/Boolean",
            b'B' => "java/lang/Byte",
            b'C' => "java/lang/Character",
            b'S' => "java/lang/Short",
            b'J' => "java/lang/Long",
            b'F' => "java/lang/Float",
            b'D' => "java/lang/Double",
            _ => "java/lang/Integer",
        };
        Value::Ref(self.create(class, Native::Boxed(value)))
    }

    pub fn boxed_bool(&mut self, value: bool) -> Value {
        self.boxed(value.into(), b'Z')
    }

    pub fn unboxed(&self, value: Value) -> Value {
        match self.native(value) {
            Native::Boxed(value) => *value,
            _ => value,
        }
    }

    // Comparing

    pub fn key(&self, value: Value) -> Key {
        let object = match value {
            Value::Null => return Key::Null,
            Value::Ref(object) => object,
            number => return Key::Text(format!("n{number:?}")),
        };
        let number = |name| self.game_field(object, name).double();
        match &self.object(object).native {
            Native::Text(text) => Key::Text(format!("t{text}")),
            Native::Boxed(value) => Key::Text(format!("n{value:?}")),
            Native::Id(namespace, path) => Key::Text(format!("i{namespace}:{path}")),
            Native::List(items) => {
                let keys: Vec<Key> = items.iter().map(|i| self.key(*i)).collect();
                Key::Text(format!("l{keys:?}"))
            }
            _ => match names::class(&self.object(object).class) {
                class @ ("BlockPos" | "Vec3i" | "MutableBlockPos" | "Vec3") => {
                    Key::Text(format!("{class}{} {} {}", number("x"), number("y"), number("z")))
                }
                _ => Key::Object(object),
            },
        }
    }

    /// What `equals` says.
    pub fn equal(&mut self, a: Value, b: Value) -> Result<bool> {
        if a == b || self.key(a) == self.key(b) {
            return Ok(true);
        }
        if let (Some(a), Some(_)) = (a.object(), b.object()) {
            if let Some(res) = self.call_named(a, "equals", &[b]) {
                return Ok(res?.int() != 0);
            }
        }
        Ok(false)
    }

    pub fn table(&mut self, entries: impl IntoIterator<Item = (Value, Value)>) -> Table {
        let mut res = Table::default();
        for (key, value) in entries {
            res.insert(self.key(key), (key, value));
        }
        res
    }

    /// The constants of an enumeration of a mod or the game.
    pub fn enum_constants(&mut self, class: &str) -> Result<Vec<Value>> {
        if let Some(id) = self.class_id(class) {
            self.initialise(id)?;
            let descriptor = format!("()[L{class};");
            if let Some((class, method)) = self.find_method(id, "values", &descriptor) {
                let array = self.run_method(class, method, Vec::new())?;
                return Ok(match self.native(array) {
                    Native::Array(items) => items.clone(),
                    _ => Vec::new(),
                });
            }
            return Ok(Vec::new());
        }
        Ok(self.variants(names::class(class)))
    }

    pub fn is_interface(&mut self, class: &str) -> bool {
        self.class_id(class).is_some_and(|id| self.classes[id as usize].file.access & INTERFACE != 0)
    }
}

pub fn zero(class: Type) -> Value {
    match class {
        Type::Primitive(b'J') => Value::Long(0),
        Type::Primitive(b'F') => Value::Float(0.0),
        Type::Primitive(b'D') => Value::Double(0.0),
        Type::Primitive(_) => Value::Int(0),
        _ => Value::Null,
    }
}

/// Makes a number fit a type, given by its letter in a descriptor.
pub fn convert(value: Value, letter: u8) -> Value {
    match letter {
        b'J' => Value::Long(value.long()),
        b'F' => Value::Float(value.float()),
        b'D' => Value::Double(value.double()),
        _ => Value::Int(value.int()),
    }
}
