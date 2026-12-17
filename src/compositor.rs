//! Still image decoding (PNG/JPEG with alpha) and shared multi-layer GPU compositing
//! built on Rune's `wgpu` backend using a ping-pong offscreen canvas.
use crate::project::Effect;
use ffmpeg_next as ff;
use rune::{
    render::{EffectSite, Gpu},
    wgpu, TextEdit,
};
use serde_json::json;
#[cfg(test)]
use std::sync::{Mutex, OnceLock};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    num::NonZeroU64,
    path::Path,
    sync::mpsc,
};

pub const TRANSFORM_EFFECT: &str = "crocus.transform";
pub const OPACITY_EFFECT: &str = "crocus.opacity";
pub const BLEND_EFFECT: &str = "crocus.blend";
pub const MASK_EFFECT: &str = "crocus.mask";
/// `El::effect` slot tag used for the main composite preview viewport.
pub const VIEWPORT_EFFECT_MARK: u32 = 1;
pub const PSD_EFFECT_MARK: u32 = 2;

const CANVAS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Add,
    Darken,
    Lighten,
    Difference,
    SoftLight,
}

impl BlendMode {
    pub const ALL: &'static [Self] = &[
        Self::Normal,
        Self::Multiply,
        Self::Screen,
        Self::Overlay,
        Self::Add,
        Self::Darken,
        Self::Lighten,
        Self::Difference,
        Self::SoftLight,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Multiply => "multiply",
            Self::Screen => "screen",
            Self::Overlay => "overlay",
            Self::Add => "add",
            Self::Darken => "darken",
            Self::Lighten => "lighten",
            Self::Difference => "difference",
            Self::SoftLight => "softLight",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Multiply => "Multiply",
            Self::Screen => "Screen",
            Self::Overlay => "Overlay",
            Self::Add => "Add",
            Self::Darken => "Darken",
            Self::Lighten => "Lighten",
            Self::Difference => "Difference",
            Self::SoftLight => "Soft Light",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "normal" => Some(Self::Normal),
            "multiply" => Some(Self::Multiply),
            "screen" => Some(Self::Screen),
            "overlay" => Some(Self::Overlay),
            "add" => Some(Self::Add),
            "darken" => Some(Self::Darken),
            "lighten" => Some(Self::Lighten),
            "difference" => Some(Self::Difference),
            "softLight" => Some(Self::SoftLight),
            _ => None,
        }
    }

    pub fn as_u32(self) -> u32 {
        match self {
            Self::Normal => 0,
            Self::Multiply => 1,
            Self::Screen => 2,
            Self::Overlay => 3,
            Self::Add => 4,
            Self::Darken => 5,
            Self::Lighten => 6,
            Self::Difference => 7,
            Self::SoftLight => 8,
        }
    }

    pub fn step(self, delta: isize) -> Self {
        let idx = Self::ALL.iter().position(|&m| m == self).unwrap_or(0) as isize;
        let len = Self::ALL.len() as isize;
        Self::ALL[((idx + delta).rem_euclid(len)) as usize]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MaskShape {
    #[default]
    None,
    Rectangle,
    Ellipse,
}

impl MaskShape {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Rectangle => "rectangle",
            Self::Ellipse => "ellipse",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "none" => Some(Self::None),
            "rectangle" => Some(Self::Rectangle),
            "ellipse" => Some(Self::Ellipse),
            _ => None,
        }
    }

    pub fn as_u32(self) -> u32 {
        match self {
            Self::None => 0,
            Self::Rectangle => 1,
            Self::Ellipse => 2,
        }
    }
}

/// Optional geometric mask evaluated in canvas pixel space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mask {
    pub shape: MaskShape,
    /// Offset from canvas center in canvas pixels.
    pub x: f64,
    pub y: f64,
    /// Width and height as fractions of the canvas size (`0.0..=2.0`).
    pub width: f64,
    pub height: f64,
    /// Clockwise rotation in degrees.
    pub rotation: f64,
    /// Soft edge feather in canvas pixels (`>= 0.0`).
    pub feather: f64,
    /// Keeps pixels outside the shape when true.
    pub invert: bool,
}

impl Default for Mask {
    fn default() -> Self {
        Self {
            shape: MaskShape::None,
            x: 0.0,
            y: 0.0,
            width: 0.5,
            height: 0.5,
            rotation: 0.0,
            feather: 0.0,
            invert: false,
        }
    }
}

impl Mask {
    pub fn is_active(self) -> bool {
        self.shape != MaskShape::None
    }

    pub fn scaled_for_canvas(mut self, ratio: f64) -> Self {
        self.x *= ratio;
        self.y *= ratio;
        self.feather *= ratio;
        self
    }
}

/// Enabled object effects for one compositing pass.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct LayerStyle {
    pub visual: crate::visual::Visual,
    pub blend: BlendMode,
    /// Clips this layer to the alpha of the nearest unclipped layer below it.
    pub clip_to_below: bool,
    pub mask: Mask,
}

impl LayerStyle {
    pub fn is_default(&self) -> bool {
        self.visual == Default::default()
            && self.blend == BlendMode::Normal
            && !self.clip_to_below
            && !self.mask.is_active()
    }

    pub fn scaled_for_canvas(mut self, ratio: f64) -> Self {
        self.mask = self.mask.scaled_for_canvas(ratio);
        self
    }

    pub fn from_effects(effects: &[Effect]) -> Self {
        let mut s = Self::default();
        for effect in effects.iter().filter(|e| e.enabled) {
            match effect.kind.as_str() {
                BLEND_EFFECT => {
                    if let Some(m) = effect
                        .params
                        .get("mode")
                        .and_then(|v| v.as_str())
                        .and_then(BlendMode::parse)
                    {
                        s.blend = m;
                    }
                    if let Some(c) = effect.params.get("clipToBelow").and_then(|v| v.as_bool()) {
                        s.clip_to_below = c;
                    }
                }
                MASK_EFFECT => {
                    if let Some(sh) = effect
                        .params
                        .get("shape")
                        .and_then(|v| v.as_str())
                        .and_then(MaskShape::parse)
                    {
                        s.mask.shape = sh;
                    }
                    if let Some(v) = effect.params.get("x").and_then(|v| v.as_f64()) {
                        s.mask.x = v;
                    }
                    if let Some(v) = effect.params.get("y").and_then(|v| v.as_f64()) {
                        s.mask.y = v;
                    }
                    if let Some(v) = effect.params.get("width").and_then(|v| v.as_f64()) {
                        s.mask.width = v.clamp(0.01, 2.0);
                    }
                    if let Some(v) = effect.params.get("height").and_then(|v| v.as_f64()) {
                        s.mask.height = v.clamp(0.01, 2.0);
                    }
                    if let Some(v) = effect.params.get("rotation").and_then(|v| v.as_f64()) {
                        s.mask.rotation = v;
                    }
                    if let Some(v) = effect.params.get("feather").and_then(|v| v.as_f64()) {
                        s.mask.feather = v.max(0.0);
                    }
                    if let Some(v) = effect.params.get("invert").and_then(|v| v.as_bool()) {
                        s.mask.invert = v;
                    }
                }
                _ => s.visual.apply(effect),
            }
        }
        s
    }

