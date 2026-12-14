#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#[cfg(test)]
mod edit_tests;
mod editing;
mod gesture;
mod media;
mod preview;
mod project;
#[cfg(debug_assertions)]
mod sample;
mod storage;
#[cfg(test)]
mod storage_tests;
mod ui;
mod video;

use preview::{Input, Preview};
use rune::{
    App, AppSpec, CloseResponse, FileDialogOptions, Key, KeyEvent, QuitResponse, Tx, Waker,
};
use rune_kit_core::{TimelineClip, TimelineMarker, TimelineState, TimelineTrack};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use editing::{Action, Editing};
use media::Media;
use project::{
    frame_time, Object, ObjectKind, Playback, Project, Settings, Source, SourceId, Track,
};
use rune::TextEdit;
use std::collections::{BTreeMap, HashMap, VecDeque};

const AUTOSAVE_INTERVAL_SECS: f64 = 15.0;

#[derive(PartialEq, Eq)]
enum Panel {
    Monitor,
    Project,
    Tracks,
    Edit,
}
#[derive(Clone, PartialEq, Eq)]
enum PendingIntent {
    Close,
    Quit,
    Open(Option<PathBuf>),
    New,
}
struct RecoveryOffer {
    path: PathBuf,
    data: storage::RecoveryData,
}
struct QueueItem {
    input: Input,
    place: bool,
    target: Option<SourceId>,
}
struct Import {
    name: String,
    preview: Preview,
    place: bool,
    target: Option<SourceId>,
}
fn lane(track: &Track) -> TimelineTrack {
    let mut lane = TimelineTrack::new(track.id.clone(), track.name.clone())
        .height(58.)
        .locked(track.locked);
    lane.muted = track.hidden;
    lane
}
struct Editor {
    edit: Editing,
    project: Project,
    saved_state: Project,
    recovered: bool,
    project_path: Option<PathBuf>,
    unsaved_prompt: Option<PendingIntent>,
    recovery_offer: Option<RecoveryOffer>,
    autosave_path: Option<PathBuf>,
    last_autosave: f64,
    last_autosaved_project: Option<Project>,
    last_title: String,
    last_dirty: bool,
    fields: [TextEdit; 4],
    configured: bool,
    panel: Panel,
    notice: String,
    next_id: u64,
    library: BTreeMap<SourceId, Media>,
    offline: BTreeMap<SourceId, String>,

