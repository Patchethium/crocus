//! Still image decoding (PNG/JPEG with alpha) and shared multi-layer compositing.
use crate::project::Effect;
use ffmpeg_next as ff;
use rune::TextEdit;
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    sync::Arc,
};

pub const TRANSFORM_EFFECT: &str = "crocus.transform";
pub const OPACITY_EFFECT: &str = "crocus.opacity";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageFrame {
    pub width: u32,
    pub height: u32,
    /// Tightly packed BGRA8 pixels (`width * height * 4` bytes), straight alpha.
    pub bgra: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FitMode {
    #[default]
    Fit,
    Fill,
}

impl FitMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fit => "fit",
            Self::Fill => "fill",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "fit" => Some(Self::Fit),
            "fill" => Some(Self::Fill),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub x: f64,
    pub y: f64,
    pub scale_x: f64,
    pub scale_y: f64,
    pub lock_aspect: bool,
    pub rotation: f64,
    pub opacity: f64,
    pub fit: FitMode,
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
            lock_aspect: true,
            rotation: 0.0,
            opacity: 1.0,
            fit: FitMode::Fit,
        }
    }
}

pub fn base_size(src_w: u32, src_h: u32, canvas_w: u32, canvas_h: u32, fit: FitMode) -> (f64, f64) {
    let sw = src_w.max(1) as f64;
    let sh = src_h.max(1) as f64;
    let cw = canvas_w.max(1) as f64;
    let ch = canvas_h.max(1) as f64;
    let base = match fit {
        FitMode::Fit => (cw / sw).min(ch / sh),
        FitMode::Fill => (cw / sw).max(ch / sh),
    };
    (sw * base, sh * base)
}

impl Transform {
    pub fn is_default(self) -> bool {
        self.x == 0.0
            && self.y == 0.0
            && (self.scale_x - 1.0).abs() < 1e-6
            && (self.scale_y - 1.0).abs() < 1e-6
            && self.rotation == 0.0
            && self.opacity == 1.0
            && self.fit == FitMode::Fit
    }

    pub fn pixel_size(self, src_w: u32, src_h: u32, canvas_w: u32, canvas_h: u32) -> (f64, f64) {
        let (bw, bh) = base_size(src_w, src_h, canvas_w, canvas_h, self.fit);
        (bw * self.scale_x, bh * self.scale_y)
    }

    pub fn set_pixel_width(&mut self, width: f64, base_w: f64) {
        let sx = (width.max(1.0) / base_w.max(1.0)).clamp(0.01, 100.0);
        self.scale_x = sx;
        if self.lock_aspect {
            self.scale_y = sx;
        }
    }

    pub fn set_pixel_height(&mut self, height: f64, base_h: f64) {
        let sy = (height.max(1.0) / base_h.max(1.0)).clamp(0.01, 100.0);
        self.scale_y = sy;
        if self.lock_aspect {
            self.scale_x = sy;
        }
    }

    pub fn from_effects(effects: &[Effect]) -> Self {
        let mut t = Self::default();
        for effect in effects.iter().filter(|e| e.enabled) {
            match effect.kind.as_str() {
                TRANSFORM_EFFECT => {
                    if let Some(v) = effect.params.get("x").and_then(|v| v.as_f64()) {
                        t.x = v;
                    }
                    if let Some(v) = effect.params.get("y").and_then(|v| v.as_f64()) {
                        t.y = v;
                    }
                    if let Some(v) = effect.params.get("scale").and_then(|v| v.as_f64()) {
                        let s = v.max(0.0);
                        t.scale_x = s;
                        t.scale_y = s;
                    }
                    if let Some(v) = effect.params.get("scaleX").and_then(|v| v.as_f64()) {
                        t.scale_x = v.max(0.0);
                    }
                    if let Some(v) = effect.params.get("scaleY").and_then(|v| v.as_f64()) {
                        t.scale_y = v.max(0.0);
                    }
                    if let Some(v) = effect.params.get("lockAspect").and_then(|v| v.as_bool()) {
                        t.lock_aspect = v;
                    } else if (t.scale_x - t.scale_y).abs() > 1e-6 {
                        t.lock_aspect = false;
                    }
                    if let Some(v) = effect.params.get("rotation").and_then(|v| v.as_f64()) {
                        t.rotation = v;
                    }
                    if let Some(v) = effect.params.get("opacity").and_then(|v| v.as_f64()) {
                        t.opacity = v.clamp(0.0, 1.0);
                    }
                    if let Some(v) = effect
                        .params
                        .get("fit")
                        .and_then(|v| v.as_str())
                        .and_then(FitMode::parse)
                    {
                        t.fit = v;
                    }
                }
                OPACITY_EFFECT => {
                    if let Some(v) = effect.params.get("opacity").and_then(|v| v.as_f64()) {
                        t.opacity = (t.opacity * v.clamp(0.0, 1.0)).clamp(0.0, 1.0);
                    }
                }
                _ => {}
            }
        }
        t
    }

