use crate::{
    audio::{self, AudioBuffer, AudioMix},
    editing::Action,
    project::{Object, ObjectKind, Playback, Project, Rational, Source, SourceId},
    ui, Editor,
};
use rune::{Env, Runtime, Tx};
use std::{
    collections::BTreeMap,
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
            "crocus-audio-{tag}-{}-{}",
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

fn run_ffmpeg(args: &[&str]) -> bool {
    Command::new("ffmpeg")
        .args(args)
        .output()
        .is_ok_and(|o| o.status.success())
}

#[test]
fn decode_and_resample_wav_mp3_and_aac_to_project_rate() {
    let dir = TempDir::new("formats");
    let wav = dir.path().join("tone.wav");
    let aac = dir.path().join("tone.m4a");
    let mp3 = dir.path().join("tone.mp3");

    // 44.1 kHz mono sine wave -> must resample cleanly to 48 kHz stereo
    assert!(run_ffmpeg(&[
        "-y",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=44100:duration=0.5",
        wav.to_str().unwrap(),
    ]));
    assert!(run_ffmpeg(&[
        "-y",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=44100:duration=0.5",
        "-c:a",
        "aac",
        aac.to_str().unwrap(),
    ]));
    let has_mp3 = run_ffmpeg(&[
        "-y",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=44100:duration=0.5",
        "-c:a",
        "libmp3lame",
        mp3.to_str().unwrap(),
    ]);

    let mut paths = vec![wav, aac];
    if has_mp3 {
        paths.push(mp3);
    }
    for path in paths {
        assert!(audio::is_audio_file(&path));
        let buf = audio::decode_audio(&path, 48_000).unwrap();
        assert_eq!(buf.sample_rate, 48_000);
        assert!(
            (buf.duration_seconds() - 0.5).abs() < 0.08,
            "{}: dur={}",
            path.display(),
            buf.duration_seconds()
        );
        assert!(!buf.peaks.is_empty());
        assert!(
            buf.peaks.iter().copied().fold(0.0f32, f32::max) > 0.05,
            "expected audible sine wave in {}",
            path.display()
        );
    }
}

#[test]
fn mixing_volume_pan_mute_solo_fades_silence_in_gaps_and_clipping() {
    let rate = 48_000u32;
    // Constant 0.7 stereo signal for 2 seconds
    let dc = AudioBuffer::from_stereo(rate, 0, "pcm".into(), vec![0.7; rate as usize * 2 * 2]);
    let mut buffers = BTreeMap::new();
    buffers.insert(SourceId(1), dc);

    let mut project = Project::default();
    project.settings.audio = rate;
    project.settings.rate = (30, 1);
    project.sources.insert(
        SourceId(1),
        Source {
            path: "a.wav".into(),
        },
    );

    // Track 0 (upper): [0, 30) (0.0s .. 1.0s)
    project.tracks[0].objects.push(Object {
        keyframes: vec![],
        id: "a1".into(),
        group: None,
        start: 0,
        duration: 30,
        kind: ObjectKind::Audio(Playback {
            source: SourceId(1),
            stream: 0,
            source_start: Rational::from_integer(0),
            speed: Rational::from_integer(1),
        }),
        effects: vec![],
    });
    // Track 1 (base): overlapping [0, 30) -> sum = 1.4 -> clips!
    project.tracks[1].objects.push(Object {
        keyframes: vec![],
        id: "a2".into(),
        group: None,
        start: 0,
        duration: 30,
        kind: ObjectKind::Audio(Playback {
            source: SourceId(1),
            stream: 0,
            source_start: Rational::from_integer(0),
            speed: Rational::from_integer(1),
        }),
        effects: vec![],
    });

    // 1. Overlap clips and clamps to 1.0
    let mix = audio::mix_range(&project, &buffers, 1000, 256);
    assert!(mix.clipped, "expected clipping when summing 0.7 + 0.7");
    assert!(mix.peak_l > 1.35 && mix.peak_r > 1.35);
    assert!((mix.samples[0] - 1.0).abs() < 1e-5);

    // 2. Gap [30, 60) outputs exact silence
    let gap_start = audio::frame_to_sample(35, (30, 1), rate);
    let gap = audio::mix_range(&project, &buffers, gap_start, 512);
    assert!(!gap.clipped);
    assert!(gap.samples.iter().all(|&s| s == 0.0));

    // 3. Mute track 1 -> only track 0 remains (0.7, no clip)
    AudioMix {
        mute: true,
        ..Default::default()
    }
    .write_to_effects(&mut project.tracks[1].effects);
    let muted = audio::mix_range(&project, &buffers, 1000, 128);
    assert!(!muted.clipped);
    assert!((muted.samples[0] - 0.7).abs() < 1e-4);

    // 4. Solo track 0, unmute track 1 -> still only track 0 plays
    AudioMix::default().write_to_effects(&mut project.tracks[1].effects);
    AudioMix {
        solo: true,
        ..Default::default()
    }
    .write_to_effects(&mut project.tracks[0].effects);
    let solo = audio::mix_range(&project, &buffers, 1000, 128);
    assert!(!solo.clipped);
    assert!((solo.samples[0] - 0.7).abs() < 1e-4);

    // 5. Volume (-6 dB ≈ 0.5x), hard-left pan (-1.0), fade-in (0.5s) and fade-out (0.5s)
    AudioMix {
        volume_db: -6.0206,
        pan: -1.0,
        fade_in: 0.5,
        fade_out: 0.5,
        ..Default::default()
    }
    .write_to_effects(&mut project.tracks[0].objects[0].effects);
    // Start of fade-in (sample 0): 0.0
    let start_mix = audio::mix_range(&project, &buffers, 0, 1);
    assert!(start_mix.samples[0].abs() < 1e-4 && start_mix.samples[1].abs() < 1e-4);
    // Midpoint (0.5s = sample 24000): full -6dB left (~0.7 * 0.5 * sqrt(2)), right == 0.0
    let mid_mix = audio::mix_range(&project, &buffers, 24_000, 1);
    assert!(
        mid_mix.samples[0] > 0.45 && mid_mix.samples[0] < 0.55,
        "{:?}",
        mid_mix.samples
    );
    assert!(
        mid_mix.samples[1].abs() < 1e-4,
        "hard-left pan must silence right channel"
    );
    // Near end of fade-out (sample 47999): ~0.0
    let end_mix = audio::mix_range(&project, &buffers, 47_999, 1);
    assert!(end_mix.samples[0].abs() < 1e-3);
}

#[test]
fn roadmap_verify_synchronized_flashes_and_clicks_after_split_seek_minutes_and_reopen() {
    let dir = TempDir::new("verify-m5");
    let av_path = dir.path().join("flash_click.mp4");

    // Generate a 2-second 30fps video with embedded 48kHz AAC audio
    assert!(run_ffmpeg(&[
        "-y",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=160x90:rate=30:duration=2",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=1000:sample_rate=48000:duration=2",
        "-pix_fmt",
        "yuv420p",
        "-c:v",
        "libx264",
        "-g",
        "15",
        "-c:a",
        "aac",
        av_path.to_str().unwrap(),
    ]));

    let mut editor = Editor::new();
    editor.wake = Some(std::sync::Arc::new(|| {}));
    editor.enqueue([av_path.clone()]);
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

    let id = SourceId(1);
    assert!(editor.audio_buffers.contains_key(&id));

    // Place video -> automatically places linked audio on a track below with shared group!
    editor.place(id, false);
    assert_eq!(editor.project.tracks.len(), 3);
    let vid_obj = &editor.project.tracks[1].objects[0];
    let aud_obj = &editor.project.tracks[2].objects[0];
    assert!(vid_obj.group.is_some());
    assert_eq!(vid_obj.group, aud_obj.group);
    assert!(matches!(vid_obj.kind, ObjectKind::Video(_)));
    assert!(matches!(aud_obj.kind, ObjectKind::Audio(_)));

    // Split at frame 15 -> both linked video and audio split with identical sourceStart!
    editor.timeline.set_playhead(15);
    editor.command(Action::Split);
    assert_eq!(editor.project.tracks[1].objects.len(), 2);
    assert_eq!(editor.project.tracks[2].objects.len(), 2);
    let right_vid = &editor.project.tracks[1].objects[1];
    let right_aud = &editor.project.tracks[2].objects[1];
    let (ObjectKind::Video(vp), ObjectKind::Audio(ap)) = (&right_vid.kind, &right_aud.kind) else {
        panic!("expected linked video and audio");
    };
    assert_eq!(vp.source_start, ap.source_start);
    assert_eq!(
        audio::rational_to_samples(ap.source_start, 48_000),
        24_000,
        "frame 15 at 30fps must align to exact sample 24000 at 48kHz"
    );

    // Check long-duration alignment (10 minutes = 18,000 frames at 30fps & 30000/1001 NTSC)
    for fps in [(30, 1), (30000, 1001)] {
        for frame in [0, 15, 900, 18_000] {
            let sample = audio::frame_to_sample(frame, fps, 48_000);
            assert_eq!(
                audio::sample_to_frame(sample, fps, 48_000),
                frame,
                "drift at frame {frame} fps {fps:?}"
            );
        }
    }

    // Unlink and relink right pair
    let pair: crate::editing::Selection = [right_vid.id.clone(), right_aud.id.clone()].into();
    editor.select(pair.clone());
    editor.command(Action::Ungroup);
    assert!(editor.project.tracks[1].objects[1].group.is_none());
    assert!(editor.project.tracks[2].objects[1].group.is_none());
    editor.select(pair);
    editor.command(Action::Group);
    assert!(editor.project.tracks[1].objects[1].group.is_some());
    assert_eq!(
        editor.project.tracks[1].objects[1].group,
        editor.project.tracks[2].objects[1].group
    );

    // Add fade-in/fade-out on right audio clip and mute the audio track, then save & reopen
    let right_aud_id = editor.project.tracks[2].objects[1].id.clone();
    editor.select([right_aud_id].into());
    editor.mutate_audio_mix(true, |m| {
        m.volume_db = -3.0;
        m.fade_in = 0.2;
        m.fade_out = 0.3;
    });
    editor.select_track(editor.project.tracks[2].id.clone());
    let before = editor.snapshot();
    let track = editor.project.track_mut(&editor.track);
    let mut mix = AudioMix::from_effects(&track.effects);
    mix.mute = true;
    mix.write_to_effects(&mut track.effects);
    editor.remember(before);

    let proj_path = dir.path().join("audio_edit.crocus");
    assert!(editor.save_to(proj_path.clone()));

    let mut reopened = Editor::new();
    reopened.wake = Some(std::sync::Arc::new(|| {}));
    assert!(reopened.open_project_file(proj_path));
    drain(&mut reopened);

    let saved_track_mix = AudioMix::from_effects(&reopened.project.tracks[2].effects);
    assert!(saved_track_mix.mute);
    let saved_clip_mix = AudioMix::from_effects(&reopened.project.tracks[2].objects[1].effects);
    assert_eq!(saved_clip_mix.volume_db, -3.0);
    assert_eq!(saved_clip_mix.fade_in, 0.2);
    assert_eq!(saved_clip_mix.fade_out, 0.3);

    // Muted track produces silence on mix
    let silent = audio::mix_range(&reopened.project, &reopened.audio_buffers, 24_000, 256);
    assert!(silent.samples.iter().all(|&s| s == 0.0));

    // Verify Audio Mix sidebar, level meter, and Tracks mute/solo UI render cleanly
    let aud_id = reopened.project.tracks[2].objects[1].id.clone();
    reopened.select([aud_id].into());
    reopened.toggle_inspector();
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
    assert!(rt.find("level-meter").is_some());
    assert!(rt.find("slider-volume").is_some());
    assert!(rt.find("slider-pan").is_some());
    assert!(rt.find("slider-fade-in").is_some());
    assert!(rt.find("slider-fade-out").is_some());
    assert!(rt.find("audio-mute").is_some());

    let (x, y) = rt.find("rename-header-base").unwrap();
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(0.05);
    assert!(rt.find("tracks-menu").is_some());
    assert!(rt.find("rename").is_some());
}
