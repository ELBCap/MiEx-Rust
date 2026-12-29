use crate::math::{Matrix, Vec3};
use crate::model::{Model, ModelBone};
use crate::molang::Name;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Keyframe {
    /// Seconds.
    pub time: f32,
    pub value: f32,
}

/// The values of one attribute over time, in order and with at most one key for each time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    keys: Vec<Keyframe>,
}

impl Track {
    pub fn keys(&self) -> &[Keyframe] {
        &self.keys
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// The index of the first key that is not before `time`.
    fn position(&self, time: f32) -> usize {
        // Almost always the question is about the newest keys.
        match self.keys.last() {
            Some(last) if last.time < time => self.keys.len(),
            _ => self.keys.partition_point(|k| k.time < time),
        }
    }

    /// Adds a key or replaces the one at exactly the same time.
    pub fn set(&mut self, time: f32, value: f32) {
        let index = self.position(time);
        match self.keys.get_mut(index) {
            Some(key) if key.time == time => key.value = value,
            _ => self.keys.insert(index, Keyframe { time, value }),
        }
    }

    pub fn last(&self) -> Option<Keyframe> {
        self.keys.last().copied()
    }

    /// The value of the key at exactly this time.
    pub fn exact(&self, time: f32) -> Option<f32> {
        self.keys.get(self.position(time)).filter(|k| k.time == time).map(|k| k.value)
    }

    fn around(&self, time: f32) -> Option<(Keyframe, Keyframe)> {
        let last = self.keys.len().checked_sub(1)?;
        let end = self.position(time);
        Some((self.keys[end.saturating_sub(1).min(last)], self.keys[end.min(last)]))
    }

    /// The interpolated value, or 0 when there are no keys.
    pub fn at(&self, time: f32) -> f32 {
        let Some((start, end)) = self.around(time) else { return 0.0 };
        if start.time == end.time {
            return start.value;
        }
        let t = (time - start.time) / (end.time - start.time);
        start.value * (1.0 - t) + end.value * t
    }

    /// The value of the key closest to the given time, or 0 when there are no keys.
    pub fn nearest(&self, time: f32) -> f32 {
        let Some((start, end)) = self.around(time) else { return 0.0 };
        if (start.time - time).abs() <= (end.time - time).abs() { start.value } else { end.value }
    }
}

/// Combines the tracks of three axes into keys that have all of them. Missing axes are 0.
pub fn merge_tracks(tracks: [Option<&Track>; 3]) -> Vec<(f32, [f32; 3])> {
    let keys = tracks.map(|t| t.map_or(&[][..], Track::keys));
    let mut next = [0; 3];
    let mut res = Vec::with_capacity(keys.iter().map(|k| k.len()).max().unwrap_or(0));
    loop {
        let time = keys.iter().zip(next).filter_map(|(k, i)| Some(k.get(i)?.time)).min_by(f32::total_cmp);
        let Some(time) = time else { return res };
        let mut value = [0.0; 3];
        for axis in 0..3 {
            if keys[axis].get(next[axis]).is_some_and(|k| k.time == time) {
                value[axis] = keys[axis][next[axis]].value;
                next[axis] += 1;
            } else if let Some(track) = tracks[axis] {
                value[axis] = track.at(time);
            }
        }
        res.push((time, value));
    }
}

/// Position, rotation in degrees and scale that a bone has without any animation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BindPose {
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
    pub pivot: [f32; 3],
}

impl BindPose {
    fn new(bone: &ModelBone, offset: Vec3) -> Self {
        Self {
            position: (bone.translation + offset).to_array(),
            rotation: bone.rotation.to_array(),
            scale: bone.scaling.to_array(),
            pivot: bone.pivot.to_array(),
        }
    }

