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
    let row0 = y + crate::LANE_HEIGHT * 0.5;
    let row1 = y + crate::LANE_HEIGHT * 1.5;
    rt.pointer_down(x + 80., row0);
    rt.pointer_move(x + 140., row1);
    rt.pointer_up(x + 140., row1);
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
    assert!(rt.find("edit").is_none());
    let (ex, ey) = rt.find("edit-lanes").unwrap();
    rt.secondary_down(ex, ey);
    rt.secondary_up(ex, ey);
    rt.frame(0.06);
    assert!(rt.find("edit-menu").is_some());
    rt.click("copy");
    rt.frame(0.08);
    assert!(rt.find("edit-menu").is_none());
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
fn object_menu_animates_only_the_clicked_layer_at_the_playhead() {
    let mut s = pair();
    s.timeline.set_playhead(6);
    s.timeline.set_px_per_frame(12.);
    s.timeline.set_scroll_frame(0.);
    let mut rt = runtime(s);
    let [x, y, ..] = rt.presented("edit-lanes").unwrap().0;
    let click = |rt: &mut Runtime<Editor>, time| {
        let x = x + 160.;
        let y = y + crate::LANE_HEIGHT * 1.5;
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(time);
    };
    click(&mut rt, 0.02);
    assert!(rt.find("add-keyframe").is_some());
    rt.click("delete-keyframe");
    rt.frame(0.03);
    assert!(rt.find("edit-menu").is_some());
    rt.click("add-keyframe");
    rt.frame(0.04);
    assert!(rt.state.project.tracks[0].objects[0].keyframes.is_empty());
    assert_eq!(rt.state.project.tracks[1].objects[0].keyframes[1].frame, 2);
    rt.update(|s, _| {
        s.timeline.set_playhead(27);
        s.mutate_layer_transform(true, |t, _| {
            t.x = 100.;
            t.opacity = 0.;
        });
        s.timeline.set_playhead(17);
        let t = s.inspector_info().unwrap().2;
        assert_eq!((t.x, t.opacity), (100., 0.));
        let preview = s.project.tracks[1].objects[0].transform_at(17);
        assert!((preview.x - 1100. / 21.).abs() < 0.001);
    });
    rt.frame(0.05);
    click(&mut rt, 0.06);
    rt.click("add-keyframe");
    rt.frame(0.07);
    assert_eq!(rt.state.project.tracks[1].objects[0].keyframes.len(), 4);
    click(&mut rt, 0.08);
    rt.click("delete-keyframe");
    rt.frame(0.09);
    assert_eq!(rt.state.project.tracks[1].objects[0].keyframes.len(), 3);
    rt.update(|s, _| {
        s.command(Undo);
        assert_eq!(s.project.tracks[1].objects[0].keyframes.len(), 4);
        s.command(Redo);
        let o = &s.project.tracks[1].objects[0];
        assert_eq!(o.keyframes.len(), 3);
        let id = o.id.clone();
        s.timeline.set_playhead(o.end());
        let status = s.keyframe_status(&id).unwrap();
        assert!(!status.editable && status.removable.is_none());
        s.timeline.set_playhead(6);
        s.project.tracks[1].locked = true;
        let status = s.keyframe_status(&id).unwrap();
        assert!(!status.editable && status.exact);
        s.project.tracks[1].locked = false;
        for at in [6, 4, 27] {
            s.timeline.set_playhead(at);
            s.context_menu = Some((0., 0., Some(id.clone())));
            s.change_keyframe(false);
        }
        let o = &s.project.tracks[1].objects[0];
        assert_eq!(o.keyframes.len(), 2);
        assert_eq!(o.transform_at(4).x, 0.);
        assert_eq!(o.transform_at(27).opacity, 0.);
    });
}

#[test]
fn easing_selector_dismissal_keeps_the_pose_and_selection() {
    let mut s = pair();
    let o = &mut s.project.tracks[0].objects[0];
    let id = o.id.clone();
    o.set_keyframe(0, crate::Transform::default());
    o.set_keyframe(
        20,
        crate::Transform {
            x: 100.,
            ..Default::default()
        },
    );
    s.select([id].into());
    s.timeline.set_playhead(10);
    s.open_inspector();
    let selection = s.selected();
    let mut rt = runtime(s);
    rt.click("add-effect-trigger");
    rt.frame(0.005);
    rt.click("add-effect-option-easing");
    rt.frame(0.01);
    let before = rt.state.project.clone();
    assert!(rt.find("easing-preset-option-ease-in").is_none());
    rt.click("easing-preset-trigger");
    rt.frame(0.02);
    for key in [
        "linear",
        "in",
        "out",
        "in-out",
        "overshoot",
        "spring",
        "bounce",
    ] {
        assert!(rt
            .find(&format!("easing-preset-option-ease-{key}"))
            .is_some());
    }
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(0.03);
    assert!(!rt.state.easing_picker.is_open());
    rt.click("easing-preset-trigger");
    rt.frame(0.04);
    assert!(rt.state.easing_picker.is_open());
    rt.pointer_down(400., 250.);
    rt.pointer_up(400., 250.);
    rt.frame(0.05);
    assert!(!rt.state.easing_picker.is_open());
    assert_eq!(rt.state.selected(), selection);
    assert_eq!(rt.state.project, before);
    rt.state.project.tracks[0].locked = true;
    rt.frame(0.06);
    rt.click("easing-preset-trigger");
    rt.frame(0.07);
    assert!(!rt.state.easing_picker.is_open());
}

#[test]
fn easing_menu_drag_presets_undo_cancel_and_lock() {
    use crate::{easing::Easing, Transform};
    let mut s = pair();
    s.timeline.set_playhead(10);
    s.timeline.set_px_per_frame(12.);
    s.timeline.set_scroll_frame(0.);
    let o = &mut s.project.tracks[1].objects[0];
    for (at, x) in [(4, 0.), (16, 120.), (24, 200.)] {
        o.set_keyframe(
            at,
            Transform {
                x,
                ..Default::default()
            },
        );
    }
    let mut rt = runtime(s);
    let [x, y, ..] = rt.presented("edit-lanes").unwrap().0;
    rt.secondary_down(x + 140., y + 54.);
    rt.secondary_up(x + 140., y + 54.);
    rt.frame(0.01);
    rt.click("edit-easing");
    rt.frame(0.02);
    rt.click("easing-preset-trigger");
    rt.frame(0.025);
    rt.click("easing-preset-option-ease-in");
    rt.frame(0.03);
    assert!(!rt.state.easing_picker.is_open());
    let before = rt.state.project.clone();
    assert_eq!(before.tracks[1].objects[0].keyframes[0].easing, Easing::IN);
    assert_eq!(
        before.tracks[1].objects[0].keyframes[1].easing,
        Easing::LINEAR
    );
    assert!(rt.state.project.tracks[1].objects[0].transform_at(10).x < 45.);
    let [left, top, w, h] = rt.presented("bezier-curve").unwrap().0;
    let (x, y) = (
        left + 12. + (w - 24.) * 0.42,
        top + 12. + (h - 24.) * (1.6 / 2.2),
    );
    rt.pointer_down(x, y);
    rt.pointer_move(x - 30., y - 50.);
    rt.frame(0.04);
    assert_ne!(rt.state.project, before);
    rt.cancel_pointer();
    rt.frame(0.05);
    assert_eq!(rt.state.project, before);
    rt.pointer_down(x, y);
    rt.pointer_move(x - 10., y - 10.);
    rt.pointer_move(x - 45., y - 100.);
    rt.pointer_up(x - 45., y - 100.);
    rt.frame(0.06);
    let after = rt.state.project.clone();
    assert_ne!(before, after);
    assert!(rt.state.project.tracks[1].objects[0].transform_at(10).x > 60.);
    rt.state.command(Undo);
    assert_eq!(rt.state.project, before);
    rt.state.command(Redo);
    assert_eq!(rt.state.project, after);
    rt.state.timeline.set_playhead(16);
    assert_eq!(rt.state.easing_segment().unwrap().index, 1);
    rt.state.timeline.set_playhead(24);
    let last = rt.state.easing_segment().unwrap();
    assert_eq!((last.index, last.first, last.last), (2, 20, 23));
    rt.state.project.tracks[1].locked = true;
    rt.state.set_easing(Easing::OUT);
    assert_eq!(rt.state.easing_segment().unwrap().easing, Easing::LINEAR);
}

