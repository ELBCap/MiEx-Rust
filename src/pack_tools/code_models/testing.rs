//! Writes small class files for the tests.

use super::class_path::ClassPath;
use super::vm::Vm;
use std::io::{Cursor, Write};

/// A class whose methods are written as bytes. Constants are given by their number.
pub struct ClassWriter {
    constants: Vec<Vec<u8>>,
    name: u16,
    parent: u16,
    interfaces: Vec<u16>,
    fields: Vec<u8>,
    field_count: u16,
    methods: Vec<u8>,
    method_count: u16,
    bootstraps: Vec<(u16, Vec<u16>)>,
}

pub fn be(value: u16) -> [u8; 2] {
    value.to_be_bytes()
}

/// An instruction with the number of a constant.
pub fn with(code: u8, constant: u16) -> [u8; 3] {
    let [high, low] = be(constant);
    [code, high, low]
}

impl ClassWriter {
    pub fn new(name: &str, parent: &str) -> Self {
        let mut res = Self {
            constants: Vec::new(),
            name: 0,
            parent: 0,
            interfaces: Vec::new(),
            fields: Vec::new(),
            field_count: 0,
            methods: Vec::new(),
            method_count: 0,
            bootstraps: Vec::new(),
        };
        res.name = res.class(name);
        res.parent = res.class(parent);
        res
    }

    pub fn implements(&mut self, interface: &str) {
        let class = self.class(interface);
        self.interfaces.push(class);
    }

    /// Adds a constant as it is in the file and returns its number.
    pub fn constant(&mut self, tag: u8, data: &[u8]) -> u16 {
        let entry = [&[tag], data].concat();
        let index = self.constants.iter().position(|c| *c == entry).unwrap_or_else(|| {
            self.constants.push(entry);
            self.constants.len() - 1
        });
        index as u16 + 1
    }

    pub fn text(&mut self, text: &str) -> u16 {
        self.constant(1, &[&be(text.len() as u16), text.as_bytes()].concat())
    }

    pub fn class(&mut self, name: &str) -> u16 {
        let name = self.text(name);
        self.constant(7, &be(name))
    }

    pub fn string(&mut self, text: &str) -> u16 {
        let text = self.text(text);
        self.constant(8, &be(text))
    }

    fn name_and_type(&mut self, name: &str, descriptor: &str) -> u16 {
        let (name, descriptor) = (self.text(name), self.text(descriptor));
        self.constant(12, &[be(name), be(descriptor)].concat())
    }

    fn member(&mut self, tag: u8, owner: &str, name: &str, descriptor: &str) -> u16 {
        let (owner, name) = (self.class(owner), self.name_and_type(name, descriptor));
        self.constant(tag, &[be(owner), be(name)].concat())
    }

    pub fn method_ref(&mut self, owner: &str, name: &str, descriptor: &str) -> u16 {
        self.member(10, owner, name, descriptor)
    }

    pub fn interface_ref(&mut self, owner: &str, name: &str, descriptor: &str) -> u16 {
        self.member(11, owner, name, descriptor)
    }

    /// The handle of a static method.
    pub fn handle(&mut self, method: u16) -> u16 {
        self.constant(15, &[&[6], &be(method)[..]].concat())
    }

    pub fn method_type(&mut self, descriptor: &str) -> u16 {
        let descriptor = self.text(descriptor);
        self.constant(16, &be(descriptor))
    }

    /// What `invokedynamic` calls.
    pub fn dynamic(&mut self, factory: u16, arguments: &[u16], name: &str, descriptor: &str) -> u16 {
        let name = self.name_and_type(name, descriptor);
        self.bootstraps.push((factory, arguments.to_vec()));
        let index = self.bootstraps.len() as u16 - 1;
        self.constant(18, &[be(index), be(name)].concat())
    }

    pub fn field(&mut self, access: u16, name: &str, descriptor: &str) {
        let (name, descriptor) = (self.text(name), self.text(descriptor));
        self.fields.extend([access, name, descriptor, 0].map(be).concat());
        self.field_count += 1;
    }

    pub fn method(&mut self, access: u16, name: &str, descriptor: &str, locals: u16, code: &[&[u8]]) {
        self.method_with_handlers(access, name, descriptor, locals, code, &[]);
    }

    /// Handlers have the start, the end, the target and the class of the exception.
    pub fn method_with_handlers(
        &mut self,
        access: u16,
        name: &str,
        descriptor: &str,
        locals: u16,
        code: &[&[u8]],
        handlers: &[[u16; 4]],
    ) {
        let (name, descriptor, attribute) = (self.text(name), self.text(descriptor), self.text("Code"));
        let code = code.concat();
        let mut data = [be(16), be(locals)].concat();
        data.extend((code.len() as u32).to_be_bytes());
        data.extend(code);
        data.extend(be(handlers.len() as u16));
        data.extend(handlers.iter().flatten().flat_map(|v| be(*v)));
        data.extend(be(0));
        self.methods.extend([access, name, descriptor, 1, attribute].map(be).concat());
        self.methods.extend((data.len() as u32).to_be_bytes());
        self.methods.extend(data);
        self.method_count += 1;
    }

    pub fn finish(mut self) -> Vec<u8> {
        let attribute = self.text("BootstrapMethods");
        let mut res = vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 65];
        res.extend(be(self.constants.len() as u16 + 1));
        res.extend(self.constants.concat());
        res.extend([0x21, self.name, self.parent, self.interfaces.len() as u16].map(be).concat());
        res.extend(self.interfaces.iter().flat_map(|i| be(*i)));
        res.extend(be(self.field_count));
        res.extend(self.fields);
        res.extend(be(self.method_count));
        res.extend(self.methods);
        let mut bootstraps = be(self.bootstraps.len() as u16).to_vec();
        for (factory, arguments) in &self.bootstraps {
            bootstraps.extend([*factory, arguments.len() as u16].map(be).concat());
            bootstraps.extend(arguments.iter().flat_map(|a| be(*a)));
        }
        res.extend([1, attribute].map(be).concat());
        res.extend((bootstraps.len() as u32).to_be_bytes());
        res.extend(bootstraps);
        res
    }
}

/// An archive with some files.
pub fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in files {
        archive.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        archive.write_all(data).unwrap();
    }
    archive.finish().unwrap().into_inner()
}

/// Runs a mod with some classes, each with its name.
pub fn machine(classes: Vec<(&str, ClassWriter)>) -> Vm {
    let files: Vec<(String, Vec<u8>)> =
        classes.into_iter().map(|(name, class)| (format!("{name}.class"), class.finish())).collect();
    let files: Vec<(&str, &[u8])> = files.iter().map(|(name, data)| (&**name, &**data)).collect();
    let mut vm = Vm::new(ClassPath::from_archives([archive(&files)]), Default::default());
    vm.steps = 100_000;
    vm
}
