//! Still image decoding (PNG/JPEG with alpha) and shared multi-layer compositing
//! with lazily cached mipmap downscaling.
use crate::project::Effect;
use ffmpeg_next as ff;
use rune::TextEdit;
use serde_json::json;
use std::{collections::BTreeMap, path::Path, sync::OnceLock};

pub const TRANSFORM_EFFECT: &str = "crocus.transform";
pub const OPACITY_EFFECT: &str = "crocus.opacity";

#[derive(Clone, Debug)]
struct MipLevel {
    width: u32,
    height: u32,
    /// Tightly packed BGRA8 pixels (`width * height * 4` bytes), straight alpha.
    bgra: Vec<u8>,
}

/// Lazily populated mipmap pyramid cache derived from an `ImageFrame`.
#[derive(Default, Debug)]
struct MipCache(OnceLock<Vec<MipLevel>>);

impl Clone for MipCache {
    fn clone(&self) -> Self {
        let cell = OnceLock::new();
        if let Some(levels) = self.0.get() {
            let _ = cell.set(levels.clone());
        }
        Self(cell)
    }
}

impl PartialEq for MipCache {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for MipCache {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageFrame {
    pub width: u32,
    pub height: u32,
    /// Tightly packed BGRA8 pixels (`width * height * 4` bytes), straight alpha.
    pub bgra: Vec<u8>,
    mips: MipCache,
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
    Ok((ImageFrame::new(w, h, bgra), format_name))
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

/// True when the layer maps its pixels one-for-one across the whole canvas at full opacity.
pub fn identity_canvas_transform(
    canvas_w: u32,
    canvas_h: u32,
    src_w: u32,
    src_h: u32,
    transform: Transform,
) -> bool {
    src_w == canvas_w
        && src_h == canvas_h
        && transform.rotation == 0.0
        && transform.x == 0.0
        && transform.y == 0.0
        && transform.opacity >= 1.0
        && transform.scale_x > 0.0
        && transform.scale_y > 0.0
        && (transform.scale_x - 1.0).abs() <= 1e-9
        && (transform.scale_y - 1.0).abs() <= 1e-9
}

pub fn rgb_to_bgra_into(frame: &crate::video::Frame<'_>, dst: &mut Vec<u8>) {
    let pixels = frame.width * frame.height;
    let len = pixels * 4;
    let rgb = &frame.rgb[..pixels * 3];
    dst.clear();
    dst.reserve(len);
    let spare = &mut dst.spare_capacity_mut()[..len];
    for (src, out) in rgb.chunks_exact(3).zip(spare.chunks_exact_mut(4)) {
        out[0].write(src[2]);
        out[1].write(src[1]);
        out[2].write(src[0]);
        out[3].write(255);
    }
    // Every byte in `len` was initialized by the loop above.
    unsafe { dst.set_len(len) };
}

/// Composites `layers` in back-to-front order onto an opaque black BGRA canvas.
/// Shared by both interactive preview and video export.
pub fn composite(canvas_w: u32, canvas_h: u32, layers: &[(&ImageFrame, Transform)]) -> Vec<u8> {
    let mut dst = Vec::new();
    composite_into(canvas_w, canvas_h, layers, &mut dst);
    dst
}

/// Composites into `dst`, reusing its allocation. The output is opaque black where no layer
/// covers the canvas.
pub fn composite_into(
    canvas_w: u32,
    canvas_h: u32,
    layers: &[(&ImageFrame, Transform)],
    dst: &mut Vec<u8>,
) {
    let cw = canvas_w as usize;
    let ch = canvas_h as usize;
    let len = cw * ch * 4;
    if layers.len() == 1 {
        let (src, transform) = layers[0];
        if identity_canvas_transform(canvas_w, canvas_h, src.width, src.height, transform)
            && src.bgra.chunks_exact(4).all(|p| p[3] == 255)
        {
            dst.clear();
            dst.extend_from_slice(&src.bgra);
            return;
        }
    }
    dst.clear();
    dst.resize(len, 0);
    for px in dst.chunks_exact_mut(4) {
        px[3] = 255;
    }
    let cw_f = canvas_w as f64;
    let ch_f = canvas_h as f64;

    for &(src, transform) in layers {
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
        let opacity = transform.opacity.clamp(0.0, 1.0);

        // Pick a mip level whose texels stay within a 2x2 bilinear footprint along the
        // most-minified axis, while preserving the layer's canvas footprint.
        let min_scale = scale_x.min(scale_y);
        let mip_index = if min_scale <= 0.5 {
            (1.0 / min_scale).log2().floor().max(0.0) as usize
        } else {
            0
        };
        let (mip_w, mip_h, mip_bgra) = src.mip_level(mip_index);
        let mw = mip_w as usize;
        let mh = mip_h as usize;
        let mw_f = mip_w as f64;
        let mh_f = mip_h as f64;
        let mip_scale_x = scale_x * sw_f / mw_f;
        let mip_scale_y = scale_y * sh_f / mh_f;

        // Fast path: no rotation, 1:1 mip pixels, and an integer destination offset.
        if (cos_r - 1.0).abs() <= 1e-12
            && sin_r.abs() <= 1e-12
            && (mip_scale_x - 1.0).abs() <= 1e-9
            && (mip_scale_y - 1.0).abs() <= 1e-9
        {
            let off_x = cx - mw_f * 0.5;
            let off_y = cy - mh_f * 0.5;
            let round_x = off_x.round();
            let round_y = off_y.round();
            if (off_x - round_x).abs() <= 1e-9 && (off_y - round_y).abs() <= 1e-9 {
                let opaque =
                    opacity >= 1.0 && mip_bgra.chunks_exact(4).all(|pixel| pixel[3] == 255);
                draw_one_to_one(
                    dst,
                    cw,
                    ch,
                    mip_bgra,
                    mw,
                    mh,
                    round_x as i64,
                    round_y as i64,
                    opacity,
                    opaque,
                );
                continue;
            }
        }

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

        let inv_scale_x = 1.0 / mip_scale_x;
        let inv_scale_y = 1.0 / mip_scale_y;
        let half_sw = mw_f * 0.5;
        let half_sh = mh_f * 0.5;
        let step_x = (cos_r * inv_scale_x * FIXED_ONE as f64).round() as i64;
        let step_y = (-sin_r * inv_scale_y * FIXED_ONE as f64).round() as i64;
        let sw_limit = (mw as i64) << FIXED_SHIFT;
        let sh_limit = (mh as i64) << FIXED_SHIFT;
        let opaque = opacity >= 1.0 && mip_bgra.chunks_exact(4).all(|pixel| pixel[3] == 255);
        let opacity_q = (opacity * 256.0).round() as u32;

        if opacity >= 1.0 && opaque {
            for dy in y0..y1 {
                let ry = (dy as f64 + 0.5) - cy;
                let rx0 = (x0 as f64 + 0.5) - cx;
                let mut sx = (((rx0 * cos_r + ry * sin_r) * inv_scale_x + half_sw)
                    * FIXED_ONE as f64)
                    .round() as i64;
                let mut sy = (((-rx0 * sin_r + ry * cos_r) * inv_scale_y + half_sh)
                    * FIXED_ONE as f64)
                    .round() as i64;
                let row_offset = dy * cw;
                for dx in x0..x1 {
                    if sx >= 0 && sx < sw_limit && sy >= 0 && sy < sh_limit {
                        let [sb, sg, sr, _] = sample_bilinear::<true>(mip_bgra, mw, mh, sx, sy);
                        let di = (row_offset + dx) * 4;
                        dst[di] = sb;
                        dst[di + 1] = sg;
                        dst[di + 2] = sr;
                        dst[di + 3] = 255;
                    }
                    sx += step_x;
                    sy += step_y;
                }
            }
        } else {
            for dy in y0..y1 {
                let ry = (dy as f64 + 0.5) - cy;
                let rx0 = (x0 as f64 + 0.5) - cx;
                let mut sx = (((rx0 * cos_r + ry * sin_r) * inv_scale_x + half_sw)
                    * FIXED_ONE as f64)
                    .round() as i64;
                let mut sy = (((-rx0 * sin_r + ry * cos_r) * inv_scale_y + half_sh)
                    * FIXED_ONE as f64)
                    .round() as i64;
                let row_offset = dy * cw;
                for dx in x0..x1 {
                    if sx >= 0 && sx < sw_limit && sy >= 0 && sy < sh_limit {
                        let [sb, sg, sr, sa] = sample_bilinear::<false>(mip_bgra, mw, mh, sx, sy);
                        let aw = ((sa as u32 * opacity_q + 127) / 255).min(256);
                        if aw > 0 {
                            let di = (row_offset + dx) * 4;
                            if aw >= 256 {
                                dst[di] = sb;
                                dst[di + 1] = sg;
                                dst[di + 2] = sr;
                                dst[di + 3] = 255;
                            } else {
                                blend_pixel(&mut dst[di..di + 4], [sb, sg, sr], aw);
                            }
                        }
                    }
                    sx += step_x;
                    sy += step_y;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_one_to_one(
    dst: &mut [u8],
    cw: usize,
    ch: usize,
    src_bgra: &[u8],
    sw: usize,
    sh: usize,
    off_x: i64,
    off_y: i64,
    opacity: f64,
    opaque: bool,
) {
    let x0 = off_x.clamp(0, cw as i64) as usize;
    let x1 = (off_x + sw as i64).clamp(x0 as i64, cw as i64) as usize;
    let y0 = off_y.clamp(0, ch as i64) as usize;
    let y1 = (off_y + sh as i64).clamp(y0 as i64, ch as i64) as usize;
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let src_x = (x0 as i64 - off_x) as usize;
    let row_bytes = (x1 - x0) * 4;
    let opacity_q = (opacity * 256.0).round() as u32;
    for dy in y0..y1 {
        let sy = (dy as i64 - off_y) as usize;
        let sp = (sy * sw + src_x) * 4;
        let dp = (dy * cw + x0) * 4;
        if opaque {
            dst[dp..dp + row_bytes].copy_from_slice(&src_bgra[sp..sp + row_bytes]);
        } else {
            let src_row = &src_bgra[sp..sp + row_bytes];
            let dst_row = &mut dst[dp..dp + row_bytes];
            for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                let aw = ((s[3] as u32 * opacity_q + 127) / 255).min(256);
                if aw == 0 {
                    continue;
                }
                if aw >= 256 {
                    d.copy_from_slice(s);
                    d[3] = 255;
                } else {
                    blend_pixel(d, [s[0], s[1], s[2]], aw);
                }
            }
        }
    }
}

#[inline(always)]
fn blend_pixel(dst: &mut [u8], src: [u8; 3], alpha_256: u32) {
    let inv = 256 - alpha_256;
    dst[0] = ((src[0] as u32 * alpha_256 + dst[0] as u32 * inv + 128) >> 8) as u8;
    dst[1] = ((src[1] as u32 * alpha_256 + dst[1] as u32 * inv + 128) >> 8) as u8;
    dst[2] = ((src[2] as u32 * alpha_256 + dst[2] as u32 * inv + 128) >> 8) as u8;
    dst[3] = 255;
}

const FIXED_SHIFT: i32 = 16;
const FIXED_ONE: i64 = 1 << FIXED_SHIFT;
const FIXED_HALF: i64 = 1 << (FIXED_SHIFT - 1);

#[inline(always)]
fn sample_bilinear<const OPAQUE: bool>(
    bgra: &[u8],
    w: usize,
    h: usize,
    sx: i64,
    sy: i64,
) -> [u8; 4] {
    let fx = (sx - FIXED_HALF).clamp(0, ((w - 1) as i64) << FIXED_SHIFT);
    let fy = (sy - FIXED_HALF).clamp(0, ((h - 1) as i64) << FIXED_SHIFT);
    let x0 = (fx >> FIXED_SHIFT) as usize;
    let y0 = (fy >> FIXED_SHIFT) as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let tx = (((fx & (FIXED_ONE - 1)) as u32) * 256 + 0x8000) >> FIXED_SHIFT;
    let ty = (((fy & (FIXED_ONE - 1)) as u32) * 256 + 0x8000) >> FIXED_SHIFT;

    let i00 = (y0 * w + x0) * 4;
    let i10 = (y0 * w + x1) * 4;
    let i01 = (y1 * w + x0) * 4;
    let i11 = (y1 * w + x1) * 4;

    let channel = |c: usize| -> u8 {
        let wx = 256 - tx;
        let wy = 256 - ty;
        let top = bgra[i00 + c] as u32 * wx + bgra[i10 + c] as u32 * tx;
        let bottom = bgra[i01 + c] as u32 * wx + bgra[i11 + c] as u32 * tx;
        ((top * wy + bottom * ty + 0x8000) >> 16) as u8
    };
    let b = channel(0);
    let g = channel(1);
    let r = channel(2);
    let a = if OPAQUE { 255 } else { channel(3) };
    [b, g, r, a]
}

/// Returns up to three `(index, weight)` taps and their total weight for exact box
/// downsampling from `src_len` to `dst_len = (src_len / 2).max(1)`.
#[inline(always)]
fn mip_taps(dst_i: usize, src_len: usize, dst_len: usize) -> ([(usize, u64); 3], usize, u64) {
    if src_len == 1 {
        ([(0, 1), (0, 0), (0, 0)], 1, 1)
    } else if src_len % 2 == 0 {
        let base = dst_i * 2;
        ([(base, 1), (base + 1, 1), (0, 0)], 2, 2)
    } else {
        // Odd length `2 * dst_len + 1`: distribute the extra texel uniformly across output bins.
        let base = dst_i * 2;
        let w0 = (dst_len - dst_i) as u64;
        let w1 = dst_len as u64;
        let w2 = (dst_i + 1) as u64;
        (
            [(base, w0), (base + 1, w1), (base + 2, w2)],
            3,
            src_len as u64,
        )
    }
}

fn downsample_level(
    src: &[u8],
    sw: usize,
    sh: usize,
    nw: usize,
    nh: usize,
    opaque: bool,
) -> Vec<u8> {
    let mut out = vec![0u8; nw * nh * 4];
    if sw % 2 == 0 && sh % 2 == 0 {
        for oy in 0..nh {
            let row0 = &src[oy * 2 * sw * 4..];
            let row1 = &src[(oy * 2 + 1) * sw * 4..];
            let dst_row = &mut out[oy * nw * 4..(oy + 1) * nw * 4];
            if opaque {
                for ox in 0..nw {
                    let s0 = ox * 8;
                    let d = ox * 4;
                    for c in 0..3 {
                        let sum = row0[s0 + c] as u32
                            + row0[s0 + 4 + c] as u32
                            + row1[s0 + c] as u32
                            + row1[s0 + 4 + c] as u32;
                        dst_row[d + c] = ((sum + 2) >> 2) as u8;
                    }
                    dst_row[d + 3] = 255;
                }
            } else {
                // Weight straight-alpha RGB by alpha to avoid dark fringes around transparent edges.
                for ox in 0..nw {
                    let s0 = ox * 8;
                    let p00 = &row0[s0..s0 + 4];
                    let p10 = &row0[s0 + 4..s0 + 8];
                    let p01 = &row1[s0..s0 + 4];
                    let p11 = &row1[s0 + 4..s0 + 8];
                    let a00 = p00[3] as u32;
                    let a10 = p10[3] as u32;
                    let a01 = p01[3] as u32;
                    let a11 = p11[3] as u32;
                    let sum_a = a00 + a10 + a01 + a11;
                    let d = ox * 4;
                    if sum_a > 0 {
                        let half_a = sum_a / 2;
                        for c in 0..3 {
                            let sum_c = p00[c] as u32 * a00
                                + p10[c] as u32 * a10
                                + p01[c] as u32 * a01
                                + p11[c] as u32 * a11;
                            dst_row[d + c] = ((sum_c + half_a) / sum_a) as u8;
                        }
                        dst_row[d + 3] = ((sum_a + 2) >> 2) as u8;
                    }
                }
            }
        }
        return out;
    }

    // General box filter for odd or single-pixel dimensions using u64 to prevent overflow.
    for oy in 0..nh {
        let (ytaps, ycount, ysum) = mip_taps(oy, sh, nh);
        let dst_row = &mut out[oy * nw * 4..(oy + 1) * nw * 4];
        for ox in 0..nw {
            let (xtaps, xcount, xsum) = mip_taps(ox, sw, nw);
            let total_w = xsum * ysum;
            let half_w = total_w / 2;
            let d = ox * 4;
            if opaque {
                let mut sum = [0u64; 3];
                for &(sy, wy) in &ytaps[..ycount] {
                    let row = &src[sy * sw * 4..];
                    for &(sx, wx) in &xtaps[..xcount] {
                        let w = wx * wy;
                        let i = sx * 4;
                        sum[0] += row[i] as u64 * w;
                        sum[1] += row[i + 1] as u64 * w;
                        sum[2] += row[i + 2] as u64 * w;
                    }
                }
                dst_row[d] = ((sum[0] + half_w) / total_w) as u8;
                dst_row[d + 1] = ((sum[1] + half_w) / total_w) as u8;
                dst_row[d + 2] = ((sum[2] + half_w) / total_w) as u8;
                dst_row[d + 3] = 255;
            } else {
                let mut sum = [0u64; 3];
                let mut sum_a = 0u64;
                for &(sy, wy) in &ytaps[..ycount] {
                    let row = &src[sy * sw * 4..];
                    for &(sx, wx) in &xtaps[..xcount] {
                        let i = sx * 4;
                        let wa = wx * wy * row[i + 3] as u64;
                        sum[0] += row[i] as u64 * wa;
                        sum[1] += row[i + 1] as u64 * wa;
                        sum[2] += row[i + 2] as u64 * wa;
                        sum_a += wa;
                    }
                }
                if sum_a > 0 {
                    let half_a = sum_a / 2;
                    dst_row[d] = ((sum[0] + half_a) / sum_a) as u8;
                    dst_row[d + 1] = ((sum[1] + half_a) / sum_a) as u8;
                    dst_row[d + 2] = ((sum[2] + half_a) / sum_a) as u8;
                    dst_row[d + 3] = ((sum_a + half_w) / total_w) as u8;
                }
            }
        }
    }
    out
}

fn build_mip_chain(base_bgra: &[u8], base_w: u32, base_h: u32) -> Vec<MipLevel> {
    let mut levels = Vec::new();
    let mut w = base_w as usize;
    let mut h = base_h as usize;
    if w == 0 || h == 0 || (w == 1 && h == 1) {
        return levels;
    }
    let opaque = base_bgra.chunks_exact(4).all(|p| p[3] == 255);
    while w > 1 || h > 1 {
        let nw = (w / 2).max(1);
        let nh = (h / 2).max(1);
        let prev = levels
            .last()
            .map(|lvl: &MipLevel| lvl.bgra.as_slice())
            .unwrap_or(base_bgra);
        let bgra = downsample_level(prev, w, h, nw, nh, opaque);
        levels.push(MipLevel {
            width: nw as u32,
            height: nh as u32,
            bgra,
        });
        w = nw;
        h = nh;
    }
    levels
}

impl ImageFrame {
    pub fn new(width: u32, height: u32, bgra: Vec<u8>) -> Self {
        Self {
            width,
            height,
            bgra,
            mips: MipCache::default(),
        }
    }

    pub fn from_rgb(frame: crate::video::Frame<'_>) -> Self {
        let width = frame.width as u32;
        let height = frame.height as u32;
        let mut bgra = Vec::new();
        rgb_to_bgra_into(&frame, &mut bgra);
        Self::new(width, height, bgra)
    }

    /// Returns mip `level` (`0` is the base frame, clamped to the smallest generated level).
    fn mip_level(&self, level: usize) -> (u32, u32, &[u8]) {
        if level == 0 || (self.width <= 1 && self.height <= 1) {
            return (self.width, self.height, &self.bgra);
        }
        let levels = self
            .mips
            .0
            .get_or_init(|| build_mip_chain(&self.bgra, self.width, self.height));
        if levels.is_empty() {
            return (self.width, self.height, &self.bgra);
        }
        let mip = &levels[(level - 1).min(levels.len() - 1)];
        (mip.width, mip.height, &mip.bgra)
    }

    #[cfg(test)]
    pub(crate) fn mip_count(&self) -> Option<usize> {
        self.mips.0.get().map(Vec::len)
    }
}
