//! Pointer gestures stage geometry in a temporary snapshot until release.
use crate::{
    editing::{members, Mode, Selection, Snapshot},
    project::{Object, ObjectKind},
    Editor, Panel, SourceId, TimelineTrack, LANE_HEIGHT,
};
use rune::{Color, Cursor, Drag, Phase, Shape, Tx};
use rune_kit_core::TimelineHit;

const HANDLE_INSET: f32 = CLIP_INSET + 5.;
const CLIP_INSET: f32 = 4.;

#[derive(Clone, Copy, PartialEq)]
enum Handle {
    Body,
    Left,
    Right,
}
// Retain rejected geometry for drawing, but never commit a rejected preview.
pub struct DragPreview {
    state: Snapshot,
    pub error: Option<&'static str>,
}
#[derive(Clone, Copy)]
pub struct EdgeScroll {
    x: f32,
    y: f32,
    bypass: bool,
    source: Option<SourceId>,
    last_tick: Option<f64>,
}

struct KeyDrag {
    id: String,
    layer: bool,
    frame: i64,
    min: i64,
    max: i64,
}

pub struct Gesture {
    cursor: Cursor,
    key: Option<KeyDrag>,
    anchor_frame: f64,
    anchor_y: f32,
    initial: Selection,
    handle: Option<(Handle, usize)>,
    additive: bool,
    on_click: Option<Selection>,
    double_click: bool,
    pan: Option<(f64, f32)>,
}
impl Editor {
    // Rune clamps vertical scrolling to the height of its tracks. A single
    // view-only spacer covers the empty rows, however far down we scroll.
    pub fn remove_spacer(&mut self) {
        if let Some(spacer) = self.timeline.tracks().get(self.project.tracks.len()) {
            self.timeline.remove_track(&spacer.id.clone());
        }
    }
    pub fn scroll_tracks(&mut self, y: f32) {
        if !y.is_finite() {
            return;
        }
        let height = self.timeline.viewport().viewport_size[1];
        let count = self.project.tracks.len();
        let extra = y + height - count as f32 * LANE_HEIGHT;
        if extra > 0. {
            if let Some(spacer) = self.timeline.tracks().get(count) {
                if extra > spacer.height {
                    let id = spacer.id.clone();
                    self.timeline.track_mut(&id).unwrap().height = extra + height;
                }
            } else {
                let mut id = "empty-lanes".to_owned();
                while self.timeline.track(&id.clone().into()).is_some() {
                    id.push('-');
                }
                self.timeline
                    .add_track(TimelineTrack::new(id, "").height(extra + height));
            }
        } else {
            self.remove_spacer();
        }
        self.timeline.set_scroll_y(y);
    }
    pub fn fit_sequence(&mut self) {
        self.scroll_tracks(0.);
        self.timeline.fit_content(12.);
    }
    pub fn lane_wheel(&mut self, ev: rune::WheelEvent, tx: &mut Tx) -> bool {
        if ev.mods.ctrl || ev.mods.cmd || ev.mods.shift {
            return self.timeline.handle_wheel(ev, tx);
        }
        self.scroll_tracks(self.timeline.scroll_y() - ev.dy);
        self.timeline.pan_by_px(ev.dx, 0.);
        tx.instant();
        true
    }
    fn lane_at(&self, y: f32) -> Option<usize> {
        let height = self.timeline.viewport().viewport_size[1];
        if !y.is_finite() {
            return None;
        }
        let y = y.clamp(0., height - 0.01) + self.timeline.scroll_y();
        Some((y / LANE_HEIGHT).floor() as usize)
    }
    fn snap(&self, edges: &[i64], exclude: &Selection, delta: i64) -> i64 {
        let cfg = self.timeline.snap_config();
        if !cfg.enabled {
            return delta;
        }
        let mut targets = self.project.markers.clone();
        targets.push(self.timeline.playhead());
        for c in self
            .timeline
            .clips()
            .iter()
            .filter(|c| !exclude.contains(c.id.as_str()))
        {
            targets.extend([c.start, c.end()]);
        }
        targets.sort_unstable();
        let mut closest = None;
        for edge in edges {
            let goal = edge + delta;
            let i = targets.partition_point(|&x| x < goal);
            for &x in &targets[i.saturating_sub(1)..(i + 1).min(targets.len())] {
                let correction = x - goal;
                if (correction.abs() as f64 * self.timeline.px_per_frame())
                    <= cfg.threshold_px as f64
                    && closest.is_none_or(|c: i64| correction.abs() < c.abs())
                {
                    closest = Some(correction);
                }
            }
        }
        delta + closest.unwrap_or(0)
    }
    fn shifted(&mut self, kind: Handle, rows: isize, delta: i64, bypass: bool) -> DragPreview {
        let mut state = self.snapshot();
        let ids = self.expand(state.selected.clone());
        let selected = members(&state.tracks, &ids);
        let mut edges = vec![];
        for (_, o) in &selected {
            if kind != Handle::Right {
                edges.push(o.start)
            }
            if kind != Handle::Left {
                edges.push(o.end())
            }
        }
        let mut dx = if bypass {
            delta
        } else {
            self.snap(&edges, &ids, delta)
        };
        if matches!(kind, Handle::Body | Handle::Left) {
            let min_start = selected.iter().map(|(_, o)| o.start).min().unwrap_or(0);
            dx = dx.max(-min_start);
        }
        if dx == 0 && (kind != Handle::Body || rows == 0) {
            return DragPreview { state, error: None };
        }
        for t in &mut state.tracks {
            t.objects.retain(|o| !ids.contains(&o.id));
        }
        let mut error = None;
        for (i, mut o) in selected {
            let target = match kind {
                Handle::Body => {
                    o.start += dx;
                    match i.checked_add_signed(rows) {
                        Some(j) => j,
                        _ => {
                            error = Some("Move exceeds the available tracks");
                            continue;
                        }
                    }
                }
                Handle::Left => {
                    o.start += dx;
                    o.duration -= dx;
                    o.advance(dx, self.project.settings.rate);
                    i
                }
                Handle::Right => {
                    o.duration += dx;
                    i
                }
            };
            self.extend_tracks(&mut state, target);
            state.tracks[target].objects.push(o);
        }
        let error = error.or_else(|| self.validate(&state).err());
        DragPreview { state, error }
    }
    // Keep a small grab margin around each visible bar.
    fn key_at(&self, x: f32, y: f32) -> Option<KeyDrag> {
        let row = self.lane_at(y)?;
        let local_y = y + self.timeline.scroll_y() - row as f32 * LANE_HEIGHT;
        let bottom = LANE_HEIGHT - CLIP_INSET;
        // A PSD square takes priority in the lower grab margin.
        if local_y >= bottom - 5. {
            if let Some(key) = self.nearest_key(row, x, true, 5.) {
                return Some(key);
            }
        }
        let margin = HANDLE_INSET - 2.;
        if !(margin..=LANE_HEIGHT - margin).contains(&local_y) {
            return None;
        }
        self.nearest_key(row, x, false, 3.)
    }