    pub fn write_to_effects(self, effects: &mut Vec<Effect>) {
        if self.is_default() && self.lock_aspect {
            effects.retain(|e| e.kind != TRANSFORM_EFFECT);
            return;
        }
        let mut params = BTreeMap::new();
        params.insert("x".into(), json!(self.x));
        params.insert("y".into(), json!(self.y));
        if (self.scale_x - self.scale_y).abs() < 1e-6 {
            params.insert("scale".into(), json!(self.scale_x));
        } else {
            params.insert("scaleX".into(), json!(self.scale_x));
            params.insert("scaleY".into(), json!(self.scale_y));
        }
        if !self.lock_aspect {
            params.insert("lockAspect".into(), json!(false));
        }
        params.insert("rotation".into(), json!(self.rotation));
        params.insert("opacity".into(), json!(self.opacity));
        params.insert("fit".into(), json!(self.fit.as_str()));

        if let Some(existing) = effects.iter_mut().find(|e| e.kind == TRANSFORM_EFFECT) {
            existing.enabled = true;
            existing.params = params;
        } else {
            effects.push(Effect {
                id: "transform".into(),
                kind: TRANSFORM_EFFECT.into(),
                enabled: true,
                params,
            });
        }
    }

    pub fn fields(self, pixel_w: f64, pixel_h: f64) -> [TextEdit; 6] {
        [
            format!("{}", pixel_w.round() as i64),
            format!("{}", pixel_h.round() as i64),
            format!("{:.0}", self.x),
            format!("{:.0}", self.y),
            format!("{:.1}", self.rotation),
            format!("{:.0}", self.opacity * 100.0),
        ]
        .map(TextEdit::new)
    }

    /// Scales pixel offsets when rendering at a downscaled preview resolution.
    pub fn scaled_for_canvas(mut self, ratio: f64) -> Self {
        self.x *= ratio;
        self.y *= ratio;
        self
    }
}

pub fn is_image_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("png")
                || ext.eq_ignore_ascii_case("jpg")
                || ext.eq_ignore_ascii_case("jpeg")
        })
}

pub fn decode_image(path: &Path) -> Result<(ImageFrame, String), String> {
    ff::init().map_err(|e| format!("FFmpeg init failed: {e}"))?;
    let mut ictx = ff::format::input(path).map_err(|e| format!("Could not open image: {e}"))?;
    let stream = ictx
        .streams()
        .find(|s| s.parameters().medium() == ff::media::Type::Video)
        .ok_or_else(|| "No image stream found".to_owned())?;
    let stream_index = stream.index();
    let format_name = stream.parameters().id().name().to_owned();
    let context = ff::codec::Context::from_parameters(stream.parameters())
        .map_err(|e| format!("Invalid image codec parameters: {e}"))?;
    let mut decoder = context
        .decoder()
        .video()
        .map_err(|e| format!("Could not create image decoder: {e}"))?;

    let mut decoded = ff::util::frame::Video::empty();
    let mut got_frame = false;

    for (s, packet) in ictx.packets() {
        if s.index() != stream_index {
            continue;
        }
        decoder
            .send_packet(&packet)
            .map_err(|e| format!("Image decode send error: {e}"))?;
        if decoder.receive_frame(&mut decoded).is_ok() {
            got_frame = true;
            break;
        }
    }
    if !got_frame {
        let _ = decoder.send_eof();
        if decoder.receive_frame(&mut decoded).is_ok() {
            got_frame = true;
        }
    }
    if !got_frame || decoded.width() == 0 || decoded.height() == 0 {
        return Err("Image file contains no decodable pixels".into());
    }

    let w = decoded.width();
    let h = decoded.height();
    let mut scaler = ff::software::scaling::Context::get(
        decoded.format(),
        w,
        h,
        ff::format::Pixel::BGRA,
        w,
        h,
        ff::software::scaling::Flags::BILINEAR,
    )
    .map_err(|e| format!("Could not convert image to BGRA: {e}"))?;

    let mut bgra_frame = ff::util::frame::Video::empty();
    scaler
        .run(&decoded, &mut bgra_frame)
        .map_err(|e| format!("Image pixel conversion failed: {e}"))?;

    let stride = bgra_frame.stride(0);
    let row_bytes = w as usize * 4;
    let data = bgra_frame.data(0);
    let mut bgra = Vec::with_capacity(row_bytes * h as usize);
    for y in 0..h as usize {
        let start = y * stride;
        bgra.extend_from_slice(&data[start..start + row_bytes]);
    }
    Ok((
        ImageFrame {
            width: w,
            height: h,
            bgra,
        },
        format_name,
    ))
}

