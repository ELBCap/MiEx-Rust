//! Entities and their simulation.
//!
//! An [`Entity`] owns everything that changes: its properties, Molang variables, random numbers
//! and [`Pose`]. What it looks like and how it behaves comes from the shared handlers of the packs.
//!
//! To animate an entity, call [`Entity::start_animation`] once and [`Entity::animate`] for every
//! frame. After that its [`Pose`] has the key frames.

pub mod ai;
pub mod animation;
mod builtins;
pub mod export;
pub mod spawning;

pub use builtins::EntityBuiltins;

use crate::math::Vec3;
use crate::model::Model;
use crate::molang::{Context, Name, Script, Variables};
use crate::nbt::{Compound, Tag};
use crate::session::Session;
use crate::util::java::JavaRandom;
use crate::util::{log, with_namespace};
use ai::EntityAi;
use animation::{AnimationSet, Controller, PlayState, Pose, Stage};
use std::sync::Arc;

/// What a kind of entity looks like.
pub trait EntityHandler: Send + Sync {
    /// Creates the model in its bind pose. The outcome is the same each time, also when it uses
    /// random numbers.
    fn model(&self, session: &Session, entity: &Entity) -> Option<Arc<Model>>;

    /// Fills in position, rotation, variables and animations of a new entity.
    fn setup(&self, session: &Session, entity: &mut Entity);

    /// How the entity behaves. `None` if it never moves.
    fn ai_handler(&self, _session: &Session, _entity: &Entity) -> Option<Arc<dyn EntityAiHandler>> {
        None
    }
}

/// How a kind of entity behaves.
pub trait EntityAiHandler: Send + Sync {
    /// Called once for each entity, after [`EntityHandler::setup`].
    fn create(&self, session: &Session, entity: &mut Entity) -> EntityAi;
}

/// Something without a model of its own, for running scripts and animations.
struct NoHandler;

impl EntityHandler for NoHandler {
    fn model(&self, _: &Session, _: &Entity) -> Option<Arc<Model>> {
        None
    }

    fn setup(&self, _: &Session, _: &mut Entity) {}
}

/// Animations that belong together: those of a resource pack or those of a behaviour.
#[derive(Clone, Default)]
pub struct Animator {
    pub controller: Option<Arc<Controller>>,
    /// The animations that the controller refers to.
    pub animations: Arc<AnimationSet>,
    pub state: PlayState,
}

impl Animator {
    pub fn new(controller: Controller, animations: AnimationSet) -> Self {
        Self { controller: Some(Arc::new(controller)), animations: Arc::new(animations), state: PlayState::default() }
    }

    /// Adds the animations of one frame to the pose. `time` counts from the start of the scene.
    pub fn play(&mut self, session: &Session, entity: &mut Entity, time: f32, delta_time: f32) {
        let Some(controller) = &self.controller else { return };
        let mut stage = Stage::new(session, entity, &self.animations, time, delta_time);
        controller.play(&mut stage, &mut self.state, time, 1.0);
    }
}

pub struct Entity {
    /// With namespace.
    pub id: String,
    pub properties: Compound,
    /// 0 if the world does not say.
    pub unique_id: i64,
    /// World coordinates in blocks.
    pub position: [f32; 3],
    /// Blocks per second.
    pub velocity: [f32; 3],
    /// Degrees.
    pub yaw: f32,
    pub pitch: f32,
    /// Relative to the body.
    pub head_yaw: f32,
    pub head_pitch: f32,
    pub handler: Arc<dyn EntityHandler>,
    pub variables: Variables,
    /// Scripts to run once before the simulation starts.
    pub init_scripts: Vec<Script>,
    /// Factors for the size, evaluated for every frame.
    pub scale: [Option<Script>; 3],
    pub animator: Animator,
    /// Exists while the entity is animated.
    pub pose: Option<Pose>,
    pub ai: Option<Box<EntityAi>>,
    pub random: JavaRandom,
    /// The position that scripts see as that of the camera.
    pub camera: [f32; 3],
}

impl Entity {
    /// Creates an entity that the packs know. Unknown ones are reported and recorded as missing.
    pub fn load(session: &Session, id: &str, properties: Compound) -> Option<Self> {
        let id = with_namespace(id);
        let Some(handler) = session.entity_handler(&id) else {
            if session.missing.entities.lock().insert(id.clone()) {
                log::warn(format_args!("No definition for the entity {id}"));
            }
            return None;
        };
        Some(Self::new(session, id, properties, handler))
    }

    pub fn new(session: &Session, id: String, properties: Compound, handler: Arc<dyn EntityHandler>) -> Self {
        let mut res = Self::bare(id, properties);
        res.handler = handler.clone();
        handler.setup(session, &mut res);
        if let Some(ai) = handler.ai_handler(session, &res) {
            res.ai = Some(Box::new(ai.create(session, &mut res)));
        }
        res
    }

