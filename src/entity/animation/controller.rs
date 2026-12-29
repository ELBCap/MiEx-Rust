use super::{Event, PlayState, Stage};
use crate::math::lerp;
use crate::molang::{Name, Script};

/// A variable that is calculated from an input with a curve.
#[derive(Clone, Debug)]
pub struct RemapVariable {
    pub name: Name,
    pub input: Script,
    /// Pairs of input and output, in order.
    pub curve: Vec<(f32, f32)>,
}

impl RemapVariable {
    fn eval(&self, stage: &mut Stage) -> f32 {
        let Some(last) = self.curve.len().checked_sub(1) else { return 0.0 };
        let input = stage.number(&self.input);
        let end = self.curve.partition_point(|(key, _)| *key < input);
        let (start, end) = (end.saturating_sub(1).min(last), end.min(last));
        let ((k1, v1), (k2, v2)) = (self.curve[start], self.curve[end]);
        if k1 == k2 { v1 } else { lerp(v1, v2, (input - k1) / (k2 - k1)) }
    }
}

#[derive(Clone, Debug)]
pub struct ControllerState {
    pub name: Name,
    /// Names from the [`AnimationSet`](super::AnimationSet) and their weights.
    pub animations: Vec<(Name, Script)>,
    /// The first condition that holds leads to the state with that name.
    pub transitions: Vec<(Name, Script)>,
    /// Seconds for blending into the next state.
    pub blend_duration: f32,
    pub on_entry: Vec<Event>,
    pub on_exit: Vec<Event>,
    pub variables: Vec<RemapVariable>,
}

impl ControllerState {
    pub fn new(name: &str) -> Self {
        Self {
            name: Name::new(name),
            animations: Vec::new(),
            transitions: Vec::new(),
            blend_duration: 0.0,
            on_entry: Vec::new(),
            on_exit: Vec::new(),
            variables: Vec::new(),
        }
    }

    pub fn add_animation(&mut self, name: &str, weight: Script) {
        self.animations.push((Name::new(name), weight));
    }

    /// Plays the animations of the state and returns the name of the state to go to next.
    fn play(&self, stage: &mut Stage, children: &mut Children, time: f32, weight: f32) -> Option<Name> {
        stage.clock.anim_time = time;
        let mut clips = children.iter().filter(|(_, _, is_controller)| !is_controller).peekable();
        // Nothing has played yet in the first frame, which does not mean that everything is done.
        stage.clock.all_finished = clips.peek().is_some() || self.animations.is_empty();
        stage.clock.any_finished = false;
        for (_, state, _) in clips {
            stage.clock.any_finished |= state.finished;
            stage.clock.all_finished &= state.finished;
        }
        for variable in &self.variables {
            let value = variable.eval(stage);
            stage.entity.variables.set(variable.name, value);
        }
        let animations = stage.animations;
        for (name, script) in &self.animations {
            let weight = stage.number(script) * weight;
            if weight <= 0.0 {
                continue;
            }
            let Some(animation) = animations.get(*name) else { continue };
            let index = children.iter().position(|(n, _, _)| n == name).unwrap_or_else(|| {
                let is_controller = matches!(animation.content, super::Content::Controller(_));
                children.push((*name, PlayState::default(), is_controller));
                children.len() - 1
            });
            animation.play(stage, &mut children[index].1, time, weight);
        }
        let holds = |stage: &mut Stage, condition: &Script| condition.boolean(&mut stage.molang());
        self.transitions.iter().find(|(_, condition)| holds(stage, condition)).map(|(name, _)| *name)
    }
}

/// Animations by name, and whether they are controllers.
type Children = Vec<(Name, PlayState, bool)>;

/// Where an entity is in a controller. States are given by index.
#[derive(Clone, Debug, Default)]
pub(super) struct Progress {
    current: Option<usize>,
    previous: Option<usize>,
    /// When the current state was entered.
    current_start: f32,
    previous_start: f32,
    /// For each state that was active.
    children: Vec<(usize, Children)>,
}

impl Progress {
    fn children(&mut self, state: usize) -> &mut Children {
        let index = self.children.iter().position(|(s, _)| *s == state).unwrap_or_else(|| {
            self.children.push((state, Vec::new()));
            self.children.len() - 1
        });
        &mut self.children[index].1
    }

    /// Lets all animations start from the beginning.
    fn restart(&mut self) {
        for (_, state, _) in self.children.iter_mut().flat_map(|(_, c)| c) {
            *state = PlayState::default();
        }
    }
}

/// Plays the animations of one of several states and switches between them.
#[derive(Clone, Debug)]
pub struct Controller {
    pub initial_state: Name,
    pub states: Vec<ControllerState>,
    /// Scripts that run before each frame.
    pub before: Vec<Script>,
}

impl Default for Controller {
    fn default() -> Self {
        Self { initial_state: Name::new("default"), states: Vec::new(), before: Vec::new() }
    }
}

impl Controller {
    /// Plays everything in `state` all the time.
    pub fn with_state(state: ControllerState) -> Self {
        Self { initial_state: state.name, states: vec![state], before: Vec::new() }
    }

    fn find(&self, name: Name) -> Option<usize> {
        self.states.iter().position(|s| s.name == name)
    }

    pub(crate) fn play(&self, stage: &mut Stage, state: &mut PlayState, time: f32, weight: f32) {
        for script in &self.before {
            script.eval(&mut stage.molang());
        }
        let progress = &mut state.controller;
        let current = match progress.current {
            Some(current) => current,
            None => {
                let Some(initial) = self.find(self.initial_state) else { return };
                progress.current = Some(initial);
                progress.current_start = time;
                self.states[initial].on_entry.iter().for_each(|e| e.run(stage));
                initial
            }
        };
        let mut blend = 1.0;
        if let Some(previous) = progress.previous {
            let duration = self.states[previous].blend_duration;
            if duration > 0.0 {
                blend = ((time - progress.current_start) / duration).min(1.0);
            }
            if blend > 0.0 && blend < 1.0 {
                let start = progress.previous_start;
                self.states[previous].play(stage, progress.children(previous), time - start, weight * (1.0 - blend));
            }
        }
        let start = progress.current_start;
        let next = self.states[current].play(stage, progress.children(current), time - start, weight * blend);
        let Some(next) = next.and_then(|name| self.find(name)) else { return };
        progress.previous = Some(current);
        progress.previous_start = start;
        progress.current = Some(next);
        progress.current_start = time;
        progress.restart();
        self.states[current].on_exit.iter().for_each(|e| e.run(stage));
        self.states[next].on_entry.iter().for_each(|e| e.run(stage));
    }
}
