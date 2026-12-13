#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod preview;
mod project;
#[cfg(debug_assertions)]
mod sample;
mod transcode;
mod ui;
mod video;

use preview::{Input, Preview};
use rune::{AppSpec, Key, KeyEvent, Tx, Waker};
use rune_kit_core::{TimelineClip, TimelineState, TimelineTrack};
use std::{path::PathBuf, time::Duration};

use project::{Binding, Media, Settings};
use rune::TextEdit;
use rune_kit_core::{ClipId, TrackId};
use std::collections::{BTreeMap, HashMap, VecDeque};

#[derive(PartialEq, Eq)]
enum Panel {
    Monitor,
    Project,
    Tracks,
}
struct Import {
    name: String,
    preview: Preview,
    place: bool,
}
struct Editor {
    settings: Settings,
    fields: [TextEdit; 4],
    configured: bool,
    panel: Panel,
    notice: String,
    next_id: u64,
    library: BTreeMap<u64, Media>,
    bindings: HashMap<ClipId, Binding>,
    previews: HashMap<u64, Preview>,
    queue: VecDeque<(Input, bool)>,
    opening: Option<Import>,
    monitor: Option<u64>,
    track: TrackId,
    rename: TextEdit,
    confirm: bool,
    wake: Option<Waker>,
    timeline: TimelineState,
    playing: bool,
    edited: bool,
    clock: Option<(f64, i64)>,
}
impl Editor {
    fn new() -> Self {
        let mut timeline = TimelineState::new();
        timeline.set_zoom_limits(0.0001, 80.);
        timeline.set_viewport_size([930., 116.]);
        timeline.set_fps(30.);
        timeline.add_track(TimelineTrack::new("upper", "Video 2").height(58.));
        timeline.add_track(TimelineTrack::new("base", "Video 1").height(58.));
        Self {
            settings: Settings::default(),
            fields: Settings::default().fields(),
            configured: false,
            panel: Panel::Monitor,
            notice: String::new(),
            next_id: 1,
            library: BTreeMap::new(),
            bindings: HashMap::new(),
            previews: HashMap::new(),
            queue: VecDeque::new(),
            opening: None,
            monitor: None,
            track: "base".into(),
            rename: TextEdit::new("Video 1"),
            confirm: false,
            wake: None,
            timeline,
            playing: false,
            edited: false,
            clock: None,
        }
    }
    fn id(&mut self) -> u64 {
        let n = self.next_id;
        self.next_id += 1;
        n
    }
    fn enqueue(&mut self, files: impl IntoIterator<Item = PathBuf>) {
        self.queue
            .extend(files.into_iter().map(|p| (Input::File(p), false)));
        self.start_next();
    }
    fn start_next(&mut self) {
        if self.opening.is_some() {
            return;
        }
        let Some(wake) = self.wake.clone() else {
            return;
        };
        if let Some((input, place)) = self.queue.pop_front() {
            self.opening = Some(Import {
                name: input.name().to_owned(),
                preview: Preview::start(input, wake),
                place,
            });
        }
    }
    fn import(&mut self, media: Media) -> u64 {
        if self.library.is_empty() && !self.configured {
            self.settings = media.settings;
            self.timeline.set_fps(self.settings.fps());
            if self.panel != Panel::Project {
                self.fields = self.settings.fields();
            }
        }
        let id = self.id();
        self.library.insert(id, media);
        id
    }
    fn update_import(&mut self, tx: &mut Tx) -> bool {
        let Some(job) = &mut self.opening else {
            return false;
        };
        let opened = job.preview.update(None, false);
        if let Some(error) = &job.preview.error {
            self.notice = format!("{}: {error}", job.name);
            self.opening = None;
        } else if let Some(media) = opened {
            let job = self.opening.take().unwrap();
            let id = self.import(media);
            self.previews.insert(id, job.preview);
            if job.place && self.timeline.clips().is_empty() {
                self.place(id, false);
            } else if self.timeline.clips().is_empty() && self.monitor.is_none() {
                self.monitor = Some(id);
            }
        } else {
            tx.wake_after(Duration::from_millis(150));
            return true;
        }
        self.start_next();
        true
    }
    fn show_panel(&mut self, panel: Panel) {
        self.pause();
        self.notice.clear();
        self.confirm = false;
        self.panel = panel;
        self.fields = self.settings.fields();
        self.select_track(self.track.clone());
    }
    fn create(&mut self) {
        let Some(settings) = Settings::parse(&self.fields) else {
            self.notice = "Check dimensions, fps (e.g. 30000/1001) and sample rate in Hz".into();
            return;
        };
        if !self.timeline.clips().is_empty() && !self.confirm {
            self.confirm = true;
            return;
        }
        self.pause();
        self.timeline = Self::new().timeline;
        self.bindings.clear();
        self.settings = settings;
        self.configured = true;
        self.timeline.set_fps(settings.fps());
        self.track = "base".into();
        self.monitor = None;
        if let Some(job) = &mut self.opening {
            job.place = false
        }
        self.show_panel(Panel::Monitor);
    }
    fn select_track(&mut self, id: TrackId) {
        self.rename = TextEdit::new(&self.timeline.track(&id).unwrap().name);
        self.track = id;
        self.confirm = false;
    }
    fn add_track(&mut self) {
        let n = self.id();
        let track = TimelineTrack::new(
            format!("track-{n}"),
            format!("Video {}", self.timeline.tracks().len() + 1),
        )
        .height(58.);
        let id = track.id.clone();
        self.timeline.add_track(track);
        self.select_track(id);
        self.timeline
            .set_scroll_y(self.timeline.total_tracks_height());
    }
    fn reorder(&mut self, delta: isize) {
        let mut tracks = self.timeline.tracks().to_vec();
        let i = tracks.iter().position(|t| t.id == self.track).unwrap();
        let j = i.saturating_add_signed(delta);
        if j >= tracks.len() || j == i {
            return;
        }
        tracks.swap(i, j);
        // Rune removes a track's clips with it. Restore both lists in stable order.
        let clips = self.timeline.clips().to_vec();
        for t in &tracks {
            self.timeline.remove_track(&t.id);
        }
        for t in tracks {
            self.timeline.add_track(t);
        }
        for c in clips {
            self.timeline.add_clip(c);
        }
        self.confirm = false;
    }
    fn remove_track(&mut self) {
        if self.timeline.tracks().len() == 1 || self.timeline.track(&self.track).unwrap().locked {
            self.notice = "Keep one track and unlock before removing".into();
            return;
        }
        if !self.confirm
            && self
                .timeline
                .clips()
                .iter()
                .any(|c| c.track_id == self.track)
        {
            self.confirm = true;
            return;
        }
        self.timeline.remove_track(&self.track);
        self.bindings
            .retain(|id, _| self.timeline.clip(id).is_some());
        self.select_track(self.timeline.tracks()[0].id.clone());
        self.timeline.set_playhead(
            self.timeline
                .playhead()
                .min((self.timeline.content_end_frame() - 1).max(0)),
        );
    }
    fn place(&mut self, id: u64, append: bool) {
        let track = self.timeline.track(&self.track).unwrap();
        if track.locked {
            self.notice = "Unlock the destination track first".into();
            return;
        }
        let start = if append {
            self.timeline
                .clips()
                .iter()
                .filter(|c| c.track_id == self.track)
                .map(|c| c.end())
                .max()
                .unwrap_or(0)
        } else {
            self.timeline.playhead()
        };
        let media = &self.library[&id];
        let rate = self.settings.rate;
        let timing = &media.timing;
        let length = timing.length(media.first, media.end, rate);
        if self
            .timeline
            .clips()
            .iter()
            .any(|c| c.track_id == self.track && start < c.end() && c.start < start + length)
        {
            self.notice =
                "Clip overlaps another on this track. Append or choose another track.".into();
            return;
        }
        let preroll = timing.preroll(media.first, rate);
        let binding = Binding {
            source: id,
            anchor: media.first,
            preroll,
        };
        let limit = preroll + timing.length(media.first, timing.count(), rate);
        let name = media.name();
        let clip = TimelineClip::new(
            format!("clip-{}", self.id()),
            self.track.clone(),
            start,
            length,
        )
        .source_in(preroll)
        .source_length(limit)
        .label(name)
        .color(rune::Color::srgb(0xa898ff));
        self.bindings.insert(clip.id.clone(), binding);
        self.timeline.add_clip(clip);
        self.timeline.set_playhead(start);
        self.timeline.fit_content(12.);
        self.monitor = None;
        self.show_panel(Panel::Monitor);
    }
    fn mark(&mut self, out: bool) {
        if let Some(m) = self.monitor.and_then(|id| self.library.get_mut(&id)) {
            if out {
                m.end = m.cursor + 1;
                m.first = m.first.min(m.cursor)
            } else {
                m.first = m.cursor;
                m.end = m.end.max(m.cursor + 1)
            }
        }
    }
    #[cfg(test)]
    fn load(&mut self, count: i64, fps: f64) {
        self.timeline.set_fps(fps);
        self.timeline
            .add_clip(TimelineClip::new("source", "base", 0, count).source_length(count));
        self.timeline.fit_content(12.);
    }
    fn active(&self) -> Option<&TimelineClip> {
        let t = self.timeline.playhead();
        self.timeline
            .tracks()
            .iter()
            .filter(|t| !t.muted)
            .find_map(|track| {
                self.timeline
                    .clips()
                    .iter()
                    .find(|c| c.track_id == track.id && c.start <= t && t < c.end())
            })
    }
    fn current_id(&self) -> Option<u64> {
        self.monitor
            .or_else(|| Some(self.bindings.get(&self.active()?.id)?.source))
    }
    fn source(&self) -> Option<i64> {
        if let Some(id) = self.monitor {
            return Some(self.library[&id].cursor);
        }
        let c = self.active()?;
        let offset = c.source_in + self.timeline.playhead() - c.start;
        let Some(b) = self.bindings.get(&c.id) else {
            return Some(offset);
        };
        Some(
            self.library[&b.source]
                .timing
                .frame(b.anchor, offset - b.preroll, self.settings.rate),
        )
    }
    fn split(&mut self) {
        self.pause();
        let Some(mut left) = self.active().cloned() else {
            return;
        };
        if self.monitor.is_some() || self.timeline.track(&left.track_id).unwrap().locked {
            return;
        }
        let at = self.timeline.playhead();
        let length = at - left.start;
        if length == 0 {
            return;
        }
        let mut right = left.clone();
        right.id = format!("clip-{}", self.id()).into();
        if let Some(b) = self.bindings.get(&left.id).copied() {
            self.bindings.insert(right.id.clone(), b);
        }
        right.source_in += length;
        right.duration -= length;
        right.start = at;
        right.color = Some(rune::Color::srgb(0x5edaca));
        left.duration = length;
        self.timeline.add_clip(left);
        self.timeline.add_clip(right);
    }
    // Rune's timeline can repaint its live canvas without calling view.
    // Also poll the media worker and refresh the transport on these events.
    fn edited(&mut self, tx: &mut Tx) {
        self.pause();
        self.monitor = None;
        self.edited = true;
        tx.request_poll();
    }
    fn pause(&mut self) {
        self.playing = false;
        self.clock = None;
    }
    fn toggle(&mut self) {
        if self.playing {
            self.pause();
            return;
        }
        if let Some(id) = self.monitor {
            let m = self.library.get_mut(&id).unwrap();
            if m.cursor >= m.timing.count() - 1 {
                m.cursor = 0
            }
            self.playing = true;
            return;
        }
        if self.timeline.clips().is_empty() {
            return;
        }
        if self.timeline.playhead() >= self.timeline.content_end_frame() - 1 {
            self.timeline.set_playhead(0);
        }
        self.playing = true;
    }
    fn step(&mut self, delta: i64) {
        self.pause();
        if let Some(id) = self.monitor {
            let m = self.library.get_mut(&id).unwrap();
            m.cursor = (m.cursor + delta).clamp(0, m.timing.count() - 1);
            return;
        }
        self.timeline.set_playhead(
            (self.timeline.playhead() + delta).min(self.timeline.content_end_frame() - 1),
        );
    }
    fn zoom(&mut self, factor: f64) {
        let x = self.timeline.frame_to_x(self.timeline.playhead() as f64);
        self.timeline.zoom_around_x(factor, x);
    }
}

