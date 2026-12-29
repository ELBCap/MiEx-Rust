use crate::model::baked::BlockPos;
use crate::nbt::Compound;
use crate::options::AppOptions;
use crate::pack::{PackData, PackInfo};
use crate::session::Session;
use crate::util::json::json;
use crate::util::progress::Progress;
use std::path::PathBuf;
use std::sync::Arc;

/// A pack in a folder that is removed at the end.
struct TestPack(PathBuf);

impl Drop for TestPack {
    fn drop(&mut self) {
        // Leftovers in the folder for temporary files do no harm.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl TestPack {
    fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!("miex_loaders_{name}_{}", std::process::id())))
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join("mod/assets").join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A block with one model.
    fn block(&self, name: &str, model: &str) {
        let (namespace, path) = name.split_once(':').unwrap();
        let state = format!(r#"{{"variants": {{"": {{"model": "{namespace}:block/{path}"}}}}}}"#);
        self.write(&format!("{namespace}/blockstates/{path}.json"), &state);
        self.write(&format!("{namespace}/models/block/{path}.json"), model);
    }

    fn session(&self) -> Session {
        let packs = vec![PackInfo { id: "mod".into(), folder: self.0.join("mod"), ..Default::default() }];
        let data = PackData::load(Arc::new(AppOptions::from_env()), packs, &Progress::default());
        Session::new(Arc::new(data), None)
    }
}

/// The textures of the faces of a block.
fn faces(session: &Session, name: &str, properties: &Compound) -> Vec<&'static str> {
    let pos = BlockPos::new(0, 0, 0, 0);
    let baked = session.baked_plain(session.blocks.id(session, name, properties, i32::MAX), pos);
    let mut models = Vec::new();
    baked.collect_models(session, pos, &mut models);
    models.iter().flat_map(|m| m.faces.iter().map(|f| m.texture(f.texture)).collect::<Vec<_>>()).collect()
}

fn cube(texture: &str) -> String {
    let faces = ["down", "up", "north", "south", "west", "east"].map(|f| format!(r##""{f}": {{"texture": "#a"}}"##));
    let elements = format!(r#"[{{"from": [0, 0, 0], "to": [16, 16, 16], "faces": {{{}}}}}]"#, faces.join(", "));
    format!(r#"{{"textures": {{"a": "{texture}"}}, "elements": {elements}}}"#)
}

#[test]
fn generic_loaders_show_their_parts() {
    let pack = TestPack::new("generic");
    let (a, b) = (cube("test:a"), cube("test:b"));
    let composite = r#"{"loader": "neoforge:composite", "visibility": {"y": false}, "children": {"x": A, "y": B}}"#;
    pack.block("test:composite", &composite.replace('A', &a).replace('B', &b));
    let separate = r#"{"loader": "forge:separate_transforms", "base": A, "perspectives": {"gui": B}}"#;
    pack.block("test:separate", &separate.replace('A', &a).replace('B', &b));
    pack.block("test:unknown", &r#"{"loader": "other:magic", "speed": 3, "shell": B}"#.replace('B', &b));
    pack.block("test:nothing", r#"{"loader": "other:magic"}"#);
    let session = pack.session();
    let faces = |name| faces(&session, name, &Compound::new());
    assert_eq!(faces("test:composite"), ["test:a"; 6]);
    assert_eq!(faces("test:separate"), ["test:a"; 6]);
    assert_eq!(faces("test:unknown"), ["test:b"; 6]);
    assert!(faces("test:nothing").is_empty());
}

#[test]
fn frames_show_the_block_inside() {
    let pack = TestPack::new("frames");
    pack.block("test:stone", &cube("test:stone"));
    pack.block("create:copycat_step", &cube("create:block/copycat_base"));
    let session = pack.session();
    assert_eq!(faces(&session, "create:copycat_step", &Compound::new()), ["create:block/copycat_base"; 6]);
    let data = Compound::from_json(json!({"Material": {"Name": "test:stone"}}).as_object().unwrap());
    assert_eq!(faces(&session, "create:copycat_step", &data), ["test:stone"; 6]);
}

#[test]
fn renamed_mods_find_their_own_models() {
    let pack = TestPack::new("renamed");
    pack.write("new/blockstates/panel.json", r#"{"variants": {"": {"model": "old:block/panel"}}}"#);
    pack.write("new/models/block/panel.json", &cube("old:block/panel"));
    pack.write("new/textures/block/panel.png", "");
    assert_eq!(faces(&pack.session(), "new:panel", &Compound::new()), ["new:block/panel"; 6]);
}
