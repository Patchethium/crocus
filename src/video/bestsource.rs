use super::{Frame, Progress};
use std::{ffi::c_void, sync::atomic::Ordering};

unsafe extern "C" fn report(data: *mut c_void, pos: i64, size: i64) -> bool {
    // BestSource invokes this only during the synchronous constructor.
    let progress = unsafe { &*data.cast::<Progress>() };
    if size > 0 && pos >= 0 {
        progress.percent.store(
            ((pos as i128 * 100 / size as i128).min(100)) as u8,
            Ordering::Relaxed,
        );
    }
    !progress.cancelled.load(Ordering::Relaxed)
}
use bestsource_sys as sys;
use std::{
    ffi::{c_char, CString},
    io,
    path::Path,
    ptr::NonNull,
};

pub struct BestSource {
    source: NonNull<sys::Source>,
}

fn native_error(buffer: &[c_char]) -> io::Error {
    let bytes: Vec<_> = buffer
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    io::Error::other(String::from_utf8_lossy(&bytes).into_owned())
}

impl BestSource {
    /// Load or build the BestSource index for subsequent seeks.
    pub fn open(path: impl AsRef<Path>, progress: &Progress) -> io::Result<Self> {
        let path = path
            .as_ref()
            .to_str()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Expected a UTF-8 path"))?;
        let path = CString::new(path)?;
        let mut error = [0; 1024];
        // Both buffers remain live for the entire call. The source copies the path.
        let ptr = unsafe {
            sys::crocus_bs_open(
                path.as_ptr(),
                report,
                std::ptr::from_ref(progress).cast_mut().cast(),
                error.as_mut_ptr(),
                error.len(),
            )
        };
        let source = NonNull::new(ptr).ok_or_else(|| native_error(&error))?;
        Ok(Self { source })
    }

    pub fn timing(&self) -> (Vec<i64>, (i32, i32), i64) {
        let (mut num, mut den, mut duration) = (0, 0, 0);
        // The source stays live and indices are bounded by its frame count.
        unsafe {
            sys::crocus_bs_timing(self.source.as_ptr(), &mut num, &mut den, &mut duration);
            let pts = (0..self.frame_count())
                .map(|i| sys::crocus_bs_pts(self.source.as_ptr(), i))
                .collect();
            (pts, (num, den), duration)
        }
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

impl Drop for BestSource {
    fn drop(&mut self) {
        // Video is the sole owner of this successful open.
        unsafe { sys::crocus_bs_close(self.source.as_ptr()) }
    }
}