    pub fn is_identity(&self) -> bool {
        self.position == [0.0; 3] && self.rotation == [0.0; 3] && self.scale == [1.0; 3]
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoneTracks {
    pub position: [Track; 3],
    /// Degrees.
    pub rotation: [Track; 3],
    pub scale: [Track; 3],
}

impl BoneTracks {
    pub fn is_empty(&self) -> bool {
        [&self.position, &self.rotation, &self.scale].into_iter().flatten().all(Track::is_empty)
    }
}

#[derive(Clone, Debug)]
pub struct PoseBone {
    pub name: Name,
    /// Index into [`Pose::bones`].
    pub parent: Option<usize>,
    pub bind: BindPose,
    /// Empty until an animation is applied.
    pub tracks: BoneTracks,
}

impl PoseBone {
    /// The position, rotation and scale at a moment.
    pub fn transform_at(&self, time: f32) -> [[f32; 3]; 3] {
        let sample = |tracks: &[Track; 3], bind: [f32; 3]| {
            let mut res = bind;
            for (value, track) in res.iter_mut().zip(tracks) {
                if !track.is_empty() {
                    *value = track.at(time);
                }
            }
            res
        };
        [
            sample(&self.tracks.position, self.bind.position),
            sample(&self.tracks.rotation, self.bind.rotation),
            sample(&self.tracks.scale, self.bind.scale),
        ]
    }

    fn local_matrix(&self, time: f32) -> Matrix {
        let [position, rotation, scale] = self.transform_at(time).map(Vec3::from_array);
        let pivot = Vec3::from_array(self.bind.pivot);
        Matrix::translate(position)
            * (Matrix::translate(pivot)
                * (Matrix::rotate(rotation) * (Matrix::scale(scale) * Matrix::translate(pivot * -1.0))))
    }
}

#[derive(Clone, Debug)]
pub struct PoseLocator {
    pub name: Name,
    pub offset: Vec3,
    pub rotation: Vec3,
    /// Index into [`Pose::bones`].
    pub bone: Option<usize>,
}

/// How an entity moves: the animated attributes of the entity itself and of all its bones.
#[derive(Clone, Debug, Default)]
pub struct Pose {
    /// World coordinates in blocks.
    pub position: [Track; 3],
    /// Degrees.
    pub yaw: Track,
    pub pitch: Track,
    /// Relative to the body.
    pub head_yaw: Track,
    pub head_pitch: Track,
    pub scale: [Track; 3],
    pub bones: Vec<PoseBone>,
    pub locators: Vec<PoseLocator>,
}

impl Pose {
    /// Takes the bones and locators of a model. `offset` is added to the position of every bone.
    pub fn from_model(model: &Model, offset: Vec3) -> Self {
        let bones = model.bones.iter().map(|b| PoseBone {
            name: Name::new(&b.name),
            parent: b.parent,
            bind: BindPose::new(b, offset),
            tracks: BoneTracks::default(),
        });
        let locators = model.locators.iter().map(|l| PoseLocator {
            name: Name::new(&l.name),
            offset: l.offset,
            rotation: l.rotation,
            bone: l.bone,
        });
        Self { bones: bones.collect(), locators: locators.collect(), ..Self::default() }
    }

    pub fn bone_index(&self, name: Name) -> Option<usize> {
        self.bones.iter().position(|b| b.name == name)
    }

    pub fn bone(&self, name: Name) -> Option<&PoseBone> {
        self.bones.iter().find(|b| b.name == name)
    }

    /// Adds a key with the bind pose to every bone, as the start for the animations of a frame.
    pub fn key_bind_pose(&mut self, time: f32) {
        for bone in &mut self.bones {
            for axis in 0..3 {
                bone.tracks.position[axis].set(time, bone.bind.position[axis]);
                bone.tracks.rotation[axis].set(time, bone.bind.rotation[axis]);
                bone.tracks.scale[axis].set(time, bone.bind.scale[axis]);
            }
        }
    }

    pub fn bone_matrix(&self, index: usize, time: f32) -> Matrix {
        let mut matrix = Matrix::IDENTITY;
        let mut current = Some(index);
        // The bound protects against bones that are their own ancestor.
        for _ in 0..=self.bones.len() {
            let Some(bone) = current.and_then(|i| self.bones.get(i)) else { break };
            matrix = bone.local_matrix(time) * matrix;
            current = bone.parent;
        }
        matrix
    }

    pub fn locator_matrix(&self, name: Name, time: f32) -> Matrix {
        let Some(locator) = self.locators.iter().find(|l| l.name == name) else { return Matrix::IDENTITY };
        let bone = locator.bone.map_or(Matrix::IDENTITY, |b| self.bone_matrix(b, time));
        bone * (Matrix::translate(locator.offset) * Matrix::rotate(locator.rotation))
    }

    /// Moves the bones of the model to where they are at the given time.
    pub fn apply(&self, model: &mut Model, time: f32) {
        for bone in &self.bones {
            let Some(index) = model.bone_index(bone.name.as_str()) else { continue };
            let target = &mut model.bones[index];
            let nearest = |tracks: &[Track; 3], current: Vec3| {
                let mut res = current.to_array();
                for (value, track) in res.iter_mut().zip(tracks).filter(|(_, t)| !t.is_empty()) {
                    *value = track.nearest(time);
                }
                Vec3::from_array(res)
            };
            target.translation = nearest(&bone.tracks.position, target.translation);
            target.rotation = nearest(&bone.tracks.rotation, target.rotation);
            target.scaling = nearest(&bone.tracks.scale, target.scaling);
        }
    }
}
