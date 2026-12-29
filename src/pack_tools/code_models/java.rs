//! The parts of the standard library of Java that mods use to describe their blocks.

use super::classfile::{HandleKind, MemberRef, Type};
use super::names;
use super::value::{Function, Native, Ref, Table, Value};
use super::vm::{convert, Result, Signature, Vm};
use crate::util::java;
use std::rc::Rc;

/// The packages of collections.
const COLLECTIONS: [&str; 4] = ["java/util/", "com/google/common/collect/", "it/unimi/dsi/fastutil/", "net/minecraft/"];

/// What an unknown object of a class holds. `class` is the internal name.
pub fn placeholder(class: &str) -> Native {
    let name = names::class(class);
    match name {
        "Integer" | "Short" | "Byte" | "Character" | "Boolean" | "Number" => return Native::Boxed(Value::Int(0)),
        "Long" => return Native::Boxed(Value::Long(0)),
        "Float" => return Native::Boxed(Value::Float(0.0)),
        "Double" => return Native::Boxed(Value::Double(0.0)),
        "StringBuilder" | "StringBuffer" => return Native::TextBuilder(String::new()),
        "NonNullList" | "Stream" | "IntStream" => return Native::List(Vec::new()),
        "Optional" => return Native::Optional(None),
        _ => {}
    }
    if !COLLECTIONS.iter().any(|c| class.starts_with(c)) || class.starts_with("net/minecraft/") {
        return Native::None;
    }
    let name = name.strip_suffix("$Builder").unwrap_or(name);
    let has_end = |ends: &[&str]| ends.iter().any(|e| name.ends_with(e));
    if has_end(&["Map", "Hashtable", "BiMap", "Table"]) {
        Native::Map(Table::default())
    } else if has_end(&["Set"]) && name != "BitSet" {
        Native::Set(Table::default())
    } else if has_end(&["List", "Collection", "Iterable", "Queue", "Deque", "Vector", "Stack"]) {
        Native::List(Vec::new())
    } else if has_end(&["Iterator"]) {
        Native::Iterator(Vec::new(), 0)
    } else {
        Native::None
    }
}

/// Whether a class of the standard library is usually assignable to another. Only has to be right
/// for classes that programs look for.
pub fn is_kind_of(class: &str, of: &str) -> bool {
    match of {
        "Comparable" => matches!(class, "String" | "Integer" | "Boolean" | "Long" | "Float" | "Double" | "Character"),
        "CharSequence" => matches!(class, "String" | "StringBuilder"),
        "Number" => matches!(class, "Integer" | "Long" | "Float" | "Double" | "Short" | "Byte"),
        "Iterable" | "Collection" => class.ends_with("List") || class.ends_with("Set"),
        "List" | "Map" | "Set" => class.ends_with(of),
        _ => false,
    }
}

fn letter_of(class: &str) -> Option<u8> {
    Some(match class {
        "Boolean" => b'Z',
        "Byte" => b'B',
        "Character" => b'C',
        "Short" => b'S',
        "Integer" => b'I',
        "Long" => b'J',
        "Float" => b'F',
        "Double" => b'D',
        _ => return None,
    })
}

/// The parts of a text between a pattern that has no special characters.
fn split(text: &str, pattern: &str) -> Vec<String> {
    let pattern = pattern.replace("\\", "");
    let mut parts: Vec<String> = text.split(&*pattern).map(str::to_owned).collect();
    while parts.len() > 1 && parts.last().is_some_and(String::is_empty) {
        parts.pop();
    }
    parts
}

impl Vm {
    pub fn class_object(&mut self, name: &str) -> Ref {
        let key = self.text(name);
        if let Some(object) = key.object().and_then(|k| self.game_field(k, "class").object()) {
            return object;
        }
        let object = self.create("java/lang/Class", Native::Class(name.into()));
        if let Some(key) = key.object() {
            self.set_game_field(key, "class", Value::Ref(object));
        }
        object
    }

    /// The items of an array, a collection or a stream.
    pub fn items(&self, value: Value) -> Vec<Value> {
        match self.native(value) {
            Native::Array(items) | Native::List(items) => items.clone(),
            Native::Iterator(items, position) => items.get(*position..).unwrap_or_default().to_vec(),
            Native::Set(table) => table.keys(),
            Native::Map(table) => table.values(),
            _ => Vec::new(),
        }
    }

    /// A reference to a static method of the game or the library with one argument.
    pub(super) fn new_static_function(&mut self, owner: &str, name: &str, descriptor: &str) -> Value {
        let target = Rc::new(MemberRef { owner: owner.into(), name: name.into(), descriptor: descriptor.into() });
        let descriptor = "(Ljava/lang/Object;)Ljava/lang/Object;".into();
        let kind = HandleKind::Static;
        let function = Function { method: "apply".into(), descriptor, kind, target, captured: Vec::new() };
        Value::Ref(self.create("java/util/function/Function", Native::Function(Rc::new(function))))
    }

    fn array_of(&mut self, items: Vec<Value>) -> Value {
        Value::Ref(self.create("[Ljava/lang/Object;", Native::Array(items)))
    }

    fn set_of(&mut self, items: Vec<Value>) -> Value {
        let table = self.table(items.into_iter().map(|i| (i, i)));
        Value::Ref(self.create("java/util/LinkedHashSet", Native::Set(table)))
    }

    fn map_of(&mut self, entries: Vec<(Value, Value)>) -> Value {
        let table = self.table(entries);
        Value::Ref(self.create("java/util/LinkedHashMap", Native::Map(table)))
    }

    fn optional(&mut self, value: Option<Value>) -> Value {
        let value = value.filter(|v| *v != Value::Null);
        Value::Ref(self.create("java/util/Optional", Native::Optional(value)))
    }

    /// The arguments of a method like `List.of`, which has a version with an array.
    fn variable_arguments(&self, signature: &Signature, arguments: &[Value]) -> Vec<Value> {
        match arguments {
            [array] if matches!(signature.parameter(0), Type::Array(_)) => self.items(*array),
            _ => arguments.to_vec(),
        }
    }