#[test]
fn inserting_a_key_and_splitting_preserve_eased_motion() {
    use crate::{easing::Easing, Transform};
    let mut p = pair().project;
    let o = &mut p.tracks[0].objects[0];
    o.set_keyframe(0, Transform::default());
    o.set_keyframe(
        23,
        Transform {
            x: 100.,
            opacity: 0.,
            ..Default::default()
        },
    );
    let curve = Easing::Bezier([0.2, 0.01, 0.3, 0.91]);
    o.keyframes[0].easing = curve;
    o.set_keyframe(
        0,
        Transform {
            rotation: 60.,
            ..Default::default()
        },
    );
    assert_eq!(o.keyframes[0].easing, curve);
    let old = o.clone();
    o.set_keyframe(8, o.transform_at(8));
    let right = o.split(12, "right".into(), p.settings.rate);
    for at in 0..24 {
        let actual = if at < 12 {
            o.transform_at(at)
        } else {
            right.transform_at(at)
        };
        let expected = old.transform_at(at);
        assert!((actual.x - expected.x).abs() < 1e-9);
        assert!((actual.opacity - expected.opacity).abs() < 1e-9);
        assert!((actual.rotation - expected.rotation).abs() < 1e-9);
    }
    p.tracks[0].objects[0].keyframes[0].easing = Easing::Bezier([-0.1, 0., 0., 1.]);
    assert!(crate::storage::validate_project(&p)
        .unwrap_err()
        .contains("keyframes"));
}

#[test]
fn keyframe_timing_survives_trim_split_and_copy() {
    let s = pair();
    let mut o = s.project.tracks[1].objects[0].clone();
    o.set_keyframe(
        18,
        crate::Transform {
            x: 80.,
            y: -20.,
            scale_x: 3.,
            scale_y: 2.,
            rotation: 360.,
            opacity: 0.,
            ..Default::default()
        },
    );
    o.set_keyframe(8, crate::Transform::default());
    assert_eq!(o.transform_at(5), crate::Transform::default());
    assert_eq!(o.transform_at(25).rotation, 360.);
    let mid = o.transform_at(13);
    assert_eq!(
        (
            mid.x,
            mid.y,
            mid.scale_x,
            mid.scale_y,
            mid.rotation,
            mid.opacity
        ),
        (40., -10., 2., 1.5, 180., 0.5)
    );
    let rate = s.project.settings.rate;
    let mut right = o.split(13, "right".into(), rate);
    assert_eq!(right.transform_at(13), mid);
    assert_eq!(o.transform_at(12).x, 32.);
    right.advance(2, rate);
    right.start += 2;
    right.duration -= 2;
    assert_eq!(right.transform_at(15).x, 56.);
    let mut copy = right.clone();
    copy.start += 30;
    assert_eq!(copy.transform_at(45), right.transform_at(15));
    copy.set_keyframe(45, crate::Transform::default());
    assert_eq!(right.keyframes.len(), 2);
    let mut p = s.project.clone();
    p.tracks[1].objects[0].keyframes = vec![right.keyframes[0]; 2];
    assert!(crate::storage::validate_project(&p)
        .unwrap_err()
        .contains("keyframes"));
}

