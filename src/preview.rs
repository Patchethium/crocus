use crate::{
    audio::{self, AudioBuffer},
    compositor::{self, ImageFrame},
    media::{Media, MediaKind, Timing},
    project::Settings,
    psd::{self, PsdDocument},
    video::{Progress, Video},
};
use ffmpeg_next as ff;
use rune::{
    native_surface::{ByteFrame, Format},
    NativeSurface, Waker,
};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
};

fn next_frame_gen() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub enum Input {
    File(PathBuf),
    #[cfg(debug_assertions)]
    Sample,
}

impl Input {
    pub fn initial(path: Option<PathBuf>) -> Option<Self> {
        if let Some(path) = path {
            return Some(Self::File(path));
        }
        #[cfg(debug_assertions)]
        {
            Some(Self::Sample)
        }
        #[cfg(not(debug_assertions))]
        {
            None
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::File(path) => path.file_name().and_then(|s| s.to_str()).unwrap_or("Video"),
            #[cfg(debug_assertions)]
            Self::Sample => "Big Buck Bunny",
        }
    }
}

enum Event {
    Opened(
        Media,
        ByteFrame,
        Option<Arc<ImageFrame>>,
        Option<Arc<PsdDocument>>,
        Option<AudioBuffer>,
    ),
    Frame(i64, ByteFrame),
    Failed(String),
}

pub struct Preview {
    pub surface: NativeSurface,
    pub thumbnail: NativeSurface,
    pub progress: Arc<Progress>,
    pub shown: Option<i64>,
    pub size: (u32, u32),
    pub last_frame: Option<Arc<ImageFrame>>,
    pub psd: Option<Arc<PsdDocument>>,
    pub frame_gen: u64,
    pub error: Option<String>,
    pub opening: &'static str,
    requests: Sender<i64>,
    events: Receiver<Event>,
    pending: bool,
    serial: u64,
    deterministic: bool,
}

fn waveform_thumb(peaks: &[f32]) -> ByteFrame {
    let tw = 96usize;
    let th = 54usize;
    let mut pixels = Vec::with_capacity(tw * th * 4);
    for y in 0..th {
        for x in 0..tw {
            let amp = if peaks.is_empty() {
                0.0
            } else {
                peaks[(x * peaks.len() / tw).min(peaks.len() - 1)]
            };
            let half = (amp * (th as f32 * 0.42)).max(1.0);
            let dist = (y as f32 - (th as f32 * 0.5)).abs();
            if dist <= half {
                pixels.extend_from_slice(&[0x76, 0xbd, 0xf1, 255]); // warm gold BGRA
            } else {
                pixels.extend_from_slice(&[0x1f, 0x18, 0x16, 255]); // dark bg
            }
        }
    }
    ByteFrame {
        width: tw as u32,
        height: th as u32,
        format: Format::Bgra,
        color: Default::default(),
        planes: [pixels, Vec::new()],
    }
}

