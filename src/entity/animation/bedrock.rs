use super::{
    Animation, BoneClip, Channel, Clip, Content, Controller, ControllerState, Event, Interpolation, Key, KeyValue,
    RemapVariable,
};
use crate::molang::{Name, Script};
use crate::util::json::{JsonExt, Object, Value};
use crate::util::log;

impl Animation {
    /// An entry of the `animations` of an animation file, or of the `animation_controllers` of a
    /// controller file.
    pub fn from_bedrock(name: &str, value: &Value) -> Self {
        if value.get("states").is_some() || name.starts_with("controller.") {
            return Self::from_controller(name, Controller::from_bedrock(value));
        }
        let clip = Clip::from_bedrock(name, value);
        let length = value.get("animation_length").and_then(Value::f32);
        let length = length.unwrap_or_else(|| clip.bones.iter().map(BoneClip::length).fold(0.0, f32::max));
        Self { name: name.to_owned(), length, content: Content::Clip(clip) }
    }
}

impl Clip {
    fn from_bedrock(name: &str, value: &Value) -> Self {
        let mut res = Self::default();
        match value.get("loop") {
            Some(Value::String(text)) => res.hold = text == "hold_on_last_frame",
            Some(other) => res.looping = other.boolean().unwrap_or(false),
            None => {}
        }
        let script = |key: &str| value.get(key).and_then(Script::from_json);
        let or = |key: &str, default: &Script| script(key).unwrap_or_else(|| default.clone());
        res.start_delay = or("start_delay", &res.start_delay);
        res.loop_delay = or("loop_delay", &res.loop_delay);
        res.blend_weight = or("blend_weight", &res.blend_weight);
        res.time_update = script("anim_time_update");
        res.override_previous = value.get("override_previous_animation").and_then(Value::boolean).unwrap_or(false);
        for (bone, data) in entries(value, "bones") {
            res.bones.push(BoneClip {
                position: channels(data, "position"),
                rotation: channels(data, "rotation"),
                scale: channels(data, "scale"),
                ..BoneClip::new(bone)
            });
        }
        for (time, data) in entries(value, "timeline") {
            match time.trim().parse::<f32>() {
                Ok(time) => res.events.extend(events(Some(data)).into_iter().map(|e| (time, e))),
                Err(_) => log::warn(format_args!("Animation {name} has an event at the invalid time \"{time}\"")),
            }
        }
        res
    }
}

fn entries<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = (&'a String, &'a Value)> {
    value.get(key).and_then(Value::as_object).into_iter().flatten()
}

/// One item or a list of them.
fn one_or_many(value: Option<&Value>) -> &[Value] {
    match value {
        Some(Value::Array(items)) => items,
        Some(item) => std::slice::from_ref(item),
        None => &[],
    }
}

fn channels(bone: &Value, key: &str) -> Option<[Channel; 3]> {
    let value = bone.get(key)?;
    let mut res: [Channel; 3] = Default::default();
    match value {
        Value::Object(keys) if !keys.contains_key("pre") && !keys.contains_key("post") => {
            for (time, value) in keys {
                match time.trim().parse() {
                    Ok(time) => insert_key(&mut res, time, value),
                    Err(_) => log::warn_once(format_args!("Invalid time \"{time}\" of a key frame")),
                }
            }
        }
        value => insert_key(&mut res, 0.0, value),
    }
    Some(res)
}

fn insert_key(channels: &mut [Channel; 3], time: f32, value: &Value) {
    let (before, after, interpolation) = match value {
        Value::Object(object) => {
            let smooth = object.get("lerp_mode").is_some_and(|v| v == "catmullrom");
            let (before, after) = (object.get("pre").and_then(vector), object.get("post").and_then(vector));
            (
                before.clone().or_else(|| after.clone()),
                after.or(before),
                if smooth { Interpolation::CatmullRom } else { Interpolation::Linear },
            )
        }
        value => {
            let value = vector(value);
            (value.clone(), value, Interpolation::Linear)
        }
    };
    let (Some(before), Some(after)) = (before, after) else { return };
    for ((channel, before), after) in channels.iter_mut().zip(before).zip(after) {
        channel.insert(Key { time, before, after, interpolation });
    }
}

