use crate::{Editor, Panel};
use rune::{canvas, col, el, row, text, Color, Cx, El, Shape, SurfaceFit, TextStyle};
use rune::{text_input, FileDialogOptions, ScrollSpec, TextEdit, Tx};
use rune_kit_core::{format_timecode, Kit, Timeline};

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
        .px(12.)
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
fn tracks(s: &Editor, h: f32) -> El {
    let mut list = col()
        .w(208.)
        .h(h - 32.)
        .gap(4.)
        .scroll(ScrollSpec::default());
    for t in &s.project.tracks {
        let id = t.id.clone();
        let title = format!(
            "{}{}{}",
            short(&t.name, 15),
            if t.locked { "  • Locked" } else { "" },
            if t.hidden { "  • Hidden" } else { "" }
        );
        list = list.child(
            el().key(format!("track-{id}"))
                .h(34.)
                .px(8.)
                .radius(5.)
                .items_center()
                .fill(Color::srgb(if id == s.track { 0x49406c } else { 0x23252f }))
                .on_press(move |s: &mut Editor| s.select_track(id.clone()))
                .child(label(title, 12., 500., 0xeeeeff)),
        );
    }
    let t = s.project.track(&s.track);
    let actions = col()
        .gap(10.)
        .child(label(
            "Destination track   /   top track wins",
            15.,
            600.,
            0xeeeaff,
        ))
        .child(
            row()
                .gap(6.)
                .child(field("Name", &s.rename, |s| &mut s.rename))
                .child(button("rename", "Rename", |s| {
                    let name = s.rename.text.trim();
                    if !name.is_empty() {
                        s.project.track_mut(&s.track).name = name.into();
                        s.sync_track();
                    }
                }))
                .child(button("add-track", "+ Track", Editor::add_track)),
        )
        .child(
            row()
                .gap(6.)
                .child(button("raise", "Up", |s| s.reorder(-1)))
                .child(button("lower", "Down", |s| s.reorder(1)))
                .child(button(
                    "lock",
                    if t.locked { "Unlock" } else { "Lock" },
                    |s| {
                        let t = s.project.track_mut(&s.track);
                        t.locked = !t.locked;
                        s.sync_track();
                        s.confirm = false;
                    },
                ))
                .child(button(
                    "hide",
                    if t.hidden { "Show" } else { "Hide" },
                    |s| {
                        let t = s.project.track_mut(&s.track);
                        t.hidden = !t.hidden;
                        s.sync_track();
                    },
                )),
        )
        .child(
            row()
                .gap(6.)
                .child(button(
                    "remove",
                    if s.confirm {
                        "Delete track and clips?"
                    } else {
                        "Remove"
                    },
                    Editor::remove_track,
                ))
                .child(button("done", "Done", |s| s.show_panel(Panel::Monitor))),
        );
    row().gap(24.).items_center().child(list).child(actions)
}
fn bin(s: &Editor, h: f32) -> El {
    let mut list = col()
        .w(250.)
        .h(h - 42.)
        .gap(4.)
        .scroll(ScrollSpec::default());
    for (&id, m) in &s.library {
        let mut thumb = el().size(72., 42.).fill(Color::srgb(0x101119));
        if let Some(p) = s.previews.get(&id) {
            thumb = thumb.native_surface(&p.thumbnail, SurfaceFit::Fit);
        }
        let meta = format!(
            "{} × {}   {:.2} fps",
            m.settings.width,
            m.settings.height,
            m.settings.fps()
        );
        let desc = format!(
            "{}   •   {:.2} s",
            m.format,
            m.timing.seconds(m.timing.count())
        );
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
                .on_press(move |s: &mut Editor, tx: &mut Tx| {
                    tx.instant();
                    s.pause();
                    s.monitor = Some(id);
                    s.notice.clear();
                })
                .child(thumb)
                .child(
                    col()
                        .gap(3.)
                        .child(label(short(&m.name(), 21), 12., 600., 0xf1efff))
                        .child(label(meta, 11., 500., 0xbbbdca))
                        .child(label(desc, 11., 500., 0xbbbdca)),
                ),
        );
    }
    if s.library.is_empty() {
        list = list.child(label("Drop videos or choose Import", 13., 500., 0xb5b7c5));
    }
    col()
        .w(272.)
        .h(h)
        .px(11.)
        .fill(Color::srgb(0x15161e))
        .child(
            row()
                .h(42.)
                .items_center()
                .child(label(
                    format!("Media   {}", s.library.len()),
                    14.,
                    600.,
                    0xebe9fa,
                ))
                .child(el().grow(1.))
                .child(button("program", "Timeline", |s| {
                    s.pause();
                    s.monitor = None;
                })),
        )
        .child(list)
}
fn monitor(s: &Editor, w: f32, h: f32) -> El {
    let width = w - 272.;
    let mut area = el()
        .key("viewer")
        .size(width, h)
        .center()
        .fill(Color::srgb(0x090a0e));
    if let Some(id) = s.current_id() {
        if let Some(p) = s.previews.get(&id) {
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
                area = area.child(
                    el().size(vw, vh)
                        .fill(Color::srgb(0))
                        .native_surface(&p.surface, SurfaceFit::Fit),
                );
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
    row().h(h).child(bin(s, h)).child(area)
}
fn source_controls(s: &Editor, id: crate::SourceId, w: f32) -> El {
    let m = &s.library[&id];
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
        .gap(12.)
        .px(18.)
        .fill(dark)
        .child(canvas(logo).size(24., 22.))
        .child(label("Crocus", 16., 600., 0xf3eeff))
        .child(el().w(1.).h(16.).fill(Color::srgb(0x41414c)))
        .child(button("project", "New project", |s| {
            s.show_panel(Panel::Project)
        }))
        .child(
            el().key("import")
                .label("Import videos")
                .role("button")
                .h(29.)
                .px(13.)
                .center()
                .radius(6.)
                .fill(Color::srgb(0xbca9ff))
                .child(label("+ Import", 12., 600., 0x1d1434))
                .on_press(|_: &mut Editor, tx: &mut Tx| {
                    tx.open_files(
                        FileDialogOptions {
                            title: "Import videos".into(),
                            ..Default::default()
                        },
                        |s: &mut Editor, result, _| match result {
                            Ok(Some(files)) => s.enqueue(files),
                            Ok(None) => {}
                            Err(e) => s.notice = e.to_string(),
                        },
                    );
                }),
        )
        .child(el().grow(1.));
    if let Some(job) = &s.opening {
        let percent = job
            .preview
            .progress
            .percent
            .load(std::sync::atomic::Ordering::Relaxed);
        header = header
            .child(label(
                format!(
                    "{}  {}  {}%  (+{})",
                    short(&job.name, 18),
                    short(job.preview.opening, 23),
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
        header = header.child(label(
            format!(
                "{} × {}    /    {:.3} fps    /    {} Hz",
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
    let preview_h = h - 48. - 54. - 44. - 148. - 30.;
    let viewer = match s.panel {
        Panel::Monitor => monitor(s, w, preview_h).key("monitor"),
        Panel::Project => el()
            .key("setup-panel")
            .size(w, preview_h)
            .center()
            .child(project(s)),
        Panel::Tracks => el()
            .key("tracks-panel")
            .size(w, preview_h)
            .center()
            .child(tracks(s, preview_h)),
    };
    let tc = |n| format_timecode(n, s.timeline.fps());
    let transport = row()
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
        .child(el().w(182.).center().child(label(
            match (
                s.source(),
                s.current_id().and_then(|id| s.previews.get(&id)?.shown),
            ) {
                (None, _) => "Gap".into(),
                (Some(n), Some(shown)) if n == shown || s.playing => {
                    format!("Source frame   {shown}")
                }
                (Some(n), _) => format!("Seeking   {n}"),
            },
            13.,
            500.,
            0xdedee8,
        )));
    let transport = if let Some(id) = s.monitor.filter(|_| s.panel == Panel::Monitor) {
        source_controls(s, id, w).key("source-controls")
    } else if s.panel != Panel::Monitor {
        el().key("panel-spacer").h(54.)
    } else {
        transport.key("timeline-controls")
    };
    let tools = row()
        .w_full()
        .h(44.)
        .px(16.)
        .gap(7.)
        .items_center()
        .fill(Color::srgb(0x13141a))
        .child(button("tracks", "Tracks", |s| s.show_panel(Panel::Tracks)))
        .child(label(
            short(&s.project.track(&s.track).name, 16),
            12.,
            500.,
            0xbaa8ff,
        ))
        .child(el().w(12.))
        .child(button("split", "Split   X", Editor::split))
        .child(button(
            "snap",
            if s.timeline.snap_config().enabled {
                "Snap on"
            } else {
                "Snap off"
            },
            |s| {
                s.timeline
                    .set_snap_enabled(!s.timeline.snap_config().enabled)
            },
        ))
        .child(el().grow(1.))
        .child(button("zoom-out", "−", |s| s.zoom(0.5)))
        .child(button("fit", "Fit", |s| {
            s.timeline.fit_content(12.);
        }))
        .child(button("zoom-in", "+", |s| s.zoom(2.)));
    let mut kit = Kit::neutral(true);
    kit.c.bg_base = Color::srgb(0x16171f);
    kit.c.layer_01 = dark;
    kit.c.border_muted = Color::srgb(0x30303d);
    kit.c.border_strong = Color::srgb(0x555467);
    let timeline = Timeline::new(|s: &mut Editor| &mut s.timeline)
        .key("sequence")
        .label("Sequence")
        .header_width(190.)
        .ruler_height(32.)
        .on_playhead(|s, _, tx| s.edited(tx))
        .on_transaction(Editor::transaction)
        .build(&s.timeline, [w, 148.], &kit);
    let footer=row().h(30.).w_full().px(16.).items_center().fill(dark)
        .child(if s.notice.is_empty(){label("Space   Play / pause      ←  →   Step      X   Split      Ctrl + wheel   Zoom      0   Fit",11.,500.,muted)}else{label(short(&s.notice,92),12.,500.,0xff9999)})
        .child(el().grow(1.)).child(label("Video only",11.,500.,muted));
    col()
        .w_full()
        .h_full()
        .fill(dark)
        .on_drop_files(|s: &mut Editor, files, _| s.enqueue(files.iter().cloned()))
        .child(header)
        .child(viewer)
        .child(transport)
        .child(tools)
        .child(timeline)
        .child(footer)
}
