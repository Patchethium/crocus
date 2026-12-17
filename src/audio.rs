//! Audio decoding, resampling, waveform summaries, shared multi-track mixing and playback.
use crate::project::{Effect, ObjectKind, Project, Rational, SourceId};
use ffmpeg_next as ff;
use rune::{AudioOutput, AudioOutputSpec, AudioRenderInfo, SampleFormat};
use serde_json::json;
use std::{
    collections::BTreeMap,
    f64::consts::FRAC_PI_4,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering},
        Arc, Mutex,
    },
};

pub const AUDIO_EFFECT: &str = "crocus.audio";
pub const VOLUME_EFFECT: &str = "crocus.volume";
pub const PEAKS_PER_SEC: usize = 100;

#[derive(Clone)]
pub struct AudioBuffer {
    pub sample_rate: u32,
    pub stream: usize,
    pub format: String,
    /// Stereo interleaved f32 samples (L, R, L, R, ...).
    pub samples: Arc<Vec<f32>>,
    /// Peak amplitude per 10ms bucket (`PEAKS_PER_SEC` buckets/sec), in `0.0..=1.0`.
    pub peaks: Arc<Vec<f32>>,
}

impl AudioBuffer {
    pub fn frame_count(&self) -> usize {
        self.samples.len() / 2
    }
    pub fn duration_seconds(&self) -> f64 {
        self.frame_count() as f64 / self.sample_rate.max(1) as f64
    }
    pub fn from_stereo(sample_rate: u32, stream: usize, format: String, samples: Vec<f32>) -> Self {
        let peaks = compute_peaks(&samples, sample_rate);
        Self {
            sample_rate,
            stream,
            format,
            samples: Arc::new(samples),
            peaks: Arc::new(peaks),
        }
    }
}

pub fn compute_peaks(stereo: &[f32], sample_rate: u32) -> Vec<f32> {
    let frames = stereo.len() / 2;
    if frames == 0 || sample_rate == 0 {
        return Vec::new();
    }
    let step = (sample_rate as usize / PEAKS_PER_SEC).max(1);
    let mut peaks = Vec::with_capacity(frames.div_ceil(step));
    for chunk in stereo.chunks(step * 2) {
        let mut peak = 0.0f32;
        for &s in chunk {
            let a = s.abs();
            if a > peak {
                peak = a;
            }
        }
        peaks.push(peak.min(1.0));
    }
    peaks
}

pub fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "wav" | "mp3" | "aac" | "m4a" | "flac" | "ogg"
            )
        })
}

