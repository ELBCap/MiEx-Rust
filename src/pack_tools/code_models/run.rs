//! The instructions of the machine.

use super::classfile::{Constant, HandleKind, MemberRef, Type};
use super::value::{Function, Native, Object, Ref, Value};
use super::vm::{convert, zero, Class, Flow, Result, Vm};
use crate::util::java;
use std::rc::Rc;

pub(super) const MAX_ARRAY: i32 = 1 << 20;

/// The variables and the stack of a running method.
struct Frame<'a> {
    class: &'a Class,
    code: &'a [u8],
    /// The position of the next byte.
    pc: usize,
    locals: Vec<Value>,
    stack: Vec<Value>,
}

/// What an instruction leads to.
enum Step {
    Next,
    Return(Value),
}

impl Frame<'_> {
    fn u8(&mut self) -> u8 {
        self.pc += 1;
        self.code.get(self.pc - 1).copied().unwrap_or(0)
    }

    fn u16(&mut self) -> u16 {
        u16::from_be_bytes([self.u8(), self.u8()])
    }

    fn i32(&mut self) -> i32 {
        i32::from_be_bytes([self.u8(), self.u8(), self.u8(), self.u8()])
    }

    fn pop(&mut self) -> Value {
        self.stack.pop().unwrap_or_default()
    }

    fn push(&mut self, value: Value) {
        self.stack.push(value);
    }

    fn pop_many(&mut self, count: usize) -> Vec<Value> {
        self.stack.split_off(self.stack.len().saturating_sub(count))
    }

    fn local(&self, index: usize) -> Value {
        self.locals.get(index).copied().unwrap_or_default()
    }

    fn set_local(&mut self, index: usize, value: Value) {
        if index >= self.locals.len() {
            self.locals.resize(index + 1, Value::Null);
        }
        self.locals[index] = value;
    }

    /// Goes to a position relative to the instruction at `start`.
    fn jump(&mut self, start: usize, offset: i32) {
        self.pc = usize::try_from(start as i64 + i64::from(offset)).unwrap_or(self.code.len());
    }

    fn jump_if(&mut self, start: usize, condition: bool) {
        let offset = self.u16() as i16;
        if condition {
            self.jump(start, offset.into());
        }
    }

    fn member(&self, index: u16) -> Option<Rc<MemberRef>> {
        match self.class.file.constant(index) {
            Constant::Member(member) => Some(member.clone()),
            _ => None,
        }
    }

    fn class_name(&self, index: u16) -> Rc<str> {
        match self.class.file.constant(index) {
            Constant::Class(name) => name.clone(),
            _ => "java/lang/Object".into(),
        }
    }

    /// Inserts copies of the topmost `count` slots below another `below` slots.
    fn duplicate(&mut self, count: usize, below: usize) {
        let take = |frame: &Self, end: usize, mut slots: usize| {
            let mut start = end;
            while slots > 0 && start > 0 {
                start -= 1;
                slots = slots.saturating_sub(if frame.stack[start].is_wide() { 2 } else { 1 });
            }
            start
        };
        let start = take(self, self.stack.len(), count);
        let target = take(self, start, below);
        let copy = self.stack[start..].to_vec();
        self.stack.splice(target..target, copy);
    }
}

impl Vm {
    pub(super) fn interpret(&mut self, class: &Class, method: usize, arguments: Vec<Value>) -> Result<Value> {
        let method = &class.file.methods[method];
        let Some(code) = &method.code else {
            let signature = self.signature(&method.descriptor);
            return Ok(self.placeholder(signature.result()));
        };
        let mut locals = Vec::with_capacity(code.max_locals.into());
        for argument in arguments {
            locals.push(argument);
            if argument.is_wide() {
                locals.push(Value::Null);
            }
        }
        let mut frame = Frame { class, code: &code.bytes, pc: 0, locals, stack: Vec::new() };
        loop {
            if self.steps == 0 || frame.pc >= code.bytes.len() {
                return Err(Flow::Stopped);
            }
            self.steps -= 1;
            let start = frame.pc;
            let covers = |h: &&super::classfile::ExceptionHandler| (h.start..h.end).contains(&(start as u16));
            let catches = code.handlers.iter().filter(covers).any(|h| h.class.is_some());
            self.catchers += u32::from(catches);
            let step = self.step(&mut frame);
            self.catchers -= u32::from(catches);
            match step {
                Ok(Step::Next) => {}
                Ok(Step::Return(value)) => return Ok(value),
                Err(Flow::Stopped) => return Err(Flow::Stopped),
                Err(Flow::Thrown(exception)) => {
                    let name = self.object(exception).class.clone();
                    let mut handlers = code.handlers.iter().filter(covers);
                    let handler = handlers.find(|h| h.class.as_ref().is_none_or(|c| self.is_exception(&name, c)));
                    let is_call = matches!(code.bytes.get(start), Some(0xb2..=0xba));
                    if let Some(handler) = handler {
                        frame.stack.clear();
                        frame.push(Value::Ref(exception));
                        frame.pc = handler.target.into();
                    } else if self.catchers > 0 || !is_call {
                        return Err(Flow::Thrown(exception));
                    } else {
                        // Nobody cares, so the game would crash. It does not, so that is most
                        // likely because of something that is missing here.
                        self.skip_call(&mut frame, start);
                    }
                }
            }
        }
    }

