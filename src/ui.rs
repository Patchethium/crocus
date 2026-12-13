use crate::Editor;
use rune::{canvas, col, el, row, text, Color, Cx, El, Shape, SurfaceFit, TextStyle};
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
        .on_press(action)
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
        .child(label(s.name.clone(), 13., 500., 0xd9dae6))
        .child(el().grow(1.));
    let preview_h = h - 48. - 54. - 44. - 148. - 30.;
    let mut viewer = el()
        .key("viewer")
        .w_full()
        .h(preview_h)
        .center()
        .fill(Color::srgb(0x090a0e));
    if let Some(p) = &s.preview {
        if let Some(error) = &p.error {
            viewer = viewer.child(label(error.clone(), 14., 500., 0xff9c99));
        } else if s.count == 0 {
            viewer = viewer.child(label(p.opening, 14., 500., muted));
        } else if s.source().is_some() {
            viewer = viewer.native_surface(&p.surface, SurfaceFit::Fit);
        }
        if p.size.0 > 0 {
            header = header.child(label(
                format!(
                    "{} × {}    /    {:.2} fps    /    {} frames",
                    p.size.0,
                    p.size.1,
                    s.timeline.fps(),
                    s.count
                ),
                12.,
                500.,
                muted,
            ));
        }
    } else {
        viewer = viewer.child(label("Drop a video here to start", 16., 500., muted));
    }
    if s.preview.as_ref().is_none_or(|p| p.error.is_some()) {
        viewer = viewer.on_drop_files(|s: &mut Editor, files, _| {
            if let Some(path) = files.first() {
                *s = Editor {
                    wake: s.wake.clone(),
                    ..Editor::new()
                };
                s.open(crate::Input::File(path.clone()));
            }
        });
    }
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
            match (s.source(), s.preview.as_ref().and_then(|p| p.shown)) {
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
    let tools = row()
        .w_full()
        .h(44.)
        .px(16.)
        .gap(7.)
        .items_center()
        .fill(Color::srgb(0x13141a))
        .child(label("Timeline", 13., 600., 0xf1f0fa))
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
        .on_transaction(|s, _, tx| s.edited(tx))
        .build(&s.timeline, [w, 148.], &kit);
    let footer=row().h(30.).w_full().px(16.).items_center().fill(dark)
        .child(label("Space   Play / pause      ←  →   Step      X   Split      Ctrl + wheel   Zoom      0   Fit",11.,500.,muted))
        .child(el().grow(1.)).child(label("Video only",11.,500.,muted));
    col()
        .w_full()
        .h_full()
        .fill(dark)
        .child(header)
        .child(viewer)
        .child(transport)
        .child(tools)
        .child(timeline)
        .child(footer)
}
