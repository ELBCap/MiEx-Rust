//! Translates the names that Fabric gives to the classes, methods and fields of the game to those
//! that all other mods use. The table only has what the rest of the module knows about.

use rustc_hash::FxHashMap;
use std::rc::Rc;
use std::sync::LazyLock;

/// Each line has the name in Fabric and the usual one.
static NAMES: LazyLock<FxHashMap<&'static str, &'static str>> =
    LazyLock::new(|| include_str!("names.txt").lines().filter_map(|line| line.split_once(' ')).collect());

/// The usual name of a field or method.
pub fn member(name: &Rc<str>) -> Rc<str> {
    if !["method_", "field_", "comp_"].iter().any(|start| name.starts_with(start)) {
        return name.clone();
    }
    NAMES.get(&**name).map_or_else(|| name.clone(), |n| Rc::from(*n))
}

/// The usual name of a class without its package, for example `PoseStack` or `Map$Entry`.
pub fn class(internal: &str) -> &str {
    let short = internal.rsplit('/').next().unwrap_or(internal);
    if !short.starts_with("class_") {
        return short;
    }
    // Nested classes have the name of the outer one in front.
    let own = short.rsplit('$').next().unwrap_or(short);
    NAMES.get(own).copied().unwrap_or(short)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_what_it_knows() {
        assert_eq!(class("net/minecraft/class_4587"), "PoseStack");
        assert_eq!(class("net/minecraft/class_4970$class_2251"), "BlockBehaviour$Properties");
        assert_eq!(class("com/mojang/blaze3d/vertex/PoseStack"), "PoseStack");
        assert_eq!(class("net/minecraft/class_99999999"), "class_99999999");
        assert_eq!(&*member(&"method_22903".into()), "pushPose");
        assert_eq!(&*member(&"render".into()), "render");
    }
}