    fn is_exception(&mut self, name: &str, class: &str) -> bool {
        matches!(class, "java/lang/Throwable" | "java/lang/Exception" | "java/lang/RuntimeException")
            || self.is_subclass(name, class)
    }

    /// Continues after a call or access that failed, as if it had returned nothing useful. Its
    /// arguments are gone from the stack already.
    fn skip_call(&mut self, frame: &mut Frame, start: usize) {
        frame.pc = start;
        let opcode = frame.u8();
        let index = frame.u16();
        frame.pc = start + if opcode >= 0xb9 { 5 } else { 3 };
        let descriptor = match frame.class.file.constant(index) {
            Constant::Member(member) => member.descriptor.clone(),
            Constant::Dynamic(_, _, descriptor) => descriptor.clone(),
            _ => return,
        };
        let signature = self.signature(&descriptor);
        if !matches!(opcode, 0xb3 | 0xb5) && signature.result() != Type::Void {
            let value = self.placeholder(signature.result());
            frame.push(value);
        }
    }

    fn array(&mut self, value: Value) -> Result<&mut Vec<Value>> {
        let fail = value.object().is_none_or(|o| !matches!(self.object(o).native, Native::Array(_)));
        if fail {
            return Err(self.throw("java/lang/NullPointerException"));
        }
        match value.object().map(|o| &mut self.object_mut(o).native) {
            Some(Native::Array(items)) => Ok(items),
            _ => Err(Flow::Stopped),
        }
    }

    fn load_item(&mut self, frame: &mut Frame) -> Result<()> {
        let index = frame.pop().int();
        let array = frame.pop();
        let item = usize::try_from(index).ok().and_then(|i| self.array(array).map(|a| a.get(i).copied()).transpose());
        match item {
            Some(item) => frame.push(item?),
            None => return Err(self.throw("java/lang/ArrayIndexOutOfBoundsException")),
        }
        Ok(())
    }

    fn store_item(&mut self, frame: &mut Frame, letter: Option<u8>) -> Result<()> {
        let value = frame.pop();
        let index = frame.pop().int();
        let array = frame.pop();
        let value = letter.map_or(value, |l| narrow(value, l));
        let place = self.array(array)?;
        match usize::try_from(index).ok().and_then(|i| place.get_mut(i)) {
            Some(place) => *place = value,
            None => return Err(self.throw("java/lang/ArrayIndexOutOfBoundsException")),
        }
        Ok(())
    }

    /// Creates an array with several dimensions. `descriptor` is that of the array.
    fn create_array(&mut self, descriptor: &str, sizes: &[i32]) -> Result<Value> {
        let Some((size, inner)) = sizes.split_first() else { return Ok(Value::Null) };
        if !(0..=MAX_ARRAY).contains(size) {
            return Err(self.throw("java/lang/NegativeArraySizeException"));
        }
        // An array of arrays can be much larger than its parts.
        self.steps = self.steps.saturating_sub(*size as u64 / 8);
        let item = descriptor.strip_prefix('[').unwrap_or(descriptor);
        let items = if inner.is_empty() {
            vec![zero(Type::parse(item)); *size as usize]
        } else {
            (0..*size).map(|_| self.create_array(item, inner)).collect::<Result<_>>()?
        };
        Ok(Value::Ref(self.create(descriptor, Native::Array(items))))
    }

