use crate::{
    editing::{Action::*, Mode},
    frame_time,
    tests::media,
    ui, Editor, ObjectKind,
};
use rune::{Env, Key, KeyEvent, Mods, Runtime};

fn pair() -> Editor {
    let mut s = Editor::new();
    let id = s.import(media(24, 24));
    s.drop_excerpt(id, 0, 0);
    s.drop_excerpt(id, 1, 4);
    s.command(All);
    s.command(Group);
    s
}
#[test]
fn cut_group_paste_twice_split_ripple_and_round_trip_history() {
    let mut s = pair();
    let original = s.project.clone();
    s.command(Cut);
    assert!(s.timeline.clips().is_empty());
    for at in [10, 50] {
        s.timeline.set_playhead(at);
        s.command(Paste);
        assert_eq!(s.selected().len(), 2);
    }
    let a = &s.project.tracks[0].objects;
    assert_ne!(a[0].id, a[1].id);
    assert_ne!(a[0].id, original.tracks[0].objects[0].id);
    assert_ne!(a[0].group, a[1].group);
    assert_eq!(a[1].group, s.project.tracks[1].objects[1].group);
    assert_eq!(s.project.tracks[1].objects[1].start, 54);
    s.timeline.set_playhead(20);
    s.select(s.expand([a[0].id.clone()].into()));
    s.command(Split);
    assert_eq!(s.timeline.clips().len(), 6);
    assert_eq!(s.selected().len(), 2);
    for (i, delta) in [(0, 10), (1, 6)] {
        let o = &s.project.tracks[i].objects[2];
        let ObjectKind::Video(p) = &o.kind else {
            panic!()
        };
        assert_eq!(p.source_start, frame_time(delta, (24, 1)));
    }
    s.command(Ripple);
    assert_eq!(s.project.tracks[0].objects[1].start, 36);
    assert_eq!(s.project.tracks[1].objects[1].start, 36);
    let final_edit = s.project.clone();
    for _ in 0..5 {
        s.command(Undo);
    }
    assert_eq!(s.project, original);
    for _ in 0..5 {
        s.command(Redo);
    }
    assert_eq!(s.project, final_edit);
    s.command(Undo);
    s.command(Delete);
    assert!(!s.available(Redo));
    assert_eq!(s.project.tracks[0].objects[1].start, 50);
}
#[test]
fn insert_and_overwrite_need_consent_and_keep_source_phase() {
    for mode in [Mode::Insert, Mode::Overwrite] {
        let mut s = Editor::new();
        let id = s.import(media(24, 48));
        s.place(id, true);
        let source = s.import(media(30, 10));
        let original = s.project.clone();
        s.edit.mode = mode;
        s.drop_excerpt(source, 1, 12);
        assert!(s.edit.pending.is_some());
        assert_eq!(s.project, original);
        s.cancel();
        assert_eq!(s.project, original);
        s.drop_excerpt(source, 1, 12);
        s.accept();
        assert_eq!(s.timeline.clips().len(), 3);
        s.timeline.set_playhead(12);
        assert_eq!(s.current_id(), Some(source));
        s.timeline.set_playhead(20);
        assert_eq!(s.current_id(), Some(id));
        assert_eq!(s.source(), Some(if mode == Mode::Insert { 12 } else { 20 }));
        s.command(Undo);
        assert_eq!(s.project, original);
    }
}
#[test]
fn linked_lock_checks_and_independent_selection() {
    let mut s = pair();
    s.project.tracks[0].locked = true;
    let saved = s.project.clone();
    for action in [Delete, Cut, Ripple, Ungroup, TrimStart, Split] {
        s.timeline.set_playhead(12);
        s.command(action);
        assert_eq!(s.project, saved);
    }
    s.command(Independent);
    let id = s.project.tracks[1].objects[0].id.clone();
    s.select([id].into());
    s.command(TrimStart);
    assert_eq!(s.project.tracks[1].objects[0].start, 12);
    assert_eq!(s.project.tracks[0], saved.tracks[0]);
    s.command(Undo);
    assert_eq!(s.project, saved);
    s.command(Ungroup);
    s.command(Duplicate);
    assert_eq!(s.project.tracks[1].objects[1].start, 28);
    assert!(s.project.tracks[1].objects[1].group.is_none());
}
fn runtime(s: Editor) -> Runtime<Editor> {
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
    rt
}
#[test]
fn drag_selection_cancel_move_trim_and_undo() {
    let mut s = pair();
    s.add_track();
    s.timeline.set_scroll_y(0.);
    s.timeline.set_px_per_frame(12.);
    s.timeline.set_scroll_frame(0.);
    s.timeline.set_snap_enabled(false);
    let mut rt = runtime(s);
    let [x, y, ..] = rt.presented("edit-lanes").unwrap().0;
    let start = rt.state.project.clone();
    rt.pointer_down(x + 80., y + 27.);
    rt.pointer_move(x + 140., y + 85.);
    rt.frame(0.01);
    assert!(
        rt.state.edit.preview.is_some(),
        "{} {:?}",
        rt.state.notice,
        rt.state.selected()
    );
    rt.cancel_pointer();
    rt.frame(0.02);
    assert_eq!(rt.state.project, start);
    rt.pointer_down(x + 80., y + 27.);
    rt.pointer_move(x + 140., y + 85.);
    rt.pointer_up(x + 140., y + 85.);
    rt.frame(0.04);
    assert!(rt.state.project.tracks[0].objects.is_empty());
    for i in 1..=2 {
        assert_eq!(
            rt.state.project.tracks[i].objects[0].start,
            5 + 4 * (i as i64 - 1)
        );
    }
    rt.state.command(Undo);
    rt.frame(0.06);
    assert_eq!(rt.state.project, start);
    rt.pointer_down(x + 2., y + 27.);
    rt.pointer_move(x + 26., y + 27.);
    rt.pointer_up(x + 26., y + 27.);
    rt.frame(0.08);
    for t in &rt.state.project.tracks[..2] {
        assert_eq!(t.objects[0].duration, 22);
    }
    rt.state.command(Undo);
    assert_eq!(rt.state.project, start);
}
#[test]
fn marquee_bin_drop_and_menu() {
    let mut s = pair();
    s.command(Clear);
    s.timeline.set_px_per_frame(10.);
    s.timeline.set_scroll_frame(0.);
    let mut rt = runtime(s);
    let [x, y, ..] = rt.presented("edit-lanes").unwrap().0;
    rt.pointer_down(x + 360., y + 10.);
    rt.pointer_move(x + 80., y + 95.);
    rt.pointer_up(x + 80., y + 95.);
    rt.frame(0.04);
    assert_eq!(rt.state.selected().len(), 2);
    rt.click("edit");
    rt.frame(0.06);
    rt.click("copy");
    rt.frame(0.08);
    assert!(rt.state.available(Paste));
    let (a, b) = rt.find("media-1").unwrap();
    rt.pointer_down(a, b);
    rt.pointer_move(x + 400., y + 22.);
    rt.pointer_up(x + 400., y + 22.);
    rt.frame(0.1);
    assert_eq!(rt.state.project.tracks[0].objects.len(), 2);
    assert_eq!(rt.state.project.tracks[0].objects[1].start, 40);
}
#[test]
fn keyboard_commands_and_markers() {
    let mut s = pair();
    let mut press = |key| {
        crate::key(
            &mut s,
            &KeyEvent {
                key,
                mods: Mods::default(),
            },
            &mut Default::default(),
        )
    };
    assert!(press(Key::Command('c')));
    assert!(press(Key::Text("m".into())));
    assert!(press(Key::Delete));
    assert!(s.timeline.clips().is_empty());
    assert_eq!(s.timeline.markers().len(), 1);
    s.command(Undo);
    s.command(Undo);
    assert_eq!(s.timeline.clips().len(), 2);
    assert!(s.timeline.markers().is_empty());
}

