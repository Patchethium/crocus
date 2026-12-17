use crate::{
    audio::AudioMix,
    compositor::{FitMode, MaskShape},
    editing::Action,
    media::MediaKind,
    project::{BLINK, EASING},
    psd,
    visual::{self, COLOR, LUT, WARP},
    Editor, EffectEdit, Panel, PendingIntent, Section, SliderParam,
};
use rune::{
    canvas, col, el, icon, row, text, Color, Cursor, Cx, El, LineCap, PointerPress, Shape,
    SurfaceFit, TextStyle,
};
use rune::{text_input, FileDialogOptions, ScrollSpec, TextEdit, Tx};
use rune_kit_core::{
    format_timecode, glyphs, Kit, Select, SelectAppearance, SelectOption, Timeline,
};

fn placement_review(s: &Editor, next: &crate::editing::Snapshot, w: f32, h: f32) -> El {
    let column = |after: bool| {
        let color = if after { 0x83ebc7 } else { 0xb0b2c2 };
        let mut list = col()
            .key(if after { "after" } else { "before" })
            .w((w - 68.) / 2.)
            .h(h - 72.)
            .gap(5.)
            .scroll(ScrollSpec::default());
        let empty = crate::Track::default();
        for (index, new) in next.tracks.iter().enumerate() {
            let old = s.project.tracks.get(index).unwrap_or(&empty);
            let (track, other) = if after { (new, old) } else { (old, new) };
            let mut changed = track
                .objects
                .iter()
                .filter(|o| !other.objects.contains(o))
                .collect::<Vec<_>>();
            if changed.is_empty() {
                continue;
            }
            changed.sort_by_key(|o| o.start);
            list = list.child(label(short(&track.name, 32), 13., 600., 0xc8c9d9));
            for o in changed {
                let name = match &o.kind {
                    crate::ObjectKind::Video(p) | crate::ObjectKind::Audio(p) => {
                        s.source_name(p.source)
                    }
                    crate::ObjectKind::Image { source } | crate::ObjectKind::Psd { source, .. } => {
                        s.source_name(*source)
                    }
                    _ => o.id.clone(),
                };
                list = list.child(
                    row()
                        .w_full()
                        .px(10.)
                        .h(34.)
                        .items_center()
                        .radius(5.)
                        .fill(Color::srgb(0x23252f))
                        .child(label(
                            short(&name, if w < 950. { 17 } else { 30 }),
                            12.,
                            500.,
                            0xe6e6ef,
                        ))
                        .child(el().grow(1.))
                        .child(label(
                            format!("{} – {} f", o.start, o.end() - 1),
                            12.,
                            600.,
                            color,
                        )),
                );
            }
        }
        col()
            .gap(12.)
            .child(label(
                if after { "After" } else { "Before" },
                15.,
                600.,
                color,
            ))
            .child(list)
    };
    row()
        .key("review-ranges")
        .size(w, h)
        .px(24.)
        .gap(20.)
        .items_center()
        .fill(Color::srgb(0x14151e))
        .child(column(false))
        .child(column(true))
}

fn edit_menu_row(
    s: &Editor,
    key: &'static str,
    title: &'static str,
    shortcut: &'static str,
    action: Action,
) -> El {
    command_row(
        key,
        title,
        shortcut,
        s.available(action) && s.edit.pending.is_none(),
        move |s| s.command(action),
    )
}

fn command_row(
    key: &'static str,
    title: &'static str,
    shortcut: &'static str,
    enabled: bool,
    run: impl Fn(&mut Editor) + 'static,
) -> El {
    let item = row()
        .key(key)
        .label(title)
        .role("menuitem")
        .disabled(!enabled)
        .focusable(enabled)
        .w(228.)
        .h(28.)
        .px(10.)
        .radius(5.)
        .items_center()
        .fill(Color::srgb(0x232430))
        .child(label(
            title,
            12.,
            500.,
            if enabled { 0xeeeeff } else { 0x707286 },
        ))
        .child(el().grow(1.))
        .child(label(
            shortcut,
            11.,
            500.,
            if enabled { 0x989aae } else { 0x5a5c6c },
        ));
    if enabled {
        item.hover(Color::srgb(0x3a3654))
            .on_press(move |s: &mut Editor, tx: &mut Tx| {
                tx.instant();
                run(s);
            })
    } else {
        item
    }
}
fn menu_separator(w: f32) -> El {
    el().w(w).h(1.).my(3.).fill(Color::srgb(0x383a4a))
}
fn menu_position(px: f32, py: f32, menu_w: f32, menu_h: f32, w: f32, h: f32) -> (f32, f32) {
    const MARGIN: f32 = 8.;
    let max_x = (w - menu_w - MARGIN).max(MARGIN);
    let x = px.clamp(MARGIN, max_x);
    let y = if py + menu_h <= h - MARGIN {
        py
    } else if py - menu_h >= MARGIN {
        py - menu_h
    } else {
        (h - menu_h - MARGIN).max(MARGIN)
    };
    (x, y)
}
fn timeline_menu(s: &Editor, w: f32, h: f32) -> El {
    use Action::*;
    const MENU_W: f32 = 240.;
    let (px, py, target) = s.context_menu.as_ref().unwrap();
    let keys = target.as_ref().and_then(|id| s.keyframe_status(id));
    let psd = target
        .as_ref()
        .and_then(|id| s.psd_info(id))
        .filter(|i| !i.doc.nodes.is_empty());
    let height = if psd.is_some() {
        739.
    } else if keys.is_some() {
        681.
    } else {
        586.
    };
    let (x, y) = menu_position(*px, *py, MENU_W, height, w, h);
    let mut menu = col()
        .key("edit-menu")
        .label("Edit")
        .role("menu")
        .absolute(x, y)
        .w(MENU_W)
        .px(6.)
        .py(6.)
        .gap(1.)
        .radius(8.)
        .fill(Color::srgb(0x232430))
        .border(1., Color::srgb(0x44465a))
        .on_press(|_: &mut Editor| {});
    if let Some(keys) = keys {
        let editable = keys.editable;
        if let Some(info) = psd {
            menu = menu
                .child(command_row(
                    "psd-context-key",
                    if info.keyed {
                        "Delete layer keyframe"
                    } else {
                        "Add layer keyframe"
                    },
                    "",
                    editable && info.unlocked,
                    Editor::context_psd_key,
                ))
                .child(command_row(
                    "psd-blink",
                    if info.blink.is_some() {
                        "Edit blink…"
                    } else {
                        "Add blink…"
                    },
                    "",
                    info.unlocked,
                    |s| s.context_effect(BLINK),
                ));
        }
        menu = menu
            .child(command_row(
                "add-keyframe",
                "Add keyframe",
                "",
                editable && !keys.exact,
                |s| s.change_keyframe(true),
            ))
            .child(command_row(
                "delete-keyframe",
                "Delete keyframe",
                "",
                editable && keys.removable.is_some(),
                |s| s.change_keyframe(false),
            ))
            .child(command_row(
                "edit-easing",
                if target
                    .as_ref()
                    .and_then(|id| s.effect_target(id))
                    .is_some_and(|(obj, _)| {
                        obj.has_curves() || obj.effects.iter().any(|e| e.kind == EASING)
                    })
                {
                    "Edit easing…"
                } else {
                    "Add easing…"
                },
                "",
                target
                    .as_ref()
                    .and_then(|id| s.effect_target(id))
                    .is_some_and(|(_, ok)| ok),
                |s| s.context_effect(EASING),
            ))
            .child(menu_separator(228.));
    }
    let menu = menu
        .child(edit_menu_row(s, "undo", "Undo", "Ctrl Z", Undo))
        .child(edit_menu_row(s, "redo", "Redo", "Ctrl Shift Z", Redo))
        .child(edit_menu_row(s, "all", "Select all", "Ctrl A", All))
        .child(edit_menu_row(s, "clear", "Clear", "Esc", Clear))
        .child(menu_separator(228.))
        .child(edit_menu_row(s, "cut", "Cut", "Ctrl X", Cut))
        .child(edit_menu_row(s, "copy", "Copy", "Ctrl C", Copy))
        .child(edit_menu_row(s, "paste", "Paste", "Ctrl V", Paste))
        .child(edit_menu_row(
            s,
            "duplicate",
            "Duplicate",
            "Ctrl D",
            Duplicate,
        ))
        .child(menu_separator(228.))
        .child(edit_menu_row(s, "split", "Split", "X", Split))
        .child(edit_menu_row(s, "delete", "Delete", "Del", Delete))
        .child(edit_menu_row(
            s,
            "ripple",
            "Ripple delete",
            "Shift Del",
            Ripple,
        ))
        .child(edit_menu_row(s, "group", "Group", "Ctrl G", Group))
        .child(edit_menu_row(
            s,
            "ungroup",
            "Ungroup",
            "Ctrl Shift G",
            Ungroup,
        ))
        .child(menu_separator(228.))
        .child(edit_menu_row(s, "trim-start", "Trim start", "[", TrimStart))
        .child(edit_menu_row(s, "trim-end", "Trim end", "]", TrimEnd))
        .child(edit_menu_row(s, "marker", "Toggle marker", "M", Marker))
        .child(edit_menu_row(
            s,
            "mode",
            match s.edit.mode {
                crate::editing::Mode::Protect => "Mode: Protect",
                crate::editing::Mode::Insert => "Mode: Insert",
                crate::editing::Mode::Overwrite => "Mode: Overwrite",
            },
            "P",
            Mode,
        ))
        .child(edit_menu_row(
            s,
            "link",
            if s.edit.independent {
                "Link edits"
            } else {
                "Independent edits"
            },
            "L",
            Independent,
        ));
    el().absolute(0., 0.)
        .size(w, h)
        .child(
            el().key("edit-menu-backdrop")
                .absolute(0., 0.)
                .size(w, h)
                .on_press(|s: &mut Editor| s.context_menu = None)
                .on_secondary_press(|s: &mut Editor, _: PointerPress, _: &mut Tx| {
                    s.context_menu = None
                }),
        )
        .child(menu)
}
fn track_name_editor(s: &Editor, id: &str) -> Option<El> {
    if s.rename_target.as_deref() != Some(id) {
        return None;
    }
    Some(
        field("inline-track-name", &s.inline_name, |s| &mut s.inline_name)
            .label("Track name")
            .w(174.)
            .h(26.)
            .border(1., Color::srgb(0xbca9ff))
            .select_all_on_focus(true)
            .on_submit(|s: &mut Editor, tx| {
                s.finish_rename();
                tx.blur();
            })
            .on_escape(|s: &mut Editor, tx| {
                s.rename_target = None;
                tx.blur();
            })
            .on_focus_change(|s: &mut Editor, focused, _| {
                if !focused {
                    s.finish_rename();
                }
            }),
    )
}