    previews: HashMap<SourceId, Preview>,
    queue: VecDeque<QueueItem>,
    opening: Option<Import>,
    monitor: Option<SourceId>,
    track: String,
    rename: TextEdit,
    confirm: bool,
    wake: Option<Waker>,
    timeline: TimelineState,
    playing: bool,
    edited: bool,
    clock: Option<(f64, i64)>,
}
impl Editor {
    fn new() -> Self {
        let mut timeline = TimelineState::new();
        timeline.set_zoom_limits(0.0001, 80.);
        timeline.set_viewport_size([930., 116.]);
        let project = Project::default();
        timeline.set_fps(project.settings.fps());
        for t in &project.tracks {
            timeline.add_track(lane(t));
        }
        Self {
            saved_state: project.clone(),
            project,
            recovered: false,
            project_path: None,
            unsaved_prompt: None,
            recovery_offer: None,
            autosave_path: None,
            last_autosave: 0.0,
            last_autosaved_project: None,
            last_title: String::from("Crocus"),
            last_dirty: false,
            edit: Editing::default(),
            fields: Settings::default().fields(),
            configured: false,
            panel: Panel::Monitor,
            notice: String::new(),
            next_id: 1,
            library: BTreeMap::new(),
            offline: BTreeMap::new(),

            previews: HashMap::new(),
            queue: VecDeque::new(),
            opening: None,
            monitor: None,
            track: "base".into(),
            rename: TextEdit::new("Track 1"),
            confirm: false,
            wake: None,
            timeline,
            playing: false,
            edited: false,
            clock: None,
        }
    }
    fn is_dirty(&self) -> bool {
        self.recovered || self.project != self.saved_state
    }
    fn project_title(&self) -> String {
        self.project_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".into())
    }
    fn window_title(&self) -> String {
        let dirty = self.is_dirty();
        match (&self.project_path, dirty) {
            (Some(_), true) => format!("Crocus — {} •", self.project_title()),
            (Some(_), false) => format!("Crocus — {}", self.project_title()),
            (None, true) => "Crocus — Untitled •".into(),
            (None, false) => "Crocus".into(),
        }
    }
    fn source_name(&self, id: SourceId) -> String {
        if let Some(m) = self.library.get(&id) {
            return m.name();
        }
        if let Some(src) = self.project.sources.get(&id) {
            if let Some(name) = src.path.file_name() {
                return name.to_string_lossy().into_owned();
            }
        }
        String::from(id)
    }
    fn is_source_loading(&self, id: SourceId) -> bool {
        self.opening.as_ref().is_some_and(|j| j.target == Some(id))
            || self.queue.iter().any(|q| q.target == Some(id))
    }
    fn id(&mut self) -> u64 {
        let n = self.next_id;
        self.next_id += 1;
        n
    }
    fn enqueue(&mut self, files: impl IntoIterator<Item = PathBuf>) {
        self.queue.extend(files.into_iter().map(|p| QueueItem {
            input: Input::File(p),
            place: false,
            target: None,
        }));
        self.start_next();
    }
    fn start_next(&mut self) {
        if self.opening.is_some() {
            return;
        }
        let Some(wake) = self.wake.clone() else {
            return;
        };
        if let Some(item) = self.queue.pop_front() {
            self.opening = Some(Import {
                name: item.input.name().to_owned(),
                preview: Preview::start(item.input, wake),
                place: item.place,
                target: item.target,
            });
        }
    }
    fn import(&mut self, media: Media) -> SourceId {
        if self.library.is_empty() && !self.configured {
            self.project.settings = media.settings;
            self.timeline.set_fps(self.project.settings.fps());
            if self.panel != Panel::Project {
                self.fields = self.project.settings.fields();
            }
        }
        let id = SourceId(self.id());
        self.project.sources.insert(
            id,
            Source {
                path: media.path.clone(),
            },
        );
        self.library.insert(id, media);
        id
    }
    fn resync_source(&mut self, id: SourceId) {
        let updates: Vec<(String, usize)> = self
            .project
            .tracks
            .iter()
            .flat_map(|t| {
                t.objects
                    .iter()
                    .enumerate()
                    .filter(move |(_, o)| match &o.kind {
                        ObjectKind::Video(p) | ObjectKind::Audio(p) => p.source == id,
                        ObjectKind::Image { source } => *source == id,
                        _ => false,
                    })
                    .map(move |(i, _)| (t.id.clone(), i))
            })
            .collect();
        for (track_id, index) in updates {
            self.sync_object(&track_id, index);
        }
    }
    fn relink_source(&mut self, id: SourceId, new_path: PathBuf) {
        if let Some(src) = self.project.sources.get_mut(&id) {
            src.path = new_path.clone();
        } else {
            return;
        }
        self.offline.remove(&id);
        self.library.remove(&id);
        self.previews.remove(&id);
        self.notice.clear();
        if !new_path.is_file() {
            self.offline
                .insert(id, format!("Missing file: {}", new_path.display()));
            self.resync_source(id);
            return;
        }
        self.queue.push_back(QueueItem {
            input: Input::File(new_path),
            place: false,
            target: Some(id),
        });
        self.resync_source(id);
        self.start_next();
    }
    fn relink_folder(&mut self, folder: &Path) -> usize {
        let offline_ids: Vec<SourceId> = self.offline.keys().copied().collect();
        let mut matched = 0usize;
        for id in offline_ids {
            let Some(file_name) = self
                .project
                .sources
                .get(&id)
                .and_then(|s| s.path.file_name())
                .map(|n| n.to_os_string())
            else {
                continue;
            };
            let direct = folder.join(&file_name);
            let found = if direct.is_file() {
                Some(direct)
            } else {
                std::fs::read_dir(folder).ok().and_then(|entries| {
                    entries
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| p.is_dir())
                        .find_map(|sub| {
                            let candidate = sub.join(&file_name);
                            candidate.is_file().then_some(candidate)
                        })
                })
            };
            if let Some(new_path) = found {
                self.relink_source(id, new_path);
                matched += 1;
            }
        }
        if matched == 0 {
            self.notice = "No matching offline media found in that folder".into();
        } else {
            self.notice = format!("Relinking {matched} media source(s)…");
        }
        matched
    }
    fn update_import(&mut self, tx: &mut Tx) -> bool {
        let Some(job) = &mut self.opening else {
            return false;
        };
        let opened = job.preview.update(None, false);
        if let Some(error) = &job.preview.error {
            let err = error.clone();
            let job = self.opening.take().unwrap();
            if let Some(target) = job.target {
                self.offline.insert(target, err.clone());
                self.resync_source(target);
            }
            self.notice = format!("{}: {err}", job.name);
        } else if let Some(media) = opened {
            let job = self.opening.take().unwrap();
            let id = if let Some(target) = job.target {
                self.offline.remove(&target);
                if let Some(src) = self.project.sources.get_mut(&target) {
                    src.path = media.path.clone();
                }
                self.library.insert(target, media);
                self.previews.insert(target, job.preview);
                self.resync_source(target);
                target
            } else {
                let id = self.import(media);
                self.previews.insert(id, job.preview);
                if job.place && self.timeline.clips().is_empty() && self.edit.pending.is_none() {
                    self.place(id, false);
                } else if self.timeline.clips().is_empty() && self.monitor.is_none() {
                    self.monitor = Some(id);
                }
                id
            };
            let _ = id;
        } else {
            tx.wake_after(Duration::from_millis(150));
            return true;
        }
        self.start_next();
        true
    }
    fn save_to(&mut self, path: PathBuf) -> bool {
        match storage::save_project(&self.project, &path) {
            Ok(()) => {
                self.project_path = Some(path);
                self.saved_state = self.project.clone();
                self.recovered = false;
                self.clear_autosave();
                self.notice = format!("Saved {}", self.project_title());
                true
            }
            Err(err) => {
                self.notice = err;
                false
            }
        }
    }
    fn project_dialog_opts(&self, title: &str, save: bool) -> FileDialogOptions {
        FileDialogOptions {
            title: title.into(),
            directory: self
                .project_path
                .as_ref()
                .and_then(|p| p.parent())
                .map(Path::to_path_buf),
            file_name: save.then(|| {
                self.project_path
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "project.crocus".into())
            }),
            filters: vec![("Crocus Project".into(), vec!["crocus".into()])],
            ..Default::default()
        }
    }
    fn request_save(&mut self, tx: &mut Tx, save_as: bool, then: Option<PendingIntent>) {
        self.pause();
        self.unsaved_prompt = None;
        if !save_as {
            if let Some(path) = self.project_path.clone() {
                if self.save_to(path) {
                    if let Some(intent) = then {
                        self.run_intent(intent, tx);
                    }
                }
                return;
            }
        }
        let opts = self.project_dialog_opts("Save project", true);
        tx.save_file(opts, move |s: &mut Editor, result, tx| match result {
            Ok(Some(path)) => {
                if s.save_to(path) {
                    if let Some(intent) = then.clone() {
                        s.run_intent(intent, tx);
                    }
                }
            }
            Ok(None) => {}
            Err(e) => s.notice = e.to_string(),
        });
    }
    fn load_from_project(&mut self, project: Project, path: Option<PathBuf>, recovered: bool) {
        self.pause();
        self.edit = Editing::default();
        self.timeline = Self::new().timeline;
        self.library.clear();
        self.previews.clear();
        self.offline.clear();
        self.queue.clear();
        self.opening = None;
        self.monitor = None;
        self.confirm = false;
        self.unsaved_prompt = None;
        self.panel = Panel::Monitor;
        self.notice.clear();

        self.next_id = storage::next_free_id(&project);
        self.project = project;
        self.configured = true;
        self.project_path = path;
        self.recovered = recovered;
        self.saved_state = if recovered {
            Project::default()
        } else {
            self.project.clone()
        };
        self.fields = self.project.settings.fields();
        self.timeline.set_fps(self.project.settings.fps());

        // Rebuild timeline tracks, markers and objects.
        for t in self.timeline.tracks().to_vec() {
            self.timeline.remove_track(&t.id);
        }
        for &frame in &self.project.markers {
            self.timeline.add_marker(
                TimelineMarker::new(format!("mark-{frame}"), frame).label(format!("{frame}")),
            );
        }
        for index in 0..self.project.tracks.len() {
            let track = &self.project.tracks[index];
            self.timeline.add_track(lane(track));
            let id = track.id.clone();
            for i in 0..track.objects.len() {
                self.sync_object(&id, i);
            }
        }
        self.select_track(self.project.tracks[0].id.clone());
        self.timeline.set_playhead(0);
        self.timeline.fit_content(12.);

        let sources: Vec<(SourceId, PathBuf)> = self
            .project
            .sources
            .iter()
            .map(|(&id, s)| (id, s.path.clone()))
            .collect();
        for (id, src_path) in sources {
            if !src_path.is_file() {
                self.offline
                    .insert(id, format!("Missing file: {}", src_path.display()));
                self.resync_source(id);
            } else {
                self.queue.push_back(QueueItem {
                    input: Input::File(src_path),
                    place: false,
                    target: Some(id),
                });
            }
        }
        self.start_next();
        if !self.offline.is_empty() {
            self.notice = format!(
                "{} offline media source(s) — use Relink in the Media bin",
                self.offline.len()
            );
        }
        self.edited = true;
    }
    fn open_project_file(&mut self, path: PathBuf) -> bool {
        match storage::load_project(&path) {
            Ok(project) => {
                self.load_from_project(project, Some(path), false);
                self.clear_autosave();
                true
            }
            Err(err) => {
                self.notice = err;
                false
            }
        }
    }
    fn request_open(&mut self, path: Option<PathBuf>, tx: &mut Tx) {
        self.pause();
        if self.is_dirty() {
            self.unsaved_prompt = Some(PendingIntent::Open(path));
            return;
        }
        self.run_intent(PendingIntent::Open(path), tx);
    }
    fn request_new(&mut self) {
        self.pause();
        if self.is_dirty() {
            self.unsaved_prompt = Some(PendingIntent::New);
            return;
        }
        self.show_panel(Panel::Project);
    }
    fn run_intent(&mut self, intent: PendingIntent, tx: &mut Tx) {
        self.unsaved_prompt = None;
        match intent {
            PendingIntent::Close => {
                self.clear_autosave();
                self.saved_state = self.project.clone();
                self.recovered = false;
                tx.close_window();
            }
            PendingIntent::Quit => {
                self.clear_autosave();
                self.saved_state = self.project.clone();
                self.recovered = false;
                tx.quit();
            }
            PendingIntent::New => {
                self.show_panel(Panel::Project);
            }
            PendingIntent::Open(Some(path)) => {
                self.open_project_file(path);
            }
            PendingIntent::Open(None) => {
                let opts = self.project_dialog_opts("Open project", false);
                tx.open_file(opts, |s: &mut Editor, result, _| match result {
                    Ok(Some(path)) => {
                        s.open_project_file(path);
                    }
                    Ok(None) => {}
                    Err(e) => s.notice = e.to_string(),
                });
            }
        }
    }
    fn drop_paths(&mut self, files: Vec<PathBuf>, tx: &mut Tx) {
        let mut project_file = None;
        let mut media_files = Vec::new();
        for path in files {
            if project_file.is_none() && storage::is_project_file(&path) {
                project_file = Some(path);
            } else {
                media_files.push(path);
            }
        }
        if let Some(path) = project_file {
            self.request_open(Some(path), tx);
        }
        if !media_files.is_empty() {
            self.enqueue(media_files);
        }
    }
    fn autosave_now(&mut self) {
        let Some(path) = self.autosave_path.clone() else {
            return;
        };
        if !self.is_dirty() {
            return;
        }
        if self.last_autosaved_project.as_ref() == Some(&self.project) {
            return;
        }
        if storage::write_autosave(&path, self.project_path.as_deref(), &self.project).is_ok() {
            self.last_autosaved_project = Some(self.project.clone());
        }
    }
    fn clear_autosave(&mut self) {
        if let Some(path) = &self.autosave_path {
            storage::remove_autosave(path);
        }
        self.last_autosaved_project = None;
    }
    fn accept_recovery(&mut self) {
        if let Some(offer) = self.recovery_offer.take() {
            storage::remove_autosave(&offer.path);
            self.load_from_project(offer.data.project, offer.data.project_path, true);
            if self.offline.is_empty() {
                self.notice =
                    "Recovered unsaved session — save your project to keep changes".into();
            }
        }
    }
    fn discard_recovery(&mut self) {
        if let Some(offer) = self.recovery_offer.take() {
            storage::remove_autosave(&offer.path);
            self.notice.clear();
        }
    }
    fn show_panel(&mut self, panel: Panel) {
        self.pause();
        self.notice.clear();
        self.confirm = false;
        self.panel = panel;
        self.fields = self.project.settings.fields();
        self.select_track(self.track.clone());
    }
    fn create(&mut self) {
        let Some(settings) = Settings::parse(&self.fields) else {
            self.notice = "Check dimensions, fps (e.g. 30000/1001) and sample rate in Hz".into();
            return;
        };
        if (!self.timeline.clips().is_empty() || self.is_dirty()) && !self.confirm {
            self.confirm = true;
            return;
        }
        self.pause();
        self.edit = Editing::default();
        self.timeline = Self::new().timeline;
        self.project = Project {
            sources: std::mem::take(&mut self.project.sources),
            ..Default::default()
        };
        self.project.settings = settings;
        self.configured = true;
        self.project_path = None;
        self.recovered = false;
        self.saved_state = self.project.clone();
        self.clear_autosave();
        self.timeline.set_fps(settings.fps());
        self.track = "base".into();
        self.monitor = None;
        if let Some(job) = &mut self.opening {
            job.place = false
        }
        self.show_panel(Panel::Monitor);
    }
    fn select_track(&mut self, id: String) {
        self.rename = TextEdit::new(&self.project.track(&id).name);
        self.track = id;
        self.confirm = false;
    }
    fn sync_track(&mut self) {
        self.timeline
            .add_track(lane(self.project.track(&self.track)));
    }
    fn add_track(&mut self) {
        let before = self.snapshot();
        let id = format!("track-{}", self.id());
        self.project.tracks.push(Track::new(
            &id,
            format!("Track {}", self.project.tracks.len() + 1),
        ));
        self.select_track(id);
        self.sync_track();
        self.timeline
            .set_scroll_y(self.timeline.total_tracks_height());
        self.remember(before);
    }
    fn reorder(&mut self, delta: isize) {
        let before = self.snapshot();
        let tracks = &mut self.project.tracks;
        let i = tracks.iter().position(|t| t.id == self.track).unwrap();
        let j = i.saturating_add_signed(delta);
        if j >= tracks.len() || j == i {
            return;
        }
        tracks.swap(i, j);
        // Rune has no reorder operation. Restore the view in document order.
        let clips = self.timeline.clips().to_vec();
        for t in tracks.iter() {
            self.timeline.remove_track(&t.id.clone().into());
        }
        for t in tracks {
            self.timeline.add_track(lane(t));
        }
        for c in clips {
            self.timeline.add_clip(c);
        }
        self.confirm = false;
        self.remember(before);
    }
    fn remove_track(&mut self) {
        let track = self.project.track(&self.track);
        if self.project.tracks.len() == 1 || track.locked {
            self.notice = "Keep one track and unlock before removing".into();
            return;
        }
        if !self.confirm && !track.objects.is_empty() {
            self.confirm = true;
            return;
        }
        let before = self.snapshot();
        self.timeline.remove_track(&self.track.clone().into());
        self.project.tracks.retain(|t| t.id != self.track);
        self.select_track(self.project.tracks[0].id.clone());
        self.timeline.set_playhead(
            self.timeline
                .playhead()
                .min((self.timeline.content_end_frame() - 1).max(0)),
        );
        self.remember(before);
    }
    // Rune clips are the view of project objects. Only timed sources need
    // source offsets. The document retains fractional seconds through trims.
    fn sync_object(&mut self, track: &str, index: usize) {
        let o = &self.project.track(track).objects[index];
        let mut clip = TimelineClip::new(o.id.clone(), track, o.start, o.duration);
        let (name, color) = match &o.kind {
            ObjectKind::Video(p) | ObjectKind::Audio(p) => {
                if let Some(media) = self.library.get(&p.source) {
                    let unit = frame_time(1, self.project.settings.rate) * p.speed;
                    let before = (p.source_start / unit).floor().to_integer() as i64;
                    let after = ((media.timing.time(media.timing.count()) - p.source_start) / unit)
                        .ceil()
                        .to_integer() as i64;
                    clip = clip.source_in(before).source_length(before + after);
                    (
                        media.name(),
                        if matches!(o.kind, ObjectKind::Audio(_)) {
                            0xf1bd76
                        } else if before == 0 {
                            0xa898ff
                        } else {
                            0x5edaca
                        },
                    )
                } else {
                    let label = self.source_name(p.source);
                    if self.offline.contains_key(&p.source) {
                        (format!("[Offline] {label}"), 0xb44c5c)
                    } else {
                        (format!("[Loading] {label}"), 0x676a7e)
                    }
                }
            }
            ObjectKind::Image { source } => {
                let label = self.source_name(*source);
                if self.offline.contains_key(source) {
                    (format!("[Offline] {label}"), 0xb44c5c)
                } else {
                    (label, 0x79b5fa)
                }
            }
            ObjectKind::Text { content } => (content.clone(), 0xf8a5d0),
            ObjectKind::Shape { geometry, .. } => (geometry.clone(), 0x94d7af),
            ObjectKind::Adjustment => ("Adjustment".into(), 0x9eacbe),
        };
        self.timeline
            .add_clip(clip.label(name).color(rune::Color::srgb(color)));
    }
    fn mark(&mut self, out: bool) {
        if let Some(m) = self.monitor.and_then(|id| self.library.get_mut(&id)) {
            if out {
                m.end = m.cursor + 1;
                m.first = m.first.min(m.cursor)
            } else {
                m.first = m.cursor;
                m.end = m.end.max(m.cursor + 1)
            }
        }
    }
    fn active(&self) -> Option<(&Track, &Object)> {
        self.project.visible(self.timeline.playhead())
    }
    fn playback(&self) -> Option<&Playback> {
        match &self.active()?.1.kind {
            ObjectKind::Video(p) => Some(p),
            _ => None,
        }
    }
    fn current_id(&self) -> Option<SourceId> {
        self.monitor.or_else(|| Some(self.playback()?.source))
    }
    fn source(&self) -> Option<i64> {
        if let Some(id) = self.monitor {
            return Some(self.library.get(&id)?.cursor);
        }
        let (_, object) = self.active()?;
        let ObjectKind::Video(p) = &object.kind else {
            return None;
        };
        let time = p.time(
            self.timeline.playhead() - object.start,
            self.project.settings.rate,
        );
        Some(self.library.get(&p.source)?.timing.frame(time))
    }
    #[cfg(test)]
    fn split(&mut self) {
        self.command(Action::Split)
    }
    // Rune's timeline can repaint its live canvas without calling view.
    // Also poll the media worker and refresh the transport on these events.
    fn edited(&mut self, tx: &mut Tx) {
        self.pause();
        self.monitor = None;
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
        if let Some(id) = self.monitor {
            let m = self.library.get_mut(&id).unwrap();
            if m.cursor >= m.timing.count() - 1 {
                m.cursor = 0
            }
            self.playing = true;
            return;
        }
        if self.timeline.clips().is_empty() {
            return;
        }
        if self.timeline.playhead() >= self.timeline.content_end_frame() - 1 {
            self.timeline.set_playhead(0);
        }
        self.playing = true;
    }
    fn step(&mut self, delta: i64) {
        self.pause();
        if let Some(id) = self.monitor {
            let m = self.library.get_mut(&id).unwrap();
            m.cursor = (m.cursor + delta).clamp(0, m.timing.count() - 1);
            return;
        }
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
    let headless = std::env::args().any(|a| {
        matches!(
            a.as_str(),
            "--snap" | "--tree" | "--script" | "--strip" | "--trace" | "--video"
        )
    });
    let explicit_autosave = std::env::var_os("CROCUS_AUTOSAVE_DIR").is_some_and(|v| !v.is_empty());
    if !headless || explicit_autosave {
        let dir = storage::autosave_dir();
        let session = format!("{}", std::process::id());
        let mine = storage::session_autosave_path(&dir, &session);
        if let Some((path, data)) = storage::find_latest_recovery(&dir, Some(&mine)) {
            s.recovery_offer = Some(RecoveryOffer { path, data });
        }
        s.autosave_path = Some(mine);
    }
    let extra = rune::extra_args();
    if let Some(first) = extra.first().map(PathBuf::from) {
        if storage::is_project_file(&first) {
            s.open_project_file(first);
            return;
        }
    }
    let path = extra.first().map(PathBuf::from).or_else(|| {
        std::env::var_os("CROCUS_VIDEO")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
    });
    if let Some(input) = Input::initial(path) {
        s.queue.push_back(QueueItem {
            input,
            place: true,
            target: None,
        });
        s.enqueue(extra.iter().skip(1).map(PathBuf::from));
    }
}

