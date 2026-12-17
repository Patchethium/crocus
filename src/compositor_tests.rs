use crate::{
    compositor::{self, FitMode, ImageFrame, Transform},
    editing::Action,
    media::{Media, MediaKind, Timing},
    project::Settings,
    ui, Editor,
};
use rune::{Env, Runtime, TextEdit, Tx};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

static DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "crocus-comp-{tag}-{}-{}",
            std::process::id(),
            DIR_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run_ffmpeg(args: &[&str]) {
    let out = Command::new("ffmpeg")
        .args(args)
        .output()
        .expect("ffmpeg must be installed for tests");
    assert!(
        out.status.success(),
        "ffmpeg failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn px(buf: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * w + x) * 4) as usize;
    [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
}

#[test]
fn png_with_transparency_and_jpeg_decode_cleanly() {
    let dir = TempDir::new("decode");
    let png_path = dir.path().join("logo.png");
    let jpg_path = dir.path().join("photo.jpg");

    // Generate a 64x32 RGBA PNG: left half opaque red, right half fully transparent.
    run_ffmpeg(&[
        "-y",
        "-f",
        "lavfi",
        "-i",
        "color=c=red@1.0:s=64x32:d=1,format=rgba,geq=r='if(lt(X,32),255,0)':g='0':b='0':a='if(lt(X,32),255,0)'",
        "-frames:v",
        "1",
        png_path.to_str().unwrap(),
    ]);
    // Generate a 64x32 JPEG: solid blue.
    run_ffmpeg(&[
        "-y",
        "-f",
        "lavfi",
        "-i",
        "color=c=blue:s=64x32:d=1",
        "-frames:v",
        "1",
        jpg_path.to_str().unwrap(),
    ]);

    assert!(compositor::is_image_file(&png_path));
    assert!(compositor::is_image_file(&jpg_path));

    let (png, png_fmt) = compositor::decode_image(&png_path).unwrap();
    assert_eq!((png.width, png.height), (64, 32));
    assert_eq!(png_fmt, "png");
    // Left side opaque red (BGRA: [0, 0, 255, 255])
    let left = px(&png.bgra, 64, 8, 16);
    assert!(left[2] > 240 && left[0] < 10 && left[3] == 255, "{left:?}");
    // Right side fully transparent (a == 0)
    let right = px(&png.bgra, 64, 48, 16);
    assert_eq!(right[3], 0, "{right:?}");

    let (jpg, _) = compositor::decode_image(&jpg_path).unwrap();
    assert_eq!((jpg.width, jpg.height), (64, 32));
    let center = px(&jpg.bgra, 64, 32, 16);
    assert!(
        center[0] > 200 && center[2] < 30 && center[3] == 255,
        "{center:?}"
    );
}

#[test]
fn compositing_layers_transforms_opacity_rotation_fit_and_fill() {
    // 40x20 green background (2:1 aspect ratio)
    let mut bg = ImageFrame::new(40, 20, vec![0; 40 * 20 * 4]);
    for p in bg.bgra.chunks_exact_mut(4) {
        p.copy_from_slice(&[0, 200, 0, 255]);
    }
    // 20x20 red square overlay with left half opaque, right half transparent
    let mut fg = ImageFrame::new(20, 20, vec![0; 20 * 20 * 4]);
    for y in 0..20 {
        for x in 0..20 {
            let i = (y * 20 + x) * 4;
            if x < 10 {
                fg.bgra[i..i + 4].copy_from_slice(&[0, 0, 200, 255]);
            }
        }
    }

    // 1. Fit vs Fill on a 40x40 square canvas with 40x20 (2:1) background
    let fit_out = compositor::composite(40, 40, &[(&bg, Transform::default())]);
    // Top row (y=2) is letterbox black; center (y=20) is green
    assert_eq!(px(&fit_out, 40, 20, 2), [0, 0, 0, 255]);
    assert_eq!(px(&fit_out, 40, 20, 20), [0, 200, 0, 255]);

    let fill_t = Transform {
        fit: FitMode::Fill,
        ..Default::default()
    };
    let fill_out = compositor::composite(40, 40, &[(&bg, fill_t)]);
    // Fill covers the top row too!
    assert_eq!(px(&fill_out, 40, 20, 2), [0, 200, 0, 255]);

    // 2. Multi-layer with transparency + 50% opacity + position offset
    let overlay_t = Transform {
        x: 0.0,
        y: 0.0,
        scale_x: 1.0,
        scale_y: 1.0,
        lock_aspect: true,
        rotation: 0.0,
        opacity: 0.5,
        fit: FitMode::Fit,
    };
    let out = compositor::composite(40, 20, &[(&bg, Transform::default()), (&fg, overlay_t)]);
    // Left half of centered 20x20 overlay (x=14, y=10) blends 50% red (200) over green (200)
    let blended = px(&out, 40, 14, 10);
    assert!((blended[1] as i32 - 100).abs() <= 2, "{blended:?}");
    assert!((blended[2] as i32 - 100).abs() <= 2, "{blended:?}");
    // Right half of overlay (x=25, y=10) is transparent -> pure green background
    assert_eq!(px(&out, 40, 25, 10), [0, 200, 0, 255]);
    // Outside overlay (x=4, y=10) -> pure green background
    assert_eq!(px(&out, 40, 4, 10), [0, 200, 0, 255]);

    // 3. 90-degree rotation turns left-half red into top-half red
    let rot_t = Transform {
        rotation: 90.0,
        ..Default::default()
    };
    let rot_out = compositor::composite(40, 20, &[(&bg, Transform::default()), (&fg, rot_t)]);
    // Top half of centered 20x20 (x=20, y=5) is now red
    assert_eq!(px(&rot_out, 40, 20, 5), [0, 0, 200, 255]);
    // Bottom half of centered 20x20 (x=20, y=15) is transparent -> green
    assert_eq!(px(&rot_out, 40, 20, 15), [0, 200, 0, 255]);
}

#[test]
fn still_default_duration_and_stretching_both_edges() {
    let mut editor = Editor::new();
    editor.still_field = TextEdit::new("2.5");
    editor.apply_still_duration();
    assert_eq!(editor.still_duration, 2.5);

    let still = Media {
        path: "logo.png".into(),
        kind: MediaKind::Image,
        stream: 0,
        format: "png".into(),
        settings: Settings {
            width: 320,
            height: 180,
            rate: (30, 1),
            audio: 48000,
        },
        timing: Timing::new(vec![0], (1, 30), 1, (30, 1)),
        cursor: 0,
        first: 0,
        end: 1,
    };
    let id = editor.import(still);
    editor.timeline.set_playhead(30);
    editor.place(id, false);
    assert_eq!(editor.project.track("base").objects.len(), 1);
    let obj = &editor.project.track("base").objects[0];
    assert_eq!((obj.start, obj.duration), (30, 75));

    // Stretch left edge earlier (from 30 to 10 -> duration 95) and right edge later (duration 200)
    let mut snap = editor.snapshot();
    snap.tracks[1].objects[0].start = 10;
    snap.tracks[1].objects[0].duration = 95;
    assert!(editor.validate(&snap).is_ok());
    editor.commit(snap);

    let mut snap = editor.snapshot();
    snap.tracks[1].objects[0].duration = 200;
    assert!(editor.validate(&snap).is_ok());
    editor.commit(snap);

    let stretched = &editor.project.track("base").objects[0];
    assert_eq!((stretched.start, stretched.duration), (10, 200));
}

#[test]
fn roadmap_verify_transparent_logo_over_video_cut_and_photo_in_gap_survives_save_reopen() {
    let dir = TempDir::new("verify-m4");
    let video_path = dir.path().join("clip.mp4");
    let logo_path = dir.path().join("logo.png");
    let photo_path = dir.path().join("photo.jpg");

    run_ffmpeg(&[
        "-y",
        "-f",
        "lavfi",
        "-i",
        "color=c=blue:s=160x90:r=30:d=1",
        "-pix_fmt",
        "yuv420p",
        "-c:v",
        "libx264",
        "-g",
        "10",
        video_path.to_str().unwrap(),
    ]);
    run_ffmpeg(&[
        "-y",
        "-f",
        "lavfi",
        "-i",
        "color=c=red@1.0:s=80x45:d=1,format=rgba,geq=r='if(lt(X,40),255,0)':g='0':b='0':a='if(lt(X,40),255,0)'",
        "-frames:v",
        "1",
        logo_path.to_str().unwrap(),
    ]);
    run_ffmpeg(&[
        "-y",
        "-f",
        "lavfi",
        "-i",
        "color=c=green:s=160x90:d=1",
        "-frames:v",
        "1",
        photo_path.to_str().unwrap(),
    ]);

    let mut editor = Editor::new();
    editor.wake = Some(std::sync::Arc::new(|| {}));
    editor.enqueue([video_path.clone(), logo_path.clone(), photo_path.clone()]);

    let drain = |ed: &mut Editor| {
        let mut tx = Tx::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while ed.opening.is_some() || !ed.queue.is_empty() {
            ed.update_import(&mut tx);
            assert!(std::time::Instant::now() < deadline, "import timed out");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    drain(&mut editor);
    assert_eq!(editor.library.len(), 3);

    let (vid_id, logo_id, photo_id) = (
        crate::project::SourceId(1),
        crate::project::SourceId(2),
        crate::project::SourceId(3),
    );
    assert_eq!(editor.library[&vid_id].kind, MediaKind::Video);
    assert_eq!(editor.library[&logo_id].kind, MediaKind::Image);
    assert_eq!(editor.library[&photo_id].kind, MediaKind::Image);

    // Place video [0, 30), split at 10, move right half to [20, 40) -> gap [10, 20)
    editor.place(vid_id, false);
    editor.timeline.set_playhead(10);
    editor.command(Action::Split);
    let right_id = editor.project.track("base").objects[1].id.clone();
    editor
        .project
        .move_object("base", "base", &right_id, 20, 20, 0);
    editor.sync_object("base", 1);

    // Place full-frame photo in the gap [10, 20) on Track 1 (base)
    editor.still_duration = 10.0 / 30.0;
    editor.timeline.set_playhead(10);
    editor.place(photo_id, false);

    // Place transparent logo over the cut [5, 25) on Track 2 (upper)
    editor.select_track("upper".into());
    editor.still_duration = 20.0 / 30.0;
    editor.timeline.set_playhead(5);
    editor.place(logo_id, false);

    // Edit logo width/height, position & opacity through the Object Parameters sidebar
    let logo_obj_id = editor.project.track("upper").objects[0].id.clone();
    editor.select([logo_obj_id.clone()].into());
    editor.toggle_inspector();
    assert!(editor.inspector_open);
    // Base size of 80x45 on 160x90 canvas in Fit mode is 160x90 -> setting width to 80 gives 0.5x scale (80x45)
    editor.inspector_fields[0] = TextEdit::new("80");
    editor.inspector_fields[2] = TextEdit::new("12");
    editor.inspector_fields[3] = TextEdit::new("-8");
    editor.inspector_fields[4] = TextEdit::new("0");
    editor.inspector_fields[5] = TextEdit::new("80");
    editor.apply_inspector();

    let project_path = dir.path().join("composite.crocus");
    assert!(editor.save_to(project_path.clone()));

    // Reopen in a fresh Editor and verify first/last visible frames + saved transform
    let mut reopened = Editor::new();
    reopened.wake = Some(std::sync::Arc::new(|| {}));
    assert!(reopened.open_project_file(project_path));
    drain(&mut reopened);

    let saved_logo = &reopened.project.track("upper").objects[0];
    assert_eq!((saved_logo.start, saved_logo.duration), (5, 20));
    assert_eq!(saved_logo.keyframes.len(), 2);
    assert_eq!(saved_logo.transform_at(24), Transform::default());
    let saved_t = saved_logo.transform_at(5);
    assert_eq!(saved_t.x, 12.0);
    assert_eq!(saved_t.y, -8.0);
    assert!((saved_t.scale_x - 0.5).abs() < 1e-6);
    assert!((saved_t.scale_y - 0.5).abs() < 1e-6);
    assert_eq!(saved_t.opacity, 0.8);
    assert_eq!(saved_t.fit, FitMode::Fit);

    // Check first and last visible frames of the logo [5, 25) and photo [10, 20)
    assert_eq!(reopened.project.visible_layers(4).len(), 1); // video only
    assert_eq!(reopened.project.visible_layers(5).len(), 2); // logo + video (first logo frame)
    assert_eq!(reopened.project.visible_layers(9).len(), 2); // logo + video (last frame before gap)
    assert_eq!(reopened.project.visible_layers(10).len(), 2); // logo + photo (first photo frame)
    assert_eq!(reopened.project.visible_layers(19).len(), 2); // logo + photo (last photo frame)
    assert_eq!(reopened.project.visible_layers(20).len(), 2); // logo + video (after gap)
    assert_eq!(reopened.project.visible_layers(24).len(), 2); // logo + video (last logo frame)
    assert_eq!(reopened.project.visible_layers(25).len(), 1); // video only (after logo)

    // Verify Object Parameters sidebar + chain button + sliders + viewer anchors render in Rune Runtime
    let mut rt = Runtime::new(
        reopened,
        ui::view,
        (1120., 760.),
        Env {
            system_dark: true,
            scale: 1.,
        },
    );
    rt.frame(0.);
    assert!(rt.find("layer").is_none());
    let [lane_left, lane_top, _, _] = rt.presented("edit-lanes").unwrap().0;
    // Double-clicking empty lane space does not open the inspector.
    let empty_x = lane_left + rt.state.timeline.frame_to_x(35.);
    let upper_y = lane_top + crate::LANE_HEIGHT * 0.5;
    rt.pointer_down(empty_x, upper_y);
    rt.pointer_up(empty_x, upper_y);
    rt.frame(0.02);
    rt.pointer_down(empty_x, upper_y);
    rt.pointer_up(empty_x, upper_y);
    rt.frame(0.04);
    assert!(rt.find("inspector-panel").is_none());
    // Double-clicking the logo clip on Track 2 opens the Object Parameters inspector.
    let logo_x = lane_left + rt.state.timeline.frame_to_x(15.);
    rt.pointer_down(logo_x, upper_y);
    rt.pointer_up(logo_x, upper_y);
    rt.frame(0.06);
    rt.pointer_down(logo_x, upper_y);
    rt.pointer_up(logo_x, upper_y);
    rt.frame(0.08);
    assert!(rt.find("inspector-panel").is_some());
    assert!(rt.find("lock-aspect").is_some());
    assert!(rt.find("slider-width").is_some());
    assert!(rt.find("slider-height").is_some());
    assert!(rt.find("fit-mode").is_some());
    assert!(rt.find("fill-mode").is_some());
    rt.click("close-inspector");
    rt.frame(0.10);
    assert!(rt.find("inspector-panel").is_none());
    assert!(rt.find("monitor").is_some());
}

#[test]
fn width_height_chain_lock_sliders_and_on_screen_anchor_drag() {
    let mut editor = Editor::new();
    let still = Media {
        path: "card.png".into(),
        kind: MediaKind::Image,
        stream: 0,
        format: "png".into(),
        settings: Settings {
            width: 1920,
            height: 1080,
            rate: (30, 1),
            audio: 48000,
        },
        timing: Timing::new(vec![0], (1, 30), 1, (30, 1)),
        cursor: 0,
        first: 0,
        end: 1,
    };
    let id = editor.import(still);
    editor.place(id, false);
    editor.toggle_inspector();

    let mut rt = Runtime::new(
        editor,
        ui::view,
        (1120., 760.),
        Env {
            system_dark: true,
            scale: 1.,
        },
    );
    rt.frame(0.);

    // 1. Aspect ratio locked by default: stepping width scales height proportionally (16:9).
    rt.click("w-dec");
    rt.frame(0.02);
    let (_, _, t_locked, _, (pw, ph)) = rt.state.inspector_info().unwrap();
    assert!(t_locked.lock_aspect);
    assert!((pw - 1910.0).abs() < 1.0, "pw={pw}");
    assert!((ph - 1074.375).abs() < 1.0, "ph={ph}");

    // 2. Click chain button to unlock aspect ratio: changing width leaves height unchanged!
    rt.click("lock-aspect");
    rt.frame(0.04);
    rt.state.step_layer_width(-200.0);
    let (_, _, t_free, _, (pw2, ph2)) = rt.state.inspector_info().unwrap();
    assert!(!t_free.lock_aspect);
    assert!((pw2 - 1710.0).abs() < 1.0, "pw2={pw2}");
    assert!(
        (ph2 - ph).abs() < 1.0,
        "height must remain unchanged when unlocked: {ph2} vs {ph}"
    );

    // 3. Drag the opacity slider to ~50%
    let (sx, sy) = rt.find("slider-opacity").unwrap();
    rt.pointer_down(sx, sy);
    rt.pointer_move(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.06);
    let (_, _, t_slider, _, _) = rt.state.inspector_info().unwrap();
    assert!(
        (t_slider.opacity - 0.5).abs() <= 0.05,
        "opacity={}",
        t_slider.opacity
    );

    // 4. Undo reverts the entire slider drag as one action
    rt.state.command(Action::Undo);
    let (_, _, t_undone, _, _) = rt.state.inspector_info().unwrap();
    assert!((t_undone.opacity - 1.0).abs() < 1e-6);

    // 5. On-screen anchor drag: move center by (+20, +10) screen pixels and verify x/y changed
    let before_xy = (t_undone.x, t_undone.y);
    let mut tx = Tx::default();
    let vw = 480.0f32;
    let vh = 270.0f32;
    for (phase, x, y) in [
        (rune::Phase::Down, vw * 0.5, vh * 0.5),
        (rune::Phase::Move, vw * 0.5 + 20.0, vh * 0.5 + 10.0),
        (rune::Phase::Up, vw * 0.5 + 20.0, vh * 0.5 + 10.0),
    ] {
        rt.state.viewer_drag_at(vw, vh, phase, x, y, &mut tx);
    }
    let (_, _, t_moved, _, _) = rt.state.inspector_info().unwrap();
    assert!(t_moved.x > before_xy.0 + 70.0, "x={}", t_moved.x);
    assert!(t_moved.y > before_xy.1 + 35.0, "y={}", t_moved.y);
}

#[test]
fn composite_fast_paths_reuse_buffer_and_convert_rgb() {
    let mut src = ImageFrame::new(4, 4, vec![0; 4 * 4 * 4]);
    for y in 0..4 {
        for x in 0..4 {
            let i = (y * 4 + x) * 4;
            src.bgra[i..i + 4].copy_from_slice(&[
                (x * 10) as u8,
                (y * 10) as u8,
                (x + y) as u8,
                255,
            ]);
        }
    }

    // Full-canvas identity copy is exact and reuses the destination allocation.
    let mut dst = vec![9u8; 17];
    compositor::composite_into(4, 4, &[(&src, Transform::default())], &mut dst);
    assert_eq!(dst, src.bgra);

    // A 1:1 layer at an integer offset keeps background opaque black and copies pixels.
    let small = ImageFrame::new(
        2,
        2,
        vec![1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255],
    );
    // Fit base is 2 on the 4x4 canvas; scale 0.5 makes the layer map 1:1 at (2, 0).
    let offset = Transform {
        x: 1.0,
        y: -1.0,
        scale_x: 0.5,
        scale_y: 0.5,
        ..Default::default()
    };
    compositor::composite_into(4, 4, &[(&small, offset)], &mut dst);
    assert_eq!(dst.len(), 4 * 4 * 4);
    assert_eq!(px(&dst, 4, 0, 0), [0, 0, 0, 255]);
    assert_eq!(px(&dst, 4, 2, 0), [1, 2, 3, 255]);
    assert_eq!(px(&dst, 4, 3, 1), [10, 11, 12, 255]);
    assert_eq!(px(&dst, 4, 1, 0), [0, 0, 0, 255]);

    // Transparent full-canvas pixels blend against the opaque black canvas.
    let mut clear = ImageFrame::new(2, 2, vec![0; 2 * 2 * 4]);
    clear.bgra[4..8].copy_from_slice(&[0, 0, 200, 255]);
    let out = compositor::composite(2, 2, &[(&clear, Transform::default())]);
    assert_eq!(px(&out, 2, 0, 0), [0, 0, 0, 255]);
    assert_eq!(px(&out, 2, 1, 0), [0, 0, 200, 255]);

    // RGB24 conversion writes BGRA in one pass and preserves dimensions.
    let rgb = [10u8, 20, 30, 40, 50, 60];
    let frame = crate::video::Frame {
        width: 2,
        height: 1,
        rgb: &rgb,
    };
    let mut converted = Vec::new();
    compositor::rgb_to_bgra_into(&frame, &mut converted);
    assert_eq!(converted, [30, 20, 10, 255, 60, 50, 40, 255]);
    let image = ImageFrame::from_rgb(frame);
    assert_eq!((image.width, image.height), (2, 1));
    assert_eq!(image.bgra, converted);
}

#[test]
fn mipmap_downscaling_avoids_aliasing() {
    // 16x16 image with 1px white vertical stripes every 4 columns (average luminance = 255 / 4).
    // Plain 2x2 bilinear sampling at 0.25x skips every white column and outputs solid black.
    let mut bgra = vec![0u8; 16 * 16 * 4];
    for y in 0..16 {
        for x in 0..16 {
            let i = (y * 16 + x) * 4;
            let v = if x % 4 == 0 { 255 } else { 0 };
            bgra[i..i + 4].copy_from_slice(&[v, v, v, 255]);
        }
    }
    let frame = ImageFrame::new(16, 16, bgra);

    // Downscaling to 4x4 (0.25x) samples the GPU mip chain and preserves average brightness.
    let out = compositor::composite(4, 4, &[(&frame, Transform::default())]);
    for y in 0..4 {
        for x in 0..4 {
            let p = px(&out, 4, x, y);
            assert!(
                (p[0] as i32 - 64).abs() <= 2
                    && (p[1] as i32 - 64).abs() <= 2
                    && (p[2] as i32 - 64).abs() <= 2
                    && p[3] == 255,
                "unexpected pixel at ({x}, {y}): {p:?}"
            );
        }
    }

    // Rotating 90 degrees while downscaling also uses the mip level.
    let rot = Transform {
        rotation: 90.0,
        ..Default::default()
    };
    let rot_out = compositor::composite(4, 4, &[(&frame, rot)]);
    let center = px(&rot_out, 4, 2, 2);
    assert!((center[0] as i32 - 64).abs() <= 2, "{center:?}");
}

#[test]
fn mipmap_uses_alpha_weighting_and_handles_odd_dimensions() {
    // Alternating opaque red and transparent black columns.
    // Alpha-weighted averaging yields 50% pure red rather than 50% dark red.
    let mut fg_bgra = vec![0u8; 4 * 4 * 4];
    for y in 0..4 {
        for x in 0..4 {
            let i = (y * 4 + x) * 4;
            if x % 2 == 0 {
                fg_bgra[i..i + 4].copy_from_slice(&[0, 0, 255, 255]);
            }
        }
    }
    let fg = ImageFrame::new(4, 4, fg_bgra);
    let white = ImageFrame::new(2, 2, vec![255; 2 * 2 * 4]);
    let out = compositor::composite(
        2,
        2,
        &[(&white, Transform::default()), (&fg, Transform::default())],
    );
    let blended = px(&out, 2, 0, 0);
    assert!(
        blended[2] >= 253 && (blended[1] as i32 - 127).abs() <= 2 && blended[3] == 255,
        "expected clean red-over-white blend without dark fringe, got {blended:?}"
    );

    // Odd-width 3x1 image: [black, black, white] must include the trailing pixel (255 / 3 = 85).
    let odd_opaque = ImageFrame::new(3, 1, vec![0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255, 255]);
    let odd_out = compositor::composite(1, 1, &[(&odd_opaque, Transform::default())]);
    assert_eq!(px(&odd_out, 1, 0, 0), [85, 85, 85, 255]);

    // Odd-width transparent 3x1 image: [transparent, transparent, opaque green].
    let odd_alpha = ImageFrame::new(3, 1, vec![0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 0, 255]);
    let odd_alpha_out = compositor::composite(1, 1, &[(&odd_alpha, Transform::default())]);
    assert_eq!(px(&odd_alpha_out, 1, 0, 0), [0, 85, 0, 255]);
}

#[test]
fn blend_modes_masks_and_clipping_masks() {
    use crate::compositor::{BlendMode, LayerStyle, Mask, MaskShape};

    let solid = |b: u8, g: u8, r: u8, a: u8| {
        let mut bgra = Vec::with_capacity(16 * 16 * 4);
        for _ in 0..256 {
            bgra.extend_from_slice(&[b, g, r, a]);
        }
        ImageFrame::new(16, 16, bgra)
    };
    let t = Transform::default();
    let base = solid(0, 128, 255, 255); // R=255, G=128, B=0
    let top = solid(200, 128, 128, 255); // R=128, G=128, B=200

    // Multiply: R=128, G=64, B=0
    let mul = compositor::composite_styled(
        16,
        16,
        &[
            (&base, t, LayerStyle::default()),
            (
                &top,
                t,
                LayerStyle {
                    blend: BlendMode::Multiply,
                    ..Default::default()
                },
            ),
        ],
    );
    let p = px(&mul, 16, 8, 8);
    assert!(
        p[2].abs_diff(128) <= 2 && p[1].abs_diff(64) <= 2 && p[0] <= 1,
        "{p:?}"
    );

    // Add: R=255, G=255, B=200
    let add = compositor::composite_styled(
        16,
        16,
        &[
            (&base, t, LayerStyle::default()),
            (
                &top,
                t,
                LayerStyle {
                    blend: BlendMode::Add,
                    ..Default::default()
                },
            ),
        ],
    );
    let p = px(&add, 16, 8, 8);
    assert!(
        p[2] >= 253 && p[1] >= 253 && p[0].abs_diff(200) <= 2,
        "{p:?}"
    );

    // Screen: R=255, G=192, B=200
    let scr = compositor::composite_styled(
        16,
        16,
        &[
            (&base, t, LayerStyle::default()),
            (
                &top,
                t,
                LayerStyle {
                    blend: BlendMode::Screen,
                    ..Default::default()
                },
            ),
        ],
    );
    let p = px(&scr, 16, 8, 8);
    assert!(
        p[2] >= 253 && p[1].abs_diff(192) <= 2 && p[0].abs_diff(200) <= 2,
        "{p:?}"
    );

    // Difference: |255-128|=127, |128-128|=0, |0-200|=200
    let diff = compositor::composite_styled(
        16,
        16,
        &[
            (&base, t, LayerStyle::default()),
            (
                &top,
                t,
                LayerStyle {
                    blend: BlendMode::Difference,
                    ..Default::default()
                },
            ),
        ],
    );
    let p = px(&diff, 16, 8, 8);
    assert!(
        p[2].abs_diff(127) <= 2 && p[1] <= 1 && p[0].abs_diff(200) <= 2,
        "{p:?}"
    );

    // Rectangle mask: centered 8x8 keeps center opaque and hides corners.
    let white = solid(255, 255, 255, 255);
    let rect_style = LayerStyle {
        mask: Mask {
            shape: MaskShape::Rectangle,
            width: 0.5,
            height: 0.5,
            ..Default::default()
        },
        ..Default::default()
    };
    let masked = compositor::composite_styled(16, 16, &[(&white, t, rect_style.clone())]);
    assert_eq!(px(&masked, 16, 8, 8), [255, 255, 255, 255]);
    assert_eq!(px(&masked, 16, 1, 1), [0, 0, 0, 255]);

    // Inverted ellipse mask: center is hidden, corners remain white.
    let mut inv_style = rect_style.clone();
    inv_style.mask.shape = MaskShape::Ellipse;
    inv_style.mask.invert = true;
    let inv = compositor::composite_styled(16, 16, &[(&white, t, inv_style)]);
    assert_eq!(px(&inv, 16, 8, 8), [0, 0, 0, 255]);
    assert_eq!(px(&inv, 16, 1, 1), [255, 255, 255, 255]);

    // Clipping mask: green layer clipped to red base layer's 8x8 rect mask (plus chained Multiply).
    let red = solid(0, 0, 255, 255);
    let green = solid(0, 200, 0, 255);
    let bg = solid(255, 0, 0, 255); // blue background
    let clipped = compositor::composite_styled(
        16,
        16,
        &[
            (&bg, t, LayerStyle::default()),
            (&red, t, rect_style),
            (
                &green,
                t,
                LayerStyle {
                    clip_to_below: true,
                    ..Default::default()
                },
            ),
            (
                &solid(255, 128, 255, 255),
                t,
                LayerStyle {
                    blend: BlendMode::Multiply,
                    clip_to_below: true,
                    ..Default::default()
                },
            ),
        ],
    );
    // Outside red's mask -> pure blue background (neither clipped layer leaks).
    assert_eq!(px(&clipped, 16, 1, 1), [255, 0, 0, 255]);
    // Inside red's mask -> green (200) multiplied by 128/255 (~100).
    let inside = px(&clipped, 16, 8, 8);
    assert!(
        inside[1].abs_diff(100) <= 2 && inside[0] <= 1 && inside[2] <= 1,
        "{inside:?}"
    );

    // LayerStyle round-trips cleanly through object effects.
    let mut effects = Vec::new();
    let sample = LayerStyle {
        visual: Default::default(),
        blend: BlendMode::Overlay,
        clip_to_below: true,
        mask: Mask {
            shape: MaskShape::Ellipse,
            x: 12.0,
            y: -8.0,
            width: 0.75,
            height: 0.4,
            rotation: 15.0,
            feather: 24.0,
            invert: true,
        },
    };
    sample.write_blend(&mut effects);
    let mut mask = crate::project::Effect {
        id: "mask".into(),
        kind: compositor::MASK_EFFECT.into(),
        enabled: true,
        params: Default::default(),
        cube: None,
    };
    sample.mask.write(&mut mask);
    effects.push(mask.clone());
    assert_eq!(LayerStyle::from_effects(&effects), sample);
    LayerStyle::default().write_blend(&mut effects);
    assert_eq!(effects, [mask]);
}

#[test]
fn psd_thumbnail_shows_transparency_even_for_empty_layers() {
    for frame in [
        ImageFrame::new(0, 0, vec![]),
        ImageFrame::new(1, 1, vec![0, 0, 255, 0]),
    ] {
        let pixels = compositor::layer_thumbnail(&frame);
        assert_eq!(pixels.len(), 64 * 64 * 4);
        assert_ne!(pixels[0], pixels[32]);
        assert!(pixels
            .chunks_exact(4)
            .all(|p| p[0] == p[1] && p[1] == p[2] && p[3] == 255));
    }
}

#[test]
fn ffmpeg_cube_survives_project_round_trip_and_gpu_sampling() {
    use crate::{
        compositor::LayerStyle,
        project::Effect,
        visual::{Cube, LUT},
    };
    let dir = TempDir::new("lut");
    let path = dir.path().join("artist's look.cube");
    // Swap red and blue. Red changes fastest in the source lattice.
    fs::write(
        &path,
        "LUT_3D_SIZE 2\n0 0 0\n0 0 1\n0 1 0\n0 1 1\n1 0 0\n1 0 1\n1 1 0\n1 1 1\n",
    )
    .unwrap();
    let cube = Cube::load(&path).unwrap();
    assert!(cube.valid());
    fs::write(&path, "invalid").unwrap();
    assert!(Cube::load(&path).is_err());
    let effect = Effect {
        id: "test".into(),
        kind: LUT.into(),
        enabled: true,
        cube: Some(cube),
        params: std::collections::BTreeMap::from([("look".into(), "Custom".into())]),
    };
    let mut saved: Effect = serde_json::from_str(&serde_json::to_string(&effect).unwrap()).unwrap();
    assert_eq!(effect, saved);
    let frame = ImageFrame::new(4, 4, [32, 93, 210, 255].repeat(16));
    let render = |e: &Effect| {
        let style = LayerStyle::from_effects(std::slice::from_ref(e));
        let pixels = compositor::composite_styled(4, 4, &[(&frame, Transform::default(), style)]);
        px(&pixels, 4, 1, 1)
    };
    for (amount, expected) in [
        (100, [210, 93, 32, 255]),
        (50, [121, 93, 121, 255]),
        (0, [32, 93, 210, 255]),
    ] {
        saved.params.insert("strength".into(), amount.into());
        let actual = render(&saved);
        assert!(
            actual
                .into_iter()
                .zip(expected)
                .all(|(a, b)| a.abs_diff(b) <= 1),
            "{actual:?}"
        );
    }
}

#[test]
fn grade_warp_and_lut_use_the_same_layer_pass() {
    use crate::{
        compositor::LayerStyle,
        project::Effect,
        visual::{COLOR, LUT, WARP},
    };
    let effect = |kind: &str, key: &str, v: serde_json::Value| Effect {
        id: kind.into(),
        kind: kind.into(),
        enabled: true,
        cube: None,
        params: std::collections::BTreeMap::from([(key.to_owned(), v)]),
    };
    let hue = effect(COLOR, "hue", 120.into());
    let mono = effect(LUT, "look", "Mono".into());
    let gradient = ImageFrame::new(
        32,
        32,
        (0..32 * 32)
            .flat_map(|i| [0, 0, (i % 32 * 8) as u8, 255])
            .collect(),
    );
    let render = |effects: &[Effect]| {
        compositor::composite_styled(
            32,
            32,
            &[(
                &gradient,
                Transform::default(),
                LayerStyle::from_effects(effects),
            )],
        )
    };
    let green = px(&render(std::slice::from_ref(&hue)), 32, 24, 12);
    assert!(green[1] > 190 && green[0] < 2 && green[2] < 2, "{green:?}");
    let first = px(&render(&[hue.clone(), mono.clone()]), 32, 24, 12);
    let second = px(&render(&[mono, hue]), 32, 24, 12);
    assert!(first[0] > second[0] + 60);
    let base = render(&[]);
    for key in ["twist", "bulge"] {
        let mut warp = effect(WARP, key, 90.into());
        let output = render(std::slice::from_ref(&warp));
        assert_ne!(px(&base, 32, 19, 12), px(&output, 32, 19, 12), "{key}");
        assert_eq!(px(&base, 32, 0, 0), px(&output, 32, 0, 0));
        warp.enabled = false;
        assert_eq!(base, render(&[warp]));
    }
}