/// Generates a 96x54 BGRA thumbnail, blending alpha over a subtle dark checkerboard.
pub fn thumbnail_bgra(frame: &ImageFrame) -> Vec<u8> {
    let tw = 96usize;
    let th = 54usize;
    let mut out = Vec::with_capacity(tw * th * 4);
    let sw = frame.width as usize;
    let sh = frame.height as usize;
    for y in 0..th {
        let sy = (y * sh / th).min(sh.saturating_sub(1));
        for x in 0..tw {
            let sx = (x * sw / tw).min(sw.saturating_sub(1));
            let i = (sy * sw + sx) * 4;
            let [sb, sg, sr, sa] = [
                frame.bgra[i],
                frame.bgra[i + 1],
                frame.bgra[i + 2],
                frame.bgra[i + 3],
            ];
            let checker = ((x / 6) + (y / 6)) % 2 == 0;
            let (bg_b, bg_g, bg_r) = if checker {
                (0x30u8, 0x25u8, 0x23u8)
            } else {
                (0x40u8, 0x31u8, 0x2eu8)
            };
            let a = sa as f32 / 255.0;
            let inv = 1.0 - a;
            out.extend_from_slice(&[
                (sb as f32 * a + bg_b as f32 * inv).round() as u8,
                (sg as f32 * a + bg_g as f32 * inv).round() as u8,
                (sr as f32 * a + bg_r as f32 * inv).round() as u8,
                255,
            ]);
        }
    }
    out
}

/// Identity of a source frame for the prefilter cache. `ptr` distinguishes decoded images
/// that reuse a source/frame pair after a relink.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayerKey {
    pub source: u64,
    pub frame: i64,
    pub ptr: usize,
    pub epoch: u64,
}

/// One layer to composite. `key` enables caching of the prefiltered downscale.
#[derive(Clone, Copy)]
pub struct CompositeLayer<'a> {
    pub frame: &'a ImageFrame,
    pub transform: Transform,
    pub key: Option<LayerKey>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    layer: LayerKey,
    sw: u32,
    sh: u32,
    dw: u32,
    dh: u32,
    scale_x: u64,
    scale_y: u64,
}

struct CacheEntry {
    frame: Arc<ImageFrame>,
    used: u64,
}

/// Caches prefiltered downscaled source frames across composites so moving, rotating or
/// fading a layer does not re-filter the full-resolution source every time.
pub struct CompositeCache {
    entries: HashMap<CacheKey, CacheEntry>,
    tick: u64,
}

impl Default for CompositeCache {
    fn default() -> Self {
        Self::new()
    }
}

