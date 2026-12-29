use super::*;
use crate::model::baked::{BakedModels, BlockPos};
use crate::model::Model;
use crate::options::AppOptions;
use crate::util::intern;
use crate::util::json::json;
use crate::util::progress::Progress;

/// A folder with a pack, removed at the end of the test.
struct TestPack(PathBuf);

impl TestPack {
    fn new(name: &str, files: &[(&str, Value)]) -> Self {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-packs").join(name);
        let res = Self(folder);
        res.write("manifest.json", b"{}");
        for (file, value) in files {
            res.write(file, value.to_string().as_bytes());
        }
        res
    }

    fn write(&self, file: &str, content: &[u8]) {
        let path = self.0.join(file);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("can create folders");
        std::fs::write(path, content).expect("can write");
    }

    fn write_image(&self, file: &str, width: u32, height: u32) {
        self.write(file, b"");
        crate::image::Image::new(width, height).write(&self.0.join(file)).expect("can write");
    }

    fn load(&self) -> Session {
        assert!(BedrockPack::supports(&self.0));
        let info = PackInfo { id: "test".to_owned(), folder: self.0.clone(), ..Default::default() };
        let options = Arc::new(AppOptions::from_env());
        Session::new(Arc::new(PackData::load(options, vec![info], &Progress::default())), None)
    }
}

