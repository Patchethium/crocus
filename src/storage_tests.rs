use crate::{
    close_request,
    editing::Action,
    project::{
        Effect, Object, ObjectKind, Playback, Project, Rational, Settings, Source, SourceId,
    },
    storage,
    tests::media,
    ui, Editor, PendingIntent, RecoveryOffer,
};
use rune::{CloseResponse, Env, Runtime, Tx};
use serde_json::json;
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
            "crocus-test-{tag}-{}-{}",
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

fn runtime(editor: Editor) -> Runtime<Editor> {
    Runtime::new(
        editor,
        ui::view,
        (1120., 760.),
        Env {
            system_dark: true,
            scale: 1.,
        },
    )
}

#[test]
fn save_and_reopen_preserves_document_uses_relative_paths_and_excludes_runtime_state() {
    let dir = TempDir::new("roundtrip");
    let media_dir = dir.path().join("media");
    fs::create_dir_all(&media_dir).unwrap();
    let video_path = media_dir.join("clip.mp4");
    fs::write(&video_path, b"placeholder").unwrap();

    let mut project = Project::default();
    project.settings = Settings {
        width: 1280,
        height: 720,
        rate: (30000, 1001),
        audio: 48000,
    };
    project.markers = vec![10, 45];
    project.sources.insert(
        SourceId(1),
        Source {
            path: video_path.clone(),
        },
    );
    project.tracks[0].name = "Overlay".into();
    project.tracks[0].objects.push(Object {
        keyframes: vec![],
        id: "clip-1".into(),
        group: Some("group-1".into()),
        start: 15,
        duration: 30,
        kind: ObjectKind::Video(Playback {
            source: SourceId(1),
            stream: 0,
            source_start: Rational::new(1001, 30000),
            speed: Rational::new(1, 1),
        }),
        effects: vec![Effect {
            cube: None,
            id: "e1".into(),
            kind: "crocus.opacity".into(),
            enabled: true,
            params: BTreeMap::from([("opacity".into(), json!(0.75))]),
        }],
    });
    project.effects.push(Effect {
        cube: None,
        id: "master".into(),
        kind: "crocus.grade".into(),
        enabled: true,
        params: BTreeMap::from([("gain".into(), json!(1.1))]),
    });

    let project_path = dir.path().join("demo.crocus");
    storage::save_project(&project, &project_path).unwrap();

    // Verify saved JSON uses relative paths and omits runtime-only state.
    let raw = fs::read_to_string(&project_path).unwrap();
    let val: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(val["sources"]["s1"]["path"], json!("media/clip.mp4"));
    for forbidden in [
        "thumbnail",
        "thumbnails",
        "library",
        "undo",
        "redo",
        "clipboard",
        "playhead",
    ] {
        assert!(val.get(forbidden).is_none(), "unexpected key {forbidden}");
    }

    let reopened = storage::load_project(&project_path).unwrap();
    assert_eq!(reopened.settings, project.settings);
    assert_eq!(reopened.markers, vec![10, 45]);
    // Trailing empty track `base` is pruned on save while populated `Overlay` is kept.
    assert_eq!(reopened.tracks, vec![project.tracks[0].clone()]);
    assert_eq!(reopened.effects, project.effects);
    assert_eq!(
        fs::canonicalize(&reopened.sources[&SourceId(1)].path).unwrap(),
        fs::canonicalize(&video_path).unwrap()
    );
}

