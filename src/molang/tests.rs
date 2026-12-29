use super::*;
use crate::nbt::{Compound, Tag};
use crate::options::AppOptions;
use crate::pack::PackData;
use crate::session::Session;
use crate::util::java::JavaRandom;

struct Scene {
    session: Session,
    properties: Compound,
    variables: Variables,
    random: JavaRandom,
}

impl Scene {
    fn new() -> Self {
        Self {
            session: Session::new(Arc::new(PackData::empty(Arc::new(AppOptions::from_env()))), None),
            properties: Compound::new(),
            variables: Variables::default(),
            random: JavaRandom::new(7),
        }
    }

    fn eval(&mut self, source: &str) -> Value {
        let script = Script::parse(source).unwrap_or_else(|e| panic!("{source}: {e}"));
        let mut context = Context::new(
            &self.session,
            "minecraft:cow",
            &self.properties,
            [1.5, 64.0, -2.5],
            &mut self.variables,
            &mut self.random,
        );
        script.eval(&mut context)
    }

    fn number(&mut self, source: &str) -> f32 {
        self.eval(source).as_number()
    }

    fn text(&mut self, source: &str) -> String {
        self.eval(source).as_text().into_owned()
    }
}

#[test]
fn operators_follow_precedence() {
    let mut scene = Scene::new();
    for (source, expected) in [
        ("1 + 2 * 3 - 4 / 2", 5.0),
        ("-2 * -(3 + 1)", 8.0),
        ("10 - 4 - 3", 3.0),
        ("!0 + 1", 2.0),
        ("1 < 2 == true", 1.0),
        ("0 || 1 && 0", 0.0),
        ("0 ? 1 : 0 ? 2 : 3", 3.0),
        ("1 ? 2 : 3 + 4", 2.0),
        ("(0 ? 5) ?? 6", 6.0),
        ("variable.unset ?? variable.other ?? 4", 4.0),
        ("1.5e1 + .5f", 15.5),
        ("MATH.Max(Q.position(0), 1)", 1.5),
        ("math.clamp(12, 0, 5)", 5.0),
        ("return 1; 2", 1.0),
        ("1; 2", 2.0),
        ("", 0.0),
    ] {
        assert_eq!(scene.number(source), expected, "{source}");
    }
}

#[test]
fn variables_and_fields() {
    let mut scene = Scene::new();
    assert_eq!(scene.number("v.a = v.B = 3; v.a + variable.b"), 6.0);
    assert_eq!(scene.number("v.location.x = 4; v.location.y = 5; v.location.X + v.location.y"), 9.0);
    assert_eq!(scene.number("t.x = 2; { t.x = t.x + 1; t.y = 1; }; t.x + t.y"), 4.0);
    // Temporary variables do not survive.
    assert!(scene.eval("t.x").is_null());
    // The field of a number ends the script with the value before it.
    assert_eq!(scene.number("7; v.a.b; 8"), 7.0);
}

#[test]
fn loops() {
    let mut scene = Scene::new();
    assert_eq!(scene.number("t.n = 0; loop(10, { t.n = t.n + 1; t.n >= 4 ? break; }); return t.n;"), 4.0);
    assert_eq!(scene.number("t.n = 0; loop(5, { t.n = t.n + 1; t.n > 2 ? { continue; }; v.a = t.n; }); v.a"), 2.0);
    assert_eq!(scene.number("t.n = 0; loop(1000000, { t.n = t.n + 1; }); t.n"), 1024.0);
    let list = [1.0, 2.0, 3.5].map(Value::Number).to_vec();
    scene.variables.set(Name::new("list"), Value::Array(Arc::new(list)));
    assert_eq!(scene.number("t.sum = 0; for_each(t.i, v.list, { t.sum = t.sum + t.i; }); t.sum"), 6.5);
    assert_eq!(scene.number("v.list[4] + v.list[-1]"), 3.0);
    assert_eq!(scene.number("loop(10, { return 3; }); 4"), 3.0);
}

#[test]
fn text_and_comparison() {
    let mut scene = Scene::new();
    scene.properties.set_str("facing", "north");
    scene.properties.set_str("age", "7");
    scene.properties.insert("lit", Tag::Byte(1));
    assert_eq!(scene.text("q.block_state('facing')"), "north");
    assert_eq!(scene.text("q.block_state('facing') == 'north' ? 'yes' : 'no'"), "yes");
    assert_eq!(scene.number("q.block_state('age') == 7"), 1.0);
    assert_eq!(scene.number("q.block_state('lit') == true"), 1.0);
    assert_eq!(scene.number("query.has_block_state('nothing')"), 0.0);
    assert_eq!(scene.number("'a' != 'b'"), 1.0);
    assert_eq!(scene.text("minecraft_word"), "minecraft_word");
    assert_eq!(scene.number("q.any(3, 1, 3) + q.all(2, 2, 2) + q.approx_eq(1, 1.00000001) + q.in_range(1, 0, 2)"), 4.0);
}

#[test]
fn random_numbers_stay_in_range() {
    let mut scene = Scene::new();
    let mut seen = [false; 3];
    for _ in 0..200 {
        let v = scene.number("math.random_integer(1, 3)");
        seen[v as usize - 1] = true;
        assert!((5.0..6.0).contains(&scene.number("math.random(5, 6)")));
        assert!((2.0..=12.0).contains(&scene.number("math.die_roll_integer(2, 1, 6)")));
    }
    assert_eq!(seen, [true; 3]);
    assert_eq!(scene.number("math.lerprotate(350, 10, 0.5)"), 360.0);
}

#[test]
fn hostile_input_is_rejected() {
    for repeated in ["(", "-", "{", "1+", "v.a = "] {
        assert!(Script::parse(&repeated.repeat(5000)).is_err());
    }
    for source in ["1 2", "variable", "1 = 2", "@", "loop(3)"] {
        assert!(Script::parse(source).is_err(), "{source}");
    }
    assert!(Script::compile("1 +").as_constant().is_none());
}

#[test]
fn constants_are_folded() {
    let constant = |source| Script::compile(source).as_constant().map(|v| v.as_number());
    assert_eq!(constant("2 * math.cos(0) + 1"), Some(3.0));
    assert_eq!(constant("math.random(0, 1)"), None);
    assert_eq!(constant("query.anim_time"), None);
}