fn setup(s: &mut Editor, wake: Waker) {
    s.wake = Some(wake);
    let path = rune::extra_args().first().map(PathBuf::from).or_else(|| {
        std::env::var_os("CROCUS_VIDEO")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
    });
    if let Some(input) = Input::initial(path) {
        s.queue.push_back((input, true));
        s.enqueue(rune::extra_args().iter().skip(1).map(PathBuf::from));
    }
}

fn poll(s: &mut Editor, now: f64, tx: &mut Tx) -> bool {
    let mut changed = s.update_import(tx);
    let before = s.timeline.playhead();
    let playing = s.playing;
    if let Some(id) = s.monitor {
        let m = s.library.get_mut(&id).unwrap();
        if playing {
            let (start, anchor) = *s.clock.get_or_insert((now, m.cursor));
            let elapsed = now - start + m.timing.seconds(anchor);
            let mut frame = m.cursor;
            while frame + 1 < m.timing.count() && m.timing.seconds(frame + 1) <= elapsed {
                frame += 1;
            }
            changed |= m.cursor != frame;
            m.cursor = frame;
            if elapsed >= m.timing.seconds(m.timing.count()) {
                s.pause()
            } else {
                tx.wake_after(Duration::from_millis(8));
            }
        }
    } else if playing {
        let (start, frame) = *s.clock.get_or_insert((now, before));
        let next = frame + ((now - start) * s.timeline.fps()).floor() as i64;
        let last = s.timeline.content_end_frame() - 1;
        s.timeline.set_playhead(next.min(last));
        if next >= last {
            s.pause();
        } else {
            tx.wake_after(Duration::from_secs_f64(0.5 / s.timeline.fps()));
        }
    }
    if let Some(id) = s.current_id() {
        let target = s.source();
        if let Some(p) = s.previews.get_mut(&id) {
            let prior = (p.shown, p.error.is_some());
            p.update(target, s.playing);
            changed |= prior != (p.shown, p.error.is_some());
            if p.error.is_some() {
                s.pause();
            }
        }
    }
    std::mem::take(&mut s.edited)
        || changed
        || before != s.timeline.playhead()
        || playing != s.playing
}