impl CompositeCache {
    const MAX_ENTRIES: usize = 8;

    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
            tick: 0,
        }
    }

    #[cfg(test)]
    pub fn cached_entries(&self) -> usize {
        self.entries.len()
    }

    fn filtered(
        &mut self,
        src: &ImageFrame,
        key: Option<LayerKey>,
        scale_x: f64,
        scale_y: f64,
        dw: usize,
        dh: usize,
    ) -> Arc<ImageFrame> {
        let Some(layer) = key else {
            return Arc::new(resample_bicubic(src, dw, dh));
        };
        let cache_key = CacheKey {
            layer,
            sw: src.width,
            sh: src.height,
            dw: dw as u32,
            dh: dh as u32,
            scale_x: scale_x.to_bits(),
            scale_y: scale_y.to_bits(),
        };
        self.tick = self.tick.wrapping_add(1);
        if let Some(entry) = self.entries.get_mut(&cache_key) {
            entry.used = self.tick;
            return entry.frame.clone();
        }
        let frame = Arc::new(resample_bicubic(src, dw, dh));
        self.entries.insert(
            cache_key,
            CacheEntry {
                frame: frame.clone(),
                used: self.tick,
            },
        );
        while self.entries.len() > Self::MAX_ENTRIES {
            if let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| *key)
            {
                self.entries.remove(&oldest);
            }
        }
        frame
    }

    /// Composites `layers` in back-to-front order onto an opaque black BGRA canvas.
    pub fn composite(
        &mut self,
        canvas_w: u32,
        canvas_h: u32,
        layers: &[CompositeLayer<'_>],
    ) -> Vec<u8> {
        let cw = canvas_w as usize;
        let ch = canvas_h as usize;
        let mut dst = vec![0u8; cw * ch * 4];
        for px in dst.chunks_exact_mut(4) {
            px[3] = 255;
        }
        let cw_f = canvas_w as f64;
        let ch_f = canvas_h as f64;

        for layer in layers {
            let src = layer.frame;
            let transform = layer.transform;
            if src.width == 0
                || src.height == 0
                || transform.scale_x <= 0.0
                || transform.scale_y <= 0.0
                || transform.opacity <= 0.0
            {
                continue;
            }
            let sw_f = src.width as f64;
            let sh_f = src.height as f64;
            let base = match transform.fit {
                FitMode::Fit => (cw_f / sw_f).min(ch_f / sh_f),
                FitMode::Fill => (cw_f / sw_f).max(ch_f / sh_f),
            };
            let scale_x = base * transform.scale_x;
            let scale_y = base * transform.scale_y;
            if scale_x <= 0.0 || scale_y <= 0.0 {
                continue;
            }

            let cx = cw_f * 0.5 + transform.x;
            let cy = ch_f * 0.5 + transform.y;
            let rad = transform.rotation.to_radians();
            let (sin_r, cos_r) = rad.sin_cos();

            // Compute tight axis-aligned bounding box of the transformed source corners.
            let hw = sw_f * 0.5 * scale_x;
            let hh = sh_f * 0.5 * scale_y;
            let corners = [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)];
            let mut min_x = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for (px, py) in corners {
                let rx = cx + px * cos_r - py * sin_r;
                let ry = cy + px * sin_r + py * cos_r;
                min_x = min_x.min(rx);
                max_x = max_x.max(rx);
                min_y = min_y.min(ry);
                max_y = max_y.max(ry);
            }

            let x0 = (min_x.floor() as isize).clamp(0, cw as isize) as usize;
            let x1 = (max_x.ceil() as isize).clamp(0, cw as isize) as usize;
            let y0 = (min_y.floor() as isize).clamp(0, ch as isize) as usize;
            let y1 = (max_y.ceil() as isize).clamp(0, ch as isize) as usize;
            if x0 >= x1 || y0 >= y1 {
                continue;
            }

            let inv_scale_x = 1.0 / scale_x;
            let inv_scale_y = 1.0 / scale_y;
            let sw = src.width as usize;
            let sh = src.height as usize;
            let half_sw = sw_f * 0.5;
            let half_sh = sh_f * 0.5;
            let opacity = transform.opacity.clamp(0.0, 1.0);

            // Prefilter layers that are shrunk so the bicubic sampler does not alias.
            let filtered = if scale_x < 1.0 || scale_y < 1.0 {
                let dw = if scale_x < 1.0 {
                    ((sw_f * scale_x).ceil() as usize).max(1)
                } else {
                    sw
                };
                let dh = if scale_y < 1.0 {
                    ((sh_f * scale_y).ceil() as usize).max(1)
                } else {
                    sh
                };
                Some(self.filtered(src, layer.key, scale_x, scale_y, dw, dh))
            } else {
                None
            };
            let (pixels, sample_w, sample_h, sample_scale_x, sample_scale_y) =
                if let Some(frame) = &filtered {
                    (
                        frame.bgra.as_slice(),
                        frame.width as usize,
                        frame.height as usize,
                        frame.width as f64 / sw_f,
                        frame.height as f64 / sh_f,
                    )
                } else {
                    (src.bgra.as_slice(), sw, sh, 1.0, 1.0)
                };

            for dy in y0..y1 {
                let ry = (dy as f64 + 0.5) - cy;
                let row_offset = dy * cw;
                for dx in x0..x1 {
                    let rx = (dx as f64 + 0.5) - cx;
                    // Inverse rotate by -rad and scale back to source pixel coordinates.
                    let sx = (rx * cos_r + ry * sin_r) * inv_scale_x + half_sw;
                    let sy = (-rx * sin_r + ry * cos_r) * inv_scale_y + half_sh;
                    if sx < 0.0 || sx >= sw_f || sy < 0.0 || sy >= sh_f {
                        continue;
                    }
                    let [sb, sg, sr, sa] = sample_bicubic(
                        pixels,
                        sample_w,
                        sample_h,
                        sx * sample_scale_x,
                        sy * sample_scale_y,
                    );
                    let alpha = (sa / 255.0) * opacity;
                    if alpha <= 0.0 {
                        continue;
                    }
                    let di = (row_offset + dx) * 4;
                    if alpha >= 0.9999 {
                        dst[di] = sb.round() as u8;
                        dst[di + 1] = sg.round() as u8;
                        dst[di + 2] = sr.round() as u8;
                        dst[di + 3] = 255;
                    } else {
                        let inv = 1.0 - alpha;
                        dst[di] = (sb * alpha + dst[di] as f64 * inv).round() as u8;
                        dst[di + 1] = (sg * alpha + dst[di + 1] as f64 * inv).round() as u8;
                        dst[di + 2] = (sr * alpha + dst[di + 2] as f64 * inv).round() as u8;
                        dst[di + 3] = 255;
                    }
                }
            }
        }
        dst
    }
}