    fn load_constant(&mut self, frame: &mut Frame, index: u16) -> Result<()> {
        let value = match frame.class.file.constant(index) {
            Constant::Integer(v) => Value::Int(*v),
            Constant::Float(v) => Value::Float(*v),
            Constant::Long(v) => Value::Long(*v),
            Constant::Double(v) => Value::Double(*v),
            Constant::String(text) => self.text(text),
            Constant::Class(name) => Value::Ref(self.class_object(name)),
            _ => Value::Null,
        };
        frame.push(value);
        Ok(())
    }

    fn cast(&mut self, value: Value, class: &Rc<str>) {
        let Some(object) = value.object() else { return };
        // Placeholders become what the program expects. Their old class was only a guess.
        let is_vague = matches!(self.object(object).native, Native::None)
            && self.object(object).id.is_none()
            && !self.is_subclass(&self.object(object).class.clone(), class);
        if is_vague && !class.starts_with('[') {
            if let Value::Ref(new) = self.placeholder(Type::Class(class)) {
                let native = std::mem::take(&mut self.object_mut(new).native);
                let id = self.class_id(class);
                let object: &mut Object = self.object_mut(object);
                object.class = class.clone();
                object.id = id;
                object.native = native;
            }
        }
    }

    pub fn instance_of(&mut self, value: Value, class: &str) -> bool {
        let Some(object) = value.object() else { return false };
        let own = self.object(object).class.clone();
        if own.starts_with('[') || class.starts_with('[') {
            return own.starts_with('[') && class.starts_with('[');
        }
        self.is_subclass(&own, class)
    }