fn track_rows(s: &Editor, w: f32, lanes_h: f32) -> El {
    let height = crate::LANE_HEIGHT;
    let ruler_h = crate::RULER_HEIGHT;
    let offset = s.timeline.scroll_y();
    let start = (offset / height).floor() as usize;
    let visible = (lanes_h / height).ceil() as usize + 1;
    let mut headers = el()
        .key("track-scroll")
        .absolute(0., ruler_h)
        .size(190., lanes_h)
        .clip_soft(0.)
        .on_wheel(Editor::lane_wheel);
    let mut lines = Shape::new();
    for index in start..start + visible {
        let top = index as f32 * height - offset;
        if top >= lanes_h {
            break;
        }
        if let Some(track) = s.project.tracks.get(index) {
            let id = track.id.clone();
            let header = if let Some(input) = track_name_editor(s, &id) {
                el().center().fill(Color::srgb(0x1a1b24)).child(input)
            } else {
                let rename_id = id.clone();
                let menu_id = id.clone();
                let mut status = row().gap(4.).items_center();
                if track.locked {
                    status = status.child(
                        icon(&glyphs::LOCK, 13.)
                            .key(format!("locked-{id}"))
                            .label("Locked")
                            .help("Locked")
                            .color(Color::srgb(0xbfb5e8)),
                    );
                }
                if track.hidden {
                    status = status.child(
                        icon(&glyphs::EYE_OFF, 13.)
                            .key(format!("hidden-{id}"))
                            .label("Hidden")
                            .help("Hidden")
                            .color(Color::srgb(0xa9aab9)),
                    );
                }
                let active = s.track == id;
                let mut hdr = row()
                    .key(format!("rename-header-{id}"))
                    .label(format!("Rename {}", track.name))
                    .size(189., height)
                    .px(10.)
                    .gap(6.)
                    .items_center()
                    .fill(Color::srgb(if active { 0x22232f } else { 0x191a21 }))
                    .on_double_press(move |s: &mut Editor, tx: &mut Tx| {
                        s.begin_rename(&rename_id, tx)
                    })
                    .on_secondary_press(move |s: &mut Editor, press: PointerPress, tx: &mut Tx| {
                        tx.instant();
                        s.pause();
                        s.project_menu = false;
                        s.context_menu = None;
                        s.select_track(menu_id.clone());
                        s.track_menu = Some((press.x, press.y));
                    })
                    .child(
                        text(track.name.clone())
                            .font(
                                TextStyle::new(12., if active { 600. } else { 500. })
                                    .features("'tnum' 1"),
                            )
                            .color(Color::srgb(if track.locked {
                                0x8f91a3
                            } else if active {
                                0xf0edff
                            } else {
                                0xe6e6ef
                            }))
                            .grow(1.)
                            .min_w(0.)
                            .truncate(),
                    )
                    .child(status);
                if active {
                    hdr = hdr.border_sides([0., 0., 0., 3.], Color::srgb(0xbaa8ff));
                }
                hdr
            };
            headers = headers.child(header.absolute(0., top).size(189., height));
            continue;
        }
        headers = headers.child(
            row()
                .key(format!("empty-lane-{index}"))
                .absolute(0., top)
                .size(189., height)
                .items_center()
                .px(10.)
                .fill(Color::srgb(0x16171f))
                .border_sides([0., 0., 1., 0.], Color::srgb(0x262733))
                .child(label(format!("Track {}", index + 1), 12., 400., 0x5c5e72)),
        );
        lines = lines.rect([0., top, w - 190., 1.], Color::srgb(0x30303d));
    }
    el().absolute(0., 0.)
        .size(w, ruler_h + lanes_h)
        .child(headers)
        .child(
            el().absolute(190., ruler_h)
                .size(w - 190., lanes_h)
                .clip_soft(0.)
                .child(canvas(lines).size(w - 190., lanes_h)),
        )
}
fn corner_btn(key: &'static str, title: &'static str, active: bool, action: fn(&mut Editor)) -> El {
    el().key(key)
        .label(title)
        .role("button")
        .focusable(true)
        .h(22.)
        .px(7.)
        .radius(4.)
        .fill(Color::srgb(if active { 0x3b3454 } else { 0x242530 }))
        .hover(Color::srgb(if active { 0x4b426b } else { 0x363848 }))
        .center()
        .on_press(move |s: &mut Editor, tx: &mut Tx| {
            tx.instant();
            action(s)
        })
        .child(label(
            title,
            11.,
            500.,
            if active { 0xeee9ff } else { 0xd0d1de },
        ))
}
fn timeline_corner(s: &Editor) -> El {
    let snap = s.timeline.snap_config().enabled;
    row()
        .key("timeline-corner")
        .absolute(0., 0.)
        .size(190., crate::RULER_HEIGHT)
        .px(6.)
        .gap(4.)
        .items_center()
        .fill(Color::srgb(0x16171f))
        .border_sides([0., 1., 1., 0.], Color::srgb(0x30303d))
        .child(corner_btn("snap", "Snap", snap, |s| {
            s.timeline
                .set_snap_enabled(!s.timeline.snap_config().enabled)
        }))
        .child(el().grow(1.))
        .child(corner_btn("zoom-out", "−", false, |s| s.zoom(0.5)))
        .child(corner_btn("fit", "Fit", false, |s| s.fit_sequence()))
        .child(corner_btn("zoom-in", "+", false, |s| s.zoom(2.)))
}
fn lanes(s: &Editor, w: f32, lanes_h: f32, kit: &Kit) -> El {
    let cursor = s.lane_cursor();
    el().absolute(190., crate::RULER_HEIGHT)
        .size(w - 190., lanes_h)
        .key("edit-lanes")
        .focusable(true)
        .clip_soft(0.)
        .cursor(cursor)
        .on_pointer_move_local(move |s: &mut Editor, ev, tx| {
            if ev.pressing {
                return;
            }
            s.edit.lane_pointer = Some([ev.x, ev.y]);
            if s.lane_cursor() == cursor {
                tx.live_only();
            } else {
                tx.instant();
            }
        })
        .on_drag(Editor::lane_drag)
        .on_wheel(Editor::lane_wheel)
        .on_magnify(|s: &mut Editor, ev, tx| s.timeline.handle_magnify(ev, tx))
        .child(canvas(s.overlay(kit.alpha(kit.c.text_base, 0.55))).size(w - 190., lanes_h))
}

fn label(value: impl Into<String>, size: f32, weight: f32, color: u32) -> El {
    text(value.into())
        .font(TextStyle::new(size, weight).features("'tnum' 1"))
        .color(Color::srgb(color))
}
fn button(key: &'static str, title: &'static str, action: fn(&mut Editor)) -> El {
    el().key(key)
        .label(title)
        .role("button")
        .focusable(true)
        .h(29.)
        .px(11.)
        .radius(6.)
        .fill(Color::srgb(0x2a2b34))
        .hover(Color::srgb(0x414352))
        .center()
        .on_press(move |s: &mut Editor, tx: &mut Tx| {
            tx.instant();
            action(s)
        })
        .child(label(title, 12., 500., 0xe5e5ee))
}
fn menu_row(
    key: &'static str,
    title: &'static str,
    shortcut: &'static str,
    action: fn(&mut Editor, &mut Tx),
) -> El {
    row()
        .key(key)
        .label(title)
        .role("menuitem")
        .focusable(true)
        .w(212.)
        .h(32.)
        .px(10.)
        .radius(5.)
        .items_center()
        .fill(Color::srgb(0x232430))
        .hover(Color::srgb(0x3a3654))
        .on_press(move |s: &mut Editor, tx: &mut Tx| {
            tx.instant();
            action(s, tx);
        })
        .child(label(title, 12., 500., 0xeeeeff))
        .child(el().grow(1.))
        .child(label(shortcut, 11., 500., 0x989aae))
}
fn project_dropdown(s: &Editor, w: f32, h: f32) -> El {
    let menu = col()
        .key("project-menu")
        .absolute(118., 44.)
        .w(224.)
        .px(6.)
        .py(6.)
        .gap(2.)
        .radius(8.)
        .fill(Color::srgb(0x232430))
        .border(1., Color::srgb(0x44465a))
        .child(menu_row(
            "new-project",
            "New project…",
            "Ctrl+N",
            |s, _| s.request_new(),
        ))
        .child(menu_row("open", "Open…", "Ctrl+O", |s, tx| {
            s.request_open(None, tx)
        }))
        .child(el().w(212.).h(1.).my(3.).fill(Color::srgb(0x383a4a)))
        .child(menu_row(
            "save",
            if s.is_dirty() { "Save •" } else { "Save" },
            "Ctrl+S",
            |s, tx| s.request_save(tx, false, None),
        ))
        .child(menu_row(
            "save-as",
            "Save As…",
            "Ctrl+Shift+S",
            |s, tx| s.request_save(tx, true, None),
        ))
        .child(el().w(212.).h(1.).my(3.).fill(Color::srgb(0x383a4a)))
        .child(menu_row("export", "Export MP4…", "", |s, _| {
            s.show_export()
        }))
        .child(menu_row("import", "Import media…", "", |s, tx| {
            s.project_menu = false;
            crate::open_import_dialog(tx);
        }));
    el().absolute(0., 0.)
        .size(w, h)
        .child(
            el().key("project-menu-backdrop")
                .absolute(0., 48.)
                .size(w, h - 48.)
                .on_press(|s: &mut Editor| s.project_menu = false),
        )
        .child(menu)
}
fn unsaved_prompt_view(s: &Editor, intent: &PendingIntent) -> El {
    let verb = match intent {
        PendingIntent::Close => "closing",
        PendingIntent::Quit => "quitting",
        PendingIntent::Open(_) => "opening another project",
        PendingIntent::New => "creating a new project",
    };
    let save_intent = intent.clone();
    let discard_intent = intent.clone();
    col()
        .key("unsaved-prompt")
        .gap(16.)
        .child(label("Unsaved changes", 20., 600., 0xeeeaff))
        .child(label(
            format!("Save changes to \"{}\" before {verb}?", s.project_title()),
            13.,
            500.,
            0xc4c6d4,
        ))
        .child(
            row()
                .gap(8.)
                .child(
                    el().key("prompt-save")
                        .label("Save")
                        .role("button")
                        .focusable(true)
                        .h(32.)
                        .px(14.)
                        .radius(6.)
                        .fill(Color::srgb(0xbca9ff))
                        .hover(Color::srgb(0xd0c2ff))
                        .center()
                        .on_press(move |s: &mut Editor, tx: &mut Tx| {
                            tx.instant();
                            s.request_save(tx, false, Some(save_intent.clone()));
                        })
                        .child(label("Save", 12., 600., 0x1d1434)),
                )
                .child(
                    el().key("prompt-discard")
                        .label("Discard")
                        .role("button")
                        .focusable(true)
                        .h(32.)
                        .px(14.)
                        .radius(6.)
                        .fill(Color::srgb(0x522933))
                        .hover(Color::srgb(0x6b3441))
                        .center()
                        .on_press(move |s: &mut Editor, tx: &mut Tx| {
                            tx.instant();
                            s.run_intent(discard_intent.clone(), tx);
                        })
                        .child(label("Discard", 12., 500., 0xffd7df)),
                )
                .child(
                    button("prompt-cancel", "Cancel", |s| {
                        s.unsaved_prompt = None;
                    })
                    .h(32.),
                ),
        )
}
fn recovery_view(s: &Editor) -> El {
    let offer = s.recovery_offer.as_ref().unwrap();
    let name = offer
        .data
        .project_path
        .as_ref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Untitled project".into());
    let tracks = offer.data.project.tracks.len();
    let clips: usize = offer
        .data
        .project
        .tracks
        .iter()
        .map(|t| t.objects.len())
        .sum();
    let track_word = if tracks == 1 { "track" } else { "tracks" };
    let clip_word = if clips == 1 { "object" } else { "objects" };
    col()
        .key("recovery-panel")
        .gap(16.)
        .child(label("Recover interrupted session", 20., 600., 0xeeeaff))
        .child(label(
            format!(
                "An autosave for \"{name}\" was found ({tracks} {track_word}, {clips} {clip_word})."
            ),
            13.,
            500.,
            0xc4c6d4,
        ))
        .child(
            row()
                .gap(8.)
                .child(
                    el().key("recover-accept")
                        .label("Recover session")
                        .role("button")
                        .focusable(true)
                        .h(32.)
                        .px(14.)
                        .radius(6.)
                        .fill(Color::srgb(0xbca9ff))
                        .hover(Color::srgb(0xd0c2ff))
                        .center()
                        .on_press(|s: &mut Editor, tx: &mut Tx| {
                            tx.instant();
                            s.accept_recovery();
                        })
                        .child(label("Recover session", 12., 600., 0x1d1434)),
                )
                .child(
                    button("recover-discard", "Discard autosave", |s| {
                        s.discard_recovery();
                    })
                    .h(32.),
                ),
        )
}
fn play(playing: bool) -> El {
    let ink = Color::srgb(0x1a1230);
    let icon = if playing {
        Shape::new()
            .rect([2., 1., 4., 14.], ink)
            .rect([10., 1., 4., 14.], ink)
    } else {
        Shape::new().fill([[3., 1.], [15., 8.], [3., 15.]], ink)
    };
    el().key("play")
        .label(if playing { "Pause" } else { "Play" })
        .role("button")
        .focusable(true)
        .size(38., 34.)
        .center()
        .radius(9.)
        .fill(Color::srgb(0xc1afff))
        .hover(Color::srgb(0xd5cbff))
        .child(canvas(icon).size(16., 16.))
        .on_press(Editor::toggle)
}
fn short(value: &str, n: usize) -> String {
    if value.chars().count() > n {
        format!("{}…", value.chars().take(n - 1).collect::<String>())
    } else {
        value.into()
    }
}
fn field(key: &'static str, value: &TextEdit, get: fn(&mut Editor) -> &mut TextEdit) -> El {
    text_input(value, TextStyle::new(14., 500.))
        .single_line()
        .align_y(rune::Align::Center)
        .key(key)
        .label(key)
        .w(122.)
        .h(32.)
        .px(8.)
        .radius(5.)
        .fill(Color::srgb(0x313443))
        .color(Color::srgb(0xffffff))
        .on_edit(get)
}
fn chain_icon(locked: bool) -> Shape {
    let color = Color::srgb(if locked { 0xf0eaff } else { 0x8d8fa3 });
    let mut s = Shape::new()
        // Top link
        .line([4., 6.], [4., 3.], 1.8, LineCap::Round, color)
        .line([4., 3.], [12., 3.], 1.8, LineCap::Round, color)
        .line([12., 3.], [12., 6.], 1.8, LineCap::Round, color)
        // Bottom link
        .line([4., 12.], [4., 15.], 1.8, LineCap::Round, color)
        .line([4., 15.], [12., 15.], 1.8, LineCap::Round, color)
        .line([12., 15.], [12., 12.], 1.8, LineCap::Round, color);
    if locked {
        s = s.line([8., 5.5], [8., 12.5], 2.0, LineCap::Round, color);
    } else {
        s = s
            .line([8., 4.5], [8., 7.0], 1.8, LineCap::Round, color)
            .line([8., 11.0], [8., 13.5], 1.8, LineCap::Round, color);
    }
    s
}
fn param_slider(key: &'static str, param: SliderParam, norm: f64, width: f32) -> El {
    let clamped = norm.clamp(0.0, 1.0) as f32;
    let fill_w = (clamped * width).max(2.0);
    let thumb_x = (clamped * width - 5.0).clamp(0.0, width - 10.0);
    el().key(key)
        .size(width, 16.)
        .on_drag(move |s: &mut Editor, d, tx| s.slider_drag(param, width, d, tx))
        .child(
            el().absolute(0., 6.)
                .size(width, 4.)
                .radius(2.)
                .fill(Color::srgb(0x313342)),
        )
        .child(
            el().absolute(0., 6.)
                .size(fill_w, 4.)
                .radius(2.)
                .fill(Color::srgb(0xb198ff)),
        )
        .child(
            el().absolute(thumb_x, 3.)
                .size(10., 10.)
                .radius(5.)
                .fill(Color::srgb(0xf2eeff)),
        )
}
fn step_btn(key: &'static str, glyph: &'static str, action: fn(&mut Editor)) -> El {
    el().key(key)
        .label(glyph)
        .role("button")
        .focusable(true)
        .size(26., 28.)
        .radius(4.)
        .fill(Color::srgb(0x2a2c38))
        .hover(Color::srgb(0x3f4254))
        .center()
        .on_press(move |s: &mut Editor, tx: &mut Tx| {
            tx.instant();
            action(s);
        })
        .child(label(glyph, 14., 600., 0xe8e8f2))
}
fn psd_canvas(info: &crate::PsdInspector<'_>, width: f32, height: f32) -> El {
    let ratio = info.doc.width as f32 / info.doc.height.max(1) as f32;
    let hash = psd::config_hash(&info.rendered, info.rules) ^ info.generation;
    el().key("psd-preview")
        .size(width, height)
        .radius(5.)
        .fill(Color::srgb(0x101119))
        .center()
        .child(
            el().key("psd-preview-canvas")
                .size((height * ratio).min(width), (width / ratio).min(height))
                .effect(crate::compositor::PSD_EFFECT_MARK)
                .effect_data([
                    f32::from_bits(hash as u32),
                    f32::from_bits((hash >> 32) as u32),
                    0.,
                    0.,
                ]),
        )
}

