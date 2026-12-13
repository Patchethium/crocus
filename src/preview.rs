use crate::video::Video;
use ffmpeg_next as ff;
use rune::{
    native_surface::{ByteFrame, Format},
    NativeSurface, Waker,
};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
};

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
    Opened(i64, f64),
    Frame(i64, ByteFrame),
    Failed(String),
}

pub struct Preview {
    pub surface: NativeSurface,
    pub shown: Option<i64>,
    pub size: (u32, u32),
    pub error: Option<String>,
    pub opening: &'static str,
    requests: Sender<i64>,
    events: Receiver<Event>,
    pending: bool,
    serial: u64,
    deterministic: bool,
}

fn decode(
    input: Input,
    requests: Receiver<i64>,
    send: impl Fn(Event),
) -> Result<(), Box<dyn std::error::Error>> {
    let path = match input {
        Input::File(path) => path,
        #[cfg(debug_assertions)]
        Input::Sample => crate::sample::movie()?,
    };
    ff::init()?;
    let mut video = Video::open(&path)?;
    let input = ff::format::input(&path)?;
    let rate = input
        .streams()
        .find(|s| s.parameters().medium() == ff::media::Type::Video)
        .map(|s| f64::from(s.avg_frame_rate()))
        .filter(|f| f.is_finite() && *f > 0.)
        .unwrap_or(30.);
    drop(input);
    send(Event::Opened(video.frame_count(), rate));
    for n in requests {
        let frame = video.seek(n)?;
        let mut bgra = Vec::with_capacity(frame.width * frame.height * 4);
        for pixel in frame.rgb.chunks_exact(3) {
            bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }
        send(Event::Frame(
            n,
            ByteFrame {
                width: frame.width as u32,
                height: frame.height as u32,
                format: Format::Bgra,
                color: Default::default(),
                planes: [bgra, Vec::new()],
            },
        ));
    }
    Ok(())
}

impl Preview {
    pub fn start(input: Input, wake: Waker) -> Self {
        let opening = match &input {
            Input::File(_) => "Opening video…",
            #[cfg(debug_assertions)]
            Input::Sample => "Preparing Big Buck Bunny… First use downloads 276 MB.",
        };
        let (requests, rx) = mpsc::channel();
        let (tx, events) = mpsc::channel();
        std::thread::spawn(move || {
            let send = |event| {
                if tx.send(event).is_ok() {
                    wake();
                }
            };
            if let Err(err) = decode(input, rx, &send) {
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
            error: None,
            opening,
            requests,
            events,
            pending: true,
            serial: 0,
            deterministic,
        }
    }

    // Exactly one outstanding decode. Paused scrubs discard stale frames;
    // during playback intermediate frames remain useful if decoding falls behind.
    pub fn update(&mut self, target: Option<i64>, playing: bool) -> Option<(i64, f64)> {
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
            Ok(Event::Opened(count, rate)) => return Some((count, rate)),
            Ok(Event::Frame(n, frame)) if target == Some(n) || playing => {
                self.size = (frame.width, frame.height);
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