#[test]
fn timeline_context_menu_is_available_from_right_click_and_closes_on_escape() {
    let mut s = pair();
    s.command(Clear);
    let mut rt = runtime(s);
    rt.frame(0.0);
    assert!(rt.find("edit").is_none());
    assert!(rt.find("layer").is_none());
    assert!(rt.find("split").is_none());
    assert!(rt.find("mode").is_none());
    let (rx, ry) = rt.find("sequence:ruler").unwrap();
    rt.secondary_down(rx, ry);
    rt.secondary_up(rx, ry);
    rt.frame(0.02);
    assert!(rt.find("edit-menu").is_some());
    assert!(rt.find("split").is_some());
    assert!(rt.find("mode").is_some());
    // With an empty selection Copy is disabled and leaves the menu open.
    rt.click("copy");
    rt.frame(0.04);
    assert!(rt.find("edit-menu").is_some());
    rt.update(|s, tx| {
        assert!(crate::key(
            s,
            &KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
            tx,
        ));
    });
    rt.frame(0.06);
    assert!(rt.find("edit-menu").is_none());
    // Right-click over the lanes and pick Select all.
    let (lx, ly) = rt.find("edit-lanes").unwrap();
    rt.secondary_down(lx, ly);
    rt.secondary_up(lx, ly);
    rt.frame(0.08);
    assert!(rt.find("edit-menu").is_some());
    rt.click("all");
    rt.frame(0.10);
    assert!(rt.find("edit-menu").is_none());
    assert_eq!(rt.state.selected().len(), 2);
    // Toggle placement mode from the context menu.
    assert_eq!(rt.state.edit.mode, Mode::Protect);
    rt.secondary_down(lx, ly);
    rt.secondary_up(lx, ly);
    rt.frame(0.11);
    rt.click("mode");
    rt.frame(0.115);
    assert!(rt.find("edit-menu").is_none());
    assert_eq!(rt.state.edit.mode, Mode::Insert);
    // A primary press outside dismisses the menu.
    rt.secondary_down(lx, ly);
    rt.secondary_up(lx, ly);
    rt.frame(0.12);
    assert!(rt.find("edit-menu").is_some());
    rt.pointer_down(10.0, 10.0);
    rt.pointer_up(10.0, 10.0);
    rt.frame(0.14);
    assert!(rt.find("edit-menu").is_none());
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
fn dragging_before_start_snaps_selection_start_to_zero() {
    let mut editor = Editor::new();
    let id = editor.import(media(24, 24));
    editor.drop_excerpt(id, 0, 10);
    editor.drop_excerpt(id, 1, 14);
    editor.command(All);
    editor.command(Group);
    editor.timeline.set_px_per_frame(10.);
    editor.timeline.set_scroll_frame(0.);
    editor.timeline.set_scroll_y(0.);
    editor.timeline.set_snap_enabled(false);
    let mut rt = runtime(editor);
    let [x, y, ..] = rt.presented("edit-lanes").unwrap().0;
    rt.pointer_down(x + 150., y + 27.);
    rt.pointer_move(x + 1., y + 27.);
    rt.frame(0.02);
    let preview = rt.state.edit.preview.as_ref().unwrap();
    assert!(preview.error.is_none(), "{}", rt.state.notice);
    rt.pointer_up(x + 1., y + 27.);
    rt.frame(0.04);
    assert_eq!(rt.state.project.tracks[0].objects[0].start, 0);
    assert_eq!(rt.state.project.tracks[1].objects[0].start, 4);
    for track in &rt.state.project.tracks {
        assert_eq!(track.objects[0].duration, 24);
    }
    assert_eq!(
        rt.state.project.tracks[0].objects[0].group,
        rt.state.project.tracks[1].objects[0].group
    );
}

#[test]
fn trimming_before_start_snaps_start_edge_to_zero() {
    let mut editor = Editor::new();
    let mut source = media(24, 48);
    source.first = 10;
    source.end = 34;
    let id = editor.import(source);
    editor.drop_excerpt(id, 0, 10);
    editor.timeline.set_px_per_frame(10.);
    editor.timeline.set_scroll_frame(0.);
    editor.timeline.set_scroll_y(0.);
    editor.timeline.set_snap_enabled(false);
    let mut rt = runtime(editor);
    let [x, y, ..] = rt.presented("edit-lanes").unwrap().0;
    rt.pointer_down(x + 101., y + 27.);
    rt.pointer_move(x + 1., y + 27.);
    rt.frame(0.02);
    assert!(
        rt.state.edit.preview.as_ref().unwrap().error.is_none(),
        "{}",
        rt.state.notice
    );
    rt.pointer_up(x + 1., y + 27.);
    rt.frame(0.04);
    let object = &rt.state.project.tracks[0].objects[0];
    assert_eq!(object.start, 0);
    assert_eq!(object.duration, 34);
    let ObjectKind::Video(playback) = &object.kind else {
        panic!()
    };
    assert_eq!(playback.source_start, frame_time(0, (24, 1)));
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
    let y = y + crate::LANE_HEIGHT * 1.5;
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

#[test]
fn wheel_scrolls_beyond_content_without_changing_the_edit() {
    let mut rt = runtime(pair());
    let (x, y) = rt.find("edit-lanes").unwrap();
    let before = rt.state.project.clone();
    let end = rt.state.timeline.content_end_frame();
    let zoom = rt.state.timeline.px_per_frame();
    for i in 1..=15 {
        rt.wheel_event(rune::WheelEvent::new(-100., 0.).at(x, y));
        rt.frame(i as f64 * 0.02);
    }
    assert!(
        rt.state.timeline.scroll_frame() > end as f64,
        "{:?}",
        rt.state.timeline.viewport()
    );
    assert_eq!(rt.state.timeline.px_per_frame(), zoom);
    assert_eq!(rt.state.timeline.content_end_frame(), end);
    assert_eq!(rt.state.project, before);
    rt.wheel_event(rune::WheelEvent::new(3000., 0.).at(x, y));
    rt.frame(0.4);
    assert_eq!(rt.state.timeline.scroll_frame(), 0.);
    rt.state.add_track();
    rt.state.timeline.set_scroll_y(0.);
    rt.frame(0.5);
    rt.wheel_event(rune::WheelEvent::new(0., -50.).at(x, y));
    rt.frame(0.6);
    assert!(rt.state.timeline.scroll_y() > 0.);
    assert_eq!(rt.state.timeline.scroll_frame(), 0.);
}

#[test]
fn holding_drag_at_edge_keeps_scrolling_and_releases_as_one_edit() {
    let mut editor = pair();
    editor.timeline.set_px_per_frame(10.);
    editor.timeline.set_snap_enabled(false);
    let mut rt = runtime(editor);
    let [x, y, w, ..] = rt.presented("edit-lanes").unwrap().0;
    let before = rt.state.project.clone();
    let right = x + w - 2.;
    let y = y + 22.;
    rt.pointer_down(x + 80., y);
    rt.pointer_move(right, y);
    rt.frame(0.01);
    let mut tx = rune::Tx::default();
    for i in 0..=60 {
        rt.state.scroll_drag(i as f64 / 60., &mut tx);
    }
    let offset = rt.state.timeline.scroll_frame();
    assert!(offset > 70., "{offset}");
    assert_eq!(rt.state.project, before);
    rt.pointer_up(right, y);
    rt.frame(1.1);
    assert!(!rt.state.scroll_drag(1.2, &mut tx));
    let start = (offset + (w as f64 - 82.) / 10.).round() as i64;
    assert_eq!(rt.state.project.tracks[0].objects[0].start, start);
    assert_eq!(rt.state.project.tracks[1].objects[0].start, start + 4);
    rt.state.command(Undo);
    assert_eq!(rt.state.project, before);
    rt.pointer_down(x + 400., y);
    rt.pointer_move(x + 1., y);
    rt.frame(1.3);
    for i in 0..=40 {
        rt.state.scroll_drag(1.3 + i as f64 * 0.05, &mut tx);
    }
    assert_eq!(rt.state.timeline.scroll_frame(), 0.);
    rt.cancel_pointer();
    rt.frame(3.5);
    assert!(rt.state.edit.marquee.is_none());
    assert!(rt.state.edit.edge_scroll.is_none());
    assert_eq!(rt.state.project, before);
}

#[test]
fn playback_follows_the_playhead_across_viewports() {
    let mut s = Editor::new();
    let id = s.import(media(30, 600));
    s.drop_excerpt(id, 0, 0);
    s.timeline.set_px_per_frame(10.);
    s.toggle();
    for now in [0., 4., 8., 12.] {
        crate::poll(&mut s, now, &mut rune::Tx::default());
        assert!((0.0..930.).contains(&s.timeline.frame_to_x(s.timeline.playhead() as f64)));
    }
    assert!(s.timeline.scroll_frame() > 270.);
    s.pause();
    s.timeline.set_playhead(599);
    s.toggle();
    assert_eq!(s.timeline.scroll_frame(), 0.);
}

#[test]
fn bin_drop_past_end_keeps_the_scrolled_view() {
    let mut s = pair();
    s.timeline.set_px_per_frame(10.);
    s.timeline.set_snap_enabled(false);
    let mut rt = runtime(s);
    let [x, y, w, ..] = rt.presented("edit-lanes").unwrap().0;
    let (a, b) = rt.find("media-1").unwrap();
    let right = x + w - 5.;
    rt.pointer_down(a, b);
    rt.pointer_move(right, y + 20.);
    rt.frame(0.02);
    for i in 0..=40 {
        rt.state
            .scroll_drag(i as f64 * 0.025, &mut rune::Tx::default());
    }
    let offset = rt.state.timeline.scroll_frame();
    assert!(offset > 60.);
    let target = rt.state.timeline.x_to_frame(w - 5.);
    rt.pointer_up(right, y + 20.);
    rt.frame(1.1);
    assert_eq!(rt.state.project.tracks[0].objects[1].start, target);
    assert_eq!(rt.state.timeline.scroll_frame(), offset);
    assert_eq!(rt.state.timeline.px_per_frame(), 10.);
    assert!(rt.state.edit.edge_scroll.is_none());
}

#[test]
fn empty_rows_scroll_and_create_implicitly_on_drop() {
    let mut rt = runtime(Editor::new());
    let lh = crate::LANE_HEIGHT;
    let (x, y) = rt.find("edit-lanes").unwrap();
    for i in 1..=10 {
        rt.wheel_event(rune::WheelEvent::new(0., -100. * lh).at(x, y));
        rt.frame(i as f64 * 0.02);
    }
    assert_eq!(rt.state.timeline.scroll_y(), 1000. * lh);
    assert_eq!(rt.state.project.tracks.len(), 2);
    assert_eq!(rt.state.timeline.tracks().len(), 3);
    assert!(!rt.state.is_dirty());
    assert!(rt.find("new-lane-1001").is_none());
    assert!(rt.find("empty-lane-1001").is_some());
    let target_scroll = 4. * lh;
    rt.wheel_event(rune::WheelEvent::new(0., 1000. * lh - target_scroll).at(85., y));
    rt.frame(0.25);
    assert_eq!(rt.state.timeline.scroll_y(), target_scroll);
    // Clicking an empty lane header does not explicitly create tracks.
    rt.click("empty-lane-8");
    rt.frame(0.3);
    assert_eq!(rt.state.project.tracks.len(), 2);
    assert!(!rt.state.is_dirty());
    // Dropping a clip onto row 5 creates tracks implicitly, and undo removes them.
    let id = rt.state.import(media(24, 24));
    rt.state.saved_state = rt.state.project.clone();
    rt.state.drop_excerpt(id, 5, 0);
    rt.frame(0.35);
    assert_eq!(rt.state.project.tracks.len(), 6);
    assert_eq!(rt.state.project.tracks[5].objects.len(), 1);
    rt.state.command(Undo);
    assert!(!rt.state.is_dirty());
    assert_eq!(rt.state.project.tracks.len(), 2);
    rt.state.command(Redo);
    assert_eq!(rt.state.project.tracks.len(), 6);
    rt.state.fit_sequence();
    assert_eq!(rt.state.timeline.scroll_y(), 0.);
}

#[test]
fn vertical_edge_drag_preserves_group_offsets_and_cancels_cleanly() {
    let mut s = pair();
    s.timeline.set_px_per_frame(10.);
    s.timeline.set_snap_enabled(false);
    let mut rt = runtime(s);
    let [x, y, _, h] = rt.presented("edit-lanes").unwrap().0;
    let before = rt.state.project.clone();
    for cancel in [true, false] {
        rt.state.scroll_tracks(0.);
        rt.frame(0.01);
        rt.pointer_down(x + 100., y + 22.);
        rt.pointer_move(x + 100., y + h - 2.);
        rt.frame(0.02);
        let mut tx = rune::Tx::default();
        for i in 0..=40 {
            rt.state.scroll_drag(i as f64 * 0.025, &mut tx);
        }
        let offset = rt.state.timeline.scroll_y();
        assert!(offset > 300.);
        let row = ((offset + h - 2.) / crate::LANE_HEIGHT).floor() as usize;
        assert_eq!(rt.state.project, before);
        if cancel {
            rt.cancel_pointer();
            rt.frame(1.1);
            assert_eq!(rt.state.project, before);
        } else {
            rt.pointer_up(x + 100., y + h - 2.);
            rt.frame(1.2);
            assert_eq!(rt.state.project.tracks.len(), row + 2);
            assert_eq!(rt.state.timeline.scroll_y(), offset);
            for i in 0..2 {
                assert_eq!(
                    rt.state.project.tracks[row + i].objects,
                    before.tracks[i].objects
                );
            }
            let after = rt.state.project.clone();
            rt.state.command(Undo);
            assert_eq!(rt.state.project, before);
            rt.state.command(Redo);
            assert_eq!(rt.state.project, after);
        }
        assert!(rt.state.edit.edge_scroll.is_none());
    }
}

#[test]
fn bin_drop_creates_linked_tracks_in_one_edit_and_survives_reopen() {
    let mut editor = Editor::new();
    let id = editor.import(media(24, 24));
    editor.audio_buffers.insert(
        id,
        crate::AudioBuffer::from_stereo(48000, 1, "wav".into(), vec![0.; 96000]),
    );
    editor.scroll_tracks(crate::LANE_HEIGHT * 7.);
    let mut rt = runtime(editor);
    let before = rt.state.project.clone();
    let [x, y, ..] = rt.presented("edit-lanes").unwrap().0;
    let (a, b) = rt.find("media-1").unwrap();
    rt.pointer_down(a, b);
    rt.pointer_move(x + 100., y + 24.);
    rt.frame(0.05);
    assert_eq!(rt.state.project, before);
    rt.pointer_up(x + 100., y + 24.);
    rt.frame(0.1);
    let after = rt.state.project.clone();
    assert_eq!(after.tracks.len(), 9);
    let video = &after.tracks[7].objects[0];
    let audio = &after.tracks[8].objects[0];
    assert_eq!(video.group, audio.group);
    assert!(video.group.is_some());
    assert!(matches!(audio.kind, ObjectKind::Audio(_)));
    let doc = serde_json::to_string(&after).unwrap();
    assert_eq!(crate::storage::parse_project(&doc).unwrap(), after);
    rt.state.command(Undo);
    assert_eq!(rt.state.project, before);
    rt.state.command(Redo);
    assert_eq!(rt.state.project, after);
}

#[test]
fn rejected_linked_drop_does_not_append_an_audio_track() {
    let mut s = Editor::new();
    let id = s.import(media(24, 24));
    s.drop_excerpt(id, 1, 0);
    s.audio_buffers.insert(
        id,
        crate::AudioBuffer::from_stereo(48000, 1, "wav".into(), vec![0.; 96000]),
    );
    let before = s.project.clone();
    s.drop_excerpt(id, 1, 0);
    assert_eq!(s.project, before);
    s.edit.mode = Mode::Overwrite;
    s.drop_excerpt(id, 1, 0);
    assert!(s.edit.pending.is_some());
    s.cancel();
    assert_eq!(s.project, before);
}

fn double_click_name(rt: &mut Runtime<Editor>, key: &str) {
    let (x, y) = rt.find(key).unwrap();
    for _ in 0..2 {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
    }
    rt.frame(0.02);
    assert!(rt.find("inline-track-name").is_some(), "{key}");
}

fn name_key(rt: &mut Runtime<Editor>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    rt.frame(0.02);
}

#[test]
fn double_click_timeline_name_renames_in_place_with_undo() {
    let mut rt = runtime(Editor::new());
    let original = rt.state.project.clone();
    let destination = rt.state.track.clone();
    double_click_name(&mut rt, "rename-header-upper");
    name_key(&mut rt, Key::Text("  Titles  ".into()));
    assert_eq!(rt.state.project, original);
    name_key(&mut rt, Key::Enter);
    assert!(rt.find("inline-track-name").is_none());
    assert_eq!(rt.state.project.track("upper").name, "Titles");
    assert_eq!(rt.state.timeline.tracks()[0].name, "Titles");
    assert_eq!(rt.state.track, destination);
    rt.state.command(Undo);
    assert_eq!(rt.state.project, original);
    rt.state.command(Redo);
    assert_eq!(rt.state.project.track("upper").name, "Titles");
}

#[test]
fn inline_track_name_escape_and_blank_leave_no_edit() {
    for (text, key) in [("Cancelled", Key::Escape), ("  ", Key::Enter)] {
        let mut rt = runtime(Editor::new());
        double_click_name(&mut rt, "rename-header-base");
        name_key(&mut rt, Key::Text(text.into()));
        name_key(&mut rt, key);
        assert!(rt.find("inline-track-name").is_none());
        assert!(!rt.state.is_dirty());
        assert!(!rt.state.available(Undo));
    }
}

fn secondary_click(rt: &mut Runtime<Editor>, key: &str) {
    let (x, y) = rt.find(key).unwrap();
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(0.02);
}

#[test]
fn track_menu_rename_toggles_inline_edit_like_double_click() {
    let mut rt = runtime(Editor::new());
    secondary_click(&mut rt, "rename-header-upper");
    assert!(rt.find("tracks-menu").is_some());
    assert!(rt.find("Name").is_none());
    rt.click("rename");
    rt.frame(0.04);
    assert!(rt.find("tracks-menu").is_none());
    assert!(rt.find("inline-track-name").is_some());
    name_key(&mut rt, Key::Text("Music".into()));
    name_key(&mut rt, Key::Enter);
    assert!(rt.find("inline-track-name").is_none());
    assert_eq!(rt.state.project.track("upper").name, "Music");
    assert_eq!(rt.state.track, "upper");
}

#[test]
fn track_header_context_menu_toggles_switches_tracks_and_edits() {
    let mut rt = runtime(Editor::new());
    assert!(rt.find("tracks").is_none());
    secondary_click(&mut rt, "rename-header-upper");
    assert!(rt.find("tracks-menu").is_some());
    assert_eq!(rt.state.track, "upper");
    // Right-clicking the same header again toggles the menu closed.
    secondary_click(&mut rt, "rename-header-upper");
    assert!(rt.find("tracks-menu").is_none());
    // Right-clicking another track while open switches the menu target.
    secondary_click(&mut rt, "rename-header-upper");
    secondary_click(&mut rt, "rename-header-base");
    assert!(rt.find("tracks-menu").is_some());
    assert_eq!(rt.state.track, "base");
    for removed in [
        "add-track",
        "track-mute",
        "track-solo",
        "track-vol-dec",
        "track-vol-inc",
        "done",
    ] {
        assert!(rt.find(removed).is_none(), "{removed}");
    }
    // Lock/hide actions act on the targeted track and close the menu.
    rt.click("lock");
    rt.frame(0.04);
    assert!(rt.state.project.track("base").locked);
    assert!(rt.find("tracks-menu").is_none());
    secondary_click(&mut rt, "rename-header-base");
    rt.click("hide");
    rt.frame(0.06);
    assert!(rt.state.project.track("base").hidden);
    assert!(rt.find("tracks-menu").is_none());
    // Removing a populated track asks for confirmation in the menu.
    let id = rt.state.import(media(24, 24));
    rt.state.drop_excerpt(id, 0, 0);
    rt.frame(0.08);
    secondary_click(&mut rt, "rename-header-upper");
    rt.click("remove");
    rt.frame(0.10);
    assert!(rt.state.confirm);
    assert!(rt.find("tracks-menu").is_some());
    rt.click("remove");
    rt.frame(0.12);
    assert!(rt.find("tracks-menu").is_none());
    assert!(rt.state.project.tracks.iter().all(|t| t.id != "upper"));
}

#[test]
fn clips_on_hidden_track_are_grayed_out_and_restore_when_shown() {
    let mut rt = runtime(pair());
    rt.frame(0.);
    let clip = |rt: &Runtime<Editor>, track: &str| {
        rt.state
            .timeline
            .clips()
            .iter()
            .find(|c| c.track_id.as_str() == track)
            .unwrap()
            .color
            .unwrap()
    };
    let upper = clip(&rt, "upper");
    let base = clip(&rt, "base");
    secondary_click(&mut rt, "rename-header-upper");
    rt.click("hide");
    rt.frame(0.04);
    let hidden = clip(&rt, "upper");
    assert!((hidden.r - hidden.g).abs() < 1e-6 && (hidden.g - hidden.b).abs() < 1e-6);
    assert_ne!(hidden, upper);
    assert_eq!(clip(&rt, "base"), base);
    assert!(rt.find("hidden-upper").is_some());
    secondary_click(&mut rt, "rename-header-upper");
    rt.click("hide");
    rt.frame(0.08);
    assert_eq!(clip(&rt, "upper"), upper);
    assert!(rt.find("hidden-upper").is_none());
}

#[test]
fn locked_and_hidden_tracks_show_status_icons_with_tooltips() {
    let mut s = Editor::new();
    s.project.track_mut("upper").locked = true;
    s.project.track_mut("upper").hidden = true;
    s.select_track("upper".into());
    s.sync_track();
    let mut rt = runtime(s);
    rt.frame(0.);
    let elements = rt.elements();
    let locked = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("locked-upper"))
        .expect("locked icon");
    assert_eq!(locked.help.as_deref(), Some("Locked"));
    let hidden = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("hidden-upper"))
        .expect("hidden icon");
    assert_eq!(hidden.help.as_deref(), Some("Hidden"));
    assert!(
        elements
            .iter()
            .all(|e| !matches!(e.text.as_deref(), Some("L" | "M" | "LM"))),
        "track status must not use letter flags"
    );
    assert!(rt.find("rename-header-upper").is_some());
}

