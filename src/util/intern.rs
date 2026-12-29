//! Process-wide string interner. Texture names and similar identifiers are repeated millions of
//! times during an export, so they are stored once and compared or hashed by id.

use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use std::sync::OnceLock;

struct Interner {
    ids: RwLock<FxHashMap<&'static str, u32>>,
    names: boxcar::Vec<&'static str>,
}

fn interner() -> &'static Interner {
    static INTERNER: OnceLock<Interner> = OnceLock::new();
    INTERNER.get_or_init(|| {
        let names = boxcar::Vec::new();
        // Id 0 means "no texture".
        names.push("");
        Interner { ids: RwLock::new(FxHashMap::from_iter([("", 0)])), names }
    })
}

/// Returns the id of `name`. The empty string is always id 0.
pub fn intern(name: &str) -> u32 {
    let interner = interner();
    if let Some(id) = interner.ids.read().get(name) {
        return *id;
    }
    let mut ids = interner.ids.write();
    if let Some(id) = ids.get(name) {
        return *id;
    }
    let leaked: &'static str = Box::leak(name.to_owned().into_boxed_str());
    let id = interner.names.push(leaked) as u32;
    ids.insert(leaked, id);
    id
}

pub fn resolve(id: u32) -> &'static str {
    interner().names.get(id as usize).copied().unwrap_or("")
}

/// Interns `name` and returns the shared copy.
pub fn intern_str(name: &str) -> &'static str {
    resolve(intern(name))
}