    pub(super) fn java_static(
        &mut self,
        class: &str,
        name: &str,
        signature: &Signature,
        args: &[Value],
    ) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        if let Some(letter) = letter_of(class) {
            return Ok(Some(match name {
                "valueOf" => match self.as_text(arg(0)) {
                    Some(text) => {
                        let value = parse_number(&text, letter);
                        self.boxed(value, letter)
                    }
                    None => self.boxed(convert(arg(0), letter), letter),
                },
                "parseInt" | "parseLong" | "parseFloat" | "parseDouble" | "parseBoolean" => {
                    parse_number(&self.as_text(arg(0)).unwrap_or_default(), letter)
                }
                "toString" => {
                    let text = self.display(arg(0), Type::Primitive(letter))?;
                    self.text(&text)
                }
                "max" | "min" | "abs" | "sum" => return Ok(math(name, signature, args)),
                "compare" => Value::Int(arg(0).double().total_cmp(&arg(1).double()) as i32),
                "floatToIntBits" | "floatToRawIntBits" => Value::Int(arg(0).float().to_bits() as i32),
                "intBitsToFloat" => Value::Float(f32::from_bits(arg(0).int() as u32)),
                "isNaN" => arg(0).double().is_nan().into(),
                "isDigit" => char::from_u32(arg(0).int() as u32).is_some_and(|c| c.is_ascii_digit()).into(),
                "toUpperCase" | "toLowerCase" => {
                    let c = char::from_u32(arg(0).int() as u32).unwrap_or_default();
                    let c = if name == "toUpperCase" { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() };
                    Value::Int(c as i32)
                }
                _ => return Ok(None),
            }));
        }
        Ok(Some(match (class, name) {
            ("Math" | "StrictMath" | "Mth", _) => return Ok(math(name, signature, args)),
            ("Array", "newInstance") => {
                let class = match self.native(arg(0)) {
                    Native::Class(name) if name.starts_with('[') => format!("[{name}"),
                    Native::Class(name) => format!("[L{name};"),
                    _ => return Ok(None),
                };
                let length = arg(1).int().clamp(0, super::run::MAX_ARRAY) as usize;
                Value::Ref(self.create(&class, Native::Array(vec![Value::Null; length])))
            }
            ("System", "arraycopy") => {
                let (from, to) = (arg(1).int().max(0) as usize, arg(3).int().max(0) as usize);
                let items = self.items(arg(0));
                let items: Vec<Value> = items.into_iter().skip(from).take(arg(4).int().max(0) as usize).collect();
                if let Some(Native::Array(target)) = arg(2).object().map(|o| &mut self.object_mut(o).native) {
                    for (place, item) in target.iter_mut().skip(to).zip(items) {
                        *place = item;
                    }
                }
                Value::Null
            }
            ("Objects", "requireNonNull" | "requireNonNullElse" | "requireNonNullElseGet" | "identity") => {
                match (arg(0), name) {
                    (Value::Null, "requireNonNull") => return Err(self.throw("java/lang/NullPointerException")),
                    (Value::Null, "requireNonNullElse") => arg(1),
                    (Value::Null, "requireNonNullElseGet") => self.call_function(arg(1), &[])?,
                    (value, _) => value,
                }
            }
            ("Preconditions", "checkNotNull") => arg(0),
            ("Objects", "equals") => self.equal(arg(0), arg(1))?.into(),
            ("Objects", "isNull") => (arg(0) == Value::Null).into(),
            ("Objects", "nonNull") => (arg(0) != Value::Null).into(),
            ("Objects" | "String", "toString" | "valueOf" | "copyValueOf") => {
                let text = self.display(arg(0), signature.parameter(0))?;
                self.text(&text)
            }
            ("String", "format") => {
                let list =
                    if matches!(signature.parameter(0), Type::Class("java/util/Locale")) { &args[1..] } else { args };
                let pattern = self.as_text(list.first().copied().unwrap_or_default()).unwrap_or_default();
                let values = self.items(list.get(1).copied().unwrap_or_default());
                let text = self.format(&pattern, &values)?;
                self.text(&text)
            }
            ("String", "join") => {
                let separator = self.as_text(arg(0)).unwrap_or_default();
                let mut parts = Vec::new();
                for item in self.items(arg(1)) {
                    parts.push(self.display(item, Type::Class("java/lang/Object"))?);
                }
                self.text(&parts.join(&separator))
            }
            ("Enum", "valueOf") => {
                let wanted = self.as_text(arg(1));
                let class = match self.native(arg(0)) {
                    Native::Class(name) => name.clone(),
                    _ => return Ok(None),
                };
                let constants = self.enum_constants(&class)?;
                let found = constants.into_iter().find(|c| {
                    let name = c.object().map_or(Value::Null, |c| self.game_field(c, "name"));
                    self.as_text(name) == wanted
                });
                match found {
                    Some(value) => value,
                    None => return Err(self.throw("java/lang/IllegalArgumentException")),
                }
            }
            ("Arrays", "asList" | "stream")
            | ("List" | "ImmutableList" | "Stream" | "IntStream" | "NonNullList", "of") => {
                let items = self.variable_arguments(signature, args);
                self.list(items)
            }
            ("Lists", "newArrayList") if matches!(signature.parameter(0), Type::Array(_)) => {
                let items = self.items(arg(0));
                self.list(items)
            }
            ("List" | "ImmutableList" | "Lists", "copyOf" | "newArrayList" | "newLinkedList") => {
                let items = self.items(arg(0));
                self.list(items)
            }
            ("Stream" | "Streams" | "IntStream" | "Collections" | "StreamSupport", "empty" | "emptyList") => {
                self.list(Vec::new())
            }
            ("Stream", "concat") => {
                let items = [self.items(arg(0)), self.items(arg(1))].concat();
                self.list(items)
            }
            ("IntStream", "range" | "rangeClosed") => {
                let end = i64::from(arg(1).int()) + i64::from(name == "rangeClosed");
                let items = (i64::from(arg(0).int())..end).take(1 << 16).map(|i| Value::Int(i as i32)).collect();
                self.list(items)
            }
            ("Arrays", "fill") => {
                let value = arg(args.len().saturating_sub(1));
                if let Some(Native::Array(items)) = arg(0).object().map(|o| &mut self.object_mut(o).native) {
                    items.iter_mut().for_each(|item| *item = value);
                }
                Value::Null
            }
            ("Arrays", "copyOf") => {
                let mut items = self.items(arg(0));
                let filler = match items.first() {
                    None | Some(Value::Null | Value::Ref(_)) => Value::Null,
                    Some(number) => match number {
                        Value::Long(_) => Value::Long(0),
                        Value::Float(_) => Value::Float(0.0),
                        Value::Double(_) => Value::Double(0.0),
                        _ => Value::Int(0),
                    },
                };
                items.resize(arg(1).int().clamp(0, 1 << 20) as usize, filler);
                self.array_of(items)
            }
            ("Collections", "singletonList" | "singleton") => self.list(vec![arg(0)]),
            ("Collections", "addAll") => {
                let items = self.items(arg(1));
                if let Some(list) = arg(0).object() {
                    self.add_all(list, items);
                }
                Value::Int(1)
            }
            ("Collections", _) if name.starts_with("unmodifiable") || name.starts_with("synchronized") => arg(0),
            ("Collections", "emptySet") | ("Sets", "newHashSet" | "newLinkedHashSet" | "newConcurrentHashSet") => {
                let items = self.items(arg(0));
                self.set_of(items)
            }
            ("Set" | "ImmutableSet" | "EnumSet" | "ImmutableSortedSet", "of" | "copyOf" | "noneOf" | "range") => {
                let items = match args {
                    [single] if !matches!(signature.parameter(0), Type::Class("java/lang/Object")) => {
                        self.items(*single)
                    }
                    _ if name == "noneOf" => Vec::new(),
                    _ => self.variable_arguments(signature, args),
                };
                self.set_of(items)
            }
            ("EnumSet" | "Set", "allOf") => {
                let class = match self.native(arg(0)) {
                    Native::Class(class) => class.clone(),
                    _ => "".into(),
                };
                let items = self.enum_constants(&class)?;
                self.set_of(items)
            }
            ("Map" | "ImmutableMap" | "ImmutableBiMap", "of") | ("Collections", "emptyMap") => {
                let entries = args.chunks_exact(2).map(|pair| (pair[0], pair[1])).collect();
                self.map_of(entries)
            }
            ("Map" | "ImmutableMap", "entry") => {
                Value::Ref(self.create("java/util/Map$Entry", Native::Entry(arg(0), arg(1))))
            }
            ("Map", "ofEntries") => {
                let entries = self.items(arg(0));
                let entries = entries.into_iter().filter_map(|e| self.entry(e)).collect();
                self.map_of(entries)
            }
            ("Map" | "ImmutableMap", "copyOf") => {
                let entries = match self.native(arg(0)) {
                    Native::Map(table) => table.entries(),
                    _ => Vec::new(),
                };
                self.map_of(entries)
            }
            ("Maps", "newEnumMap" | "newHashMap" | "newLinkedHashMap" | "newConcurrentMap" | "newIdentityHashMap") => {
                self.map_of(Vec::new())
            }
            ("ImmutableMap" | "ImmutableList" | "ImmutableSet" | "ImmutableBiMap", "builder") => {
                let native = placeholder(&format!("com/google/common/collect/{class}"));
                Value::Ref(self.create(&format!("com/google/common/collect/{class}$Builder"), native))
            }
            ("Optional", "of" | "ofNullable") => self.optional(args.first().copied()),
            ("Optional", "empty") => self.optional(None),
            ("Suppliers", "memoize" | "ofInstance") => arg(0),
            ("Util", "make") => {
                let Type::Class(parameter) = signature.parameter(0) else { return Ok(None) };
                if names::class(parameter) == "Supplier" && args.len() == 1 {
                    return self.call_function(arg(0), &[]).map(Some);
                }
                self.call_function(arg(1), &[arg(0)])?;
                arg(0)
            }
            ("Util", "memoize") => arg(0),
            ("Function" | "UnaryOperator", "identity") => {
                self.new_static_function("java/util/Objects", "identity", "(Ljava/lang/Object;)Ljava/lang/Object;")
            }
            ("ThreadLocal", "withInitial") => {
                let value = self.call_function(arg(0), &[])?;
                Value::Ref(self.create("java/lang/ThreadLocal", Native::Always(value)))
            }
            ("Collectors", _) => {
                let collector = self.create("java/util/stream/Collector", Native::None);
                let kind = self.text(name);
                self.set_game_field(collector, "kind", kind);
                for (i, value) in args.iter().enumerate() {
                    self.set_game_field(collector, &format!("argument{i}"), *value);
                }
                Value::Ref(collector)
            }
            _ => return Ok(None),
        }))
    }

    fn entry(&self, value: Value) -> Option<(Value, Value)> {
        match self.native(value) {
            Native::Entry(key, value) => Some((*key, *value)),
            _ => None,
        }
    }

    fn add_all(&mut self, collection: Ref, items: Vec<Value>) {
        let keyed: Vec<_> = items.iter().map(|i| self.key(*i)).collect();
        match &mut self.object_mut(collection).native {
            Native::List(list) => list.extend(items),
            Native::Set(set) => {
                for (key, item) in keyed.into_iter().zip(items) {
                    set.insert(key, (item, item));
                }
            }
            _ => {}
        }
    }

    /// Fills in the usual placeholders of `String.format`.
    fn format(&mut self, pattern: &str, values: &[Value]) -> Result<String> {
        let mut res = String::new();
        let mut values = values.iter();
        let mut rest = pattern;
        while let Some((before, after)) = rest.split_once('%') {
            res += before;
            let end = after.find(|c: char| c.is_ascii_alphabetic() || c == '%').unwrap_or(after.len());
            let (options, tail) = after.split_at(end);
            let mut tail = tail.chars();
            match tail.next() {
                Some('%') | None => res.push('%'),
                Some('n') => res.push('\n'),
                Some(kind) => {
                    let value = values.next().copied().unwrap_or_default();
                    let number = self.unboxed(value);
                    let width = options.split('.').next().unwrap_or_default();
                    let digits = options.split_once('.').and_then(|(_, d)| d.parse::<usize>().ok()).unwrap_or(6);
                    let text = match kind {
                        'f' => format!("{:.*}", digits.min(20), number.double()),
                        'x' => format!("{:x}", number.int()),
                        _ => self.display(value, Type::Class("java/lang/Object"))?,
                    };
                    let size = width.trim_start_matches(['0', '-']).parse::<usize>().unwrap_or(0).min(64);
                    let filler = if width.starts_with('0') { "0" } else { " " };
                    res += &filler.repeat(size.saturating_sub(text.len()));
                    res += &text;
                }
            }
            rest = tail.as_str();
        }
        Ok(res + rest)
    }

    pub(super) fn java_construct(
        &mut self,
        class: &str,
        this: Ref,
        signature: &Signature,
        args: &[Value],
    ) -> Result<bool> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        let native = match class {
            "Object" => return Ok(true),
            "AtomicInteger" | "AtomicLong" | "AtomicBoolean" | "AtomicReference" => {
                let start = match class {
                    "AtomicLong" => Value::Long(arg(0).long()),
                    "AtomicReference" => arg(0),
                    _ => Value::Int(arg(0).int()),
                };
                self.set_game_field(this, "value", start);
                return Ok(true);
            }
            "Enum" => {
                self.set_game_field(this, "name", arg(0));
                self.set_game_field(this, "ordinal", arg(1));
                return Ok(true);
            }
            "String" => Native::Text(self.as_text(arg(0)).unwrap_or_default()),
            "StringBuilder" | "StringBuffer" => {
                Native::TextBuilder(self.as_text(arg(0)).map(|t| t.to_string()).unwrap_or_default())
            }
            _ if letter_of(class).is_some() => Native::Boxed(arg(0)),
            _ if class.contains("Entry") => Native::Entry(arg(0), arg(1)),
            _ => {
                // Also for classes of mods that extend a collection.
                let library = ["java/util/", "it/unimi/dsi/fastutil/"].into_iter();
                let Some(mut native) =
                    library.map(|l| placeholder(&format!("{l}{class}"))).find(|n| !matches!(n, Native::None))
                else {
                    return Ok(false);
                };
                if matches!(signature.parameter(0), Type::Class(_)) {
                    let items = self.items(arg(0));
                    match &mut native {
                        Native::List(list) => *list = items,
                        Native::Set(set) => *set = self.table(items.into_iter().map(|i| (i, i))),
                        Native::Map(map) => {
                            if let Native::Map(other) = self.native(arg(0)) {
                                map.clone_from(other);
                            }
                        }
                        _ => {}
                    }
                }
                native
            }
        };
        self.object_mut(this).native = native;
        Ok(true)
    }

    pub(super) fn java_method(
        &mut self,
        class: &str,
        name: &str,
        signature: &Signature,
        this: Ref,
        args: &[Value],
    ) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        if class.starts_with("Atomic") {
            return Ok(self.atomic_method(this, name, args));
        }
        let found = match &self.object(this).native {
            Native::Text(text) => {
                let text = text.clone();
                self.text_method(&text, name, signature, args)?
            }
            Native::Boxed(value) => {
                let value = *value;
                match name {
                    "intValue" | "shortValue" | "byteValue" | "charValue" => Some(Value::Int(value.int())),
                    "booleanValue" => Some(value),
                    "longValue" => Some(Value::Long(value.long())),
                    "floatValue" => Some(Value::Float(value.float())),
                    "doubleValue" => Some(Value::Double(value.double())),
                    "compareTo" => {
                        let other = self.unboxed(arg(0));
                        Some(Value::Int(value.double().total_cmp(&other.double()) as i32))
                    }
                    _ => None,
                }
            }
            Native::TextBuilder(_) => self.text_builder_method(this, name, signature, args)?,
            Native::Array(items) => match name {
                "clone" => {
                    let copy = Native::Array(items.clone());
                    let class = self.object(this).class.clone();
                    Some(Value::Ref(self.create(&class, copy)))
                }
                _ => None,
            },
            Native::List(_) => self.list_method(this, name, signature, args)?,
            Native::Set(_) => self.set_method(this, name, args)?,
            Native::Map(_) => self.map_method(this, name, args)?,
            Native::Entry(key, value) => match name {
                "getKey" | "getLeft" | "getFirst" => Some(*key),
                "getValue" | "getRight" | "getSecond" => Some(*value),
                _ => None,
            },
            Native::Iterator(items, position) => match name {
                "hasNext" => Some((*position < items.len()).into()),
                "next" | "nextInt" => match items.get(*position).copied() {
                    Some(item) => {
                        if let Native::Iterator(_, position) = &mut self.object_mut(this).native {
                            *position += 1;
                        }
                        Some(item)
                    }
                    None => return Err(self.throw("java/util/NoSuchElementException")),
                },
                _ => None,
            },
            Native::Optional(value) => {
                let value = *value;
                self.optional_method(value, name, args)?
            }
            Native::Class(target) => {
                let target = target.clone();
                self.class_method(&target, name, args)?
            }
            Native::Always(value) => matches!(name, "get" | "getAsInt" | "apply").then_some(*value),
            Native::Function(function) => {
                let function = function.clone();
                self.function_method(&function, this, name, args)?
            }
            _ => None,
        };
        if found.is_some() {
            return Ok(found);
        }
        Ok(Some(match name {
            "equals" => self.equal(Value::Ref(this), arg(0))?.into(),
            "hashCode" => match self.key(Value::Ref(this)) {
                super::value::Key::Text(text) => Value::Int(java::string_hash(&text[1..])),
                _ => Value::Int(this.0 as i32),
            },
            "getClass" | "getDeclaringClass" => {
                let class = self.object(this).class.clone();
                Value::Ref(self.class_object(&class))
            }
            "toString" => {
                let text = self.display(Value::Ref(this), Type::Class("java/lang/Object"))?;
                self.text(&text)
            }
            "name" | "ordinal" if class == "Enum" || matches!(self.object(this).native, Native::Variant(_)) => {
                self.game_field(this, name)
            }
            "compareTo" if class == "Enum" => {
                let other = arg(0).object().map_or(Value::Int(0), |o| self.game_field(o, "ordinal"));
                Value::Int(self.game_field(this, "ordinal").int() - other.int())
            }
            _ => return Ok(None),
        }))
    }

    /// Numbers and references that several threads can change. There is only one here.
    fn atomic_method(&mut self, this: Ref, name: &str, args: &[Value]) -> Option<Value> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        let old = self.game_field(this, "value");
        let sum = |amount: i64| match old {
            Value::Long(old) => Value::Long(old.wrapping_add(amount)),
            old => Value::Int(old.int().wrapping_add(amount as i32)),
        };
        let (new, result) = match name {
            "get" | "getPlain" | "getAcquire" | "intValue" | "longValue" => return Some(old),
            "set" | "lazySet" | "setPlain" | "setRelease" => (arg(0), Value::Null),
            "getAndSet" => (arg(0), old),
            "compareAndSet" if old == arg(0) => (arg(1), true.into()),
            "compareAndSet" => return Some(false.into()),
            "getAndIncrement" => (sum(1), old),
            "getAndDecrement" => (sum(-1), old),
            "getAndAdd" => (sum(arg(0).long()), old),
            "incrementAndGet" => (sum(1), sum(1)),
            "decrementAndGet" => (sum(-1), sum(-1)),
            "addAndGet" => (sum(arg(0).long()), sum(arg(0).long())),
            _ => return None,
        };
        self.set_game_field(this, "value", new);
        Some(result)
    }

    fn class_method(&mut self, target: &str, name: &str, args: &[Value]) -> Result<Option<Value>> {
        let argument = args.first().copied().unwrap_or_default();
        Ok(Some(match name {
            "getName" => self.text(&target.replace('/', ".")),
            "getSimpleName" => {
                let short = names::class(target);
                self.text(short.rsplit('$').next().unwrap_or(short))
            }
            "getEnumConstants" => {
                let items = self.enum_constants(target)?;
                self.array_of(items)
            }
            "isInstance" => self.instance_of(argument, target).into(),
            "cast" => argument,
            "isInterface" => self.is_interface(target).into(),
            "isAssignableFrom" => {
                let other = match self.native(argument) {
                    Native::Class(other) => other.clone(),
                    _ => return Ok(None),
                };
                self.is_subclass(&other, target).into()
            }
            _ => return Ok(None),
        }))
    }

    /// Calls a function, also by the names that the usual interfaces have for combining them.
    fn function_method(
        &mut self,
        function: &Rc<Function>,
        this: Ref,
        name: &str,
        args: &[Value],
    ) -> Result<Option<Value>> {
        let argument = args.first().copied().unwrap_or_default();
        let combined = matches!(name, "andThen" | "compose" | "negate" | "and" | "or");
        if !combined && *function.method == *name {
            return self.call_function(Value::Ref(this), args).map(Some);
        }
        // The order does not matter for what mods do with this, because it is about events.
        Ok(match name {
            "andThen" | "compose" if argument == Value::Null => Some(Value::Ref(this)),
            _ => None,
        })
    }

    fn optional_method(&mut self, value: Option<Value>, name: &str, args: &[Value]) -> Result<Option<Value>> {
        let argument = args.first().copied().unwrap_or_default();
        Ok(Some(match (name, value) {
            ("isPresent", _) => value.is_some().into(),
            ("isEmpty", _) => value.is_none().into(),
            ("get" | "orElseThrow" | "orElse" | "orElseGet", Some(value)) => value,
            ("get" | "orElseThrow", None) => return Err(self.throw("java/util/NoSuchElementException")),
            ("orElse", None) => argument,
            ("orElseGet", None) => self.call_function(argument, &[])?,
            ("ifPresent" | "ifPresentOrElse", Some(value)) => {
                self.call_function(argument, &[value])?;
                Value::Null
            }
            ("ifPresentOrElse", None) => self.call_function(args.get(1).copied().unwrap_or_default(), &[])?,
            ("ifPresent", None) => Value::Null,
            ("map", Some(value)) => {
                let mapped = self.call_function(argument, &[value])?;
                self.optional(Some(mapped))
            }
            ("flatMap", Some(value)) => self.call_function(argument, &[value])?,
            ("filter", Some(value)) => {
                let keep = self.call_function(argument, &[value])?.int() != 0;
                self.optional(Some(value).filter(|_| keep))
            }
            ("map" | "flatMap" | "filter", None) => self.optional(None),
            ("stream", _) => self.list(value.into_iter().collect()),
            _ => return Ok(None),
        }))
    }

    fn text_method(&mut self, text: &str, name: &str, signature: &Signature, args: &[Value]) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        let chars: Vec<char> = text.chars().collect();
        // Parameters of patterns can be a single character.
        let pattern = |vm: &Self, i: usize| -> String {
            match arg(i) {
                Value::Int(c) => char::from_u32(c as u32).unwrap_or_default().to_string(),
                value => match vm.native(value) {
                    Native::TextBuilder(text) => text.clone(),
                    _ => vm.as_text(value).map(|t| t.to_string()).unwrap_or_default(),
                },
            }
        };
        let index = |i: usize| arg(i).int().max(0) as usize;
        let position = |bytes: Option<usize>| Value::Int(bytes.map_or(-1, |b| text[..b].chars().count() as i32));
        Ok(Some(match name {
            "length" => Value::Int(chars.len() as i32),
            "isEmpty" => text.is_empty().into(),
            "isBlank" => text.trim().is_empty().into(),
            // Mods check their own names with patterns, and those are valid.
            "matches" => true.into(),
            "charAt" => match chars.get(index(0)) {
                Some(c) => Value::Int(*c as i32),
                None => return Err(self.throw("java/lang/StringIndexOutOfBoundsException")),
            },
            "substring" | "subSequence" => {
                let end = if args.len() > 1 { arg(1).int() } else { chars.len() as i32 };
                let range = usize::try_from(arg(0).int()).ok().zip(usize::try_from(end).ok());
                match range.and_then(|(start, end)| chars.get(start..end)) {
                    Some(part) => self.text(&part.iter().collect::<String>()),
                    None => return Err(self.throw("java/lang/StringIndexOutOfBoundsException")),
                }
            }
            "startsWith" if args.len() == 1 => text.starts_with(&pattern(self, 0)).into(),
            "endsWith" => text.ends_with(&pattern(self, 0)).into(),
            "contains" => text.contains(&pattern(self, 0)).into(),
            "indexOf" if args.len() == 1 => position(text.find(&pattern(self, 0))),
            "indexOf" => {
                let start = text.char_indices().nth(index(1)).map_or(text.len(), |(i, _)| i);
                position(text[start..].find(&pattern(self, 0)).map(|i| i + start))
            }
            "lastIndexOf" => position(text.rfind(&pattern(self, 0))),
            "replace" => self.text(&text.replace(&pattern(self, 0), &pattern(self, 1))),
            "replaceAll" => self.text(&text.replace(&pattern(self, 0).replace('\\', ""), &pattern(self, 1))),
            "replaceFirst" => {
                let wanted = pattern(self, 0);
                let replacement = pattern(self, 1);
                match (wanted.strip_prefix('^'), wanted.strip_suffix('$')) {
                    (Some(start), _) => match text.strip_prefix(start) {
                        Some(rest) => self.text(&format!("{replacement}{rest}")),
                        None => self.text(text),
                    },
                    (_, Some(end)) => match text.strip_suffix(end) {
                        Some(rest) => self.text(&format!("{rest}{replacement}")),
                        None => self.text(text),
                    },
                    _ => self.text(&text.replacen(&wanted.replace('\\', ""), &replacement, 1)),
                }
            }
            "split" => {
                let parts = split(text, &pattern(self, 0));
                let parts = parts.iter().map(|p| self.text(p)).collect();
                self.array_of(parts)
            }
            "toLowerCase" => self.text(&text.to_lowercase()),
            "toUpperCase" => self.text(&text.to_uppercase()),
            "trim" | "strip" => self.text(text.trim()),
            "concat" => self.text(&format!("{text}{}", pattern(self, 0))),
            "repeat" if index(0).saturating_mul(text.len()) < 1 << 20 => self.text(&text.repeat(index(0))),
            "toString" | "intern" => self.text(text),
            "equalsIgnoreCase" => text.eq_ignore_ascii_case(&pattern(self, 0)).into(),
            "compareTo" => Value::Int(text.cmp(&pattern(self, 0)) as i32),
            "hashCode" => Value::Int(java::string_hash(text)),
            "toCharArray" => {
                let items = chars.iter().map(|c| Value::Int(*c as i32)).collect();
                Value::Ref(self.create("[C", Native::Array(items)))
            }
            "formatted" => {
                let values = self.variable_arguments(signature, args);
                let text = self.format(text, &values)?;
                self.text(&text)
            }
            _ => return Ok(None),
        }))
    }

    fn text_builder_method(
        &mut self,
        this: Ref,
        name: &str,
        signature: &Signature,
        args: &[Value],
    ) -> Result<Option<Value>> {
        let addition = match name {
            "append" => self.display(args.first().copied().unwrap_or_default(), signature.parameter(0))?,
            _ => String::new(),
        };
        let Native::TextBuilder(text) = &mut self.object_mut(this).native else { return Ok(None) };
        Ok(Some(match name {
            "append" => {
                if text.len() < 1 << 20 {
                    text.push_str(&addition);
                }
                Value::Ref(this)
            }
            "toString" => {
                let text = text.clone();
                self.text(&text)
            }
            "length" => Value::Int(text.chars().count() as i32),
            "isEmpty" => text.is_empty().into(),
            "reverse" => {
                *text = text.chars().rev().collect();
                Value::Ref(this)
            }
            "setLength" => {
                let length = args.first().map_or(0, |a| a.int().max(0) as usize);
                *text = text.chars().take(length).collect();
                Value::Null
            }
            _ => return Ok(None),
        }))
    }

    /// The items for which a function returns `wanted`.
    fn filter(&mut self, items: &[Value], test: Value, wanted: bool) -> Result<Vec<Value>> {
        let mut res = Vec::new();
        for item in items {
            if (self.call_function(test, &[*item])?.int() != 0) == wanted {
                res.push(*item);
            }
        }
        Ok(res)
    }

    fn position(&mut self, items: &[Value], wanted: Value) -> Result<Option<usize>> {
        for (i, item) in items.iter().enumerate() {
            if self.equal(*item, wanted)? {
                return Ok(Some(i));
            }
        }
        Ok(None)
    }

    fn replace_items(&mut self, list: Ref, items: Vec<Value>) {
        self.object_mut(list).native = Native::List(items);
    }

    fn list_method(&mut self, this: Ref, name: &str, signature: &Signature, args: &[Value]) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        // Adding and reading single items is common, so that must not copy the list.
        if let Native::List(items) = &mut self.object_mut(this).native {
            let count = items.len();
            let index = usize::try_from(arg(0).int()).ok();
            match name {
                "add" | "addLast" | "offer" | "push" | "addAll" if args.len() == 1 && name != "addAll" => {
                    if signature.result() != Type::Void || name != "push" {
                        items.push(arg(0));
                    } else {
                        items.insert(0, arg(0));
                    }
                    let is_builder = self.object(this).class.ends_with("$Builder");
                    return Ok(Some(if is_builder { Value::Ref(this) } else { Value::Int(1) }));
                }
                "get" | "getInt" | "getFloat" | "getDouble" => {
                    return match index.and_then(|i| items.get(i).copied()) {
                        Some(item) => Ok(Some(item)),
                        None => Err(self.throw("java/lang/IndexOutOfBoundsException")),
                    };
                }
                "size" => return Ok(Some(Value::Int(count as i32))),
                "count" => return Ok(Some(Value::Long(count as i64))),
                "isEmpty" => return Ok(Some((count == 0).into())),
                "set" => {
                    if let Some(place) = index.and_then(|i| items.get_mut(i)) {
                        return Ok(Some(std::mem::replace(place, arg(1))));
                    }
                }
                "add" => {
                    items.insert(index.unwrap_or(0).min(count), arg(1));
                    return Ok(Some(Value::Null));
                }
                "addFirst" => {
                    items.insert(0, arg(0));
                    return Ok(Some(Value::Null));
                }
                "clear" => {
                    items.clear();
                    return Ok(Some(Value::Null));
                }
                _ => {}
            }
        }
        let items = self.items(Value::Ref(this));
        self.sequence_method(this, items, name, signature, args)
    }

    /// The methods of lists and streams that need a copy of the items.
    fn sequence_method(
        &mut self,
        this: Ref,
        mut items: Vec<Value>,
        name: &str,
        signature: &Signature,
        args: &[Value],
    ) -> Result<Option<Value>> {
        let function = args.first().copied().unwrap_or_default();
        Ok(Some(match name {
            "addAll" => {
                items = self.items(args.last().copied().unwrap_or_default());
                let is_builder = self.object(this).class.ends_with("$Builder");
                self.add_all(this, items);
                if is_builder {
                    Value::Ref(this)
                } else {
                    Value::Int(1)
                }
            }
            "contains" => self.position(&items, function)?.is_some().into(),
            "indexOf" => Value::Int(self.position(&items, function)?.map_or(-1, |i| i as i32)),
            "remove" | "removeFirst" | "removeLast" | "pop" | "poll" => {
                let index = match (name, signature.parameter(0)) {
                    ("removeLast", _) => items.len().checked_sub(1),
                    ("remove", Type::Primitive(_)) => usize::try_from(function.int()).ok(),
                    ("remove", _) if !args.is_empty() => self.position(&items, function)?,
                    _ => Some(0),
                };
                let removed = index.filter(|i| *i < items.len()).map(|i| items.remove(i));
                self.replace_items(this, items);
                if signature.result() == Type::Primitive(b'Z') {
                    removed.is_some().into()
                } else {
                    removed.unwrap_or_default()
                }
            }
            "removeIf" => {
                let kept = self.filter(&items, function, false)?;
                let changed = kept.len() != items.len();
                self.replace_items(this, kept);
                changed.into()
            }
            "iterator" | "listIterator" => Value::Ref(self.create("java/util/Iterator", Native::Iterator(items, 0))),
            "forEach" | "forEachOrdered" | "peek" => {
                for item in &items {
                    self.call_function(function, &[*item])?;
                }
                if name == "peek" {
                    Value::Ref(this)
                } else {
                    Value::Null
                }
            }
            "getFirst" | "getLast" | "peekFirst" | "peekLast" | "first" | "last" => {
                let item = if name.ends_with("ast") { items.last() } else { items.first() };
                match item {
                    Some(item) => *item,
                    None if name.starts_with("peek") => Value::Null,
                    None => return Err(self.throw("java/util/NoSuchElementException")),
                }
            }
            "stream" | "parallelStream" | "sequential" | "sorted" | "boxed" | "build" | "toList" | "unordered"
            | "asLongStream" => self.list(items),
            "sort" => Value::Null,
            "reversed" => {
                items.reverse();
                self.list(items)
            }
            "subList" => {
                let end = args.get(1).map_or(0, |a| a.int().max(0) as usize).min(items.len());
                let start = (function.int().max(0) as usize).min(end);
                self.list(items[start..end].to_vec())
            }
            "limit" => {
                items.truncate(function.long().max(0) as usize);
                self.list(items)
            }
            "skip" => {
                let count = (function.long().max(0) as usize).min(items.len());
                self.list(items.split_off(count))
            }
            "toArray" => self.array_of(items),
            "filter" => {
                let kept = self.filter(&items, function, true)?;
                self.list(kept)
            }
            "map" | "mapToObj" | "mapToInt" | "mapToDouble" => {
                for item in &mut items {
                    *item = self.call_function(function, &[*item])?;
                }
                self.list(items)
            }
            "flatMap" => {
                let mut res = Vec::new();
                for item in items {
                    let inner = self.call_function(function, &[item])?;
                    res.extend(self.items(inner));
                }
                self.list(res)
            }
            "distinct" => {
                let table = self.table(items.into_iter().map(|i| (i, i)));
                self.list(table.keys())
            }
            "anyMatch" => (!self.filter(&items, function, true)?.is_empty()).into(),
            "noneMatch" => self.filter(&items, function, true)?.is_empty().into(),
            "allMatch" => self.filter(&items, function, false)?.is_empty().into(),
            "findFirst" | "findAny" => self.optional(items.first().copied()),
            "sum" => Value::Int(items.iter().fold(0, |sum, i| sum.wrapping_add(self.unboxed(*i).int()))),
            "collect" => return self.collect(items, function).map(Some),
            _ => return Ok(None),
        }))
    }

    fn collect(&mut self, items: Vec<Value>, collector: Value) -> Result<Value> {
        let Some(collector) = collector.object() else { return Ok(self.list(items)) };
        let kind = self.game_field(collector, "kind");
        let kind = self.as_text(kind).unwrap_or_default();
        let argument = |vm: &Self, i: usize| vm.game_field(collector, &format!("argument{i}"));
        Ok(match &*kind {
            "toSet" | "toUnmodifiableSet" => self.set_of(items),
            "toMap" | "toUnmodifiableMap" => {
                let mut entries = Vec::new();
                for item in items {
                    let key = self.call_function(argument(self, 0), &[item])?;
                    entries.push((key, self.call_function(argument(self, 1), &[item])?));
                }
                self.map_of(entries)
            }
            "groupingBy" => {
                let mut groups = Table::default();
                for item in items {
                    let name = self.call_function(argument(self, 0), &[item])?;
                    let key = self.key(name);
                    match groups.get(&key).and_then(Value::object) {
                        Some(group) => self.add_all(group, vec![item]),
                        None => {
                            let group = self.list(vec![item]);
                            groups.insert(key, (name, group));
                        }
                    }
                }
                Value::Ref(self.create("java/util/LinkedHashMap", Native::Map(groups)))
            }
            "joining" => {
                let separator = self.as_text(argument(self, 0)).unwrap_or_default();
                let mut parts = Vec::new();
                for item in items {
                    parts.push(self.display(item, Type::Class("java/lang/Object"))?);
                }
                self.text(&parts.join(&separator))
            }
            "toCollection" => {
                let collection = self.call_function(argument(self, 0), &[])?;
                if let Some(object) = collection.object() {
                    self.add_all(object, items);
                }
                collection
            }
            _ => self.list(items),
        })
    }

    fn set_method(&mut self, this: Ref, name: &str, args: &[Value]) -> Result<Option<Value>> {
        let argument = args.first().copied().unwrap_or_default();
        let key = self.key(argument);
        let is_builder = self.object(this).class.ends_with("$Builder");
        let Native::Set(set) = &mut self.object_mut(this).native else { return Ok(None) };
        Ok(Some(match name {
            "add" => {
                let is_new = set.insert(key, (argument, argument)).is_none();
                if is_builder {
                    Value::Ref(this)
                } else {
                    is_new.into()
                }
            }
            "contains" => set.get(&key).is_some().into(),
            "remove" => set.remove(&key).is_some().into(),
            "size" => Value::Int(set.len() as i32),
            "isEmpty" => (set.len() == 0).into(),
            "clear" => {
                set.clear();
                Value::Null
            }
            "build" => Value::Ref(this),
            _ => {
                let items = set.keys();
                let signature = Signature { parameters: Vec::new(), result: "V".into() };
                return self.sequence_method(this, items, name, &signature, args);
            }
        }))
    }

    fn map_method(&mut self, this: Ref, name: &str, args: &[Value]) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        let key = self.key(arg(0));
        let is_builder = self.object(this).class.ends_with("$Builder");
        let Native::Map(map) = &mut self.object_mut(this).native else { return Ok(None) };
        let old = map.get(&key);
        Ok(Some(match name {
            "get" | "getInt" | "getFloat" | "getBoolean" | "getDouble" => match old {
                Some(value) => value,
                None => self.game_field(this, "default"),
            },
            "put" | "putAll" if is_builder && args.len() == 2 => {
                map.insert(key, (arg(0), arg(1)));
                Value::Ref(this)
            }
            "put" | "replace" => map.insert(key, (arg(0), arg(1))).unwrap_or_default(),
            "defaultReturnValue" => {
                self.set_game_field(this, "default", arg(0));
                Value::Null
            }
            "putIfAbsent" => {
                if old.is_none() {
                    map.insert(key, (arg(0), arg(1)));
                }
                old.unwrap_or_default()
            }
            "getOrDefault" => old.unwrap_or(arg(1)),
            "containsKey" => old.is_some().into(),
            "remove" => map.remove(&key).unwrap_or_default(),
            "size" => Value::Int(map.len() as i32),
            "isEmpty" => (map.len() == 0).into(),
            "clear" => {
                map.clear();
                Value::Null
            }
            "keySet" => {
                let keys = map.keys();
                self.set_of(keys)
            }
            "values" => {
                let values = map.values();
                self.list(values)
            }
            "entrySet" | "object2IntEntrySet" | "object2ObjectEntrySet" => {
                let entries = map.entries();
                let entry = |(k, v)| Value::Ref(self.create("java/util/Map$Entry", Native::Entry(k, v)));
                let entries = entries.into_iter().map(entry).collect();
                self.list(entries)
            }
            "containsValue" => {
                let values = map.values();
                self.position(&values, arg(0))?.is_some().into()
            }
            "forEach" => {
                for (key, value) in map.entries() {
                    self.call_function(arg(0), &[key, value])?;
                }
                Value::Null
            }
            "putAll" => {
                let entries = match self.native(arg(0)) {
                    Native::Map(other) => other.entries(),
                    _ => Vec::new(),
                };
                for (key, value) in entries {
                    let name = self.key(key);
                    if let Native::Map(map) = &mut self.object_mut(this).native {
                        map.insert(name, (key, value));
                    }
                }
                if is_builder {
                    Value::Ref(this)
                } else {
                    Value::Null
                }
            }
            "computeIfAbsent" | "computeIfPresent" | "compute" | "merge" => {
                let value = match (name, old) {
                    ("computeIfAbsent", Some(old)) => return Ok(Some(old)),
                    ("computeIfPresent", None) => return Ok(Some(Value::Null)),
                    ("computeIfAbsent", None) => self.call_function(arg(1), &[arg(0)])?,
                    ("merge", None) => arg(1),
                    ("merge", Some(old)) => self.call_function(arg(2), &[old, arg(1)])?,
                    (_, old) => self.call_function(arg(1), &[arg(0), old.unwrap_or_default()])?,
                };
                if let Native::Map(map) = &mut self.object_mut(this).native {
                    map.insert(key, (arg(0), value));
                }
                value
            }
            "build" | "buildOrThrow" | "buildKeepingLast" => {
                let entries = map.entries();
                self.map_of(entries)
            }
            _ => return Ok(None),
        }))
    }
}