    fn nearest_key(&self, row: usize, x: f32, layer: bool, mut distance: f32) -> Option<KeyDrag> {
        let mut closest = None;
        for o in &self.project.tracks.get(row)?.objects {
            let mut consider = |frame: i64, prev: Option<i64>, next: Option<i64>| {
                let inset = if layer { 0 } else { 1 };
                let last = o.duration - 1 - inset;
                if !(inset..=last).contains(&frame) {
                    return;
                }
                let dx = (self.timeline.frame_to_x((o.start + frame) as f64) - x).abs();
                if dx <= distance {
                    distance = dx;
                    closest = Some(KeyDrag {
                        id: o.id.clone(),
                        layer,
                        frame,
                        min: prev.map_or(inset, |f| (f + 1).max(inset)),
                        max: next.map_or(last, |f| (f - 1).min(last)),
                    });
                }
            };
            let mut scan = |frames: &mut dyn Iterator<Item = i64>| {
                let mut frames = frames.peekable();
                let mut prev = None;
                while let Some(frame) = frames.next() {
                    consider(frame, prev, frames.peek().copied());
                    prev = Some(frame);
                }
            };
            if !layer {
                scan(&mut o.keyframes.iter().map(|k| k.frame));
            } else if let ObjectKind::Psd { layer_keys, .. } = &o.kind {
                scan(&mut layer_keys.iter().map(|k| k.frame));
            }
        }
        closest
    }

