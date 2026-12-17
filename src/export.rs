//! Snapshot-based MP4 rendering. Only the worker owns export decoders and FFmpeg.
use super::*;
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
    sync::{atomic::Ordering, mpsc},
    thread,
};

pub struct Form {
    pub fields: [TextEdit; 6],
    pub audio: bool,
}
impl Form {
    pub fn new(project: &Project) -> Self {
        let [w, h, f, _] = project.settings.fields();
        Self {
            fields: [
                w,
                h,
                f,
                TextEdit::new("18"),
                TextEdit::new("0"),
                TextEdit::new(end(project).to_string()),
            ],
            audio: true,
        }
    }
    fn parse(&self, project: &Project) -> Result<Options, String> {
        let [w, h, f, q, a, b] = self.fields.each_ref().map(|t| t.text.trim());
        let settings = Settings::parse(&[w, h, f, "48000"].map(TextEdit::new))
            .filter(|s| {
                s.width % 2 == 0 && s.height % 2 == 0 && s.width <= 8192 && s.height <= 8192
            })
            .ok_or("Use even dimensions up to 8192 and 1–1000 fps (e.g. 30000/1001).")?;
        let crf = q
            .parse::<u8>()
            .ok()
            .filter(|v| *v <= 51)
            .ok_or("Use CRF 0–51. Lower values give higher quality.")?;
        let first = a.parse().unwrap_or(-1);
        let last = b.parse().unwrap_or(-1);
        if first < 0 || first >= last || last > end(project) {
            return Err(format!(
                "Choose a nonempty frame range within 0–{}.",
                end(project)
            ));
        }
        Ok(Options {
            settings,
            crf,
            first,
            last,
            audio: self.audio,
        })
    }
}
fn end(p: &Project) -> i64 {
    p.tracks
        .iter()
        .flat_map(|t| &t.objects)
        .map(Object::end)
        .max()
        .unwrap_or(0)
}

