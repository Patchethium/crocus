//! Version 1 project document. Only this model crosses the JSON boundary.
use crate::easing::Easing;
use num_rational::Ratio;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

pub type Rational = Ratio<i128>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub version: u32,
    pub settings: Settings,
    pub sources: BTreeMap<SourceId, Source>,
    pub tracks: Vec<Track>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<i64>,
    #[serde(default)]
    pub effects: Vec<Effect>,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            version: 1,
            markers: vec![],
            settings: Settings::default(),
            sources: BTreeMap::new(),
            tracks: vec![
                Track::new("upper", "Track 2"),
                Track::new("base", "Track 1"),
            ],
            effects: vec![],
        }
    }
}
impl Project {
    pub fn track(&self, id: &str) -> &Track {
        self.tracks
            .iter()
            .find(|t| t.id == id)
            .expect("unknown track")
    }
    pub fn track_mut(&mut self, id: &str) -> &mut Track {
        self.tracks
            .iter_mut()
            .find(|t| t.id == id)
            .expect("unknown track")
    }
    pub fn visible_layers(&self, frame: i64) -> Vec<(&Track, &Object)> {
        self.tracks
            .iter()
            .filter(|t| !t.hidden)
            .filter_map(|t| {
                t.objects
                    .iter()
                    .find(|o| {
                        o.start <= frame
                            && frame < o.end()
                            && !matches!(o.kind, ObjectKind::Audio(_))
                    })
                    .map(|o| (t, o))
            })
            .collect()
    }
    pub fn visible(&self, frame: i64) -> Option<(&Track, &Object)> {
        self.visible_layers(frame).into_iter().next()
    }
    /// Removes trailing tracks with no objects while preserving empty tracks above a populated
    /// track so remaining tracks keep their row indices.
    pub fn prune_trailing_empty_tracks(&mut self) {
        while self.tracks.last().is_some_and(|t| t.objects.is_empty()) {
            self.tracks.pop();
        }
    }
    #[cfg(test)]
    pub fn move_object(
        &mut self,
        from: &str,
        to: &str,
        id: &str,
        start: i64,
        duration: i64,
        trim: i64,
    ) {
        let rate = self.settings.rate;
        let objects = &mut self.track_mut(from).objects;
        let index = objects
            .iter()
            .position(|o| o.id == id)
            .expect("unknown timeline object");
        let object = &mut objects[index];
        object.start = start;
        object.duration = duration;
        object.advance(trim, rate);
        if from != to {
            let object = objects.remove(index);
            self.track_mut(to).objects.push(object);
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct SourceId(pub u64);
impl From<SourceId> for String {
    fn from(id: SourceId) -> String {
        format!("s{}", id.0)
    }
}
impl TryFrom<String> for SourceId {
    type Error = &'static str;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        let id = Self(
            s.strip_prefix('s')
                .and_then(|n| n.parse().ok())
                .ok_or("invalid source ID")?,
        );
        if String::from(id) != s {
            return Err("noncanonical source ID");
        }
        Ok(id)
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Track {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub hidden: bool,
    pub objects: Vec<Object>,
    #[serde(default)]
    pub effects: Vec<Effect>,
}
impl Track {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Object {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keyframes: Vec<Keyframe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub id: String,
    pub start: i64,
    pub duration: i64,
    #[serde(flatten)]
    pub kind: ObjectKind,
    #[serde(default)]
    pub effects: Vec<Effect>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Keyframe {
    #[serde(default, skip_serializing_if = "Easing::is_linear")]
    pub easing: Easing,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<CurveSection>,
    pub frame: i64,
    pub transform: crate::Transform,
}

// A rebound can cross the target before it stops. Retain the original
// displacement even when the two new endpoints have the same pose.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CurveSection {
    pub range: [f64; 2],
    pub from: crate::Transform,
    pub to: crate::Transform,
}

impl CurveSection {
    pub fn valid(self) -> bool {
        let [a, b] = self.range;
        0. <= a
            && a < b
            && b <= 1.
            && [self.from, self.to]
                .iter()
                .all(|t| t.scale_x >= 0. && t.scale_y >= 0. && (0.0..=1.0).contains(&t.opacity))
    }
}

fn interpolate(x: crate::Transform, y: crate::Transform, f: f64) -> crate::Transform {
    let mix = |a: f64, b: f64| a * (1. - f) + b * f;
    crate::Transform {
        x: mix(x.x, y.x),
        y: mix(x.y, y.y),
        scale_x: mix(x.scale_x, y.scale_x).max(0.),
        scale_y: mix(x.scale_y, y.scale_y).max(0.),
        rotation: mix(x.rotation, y.rotation),
        opacity: mix(x.opacity, y.opacity).clamp(0., 1.),
        ..x
    }
}

impl Keyframe {
    fn sample(self, next: Self, time: f64) -> crate::Transform {
        let Some(section) = self.section else {
            return interpolate(self.transform, next.transform, self.easing.progress(time));
        };
        let [a, b] = section.range;
        let pose = |u| interpolate(section.from, section.to, self.easing.progress(u));
        let (start, end, current) = (pose(a), pose(b), pose(a + (b - a) * time));
        // Blend subsequent endpoint edits into the retained motion.
        let adjust = |field: fn(crate::Transform) -> f64| {
            field(current)
                + (field(self.transform) - field(start)) * (1. - time)
                + (field(next.transform) - field(end)) * time
        };
        crate::Transform {
            x: adjust(|t| t.x),
            y: adjust(|t| t.y),
            scale_x: adjust(|t| t.scale_x).max(0.),
            scale_y: adjust(|t| t.scale_y).max(0.),
            rotation: adjust(|t| t.rotation),
            opacity: adjust(|t| t.opacity).clamp(0., 1.),
            ..self.transform
        }
    }

    pub fn fraction(self, next: Self, frame: i64) -> f64 {
        (frame as i128 - self.frame as i128) as f64
            / (next.frame as i128 - self.frame as i128) as f64
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayerKey {
    pub frame: i64,
    pub overrides: BTreeMap<String, bool>,
}

/// Procedural eye poses in order from fully open to closed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Blink {
    #[serde(skip)]
    pub enabled: bool,
    pub interval_seconds: f64,
    pub speed_frames: u32,
    pub offset_frames: i32,
    #[serde(default)]
    pub source_frame: i64,
    pub poses: [Option<String>; 5],
}

impl Default for Blink {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_seconds: 4.,
            speed_frames: 1,
            offset_frames: 0,
            source_frame: 0,
            poses: Default::default(),
        }
    }
}

pub const BLINK: &str = "crocus.blink";
pub const EASING: &str = "crocus.easing";

impl Blink {
    pub fn write(&self, e: &mut Effect) {
        e.enabled = self.enabled;
        let serde_json::Value::Object(params) = serde_json::json!(self) else {
            unreachable!()
        };
        e.params = params.into_iter().collect();
    }

    pub fn valid(&self) -> bool {
        (0.1..=60.).contains(&self.interval_seconds)
            && (1..=60).contains(&self.speed_frames)
            && (-600..=600).contains(&self.offset_frames)
            && self.poses.iter().enumerate().all(|(i, p)| {
                p.as_ref()
                    .is_none_or(|key| !key.is_empty() && !self.poses[..i].contains(p))
            })
    }

    pub fn pose(&self, local: i64, fps: f64) -> Option<&str> {
        if !self.enabled {
            return None;
        }
        let open = self.poses[0].as_deref()?;
        self.poses[4].as_ref()?;
        let steps = self.poses.iter().flatten().count() as i64 - 1;
        let speed = i64::from(self.speed_frames);
        // Keep at least one open frame even at very short intervals.
        let period =
            ((self.interval_seconds * fps).round() as i64).max((2 * steps - 1) * speed + 1);
        let t = self
            .source_frame
            .saturating_add(local)
            .saturating_sub(i64::from(self.offset_frames));
        if t < period {
            return Some(open);
        }
        let step = (t % period) / speed + 1;
        if step >= 2 * steps {
            return Some(open);
        }
        self.poses
            .iter()
            .flatten()
            .nth(step.min(2 * steps - step) as usize)
            .map(String::as_str)
    }
}

impl Object {
    pub fn blink(&self) -> Option<Blink> {
        let e = self.effects.iter().find(|e| e.kind == BLINK)?;
        let params = serde::de::value::MapDeserializer::<_, serde_json::Error>::new(
            e.params.iter().map(|(key, value)| (key.as_str(), value)),
        );
        let mut b = Blink::deserialize(params).ok()?;
        b.enabled = e.enabled;
        Some(b)
    }

    // A stored non-linear segment also exposes the easing controls.
    pub fn has_curves(&self) -> bool {
        self.keyframes
            .iter()
            .any(|k| !k.easing.is_linear() || k.section.is_some())
    }

    pub fn easing_enabled(&self) -> bool {
        self.effects
            .iter()
            .find(|e| e.kind == EASING)
            .is_none_or(|e| e.enabled)
    }

    pub fn add_effect(&mut self, kind: &str) -> &mut Effect {
        if let Some(i) = self.effects.iter().position(|e| e.kind == kind) {
            return &mut self.effects[i];
        }
        let mut id = kind.to_owned();
        while self.effects.iter().any(|e| e.id == id) {
            id.push('_')
        }
        let mut effect = Effect {
            cube: None,
            id,
            kind: kind.to_owned(),
            enabled: true,
            params: BTreeMap::new(),
        };
        if kind == BLINK {
            Blink::default().write(&mut effect)
        }
        self.effects.push(effect);
        self.effects.last_mut().unwrap()
    }

    // Visibility is held until the next layer key and never uses transform easing.
    pub fn psd_overrides(&self, at: i64) -> Option<&BTreeMap<String, bool>> {
        let ObjectKind::Psd {
            layer_overrides,
            layer_keys,
            ..
        } = &self.kind
        else {
            return None;
        };
        let local = (at - self.start).clamp(0, self.duration - 1);
        let i = layer_keys.partition_point(|key| key.frame <= local);
        Some(if i == 0 {
            layer_overrides
        } else {
            &layer_keys[i - 1].overrides
        })
    }

    pub fn supports_animation(&self) -> bool {
        matches!(
            self.kind,
            ObjectKind::Video(_) | ObjectKind::Image { .. } | ObjectKind::Psd { .. }
        )
    }

    pub fn key_index(&self, at: i64) -> Result<usize, usize> {
        self.keyframes
            .binary_search_by_key(&(at - self.start), |k| k.frame)
    }

    // Search only visible keys. A tie selects the later frame.
    fn nearest_index<T>(&self, local: i64, keys: &[T], frame: impl Fn(&T) -> i64) -> Option<usize> {
        let i = keys.partition_point(|k| frame(k) < local);
        (i.saturating_sub(1)..(i + 1).min(keys.len()))
            .filter(|&j| (0..self.duration).contains(&frame(&keys[j])))
            .rev()
            .min_by_key(|&j| local.abs_diff(frame(&keys[j])))
    }

    // Endpoints are implicit until edited, so opening a project or trimming
    // through an existing curve never rewrites its animation.
    pub fn selected_key_at(&self, at: i64) -> Option<i64> {
        if !self.supports_animation() || !(self.start..self.end()).contains(&at) {
            return None;
        }
        let local = at - self.start;
        let nearest = self
            .nearest_index(local, &self.keyframes, |k| k.frame)
            .map(|i| self.keyframes[i].frame);
        [Some(self.duration - 1), nearest, Some(0)]
            .into_iter()
            .flatten()
            .min_by_key(|&f| local.abs_diff(f))
            .map(|f| self.start + f)
    }

    pub fn ensure_endpoints(&mut self) {
        for at in [self.start, self.end() - 1] {
            if self.key_index(at).is_err() {
                self.set_keyframe(at, self.transform_at(at));
            }
        }
    }

    pub fn selected_layer_key(&self, at: i64) -> Option<&LayerKey> {
        let ObjectKind::Psd { layer_keys, .. } = &self.kind else {
            return None;
        };
        if !(self.start..self.end()).contains(&at) {
            return None;
        }
        let index = self.nearest_index(at - self.start, layer_keys, |k| k.frame)?;
        layer_keys.get(index)
    }

    pub fn transform_at(&self, at: i64) -> crate::Transform {
        let keys = &self.keyframes;
        if keys.is_empty() {
            return crate::Transform::from_effects(&self.effects);
        }
        match self.key_index(at) {
            Ok(i) => keys[i].transform,
            Err(0) => keys[0].transform,
            Err(i) if i == keys.len() => keys[i - 1].transform,
            Err(i) => {
                let (a, b) = (keys[i - 1], keys[i]);
                let time = a.fraction(b, at - self.start);
                if self.easing_enabled() {
                    a.sample(b, time)
                } else {
                    interpolate(a.transform, b.transform, time)
                }
            }
        }
    }

    pub fn set_keyframe(&mut self, at: i64, transform: crate::Transform) {
        let frame = at - self.start;
        match self.key_index(at) {
            Ok(i) => self.keyframes[i].transform = transform,
            Err(i) => {
                let mut easing = Easing::LINEAR;
                let mut section = None;
                if i > 0 && i < self.keyframes.len() {
                    let a = self.keyframes[i - 1];
                    let time = a.fraction(self.keyframes[i], frame);
                    if a.section.is_none() && a.easing.can_subdivide() {
                        (self.keyframes[i - 1].easing, easing) = a.easing.split(time);
                    } else {
                        let source = a.section.unwrap_or(CurveSection {
                            range: [0., 1.],
                            from: a.transform,
                            to: self.keyframes[i].transform,
                        });
                        let [start, end] = source.range;
                        let cut = start + (end - start) * time;
                        self.keyframes[i - 1].section = Some(CurveSection {
                            range: [start, cut],
                            ..source
                        });
                        section = Some(CurveSection {
                            range: [cut, end],
                            ..source
                        });
                        easing = a.easing;
                    }
                }
                self.keyframes.insert(
                    i,
                    Keyframe {
                        frame,
                        transform,
                        easing,
                        section,
                    },
                );
            }
        }
    }

    pub fn remove_keyframe(&mut self, index: usize) {
        let removed = self.keyframes.remove(index);
        if index == 0 {
            return;
        }
        let has_next = index < self.keyframes.len();
        let previous = &mut self.keyframes[index - 1];
        // Join adjacent sections when deleting an inserted key.
        if let Some(mut left) = previous.section.take() {
            if let Some(right) = removed.section {
                if has_next
                    && previous.easing == removed.easing
                    && left.range[1] == right.range[0]
                    && left.from == right.from
                    && left.to == right.to
                {
                    left.range[1] = right.range[1];
                    if left.range != [0., 1.] {
                        previous.section = Some(left);
                    }
                }
            }
        }
    }

    pub fn edit_transform(&mut self, at: i64, transform: crate::Transform) {
        if let Some(target) = self.selected_key_at(at) {
            // A single-frame still has only one pose. Keep its static representation.
            if self.duration == 1 && self.keyframes.is_empty() {
                transform.write_to_effects(&mut self.effects);
                return;
            }
            self.ensure_endpoints();
            self.set_keyframe(target, transform);
        }
    }

    pub fn end(&self) -> i64 {
        self.start + self.duration
    }
    pub fn advance(&mut self, frames: i64, rate: (i32, i32)) {
        // Keep off-clip keys so extending a trim can recover the original motion.
        if let Some(mut b) = self.blink() {
            b.source_frame = b.source_frame.saturating_add(frames);
            b.write(self.add_effect(BLINK));
        }
        if let ObjectKind::Psd { layer_keys, .. } = &mut self.kind {
            for key in layer_keys {
                key.frame = key.frame.saturating_sub(frames);
            }
        }
        for key in &mut self.keyframes {
            key.frame = key.frame.saturating_sub(frames);
        }
        if let ObjectKind::Video(playback) | ObjectKind::Audio(playback) = &mut self.kind {
            playback.source_start = playback.time(frames, rate);
        }
    }
    pub fn split(&mut self, at: i64, id: String, rate: (i32, i32)) -> Self {
        let mut right = self.clone();
        right.id = id;
        right.start = at;
        right.duration = self.end() - at;
        self.duration = at - self.start;
        right.advance(self.duration, rate);
        right
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ObjectKind {
    Video(Playback),
    Audio(Playback),
    Image {
        source: SourceId,
    },
    Psd {
        source: SourceId,
        #[serde(default = "default_true", rename = "psdToolkitRules")]
        psd_toolkit_rules: bool,
        #[serde(
            default,
            skip_serializing_if = "BTreeMap::is_empty",
            rename = "layerOverrides"
        )]
        layer_overrides: BTreeMap<String, bool>,
        #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "layerKeys")]
        layer_keys: Vec<LayerKey>,
    },
    Text {
        content: String,
    },
    Shape {
        geometry: String,
        fill: String,
        stroke: Option<String>,
    },
    Adjustment,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Playback {
    pub source: SourceId,
    pub stream: usize,
    #[serde(with = "fraction")]
    pub source_start: Rational,
    #[serde(with = "fraction")]
    pub speed: Rational,
}
// Serde buffers tagged objects using 64-bit JSON integers. Keep the
// additional precision for arithmetic and reject out-of-range output.
mod fraction {
    use super::Rational;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    pub fn serialize<S: Serializer>(value: &Rational, s: S) -> Result<S::Ok, S::Error> {
        let pair = [*value.numer(), *value.denom()];
        let [n, d] = pair.map(i64::try_from);
        [
            n.map_err(serde::ser::Error::custom)?,
            d.map_err(serde::ser::Error::custom)?,
        ]
        .serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Rational, D::Error> {
        let [n, d] = <[i64; 2]>::deserialize(d)?;
        if d <= 0 {
            return Err(serde::de::Error::custom("expected positive denominator"));
        }
        Ok(Rational::new(n.into(), d.into()))
    }
}
impl Playback {
    pub fn time(&self, frames: i64, rate: (i32, i32)) -> Rational {
        self.source_start + frame_time(frames, rate) * self.speed
    }
}
pub fn frame_time(frames: i64, rate: (i32, i32)) -> Rational {
    Rational::new(frames as i128 * rate.1 as i128, rate.0 as i128)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Effect {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cube: Option<crate::visual::Cube>,
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub enabled: bool,
    pub params: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub width: u32,
    pub height: u32,
    #[serde(rename = "frameRate")]
    pub rate: (i32, i32),
    #[serde(rename = "sampleRate")]
    pub audio: u32,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            rate: (30, 1),
            audio: 48000,
        }
    }
}
impl Settings {
    pub fn fps(self) -> f64 {
        self.rate.0 as f64 / self.rate.1 as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn blink_uses_only_assigned_poses_and_reverses_on_opening() {
        let mut b = Blink {
            poses: ["A", "B", "C", "D", "E"].map(|s| Some(s.into())),
            ..Default::default()
        };
        assert_eq!(
            (119..128)
                .map(|t| b.pose(t, 29.97).unwrap())
                .collect::<String>(),
            "ABCDEDCBA"
        );
        b.poses[1] = None;
        b.poses[3] = None;
        b.offset_frames = -3;
        assert_eq!(
            (116..121)
                .map(|t| b.pose(t, 30.).unwrap())
                .collect::<String>(),
            "ACECA"
        );
        b.enabled = false;
        assert_eq!(b.pose(118, 30.), None);
        b.enabled = true;
        b.poses[4] = None;
        assert_eq!(b.pose(118, 30.), None);
        b.speed_frames = 0;
        assert!(!b.valid());
    }

    fn examples() -> impl Iterator<Item = &'static str> {
        include_str!("../docs/PROJECT.md")
            .split("```json")
            .skip(1)
            .map(|s| s.split_once("```").unwrap().0)
    }
    #[test]
    fn documented_project_round_trips_with_all_three_effect_stacks() {
        let mut examples = examples();
        let text = examples.next().unwrap();
        let mut project: Project = serde_json::from_str(text).unwrap();
        assert_eq!(
            serde_json::to_value(&project).unwrap(),
            serde_json::from_str::<serde_json::Value>(text).unwrap()
        );
        project
            .effects
            .push(serde_json::from_str(examples.next().unwrap()).unwrap());
        let json = serde_json::to_string(&project).unwrap();
        assert_eq!(serde_json::from_str::<Project>(&json).unwrap(), project);
        assert_eq!(
            project.sources[&SourceId(1)].path,
            PathBuf::from("media/recording.mp4")
        );
        let ObjectKind::Audio(p) = &project.tracks[2].objects[0].kind else {
            panic!()
        };
        assert_eq!(p.source_start, Rational::new(1024, 48000));
    }
    #[test]
    fn trim_and_split_keep_fractional_source_time_and_independent_effects() {
        let mut project: Project = serde_json::from_str(examples().next().unwrap()).unwrap();
        let rate = project.settings.rate;
        let ObjectKind::Video(p) = &mut project.tracks[1].objects[0].kind else {
            panic!()
        };
        p.speed = Rational::new(3, 2);
        project.move_object("t2", "t1", "o2", 160, 899, 1);
        let left = &mut project.tracks[0].objects[1];
        let right = left.split(161, "o4".into(), rate);
        let ObjectKind::Video(p) = right.kind else {
            panic!()
        };
        assert_eq!(
            p.source_start,
            Rational::from_integer(5) + Rational::new(1001, 10000)
        );
        assert!(project.tracks[1].objects.is_empty());
        let image = &mut project.tracks[0].objects[0];
        let mut copy = image.split(60, "o5".into(), rate);
        copy.effects[0].params.insert("scale".into(), json!(2));
        assert_eq!(image.effects[0].params["scale"], json!(0.5));
        assert_eq!(copy.kind, image.kind);
        assert!(serde_json::to_value(copy)
            .unwrap()
            .get("sourceStart")
            .is_none());
    }

    #[test]
    fn invalid_or_oversized_fractions_fail_without_rounding() {
        let mut project: Project = serde_json::from_str(examples().next().unwrap()).unwrap();
        let ObjectKind::Audio(playback) = &mut project.tracks[2].objects[0].kind else {
            panic!()
        };
        let mut invalid = serde_json::to_value(&playback).unwrap();
        invalid["sourceStart"] = json!([1, 0]);
        assert!(serde_json::from_value::<Playback>(invalid).is_err());
        playback.source_start = Rational::new(1, i64::MAX as i128 + 1);
        assert!(serde_json::to_string(&project).is_err());
    }
    #[test]
    fn generated_objects_need_no_media_or_playback_fields() {
        for kind in [
            ObjectKind::Text {
                content: "Title".into(),
            },
            ObjectKind::Shape {
                geometry: "rectangle".into(),
                fill: "#ffffff".into(),
                stroke: None,
            },
            ObjectKind::Adjustment,
        ] {
            let object = Object {
                keyframes: vec![],
                group: None,
                id: "o1".into(),
                start: 0,
                duration: 12,
                kind,
                effects: vec![],
            };
            let value = serde_json::to_value(&object).unwrap();
            for key in ["source", "stream", "sourceStart", "speed"] {
                assert!(value.get(key).is_none())
            }
            assert_eq!(serde_json::from_value::<Object>(value).unwrap(), object);
        }
    }
}