    pub fn lane_cursor(&self) -> Cursor {
        if self.edit.pending.is_some() || self.panel != Panel::Monitor {
            return Cursor::Default;
        }
        if let Some(g) = &self.edit.gesture {
            return g.cursor;
        }
        let Some([x, y]) = self.edit.lane_pointer else {
            return Cursor::Default;
        };
        if let Some(key) = self.key_at(x, y) {
            let row = self.lane_at(y).unwrap();
            return if key.min < key.max && !self.project.tracks[row].locked {
                Cursor::ResizeEw
            } else {
                Cursor::Default
            };
        }
        let (TimelineHit::ClipTrimStart { clip_id, .. } | TimelineHit::ClipTrimEnd { clip_id, .. }) =
            self.timeline.hit_test(x, y)
        else {
            return Cursor::Default;
        };
        // Trimming affects the selection and linked objects, unlike keyframe edits.
        if self.project.tracks.iter().any(|t| t.locked) {
            let mut ids = self.selected();
            if !ids.contains(clip_id.as_str()) {
                ids.clear();
                ids.insert(clip_id.as_str().into());
            }
            let ids = self.expand(ids);
            if self
                .project
                .tracks
                .iter()
                .any(|t| t.locked && t.objects.iter().any(|o| ids.contains(&o.id)))
            {
                return Cursor::Default;
            }
        }
        Cursor::ResizeEw
    }

    pub fn lane_drag(&mut self, d: &mut Drag, tx: &mut Tx) {
        if self.edit.pending.is_some() || self.panel != Panel::Monitor {
            return;
        }
        tx.instant();
        if matches!(d.phase, Phase::Down) {
            self.pause();
            self.monitor = None;
            self.notice.clear();
            tx.focus("edit-lanes", false);
            let mods = d.press_mods();
            let initial = self.selected();
            let additive = mods.ctrl || mods.cmd;
            let hit = match self.timeline.hit_test(d.start_x, d.start_y) {
                TimelineHit::ClipBody { clip_id, .. } => Some((clip_id, Handle::Body)),
                TimelineHit::ClipTrimStart { clip_id, .. } => Some((clip_id, Handle::Left)),
                TimelineHit::ClipTrimEnd { clip_id, .. } => Some((clip_id, Handle::Right)),
                _ => None,
            };
            self.edit.lane_pointer = Some([d.start_x, d.start_y]);
            let mut gesture = Gesture {
                cursor: self.lane_cursor(),
                key: self.key_at(d.start_x, d.start_y),
                anchor_frame: self.timeline.x_to_frame_f64(d.start_x),
                anchor_y: d.start_y + self.timeline.scroll_y(),
                initial: initial.clone(),
                on_click: None,
                double_click: d.clicks == 2 && hit.is_some() && !additive,
                handle: None,
                additive,
                pan: None,
            };
            if gesture.key.is_some() {
                gesture.double_click = false;
            } else if let Some((id, kind)) = hit {
                let id = id.as_str().to_owned();
                let group = self.expand([id.clone()].into());
                if !additive {
                    gesture.on_click = Some(group.clone());
                }
                let ids = if additive && initial.contains(&id) {
                    initial.difference(&group).cloned().collect()
                } else if additive || initial.contains(&id) {
                    initial.union(&group).cloned().collect()
                } else {
                    group
                };
                if ids.contains(&id) {
                    gesture.handle = Some((kind, self.lane_at(d.start_y).unwrap()));
                }
                self.select(ids);
                if gesture.handle.is_none() {
                    return;
                }
            } else if mods.shift {
                gesture.pan = Some((self.timeline.scroll_frame(), self.timeline.scroll_y()));
            } else if !additive {
                self.timeline.clear_selection();
            }
            self.edit.gesture = Some(gesture);
            return;
        }
        let previous = self.edit.edge_scroll.take();
        let Some(g) = &self.edit.gesture else { return };
        let done = matches!(d.phase, Phase::Up);
        if done {
            self.edit.lane_pointer = Some([d.start_x + d.dx, d.start_y + d.dy]);
        }
        if done && d.cancelled() {
            self.select(g.initial.clone());
            self.cancel();
            return;
        }
        if let Some((x, y)) = g.pan {
            self.timeline
                .set_scroll_frame(x - d.dx as f64 / self.timeline.px_per_frame());
            self.scroll_tracks(y - d.dy);
        } else if d.dx.abs().max(d.dy.abs()) >= 3. {
            let (x, y) = (d.start_x + d.dx, d.start_y + d.dy);
            let bypass = tx.mods().alt || d.press_mods().alt;
            if !done {
                self.arm_scroll(x, y, bypass, None, previous, tx);
            }
            self.preview_lane(x, y, bypass);
        } else {
            self.edit.preview = None;
            if done {
                let open = g.double_click;
                if let Some(ids) = g.on_click.clone() {
                    self.select(ids);
                }
                if open {
                    self.open_inspector();
                }
            }
        }
        if done {
            self.edit.gesture = None;
            self.edit.marquee = None;
            if let Some(DragPreview { state, error: None }) = self.edit.preview.take() {
                self.commit(state);
            }
        }
    }