struct Options {
    settings: Settings,
    crf: u8,
    first: i64,
    last: i64,
    audio: bool,
}
struct Snapshot {
    project: Project,
    options: Options,
    timings: BTreeMap<SourceId, media::Timing>,
    buffers: BTreeMap<SourceId, AudioBuffer>,
}
pub struct Job {
    progress: Arc<video::Progress>,
    pub worker: thread::JoinHandle<Result<(), String>>,
}
impl Job {
    pub fn cancel(&self) {
        self.progress.cancelled.store(true, Ordering::Relaxed)
    }
    pub fn status(&self) -> String {
        if self.progress.cancelled.load(Ordering::Relaxed) {
            "Cancelling…".into()
        } else {
            format!(
                "Exporting MP4   {}%",
                self.progress.percent.load(Ordering::Relaxed)
            )
        }
    }
}
impl Editor {
    pub fn show_export(&mut self) {
        self.show_panel(Panel::Export);
        self.inspector_open = false;
        self.export_form = Form::new(&self.project);
    }
    fn export_snapshot(&self, options: Options) -> Snapshot {
        Snapshot {
            project: self.project.clone(),
            options,
            timings: self
                .library
                .iter()
                .map(|(&id, m)| (id, m.timing.clone()))
                .collect(),
            buffers: self.audio_buffers.clone(),
        }
    }
    pub fn choose_export(&mut self, tx: &mut Tx) {
        if self.export_job.is_some() {
            return;
        }
        let options = match self.export_form.parse(&self.project) {
            Ok(o) => o,
            Err(e) => {
                self.notice = e;
                return;
            }
        };
        let snapshot = self.export_snapshot(options);
        tx.save_file(
            FileDialogOptions {
                title: "Export MP4".into(),
                file_name: Some("movie.mp4".into()),
                filters: vec![("MP4".into(), vec!["mp4".into()])],
                ..Default::default()
            },
            move |s: &mut Editor, result, tx| {
                let mut path = match result {
                    Ok(Some(p)) => p,
                    Ok(None) => return,
                    Err(e) => {
                        s.notice = e.to_string();
                        return;
                    }
                };
                if path.extension().is_none() {
                    path.set_extension("mp4");
                }
                if s.export_job.is_some() {
                    return;
                }
                let progress = Arc::new(video::Progress::default());
                let token = progress.clone();
                let worker = thread::spawn(move || snapshot.render(&path, token));
                s.export_job = Some(Job { progress, worker });
                s.show_panel(Panel::Monitor);
                tx.request_poll();
            },
        )
    }
    pub fn poll_export(&mut self, tx: &mut Tx) -> bool {
        let Some(job) = &self.export_job else {
            return false;
        };
        if !job.worker.is_finished() {
            tx.wake_after(Duration::from_millis(100));
            return true;
        }
        self.notice = match self.export_job.take().unwrap().worker.join() {
            Ok(Ok(())) => "MP4 export complete.".into(),
            Ok(Err(e)) => e,
            Err(_) => "Export failed. Check the sources and retry.".into(),
        };
        true
    }
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn check(progress: &video::Progress) -> Result<(), String> {
    if progress.cancelled.load(Ordering::Relaxed) {
        Err("Export cancelled.".into())
    } else {
        Ok(())
    }
}
fn disk(e: std::io::Error) -> String {
    format!("Check destination permissions and free space. {e}")
}
struct Sources {
    images: BTreeMap<SourceId, (ImageFrame, u64)>,
    psds: BTreeMap<SourceId, (psd::PsdDocument, u64)>,
    videos: BTreeMap<SourceId, video::Video>,
    gpu: Option<compositor::HeadlessCompositor>,
    next_gen: u64,
}
impl Sources {
    fn open(snapshot: &Snapshot, progress: &Arc<video::Progress>) -> Result<Self, String> {
        let p = &snapshot.project;
        let o = &snapshot.options;
        let mut images = BTreeMap::new();
        let mut psds = BTreeMap::new();
        let mut videos = BTreeMap::new();
        let mut next_gen = 1u64;
        for track in &p.tracks {
            for obj in &track.objects {
                check(progress)?;
                if obj.start >= o.last || obj.end() <= o.first {
                    continue;
                }
                let id = match &obj.kind {
                    ObjectKind::Audio(a) if o.audio => a.source,
                    ObjectKind::Image { source } | ObjectKind::Psd { source, .. }
                        if !track.hidden =>
                    {
                        *source
                    }
                    ObjectKind::Video(v) if !track.hidden => v.source,
                    _ => continue,
                };
                let source = &p.sources[&id].path;
                let missing = || {
                    format!(
                        "Wait for import or relink {}.",
                        source.file_name().unwrap_or_default().to_string_lossy()
                    )
                };
                if !source.is_file() || !snapshot.timings.contains_key(&id) {
                    return Err(missing());
                }
                match obj.kind {
                    ObjectKind::Audio(_) if !snapshot.buffers.contains_key(&id) => {
                        return Err(missing())
                    }
                    ObjectKind::Video(_) if !videos.contains_key(&id) => {
                        videos.insert(
                            id,
                            video::Video::index(source, progress.clone()).map_err(|_| missing())?,
                        );
                    }
                    ObjectKind::Image { .. } if !images.contains_key(&id) => {
                        let frame = compositor::decode_image(source).map_err(|_| missing())?.0;
                        images.insert(id, (frame, next_gen));
                        next_gen += 1;
                    }
                    ObjectKind::Psd { .. } if !psds.contains_key(&id) => {
                        let doc = psd::decode_psd(source).map_err(|_| missing())?;
                        psds.insert(id, (doc, next_gen));
                        next_gen += 1;
                    }
                    _ => {}
                }
            }
        }
        Ok(Self {
            images,
            psds,
            videos,
            gpu: None,
            next_gen,
        })
    }

    fn alloc_gen(&mut self) -> u64 {
        let g = self.next_gen;
        self.next_gen = self.next_gen.wrapping_add(1).max(1);
        g
    }

    fn gpu(&mut self) -> Result<&mut compositor::HeadlessCompositor, String> {
        if self.gpu.is_none() {
            self.gpu = Some(compositor::HeadlessCompositor::new()?);
        }
        Ok(self.gpu.as_mut().unwrap())
    }