/// Composites `layers` in back-to-front order onto an opaque black BGRA canvas.
/// Shared by both interactive preview and video export.
pub fn composite(canvas_w: u32, canvas_h: u32, layers: &[(&ImageFrame, Transform)]) -> Vec<u8> {
    let inputs: Vec<_> = layers
        .iter()
        .map(|&(frame, transform)| CompositeLayer {
            frame,
            transform,
            key: None,
        })
        .collect();
    CompositeCache::new().composite(canvas_w, canvas_h, &inputs)
}

/// Builds the normalized horizontal/vertical filter taps for a separable bicubic
/// resample. Downscaling widens the cubic kernel footprint to act as a low-pass filter.
fn axis_taps(dst: usize, src: usize) -> Vec<Vec<(u32, f32)>> {
    let scale = dst as f64 / src.max(1) as f64;
    let inv = 1.0 / scale;
    let filter_scale = scale.min(1.0);
    let radius = 2.0 / filter_scale;
    let mut all = Vec::with_capacity(dst);
    for i in 0..dst {
        let center = (i as f64 + 0.5) * inv - 0.5;
        let first = (center - radius).ceil() as isize;
        let last = (center + radius).floor() as isize;
        let mut taps = Vec::new();
        let mut sum = 0.0;
        for j in first..=last {
            let weight = cubic_weight((j as f64 - center) * filter_scale);
            if weight.abs() < 1e-9 {
                continue;
            }
            let idx = j.clamp(0, src as isize - 1) as u32;
            taps.push((idx, weight as f32));
            sum += weight;
        }
        if sum.abs() > 1e-9 {
            let inv_sum = (1.0 / sum) as f32;
            for tap in &mut taps {
                tap.1 *= inv_sum;
            }
        }
        all.push(taps);
    }
    all
}

