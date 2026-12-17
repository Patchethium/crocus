//! Timeline edits are staged against a copy of the track data. Media and decoders
//! live outside history, so undo never reopens a file or undoes an import.
use crate::{
    easing::{Easing, Y_MAX, Y_MIN, Y_RANGE},
    lane,
    project::{Object, ObjectKind, Playback, Rational, Track},
    Editor, Panel, SourceId,
};
use rune_kit_core::TimelineMarker;
use std::collections::{BTreeMap, BTreeSet};
pub type Selection = BTreeSet<String>;
type Items = Vec<(usize, Object)>;
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone)]
pub struct Snapshot {
    pub tracks: Vec<Track>,
    pub markers: Vec<i64>,
    pub selected: Selection,
    track: String,
    pub at: i64,
}
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Mode {
    #[default]
    Protect,
    Insert,
    Overwrite,
}
impl Mode {
    pub fn title(self) -> &'static str {
        match self {
            Self::Protect => "Protect",
            Self::Insert => "Insert",
            Self::Overwrite => "Overwrite",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Protect => Self::Insert,
            Self::Insert => Self::Overwrite,
            Self::Overwrite => Self::Protect,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Undo,
    Redo,
    All,
    Clear,
    Copy,
    Cut,
    Paste,
    Duplicate,
    Delete,
    Ripple,
    Group,
    Ungroup,
    Independent,
    Split,
    TrimStart,
    TrimEnd,
    Marker,
    Mode,
}
#[derive(Default)]
pub struct Editing {
    pub(super) curve_drag: Option<CurveDrag>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    clipboard: Items,
    pub independent: bool,
    pub mode: Mode,
    pub pending: Option<Snapshot>,
    pub lane_pointer: Option<[f32; 2]>,
    pub edge_scroll: Option<crate::gesture::EdgeScroll>,
    pub gesture: Option<crate::gesture::Gesture>,
    pub preview: Option<crate::gesture::DragPreview>,
    pub marquee: Option<[f32; 4]>,
}
pub(super) struct CurveDrag {
    before: Snapshot,
    id: String,
    index: usize,
    original: [f64; 4],
    handle: usize,
}

#[derive(Debug, PartialEq)]
pub struct KeyframeStatus {
    pub editable: bool,
    pub exact: bool,
    pub removable: Option<i64>,
}

pub struct Segment {
    pub id: String,
    pub index: usize,
    pub first: i64,
    pub last: i64,
    pub time: f64,
    pub range: Option<[f64; 2]>,
    pub easing: Easing,
    pub editable: bool,
}

impl Editor {
    pub(super) fn effect_target(&self, id: &str) -> Option<(&Object, bool)> {
        self.project.tracks.iter().find_map(|t| {
            let o = t
                .objects
                .iter()
                .find(|o| o.id == id && o.supports_animation())?;
            Some((
                o,
                !t.locked
                    && self.edit.pending.is_none()
                    && self.edit.gesture.is_none()
                    && self.monitor.is_none(),
            ))
        })
    }

    pub(super) fn context_effect(&mut self, kind: &'static str) {
        let Some((_, _, Some(id))) = self.context_menu.take() else {
            return;
        };
        if !self.effect_target(&id).is_some_and(|(_, ok)| ok) {
            return;
        }
        self.select([id].into());
        self.open_inspector();
        self.edit_effect(kind, crate::EffectEdit::Add);
    }