fn decode(
    input: Input,
    sample_rate: u32,
    requests: Receiver<i64>,
    progress: &Arc<Progress>,
    send: impl Fn(Event),
) -> Result<(), Box<dyn std::error::Error>> {
    let path = match input {
        Input::File(path) => path,
        #[cfg(debug_assertions)]
        Input::Sample => crate::sample::movie()?,
    };
    ff::init()?;
    if progress.cancelled.load(Ordering::Relaxed) {
        return Ok(());
    }
    if audio::is_audio_file(&path) {
        let buf = audio::decode_audio(&path, sample_rate)?;
        let thumb = waveform_thumb(&buf.peaks);
        let dur_frames = (buf.duration_seconds() * 30.0).ceil().max(1.0) as i64;
        let timing = Timing::new((0..dur_frames).collect(), (1, 30), dur_frames, (30, 1));
        let media = Media {
            path,
            kind: MediaKind::Audio,
            stream: buf.stream,
            format: buf.format.clone(),
            settings: Settings {
                width: 0,
                height: 0,
                rate: (30, 1),
                audio: buf.sample_rate,
            },
            end: timing.count(),
            timing,
            cursor: 0,
            first: 0,
        };
        send(Event::Opened(media, thumb, None, None, Some(buf)));
        for _ in requests {}
        return Ok(());
    }
    if psd::is_psd_file(&path) {
        let doc = Arc::new(psd::decode_psd(&path)?);
        // Populate each retained surface once on the decode worker, including hidden layers.
        for layer in doc.nodes.iter().filter_map(|node| node.layer.as_ref()) {
            if progress.cancelled.load(Ordering::Relaxed) {
                return Ok(());
            }
            layer.thumbnail.push_bytes(
                ByteFrame {
                    width: 64,
                    height: 64,
                    format: Format::Bgra,
                    color: Default::default(),
                    planes: [compositor::layer_thumbnail(&layer.frame), Vec::new()],
                },
                1,
            )?;
        }
        let thumb_bytes = compositor::thumbnail_bgra(&doc.merged);
        let thumb = ByteFrame {
            width: 96,
            height: 54,
            format: Format::Bgra,
            color: Default::default(),
            planes: [thumb_bytes, Vec::new()],
        };
        let timing = Timing::new(vec![0], (1, 30), 1, (30, 1));
        let media = Media {
            path,
            kind: MediaKind::Psd,
            stream: 0,
            format: format!("psd · {} layers", doc.layer_count()),
            settings: Settings {
                width: doc.width,
                height: doc.height,
                rate: (30, 1),
                audio: 48000,
            },
            end: 1,
            timing,
            cursor: 0,
            first: 0,
        };
        let merged = doc.merged.clone();
        send(Event::Opened(media, thumb, Some(merged), Some(doc), None));
        for _ in requests {}
        return Ok(());
    }
    if compositor::is_image_file(&path) {
        let (frame, format) = compositor::decode_image(&path)?;
        let thumb_bytes = compositor::thumbnail_bgra(&frame);
        let thumb = ByteFrame {
            width: 96,
            height: 54,
            format: Format::Bgra,
            color: Default::default(),
            planes: [thumb_bytes, Vec::new()],
        };
        let timing = Timing::new(vec![0], (1, 30), 1, (30, 1));
        let media = Media {
            path,
            kind: MediaKind::Image,
            stream: 0,
            format,
            settings: Settings {
                width: frame.width,
                height: frame.height,
                rate: (30, 1),
                audio: 48000,
            },
            end: 1,
            timing,
            cursor: 0,
            first: 0,
        };
        send(Event::Opened(
            media,
            thumb,
            Some(Arc::new(frame)),
            None,
            None,
        ));
        // Keep the request channel open so the worker stays alive cleanly.
        for _ in requests {}
        return Ok(());
    }
    let mut video = Video::index(&path, progress.clone())?;
    if video.frame_count() <= 0 {
        return Err("Empty video".into());
    }
    // Avoid a black thumbnail when the recording starts with a fade.
    let later = (video.frame_count() / 2).min(90);
    let frame = video.seek(0)?;
    let size = (frame.width as u32, frame.height as u32);
    let frame = if later > 0 && frame.rgb.iter().step_by(101).all(|&c| c < 16) {
        video.seek(later)?
    } else {
        frame
    };
    let (ox, oy, fw, fh) = compositor::fit_thumbnail_rect(frame.width, frame.height, 96, 54);
    let pad = [0x19u8, 0x11u8, 0x10u8, 0xffu8];
    let mut pixels = Vec::with_capacity(96 * 54 * 4);
    for y in 0..54 {
        for x in 0..96 {
            if x < ox || x >= ox + fw || y < oy || y >= oy + fh {
                pixels.extend_from_slice(&pad);
                continue;
            }
            let sy = (y - oy) * frame.height / fh;
            let sx = (x - ox) * frame.width / fw;
            let i = (sy * frame.width + sx) * 3;
            pixels.extend_from_slice(&[frame.rgb[i + 2], frame.rgb[i + 1], frame.rgb[i], 255]);
        }
    }
    let thumb = ByteFrame {
        width: 96,
        height: 54,
        format: Format::Bgra,
        color: Default::default(),
        planes: [pixels, Vec::new()],
    };
    let input = ff::format::input(&path)?;
    let stream = input
        .streams()
        .find(|s| s.parameters().medium() == ff::media::Type::Video)
        .ok_or("No video stream")?;
    let rate = [stream.avg_frame_rate(), stream.rate()]
        .into_iter()
        .find(|r| r.1 > 0 && (1.0..=1000.).contains(&f64::from(*r)))
        .unwrap_or(ff::Rational(30, 1));
    let rate = (rate.0, rate.1);
    let audio = input
        .streams()
        .find(|s| s.parameters().medium() == ff::media::Type::Audio)
        .and_then(|s| {
            ff::codec::Context::from_parameters(s.parameters())
                .ok()?
                .decoder()
                .audio()
                .ok()
        })
        .map(|a| a.rate())
        .filter(|r| *r > 0)
        .unwrap_or(48000);
    let has_audio = input
        .streams()
        .any(|s| s.parameters().medium() == ff::media::Type::Audio);
    let base = stream.time_base();
    let (pts, base, duration) = video.timing((base.0, base.1), stream.duration());
    let timing = Timing::new(pts, base, duration, rate);
    let format = stream.parameters().id().name().to_owned();
    let stream = stream.index();
    drop(input);
    let embedded_audio = if has_audio {
        audio::decode_audio(&path, sample_rate).ok()
    } else {
        None
    };
    send(Event::Opened(
        Media {
            path,
            kind: MediaKind::Video,
            stream,
            format,
            settings: Settings {
                width: size.0,
                height: size.1,
                rate,
                audio,
            },
            end: timing.count(),
            timing,
            cursor: 0,
            first: 0,
        },
        thumb,
        None,
        None,
        embedded_audio,
    ));
    for n in requests {
        let frame = video.seek(n)?;
        let frame = ImageFrame::from_rgb(frame);
        send(Event::Frame(
            n,
            ByteFrame {
                width: frame.width as u32,
                height: frame.height as u32,
                format: Format::Bgra,
                color: Default::default(),
                planes: [frame.bgra, Vec::new()],
            },
        ));
    }
    Ok(())
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.progress.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Preview {
    pub fn start(input: Input, wake: Waker, sample_rate: u32) -> Self {
        let opening = match &input {
            Input::File(path) if audio::is_audio_file(path) => "Opening audio…",
            Input::File(path) if psd::is_psd_file(path) => "Opening PSD…",
            Input::File(path) if compositor::is_image_file(path) => "Opening image…",
            Input::File(_) => "Opening video…",
            #[cfg(debug_assertions)]
            Input::Sample => "Preparing Big Buck Bunny… First use downloads 276 MB.",
        };
        let (requests, rx) = mpsc::channel();
        let (tx, events) = mpsc::channel();
        let progress = Arc::new(Progress::default());
        let worker = progress.clone();
        std::thread::spawn(move || {
            let send = |event| {
                if tx.send(event).is_ok() {
                    wake();
                }
            };
            if let Err(err) = decode(input, sample_rate, rx, &worker, &send) {
                send(Event::Failed(err.to_string()));
            }
        });
        let deterministic = std::env::args().any(|a| {
            matches!(
                a.as_str(),
                "--snap" | "--tree" | "--script" | "--strip" | "--trace" | "--video"
            )
        });
        Self {
            surface: NativeSurface::new(),
            shown: None,
            size: (0, 0),
            last_frame: None,
            psd: None,
            frame_gen: 0,
            error: None,
            opening,
            thumbnail: NativeSurface::new(),
            progress,
            requests,
            events,
            pending: true,
            serial: 0,
            deterministic,
        }
    }

    // Exactly one outstanding decode. Paused scrubs discard stale frames;
    // during playback intermediate frames remain useful if decoding falls behind.
    pub fn update(
        &mut self,
        target: Option<i64>,
        playing: bool,
    ) -> Option<(Media, Option<AudioBuffer>)> {
        if self.error.is_some() {
            return None;
        }
        if !self.pending && target != self.shown {
            if let Some(n) = target {
                self.pending = self.requests.send(n).is_ok();
            }
        }
        if !self.pending {
            return None;
        }
        let event = if self.deterministic {
            self.events.recv().map_err(|_| TryRecvError::Disconnected)
        } else {
            self.events.try_recv()
        };
        if matches!(event, Err(TryRecvError::Empty)) {
            return None;
        }
        self.pending = false;
        match event {
            Ok(Event::Opened(media, thumb, still, psd_doc, audio_buf)) => {
                if let Err(e) = self.thumbnail.push_bytes(thumb, 1) {
                    self.error = Some(e);
                    return None;
                }
                self.psd = psd_doc;
                if let Some(frame) = still {
                    self.size = (frame.width, frame.height);
                    let byte_frame = ByteFrame {
                        width: frame.width,
                        height: frame.height,
                        format: Format::Bgra,
                        color: Default::default(),
                        planes: [frame.bgra.clone(), Vec::new()],
                    };
                    self.last_frame = Some(frame);
                    self.frame_gen = next_frame_gen();
                    self.serial += 1;
                    match self.surface.push_bytes(byte_frame, self.serial) {
                        Ok(()) => self.shown = Some(0),
                        Err(err) => self.error = Some(err),
                    }
                }
                return Some((media, audio_buf));
            }
            Ok(Event::Frame(n, frame)) if target == Some(n) || playing => {
                self.size = (frame.width, frame.height);
                self.last_frame = Some(Arc::new(ImageFrame::new(
                    frame.width,
                    frame.height,
                    frame.planes[0].clone(),
                )));
                self.frame_gen = next_frame_gen();
                self.serial += 1;
                match self.surface.push_bytes(frame, self.serial) {
                    Ok(()) => self.shown = Some(n),
                    Err(err) => self.error = Some(err),
                }
            }
            Ok(Event::Frame(..)) => {}
            Ok(Event::Failed(err)) => self.error = Some(err),
            Err(_) => self.error = Some("Decoder disconnected".into()),
        }
        // A new request can replace an obsolete one as soon as its reply arrives.
        if target != self.shown && self.error.is_none() {
            if let Some(n) = target {
                self.pending = self.requests.send(n).is_ok();
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Drive the worker channels directly so reply order never depends on thread timing.
    fn preview() -> (Preview, Receiver<i64>, Sender<Event>) {
        let (requests, rx) = mpsc::channel();
        let (tx, events) = mpsc::channel();
        let preview = Preview {
            surface: NativeSurface::new(),
            shown: None,
            size: (0, 0),
            last_frame: None,
            psd: None,
            frame_gen: 0,
            error: None,
            opening: "",
            thumbnail: NativeSurface::new(),
            progress: Arc::default(),
            requests,
            events,
            pending: false,
            serial: 0,
            deterministic: false,
        };
        (preview, rx, tx)
    }

    fn psd_runtime(doc: crate::psd::PsdDocument) -> rune::Runtime<crate::Editor> {
        use crate::{Editor, MediaKind};
        let (mut preview, _, _) = preview();

        preview.last_frame = Some(doc.merged.clone());
        preview.psd = Some(Arc::new(doc));
        preview.frame_gen = 1;
        let mut editor = Editor::new();
        let mut media = crate::tests::media(30, 150);
        media.kind = MediaKind::Psd;
        let id = editor.import(media);
        editor.previews.insert(id, preview);
        editor.drop_excerpt(id, 0, 10);
        let clip = editor.project.tracks[0].objects[0].id.clone();
        editor.select([clip].into());
        editor.timeline.set_playhead(12);
        editor.open_inspector();
        rune::Runtime::new(
            editor,
            crate::ui::view,
            (1120., 760.),
            rune::Env {
                system_dark: true,
                scale: 1.,
            },
        )
    }

    #[test]
    fn blink_menu_and_pose_selectors_do_not_write_layer_keys() {
        use crate::editing::Action;
        let mut rt = psd_runtime(crate::psd::tests::two_poses());
        let id = rt.state.project.tracks[0].objects[0].id.clone();
        rt.state.context_menu = Some((300., 500., Some(id.clone())));
        rt.frame(0.);
        rt.click("psd-blink");
        rt.frame(0.02);
        assert!(rt.find("blink-panel").is_some());
        rt.click("blink-open-trigger");
        rt.frame(0.04);
        rt.click("blink-open-option-Red");
        rt.frame(0.06);
        rt.click("blink-closed-trigger");
        rt.frame(0.08);
        rt.click("blink-closed-option-Green");
        rt.frame(0.10);
        rt.click("blink-offset-inc");
        rt.frame(0.12);
        let e = &mut rt.state;
        let b = e.psd_info(&id).unwrap().blink.unwrap();
        assert_eq!(b.offset_frames, 1);
        assert_eq!(b.pose(121, 30.), Some("Green"));
        let obj = &e.project.tracks[0].objects[0];
        assert!(obj.keyframes.is_empty());
        assert!(
            matches!(&obj.kind,crate::project::ObjectKind::Psd{layer_keys,..} if layer_keys.is_empty())
        );
        e.project.tracks[0].locked = true;
        e.update_blink(|b| b.enabled = false);
        assert!(e.psd_info(&id).unwrap().blink.unwrap().enabled);
        e.project.tracks[0].locked = false;
        rt.click("blink-remove");
        rt.frame(0.14);
        assert!(rt.state.psd_info(&id).unwrap().blink.is_none());
        rt.state.command(Action::Undo);
        assert!(rt.state.psd_info(&id).unwrap().blink.is_some());
    }

    #[test]
    fn effect_stack_is_ordered_foldable_and_persistent() {
        use crate::{
            editing::Action,
            project::{BLINK, EASING},
            EffectEdit,
        };
        let mut rt = psd_runtime(crate::psd::tests::two_poses());
        rt.frame(0.);
        assert!(rt.find("section-transform").is_some() && rt.find("section-layers").is_some());
        assert!(rt.find("section-easing").is_none() && rt.find("section-blink").is_none());
        let elements = rt.elements();
        let trigger = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("add-effect-trigger"))
            .unwrap();
        assert_eq!(trigger.help.as_deref(), Some("Add effect"));
        rt.click("add-effect-trigger");
        rt.frame(0.01);
        rt.click("add-effect-option-blink");
        rt.frame(0.02);
        rt.click("blink-toggle");
        rt.frame(0.03);
        rt.click("add-effect-trigger");
        rt.frame(0.04);
        assert!(rt.find("add-effect-option-blink").is_none());
        rt.click("add-effect-option-easing");
        rt.frame(0.05);
        rt.click("section-blink");
        rt.frame(0.06);
        assert!(rt.find("blink-panel").is_some() && rt.find("easing-panel").is_some());
        let e = &mut rt.state;
        e.edit_effect(BLINK, EffectEdit::Add);
        let saved = serde_json::to_value(&e.project).unwrap();
        let reloaded = crate::storage::parse_project_value(saved.clone()).unwrap();
        let o = &reloaded.tracks[0].objects[0];
        assert_eq!(
            o.effects
                .iter()
                .map(|e| e.kind.as_str())
                .collect::<Vec<_>>(),
            [BLINK, EASING]
        );
        assert!(!o.blink().unwrap().enabled);
        let mut legacy = saved.clone();
        let clip = &mut legacy["tracks"][0]["objects"][0];
        let effect = clip["effects"].as_array_mut().unwrap().remove(0);
        clip["blink"] = effect["params"].clone();
        clip["blink"]["enabled"] = effect["enabled"].clone();
        let converted = crate::storage::parse_project_value(legacy).unwrap();
        assert_eq!(converted.tracks[0].objects[0].blink(), o.blink());
        let mut duplicate = saved;
        let list = duplicate["tracks"][0]["objects"][0]["effects"]
            .as_array_mut()
            .unwrap();
        let mut copy = list[0].clone();
        copy["id"] = "second".into();
        list.push(copy);
        assert!(crate::storage::parse_project_value(duplicate).is_err());
        e.command(Action::Undo);
        assert_eq!(e.project.tracks[0].objects[0].effects.len(), 1);
        e.command(Action::Redo);
        assert_eq!(e.project, reloaded);
    }

    #[test]
    fn psd_inspector_keys_are_independent_and_undoable() {
        use crate::{editing::Action, PsdEdit};
        let mut rt = psd_runtime(crate::psd::tests::red_layer());
        rt.frame(0.);
        assert!(rt.find("section-layers").is_some());
        rt.frame(0.01);
        assert!(rt.find("psd-preview-canvas").is_some());
        assert!(rt.find("psd-thumb-0").is_some());
        rt.click("psd-layer-key");
        rt.state.timeline.set_playhead(16);
        rt.frame(0.02);
        rt.click("psd-layer-key");
        rt.frame(0.03);
        rt.click("psd-node-0");
        let e = &mut rt.state;
        let obj = &e.project.tracks[0].objects[0];
        assert!(obj.keyframes.is_empty());
        assert!(obj.psd_overrides(15).unwrap().is_empty());
        assert_eq!(obj.psd_overrides(16).unwrap().get("Red"), Some(&false));
        let mut copy: crate::project::Object =
            serde_json::from_str(&serde_json::to_string(obj).unwrap()).unwrap();
        copy.advance(7, (30, 1));
        copy.start += 7;
        assert_eq!(copy.psd_overrides(17), obj.psd_overrides(17));
        e.edit_psd(PsdEdit::Key);
        assert!(e.inspector_psd_info().unwrap().overrides.is_empty());
        e.command(Action::Undo);
        assert!(e.inspector_psd_info().unwrap().keyed);
        e.timeline.set_playhead(15);
        assert_eq!(
            e.inspector_psd_info().unwrap().overrides.get("Red"),
            Some(&false)
        );
        e.edit_psd(PsdEdit::Toggle(0));
        let obj = &e.project.tracks[0].objects[0];
        assert_eq!(obj.selected_layer_key(15).unwrap().frame, 16 - obj.start);
        assert_ne!(obj.psd_overrides(16).unwrap().get("Red"), Some(&false));
        e.command(Action::Undo);
        e.edit_psd(PsdEdit::Key);
        assert!(e.inspector_psd_info().unwrap().overrides.is_empty());
        e.timeline.set_playhead(0);
        e.edit_psd(PsdEdit::Toggle(0));
        assert!(!e.inspector_psd_info().unwrap().inside);
        assert!(e.inspector_psd_info().unwrap().overrides.is_empty());
    }

    fn frame(index: i64) -> Event {
        Event::Frame(
            index,
            ByteFrame {
                width: 2,
                height: 2,
                format: Format::Bgra,
                color: Default::default(),
                planes: [vec![255; 16], Vec::new()],
            },
        )
    }

    #[test]
    fn paused_scrubbing_skips_intermediate_requests_and_stale_replies() {
        let (mut preview, requests, events) = preview();
        for index in [12, 45, 7] {
            preview.update(Some(index), false);
        }
        assert_eq!(requests.try_recv(), Ok(12));
        assert_eq!(requests.try_recv(), Err(TryRecvError::Empty));

        events.send(frame(12)).unwrap();
        preview.update(Some(7), false);
        assert_eq!(preview.shown, None);
        assert_eq!(requests.try_recv(), Ok(7));

        events.send(frame(7)).unwrap();
        preview.update(Some(7), false);
        assert_eq!(preview.shown, Some(7));
        assert_eq!(preview.size, (2, 2));
        preview.update(Some(7), false);
        assert_eq!(requests.try_recv(), Err(TryRecvError::Empty));
    }

    #[test]
    fn playback_shows_completed_frames_while_catching_up() {
        let (mut preview, requests, events) = preview();
        preview.update(Some(5), true);
        assert_eq!(requests.try_recv(), Ok(5));
        events.send(frame(5)).unwrap();
        preview.update(Some(8), true);
        assert_eq!(preview.shown, Some(5));
        assert_eq!(requests.try_recv(), Ok(8));

        // Pausing over a gap must not display the pending frame or request another.
        events.send(frame(8)).unwrap();
        preview.update(None, false);
        assert_eq!(preview.shown, Some(5));
        assert_eq!(requests.try_recv(), Err(TryRecvError::Empty));
    }

    #[test]
    fn decoder_failure_stops_further_requests() {
        let (mut preview, requests, events) = preview();
        preview.update(Some(0), false);
        assert_eq!(requests.try_recv(), Ok(0));
        events.send(Event::Failed("invalid stream".into())).unwrap();
        preview.update(Some(1), false);
        preview.update(Some(2), false);
        assert_eq!(preview.error.as_deref(), Some("invalid stream"));
        assert_eq!(requests.try_recv(), Err(TryRecvError::Empty));
    }
}