#[test]
fn partially_visible_track_name_scrolls_into_view_for_editing() {
    let mut s = Editor::new();
    for _ in 0..3 {
        s.add_track();
    }
    let id = s.track.clone();
    s.scroll_tracks(8.);
    let mut rt = runtime(s);
    let [x, y, _, h] = rt.presented("track-scroll").unwrap().0;
    for _ in 0..2 {
        rt.pointer_down(x + 40., y + h - 4.);
        rt.pointer_up(x + 40., y + h - 4.);
    }
    rt.frame(0.02);
    let expected = 5. * crate::LANE_HEIGHT - h;
    assert!((rt.state.timeline.scroll_y() - expected).abs() < 1e-3);
    assert!(rt.find("inline-track-name").is_some());
    name_key(&mut rt, Key::Text("音声".into()));
    name_key(&mut rt, Key::Enter);
    assert_eq!(rt.state.project.track(&id).name, "音声");
    assert_eq!(rt.state.rename.text, "音声");
}

#[test]
fn timeline_divider_drag_resizes_timeline_and_clamps() {
    let mut rt = runtime(Editor::new());
    rt.frame(0.);
    let initial = rt.state.timeline_height;
    let (dx, dy) = rt.find("timeline-divider").unwrap();
    // Drag upward by 80 pt to expand the timeline.
    rt.pointer_down(dx, dy);
    rt.pointer_move(dx, dy - 80.);
    rt.pointer_up(dx, dy - 80.);
    rt.frame(0.02);
    assert!((rt.state.timeline_height - (initial + 80.)).abs() < 1.);
    // Drag far downward to verify lower clamp.
    let (dx, dy) = rt.find("timeline-divider").unwrap();
    rt.pointer_down(dx, dy);
    rt.pointer_move(dx, dy + 600.);
    rt.pointer_up(dx, dy + 600.);
    rt.frame(0.04);
    assert_eq!(rt.state.timeline_height, crate::MIN_TIMELINE_HEIGHT);
}