fn poll(s: &mut Editor, now: f64, tx: &mut Tx) -> bool {
    let mut changed = s.update_import(tx);
    let before = s.timeline.playhead();
    let playing = s.playing;
    if let Some(id) = s.monitor {
        if let Some(m) = s.library.get_mut(&id) {
            if playing {
                let (start, anchor) = *s.clock.get_or_insert((now, m.cursor));
                let elapsed = now - start + m.timing.seconds(anchor);
                let mut frame = m.cursor;
                while frame + 1 < m.timing.count() && m.timing.seconds(frame + 1) <= elapsed {
                    frame += 1;
                }
                changed |= m.cursor != frame;
                m.cursor = frame;
                if elapsed >= m.timing.seconds(m.timing.count()) {
                    s.pause()
                } else {
                    tx.wake_after(Duration::from_millis(8));
                }
            }
        } else {
            s.monitor = None;
            s.pause();
        }
    } else if playing {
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
    if let Some(id) = s.current_id() {
        let target = s.source();
        if let Some(p) = s.previews.get_mut(&id) {
            let prior = (p.shown, p.error.is_some());
            p.update(target, s.playing);
            changed |= prior != (p.shown, p.error.is_some());
            if p.error.is_some() {
                s.pause();
            }
        }
    }
    let title = s.window_title();
    let dirty = s.is_dirty();
    if title != s.last_title {
        s.last_title = title.clone();
        tx.set_title(title);
    }
    if dirty != s.last_dirty {
        s.last_dirty = dirty;
        tx.set_document_edited(dirty);
        tx.set_represented_file(s.project_path.clone());
    }
    if dirty && s.autosave_path.is_some() {
        if now - s.last_autosave >= AUTOSAVE_INTERVAL_SECS {
            s.autosave_now();
            s.last_autosave = now;
        }
    }
    std::mem::take(&mut s.edited)
        || changed
        || before != s.timeline.playhead()
        || playing != s.playing
}

fn command_char(event: &KeyEvent) -> Option<char> {
    match &event.key {
        Key::Command(c) => Some(c.to_ascii_lowercase()),
        Key::Text(t) if event.mods.ctrl || event.mods.cmd => {
            t.chars().next().map(|c| c.to_ascii_lowercase())
        }
        _ => None,
    }
}

fn key(s: &mut Editor, event: &KeyEvent, tx: &mut Tx) -> bool {
    if s.unsaved_prompt.is_some() {
        if event.key == Key::Escape {
            s.unsaved_prompt = None;
            return true;
        }
        return false;
    }
    if s.recovery_offer.is_some() {
        return false;
    }
    if s.edit.pending.is_some() {
        match event.key {
            Key::Escape => s.cancel(),
            Key::Enter => s.accept(),
            _ => return false,
        }
        return true;
    }
    if let Some(c) = command_char(event) {
        match c {
            's' => {
                s.request_save(tx, event.mods.shift, None);
                return true;
            }
            'o' => {
                s.request_open(None, tx);
                return true;
            }
            'n' => {
                s.request_new();
                return true;
            }
            _ => {}
        }
    }
    if s.panel != Panel::Monitor && s.panel != Panel::Edit {
        if event.key == Key::Escape {
            s.show_panel(Panel::Monitor);
            return true;
        }
        return false;
    }
    if event.key == Key::Escape {
        if s.edit.gesture.is_some() {
            s.cancel()
        } else if s.panel == Panel::Edit {
            s.show_panel(Panel::Monitor)
        } else {
            s.timeline.clear_selection();
        }
        return true;
    }
    if let Some(action) = Action::shortcut(event) {
        s.command(action);
        return true;
    }
    if s.panel != Panel::Monitor || s.edit.gesture.is_some() {
        return false;
    }
    match &event.key {
        Key::Text(t) if t == "i" => s.mark(false),
        Key::Text(t) if t == "o" => s.mark(true),
        Key::Left => s.step(-1),
        Key::Right => s.step(1),
        Key::Text(t) if t == " " => s.toggle(),
        Key::Text(t) if t == "e" => s.show_panel(Panel::Edit),
        Key::Text(t) if t == "+" || t == "=" => s.zoom(2.),
        Key::Text(t) if t == "-" => s.zoom(0.5),
        Key::Text(t) if t == "0" => {
            s.timeline.fit_content(12.);
        }
        _ => return false,
    }
    true
}

fn close_request(s: &mut Editor, _: &mut Tx) -> CloseResponse {
    if s.is_dirty() {
        s.pause();
        s.unsaved_prompt = Some(PendingIntent::Close);
        CloseResponse::Defer
    } else {
        s.clear_autosave();
        CloseResponse::Close
    }
}

fn quit_request(s: &mut Editor, _: &mut Tx) -> QuitResponse {
    if s.is_dirty() {
        s.pause();
        s.unsaved_prompt = Some(PendingIntent::Quit);
        QuitResponse::Defer
    } else {
        s.clear_autosave();
        QuitResponse::Quit
    }
}

fn on_close(s: &mut Editor, _: &mut Tx) {
    s.clear_autosave();
}

fn main() {
    App::new(AppSpec {
        min_size: Some((800., 540.)),
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(key),
        ..AppSpec::new("Crocus", (1120., 760.), Editor::new, ui::view)
    })
    .on_close_request(close_request)
    .on_quit_request(quit_request)
    .on_close(on_close)
    .run();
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
        let mut overlay = media(25, 100);
        overlay.first = 50;
        overlay.end = 58;
        let id = editor.import(overlay);
        editor.select_track("upper".into());
        editor.timeline.set_playhead(10);
        editor.place(id, false);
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
        editor
            .project
            .move_object("base", "base", right.as_str(), 12, 12, 0);
        editor.sync_object("base", 1);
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

    impl Editor {
        fn load(&mut self, count: i64, fps: f64) {
            let id = self.import(media(fps as i32, count));
            self.place(id, true);
        }
    }
    pub(super) fn media(fps: i32, count: i64) -> Media {
        Media {
            path: format!("video-{fps}.mp4").into(),
            stream: 0,
            format: "mpeg4".into(),
            settings: Settings {
                rate: (fps, 1),
                ..Default::default()
            },
            timing: media::Timing::new((0..count).collect(), (1, fps), count, (fps, 1)),
            cursor: 0,
            first: 0,
            end: count,
        }
    }
    #[test]
    fn project_settings_validate_and_reset_only_after_confirmation() {
        let mut s = Editor::new();
        let id = s.import(media(24, 48));
        assert_eq!(s.project.settings.rate, (24, 1));
        s.place(id, true);
        s.show_panel(Panel::Project);
        s.fields[2] = TextEdit::new("30/0");
        s.create();
        assert!(!s.confirm);
        s.fields[2] = TextEdit::new("30000/1001");
        s.create();
        assert!(s.confirm);
        assert_eq!(s.timeline.clips().len(), 1);
        s.create();
        assert!(
            s.project.tracks.iter().all(|t| t.objects.is_empty()) && s.timeline.clips().is_empty()
        );
        assert!(s.library.contains_key(&id));
        assert_eq!(s.project.settings.rate, (30000, 1001));
        s.place(id, true);
        assert_eq!(s.timeline.content_end_frame(), 60);
    }

    #[test]
    fn mixed_rate_excerpts_preserve_phase_across_trims_and_splits() {
        let mut s = Editor::new();
        let a = s.import(media(24, 48));
        s.place(a, true);
        let b = s.import(media(30, 90));
        assert_eq!(s.timeline.clips().len(), 1);
        s.monitor = Some(b);
        s.step(7);
        s.mark(false);
        s.step(29);
        s.mark(true);
        s.select_track("upper".into());
        s.timeline.set_playhead(12);
        s.place(b, false);
        s.library.get_mut(&b).unwrap().first = 1;
        s.place(b, true);
        assert_eq!(s.timeline.clips().len(), 3);
        let id = s.timeline.clips()[1].id.clone();
        s.project
            .move_object("upper", "upper", id.as_str(), 14, 22, 2);
        s.sync_object("upper", 0);
        s.timeline.set_playhead(22);
        s.split();
        for t in 0..65 {
            s.timeline.set_playhead(t);
            let expected = match t {
                0..14 => (Some(a), Some(t)),
                14..36 => (Some(b), Some(7 + (t - 12) * 30 / 24)),
                36..65 => (Some(b), Some(1 + (t - 36) * 30 / 24)),
                _ => unreachable!(),
            };
            assert_eq!((s.current_id(), s.source()), expected, "at {t}");
        }
    }
    #[test]
    fn variable_timestamps_hold_frames_until_next_presentation() {
        let timing = media::Timing::new(vec![100, 140, 220, 260], (1, 1000), 200, (25, 1));
        assert_eq!(timing.length(0, 4, (25, 1)), 5);
        assert_eq!(
            (0..5)
                .map(|i| timing.frame(frame_time(i, (25, 1))))
                .collect::<Vec<_>>(),
            [0, 1, 1, 2, 3]
        );
        assert_eq!(timing.frame(timing.time(2) - frame_time(1, (25, 1))), 1);
    }
    #[test]
    fn track_order_visibility_locks_and_removal_preserve_references() {
        let mut s = Editor::new();
        let a = s.import(media(24, 48));
        let b = s.import(media(24, 48));
        s.place(a, false);
        s.place(b, false);
        assert_eq!(s.timeline.clips().len(), 1);
        s.select_track("upper".into());
        s.place(b, false);
        assert_eq!(s.current_id(), Some(b));
        s.reorder(1);
        assert_eq!(s.current_id(), Some(a));
        s.project.track_mut("base").hidden = true;
        assert_eq!(s.current_id(), Some(b));
        s.project.track_mut(&s.track).locked = true;
        s.timeline.set_playhead(10);
        s.split();
        s.place(b, true);
        s.remove_track();
        assert!(!s.confirm);
        assert_eq!(s.timeline.clips().len(), 2);
        s.project.track_mut(&s.track).locked = false;
        s.remove_track();
        assert!(s.confirm);
        assert_eq!(
            s.project
                .tracks
                .iter()
                .map(|t| t.objects.len())
                .sum::<usize>(),
            2
        );
        s.remove_track();
        assert_eq!(
            s.project
                .tracks
                .iter()
                .map(|t| t.objects.len())
                .sum::<usize>(),
            1
        );
        s.add_track();
        assert_ne!(s.track.as_str(), "upper");
        assert!(s.library.contains_key(&b));
    }

    #[test]
    fn picker_and_drop_queue_all_paths_without_replacing_the_edit() {
        let mut s = Editor::new();
        let a = s.import(media(24, 48));
        s.place(a, true);
        let before = s.timeline.clips().to_vec();
        // No wake callback in this fixture. Inspect the queued inputs before opening.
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
        rt.click("import");
        rt.frame(0.02);
        assert!(rt.file_dialog_multiple());
        rt.resolve_file_dialog_files(Some(vec!["first.mp4".into(), "second.mp4".into()]))
            .unwrap();
        rt.frame(0.04);
        rt.drop_files(
            vec!["third.mkv".into(), "fourth.mov".into()],
            Some((450., 220.)),
        );
        rt.frame(0.06);
        assert_eq!(
            rt.state
                .queue
                .iter()
                .map(|item| {
                    assert!(!item.place);
                    item.input.name()
                })
                .collect::<Vec<_>>(),
            ["first.mp4", "second.mp4", "third.mkv", "fourth.mov"]
        );
        assert_eq!(rt.state.timeline.clips(), before);
    }

    #[test]
    fn bin_selection_marking_and_placement_use_the_chosen_track() {
        let mut s = Editor::new();
        let id = s.import(media(24, 48));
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
        for (i, key) in [
            "media-1",
            "next",
            "in",
            "next",
            "out",
            "tracks",
            "track-upper",
            "done",
            "place",
        ]
        .iter()
        .enumerate()
        {
            rt.click(key);
            rt.frame((i + 1) as f64 * 0.1);
        }
        assert_eq!(rt.state.monitor, None);
        assert_eq!(rt.state.current_id(), Some(id));
        assert_eq!(rt.state.source(), Some(1));
        let (track, clip) = rt.state.active().unwrap();
        assert_eq!(track.id, "upper");
        assert_eq!(clip.duration, 2);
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
        let object = &rt.state.project.track("upper").objects[0];
        assert_eq!(
            (object.start, object.duration),
            (trimmed.start, trimmed.duration)
        );
        let ObjectKind::Video(p) = &object.kind else {
            panic!()
        };
        assert_eq!(p.source_start, frame_time(trimmed.source_in, (30, 1)));
        let old = rt.state.timeline.px_per_frame();
        rt.click("zoom-in");
        assert!(rt.state.timeline.px_per_frame() > old);
        rt.click("play");
        assert!(rt.state.playing);
    }
}