fn parse_number(text: &str, letter: u8) -> Value {
    match letter {
        b'Z' => text.eq_ignore_ascii_case("true").into(),
        _ => convert(Value::Double(text.trim().parse().unwrap_or(0.0)), letter),
    }
}

/// The functions of `Math` and the similar class of the game. The result has the type that the
/// signature says.
fn math(name: &str, signature: &Signature, args: &[Value]) -> Option<Value> {
    let Type::Primitive(letter) = signature.result() else { return None };
    let x = args.first().copied().unwrap_or_default();
    let is_whole = args.iter().all(|a| matches!(a, Value::Int(_) | Value::Long(_)));
    if is_whole {
        let v: Vec<i64> = args.iter().map(|a| a.long()).collect();
        let whole = match (name, &v[..]) {
            ("min", [a, b]) => Some(*a.min(b)),
            ("max", [a, b]) => Some(*a.max(b)),
            ("clamp", [v, min, max]) => Some(*v.max(min).min(max)),
            ("abs", [v]) => Some(v.wrapping_abs()),
            ("sum", [a, b]) => Some(a.wrapping_add(*b)),
            ("floorMod" | "positiveModulo", [a, b]) if *b != 0 => Some(a.wrapping_rem_euclid(*b)),
            ("floorDiv" | "intFloorDiv", [a, b]) if *b != 0 => Some(a.wrapping_div_euclid(*b)),
            ("signum" | "sign", [v]) => Some(v.signum()),
            _ => None,
        };
        if let Some(value) = whole {
            return Some(convert(Value::Long(value), letter));
        }
    }
    let v: Vec<f64> = args.iter().map(|a| a.double()).collect();
    let wrap = |degrees: f64| {
        let angle = degrees.rem_euclid(360.0);
        if angle >= 180.0 {
            angle - 360.0
        } else {
            angle
        }
    };
    let value = match (name, &v[..]) {
        ("sin", [v]) => v.sin(),
        ("cos", [v]) => v.cos(),
        ("tan", [v]) => v.tan(),
        ("asin", [v]) => v.asin(),
        ("acos", [v]) => v.acos(),
        ("atan", [v]) => v.atan(),
        ("atan2", [y, x]) => y.atan2(*x),
        ("sqrt", [v]) => v.sqrt(),
        ("cbrt", [v]) => v.cbrt(),
        ("exp", [v]) => v.exp(),
        ("log", [v]) => v.ln(),
        ("pow", [a, b]) => a.powf(*b),
        ("hypot", [a, b]) => a.hypot(*b),
        ("abs", [v]) => v.abs(),
        ("signum" | "sign", [v]) => {
            if *v == 0.0 {
                0.0
            } else {
                v.signum()
            }
        }
        ("min", [a, b]) => a.min(*b),
        ("max", [a, b]) => a.max(*b),
        ("floor" | "lfloor", [v]) => v.floor(),
        ("ceil" | "ceilLong", [v]) => v.ceil(),
        ("round" | "rint", [v]) => (v + 0.5).floor(),
        ("toRadians", [v]) => v.to_radians(),
        ("toDegrees", [v]) => v.to_degrees(),
        ("fma", [a, b, c]) => a * b + c,
        ("clamp", [v, min, max]) => v.max(*min).min(*max),
        ("lerp", [t, a, b]) => a + t * (b - a),
        ("clampedLerp", [a, b, t]) => a + t.clamp(0.0, 1.0) * (b - a),
        ("inverseLerp", [v, a, b]) => (v - a) / (b - a),
        ("rotLerp", [t, a, b]) => a + t * wrap(b - a),
        ("wrapDegrees", [v]) => wrap(*v),
        ("degreesDifference", [a, b]) => wrap(b - a),
        ("frac", [v]) => v - v.floor(),
        ("square", [v]) => v * v,
        ("smoothstep", [v]) => v * v * v * (v * (v * 6.0 - 15.0) + 10.0),
        ("invSqrt" | "fastInvSqrt", [v]) => 1.0 / v.sqrt(),
        ("positiveModulo", [a, b]) => a.rem_euclid(*b),
        ("random", _) => 0.0,
        ("hsvToRgb", [h, s, v]) => return Some(Value::Int(hsv_to_rgb(*h, *s, *v))),
        ("equal", [a, b]) => return Some(((a - b).abs() < 1.0e-5).into()),
        ("nextInt" | "nextFloat" | "nextDouble" | "randomBetween" | "randomBetweenInclusive", _) => {
            args.get(1).map_or(0.0, |a| a.double())
        }
        _ => return None,
    };
    // Keeps large whole numbers exact.
    if let (Value::Int(_) | Value::Long(_), "floor" | "ceil" | "round") = (x, name) {
        return Some(convert(x, letter));
    }
    Some(convert(Value::Double(value), letter))
}