#[test]
fn linked_media_timing_and_still_duration_follow_the_same_edit() {
    let mut s = pair();
    let o = &mut s.project.tracks[1].objects[0];
    let ObjectKind::Video(playback) = &o.kind else {
        panic!()
    };
    let source = playback.source;
    o.kind = ObjectKind::Audio(playback.clone());
    s.sync_object("base", 0);
    s.add_track();
    let mut still = s.project.tracks[0].objects[0].clone();
    still.id = "still".into();
    still.kind = ObjectKind::Image { source };
    s.project.tracks[2].objects.push(still);
    s.sync_object(&s.track.clone(), 0);
    s.command(All);
    s.timeline.set_playhead(10);
    s.command(Split);
    assert_eq!(s.selected().len(), 3);
    let ObjectKind::Audio(p) = &s.project.tracks[1].objects[1].kind else {
        panic!()
    };
    assert_eq!(p.source_start, frame_time(6, (24, 1)));
    s.timeline.set_playhead(12);
    s.command(TrimEnd);
    for t in &s.project.tracks {
        assert_eq!(t.objects[1].duration, 2);
    }
    let encoded = serde_json::to_string(&s.project).unwrap();
    assert_eq!(
        serde_json::from_str::<crate::Project>(&encoded).unwrap(),
        s.project
    );
}

