#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod audio;
#[cfg(test)]
mod audio_tests;
mod compositor;
#[cfg(test)]
mod compositor_tests;
mod easing;
#[cfg(test)]
mod edit_tests;
mod editing;
mod export;
mod gesture;
mod media;
mod preview;
mod project;
mod psd;
#[cfg(debug_assertions)]
mod sample;
mod storage;
#[cfg(test)]
mod storage_tests;
mod ui;
mod video;
mod visual;

use audio::{AudioBuffer, AudioEngine, AudioMix};
use compositor::{
    FitMode, GpuCompositor, ImageFrame, LayerInput, LayerStyle, Mask, MaskShape, Transform,
};
use preview::{Input, Preview};
use rune::{
    compose::{Compositor, DeviceKey, Frame},
    App, AppSpec, CloseResponse, Color, Drag, FileDialogOptions, Key, KeyEvent, LineCap, MenuItem,
    Phase, QuitResponse, Shape, Tx, Waker,
};
use rune_kit_core::{TimelineClip, TimelineMarker, TimelineState, TimelineTrack};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use editing::{Action, Editing};
use media::{Media, MediaKind};
use project::{frame_time, Object, ObjectKind, Project, Settings, Source, SourceId, Track};
use rune::TextEdit;
use std::collections::{BTreeMap, HashMap, VecDeque};

const AUTOSAVE_INTERVAL_SECS: f64 = 15.0;
const DEFAULT_STILL_SECONDS: f64 = 5.0;