fn hsv_to_rgb(h: f64, s: f64, v: f64) -> i32 {
    let channel = |n: f64| {
        let k = (n + h * 6.0).rem_euclid(6.0);
        let value = v - v * s * k.min(4.0 - k).clamp(0.0, 1.0);
        (value * 255.0).clamp(0.0, 255.0) as i32
    };
    channel(5.0) << 16 | channel(3.0) << 8 | channel(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_have_the_type_of_the_result() {
        let signature = |result: &str| Signature { parameters: Vec::new(), result: result.into() };
        assert_eq!(math("max", &signature("I"), &[Value::Int(3), Value::Int(7)]), Some(Value::Int(7)));
        assert_eq!(math("floor", &signature("I"), &[Value::Float(-1.5)]), Some(Value::Int(-2)));
        assert_eq!(
            math("lerp", &signature("F"), &[Value::Float(0.5), Value::Float(1.0), Value::Float(3.0)]),
            Some(Value::Float(2.0))
        );
        assert_eq!(math("floorMod", &signature("J"), &[Value::Long(-1), Value::Long(100)]), Some(Value::Long(99)));
        assert_eq!(math("wrapDegrees", &signature("F"), &[Value::Float(270.0)]), Some(Value::Float(-90.0)));
        assert_eq!(math("unknown", &signature("F"), &[]), None);
    }

    #[test]
    fn colors_from_hue() {
        assert_eq!(hsv_to_rgb(0.0, 1.0, 1.0), 0xff_00_00);
        assert_eq!(hsv_to_rgb(1.0 / 3.0, 1.0, 1.0), 0x00_ff_00);
        assert_eq!(hsv_to_rgb(0.5, 0.0, 1.0), 0xff_ff_ff);
    }
}
