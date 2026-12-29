//! Reads Java class files. Nothing in here trusts the file: everything that is out of range is an
//! error.

use super::names;
use std::rc::Rc;

#[derive(Debug, PartialEq, Eq)]
pub struct Malformed(pub &'static str);

type Result<T> = std::result::Result<T, Malformed>;

/// Reads big-endian numbers.
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn bytes(&mut self, count: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(count).ok_or(Malformed("a length is too large"))?;
        let res = self.data.get(self.pos..end).ok_or(Malformed("the file ends too early"))?;
        self.pos = end;
        Ok(res)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut res = [0; N];
        res.copy_from_slice(self.bytes(N)?);
        Ok(res)
    }

    fn u8(&mut self) -> Result<u8> {
        self.array::<1>().map(|[b]| b)
    }

    fn u16(&mut self) -> Result<u16> {
        self.array().map(u16::from_be_bytes)
    }

    fn u32(&mut self) -> Result<u32> {
        self.array().map(u32::from_be_bytes)
    }
}

/// A reference to a field or method. Names that a mod loader changed are translated already.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MemberRef {
    /// The internal name, such as `java/lang/String`.
    pub owner: Rc<str>,
    pub name: Rc<str>,
    pub descriptor: Rc<str>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Constant {
    /// Unused entries and those that only matter for modules.
    Other,
    Utf8(Rc<str>),
    Integer(i32),
    Float(f32),
    Long(i64),
    Double(f64),
    Class(Rc<str>),
    String(Rc<str>),
    Member(Rc<MemberRef>),
    /// The kind says how to call it, see [`HandleKind`].
    MethodHandle(HandleKind, Rc<MemberRef>),
    MethodType(Rc<str>),
    /// The index of the bootstrap method, the name and the descriptor.
    Dynamic(u16, Rc<str>, Rc<str>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleKind {
    Field,
    Static,
    /// Calls the method of the class of the first argument.
    Virtual,
    /// Calls exactly this method, such as a private one.
    Special,
    New,
}

pub struct ExceptionHandler {
    pub start: u16,
    pub end: u16,
    pub target: u16,
    /// `None` catches everything.
    pub class: Option<Rc<str>>,
}

pub struct Code {
    pub max_locals: u16,
    pub bytes: Vec<u8>,
    pub handlers: Vec<ExceptionHandler>,
}

pub struct Method {
    pub access: u16,
    pub name: Rc<str>,
    pub descriptor: Rc<str>,
    pub code: Option<Code>,
}

pub struct Field {
    pub access: u16,
    pub name: Rc<str>,
    pub descriptor: Rc<str>,
    /// The index of the constant that it starts with, or 0.
    pub value: u16,
}

pub struct Bootstrap {
    pub method: Rc<MemberRef>,
    pub arguments: Vec<Constant>,
}

pub const STATIC: u16 = 0x0008;
pub const BRIDGE: u16 = 0x0040;
pub const ABSTRACT: u16 = 0x0400;
pub const INTERFACE: u16 = 0x0200;

pub struct ClassFile {
    pub access: u16,
    pub name: Rc<str>,
    pub super_name: Option<Rc<str>>,
    pub interfaces: Vec<Rc<str>>,
    pub fields: Vec<Field>,
    pub methods: Vec<Method>,
    pub constants: Vec<Constant>,
    pub bootstraps: Vec<Bootstrap>,
}

/// The entries of the constant pool before the references between them are resolved.
enum Raw {
    Done(Constant),
    Class(u16),
    String(u16),
    Member(u16, u16),
    NameAndType(u16, u16),
    MethodHandle(u8, u16),
    MethodType(u16),
    Dynamic(u16, u16),
}

struct RawPool(Vec<Raw>);

impl RawPool {
    fn read(reader: &mut Reader) -> Result<Self> {
        let count = reader.u16()?.max(1);
        let mut entries = vec![Raw::Done(Constant::Other)];
        while entries.len() < usize::from(count) {
            let tag = reader.u8()?;
            entries.push(match tag {
                1 => {
                    let length = reader.u16()?;
                    Raw::Done(Constant::Utf8(decode_utf8(reader.bytes(length.into())?).into()))
                }
                3 => Raw::Done(Constant::Integer(reader.u32()? as i32)),
                4 => Raw::Done(Constant::Float(f32::from_bits(reader.u32()?))),
                5 => Raw::Done(Constant::Long(reader.array().map(i64::from_be_bytes)?)),
                6 => Raw::Done(Constant::Double(reader.array().map(f64::from_be_bytes)?)),
                7 => Raw::Class(reader.u16()?),
                8 => Raw::String(reader.u16()?),
                9..=11 => Raw::Member(reader.u16()?, reader.u16()?),
                12 => Raw::NameAndType(reader.u16()?, reader.u16()?),
                15 => Raw::MethodHandle(reader.u8()?, reader.u16()?),
                16 => Raw::MethodType(reader.u16()?),
                17 | 18 => Raw::Dynamic(reader.u16()?, reader.u16()?),
                19 | 20 => {
                    reader.u16()?;
                    Raw::Done(Constant::Other)
                }
                _ => return Err(Malformed("there is an unknown kind of constant")),
            });
            if matches!(tag, 5 | 6) {
                entries.push(Raw::Done(Constant::Other));
            }
        }
        Ok(Self(entries))
    }

    fn text(&self, index: u16) -> Result<Rc<str>> {
        match self.0.get(usize::from(index)) {
            Some(Raw::Done(Constant::Utf8(text))) => Ok(text.clone()),
            _ => Err(Malformed("a name is missing")),
        }
    }

    fn name_and_type(&self, index: u16) -> Result<(Rc<str>, Rc<str>)> {
        match self.0.get(usize::from(index)) {
            Some(Raw::NameAndType(name, descriptor)) => {
                Ok((names::member(&self.text(*name)?), self.text(*descriptor)?))
            }
            _ => Err(Malformed("the type of a name is missing")),
        }
    }

    fn class(&self, index: u16) -> Result<Rc<str>> {
        match self.0.get(usize::from(index)) {
            Some(Raw::Class(name)) => self.text(*name),
            _ => Err(Malformed("the name of a class is missing")),
        }
    }

    fn member(&self, index: u16) -> Result<Rc<MemberRef>> {
        match self.0.get(usize::from(index)) {
            Some(Raw::Member(class, name)) => {
                let (name, descriptor) = self.name_and_type(*name)?;
                Ok(Rc::new(MemberRef { owner: self.class(*class)?, name, descriptor }))
            }
            _ => Err(Malformed("a member is missing")),
        }
    }

    fn resolve(&self) -> Result<Vec<Constant>> {
        let resolve = |raw: &Raw| {
            Ok(match raw {
                Raw::Done(constant) => constant.clone(),
                Raw::Class(name) => Constant::Class(self.text(*name)?),
                Raw::String(text) => Constant::String(self.text(*text)?),
                Raw::Member(class, name) => {
                    let (name, descriptor) = self.name_and_type(*name)?;
                    Constant::Member(Rc::new(MemberRef { owner: self.class(*class)?, name, descriptor }))
                }
                Raw::NameAndType(..) => Constant::Other,
                Raw::MethodHandle(kind, member) => {
                    let kind = match kind {
                        1..=4 => HandleKind::Field,
                        6 => HandleKind::Static,
                        7 => HandleKind::Special,
                        8 => HandleKind::New,
                        _ => HandleKind::Virtual,
                    };
                    Constant::MethodHandle(kind, self.member(*member)?)
                }
                Raw::MethodType(descriptor) => Constant::MethodType(self.text(*descriptor)?),
                Raw::Dynamic(bootstrap, name) => {
                    let (name, descriptor) = self.name_and_type(*name)?;
                    Constant::Dynamic(*bootstrap, name, descriptor)
                }
            })
        };
        self.0.iter().map(resolve).collect()
    }
}

/// Java writes characters outside of the basic plane as two surrogates and zero as two bytes.
fn decode_utf8(data: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(data) {
        return text.to_owned();
    }
    let mut units = Vec::with_capacity(data.len());
    let mut bytes = data.iter().map(|b| u16::from(*b));
    while let Some(first) = bytes.next() {
        let mut next = || bytes.next().unwrap_or(0) & 0x3f;
        units.push(match first {
            0..=0x7f => first,
            0..=0xdf => (first & 0x1f) << 6 | next(),
            _ => (first & 0x0f) << 12 | next() << 6 | next(),
        });
    }
    String::from_utf16_lossy(&units)
}

impl ClassFile {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut reader = Reader { data, pos: 0 };
        if reader.u32()? != 0xCAFE_BABE {
            return Err(Malformed("this is not a class"));
        }
        reader.u32()?;
        let pool = RawPool::read(&mut reader)?;
        let access = reader.u16()?;
        let name = pool.class(reader.u16()?)?;
        let super_index = reader.u16()?;
        let super_name = if super_index == 0 { None } else { Some(pool.class(super_index)?) };
        let interfaces = (0..reader.u16()?).map(|_| pool.class(reader.u16()?)).collect::<Result<_>>()?;
        let mut fields = Vec::new();
        for _ in 0..reader.u16()? {
            let [access, name, descriptor] = [reader.u16()?, reader.u16()?, reader.u16()?];
            let mut value = 0;
            for_attributes(&mut reader, &pool, |attribute, data| {
                if attribute == "ConstantValue" {
                    value = data.u16()?;
                }
                Ok(())
            })?;
            fields.push(Field {
                access,
                name: names::member(&pool.text(name)?),
                descriptor: pool.text(descriptor)?,
                value,
            });
        }
        let mut methods = Vec::new();
        for _ in 0..reader.u16()? {
            let [access, name, descriptor] = [reader.u16()?, reader.u16()?, reader.u16()?];
            let mut code = None;
            for_attributes(&mut reader, &pool, |attribute, data| {
                if attribute == "Code" {
                    code = Some(Code::read(data, &pool)?);
                }
                Ok(())
            })?;
            methods.push(Method {
                access,
                name: names::member(&pool.text(name)?),
                descriptor: pool.text(descriptor)?,
                code,
            });
        }
        let constants = pool.resolve()?;
        let mut bootstraps = Vec::new();
        for_attributes(&mut reader, &pool, |attribute, data| {
            if attribute != "BootstrapMethods" {
                return Ok(());
            }
            for _ in 0..data.u16()? {
                let constant = |index: u16| constants.get(usize::from(index)).cloned().unwrap_or(Constant::Other);
                let method = constant(data.u16()?);
                let arguments = (0..data.u16()?).map(|_| data.u16().map(constant)).collect::<Result<_>>()?;
                let Constant::MethodHandle(_, method) = method else {
                    return Err(Malformed("a bootstrap method is missing"));
                };
                bootstraps.push(Bootstrap { method, arguments });
            }
            Ok(())
        })?;
        Ok(Self { access, name, super_name, interfaces, fields, methods, constants, bootstraps })
    }

    pub fn constant(&self, index: u16) -> &Constant {
        self.constants.get(usize::from(index)).unwrap_or(&Constant::Other)
    }

    pub fn method(&self, name: &str, descriptor: &str) -> Option<usize> {
        self.methods.iter().position(|m| *m.name == *name && *m.descriptor == *descriptor)
    }
}

fn for_attributes(
    reader: &mut Reader,
    pool: &RawPool,
    mut visit: impl FnMut(&str, &mut Reader) -> Result<()>,
) -> Result<()> {
    for _ in 0..reader.u16()? {
        let name = pool.text(reader.u16()?)?;
        let length = reader.u32()?;
        let length = usize::try_from(length).map_err(|_| Malformed("an attribute is too long"))?;
        visit(&name, &mut Reader { data: reader.bytes(length)?, pos: 0 })?;
    }
    Ok(())
}

impl Code {
    fn read(data: &mut Reader, pool: &RawPool) -> Result<Self> {
        data.u16()?;
        let max_locals = data.u16()?;
        let length = data.u32()?;
        let bytes = data.bytes(usize::try_from(length).map_err(|_| Malformed("a method is too long"))?)?.to_vec();
        let mut handlers = Vec::new();
        for _ in 0..data.u16()? {
            let [start, end, target, class] = [data.u16()?, data.u16()?, data.u16()?, data.u16()?];
            let class = if class == 0 { None } else { Some(pool.class(class)?) };
            handlers.push(ExceptionHandler { start, end, target, class });
        }
        Ok(Self { max_locals, bytes, handlers })
    }
}

/// The type of a parameter or result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Type<'a> {
    Void,
    /// The letter of the descriptor, for example `I`.
    Primitive(u8),
    /// The internal name of a class.
    Class(&'a str),
    /// The descriptor of the items.
    Array(&'a str),
}

impl<'a> Type<'a> {
    pub fn parse(descriptor: &'a str) -> Self {
        match descriptor.as_bytes() {
            [b'V'] => Self::Void,
            [b'[', ..] => Self::Array(&descriptor[1..]),
            [b'L', .., b';'] => Self::Class(&descriptor[1..descriptor.len() - 1]),
            [letter, ..] if letter.is_ascii() => Self::Primitive(*letter),
            _ => Self::Void,
        }
    }
}

/// The types of the parameters of a method, followed by that of its result.
pub fn parse_descriptor(descriptor: &str) -> (Vec<Type<'_>>, Type<'_>) {
    let Some((parameters, result)) = descriptor.strip_prefix('(').and_then(|d| d.split_once(')')) else {
        return (Vec::new(), Type::parse(descriptor));
    };
    let mut res = Vec::new();
    let mut rest = parameters;
    while !rest.is_empty() {
        let dimensions = rest.bytes().take_while(|b| *b == b'[').count();
        let length = match rest.as_bytes().get(dimensions) {
            Some(b'L') => rest.find(';').map_or(rest.len(), |end| end + 1),
            Some(letter) if letter.is_ascii() => dimensions + 1,
            _ => break,
        };
        let (first, others) = rest.split_at(length);
        res.push(Type::parse(first));
        rest = others;
    }
    (res, Type::parse(result))
}

#[cfg(test)]
mod tests {
    use super::super::testing::{with, ClassWriter};
    use super::*;

    fn example() -> Vec<u8> {
        let mut class = ClassWriter::new("mod/Example", "java/lang/Object");
        class.implements("java/lang/Runnable");
        class.field(STATIC, "NAME", "Ljava/lang/String;");
        let name = class.string("a name");
        let method = class.method_ref("net/minecraft/class_4587", "method_22903", "()V");
        let factory = class.handle(method);
        class.dynamic(factory, &[name], "run", "()Ljava/lang/Runnable;");
        class.method_with_handlers(
            STATIC,
            "text",
            "()Ljava/lang/String;",
            3,
            &[&with(0x13, name), &[0xb0]],
            &[[0, 3, 3, 0]],
        );
        class.finish()
    }

    #[test]
    fn reads_a_class() {
        let class = ClassFile::parse(&example()).unwrap();
        assert_eq!(&*class.name, "mod/Example");
        assert_eq!(class.super_name.as_deref(), Some("java/lang/Object"));
        assert_eq!(&*class.interfaces[0], "java/lang/Runnable");
        assert_eq!(&*class.fields[0].name, "NAME");
        let method = &class.methods[class.method("text", "()Ljava/lang/String;").unwrap()];
        let code = method.code.as_ref().unwrap();
        assert_eq!((code.max_locals, code.bytes.len(), code.handlers.len()), (3, 4, 1));
        let index = u16::from_be_bytes([code.bytes[1], code.bytes[2]]);
        assert_eq!(*class.constant(index), Constant::String("a name".into()));
        assert_eq!(&*class.bootstraps[0].method.name, "pushPose");
        assert_eq!(class.bootstraps[0].arguments, [Constant::String("a name".into())]);
        assert_eq!(*class.constant(u16::MAX), Constant::Other);
    }

    #[test]
    fn damaged_files_are_errors() {
        let data = example();
        for length in 0..data.len() {
            assert!(ClassFile::parse(&data[..length]).is_err(), "{length}");
        }
        for i in 0..data.len() {
            for value in [0, 1, 0x7f, 0xff] {
                let mut data = data.clone();
                data[i] = value;
                // Only has to end.
                let _ = ClassFile::parse(&data);
            }
        }
    }

    #[test]
    fn splits_descriptors() {
        let (parameters, result) = parse_descriptor("(I[[JLa/B;[Lc/D;D)V");
        let expected =
            [Type::Primitive(b'I'), Type::Array("[J"), Type::Class("a/B"), Type::Array("Lc/D;"), Type::Primitive(b'D')];
        assert_eq!(parameters, expected);
        assert_eq!(result, Type::Void);
        assert_eq!(parse_descriptor("([").0, []);
    }

    #[test]
    fn decodes_the_text_of_java() {
        assert_eq!(decode_utf8(b"abc"), "abc");
        assert_eq!(decode_utf8(&[b'a', 0xc0, 0x80, b'b']), "a\0b");
        assert_eq!(decode_utf8(&[0xed, 0xa0, 0xbd, 0xed, 0xb8, 0x80]), "\u{1f600}");
    }
}
