use super::*;
use crate::entity::Entity;
use crate::model::baked::BlockPos;
use crate::nbt::Tag;
use crate::options::AppOptions;
use crate::util::progress::Progress;

const CHAIR: &str = r#"{"nodes": [{"id": "1", "name": "Seat", "shape": {
    "type": "box", "settings": {"size": {"x": 16, "y": 4, "z": 16}},
    "textureLayout": {"top": {}, "bottom": {}, "front": {}}, "doubleSided": false, "shadingMode": "flat"}}]}"#;

/// Two packs in a folder that is removed at the end.
struct Packs(PathBuf);

impl Drop for Packs {
    fn drop(&mut self) {
        // Leftovers in the folder for temporary files do no harm.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Packs {
    fn new(name: &str) -> Self {
        let res = Self(std::env::temp_dir().join(format!("miex_hytale_{name}_{}", std::process::id())));
        res.write("base/manifest.json", "{}");
        res.write("mod/manifest.json", "{}");
        res.write("mod/Server/readme.txt", "");
        res
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn item(&self, pack: &str, name: &str, text: &str) {
        self.write(&format!("{pack}/Server/Item/Items/Group/{name}.json"), text);
    }

    fn session(&self) -> Session {
        let info = |id: &str| PackInfo { id: id.into(), folder: self.0.join(id), ..Default::default() };
        let packs = vec![info("mod"), info("base")];
        let data = PackData::load(Arc::new(AppOptions::from_env()), packs, &Progress::default());
        Session::new(Arc::new(data), None)
    }
}

fn textures_of(session: &Session, name: &str) -> Vec<&'static str> {
    let id = session.blocks.id(session, name, &Compound::default(), i32::MAX);
    let pos = BlockPos::new(0, 0, 0, 0);
    let baked = session.baked(id, pos);
    let mut models = Vec::new();
    baked.collect_models(session, pos, &mut models);
    models.iter().flat_map(|m| m.faces.iter().map(|f| m.texture(f.texture)).collect::<Vec<_>>()).collect()
}

#[test]
fn blocks_inherit_across_packs() {
    let packs = Packs::new("blocks");
    let stone = r#"{"BlockType": {"Group": "Rock", "Textures": [{"All": "BlockTextures/Stone.png"}]}}"#;
    packs.item("base", "Stone", stone);
    packs.item("mod", "Glass", r#"{"Parent": "Stone", "BlockType": {"Opacity": "Transparent"}}"#);
    packs.item("base", "Loop", r#"{"Parent": "Loop", "BlockType": {"Textures": [{"All": "BlockTextures/Loop.png"}]}}"#);
    // A broken file does not hide the one below it.
    packs.item("mod", "Stone", "{");
    packs.item("base", "Grass", r#"{"BlockType": {"BiomeTintUp": 1, "Textures": [{"All": "BlockTextures/Grass.png"}],
        "TransitionTexture": "BlockTextures/Edge.png", "TransitionToGroups": ["Rock"]}}"#);
    packs.write("base/Server/Item/Block/Fluids/Water.json", r#"{"Textures": [{"All": "BlockTextures/Water.png"}]}"#);
    packs.write("mod/Server/Item/Block/Fluids/Sea.json", r#"{"Parent": "Water"}"#);
    let session = packs.session();

    assert_eq!(textures_of(&session, "hytale:Stone"), ["hytale:BlockTextures/Stone"; 6]);
    assert_eq!(textures_of(&session, "hytale:Glass"), ["hytale:BlockTextures/Stone"; 6]);
    assert_eq!(textures_of(&session, "hytale:Loop"), ["hytale:BlockTextures/Loop"; 6]);
    // Unlike everything else, the group is not inherited.
    assert_eq!(session.tags.names_in("hytale:Rock"), ["hytale:Stone"]);

    let config = &session.config;
    assert!(config.transparent_occlusion.contains("hytale:Glass"));
    assert!(!config.transparent_occlusion.contains("hytale:Stone"));
    assert!(config.liquid.contains("hytale:Water") && config.liquid.contains("hytale:Sea"));
    assert!(session.tints.get("hytale:Grass").is_some() && session.tints.get("hytale:Stone").is_none());
    assert!(!session.connected_textures.is_empty());

    let sea = HytalePack::find_fluid(&session, "hytale:Sea").unwrap();
    let default = crate::model::baked::DynamicModels::default_texture(&*sea);
    assert_eq!((default.texture, default.apply_tint), ("hytale:BlockTextures/Water", true));
}

#[test]
fn items_and_entities_have_models() {
    let packs = Packs::new("models");
    packs.write("base/Common/Items/Chair.blockymodel", CHAIR);
    packs.item("base", "Chair", r#"{"Model": "Items/Chair.blockymodel", "Texture": "Items/Chair.png"}"#);
    packs.item("base", "Red", r#"{"Parent": "Chair", "Texture": "Items/Red.png"}"#);
    packs.item("mod", "Red_Copy", r#"{"Parent": "Red"}"#);
    packs.write("base/Server/Models/Seat.json", r#"{"Model": "Items/Chair.blockymodel", "Texture": "Items/Seat.png"}"#);
    let session = packs.session();

    let none = Compound::default();
    let texture = |name: &str| {
        let handler = session.item_handler(name, &none).unwrap();
        let model = handler.model(&session, name, &none, crate::model::display::NONE).unwrap();
        assert_eq!(model.faces.len(), 3);
        model.texture(model.faces[0].texture)
    };
    assert_eq!(texture("hytale:Chair"), "hytale:Items/Chair");
    assert_eq!(texture("hytale:Red_Copy"), "hytale:Items/Red");

    let mut model = Compound::default();
    model.set_str("Id", "Seat");
    let nested = ["Model", "Model", "Components"].into_iter().fold(model, |inner, name| {
        let mut outer = Compound::default();
        outer.insert(name, Tag::Compound(inner));
        outer
    });
    let entity = Entity::bare("hytale:ModelEntity".into(), nested);
    let model = session.entity_handler(&entity.id).unwrap().model(&session, &entity).unwrap();
    assert_eq!(model.texture(model.faces[0].texture), "hytale:Items/Seat");
    // The 16 units are half a block here, and the models of entities are only half as large as that.
    let [min_x, .., max_x, _, _] = model.bounding_box();
    assert!((max_x - min_x - 4.0).abs() < 1e-3, "{min_x} {max_x}");
    let empty = Entity::bare(entity.id.clone(), Compound::default());
    assert!(session.entity_handler(&empty.id).unwrap().model(&session, &empty).is_none());
}

#[test]
fn environments_inherit_colours() {
    let packs = Packs::new("environments");
    let folder = "base/Server/Environments/Zone";
    packs.write(&format!("{folder}/Env_Zone.json"), r##"{"WaterTint": "#1070c0", "SkyTint": "#ff0000", "Other": 1}"##);
    packs.write(&format!("{folder}/Env_Forest.json"), r##"{"Parent": "Env_Zone", "SkyTint": "#00ff00"}"##);
    packs.write(&format!("{folder}/Env_Loop.json"), r##"{"Parent": "Env_Loop", "SkyTint": "#0000ff"}"##);
    let session = packs.session();
    let color = |biome: &str, name: &str| {
        let id = intern::intern(name);
        session.biome(biome).colors.iter().find(|(n, _)| *n == id).map(|(_, c)| *c)
    };
    assert_eq!(color("hytale:Env_Forest", "minecraft:sky"), Some(Color::from_rgb(0x00FF00)));
    assert_eq!(color("hytale:Env_Forest", "minecraft:water"), Some(Color::from_rgb(0x1070C0)));
    assert_eq!(color("hytale:Env_Loop", "minecraft:sky"), Some(Color::from_rgb(0x0000FF)));
    assert_eq!(color("hytale:Env_Loop", "minecraft:other"), None);
}

#[test]
fn finds_textures() {
    let packs = Packs::new("textures");
    for file in ["Blocks/A.png", "Blocks/A.tga", "BlockTextures/B.png", "NPC/C.png", "Sounds/D.png"] {
        packs.write(&format!("base/Common/{file}"), "");
    }
    let session = packs.session();
    let file = |name: &str| Some(session.texture(name)?.file_name()?.to_str()?.to_owned());
    assert_eq!(file("hytale:Blocks/A").as_deref(), Some("A.tga"));
    assert_eq!(file("hytale:BlockTextures/B.png").as_deref(), Some("B.png"));
    assert_eq!(file("hytale:BlockTextures/Missing"), None);
    assert_eq!(file("hytale:Blocks"), None);

    let pack = HytalePack::all(&session).last().unwrap();
    let names = |group| pack.textures(&[group]).into_iter().map(|(name, _)| name).collect::<Vec<_>>();
    assert_eq!(names(TextureGroup::Blocks), ["hytale:Blocks/A", "hytale:BlockTextures/B"]);
    assert_eq!(names(TextureGroup::Entity), ["hytale:NPC/C"]);
    assert_eq!(names(TextureGroup::Gui), [""; 0]);
}