    fn step(&mut self, frame: &mut Frame) -> Result<Step> {
        let start = frame.pc;
        if start >= frame.code.len() {
            return Err(self.throw("java/lang/VerifyError"));
        }
        let opcode = frame.u8();
        match opcode {
            0x00 => {}
            0x01 => frame.push(Value::Null),
            0x02..=0x08 => frame.push(Value::Int(i32::from(opcode) - 3)),
            0x09 | 0x0a => frame.push(Value::Long(i64::from(opcode) - 9)),
            0x0b..=0x0d => frame.push(Value::Float(f32::from(opcode - 0x0b))),
            0x0e | 0x0f => frame.push(Value::Double(f64::from(opcode - 0x0e))),
            0x10 => {
                let value = frame.u8() as i8;
                frame.push(Value::Int(value.into()));
            }
            0x11 => {
                let value = frame.u16() as i16;
                frame.push(Value::Int(value.into()));
            }
            0x12 => {
                let index = frame.u8();
                self.load_constant(frame, index.into())?;
            }
            0x13 | 0x14 => {
                let index = frame.u16();
                self.load_constant(frame, index)?;
            }
            0x15..=0x19 => {
                let index = frame.u8();
                frame.push(frame.local(index.into()));
            }
            0x1a..=0x2d => frame.push(frame.local(usize::from(opcode - 0x1a) % 4)),
            0x2e..=0x35 => self.load_item(frame)?,
            0x36..=0x3a => {
                let index = frame.u8();
                let value = frame.pop();
                frame.set_local(index.into(), value);
            }
            0x3b..=0x4e => {
                let value = frame.pop();
                frame.set_local(usize::from(opcode - 0x3b) % 4, value);
            }
            0x54 => self.store_item(frame, Some(b'B'))?,
            0x55 => self.store_item(frame, Some(b'C'))?,
            0x56 => self.store_item(frame, Some(b'S'))?,
            0x4f..=0x53 => self.store_item(frame, None)?,
            0x57 => {
                frame.pop();
            }
            0x58 => {
                if !frame.pop().is_wide() {
                    frame.pop();
                }
            }
            0x59..=0x5b => frame.duplicate(1, usize::from(opcode - 0x59)),
            0x5c..=0x5e => frame.duplicate(2, usize::from(opcode - 0x5c)),
            0x5f => {
                let (b, a) = (frame.pop(), frame.pop());
                frame.push(b);
                frame.push(a);
            }
            0x60..=0x83 => self.calculate(frame, opcode)?,
            0x84 => {
                let index = frame.u8().into();
                let amount = frame.u8() as i8;
                frame.set_local(index, Value::Int(frame.local(index).int().wrapping_add(amount.into())));
            }
            0x85..=0x93 => {
                let value = frame.pop();
                frame.push(match opcode {
                    0x85 | 0x8c | 0x8f => Value::Long(value.long()),
                    0x86 | 0x89 | 0x90 => Value::Float(value.float()),
                    0x87 | 0x8a | 0x8d => Value::Double(value.double()),
                    0x91 => narrow(value, b'B'),
                    0x92 => narrow(value, b'C'),
                    0x93 => narrow(value, b'S'),
                    _ => Value::Int(value.int()),
                });
            }
            0x94..=0x98 => {
                let (b, a) = (frame.pop(), frame.pop());
                let order = match opcode {
                    0x94 => Some(a.long().cmp(&b.long())),
                    0x95 | 0x96 => a.float().partial_cmp(&b.float()),
                    _ => a.double().partial_cmp(&b.double()),
                };
                let undefined = if matches!(opcode, 0x95 | 0x97) { -1 } else { 1 };
                frame.push(Value::Int(order.map_or(undefined, |o| o as i32)));
            }
            0x99..=0x9e => {
                let value = frame.pop().int();
                frame.jump_if(start, compare(opcode - 0x99, value, 0));
            }
            0x9f..=0xa4 => {
                let (b, a) = (frame.pop().int(), frame.pop().int());
                frame.jump_if(start, compare(opcode - 0x9f, a, b));
            }
            0xa5 | 0xa6 => {
                let (b, a) = (frame.pop(), frame.pop());
                frame.jump_if(start, (a == b) == (opcode == 0xa5));
            }
            0xa7 => frame.jump_if(start, true),
            0xaa => {
                let value = frame.pop().int();
                frame.pc = frame.pc.next_multiple_of(4);
                let default = frame.i32();
                let (low, high) = (frame.i32(), frame.i32());
                let mut offset = default;
                if (low..=high).contains(&value) {
                    frame.pc += 4 * (i64::from(value) - i64::from(low)) as usize;
                    offset = frame.i32();
                }
                frame.jump(start, offset);
            }
            0xab => {
                let value = frame.pop().int();
                frame.pc = frame.pc.next_multiple_of(4);
                let mut offset = frame.i32();
                let count = frame.i32();
                for _ in 0..count.clamp(0, 1 << 16) {
                    let (key, target) = (frame.i32(), frame.i32());
                    if key == value {
                        offset = target;
                        break;
                    }
                }
                frame.jump(start, offset);
            }
            0xac..=0xb0 => return Ok(Step::Return(frame.pop())),
            0xb1 => return Ok(Step::Return(Value::Null)),
            0xb2 => {
                let index = frame.u16();
                if let Some(member) = frame.member(index) {
                    let value = self.get_static(&member)?;
                    frame.push(value);
                }
            }
            0xb3 => {
                let index = frame.u16();
                let value = frame.pop();
                if let Some(member) = frame.member(index) {
                    self.put_static(&member, value)?;
                }
            }
            0xb4 => {
                let index = frame.u16();
                let object = frame.pop();
                let Some(object) = object.object() else {
                    return Err(self.throw("java/lang/NullPointerException"));
                };
                if let Some(member) = frame.member(index) {
                    let value = self.get_field(object, &member);
                    frame.push(value);
                }
            }
            0xb5 => {
                let index = frame.u16();
                let value = frame.pop();
                let Some(object) = frame.pop().object() else {
                    return Err(self.throw("java/lang/NullPointerException"));
                };
                if let Some(member) = frame.member(index) {
                    self.put_field(object, &member, value);
                }
            }
            0xb6..=0xb9 => {
                let index = frame.u16();
                if opcode == 0xb9 {
                    frame.u16();
                }
                let Some(member) = frame.member(index) else {
                    return Err(self.throw("java/lang/VerifyError"));
                };
                let signature = self.signature(&member.descriptor);
                let arguments = frame.pop_many(signature.parameters.len() + usize::from(opcode != 0xb8));
                let value = match opcode {
                    0xb7 => self.call_special(&member, arguments)?,
                    0xb8 => self.call_static(&member, arguments)?,
                    _ => self.call_virtual(&member, arguments)?,
                };
                if signature.result() != Type::Void {
                    frame.push(value);
                }
            }
            0xba => {
                let index = frame.u16();
                frame.u16();
                let Constant::Dynamic(bootstrap, name, descriptor) = frame.class.file.constant(index).clone() else {
                    return Err(self.throw("java/lang/VerifyError"));
                };
                let signature = self.signature(&descriptor);
                let arguments = frame.pop_many(signature.parameters.len());
                let value = self.call_dynamic(frame.class, bootstrap, &name, &descriptor, arguments)?;
                frame.push(value);
            }
            0xbb => {
                let index = frame.u16();
                let name = frame.class_name(index);
                let object = self.create(&name, Native::None);
                frame.push(Value::Ref(object));
            }
            0xbc => {
                let kind = frame.u8();
                let size = frame.pop().int();
                let letter = *b"ZCFDBSIJ".get(usize::from(kind.wrapping_sub(4))).unwrap_or(&b'I');
                let array = self.create_array(&format!("[{}", char::from(letter)), &[size])?;
                frame.push(array);
            }
            0xbd => {
                let index = frame.u16();
                let name = frame.class_name(index);
                let size = frame.pop().int();
                let item = if name.starts_with('[') { name.to_string() } else { format!("L{name};") };
                let array = self.create_array(&format!("[{item}"), &[size])?;
                frame.push(array);
            }
            0xbe => {
                let array = frame.pop();
                let length = self.array(array)?.len();
                frame.push(Value::Int(length as i32));
            }
            0xbf => {
                return Err(match frame.pop() {
                    Value::Ref(exception) => Flow::Thrown(exception),
                    _ => self.throw("java/lang/NullPointerException"),
                });
            }
            0xc0 => {
                let index = frame.u16();
                let name = frame.class_name(index);
                let value = frame.stack.last().copied().unwrap_or_default();
                self.cast(value, &name);
            }
            0xc1 => {
                let index = frame.u16();
                let name = frame.class_name(index);
                let value = frame.pop();
                let is = self.instance_of(value, &name);
                frame.push(is.into());
            }
            0xc2 | 0xc3 => {
                frame.pop();
            }
            0xc4 => {
                let opcode = frame.u8();
                let index = frame.u16().into();
                match opcode {
                    0x15..=0x19 => frame.push(frame.local(index)),
                    0x36..=0x3a => {
                        let value = frame.pop();
                        frame.set_local(index, value);
                    }
                    0x84 => {
                        let amount = frame.u16() as i16;
                        frame.set_local(index, Value::Int(frame.local(index).int().wrapping_add(amount.into())));
                    }
                    _ => return Err(self.throw("java/lang/VerifyError")),
                }
            }
            0xc5 => {
                let index = frame.u16();
                let count = frame.u8();
                let name = frame.class_name(index);
                let sizes: Vec<i32> = frame.pop_many(count.into()).into_iter().map(Value::int).collect();
                let array = self.create_array(&name, &sizes)?;
                frame.push(array);
            }
            0xc6 | 0xc7 => {
                let value = frame.pop();
                frame.jump_if(start, (value == Value::Null) == (opcode == 0xc6));
            }
            0xc8 => {
                let offset = frame.i32();
                frame.jump(start, offset);
            }
            _ => return Err(self.throw("java/lang/VerifyError")),
        }
        Ok(Step::Next)
    }