    fn frame_into(
        &mut self,
        p: &Project,
        timings: &BTreeMap<SourceId, media::Timing>,
        frame: i64,
        out: &mut Vec<u8>,
    ) -> Result<(), String> {
        let visible = p.visible_layers(frame);
        if visible.len() == 1 {
            let obj = visible[0].1;
            let transform = Transform::from_effects(&obj.effects);
            let style = LayerStyle::from_effects(&obj.effects);
            match &obj.kind {
                ObjectKind::Video(v) => {
                    let index = obj
                        .video_frame(frame, p.settings.rate, &timings[&v.source])
                        .unwrap();
                    let rgb = self
                        .videos
                        .get_mut(&v.source)
                        .unwrap()
                        .seek(index)
                        .map_err(|e| format!("Check video at frame {frame}. {e}"))?;
                    if compositor::identity_canvas_transform(
                        p.settings.width,
                        p.settings.height,
                        rgb.width as u32,
                        rgb.height as u32,
                        transform,
                    ) && style.is_default()
                    {
                        compositor::rgb_to_bgra_into(&rgb, out);
                        return Ok(());
                    }
                    let image = ImageFrame::from_rgb(rgb);
                    let gen = self.alloc_gen();
                    let layer =
                        LayerInput::from_frame(Some((v.source.0, gen)), &image, transform, style);
                    return self.gpu()?.render_bgra(
                        p.settings.width,
                        p.settings.height,
                        &[layer],
                        out,
                    );
                }
                ObjectKind::Image { source } => {
                    let source = *source;
                    let (image, gen) = &self.images[&source];
                    let layer =
                        LayerInput::from_frame(Some((source.0, *gen)), image, transform, style);
                    if self.gpu.is_none() {
                        self.gpu = Some(compositor::HeadlessCompositor::new()?);
                    }
                    return self.gpu.as_mut().unwrap().render_bgra(
                        p.settings.width,
                        p.settings.height,
                        &[layer],
                        out,
                    );
                }
                ObjectKind::Psd { .. } => {}
                _ => {}
            }
        }
        enum OwnedOrCached {
            Owned(ImageFrame, u64),
            Cached(SourceId),
            Psd {
                source: SourceId,
                slot: u64,
                width: u32,
                height: u32,
                use_merged: bool,
            },
        }
        let mut frames = Vec::new();
        for (_, obj) in visible.into_iter().rev() {
            let item = match &obj.kind {
                ObjectKind::Video(v) => {
                    let index = obj
                        .video_frame(frame, p.settings.rate, &timings[&v.source])
                        .unwrap();
                    let rgb = self
                        .videos
                        .get_mut(&v.source)
                        .unwrap()
                        .seek(index)
                        .map_err(|e| format!("Check video at frame {frame}. {e}"))?;
                    let image = ImageFrame::from_rgb(rgb);
                    let gen = self.alloc_gen();
                    (v.source, OwnedOrCached::Owned(image, gen))
                }
                ObjectKind::Image { source } => (*source, OwnedOrCached::Cached(*source)),
                ObjectKind::Psd {
                    source,
                    psd_toolkit_rules,
                    layer_overrides,
                } => {
                    let source = *source;
                    if self.gpu.is_none() {
                        self.gpu = Some(compositor::HeadlessCompositor::new()?);
                    }
                    let (doc, doc_gen) = &self.psds[&source];
                    let (w, h) = (doc.width, doc.height);
                    let (slot, use_merged) = if doc.layer_count() == 0 {
                        (source.0, true)
                    } else {
                        let cfg = psd::config_hash(layer_overrides, *psd_toolkit_rules);
                        let slot = psd::flattened_cache_slot(source.0, cfg);
                        let sub: Vec<LayerInput<'_>> = doc
                            .visible_layers(layer_overrides, *psd_toolkit_rules)
                            .into_iter()
                            .map(|(ld, opacity)| {
                                LayerInput::from_frame(
                                    Some((psd::layer_cache_slot(ld.layer_id), *doc_gen)),
                                    ld.frame.as_ref(),
                                    Transform {
                                        opacity,
                                        ..Default::default()
                                    },
                                    LayerStyle {
                                        blend: ld.blend,
                                        clip_to_below: ld.clip_to_below,
                                        ..Default::default()
                                    },
                                )
                            })
                            .collect();
                        self.gpu.as_mut().unwrap().prepare_composite_source(
                            slot,
                            cfg ^ *doc_gen,
                            w,
                            h,
                            &sub,
                        );
                        (slot, false)
                    };
                    (
                        source,
                        OwnedOrCached::Psd {
                            source,
                            slot,
                            width: w,
                            height: h,
                            use_merged,
                        },
                    )
                }
                _ => continue,
            };
            frames.push((
                item,
                Transform::from_effects(&obj.effects),
                LayerStyle::from_effects(&obj.effects),
            ));
        }
        if self.gpu.is_none() {
            self.gpu = Some(compositor::HeadlessCompositor::new()?);
        }
        let layers: Vec<_> = frames
            .iter()
            .map(|((src_id, item), transform, style)| match item {
                OwnedOrCached::Owned(image, gen) => {
                    LayerInput::from_frame(Some((src_id.0, *gen)), image, *transform, *style)
                }
                OwnedOrCached::Cached(id) => {
                    let (image, gen) = &self.images[id];
                    LayerInput::from_frame(Some((id.0, *gen)), image, *transform, *style)
                }
                OwnedOrCached::Psd {
                    source,
                    slot,
                    width,
                    height,
                    use_merged,
                } => {
                    if *use_merged {
                        let (doc, gen) = &self.psds[source];
                        LayerInput::from_frame(
                            Some((source.0, *gen)),
                            doc.merged.as_ref(),
                            *transform,
                            *style,
                        )
                    } else {
                        LayerInput::from_cached(*slot, *width, *height, *transform, *style)
                    }
                }
            })
            .collect();
        self.gpu
            .as_mut()
            .unwrap()
            .render_bgra(p.settings.width, p.settings.height, &layers, out)
    }
}
impl Snapshot {
    fn encode_audio(
        &self,
        p: &Project,
        o: &Options,
        scratch: &Path,
        progress: &Arc<video::Progress>,
    ) -> Result<PathBuf, String> {
        let rate = p.settings.audio;
        let audio = scratch.join("mix.m4a");
        let log = scratch.join("audio.log");
        let mut cmd = Command::new("ffmpeg");
        cmd.args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "f32le",
            "-ar",
            &rate.to_string(),
            "-ac",
            "2",
            "-i",
            "pipe:0",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-f",
            "ipod",
        ])
        .arg(&audio)
        .stdin(Stdio::piped())
        .stderr(fs::File::create(&log).map_err(disk)?);
        let mut child = cmd.spawn().map_err(|_| "Check the FFmpeg installation.")?;
        let result = (|| -> Result<(), String> {
            let mut input = child.stdin.take().unwrap();
            let sample = |f| audio::frame_to_sample(f, p.settings.rate, rate);
            let mut start = sample(o.first);
            let stop = sample(o.last);
            let mut pcm = Vec::new();
            while start < stop {
                check(progress)?;
                let count = (stop - start).min(16384) as usize;
                let mix = audio::mix_range(p, &self.buffers, start, count);
                pcm.clear();
                pcm.reserve(mix.samples.len() * 4);
                for sample in mix.samples {
                    pcm.extend_from_slice(&sample.to_le_bytes());
                }
                input.write_all(&pcm).map_err(disk)?;
                start += count as i64;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = child.kill();
        }
        let status = child.wait().map_err(disk)?;
        check(progress)?;
        if !status.success() {
            let detail = fs::read_to_string(&log).unwrap_or_default();
            if !detail.is_empty() {
                return Err(format!(
                    "Check FFmpeg audio settings and disk space. {}",
                    detail.lines().next().unwrap_or_default()
                ));
            }
            result?;
            return Err("FFmpeg audio encoding failed. Check settings and free space.".into());
        }
        result?;
        Ok(audio)
    }

    fn render(&self, path: &Path, progress: Arc<video::Progress>) -> Result<(), String> {
        let o = &self.options;
        let p = &self.project;
        if p.settings.width > 8192 || p.settings.height > 8192 {
            return Err("Use a project canvas up to 8192 pixels per side.".into());
        }
        if !path
            .extension()
            .is_some_and(|v| v.eq_ignore_ascii_case("mp4"))
        {
            return Err("Choose a filename ending in .mp4.".into());
        }
        if fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
            return Err(format!(
                "Choose a file name instead of the folder {}.",
                path.display()
            ));
        }
        check(&progress)?;
        let encoders = Command::new("ffmpeg")
            .args(["-hide_banner", "-encoders"])
            .output()
            .map_err(|_| "Install FFmpeg and add it to PATH.")?;
        let listing = String::from_utf8_lossy(&encoders.stdout);
        for name in ["libx264", "aac"] {
            if (name != "aac" || o.audio)
                && !listing
                    .lines()
                    .any(|l| l.split_whitespace().nth(1) == Some(name))
            {
                return Err(format!(
                    "Install FFmpeg with the {name} encoder or change export settings."
                ));
            }
        }
        let mut sources = Sources::open(self, &progress)?;
        let dir = path.with_file_name(format!(
            ".crocus-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir(&dir).map_err(disk)?;
        let scratch = Scratch(dir);
        let movie = scratch.0.join("movie.mp4");
        let log = scratch.0.join("encoder.log");
        let audio = if o.audio {
            Some(self.encode_audio(p, o, &scratch.0, &progress)?)
        } else {
            None
        };
        let Settings {
            width,
            height,
            rate: (n, d),
            ..
        } = o.settings;
        let mut cmd = Command::new("ffmpeg");
        cmd.args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "bgra",
            "-video_size",
            &format!("{}x{}", p.settings.width, p.settings.height),
            "-framerate",
            &format!("{n}/{d}"),
            "-i",
            "pipe:0",
        ]);
        if let Some(audio) = &audio {
            cmd.arg("-i")
                .arg(audio)
                .args(["-map", "0:v:0", "-map", "1:a:0", "-c:a", "copy"]);
        }
        let (pn, pd) = p.settings.rate;
        // Use a common clock so both project cuts and output frames fall on integer ticks.
        let ratio = project::Rational::new(pn.into(), n.into());
        let ticks = ratio.numer() * n as i128;
        let step = ratio.numer() * d as i128;
        let base = ratio.denom() * pd as i128;
        let length = (o.last - o.first) as i128 * base;
        let count = (length + step - 1) / step;
        let filter = format!(
            "scale={width}:{height}:force_original_aspect_ratio=decrease,\
            pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,setsar=1"
        );
        cmd.args([
            "-vf",
            &filter,
            "-c:v",
            "libx264",
            "-crf",
            &o.crf.to_string(),
            "-pix_fmt",
            "yuv420p",
        ]);
        // A non-integral final frame needs a shorter MP4 sample duration.
        if length % step != 0 {
            if ticks > i32::MAX as i128 {
                return Err("Use a simpler FPS fraction for this range.".into());
            }
            cmd.args([
                "-bf",
                "0",
                "-enc_time_base:v",
                &format!("1/{ticks}"),
                "-fps_mode",
                "passthrough",
                "-bsf:v",
                &format!(
                    "setts=duration=if(eq(N\\,{})\\,{}\\,{step})",
                    count - 1,
                    length % step
                ),
            ]);
        }
        check(&progress)?;
        let mut child = cmd
            .arg(&movie)
            .stdin(Stdio::piped())
            .stderr(fs::File::create(&log).map_err(disk)?)
            .spawn()
            .map_err(|_| "Check the FFmpeg installation.")?;
        let result = (|| {
            let (frame_tx, frame_rx) = mpsc::sync_channel::<Vec<u8>>(2);
            let (return_tx, return_rx) = mpsc::channel::<Vec<u8>>();
            let mut input = child.stdin.take().unwrap();
            let writer = thread::spawn(move || -> Result<(), String> {
                while let Ok(frame) = frame_rx.recv() {
                    let written = input.write_all(&frame);
                    let _ = return_tx.send(frame);
                    written.map_err(disk)?;
                }
                input.flush().map_err(disk)
            });
            let mut producer = Ok::<_, String>(());
            let mut free: Vec<Vec<u8>> = Vec::new();
            for i in 0..count {
                if let Err(e) = check(&progress) {
                    producer = Err(e);
                    break;
                }
                let frame = o.first + (i * step / base) as i64;
                while let Ok(buffer) = return_rx.try_recv() {
                    free.push(buffer);
                }
                let mut pixels = free.pop().unwrap_or_default();
                if let Err(e) = sources.frame_into(p, &self.timings, frame, &mut pixels) {
                    producer = Err(e);
                    break;
                }
                if frame_tx.send(pixels).is_err() {
                    producer = Err("Export failed while sending video frames to FFmpeg.".into());
                    break;
                }
                progress
                    .percent
                    .store(((i + 1) * 99 / count) as u8, Ordering::Relaxed);
            }
            drop(frame_tx);
            if producer.is_err() {
                let _ = child.kill();
            }
            let writer = writer
                .join()
                .unwrap_or_else(|_| Err("Export writer stopped unexpectedly.".into()));
            let status = child.wait().map_err(disk)?;
            check(&progress)?;
            if !status.success() {
                let detail = fs::read_to_string(&log).unwrap_or_default();
                if !detail.is_empty() {
                    return Err(format!(
                        "Check FFmpeg settings and disk space. {}",
                        detail.lines().next().unwrap_or_default()
                    ));
                }
                producer?;
                writer?;
                return Err("FFmpeg failed. Check encoder settings and free space.".into());
            }
            producer?;
            writer?;
            Ok::<_, String>(())
        })();
        if result.is_err() {
            let _ = child.kill();
        }
        result?;
        // Publish atomically so failed or cancelled exports leave an existing destination intact.
        fs::rename(&movie, path).map_err(|e| {
            format!(
                "Could not replace {}. Check destination permissions and free space. {e}",
                path.display()
            )
        })
    }
}

#[cfg(test)]
#[path = "export_tests.rs"]
mod tests;
