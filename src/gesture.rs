//! Pointer gestures stage geometry in a temporary snapshot until release.
use crate::{
    editing::{members, Mode, Selection, Snapshot},
    project::Object,
    Editor, Panel, SourceId,
};
use rune::{Color, Drag, Phase, Shape, Tx};
use rune_kit_core::TimelineHit;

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
pub struct Gesture {
    initial: Selection,
    handle: Option<(Handle, usize)>,
    additive: bool,
    on_click: Option<Selection>,
    pan: Option<(f64, f32)>,
}
impl Editor {
    fn lane_at(&self, y: f32) -> Option<usize> {
        let lane = self.timeline.track_at_y(y)?;
        self.project
            .tracks
            .iter()
            .position(|t| t.id == lane.id.as_str())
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
    fn shifted(&self, kind: Handle, rows: isize, delta: i64, bypass: bool) -> DragPreview {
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
        let dx = if bypass {
            delta
        } else {
            self.snap(&edges, &ids, delta)
        };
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
                        Some(j) if j < state.tracks.len() => j,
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
            state.tracks[target].objects.push(o);
        }
        let error = error.or_else(|| self.validate(&state).err());
        DragPreview { state, error }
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
            let mut gesture = Gesture {
                initial: initial.clone(),
                on_click: None,
                handle: None,
                additive,
                pan: None,
            };
            if let Some((id, kind)) = hit {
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
        let Some(g) = &self.edit.gesture else { return };
        let done = matches!(d.phase, Phase::Up);
        if done && d.cancelled() {
            self.select(g.initial.clone());
            self.cancel();
            return;
        }
        if let Some((x, y)) = g.pan {
            self.timeline
                .set_scroll_frame(x - d.dx as f64 / self.timeline.px_per_frame());
            self.timeline.set_scroll_y(y - d.dy);
        } else if d.dx.abs().max(d.dy.abs()) >= 3. {
            if let Some((kind, row)) = g.handle {
                let delta = (d.dx as f64 / self.timeline.px_per_frame()).round() as i64;
                let rows = self
                    .lane_at(d.start_y + d.dy)
                    .map_or(0, |i| i as isize - row as isize);
                let preview = self.shifted(kind, rows, delta, tx.mods().alt || d.press_mods().alt);
                self.notice = preview.error.unwrap_or_default().into();
                self.edit.preview = Some(preview);
            } else {
                let (x, y) = (d.start_x + d.dx.min(0.), d.start_y + d.dy.min(0.));
                let (w, h) = (d.dx.abs(), d.dy.abs());
                self.edit.marquee = Some([x, y, w, h]);
                let mut ids = if g.additive {
                    g.initial.clone()
                } else {
                    Selection::new()
                };
                for (i, t) in self.project.tracks.iter().enumerate() {
                    let top = i as f32 * 58. - self.timeline.scroll_y();
                    if y + h < top || y > top + 58. {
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
        } else {
            self.edit.preview = None;
            if done {
                if let Some(ids) = g.on_click.clone() {
                    self.select(ids);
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
            let Some(i) = s.lane_at(y - top) else { return };
            let mut at = s.timeline.x_to_frame(x - left).max(0);
            if !bypass {
                at = s
                    .snap(&[at], &Selection::new(), 0)
                    .saturating_add(at)
                    .max(0);
            }
            if done {
                s.drop_excerpt(id, i, at);
            } else {
                let mut state = s.snapshot();
                let o = s.excerpt(id, at);
                state.tracks[i].objects.push(o);
                // Insert and overwrite resolve overlaps in the review step.
                let error = if state.tracks[i].locked {
                    Some("Unlock the destination track first")
                } else if s.edit.mode == Mode::Protect {
                    s.validate(&state).err()
                } else {
                    None
                };
                s.edit.preview = Some(DragPreview { state, error });
            }
        });
    }
    pub fn overlay(&self) -> Shape {
        let mut shape = Shape::new();
        // Draw waveforms inside visible audio objects.
        let mut wave_top = -self.timeline.scroll_y();
        let fps = self.project.settings.fps();
        let wave_color = Color::srgb(0x2a1c08).alpha(0.65);
        for (track, lane) in self.project.tracks.iter().zip(self.timeline.tracks()) {
            let y_mid = wave_top + lane.height * 0.5;
            let max_half_h = (lane.height - 16.0).max(4.0) * 0.44;
            wave_top += lane.height;
            if y_mid < -lane.height || y_mid > 260.0 {
                continue;
            }
            for o in &track.objects {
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
        let (next, invalid) = match (&self.edit.pending, &self.edit.preview) {
            (Some(state), _) => (state, false),
            (None, Some(preview)) => (&preview.state, preview.error.is_some()),
            _ => return shape,
        };
        let tint = Color::srgb(if invalid { 0xff565e } else { 0x68e6cc });
        let mut top = -self.timeline.scroll_y();
        for ((old, new), lane) in self
            .project
            .tracks
            .iter()
            .zip(&next.tracks)
            .zip(self.timeline.tracks())
        {
            // Match Rune's clip inset. Draw originals first so a short move
            // still shows the complete destination over the shared area.
            let y = top + 4.;
            top += lane.height;
            let rect = |o: &Object| {
                let x = self.timeline.frame_to_x(o.start as f64);
                let right = self.timeline.frame_to_x(o.end() as f64);
                [x.min(right), y, (right - x).abs().max(2.), lane.height - 8.]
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