    /// The instructions with one or two numbers. Each comes in four types.
    fn calculate(&mut self, frame: &mut Frame, opcode: u8) -> Result<()> {
        let b = frame.pop();
        let value = match opcode {
            0x74 => Value::Int(b.int().wrapping_neg()),
            0x75 => Value::Long(b.long().wrapping_neg()),
            0x76 => Value::Float(-b.float()),
            0x77 => Value::Double(-b.double()),
            0x78..=0x7d => {
                let a = frame.pop();
                let amount = b.int() as u32;
                match opcode {
                    0x78 => Value::Int(a.int().wrapping_shl(amount)),
                    0x79 => Value::Long(a.long().wrapping_shl(amount)),
                    0x7a => Value::Int(a.int().wrapping_shr(amount)),
                    0x7b => Value::Long(a.long().wrapping_shr(amount)),
                    0x7c => Value::Int((a.int() as u32).wrapping_shr(amount) as i32),
                    _ => Value::Long((a.long() as u64).wrapping_shr(amount) as i64),
                }
            }
            0x7e..=0x83 => {
                let a = frame.pop();
                let (x, y) = (a.long(), b.long());
                let res = match opcode {
                    0x7e | 0x7f => x & y,
                    0x80 | 0x81 => x | y,
                    _ => x ^ y,
                };
                if opcode % 2 == 0 {
                    Value::Int(res as i32)
                } else {
                    Value::Long(res)
                }
            }
            _ => {
                let a = frame.pop();
                let operation = (opcode - 0x60) / 4;
                match opcode % 4 {
                    0 => {
                        let Some(res) = whole(operation, a.int().into(), b.int().into()) else {
                            return Err(self.throw("java/lang/ArithmeticException"));
                        };
                        Value::Int(res as i32)
                    }
                    1 => match whole(operation, a.long(), b.long()) {
                        Some(res) => Value::Long(res),
                        None => return Err(self.throw("java/lang/ArithmeticException")),
                    },
                    2 => Value::Float(real(operation, a.float().into(), b.float().into()) as f32),
                    _ => Value::Double(real(operation, a.double(), b.double())),
                }
            }
        };
        frame.push(value);
        Ok(())
    }

