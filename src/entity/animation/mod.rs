//! Animations of entities and blocks: key frames, scripts and the state machines that mix them.
//!
//! [`Animation`] and [`AnimationSet`] are what packs define; they are shared and never change.
//! [`PlayState`] is where one entity is in one animation, and [`Pose`] is the outcome: the key
//! frames of the entity and all its bones.

mod bedrock;
mod clip;
mod controller;
mod track;

pub use clip::{BoneClip, Channel, Clip, Event, Interpolation, Key, KeyValue};
pub use controller::{Controller, ControllerState, RemapVariable};
pub use track::{merge_tracks, BindPose, BoneTracks, Keyframe, Pose, PoseBone, PoseLocator, Track};

use super::Entity;
use crate::molang::{Clock, Context, Globals, Name, Script};
use crate::session::Session;
use std::sync::Arc;

/// An animation, or a controller that decides which animations play.
#[derive(Debug)]
pub struct Animation {
    pub name: String,
    /// Seconds. Controllers have no length.
    pub length: f32,
    pub content: Content,
}

#[derive(Debug)]
pub enum Content {
    Clip(Clip),
    Controller(Controller),
}

impl Animation {
    pub fn from_controller(name: &str, controller: Controller) -> Self {
        Self { name: name.to_owned(), length: 0.0, content: Content::Controller(controller) }
    }

    /// Writes the key frames of the current moment into the pose of the entity. `time` is the time
    /// since the start of the scene or of the state of the parent controller.
    pub fn play(&self, stage: &mut Stage, state: &mut PlayState, time: f32, weight: f32) {
        // Controllers can contain each other.
        if stage.depth >= MAX_DEPTH {
            return;
        }
        stage.depth += 1;
        let clock = stage.clock;
        match &self.content {
            Content::Clip(clip) => clip.play(self.length, stage, state, time, weight),
            Content::Controller(controller) => controller.play(stage, state, time, weight),
        }
        stage.clock = clock;
        stage.depth -= 1;
    }
}

const MAX_DEPTH: u32 = 16;

/// The animations of an entity by the names that its controllers use.
#[derive(Clone, Debug, Default)]
pub struct AnimationSet(Vec<(Name, Arc<Animation>)>);

impl AnimationSet {
    pub fn insert(&mut self, name: &str, animation: Arc<Animation>) {
        let name = Name::new(name);
        self.0.retain(|(n, _)| *n != name);
        self.0.push((name, animation));
    }

    pub fn get(&self, name: Name) -> Option<&Arc<Animation>> {
        self.0.iter().find(|(n, _)| *n == name).map(|(_, a)| a)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Where an entity is in an animation or controller.
#[derive(Clone, Debug, Default)]
pub struct PlayState {
    anim_time: f32,
    /// The start delay, once it is known.
    started: Option<f32>,
    /// The pause before the next loop, once the end was reached.
    loop_delay: Option<f32>,
    finished: bool,
    controller: controller::Progress,
}

impl PlayState {
    pub fn is_finished(&self) -> bool {
        self.finished
    }
}

/// Everything needed to play animations for one frame of one entity.
pub struct Stage<'a> {
    pub session: &'a Session,
    /// Needs a pose, otherwise only scripts and events have an effect.
    pub entity: &'a mut Entity,
    pub animations: &'a AnimationSet,
    pub globals: Option<&'a Globals>,
    /// Where the entity is, for queries about the world.
    pub position: [f32; 3],
    clock: Clock,
    depth: u32,
}

impl<'a> Stage<'a> {
    /// `time` is measured from the start of the scene.
    pub fn new(
        session: &'a Session,
        entity: &'a mut Entity,
        animations: &'a AnimationSet,
        time: f32,
        delta_time: f32,
    ) -> Self {
        let position = entity.position_at(time);
        let clock = Clock { global_time: time, delta_time, ..Clock::default() };
        Self { session, entity, animations, globals: None, position, clock, depth: 0 }
    }

    /// The context for scripts of the animation that currently plays.
    pub fn molang(&mut self) -> Context<'_> {
        let mut context = self.entity.molang(self.session, self.position);
        context.globals = self.globals;
        context.clock = Some(self.clock);
        context
    }

    fn number(&mut self, script: &Script) -> f32 {
        match script.as_constant() {
            Some(value) => value.as_number(),
            None => script.number(&mut self.molang()),
        }
    }
}

#[cfg(test)]
mod tests;