fn blink_panel(
    s: &Editor,
    info: &crate::PsdInspector<'_>,
    b: &crate::project::Blink,
    preview: bool,
    overlays: &mut Vec<El>,
) -> El {
    let compatible = info.doc.blink_compatible(b, info.rules);
    let active = compatible && b.enabled && b.poses[0].is_some() && b.poses[4].is_some();
    let status = if !compatible {
        "Check layer paths"
    } else if b.poses[0].is_none() || b.poses[4].is_none() {
        "Set Open and Closed"
    } else if b.enabled {
        "Blink active"
    } else {
        "Blink paused"
    };
    let mut top = row().items_center().gap(10.);
    if preview {
        top = top.child(psd_canvas(info, 88., 54.));
    }
    let mut body = col()
        .key("blink-panel")
        .w(252.)
        .gap(4.)
        .child(top.child(label(
            status,
            12.,
            600.,
            if active { 0x82dec7 } else { 0xd4d2e4 },
        )));
    for (i, (key, title, value)) in [
        (
            "interval",
            "Interval",
            format!("{:.1} s", b.interval_seconds),
        ),
        ("speed", "Speed", format!("{} f / pose", b.speed_frames)),
        ("offset", "Offset", format!("{:+} f", b.offset_frames)),
    ]
    .into_iter()
    .enumerate()
    {
        let step = |delta: i32| {
            el().key(format!(
                "blink-{key}-{}",
                if delta < 0 { "dec" } else { "inc" }
            ))
            .role("button")
            .label(format!(
                "{title} {}",
                if delta > 0 { "increase" } else { "decrease" }
            ))
            .disabled(!info.unlocked)
            .size(26., 23.)
            .radius(5.)
            .fill(Color::srgb(0x292936))
            .hover(Color::srgb(0x484563))
            .center()
            .on_press(move |s: &mut Editor| {
                s.update_blink(|b| match i {
                    0 => {
                        b.interval_seconds =
                            ((b.interval_seconds * 10.).round() + delta as f64) / 10.
                    }
                    1 => b.speed_frames = b.speed_frames.saturating_add_signed(delta),
                    _ => b.offset_frames += delta,
                })
            })
            .child(label(
                if delta < 0 { "−" } else { "+" },
                14.,
                600.,
                0xecebf9,
            ))
        };
        body = body.child(
            row()
                .w(244.)
                .items_center()
                .child(label(title, 12., 500., 0xc8c7d6))
                .child(el().grow(1.))
                .child(step(-1))
                .child(
                    el().w(97.)
                        .center()
                        .child(label(value, 12., 600., 0xeeeeff)),
                )
                .child(step(1)),
        );
    }
    let order = info.doc.display_order();
    for (i, (key, title)) in [
        ("open", "Open"),
        ("mostly-open", "Mostly open"),
        ("half", "Half open"),
        ("mostly-closed", "Mostly closed"),
        ("closed", "Closed"),
    ]
    .into_iter()
    .enumerate()
    {
        let options = std::iter::once(SelectOption::new(
            "",
            if i == 0 || i == 4 {
                "Choose layer"
            } else {
                "Skip"
            },
        ))
        .chain(
            order
                .iter()
                .map(|&idx| &info.doc.nodes[idx])
                .filter(|node| !(info.rules && psd::is_forced_on(&node.name)))
                .map(|node| {
                    SelectOption::new(node.key.clone(), node.key.clone()).disabled(
                        b.poses
                            .iter()
                            .enumerate()
                            .any(|(j, p)| i != j && p.as_ref() == Some(&node.key)),
                    )
                }),
        );
        let selector = Select::options(format!("blink-{key}"), options)
            .label(title)
            .appearance(SelectAppearance::Field)
            .width(149.)
            .menu_width(300.)
            .current_label(
                b.poses[i]
                    .as_deref()
                    .and_then(|path| path.rsplit('/').next()),
            )
            .max_height(220.)
            .disabled(!info.unlocked)
            .current(Some(b.poses[i].as_deref().unwrap_or("")))
            .open_state(&s.blink_pickers[i], move |s: &mut Editor| {
                &mut s.blink_pickers[i]
            })
            .on_toggle(Editor::pause)
            .on_choose(move |s: &mut Editor, id, tx| {
                tx.instant();
                s.update_blink(|b| b.poses[i] = (!id.is_empty()).then(|| id.to_owned()))
            })
            .build(&Kit::neutral(true), overlays);
        body = body.child(
            row()
                .w(244.)
                .items_center()
                .child(label(
                    title,
                    12.,
                    500.,
                    if active
                        && b.poses[i]
                            .as_ref()
                            .is_some_and(|path| info.rendered.get(path) == Some(&true))
                    {
                        0x82dec7
                    } else if i == 0 || i == 4 {
                        0xeeeeff
                    } else {
                        0xaaa9be
                    },
                ))
                .child(el().grow(1.))
                .child(selector),
        );
    }
    body
}

fn visual_panel(
    s: &Editor,
    kind: &'static str,
    e: &crate::project::Effect,
    editable: bool,
    overlays: &mut Vec<El>,
) -> El {
    let mut body = col().key(format!("{kind}-panel")).w(244.).gap(8.);
    if kind == LUT {
        let mut looks: Vec<_> = visual::LOOKS
            .iter()
            .map(|&name| SelectOption::new(name, name))
            .collect();
        if let Some(cube) = &e.cube {
            looks.push(SelectOption::new("Custom", cube.name.clone()))
        }
        let pending = s.lut_job.is_some();
        let selector = Select::options("lut-look", looks)
            .label("LUT preset")
            .appearance(SelectAppearance::Field)
            .width(148.)
            .menu_width(228.)
            .disabled(!editable || pending)
            .current(
                e.params
                    .get("look")
                    .and_then(|v| v.as_str())
                    .or(Some("Warm")),
            )
            .open_state(&s.look_picker, |s: &mut Editor| &mut s.look_picker)
            .on_toggle(Editor::pause)
            .on_choose(|s: &mut Editor, id, tx| {
                tx.instant();
                let Some(name) = visual::LOOKS
                    .into_iter()
                    .chain(["Custom"])
                    .find(|&name| name == id)
                else {
                    return;
                };
                let cube = s
                    .active_inspector_id()
                    .and_then(|id| s.effect_target(&id))
                    .and_then(|(o, _)| o.effects.iter().find(|v| v.kind == LUT))
                    .and_then(|e| e.cube.clone());
                s.edit_effect(LUT, EffectEdit::Look(name, cube))
            })
            .build(&Kit::neutral(true), overlays);
        body = body.child(
            row().gap(6.).items_center().child(selector).child(
                el().key("lut-import")
                    .role("button")
                    .label("Import 3D LUT")
                    .disabled(!editable || pending)
                    .size(90., 28.)
                    .radius(5.)
                    .fill(Color::srgb(0x49406c))
                    .hover(Color::srgb(0x605484))
                    .center()
                    .on_press(|s: &mut Editor, tx: &mut Tx| s.choose_lut(tx))
                    .child(label(
                        if pending {
                            "Loading…"
                        } else {
                            "Import .cube"
                        },
                        12.,
                        500.,
                        0xeeeeff,
                    )),
            ),
        );
    }
    for &p in visual::controls(kind) {
        let v = p.value(e);
        let norm = f64::from(v - p.min) / f64::from(p.max - p.min);
        body = body.child(
            col()
                .gap(3.)
                .child(
                    row()
                        .items_center()
                        .child(label(p.title, 12., 500., 0xe4e5f0))
                        .child(el().grow(1.))
                        .child(label(format!("{v}{}", p.unit), 12., 600., 0xcabaff)),
                )
                .child(
                    param_slider(p.key, SliderParam::Visual(kind, p), norm, 244.)
                        .disabled(!editable),
                ),
        );
    }
    body.child(
        row().child(el().grow(1.)).child(
            el().key(format!("{kind}-reset"))
                .role("button")
                .label("Reset effect")
                .size(55., 24.)
                .radius(5.)
                .fill(Color::srgb(0x292936))
                .hover(Color::srgb(0x484563))
                .center()
                .disabled(!editable || kind == LUT && s.lut_job.is_some())
                .on_press(move |s: &mut Editor| s.edit_effect(kind, EffectEdit::Reset))
                .child(label("Reset", 12., 500., 0xe4e5f0)),
        ),
    )
}

fn easing_panel(s: &Editor, overlays: &mut Vec<El>) -> El {
    use crate::{
        easing::{Easing, Y_MAX, Y_MIN, Y_RANGE},
        editing::CURVE_PAD,
    };
    let mut body = col().key("easing-panel").w(252.).gap(8.);
    let Some(seg) = s.easing_segment() else {
        return body
            .child(label(
                "Easing needs at least two frames.",
                12.,
                500.,
                0xc9cadb,
            ))
            .child(label(
                "Move the playhead inside the clip.",
                12.,
                500.,
                0xc9cadb,
            ));
    };
    let curve = seg.easing;
    let presets = [
        ("ease-linear", "Linear", Easing::LINEAR),
        ("ease-in", "Ease in", Easing::IN),
        ("ease-out", "Ease out", Easing::OUT),
        ("ease-in-out", "In-out", Easing::IN_OUT),
        ("ease-overshoot", "Overshoot", Easing::OVERSHOOT),
        ("ease-spring", "Spring", Easing::Spring),
        ("ease-bounce", "Bounce", Easing::Bounce),
    ];
    let current = presets
        .iter()
        .find(|(_, _, value)| seg.range.is_none() && *value == curve)
        .map(|(id, _, _)| *id);
    let selector = Select::options(
        "easing-preset",
        presets.map(|(id, name, _)| SelectOption::new(id, name)),
    )
    .label("Easing preset")
    .appearance(SelectAppearance::Field)
    .width(244.)
    .match_trigger_width()
    .max_height(240.)
    .disabled(!seg.editable)
    .current(current)
    .current_label(current.is_none().then_some(if seg.range.is_some() {
        "Section"
    } else {
        "Custom"
    }))
    .open_state(&s.easing_picker, |s: &mut Editor| &mut s.easing_picker)
    .on_toggle(Editor::pause)
    .on_choose(move |s: &mut Editor, id, tx| {
        if let Some((_, _, value)) = presets.iter().find(|(key, _, _)| *key == id) {
            tx.instant();
            s.set_easing(*value);
        }
    })
    .build(&Kit::neutral(true), overlays);
    body = body
        .child(label(
            format!("Clip frames {} → {}", seg.first, seg.last),
            12.,
            600.,
            0xe8e8f2,
        ))
        .child(selector);

    let (width, height) = (244., 184.);
    let pt = |[x, y]: [f64; 2]| {
        [
            CURVE_PAD + x as f32 * (width - 2. * CURVE_PAD),
            CURVE_PAD + ((Y_MAX - y) / Y_RANGE) as f32 * (height - 2. * CURVE_PAD),
        ]
    };
    let mut graph = Shape::new();
    let start = pt([0., 0.]);
    let end = pt([1., 1.]);
    let [lo, hi] = seg.range.unwrap_or([0., 1.]);
    let time = lo + (hi - lo) * seg.time;
    let progress = curve.progress(time);
    let play = pt([time, progress]);
    graph = graph.rect(
        [start[0], end[1], end[0] - start[0], start[1] - end[1]],
        Color::srgb(0x1c1e2b),
    );
    for n in 0..=4 {
        let u = n as f64 / 4.;
        graph = graph
            .line(
                pt([u, Y_MIN]),
                pt([u, Y_MAX]),
                1.,
                LineCap::Round,
                Color::srgb(0x303241),
            )
            .line(
                pt([0., u]),
                pt([1., u]),
                1.,
                LineCap::Round,
                Color::srgb(if n == 0 || n == 4 { 0x60657a } else { 0x303241 }),
            );
    }
    let warm = 0xffb75d;
    let cool = 0x64dfce;
    let mut dots = vec![
        (start, 3., 0xcabaff),
        (end, 3., 0xcabaff),
        (play, 4., 0xffffff),
    ];
    let mut info = row().w(width).items_center();
    let handles = match curve {
        Easing::Bezier(points) if seg.range.is_none() => Some(points),
        _ => None,
    };
    if let Some([x1, y1, x2, y2]) = handles {
        let (a, b) = (pt([x1, y1]), pt([x2, y2]));
        graph = graph
            .line(start, a, 1.5, LineCap::Round, Color::srgb(warm))
            .line(end, b, 1.5, LineCap::Round, Color::srgb(cool));
        dots.extend([(a, 5., warm), (b, 5., cool)]);
        info = info
            .child(label(format!("P1   {:.2}, {:.2}", x1, y1), 11., 600., warm))
            .child(el().grow(1.))
            .child(label(format!("P2   {:.2}, {:.2}", x2, y2), 11., 600., cool));
    }
    let path: Vec<_> = (0..=160)
        .map(|i| pt(curve.point(i as f64 / 160.)))
        .collect();
    graph = graph
        .line(start, end, 1., LineCap::Round, Color::srgb(0x454759))
        .line(
            pt([time, 0.]),
            play,
            1.,
            LineCap::Round,
            Color::srgb(0x9287bc),
        )
        .stroke(path, 2.5, Color::srgb(0xbca9ff));
    for ([x, y], r, color) in dots {
        graph = graph
            .rounded_rect(
                [x - r - 1., y - r - 1., 2. * r + 2., 2. * r + 2.],
                r + 1.,
                Color::srgb(0x101119),
            )
            .rounded_rect([x - r, y - r, 2. * r, 2. * r], r, Color::srgb(color));
    }
    if seg.range.is_some() {
        for (a, b) in [(0., lo), (hi, 1.)] {
            let x = pt([a, 0.])[0];
            graph = graph.rect(
                [x, 0., pt([b, 0.])[0] - x, height],
                Color::srgb(0x101119).alpha(0.72),
            );
        }
    }
    let mut plot = el()
        .key("bezier-curve")
        .label("Easing curve")
        .size(width, height)
        .radius(7.)
        .fill(Color::srgb(0x101119));
    if handles.is_some() && seg.editable {
        plot = plot.on_drag(Editor::drag_curve);
    }
    body = body.child(plot.child(canvas(graph).size(width, height)));
    if handles.is_some() {
        body = body.child(info);
    }
    let hint = if !seg.editable {
        "Curve editing is disabled."
    } else if seg.range.is_some() {
        "Choose a preset to replace this section."
    } else if handles.is_some() {
        "Drag beyond the band for overshoot."
    } else if curve == Easing::Spring {
        "Oscillates past the target, then settles."
    } else {
        "Rebounds with each impact."
    };
    body.child(
        row()
            .w(width)
            .items_center()
            .child(label(
                format!("Time   {:.0}%", time * 100.),
                11.,
                500.,
                0xb6b6c8,
            ))
            .child(el().grow(1.))
            .child(label(
                format!("Progress   {:.1}%", progress * 100.),
                11.,
                600.,
                0xcabaff,
            )),
    )
    .child(label(hint, 11., 500., 0xb6b6c8))
}