    pub(super) fn edit_effect(&mut self, kind: &str, action: crate::EffectEdit) {
        use crate::{
            project::{BLINK, EASING},
            EffectEdit::*,
            Section,
        };
        let Some(id) = self.active_inspector_id() else {
            return;
        };
        let Some((obj, true)) = self.effect_target(&id) else {
            return;
        };
        let section = match kind {
            BLINK if matches!(obj.kind, ObjectKind::Psd { .. }) => Section::Blink,
            EASING => Section::Easing,
            crate::visual::COLOR => Section::Color,
            crate::visual::LUT => Section::Lut,
            crate::visual::WARP => Section::Warp,
            crate::compositor::MASK_EFFECT => Section::Mask,
            _ => return,
        };
        let exists =
            obj.effects.iter().any(|e| e.kind == kind) || kind == EASING && obj.has_curves();
        if matches!(action, Add) {
            self.pause();
            let mut expanded = [false; crate::SECTION_COUNT];
            expanded[section as usize] = true;
            self.sections = Some((id.clone(), expanded));
            self.blink_pickers = Default::default();
            self.easing_picker = Default::default();
            self.look_picker = Default::default();
            self.blend_picker = Default::default();
            if exists {
                return;
            }
        } else if !exists {
            return;
        }
        self.pause();
        let before = (!matches!(action, Parameter(..))).then(|| self.snapshot());
        let obj = self
            .project
            .tracks
            .iter_mut()
            .flat_map(|t| &mut t.objects)
            .find(|o| o.id == id)
            .unwrap();
        match action {
            Add => {
                if kind == EASING {
                    obj.ensure_endpoints();
                }
                let effect = obj.add_effect(kind);
                if kind == crate::compositor::MASK_EFFECT {
                    crate::compositor::Mask {
                        shape: crate::MaskShape::Rectangle,
                        ..Default::default()
                    }
                    .write(effect);
                }
            }
            Remove => {
                if kind == crate::visual::LUT {
                    self.lut_job = None;
                }
                obj.effects.retain(|e| e.kind != kind);
                if kind == EASING {
                    for k in &mut obj.keyframes {
                        k.easing = Easing::LINEAR;
                        k.section = None;
                    }
                }
            }
            Toggle => {
                let e = obj.add_effect(kind);
                e.enabled = !e.enabled;
            }
            Parameter(p, v) => {
                obj.add_effect(kind).params.insert(p.key.into(), v.into());
            }
            Look(name, cube) => {
                let effect = obj.add_effect(kind);
                effect.cube = cube;
                effect.params.insert("look".into(), name.into());
            }
            Reset => {
                let effect = obj.add_effect(kind);
                effect.params.clear();
                effect.cube = None;
            }
            Configure(b) => b.write(obj.add_effect(BLINK)),
        }
        self.composite_key = None;
        self.edited = true;
        if let Some(before) = before {
            self.sync_inspector_fields();
            self.remember(before);
        }
    }

    pub fn easing_segment(&self) -> Option<Segment> {
        let id = self.active_inspector_id()?;
        let at = self.timeline.playhead();
        for track in &self.project.tracks {
            let Some(o) = track.objects.iter().find(|o| o.id == id) else {
                continue;
            };
            let keys = &o.keyframes;
            if keys.len() < 2 || !(o.start..o.end()).contains(&at) {
                return None;
            }
            // At a key, prefer its outgoing segment. The last key edits the incoming one.
            let local = at - o.start;
            let index = keys
                .partition_point(|k| k.frame <= local)
                .saturating_sub(1)
                .min(keys.len() - 2);
            let (a, b) = (keys[index], keys[index + 1]);
            return Some(Segment {
                id,
                index,
                first: a.frame,
                last: b.frame,
                time: a.fraction(b, local).clamp(0., 1.),
                easing: a.easing,
                range: a.section.map(|s| s.range),
                editable: o.easing_enabled()
                    && !track.locked
                    && self.edit.pending.is_none()
                    && self.edit.gesture.is_none()
                    && self.monitor.is_none(),
            });
        }
        None
    }

    fn write_easing(&mut self, id: &str, index: usize, curve: Easing) {
        let Some(key) = self
            .project
            .tracks
            .iter_mut()
            .filter(|t| !t.locked)
            .flat_map(|t| &mut t.objects)
            .find(|o| o.id == id)
            .and_then(|o| o.keyframes.get_mut(index))
        else {
            return;
        };
        key.easing = curve;
        key.section = None;
        self.edited = true;
        self.sync_inspector_fields();
    }

    pub fn set_easing(&mut self, curve: Easing) {
        let Some(seg) = self.easing_segment() else {
            return;
        };
        if !seg.editable || (seg.easing == curve && seg.range.is_none()) || !curve.valid() {
            return;
        }
        self.pause();
        let before = self.snapshot();
        self.write_easing(&seg.id, seg.index, curve);
        self.remember(before);
    }

