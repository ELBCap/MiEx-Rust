//! What is known about the classes of the game: which class extends which, and the properties of
//! blocks.

use rustc_hash::FxHashMap;
use std::sync::LazyLock;

pub enum PropertyKind {
    Bool,
    Int(i32, i32),
    /// The enumeration and the names of those of its values that are possible.
    Enum(&'static str, Vec<&'static str>),
}

/// The properties of the blocks of a class.
struct StateLine {
    /// Whether the block has those of the class that it extends, too.
    is_extension: bool,
    properties: Vec<&'static str>,
}

#[derive(Default)]
struct Vanilla {
    parents: FxHashMap<&'static str, &'static str>,
    /// The names of the constants in the program and in files.
    enums: FxHashMap<&'static str, Vec<(&'static str, &'static str)>>,
    properties: FxHashMap<&'static str, (&'static str, PropertyKind)>,
    /// The property that a constant of a class is.
    statics: FxHashMap<(&'static str, &'static str), &'static str>,
    states: FxHashMap<&'static str, StateLine>,
}

static VANILLA: LazyLock<Vanilla> = LazyLock::new(|| {
    let mut res = Vanilla::default();
    for line in include_str!("vanilla.txt").lines() {
        let words: Vec<&str> = line.split_ascii_whitespace().collect();
        match words[..] {
            ["class", name, parent] => {
                res.parents.insert(name, parent);
            }
            ["enum", name, ref values @ ..] => {
                res.enums.insert(name, values.iter().filter_map(|v| v.split_once('=')).collect());
            }
            ["property", field, name, ref kind @ ..] => {
                let kind = match *kind {
                    ["int", min, max] => PropertyKind::Int(min.parse().unwrap_or(0), max.parse().unwrap_or(0)),
                    ["enum", class, ref values @ ..] => PropertyKind::Enum(class, values.to_vec()),
                    _ => PropertyKind::Bool,
                };
                res.properties.insert(field, (name, kind));
            }
            ["static", class, field, property] => {
                res.statics.insert((class, field), property);
            }
            ["state", class, "+", ref properties @ ..] => {
                res.states.insert(class, StateLine { is_extension: true, properties: properties.to_vec() });
            }
            ["state", class, ref properties @ ..] => {
                res.states.insert(class, StateLine { is_extension: false, properties: properties.to_vec() });
            }
            _ => {}
        }
    }
    res
});

/// A class of the game and those that it extends.
pub fn lineage(class: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(class), |c| VANILLA.parents.get(c).copied()).take(32)
}

pub fn extends(class: &str, parent: &str) -> bool {
    lineage(class).any(|c| c == parent)
}

pub fn constants(class: &str) -> Option<&'static [(&'static str, &'static str)]> {
    VANILLA.enums.get(class).map(Vec::as_slice)
}

/// The name of a property in files and its values. `field` is that in `BlockStateProperties`.
pub fn property(field: &str) -> Option<&'static (&'static str, PropertyKind)> {
    VANILLA.properties.get(field)
}

/// The field of `BlockStateProperties` that a constant of another class is the same as.
pub fn property_field(class: &str, name: &str) -> Option<&'static str> {
    lineage(class).find_map(|c| VANILLA.statics.get(&(c, name)).copied())
}

/// The properties of the blocks of a class as fields of `BlockStateProperties`.
pub fn state_properties(class: &str) -> Vec<&'static str> {
    let mut res = Vec::new();
    for line in lineage(class).filter_map(|c| VANILLA.states.get(c)) {
        res.extend(&line.properties);
        if !line.is_extension {
            break;
        }
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_blocks_of_the_game() {
        assert!(extends("StairBlock", "Block"));
        assert!(!extends("Item", "Block"));
        assert!(state_properties("StairBlock").contains(&"WATERLOGGED"));
        assert_eq!(property_field("HorizontalDirectionalBlock", "FACING"), Some("HORIZONTAL_FACING"));
        assert_eq!(constants("Direction").map(|c| c[2]), Some(("NORTH", "north")));
        assert!(matches!(property("ROTATION_16"), Some(("rotation", PropertyKind::Int(0, 15)))));
    }

    #[test]
    fn all_lines_are_consistent() {
        for (class, line) in &VANILLA.states {
            for name in &line.properties {
                assert!(property(name).is_some(), "{class} {name}");
            }
        }
        for (name, kind) in VANILLA.properties.values() {
            if let PropertyKind::Enum(class, values) = kind {
                let known = constants(class).unwrap_or_default();
                assert!(values.iter().all(|v| known.iter().any(|(_, n)| n == v)), "{name} {class}");
            }
        }
    }
}