/// Resamples `src` to `(dw, dh)` with separable bicubic filtering.
fn resample_bicubic(src: &ImageFrame, dw: usize, dh: usize) -> ImageFrame {
    let sw = src.width as usize;
    let sh = src.height as usize;
    let mut temp = vec![0.0f32; dw * sh * 4];
    if dw == sw {
        for (dst, &src) in temp.iter_mut().zip(&src.bgra) {
            *dst = src as f32;
        }
    } else {
        let xtaps = axis_taps(dw, sw);
        for y in 0..sh {
            let src_row = y * sw * 4;
            let dst_row = y * dw * 4;
            for (x, taps) in xtaps.iter().enumerate() {
                let mut acc = [0.0f32; 4];
                for &(sx, weight) in taps {
                    let i = src_row + sx as usize * 4;
                    for c in 0..4 {
                        acc[c] += src.bgra[i + c] as f32 * weight;
                    }
                }
                let o = dst_row + x * 4;
                temp[o..o + 4].copy_from_slice(&acc);
            }
        }
    }
    let mut out = vec![0u8; dw * dh * 4];
    if dh == sh {
        for (dst, src) in out.iter_mut().zip(&temp) {
            *dst = src.round().clamp(0.0, 255.0) as u8;
        }
    } else {
        let ytaps = axis_taps(dh, sh);
        for (y, taps) in ytaps.iter().enumerate() {
            let mut acc = vec![0.0f32; dw * 4];
            for &(sy, weight) in taps {
                let row = sy as usize * dw * 4;
                for x in 0..dw * 4 {
                    acc[x] += temp[row + x] * weight;
                }
            }
            let dst_row = y * dw * 4;
            for x in 0..dw * 4 {
                out[dst_row + x] = acc[x].round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    ImageFrame {
        width: dw as u32,
        height: dh as u32,
        bgra: out,
    }
}

fn cubic_weight(t: f64) -> f64 {
    const A: f64 = -0.5;
    let t = t.abs();
    if t <= 1.0 {
        (A + 2.0) * t * t * t - (A + 3.0) * t * t + 1.0
    } else if t < 2.0 {
        A * t * t * t - 5.0 * A * t * t + 8.0 * A * t - 4.0 * A
    } else {
        0.0
    }
}

#[inline]
fn sample_bicubic(bgra: &[u8], w: usize, h: usize, sx: f64, sy: f64) -> [f64; 4] {
    let fx = sx - 0.5;
    let fy = sy - 0.5;
    let x0 = fx.floor() as isize;
    let y0 = fy.floor() as isize;
    let tx = fx - x0 as f64;
    let ty = fy - y0 as f64;
    let wx = [
        cubic_weight(tx + 1.0),
        cubic_weight(tx),
        cubic_weight(1.0 - tx),
        cubic_weight(2.0 - tx),
    ];
    let wy = [
        cubic_weight(ty + 1.0),
        cubic_weight(ty),
        cubic_weight(1.0 - ty),
        cubic_weight(2.0 - ty),
    ];
    let max_x = (w - 1) as isize;
    let max_y = (h - 1) as isize;
    let xs = [
        (x0 - 1).clamp(0, max_x) as usize,
        x0.clamp(0, max_x) as usize,
        (x0 + 1).clamp(0, max_x) as usize,
        (x0 + 2).clamp(0, max_x) as usize,
    ];
    let ys = [
        (y0 - 1).clamp(0, max_y) as usize,
        y0.clamp(0, max_y) as usize,
        (y0 + 1).clamp(0, max_y) as usize,
        (y0 + 2).clamp(0, max_y) as usize,
    ];
    let mut out = [0.0; 4];
    for (j, &sy_idx) in ys.iter().enumerate() {
        let row = sy_idx * w;
        for (i, &sx_idx) in xs.iter().enumerate() {
            let weight = wx[i] * wy[j];
            let idx = (row + sx_idx) * 4;
            for c in 0..4 {
                out[c] += bgra[idx + c] as f64 * weight;
            }
        }
    }
    for c in &mut out {
        *c = c.clamp(0.0, 255.0);
    }
    out
}

impl ImageFrame {
    pub fn from_rgb(frame: crate::video::Frame<'_>) -> Self {
        let mut bgra = Vec::with_capacity(frame.width * frame.height * 4);
        for pixel in frame.rgb.chunks_exact(3) {
            bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }
        Self {
            width: frame.width as u32,
            height: frame.height as u32,
            bgra,
        }
    }
}
