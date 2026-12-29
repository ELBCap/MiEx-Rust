//! Writes USD files as text.

use super::number::{write_float, write_int};
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

const FLUSH_SIZE: usize = 1 << 20;

/// A reference to a prim in another file.
impl Value for (Asset<'_>, Target<'_>) {
    fn write(&self, out: &mut Vec<u8>) {
        self.0.write(out);
        self.1.write(out);
    }
}

/// Something that can be assigned to an attribute.
pub trait Value {
    fn write(&self, out: &mut Vec<u8>);
}

impl<T: Value + ?Sized> Value for &T {
    fn write(&self, out: &mut Vec<u8>) {
        (**self).write(out);
    }
}

impl Value for f32 {
    fn write(&self, out: &mut Vec<u8>) {
        write_float(out, *self);
    }
}

impl Value for i32 {
    fn write(&self, out: &mut Vec<u8>) {
        write_int(out, i64::from(*self));
    }
}

impl Value for bool {
    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(if *self { b"true" } else { b"false" });
    }
}

impl Value for str {
    fn write(&self, out: &mut Vec<u8>) {
        out.push(b'"');
        for b in self.bytes() {
            match b {
                b'"' => out.extend_from_slice(b"\\\""),
                b'\\' => out.extend_from_slice(b"\\\\"),
                b'\n' => out.extend_from_slice(b"\\n"),
                b'\r' => out.extend_from_slice(b"\\r"),
                b => out.push(b),
            }
        }
        out.push(b'"');
    }
}

impl Value for String {
    fn write(&self, out: &mut Vec<u8>) {
        self.as_str().write(out);
    }
}

/// `(1.0,2.0,3.0)`
impl<const N: usize> Value for [f32; N] {
    fn write(&self, out: &mut Vec<u8>) {
        Tuple(self).write(out);
    }
}

/// Numbers in parentheses.
pub struct Tuple<'a>(pub &'a [f32]);

impl Value for Tuple<'_> {
    fn write(&self, out: &mut Vec<u8>) {
        write_joined(out, b"()", self.0);
    }
}

/// An array.
pub struct List<'a, T>(pub &'a [T]);

impl<T: Value> Value for List<'_, T> {
    fn write(&self, out: &mut Vec<u8>) {
        write_joined(out, b"[]", self.0);
    }
}

/// An array that is computed while it is written.
pub struct Each<I>(pub I);

impl<T: Value, I: Iterator<Item = T> + Clone> Value for Each<I> {
    fn write(&self, out: &mut Vec<u8>) {
        write_joined(out, b"[]", self.0.clone());
    }
}

/// Text that is already in the syntax of USD.
pub struct Raw<'a>(pub &'a str);

impl Value for Raw<'_> {
    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self.0.as_bytes());
    }
}

/// The path of a prim or an attribute.
pub struct Target<'a>(pub &'a str);

impl Value for Target<'_> {
    fn write(&self, out: &mut Vec<u8>) {
        out.push(b'<');
        out.extend_from_slice(self.0.as_bytes());
        out.push(b'>');
    }
}

/// The path of a file.
pub struct Asset<'a>(pub &'a str);

impl Value for Asset<'_> {
    fn write(&self, out: &mut Vec<u8>) {
        out.push(b'@');
        out.extend_from_slice(self.0.as_bytes());
        out.push(b'@');
    }
}

fn write_joined<T: Value>(out: &mut Vec<u8>, brackets: &[u8; 2], items: impl IntoIterator<Item = T>) {
    out.push(brackets[0]);
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        item.write(out);
    }
    out.push(brackets[1]);
}

/// Keeps errors until [`UsdWriter::finish`], so that not every call has to be checked.
pub struct UsdWriter {
    file: File,
    buffer: Vec<u8>,
    indent: usize,
    error: Option<io::Error>,
}

impl UsdWriter {
    pub fn create(path: &Path) -> io::Result<Self> {
        let buffer = b"#usda 1.0\n".to_vec();
        Ok(Self { file: File::create(path)?, buffer, indent: 0, error: None })
    }

    pub fn finish(mut self) -> io::Result<()> {
        self.flush();
        self.error.map_or(Ok(()), Err)
    }

    fn flush(&mut self) {
        if self.error.is_none() {
            self.error = self.file.write_all(&self.buffer).err();
        }
        self.buffer.clear();
    }

    fn text(&mut self, text: &str) {
        self.buffer.extend_from_slice(text.as_bytes());
    }

    fn start_line(&mut self) {
        for _ in 0..self.indent {
            self.buffer.extend_from_slice(b"    ");
        }
    }

    /// Writes the metadata in parentheses. Leaves them out if there is none.
    fn parentheses(&mut self, metadata: impl FnOnce(&mut Self)) {
        let before = self.buffer.len();
        self.text("(\n");
        let start = self.buffer.len();
        self.indent += 1;
        metadata(self);
        self.indent -= 1;
        if self.buffer.len() == start {
            self.buffer.truncate(before);
            return;
        }
        self.start_line();
        self.text(")\n");
    }

    /// The metadata of the whole file.
    pub fn header(&mut self, metadata: impl FnOnce(&mut Self)) {
        self.parentheses(metadata);
    }

    /// Writes a prim. `kind` is for example `def Mesh`.
    pub fn prim(
        &mut self,
        kind: &str,
        name: &str,
        metadata: impl FnOnce(&mut Self),
        content: impl FnOnce(&mut Self),
    ) {
        self.text("\n");
        self.start_line();
        self.text(kind);
        self.text(" \"");
        self.text(name);
        self.text("\"");
        self.parentheses(metadata);
        self.text("\n");
        self.start_line();
        self.block(content);
    }