    /// An entity that only exists to run scripts and animations.
    pub fn bare(id: String, properties: Compound) -> Self {
        let mut variables = Variables::default();
        variables.set(Name::new("gliding_speed_value"), 1.0);
        Self {
            id,
            properties,
            unique_id: 0,
            position: [0.0; 3],
            velocity: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            head_yaw: 0.0,
            head_pitch: 0.0,
            handler: Arc::new(NoHandler),
            variables,
            init_scripts: Vec::new(),
            scale: [None, None, None],
            animator: Animator::default(),
            pose: None,
            ai: None,
            random: JavaRandom::new(0),
            camera: [0.0; 3],
        }
    }

    pub fn model(&self, session: &Session) -> Option<Arc<Model>> {
        self.handler.model(session, self)
    }

    /// Makes the random numbers depend on the scene and on the entity.
    pub fn seed(&mut self, scene_seed: i64) {
        self.random = JavaRandom::new(scene_seed.wrapping_add(self.unique_id));
    }

    /// The animated position, or the initial one when there is no animation yet.
    pub fn position_at(&self, time: f32) -> [f32; 3] {
        let mut res = self.position;
        if let Some(pose) = &self.pose {
            for (value, track) in res.iter_mut().zip(&pose.position).filter(|(_, t)| !t.is_empty()) {
                *value = track.at(time);
            }
        }
        res
    }

    /// The context for scripts about this entity. Set `clock` for scripts that depend on time.
    pub fn molang<'a>(&'a mut self, session: &'a Session, position: [f32; 3]) -> Context<'a> {
        let (variables, random) = (&mut self.variables, &mut self.random);
        let mut context = Context::new(session, &self.id, &self.properties, position, variables, random);
        context.pose = self.pose.as_ref();
        context.camera = self.camera;
        context
    }

    /// Evaluates a script at the latest position of the entity.
    pub fn eval(&mut self, session: &Session, script: &Script) -> crate::molang::Value {
        let position = self.position_at(f32::INFINITY);
        script.eval(&mut self.molang(session, position))
    }

    /// Lets the behaviour react to an event. Does nothing without one.
    pub fn fire_event(&mut self, session: &Session, name: &str) {
        if self.ai.is_some() {
            EntityAi::fire_event(session, self, name);
        }
    }

    /// Creates the pose for the bones of the model, with the current attributes as the first key
    /// frame. `offset` moves the bones, in pixels.
    pub fn start_animation(&mut self, model: &Model, time: f32, offset: Vec3) {
        let mut pose = Pose::from_model(model, offset);
        for axis in 0..3 {
            pose.position[axis].set(time, self.position[axis]);
            pose.scale[axis].set(time, 1.0);
        }
        pose.yaw.set(time, self.yaw);
        pose.pitch.set(time, self.pitch);
        pose.head_yaw.set(time, self.head_yaw);
        pose.head_pitch.set(time, self.head_pitch);
        self.pose = Some(pose);
    }

    /// Plays the animations of the resource pack for one frame, starting from the bind pose.
    /// `time` counts from the start of the scene, `delta_time` from the previous frame.
    pub fn animate(&mut self, session: &Session, time: f32, delta_time: f32) {
        if let Some(pose) = &mut self.pose {
            pose.key_bind_pose(time);
        }
        let mut animator = std::mem::take(&mut self.animator);
        animator.play(session, self, time, delta_time);
        self.animator = animator;
    }

    /// Reads where the entity is from the saved data of either edition.
    pub fn read_placement(&mut self) {
        let numbers = |tag: Option<&Tag>| -> Vec<f32> {
            match tag {
                Some(Tag::List(v)) => v.iter().map(Tag::as_f32).collect(),
                Some(Tag::IntArray(v)) => v.iter().map(|v| *v as f32).collect(),
                _ => Vec::new(),
            }
        };
        let corner = |keys: [&str; 3]| {
            let values = keys.map(|key| self.properties.f32(key));
            values[0].map(|x| [x, values[1].unwrap_or(0.0), values[2].unwrap_or(0.0)])
        };
        let mut position = None;
        if let [x, y, z, ..] = numbers(self.properties.get("Pos"))[..] {
            position = Some([x, y, z]);
        }
        position = corner(["TileX", "TileY", "TileZ"]).map(|[x, y, z]| [x + 0.5, y, z + 0.5]).or(position);
        position = corner(["x", "y", "z"]).or(position);
        if let [x, y, z, ..] = numbers(self.properties.get("block_pos"))[..] {
            position = Some([x + 0.5, y, z + 0.5]);
        }
        self.position = position.unwrap_or(self.position);
        if let [yaw, pitch, ..] = numbers(self.properties.get("Rotation"))[..] {
            (self.yaw, self.pitch) = (yaw, pitch);
        }
    }
}