#[test]
fn rebound_sections_retain_motion_even_at_repeated_impacts() {
    use crate::{easing::Easing, Transform};
    for easing in [
        Easing::OVERSHOOT,
        Easing::Spring,
        Easing::Bounce,
        Easing::Bezier([0.2, -0.5, 0.8, 1.6]),
    ] {
        let mut o = pair().project.tracks[0].objects[0].clone();
        o.set_keyframe(0, Transform::default());
        o.set_keyframe(
            22,
            Transform {
                x: 100.,
                scale_x: 0.,
                opacity: 0.,
                ..Default::default()
            },
        );
        o.keyframes[0].easing = easing;
        let old = o.clone();
        // Frames 8 and 16 are consecutive contacts for Bounce.
        for f in [8, 16, 4] {
            o.set_keyframe(f, o.transform_at(f));
        }
        let data = serde_json::to_string(&o).unwrap();
        let mut loaded: crate::Object = serde_json::from_str(&data).unwrap();
        for f in 0..=22 {
            let t = loaded.transform_at(f);
            let expected = old.transform_at(f);
            assert!((t.x - expected.x).abs() < 1e-9);
            assert!((t.opacity - expected.opacity).abs() < 1e-9);
            assert!(t.scale_x >= 0. && (0.0..=1.0).contains(&t.opacity));
        }
        for i in [3, 2, 1] {
            loaded.remove_keyframe(i);
        }
        assert_eq!(loaded.keyframes, old.keyframes);
    }
}