    fn call_dynamic(
        &mut self,
        class: &Class,
        bootstrap: u16,
        name: &Rc<str>,
        descriptor: &Rc<str>,
        arguments: Vec<Value>,
    ) -> Result<Value> {
        let signature = self.signature(descriptor);
        let Some(bootstrap) = class.file.bootstraps.get(usize::from(bootstrap)) else {
            return Ok(self.placeholder(signature.result()));
        };
        match (&*bootstrap.method.name, &bootstrap.arguments[..]) {
            (
                "metafactory" | "altMetafactory",
                [Constant::MethodType(erased), Constant::MethodHandle(kind, target), ..],
            ) => {
                let Type::Class(interface) = signature.result() else { return Ok(Value::Null) };
                let function = Function {
                    method: name.clone(),
                    descriptor: erased.clone(),
                    kind: *kind,
                    target: target.clone(),
                    captured: arguments,
                };
                Ok(Value::Ref(self.create(interface, Native::Function(Rc::new(function)))))
            }
            ("makeConcatWithConstants", [Constant::String(recipe), constants @ ..]) => {
                let mut text = String::new();
                let mut constants = constants.iter();
                let mut index = 0;
                for c in recipe.chars() {
                    match c {
                        '\u{1}' => {
                            let value = arguments.get(index).copied().unwrap_or_default();
                            text += &self.display(value, signature.parameter(index))?;
                            index += 1;
                        }
                        '\u{2}' => match constants.next() {
                            Some(Constant::String(constant)) => text += constant,
                            Some(Constant::Integer(constant)) => text += &constant.to_string(),
                            _ => {}
                        },
                        c => text.push(c),
                    }
                }
                Ok(self.text(&text))
            }
            ("makeConcat", _) => {
                let mut text = String::new();
                for (i, value) in arguments.iter().enumerate() {
                    text += &self.display(*value, signature.parameter(i))?;
                }
                Ok(self.text(&text))
            }
            ("typeSwitch" | "enumSwitch", labels) => self.choose(labels, &arguments),
            ("bootstrap", [Constant::Class(_), Constant::String(_), fields @ ..]) => {
                self.record_method(name, fields, &arguments)
            }
            _ => Ok(self.placeholder(signature.result())),
        }
    }

    /// The number of the first label that fits, for `switch` with types and patterns.
    fn choose(&mut self, labels: &[Constant], arguments: &[Value]) -> Result<Value> {
        let [value, first] = arguments else { return Ok(Value::Int(0)) };
        if *value == Value::Null {
            return Ok(Value::Int(-1));
        }
        let text = self.as_text(*value);
        for (i, label) in labels.iter().enumerate().skip(first.int().max(0) as usize) {
            let fits = match label {
                Constant::Class(name) => self.instance_of(*value, name),
                Constant::Integer(number) => self.unboxed(*value) == Value::Int(*number),
                Constant::String(name) => match &text {
                    Some(text) => text == name,
                    None => value.object().is_some_and(|v| {
                        self.game_field(v, "name")
                            .object()
                            .is_some_and(|n| matches!(&self.object(n).native, Native::Text(t) if t == name))
                    }),
                },
                _ => false,
            };
            if fits {
                return Ok(Value::Int(i as i32));
            }
        }
        Ok(Value::Int(labels.len() as i32))
    }

