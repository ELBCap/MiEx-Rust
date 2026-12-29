use super::*;
use crate::entity::Animator;
use crate::math::Vec3;
use crate::model::{Model, ModelBone};
use crate::nbt::Compound;
use crate::options::AppOptions;
use crate::pack::PackData;
use crate::util::json;

fn session() -> Session {
    Session::new(Arc::new(PackData::empty(Arc::new(AppOptions::from_env()))), None)
}

fn animated(controller: &str, animations: &[(&str, &str)]) -> Entity {
    let mut model = Model::new("test", false);
    let mut arm = ModelBone::new("Arm");
    arm.translation = Vec3::new(1.0, 0.0, 0.0);
    model.bones.push(arm);
    let mut set = AnimationSet::default();
    for (name, source) in animations {
        set.insert(name, Arc::new(Animation::from_bedrock(name, &json::parse(source).unwrap())));
    }
    let mut entity = Entity::bare("minecraft:test".into(), Compound::new());
    entity.animator = Animator::new(Controller::from_bedrock(&json::parse(controller).unwrap()), set);
    entity.start_animation(&model, 0.0, Vec3::ZERO);
    entity
}

/// Plays `frames` frames of a quarter of a second and returns the X position of the arm in each.
fn positions(entity: &mut Entity, frames: usize) -> Vec<f32> {
    let session = session();
    let times = (0..frames).map(|i| i as f32 * 0.25);
    times.clone().for_each(|time| entity.animate(&session, time, 0.25));
    let bone = entity.pose.as_ref().unwrap().bone(Name::new("ARM")).unwrap();
    times.map(|time| bone.tracks.position[0].at(time)).collect()
}

const ALWAYS: &str = r#"{"states": {"default": {"animations": ["move"]}}}"#;

#[test]
fn track_interpolates_between_sorted_keys() {
    let mut track = Track::default();
    assert_eq!(track.at(1.0), 0.0);
    for (time, value) in [(2.0, 20.0), (0.0, 0.0), (1.0, 5.0), (1.0, 10.0)] {
        track.set(time, value);
    }
    assert_eq!(track.keys().len(), 3);
    assert_eq!([-1.0, 0.0, 0.5, 1.0, 1.75, 9.0].map(|t| track.at(t)), [0.0, 0.0, 5.0, 10.0, 17.5, 20.0]);
    assert_eq!((track.nearest(1.4), track.exact(1.4), track.exact(2.0)), (10.0, None, Some(20.0)));
}

#[test]
fn merged_tracks_have_all_axes() {
    let mut x = Track::default();
    let mut z = Track::default();
    x.set(0.0, 0.0);
    x.set(2.0, 2.0);
    z.set(1.0, 5.0);
    let merged = merge_tracks([Some(&x), None, Some(&z)]);
    assert_eq!(merged, [(0.0, [0.0, 0.0, 5.0]), (1.0, [1.0, 0.0, 5.0]), (2.0, [2.0, 0.0, 5.0])]);
}

#[test]
fn looping_and_holding() {
    let keys = r#""animation_length": 0.5, "bones": {"arm": {"position": {"0.0": [0, 0, 0], "0.5": [4, 0, 0]}}}"#;
    let play = |extra: &str| positions(&mut animated(ALWAYS, &[("move", &format!("{{{extra} {keys}}}"))]), 5);
    assert_eq!(play(r#""loop": true,"#), [1.0, 3.0, 5.0, 3.0, 5.0]);
    assert_eq!(play(r#""loop": "hold_on_last_frame","#), [1.0, 3.0, 5.0, 5.0, 5.0]);
    assert_eq!(play(""), [1.0, 3.0, 5.0, 1.0, 1.0]);
    assert_eq!(play(r#""blend_weight": 0.5, "loop": true,"#), [1.0, 2.0, 3.0, 2.0, 3.0]);
}

#[test]
fn scripts_see_the_animation_time() {
    let mut entity = animated(ALWAYS, &[("move", r#"{"loop": true, "animation_length": 100,
        "timeline": {"0.25": "v.hit = 1;"}, "bones": {"arm": {"position": ["query.anim_time * 2 + this", 0, 0]}}}"#)]);
    assert_eq!(positions(&mut entity, 3), [2.0, 2.5, 3.0]);
    assert_eq!(entity.variables.get(Name::new("hit")).unwrap().as_number(), 1.0);
}

#[test]
fn controller_changes_state_and_runs_events() {
    let controller = r#"{"initial_state": "a", "states": {
        "a": {"animations": ["move"], "transitions": [{"b": "query.all_animations_finished"}], "on_exit": "v.left = 1"},
        "b": {"animations": [{"other": "v.left"}], "on_entry": ["v.entered = v.left + 1;"]}}}"#;
    let still = |x: i32| {
        format!(r#"{{"animation_length": 0.25, "loop": true, "bones": {{"arm": {{"position": [{x}, 0, 0]}}}}}}"#)
    };
    let mut entity = animated(controller, &[("move", &still(1)), ("other", &still(7))]);
    assert_eq!(positions(&mut entity, 5), [2.0, 2.0, 2.0, 8.0, 8.0]);
    assert_eq!(entity.variables.get(Name::new("entered")).unwrap().as_number(), 2.0);
}

#[test]
fn controllers_that_contain_themselves_end() {
    let mut entity = animated(ALWAYS, &[("move", ALWAYS)]);
    assert_eq!(positions(&mut entity, 2), [1.0, 1.0]);
}

#[test]
fn catmull_rom_passes_through_keys() {
    let mut entity = animated(ALWAYS, &[("move", r#"{"loop": true, "bones": {"arm": {"position": {
        "0.0": {"post": [0, 0, 0], "lerp_mode": "catmullrom"}, "0.5": {"post": [2, 0, 0], "lerp_mode": "catmullrom"},
        "1.0": {"pre": [9, 0, 0], "post": [0, 0, 0]}}}}}"#)]);
    let x = positions(&mut entity, 5);
    assert_eq!((x[0], x[2], x[4]), (1.0, 3.0, 10.0));
}

#[test]
fn bones_inherit_the_matrix_of_their_parents() {
    let mut model = Model::new("test", false);
    let mut body = ModelBone::new("body");
    body.rotation = Vec3::new(0.0, 90.0, 0.0);
    let mut head = ModelBone::new("head");
    head.translation = Vec3::new(0.0, 0.0, 2.0);
    head.parent = Some(0);
    model.bones.extend([body, head]);
    let mut pose = Pose::from_model(&model, Vec3::ZERO);
    let point = pose.bone_matrix(1, 0.0).transform_point(Vec3::ZERO);
    assert!((point - model.bone_matrix(1).transform_point(Vec3::ZERO)).length() < 1e-5, "{point:?}");
    assert!((point.x.abs() - 2.0).abs() < 1e-5);
    // Bones in a circle are garbage, but must not hang.
    pose.bones[0].parent = Some(1);
    pose.bone_matrix(1, 0.0);
}
