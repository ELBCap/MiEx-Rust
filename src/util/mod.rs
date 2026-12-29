//! Small building blocks shared by every other module.

pub mod binary;
pub mod files;
pub mod fs_index;
pub mod graph;
pub mod http;
pub mod intern;
pub mod java;
pub mod json;
pub mod log;
pub mod noise;
pub mod progress;

/// Adds the `minecraft:` namespace when an identifier has none.
pub fn with_namespace(name: &str) -> String {
    if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    }
}

/// Splits `namespace:path`, defaulting the namespace to `minecraft`.
pub fn split_namespace(name: &str) -> (&str, &str) {
    name.split_once(':').unwrap_or(("minecraft", name))
}
