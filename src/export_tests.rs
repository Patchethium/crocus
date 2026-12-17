use super::*;
use project::{Playback, Rational};

fn probe(path: &Path) -> serde_json::Value {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-show_streams", "-of", "json"])
        .arg(path)
        .output()
        .unwrap();
    assert!(out.status.success());
    serde_json::from_slice(&out.stdout).unwrap()
}
fn object(id: &str, start: i64, duration: i64, kind: ObjectKind) -> Object {
    Object {
        keyframes: vec![],
        id: id.into(),
        start,
        duration,
        kind,
        group: None,
        effects: vec![],
    }
}
fn play(id: u64) -> Playback {
    Playback {
        source: SourceId(id),
        stream: 0,
        source_start: Rational::from_integer(0),
        speed: Rational::from_integer(1),
    }
}

fn preview_rgb(editor: &mut Editor, frame: i64) -> Vec<u8> {
    let p = &editor.project;
    let mut images = Vec::new();
    for (_, obj) in p.visible_layers(frame).into_iter().rev() {
        let id = match &obj.kind {
            ObjectKind::Image { source } | ObjectKind::Psd { source, .. } => *source,
            ObjectKind::Video(v) => v.source,
            _ => continue,
        };
        let preview = editor.previews.get_mut(&id).unwrap();
        if let Some(index) = obj.video_frame(frame, p.settings.rate, &editor.library[&id].timing) {
            let start = std::time::Instant::now();
            while preview.shown != Some(index) {
                preview.update(Some(index), false);
                assert!(preview.error.is_none() && start.elapsed() < Duration::from_secs(5));
                thread::sleep(Duration::from_millis(1));
            }
        }
        images.push((preview.last_frame.clone().unwrap(), obj.transform_at(frame)));
    }
    let layers: Vec<_> = images
        .iter()
        .map(|(image, t)| (image.as_ref(), *t))
        .collect();
    compositor::composite(p.settings.width, p.settings.height, &layers)
        .chunks_exact(4)
        .flat_map(|px| [px[2], px[1], px[0]])
        .collect()
}

#[test]
fn export_controls_and_validation() {
    let mut editor = Editor::new();
    editor.show_export();
    assert!(editor.export_form.parse(&editor.project).is_err());
    editor.project.tracks[0]
        .objects
        .push(object("video", 0, 60, ObjectKind::Video(play(1))));
    editor.show_export();
    for (i, bad) in [
        (0, "35"),
        (1, "0"),
        (2, "30/0"),
        (3, "52"),
        (4, "60"),
        (5, "61"),
    ] {
        editor.export_form.fields[i] = TextEdit::new(bad);
        assert!(editor.export_form.parse(&editor.project).is_err());
        editor.show_export();
    }
    editor.show_panel(Panel::Monitor);
    let mut rt = rune::Runtime::new(
        editor,
        ui::view,
        (800., 540.),
        rune::Env {
            system_dark: true,
            scale: 1.,
        },
    );
    rt.frame(0.);
    rt.click("project");
    rt.frame(0.05);
    rt.click("export");
    rt.frame(0.1);
    assert!(rt.find("export-panel").is_some());
    rt.click("export-audio");
    rt.frame(0.15);
    rt.click("export-dismiss");
    rt.frame(0.2);
    assert!(rt.find("monitor").is_some());
}

