//! Zero-based random access to the first video track of a media file.
use bestsource_sys as sys;
use std::{
    ffi::{c_char, CString},
    io,
    path::Path,
    ptr::NonNull,
};

pub struct Video {
    source: NonNull<sys::Source>,
}

#[derive(Debug)]
pub struct Frame<'a> {
    pub width: usize,
    pub height: usize,
    /// Packed RGB24, top row first, without row padding.
    pub rgb: &'a [u8],
}

fn native_error(buffer: &[c_char]) -> io::Error {
    let bytes: Vec<_> = buffer
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    io::Error::other(String::from_utf8_lossy(&bytes).into_owned())
}

impl Video {
    /// Load or build the BestSource index for subsequent seeks.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path
            .as_ref()
            .to_str()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Expected a UTF-8 path"))?;
        let path = CString::new(path)?;
        let mut error = [0; 1024];
        // Both buffers remain live for the entire call. The source copies the path.
        let ptr = unsafe { sys::crocus_bs_open(path.as_ptr(), error.as_mut_ptr(), error.len()) };
        let source = NonNull::new(ptr).ok_or_else(|| native_error(&error))?;
        Ok(Self { source })
    }

    pub fn frame_count(&self) -> i64 {
        // The handle is owned until Drop and mutation requires exclusive access.
        unsafe { sys::crocus_bs_count(self.source.as_ptr()) }
    }

    /// Decode the indexed frame in presentation order, including on VFR inputs.
    pub fn seek(&mut self, index: i64) -> io::Result<Frame<'_>> {
        let count = self.frame_count();
        if !(0..count).contains(&index) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Frame {index} outside 0..{count}"),
            ));
        }
        let mut error = [0; 1024];
        let (mut width, mut height) = (0, 0);
        // Exclusive borrow protects the handle and its reusable pixel buffer.
        let data = unsafe {
            sys::crocus_bs_seek(
                self.source.as_ptr(),
                index,
                &mut width,
                &mut height,
                error.as_mut_ptr(),
                error.len(),
            )
        };
        if data.is_null() {
            return Err(native_error(&error));
        }
        let (width, height) = (width as usize, height as usize);
        // The bridge verifies the packed size fits a positive C int. The
        // returned borrow prevents seek and drop while the slice is in use.
        let rgb = unsafe { std::slice::from_raw_parts(data, width * height * 3) };
        Ok(Frame { width, height, rgb })
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        // Video is the sole owner of this successful open.
        unsafe { sys::crocus_bs_close(self.source.as_ptr()) }
    }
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

    #[test]
    fn random_seeks_match_sequential_decode() {
        let path = std::env::temp_dir().join(format!("crocus-vfr-{}.mkv", std::process::id()));
        let name = path.to_str().unwrap();
        // Vary the presentation intervals and reorder packets with B-frames.
        ffmpeg(&[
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
            "mpeg4",
            "-bf",
            "2",
            "-g",
            "12",
            "-n",
            name,
        ]);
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
        let mut video = Video::open(&path).unwrap();
        let size = 130 * 80 * 3;
        assert_eq!(reference.len(), 96 * size);
        assert_eq!(video.frame_count(), 96);
        for index in [95, 1, 0, 61, 11, 12, 13, 85, 61, 94, 95] {
            let frame = video.seek(index).unwrap();
            assert_eq!((frame.width, frame.height), (130, 80));
            let start = index as usize * size;
            assert!(
                frame.rgb == &reference[start..start + size],
                "wrong frame at {index}"
            );
        }
        for index in [-1, 96] {
            assert_eq!(
                video.seek(index).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        drop(video);
        std::fs::remove_file(path).unwrap();
    }
}