    pub fn write_to_effects(&self, effects: &mut Vec<Effect>) {
        if self.blend == BlendMode::Normal && !self.clip_to_below {
            effects.retain(|e| e.kind != BLEND_EFFECT);
        } else {
            let mut params = BTreeMap::new();
            params.insert("mode".into(), json!(self.blend.as_str()));
            if self.clip_to_below {
                params.insert("clipToBelow".into(), json!(true));
            }
            if let Some(existing) = effects.iter_mut().find(|e| e.kind == BLEND_EFFECT) {
                existing.enabled = true;
                existing.params = params;
            } else {
                effects.push(Effect {
                    cube: None,
                    id: "blend".into(),
                    kind: BLEND_EFFECT.into(),
                    enabled: true,
                    params,
                });
            }
        }

        if !self.mask.is_active() {
            effects.retain(|e| e.kind != MASK_EFFECT);
        } else {
            let mut params = BTreeMap::new();
            params.insert("shape".into(), json!(self.mask.shape.as_str()));
            params.insert("x".into(), json!(self.mask.x));
            params.insert("y".into(), json!(self.mask.y));
            params.insert("width".into(), json!(self.mask.width));
            params.insert("height".into(), json!(self.mask.height));
            params.insert("rotation".into(), json!(self.mask.rotation));
            params.insert("feather".into(), json!(self.mask.feather));
            if self.mask.invert {
                params.insert("invert".into(), json!(true));
            }
            if let Some(existing) = effects.iter_mut().find(|e| e.kind == MASK_EFFECT) {
                existing.enabled = true;
                existing.params = params;
            } else {
                effects.push(Effect {
                    cube: None,
                    id: "mask".into(),
                    kind: MASK_EFFECT.into(),
                    enabled: true,
                    params,
                });
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageFrame {
    pub width: u32,
    pub height: u32,
    /// Tightly packed BGRA8 pixels (`width * height * 4` bytes), straight alpha.
    pub bgra: Vec<u8>,
}

/// Pixel source for a [`LayerInput`].
#[derive(Clone, Copy)]
pub enum LayerSource<'a> {
    Frame {
        /// Optional `(source_id, frame_generation)` key for reusing uploaded GPU textures and mipmaps.
        key: Option<(u64, u64)>,
        frame: &'a ImageFrame,
    },
    /// Pre-flattened texture previously populated via [`GpuCompositor::prepare_composite_source`].
    Cached { slot: u64, width: u32, height: u32 },
}

/// Input layer submitted to [`GpuCompositor::render`] in back-to-front order.
#[derive(Clone)]
pub struct LayerInput<'a> {
    pub source: LayerSource<'a>,
    pub transform: Transform,
    pub style: LayerStyle,
}

impl<'a> LayerInput<'a> {
    pub fn from_frame(
        key: Option<(u64, u64)>,
        frame: &'a ImageFrame,
        transform: Transform,
        style: LayerStyle,
    ) -> Self {
        Self {
            source: LayerSource::Frame { key, frame },
            transform,
            style,
        }
    }

    pub fn from_cached(
        slot: u64,
        width: u32,
        height: u32,
        transform: Transform,
        style: LayerStyle,
    ) -> Self {
        Self {
            source: LayerSource::Cached {
                slot,
                width,
                height,
            },
            transform,
            style,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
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

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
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
                cube: None,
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

/// Computes the centered, aspect-ratio-preserving rectangle `(ox, oy, fw, fh)` for fitting
/// `sw x sh` inside `tw x th`.
pub fn fit_thumbnail_rect(
    sw: usize,
    sh: usize,
    tw: usize,
    th: usize,
) -> (usize, usize, usize, usize) {
    if sw == 0 || sh == 0 || tw == 0 || th == 0 {
        return (0, 0, 0, 0);
    }
    let (fw, fh) = if sw * th >= sh * tw {
        let fh = (sh * tw + sw / 2) / sw;
        (tw, fh.clamp(1, th))
    } else {
        let fw = (sw * th + sh / 2) / sh;
        (fw.clamp(1, tw), th)
    };
    ((tw - fw) / 2, (th - fh) / 2, fw, fh)
}

/// Generates a 96x54 BGRA thumbnail preserving aspect ratio with dark letterboxing and
/// blending alpha over a subtle dark checkerboard inside the fitted image bounds.
pub fn thumbnail_bgra(frame: &ImageFrame) -> Vec<u8> {
    thumbnail(frame, 96, 54, false)
}

pub fn layer_thumbnail(frame: &ImageFrame) -> Vec<u8> {
    thumbnail(frame, 64, 64, true)
}

fn thumbnail(frame: &ImageFrame, tw: usize, th: usize, layer: bool) -> Vec<u8> {
    let pad = [0x19u8, 0x11u8, 0x10u8, 0xffu8]; // Matches `Color::srgb(0x101119)` in the bin UI.
    let mut out = Vec::with_capacity(tw * th * 4);
    let sw = frame.width as usize;
    let sh = frame.height as usize;
    let (ox, oy, fw, fh) = fit_thumbnail_rect(sw, sh, tw, th);
    if !layer && (fw == 0 || fh == 0) {
        for _ in 0..tw * th {
            out.extend_from_slice(&pad);
        }
        return out;
    }
    for y in 0..th {
        for x in 0..tw {
            if x < ox || x >= ox + fw || y < oy || y >= oy + fh {
                if layer {
                    let c = if (x / 8 + y / 8) % 2 == 0 { 124 } else { 88 };
                    out.extend_from_slice(&[c, c, c, 255]);
                } else {
                    out.extend_from_slice(&pad);
                }
                continue;
            }
            let lx = x - ox;
            let ly = y - oy;
            // Average up to 4x4 stratified samples across the source footprint to avoid aliasing.
            let x0 = lx * sw / fw;
            let x1 = ((lx + 1) * sw / fw).max(x0 + 1).min(sw);
            let y0 = ly * sh / fh;
            let y1 = ((ly + 1) * sh / fh).max(y0 + 1).min(sh);
            let nx = (x1 - x0).min(4);
            let ny = (y1 - y0).min(4);
            let mut sum_b = 0.0f32;
            let mut sum_g = 0.0f32;
            let mut sum_r = 0.0f32;
            let mut sum_a = 0.0f32;
            for sy_i in 0..ny {
                let sy = y0 + (sy_i * 2 + 1) * (y1 - y0) / (2 * ny);
                for sx_i in 0..nx {
                    let sx = x0 + (sx_i * 2 + 1) * (x1 - x0) / (2 * nx);
                    let i = (sy * sw + sx) * 4;
                    let a = frame.bgra[i + 3] as f32 / 255.0;
                    sum_b += frame.bgra[i] as f32 * a;
                    sum_g += frame.bgra[i + 1] as f32 * a;
                    sum_r += frame.bgra[i + 2] as f32 * a;
                    sum_a += a;
                }
            }
            let count = (nx * ny) as f32;
            let a = sum_a / count;
            let inv = 1.0 - a;
            let checker = ((lx / 6) + (ly / 6)) % 2 == 0;
            let (bg_b, bg_g, bg_r) = if layer {
                let c = if (x / 8 + y / 8) % 2 == 0 { 124 } else { 88 };
                (c, c, c)
            } else if checker {
                (0x30u8, 0x25u8, 0x23u8)
            } else {
                (0x40u8, 0x31u8, 0x2eu8)
            };
            out.extend_from_slice(&[
                (sum_b / count + bg_b as f32 * inv)
                    .round()
                    .clamp(0.0, 255.0) as u8,
                (sum_g / count + bg_g as f32 * inv)
                    .round()
                    .clamp(0.0, 255.0) as u8,
                (sum_r / count + bg_r as f32 * inv)
                    .round()
                    .clamp(0.0, 255.0) as u8,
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

const COMPOSITOR_WGSL: &str = r#"
struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_fullscreen(@builtin(vertex_index) idx: u32) -> VsOut {
    let p = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    )[idx];
    return VsOut(vec4<f32>(p, 0.0, 1.0), vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5));
}

struct MipParams {
    src_size: vec2<u32>,
    dst_size: vec2<u32>,
}

@group(0) @binding(0) var mip_src: texture_2d<f32>;
@group(1) @binding(0) var<uniform> mip_u: MipParams;

// Returns up to three (index, normalized_weight) taps for exact box downsampling
// from src_len to dst_len = max(src_len / 2, 1).
fn axis_taps(dst_i: u32, src_len: u32, dst_len: u32) -> mat3x2<f32> {
    if src_len == 1u {
        return mat3x2<f32>(vec2<f32>(0.0, 1.0), vec2<f32>(0.0, 0.0), vec2<f32>(0.0, 0.0));
    } else if (src_len & 1u) == 0u {
        let b = f32(dst_i * 2u);
        return mat3x2<f32>(vec2<f32>(b, 0.5), vec2<f32>(b + 1.0, 0.5), vec2<f32>(0.0, 0.0));
    } else {
        let b = f32(dst_i * 2u);
        let inv = 1.0 / f32(src_len);
        let w0 = f32(dst_len - dst_i) * inv;
        let w1 = f32(dst_len) * inv;
        let w2 = f32(dst_i + 1u) * inv;
        return mat3x2<f32>(vec2<f32>(b, w0), vec2<f32>(b + 1.0, w1), vec2<f32>(b + 2.0, w2));
    }
}

@fragment
fn fs_mip(in: VsOut) -> @location(0) vec4<f32> {
    let ox = u32(in.pos.x);
    let oy = u32(in.pos.y);
    let xt = axis_taps(ox, mip_u.src_size.x, mip_u.dst_size.x);
    let yt = axis_taps(oy, mip_u.src_size.y, mip_u.dst_size.y);
    var sum_rgb = vec3<f32>(0.0);
    var sum_a = 0.0;
    var sum_w = 0.0;
    for (var iy = 0; iy < 3; iy = iy + 1) {
        let wy = yt[iy].y;
        if wy <= 0.0 {
            continue;
        }
        let sy = i32(yt[iy].x);
        for (var ix = 0; ix < 3; ix = ix + 1) {
            let wx = xt[ix].y;
            if wx <= 0.0 {
                continue;
            }
            let sx = i32(xt[ix].x);
            let w = wx * wy;
            let c = textureLoad(mip_src, vec2<i32>(sx, sy), 0);
            // Weight straight-alpha RGB by alpha to avoid dark fringes around transparent edges.
            let wa = w * c.a;
            sum_rgb += c.rgb * wa;
            sum_a += wa;
            sum_w += w;
        }
    }
    if sum_a > 0.0 {
        return vec4<f32>(sum_rgb / sum_a, sum_a / sum_w);
    }
    return vec4<f32>(0.0);
}

struct LayerParams {
    center: vec2<f32>,
    inv_extent: vec2<f32>,
    rot: vec2<f32>,
    opacity: f32,
    lod: f32,
    blend_mode: u32,
    mask_shape: u32,
    mask_invert: u32,
    use_clip: u32,
    mask_center: vec2<f32>,
    mask_half: vec2<f32>,
    mask_rot: vec2<f32>,
    mask_feather: f32,
    _pad: f32,
    color: vec4<f32>,
    warp: vec4<f32>,
    center_mix: vec4<f32>,
    grade: vec4<f32>,
}

@group(0) @binding(0) var dst_tex: texture_2d<f32>;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_smp: sampler;
@group(0) @binding(3) var clip_tex: texture_2d<f32>;
@group(0) @binding(4) var look_tex: texture_3d<f32>;
@group(1) @binding(0) var<uniform> layer_u: LayerParams;

fn eval_mask(pos: vec2<f32>) -> f32 {
    if layer_u.mask_shape == 0u {
        return 1.0;
    }
    let md = pos - layer_u.mask_center;
    let p = vec2<f32>(
        md.x * layer_u.mask_rot.x + md.y * layer_u.mask_rot.y,
        -md.x * layer_u.mask_rot.y + md.y * layer_u.mask_rot.x,
    );
    let half_size = max(layer_u.mask_half, vec2<f32>(0.5));
    var sd = 0.0;
    if layer_u.mask_shape == 1u {
        let q = abs(p) - half_size;
        sd = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0);
    } else {
        let k0 = length(p / half_size);
        let k1 = length(p / (half_size * half_size));
        sd = select(-min(half_size.x, half_size.y), k0 * (k0 - 1.0) / max(k1, 1e-6), k1 > 1e-6);
    }
    let f = max(layer_u.mask_feather, 0.0);
    let half_f = max(f * 0.5, 0.5);
    var cov = 1.0 - smoothstep(-half_f, half_f, sd);
    if layer_u.mask_invert != 0u {
        cov = 1.0 - cov;
    }
    return cov;
}

fn soft_light_ch(b: f32, s: f32) -> f32 {
    if s <= 0.5 {
        return b - (1.0 - 2.0 * s) * b * (1.0 - b);
    }
    let d = select(sqrt(b), ((16.0 * b - 12.0) * b + 4.0) * b, b <= 0.25);
    return b + (2.0 * s - 1.0) * (d - b);
}

fn apply_blend(b: vec3<f32>, s: vec3<f32>, mode: u32) -> vec3<f32> {
    switch mode {
        case 1u: { return b * s; }
        case 2u: { return b + s - b * s; }
        case 3u: {
            return select(
                vec3<f32>(1.0) - 2.0 * (vec3<f32>(1.0) - b) * (vec3<f32>(1.0) - s),
                2.0 * b * s,
                b < vec3<f32>(0.5),
            );
        }
        case 4u: { return min(b + s, vec3<f32>(1.0)); }
        case 5u: { return min(b, s); }
        case 6u: { return max(b, s); }
        case 7u: { return abs(b - s); }
        case 8u: {
            return vec3<f32>(
                soft_light_ch(b.r, s.r),
                soft_light_ch(b.g, s.g),
                soft_light_ch(b.b, s.b),
            );
        }
        default: { return s; }
    }
}

fn apply_color(rgb:vec3<f32>)->vec3<f32>{
    if layer_u.grade.y==0.0 {return rgb;}
    // Rotate around the neutral axis, then adjust saturation around luma.
    let axis=vec3<f32>(0.577350269);
    let c=layer_u.color;
    let rotated=rgb*c.y+cross(axis,rgb)*c.x+axis*dot(axis,rgb)*(1.0-c.y);
    let luma=dot(rotated,vec3<f32>(0.2126,0.7152,0.0722));
    let saturated=mix(vec3<f32>(luma),rotated,layer_u.grade.x);
    return clamp((saturated-0.5)*c.w+0.5+c.z,vec3<f32>(0.),vec3<f32>(1.));
}

fn apply_lut(rgb:vec3<f32>)->vec3<f32>{
    if layer_u.center_mix.z==0.0 {return rgb;}
    let size=f32(textureDimensions(look_tex).x);
    let uvw=(rgb*(size-1.0)+0.5)/size;
    return mix(rgb,textureSampleLevel(look_tex,src_smp,uvw,0.).rgb,layer_u.center_mix.z);
}

fn deform(uv:vec2<f32>)->vec2<f32>{
    let w=layer_u.warp;
    if w.x==0.0 && w.y==0.0 {return uv;}
    let center=layer_u.center_mix.xy;
    let scale=vec2<f32>(max(w.w,1.),max(1./w.w,1.));
    let d=(uv-center)*scale;
    let falloff=max(1.-length(d)/w.z,0.);
    if falloff<=0. {return uv;}
    let a=-w.x*falloff*falloff;
    let rotated=vec2<f32>(d.x*cos(a)-d.y*sin(a),d.x*sin(a)+d.y*cos(a));
    return center+rotated*(1.-w.y*falloff*falloff)/scale;
}

fn sample_layer(pos: vec2<f32>) -> vec4<f32> {
    let d = pos - layer_u.center;
    let lx = d.x * layer_u.rot.x + d.y * layer_u.rot.y;
    let ly = -d.x * layer_u.rot.y + d.y * layer_u.rot.x;
    let src_uv = deform(vec2<f32>(lx, ly) * layer_u.inv_extent + vec2<f32>(0.5));
    if src_uv.x < 0.0 || src_uv.x >= 1.0 || src_uv.y < 0.0 || src_uv.y >= 1.0 {
        return vec4<f32>(0.0);
    }
    let src = textureSampleLevel(src_tex, src_smp, src_uv, layer_u.lod);
    let mask_a = eval_mask(pos);
    return vec4<f32>(src.rgb, clamp(src.a * layer_u.opacity * mask_a, 0.0, 1.0));
}

@fragment
fn fs_clip_base(in: VsOut) -> @location(0) vec4<f32> {
    let sampled = sample_layer(in.pos.xy);
    return vec4<f32>(sampled.a, 0.0, 0.0, 1.0);
}

@fragment
fn fs_composite(in: VsOut) -> @location(0) vec4<f32> {
    let coord = vec2<i32>(in.pos.xy);
    let dst = textureLoad(dst_tex, coord, 0);
    let sampled = sample_layer(in.pos.xy);
    var a = sampled.a;
    if layer_u.use_clip != 0u {
        a *= textureLoad(clip_tex, coord, 0).r;
    }
    if a <= 0.0 {
        return dst;
    }
    let out_a = a + dst.a * (1.0 - a);
    if out_a <= 0.0 {
        return vec4<f32>(0.0);
    }
    var rgb=sampled.rgb;
    if layer_u.center_mix.w>0.0 {rgb=apply_color(apply_lut(rgb));}
    else {rgb=apply_lut(apply_color(rgb));}
    let blended = apply_blend(dst.rgb, rgb, layer_u.blend_mode);
    let out_rgb = (a * (1.0 - dst.a) * rgb
        + a * dst.a * blended
        + (1.0 - a) * dst.a * dst.rgb)
        / out_a;
    return vec4<f32>(out_rgb, out_a);
}

struct BlitParams {
    slot_origin: vec2<f32>,
    slot_size: vec2<f32>,
    target_size: vec2<f32>,
    srgb_blend: f32,
    checker: f32,
}

@group(0) @binding(0) var blit_tex: texture_2d<f32>;
@group(0) @binding(1) var blit_smp: sampler;
@group(0) @binding(2) var<uniform> blit_u: BlitParams;

@vertex
fn vs_blit(@builtin(vertex_index) idx: u32) -> VsOut {
    let uv = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    )[idx];
    let px = blit_u.slot_origin + uv * blit_u.slot_size;
    let ndc = vec2<f32>(
        (px.x / blit_u.target_size.x) * 2.0 - 1.0,
        1.0 - (px.y / blit_u.target_size.y) * 2.0,
    );
    return VsOut(vec4<f32>(ndc, 0.0, 1.0), uv);
}

fn srgb_to_linear_ch(c: f32) -> f32 {
    if c <= 0.04045 {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

@fragment
fn fs_blit(in: VsOut) -> @location(0) vec4<f32> {
    var col = textureSample(blit_tex, blit_smp, in.uv);
    // Only the isolated PSD inspector displays a checkerboard.
    if blit_u.checker > 0.5 {
        let tile = vec2<u32>(in.uv * blit_u.slot_size / 8.0);
        let bg = select(0.35, 0.49, (tile.x + tile.y) % 2u == 0u);
        col = vec4<f32>(mix(vec3<f32>(bg), col.rgb, col.a), 1.0);
    }
    if blit_u.srgb_blend > 0.5 {
        return vec4<f32>(col.rgb, 1.0);
    }
    return vec4<f32>(
        srgb_to_linear_ch(col.r),
        srgb_to_linear_ch(col.g),
        srgb_to_linear_ch(col.b),
        1.0,
    );
}
"#;

const MIP_UNIFORM_SIZE: usize = 16;
const LAYER_UNIFORM_SIZE: usize = 144;
const BLIT_UNIFORM_SIZE: usize = 32;

fn align_up(value: usize, align: usize) -> usize {
    let mask = align.max(1) - 1;
    (value + mask) & !mask
}

/// Dynamic-offset uniform buffer reused across passes within a single command encoder.
struct UniformPool {
    label: &'static str,
    stride: usize,
    entry_size: NonZeroU64,
    capacity: usize,
    layout: wgpu::BindGroupLayout,
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    scratch: Vec<u8>,
}

impl UniformPool {
    fn new(device: &wgpu::Device, label: &'static str, entry_size: usize, initial: usize) -> Self {
        let align = device.limits().min_uniform_buffer_offset_alignment as usize;
        let stride = align_up(entry_size, align);
        let nz = NonZeroU64::new(entry_size as u64).expect("uniform entry size must be non-zero");
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(label),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: Some(nz),
                },
                count: None,
            }],
        });
        let capacity = initial.max(1);
        let (buffer, bind_group) = Self::alloc(device, label, &layout, stride, nz, capacity);
        Self {
            label,
            stride,
            entry_size: nz,
            capacity,
            layout,
            buffer,
            bind_group,
            scratch: Vec::new(),
        }
    }

    fn alloc(
        device: &wgpu::Device,
        label: &'static str,
        layout: &wgpu::BindGroupLayout,
        stride: usize,
        entry_size: NonZeroU64,
        capacity: usize,
    ) -> (wgpu::Buffer, wgpu::BindGroup) {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (capacity * stride) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer,
                    offset: 0,
                    size: Some(entry_size),
                }),
            }],
        });
        (buffer, bind_group)
    }

    fn clear(&mut self) {
        self.scratch.clear();
    }

    fn push(&mut self, bytes: &[u8]) -> u32 {
        let offset = self.scratch.len();
        self.scratch.extend_from_slice(bytes);
        self.scratch.resize(offset + self.stride, 0);
        offset as u32
    }

    fn flush(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if self.scratch.is_empty() {
            return;
        }
        let needed = self.scratch.len() / self.stride;
        if needed > self.capacity {
            self.capacity = needed.next_power_of_two();
            let (buffer, bind_group) = Self::alloc(
                device,
                self.label,
                &self.layout,
                self.stride,
                self.entry_size,
                self.capacity,
            );
            self.buffer = buffer;
            self.bind_group = bind_group;
        }
        queue.write_buffer(&self.buffer, 0, &self.scratch);
    }
}

