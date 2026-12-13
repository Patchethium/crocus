//! Project time is measured in whole frames. Source time stays in presentation ticks.
use rune::TextEdit;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub size: (u32, u32),
    pub rate: (i32, i32),
    pub audio: u32,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            size: (1920, 1080),
            rate: (30, 1),
            audio: 48000,
        }
    }
}
impl Settings {
    pub fn fps(self) -> f64 {
        self.rate.0 as f64 / self.rate.1 as f64
    }
    pub fn fields(self) -> [TextEdit; 4] {
        let (n, d) = self.rate;
        [
            self.size.0.to_string(),
            self.size.1.to_string(),
            if d == 1 {
                n.to_string()
            } else {
                format!("{n}/{d}")
            },
            self.audio.to_string(),
        ]
        .map(TextEdit::new)
    }
    pub fn parse(fields: &[TextEdit; 4]) -> Option<Self> {
        let [w, h, f, a] = fields.each_ref().map(|v| v.text.trim());
        let (n, d) = f.split_once('/').unwrap_or((f, "1"));
        let s = Self {
            size: (w.parse().ok()?, h.parse().ok()?),
            rate: (n.parse().ok()?, d.parse().ok()?),
            audio: a.parse().ok()?,
        };
        ((1..=65536).contains(&s.size.0)
            && (1..=65536).contains(&s.size.1)
            && s.rate.1 > 0
            && (1.0..=1000.).contains(&s.fps())
            && (8000..=384000).contains(&s.audio))
        .then_some(s)
    }
}

pub struct Media {
    pub path: PathBuf,
    pub format: String,
    pub settings: Settings,
    pub timing: Timing,
    pub cursor: i64,
    pub first: i64,
    pub end: i64,
}

impl Media {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}

// Last entry is the exclusive end. All other entries are relative to frame zero.
pub struct Timing {
    ticks: Vec<i64>,
    base: (i32, i32),
}
impl Timing {
    pub fn new(mut pts: Vec<i64>, base: (i32, i32), duration: i64, rate: (i32, i32)) -> Self {
        let first = pts[0];
        if first == i64::MIN
            || base.0 <= 0
            || base.1 <= 0
            || pts.windows(2).any(|w| w[0] >= w[1])
            || pts.last().unwrap().checked_sub(first).is_none()
        {
            // Untimed streams can only be placed at their nominal rate.
            return Self {
                ticks: (0..=pts.len() as i64).collect(),
                base: (rate.1, rate.0),
            };
        }
        for t in &mut pts {
            *t -= first;
        }
        let last = *pts.last().unwrap();
        let interval = ((base.1 as i64 * rate.1 as i64) / (base.0 as i64 * rate.0 as i64)).max(1);
        pts.push(if duration > last {
            duration
        } else {
            last.saturating_add(interval)
        });
        Self { ticks: pts, base }
    }
    pub fn count(&self) -> i64 {
        self.ticks.len() as i64 - 1
    }
    pub fn seconds(&self, frame: i64) -> f64 {
        self.ticks[frame as usize] as f64 * self.base.0 as f64 / self.base.1 as f64
    }
    fn scale(&self, rate: (i32, i32)) -> (i128, i128) {
        (
            self.base.0 as i128 * rate.0 as i128,
            self.base.1 as i128 * rate.1 as i128,
        )
    }
    // Round up to include every project sample strictly before the out point.
    pub fn length(&self, first: i64, end: i64, rate: (i32, i32)) -> i64 {
        let (n, d) = self.scale(rate);
        let dt = self.ticks[end as usize] - self.ticks[first as usize];
        ((dt as i128 * n + d - 1) / d).max(1) as i64
    }
    pub fn preroll(&self, first: i64, rate: (i32, i32)) -> i64 {
        let (n, d) = self.scale(rate);
        (self.ticks[first as usize] as i128 * n / d) as i64
    }
    pub fn frame(&self, anchor: i64, delta: i64, rate: (i32, i32)) -> i64 {
        let (n, d) = self.scale(rate);
        let time = self.ticks[anchor as usize] as i128 * n + delta as i128 * d;
        self.ticks[..self.count() as usize]
            .partition_point(|&t| t as i128 * n <= time)
            .saturating_sub(1) as i64
    }
}

#[derive(Clone, Copy)]
pub struct Binding {
    pub source: u64,
    pub anchor: i64,
    // Rune trims source_in in project frames. Keep the original phase across cuts.
    pub preroll: i64,
}