/// The values for the three axes. With only two, the first one is also used for Z.
fn vector(value: &Value) -> Option<[KeyValue; 3]> {
    match value {
        Value::Array(items) if items.iter().any(Value::is_object) => {
            let mut res = [0.0; 3].map(KeyValue::Number);
            for (axis, value) in items.iter().filter_map(Value::as_object).flatten() {
                let index = match axis.as_str() {
                    "x" | "X" => 0,
                    "y" | "Y" => 1,
                    "z" | "Z" => 2,
                    _ => continue,
                };
                res[index] = key_value(value);
            }
            Some(res)
        }
        Value::Array(items) => {
            let x = key_value(items.first()?);
            let y = items.get(1).map_or_else(|| x.clone(), key_value);
            let z = items.get(2).map_or_else(|| x.clone(), key_value);
            Some([x, y, z])
        }
        Value::Object(_) | Value::Null => None,
        value => {
            let value = key_value(value);
            Some([value.clone(), value.clone(), value])
        }
    }
}

fn key_value(value: &Value) -> KeyValue {
    match value {
        Value::String(source) => {
            let script = Script::compile(source);
            match script.as_constant() {
                Some(value) => KeyValue::Number(value.as_number()),
                None => KeyValue::Script(script),
            }
        }
        value => KeyValue::Number(value.f32().unwrap_or(0.0)),
    }
}

fn events(value: Option<&Value>) -> Vec<Event> {
    let codes = one_or_many(value).iter().filter_map(Value::text);
    codes
        .filter_map(|code| match code.strip_prefix("@s") {
            Some(event) => Some(Event::Trigger(event.trim().to_owned())),
            // Commands have no effect on how something looks.
            None if code.starts_with('/') => None,
            None => Some(Event::Script(Script::compile(&code))),
        })
        .collect()
}

/// Reads a list of names, each of them alone or with a script: `["a", {"b": "query.is_baby"}]`.
pub(crate) fn names_with_scripts(value: Option<&Value>) -> Vec<(Name, Script)> {
    let mut res = Vec::new();
    for item in one_or_many(value) {
        match item {
            Value::Object(object) => {
                let scripts = object.iter().filter_map(|(name, v)| Some((Name::new(name), Script::from_json(v)?)));
                res.extend(scripts);
            }
            item => res.extend(item.text().map(|name| (Name::new(&name), Script::constant(1.0.into())))),
        }
    }
    res
}

impl Controller {
    pub fn from_bedrock(value: &Value) -> Self {
        let mut res = Self::default();
        res.states.extend(entries(value, "states").map(|(name, state)| ControllerState::from_bedrock(name, state)));
        if let Some(name) = value.get("initial_state").and_then(Value::text) {
            res.initial_state = Name::new(&name);
        }
        res
    }

    /// The `scripts` of an entity definition: animations that always play, and scripts that run
    /// before them.
    pub fn from_entity_scripts(scripts: &Object) -> Option<Self> {
        if !scripts.contains_key("animate") && !scripts.contains_key("pre_animation") {
            return None;
        }
        let mut state = ControllerState::new("default");
        state.animations = names_with_scripts(scripts.get("animate"));
        let mut res = Self::with_state(state);
        res.before = one_or_many(scripts.get("pre_animation")).iter().filter_map(Script::from_json).collect();
        Some(res)
    }
}

impl ControllerState {
    fn from_bedrock(name: &str, value: &Value) -> Self {
        let mut res = Self::new(name);
        res.animations = names_with_scripts(value.get("animations"));
        res.transitions = names_with_scripts(value.get("transitions"));
        res.blend_duration = value.get("blend_transition").and_then(Value::f32).unwrap_or(0.0);
        res.on_entry = events(value.get("on_entry"));
        res.on_exit = events(value.get("on_exit"));
        for (name, variable) in entries(value, "variables") {
            let mut curve: Vec<(f32, f32)> = entries(variable, "remap_curve")
                .filter_map(|(input, output)| Some((input.trim().parse().ok()?, output.f32()?)))
                .collect();
            curve.sort_by(|a, b| a.0.total_cmp(&b.0));
            let input = variable.get("input").and_then(Script::from_json);
            res.variables.push(RemapVariable {
                name: Name::new(name.strip_prefix("variable.").unwrap_or(name)),
                input: input.unwrap_or_else(|| Script::constant(0.0.into())),
                curve,
            });
        }
        res
    }
}
