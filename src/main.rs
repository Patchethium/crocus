#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod preview;
#[cfg(debug_assertions)]
mod sample;
mod transcode;
mod ui;
mod video;

use preview::{Input, Preview};
use rune::{AppSpec, Key, KeyEvent, Tx, Waker};
use rune_kit_core::{TimelineClip, TimelineState, TimelineTrack};
use std::{path::PathBuf, time::Duration};

struct Editor {
    name: String,
    wake: Option<Waker>,
    timeline: TimelineState,
    preview: Option<Preview>,
    playing: bool,
    edited: bool,
    clock: Option<(f64, i64)>,
    count: i64,
}

impl Editor {
    fn new() -> Self {
        let mut timeline = TimelineState::new();
        timeline.set_zoom_limits(0.0001, 80.);
        timeline.set_viewport_size([930., 116.]);
        timeline.add_track(TimelineTrack::new("upper", "Video 2").height(58.));
        timeline.add_track(TimelineTrack::new("base", "Video 1").height(58.));
        Self {
            name: String::new(),
            wake: None,
            timeline,
            preview: None,
            playing: false,
            edited: false,
            clock: None,
            count: 0,
        }
    }

    fn open(&mut self, input: Input) {
        let Some(wake) = self.wake.clone() else {
            return;
        };
        self.name = input.name().to_owned();
        self.preview = Some(Preview::start(input, wake));
    }

    fn load(&mut self, count: i64, fps: f64) {
        self.count = count;
        self.timeline.set_fps(fps);
        self.timeline.add_clip(
            TimelineClip::new("source", "base", 0, count)
                .source_length(count)
                .label(self.name.clone())
                .color(rune::Color::srgb(0xa898ff)),
        );
        self.timeline.fit_content(12.);
    }

    fn active(&self) -> Option<&TimelineClip> {
        let t = self.timeline.playhead();
        self.timeline.tracks().iter().find_map(|track| {
            self.timeline
                .clips()
                .iter()
                .find(|c| c.track_id == track.id && c.start <= t && t < c.end())
        })
    }
    fn source(&self) -> Option<i64> {
        self.active()
            .map(|c| c.source_in + (self.timeline.playhead() - c.start))
    }
    fn split(&mut self) {
        self.pause();
        let Some(mut left) = self.active().cloned() else {
            return;
        };
        let at = self.timeline.playhead();
        let length = at - left.start;
        if length == 0 {
            return;
        }
        let mut right = left.clone();
        right.id = format!("part-{}", self.timeline.clips().len()).into();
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
        if self.count == 0 {
            return;
        }
        if self.timeline.playhead() >= self.timeline.content_end_frame() - 1 {
            self.timeline.set_playhead(0);
        }
        self.playing = true;
    }
    fn step(&mut self, delta: i64) {
        self.pause();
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
        s.open(input);
    }
}

fn poll(s: &mut Editor, now: f64, tx: &mut Tx) -> bool {
    let before = s.timeline.playhead();
    let playing = s.playing;
    if playing {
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
    let target = s.source();
    let Some(p) = s.preview.as_mut() else {
        return false;
    };
    let prior = (p.shown, p.error.is_some());
    if let Some((count, fps)) = p.update(target, s.playing) {
        s.load(count, fps);
        s.preview.as_mut().unwrap().update(Some(0), false);
        return true;
    }
    let changed = prior != (p.shown, p.error.is_some());
    if p.error.is_some() {
        s.pause();
    }
    std::mem::take(&mut s.edited)
        || changed
        || before != s.timeline.playhead()
        || playing != s.playing
}

fn key(s: &mut Editor, event: &KeyEvent, _: &mut Tx) -> bool {
    match &event.key {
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