#[test]
fn rebound_presets_and_vertical_handle_limits() {
    use crate::{easing::Easing, Transform};
    let mut s = pair();
    let o = &mut s.project.tracks[0].objects[0];
    let id = o.id.clone();
    o.set_keyframe(0, Transform::default());
    o.set_keyframe(
        20,
        Transform {
            x: 100.,
            rotation: 90.,
            scale_y: 0.,
            opacity: 0.,
            ..Default::default()
        },
    );
    s.select([id].into());
    s.timeline.set_playhead(4);
    s.open_inspector();
    let mut rt = runtime(s);
    rt.click("add-effect-trigger");
    rt.frame(0.005);
    rt.click("add-effect-option-easing");
    rt.frame(0.01);
    rt.click("easing-preset-trigger");
    rt.frame(0.015);
    rt.click("easing-preset-option-ease-spring");
    rt.frame(0.02);
    let t = rt.state.project.tracks[0].objects[0].transform_at(4);
    assert!(t.x > 130. && t.rotation > 90.);
    assert_eq!((t.scale_y, t.opacity), (0., 0.));
    assert!(Easing::Spring.progress(0.4) < 1. && Easing::Spring.progress(0.6) > 1.);
    rt.click("easing-preset-trigger");
    rt.frame(0.025);
    rt.click("easing-preset-option-ease-bounce");
    rt.frame(0.03);
    assert_eq!(rt.state.easing_segment().unwrap().easing, Easing::Bounce);
    assert_eq!(Easing::Bounce.progress(4. / 11.), 1.);
    assert_eq!(Easing::Bounce.progress(6. / 11.), 0.75);
    assert_eq!(Easing::Bounce.progress(9. / 11.), 0.9375);
    rt.click("easing-preset-trigger");
    rt.frame(0.035);
    rt.click("easing-preset-option-ease-overshoot");
    rt.frame(0.04);
    assert_eq!(rt.state.easing_segment().unwrap().easing, Easing::OVERSHOOT);
    assert!(Easing::OVERSHOOT.progress(0.6) > 1.);
    let [left, top, w, h] = rt.presented("bezier-curve").unwrap().0;
    let (x, y) = (
        left + 12. + (w - 24.) * 0.25,
        top + 12. + (h - 24.) * 0.7 / 2.2,
    );
    rt.pointer_down(x, y);
    rt.pointer_move(x, y + 180.);
    rt.pointer_up(x, y + 180.);
    rt.frame(0.05);
    let custom = rt.state.easing_segment().unwrap().easing;
    assert_eq!(custom, Easing::Bezier([0.25, -0.6, 0.35, 1.5]));
    assert!(custom.progress(0.05) < 0.);
    for curve in [custom, Easing::Spring, Easing::Bounce, Easing::OVERSHOOT] {
        assert_eq!(curve.progress(0.), 0.);
        assert_eq!(curve.progress(1.), 1.);
    }
    assert!(!Easing::Bezier([0.1, 0., 0.3, 1.61]).valid());
}

#[test]
fn easing_effect_bypass_and_removal_keep_transform_poses() {
    use crate::{easing::Easing, project::EASING, EffectEdit};
    let mut s = pair();
    let obj = &mut s.project.tracks[0].objects[0];
    let id = obj.id.clone();
    obj.set_keyframe(0, crate::Transform::default());
    obj.set_keyframe(
        20,
        crate::Transform {
            x: 100.,
            ..Default::default()
        },
    );
    s.select([id].into());
    s.timeline.set_playhead(10);
    s.open_inspector();
    s.edit_effect(EASING, EffectEdit::Add);
    s.set_easing(Easing::IN);
    let eased = s.project.tracks[0].objects[0].transform_at(10);
    assert!(eased.x < 50.);
    s.edit_effect(EASING, EffectEdit::Toggle);
    assert_eq!(s.project.tracks[0].objects[0].transform_at(10).x, 50.);
    s.edit_effect(EASING, EffectEdit::Toggle);
    assert_eq!(s.project.tracks[0].objects[0].transform_at(10), eased);
    s.edit_effect(EASING, EffectEdit::Remove);
    let obj = &s.project.tracks[0].objects[0];
    assert_eq!(obj.keyframes.len(), 3);
    assert_eq!(obj.transform_at(10).x, 50.);
    assert!(!obj.has_curves());
    s.command(crate::editing::Action::Undo);
    assert_eq!(s.project.tracks[0].objects[0].transform_at(10), eased);
}