/// Decodes and resamples the first audio stream of `path` to stereo f32 at `target_rate`.
pub fn decode_audio(path: &Path, target_rate: u32) -> Result<AudioBuffer, String> {
    ff::init().map_err(|e| format!("FFmpeg init failed: {e}"))?;
    let mut ictx = ff::format::input(path).map_err(|e| format!("Could not open audio: {e}"))?;
    let stream = ictx
        .streams()
        .find(|s| s.parameters().medium() == ff::media::Type::Audio)
        .ok_or_else(|| "No audio stream found".to_owned())?;
    let stream_index = stream.index();
    let format_name = stream.parameters().id().name().to_owned();
    let context = ff::codec::Context::from_parameters(stream.parameters())
        .map_err(|e| format!("Invalid audio codec parameters: {e}"))?;
    let mut decoder = context
        .decoder()
        .audio()
        .map_err(|e| format!("Could not create audio decoder: {e}"))?;

    let in_rate = decoder.rate().max(1);
    let in_format = decoder.format();
    let in_layout = if decoder.channel_layout().is_empty() {
        ff::ChannelLayout::default(decoder.channels() as i32)
    } else {
        decoder.channel_layout()
    };
    let out_rate = target_rate.clamp(8_000, 384_000);
    let out_format = ff::format::Sample::F32(ff::format::sample::Type::Packed);
    let out_layout = ff::ChannelLayout::STEREO;

    let mut resampler = ff::software::resampling::Context::get(
        in_format, in_layout, in_rate, out_format, out_layout, out_rate,
    )
    .map_err(|e| format!("Could not create audio resampler: {e}"))?;

    let mut samples: Vec<f32> = Vec::new();
    let mut decoded = ff::util::frame::Audio::empty();
    let mut resampled = ff::util::frame::Audio::empty();

    let append_frame = |frame: &ff::util::frame::Audio, dst: &mut Vec<f32>| {
        let count = frame.samples();
        if count == 0 {
            return;
        }
        let byte_len = count * 2 * std::mem::size_of::<f32>();
        let raw = &frame.data(0)[..byte_len];
        for chunk in raw.chunks_exact(4) {
            dst.push(f32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }
    };

    for (s, packet) in ictx.packets() {
        if s.index() != stream_index {
            continue;
        }
        if decoder.send_packet(&packet).is_err() {
            continue;
        }
        while decoder.receive_frame(&mut decoded).is_ok() {
            if decoded.channel_layout().is_empty() {
                decoded.set_channel_layout(in_layout);
            }
            if resampler.run(&decoded, &mut resampled).is_ok() {
                append_frame(&resampled, &mut samples);
            }
        }
    }
    let _ = decoder.send_eof();
    while decoder.receive_frame(&mut decoded).is_ok() {
        if decoded.channel_layout().is_empty() {
            decoded.set_channel_layout(in_layout);
        }
        if resampler.run(&decoded, &mut resampled).is_ok() {
            append_frame(&resampled, &mut samples);
        }
    }
    while let Ok(delay) = resampler.flush(&mut resampled) {
        if resampled.samples() == 0 {
            break;
        }
        append_frame(&resampled, &mut samples);
        if delay.is_none() {
            break;
        }
    }

    if samples.is_empty() {
        return Err("Audio stream contains no decodable samples".into());
    }
    Ok(AudioBuffer::from_stereo(
        out_rate,
        stream_index,
        format_name,
        samples,
    ))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioMix {
    pub volume_db: f64,
    pub pan: f64,
    pub mute: bool,
    pub solo: bool,
    pub fade_in: f64,
    pub fade_out: f64,
}

impl Default for AudioMix {
    fn default() -> Self {
        Self {
            volume_db: 0.0,
            pan: 0.0,
            mute: false,
            solo: false,
            fade_in: 0.0,
            fade_out: 0.0,
        }
    }
}

impl AudioMix {
    pub fn is_default(self) -> bool {
        self.volume_db.abs() < 1e-6
            && self.pan.abs() < 1e-6
            && !self.mute
            && !self.solo
            && self.fade_in <= 0.0
            && self.fade_out <= 0.0
    }

    pub fn from_effects(effects: &[Effect]) -> Self {
        let mut mix = Self::default();
        for effect in effects.iter().filter(|e| e.enabled) {
            match effect.kind.as_str() {
                VOLUME_EFFECT => {
                    if let Some(db) = effect.params.get("gainDb").and_then(|v| v.as_f64()) {
                        mix.volume_db += db;
                    }
                }
                AUDIO_EFFECT => {
                    if let Some(db) = effect
                        .params
                        .get("volumeDb")
                        .or_else(|| effect.params.get("gainDb"))
                        .and_then(|v| v.as_f64())
                    {
                        mix.volume_db = db.clamp(-60.0, 12.0);
                    }
                    if let Some(p) = effect.params.get("pan").and_then(|v| v.as_f64()) {
                        mix.pan = p.clamp(-1.0, 1.0);
                    }
                    if let Some(m) = effect.params.get("mute").and_then(|v| v.as_bool()) {
                        mix.mute = m;
                    }
                    if let Some(s) = effect.params.get("solo").and_then(|v| v.as_bool()) {
                        mix.solo = s;
                    }
                    if let Some(fi) = effect.params.get("fadeIn").and_then(|v| v.as_f64()) {
                        mix.fade_in = fi.max(0.0);
                    }
                    if let Some(fo) = effect.params.get("fadeOut").and_then(|v| v.as_f64()) {
                        mix.fade_out = fo.max(0.0);
                    }
                }
                _ => {}
            }
        }
        mix
    }

    pub fn write_to_effects(self, effects: &mut Vec<Effect>) {
        if self.is_default() {
            effects.retain(|e| e.kind != AUDIO_EFFECT && e.kind != VOLUME_EFFECT);
            return;
        }
        effects.retain(|e| e.kind != VOLUME_EFFECT);
        let mut params = BTreeMap::new();
        params.insert("volumeDb".into(), json!(self.volume_db));
        params.insert("pan".into(), json!(self.pan));
        if self.mute {
            params.insert("mute".into(), json!(true));
        }
        if self.solo {
            params.insert("solo".into(), json!(true));
        }
        if self.fade_in > 0.0 {
            params.insert("fadeIn".into(), json!(self.fade_in));
        }
        if self.fade_out > 0.0 {
            params.insert("fadeOut".into(), json!(self.fade_out));
        }
        if let Some(existing) = effects.iter_mut().find(|e| e.kind == AUDIO_EFFECT) {
            existing.enabled = true;
            existing.params = params;
        } else {
            effects.push(Effect {
                cube: None,
                id: "audio".into(),
                kind: AUDIO_EFFECT.into(),
                enabled: true,
                params,
            });
        }
    }
}

#[inline]
pub fn db_to_linear(db: f64) -> f32 {
    if db <= -60.0 {
        0.0
    } else {
        10.0f64.powf(db / 20.0) as f32
    }
}

/// Constant-power stereo pan law normalized so `pan == 0.0` gives `(1.0, 1.0)`.
#[inline]
pub fn pan_gains(pan: f64) -> (f32, f32) {
    let p = pan.clamp(-1.0, 1.0);
    let theta = (p + 1.0) * FRAC_PI_4;
    let norm = std::f64::consts::SQRT_2;
    ((theta.cos() * norm) as f32, (theta.sin() * norm) as f32)
}

/// Exact rational conversion from a timeline video frame to a project audio sample index.
pub fn frame_to_sample(frame: i64, fps: (i32, i32), sample_rate: u32) -> i64 {
    let num = frame as i128 * fps.1 as i128 * sample_rate as i128;
    let den = fps.0.max(1) as i128;
    (num / den) as i64
}

/// Exact rational conversion from a project audio sample index to a timeline video frame.
pub fn sample_to_frame(sample: i64, fps: (i32, i32), sample_rate: u32) -> i64 {
    let num = sample as i128 * fps.0 as i128;
    let den = (fps.1.max(1) as i128) * (sample_rate.max(1) as i128);
    (num / den) as i64
}

#[allow(dead_code)]
pub struct MixResult {
    /// Clamped stereo interleaved f32 samples ready for playback or export.
    pub samples: Vec<f32>,
    /// Unclamped peak left-channel magnitude.
    pub peak_l: f32,
    /// Unclamped peak right-channel magnitude.
    pub peak_r: f32,
    /// True if either channel exceeded full scale (`> 1.0`) before clamping.
    pub clipped: bool,
}

/// Shared multi-track audio mixer used by both real-time playback and video export.
#[allow(dead_code)]
pub fn mix_range(
    project: &Project,
    buffers: &BTreeMap<SourceId, AudioBuffer>,
    start_sample: i64,
    frame_count: usize,
) -> MixResult {
    let mut out = vec![0.0f32; frame_count * 2];
    let (peak_l, peak_r, clipped) = mix_into(project, buffers, start_sample, &mut out);
    MixResult {
        samples: out,
        peak_l,
        peak_r,
        clipped,
    }
}

pub fn mix_into(
    project: &Project,
    buffers: &BTreeMap<SourceId, AudioBuffer>,
    start_sample: i64,
    out: &mut [f32],
) -> (f32, f32, bool) {
    out.fill(0.0);
    let frame_count = out.len() / 2;
    if frame_count == 0 {
        return (0.0, 0.0, false);
    }
    let sample_rate = project.settings.audio.max(1);
    let fps = project.settings.rate;
    let end_sample = start_sample + frame_count as i64;
    let any_solo = project
        .tracks
        .iter()
        .any(|t| AudioMix::from_effects(&t.effects).solo);

    for track in &project.tracks {
        let track_mix = AudioMix::from_effects(&track.effects);
        if track_mix.mute || (any_solo && !track_mix.solo) {
            continue;
        }
        for obj in &track.objects {
            let ObjectKind::Audio(p) = &obj.kind else {
                continue;
            };
            let Some(buf) = buffers.get(&p.source) else {
                continue;
            };
            let obj_mix = AudioMix::from_effects(&obj.effects);
            if obj_mix.mute {
                continue;
            }
            let clip_start = frame_to_sample(obj.start, fps, sample_rate);
            let clip_end = frame_to_sample(obj.end(), fps, sample_rate);
            let ov_start = start_sample.max(clip_start);
            let ov_end = end_sample.min(clip_end);
            if ov_start >= ov_end {
                continue;
            }

            let gain = db_to_linear(track_mix.volume_db + obj_mix.volume_db);
            if gain == 0.0 {
                continue;
            }
            let (pan_l, pan_r) = pan_gains(track_mix.pan + obj_mix.pan);
            let gain_l = gain * pan_l;
            let gain_r = gain * pan_r;

            let clip_len = (clip_end - clip_start).max(1) as f64;
            let fade_in_samples = (obj_mix.fade_in * sample_rate as f64).min(clip_len);
            let fade_out_samples = (obj_mix.fade_out * sample_rate as f64).min(clip_len);

            let buf_frames = buf.frame_count();
            if buf_frames == 0 {
                continue;
            }
            let buf_rate = buf.sample_rate.max(1) as f64;
            let proj_rate = sample_rate as f64;
            let src_start_sec = *p.source_start.numer() as f64 / (*p.source_start.denom() as f64);
            let speed = *p.speed.numer() as f64 / (*p.speed.denom() as f64);
            let src_samples = &buf.samples;

            for s in ov_start..ov_end {
                let local = (s - clip_start) as f64;
                let mut env = 1.0f64;
                if fade_in_samples > 0.0 && local < fade_in_samples {
                    env *= (local / fade_in_samples).clamp(0.0, 1.0);
                }
                let rem = clip_len - local;
                if fade_out_samples > 0.0 && rem < fade_out_samples {
                    env *= (rem / fade_out_samples).clamp(0.0, 1.0);
                }
                let src_sec = src_start_sec + (local / proj_rate) * speed;
                let src_pos = src_sec * buf_rate;
                if src_pos < 0.0 || src_pos >= buf_frames as f64 {
                    continue;
                }
                let idx0 = src_pos.floor() as usize;
                let frac = (src_pos - idx0 as f64) as f32;
                let idx1 = (idx0 + 1).min(buf_frames - 1);
                let l0 = src_samples[idx0 * 2];
                let r0 = src_samples[idx0 * 2 + 1];
                let l1 = src_samples[idx1 * 2];
                let r1 = src_samples[idx1 * 2 + 1];
                let sl = l0 + (l1 - l0) * frac;
                let sr = r0 + (r1 - r0) * frac;

                let env_f = env as f32;
                let oi = (s - start_sample) as usize * 2;
                out[oi] += sl * env_f * gain_l;
                out[oi + 1] += sr * env_f * gain_r;
            }
        }
    }

    let mut peak_l = 0.0f32;
    let mut peak_r = 0.0f32;
    let mut clipped = false;
    for pair in out.chunks_exact_mut(2) {
        let al = pair[0].abs();
        let ar = pair[1].abs();
        if al > peak_l {
            peak_l = al;
        }
        if ar > peak_r {
            peak_r = ar;
        }
        if al > 1.0 || ar > 1.0 {
            clipped = true;
        }
        pair[0] = pair[0].clamp(-1.0, 1.0);
        pair[1] = pair[1].clamp(-1.0, 1.0);
    }
    (peak_l, peak_r, clipped)
}

/// Converts Rational seconds to exact sample index at `sample_rate`.
#[allow(dead_code)]
pub fn rational_to_samples(time: Rational, sample_rate: u32) -> i64 {
    let scaled = time * Rational::from_integer(sample_rate as i128);
    scaled.floor().to_integer() as i64
}

struct SharedAudioState {
    project: Project,
    buffers: BTreeMap<SourceId, AudioBuffer>,
}

/// Real-time audio output engine using `rune::AudioOutput` with silent fallback in headless mode.
pub struct AudioEngine {
    output: Option<AudioOutput>,
    sample_rate: u32,
    state: Arc<Mutex<SharedAudioState>>,
    anchor_sample: Arc<AtomicI64>,
    playing: Arc<AtomicBool>,
    peak_l: Arc<AtomicU32>,
    peak_r: Arc<AtomicU32>,
    clipped: Arc<AtomicBool>,
}

impl AudioEngine {
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.clamp(8_000, 192_000);
        let state = Arc::new(Mutex::new(SharedAudioState {
            project: Project::default(),
            buffers: BTreeMap::new(),
        }));
        let anchor_sample = Arc::new(AtomicI64::new(0));
        let playing = Arc::new(AtomicBool::new(false));
        let peak_l = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let peak_r = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let clipped = Arc::new(AtomicBool::new(false));

        let cb_state = state.clone();
        let cb_anchor = anchor_sample.clone();
        let cb_playing = playing.clone();
        let cb_pl = peak_l.clone();
        let cb_pr = peak_r.clone();
        let cb_clip = clipped.clone();

        let spec = AudioOutputSpec::new(SampleFormat::F32, rate, 2)
            .app_name("Crocus")
            .stream_name("Timeline")
            .on_render(move |out: &mut [f32], info: AudioRenderInfo| -> usize {
                let frames = out.len() / 2;
                if !cb_playing.load(Ordering::Relaxed) {
                    out.fill(0.0);
                    return frames;
                }
                let start = cb_anchor.load(Ordering::Relaxed) + info.frame_index() as i64;
                if let Ok(guard) = cb_state.try_lock() {
                    let (pl, pr, clip) = mix_into(&guard.project, &guard.buffers, start, out);
                    cb_pl.store(pl.to_bits(), Ordering::Relaxed);
                    cb_pr.store(pr.to_bits(), Ordering::Relaxed);
                    if clip {
                        cb_clip.store(true, Ordering::Relaxed);
                    }
                } else {
                    out.fill(0.0);
                }
                frames
            });

        let output = AudioOutput::open(spec.clone())
            .or_else(|_| AudioOutput::open_silent(spec))
            .ok();

        Self {
            output,
            sample_rate: rate,
            state,
            anchor_sample,
            playing,
            peak_l,
            peak_r,
            clipped,
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn sync(&self, project: &Project, buffers: &BTreeMap<SourceId, AudioBuffer>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.project = project.clone();
            guard.buffers = buffers.clone();
        }
    }

    pub fn play_from(&self, start_sample: i64) {
        self.anchor_sample.store(start_sample, Ordering::Relaxed);
        self.playing.store(true, Ordering::Relaxed);
        if let Some(out) = &self.output {
            out.flush();
            out.play();
        }
    }

    pub fn pause(&self) {
        self.playing.store(false, Ordering::Relaxed);
        self.peak_l.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.peak_r.store(0.0f32.to_bits(), Ordering::Relaxed);
        if let Some(out) = &self.output {
            out.pause();
            out.flush();
        }
    }

    pub fn current_sample(&self) -> Option<i64> {
        if !self.playing.load(Ordering::Relaxed) {
            return None;
        }
        let out = self.output.as_ref()?;
        let heard = out.heard_frames();
        if heard == 0 {
            return None;
        }
        Some(self.anchor_sample.load(Ordering::Relaxed) + heard as i64)
    }

    pub fn levels(&self) -> (f32, f32, bool) {
        (
            f32::from_bits(self.peak_l.load(Ordering::Relaxed)),
            f32::from_bits(self.peak_r.load(Ordering::Relaxed)),
            self.clipped.load(Ordering::Relaxed),
        )
    }

    pub fn clear_clip(&self) {
        self.clipped.store(false, Ordering::Relaxed);
    }
}
