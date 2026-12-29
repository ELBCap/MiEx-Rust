//! The entities of a column.

use super::bson::{Bson, Document};
use super::names::with_hytale_namespace;
use crate::nbt::{Compound, Tag};
use std::io;

/// Entities without any of these have nothing to show.
const VISIBLE: [&str; 4] = ["Model", "BlockEntity", "Item", "NPC"];
/// Helpers for the game itself.
const HIDDEN: [&str; 4] = ["SpawnMarkerComponent", "Intangible", "PatrolPathMarker", "SpawnSuppression"];
/// The names for entities that have no role, by the component that they have.
const NAMES: [(&str, &str); 5] = [
    ("BlockEntity", "hytale:BlockEntity"),
    ("Item", "hytale:ItemEntity"),
    ("Player", "hytale:Player"),
    ("Minecart", "hytale:Minecart"),
    ("Model", "hytale:ModelEntity"),
];

/// Reads the entities of a column and the chunks that they are in. The result has the `id`, the
/// `Pos` in blocks, and the saved `Components`.
pub fn read_entities(data: &[u8]) -> io::Result<Vec<((i32, i32), Compound)>> {
    let root = Document::parse(data)?;
    let Some(components) = root.document("Components") else { return Ok(Vec::new()) };
    let sections = components.document("ChunkColumn").map(|c| c.array("Sections")).unwrap_or_default();
    // Newer versions save the entities in the sections, older ones in the column.
    let lists = sections
        .iter()
        .filter_map(|s| s.as_document()?.document("Components")?.document("Entity"))
        .chain(components.document("EntityChunk"));
    Ok(lists.flat_map(|l| l.array("Entities")).filter_map(read_entity).collect())
}

fn read_entity(entity: &Bson) -> Option<((i32, i32), Compound)> {
    let components = entity.as_document()?.document("Components")?;
    let has = |name: &&str| components.get(name).is_some();
    if !VISIBLE.iter().any(has) || HIDDEN.iter().any(has) {
        return None;
    }
    let components = components.to_compound();
    let role = components.compound("NPC").and_then(|n| n.str("RoleName"));
    let id = role.map(with_hytale_namespace).unwrap_or_else(|| {
        let name = NAMES.iter().find(|(component, _)| components.contains(component));
        name.map_or("hytale:entity", |(_, name)| name).to_owned()
    });
    let position = components.compound("Transform").and_then(|t| t.compound("Position"));
    let [x, y, z] = ["X", "Y", "Z"].map(|axis| position.and_then(|p| p.get(axis)).map_or(0.0, Tag::as_f64));
    let mut res = Compound::new();
    res.insert("id", Tag::String(id));
    res.insert("Pos", Tag::List([x, y, z].map(Tag::Double).into()));
    res.insert("Components", Tag::Compound(components));
    let chunk = |v: f64| v.floor() as i32 >> 4;
    Some(((chunk(x), chunk(z)), res))
}

#[cfg(test)]
mod tests {
    use super::super::bson::tests::{document, encode};
    use super::*;

    fn entity(components: Vec<(&'static str, Bson<'static>)>) -> Bson<'static> {
        Bson::Document(document([("Components", Bson::Document(document(components)))]))
    }

    #[test]
    fn reads_visible_entities() {
        let empty = || Bson::Document(Document::default());
        let position = document([("X", Bson::Double(-0.5)), ("Y", Bson::Int(70)), ("Z", Bson::Double(33.0))]);
        let transform = Bson::Document(document([("Position", Bson::Document(position))]));
        let role = Bson::Document(document([("RoleName", Bson::Text("Kweebec".into()))]));
        let new = Bson::Array(vec![entity(vec![("NPC", role), ("Transform", transform)]), entity(vec![("Other", empty())])]);
        let old = Bson::Array(vec![
            entity(vec![("Model", empty()), ("Item", empty())]),
            entity(vec![("Model", empty()), ("Intangible", empty())]),
        ]);
        let wrap = |name, value| Bson::Document(document([(name, value)]));
        let section = wrap("Components", wrap("Entity", wrap("Entities", new)));
        let components = document([
            ("ChunkColumn", wrap("Sections", Bson::Array(vec![section]))),
            ("EntityChunk", wrap("Entities", old)),
        ]);
        let entities = read_entities(&encode(&document([("Components", Bson::Document(components))]))).unwrap();
        let found: Vec<_> = entities.iter().map(|(chunk, e)| (*chunk, e.str("id").unwrap())).collect();
        assert_eq!(found, [((-1, 2), "hytale:Kweebec"), ((0, 0), "hytale:ItemEntity")]);
        assert_eq!(entities[0].1.list("Pos").unwrap()[1], Tag::Double(70.0));
    }
}