#[test]
fn ordinary_effects_add_drag_undo_and_bypass() {
    use crate::visual::{COLOR, LUT, WARP};
    let mut s = pair();
    let id = s.project.tracks[0].objects[0].id.clone();
    s.select([id].into());
    s.open_inspector();
    let mut rt = runtime(s);
    rt.click("add-effect-trigger");
    rt.frame(0.01);
    assert!(rt.find("add-effect-option-blink").is_none());
    for key in ["color", "lut", "warp"] {
        assert!(rt.find(&format!("add-effect-option-{key}")).is_some());
    }
    rt.click("add-effect-option-color");
    rt.frame(0.02);
    let before = rt.state.project.clone();
    let [x, y, w, ..] = rt.presented("hue").unwrap().0;
    rt.pointer_down(x + 10., y + 8.);
    rt.pointer_move(x + w * 0.75, y + 8.);
    rt.pointer_up(x + w * 0.75, y + 8.);
    rt.frame(0.03);
    assert_eq!(
        rt.state.inspector_layer_style().visual.color.unwrap()[0],
        std::f32::consts::FRAC_PI_2
    );
    rt.state.command(Undo);
    assert_eq!(rt.state.project, before);
    rt.state.command(Redo);
    rt.frame(0.04);
    rt.click("color-toggle");
    rt.frame(0.05);
    assert!(rt.state.inspector_layer_style().visual.color.is_none());
    rt.click("add-effect-trigger");
    rt.frame(0.06);
    rt.click("add-effect-option-lut");
    rt.frame(0.07);
    rt.click("lut-look-trigger");
    rt.frame(0.08);
    rt.click("lut-look-option-Mono");
    rt.frame(0.09);
    assert_eq!(
        rt.state.inspector_layer_style().visual.lut.unwrap().name,
        "Mono"
    );
    rt.click("add-effect-trigger");
    rt.frame(0.10);
    rt.click("add-effect-option-warp");
    rt.frame(0.11);
    assert!(rt.find("twist").is_some());
    let obj = &rt.state.project.tracks[0].objects[0];
    assert_eq!(
        obj.effects
            .iter()
            .map(|e| e.kind.as_str())
            .collect::<Vec<_>>(),
        [COLOR, LUT, WARP]
    );
}

#[test]
fn drag_keyframe_previews_clamps_cancels_and_undoes() {
    let mut s = pair();
    s.timeline.set_px_per_frame(12.);
    s.timeline.set_scroll_frame(0.);
    s.timeline.set_snap_enabled(false);
    let o = &mut s.project.tracks[1].objects[0];
    for at in [4, 7, 12, 27] {
        o.set_keyframe(at, crate::Transform::default());
    }
    let mut rt = runtime(s);
    let [left, top, ..] = rt.presented("edit-lanes").unwrap().0;
    let x = left + rt.state.timeline.frame_to_x(7.);
    let y = top + crate::LANE_HEIGHT + 12.;
    let before = rt.state.project.clone();
    rt.pointer_down(x, y);
    rt.pointer_move(x + 48., y - 20.);
    rt.frame(0.01);
    assert!(rt.state.edit.preview.is_some());
    assert_eq!(rt.state.project, before);
    rt.cancel_pointer();
    rt.frame(0.02);
    assert!(rt.state.edit.preview.is_none());
    let stem_y = top + 2. * crate::LANE_HEIGHT - 10.;
    rt.pointer_down(x, stem_y);
    rt.pointer_move(x + 120., stem_y);
    rt.pointer_up(x + 120., stem_y);
    rt.frame(0.04);
    let mut after = before.clone();
    after.tracks[1].objects[0].keyframes[1].frame = 7;
    assert_eq!(rt.state.project, after);
    rt.state.command(Undo);
    assert_eq!(rt.state.project, before);
    rt.state.project.tracks[1].locked = true;
    rt.pointer_down(x, y);
    rt.pointer_move(x + 48., y);
    rt.pointer_up(x + 48., y);
    rt.frame(0.06);
    assert_eq!(rt.state.project.tracks[1].objects, before.tracks[1].objects);
}

#[test]
fn drag_layer_key_independently_of_transform() {
    let mut s = pair();
    s.timeline.set_px_per_frame(12.);
    s.timeline.set_scroll_frame(0.);
    s.timeline.set_snap_enabled(false);
    let o = &mut s.project.tracks[0].objects[0];
    o.set_keyframe(6, crate::Transform::default());
    let ObjectKind::Video(p) = &o.kind else {
        panic!()
    };
    o.kind = ObjectKind::Psd {
        source: p.source,
        psd_toolkit_rules: true,
        layer_overrides: Default::default(),
        layer_keys: vec![crate::project::LayerKey {
            frame: 6,
            overrides: [("eye".into(), false)].into(),
        }],
    };
    let mut rt = runtime(s);
    let [left, top, ..] = rt.presented("edit-lanes").unwrap().0;
    let x = left + rt.state.timeline.frame_to_x(6.);
    let y = top + crate::LANE_HEIGHT - 4.;
    let mut after = rt.state.project.clone();
    rt.pointer_down(x, y);
    rt.pointer_move(x + 300., y);
    rt.pointer_up(x + 300., y);
    rt.frame(0.02);
    let ObjectKind::Psd { layer_keys, .. } = &mut after.tracks[0].objects[0].kind else {
        panic!()
    };
    layer_keys[0].frame = 23;
    assert_eq!(rt.state.project, after);
}

#[test]
fn lane_resize_cursor_follows_editable_handles() {
    use rune::Cursor;
    let mut s = pair();
    s.timeline.set_px_per_frame(12.);
    s.timeline.set_scroll_frame(0.);
    let o = &mut s.project.tracks[0].objects[0];
    o.set_keyframe(6, crate::Transform::default());
    let mut rt = runtime(s);
    let [left, top, ..] = rt.presented("edit-lanes").unwrap().0;
    let x = left + rt.state.timeline.frame_to_x(6.);
    let end = left + rt.state.timeline.frame_to_x(24.);
    let y = top + crate::LANE_HEIGHT * 0.5;
    let mut time = 0.;
    let mut check = |rt: &mut Runtime<Editor>, x, y, expected| {
        rt.pointer_move(x, y);
        time += 0.02;
        rt.frame(time);
        assert_eq!(rt.cursor(), expected, "at {x}, {y}");
    };
    check(&mut rt, x + 5., y, Cursor::Default);
    check(&mut rt, x, top + 4., Cursor::Default);
    check(&mut rt, x + 2., y, Cursor::ResizeEw);
    check(&mut rt, x, top + 26., Cursor::ResizeEw);
    check(&mut rt, x, top + 33., Cursor::Default);
    check(&mut rt, left + 2., y, Cursor::ResizeEw);
    check(&mut rt, end - 2., y, Cursor::ResizeEw);
    check(&mut rt, end + 16., y, Cursor::Default);
    rt.state.project.tracks[1].locked = true;
    check(&mut rt, left + 2., y, Cursor::Default);
    check(&mut rt, x, top + 10., Cursor::ResizeEw);
    rt.state.project.tracks[0].locked = true;
    check(&mut rt, x + 1., top + 10., Cursor::Default);
}