    pub fn drag_curve(&mut self, d: &mut rune::Drag, tx: &mut rune::Tx) {
        use rune::Phase;
        tx.instant();
        let w = d.w - 2. * CURVE_PAD;
        let h = d.h - 2. * CURVE_PAD;
        if matches!(d.phase, Phase::Down) {
            let Some(seg) = self.easing_segment() else {
                return;
            };
            if !seg.editable {
                return;
            }
            let Easing::Bezier(p) = seg.easing else {
                return;
            };
            if seg.range.is_some() {
                return;
            }
            let distance = |i: usize| {
                let dx = d.x - CURVE_PAD - w * p[i] as f32;
                let dy = d.y - CURVE_PAD - h * ((Y_MAX - p[i + 1]) / Y_RANGE) as f32;
                dx.hypot(dy)
            };
            let (a, b) = (distance(0), distance(2));
            if a.min(b) > 14. {
                return;
            }
            // Overlapping handles remain reachable from opposite sides.
            let first = a < b || (a == b && d.x < CURVE_PAD + w * p[0] as f32);
            let handle = if first { 0 } else { 2 };
            self.pause();
            self.edit.curve_drag = Some(CurveDrag {
                before: self.snapshot(),
                id: seg.id,
                index: seg.index,
                original: p,
                handle,
            });
            return;
        }
        let Some(drag) = self.edit.curve_drag.take() else {
            return;
        };
        let mut curve = drag.original;
        let i = drag.handle;
        if !d.cancelled() {
            let (lo, hi) = if i == 0 {
                (0., curve[2])
            } else {
                (curve[0], 1.)
            };
            curve[i] = (curve[i] + (d.dx / w) as f64).clamp(lo, hi);
            curve[i + 1] = (curve[i + 1] - (d.dy / h) as f64 * Y_RANGE).clamp(Y_MIN, Y_MAX);
        }
        self.write_easing(&drag.id, drag.index, Easing::Bezier(curve));
        if matches!(d.phase, Phase::Up) {
            self.remember(drag.before);
        } else {
            self.edit.curve_drag = Some(drag);
        }
        tx.request_poll();
    }
}

pub const CURVE_PAD: f32 = 12.;

pub fn members(tracks: &[Track], ids: &Selection) -> Items {
    tracks
        .iter()
        .enumerate()
        .flat_map(|(i, t)| {
            t.objects
                .iter()
                .filter(|o| ids.contains(&o.id))
                .map(move |o| (i, o.clone()))
        })
        .collect()
}
fn span(items: &Items) -> (i64, i64) {
    (
        items.iter().map(|(_, o)| o.start).min().unwrap(),
        items.iter().map(|(_, o)| o.end()).max().unwrap(),
    )
}
impl Editor {
    pub fn selected(&self) -> Selection {
        self.timeline
            .selected_clips()
            .iter()
            .map(|id| id.as_str().into())
            .collect()
    }
    pub fn expand(&self, mut ids: Selection) -> Selection {
        if !self.edit.independent {
            let objects = self.project.tracks.iter().flat_map(|t| &t.objects);
            let groups: BTreeSet<_> = objects
                .clone()
                .filter(|o| ids.contains(&o.id))
                .filter_map(|o| o.group.as_ref())
                .collect();
            ids.extend(
                objects
                    .filter(|o| o.group.as_ref().is_some_and(|g| groups.contains(g)))
                    .map(|o| o.id.clone()),
            );
        }
        ids
    }
    pub fn select(&mut self, ids: Selection) {
        self.timeline.clear_selection();
        for id in ids {
            self.timeline.select_clip(&id.into(), true);
        }
    }
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            tracks: self.project.tracks.clone(),
            markers: self.project.markers.clone(),
            selected: self.selected(),
            track: self.track.clone(),
            at: self.timeline.playhead(),
        }
    }
    pub fn extend_tracks(&mut self, state: &mut Snapshot, index: usize) {
        while state.tracks.len() <= index {
            let id = format!("track-{}", self.id());
            state
                .tracks
                .push(Track::new(id, format!("Track {}", state.tracks.len() + 1)));
        }
    }
    pub fn remember(&mut self, before: Snapshot) {
        if self.project.tracks == before.tracks && self.project.markers == before.markers {
            return;
        }
        self.edit.redo.clear();
        if self.edit.undo.len() >= 100 {
            self.edit.undo.remove(0);
        }
        self.edit.undo.push(before);
    }
    fn restore(&mut self, state: Snapshot) {
        self.pause();
        self.monitor = None;
        self.notice.clear();
        self.edit.pending = None;
        self.edit.edge_scroll = None;
        self.edit.preview = None;
        self.panel = Panel::Monitor;
        let y = self.timeline.scroll_y();
        // Keep Rune's clip order when a clip changes tracks.
        if self
            .project
            .tracks
            .iter()
            .map(|t| &t.id)
            .ne(state.tracks.iter().map(|t| &t.id))
        {
            for t in self.timeline.tracks().to_vec() {
                self.timeline.remove_track(&t.id);
            }
        }
        let keep: BTreeSet<_> = state
            .tracks
            .iter()
            .flat_map(|t| t.objects.iter().map(|o| o.id.as_str()))
            .collect();
        let removed: Vec<_> = self
            .timeline
            .clips()
            .iter()
            .filter(|c| !keep.contains(c.id.as_str()))
            .map(|c| c.id.clone())
            .collect();
        for id in removed {
            self.timeline.remove_clip(&id);
        }
        for m in self.timeline.markers().to_vec() {
            self.timeline.remove_marker(&m.id);
        }
        self.project.tracks = state.tracks;
        self.project.markers = state.markers;
        for &frame in &self.project.markers {
            self.timeline.add_marker(
                TimelineMarker::new(format!("mark-{frame}"), frame).label(format!("{frame}")),
            );
        }
        for index in 0..self.project.tracks.len() {
            let track = &self.project.tracks[index];
            self.timeline.add_track(lane(track));
            let id = track.id.clone();
            for i in 0..track.objects.len() {
                self.sync_object(&id, i);
            }
        }
        self.scroll_tracks(y);
        self.select_track(state.track);
        self.select(state.selected);
        self.timeline.set_playhead(state.at);
        self.edited = true;
    }
    pub fn commit(&mut self, state: Snapshot) {
        let before = self.snapshot();
        self.restore(state);
        self.remember(before);
    }
    fn commit_placement(&mut self, state: Snapshot) {
        // A drop into a scrolled viewport should stay under the pointer.
        let x = self.timeline.frame_to_x(state.at as f64);
        let keep_view = self.timeline.scroll_frame() > 0.
            && (0.0..=self.timeline.viewport().viewport_size[0]).contains(&x);
        self.commit(state);
        if !keep_view {
            self.timeline.fit_content(12.);
        }
    }
    pub fn accept(&mut self) {
        if let Some(state) = self.edit.pending.take() {
            self.commit_placement(state);
        }
    }
    pub fn cancel(&mut self) {
        self.edit.pending = None;
        self.edit.edge_scroll = None;
        self.edit.preview = None;
        self.edit.marquee = None;
        self.edit.gesture = None;
        self.notice.clear();
    }
    // Keyframes target only the clicked object, even in a linked selection.
    pub fn keyframe_status(&self, id: &str) -> Option<KeyframeStatus> {
        let at = self.timeline.playhead();
        self.project.tracks.iter().find_map(|track| {
            let o = track
                .objects
                .iter()
                .find(|o| o.id == id && o.supports_animation())?;
            let editable = !track.locked
                && self.edit.pending.is_none()
                && self.edit.gesture.is_none()
                && self.monitor.is_none()
                && (o.start..o.end()).contains(&at);
            Some(KeyframeStatus {
                editable,
                exact: at == o.start || at == o.end() - 1 || o.key_index(at).is_ok(),
                removable: o
                    .selected_key_at(at)
                    .filter(|&f| f != o.start && f != o.end() - 1),
            })
        })
    }

    pub fn change_keyframe(&mut self, add: bool) {
        let Some((_, _, Some(id))) = self.context_menu.take() else {
            return;
        };
        let Some(status) = self.keyframe_status(&id) else {
            return;
        };
        if !status.editable || (add && status.exact) || (!add && status.removable.is_none()) {
            return;
        }
        let before = self.snapshot();
        let at = before.at;
        let o = self
            .project
            .tracks
            .iter_mut()
            .flat_map(|t| &mut t.objects)
            .find(|o| o.id == id)
            .unwrap();
        o.ensure_endpoints();
        if add {
            o.set_keyframe(at, o.transform_at(at));
        } else if let Some(index) = status.removable.and_then(|f| o.key_index(f).ok()) {
            o.remove_keyframe(index);
        }
        self.select([id].into());
        self.remember(before);
        self.edited = true;
        self.notice.clear();
        self.sync_inspector_fields();
    }

    pub fn available(&self, action: Action) -> bool {
        use Action::*;
        let n = self.timeline.selected_clips().len();
        let selected = |o: &Object| {
            self.timeline
                .selected_clips()
                .iter()
                .any(|id| id.as_str() == o.id)
        };
        let unlocked = !self
            .project
            .tracks
            .iter()
            .any(|t| t.locked && t.objects.iter().any(selected));
        let at = self.timeline.playhead();
        let can_trim = || {
            self.project.tracks.iter().any(|t| {
                !t.locked
                    && t.objects
                        .iter()
                        .any(|o| selected(o) && o.start < at && at < o.end())
            })
        };
        match action {
            Undo => !self.edit.undo.is_empty(),
            Redo => !self.edit.redo.is_empty(),
            Paste => {
                !self.edit.clipboard.is_empty()
                    && self
                        .edit
                        .clipboard
                        .iter()
                        .all(|(i, _)| self.project.tracks.get(*i).is_none_or(|t| !t.locked))
            }
            Clear | Copy => n > 0,
            All => !self.timeline.clips().is_empty(),
            Group => n > 1 && unlocked,
            Ungroup => {
                unlocked
                    && self
                        .project
                        .tracks
                        .iter()
                        .any(|t| t.objects.iter().any(|o| o.group.is_some() && selected(o)))
            }
            Independent | Marker | Mode => true,
            Split if n == 0 => {
                self.monitor.is_none()
                    && self
                        .active()
                        .is_some_and(|(t, o)| !t.locked && o.start < at)
            }
            Split => self.monitor.is_none() && unlocked && can_trim(),
            TrimStart | TrimEnd => {
                self.monitor.is_none()
                    && unlocked
                    && n > 0
                    && self
                        .project
                        .tracks
                        .iter()
                        .flat_map(|t| &t.objects)
                        .filter(|o| selected(o))
                        .all(|o| o.start < at && at < o.end())
            }
            Duplicate => n > 0 && unlocked,
            _ => n > 0 && unlocked,
        }
    }
    pub fn command(&mut self, action: Action) {
        self.context_menu = None;
        self.track_menu = None;
        if self.edit.pending.is_some() || self.edit.gesture.is_some() {
            return;
        }
        if !self.available(action) {
            self.notice = "Check the selection, locked tracks and playhead position".into();
            return;
        }
        self.pause();
        self.notice.clear();
        if let Err(reason) = self.apply(action) {
            self.notice = reason.into();
        }
    }
    fn apply(&mut self, action: Action) -> Result<()> {
        use Action::*;
        let mut state = self.snapshot();
        let ids = self.expand(state.selected.clone());
        let items = members(&state.tracks, &ids);
        match action {
            Undo => {
                self.edit.redo.push(state);
                let last = self.edit.undo.pop().unwrap();
                self.restore(last);
                return Ok(());
            }
            Redo => {
                self.edit.undo.push(state);
                let next = self.edit.redo.pop().unwrap();
                self.restore(next);
                return Ok(());
            }
            All => {
                self.select(
                    state
                        .tracks
                        .iter()
                        .flat_map(|t| t.objects.iter().map(|o| o.id.clone()))
                        .collect(),
                );
                return Ok(());
            }
            Clear => {
                self.select(Selection::new());
                return Ok(());
            }
            Independent => {
                self.edit.independent = !self.edit.independent;
                self.select(self.expand(state.selected));
                return Ok(());
            }
            Mode => {
                self.edit.mode = self.edit.mode.next();
                return Ok(());
            }
            Copy => {
                self.edit.clipboard = items;
                self.notice = format!("Copied {} objects", ids.len());
                return Ok(());
            }
            Paste | Duplicate => {
                let mut copies = if action == Paste {
                    self.edit.clipboard.clone()
                } else {
                    items
                };
                let (start, end) = span(&copies);
                let at = if action == Paste { state.at } else { end };
                let mut groups = BTreeMap::new();
                for (_, o) in &mut copies {
                    o.start += at - start;
                    o.id = format!("clip-{}", self.id());
                    if let Some(g) = &mut o.group {
                        *g = groups
                            .entry(g.clone())
                            .or_insert_with(|| format!("group-{}", self.id()))
                            .clone();
                    }
                }
                return self.place_items(copies, true);
            }
            Marker => match state.markers.binary_search(&state.at) {
                Ok(i) => {
                    state.markers.remove(i);
                }
                Err(i) => state.markers.insert(i, state.at),
            },
            Cut | Delete | Ripple => {
                for t in &mut state.tracks {
                    let removed: Vec<_> = t
                        .objects
                        .iter()
                        .filter(|o| ids.contains(&o.id))
                        .map(|o| (o.end(), o.duration))
                        .collect();
                    t.objects.retain(|o| !ids.contains(&o.id));
                    if action == Ripple {
                        for o in &mut t.objects {
                            o.start -= removed
                                .iter()
                                .filter(|(end, _)| *end <= o.start)
                                .map(|(_, d)| d)
                                .sum::<i64>();
                        }
                    }
                }
                if action == Cut {
                    self.edit.clipboard = items;
                }
                state.selected.clear();
            }
            Group | Ungroup => {
                let group = (action == Group).then(|| format!("group-{}", self.id()));
                for o in state
                    .tracks
                    .iter_mut()
                    .flat_map(|t| &mut t.objects)
                    .filter(|o| ids.contains(&o.id))
                {
                    o.group = group.clone();
                }
                state.selected = ids;
            }
            Split | TrimStart | TrimEnd => {
                let implicit = ids.is_empty();
                let targets = if implicit {
                    self.expand([self.active().unwrap().1.id.clone()].into())
                } else {
                    ids
                };
                let mut groups = BTreeMap::new();
                for t in &mut state.tracks {
                    let mut add = vec![];
                    for o in &mut t.objects {
                        if !targets.contains(&o.id) {
                            continue;
                        }
                        if t.locked {
                            return Err("Unlock linked tracks first");
                        }
                        let at = state.at;
                        if at <= o.start || at >= o.end() {
                            if action != Split {
                                return Err(
                                    "Place the playhead inside every selected object to trim",
                                );
                            }
                            continue;
                        }
                        match action {
                            Split => {
                                let mut right = o.split(
                                    at,
                                    format!("clip-{}", self.id()),
                                    self.project.settings.rate,
                                );
                                if let Some(group) = &mut right.group {
                                    *group = groups
                                        .entry(group.clone())
                                        .or_insert_with(|| format!("group-{}", self.id()))
                                        .clone();
                                }
                                if !implicit {
                                    state.selected.remove(&o.id);
                                    state.selected.insert(right.id.clone());
                                }
                                add.push(right)
                            }
                            TrimStart => {
                                o.advance(at - o.start, self.project.settings.rate);
                                o.duration = o.end() - at;
                                o.start = at;
                            }
                            _ => o.duration = at - o.start,
                        }
                    }
                    t.objects.extend(add);
                }
            }
        }
        self.validate(&state)?;
        self.commit(state);
        Ok(())
    }

    pub fn validate(&self, state: &Snapshot) -> Result<()> {
        for t in &state.tracks {
            if t.locked && self.project.track(&t.id).objects != t.objects {
                return Err("Unlock all affected tracks first");
            }
            let mut ordered = t.objects.iter().collect::<Vec<_>>();
            ordered.sort_by_key(|o| o.start);
            let mut end = 0;
            for o in ordered {
                if o.duration < 1 || o.start < 0 {
                    return Err("Keep at least one frame and stay inside the timeline");
                }
                if o.start < end {
                    return Err("Objects overlap on the same track");
                }
                end = o.end();
                if let ObjectKind::Video(p) | ObjectKind::Audio(p) = &o.kind {
                    if p.source_start < Rational::from_integer(0) {
                        return Err("Trim exceeds available source frames");
                    }
                    if let Some(media) = self.library.get(&p.source) {
                        let timing = &media.timing;
                        if p.time(o.duration - 1, self.project.settings.rate)
                            >= timing.time(timing.count())
                        {
                            return Err("Trim exceeds available source frames");
                        }
                    }
                }
            }
        }
        Ok(())
    }
    pub fn excerpt(&mut self, id: SourceId, start: i64) -> Object {
        let media = &self.library[&id];
        if matches!(
            media.kind,
            crate::media::MediaKind::Image | crate::media::MediaKind::Psd
        ) {
            let duration = (self.still_duration * self.project.settings.fps())
                .round()
                .max(1.0) as i64;
            let kind = if media.kind == crate::media::MediaKind::Psd {
                ObjectKind::Psd {
                    source: id,

                    layer_keys: vec![],
                    psd_toolkit_rules: true,
                    layer_overrides: std::collections::BTreeMap::new(),
                }
            } else {
                ObjectKind::Image { source: id }
            };
            return Object {
                keyframes: vec![],
                id: format!("clip-{}", self.id()),
                group: None,
                start,
                duration,
                kind,
                effects: vec![],
            };
        }
        let duration = media
            .timing
            .length(media.first, media.end, self.project.settings.rate);
        let playback = Playback {
            source: id,
            stream: media.stream,
            source_start: media.timing.time(media.first),
            speed: Rational::from_integer(1),
        };
        let kind = if media.kind == crate::media::MediaKind::Audio {
            ObjectKind::Audio(playback)
        } else {
            ObjectKind::Video(playback)
        };
        Object {
            keyframes: vec![],
            id: format!("clip-{}", self.id()),
            group: None,
            start,
            duration,
            kind,
            effects: vec![],
        }
    }
    pub fn place(&mut self, id: SourceId, append: bool) {
        let index = self
            .project
            .tracks
            .iter()
            .position(|t| t.id == self.track)
            .unwrap();
        let at = if append {
            self.project.tracks[index]
                .objects
                .iter()
                .map(Object::end)
                .max()
                .unwrap_or(0)
        } else {
            self.timeline.playhead()
        };
        self.drop_excerpt(id, index, at);
    }
    pub fn excerpt_items(&mut self, id: SourceId, index: usize, at: i64) -> Items {
        let mut object = self.excerpt(id, at);
        let mut items = Vec::with_capacity(2);
        let has_embedded_audio =
            matches!(object.kind, ObjectKind::Video(_)) && self.audio_buffers.contains_key(&id);
        if has_embedded_audio {
            let audio_stream = self.audio_buffers[&id].stream;
            let group_id = format!("group-{}", self.id());
            object.group = Some(group_id.clone());
            let mut audio_obj = object.clone();
            audio_obj.id = format!("clip-{}", self.id());
            if let ObjectKind::Video(mut p) = audio_obj.kind {
                p.stream = audio_stream;
                audio_obj.kind = ObjectKind::Audio(p);
            }
            let audio_track_idx = index + 1;
            items.push((index, object));
            items.push((audio_track_idx, audio_obj));
        } else {
            items.push((index, object));
        }
        items
    }
    pub fn drop_excerpt(&mut self, id: SourceId, index: usize, at: i64) {
        let items = self.excerpt_items(id, index, at);
        if let Err(reason) = self.place_items(items, false) {
            self.notice = reason.into();
        }
    }
    fn place_items(&mut self, items: Items, select: bool) -> Result<()> {
        let mut state = self.snapshot();
        if let Some(last) = items.iter().map(|(i, _)| *i).max() {
            self.extend_tracks(&mut state, last);
            // Preserve the existing name for a new embedded soundtrack lane.
            if !select && items.len() == 2 && last >= self.project.tracks.len() {
                state.tracks[last].name = format!("Audio {last}");
            }
        }
        let (start, end) = span(&items);
        state.at = start;
        state.selected.clear();
        let rate = self.project.settings.rate;
        let mut affected = Selection::new();
        let lanes: BTreeSet<_> = items.iter().map(|(i, _)| *i).collect();
        for index in lanes {
            let t = &mut state.tracks[index];
            if t.locked {
                return Err("Unlock the destination track first");
            }
            if !select {
                state.track = t.id.clone();
            }
            let ranges: Vec<_> = items
                .iter()
                .filter(|(i, _)| *i == index)
                .map(|(_, o)| (o.start, o.end()))
                .collect();
            match self.edit.mode {
                Mode::Protect => {
                    if t.objects
                        .iter()
                        .any(|o| ranges.iter().any(|&(a, b)| o.start < b && a < o.end()))
                    {
                        return Err("Overlap. Choose Insert or Overwrite to preview the change.");
                    }
                }
                Mode::Insert => {
                    let mut tails = Vec::new();
                    for o in &mut t.objects {
                        if o.end() <= start {
                            continue;
                        }
                        affected.insert(o.id.clone());
                        if o.start >= start {
                            o.start += end - start;
                        } else {
                            let mut right = o.split(start, format!("clip-{}", self.id()), rate);
                            right.start = end;
                            tails.push(right);
                        }
                    }
                    t.objects.extend(tails);
                }
                Mode::Overwrite => {
                    for (a, b) in ranges {
                        let mut kept = Vec::new();
                        for mut o in t.objects.drain(..) {
                            if o.end() <= a || o.start >= b {
                                kept.push(o);
                                continue;
                            }
                            affected.insert(o.id.clone());
                            if o.end() > b {
                                let id = if o.start < a {
                                    format!("clip-{}", self.id())
                                } else {
                                    o.id.clone()
                                };
                                let right = o.split(b, id, rate);
                                kept.push(right);
                            }
                            if o.start < a {
                                o.duration = a - o.start;
                                kept.push(o);
                            }
                        }
                        t.objects = kept;
                    }
                }
            }
        }
        for (i, o) in items {
            if select {
                state.selected.insert(o.id.clone());
            }
            state.tracks[i].objects.push(o);
        }
        self.validate(&state)?;
        self.pause();
        if affected.is_empty() {
            self.commit_placement(state);
        } else {
            self.notice = format!(
                "{} at frame {}   •   {} affected",
                self.edit.mode.title(),
                start,
                affected.len()
            );
            self.edit.pending = Some(state);
        }
        Ok(())
    }
}

impl Action {
    pub fn shortcut(event: &rune::KeyEvent) -> Option<Self> {
        use rune::Key;
        use Action::*;
        let shift = event.mods.shift;
        let command = match &event.key {
            Key::Command(c) => Some(c.to_ascii_lowercase()),
            Key::Text(t) if event.mods.ctrl || event.mods.cmd => {
                t.chars().next().map(|c| c.to_ascii_lowercase())
            }
            _ => None,
        };
        if let Some(c) = command {
            return Some(match c {
                'a' => All,
                'c' => Copy,
                'x' => Cut,
                'v' => Paste,
                'd' => Duplicate,
                'z' if shift => Redo,
                'z' => Undo,
                'y' => Redo,
                'g' if shift => Ungroup,
                'g' => Group,
                _ => return None,
            });
        }
        match &event.key {
            Key::Delete | Key::Backspace => Some(if shift { Ripple } else { Delete }),
            Key::Text(t) => Some(match t.as_str() {
                "x" => Split,
                "[" => TrimStart,
                "]" => TrimEnd,
                "m" => Marker,
                "l" => Independent,
                "p" => Mode,
                _ => return None,
            }),
            _ => None,
        }
    }
}