impl Drop for TestPack {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn block(components: Value, permutations: Value) -> Value {
    json!({"minecraft:block": {
        "description": {"identifier": "test:block"}, "components": components, "permutations": permutations
    }})
}

#[test]
fn bakes_blocks() {
    let geometry = json!({"minecraft:geometry": [{
        "description": {"identifier": "geometry.test"},
        "bones": [
            {"name": "Base", "cubes": [{"origin": [-8, 0, -8], "size": [16, 8, 16], "uv": [0, 0]}]},
            {"name": "Knob", "cubes": [{"origin": [-8, 8, -8], "size": [2, 2, 2], "uv": [0, 0]}]}
        ]
    }]});
    let components = json!({
        "tag:test:solid": {},
        "minecraft:geometry": {"identifier": "geometry.test", "bone_visibility": {"Knob": "q.block_state('test:on')"}},
        "minecraft:material_instances": {
            "*": {"texture": "varied", "render_method": "alpha_test"}, "up": {"texture": "plain"}
        }
    });
    let turned = json!([{
        "condition": "q.block_state('test:turned')",
        "components": {"minecraft:transformation": {"rotation": [0, 90, 0], "translation": [0, 0.5, 0]}}
    }]);
    let pack = TestPack::new("blocks", &[
        ("blocks/a.json", block(components, turned)),
        ("models/blocks/a.geo.json", geometry),
        ("textures/terrain_texture.json", json!({"texture_data": {
            "plain": {"textures": "textures/blocks/plain"},
            "varied": {"textures": {"variations": [
                {"path": "textures/blocks/v0", "weight": 1}, {"path": "textures/blocks/v1", "weight": 3}
            ]}}
        }})),
    ]);
    let session = pack.load();
    assert!(session.config.transparent_occlusion.contains("test:block"));
    assert_eq!(session.tags.names_in("#test:block/solid"), ["test:block"]);

    let bake = |on: &str, turned: &str| {
        let properties: Compound = [("test:on", on), ("test:turned", turned)].into_iter().collect();
        let id = session.blocks.id(&session, "test:block", &properties, 0);
        let baked = session.baked(id, BlockPos::default());
        let BakedModels::Static(groups) = &baked.models else { panic!("expected static models") };
        groups[0].clone()
    };
    let models = bake("false", "false");
    assert_eq!(models.iter().map(|m| m.weight).collect::<Vec<_>>(), [1.0, 3.0]);
    // The knob is hidden. Its faces are the last ones.
    assert_eq!(models[1].faces.len(), 6);
    let texture = |i: usize| models[1].texture(models[1].faces[i].texture);
    assert_eq!((texture(0), texture(5)), ("minecraft:blocks/v1", "minecraft:blocks/plain"));
    let mut bounds = models[0].bounding_box();
    bounds.iter_mut().for_each(|v| *v = v.round());
    assert_eq!(bounds, [0.0, 0.0, 0.0, 16.0, 8.0, 16.0]);

    let models = bake("true", "true");
    assert_eq!(models[0].faces.len(), 12);
    // On the east side in the files, so at x = 16 and z = 0. A quarter turn moves it to another corner.
    let knob = models[0].faces[6..].iter().flat_map(|f| f.points).map(|p| p.map(f32::round));
    let corner = knob.fold([f32::MAX; 3], |a, p| std::array::from_fn(|i| a[i].min(p[i])));
    assert_eq!(corner[1], 16.0);
    assert!(corner[0] == 14.0 && corner[2] == 14.0 || corner[0] == 0.0 && corner[2] == 0.0, "{corner:?}");
}

#[test]
fn finds_textures_and_their_animations() {
    let pack = TestPack::new("textures", &[
        ("textures/flipbook_textures.json", json!([
            {"flipbook_texture": "textures/blocks/fire", "atlas_tile": "fire", "ticks_per_frame": 2}
        ])),
        ("textures/terrain_texture.json", json!({"texture_data": {"fire": {"textures": "textures/blocks/fire"}}})),
    ]);
    pack.write_image("textures/blocks/fire.png", 4, 12);
    pack.write_image("textures/blocks/plain.png", 4, 4);
    pack.write("texts/en_US.lang", b"\xEF\xBB\xBFtile.fire.name=Fire\t#comment\n## a=b\n");
    let session = pack.load();
    for name in ["minecraft:block/fire", "minecraft:blocks/fire", "fire", "textures/blocks/fire"] {
        assert_eq!(session.texture(name), Some(pack.0.join("textures/blocks/fire.png")), "{name}");
    }
    assert_eq!(session.texture("minecraft:block/missing"), None);
    let meta = session.mcmeta("minecraft:block/fire").expect("a texture");
    assert_eq!(meta.frames, [(0, 2), (1, 2), (2, 2)]);
    assert!(!session.mcmeta("minecraft:block/plain").expect("a texture").animate);
    assert_eq!(session.localisation("tile.fire.name", None).as_deref(), Some("Fire"));
    let textures = session.packs[0].textures(&[TextureGroup::Blocks]);
    assert_eq!(textures.len(), 2);
    assert_eq!(textures[0].0, "minecraft:blocks/fire");
}

#[test]
fn biomes_have_tags_and_colors() {
    let pack = TestPack::new("biomes", &[
        ("biomes/a.json", json!({"minecraft:biome": {
            "description": {"identifier": "test:a"},
            "components": {"minecraft:tags": {"tags": ["cold"]}, "minecraft:map_tints": {"grass": "#ffffff"}}
        }})),
        ("biomes_client.json", json!({"biomes": {"test:a": {"water_surface_color": "#000000"}}})),
    ]);
    let session = pack.load();
    assert_eq!(session.tags.names_in("#minecraft:worldgen/biome/cold"), ["test:a"]);
    let biome = session.biome("test:a");
    let color = |name| biome.color(intern::intern(name)).map(|c| c.r.round());
    assert_eq!((color("minecraft:grass"), color("minecraft:water")), (Some(1.0), Some(0.0)));
}

#[test]
fn the_newest_entity_definition_is_used() {
    let entity = |version: &str, geometry: &str| {
        json!({"minecraft:client_entity": {"description": {
            "identifier": "test:e", "min_engine_version": version, "geometry": {"default": geometry},
            "render_controllers": ["controller.render.default"], "textures": {"default": "textures/entity/e"}
        }}})
    };
    let pack = TestPack::new("entities", &[
        ("entity/a.json", entity("1.8.0", "geometry.missing")),
        ("entity/b.json", entity("1.10.0", "geometry.full_block")),
        ("entity/c.json", entity("1.9.0", "geometry.missing")),
    ]);
    let session = pack.load();
    let entity = crate::entity::Entity::load(&session, "test:e", Compound::default()).expect("is defined");
    let model = entity.model(&session).expect("has a render controller");
    assert_eq!(model.faces.len(), 6);
    assert_eq!(model.texture(model.faces[0].texture), "minecraft:entity/e");
}

#[test]
fn animations_move_bones_once() {
    let pack = TestPack::new("animations", &[
        ("animations/a.json", json!({"animations": {"animation.up": {
            "loop": true, "animation_length": 2.0,
            "bones": {"a": {"position": {"0.0": [0, 0, 0], "2.0": [0, 8, 0]}}}
        }}})),
        ("models/a.json", json!({"minecraft:geometry": [{
            "description": {"identifier": "geometry.a"},
            "bones": [{"name": "a", "cubes": [{"origin": [0, 0, 0], "size": [1, 1, 1], "uv": [0, 0]}]}]
        }]})),
    ]);
    let session = pack.load();
    let animation = block_animation(&session, "animation.up").expect("exists");
    assert_eq!((animation.duration, animation.animates.points), (2.0, true));
    let mut model = Model::clone(&session.models.get(&session, "geometry.a", false));
    animate_model(&session, &mut model, &animation, 1.0);
    let bottom = model.bounding_box()[1];
    assert!((bottom - 4.0).abs() < 0.01, "{bottom}");
}
