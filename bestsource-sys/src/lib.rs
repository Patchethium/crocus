//! Raw bindings to the CPU video subset of BestSource.
use std::ffi::{c_char, c_int};

#[repr(C)]
pub struct Source {
    _private: [u8; 0],
}

unsafe extern "C" {
    /// # Safety
    /// Pass a NUL-terminated UTF-8 path and a writable error buffer of
    /// `capacity` bytes (at least one). Close non-null results exactly once.
    pub fn crocus_bs_open(path: *const c_char, error: *mut c_char, capacity: usize) -> *mut Source;
    /// # Safety
    /// The source must be exclusively owned and returned by crocus_bs_open.
    pub fn crocus_bs_close(source: *mut Source);
    /// # Safety
    /// The source must be live and idle.
    pub fn crocus_bs_count(source: *const Source) -> i64;
    /// # Safety
    /// Pass an exclusive live source, writable dimensions and a writable
    /// error buffer of at least one byte. Non-null results are width * height
    /// packed RGB24 pixels valid until the next seek or close.
    pub fn crocus_bs_seek(
        source: *mut Source,
        index: i64,
        width: *mut c_int,
        height: *mut c_int,
        error: *mut c_char,
        capacity: usize,
    ) -> *const u8;
}