#[test]
fn acceptance_movie() {
    let root = std::env::temp_dir().join(format!("crocus-export-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let dir = Scratch(root);
    let mut p = Project::default();
    p.settings.width = 64;
    p.settings.height = 48;
    for (id, name, filter) in [
        (1, "one.mp4", "color=red:s=64x48:r=30:d=10"),
        (2, "two.mp4", "color=blue:s=64x48:r=30:d=10"),
        (3, "logo.png", "color=white@0.5:s=64x48,format=rgba"),
        (4, "photo.jpg", "color=yellow:s=64x48"),
        (
            5,
            "music.wav",
            "sine=frequency=440:sample_rate=48000:duration=24",
        ),
    ] {
        let path = dir.0.join(name);
        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-v", "error", "-f", "lavfi", "-i", filter]);
        if id == 3 || id == 4 {
            cmd.args(["-frames:v", "1"]);
        }
        assert!(cmd.arg(&path).status().unwrap().success());
        p.sources.insert(SourceId(id), Source { path });
    }
    let mut left = object("first", 0, 300, ObjectKind::Video(play(1)));
    let right = left.split(150, "split".into(), p.settings.rate);
    let mut pasted = right.clone();
    pasted.id = "copy".into();
    pasted.start = 750;
    p.tracks[1].objects = vec![
        left,
        right,
        object("second", 300, 300, ObjectKind::Video(play(2))),
        object(
            "photo",
            630,
            120,
            ObjectKind::Image {
                source: SourceId(4),
            },
        ),
        pasted,
    ];
    p.tracks[0].objects.push(object(
        "logo",
        270,
        60,
        ObjectKind::Image {
            source: SourceId(3),
        },
    ));
    let logo = &mut p.tracks[0].objects[0];
    logo.set_keyframe(300, Transform::default());
    logo.set_keyframe(
        328,
        Transform {
            opacity: 0.,
            ..Default::default()
        },
    );
    logo.keyframes[0].easing = crate::easing::Easing::IN;
    let photo = &mut p.tracks[1].objects[3];
    photo.set_keyframe(630, Transform::default());
    photo.set_keyframe(
        650,
        Transform {
            opacity: 0.,
            ..Default::default()
        },
    );
    photo.keyframes[0].easing = crate::easing::Easing::Bezier([0., 0., 0.5, 1.]);
    use crate::easing::Easing;
    for (at, opacity, easing) in [
        (672, 1., Easing::Bounce),
        (692, 0., Easing::Spring),
        (712, 0.6, Easing::OVERSHOOT),
    ] {
        photo.keyframes.last_mut().unwrap().easing = easing;
        photo.set_keyframe(
            at,
            Transform {
                opacity,
                ..Default::default()
            },
        );
    }
    let mut music = object("music", 180, 720, ObjectKind::Audio(play(5)));
    AudioMix {
        fade_out: 1.,
        ..Default::default()
    }
    .write_to_effects(&mut music.effects);
    let mut track = Track::new("audio", "Music");
    track.objects.push(music);
    p.tracks.push(track);
    let doc = dir.0.join("edit.crocus");
    storage::save_project(&p, &doc).unwrap();
    let mut editor = Editor::new();
    editor.wake = Some(Arc::new(|| {}));
    assert!(editor.open_project_file(doc));
    assert_eq!(editor.project, p);
    let start = std::time::Instant::now();
    while editor.opening.is_some() {
        assert!(start.elapsed() < Duration::from_secs(20));
        editor.update_import(&mut Tx::default());
        thread::sleep(Duration::from_millis(2));
    }
    editor.show_export();
    let mut shot = editor.export_snapshot(editor.export_form.parse(&p).unwrap());
    editor.project.tracks[1].hidden = true;
    let full = dir.0.join("full.mp4");
    shot.render(&full, Default::default()).unwrap();
    editor.project.tracks[1].hidden = false;
    let original = fs::read(&full).unwrap();
    // A single untransformed video normally bypasses compositing. Check that
    // color and LUT processing still reach both the editor and the encoder.
    let mut graded = editor.export_snapshot(editor.export_form.parse(&p).unwrap());
    let clip = &mut graded.project.tracks[1].objects[1];
    clip.add_effect(visual::COLOR)
        .params
        .insert("hue".into(), 120.into());
    clip.add_effect(visual::LUT)
        .params
        .insert("look".into(), "Mono".into());
    graded.options.first = 150;
    graded.options.last = 155;
    graded.options.audio = false;
    let graded_file = dir.0.join("graded.mp4");
    graded.render(&graded_file, Default::default()).unwrap();
    let mut decoded = video::Video::open(&graded_file).unwrap();
    editor.project.tracks[1].objects[1].effects =
        graded.project.tracks[1].objects[1].effects.clone();
    editor.timeline.set_playhead(150);
    preview_rgb(&mut editor, 150);
    editor.update_composite();
    assert!(editor.composite_active);
    let layer = &editor.composite_layers[0];
    let pixel = compositor::composite_styled(
        64,
        48,
        &[(&layer.frame, layer.transform, layer.style.clone())],
    );
    let encoded = decoded.seek(0).unwrap();
    assert!((175..=190).contains(&pixel[0]));
    assert!(encoded.rgb[..3].iter().all(|&v| v.abs_diff(pixel[0]) < 8));
    editor.project.tracks[1].objects[1].effects.clear();
    let range = dir.0.join("range.mp4");
    shot.options.first = 150;
    shot.options.last = 450;
    shot.render(&range, Default::default()).unwrap();
    for (path, frames, seconds) in [(&full, "900", "30.000000"), (&range, "300", "10.000000")] {
        let streams = &probe(path)["streams"];
        assert_eq!(streams[0]["codec_name"], "h264");
        assert_eq!(streams[0]["nb_frames"], frames);
        assert_eq!(streams[0]["duration"], seconds);
        assert_eq!(streams[1]["codec_name"], "aac");
        assert_eq!(streams[1]["duration"], seconds);
    }
    let mut video = video::Video::open(&full).unwrap();
    let mut excerpt = video::Video::open(&range).unwrap();
    for (f, color) in [
        (150, [255, 0, 0]),
        (269, [255, 0, 0]),
        (270, [255, 127, 127]),
        (299, [255, 127, 127]),
        (300, [127, 127, 255]),
        (314, [87, 87, 255]),
        (328, [0, 0, 255]),
        (330, [0, 0, 255]),
        (449, [0, 0, 255]),
        (599, [0, 0, 255]),
        (600, [0, 0, 0]),
        (629, [0, 0, 0]),
        (630, [255, 255, 0]),
        // At half time the custom curve reaches 72.19% of the fade.
        (640, [71, 71, 0]),
        (650, [0, 0, 0]),
        (661, [195, 195, 0]),
        (676, [0, 0, 0]),
        (680, [20, 20, 0]),
        (704, [179, 179, 0]),
        (899, [255, 0, 0]),
    ] {
        let preview = preview_rgb(&mut editor, f);
        let check = |rgb: &[u8]| {
            assert_eq!(preview.len(), rgb.len());
            assert!(
                preview.iter().zip(rgb).all(|(a, b)| a.abs_diff(*b) < 10),
                "preview mismatch at {f}"
            );
            assert!(
                rgb[..3].iter().zip(color).all(|(a, b)| a.abs_diff(b) < 10),
                "frame {f}: {:?}",
                &rgb[..3]
            )
        };
        check(video.seek(f).unwrap().rgb);
        if (150..450).contains(&f) {
            check(excerpt.seek(f - 150).unwrap().rgb)
        }
    }
    let audio = audio::decode_audio(&range, 48000).unwrap();
    let onset = audio
        .samples
        .chunks_exact(2)
        .position(|s| s[0].abs() > 0.04)
        .unwrap();
    assert!(onset.abs_diff(48000) < 128, "onset {onset}");
    assert!(audio.samples[959000..960000].iter().any(|s| s.abs() > 0.04));
    let audio = audio::decode_audio(&full, 48000).unwrap();
    assert!(audio.samples[2879000..2880000]
        .iter()
        .all(|s| s.abs() < 0.005));
    shot.options.audio = false;
    shot.options.settings.rate = (24, 1);
    shot.options.settings.width = 128;
    shot.options.last = 161;
    let silent = dir.0.join("silent.mp4");
    shot.render(&silent, Default::default()).unwrap();
    let streams = &probe(&silent)["streams"];
    assert_eq!(streams.as_array().unwrap().len(), 1);
    assert_eq!(streams[0]["nb_frames"], "9");
    assert_eq!(streams[0]["duration"], "0.366667");
    assert_eq!(streams[0]["width"], 128);
    let replace = dir.0.join("replace.mp4");
    fs::write(&replace, b"previous export").unwrap();
    shot.render(&replace, Default::default()).unwrap();
    assert_ne!(fs::read(&replace).unwrap(), b"previous export");
    let streams = &probe(&replace)["streams"];
    assert_eq!(streams.as_array().unwrap().len(), 1);
    assert_eq!(streams[0]["nb_frames"], "9");
    shot.options.last = 900;
    let cancel = dir.0.join("cancel.mp4");
    fs::write(&cancel, b"original export").unwrap();
    let progress = Arc::new(video::Progress::default());
    thread::scope(|scope| {
        let worker = scope.spawn(|| shot.render(&cancel, progress.clone()));
        while progress.percent.load(Ordering::Relaxed) == 0 && !worker.is_finished() {
            thread::yield_now();
        }
        progress.cancelled.store(true, Ordering::Relaxed);
        assert_eq!(worker.join().unwrap().unwrap_err(), "Export cancelled.");
    });
    assert_eq!(fs::read(&cancel).unwrap(), b"original export");
    assert_eq!(fs::read(full).unwrap(), original);
    assert!(fs::read_dir(&dir.0)
        .unwrap()
        .all(|f| !f.unwrap().path().is_dir()));
    shot.timings.clear();
    assert!(shot
        .render(&cancel, Default::default())
        .unwrap_err()
        .contains("relink"));
    assert_eq!(fs::read(&cancel).unwrap(), b"original export");
}

#[test]
fn psd_export_switches_on_the_exact_frame_and_seeks_backwards() {
    let mut p = Project::default();
    p.settings.width = 4;
    p.settings.height = 4;
    let id = SourceId(1);
    p.tracks[0].objects.push(object(
        "art",
        10,
        20,
        ObjectKind::Psd {
            source: id,
            psd_toolkit_rules: true,
            layer_overrides: BTreeMap::new(),

            layer_keys: vec![
                project::LayerKey {
                    frame: 5,
                    overrides: BTreeMap::from([("Red".into(), false)]),
                },
                project::LayerKey {
                    frame: 9,
                    overrides: BTreeMap::new(),
                },
            ],
        },
    ));
    let mut sources = Sources {
        images: BTreeMap::new(),
        psds: BTreeMap::from([(id, (psd::tests::red_layer(), 1))]),
        videos: BTreeMap::new(),
        gpu: None,
        next_gen: 2,
    };
    let mut out = Vec::new();
    for (frame, red) in [(14, 255), (15, 0), (18, 0), (19, 255), (16, 0), (10, 255)] {
        sources
            .frame_into(&p, &BTreeMap::new(), frame, &mut out)
            .unwrap();
        assert_eq!(out, [0, 0, red, 255].repeat(16), "frame {frame}");
    }
}

#[test]
fn blink_export_holds_poses_across_split_reload_and_random_seeks() {
    let mut p = Project::default();
    p.settings.width = 4;
    p.settings.height = 4;
    p.settings.rate = (30, 1);
    let id = SourceId(1);
    let mut clip = object(
        "a",
        10,
        100,
        ObjectKind::Psd {
            source: id,
            psd_toolkit_rules: true,
            layer_overrides: BTreeMap::new(),
            layer_keys: vec![project::LayerKey {
                frame: 20,
                overrides: BTreeMap::from([("Other".into(), false)]),
            }],
        },
    );
    project::Blink {
        interval_seconds: 1.,
        speed_frames: 2,
        offset_frames: 1,
        poses: [Some("Red".into()), None, None, None, Some("Green".into())],
        ..Default::default()
    }
    .write(clip.add_effect(project::BLINK));
    let right = clip.split(42, "b".into(), p.settings.rate);
    p.tracks[0].objects = vec![clip, right];
    let p: Project = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
    let doc = psd::tests::two_poses();
    assert!(!doc.rendered_overrides(&p.tracks[0].objects[1], 42, 30.)["Other"]);
    let mut sources = Sources {
        images: BTreeMap::new(),
        psds: BTreeMap::from([(id, (doc, 1))]),
        videos: BTreeMap::new(),
        gpu: None,
        next_gen: 2,
    };
    let mut out = vec![];
    for frame in [40, 41, 42, 43, 71, 72, 73, 42, 10] {
        sources
            .frame_into(&p, &BTreeMap::new(), frame, &mut out)
            .unwrap();
        let pixel = if matches!(frame, 41 | 42 | 71 | 72) {
            [0, 255, 0, 255]
        } else {
            [0, 0, 255, 255]
        };
        assert_eq!(out, pixel.repeat(16), "frame {frame}");
    }
}