#[test]
fn selection_targets_nearest_visible_key_including_endpoints() {
    let mut s = pair();
    let o = &mut s.project.tracks[1].objects[0];
    let id = o.id.clone();
    for at in [4, 6, 16, 20, 27, 28] {
        o.set_keyframe(
            at,
            crate::Transform {
                x: at as f64,
                ..Default::default()
            },
        );
    }
    for (at, target) in [
        (3, None),
        (4, Some(4)),
        (5, Some(6)),
        (6, Some(6)),
        (7, Some(6)),
        (11, Some(16)),
        (15, Some(16)),
        (17, Some(16)),
        (21, Some(20)),
        (25, Some(27)),
        (27, Some(27)),
        (28, None),
    ] {
        assert_eq!(o.selected_key_at(at), target);
    }
    s.select([id.clone()].into());
    s.timeline.set_playhead(7);
    let before = s.project.clone();
    s.mutate_layer_transform(true, |t, _| t.y = 42.);
    let mut expected = before.clone();
    expected.tracks[1].objects[0].keyframes[1].transform.y = 42.;
    assert_eq!(s.project, expected);
    s.command(Undo);
    assert_eq!(s.project, before);
    let w = s.project.settings.width as f32;
    let h = s.project.settings.height as f32;
    let (_, _, _, _, (x, y)) = s.viewer_transform_geometry(w, h).unwrap();
    let mut tx = rune::Tx::default();
    s.viewer_drag_at(w, h, rune::Phase::Down, x as f32, y as f32, &mut tx);
    s.viewer_drag_at(w, h, rune::Phase::Up, x as f32 + 12., y as f32, &mut tx);
    let keys = &s.project.tracks[1].objects[0].keyframes;
    assert_eq!(keys[1].transform.x, 18.);
    s.command(Undo);
    assert_eq!(s.project, before);
    s.context_menu = Some((0., 0., Some(id)));
    s.change_keyframe(false);
    let o = &s.project.tracks[1].objects[0];
    assert_eq!(o.keyframes.len(), 5);
    assert_eq!(o.keyframes[1].frame, 12);
    assert_eq!(s.timeline.playhead(), 7);
}

#[test]
fn implicit_endpoints_are_editable_pinned_and_coincide_on_one_frame() {
    let mut s = pair();
    let o = &mut s.project.tracks[1].objects[0];
    assert_eq!(o.selected_key_at(8), Some(4));
    assert_eq!(o.selected_key_at(22), Some(27));
    let id = o.id.clone();
    s.select([id.clone()].into());
    s.timeline.set_playhead(22);
    let before = s.project.clone();
    s.mutate_layer_transform(true, |t, _| t.x = 230.);
    let o = &s.project.tracks[1].objects[0];
    assert_eq!(o.keyframes.len(), 2);
    assert_eq!(o.transform_at(4).x, 0.);
    assert_eq!(o.transform_at(27).x, 230.);
    assert!((o.transform_at(14).x - 100.).abs() < 0.001);
    for at in [4, 27] {
        s.timeline.set_playhead(at);
        let status = s.keyframe_status(&id).unwrap();
        assert!(status.exact && status.removable.is_none());
    }
    s.command(Undo);
    assert_eq!(s.project, before);
    let o = &mut s.project.tracks[1].objects[0];
    o.duration = 1;
    o.ensure_endpoints();
    assert_eq!(o.keyframes.len(), 1);
    assert_eq!(o.selected_key_at(4), Some(4));
}

#[test]
fn blend_selector_and_optional_mask_preserve_each_other() {
    use crate::compositor::{BlendMode, MaskShape, MASK_EFFECT};
    let mut s = pair();
    let id = s.project.tracks[0].objects[0].id.clone();
    s.select([id].into());
    s.timeline.set_playhead(1);
    s.open_inspector();
    let mut rt = runtime(s);
    assert!(rt.find("section-mask").is_none());
    let (x, y) = rt.find("slider-width").unwrap();
    rt.wheel_event(rune::WheelEvent::new(0., -120.).at(x, y));
    rt.frame(0.005);
    rt.click("blend-mode-trigger");
    rt.frame(0.01);
    for mode in BlendMode::ALL {
        assert!(rt
            .find(&format!("blend-mode-option-{}", mode.as_str()))
            .is_some());
    }
    rt.click("blend-mode-option-multiply");
    rt.frame(0.02);
    assert_eq!(rt.state.inspector_layer_style().blend, BlendMode::Multiply);
    rt.click("add-effect-trigger");
    rt.frame(0.03);
    rt.click("add-effect-option-mask");
    rt.frame(0.04);
    assert!(rt.find("mask-panel").is_some());
    assert_eq!(
        rt.state.inspector_layer_style().mask.shape,
        MaskShape::Rectangle
    );
    rt.click("mask-ellipse");
    rt.frame(0.05);
    rt.click("mask-invert");
    rt.frame(0.06);
    let [x, y, w, ..] = rt.presented("slider-mask-feather").unwrap().0;
    rt.pointer_down(x + 1., y + 8.);
    rt.pointer_move(x + w * 0.5, y + 8.);
    rt.pointer_up(x + w * 0.5, y + 8.);
    rt.frame(0.065);
    let mask = rt.state.inspector_layer_style().mask;
    assert_eq!(mask.feather, 100.);
    assert_eq!(mask.shape, MaskShape::Ellipse);
    assert!(mask.invert);
    rt.click("mask-toggle");
    rt.frame(0.07);
    assert!(!rt.state.inspector_layer_style().mask.is_active());
    let stored = |s: &Editor| {
        s.project.tracks[0].objects[0]
            .effects
            .iter()
            .find(|e| e.kind == MASK_EFFECT)
            .cloned()
    };
    let off = stored(&rt.state).unwrap();
    assert!(!off.enabled);
    let saved = serde_json::to_value(&rt.state.project).unwrap();
    let loaded = crate::storage::parse_project_value(saved).unwrap();
    assert!(loaded.tracks[0].objects[0].effects.contains(&off));
    rt.state.mutate_blend(|s| s.blend = BlendMode::Screen);
    assert_eq!(stored(&rt.state).as_ref(), Some(&off));
    rt.state.reset_inspector();
    assert_eq!(stored(&rt.state).as_ref(), Some(&off));
    rt.click("mask-toggle");
    rt.frame(0.08);
    assert_eq!(rt.state.inspector_layer_style().mask, mask);
    rt.click("mask-remove");
    rt.frame(0.09);
    assert!(stored(&rt.state).is_none());
    rt.state.command(Undo);
    assert_eq!(rt.state.inspector_layer_style().mask, mask);
    rt.state.command(Redo);
    assert!(stored(&rt.state).is_none());
}