#[derive(PartialEq, Eq)]
enum Panel {
    Export,
    Monitor,
    Project,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SliderParam {
    Width,
    Height,
    X,
    Y,
    Rotation,
    Opacity,
    Volume,
    Pan,
    FadeIn,
    FadeOut,
    MaskX,
    MaskY,
    MaskWidth,
    MaskHeight,
    MaskFeather,
    Visual(&'static str, visual::Control),
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum AnchorKind {
    Move,
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
    Rotate,
}
struct ParamDrag {
    before: editing::Snapshot,
}
struct ViewerDrag {
    before: editing::Snapshot,
    anchor: AnchorKind,
    start_transform: Transform,
    target_transform: Transform,
    size_offset: (f64, f64),
    start_view: (f64, f64),
    base_size: (f64, f64),
    start_angle: f64,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Transform,
    Layers,
    Blink,
    Easing,
    Color,
    Lut,
    Warp,
    Mask,
}
const SECTION_COUNT: usize = Section::Mask as usize + 1;

struct PsdInspector<'a> {
    id: &'a str,
    doc: &'a psd::PsdDocument,
    source: SourceId,
    generation: u64,
    rules: bool,
    overrides: &'a BTreeMap<String, bool>,
    rendered: BTreeMap<String, bool>,
    blink: Option<project::Blink>,
    keyed: bool,
    layer_target: Option<i64>,
    animated: bool,
    inside: bool,
    unlocked: bool,
}

enum EffectEdit {
    Add,
    Toggle,
    Remove,
    Configure(project::Blink),
    Parameter(visual::Control, i32),
    Look(&'static str, Option<visual::Cube>),
    Reset,
}

enum PsdEdit {
    Toggle(usize),
    Rules,
    Reset,
    Key,
}

struct PsdCompositeRef {
    doc: Arc<psd::PsdDocument>,
    rules: bool,
    overrides: BTreeMap<String, bool>,
    cfg_hash: u64,
    cache_slot: u64,
}
#[derive(PartialEq)]
struct CompositeKey {
    project: (u32, u32),
    layers: Vec<(SourceId, u64, u64, Transform, LayerStyle)>,
}
struct CompositeLayer {
    source: SourceId,
    frame_gen: u64,
    frame: Arc<ImageFrame>,
    psd: Option<PsdCompositeRef>,
    transform: Transform,
    style: LayerStyle,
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
const LANE_HEIGHT: f32 = 36.;
pub const RULER_HEIGHT: f32 = 32.;
pub const DIVIDER_HEIGHT: f32 = 6.;
pub const DEFAULT_TIMELINE_HEIGHT: f32 = 186.;
const MIN_TIMELINE_HEIGHT: f32 = RULER_HEIGHT + LANE_HEIGHT * 2.;
const MIN_PREVIEW_HEIGHT: f32 = 180.;
fn lane(track: &Track) -> TimelineTrack {
    let mut lane = TimelineTrack::new(track.id.clone(), track.name.clone())
        .height(LANE_HEIGHT)
        .locked(track.locked);
    lane.muted = track.hidden;
    lane
}

struct Editor {
    export_form: export::Form,
    export_job: Option<export::Job>,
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
    still_duration: f64,
    still_field: TextEdit,
    project_menu: bool,
    context_menu: Option<(f32, f32, Option<String>)>,
    track_menu: Option<(f32, f32)>,
    inspector_open: bool,
    sections: Option<(String, [bool; SECTION_COUNT])>,
    effect_picker: rune_kit_core::SelectState,
    blend_picker: rune_kit_core::SelectState,
    look_picker: rune_kit_core::SelectState,
    lut_job: Option<visual::Import>,
    blink_pickers: [rune_kit_core::SelectState; 5],
    easing_picker: rune_kit_core::SelectState,
    inspector_target: Option<(String, Transform)>,
    inspector_fields: [TextEdit; 6],
    param_drag: Option<ParamDrag>,
    viewer_drag: Option<ViewerDrag>,
    timeline_height: f32,
    divider_anchor: Option<(f32, f32)>,
    composite_layers: Vec<CompositeLayer>,
    composite_revision: u64,
    composite_key: Option<CompositeKey>,
    composite_active: bool,
    configured: bool,
    panel: Panel,
    notice: String,
    next_id: u64,
    library: BTreeMap<SourceId, Media>,
    audio_buffers: BTreeMap<SourceId, AudioBuffer>,
    audio_engine: Option<AudioEngine>,
    offline: BTreeMap<SourceId, String>,

    previews: HashMap<SourceId, Preview>,
    queue: VecDeque<QueueItem>,
    opening: Option<Import>,
    monitor: Option<SourceId>,
    track: String,
    rename: TextEdit,
    rename_target: Option<String>,
    inline_name: TextEdit,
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
        timeline.set_viewport_size([930., DEFAULT_TIMELINE_HEIGHT - RULER_HEIGHT]);
        let project = Project::default();
        timeline.set_fps(project.settings.fps());
        for t in &project.tracks {
            timeline.add_track(lane(t));
        }
        Self {
            export_form: export::Form::new(&project),
            export_job: None,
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
            still_duration: DEFAULT_STILL_SECONDS,
            still_field: TextEdit::new("5"),
            project_menu: false,
            context_menu: None,
            track_menu: None,
            inspector_open: false,
            sections: None,
            effect_picker: Default::default(),
            blend_picker: Default::default(),
            look_picker: Default::default(),
            lut_job: None,
            blink_pickers: Default::default(),
            easing_picker: Default::default(),
            inspector_target: None,
            inspector_fields: Transform::default().fields(1920.0, 1080.0),
            param_drag: None,
            viewer_drag: None,
            timeline_height: DEFAULT_TIMELINE_HEIGHT,
            divider_anchor: None,
            composite_layers: Vec::new(),
            composite_revision: 0,
            composite_key: None,
            composite_active: false,
            configured: false,
            panel: Panel::Monitor,
            notice: String::new(),
            next_id: 1,
            library: BTreeMap::new(),
            audio_buffers: BTreeMap::new(),
            audio_engine: None,
            offline: BTreeMap::new(),

            previews: HashMap::new(),
            queue: VecDeque::new(),
            opening: None,
            monitor: None,
            track: "base".into(),
            rename: TextEdit::new("Track 1"),
            rename_target: None,
            inline_name: TextEdit::new(""),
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
            let rate = self.project.settings.audio;
            self.opening = Some(Import {
                name: item.input.name().to_owned(),
                preview: Preview::start(item.input, wake, rate),
                place: item.place,
                target: item.target,
            });
        }
    }
    fn import(&mut self, media: Media) -> SourceId {
        if media.kind == MediaKind::Video && self.library.is_empty() && !self.configured {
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
                        ObjectKind::Image { source } | ObjectKind::Psd { source, .. } => {
                            *source == id
                        }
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
        self.audio_buffers.remove(&id);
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
        } else if let Some((media, audio_buf)) = opened {
            let job = self.opening.take().unwrap();
            let id = if let Some(target) = job.target {
                self.offline.remove(&target);
                if let Some(src) = self.project.sources.get_mut(&target) {
                    src.path = media.path.clone();
                }
                self.library.insert(target, media);
                if let Some(buf) = audio_buf {
                    self.audio_buffers.insert(target, buf);
                }
                self.previews.insert(target, job.preview);
                self.resync_source(target);
                target
            } else {
                let id = self.import(media);
                if let Some(buf) = audio_buf {
                    self.audio_buffers.insert(id, buf);
                }
                self.previews.insert(id, job.preview);
                if job.place && self.timeline.clips().is_empty() && self.edit.pending.is_none() {
                    self.place(id, false);
                } else if self.timeline.clips().is_empty() && self.monitor.is_none() {
                    self.monitor = Some(id);
                }
                id
            };
            self.sync_audio_engine();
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
        self.project_menu = false;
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
        self.rename_target = None;
        self.lut_job = None;
        self.edit = Editing::default();
        self.timeline = Self::new().timeline;
        self.library.clear();
        self.audio_buffers.clear();
        self.previews.clear();
        self.offline.clear();
        self.queue.clear();
        self.opening = None;
        self.monitor = None;
        self.confirm = false;
        self.unsaved_prompt = None;
        self.context_menu = None;
        self.track_menu = None;
        self.panel = Panel::Monitor;
        self.notice.clear();

        self.next_id = storage::next_free_id(&project);
        self.project = project;
        if self.project.tracks.is_empty() {
            self.project.tracks = Project::default().tracks;
        }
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
        self.project_menu = false;
        if self.is_dirty() {
            self.unsaved_prompt = Some(PendingIntent::Open(path));
            return;
        }
        self.run_intent(PendingIntent::Open(path), tx);
    }
    fn request_new(&mut self) {
        self.pause();
        self.project_menu = false;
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
        self.project_menu = false;
        self.context_menu = None;
        self.track_menu = None;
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
        self.rename_target = None;
        self.lut_job = None;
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
    fn rename_track(&mut self, id: String, name: String) {
        let name = name.trim();
        let Some(track) = self.project.tracks.iter().find(|t| t.id == id) else {
            return;
        };
        if name.is_empty() || track.name == name {
            return;
        }
        let before = self.snapshot();
        let track = self.project.track_mut(&id);
        track.name = name.into();
        self.timeline.add_track(lane(track));
        if self.track == id {
            self.rename = TextEdit::new(name);
        }
        self.remember(before);
    }
    fn begin_rename(&mut self, id: &str, tx: &mut Tx) {
        if self.edit.pending.is_some()
            || self.edit.gesture.is_some()
            || self.unsaved_prompt.is_some()
            || self.recovery_offer.is_some()
        {
            return;
        }
        let Some(index) = self.project.tracks.iter().position(|track| track.id == id) else {
            return;
        };
        // Bring partially clipped rows fully into view before focusing the field.
        let top = index as f32 * LANE_HEIGHT;
        let height = self.timeline.viewport().viewport_size[1];
        let offset = self
            .timeline
            .scroll_y()
            .clamp(top + LANE_HEIGHT - height, top);
        self.scroll_tracks(offset);
        self.inline_name = TextEdit::new(&self.project.tracks[index].name);
        self.rename_target = Some(id.into());
        tx.instant();
        tx.focus("inline-track-name", false);
    }
    fn finish_rename(&mut self) {
        if let Some(id) = self.rename_target.take() {
            self.rename_track(id, self.inline_name.text.clone());
        }
    }
    fn sync_track(&mut self) {
        let id = self.track.clone();
        self.timeline.add_track(lane(self.project.track(&id)));
        let objects = self.project.track(&id).objects.len();
        for index in 0..objects {
            self.sync_object(&id, index);
        }
    }
    #[cfg(test)]
    fn add_track(&mut self) {
        let before = self.snapshot();
        self.remove_spacer();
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
        let y = self.timeline.scroll_y();
        for t in self.timeline.tracks().to_vec() {
            self.timeline.remove_track(&t.id);
        }
        for t in tracks {
            self.timeline.add_track(lane(t));
        }
        for c in clips {
            self.timeline.add_clip(c);
        }
        self.scroll_tracks(y);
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
        self.remove_spacer();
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
        let hidden = self.project.track(track).hidden;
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
            ObjectKind::Psd { source, .. } => {
                let label = self.source_name(*source);
                if self.offline.contains_key(source) {
                    (format!("[Offline] {label}"), 0xb44c5c)
                } else {
                    (label, 0x9b8afb)
                }
            }
            ObjectKind::Text { content } => (content.clone(), 0xf8a5d0),
            ObjectKind::Shape { geometry, .. } => (geometry.clone(), 0x94d7af),
            ObjectKind::Adjustment => ("Adjustment".into(), 0x9eacbe),
        };
        let color = if hidden {
            let lum = rune::Color::srgb(color).luminance().clamp(0.0, 1.0) * 0.28;
            rune::Color {
                r: lum,
                g: lum,
                b: lum,
                a: 1.0,
            }
        } else {
            rune::Color::srgb(color)
        };
        self.timeline.add_clip(clip.label(name).color(color));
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
    fn current_id(&self) -> Option<SourceId> {
        self.monitor.or_else(|| match &self.active()?.1.kind {
            ObjectKind::Video(p) => Some(p.source),
            ObjectKind::Image { source } | ObjectKind::Psd { source, .. } => Some(*source),
            _ => None,
        })
    }
    fn source(&self) -> Option<i64> {
        if let Some(id) = self.monitor {
            return Some(self.library.get(&id)?.cursor);
        }
        let (_, object) = self.active()?;
        match &object.kind {
            ObjectKind::Video(p) => {
                let time = p.time(
                    self.timeline.playhead() - object.start,
                    self.project.settings.rate,
                );
                Some(self.library.get(&p.source)?.timing.frame(time))
            }
            ObjectKind::Image { source } | ObjectKind::Psd { source, .. } => {
                self.library.contains_key(source).then_some(0)
            }
            _ => None,
        }
    }
    fn update_composite(&mut self) -> bool {
        let was_active = self.composite_active;
        if self.monitor.is_some() {
            self.composite_active = false;
            return was_active;
        }
        let playhead = self.timeline.playhead();
        let visible = self.project.visible_layers(playhead);
        if visible.is_empty() {
            self.composite_active = false;
            self.composite_key = None;
            self.composite_layers.clear();
            return was_active;
        }
        let needs_composite = visible.len() > 1
            || visible.iter().any(|(_, o)| {
                matches!(o.kind, ObjectKind::Image { .. } | ObjectKind::Psd { .. })
                    || !o.transform_at(playhead).is_default()
                    || !LayerStyle::from_effects(&o.effects).is_default()
            });
        if !needs_composite {
            self.composite_active = false;
            self.composite_layers.clear();
            return was_active;
        }

        let mut key_layers = Vec::with_capacity(visible.len());
        let mut layers = Vec::with_capacity(visible.len());

        // Iterate back-to-front so upper tracks composite over lower tracks.
        for &(_, obj) in visible.iter().rev() {
            let (src_id, psd_cfg) = match &obj.kind {
                ObjectKind::Video(p) => (p.source, None),
                ObjectKind::Image { source } => (*source, None),
                ObjectKind::Psd {
                    source,
                    psd_toolkit_rules,
                    ..
                } => (*source, Some(*psd_toolkit_rules)),
                _ => continue,
            };
            let transform = obj.transform_at(playhead);
            let style = LayerStyle::from_effects(&obj.effects);
            let Some(preview) = self.previews.get(&src_id) else {
                continue;
            };
            let Some(frame) = preview.last_frame.clone() else {
                continue;
            };
            let (cfg_hash, psd_ref) = match (psd_cfg, preview.psd.clone()) {
                (Some(rules), Some(doc)) if doc.layer_count() > 0 => {
                    let overrides =
                        doc.rendered_overrides(obj, playhead, self.project.settings.fps());
                    let h = psd::config_hash(&overrides, rules);
                    let slot = psd::flattened_cache_slot(src_id.0, h);
                    (
                        h,
                        Some(PsdCompositeRef {
                            doc,
                            rules,
                            overrides,
                            cfg_hash: h,
                            cache_slot: slot,
                        }),
                    )
                }
                _ => (0, None),
            };
            key_layers.push((
                src_id,
                preview.frame_gen,
                cfg_hash,
                transform,
                style.clone(),
            ));
            layers.push(CompositeLayer {
                source: src_id,
                frame_gen: preview.frame_gen,
                frame,
                psd: psd_ref,
                transform,
                style,
            });
        }
        if layers.is_empty() {
            self.composite_active = false;
            self.composite_layers.clear();
            return was_active;
        }
        let key = CompositeKey {
            project: (self.project.settings.width, self.project.settings.height),
            layers: key_layers,
        };
        if self.composite_key.as_ref() == Some(&key) && self.composite_active {
            return false;
        }
        self.composite_layers = layers;
        self.composite_key = Some(key);
        self.composite_revision = self.composite_revision.wrapping_add(1).max(1);
        self.composite_active = true;
        true
    }
    fn object_source_size(&self, obj: &Object) -> (u32, u32) {
        let src_id = match &obj.kind {
            ObjectKind::Video(p) => Some(p.source),
            ObjectKind::Image { source } | ObjectKind::Psd { source, .. } => Some(*source),
            _ => None,
        };
        if let Some(id) = src_id {
            if let Some(m) = self.library.get(&id) {
                return (m.settings.width.max(1), m.settings.height.max(1));
            }
            if let Some(p) = self
                .previews
                .get(&id)
                .filter(|p| p.size.0 > 0 && p.size.1 > 0)
            {
                return p.size;
            }
        }
        (
            self.project.settings.width.max(1),
            self.project.settings.height.max(1),
        )
    }
    fn active_inspector_id(&self) -> Option<String> {
        self.timeline
            .selected_clips()
            .first()
            .map(|id| id.as_str().to_owned())
            .or_else(|| self.active().map(|(_, o)| o.id.clone()))
    }
    fn inspector_info(&self) -> Option<(String, String, Transform, (f64, f64), (f64, f64))> {
        self.transform_info(true)
    }
    fn transform_info(
        &self,
        for_edit: bool,
    ) -> Option<(String, String, Transform, (f64, f64), (f64, f64))> {
        let id = self.active_inspector_id()?;
        let obj = self
            .project
            .tracks
            .iter()
            .flat_map(|t| &t.objects)
            .find(|o| o.id == id)?;
        let (sw, sh) = self.object_source_size(obj);
        let (cw, ch) = (self.project.settings.width, self.project.settings.height);
        let at = self.timeline.playhead();
        let frame = if for_edit {
            obj.selected_key_at(at).unwrap_or(at)
        } else {
            at
        };
        let t = obj.transform_at(frame);
        let base = compositor::base_size(sw, sh, cw, ch, t.fit);
        let pixel = t.pixel_size(sw, sh, cw, ch);
        let name = match &obj.kind {
            ObjectKind::Video(p) | ObjectKind::Audio(p) => self.source_name(p.source),
            ObjectKind::Image { source } | ObjectKind::Psd { source, .. } => {
                self.source_name(*source)
            }
            _ => obj.id.clone(),
        };
        Some((id, name, t, base, pixel))
    }
    fn sync_inspector_fields(&mut self) {
        if let Some((id, _, t, _, (pw, ph))) = self.inspector_info() {
            self.inspector_target = Some((id, t));
            self.inspector_fields = t.fields(pw, ph);
        } else {
            self.inspector_target = None;
        }
    }
    pub fn clamped_timeline_height(&self, window_h: f32) -> f32 {
        let review_h = if self.edit.pending.is_some() { 32. } else { 0. };
        let chrome = 48. + 54. + DIVIDER_HEIGHT + review_h + 30. + MIN_PREVIEW_HEIGHT;
        let max_h = (window_h - chrome).max(MIN_TIMELINE_HEIGHT);
        self.timeline_height.clamp(MIN_TIMELINE_HEIGHT, max_h)
    }
    pub fn timeline_divider_drag(&mut self, window_h: f32, d: &mut Drag, tx: &mut Tx) {
        tx.instant();
        let wy = d.window_point()[1];
        match d.phase {
            Phase::Down => {
                self.divider_anchor = Some((self.clamped_timeline_height(window_h), wy));
            }
            Phase::Move => {
                if let Some((start_h, start_y)) = self.divider_anchor {
                    let review_h = if self.edit.pending.is_some() { 32. } else { 0. };
                    let chrome = 48. + 54. + DIVIDER_HEIGHT + review_h + 30. + MIN_PREVIEW_HEIGHT;
                    let max_h = (window_h - chrome).max(MIN_TIMELINE_HEIGHT);
                    self.timeline_height =
                        (start_h - (wy - start_y)).clamp(MIN_TIMELINE_HEIGHT, max_h);
                }
            }
            Phase::Up => {
                if let Some((start_h, start_y)) = self.divider_anchor.take() {
                    if !d.cancelled() {
                        let review_h = if self.edit.pending.is_some() { 32. } else { 0. };
                        let chrome =
                            48. + 54. + DIVIDER_HEIGHT + review_h + 30. + MIN_PREVIEW_HEIGHT;
                        let max_h = (window_h - chrome).max(MIN_TIMELINE_HEIGHT);
                        self.timeline_height =
                            (start_h - (wy - start_y)).clamp(MIN_TIMELINE_HEIGHT, max_h);
                    }
                }
            }
        }
    }
    pub fn open_inspector(&mut self) {
        self.pause();
        self.monitor = None;
        self.panel = Panel::Monitor;
        self.inspector_open = true;
        self.sync_inspector_fields();
    }
    fn toggle_inspector(&mut self) {
        if self.inspector_open {
            self.pause();
            self.monitor = None;
            self.panel = Panel::Monitor;
            self.inspector_open = false;
        } else {
            self.open_inspector();
        }
    }
    fn can_edit_transform(&self, id: &str) -> bool {
        let at = self.timeline.playhead();
        self.project.tracks.iter().any(|track| {
            !track.locked
                && track
                    .objects
                    .iter()
                    .any(|o| o.id == id && o.selected_key_at(at).is_some())
        })
    }
    fn mutate_layer_transform(
        &mut self,
        record_undo: bool,
        f: impl FnOnce(&mut Transform, (f64, f64)),
    ) {
        let Some((target_id, _, mut t, base, _)) = self.inspector_info() else {
            return;
        };
        if !self.can_edit_transform(&target_id) {
            return;
        }
        let before = record_undo.then(|| self.snapshot());
        f(&mut t, base);
        if let Some(obj) = self
            .project
            .tracks
            .iter_mut()
            .flat_map(|tr| &mut tr.objects)
            .find(|o| o.id == target_id)
        {
            obj.edit_transform(self.timeline.playhead(), t);
        }
        self.composite_key = None;
        self.edited = true;
        if let Some(before) = before {
            self.remember(before);
        }
        self.sync_inspector_fields();
    }
    fn expanded(&self, id: &str, psd: bool) -> [bool; SECTION_COUNT] {
        self.sections
            .as_ref()
            .filter(|(owner, _)| owner == id)
            .map(|(_, sections)| *sections)
            .unwrap_or_else(|| {
                let mut open = [false; SECTION_COUNT];
                open[Section::Transform as usize] = !psd;
                open[Section::Layers as usize] = psd;
                open
            })
    }

    fn psd_info(&self, id: &str) -> Option<PsdInspector<'_>> {
        let at = self.timeline.playhead();
        self.project.tracks.iter().find_map(|track| {
            let obj = track.objects.iter().find(|o| o.id == id)?;
            let ObjectKind::Psd {
                source,
                psd_toolkit_rules,
                layer_keys,
                ..
            } = &obj.kind
            else {
                return None;
            };
            let preview = self.previews.get(source)?;
            let doc = preview.psd.as_deref()?;
            let target = obj.selected_layer_key(at);
            Some(PsdInspector {
                id: &obj.id,
                doc,
                source: *source,
                generation: preview.frame_gen,
                rules: *psd_toolkit_rules,
                overrides: target
                    .map(|k| &k.overrides)
                    .or_else(|| obj.psd_overrides(at))?,
                layer_target: target.map(|k| k.frame),
                rendered: doc.rendered_overrides(obj, at, self.project.settings.fps()),
                blink: obj.blink(),
                keyed: (obj.start..obj.end()).contains(&at)
                    && layer_keys
                        .binary_search_by_key(&(at - obj.start), |k| k.frame)
                        .is_ok(),
                animated: !layer_keys.is_empty(),
                inside: (obj.start..obj.end()).contains(&at),
                unlocked: !track.locked
                    && self.edit.pending.is_none()
                    && self.edit.gesture.is_none()
                    && self.monitor.is_none(),
            })
        })
    }
    fn inspector_psd_info(&self) -> Option<PsdInspector<'_>> {
        self.psd_info(&self.active_inspector_id()?)
    }

    fn edit_psd(&mut self, edit: PsdEdit) {
        let Some(info) = self.inspector_psd_info() else {
            return;
        };
        if !info.unlocked
            || (!info.inside
                && (matches!(edit, PsdEdit::Key)
                    || info.animated && !matches!(edit, PsdEdit::Rules)))
        {
            return;
        }
        let id = info.id.to_owned();
        let layer_target = info.layer_target;
        let mut overrides = info.overrides.clone();
        match edit {
            PsdEdit::Toggle(idx) => {
                if !info.doc.toggle_node(idx, &mut overrides, info.rules) {
                    return;
                }
            }
            PsdEdit::Reset => {
                if overrides.is_empty() {
                    return;
                }
                overrides.clear();
            }
            _ => {}
        }
        self.pause();
        let before = self.snapshot();
        let Some(o) = self
            .project
            .tracks
            .iter_mut()
            .flat_map(|tr| &mut tr.objects)
            .find(|o| o.id == id)
        else {
            return;
        };
        // Explicit insertion snapshots the held pose, not the following key.
        let local = before.at - o.start;
        let frame = if matches!(edit, PsdEdit::Key) {
            overrides = o.psd_overrides(before.at).unwrap().clone();
            local
        } else {
            layer_target.unwrap_or(local)
        };
        let ObjectKind::Psd {
            layer_overrides,
            layer_keys,
            psd_toolkit_rules,
            ..
        } = &mut o.kind
        else {
            return;
        };
        if matches!(edit, PsdEdit::Rules) {
            *psd_toolkit_rules = !*psd_toolkit_rules;
        } else if layer_keys.is_empty() && !matches!(edit, PsdEdit::Key) {
            *layer_overrides = overrides;
        } else {
            match layer_keys.binary_search_by_key(&frame, |k| k.frame) {
                Ok(i) if matches!(edit, PsdEdit::Key) => {
                    layer_keys.remove(i);
                }
                Ok(i) => layer_keys[i].overrides = overrides,
                Err(i) => layer_keys.insert(i, project::LayerKey { frame, overrides }),
            }
        }
        self.composite_key = None;
        self.edited = true;
        self.remember(before);
    }

    fn update_blink(&mut self, edit: impl FnOnce(&mut project::Blink)) {
        let Some(mut b) = self.inspector_psd_info().and_then(|i| i.blink) else {
            return;
        };
        edit(&mut b);
        if b.valid() {
            self.edit_effect(project::BLINK, EffectEdit::Configure(b));
        }
    }

    fn context_psd_key(&mut self) {
        let Some((_, _, Some(id))) = self.context_menu.take() else {
            return;
        };
        self.select([id].into());
        self.edit_psd(PsdEdit::Key);
    }

    fn inspector_layer_style(&self) -> LayerStyle {
        let Some((target_id, ..)) = self.inspector_info() else {
            return LayerStyle::default();
        };
        self.project
            .tracks
            .iter()
            .flat_map(|tr| &tr.objects)
            .find(|o| o.id == target_id)
            .map(|o| LayerStyle::from_effects(&o.effects))
            .unwrap_or_default()
    }
    fn mutate_compositing(&mut self, record_undo: bool, edit: impl FnOnce(&mut Object)) {
        let Some(id) = self.active_inspector_id() else {
            return;
        };
        if !matches!(self.effect_target(&id), Some((_, true))) {
            return;
        }
        let before = record_undo.then(|| self.snapshot());
        let obj = self
            .project
            .tracks
            .iter_mut()
            .flat_map(|tr| &mut tr.objects)
            .find(|o| o.id == id)
            .unwrap();
        edit(obj);
        self.composite_key = None;
        self.edited = true;
        if let Some(before) = before {
            self.remember(before);
        }
    }
    fn mutate_blend(&mut self, edit: impl FnOnce(&mut LayerStyle)) {
        self.mutate_compositing(true, |o| {
            let mut style = LayerStyle::from_effects(&o.effects);
            edit(&mut style);
            style.write_blend(&mut o.effects);
        });
    }
    fn toggle_layer_clip(&mut self) {
        self.mutate_blend(|s| s.clip_to_below = !s.clip_to_below);
    }
    fn mutate_mask(&mut self, record_undo: bool, edit: impl FnOnce(&mut Mask)) {
        self.mutate_compositing(record_undo, |o| {
            if let Some(effect) = o
                .effects
                .iter_mut()
                .find(|e| e.kind == compositor::MASK_EFFECT)
            {
                let mut mask = Mask::from_effect(effect);
                edit(&mut mask);
                mask.write(effect);
            }
        });
    }
    fn toggle_aspect_lock(&mut self) {
        self.mutate_layer_transform(true, |t, _| {
            t.lock_aspect = !t.lock_aspect;
        });
    }
    fn set_layer_fit(&mut self, fit: FitMode) {
        self.mutate_layer_transform(true, |t, _| {
            t.fit = fit;
            t.scale_x = 1.0;
            t.scale_y = 1.0;
        });
    }
    fn step_layer_width(&mut self, delta: f64) {
        self.mutate_layer_transform(true, |t, (bw, _)| {
            let cur_w = bw * t.scale_x;
            t.set_pixel_width((cur_w + delta).max(1.0), bw);
        });
    }
    fn step_layer_height(&mut self, delta: f64) {
        self.mutate_layer_transform(true, |t, (_, bh)| {
            let cur_h = bh * t.scale_y;
            t.set_pixel_height((cur_h + delta).max(1.0), bh);
        });
    }
    fn apply_inspector(&mut self) {
        let Some((_, _, cur_t, (bw, bh), (cur_w, cur_h))) = self.inspector_info() else {
            return;
        };
        let [w_s, h_s, x_s, y_s, r_s, o_s] =
            self.inspector_fields.each_ref().map(|f| f.text.trim());
        let (Ok(w), Ok(h), Ok(x), Ok(y), Ok(rot), Ok(op_pct)) = (
            w_s.parse::<f64>(),
            h_s.parse::<f64>(),
            x_s.parse::<f64>(),
            y_s.parse::<f64>(),
            r_s.parse::<f64>(),
            o_s.parse::<f64>(),
        ) else {
            self.notice = "Check width, height, position, rotation and opacity (0–100%)".into();
            return;
        };
        if ![w, h, x, y, rot, op_pct].into_iter().all(f64::is_finite)
            || w < 1.0
            || h < 1.0
            || !(0.0..=100.0).contains(&op_pct)
        {
            self.notice = "Width/height must be >= 1 px and opacity between 0 and 100%".into();
            return;
        }
        let w_changed = (w - cur_w.round()).abs() > 0.5;
        let h_changed = (h - cur_h.round()).abs() > 0.5;
        // Preserve interpolated precision in fields the user did not edit.
        let displayed = cur_t.fields(cur_w, cur_h);
        let changed =
            std::array::from_fn::<_, 6, _>(|i| displayed[i].text != self.inspector_fields[i].text);
        self.mutate_layer_transform(true, |t, _| {
            if changed[2] {
                t.x = x;
            }
            if changed[3] {
                t.y = y;
            }
            if changed[4] {
                t.rotation = rot;
            }
            if changed[5] {
                t.opacity = op_pct / 100.0;
            }
            if t.lock_aspect {
                if w_changed {
                    t.set_pixel_width(w, bw);
                } else if h_changed {
                    t.set_pixel_height(h, bh);
                } else {
                    t.scale_x = cur_t.scale_x;
                    t.scale_y = cur_t.scale_y;
                }
            } else {
                if w_changed {
                    t.set_pixel_width(w, bw);
                }
                if h_changed {
                    t.set_pixel_height(h, bh);
                }
            }
        });
        self.notice.clear();
    }
    fn reset_inspector(&mut self) {
        let Some((target_id, ..)) = self.inspector_info() else {
            return;
        };
        if !self.can_edit_transform(&target_id) {
            return;
        }
        let before = self.snapshot();
        if let Some(obj) = self
            .project
            .tracks
            .iter_mut()
            .flat_map(|tr| &mut tr.objects)
            .find(|o| o.id == target_id)
        {
            obj.edit_transform(self.timeline.playhead(), Transform::default());
            LayerStyle::default().write_blend(&mut obj.effects);
        }
        self.composite_key = None;
        self.edited = true;
        self.remember(before);
        self.sync_inspector_fields();
        self.notice.clear();
    }
    fn slider_drag(&mut self, param: SliderParam, width: f32, d: &Drag, tx: &mut Tx) {
        self.pause();
        if matches!(d.phase, Phase::Down) {
            self.param_drag = Some(ParamDrag {
                before: self.snapshot(),
            });
        }
        let u = (d.x / width.max(1.0)).clamp(0.0, 1.0) as f64;
        if let SliderParam::Visual(kind, control) = param {
            let value = control.min + (u * f64::from(control.max - control.min)).round() as i32;
            self.edit_effect(kind, EffectEdit::Parameter(control, value));
            if matches!(d.phase, Phase::Up) {
                if let Some(drag) = self.param_drag.take() {
                    self.remember(drag.before);
                }
            }
            tx.request_poll();
            return;
        }
        if matches!(
            param,
            SliderParam::Volume | SliderParam::Pan | SliderParam::FadeIn | SliderParam::FadeOut
        ) {
            self.mutate_audio_mix(false, |m| match param {
                SliderParam::Volume => {
                    m.volume_db = ((-60.0 + u * 72.0) * 2.0).round() / 2.0;
                }
                SliderParam::Pan => {
                    m.pan = ((-1.0 + u * 2.0) * 20.0).round() / 20.0;
                }
                SliderParam::FadeIn => {
                    m.fade_in = (u * 5.0 * 10.0).round() / 10.0;
                }
                SliderParam::FadeOut => {
                    m.fade_out = (u * 5.0 * 10.0).round() / 10.0;
                }
                _ => {}
            });
            if matches!(d.phase, Phase::Up) {
                if let Some(drag) = self.param_drag.take() {
                    self.remember(drag.before);
                }
            }
            tx.request_poll();
            return;
        }
        let pw = self.project.settings.width.max(1) as f64;
        let ph = self.project.settings.height.max(1) as f64;
        if matches!(
            param,
            SliderParam::MaskX
                | SliderParam::MaskY
                | SliderParam::MaskWidth
                | SliderParam::MaskHeight
                | SliderParam::MaskFeather
        ) {
            self.mutate_mask(false, |mask| match param {
                SliderParam::MaskX => mask.x = (-pw * 0.5 + u * pw).round(),
                SliderParam::MaskY => mask.y = (-ph * 0.5 + u * ph).round(),
                SliderParam::MaskWidth => mask.width = (0.02 + u * 1.48).clamp(0.01, 2.0),
                SliderParam::MaskHeight => mask.height = (0.02 + u * 1.48).clamp(0.01, 2.0),
                SliderParam::MaskFeather => mask.feather = (u * 200.0).round(),
                _ => {}
            });
            if matches!(d.phase, Phase::Up) {
                if let Some(drag) = self.param_drag.take() {
                    self.remember(drag.before);
                }
            }
            tx.request_poll();
            return;
        }
        self.mutate_layer_transform(false, |t, (bw, bh)| match param {
            SliderParam::Width => {
                let target_w = 16.0 + u * (pw * 2.0 - 16.0);
                t.set_pixel_width(target_w.round(), bw);
            }
            SliderParam::Height => {
                let target_h = 16.0 + u * (ph * 2.0 - 16.0);
                t.set_pixel_height(target_h.round(), bh);
            }
            SliderParam::X => {
                t.x = (-pw + u * (pw * 2.0)).round();
            }
            SliderParam::Y => {
                t.y = (-ph + u * (ph * 2.0)).round();
            }
            SliderParam::Rotation => {
                t.rotation = ((-180.0 + u * 360.0) * 2.0).round() / 2.0;
            }
            SliderParam::Opacity => {
                t.opacity = (u * 100.0).round() / 100.0;
            }
            _ => {}
        });
        if matches!(d.phase, Phase::Up) {
            if let Some(drag) = self.param_drag.take() {
                self.remember(drag.before);
            }
        }
        tx.request_poll();
    }
    fn viewer_transform_geometry(
        &self,
        vw: f32,
        vh: f32,
    ) -> Option<(Transform, (f64, f64), (f64, f64), f64, (f64, f64))> {
        let (_, _, t, base, (pw, ph)) = self.transform_info(false)?;
        let s = vw as f64 / self.project.settings.width.max(1) as f64;
        let vcx = vw as f64 * 0.5 + t.x * s;
        let vcy = vh as f64 * 0.5 + t.y * s;
        Some((t, base, (pw * 0.5 * s, ph * 0.5 * s), s, (vcx, vcy)))
    }
    fn viewer_overlay(&self, vw: f32, vh: f32) -> Shape {
        let mut shape = Shape::new();
        let Some((t, _, (vhw, vhh), _, (vcx, vcy))) = self.viewer_transform_geometry(vw, vh) else {
            return shape;
        };
        let (sin_r, cos_r) = t.rotation.to_radians().sin_cos();
        let map = |lx: f64, ly: f64| -> [f32; 2] {
            [
                (vcx + lx * cos_r - ly * sin_r) as f32,
                (vcy + lx * sin_r + ly * cos_r) as f32,
            ]
        };
        let tl = map(-vhw, -vhh);
        let tr = map(vhw, -vhh);
        let br = map(vhw, vhh);
        let bl = map(-vhw, vhh);
        let top_mid = map(0.0, -vhh);
        let rot_pt = map(0.0, -vhh - 22.0);

        let accent = Color::srgb(0xbca9ff);
        let border = Color::srgb(0x281e46);
        let handle_fill = Color::srgb(0xf7f5ff);

        // Bounding box edges + rotation stem
        shape = shape
            .line(tl, tr, 1.5, LineCap::Round, accent)
            .line(tr, br, 1.5, LineCap::Round, accent)
            .line(br, bl, 1.5, LineCap::Round, accent)
            .line(bl, tl, 1.5, LineCap::Round, accent)
            .line(top_mid, rot_pt, 1.5, LineCap::Round, accent);

        // 8 resize handles (4 corners + 4 edge midpoints)
        let handles = [
            tl,
            top_mid,
            tr,
            map(vhw, 0.0),
            br,
            map(0.0, vhh),
            bl,
            map(-vhw, 0.0),
        ];
        for [hx, hy] in handles {
            shape = shape
                .rect([hx - 5.0, hy - 5.0, 10.0, 10.0], border)
                .rect([hx - 3.5, hy - 3.5, 7.0, 7.0], handle_fill);
        }
        // Rotation anchor diamond
        let [rx, ry] = rot_pt;
        shape = shape
            .fill(
                [[rx, ry - 7.], [rx + 7., ry], [rx, ry + 7.], [rx - 7., ry]],
                border,
            )
            .fill(
                [[rx, ry - 5.], [rx + 5., ry], [rx, ry + 5.], [rx - 5., ry]],
                accent,
            );
        shape
    }
    fn viewer_drag(&mut self, vw: f32, vh: f32, d: &Drag, tx: &mut Tx) {
        self.viewer_drag_at(vw, vh, d.phase, d.x, d.y, tx);
    }
    fn viewer_drag_at(&mut self, vw: f32, vh: f32, phase: Phase, x: f32, y: f32, tx: &mut Tx) {
        self.pause();
        match phase {
            Phase::Down => {
                let Some((t, _, (vhw, vhh), scale, (vcx, vcy))) =
                    self.viewer_transform_geometry(vw, vh)
                else {
                    return;
                };
                let (sin_r, cos_r) = t.rotation.to_radians().sin_cos();
                let rx = x as f64 - vcx;
                let ry = y as f64 - vcy;
                let lx = rx * cos_r + ry * sin_r;
                let ly = -rx * sin_r + ry * cos_r;
                let hit = |tx: f64, ty: f64, r: f64| (lx - tx).hypot(ly - ty) <= r;

                let anchor = if hit(0.0, -vhh - 22.0, 12.0) {
                    Some(AnchorKind::Rotate)
                } else if hit(-vhw, -vhh, 11.0) {
                    Some(AnchorKind::TopLeft)
                } else if hit(vhw, -vhh, 11.0) {
                    Some(AnchorKind::TopRight)
                } else if hit(vhw, vhh, 11.0) {
                    Some(AnchorKind::BottomRight)
                } else if hit(-vhw, vhh, 11.0) {
                    Some(AnchorKind::BottomLeft)
                } else if hit(0.0, -vhh, 10.0) {
                    Some(AnchorKind::Top)
                } else if hit(vhw, 0.0, 10.0) {
                    Some(AnchorKind::Right)
                } else if hit(0.0, vhh, 10.0) {
                    Some(AnchorKind::Bottom)
                } else if hit(-vhw, 0.0, 10.0) {
                    Some(AnchorKind::Left)
                } else if lx.abs() <= vhw && ly.abs() <= vhh {
                    Some(AnchorKind::Move)
                } else {
                    None
                };
                let Some(anchor) = anchor else {
                    return;
                };
                let start_angle = (y as f64 - vcy).atan2(x as f64 - vcx).to_degrees();
                // Hit-test the rendered pose, but apply the drag delta to the selected key.
                let Some((_, _, target, base, (w, h))) = self.inspector_info() else {
                    return;
                };
                self.viewer_drag = Some(ViewerDrag {
                    target_transform: target,
                    size_offset: (w - 2. * vhw / scale, h - 2. * vhh / scale),
                    before: self.snapshot(),
                    anchor,
                    start_transform: t,
                    start_view: (x as f64, y as f64),
                    base_size: base,
                    start_angle,
                });
            }
            Phase::Move | Phase::Up => {
                let Some(drag) = self.viewer_drag.as_ref() else {
                    return;
                };
                let anchor = drag.anchor;
                let start_t = drag.start_transform;
                let target = drag.target_transform;
                let (dw, dh) = drag.size_offset;
                let (svx, svy) = drag.start_view;
                let (bw, bh) = drag.base_size;
                let start_angle = drag.start_angle;
                let s = vw as f64 / self.project.settings.width.max(1) as f64;
                let vcx = vw as f64 * 0.5 + start_t.x * s;
                let vcy = vh as f64 * 0.5 + start_t.y * s;

                let (sin_r, cos_r) = start_t.rotation.to_radians().sin_cos();
                let rx = x as f64 - vcx;
                let ry = y as f64 - vcy;
                let lx = rx * cos_r + ry * sin_r;
                let ly = -rx * sin_r + ry * cos_r;

                self.mutate_layer_transform(false, |t, _| match anchor {
                    AnchorKind::Move => {
                        t.x = (target.x + (x as f64 - svx) / s).round();
                        t.y = (target.y + (y as f64 - svy) / s).round();
                    }
                    AnchorKind::Rotate => {
                        let cur_angle = (y as f64 - vcy).atan2(x as f64 - vcx).to_degrees();
                        let mut deg = target.rotation + (cur_angle - start_angle);
                        while deg > 180.0 {
                            deg -= 360.0;
                        }
                        while deg < -180.0 {
                            deg += 360.0;
                        }
                        t.rotation = (deg * 2.0).round() / 2.0;
                    }
                    AnchorKind::TopLeft
                    | AnchorKind::TopRight
                    | AnchorKind::BottomRight
                    | AnchorKind::BottomLeft => {
                        let new_w = (lx.abs() * 2.0 / s + dw).max(16.0);
                        let new_h = (ly.abs() * 2.0 / s + dh).max(16.0);
                        if t.lock_aspect {
                            let ratio = (new_w / bw.max(1.0))
                                .max(new_h / bh.max(1.0))
                                .clamp(0.01, 100.0);
                            t.scale_x = ratio;
                            t.scale_y = ratio;
                        } else {
                            t.set_pixel_width(new_w.round(), bw);
                            t.set_pixel_height(new_h.round(), bh);
                        }
                    }
                    AnchorKind::Left | AnchorKind::Right => {
                        let new_w = (lx.abs() * 2.0 / s + dw).max(16.0);
                        t.set_pixel_width(new_w.round(), bw);
                    }
                    AnchorKind::Top | AnchorKind::Bottom => {
                        let new_h = (ly.abs() * 2.0 / s + dh).max(16.0);
                        t.set_pixel_height(new_h.round(), bh);
                    }
                });
                if matches!(phase, Phase::Up) {
                    if let Some(drag) = self.viewer_drag.take() {
                        self.remember(drag.before);
                    }
                }
                tx.request_poll();
            }
        }
    }
    fn sync_audio_engine(&mut self) {
        if let Some(engine) = &self.audio_engine {
            if engine.sample_rate() != self.project.settings.audio.clamp(8_000, 192_000) {
                self.audio_engine = Some(AudioEngine::new(self.project.settings.audio));
            }
        }
        if let Some(engine) = &self.audio_engine {
            engine.sync(&self.project, &self.audio_buffers);
        }
    }
    fn ensure_audio_engine(&mut self) {
        let target_rate = self.project.settings.audio.clamp(8_000, 192_000);
        if self
            .audio_engine
            .as_ref()
            .is_none_or(|e| e.sample_rate() != target_rate)
        {
            self.audio_engine = Some(AudioEngine::new(target_rate));
        }
        self.sync_audio_engine();
    }
    fn audio_levels(&self) -> (f32, f32, bool) {
        self.audio_engine
            .as_ref()
            .map(AudioEngine::levels)
            .unwrap_or((0.0, 0.0, false))
    }
    fn inspector_audio_info(&self) -> Option<(String, String, AudioMix)> {
        let id = self.active_inspector_id()?;
        let obj = self
            .project
            .tracks
            .iter()
            .flat_map(|t| &t.objects)
            .find(|o| o.id == id)?;
        let ObjectKind::Audio(p) = &obj.kind else {
            return None;
        };
        let mix = AudioMix::from_effects(&obj.effects);
        Some((id, self.source_name(p.source), mix))
    }
    fn mutate_audio_mix(&mut self, record_undo: bool, f: impl FnOnce(&mut AudioMix)) {
        let Some((target_id, _, mut mix)) = self.inspector_audio_info() else {
            return;
        };
        let before = record_undo.then(|| self.snapshot());
        f(&mut mix);
        if let Some(obj) = self
            .project
            .tracks
            .iter_mut()
            .flat_map(|tr| &mut tr.objects)
            .find(|o| o.id == target_id)
        {
            mix.write_to_effects(&mut obj.effects);
        }
        self.sync_audio_engine();
        self.edited = true;
        if let Some(before) = before {
            self.remember(before);
        }
    }
    fn apply_still_duration(&mut self) {
        match self.still_field.text.trim().parse::<f64>() {
            Ok(secs) if secs.is_finite() && (0.1..=3600.0).contains(&secs) => {
                self.still_duration = secs;
                self.notice = format!("Default still duration set to {secs:.1} s");
            }
            _ => {
                self.notice = "Still duration must be between 0.1 and 3600 seconds".into();
            }
        }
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
        if let Some(engine) = &self.audio_engine {
            engine.pause();
        }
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
        if !self.audio_buffers.is_empty() {
            self.ensure_audio_engine();
            let start_sample = audio::frame_to_sample(
                self.timeline.playhead(),
                self.project.settings.rate,
                self.project.settings.audio,
            );
            if let Some(engine) = &self.audio_engine {
                engine.play_from(start_sample);
            }
        }
        self.follow_playhead();
        self.playing = true;
    }
    fn follow_playhead(&mut self) {
        let width = self.timeline.viewport().viewport_size[0];
        let x = self.timeline.frame_to_x(self.timeline.playhead() as f64);
        let target = x.clamp(width * 0.1, width * 0.9);
        if x != target {
            self.timeline.pan_by_px(target - x, 0.);
        }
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
        self.follow_playhead();
    }
    fn zoom(&mut self, factor: f64) {
        let x = self.timeline.frame_to_x(self.timeline.playhead() as f64);
        let width = self.timeline.viewport().viewport_size[0];
        if (0.0..=width).contains(&x) {
            self.timeline.zoom_around_x(factor, x);
        } else {
            self.timeline.zoom_by(factor);
        }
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
    changed |= s.poll_export(tx);
    changed |= s.poll_lut(tx);
    changed |= s.scroll_drag(now, tx);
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
        let last = s.timeline.content_end_frame() - 1;
        let next = if let Some(sample) = s
            .audio_engine
            .as_ref()
            .and_then(AudioEngine::current_sample)
        {
            audio::sample_to_frame(sample, s.project.settings.rate, s.project.settings.audio)
        } else {
            let (start, frame) = *s.clock.get_or_insert((now, before));
            frame + ((now - start) * s.timeline.fps()).floor() as i64
        };
        s.timeline.set_playhead(next.min(last));
        if next != before {
            s.follow_playhead();
        }
        if next >= last {
            s.pause();
        } else {
            tx.wake_after(Duration::from_secs_f64(0.5 / s.timeline.fps()));
        }
    }
    if let Some(id) = s.monitor {
        let target = s.source();
        if let Some(p) = s.previews.get_mut(&id) {
            let prior = (p.shown, p.error.is_some());
            p.update(target, s.playing);
            changed |= prior != (p.shown, p.error.is_some());
            if p.error.is_some() {
                s.pause();
            }
        }
        s.composite_active = false;
    } else {
        let playhead = s.timeline.playhead();
        let rate = s.project.settings.rate;
        let targets: Vec<(SourceId, Option<i64>)> = s
            .project
            .visible_layers(playhead)
            .into_iter()
            .filter_map(|(_, obj)| match &obj.kind {
                ObjectKind::Video(p) => {
                    let frame = s
                        .library
                        .get(&p.source)
                        .and_then(|m| obj.video_frame(playhead, rate, &m.timing));
                    Some((p.source, frame))
                }
                _ => None,
            })
            .collect();
        for (id, target) in targets {
            if let Some(p) = s.previews.get_mut(&id) {
                let prior = (p.shown, p.error.is_some());
                p.update(target, s.playing);
                changed |= prior != (p.shown, p.error.is_some());
                if p.error.is_some() {
                    s.pause();
                }
            }
        }
        changed |= s.update_composite();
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
    if s.inspector_open && s.inspector_info().map(|(id, _, t, ..)| (id, t)) != s.inspector_target {
        s.sync_inspector_fields();
        changed = true;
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
    if s.edit.curve_drag.is_some() {
        if event.key == Key::Escape {
            tx.cancel_pointer();
        }
        return true;
    }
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
    if s.panel != Panel::Monitor {
        if event.key == Key::Escape {
            s.show_panel(Panel::Monitor);
            return true;
        }
        return false;
    }
    if event.key == Key::Escape {
        if s.track_menu.is_some() {
            s.track_menu = None;
        } else if s.context_menu.is_some() {
            s.context_menu = None;
        } else if s.project_menu {
            s.project_menu = false;
        } else if s.edit.gesture.is_some() {
            s.cancel()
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
        Key::Text(t) if t == "t" => s.toggle_inspector(),
        Key::Text(t) if t == "+" || t == "=" => s.zoom(2.),
        Key::Text(t) if t == "-" => s.zoom(0.5),
        Key::Text(t) if t == "0" => {
            s.fit_sequence();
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
    if let Some(job) = s.export_job.take() {
        job.cancel();
        let _ = job.worker.join();
    }
    s.clear_autosave();
}

pub(crate) fn open_import_dialog(tx: &mut Tx) {
    tx.open_files(
        FileDialogOptions {
            title: "Import media".into(),
            ..Default::default()
        },
        |s: &mut Editor, result, _| match result {
            Ok(Some(files)) => s.enqueue(files),
            Ok(None) => {}
            Err(e) => s.notice = e.to_string(),
        },
    );
}

fn native_menu_items() -> Vec<MenuItem<Editor>> {
    let sc = |spec: &str| spec.parse().expect("valid shortcut");
    vec![
        // File menu
        MenuItem::new("New project…", |s: &mut Editor, _| s.request_new())
            .id("file.new")
            .menu("File")
            .key_equivalent(sc("cmd+n")),
        MenuItem::new("Open…", |s: &mut Editor, tx| s.request_open(None, tx))
            .id("file.open")
            .menu("File")
            .key_equivalent(sc("cmd+o")),
        MenuItem::separator().menu("File"),
        MenuItem::new("Save", |s: &mut Editor, tx| s.request_save(tx, false, None))
            .id("file.save")
            .menu("File")
            .key_equivalent(sc("cmd+s")),
        MenuItem::new("Save As…", |s: &mut Editor, tx| {
            s.request_save(tx, true, None)
        })
        .id("file.save_as")
        .menu("File")
        .key_equivalent(sc("cmd+shift+s")),
        MenuItem::separator().menu("File"),
        MenuItem::new("Export MP4…", |s: &mut Editor, _| s.show_export())
            .id("file.export")
            .menu("File"),
        MenuItem::new("Import media…", |s: &mut Editor, tx| {
            s.project_menu = false;
            open_import_dialog(tx);
        })
        .id("file.import")
        .menu("File"),
        // Edit menu
        MenuItem::new("Undo", |s: &mut Editor, _| s.command(Action::Undo))
            .id("edit.undo")
            .menu("Edit")
            .key_equivalent(sc("cmd+z")),
        MenuItem::new("Redo", |s: &mut Editor, _| s.command(Action::Redo))
            .id("edit.redo")
            .menu("Edit")
            .key_equivalent(sc("cmd+shift+z")),
        MenuItem::separator().menu("Edit"),
        MenuItem::new("Cut", |s: &mut Editor, _| s.command(Action::Cut))
            .id("edit.cut")
            .menu("Edit")
            .key_equivalent(sc("cmd+x")),
        MenuItem::new("Copy", |s: &mut Editor, _| s.command(Action::Copy))
            .id("edit.copy")
            .menu("Edit")
            .key_equivalent(sc("cmd+c")),
        MenuItem::new("Paste", |s: &mut Editor, _| s.command(Action::Paste))
            .id("edit.paste")
            .menu("Edit")
            .key_equivalent(sc("cmd+v")),
        MenuItem::new("Duplicate", |s: &mut Editor, _| {
            s.command(Action::Duplicate)
        })
        .id("edit.duplicate")
        .menu("Edit")
        .key_equivalent(sc("cmd+d")),
        MenuItem::separator().menu("Edit"),
        MenuItem::new("Delete", |s: &mut Editor, _| s.command(Action::Delete))
            .id("edit.delete")
            .menu("Edit"),
        MenuItem::new("Ripple delete", |s: &mut Editor, _| {
            s.command(Action::Ripple)
        })
        .id("edit.ripple")
        .menu("Edit"),
        MenuItem::new("Split at playhead", |s: &mut Editor, _| {
            s.command(Action::Split)
        })
        .id("edit.split")
        .menu("Edit"),
        MenuItem::separator().menu("Edit"),
        MenuItem::new("Group", |s: &mut Editor, _| s.command(Action::Group))
            .id("edit.group")
            .menu("Edit")
            .key_equivalent(sc("cmd+g")),
        MenuItem::new("Ungroup", |s: &mut Editor, _| s.command(Action::Ungroup))
            .id("edit.ungroup")
            .menu("Edit")
            .key_equivalent(sc("cmd+shift+g")),
        MenuItem::new("Select all", |s: &mut Editor, _| s.command(Action::All))
            .id("edit.all")
            .menu("Edit")
            .key_equivalent(sc("cmd+a")),
        MenuItem::new("Clear selection", |s: &mut Editor, _| {
            s.command(Action::Clear)
        })
        .id("edit.clear")
        .menu("Edit"),
        // View menu
        MenuItem::new("Object Parameters", |s: &mut Editor, _| {
            s.toggle_inspector()
        })
        .id("view.inspector")
        .menu("View"),
        MenuItem::separator().menu("View"),
        MenuItem::new("Fit sequence", |s: &mut Editor, _| {
            s.fit_sequence();
        })
        .id("view.fit")
        .menu("View"),
        MenuItem::new("Zoom in", |s: &mut Editor, _| s.zoom(2.))
            .id("view.zoom_in")
            .menu("View"),
        MenuItem::new("Zoom out", |s: &mut Editor, _| s.zoom(0.5))
            .id("view.zoom_out")
            .menu("View"),
    ]
}

#[derive(Default)]
struct CrocusCompositor {
    device_key: Option<DeviceKey>,
    gpu: Option<GpuCompositor>,
    inspector: Option<(u64, u64)>,
    last_revision: u64,
    last_size: (u32, u32),
}

impl Compositor<Editor> for CrocusCompositor {
    fn render(&mut self, f: &mut Frame<'_, Editor>) {
        if self.device_key != Some(f.device_key()) {
            self.release_gpu();
            self.device_key = Some(f.device_key());
        }
        let inspector = f
            .effect_slot(compositor::PSD_EFFECT_MARK)
            .and_then(|_| f.rt.state.inspector_psd_info());
        let identity = inspector.as_ref().map(|i| {
            let hash = psd::config_hash(&i.rendered, i.rules);
            (
                psd::flattened_cache_slot(i.source.0, hash),
                hash ^ i.generation,
            )
        });
        let mut refresh_cache = self.inspector != identity;
        if refresh_cache {
            self.inspector = identity;
            if let (Some(info), Some((slot, generation))) = (inspector, identity) {
                let gpu = self.gpu.get_or_insert_with(|| GpuCompositor::new(f.device));
                let sub = info.doc.inputs(&info.rendered, info.rules, info.generation);
                gpu.prepare_composite_source(
                    f.device,
                    f.queue,
                    slot,
                    generation,
                    info.doc.width,
                    info.doc.height,
                    &sub,
                );
                // Flattening uses the same scratch canvas as the timeline.
                self.last_size = (0, 0);
            }
        }
        if let Some(slot) = f.effect_slot(compositor::VIEWPORT_EFFECT_MARK) {
            let max_dim = f.device.limits().max_texture_dimension_2d;
            let cw = (slot.rect[2].round() as u32).clamp(1, max_dim);
            let ch = (slot.rect[3].round() as u32).clamp(1, max_dim);
            let rev = f.rt.state.composite_revision;
            let gpu = self.gpu.get_or_insert_with(|| GpuCompositor::new(f.device));
            if self.last_revision != rev || self.last_size != (cw, ch) {
                let ratio = cw as f64 / f.rt.state.project.settings.width.max(1) as f64;
                for layer in &f.rt.state.composite_layers {
                    if let Some(pr) = &layer.psd {
                        let sub = pr.doc.inputs(&pr.overrides, pr.rules, layer.frame_gen);
                        gpu.prepare_composite_source(
                            f.device,
                            f.queue,
                            pr.cache_slot,
                            pr.cfg_hash ^ layer.frame_gen,
                            pr.doc.width,
                            pr.doc.height,
                            &sub,
                        );
                    }
                }
                let inputs: Vec<LayerInput<'_>> =
                    f.rt.state
                        .composite_layers
                        .iter()
                        .map(|layer| {
                            let t = layer.transform.scaled_for_canvas(ratio);
                            let st = layer.style.clone().scaled_for_canvas(ratio);
                            if let Some(pr) = &layer.psd {
                                LayerInput::from_cached(
                                    pr.cache_slot,
                                    pr.doc.width,
                                    pr.doc.height,
                                    t,
                                    st,
                                )
                            } else {
                                LayerInput::from_frame(
                                    Some((layer.source.0, layer.frame_gen)),
                                    layer.frame.as_ref(),
                                    t,
                                    st,
                                )
                            }
                        })
                        .collect();
                gpu.render(f.device, f.queue, f.encoder, cw, ch, &inputs);
                self.last_revision = rev;
                self.last_size = (cw, ch);
                refresh_cache = true;
            }
        }
        if refresh_cache {
            if let Some(gpu) = self.gpu.as_mut() {
                let mut live: std::collections::HashSet<u64> =
                    f.rt.state.previews.keys().map(|id| id.0).collect();
                for preview in f.rt.state.previews.values() {
                    if let Some(doc) = &preview.psd {
                        for node in &doc.nodes {
                            if let Some(ld) = &node.layer {
                                live.insert(psd::layer_cache_slot(ld.layer_id));
                            }
                        }
                    }
                }
                for layer in &f.rt.state.composite_layers {
                    if let Some(pr) = &layer.psd {
                        live.insert(pr.cache_slot);
                    }
                }
                if let Some((slot, _)) = identity {
                    live.insert(slot);
                }
                gpu.retain_sources(&live);
            }
        }
        let (device, queue, clear) = (f.device, f.queue, f.rt.clear_color());
        f.prepare_ui();
        let gpu = &mut self.gpu;
        f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| {
            let source = match site.mark {
                compositor::VIEWPORT_EFFECT_MARK => None,
                compositor::PSD_EFFECT_MARK => {
                    let Some((slot, _)) = identity else { return };
                    Some(slot)
                }
                _ => return,
            };
            if let Some(gpu) = gpu.as_mut() {
                gpu.blit_to_slot(device, queue, pass, site, source);
            }
        });
    }

    fn release_gpu(&mut self) {
        self.gpu = None;
        self.inspector = None;
        self.device_key = None;
        self.last_revision = 0;
        self.last_size = (0, 0);
    }
}

fn build_app() -> App<Editor> {
    let mut app = App::new(AppSpec {
        min_size: Some((800., 540.)),
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(key),
        ..AppSpec::new("Crocus", (1120., 760.), Editor::new, ui::view)
    })
    .compositor(CrocusCompositor::default())
    .on_close_request(close_request)
    .on_quit_request(quit_request)
    .on_close(on_close);
    for item in native_menu_items() {
        app = app.menu_item(item);
    }
    app
}

fn main() {
    build_app().run();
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
            kind: MediaKind::Video,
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
        rt.click("project");
        rt.frame(0.01);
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
        for (i, key) in ["media-1", "next", "in", "next", "out"].iter().enumerate() {
            rt.click(key);
            rt.frame((i + 1) as f64 * 0.1);
        }
        let (x, y) = rt.find("rename-header-upper").unwrap();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(0.6);
        assert!(rt.find("tracks-menu").is_some());
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(0.65);
        assert!(rt.find("tracks-menu").is_none());
        rt.click("place");
        rt.frame(0.8);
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
        assert!(rt.find("layer").is_none());
        assert!(rt.find("split").is_none());
        assert!(rt.find("mode").is_none());
        let (lx, ly) = rt.find("edit-lanes").unwrap();
        rt.secondary_down(lx, ly);
        rt.secondary_up(lx, ly);
        rt.frame(0.04);
        rt.click("split");
        rt.frame(0.06);
        assert_eq!(rt.state.timeline.clips().len(), 2);
        assert_eq!(rt.state.source(), Some(at + 1));
        let [lane_left, lane_top, lane_w, _] = rt.presented("sequence:lanes").unwrap().0;
        let x = lane_left + lane_w * 0.5;
        let upper_y = lane_top + LANE_HEIGHT * 0.5;
        let base_y = lane_top + LANE_HEIGHT * 1.5;
        rt.pointer_down(x + 100., base_y);
        rt.pointer_move(x + 150., upper_y);
        rt.pointer_up(x + 150., upper_y);
        rt.frame(0.08);
        let moved = &rt.state.timeline.clips()[1];
        assert_eq!(moved.track_id.as_str(), "upper");
        assert!(moved.start > at + 1);
        assert_eq!(rt.state.source(), None);
        // Pull the left trim handle right. The same source frame must stay
        // under the unchanged right edge of the clip.
        let start = moved.start;
        let end = moved.end();
        let offset = moved.source_in;
        let trim_x = lane_left + rt.state.timeline.frame_to_x(start as f64) + 2.;
        rt.pointer_down(trim_x, upper_y);
        rt.pointer_move(trim_x + 40., upper_y);
        rt.pointer_up(trim_x + 40., upper_y);
        rt.frame(0.10);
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