    pub fn bin_drag(&mut self, id: SourceId, d: &mut Drag, tx: &mut Tx) {
        if self.edit.pending.is_some() {
            return;
        }
        tx.instant();
        let previous = self.edit.edge_scroll.take();
        if d.cancelled() {
            self.edit.preview = None;
            return;
        }
        if matches!(d.phase, Phase::Down) {
            return;
        }
        let done = matches!(d.phase, Phase::Up);
        if d.dx.abs().max(d.dy.abs()) < 4. {
            if done {
                self.pause();
                self.monitor = Some(id);
                self.notice.clear();
                self.edit.preview = None;
            }
            return;
        }
        let [x, y] = d.window_point();
        let bypass = tx.mods().alt;
        tx.read_layout("edit-lanes", move |s: &mut Editor, rect, tx| {
            tx.instant();
            s.edit.preview = None;
            let Some([left, top, w, h]) = rect else {
                return;
            };
            if x < left || x >= left + w || y < top || y >= top + h {
                return;
            }
            if !done {
                s.arm_scroll(x - left, y - top, bypass, Some(id), previous, tx);
            }
            s.preview_bin(id, x - left, y - top, bypass, done);
        });
    }
    fn preview_bin(&mut self, id: SourceId, x: f32, y: f32, bypass: bool, done: bool) {
        let Some(i) = self.lane_at(y) else { return };
        let mut at = self.timeline.x_to_frame(x).max(0);
        if !bypass {
            at = self
                .snap(&[at], &Selection::new(), 0)
                .saturating_add(at)
                .max(0);
        }
        if done {
            self.drop_excerpt(id, i, at);
        } else {
            let mut state = self.snapshot();
            let mut locked = false;
            for (index, obj) in self.excerpt_items(id, i, at) {
                self.extend_tracks(&mut state, index);
                locked |= state.tracks[index].locked;
                state.tracks[index].objects.push(obj);
            }
            // Insert and overwrite resolve overlaps in the review step.
            let error = if locked {
                Some("Unlock the destination track first")
            } else if self.edit.mode == Mode::Protect {
                self.validate(&state).err()
            } else {
                None
            };
            self.edit.preview = Some(DragPreview { state, error });
        }
    }
    fn preview_lane(&mut self, px: f32, py: f32, bypass: bool) {
        let Some(g) = &self.edit.gesture else { return };
        if let Some(key) = &g.key {
            let delta = (self.timeline.x_to_frame_f64(px) - g.anchor_frame).round() as i64;
            self.edit.preview = None;
            self.notice.clear();
            let mut state = self.snapshot();
            let Some(o) = state
                .tracks
                .iter_mut()
                .flat_map(|t| &mut t.objects)
                .find(|o| o.id == key.id)
            else {
                return;
            };
            let delta = if bypass || delta == 0 {
                delta
            } else {
                self.snap(&[o.start + key.frame], &[o.id.clone()].into(), delta)
            };
            let frame = (key.frame + delta).clamp(key.min, key.max);
            if frame == key.frame {
                return;
            }
            let target = if !key.layer {
                o.ensure_endpoints();
                o.keyframes
                    .iter_mut()
                    .find(|k| k.frame == key.frame)
                    .map(|k| &mut k.frame)
            } else if let ObjectKind::Psd { layer_keys, .. } = &mut o.kind {
                layer_keys
                    .iter_mut()
                    .find(|k| k.frame == key.frame)
                    .map(|k| &mut k.frame)
            } else {
                None
            };
            let Some(target) = target else { return };
            *target = frame;
            if let Err(error) = self.validate(&state) {
                self.notice = error.into();
            } else {
                self.edit.preview = Some(DragPreview { state, error: None });
            }
        } else if let Some((kind, row)) = g.handle {
            let delta = (self.timeline.x_to_frame_f64(px) - g.anchor_frame).round() as i64;
            let rows = self.lane_at(py).map_or(0, |i| i as isize - row as isize);
            let preview = self.shifted(kind, rows, delta, bypass);
            self.notice = preview.error.unwrap_or_default().into();
            self.edit.preview = Some(preview);
        } else {
            let anchor = self.timeline.frame_to_x(g.anchor_frame);
            let anchor_y = g.anchor_y - self.timeline.scroll_y();
            let (x, y) = (anchor.min(px), anchor_y.min(py));
            let (w, h) = ((px - anchor).abs(), (py - anchor_y).abs());
            self.edit.marquee = Some([x, y, w, h]);
            let mut ids = if g.additive {
                g.initial.clone()
            } else {
                Selection::new()
            };
            for (i, t) in self.project.tracks.iter().enumerate() {
                let top = i as f32 * LANE_HEIGHT - self.timeline.scroll_y();
                if y + h < top || y > top + LANE_HEIGHT {
                    continue;
                }
                for o in &t.objects {
                    if self.timeline.frame_to_x(o.start as f64) < x + w
                        && self.timeline.frame_to_x(o.end() as f64) > x
                    {
                        ids.insert(o.id.clone());
                    }
                }
            }
            self.select(self.expand(ids));
        }
    }

