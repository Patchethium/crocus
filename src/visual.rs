//! Per-object color, 3D lookup and spatial effects shared by the viewer and export.
use crate::project::Effect;
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    sync::{Arc, OnceLock},
};
pub const COLOR: &str = "crocus.color";
pub const LUT: &str = "crocus.lut";
pub const WARP: &str = "crocus.warp";

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Control {
    pub key: &'static str,
    pub title: &'static str,
    pub min: i32,
    pub max: i32,
    pub initial: i32,
    pub unit: &'static str,
}
impl Control {
    pub fn value(self, e: &Effect) -> i32 {
        e.params
            .get(self.key)
            .and_then(|v| v.as_i64())
            .unwrap_or(self.initial as i64)
            .clamp(self.min as i64, self.max as i64) as i32
    }
}
const fn slider(
    key: &'static str,
    title: &'static str,
    min: i32,
    max: i32,
    initial: i32,
    unit: &'static str,
) -> Control {
    Control {
        key,
        title,
        min,
        max,
        initial,
        unit,
    }
}
pub const GRADE: [Control; 4] = [
    slider("hue", "Hue", -180, 180, 0, "°"),
    slider("saturation", "Saturation", 0, 200, 100, "%"),
    slider("brightness", "Brightness", -100, 100, 0, "%"),
    slider("contrast", "Contrast", 0, 200, 100, "%"),
];
pub const DISTORT: [Control; 5] = [
    slider("twist", "Twist", -360, 360, 0, "°"),
    slider("bulge", "Bulge / pinch", -100, 100, 0, "%"),
    slider("radius", "Radius", 1, 150, 75, "%"),
    slider("centerX", "Center X", 0, 100, 50, "%"),
    slider("centerY", "Center Y", 0, 100, 50, "%"),
];
pub const MIX: Control = slider("strength", "Strength", 0, 100, 100, "%");
pub fn controls(kind: &str) -> &'static [Control] {
    match kind {
        COLOR => &GRADE,
        WARP => &DISTORT,
        LUT => &[MIX],
        _ => &[],
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Cube {
    pub name: String,
    pub size: u32,
    #[serde(with = "hex")]
    pub rgba: Arc<[u8]>,
}

// A packed string keeps undo snapshots cheap and avoids one JSON node per channel.
mod hex {
    use super::*;
    use serde::{de::Error, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(bytes: &Arc<[u8]>, s: S) -> Result<S::Ok, S::Error> {
        const DIGITS: &[u8] = b"0123456789abcdef";
        let mut out = String::with_capacity(bytes.len() * 2);
        for &x in bytes.iter() {
            out.push(DIGITS[(x >> 4) as usize] as char);
            out.push(DIGITS[(x & 15) as usize] as char);
        }
        s.serialize_str(&out)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<[u8]>, D::Error> {
        let text = String::deserialize(d)?;
        if text.len() > 65 * 65 * 65 * 8 || text.len() % 2 != 0 || !text.is_ascii() {
            return Err(D::Error::custom("Invalid LUT length"));
        }
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).map_err(D::Error::custom))
            .collect::<Result<Vec<_>, _>>()
            .map(Arc::from)
    }
}
impl Cube {
    pub fn valid(&self) -> bool {
        (2..=65).contains(&self.size) && self.rgba.len() == 4 * (self.size as usize).pow(3)
    }

    // Run FFmpeg once on a red-fastest RGB lattice, on the import worker.
    pub fn load(path: &Path) -> Result<Self, String> {
        use ffmpeg_next::{filter, format::Pixel, frame::Video};
        const N: usize = 33;
        let file = path.to_str().ok_or("Invalid LUT path.")?;
        if file.contains('\0') || !path.is_file() {
            return Err("Invalid LUT file.".into());
        }
        let find = |name: &str| {
            filter::find(name).ok_or_else(|| format!("FFmpeg filter {name} unavailable."))
        };
        let err = |e: ffmpeg_next::Error| format!("Could not read LUT: {e}");
        let mut graph = filter::Graph::new();
        let mut source = graph
            .add(
                &find("buffer")?,
                "in",
                &format!(
                    "video_size={}x{N}:pix_fmt=rgb48le:time_base=1/1:pixel_aspect=1/1",
                    N * N
                ),
            )
            .map_err(err)?;
        // Only the filter's option parser sees this string, never the graph parser.
        let path_arg = file.replace('\'', "'\\''");
        let mut lut = graph
            .add(
                &find("lut3d")?,
                "look",
                &format!("file='{path_arg}':interp=tetrahedral"),
            )
            .map_err(err)?;
        let mut sink = graph.add(&find("buffersink")?, "out", "").map_err(err)?;
        source.link(0, &mut lut, 0);
        lut.link(0, &mut sink, 0);
        graph.validate().map_err(err)?;
        let mut input = Video::new(Pixel::RGB48LE, (N * N) as u32, N as u32);
        let stride = input.stride(0);
        let data = input.data_mut(0);
        for b in 0..N {
            for g in 0..N {
                for r in 0..N {
                    let off = b * stride + (g * N + r) * 6;
                    for (i, v) in [r, g, b].into_iter().enumerate() {
                        let value = ((v * 65535 + (N - 1) / 2) / (N - 1)) as u16;
                        data[off + i * 2..off + i * 2 + 2].copy_from_slice(&value.to_le_bytes());
                    }
                }
            }
        }
        source.source().add(&input).map_err(err)?;
        let mut output = Video::empty();
        sink.sink().frame(&mut output).map_err(err)?;
        if output.format() != Pixel::RGB48LE {
            return Err("Unexpected FFmpeg LUT output format.".into());
        }
        let mut rgba = Vec::with_capacity(N * N * N * 4);
        for row in output.data(0).chunks_exact(output.stride(0)).take(N) {
            for pixel in row[..N * N * 6].chunks_exact(6) {
                for v in pixel.chunks_exact(2) {
                    rgba.push(((u16::from_le_bytes([v[0], v[1]]) as u32 + 128) / 257) as u8);
                }
                rgba.push(255);
            }
        }
        Ok(Self {
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            size: N as u32,
            rgba: rgba.into(),
        })
    }
}
fn quantize(x: f32) -> u8 {
    (x.clamp(0., 1.) * 255.).round() as u8
}
pub const LOOKS: [&str; 3] = ["Warm", "Cool", "Mono"];
fn preset(name: &str) -> Cube {
    static LOOK: [OnceLock<Cube>; 3] = [const { OnceLock::new() }; 3];
    let i = LOOKS.iter().position(|&v| v == name).unwrap_or(0);
    LOOK[i]
        .get_or_init(|| {
            let mut rgba = Vec::new();
            for z in 0..17 {
                for y in 0..17 {
                    for x in 0..17 {
                        let [r, g, b] = [x, y, z].map(|v| v as f32 / 16.);
                        let rgb = match i {
                            0 => [r * 1.10 + 0.02, g * 1.02, b * 0.85],
                            1 => [r * 0.84, g * 1.01, b * 1.12 + 0.02],
                            _ => [0.2126 * r + 0.7152 * g + 0.0722 * b; 3],
                        };
                        rgba.extend(rgb.map(quantize));
                        rgba.push(255);
                    }
                }
            }
            Cube {
                name: LOOKS[i].into(),
                size: 17,
                rgba: rgba.into(),
            }
        })
        .clone()
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Visual {
    pub color: Option<[f32; 4]>,
    pub warp: Option<[f32; 5]>,
    pub lut: Option<Cube>,
    pub strength: f32,
    pub lut_first: bool,
}
impl Visual {
    pub fn apply(&mut self, e: &Effect) {
        match e.kind.as_str() {
            COLOR => {
                let [h, s, b, c] = GRADE.map(|p| p.value(e) as f32);
                if [h, s, b, c] != [0., 100., 0., 100.] {
                    self.color = Some([h.to_radians(), s / 100., b / 100., c / 100.])
                }
            }
            WARP => {
                let [t, b, r, x, y] = DISTORT.map(|p| p.value(e) as f32);
                if t != 0. || b != 0. {
                    self.warp = Some([t.to_radians(), b / 100., r / 200., x / 100., y / 100.])
                }
            }
            LUT if MIX.value(e) > 0 => {
                self.lut_first = self.color.is_none();
                self.strength = MIX.value(e) as f32 / 100.;
                let name = e
                    .params
                    .get("look")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Warm");
                self.lut = if name == "Custom" {
                    e.cube.clone()
                } else {
                    Some(preset(name))
                };
            }
            _ => {}
        }
    }
    pub fn uniforms(&self, aspect: f32) -> [f32; 16] {
        let [h, s, b, c] = self.color.unwrap_or([0., 1., 0., 1.]);
        let [t, p, r, x, y] = self.warp.unwrap_or([0., 0., 1., 0.5, 0.5]);
        let (sin, cos) = h.sin_cos();
        [
            sin,
            cos,
            b,
            c,
            t,
            p,
            r,
            aspect,
            x,
            y,
            self.strength,
            self.lut_first as u8 as f32,
            s,
            self.color.is_some() as u8 as f32,
            0.,
            0.,
        ]
    }
}

pub struct Import {
    target: String,
    worker: std::thread::JoinHandle<Result<Cube, String>>,
}
impl crate::Editor {
    pub fn choose_lut(&mut self, tx: &mut rune::Tx) {
        let Some(target) = self.active_inspector_id() else {
            return;
        };
        self.pause();
        tx.open_file(
            rune::FileDialogOptions {
                title: "Import 3D LUT".into(),
                filters: vec![("3D LUT".into(), vec!["cube".into()])],
                ..Default::default()
            },
            move |s: &mut crate::Editor, result, tx| match result {
                Ok(Some(path)) => {
                    s.lut_job = Some(Import {
                        target: target.clone(),
                        worker: std::thread::spawn(move || Cube::load(&path)),
                    });
                    tx.request_poll();
                }
                Ok(None) => {}
                Err(e) => s.notice = e.to_string(),
            },
        );
    }
    pub fn poll_lut(&mut self, tx: &mut rune::Tx) -> bool {
        let Some(job) = &self.lut_job else {
            return false;
        };
        if !job.worker.is_finished() {
            tx.wake_after(std::time::Duration::from_millis(30));
            return false;
        }
        let job = self.lut_job.take().unwrap();
        match job.worker.join() {
            Ok(Ok(cube))
                if self.active_inspector_id().as_ref() == Some(&job.target)
                    && self
                        .effect_target(&job.target)
                        .is_some_and(|(o, ok)| ok && o.effects.iter().any(|e| e.kind == LUT)) =>
            {
                self.edit_effect(LUT, crate::EffectEdit::Look("Custom", Some(cube)));
                self.notice.clear();
            }
            Ok(Ok(_)) => {
                self.notice = "LUT import cancelled because the editing target changed.".into()
            }
            Ok(Err(e)) => self.notice = e,
            Err(_) => self.notice = "LUT import failed.".into(),
        }
        true
    }
}