struct CanvasTex {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

impl CanvasTex {
    fn new(device: &wgpu::Device, label: &str, width: u32, height: u32) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: CANVAS_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        Self { texture, view }
    }
}

/// Pair of offscreen textures swapped after each composited layer.
struct PingPong {
    width: u32,
    height: u32,
    tex: [CanvasTex; 2],
    active: usize,
}

impl PingPong {
    fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            tex: [
                CanvasTex::new(device, "crocus-canvas-a", width, height),
                CanvasTex::new(device, "crocus-canvas-b", width, height),
            ],
            active: 0,
        }
    }

    fn read(&self) -> &CanvasTex {
        &self.tex[self.active]
    }

    fn write(&self) -> &CanvasTex {
        &self.tex[1 - self.active]
    }

    fn swap(&mut self) {
        self.active = 1 - self.active;
    }
}

struct CachedSource {
    generation: u64,
    width: u32,
    height: u32,
    mip_count: u32,
    texture: wgpu::Texture,
    full_view: wgpu::TextureView,
    mip_views: Vec<wgpu::TextureView>,
}

impl CachedSource {
    fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let mip_count = width.max(height).ilog2() + 1;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("crocus-source"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: mip_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: CANVAS_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let full_view = texture.create_view(&Default::default());
        let mip_views = (0..mip_count)
            .map(|level| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        Self {
            generation: 0,
            width,
            height,
            mip_count,
            texture,
            full_view,
            mip_views,
        }
    }
}

struct PendingMip {
    slot: u64,
    src_level: usize,
    dst_level: usize,
    offset: u32,
}

enum PendingOp {
    ClearClip,
    Draw {
        slot: u64,
        offset: u32,
        use_clip: bool,
        save_clip_base: bool,
        layer_index: usize,
    },
}

/// GPU multi-layer compositor backed by a `wgpu` ping-pong canvas and mipmapped source cache.
pub struct GpuCompositor {
    shader: wgpu::ShaderModule,
    mip_tex_layout: wgpu::BindGroupLayout,
    mip_pipeline: wgpu::RenderPipeline,
    mip_pool: UniformPool,
    comp_tex_layout: wgpu::BindGroupLayout,
    comp_pipeline: wgpu::RenderPipeline,
    clip_pipeline: wgpu::RenderPipeline,
    layer_pool: UniformPool,
    blit_layout: wgpu::BindGroupLayout,
    blit_pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    blit_buffer: [wgpu::Buffer; 2],
    src_sampler: wgpu::Sampler,
    blit_sampler: wgpu::Sampler,
    dummy_clip: CanvasTex,
    dummy_lut: wgpu::TextureView,
    looks: HashMap<usize, (crate::visual::Cube, wgpu::TextureView)>,
    clip_tex: Option<CanvasTex>,
    ping_pong: Option<PingPong>,
    sources: HashMap<u64, CachedSource>,
    transient_gen: u64,
}

fn lut_texture(device: &wgpu::Device, n: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("crocus-3d-lut"),
        size: wgpu::Extent3d {
            width: n,
            height: n,
            depth_or_array_layers: n,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

impl GpuCompositor {
    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("crocus-compositor"),
            source: wgpu::ShaderSource::Wgsl(COMPOSITOR_WGSL.into()),
        });

        let mip_tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("crocus-mip-tex"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let mip_pool = UniformPool::new(device, "crocus-mip-u", MIP_UNIFORM_SIZE, 16);
        let mip_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("crocus-mip-layout"),
            bind_group_layouts: &[Some(&mip_tex_layout), Some(&mip_pool.layout)],
            immediate_size: 0,
        });
        let mip_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("crocus-mip-pipeline"),
            layout: Some(&mip_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_fullscreen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_mip"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: CANVAS_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let comp_tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("crocus-comp-tex"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D3,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let layer_pool = UniformPool::new(device, "crocus-layer-u", LAYER_UNIFORM_SIZE, 8);
        let comp_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("crocus-comp-layout"),
            bind_group_layouts: &[Some(&comp_tex_layout), Some(&layer_pool.layout)],
            immediate_size: 0,
        });
        let comp_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("crocus-comp-pipeline"),
            layout: Some(&comp_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_fullscreen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_composite"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: CANVAS_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let clip_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("crocus-clip-pipeline"),
            layout: Some(&comp_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_fullscreen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_clip_base"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: CANVAS_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let blit_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("crocus-blit-bg"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(BLIT_UNIFORM_SIZE as u64),
                    },
                    count: None,
                },
            ],
        });
        let blit_buffer = std::array::from_fn(|_| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("crocus-blit-u"),
                size: BLIT_UNIFORM_SIZE as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });

        let src_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("crocus-src-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let blit_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("crocus-blit-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        let dummy_clip = CanvasTex::new(device, "crocus-clip-dummy", 1, 1);

        Self {
            shader,
            mip_tex_layout,
            mip_pipeline,
            mip_pool,
            comp_tex_layout,
            comp_pipeline,
            clip_pipeline,
            layer_pool,
            blit_layout,
            blit_pipelines: HashMap::new(),
            blit_buffer,
            src_sampler,
            blit_sampler,
            dummy_clip,
            dummy_lut: lut_texture(device, 1).create_view(&Default::default()),
            looks: HashMap::new(),
            clip_tex: None,
            ping_pong: None,
            sources: HashMap::new(),
            transient_gen: 0,
        }
    }

    /// Drops cached source textures whose `source_id` is not in `keep`.
    pub fn retain_sources(&mut self, keep: &HashSet<u64>) {
        self.sources.retain(|id, _| keep.contains(id));
    }

    /// Encodes all mipmap updates and ping-pong compositing passes onto an opaque black canvas.
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        canvas_w: u32,
        canvas_h: u32,
        layers: &[LayerInput<'_>],
    ) {
        self.render_with_clear(
            device,
            queue,
            encoder,
            canvas_w,
            canvas_h,
            layers,
            wgpu::Color::BLACK,
        );
    }

    /// Flattens `sub_layers` onto a transparent `(width, height)` canvas and caches the
    /// mipmapped result under `slot` / `generation`. No-op if already cached.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_composite_source(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        slot: u64,
        generation: u64,
        width: u32,
        height: u32,
        sub_layers: &[LayerInput<'_>],
    ) {
        let w = width.max(1);
        let h = height.max(1);
        if self
            .sources
            .get(&slot)
            .is_some_and(|e| e.generation == generation && e.width == w && e.height == h)
        {
            return;
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("crocus-subcomposite"),
        });
        self.render_with_clear(
            device,
            queue,
            &mut encoder,
            w,
            h,
            sub_layers,
            wgpu::Color::TRANSPARENT,
        );
        let realloc = self
            .sources
            .get(&slot)
            .is_none_or(|e| e.width != w || e.height != h);
        if realloc {
            self.sources.insert(slot, CachedSource::new(device, w, h));
        }
        let pp_tex = &self.ping_pong.as_ref().unwrap().read().texture;
        let mip_count = {
            let entry = self.sources.get_mut(&slot).unwrap();
            entry.generation = generation;
            encoder.copy_texture_to_texture(
                pp_tex.as_image_copy(),
                entry.texture.as_image_copy(),
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
            entry.mip_count
        };
        if mip_count > 1 {
            // Submit the flatten + copy first so we can safely reuse `mip_pool` for the new mips.
            queue.submit([encoder.finish()]);
            let mut mip_encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("crocus-subcomposite-mips"),
            });
            self.mip_pool.clear();
            let mut mw = w;
            let mut mh = h;
            let mut offsets = Vec::with_capacity((mip_count - 1) as usize);
            for level in 1..mip_count {
                let nw = (mw / 2).max(1);
                let nh = (mh / 2).max(1);
                let mut bytes = [0u8; MIP_UNIFORM_SIZE];
                bytes[0..4].copy_from_slice(&mw.to_le_bytes());
                bytes[4..8].copy_from_slice(&mh.to_le_bytes());
                bytes[8..12].copy_from_slice(&nw.to_le_bytes());
                bytes[12..16].copy_from_slice(&nh.to_le_bytes());
                offsets.push((level as usize, self.mip_pool.push(&bytes)));
                mw = nw;
                mh = nh;
            }
            self.mip_pool.flush(device, queue);
            let entry = &self.sources[&slot];
            for (dst_level, offset) in offsets {
                let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("crocus-sub-mip-bg"),
                    layout: &self.mip_tex_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(
                            &entry.mip_views[dst_level - 1],
                        ),
                    }],
                });
                let mut pass = mip_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("crocus-sub-mip-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &entry.mip_views[dst_level],
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::DontCare(unsafe {
                                wgpu::LoadOpDontCare::enabled()
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.mip_pipeline);
                pass.set_bind_group(0, &bg, &[]);
                pass.set_bind_group(1, &self.mip_pool.bind_group, &[offset]);
                pass.draw(0..3, 0..1);
            }
            queue.submit([mip_encoder.finish()]);
        } else {
            queue.submit([encoder.finish()]);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_with_clear(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        canvas_w: u32,
        canvas_h: u32,
        layers: &[LayerInput<'_>],
        clear_color: wgpu::Color,
    ) {
        let cw = canvas_w.max(1);
        let ch = canvas_h.max(1);
        if self
            .ping_pong
            .as_ref()
            .is_none_or(|pp| pp.width != cw || pp.height != ch)
        {
            self.ping_pong = Some(PingPong::new(device, cw, ch));
        }
        let cw_f = cw as f64;
        let ch_f = ch as f64;

        self.transient_gen = self.transient_gen.wrapping_add(1).max(1);
        let mut transient_idx = 0u64;
        let mut seen_this_frame: HashMap<u64, u64> = HashMap::new();
        let mut pending_mips = Vec::new();
        let mut pending_ops = Vec::new();
        let mut has_clip_base = false;
        let mut needs_clip_tex = false;
        self.mip_pool.clear();
        self.layer_pool.clear();

        for (idx, layer) in layers.iter().enumerate() {
            let (src_w, src_h) = match layer.source {
                LayerSource::Frame { frame, .. } => (frame.width, frame.height),
                LayerSource::Cached { width, height, .. } => (width, height),
            };
            let t = layer.transform;
            let st = &layer.style;
            let is_clip_base =
                !st.clip_to_below && layers.get(idx + 1).is_some_and(|n| n.style.clip_to_below);
            if src_w == 0 || src_h == 0 || t.scale_x <= 0.0 || t.scale_y <= 0.0 || t.opacity <= 0.0
            {
                if is_clip_base {
                    pending_ops.push(PendingOp::ClearClip);
                    has_clip_base = true;
                    needs_clip_tex = true;
                } else if !st.clip_to_below {
                    has_clip_base = false;
                }
                continue;
            }
            let sw_f = src_w as f64;
            let sh_f = src_h as f64;
            let base = match t.fit {
                FitMode::Fit => (cw_f / sw_f).min(ch_f / sh_f),
                FitMode::Fill => (cw_f / sw_f).max(ch_f / sh_f),
            };
            let scale_x = base * t.scale_x;
            let scale_y = base * t.scale_y;
            if scale_x <= 0.0 || scale_y <= 0.0 {
                if is_clip_base {
                    pending_ops.push(PendingOp::ClearClip);
                    has_clip_base = true;
                    needs_clip_tex = true;
                } else if !st.clip_to_below {
                    has_clip_base = false;
                }
                continue;
            }

            let (slot, mip_count) = match layer.source {
                LayerSource::Cached { slot, .. } => {
                    let Some(entry) = self.sources.get(&slot) else {
                        continue;
                    };
                    (slot, entry.mip_count)
                }
                LayerSource::Frame { key, frame: src } => {
                    let (slot, generation) = match key {
                        Some((id, gen))
                            if seen_this_frame.get(&id).is_none_or(|&prev| prev == gen) =>
                        {
                            seen_this_frame.insert(id, gen);
                            (id, gen)
                        }
                        _ => {
                            let id = u64::MAX - transient_idx;
                            transient_idx += 1;
                            (id, self.transient_gen)
                        }
                    };
                    let needs_upload = self.sources.get(&slot).is_none_or(|entry| {
                        entry.generation != generation
                            || entry.width != src.width
                            || entry.height != src.height
                    });
                    let mip_count = if needs_upload {
                        let realloc = self
                            .sources
                            .get(&slot)
                            .is_none_or(|e| e.width != src.width || e.height != src.height);
                        if realloc {
                            self.sources
                                .insert(slot, CachedSource::new(device, src.width, src.height));
                        }
                        let entry = self.sources.get_mut(&slot).unwrap();
                        entry.generation = generation;
                        queue.write_texture(
                            entry.texture.as_image_copy(),
                            &src.bgra[..(src.width as usize * src.height as usize * 4)],
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(src.width * 4),
                                rows_per_image: None,
                            },
                            wgpu::Extent3d {
                                width: src.width,
                                height: src.height,
                                depth_or_array_layers: 1,
                            },
                        );
                        let mut mw = src.width;
                        let mut mh = src.height;
                        for level in 1..entry.mip_count {
                            let nw = (mw / 2).max(1);
                            let nh = (mh / 2).max(1);
                            let mut bytes = [0u8; MIP_UNIFORM_SIZE];
                            bytes[0..4].copy_from_slice(&mw.to_le_bytes());
                            bytes[4..8].copy_from_slice(&mh.to_le_bytes());
                            bytes[8..12].copy_from_slice(&nw.to_le_bytes());
                            bytes[12..16].copy_from_slice(&nh.to_le_bytes());
                            let offset = self.mip_pool.push(&bytes);
                            pending_mips.push(PendingMip {
                                slot,
                                src_level: (level - 1) as usize,
                                dst_level: level as usize,
                                offset,
                            });
                            mw = nw;
                            mh = nh;
                        }
                        entry.mip_count
                    } else {
                        self.sources[&slot].mip_count
                    };
                    (slot, mip_count)
                }
            };

            let use_clip = st.clip_to_below && has_clip_base;
            if !st.clip_to_below {
                has_clip_base = is_clip_base;
            }
            if is_clip_base {
                needs_clip_tex = true;
            }

            let min_scale = scale_x.min(scale_y);
            let lod = if min_scale <= 0.5 && mip_count > 1 {
                ((1.0 / min_scale).log2().floor() as f32).clamp(0.0, (mip_count - 1) as f32)
            } else {
                0.0
            };
            let cx = (cw_f * 0.5 + t.x) as f32;
            let cy = (ch_f * 0.5 + t.y) as f32;
            let inv_ext_x = (1.0 / (sw_f * scale_x)) as f32;
            let inv_ext_y = (1.0 / (sh_f * scale_y)) as f32;
            let (sin_r, cos_r) = t.rotation.to_radians().sin_cos();
            let opacity = t.opacity.clamp(0.0, 1.0) as f32;
            let m = st.mask;
            let mcx = (cw_f * 0.5 + m.x) as f32;
            let mcy = (ch_f * 0.5 + m.y) as f32;
            let mhx = (cw_f * m.width.clamp(0.0, 2.0) * 0.5) as f32;
            let mhy = (ch_f * m.height.clamp(0.0, 2.0) * 0.5) as f32;
            let (msin, mcos) = m.rotation.to_radians().sin_cos();
            let mfeather = m.feather.max(0.0) as f32;

            let mut bytes = [0u8; LAYER_UNIFORM_SIZE];
            let mut cursor = 0usize;
            let mut put_f32 = |v: f32| {
                bytes[cursor..cursor + 4].copy_from_slice(&v.to_le_bytes());
                cursor += 4;
            };
            put_f32(cx);
            put_f32(cy);
            put_f32(inv_ext_x);
            put_f32(inv_ext_y);
            put_f32(cos_r as f32);
            put_f32(sin_r as f32);
            put_f32(opacity);
            put_f32(lod);
            for v in [
                st.blend.as_u32(),
                m.shape.as_u32(),
                u32::from(m.invert),
                u32::from(use_clip),
            ] {
                bytes[cursor..cursor + 4].copy_from_slice(&v.to_le_bytes());
                cursor += 4;
            }
            for v in [mcx, mcy, mhx, mhy, mcos as f32, msin as f32, mfeather, 0.0] {
                bytes[cursor..cursor + 4].copy_from_slice(&v.to_le_bytes());
                cursor += 4;
            }
            for value in st.visual.uniforms((sw_f / sh_f) as f32) {
                bytes[cursor..cursor + 4].copy_from_slice(&value.to_le_bytes());
                cursor += 4;
            }
            if let Some(cube) = &st.visual.lut {
                if self
                    .looks
                    .get(&idx)
                    .is_none_or(|(cached, _)| cached != cube)
                {
                    let tex = lut_texture(device, cube.size);
                    queue.write_texture(
                        tex.as_image_copy(),
                        &cube.rgba,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(4 * cube.size),
                            rows_per_image: Some(cube.size),
                        },
                        tex.size(),
                    );
                    self.looks
                        .insert(idx, (cube.clone(), tex.create_view(&Default::default())));
                }
            }
            let offset = self.layer_pool.push(&bytes);
            pending_ops.push(PendingOp::Draw {
                slot,
                offset,
                use_clip,
                save_clip_base: is_clip_base,
                layer_index: idx,
            });
        }

        // Flush dynamic uniform buffers once before recording render passes.
        self.mip_pool.flush(device, queue);
        self.layer_pool.flush(device, queue);

        for mip in pending_mips {
            let entry = &self.sources[&mip.slot];
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("crocus-mip-bg"),
                layout: &self.mip_tex_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&entry.mip_views[mip.src_level]),
                }],
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("crocus-mip-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &entry.mip_views[mip.dst_level],
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.mip_pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.set_bind_group(1, &self.mip_pool.bind_group, &[mip.offset]);
            pass.draw(0..3, 0..1);
        }

        let pp = self.ping_pong.as_mut().unwrap();
        pp.active = 0;
        {
            let _clear = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("crocus-canvas-clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &pp.read().view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear_color),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }

        if needs_clip_tex
            && self
                .clip_tex
                .as_ref()
                .is_none_or(|c| c.texture.width() != cw || c.texture.height() != ch)
        {
            self.clip_tex = Some(CanvasTex::new(device, "crocus-clip-base", cw, ch));
        }

        for op in pending_ops {
            match op {
                PendingOp::ClearClip => {
                    let clip_view = &self.clip_tex.as_ref().unwrap().view;
                    let _clear = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("crocus-clip-clear"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: clip_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                }
                PendingOp::Draw {
                    slot,
                    offset,
                    use_clip,
                    save_clip_base,
                    layer_index,
                } => {
                    let src_entry = &self.sources[&slot];
                    let clip_view = if use_clip {
                        &self.clip_tex.as_ref().unwrap().view
                    } else {
                        &self.dummy_clip.view
                    };
                    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("crocus-comp-bg"),
                        layout: &self.comp_tex_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(&pp.read().view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(&src_entry.full_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(&self.src_sampler),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::TextureView(clip_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 4,
                                resource: wgpu::BindingResource::TextureView(
                                    self.looks
                                        .get(&layer_index)
                                        .map(|(_, view)| view)
                                        .unwrap_or(&self.dummy_lut),
                                ),
                            },
                        ],
                    });
                    if save_clip_base {
                        let target_view = &self.clip_tex.as_ref().unwrap().view;
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("crocus-clip-base-pass"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: target_view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::DontCare(unsafe {
                                        wgpu::LoadOpDontCare::enabled()
                                    }),
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        pass.set_pipeline(&self.clip_pipeline);
                        pass.set_bind_group(0, &bg, &[]);
                        pass.set_bind_group(1, &self.layer_pool.bind_group, &[offset]);
                        pass.draw(0..3, 0..1);
                    }
                    {
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("crocus-comp-pass"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &pp.write().view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::DontCare(unsafe {
                                        wgpu::LoadOpDontCare::enabled()
                                    }),
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        pass.set_pipeline(&self.comp_pipeline);
                        pass.set_bind_group(0, &bg, &[]);
                        pass.set_bind_group(1, &self.layer_pool.bind_group, &[offset]);
                        pass.draw(0..3, 0..1);
                    }
                    pp.swap();
                }
            }
        }
    }

    /// Blits the active ping-pong canvas into a Rune `El::effect` render pass.
    pub fn blit_to_slot(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::RenderPass<'_>,
        site: &EffectSite<'_>,
        psd_slot: Option<u64>,
    ) {
        let view = match psd_slot {
            Some(slot) => self.sources.get(&slot).map(|s| &s.full_view),
            None => self.ping_pong.as_ref().map(|pp| &pp.read().view),
        };
        let Some(view) = view else { return };
        // Two blits in one submission must not overwrite each other's uniforms.
        let blit_buffer = &self.blit_buffer[usize::from(psd_slot.is_some())];
        let r = site.instance.rect;
        if r[2] <= 0.0
            || r[3] <= 0.0
            || site.size[0] == 0
            || site.size[1] == 0
            || site.scissor[2] == 0
            || site.scissor[3] == 0
        {
            return;
        }
        let blit_pipeline = self.blit_pipelines.entry(site.format).or_insert_with(|| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("crocus-blit-layout"),
                bind_group_layouts: &[Some(&self.blit_layout)],
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("crocus-blit-pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &self.shader,
                    entry_point: Some("vs_blit"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &self.shader,
                    entry_point: Some("fs_blit"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: site.format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        });

        let mut bytes = [0u8; BLIT_UNIFORM_SIZE];
        for (i, val) in [
            r[0] - site.origin[0],
            r[1] - site.origin[1],
            r[2],
            r[3],
            site.size[0] as f32,
            site.size[1] as f32,
            if site.srgb_blend { 1.0 } else { 0.0 },
            if psd_slot.is_some() { 1. } else { 0. },
        ]
        .into_iter()
        .enumerate()
        {
            bytes[i * 4..(i + 1) * 4].copy_from_slice(&val.to_le_bytes());
        }
        queue.write_buffer(blit_buffer, 0, &bytes);

        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("crocus-blit-bind"),
            layout: &self.blit_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.blit_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: blit_buffer.as_entire_binding(),
                },
            ],
        });
        pass.set_viewport(0.0, 0.0, site.size[0] as f32, site.size[1] as f32, 0.0, 1.0);
        pass.set_scissor_rect(
            site.scissor[0],
            site.scissor[1],
            site.scissor[2],
            site.scissor[3],
        );
        pass.set_pipeline(blit_pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.draw(0..6, 0..1);
    }

    fn output_texture(&self) -> Option<&wgpu::Texture> {
        self.ping_pong.as_ref().map(|pp| &pp.read().texture)
    }
}

struct ReadbackBuffer {
    width: u32,
    height: u32,
    bytes_per_row: u32,
    buffer: wgpu::Buffer,
}

impl ReadbackBuffer {
    fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
        let bytes_per_row = align_up(width as usize * 4, align) as u32;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("crocus-readback"),
            size: bytes_per_row as u64 * height as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            width,
            height,
            bytes_per_row,
            buffer,
        }
    }
}