    /// The methods that every record has.
    fn record_method(&mut self, name: &str, fields: &[Constant], arguments: &[Value]) -> Result<Value> {
        let this = arguments.first().and_then(|a| a.object());
        let other = arguments.get(1).and_then(|a| a.object());
        match name {
            "equals" => {
                let (Some(this), Some(other)) = (this, other) else { return Ok(Value::Int(0)) };
                if self.object(this).class != self.object(other).class {
                    return Ok(Value::Int(0));
                }
                for field in fields {
                    if let Constant::MethodHandle(HandleKind::Field, member) = field {
                        let (a, b) = (self.get_field(this, member), self.get_field(other, member));
                        if !self.equal(a, b)? {
                            return Ok(Value::Int(0));
                        }
                    }
                }
                Ok(Value::Int(1))
            }
            "hashCode" => Ok(Value::Int(0)),
            _ => Ok(self.text("record")),
        }
    }

    /// A value as text, as `String.valueOf` does it.
    pub fn display(&mut self, value: Value, class: Type) -> Result<String> {
        Ok(match (value, class) {
            (Value::Null, _) => "null".to_owned(),
            (Value::Int(v), Type::Primitive(b'Z')) => (v != 0).to_string(),
            (Value::Int(v), Type::Primitive(b'C')) => {
                char::from_u32(v as u32).unwrap_or(char::REPLACEMENT_CHARACTER).to_string()
            }
            (Value::Int(v), _) => v.to_string(),
            (Value::Long(v), _) => v.to_string(),
            (Value::Float(v), _) => java::float_to_string(v),
            (Value::Double(v), _) => java::double_to_string(v),
            (Value::Ref(object), _) => self.display_object(object)?,
        })
    }

    fn display_object(&mut self, object: Ref) -> Result<String> {
        match &self.object(object).native {
            Native::Text(text) => return Ok(text.to_string()),
            Native::TextBuilder(text) => return Ok(text.clone()),
            Native::Id(namespace, path) => return Ok(format!("{namespace}:{path}")),
            Native::Boxed(value) => {
                let value = *value;
                let letter = match super::names::class(&self.object(object).class) {
                    "Boolean" => b'Z',
                    "Character" => b'C',
                    _ => b'I',
                };
                return self.display(value, Type::Primitive(letter));
            }
            _ => {}
        }
        if let Some(text) = self.call_named(object, "toString", &[]) {
            let text = text?;
            return Ok(self.as_text(text).map(|t| t.to_string()).unwrap_or_default());
        }
        let name = self.game_field(object, "name");
        Ok(match self.as_text(name) {
            Some(name) => name.to_string(),
            None => format!("{}@{}", self.object(object).class.replace('/', "."), object.0),
        })
    }
}

/// `==`, `!=`, `<`, `>=`, `>` and `<=`.
fn compare(operation: u8, a: i32, b: i32) -> bool {
    match operation {
        0 => a == b,
        1 => a != b,
        2 => a < b,
        3 => a >= b,
        4 => a > b,
        _ => a <= b,
    }
}

/// Cuts a number to the size of a small type.
fn narrow(value: Value, letter: u8) -> Value {
    let v = value.int();
    Value::Int(match letter {
        b'B' => (v as i8).into(),
        b'C' => (v as u16).into(),
        b'S' => (v as i16).into(),
        _ => return convert(value, letter),
    })
}

/// `None` for a division by zero.
fn whole(operation: u8, a: i64, b: i64) -> Option<i64> {
    Some(match operation {
        0 => a.wrapping_add(b),
        1 => a.wrapping_sub(b),
        2 => a.wrapping_mul(b),
        _ if b == 0 => return None,
        3 => a.wrapping_div(b),
        _ => a.wrapping_rem(b),
    })
}

fn real(operation: u8, a: f64, b: f64) -> f64 {
    match operation {
        0 => a + b,
        1 => a - b,
        2 => a * b,
        3 => a / b,
        _ => a % b,
    }
}

#[cfg(test)]
mod tests {
    use super::super::classfile::STATIC;
    use super::super::testing::{machine, with, ClassWriter};
    use super::*;

    const TEXT: &str = "Ljava/lang/String;";

