//! Zero-based random access to the first video track of a media file.
mod bestsource;
mod indexed;
mod packets;
mod tables;

use bestsource::BestSource;
use indexed::Indexed;
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    Tables,
    Packets,
    BestSource,
}

#[derive(Default)]
pub struct Progress {
    pub percent: std::sync::atomic::AtomicU8,
    pub cancelled: std::sync::atomic::AtomicBool,
}

enum Backend {
    Indexed(Box<Indexed>),
    BestSource(BestSource),
}

impl Backend {
    fn open(path: &Path, start: Method, progress: &Progress) -> io::Result<Self> {
        if start != Method::BestSource {
            if let Some(source) = Indexed::open(path, start) {
                return Ok(Self::Indexed(Box::new(source)));
            }
        }
        BestSource::open(path, progress).map(Self::BestSource)
    }
}

pub struct Video {
    path: PathBuf,
    backend: Backend,
    progress: std::sync::Arc<Progress>,
}

impl Video {
    #[cfg(test)]
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        Self::index(path, Default::default())
    }

    pub fn index(path: impl AsRef<Path>, progress: std::sync::Arc<Progress>) -> io::Result<Self> {
        let path = path.as_ref().to_owned();
        if path.to_str().is_none() || path.as_os_str().as_encoded_bytes().contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid video path",
            ));
        }
        let backend = Backend::open(&path, Method::Tables, &progress)?;
        Ok(Self {
            path,
            backend,
            progress,
        })
    }

    pub fn timing(&self, base: (i32, i32), duration: i64) -> (Vec<i64>, (i32, i32), i64) {
        match &self.backend {
            Backend::Indexed(source) => {
                (source.times.iter().map(|s| s.pts).collect(), base, duration)
            }
            Backend::BestSource(source) => source.timing(),
        }
    }

    pub fn frame_count(&self) -> i64 {
        match &self.backend {
            Backend::Indexed(source) => source.count(),
            Backend::BestSource(source) => source.frame_count(),
        }
    }

    pub fn seek(&mut self, index: i64) -> io::Result<Frame<'_>> {
        // A valid-looking index may still disagree with the decoder. Retry
        // on the next backend, never returning a neighbouring frame.
        while let Backend::Indexed(source) = &mut self.backend {
            if !(0..source.count()).contains(&index) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Frame outside video",
                ));
            }
            if source.decode(index as usize).is_ok() {
                break;
            }
            let fallback = match source.method {
                Method::Tables => Method::Packets,
                Method::Packets => Method::BestSource,
                Method::BestSource => unreachable!(),
            };
            self.backend = Backend::open(&self.path, fallback, &self.progress)?;
        }
        match &mut self.backend {
            Backend::Indexed(source) => Ok(source.frame()),
            Backend::BestSource(source) => source.seek(index),
        }
    }
}

#[derive(Debug)]
pub struct Frame<'a> {
    pub width: usize,
    pub height: usize,
    /// Packed RGB24, top row first, without row padding.
    pub rgb: &'a [u8],
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn ffmpeg(args: &[&str]) -> Vec<u8> {
        let output = Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }

    #[test]
    fn missing_media_returns_an_error() {
        assert!(Video::open("missing-crocus-test-video.mkv").is_err());
    }

    fn method(video: &Video) -> Method {
        match &video.backend {
            Backend::Indexed(source) => source.method,
            Backend::BestSource(_) => Method::BestSource,
        }
    }

    #[test]
    fn random_seeks_match_sequential_decode() {
        for (ext, codec, expected) in [
            ("mp4", "mpeg4", Method::Tables),
            ("mp4", "mpeg4", Method::Packets),
            ("mkv", "mpeg4", Method::Packets),
            ("mkv", "ffv1", Method::BestSource),
        ] {
            let path =
                std::env::temp_dir().join(format!("crocus-{codec}-{}.{ext}", std::process::id()));
            let name = path.to_str().unwrap();
            // Variable timestamps, row padding, and (for MPEG-4) B-frames.
            let mut args = vec![
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=130x80:rate=24",
                "-vf",
                "setpts=PTS+floor(N/3)",
                "-fps_mode",
                "vfr",
                "-frames:v",
                "96",
                "-c:v",
                codec,
            ];
            if codec == "mpeg4" {
                args.extend(["-bf", "2", "-g", "12"]);
            }
            if ext == "mp4" && expected == Method::Packets {
                args.extend(["-movflags", "frag_keyframe+empty_moov"]);
            }
            args.extend(["-n", name]);
            ffmpeg(&args);
            let reference = ffmpeg(&[
                "-i",
                name,
                "-fps_mode",
                "passthrough",
                "-pix_fmt",
                "rgb24",
                "-f",
                "rawvideo",
                "pipe:1",
            ]);
            if expected == Method::BestSource {
                use std::sync::{atomic::Ordering, Arc};
                let progress = Arc::new(Progress::default());
                progress.cancelled.store(true, Ordering::Relaxed);
                assert!(Video::index(&path, progress)
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("canceled"));
            }
            let mut video = Video::open(&path).unwrap();
            if expected == Method::BestSource {
                let (pts, base, _) = video.timing((0, 0), 0);
                assert!(base.0 > 0 && base.1 > 0);
                assert_eq!(pts.len(), 96);
                assert!(pts[3] - pts[2] > pts[2] - pts[1]);
            }
            let size = 130 * 80 * 3;
            assert_eq!(reference.len(), 96 * size);
            assert_eq!(video.frame_count(), 96);
            for index in [95, 1, 0, 61, 11, 12, 13, 85, 61, 94, 95] {
                let frame = video.seek(index).unwrap();
                assert_eq!((frame.width, frame.height), (130, 80));
                let start = index as usize * size;
                assert!(
                    frame.rgb == &reference[start..start + size],
                    "wrong frame at {index} in {name}"
                );
                assert_eq!(method(&video), expected, "after frame {index} in {name}");
            }
            for index in [-1, 96] {
                assert_eq!(
                    video.seek(index).unwrap_err().kind(),
                    io::ErrorKind::InvalidInput
                );
                assert_eq!(method(&video), expected);
            }
            if expected == Method::Tables {
                // Simulate an index disagreeing with the decoded PTS twice.
                for next in [Method::Packets, Method::BestSource] {
                    let Backend::Indexed(source) = &mut video.backend else {
                        panic!()
                    };
                    source.times[11].pts += 1;
                    assert!(video.seek(11).unwrap().rgb == &reference[11 * size..12 * size]);
                    assert_eq!(method(&video), next);
                }
            }
            drop(video);
            std::fs::remove_file(path).unwrap();
        }
    }
}