    // The pointer can stay still for many frames while the timeline moves beneath it.
    fn arm_scroll(
        &mut self,
        x: f32,
        y: f32,
        bypass: bool,
        source: Option<SourceId>,
        previous: Option<EdgeScroll>,
        tx: &mut Tx,
    ) {
        if self.edge_speed(x, y) != [0., 0.] {
            self.edit.edge_scroll = Some(EdgeScroll {
                x,
                y,
                bypass,
                source,
                last_tick: previous.and_then(|p| p.last_tick),
            });
            tx.request_poll();
        }
    }
    fn edge_speed(&self, x: f32, y: f32) -> [f32; 2] {
        let [w, h] = self.timeline.viewport().viewport_size;
        let axis = |pos: f32, size: f32, band: f32, offset: f64| {
            let band = band.min(size / 2.);
            let delta = (pos - size + band).clamp(0., band) - (band - pos).clamp(0., band);
            if delta < 0. && offset == 0. {
                0.
            } else {
                delta * 20.
            }
        };
        let vertical = if self.edit.gesture.as_ref().is_some_and(|g| {
            g.key.is_some() || matches!(g.handle, Some((Handle::Left | Handle::Right, _)))
        }) {
            0.
        } else {
            axis(y, h, 18., self.timeline.scroll_y() as f64)
        };
        [axis(x, w, 40., self.timeline.scroll_frame()), vertical]
    }
    pub fn scroll_drag(&mut self, now: f64, tx: &mut Tx) -> bool {
        let Some(mut edge) = self.edit.edge_scroll.take() else {
            return false;
        };
        if self.panel != Panel::Monitor || self.edit.pending.is_some() {
            return false;
        }
        let [vx, vy] = self.edge_speed(edge.x, edge.y);
        if vx == 0. && vy == 0. {
            return false;
        }
        let elapsed = edge
            .last_tick
            .replace(now)
            .map_or(0., |last| (now - last).clamp(0., 0.05));
        self.edit.edge_scroll = Some(edge);
        tx.wake_after(std::time::Duration::from_millis(16));
        if elapsed == 0. {
            return false;
        }
        self.timeline.pan_by_px(-vx * elapsed as f32, 0.);
        if vy != 0. {
            self.scroll_tracks(self.timeline.scroll_y() + vy * elapsed as f32);
        }
        if let Some(id) = edge.source {
            self.preview_bin(id, edge.x, edge.y, edge.bypass, false);
        } else {
            self.preview_lane(edge.x, edge.y, edge.bypass);
        }
        true
    }
    pub fn overlay(&self, handle_color: Color) -> Shape {
        let mut shape = Shape::new();
        let playhead = self.timeline.playhead();
        let mut lane_top = -self.timeline.scroll_y();
        let fps = self.project.settings.fps();
        let wave_color = Color::srgb(0x2a1c08).alpha(0.65);
        let moving_key = self.edit.gesture.as_ref().is_some_and(|g| g.key.is_some());
        let tracks = self
            .edit
            .preview
            .as_ref()
            .filter(|_| moving_key)
            .map_or(&self.project.tracks, |p| &p.state.tracks);
        for (track, lane) in tracks.iter().zip(self.timeline.tracks()) {
            let top = lane_top;
            let y_mid = top + lane.height * 0.5;
            let max_half_h = (lane.height - 16.0).max(4.0) * 0.44;
            lane_top += lane.height;
            if y_mid < -lane.height
                || y_mid > self.timeline.viewport().viewport_size[1] + lane.height
            {
                continue;
            }
            for o in &track.objects {
                let selected = o.selected_key_at(playhead);
                let h = (lane.height - 2. * HANDLE_INSET).max(4.);
                let y = y_mid - h * 0.5;
                for k in &o.keyframes {
                    if !(1..o.duration - 1).contains(&k.frame)
                        || selected == Some(o.start + k.frame)
                    {
                        continue;
                    }
                    let x = self.timeline.frame_to_x((o.start + k.frame) as f64);
                    shape = shape.rounded_rect([x - 1., y, 2., h], 1., handle_color);
                }
                if let Some(at) = selected {
                    // Match the centers and minimum clip width of Rune's two trim bars.
                    let left = self.timeline.frame_to_x(o.start as f64);
                    let right = self.timeline.frame_to_x(o.end() as f64);
                    let x = if at == o.start {
                        (right - left >= 14.).then_some(left + 4.)
                    } else if at == o.end() - 1 {
                        (right - left >= 14.).then_some(right - 4.)
                    } else {
                        Some(self.timeline.frame_to_x(at as f64))
                    };
                    if let Some(x) = x {
                        shape = shape.rounded_rect([x - 1., y, 2., h], 1., Color::srgb(0xffffff));
                    }
                }
                if let crate::project::ObjectKind::Psd { layer_keys, .. } = &o.kind {
                    let selected = o.selected_layer_key(playhead).map(|k| k.frame);
                    for k in layer_keys
                        .iter()
                        .filter(|k| (0..o.duration).contains(&k.frame))
                    {
                        let frame = o.start + k.frame;
                        let x = self.timeline.frame_to_x(frame as f64);
                        let y = lane_top - CLIP_INSET;
                        let color = if selected == Some(k.frame) {
                            0xffffff
                        } else {
                            0x56e4de
                        };
                        shape = shape
                            .rect([x - 3., y - 3., 6., 6.], Color::srgb(0x103036))
                            .rect([x - 2., y - 2., 4., 4.], Color::srgb(color));
                    }
                }
                let crate::project::ObjectKind::Audio(p) = &o.kind else {
                    continue;
                };
                let Some(buf) = self.audio_buffers.get(&p.source) else {
                    continue;
                };
                if buf.peaks.is_empty() {
                    continue;
                }
                let x0 = self.timeline.frame_to_x(o.start as f64);
                let x1 = self.timeline.frame_to_x(o.end() as f64);
                let left = x0.max(0.0);
                let right = x1.min(2000.0);
                if right - left < 3.0 {
                    continue;
                }
                let src_start_sec =
                    *p.source_start.numer() as f64 / (*p.source_start.denom() as f64);
                let speed = *p.speed.numer() as f64 / (*p.speed.denom() as f64);
                let step = 3.0f32;
                let mut x = left + 1.0;
                while x < right - 1.0 {
                    let frac = ((x - x0) / (x1 - x0).max(1.0)) as f64;
                    let local_sec = frac * (o.duration as f64 / fps);
                    let src_sec = src_start_sec + local_sec * speed;
                    let idx = (src_sec * crate::audio::PEAKS_PER_SEC as f64).floor() as isize;
                    if idx >= 0 && (idx as usize) < buf.peaks.len() {
                        let amp = buf.peaks[idx as usize];
                        let h = (amp * max_half_h * 2.0).max(2.0);
                        shape = shape.rect([x, y_mid - h * 0.5, 2.0, h], wave_color);
                    }
                    x += step;
                }
            }
        }
        if let Some(rect) = self.edit.marquee {
            shape = shape.rect(rect, Color::srgb(0xbfaaff).alpha(0.4));
        }
        if moving_key {
            return shape;
        }
        let (next, invalid) = match (&self.edit.pending, &self.edit.preview) {
            (Some(state), _) => (state, false),
            (None, Some(preview)) => (&preview.state, preview.error.is_some()),
            _ => return shape,
        };
        let tint = Color::srgb(if invalid { 0xff565e } else { 0x68e6cc });
        let empty = crate::Track::default();
        for (i, new) in next.tracks.iter().enumerate() {
            let top = i as f32 * LANE_HEIGHT - self.timeline.scroll_y();
            if top + LANE_HEIGHT < 0. || top > self.timeline.viewport().viewport_size[1] {
                continue;
            }
            let old = self.project.tracks.get(i).unwrap_or(&empty);
            // Match Rune's clip inset. Draw originals first so a short move
            // still shows the complete destination over the shared area.
            let y = top + CLIP_INSET;

            let rect = |o: &Object| {
                let x = self.timeline.frame_to_x(o.start as f64);
                let right = self.timeline.frame_to_x(o.end() as f64);
                [
                    x.min(right),
                    y,
                    (right - x).abs().max(2.),
                    LANE_HEIGHT - 2. * CLIP_INSET,
                ]
            };
            for o in &old.objects {
                if !new.objects.contains(o) {
                    shape = shape.rounded_rect(rect(o), 4., Color::srgb(0x10111a).alpha(0.71));
                }
            }
            for o in &new.objects {
                if !old.objects.contains(o) {
                    let [x, y, w, h] = rect(o);
                    let radius = 4_f32.min(w / 4.);
                    shape = shape.rounded_rect([x, y, w, h], radius, tint.alpha(0.49));
                    // End caps keep both edges visible over another clip.
                    for edge in [x, x + w - 2.] {
                        shape = shape.rounded_rect([edge, y + 3., 2., h - 6.], 1., tint);
                    }
                }
            }
        }
        shape
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snaps_to_cuts_markers_and_playhead_but_excludes_the_moving_object() {
        let mut s = Editor::new();
        let id = s.import(crate::tests::media(24, 24));
        s.place(id, true);
        s.timeline.set_px_per_frame(4.);
        s.timeline.set_playhead(50);
        s.project.markers.push(70);
        for point in [24, 50, 70] {
            assert_eq!(s.snap(&[0], &Selection::new(), point - 1), point);
        }
        let moving = [s.project.tracks[1].objects[0].id.clone()].into();
        assert_eq!(s.snap(&[0], &moving, 23), 23);
        s.timeline.set_snap_enabled(false);
        assert_eq!(s.snap(&[0], &moving, 69), 69);
    }
}