#[test]
fn invalid_trim_does_not_change_selection_or_history() {
    let mut s = pair();
    s.timeline.set_px_per_frame(10.);
    s.timeline.set_scroll_frame(0.);
    s.timeline.set_snap_enabled(false);
    let mut rt = runtime(s);
    let [x, y, ..] = rt.presented("edit-lanes").unwrap().0;
    let before = rt.state.project.clone();
    for dx in [40., -250.] {
        rt.pointer_down(x + 238., y + 25.);
        rt.pointer_move(x + 238. + dx, y + 25.);
        rt.pointer_up(x + 238. + dx, y + 25.);
        rt.frame(0.03);
        assert_eq!(rt.state.project, before);
        assert_eq!(rt.state.selected().len(), 2);
        assert!(!rt.state.notice.is_empty());
    }
    rt.state.command(Undo);
    assert!(rt.state.project.tracks[0].objects[0].group.is_none());
}

#[test]
fn collision_preview_recovers_before_release_and_rejected_drops_never_commit() {
    let mut editor = Editor::new();
    let id = editor.import(media(24, 24));
    editor.drop_excerpt(id, 1, 0);
    editor.drop_excerpt(id, 1, 30);
    editor.timeline.set_px_per_frame(10.);
    editor.timeline.set_scroll_frame(0.);
    editor.timeline.set_snap_enabled(false);
    let mut rt = runtime(editor);
    let [x, y, ..] = rt.presented("edit-lanes").unwrap().0;
    let before = rt.state.project.clone();
    let y = y + 85.;
    for recover in [false, true] {
        rt.pointer_down(x + 360., y);
        rt.pointer_move(x + 260., y);
        rt.frame(0.02);
        assert!(rt.state.edit.preview.as_ref().unwrap().error.is_some());
        assert_eq!(rt.state.project, before);
        if recover {
            rt.pointer_move(x + 410., y);
            rt.frame(0.02);
            assert!(rt.state.edit.preview.as_ref().unwrap().error.is_none());
            assert_eq!(rt.state.project, before);
            rt.pointer_up(x + 410., y);
        } else {
            rt.pointer_up(x + 260., y);
        }
        rt.frame(0.02);
        assert!(rt.state.edit.preview.is_none());
        if !recover {
            assert_eq!(rt.state.project, before);
        }
    }
    assert_eq!(rt.state.project.track("base").objects[1].start, 35);
    rt.state.command(Undo);
    assert_eq!(rt.state.project, before);
}