/// Standalone headless GPU compositor for MP4 export and deterministic tests.
pub struct HeadlessCompositor {
    gpu: Gpu,
    compositor: GpuCompositor,
    readback: Option<ReadbackBuffer>,
}

impl HeadlessCompositor {
    pub fn new() -> Result<Self, String> {
        let gpu = Gpu::try_new(Gpu::instance(), None)
            .map_err(|e| format!("Could not initialize GPU compositor: {e}"))?;
        let compositor = GpuCompositor::new(&gpu.device);
        Ok(Self {
            gpu,
            compositor,
            readback: None,
        })
    }

    pub fn prepare_composite_source(
        &mut self,
        slot: u64,
        generation: u64,
        width: u32,
        height: u32,
        sub_layers: &[LayerInput<'_>],
    ) {
        self.compositor.prepare_composite_source(
            &self.gpu.device,
            &self.gpu.queue,
            slot,
            generation,
            width,
            height,
            sub_layers,
        );
    }

    /// Renders `layers` on the GPU and reads tightly packed BGRA8 pixels into `dst`.
    pub fn render_bgra(
        &mut self,
        canvas_w: u32,
        canvas_h: u32,
        layers: &[LayerInput<'_>],
        dst: &mut Vec<u8>,
    ) -> Result<(), String> {
        let cw = canvas_w.max(1);
        let ch = canvas_h.max(1);
        let max_dim = self.gpu.device.limits().max_texture_dimension_2d;
        if cw > max_dim || ch > max_dim {
            return Err(format!(
                "Canvas size {cw}x{ch} exceeds GPU maximum texture size {max_dim}."
            ));
        }
        let mut encoder = self
            .gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("crocus-export-encoder"),
            });
        self.compositor.render(
            &self.gpu.device,
            &self.gpu.queue,
            &mut encoder,
            cw,
            ch,
            layers,
        );
        if self
            .readback
            .as_ref()
            .is_none_or(|rb| rb.width != cw || rb.height != ch)
        {
            self.readback = Some(ReadbackBuffer::new(&self.gpu.device, cw, ch));
        }
        let rb = self.readback.as_ref().unwrap();
        let tex = self
            .compositor
            .output_texture()
            .ok_or_else(|| "GPU compositor produced no output texture.".to_owned())?;
        encoder.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &rb.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(rb.bytes_per_row),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: cw,
                height: ch,
                depth_or_array_layers: 1,
            },
        );
        self.gpu.queue.submit([encoder.finish()]);

        let slice = rb.buffer.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        self.gpu
            .device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| format!("GPU readback poll failed: {e}"))?;
        rx.recv()
            .map_err(|_| "GPU readback channel closed.".to_owned())?
            .map_err(|e| format!("GPU readback map failed: {e}"))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|e| format!("GPU readback map range failed: {e}"))?;
        let row_bytes = cw as usize * 4;
        let stride = rb.bytes_per_row as usize;
        dst.clear();
        dst.reserve(row_bytes * ch as usize);
        for y in 0..ch as usize {
            let start = y * stride;
            dst.extend_from_slice(&mapped[start..start + row_bytes]);
        }
        drop(mapped);
        rb.buffer.unmap();
        Ok(())
    }
}