    fn call(vm: &mut Vm, name: &str, descriptor: &str, arguments: &[Value]) -> Result<Value> {
        let member = MemberRef { owner: "mod/A".into(), name: name.into(), descriptor: descriptor.into() };
        vm.call_static(&member, arguments.to_vec())
    }

    fn class() -> ClassWriter {
        ClassWriter::new("mod/A", "java/lang/Object")
    }

    #[test]
    fn runs_loops() {
        let mut class = class();
        let code = [3, 0x3c, 0x1a, 0x9e, 0, 13, 0x1b, 0x1a, 0x60, 0x3c, 0x84, 0, 0xff, 0xa7, 0xff, 0xf5, 0x1b, 0xac];
        class.method(STATIC, "sum", "(I)I", 2, &[&code]);
        let mut vm = machine(vec![("mod/A", class)]);
        assert!(matches!(call(&mut vm, "sum", "(I)I", &[Value::Int(10)]), Ok(Value::Int(55))));
    }

    #[test]
    fn endless_programs_end() {
        let mut class = class();
        let this = class.method_ref("mod/A", "again", "()V");
        class.method(STATIC, "wait", "()V", 0, &[&[0xa7, 0, 0]]);
        class.method(STATIC, "again", "()V", 0, &[&with(0xb8, this), &with(0xb8, this), &[0xb1]]);
        let mut vm = machine(vec![("mod/A", class)]);
        assert!(matches!(call(&mut vm, "wait", "()V", &[]), Err(Flow::Stopped)));
        vm.steps = 100_000;
        assert!(call(&mut vm, "again", "()V", &[]).is_err());
    }

    #[test]
    fn catches_exceptions() {
        let mut class = class();
        let length = class.method_ref("java/lang/String", "length", "()I");
        let exception = class.class("java/lang/NullPointerException");
        let code: [&[u8]; 3] = [&[1], &with(0xb6, length), &[0xac, 0x57, 0x10, 7, 0xac]];
        class.method_with_handlers(STATIC, "length", "()I", 0, &code, &[[0, 4, 5, exception]]);
        let mut vm = machine(vec![("mod/A", class)]);
        assert!(matches!(call(&mut vm, "length", "()I", &[]), Ok(Value::Int(7))));
    }

    #[test]
    fn joins_texts_and_calls_lambdas() {
        let mut class = class();
        let concat = class.method_ref("java/lang/invoke/StringConcatFactory", "makeConcatWithConstants", "()V");
        let concat = class.handle(concat);
        let recipe = class.string("textures/\u{1}.png");
        let descriptor = format!("({TEXT}){TEXT}");
        let concat = class.dynamic(concat, &[recipe], "makeConcatWithConstants", &descriptor);
        class.method(STATIC, "file", &descriptor, 1, &[&[0x2a], &with(0xba, concat), &[0, 0, 0xb0]]);

        let file = class.method_ref("mod/A", "file", &descriptor);
        let file = class.handle(file);
        let factory = class.method_ref("java/lang/invoke/LambdaMetafactory", "metafactory", "()V");
        let factory = class.handle(factory);
        let erased = class.method_type("()Ljava/lang/Object;");
        let exact = class.method_type(&format!("(){TEXT}"));
        let supplier = format!("({TEXT})Ljava/util/function/Supplier;");
        let lambda = class.dynamic(factory, &[erased, file, exact], "get", &supplier);
        let get = class.interface_ref("java/util/function/Supplier", "get", "()Ljava/lang/Object;");
        let code: [&[u8]; 4] = [&[0x2a], &with(0xba, lambda), &[0, 0], &with(0xb9, get)];
        class.method(STATIC, "lazy", &descriptor, 1, &[&code.concat(), &[1, 0, 0xb0]]);

        let mut vm = machine(vec![("mod/A", class)]);
        let name = vm.text("lamp");
        for method in ["file", "lazy"] {
            let Ok(result) = call(&mut vm, method, &descriptor, &[name]) else { panic!("{method} failed") };
            assert_eq!(vm.as_text(result).as_deref(), Some("textures/lamp.png"));
        }
    }

    #[test]
    fn damaged_code_ends() {
        for first in 0..=255 {
            let mut class = class();
            class.method(STATIC, "x", "()V", 1, &[&[first, 0xff, 0xff, first]]);
            let mut vm = machine(vec![("mod/A", class)]);
            let _ = call(&mut vm, "x", "()V", &[]);
        }
    }
}