fn key(s: &mut Editor, event: &KeyEvent, _: &mut Tx) -> bool {
    if s.panel != Panel::Monitor {
        return false;
    }
    match &event.key {
        Key::Text(t) if t == "i" => s.mark(false),
        Key::Text(t) if t == "o" => s.mark(true),
        Key::Left => s.step(-1),
        Key::Right => s.step(1),
        Key::Text(t) if t == " " => s.toggle(),
        Key::Text(t) if t == "x" => s.split(),
        Key::Text(t) if t == "+" || t == "=" => s.zoom(2.),
        Key::Text(t) if t == "-" => s.zoom(0.5),
        Key::Text(t) if t == "0" => {
            s.timeline.fit_content(12.);
        }
        _ => return false,
    }
    true
}

fn main() {
    rune::run(AppSpec {
        min_size: Some((800., 540.)),
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(key),
        ..AppSpec::new("Crocus", (1120., 760.), Editor::new, ui::view)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Mods, Runtime};

    #[test]
    fn explicit_input_wins_over_debug_sample() {
        let path = PathBuf::from("my-video.mp4");
        assert!(matches!(Input::initial(Some(path.clone())),Some(Input::File(p)) if p==path));
        #[cfg(debug_assertions)]
        assert!(matches!(Input::initial(None), Some(Input::Sample)));
        #[cfg(not(debug_assertions))]
        assert!(Input::initial(None).is_none());
    }

    #[test]
    fn split_preserves_source_frames_and_only_cuts_the_top_clip() {
        let mut editor = Editor::new();
        editor.load(100, 25.);
        editor.timeline.add_clip(
            TimelineClip::new("overlay", "upper", 10, 8)
                .source_in(50)
                .source_length(100),
        );

        // Two cuts into the same trimmed overlay must carry its source offset forward.
        for at in [12, 15] {
            editor.timeline.set_playhead(at);
            editor.split();
        }
        assert_eq!(editor.timeline.clips().len(), 4);
        let base = editor
            .timeline
            .clips()
            .iter()
            .find(|c| c.track_id.as_str() == "base")
            .unwrap();
        assert_eq!((base.start, base.duration, base.source_in), (0, 100, 0));
        for at in 0..100 {
            editor.timeline.set_playhead(at);
            let expected = if (10..18).contains(&at) {
                50 + at - 10
            } else {
                at
            };
            assert_eq!(editor.source(), Some(expected), "timeline frame {at}");
        }
    }

    #[test]
    fn splitting_at_an_edge_or_in_a_gap_is_a_noop() {
        let mut editor = Editor::new();
        editor.load(20, 24.);
        editor.timeline.set_playhead(8);
        editor.split();
        let right = editor.timeline.clips()[1].id.clone();
        editor.timeline.clip_mut(&right).unwrap().start = 12;
        let before = editor.timeline.clips().to_vec();

        for at in [0, 8, 10, 12, 24] {
            editor.timeline.set_playhead(at);
            editor.split();
            assert_eq!(editor.timeline.clips(), before, "timeline frame {at}");
        }
    }

    #[test]
    fn playback_resumes_from_the_paused_frame_and_stops_at_the_last_frame() {
        let mut editor = Editor::new();
        editor.load(48, 24.);
        let tick = |editor: &mut Editor, now| {
            poll(editor, now, &mut Tx::default());
        };
        editor.step(-1);
        assert_eq!(editor.source(), Some(0));
        editor.toggle();
        tick(&mut editor, 1.);
        tick(&mut editor, 1.5);
        assert_eq!(editor.source(), Some(12));

        editor.toggle();
        tick(&mut editor, 10.);
        assert_eq!(editor.source(), Some(12));
        editor.toggle();
        tick(&mut editor, 11.);
        tick(&mut editor, 11.25);
        assert_eq!(editor.source(), Some(18));

        tick(&mut editor, 20.);
        assert!(!editor.playing);
        assert_eq!(editor.source(), Some(47));
        editor.step(1);
        assert_eq!(editor.source(), Some(47));
        editor.toggle();
        assert_eq!(editor.source(), Some(0));
        assert!(editor.playing);
    }

    fn media(fps: i32, count: i64) -> Media {
        Media {
            path: format!("video-{fps}.mp4").into(),
            format: "mpeg4".into(),
            settings: Settings {
                rate: (fps, 1),
                ..Default::default()
            },
            timing: project::Timing::new((0..count).collect(), (1, fps), count, (fps, 1)),
            cursor: 0,
            first: 0,
            end: count,
        }
    }
    #[test]
    fn project_settings_validate_and_reset_only_after_confirmation() {
        let mut s = Editor::new();
        let id = s.import(media(24, 48));
        assert_eq!(s.settings.rate, (24, 1));
        s.place(id, true);
        s.show_panel(Panel::Project);
        s.fields[2] = TextEdit::new("30/0");
        s.create();
        assert!(!s.confirm);
        s.fields[2] = TextEdit::new("30000/1001");
        s.create();
        assert!(s.confirm);
        assert_eq!(s.timeline.clips().len(), 1);
        s.create();
        assert!(s.bindings.is_empty() && s.timeline.clips().is_empty());
        assert!(s.library.contains_key(&id));
        assert_eq!(s.settings.rate, (30000, 1001));
        s.place(id, true);
        assert_eq!(s.timeline.content_end_frame(), 60);
    }

    #[test]
    fn mixed_rate_excerpts_preserve_phase_across_trims_and_splits() {
        let mut s = Editor::new();
        let a = s.import(media(24, 48));
        s.place(a, true);
        let b = s.import(media(30, 90));
        assert_eq!(s.timeline.clips().len(), 1);
        s.monitor = Some(b);
        s.step(7);
        s.mark(false);
        s.step(29);
        s.mark(true);
        s.select_track("upper".into());
        s.timeline.set_playhead(12);
        s.place(b, false);
        s.library.get_mut(&b).unwrap().first = 1;
        s.place(b, true);
        assert_eq!(s.timeline.clips().len(), 3);
        let id = s.timeline.clips()[1].id.clone();
        let c = s.timeline.clip_mut(&id).unwrap();
        c.start += 2;
        c.source_in += 2;
        c.duration -= 2;
        s.timeline.set_playhead(22);
        s.split();
        for t in 0..65 {
            s.timeline.set_playhead(t);
            let expected = match t {
                0..14 => (Some(a), Some(t)),
                14..36 => (Some(b), Some(7 + (t - 12) * 30 / 24)),
                36..65 => (Some(b), Some(1 + (t - 36) * 30 / 24)),
                _ => unreachable!(),
            };
            assert_eq!((s.current_id(), s.source()), expected, "at {t}");
        }
    }
    #[test]
    fn variable_timestamps_hold_frames_until_next_presentation() {
        let timing = project::Timing::new(vec![100, 140, 220, 260], (1, 1000), 200, (25, 1));
        assert_eq!(timing.length(0, 4, (25, 1)), 5);
        assert_eq!(
            (0..5)
                .map(|i| timing.frame(0, i, (25, 1)))
                .collect::<Vec<_>>(),
            [0, 1, 1, 2, 3]
        );
        assert_eq!(timing.frame(2, -1, (25, 1)), 1);
    }
    #[test]
    fn track_order_visibility_locks_and_removal_preserve_references() {
        let mut s = Editor::new();
        let a = s.import(media(24, 48));
        let b = s.import(media(24, 48));
        s.place(a, false);
        s.place(b, false);
        assert_eq!(s.timeline.clips().len(), 1);
        s.select_track("upper".into());
        s.place(b, false);
        assert_eq!(s.current_id(), Some(b));
        s.reorder(1);
        assert_eq!(s.current_id(), Some(a));
        s.timeline.track_mut(&"base".into()).unwrap().muted = true;
        assert_eq!(s.current_id(), Some(b));
        s.timeline.track_mut(&s.track).unwrap().locked = true;
        s.timeline.set_playhead(10);
        s.split();
        s.place(b, true);
        s.remove_track();
        assert!(!s.confirm);
        assert_eq!(s.timeline.clips().len(), 2);
        s.timeline.track_mut(&s.track).unwrap().locked = false;
        s.remove_track();
        assert!(s.confirm);
        assert_eq!(s.bindings.len(), 2);
        s.remove_track();
        assert_eq!(s.bindings.len(), 1);
        s.add_track();
        assert_ne!(s.track.as_str(), "upper");
        assert!(s.library.contains_key(&b));
    }

    #[test]
    fn picker_and_drop_queue_all_paths_without_replacing_the_edit() {
        let mut s = Editor::new();
        let a = s.import(media(24, 48));
        s.place(a, true);
        let before = s.timeline.clips().to_vec();
        // No wake callback in this fixture. Inspect the queued inputs before opening.
        let mut rt = Runtime::new(
            s,
            ui::view,
            (1120., 760.),
            Env {
                system_dark: true,
                scale: 1.,
            },
        );
        rt.frame(0.);
        rt.click("import");
        rt.frame(0.02);
        assert!(rt.file_dialog_multiple());
        rt.resolve_file_dialog_files(Some(vec!["first.mp4".into(), "second.mp4".into()]))
            .unwrap();
        rt.frame(0.04);
        rt.drop_files(
            vec!["third.mkv".into(), "fourth.mov".into()],
            Some((450., 220.)),
        );
        rt.frame(0.06);
        assert_eq!(
            rt.state
                .queue
                .iter()
                .map(|(input, place)| {
                    assert!(!place);
                    input.name()
                })
                .collect::<Vec<_>>(),
            ["first.mp4", "second.mp4", "third.mkv", "fourth.mov"]
        );
        assert_eq!(rt.state.timeline.clips(), before);
    }

    #[test]
    fn bin_selection_marking_and_placement_use_the_chosen_track() {
        let mut s = Editor::new();
        let id = s.import(media(24, 48));
        let mut rt = Runtime::new(
            s,
            ui::view,
            (1120., 760.),
            Env {
                system_dark: true,
                scale: 1.,
            },
        );
        rt.frame(0.);
        for (i, key) in [
            "media-1",
            "next",
            "in",
            "next",
            "out",
            "tracks",
            "track-upper",
            "done",
            "place",
        ]
        .iter()
        .enumerate()
        {
            rt.click(key);
            rt.frame((i + 1) as f64 * 0.1);
        }
        assert_eq!(rt.state.monitor, None);
        assert_eq!(rt.state.current_id(), Some(id));
        assert_eq!(rt.state.source(), Some(1));
        let clip = rt.state.active().unwrap();
        assert_eq!(clip.track_id.as_str(), "upper");
        assert_eq!(clip.duration, 2);
    }
    #[test]
    fn timeline_controls() {
        let mut s = Editor::new();
        s.load(900, 30.);
        let mut rt = Runtime::new(
            s,
            ui::view,
            (1120., 760.),
            Env {
                system_dark: true,
                scale: 1.,
            },
        );
        rt.frame(0.);
        rt.click("next");
        assert_eq!(rt.state.source(), Some(1));
        let (x, y) = rt.find("sequence:ruler").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.02);
        let at = rt.state.timeline.playhead();
        assert!((400..500).contains(&at), "{at}");
        rt.key(KeyEvent {
            key: Key::Right,
            mods: Mods::default(),
        });
        rt.frame(0.02);
        assert_eq!(rt.state.source(), Some(at + 1));
        rt.click("split");
        rt.frame(0.02);
        assert_eq!(rt.state.timeline.clips().len(), 2);
        assert_eq!(rt.state.source(), Some(at + 1));
        let (x, y) = rt.find("sequence:lanes").unwrap();
        rt.pointer_down(x + 100., y + 29.);
        rt.pointer_move(x + 150., y - 29.);
        rt.pointer_up(x + 150., y - 29.);
        rt.frame(0.02);
        let moved = &rt.state.timeline.clips()[1];
        assert_eq!(moved.track_id.as_str(), "upper");
        assert!(moved.start > at + 1);
        assert_eq!(rt.state.source(), None);
        // Pull the left trim handle right. The same source frame must stay
        // under the unchanged right edge of the clip.
        let start = moved.start;
        let end = moved.end();
        let offset = moved.source_in;
        let lane_left = rt.presented("sequence:lanes").unwrap().0[0];
        let trim_x = lane_left + rt.state.timeline.frame_to_x(start as f64) + 2.;
        rt.pointer_down(trim_x, y - 29.);
        rt.pointer_move(trim_x + 40., y - 29.);
        rt.pointer_up(trim_x + 40., y - 29.);
        rt.frame(0.02);
        let trimmed = &rt.state.timeline.clips()[1];
        assert!(trimmed.start > start);
        assert_eq!(trimmed.end(), end);
        assert_eq!(trimmed.source_in - offset, trimmed.start - start);
        let old = rt.state.timeline.px_per_frame();
        rt.click("zoom-in");
        assert!(rt.state.timeline.px_per_frame() > old);
        rt.click("play");
        assert!(rt.state.playing);
    }
}