#[test]
fn validation_rejects_damaged_and_unsupported_project_files_with_actionable_errors() {
    // Damaged JSON
    let err = storage::parse_project("{not valid json").unwrap_err();
    assert!(err.contains("invalid JSON"), "{err}");

    // Missing version
    let err = storage::parse_project("{}").unwrap_err();
    assert!(err.contains("version"), "{err}");

    // Version 0
    let err = storage::parse_project(r#"{"version": 0}"#).unwrap_err();
    assert!(err.contains("version 0"), "{err}");

    // Unsupported future version
    let err = storage::parse_project(r#"{"version": 99}"#).unwrap_err();
    assert!(err.contains("Unsupported project version 99"), "{err}");
    assert!(err.contains("Upgrade Crocus"), "{err}");

    // Minimal valid v1 document (omitting optional fields: locked, hidden, markers, effects, group)
    let minimal = r#"{
        "version": 1,
        "settings": { "width": 1920, "height": 1080, "frameRate": [30, 1], "sampleRate": 48000 },
        "sources": {},
        "tracks": [{ "id": "t1", "name": "Track 1", "objects": [] }]
    }"#;
    let parsed = storage::parse_project(minimal).unwrap();
    assert_eq!(parsed.tracks.len(), 1);
    assert!(!parsed.tracks[0].locked);
    assert!(!parsed.tracks[0].hidden);
    assert!(parsed.markers.is_empty());

    // Empty projects save without tracks; empty tracks above populated tracks stay to keep rows.
    let mut empty = Project::default();
    empty.tracks.clear();
    assert!(storage::validate_project(&empty).is_ok());
    let dir = TempDir::new("prune-tracks");
    let empty_path = dir.path().join("empty.crocus");
    storage::save_project(&Project::default(), &empty_path).unwrap();
    let loaded_empty = storage::load_project(&empty_path).unwrap();
    assert!(loaded_empty.tracks.is_empty());

    let mut editor = Editor::new();
    assert!(editor.open_project_file(empty_path));
    assert_eq!(editor.project.tracks.len(), 2);
    assert!(!editor.is_dirty());

    let mut sparse = Project::default();
    sparse.sources.insert(
        SourceId(1),
        Source {
            path: dir.path().join("a.mp4"),
        },
    );
    sparse.tracks[1].objects.push(Object {
        keyframes: vec![],
        id: "o1".into(),
        group: None,
        start: 0,
        duration: 10,
        kind: ObjectKind::Video(Playback {
            source: SourceId(1),
            stream: 0,
            source_start: Rational::from_integer(0),
            speed: Rational::from_integer(1),
        }),
        effects: vec![],
    });
    sparse
        .tracks
        .push(crate::project::Track::new("t3", "Track 3"));
    let sparse_path = dir.path().join("sparse.crocus");
    storage::save_project(&sparse, &sparse_path).unwrap();
    let loaded_sparse = storage::load_project(&sparse_path).unwrap();
    assert_eq!(loaded_sparse.tracks.len(), 2);
    assert!(loaded_sparse.tracks[0].objects.is_empty());
    assert_eq!(loaded_sparse.tracks[1].objects.len(), 1);

    let mut bad = Project::default();
    bad.markers = vec![10, 5];
    assert!(storage::validate_project(&bad)
        .unwrap_err()
        .contains("sorted and unique"));

    let mut bad = Project::default();
    bad.tracks[0].objects.push(Object {
        keyframes: vec![],
        id: "o1".into(),
        group: None,
        start: 0,
        duration: 10,
        kind: ObjectKind::Video(Playback {
            source: SourceId(42),
            stream: 0,
            source_start: Rational::from_integer(0),
            speed: Rational::from_integer(1),
        }),
        effects: vec![],
    });
    assert!(storage::validate_project(&bad)
        .unwrap_err()
        .contains("unknown source"));

    let mut bad = Project::default();
    bad.sources.insert(
        SourceId(1),
        Source {
            path: "a.mp4".into(),
        },
    );
    for id in ["o1", "o2"] {
        bad.tracks[0].objects.push(Object {
            keyframes: vec![],
            id: id.into(),
            group: None,
            start: 5,
            duration: 10,
            kind: ObjectKind::Image {
                source: SourceId(1),
            },
            effects: vec![],
        });
    }
    assert!(storage::validate_project(&bad)
        .unwrap_err()
        .contains("overlapping"));
}

#[test]
fn failed_save_preserves_last_good_project_file() {
    let dir = TempDir::new("atomic");
    let project_path = dir.path().join("good.crocus");

    let mut good = Project::default();
    good.markers = vec![12, 24];
    storage::save_project(&good, &project_path).unwrap();

    // 1. Attempt to save an invalid project over the existing file -> must fail before touching disk.
    let mut invalid = good.clone();
    invalid.markers = vec![24, 12];
    assert!(storage::save_project(&invalid, &project_path).is_err());

    // 2. Attempt to save into a non-existent directory -> must fail cleanly.
    let missing_dir_target = dir.path().join("no-such-dir").join("fail.crocus");
    assert!(storage::save_project(&good, &missing_dir_target).is_err());

    // 3. Attempt to write atomically over a directory path -> must fail and leave no .tmp files.
    let as_dir = dir.path().join("subdir");
    fs::create_dir_all(&as_dir).unwrap();
    assert!(storage::atomic_write(&as_dir, b"bad").is_err());
    let leftover_tmps: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(
        leftover_tmps.is_empty(),
        "temp files left behind: {leftover_tmps:?}"
    );

    // The original project file must still open intact (with trailing empty tracks pruned).
    let reopened = storage::load_project(&project_path).unwrap();
    let mut expected = good.clone();
    expected.prune_trailing_empty_tracks();
    assert_eq!(reopened, expected);
}

#[test]
fn autosave_and_recovery_restore_interrupted_session() {
    let dir = TempDir::new("recovery");
    let autosave_dir = dir.path().join("autosave");
    let session_a = storage::session_autosave_path(&autosave_dir, "crashed");
    let session_b = storage::session_autosave_path(&autosave_dir, "current");

    let mut editor = Editor::new();
    editor.autosave_path = Some(session_a.clone());
    let id = editor.import(media(24, 48));
    editor.place(id, true);
    editor.command(Action::Marker);
    assert!(editor.is_dirty());
    editor.autosave_now();
    assert!(session_a.is_file());

    // Fresh session discovers the crashed session's autosave.
    let (found_path, data) =
        storage::find_latest_recovery(&autosave_dir, Some(&session_b)).unwrap();
    assert_eq!(found_path, session_a);

    let mut fresh = Editor::new();
    fresh.recovery_offer = Some(RecoveryOffer {
        path: found_path,
        data,
    });
    let mut rt = runtime(fresh);
    rt.frame(0.);
    assert!(rt.find("recovery-panel").is_some());
    rt.click("recover-accept");
    rt.frame(0.05);

    assert!(rt.state.recovery_offer.is_none());
    assert!(!session_a.exists());
    assert!(
        rt.state.is_dirty(),
        "recovered session stays dirty until saved"
    );
    assert_eq!(rt.state.project.markers, vec![0]);
    assert_eq!(rt.state.timeline.clips().len(), 1);
}

#[test]
fn unsaved_changes_prompt_guards_open_new_and_close() {
    let dir = TempDir::new("prompts");
    let save_path = dir.path().join("session.crocus");

    let mut s = Editor::new();
    let id = s.import(media(24, 48));
    s.place(id, true);
    assert!(s.is_dirty());

    let mut rt = runtime(s);
    rt.frame(0.);

    // Save via Project dropdown -> Save -> dialog
    rt.click("project");
    rt.frame(0.01);
    assert!(rt.find("project-menu").is_some());
    rt.click("save");
    rt.frame(0.02);
    assert!(rt.find("project-menu").is_none());
    rt.resolve_file_dialog(Some(save_path.clone())).unwrap();
    rt.frame(0.04);
    assert!(!rt.state.is_dirty());
    assert!(save_path.is_file());

    // Clean close proceeds immediately
    assert_eq!(
        close_request(&mut rt.state, &mut Tx::default()),
        CloseResponse::Close
    );

    // Make a timeline edit -> becomes dirty
    rt.state.command(Action::Marker);
    assert!(rt.state.is_dirty());

    // Undo returns to exact saved state -> clean again!
    rt.state.command(Action::Undo);
    assert!(!rt.state.is_dirty());

    // Redo -> dirty again
    rt.state.command(Action::Redo);
    assert!(rt.state.is_dirty());

    // Close request defers and queues Close intent
    assert_eq!(
        close_request(&mut rt.state, &mut Tx::default()),
        CloseResponse::Defer
    );
    assert!(matches!(
        rt.state.unsaved_prompt,
        Some(PendingIntent::Close)
    ));
    rt.state.unsaved_prompt = None;

    // Clicking Project -> Open while dirty shows unsaved prompt in the UI
    rt.click("project");
    rt.frame(0.05);
    rt.click("open");
    rt.frame(0.06);
    assert!(matches!(
        rt.state.unsaved_prompt,
        Some(PendingIntent::Open(None))
    ));
    assert!(rt.find("unsaved-prompt").is_some());

    // Cancel dismisses prompt without losing edits
    rt.click("prompt-cancel");
    rt.frame(0.08);
    assert!(rt.state.unsaved_prompt.is_none());
    assert!(rt.state.is_dirty());

    // Clicking Project -> Open again -> Save persists and continues to Open dialog
    rt.click("project");
    rt.frame(0.09);
    rt.click("open");
    rt.frame(0.10);
    assert!(matches!(
        rt.state.unsaved_prompt,
        Some(PendingIntent::Open(None))
    ));
    rt.click("prompt-save");
    rt.frame(0.12);
    assert!(!rt.state.is_dirty());
    // Open dialog is now pending; cancel it cleanly.
    rt.resolve_file_dialog(None).unwrap();
    rt.frame(0.14);

    // Native window menu builds cleanly with no validation errors.
    let app = crate::build_app();
    assert!(app.handle().take_menu_errors().is_empty());
}

#[test]
fn reopen_moved_media_shows_offline_and_relinks_without_losing_edits() {
    let dir = TempDir::new("relink");
    let media_dir = dir.path().join("media");
    let moved_dir = dir.path().join("moved_media");
    fs::create_dir_all(&media_dir).unwrap();
    let clip_path = media_dir.join("sample.mp4");

    // Generate a tiny real 30fps MP4 with ffmpeg so actual decode + frame checks run.
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x90:rate=30:duration=1",
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "libx264",
            "-g",
            "10",
            clip_path.to_str().unwrap(),
        ])
        .output()
        .expect("ffmpeg must be installed for tests");
    assert!(status.status.success(), "ffmpeg failed: {:?}", status);

    // Build an edited sequence with a split and a gap, then save.
    let mut editor = Editor::new();
    let mut m = media(30, 30);
    m.path = clip_path.clone();
    let id = editor.import(m);
    editor.place(id, true);
    editor.timeline.set_playhead(10);
    editor.command(Action::Split);
    let right_id = editor.project.track("base").objects[1].id.clone();
    editor
        .project
        .move_object("base", "upper", &right_id, 15, 20, 0);
    editor.sync_object("upper", 0);

    let project_path = dir.path().join("edit.crocus");
    assert!(editor.save_to(project_path.clone()));

    // Move the media folder so the saved relative path is now missing.
    fs::rename(&media_dir, &moved_dir).unwrap();
    assert!(!clip_path.exists());

    // Reopen in a fresh Editor + Runtime.
    let mut reopened = Editor::new();
    reopened.wake = Some(std::sync::Arc::new(|| {}));
    assert!(reopened.open_project_file(project_path));

    assert!(reopened.offline.contains_key(&SourceId(1)));
    assert_eq!(reopened.project.track("base").objects.len(), 1);
    assert_eq!(reopened.project.track("upper").objects.len(), 1);
    assert!(reopened
        .timeline
        .clips()
        .iter()
        .all(|c| c.label.starts_with("[Offline]")));

    let mut rt = runtime(reopened);
    rt.frame(0.);
    assert!(rt.find("offline-banner").is_some());
    assert!(rt.find("relink-1").is_some());
    assert!(rt.find("relink-folder").is_some());

    // Relink by selecting the moved folder.
    let count = rt.state.relink_folder(&moved_dir);
    assert_eq!(count, 1);

    // Wait for worker to decode and open the relinked file.
    let mut tx = Tx::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while rt.state.opening.is_some() || !rt.state.queue.is_empty() {
        rt.state.update_import(&mut tx);
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for relinked media to open"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    assert!(rt.state.offline.is_empty());
    assert!(rt.state.library.contains_key(&SourceId(1)));
    assert!(rt
        .state
        .timeline
        .clips()
        .iter()
        .all(|c| !c.label.starts_with("[Offline]")));

    // Verify source frame mapping at cut (frame 9), gap (frame 12), and moved second clip (frame 15).
    rt.state.timeline.set_playhead(9);
    assert_eq!(rt.state.source(), Some(9));
    rt.state.timeline.set_playhead(12);
    assert_eq!(rt.state.source(), None);
    rt.state.timeline.set_playhead(15);
    assert_eq!(rt.state.source(), Some(10));
}