    /// A prim without metadata.
    pub fn plain_prim(&mut self, kind: &str, name: &str, content: impl FnOnce(&mut Self)) {
        self.prim(kind, name, |_| {}, content);
    }

    pub fn variant_set(&mut self, name: &str, content: impl FnOnce(&mut Self)) {
        self.text("\n");
        self.start_line();
        self.text("variantSet \"");
        self.text(name);
        self.text("\" = ");
        self.block(content);
    }

    pub fn variant(&mut self, name: &str, content: impl FnOnce(&mut Self)) {
        self.text("\n");
        self.start_line();
        self.text("\"");
        self.text(name);
        self.text("\" ");
        self.block(content);
    }

    fn block(&mut self, content: impl FnOnce(&mut Self)) {
        self.text("{");
        self.indent += 1;
        content(self);
        self.indent -= 1;
        self.text("\n");
        self.start_line();
        self.text("}\n");
        self.flush_if_full();
    }

    fn flush_if_full(&mut self) {
        // The metadata of prims has to stay in the buffer until it is complete, but only blocks
        // and attributes get here.
        if self.buffer.len() >= FLUSH_SIZE {
            self.flush();
        }
    }

    /// `name = value`, for the metadata of prims and files.
    pub fn metadata(&mut self, name: &str, value: impl Value) {
        self.start_line();
        self.text(name);
        self.text(" = ");
        value.write(&mut self.buffer);
        self.text("\n");
    }

    /// Metadata that is a dictionary. Its entries are written with [`Self::entry`].
    pub fn metadata_dictionary(&mut self, name: &str, content: impl FnOnce(&mut Self)) {
        self.start_line();
        self.text(name);
        self.text(" = ");
        self.dictionary_content(content);
    }

    pub fn dictionary(&mut self, name: &str, content: impl FnOnce(&mut Self)) {
        self.declare("dictionary", name);
        self.text(" = ");
        self.dictionary_content(content);
    }

    fn dictionary_content(&mut self, content: impl FnOnce(&mut Self)) {
        self.text("{\n");
        self.indent += 1;
        content(self);
        self.indent -= 1;
        self.text("\n");
        self.start_line();
        self.text("}\n");
    }

    /// An entry of a dictionary.
    pub fn entry(&mut self, kind: &str, name: &str, value: impl Value) {
        self.declare(kind, name);
        self.text(" = ");
        value.write(&mut self.buffer);
    }

    /// An attribute without a value.
    pub fn declare(&mut self, kind: &str, name: &str) {
        self.text("\n");
        self.start_line();
        self.text(kind);
        self.text(" ");
        self.text(name);
    }

    pub fn attribute(&mut self, kind: &str, name: &str, value: impl Value) {
        self.entry(kind, name, value);
        self.flush_if_full();
    }

    /// An attribute with a value for each corner of each face, or an index for each of them.
    pub fn face_varying(&mut self, kind: &str, name: &str, value: impl Value) {
        self.entry(kind, name, value);
        self.parentheses(|w| w.metadata("interpolation", "faceVarying"));
        self.flush_if_full();
    }

    pub fn connection(&mut self, kind: &str, name: &str, target: &str) {
        self.declare(kind, name);
        self.text(".connect = ");
        Target(target).write(&mut self.buffer);
    }

    pub fn time_samples<T: Value>(&mut self, kind: &str, name: &str, samples: impl IntoIterator<Item = (f32, T)>) {
        self.declare(kind, name);
        self.text(".timeSamples = {\n");
        self.indent += 1;
        for (time, value) in samples {
            self.start_line();
            write_float(&mut self.buffer, time);
            self.text(": ");
            value.write(&mut self.buffer);
            self.text(",\n");
            self.flush_if_full();
        }
        self.indent -= 1;
        self.start_line();
        self.text("}");
        self.flush_if_full();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_nested_prims() {
        let path = std::env::temp_dir().join(format!("miex_writer_{}.usd", std::process::id()));
        let mut w = UsdWriter::create(&path).unwrap();
        w.header(|w| w.metadata("defaultPrim", "a"));
        w.prim(
            "def Mesh",
            "a",
            |w| {
                w.metadata("payload", Asset("./b.usd"));
                w.metadata_dictionary("clips", |w| w.entry("string", "primPath", "/a"));
            },
            |w| {
                w.attribute("point3f[]", "points", List(&[[0.0, 1.0, -2.5], [3.0, 4.0, 5.0]]));
                w.face_varying("int[]", "x", Each([1, 2].iter()));
                w.time_samples("float", "t", [(0.0, 1.0), (1.5, 2.0)]);
                w.plain_prim("over", "b", |_| {});
            },
        );
        w.finish().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let expected = r#"#usda 1.0
(
    defaultPrim = "a"
)

def Mesh "a"(
    payload = @./b.usd@
    clips = {

        string primPath = "/a"
    }
)

{
    point3f[] points = [(0.0,1.0,-2.5),(3.0,4.0,5.0)]
    int[] x = [1,2](
        interpolation = "faceVarying"
    )

    float t.timeSamples = {
        0.0: 1.0,
        1.5: 2.0,
    }
    over "b"
    {
    }

}
"#;
        assert_eq!(text, expected);
    }
}