fn inspector_sidebar(s: &Editor, h: f32, overlays: &mut Vec<El>) -> El {
    let header = row()
        .h(40.)
        .items_center()
        .child(label("Object Parameters", 13., 600., 0xebe9fa))
        .child(el().grow(1.))
        .child(
            el().key("close-inspector")
                .label("Close inspector")
                .role("button")
                .focusable(true)
                .size(24., 24.)
                .radius(5.)
                .fill(Color::srgb(0x262834))
                .hover(Color::srgb(0x3c3f50))
                .center()
                .on_press(|s: &mut Editor, tx: &mut Tx| {
                    tx.instant();
                    s.inspector_open = false;
                })
                .child(label("×", 14., 600., 0xd4d5e4)),
        );

    if let Some((_, name, mix)) = s.inspector_audio_info() {
        let slider_w = 244.;
        let vol_norm = (mix.volume_db + 60.0) / 72.0;
        let pan_norm = (mix.pan + 1.0) / 2.0;
        let fi_norm = (mix.fade_in / 5.0).clamp(0.0, 1.0);
        let fo_norm = (mix.fade_out / 5.0).clamp(0.0, 1.0);
        let pan_label = if mix.pan.abs() < 0.03 {
            "Center".into()
        } else if mix.pan < 0.0 {
            format!("L {:.0}%", -mix.pan * 100.0)
        } else {
            format!("R {:.0}%", mix.pan * 100.0)
        };
        let body = col()
            .w(252.)
            .h(h - 42.)
            .gap(10.)
            .scroll(ScrollSpec::default())
            .child(
                row()
                    .items_center()
                    .child(label("Audio Mix", 12., 600., 0xf1bd76))
                    .child(el().grow(1.))
                    .child(label(short(&name, 16), 11., 500., 0xd4d5e4)),
            )
            .child(
                row()
                    .items_center()
                    .child(label("Volume", 11., 500., 0xbfc1ce))
                    .child(el().grow(1.))
                    .child(label(
                        if mix.volume_db <= -60.0 {
                            "-∞ dB".into()
                        } else {
                            format!("{:+.1} dB", mix.volume_db)
                        },
                        11.,
                        600.,
                        0xeeeeff,
                    )),
            )
            .child(param_slider(
                "slider-volume",
                SliderParam::Volume,
                vol_norm,
                slider_w,
            ))
            .child(
                row()
                    .items_center()
                    .child(label("Pan", 11., 500., 0xbfc1ce))
                    .child(el().grow(1.))
                    .child(label(pan_label, 11., 600., 0xeeeeff)),
            )
            .child(param_slider(
                "slider-pan",
                SliderParam::Pan,
                pan_norm,
                slider_w,
            ))
            .child(
                row()
                    .items_center()
                    .child(label("Fade in", 11., 500., 0xbfc1ce))
                    .child(el().grow(1.))
                    .child(label(format!("{:.1} s", mix.fade_in), 11., 600., 0xeeeeff)),
            )
            .child(param_slider(
                "slider-fade-in",
                SliderParam::FadeIn,
                fi_norm,
                slider_w,
            ))
            .child(
                row()
                    .items_center()
                    .child(label("Fade out", 11., 500., 0xbfc1ce))
                    .child(el().grow(1.))
                    .child(label(format!("{:.1} s", mix.fade_out), 11., 600., 0xeeeeff)),
            )
            .child(param_slider(
                "slider-fade-out",
                SliderParam::FadeOut,
                fo_norm,
                slider_w,
            ))
            .child(
                row()
                    .gap(8.)
                    .child(
                        button(
                            "audio-mute",
                            if mix.mute { "Unmute" } else { "Mute" },
                            |s| s.mutate_audio_mix(true, |m| m.mute = !m.mute),
                        )
                        .fill(Color::srgb(if mix.mute { 0x7c3140 } else { 0x2a2b34 }))
                        .h(28.),
                    )
                    .child(
                        button("audio-reset", "Reset", |s| {
                            s.mutate_audio_mix(true, |m| *m = AudioMix::default())
                        })
                        .h(28.),
                    ),
            );
        return col()
            .key("inspector-panel")
            .w(276.)
            .h(h)
            .px(12.)
            .fill(Color::srgb(0x15161e))
            .child(header)
            .child(body);
    }

    let Some((id, name, t, _, (pixel_w, pixel_h))) = s.inspector_info() else {
        return col()
            .key("inspector-panel")
            .w(276.)
            .h(h)
            .px(12.)
            .fill(Color::srgb(0x15161e))
            .child(header)
            .child(label(
                "Select a clip or move the playhead over one to edit parameters.",
                12.,
                500.,
                0x9c9eb0,
            ));
    };

    let psd_info = s.inspector_psd_info();
    let Some((obj, editable)) = s.effect_target(&id) else {
        return col()
            .key("inspector-panel")
            .w(276.)
            .h(h)
            .px(12.)
            .fill(Color::srgb(0x15161e))
            .child(header);
    };
    let is_psd = matches!(obj.kind, crate::project::ObjectKind::Psd { .. });
    let expanded = s.expanded(&id, is_psd);
    let mut added = Vec::new();
    for effect in &obj.effects {
        match effect.kind.as_str() {
            BLINK => added.push(Section::Blink),
            EASING => added.push(Section::Easing),
            COLOR => added.push(Section::Color),
            LUT => added.push(Section::Lut),
            WARP => added.push(Section::Warp),
            _ => {}
        }
    }
    if !added.contains(&Section::Easing) && obj.has_curves() {
        added.push(Section::Easing)
    }
    let mut options = Vec::new();
    if psd_info.as_ref().is_some_and(|i| !i.doc.nodes.is_empty())
        && !added.contains(&Section::Blink)
    {
        options.push(SelectOption::new("blink", "Blink"));
    }
    if !added.contains(&Section::Easing) {
        options.push(SelectOption::new("easing", "Easing"));
    }
    for (section, key, title) in [
        (Section::Color, "color", "Color adjustment"),
        (Section::Lut, "lut", "LUT"),
        (Section::Warp, "warp", "Warp"),
    ] {
        if !added.contains(&section) {
            options.push(SelectOption::new(key, title));
        }
    }
    let disabled = !editable || options.is_empty();
    let picker = rune_kit_core::headless::Select::new("add-effect")
        .label("Add effect")
        .disabled(disabled)
        .open_state(&s.effect_picker, |s: &mut Editor| &mut s.effect_picker)
        .on_toggle(Editor::pause)
        .build_trigger()
        .help("Add effect")
        .size(24., 24.)
        .radius(6.)
        .fill(Color::srgb(if s.effect_picker.is_open() {
            0x49406c
        } else {
            0x2a2b34
        }))
        .hover(Color::srgb(0x414352))
        .center()
        .child(label(
            "+",
            17.,
            500.,
            if disabled { 0x77778a } else { 0xe5e5ee },
        ));
    Select::options("add-effect", options)
        .label("Add effect")
        .menu_width(160.)
        .disabled(disabled)
        .open_state(&s.effect_picker, |s: &mut Editor| &mut s.effect_picker)
        .on_choose(|s: &mut Editor, key, tx| {
            tx.instant();
            s.edit_effect(
                match key {
                    "blink" => BLINK,
                    "easing" => EASING,
                    "color" => COLOR,
                    "lut" => LUT,
                    "warp" => WARP,
                    _ => return,
                },
                EffectEdit::Add,
            )
        })
        .build_overlay(&Kit::neutral(true), overlays);
    let panel = col()
        .key("inspector-panel")
        .w(276.)
        .h(h)
        .px(12.)
        .fill(Color::srgb(0x15161e))
        .child(
            row()
                .h(40.)
                .items_center()
                .gap(7.)
                .child(label("Effects", 14., 600., 0xebe9fa))
                .child(el().grow(1.))
                .child(picker)
                .child(
                    button("close-inspector", "×", |s| s.inspector_open = false)
                        .size(24., 24.)
                        .px(0.),
                ),
        );
    let mut stack = col()
        .key(format!("effect-stack-{id}"))
        .w(252.)
        .h((h - 42.).max(72.))
        .gap(6.)
        .scroll(ScrollSpec::default());
    let section_header = |section: Section| {
        let status = |kind: &'static str| {
            Some((
                kind,
                obj.effects.iter().any(|e| e.kind == kind && e.enabled),
            ))
        };
        let (key, name, extra) = match section {
            Section::Color => ("color", "Color adjustment", status(COLOR)),
            Section::Lut => ("lut", "LUT", status(LUT)),
            Section::Warp => ("warp", "Warp", status(WARP)),
            Section::Transform => ("transform", "Transform", None),
            Section::Layers => ("layers", "Layers", None),
            Section::Blink => (
                "blink",
                "Blink",
                Some((
                    BLINK,
                    psd_info
                        .as_ref()
                        .and_then(|i| i.blink.as_ref())
                        .is_some_and(|b| b.enabled),
                )),
            ),
            Section::Easing => ("easing", "Easing", Some((EASING, obj.easing_enabled()))),
        };
        let open = expanded[section as usize];
        let owner = id.clone();
        let mut bar = row()
            .key(format!("{key}-header"))
            .w(244.)
            .h(28.)
            .radius(5.)
            .items_center()
            .px(5.)
            .gap(4.)
            .fill(Color::srgb(if open { 0x393451 } else { 0x242531 }))
            .child(
                row()
                    .key(format!("section-{key}"))
                    .role("button")
                    .label(name)
                    .grow(1.)
                    .h(28.)
                    .gap(6.)
                    .items_center()
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut Editor, tx: &mut Tx| {
                        tx.instant();
                        let mut flags = s.expanded(&owner, is_psd);
                        flags[section as usize] = !open;
                        s.sections = Some((owner.clone(), flags));
                    })
                    .child(label(if open { "▾" } else { "▸" }, 12., 600., 0xb4a6f8))
                    .child(label(name, 12., 600., 0xf2efff)),
            );
        if let Some((kind, enabled)) = extra {
            let control =
                |suffix: &str, title: &str, caption: &str, w: f32, color: u32, remove: bool| {
                    el().key(format!("{key}-{suffix}"))
                        .role("button")
                        .label(format!("{title} {name}"))
                        .disabled(!editable)
                        .size(w, 20.)
                        .radius(4.)
                        .fill(Color::srgb(color))
                        .hover(Color::srgb(0x555075))
                        .center()
                        .on_press(move |s: &mut Editor, tx: &mut Tx| {
                            tx.instant();
                            s.edit_effect(
                                kind,
                                if remove {
                                    EffectEdit::Remove
                                } else {
                                    EffectEdit::Toggle
                                },
                            );
                        })
                        .child(label(caption, 11., 600., 0xf2efff))
                };
            bar = bar
                .child(control(
                    "toggle",
                    if enabled { "Disable" } else { "Enable" },
                    if enabled { "On" } else { "Off" },
                    36.,
                    if enabled { 0x24625e } else { 0x505061 },
                    false,
                ))
                .child(control("remove", "Remove", "×", 20., 0x292938, true));
        }
        bar
    };
    stack = stack.child(section_header(Section::Transform));
    if expanded[Section::Transform as usize] {
        let pw = s.project.settings.width.max(1) as f64;
        let ph = s.project.settings.height.max(1) as f64;
        let w_norm = (pixel_w - 16.0) / (pw * 2.0 - 16.0);
        let h_norm = (pixel_h - 16.0) / (ph * 2.0 - 16.0);
        let x_norm = (t.x + pw) / (pw * 2.0);
        let y_norm = (t.y + ph) / (ph * 2.0);
        let r_norm = (t.rotation + 180.0) / 360.0;
        let o_norm = t.opacity;

        let size_rows = col()
            .gap(6.)
            .child(
                row()
                    .gap(4.)
                    .items_center()
                    .child(el().w(44.).child(label("Width", 11., 500., 0xbfc1ce)))
                    .child(
                        field("Width px", &s.inspector_fields[0], |s| {
                            &mut s.inspector_fields[0]
                        })
                        .w(64.)
                        .h(28.),
                    )
                    .child(step_btn("w-dec", "−", |s| s.step_layer_width(-10.0)))
                    .child(step_btn("w-inc", "+", |s| s.step_layer_width(10.0))),
            )
            .child(
                row()
                    .gap(4.)
                    .items_center()
                    .child(el().w(44.).child(label("Height", 11., 500., 0xbfc1ce)))
                    .child(
                        field("Height px", &s.inspector_fields[1], |s| {
                            &mut s.inspector_fields[1]
                        })
                        .w(64.)
                        .h(28.),
                    )
                    .child(step_btn("h-dec", "−", |s| s.step_layer_height(-10.0)))
                    .child(step_btn("h-inc", "+", |s| s.step_layer_height(10.0))),
            );

        let bc = Color::srgb(0x6f7185);
        let bracket = Shape::new()
            .line([0., 12.], [10., 12.], 1.4, LineCap::Round, bc)
            .line([10., 12.], [10., 22.], 1.4, LineCap::Round, bc)
            .line([10., 40.], [10., 50.], 1.4, LineCap::Round, bc)
            .line([10., 50.], [0., 50.], 1.4, LineCap::Round, bc);

        let chain = el()
            .size(34., 62.)
            .child(canvas(bracket).size(34., 62.))
            .child(
                el().absolute(3., 17.)
                    .key("lock-aspect")
                    .label(if t.lock_aspect {
                        "Unlock aspect ratio"
                    } else {
                        "Lock aspect ratio"
                    })
                    .role("button")
                    .focusable(true)
                    .size(28., 28.)
                    .radius(6.)
                    .fill(Color::srgb(if t.lock_aspect { 0x4b4072 } else { 0x282a36 }))
                    .hover(Color::srgb(0x5e518f))
                    .center()
                    .on_press(|s: &mut Editor, tx: &mut Tx| {
                        tx.instant();
                        s.toggle_aspect_lock();
                    })
                    .child(canvas(chain_icon(t.lock_aspect)).size(16., 18.)),
            );

        let fit_btn = |key: &'static str, title: &'static str, mode: FitMode| {
            let active = t.fit == mode;
            el().key(key)
                .label(title)
                .role("button")
                .focusable(true)
                .h(26.)
                .px(10.)
                .radius(5.)
                .fill(Color::srgb(if active { 0x49406c } else { 0x262834 }))
                .hover(Color::srgb(0x5a4f84))
                .center()
                .on_press(move |s: &mut Editor, tx: &mut Tx| {
                    tx.instant();
                    s.set_layer_fit(mode);
                })
                .child(label(title, 11., 500., 0xf0effa))
        };

        let slider_w = 244.;
        let half_slider_w = 118.;
        let body = col()
            .w(252.)
            .gap(6.)
            .child(
                row()
                    .items_center()
                    .child(label("Image Size", 12., 600., 0xe4e5f0))
                    .child(el().grow(1.))
                    .child(label(short(&name, 16), 11., 500., 0xcabaff)),
            )
            .child(row().gap(4.).items_center().child(size_rows).child(chain))
            .child(label(
                format!(
                    "{} × {} pixels   •   {}",
                    pixel_w.round() as i64,
                    pixel_h.round() as i64,
                    if t.lock_aspect {
                        "Ratio locked"
                    } else {
                        "Free aspect"
                    }
                ),
                11.,
                500.,
                0x9ea0b2,
            ))
            .child(
                row()
                    .gap(8.)
                    .child(col().gap(1.).child(label("W", 10., 500., 0x9ea0b2)).child(
                        param_slider("slider-width", SliderParam::Width, w_norm, half_slider_w),
                    ))
                    .child(col().gap(1.).child(label("H", 10., 500., 0x9ea0b2)).child(
                        param_slider("slider-height", SliderParam::Height, h_norm, half_slider_w),
                    )),
            )
            .child(
                row()
                    .gap(6.)
                    .items_center()
                    .child(label("X", 11., 500., 0xbfc1ce))
                    .child(
                        field("Pos X", &s.inspector_fields[2], |s| {
                            &mut s.inspector_fields[2]
                        })
                        .w(78.)
                        .h(24.),
                    )
                    .child(label("Y", 11., 500., 0xbfc1ce))
                    .child(
                        field("Pos Y", &s.inspector_fields[3], |s| {
                            &mut s.inspector_fields[3]
                        })
                        .w(78.)
                        .h(24.),
                    ),
            )
            .child(
                row()
                    .gap(8.)
                    .child(param_slider(
                        "slider-x",
                        SliderParam::X,
                        x_norm,
                        half_slider_w,
                    ))
                    .child(param_slider(
                        "slider-y",
                        SliderParam::Y,
                        y_norm,
                        half_slider_w,
                    )),
            )
            .child(
                row()
                    .items_center()
                    .gap(8.)
                    .child(label("Rotation (°)", 11., 500., 0xbfc1ce))
                    .child(el().grow(1.))
                    .child(
                        field("Rotation", &s.inspector_fields[4], |s| {
                            &mut s.inspector_fields[4]
                        })
                        .w(72.)
                        .h(24.),
                    ),
            )
            .child(param_slider(
                "slider-rotation",
                SliderParam::Rotation,
                r_norm,
                slider_w,
            ))
            .child(
                row()
                    .items_center()
                    .gap(8.)
                    .child(label("Opacity (%)", 11., 500., 0xbfc1ce))
                    .child(el().grow(1.))
                    .child(
                        field("Opacity", &s.inspector_fields[5], |s| {
                            &mut s.inspector_fields[5]
                        })
                        .w(72.)
                        .h(24.),
                    ),
            )
            .child(param_slider(
                "slider-opacity",
                SliderParam::Opacity,
                o_norm,
                slider_w,
            ))
            .child(
                row()
                    .gap(6.)
                    .items_center()
                    .child(fit_btn("fit-mode", "Fit", FitMode::Fit))
                    .child(fit_btn("fill-mode", "Fill", FitMode::Fill))
                    .child(el().grow(1.))
                    .child(
                        el().key("apply-transform")
                            .label("Apply")
                            .role("button")
                            .focusable(true)
                            .h(26.)
                            .px(10.)
                            .radius(5.)
                            .fill(Color::srgb(0xbca9ff))
                            .hover(Color::srgb(0xd0c2ff))
                            .center()
                            .on_press(|s: &mut Editor, tx: &mut Tx| {
                                tx.instant();
                                s.apply_inspector();
                            })
                            .child(label("Apply", 11., 600., 0x1d1434)),
                    )
                    .child(button("reset-transform", "Reset", Editor::reset_inspector).h(26.)),
            );

        let style = s.inspector_layer_style();
        let mask_btn = |key: &'static str, title: &'static str, shape: MaskShape| {
            let active = style.mask.shape == shape;
            el().key(key)
                .label(title)
                .role("button")
                .focusable(true)
                .h(24.)
                .px(9.)
                .radius(5.)
                .fill(Color::srgb(if active { 0x49406c } else { 0x262834 }))
                .hover(Color::srgb(0x5a4f84))
                .center()
                .on_press(move |s: &mut Editor, tx: &mut Tx| {
                    tx.instant();
                    s.set_layer_mask_shape(shape);
                })
                .child(label(title, 11., 500., 0xf0effa))
        };
        let mut body = body
            .child(el().w(slider_w).h(1.).my(4.).fill(Color::srgb(0x2a2c38)))
            .child(label("Compositing", 12., 600., 0xe4e5f0))
            .child(
                row()
                    .items_center()
                    .gap(4.)
                    .child(label("Blend", 11., 500., 0xbfc1ce))
                    .child(el().grow(1.))
                    .child(step_btn("blend-prev", "‹", |s| s.step_layer_blend(-1)).h(24.))
                    .child(
                        el().key("blend-mode")
                            .label("Cycle blend mode")
                            .role("button")
                            .focusable(true)
                            .w(88.)
                            .h(24.)
                            .radius(4.)
                            .fill(Color::srgb(
                                if style.blend == crate::compositor::BlendMode::Normal {
                                    0x262834
                                } else {
                                    0x49406c
                                },
                            ))
                            .hover(Color::srgb(0x5a4f84))
                            .center()
                            .on_press(|s: &mut Editor, tx: &mut Tx| {
                                tx.instant();
                                s.step_layer_blend(1);
                            })
                            .child(label(style.blend.title(), 11., 500., 0xf0effa)),
                    )
                    .child(step_btn("blend-next", "›", |s| s.step_layer_blend(1)).h(24.)),
            )
            .child(
                row()
                    .items_center()
                    .child(label("Clip to below", 11., 500., 0xbfc1ce))
                    .child(el().grow(1.))
                    .child(
                        el().key("clip-toggle")
                            .label("Toggle clipping mask")
                            .role("button")
                            .focusable(true)
                            .h(24.)
                            .px(10.)
                            .radius(5.)
                            .fill(Color::srgb(if style.clip_to_below {
                                0x49406c
                            } else {
                                0x262834
                            }))
                            .hover(Color::srgb(0x5a4f84))
                            .center()
                            .on_press(|s: &mut Editor, tx: &mut Tx| {
                                tx.instant();
                                s.toggle_layer_clip();
                            })
                            .child(label(
                                if style.clip_to_below { "On" } else { "Off" },
                                11.,
                                500.,
                                0xf0effa,
                            )),
                    ),
            )
            .child(el().w(slider_w).h(1.).my(4.).fill(Color::srgb(0x2a2c38)))
            .child(
                row()
                    .items_center()
                    .gap(5.)
                    .child(label("Mask", 12., 600., 0xe4e5f0))
                    .child(el().grow(1.))
                    .child(mask_btn("mask-none", "None", MaskShape::None))
                    .child(mask_btn("mask-rect", "Rect", MaskShape::Rectangle))
                    .child(mask_btn("mask-ellipse", "Ellipse", MaskShape::Ellipse)),
            );
        if style.mask.is_active() {
            let m = style.mask;
            let mx_norm = (m.x + pw * 0.5) / pw;
            let my_norm = (m.y + ph * 0.5) / ph;
            let mw_norm = (m.width - 0.02) / 1.48;
            let mh_norm = (m.height - 0.02) / 1.48;
            let mf_norm = m.feather / 200.0;
            body = body
                .child(
                    row()
                        .gap(8.)
                        .child(
                            col()
                                .gap(1.)
                                .child(label("Mask X", 10., 500., 0x9ea0b2))
                                .child(param_slider(
                                    "slider-mask-x",
                                    SliderParam::MaskX,
                                    mx_norm,
                                    half_slider_w,
                                )),
                        )
                        .child(
                            col()
                                .gap(1.)
                                .child(label("Mask Y", 10., 500., 0x9ea0b2))
                                .child(param_slider(
                                    "slider-mask-y",
                                    SliderParam::MaskY,
                                    my_norm,
                                    half_slider_w,
                                )),
                        ),
                )
                .child(
                    row()
                        .gap(8.)
                        .child(
                            col()
                                .gap(1.)
                                .child(label("Mask W", 10., 500., 0x9ea0b2))
                                .child(param_slider(
                                    "slider-mask-w",
                                    SliderParam::MaskWidth,
                                    mw_norm,
                                    half_slider_w,
                                )),
                        )
                        .child(
                            col()
                                .gap(1.)
                                .child(label("Mask H", 10., 500., 0x9ea0b2))
                                .child(param_slider(
                                    "slider-mask-h",
                                    SliderParam::MaskHeight,
                                    mh_norm,
                                    half_slider_w,
                                )),
                        ),
                )
                .child(
                    row()
                        .items_center()
                        .child(label(
                            format!("Feather  {} px", m.feather.round() as i64),
                            11.,
                            500.,
                            0xbfc1ce,
                        ))
                        .child(el().grow(1.))
                        .child(
                            el().key("mask-invert")
                                .label("Invert mask")
                                .role("button")
                                .focusable(true)
                                .h(22.)
                                .px(8.)
                                .radius(4.)
                                .fill(Color::srgb(if m.invert { 0x49406c } else { 0x262834 }))
                                .hover(Color::srgb(0x5a4f84))
                                .center()
                                .on_press(|s: &mut Editor, tx: &mut Tx| {
                                    tx.instant();
                                    s.toggle_layer_mask_invert();
                                })
                                .child(label("Invert", 10., 500., 0xf0effa)),
                        ),
                )
                .child(param_slider(
                    "slider-mask-feather",
                    SliderParam::MaskFeather,
                    mf_norm,
                    slider_w,
                ));
        }

        stack = stack.child(body.key("transform-panel"));
    }

    fn psd_layers_inspector(info: &crate::PsdInspector<'_>, body_h: f32) -> El {
        use crate::PsdEdit;
        let (doc, rules, overrides) = (info.doc, info.rules, info.overrides);
        let can_edit = info.unlocked && (!info.animated || info.inside);
        let preview_h = (body_h * 0.36).clamp(72., 168.);
        let preview = psd_canvas(info, 244., preview_h);
        let local = doc.resolve_local_visibility(overrides, rules);
        let mut list = col().key("psd-layers-list").w(252.).gap(2.);
        if doc.nodes.is_empty() {
            list = list.child(label(
                "This PSD contains only a flattened image (no individual layers).",
                11.,
                500.,
                0x9c9eb0,
            ));
        } else {
            for idx in doc.display_order() {
                let node = &doc.nodes[idx];
                let on = local[idx];
                let forced = rules && psd::is_forced_on(&node.name);
                let radio = rules && psd::is_radio(&node.name);
                let indent = (node.depth as f32 * 14.).min(98.);
                let glyph = if forced {
                    "!"
                } else if radio {
                    if on {
                        "●"
                    } else {
                        "○"
                    }
                } else if on {
                    "✓"
                } else {
                    ""
                };
                let badge_bg = if forced {
                    0x3a3454
                } else if on {
                    0x49406c
                } else {
                    0x22232c
                };
                let title = if node.is_group {
                    format!("▾ {}", psd::display_name(&node.name, rules))
                } else {
                    psd::display_name(&node.name, rules).to_owned()
                };
                let mut item = row()
                    .key(format!("psd-node-{idx}"))
                    .w(244.)
                    .h(34.)
                    .px(6.)
                    .gap(6.)
                    .radius(4.)
                    .items_center()
                    .fill(Color::srgb(if on { 0x1e202b } else { 0x171821 }))
                    .child(el().w(indent))
                    .child(
                        el().size(16., 16.)
                            .radius(if radio { 8. } else { 3. })
                            .fill(Color::srgb(badge_bg))
                            .center()
                            .child(label(
                                glyph,
                                10.,
                                600.,
                                if forced { 0xd9cfff } else { 0xf2eeff },
                            )),
                    )
                    .child(if let Some(layer) = &node.layer {
                        el().key(format!("psd-thumb-{idx}"))
                            .size(28., 28.)
                            .native_surface(&layer.thumbnail, SurfaceFit::Fit)
                    } else {
                        el().w(0.)
                    })
                    .child(
                        text(title)
                            .font(TextStyle::new(11., if node.is_group { 600. } else { 400. }))
                            .color(Color::srgb(if on { 0xeaeaf4 } else { 0x7e8094 }))
                            .grow(1.)
                            .min_w(0.)
                            .truncate(),
                    );
                if !forced && can_edit {
                    item = item
                        .role("button")
                        .focusable(true)
                        .hover(Color::srgb(0x2b2d3d))
                        .on_press(move |s: &mut Editor, tx: &mut Tx| {
                            tx.instant();
                            s.edit_psd(PsdEdit::Toggle(idx));
                        });
                }
                list = list.child(item);
            }
        }
        col()
            .key("psd-inspector")
            .w(252.)
            .gap(8.)
            .child(preview)
            .child(
                row()
                    .items_center()
                    .gap(6.)
                    .child(label("PSDToolKit (! / *)", 11., 500., 0xbfc1ce))
                    .child(el().grow(1.))
                    .child(
                        el().key("psd-toolkit-toggle")
                            .disabled(!info.unlocked)
                            .label("Toggle PSDToolKit naming rules")
                            .role("button")
                            .focusable(true)
                            .h(22.)
                            .px(9.)
                            .radius(4.)
                            .fill(Color::srgb(if rules { 0x49406c } else { 0x262834 }))
                            .hover(Color::srgb(0x5a4f84))
                            .center()
                            .on_press(|s: &mut Editor, tx: &mut Tx| {
                                tx.instant();
                                s.edit_psd(PsdEdit::Rules);
                            })
                            .child(label(if rules { "On" } else { "Off" }, 10., 600., 0xf0effa)),
                    ),
            )
            .child(
                row()
                    .items_center()
                    .gap(5.)
                    .child(label(
                        format!("{} layers", doc.layer_count()),
                        11.,
                        500.,
                        0x9ea0b2,
                    ))
                    .child(el().grow(1.))
                    .child(
                        button(
                            "psd-layer-key",
                            if info.keyed {
                                "Delete layer key"
                            } else {
                                "Add layer key"
                            },
                            |s| s.edit_psd(PsdEdit::Key),
                        )
                        .px(6.)
                        .disabled(!info.inside || !info.unlocked || doc.nodes.is_empty())
                        .fill(Color::srgb(if info.keyed { 0x24625e } else { 0x353348 }))
                        .h(22.),
                    )
                    .child(
                        button("psd-reset-layers", "Reset", |s| s.edit_psd(PsdEdit::Reset))
                            .px(6.)
                            .disabled(!can_edit)
                            .h(22.),
                    ),
            )
            .child(list)
    }

    if is_psd {
        stack = stack.child(section_header(Section::Layers));
        if expanded[Section::Layers as usize] {
            stack = stack.child(if let Some(info) = &psd_info {
                psd_layers_inspector(info, h - 100.)
            } else {
                label("PSD layers unavailable", 12., 500., 0xb6b6c8)
            });
        }
    }
    for section in added {
        stack = stack.child(section_header(section));
        if expanded[section as usize] {
            match section {
                Section::Color | Section::Lut | Section::Warp => {
                    let kind = match section {
                        Section::Color => COLOR,
                        Section::Lut => LUT,
                        _ => WARP,
                    };
                    if let Some(e) = obj.effects.iter().find(|e| e.kind == kind) {
                        stack = stack.child(visual_panel(s, kind, e, editable, overlays));
                    }
                }
                Section::Easing => stack = stack.child(easing_panel(s, overlays)),
                Section::Blink => {
                    if let Some(info) = &psd_info {
                        if let Some(b) = &info.blink {
                            stack = stack.child(blink_panel(
                                s,
                                info,
                                b,
                                !expanded[Section::Layers as usize],
                                overlays,
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    panel.child(stack)
}
fn project(s: &Editor) -> El {
    let mut fields = row().gap(12.);
    for (i, key) in ["Width", "Height", "FPS", "Audio Hz"]
        .into_iter()
        .enumerate()
    {
        let get: [fn(&mut Editor) -> &mut TextEdit; 4] = [
            |s| &mut s.fields[0],
            |s| &mut s.fields[1],
            |s| &mut s.fields[2],
            |s| &mut s.fields[3],
        ];
        fields = fields.child(
            col()
                .gap(6.)
                .child(label(key, 12., 500., 0xbfc1ce))
                .child(field(key, &s.fields[i], get[i])),
        );
    }
    let mut buttons = row().gap(8.);
    if !s.library.is_empty() {
        buttons = buttons.child(button("match", "Match first video", |s| {
            s.fields = s.library.first_key_value().unwrap().1.settings.fields()
        }));
    }
    buttons = buttons
        .child(button(
            "create",
            if s.confirm {
                "Clear timeline and create"
            } else {
                "Create project"
            },
            Editor::create,
        ))
        .child(button("dismiss", "Cancel", |s| {
            s.show_panel(Panel::Monitor)
        }));
    col().gap(16.).child(label("New project",20.,600.,0xeeeaff))
      .child(label("Use whole or fractional fps (30000/1001). Creating a project keeps the media bin and clears the timeline.",12.,500.,0xb4b6c6))
      .child(fields).child(buttons)
}
fn track_menu_row(
    key: &'static str,
    title: impl Into<String>,
    hint: &'static str,
    action: impl Fn(&mut Editor, &mut Tx) + 'static,
) -> El {
    let title = title.into();
    row()
        .key(key)
        .label(title.clone())
        .role("menuitem")
        .focusable(true)
        .w(228.)
        .h(28.)
        .px(10.)
        .radius(5.)
        .items_center()
        .fill(Color::srgb(0x232430))
        .hover(Color::srgb(0x3a3654))
        .on_press(move |s: &mut Editor, tx: &mut Tx| {
            tx.instant();
            action(s, tx);
        })
        .child(label(title, 12., 500., 0xeeeeff))
        .child(el().grow(1.))
        .child(label(hint, 11., 500., 0x989aae))
}
fn track_menu_header_at(s: &Editor, x: f32, y: f32, h: f32) -> Option<String> {
    let timeline_h = s.clamped_timeline_height(h);
    let lanes_h = timeline_h - crate::RULER_HEIGHT;
    let top = h - 30. - timeline_h + crate::RULER_HEIGHT;
    if x < 0. || x >= 190. || y < top || y >= top + lanes_h {
        return None;
    }
    let local = y - top + s.timeline.scroll_y();
    let index = (local / crate::LANE_HEIGHT).floor() as usize;
    s.project.tracks.get(index).map(|t| t.id.clone())
}
fn tracks_menu(s: &Editor, w: f32, h: f32) -> El {
    const MENU_W: f32 = 240.;
    const MENU_H: f32 = 210.;
    let (px, py) = s.track_menu.unwrap_or((8., 8.));
    let (x, y) = menu_position(px, py, MENU_W, MENU_H, w, h);
    let t = s.project.track(&s.track);
    let menu = col()
        .key("tracks-menu")
        .label("Tracks")
        .role("menu")
        .absolute(x, y)
        .w(MENU_W)
        .px(6.)
        .py(6.)
        .gap(1.)
        .radius(8.)
        .fill(Color::srgb(0x232430))
        .border(1., Color::srgb(0x44465a))
        .on_press(|_: &mut Editor| {})
        .child(track_menu_row("rename", "Rename", "", |s, tx| {
            let id = s.track.clone();
            let editing = s.rename_target.as_deref() == Some(id.as_str());
            s.track_menu = None;
            if editing {
                s.finish_rename();
                tx.blur();
            } else {
                s.begin_rename(&id, tx);
            }
        }))
        .child(menu_separator(228.))
        .child(track_menu_row("raise", "Move up", "Up", |s, _| {
            s.reorder(-1);
            s.track_menu = None;
        }))
        .child(track_menu_row("lower", "Move down", "Down", |s, _| {
            s.reorder(1);
            s.track_menu = None;
        }))
        .child(menu_separator(228.))
        .child(track_menu_row(
            "lock",
            if t.locked { "Unlock" } else { "Lock" },
            "",
            |s, _| {
                let before = s.snapshot();
                let t = s.project.track_mut(&s.track);
                t.locked = !t.locked;
                s.sync_track();
                s.remember(before);
                s.confirm = false;
                s.track_menu = None;
            },
        ))
        .child(track_menu_row(
            "hide",
            if t.hidden { "Show" } else { "Hide" },
            "",
            |s, _| {
                let before = s.snapshot();
                let t = s.project.track_mut(&s.track);
                t.hidden = !t.hidden;
                s.sync_track();
                s.remember(before);
                s.track_menu = None;
            },
        ))
        .child(menu_separator(228.))
        .child(track_menu_row(
            "remove",
            if s.confirm {
                "Delete track and clips?"
            } else {
                "Remove"
            },
            "",
            |s, _| {
                let was_confirm = s.confirm;
                s.remove_track();
                if was_confirm || !s.confirm {
                    s.track_menu = None;
                }
            },
        ));
    el().absolute(0., 0.)
        .size(w, h)
        .child(
            el().key("tracks-menu-backdrop")
                .absolute(0., 0.)
                .size(w, h)
                .on_press(|s: &mut Editor| s.track_menu = None)
                .on_secondary_press(move |s: &mut Editor, press: PointerPress, tx: &mut Tx| {
                    if let Some(id) = track_menu_header_at(s, press.x, press.y, h) {
                        if s.track == id {
                            s.track_menu = None;
                        } else {
                            s.select_track(id);
                            s.project_menu = false;
                            s.context_menu = None;
                            s.track_menu = Some((press.x, press.y));
                        }
                        tx.instant();
                    } else {
                        s.track_menu = None;
                    }
                }),
        )
        .child(menu)
}
fn bin(s: &Editor, h: f32) -> El {
    let has_offline = !s.offline.is_empty();
    let list_h = h - 42. - if has_offline { 36. } else { 0. };
    let mut list = col()
        .w(250.)
        .h(list_h)
        .gap(4.)
        .scroll(ScrollSpec::default());
    for (&id, _src) in &s.project.sources {
        if let Some(m) = s.library.get(&id) {
            let mut thumb = el().size(72., 42.).fill(Color::srgb(0x101119));
            if let Some(p) = s.previews.get(&id) {
                thumb = thumb.native_surface(&p.thumbnail, SurfaceFit::Fit);
            }
            let (meta, desc) = match m.kind {
                MediaKind::Image => (
                    format!("{} × {}   Still", m.settings.width, m.settings.height),
                    format!("{}   •   {:.1} s", m.format, s.still_duration),
                ),
                MediaKind::Psd => (
                    format!("{} × {}   PSD", m.settings.width, m.settings.height),
                    format!("{}   •   {:.1} s", m.format, s.still_duration),
                ),
                MediaKind::Audio => (
                    format!("Audio   •   {} Hz", m.settings.audio),
                    format!(
                        "{}   •   {:.2} s",
                        m.format,
                        m.timing.seconds(m.timing.count())
                    ),
                ),
                MediaKind::Video => (
                    format!(
                        "{} × {}   {:.2} fps",
                        m.settings.width,
                        m.settings.height,
                        m.settings.fps()
                    ),
                    format!(
                        "{}   •   {:.2} s",
                        m.format,
                        m.timing.seconds(m.timing.count())
                    ),
                ),
            };
            list = list.child(
                row()
                    .key(format!("media-{}", id.0))
                    .label(m.name())
                    .role("button")
                    .h(70.)
                    .px(8.)
                    .gap(9.)
                    .items_center()
                    .radius(6.)
                    .fill(Color::srgb(if s.monitor == Some(id) {
                        0x3c3658
                    } else {
                        0x22232e
                    }))
                    .hover(Color::srgb(0x343643))
                    .on_drag(move |s: &mut Editor, d, tx| s.bin_drag(id, d, tx))
                    .child(thumb)
                    .child(
                        col()
                            .gap(3.)
                            .child(label(short(&m.name(), 21), 12., 600., 0xf1efff))
                            .child(label(meta, 11., 500., 0xbbbdca))
                            .child(label(desc, 11., 500., 0xbbbdca)),
                    ),
            );
        } else if s.offline.contains_key(&id) {
            let name = s.source_name(id);
            let title = format!("Relink {name}");
            list = list.child(
                row()
                    .key(format!("media-{}", id.0))
                    .h(70.)
                    .px(8.)
                    .gap(8.)
                    .items_center()
                    .radius(6.)
                    .fill(Color::srgb(0x351e25))
                    .child(
                        el().size(58., 42.)
                            .radius(4.)
                            .fill(Color::srgb(0x5a2330))
                            .center()
                            .child(label("OFFLINE", 9., 700., 0xffc6d0)),
                    )
                    .child(
                        col()
                            .gap(3.)
                            .grow(1.)
                            .child(label(short(&name, 14), 12., 600., 0xffdfe5))
                            .child(label("Missing file", 10., 500., 0xd89aa7)),
                    )
                    .child(
                        el().key(format!("relink-{}", id.0))
                            .label(title.clone())
                            .role("button")
                            .focusable(true)
                            .h(26.)
                            .px(8.)
                            .radius(5.)
                            .fill(Color::srgb(0x8e3a4c))
                            .hover(Color::srgb(0xa8475c))
                            .center()
                            .on_press(move |_: &mut Editor, tx: &mut Tx| {
                                tx.open_file(
                                    FileDialogOptions {
                                        title: title.clone(),
                                        ..Default::default()
                                    },
                                    move |s: &mut Editor, result, _| match result {
                                        Ok(Some(path)) => s.relink_source(id, path),
                                        Ok(None) => {}
                                        Err(e) => s.notice = e.to_string(),
                                    },
                                );
                            })
                            .child(label("Relink", 11., 600., 0xfff0f3)),
                    ),
            );
        } else {
            let name = s.source_name(id);
            list = list.child(
                row()
                    .key(format!("media-{}", id.0))
                    .h(70.)
                    .px(8.)
                    .gap(9.)
                    .items_center()
                    .radius(6.)
                    .fill(Color::srgb(0x22232e))
                    .child(
                        el().size(72., 42.)
                            .fill(Color::srgb(0x101119))
                            .center()
                            .child(label("…", 12., 600., 0x9b9db0)),
                    )
                    .child(
                        col()
                            .gap(3.)
                            .child(label(short(&name, 20), 12., 600., 0xd4d5e3))
                            .child(label("Loading…", 11., 500., 0x9b9db0)),
                    ),
            );
        }
    }
    if s.project.sources.is_empty() {
        list = list.child(label("Drop videos or choose Import", 13., 500., 0xb5b7c5));
    }
    let mut panel = col()
        .w(272.)
        .h(h)
        .px(11.)
        .fill(Color::srgb(0x15161e))
        .child(
            row()
                .h(42.)
                .items_center()
                .child(label(
                    format!("Media   {}", s.project.sources.len()),
                    14.,
                    600.,
                    0xebe9fa,
                ))
                .child(el().grow(1.))
                .child(button("program", "Timeline", |s| {
                    s.pause();
                    s.monitor = None;
                })),
        );
    if has_offline {
        panel = panel.child(
            row()
                .h(32.)
                .mb(4.)
                .px(8.)
                .radius(5.)
                .items_center()
                .fill(Color::srgb(0x3a2028))
                .child(label(
                    format!("{} offline", s.offline.len()),
                    11.,
                    600.,
                    0xffb8c6,
                ))
                .child(el().grow(1.))
                .child(
                    el().key("relink-folder")
                        .label("Relink folder")
                        .role("button")
                        .focusable(true)
                        .h(22.)
                        .px(8.)
                        .radius(4.)
                        .fill(Color::srgb(0x7e3444))
                        .hover(Color::srgb(0x9a4154))
                        .center()
                        .on_press(|_: &mut Editor, tx: &mut Tx| {
                            tx.open_folder(
                                FileDialogOptions {
                                    title: "Select moved media folder".into(),
                                    ..Default::default()
                                },
                                |s: &mut Editor, result, _| match result {
                                    Ok(Some(folder)) => {
                                        s.relink_folder(&folder);
                                    }
                                    Ok(None) => {}
                                    Err(e) => s.notice = e.to_string(),
                                },
                            );
                        })
                        .child(label("Relink folder…", 11., 600., 0xfff0f3)),
                ),
        );
    }
    panel.child(list)
}
fn monitor(s: &Editor, w: f32, h: f32, overlays: &mut Vec<El>) -> El {
    let right_w = if s.inspector_open { 276. } else { 0. };
    let width = (w - 272. - right_w).max(160.);
    let mut area = el()
        .key("viewer")
        .size(width, h)
        .center()
        .fill(Color::srgb(0x090a0e));
    let show_anchors = s.inspector_open
        && s.active_inspector_id().is_some_and(|id| {
            s.effect_target(&id).is_some_and(|(obj, _)| {
                s.expanded(
                    &id,
                    matches!(obj.kind, crate::project::ObjectKind::Psd { .. }),
                )[Section::Transform as usize]
            })
        })
        && s.monitor.is_none()
        && s.inspector_audio_info().is_none()
        && s.inspector_info().is_some();
    let attach_anchors = |canvas_el: El, vw: f32, vh: f32| -> El {
        if show_anchors {
            canvas_el.child(
                el().absolute(0., 0.)
                    .size(vw, vh)
                    .key("viewer-anchors")
                    .on_drag(move |s: &mut Editor, d, tx| s.viewer_drag(vw, vh, d, tx))
                    .child(canvas(s.viewer_overlay(vw, vh)).size(vw, vh)),
            )
        } else {
            canvas_el
        }
    };
    if s.monitor.is_none() && s.composite_active {
        let (x, y) = (s.project.settings.width, s.project.settings.height);
        let ratio = x as f32 / y.max(1) as f32;
        let (vw, vh) = (width.min(h * ratio), h.min(width / ratio));
        let rev = s.composite_revision;
        let surface = el()
            .key("composite-viewer")
            .size(vw, vh)
            .fill(Color::srgb(0))
            .effect(crate::compositor::VIEWPORT_EFFECT_MARK)
            .effect_data([
                f32::from_bits(rev as u32),
                f32::from_bits((rev >> 32) as u32),
                0.0,
                0.0,
            ]);
        area = area.child(attach_anchors(surface, vw, vh));
    } else if let Some(id) = s.current_id() {
        if let Some(err) = s.offline.get(&id) {
            let name = s.source_name(id);
            let title = format!("Relink {name}");
            area = area.child(
                col()
                    .key("offline-banner")
                    .gap(10.)
                    .items_center()
                    .child(label("Media offline", 18., 600., 0xff9aaa))
                    .child(label(name, 14., 600., 0xf0eef8))
                    .child(label(short(err, 64), 12., 500., 0xb8a3aa))
                    .child(
                        el().key("viewer-relink")
                            .label("Relink file")
                            .role("button")
                            .focusable(true)
                            .h(30.)
                            .px(14.)
                            .radius(6.)
                            .fill(Color::srgb(0x8e3a4c))
                            .hover(Color::srgb(0xa8475c))
                            .center()
                            .on_press(move |_: &mut Editor, tx: &mut Tx| {
                                tx.open_file(
                                    FileDialogOptions {
                                        title: title.clone(),
                                        ..Default::default()
                                    },
                                    move |s: &mut Editor, result, _| match result {
                                        Ok(Some(path)) => s.relink_source(id, path),
                                        Ok(None) => {}
                                        Err(e) => s.notice = e.to_string(),
                                    },
                                );
                            })
                            .child(label("Relink file…", 12., 600., 0xfff0f3)),
                    ),
            );
        } else if s.is_source_loading(id) && !s.library.contains_key(&id) {
            area = area.child(label(
                format!("Loading {}…", s.source_name(id)),
                14.,
                500.,
                0xb5b7c5,
            ));
        } else if let Some(p) = s.previews.get(&id) {
            if let Some(e) = &p.error {
                area = area.child(label(e.clone(), 13., 500., 0xff9999));
            } else if p.shown.is_some() {
                let (x, y) = (s.project.settings.width, s.project.settings.height);
                let ratio = x as f32 / y as f32;
                let (vw, vh) = if s.monitor.is_some() {
                    (width, h)
                } else {
                    (width.min(h * ratio), h.min(width / ratio))
                };
                let surface = el()
                    .size(vw, vh)
                    .fill(Color::srgb(0))
                    .native_surface(&p.surface, SurfaceFit::Fit);
                area = area.child(attach_anchors(surface, vw, vh));
            }
        }
    } else if s.timeline.clips().is_empty() {
        area = area.child(label(
            "Select a video to preview and mark an excerpt",
            15.,
            500.,
            0xaaaabd,
        ));
    }
    let mut layout = row().h(h).child(bin(s, h)).child(area);
    if s.inspector_open {
        layout = layout.child(inspector_sidebar(s, h, overlays));
    }
    layout
}
fn source_controls(s: &Editor, id: crate::SourceId, w: f32) -> El {
    let Some(m) = s.library.get(&id) else {
        return el().key("source-controls-empty").h(54.);
    };
    if m.kind == MediaKind::Audio {
        return row()
            .w_full()
            .h(54.)
            .px(18.)
            .gap(8.)
            .items_center()
            .child(label(
                format!(
                    "Audio   •   {} Hz   •   {:.2} s",
                    m.settings.audio,
                    m.timing.seconds(m.timing.count())
                ),
                12.,
                500.,
                0xf1bd76,
            ))
            .child(el().grow(1.))
            .child(button("place", "At playhead", |s| {
                if let Some(id) = s.monitor {
                    s.place(id, false)
                }
            }))
            .child(button("append", "Append", |s| {
                if let Some(id) = s.monitor {
                    s.place(id, true)
                }
            }));
    }
    if matches!(m.kind, MediaKind::Image | MediaKind::Psd) {
        let kind_label = if m.kind == MediaKind::Psd {
            "PSD"
        } else {
            "Still image"
        };
        return row()
            .w_full()
            .h(54.)
            .px(18.)
            .gap(8.)
            .items_center()
            .child(label(
                format!(
                    "{kind_label}   •   {} × {}   •   {:.1} s",
                    m.settings.width, m.settings.height, s.still_duration
                ),
                12.,
                500.,
                0xc6b6ff,
            ))
            .child(el().grow(1.))
            .child(label("Default (s)", 11., 500., 0xbfc1ce))
            .child(field("Still s", &s.still_field, |s| &mut s.still_field).w(62.))
            .child(button(
                "set-still-duration",
                "Set",
                Editor::apply_still_duration,
            ))
            .child(button("place", "At playhead", |s| {
                if let Some(id) = s.monitor {
                    s.place(id, false)
                }
            }))
            .child(button("append", "Append", |s| {
                if let Some(id) = s.monitor {
                    s.place(id, true)
                }
            }));
    }
    let count = m.timing.count();
    let width = w - 36.;
    let bar = el()
        .key("source-scrub")
        .size(width, 10.)
        .fill(Color::srgb(0x3e4050))
        .child(
            el().size(width * (m.cursor + 1) as f32 / count as f32, 10.)
                .fill(Color::srgb(0xb19bff)),
        )
        .on_drag(move |s: &mut Editor, d, tx| {
            s.pause();
            if let Some(m) = s.library.get_mut(&id) {
                m.cursor = ((d.x / width * count as f32) as i64).clamp(0, count - 1);
            }
            tx.request_poll();
        });
    col().w_full().h(54.).px(18.).child(bar).child(
        row()
            .w_full()
            .h(44.)
            .gap(6.)
            .items_center()
            .child(label(
                format!("Frame {}   •   {}–{}", m.cursor, m.first, m.end - 1),
                12.,
                500.,
                0xc6b6ff,
            ))
            .child(el().grow(1.))
            .child(button("back", "−1", |s| s.step(-1)))
            .child(play(s.playing))
            .child(button("next", "+1", |s| s.step(1)))
            .child(button("in", "In  I", |s| s.mark(false)))
            .child(button("out", "Out  O", |s| s.mark(true)))
            .child(button("place", "At playhead", |s| {
                if let Some(id) = s.monitor {
                    s.place(id, false)
                }
            }))
            .child(button("append", "Append", |s| {
                if let Some(id) = s.monitor {
                    s.place(id, true)
                }
            })),
    )
}

pub fn view(s: &Editor, cx: &mut Cx<Editor>) -> El {
    let (w, h) = cx.window_size();
    let dark = Color::srgb(0x191a21);
    let muted = 0xa9aab9;
    let logo = Shape::new()
        .fill(
            [[0., 4.], [9., 9.], [12., 22.], [3., 16.]],
            Color::srgb(0x8c71e8),
        )
        .fill(
            [[12., 0.], [16., 7.], [12., 18.], [8., 7.]],
            Color::srgb(0xe0d5ff),
        )
        .fill(
            [[24., 4.], [15., 9.], [12., 22.], [21., 16.]],
            Color::srgb(0xb198ff),
        );
    let mut header = row()
        .h(48.)
        .w_full()
        .items_center()
        .gap(8.)
        .px(16.)
        .fill(dark)
        .child(canvas(logo).size(24., 22.))
        .child(label("Crocus", 16., 600., 0xf3eeff))
        .child(el().w(1.).h(16.).fill(Color::srgb(0x41414c)))
        .child(
            button(
                "project",
                if s.is_dirty() {
                    "Project •  ▾"
                } else {
                    "Project  ▾"
                },
                |s| {
                    s.context_menu = None;
                    s.track_menu = None;
                    s.project_menu = !s.project_menu
                },
            )
            .fill(Color::srgb(if s.project_menu {
                0x49406c
            } else {
                0x2a2b34
            })),
        )
        .child(el().grow(1.));
    if let Some(job) = &s.export_job {
        header = header
            .child(label(job.status(), 12., 500., muted))
            .child(button("cancel-export", "Cancel", |s| {
                if let Some(job) = &s.export_job {
                    job.cancel()
                }
            }));
    } else if let Some(job) = &s.opening {
        let percent = job
            .preview
            .progress
            .percent
            .load(std::sync::atomic::Ordering::Relaxed);
        header = header
            .child(label(
                format!(
                    "{}  {}  {}%  (+{})",
                    short(&job.name, 16),
                    short(job.preview.opening, 20),
                    percent,
                    s.queue.len()
                ),
                12.,
                500.,
                muted,
            ))
            .child(button("cancel", "Cancel", |s| {
                s.opening = None;
                s.start_next();
            }));
    } else {
        let p = s.project.settings;
        let doc = if s.project_path.is_some() || s.is_dirty() {
            format!(
                "{}{}   •   ",
                short(&s.project_title(), 18),
                if s.is_dirty() { " *" } else { "" }
            )
        } else {
            String::new()
        };
        header = header.child(label(
            format!(
                "{doc}{} × {}  /  {:.3} fps  /  {} Hz",
                p.width,
                p.height,
                p.fps(),
                p.audio
            ),
            12.,
            500.,
            muted,
        ));
    }
    let review_h = if s.edit.pending.is_some() { 32. } else { 0. };
    let timeline_h = s.clamped_timeline_height(h);
    let lanes_h = timeline_h - crate::RULER_HEIGHT;
    let preview_h = h - 48. - 54. - crate::DIVIDER_HEIGHT - review_h - timeline_h - 30.;
    let mut overlays = Vec::new();
    let viewer = if let Some(intent) = &s.unsaved_prompt {
        el().key("unsaved-panel")
            .size(w, preview_h)
            .center()
            .child(unsaved_prompt_view(s, intent))
    } else if s.recovery_offer.is_some() {
        el().key("recovery-overlay")
            .size(w, preview_h)
            .center()
            .child(recovery_view(s))
    } else if let Some(next) = &s.edit.pending {
        placement_review(s, next, w, preview_h)
    } else {
        match s.panel {
            Panel::Monitor => monitor(s, w, preview_h, &mut overlays).key("monitor"),
            Panel::Export => el()
                .key("export-panel")
                .size(w, preview_h)
                .center()
                .child(export_panel(s)),
            Panel::Project => el()
                .key("setup-panel")
                .size(w, preview_h)
                .center()
                .child(project(s)),
        }
    };
    let (peak_l, peak_r, clipped) = s.audio_levels();
    let meter_bar = |peak: f32| {
        let w = (peak.clamp(0.0, 1.0) * 68.0).max(1.0);
        let color = if peak > 0.98 {
            0xff5a66
        } else if peak > 0.75 {
            0xf2c85b
        } else {
            0x67d89a
        };
        el().size(68., 5.)
            .radius(2.)
            .fill(Color::srgb(0x272935))
            .child(el().size(w, 5.).radius(2.).fill(Color::srgb(color)))
    };
    let mut meters = row().key("level-meter").items_center().gap(6.).child(
        col()
            .gap(3.)
            .child(meter_bar(peak_l))
            .child(meter_bar(peak_r)),
    );
    if clipped {
        meters = meters.child(
            el().key("clip-warning")
                .label("Audio clipped — click to clear")
                .role("button")
                .h(20.)
                .px(6.)
                .radius(4.)
                .fill(Color::srgb(0xc63442))
                .center()
                .on_press(|s: &mut Editor| {
                    if let Some(engine) = &s.audio_engine {
                        engine.clear_clip();
                    }
                })
                .child(label("CLIP", 9., 700., 0xffffff)),
        );
    }
    let tc = |n| format_timecode(n, s.timeline.fps());
    let transport =
        row()
            .w_full()
            .h(54.)
            .px(18.)
            .items_center()
            .gap(8.)
            .fill(dark)
            .child(label(tc(s.timeline.playhead()), 15., 600., 0xc6b6ff))
            .child(label(
                format!("/  {}", tc(s.timeline.content_end_frame())),
                13.,
                500.,
                muted,
            ))
            .child(el().grow(1.))
            .child(button("back", "−1 f", |s| s.step(-1)))
            .child(play(s.playing))
            .child(button("next", "+1 f", |s| s.step(1)))
            .child(el().grow(1.))
            .child(meters)
            .child(el().w(182.).center().child(label(
                match (
                    s.current_id(),
                    s.source(),
                    s.current_id().and_then(|id| s.previews.get(&id)?.shown),
                ) {
                    (Some(id), None, _) if s.offline.contains_key(&id) => "Media offline".into(),
                    (Some(id), None, _) if s.is_source_loading(id) => "Loading…".into(),
                    (_, None, _) => "Gap".into(),
                    (Some(id), _, _)
                        if s.library.get(&id).is_some_and(|m| {
                            matches!(m.kind, MediaKind::Image | MediaKind::Psd)
                        }) =>
                    {
                        let n = s.project.visible_layers(s.timeline.playhead()).len();
                        if n > 1 {
                            format!("Composite   •   {n} layers")
                        } else {
                            "Still image".into()
                        }
                    }
                    (_, Some(n), Some(shown)) if n == shown || s.playing => {
                        format!("Source frame   {shown}")
                    }
                    (_, Some(n), _) => format!("Seeking   {n}"),
                },
                13.,
                500.,
                0xdedee8,
            )));
    let transport = if s.unsaved_prompt.is_some() || s.recovery_offer.is_some() {
        el().key("panel-spacer").h(54.)
    } else if s.edit.pending.is_some() {
        row()
            .key("placement-review")
            .h(54.)
            .w_full()
            .px(16.)
            .gap(10.)
            .items_center()
            .child(label(
                "Dimmed   before      Teal   after",
                13.,
                600.,
                0xe8e3ff,
            ))
            .child(el().grow(1.))
            .child(button("cancel-edit", "Cancel    Esc", Editor::cancel))
            .child(button("apply-edit", "Apply    Enter", Editor::accept))
    } else if let Some(id) = s.monitor.filter(|_| s.panel == Panel::Monitor) {
        source_controls(s, id, w).key("source-controls")
    } else if s.panel != Panel::Monitor {
        el().key("panel-spacer").h(54.)
    } else {
        transport.key("timeline-controls")
    };
    let divider = el()
        .key("timeline-divider")
        .label("Resize timeline")
        .w_full()
        .h(crate::DIVIDER_HEIGHT)
        .cursor(Cursor::ResizeRow)
        .fill(Color::srgb(0x13141a))
        .hover(Color::srgb(0x3a3454))
        .center()
        .on_drag(move |s: &mut Editor, d, tx| s.timeline_divider_drag(h, d, tx))
        .child(el().w_full().h(1.).fill(Color::srgb(0x2a2c38)));
    let mut kit = Kit::neutral(true);
    kit.c.bg_base = Color::srgb(0x16171f);
    kit.c.layer_01 = dark;
    kit.c.border_muted = Color::srgb(0x30303d);
    kit.c.border_strong = Color::srgb(0x555467);
    let timeline = Timeline::new(|s: &mut Editor| &mut s.timeline)
        .key("sequence")
        .label("Sequence")
        .header_width(190.)
        .ruler_height(crate::RULER_HEIGHT)
        .on_playhead(|s, _, tx| s.edited(tx))
        .read_only(true)
        .track_header(|_, _, _| el())
        .build(&s.timeline, [w, timeline_h], &kit);
    let footer=row().h(30.).w_full().px(16.).items_center().fill(dark)
        .child(if s.notice.is_empty(){label("Space   Play / pause      ←  →   Step      X   Split      Right-click   Edit / Track menu      Ctrl + wheel   Zoom      0   Fit",11.,500.,muted)}else{label(short(&s.notice,92),12.,500.,0xff9999)})
        .child(el().grow(1.)).child(label(format!("{} selected   •   {}",s.timeline.selected_clips().len(),if s.edit.independent{"Independent"}else{"Linked"}),11.,500.,muted));
    let mut root = col()
        .w_full()
        .h_full()
        .fill(dark)
        .on_drop_files(|s: &mut Editor, files, tx| s.drop_paths(files.to_vec(), tx))
        .child(if s.edit.pending.is_some() {
            row().h(48.).px(18.).items_center().child(label(
                format!(
                    "Review {}   /   frame {}",
                    s.edit.mode.title(),
                    s.edit.pending.as_ref().unwrap().at
                ),
                16.,
                600.,
                0xe8e4ff,
            ))
        } else {
            header
        })
        .child(viewer)
        .child(transport)
        .child(divider)
        .child(if s.edit.pending.is_some() {
            el().h(review_h)
                .center()
                .fill(Color::srgb(0x13141a))
                .child(label(
                    "Only changed objects are listed. Frame ranges include both endpoints.",
                    12.,
                    500.,
                    muted,
                ))
        } else {
            el().h(0.)
        })
        .child(
            el().size(w, timeline_h)
                .on_secondary_press(move |s: &mut Editor, press: PointerPress, tx: &mut Tx| {
                    tx.instant();
                    s.pause();
                    s.project_menu = false;
                    s.track_menu = None;
                    let x = press.x - 190.;
                    let y = press.y - (h - 30. - lanes_h);
                    let target = if x >= 0. && y >= 0. {
                        use rune_kit_core::TimelineHit::*;
                        match s.timeline.hit_test(x, y) {
                            ClipBody { clip_id, .. }
                            | ClipTrimStart { clip_id, .. }
                            | ClipTrimEnd { clip_id, .. } => Some(clip_id.as_str().to_owned()),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    s.context_menu = Some((press.x, press.y, target));
                })
                .child(timeline)
                .child(track_rows(s, w, lanes_h))
                .child(timeline_corner(s))
                .child(lanes(s, w, lanes_h, &kit)),
        )
        .child(footer);
    if s.project_menu && s.edit.pending.is_none() {
        root = root.child(project_dropdown(s, w, h));
    }
    if s.context_menu.is_some()
        && s.edit.pending.is_none()
        && s.unsaved_prompt.is_none()
        && s.recovery_offer.is_none()
    {
        root = root.child(timeline_menu(s, w, h));
    }
    if s.track_menu.is_some()
        && s.edit.pending.is_none()
        && s.unsaved_prompt.is_none()
        && s.recovery_offer.is_none()
    {
        root = root.child(tracks_menu(s, w, h));
    }
    for overlay in overlays {
        root = root.child(overlay);
    }
    root
}

fn export_panel(s: &Editor) -> El {
    let get: [fn(&mut Editor) -> &mut TextEdit; 6] = [
        |s| &mut s.export_form.fields[0],
        |s| &mut s.export_form.fields[1],
        |s| &mut s.export_form.fields[2],
        |s| &mut s.export_form.fields[3],
        |s| &mut s.export_form.fields[4],
        |s| &mut s.export_form.fields[5],
    ];
    let input = |i: usize, key: &'static str| {
        col()
            .gap(4.)
            .child(label(key, 12., 500., 0xbfc1ce))
            .child(field(key, &s.export_form.fields[i], get[i]))
    };
    col()
        .gap(10.)
        .child(label("Export MP4   /   H.264", 18., 600., 0xeeeaff))
        .child(
            row()
                .gap(10.)
                .child(input(0, "Width"))
                .child(input(1, "Height"))
                .child(input(2, "FPS"))
                .child(input(3, "CRF · lower is finer")),
        )
        .child(
            row()
                .gap(10.)
                .child(input(4, "First frame"))
                .child(input(5, "End · exclusive"))
                .child(
                    col()
                        .gap(4.)
                        .child(label("Sound", 12., 500., 0xbfc1ce))
                        .child(button(
                            "export-audio",
                            if s.export_form.audio {
                                "AAC stereo"
                            } else {
                                "Silent"
                            },
                            |s| s.export_form.audio = !s.export_form.audio,
                        )),
                ),
        )
        .child(
            row()
                .gap(8.)
                .child(
                    menu_row(
                        "export-start",
                        "Choose destination…",
                        "",
                        Editor::choose_export,
                    )
                    .disabled(s.export_job.is_some())
                    .fill(Color::srgb(0x514477)),
                )
                .child(button(
                    "export-reset",
                    "Reset to full timeline",
                    Editor::show_export,
                ))
                .child(button("export-dismiss", "Back", |s| {
                    s.show_panel(Panel::Monitor)
                })),
        )
}