#[cfg(test)]
fn shared_headless() -> &'static Mutex<HeadlessCompositor> {
    static SHARED: OnceLock<Mutex<HeadlessCompositor>> = OnceLock::new();
    SHARED.get_or_init(|| {
        Mutex::new(HeadlessCompositor::new().expect("GPU compositor unavailable for tests"))
    })
}

/// Composites `layers` in back-to-front order onto an opaque black BGRA canvas using the GPU.
#[cfg(test)]
pub fn composite(canvas_w: u32, canvas_h: u32, layers: &[(&ImageFrame, Transform)]) -> Vec<u8> {
    let mut dst = Vec::new();
    composite_into(canvas_w, canvas_h, layers, &mut dst);
    dst
}

/// Composites into `dst` using the GPU, reusing its allocation.
#[cfg(test)]
pub fn composite_into(
    canvas_w: u32,
    canvas_h: u32,
    layers: &[(&ImageFrame, Transform)],
    dst: &mut Vec<u8>,
) {
    let inputs: Vec<LayerInput<'_>> = layers
        .iter()
        .map(|&(frame, transform)| {
            LayerInput::from_frame(None, frame, transform, LayerStyle::default())
        })
        .collect();
    shared_headless()
        .lock()
        .unwrap()
        .render_bgra(canvas_w, canvas_h, &inputs, dst)
        .expect("GPU composite failed");
}

/// Composites styled layers onto an opaque black BGRA canvas using the GPU.
#[cfg(test)]
pub fn composite_styled(
    canvas_w: u32,
    canvas_h: u32,
    layers: &[(&ImageFrame, Transform, LayerStyle)],
) -> Vec<u8> {
    let inputs: Vec<LayerInput<'_>> = layers
        .iter()
        .map(|(frame, transform, style)| {
            LayerInput::from_frame(None, frame, *transform, style.clone())
        })
        .collect();
    let mut dst = Vec::new();
    shared_headless()
        .lock()
        .unwrap()
        .render_bgra(canvas_w, canvas_h, &inputs, &mut dst)
        .expect("GPU composite failed");
    dst
}

impl ImageFrame {
    pub fn new(width: u32, height: u32, bgra: Vec<u8>) -> Self {
        Self {
            width,
            height,
            bgra,
        }
    }

    pub fn from_rgb(frame: crate::video::Frame<'_>) -> Self {
        let width = frame.width as u32;
        let height = frame.height as u32;
        let mut bgra = Vec::new();
        rgb_to_bgra_into(&frame, &mut bgra);
        Self::new(width, height, bgra)
    }
}
