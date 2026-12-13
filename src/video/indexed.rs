use super::{packets, tables, Frame, Method};
use ff::{codec, ffi, format, frame, Error, Packet};
use ffmpeg_next as ff;
use std::path::Path;

pub(super) struct Sample {
    pub pts: i64,
    pub key: bool,
}

pub(super) struct Indexed {
    input: format::context::Input,
    stream: usize,
    decoder: ff::decoder::Video,
    pub(super) times: Vec<Sample>,
    pub(super) method: Method,
    next: Option<usize>,
    rgb: Vec<u8>,
    dimensions: (usize, usize),
    scaler: Scaler,
}

impl Indexed {
    pub fn open(path: &Path, start: Method) -> Option<Self> {
        let mut input = format::input(&path).ok()?;
        let stream = input
            .streams()
            .find(|s| s.parameters().medium() == ff::media::Type::Video)?;
        // Restrict the one-picture-per-sample assumption to common codecs.
        // Raw streams, field pictures and ambiguous timing need BestSource.
        use codec::Id::{H264, HEVC, MPEG2VIDEO, MPEG4};
        if !matches!(stream.parameters().id(), H264 | HEVC | MPEG4 | MPEG2VIDEO) {
            return None;
        }
        let index = stream.index();
        let expected = stream.frames();
        let mut context = codec::Context::from_parameters(stream.parameters()).ok()?;
        context.set_threading(codec::threading::Config {
            kind: codec::threading::Type::Frame,
            count: 0,
        });
        let decoder = context.decoder().video().ok()?;
        let table =
            if start == Method::Tables && input.format().name().split(',').any(|s| s == "mov") {
                tables::timestamps(path, &stream).and_then(|t| validate(t, expected))
            } else {
                None
            };
        let (method, times) = match table {
            Some(times) => (Method::Tables, times),
            None => (
                Method::Packets,
                validate(packets::timestamps(&mut input, index)?, expected)?,
            ),
        };
        Some(Self {
            input,
            stream: index,
            decoder,
            times,
            method,
            next: None,
            rgb: Vec::new(),
            dimensions: (0, 0),
            scaler: Scaler::new()?,
        })
    }

    pub fn count(&self) -> i64 {
        self.times.len() as i64
    }

    fn send_next(&mut self) -> Result<(), Error> {
        loop {
            let mut packet = Packet::empty();
            match packet.read(&mut self.input) {
                Ok(()) if packet.stream() != self.stream => continue,
                Ok(()) if packet.is_corrupt() => return Err(Error::InvalidData),
                Ok(()) => return self.decoder.send_packet(&packet),
                Err(Error::Eof) => return self.decoder.send_eof(),
                Err(e) => return Err(e),
            }
        }
    }

    pub fn decode(&mut self, index: usize) -> Result<(), Error> {
        let mut expected = self.next.take().filter(|&n| n <= index && index - n <= 10);
        if expected.is_none() {
            // av_seek_frame takes stream ticks when given a stream index.
            // Seeking in AV_TIME_BASE units would round some VFR timestamps.
            // MOV may seek by DTS. A B-frame immediately before an I-frame
            // can have a PTS later than that I-frame's DTS.
            let anchor = self.times[..=index]
                .iter()
                .rev()
                .find(|s| s.key)
                .ok_or(Error::InvalidData)?;
            let result = unsafe {
                ffi::av_seek_frame(
                    self.input.as_mut_ptr(),
                    self.stream as i32,
                    anchor.pts,
                    ffi::AVSEEK_FLAG_BACKWARD,
                )
            };
            if result < 0 {
                return Err(Error::from(result));
            }
            self.decoder.flush();
        }
        let mut decoded = frame::Video::empty();
        loop {
            match self.decoder.receive_frame(&mut decoded) {
                Err(Error::Other { errno }) if errno == ff::error::EAGAIN => {
                    self.send_next()?;
                    continue;
                }
                Err(e) => return Err(e),
                Ok(()) => {}
            }
            if decoded.is_corrupt() || decoded.is_interlaced() {
                return Err(Error::InvalidData);
            }
            let pts = decoded.pts().ok_or(Error::InvalidData)?;
            let current = match expected {
                Some(n) => n,
                None => self
                    .times
                    .binary_search_by_key(&pts, |s| s.pts)
                    .map_err(|_| Error::InvalidData)?,
            };
            if current > index || self.times[current].pts != pts {
                return Err(Error::InvalidData);
            }
            if current == index {
                break;
            }
            expected = Some(current + 1);
        }
        let (w, h) = (decoded.width(), decoded.height());
        let out = self.scaler.convert(&decoded)?;
        self.dimensions = (w as usize, h as usize);
        self.rgb.clear();
        for row in out.data(0).chunks_exact(out.stride(0)).take(h as usize) {
            self.rgb.extend_from_slice(&row[..w as usize * 3]);
        }
        self.next = Some(index + 1);
        Ok(())
    }

    pub fn frame(&self) -> Frame<'_> {
        Frame {
            width: self.dimensions.0,
            height: self.dimensions.1,
            rgb: &self.rgb,
        }
    }
}

fn validate(mut times: Vec<Sample>, expected: i64) -> Option<Vec<Sample>> {
    if times.is_empty() || (expected > 0 && times.len() as i64 != expected) {
        return None;
    }
    times.sort_unstable_by_key(|s| s.pts);
    if !times[0].key
        || times[0].pts == ffi::AV_NOPTS_VALUE
        || times.windows(2).any(|w| w[0].pts == w[1].pts)
    {
        return None;
    }
    Some(times)
}

// Use the same frame-aware color conversion as the BestSource bridge.
// The legacy sws_scale API ignores frame colorspace and range metadata.
struct Scaler(*mut ffi::SwsContext);

impl Scaler {
    fn new() -> Option<Self> {
        let ptr = unsafe { ffi::sws_alloc_context() };
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    fn convert(&mut self, input: &frame::Video) -> Result<frame::Video, Error> {
        let mut rgb = frame::Video::empty();
        rgb.set_width(input.width());
        rgb.set_height(input.height());
        rgb.set_format(format::Pixel::RGB24);
        // The context is exclusively owned. sws_scale_frame allocates
        // the output buffers, which the returned AVFrame owns.
        let status = unsafe { ffi::sws_scale_frame(self.0, rgb.as_mut_ptr(), input.as_ptr()) };
        if status < 0 {
            return Err(Error::from(status));
        }
        Ok(rgb)
    }
}

impl Drop for Scaler {
    fn drop(&mut self) {
        unsafe { ffi::sws_free_context(&mut self.0) }
    }
}
