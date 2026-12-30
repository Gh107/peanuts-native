// SPDX-License-Identifier: GPL-3.0-only
//! dav1d (`third_party/dav1d`), the AV1 decoder on the CPU. The layouts are those of its headers on arm64 and x86-64, which
//! `tests/test_media_abi.py` compares.

use rt_config::log::log;
use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::mem::zeroed;
use std::ptr::{copy_nonoverlapping, null_mut};

#[cfg(test)]
pub(crate) mod fake;

/// It has no room for a packet before a picture is taken, or no picture before another packet.
pub(super) const AGAIN: c_int = -libc::EAGAIN;

/// `Dav1dSettings`.
#[repr(C)]
struct Settings {
    threads: c_int,
    frame_delay: c_int,
    _choices: [c_int; 4],
    _allocator: [*mut c_void; 3],
    log_cookie: *mut c_void,
    log: Option<unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void)>,
    _rest: [u64; 4],
}

/// `Dav1dData`: a packet, which dav1d takes piece by piece.
#[repr(C)]
pub(super) struct Data {
    at: *const u8,
    left: usize,
    _reference: *mut c_void,
    time: i64,
    _properties: [u64; 5],
}

/// The fields of `Dav1dSequenceHeader` that are read.
#[repr(C)]
pub(super) struct Sequence {
    _before: [c_uint; 6],
    pub matrix: c_uint,
    _between: [u8; 5],
    pub full_range: u8,
}

/// `Dav1dPicture`.
#[repr(C)]
pub(super) struct Raw {
    pub sequence: *const Sequence,
    _frame: *const c_void,
    pub planes: [*const u8; 3],
    /// Of the luma, and of the two others.
    pub strides: [isize; 2],
    pub width: c_int,
    pub height: c_int,
    pub layout: c_int,
    pub bits: c_int,
    pub time: i64,
    _rest: [u64; 24],
}

// tests/native/t_media_abi.c has these numbers of the headers.
const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<Settings>() == 96 && offset_of!(Settings, log) == 56);
    assert!(size_of::<Data>() == 72 && offset_of!(Data, time) == 24);
    assert!(size_of::<Raw>() == 272 && offset_of!(Raw, width) == 56 && offset_of!(Raw, time) == 72);
    assert!(offset_of!(Sequence, matrix) == 24 && offset_of!(Sequence, full_range) == 33);
};

unsafe extern "C" {
    safe fn dav1d_version() -> *const c_char;
    fn dav1d_default_settings(settings: *mut Settings);
    fn dav1d_open(context: *mut *mut c_void, settings: *const Settings) -> c_int;
    fn dav1d_close(context: *mut *mut c_void);
    fn dav1d_flush(context: *mut c_void);
    fn dav1d_send_data(context: *mut c_void, data: *mut Data) -> c_int;
    fn dav1d_get_picture(context: *mut c_void, picture: *mut Raw) -> c_int;
    fn dav1d_picture_unref(picture: *mut Raw);
    fn dav1d_data_create(data: *mut Data, size: usize) -> *mut u8;
    fn dav1d_data_unref(data: *mut Data);
    fn vsnprintf(
        text: *mut c_char,
        size: usize,
        format: *const c_char,
        arguments: *mut c_void,
    ) -> c_int;
}

pub(super) fn version() -> String {
    // SAFETY: a literal of the library's.
    unsafe { CStr::from_ptr(dav1d_version()) }
        .to_string_lossy()
        .into_owned()
}

/// dav1d's messages. The third argument is C's va_list: an array on x86-64, a structure passed by its address on arm64, so an address both
/// times.
unsafe extern "C" fn message(_: *mut c_void, format: *const c_char, arguments: *mut c_void) {
    let mut text = [0u8; 256];
    // SAFETY: what dav1d hands over, as C's printf takes it; the text ends with a 0.
    unsafe { vsnprintf(text.as_mut_ptr().cast(), text.len(), format, arguments) };
    let text = CStr::from_bytes_until_nul(&text).unwrap_or_default();
    let text = text.to_string_lossy();
    log(format_args!(
        "[movie] dav1d: {}",
        text.strip_suffix('\n').unwrap_or(&text)
    ));
}

/// An open decoder.
pub(super) struct Dav1d(*mut c_void);
// SAFETY: dav1d binds a context to no thread; it is used by one at a time.
unsafe impl Send for Dav1d {}

impl Dav1d {
    pub(super) fn open(threads: i32, frame_delay: i32) -> Option<Self> {
        let mut context = null_mut();
        // SAFETY: the settings are written before they are read, and copied.
        unsafe {
            let mut settings = zeroed();
            dav1d_default_settings(&mut settings);
            settings.threads = threads;
            settings.frame_delay = frame_delay;
            settings.log_cookie = null_mut();
            settings.log = Some(message);
            (dav1d_open(&mut context, &settings) == 0).then_some(Self(context))
        }
    }

    pub(super) fn flush(&mut self) {
        // SAFETY: open, here and below.
        unsafe { dav1d_flush(self.0) };
    }

    /// Gives it what is left of a packet: 0, [`AGAIN`] or an error.
    pub(super) fn send(&mut self, packet: &mut Data) -> c_int {
        unsafe { dav1d_send_data(self.0, packet) }
    }

    /// The next picture, [`AGAIN`] or an error.
    pub(super) fn picture(&mut self) -> Result<Picture, c_int> {
        // SAFETY: a zeroed picture is an empty one.
        unsafe {
            let mut raw = zeroed();
            match dav1d_get_picture(self.0, &mut raw) {
                0 => Ok(Picture(raw)),
                error => Err(error),
            }
        }
    }
}

impl Drop for Dav1d {
    fn drop(&mut self) {
        // SAFETY: closed once.
        unsafe { dav1d_close(&mut self.0) };
    }
}

impl Data {
    /// dav1d's own copy of a packet; `None` without memory.
    pub(super) fn copy(packet: &[u8], time: i64) -> Option<Self> {
        // SAFETY: a zeroed packet is an empty one; the buffer has the packet's size.
        unsafe {
            let mut data: Self = zeroed();
            let to = dav1d_data_create(&mut data, packet.len());
            if to.is_null() {
                return None;
            }
            copy_nonoverlapping(packet.as_ptr(), to, packet.len());
            data.time = time;
            Some(data)
        }
    }

    pub(super) fn left(&self) -> usize {
        self.left
    }
}

impl Drop for Data {
    fn drop(&mut self) {
        // SAFETY: made by dav1d, or empty since dav1d took it.
        unsafe { dav1d_data_unref(self) };
    }
}

/// A picture of dav1d's, whose planes stay until it is dropped.
pub(super) struct Picture(Raw);
// SAFETY: its memory is counted by dav1d, on any thread.
unsafe impl Send for Picture {}

impl Picture {
    pub(super) fn raw(&self) -> &Raw {
        &self.0
    }

    pub(super) fn sequence(&self) -> &Sequence {
        // SAFETY: every picture holds the header it was decoded with.
        unsafe { &*self.0.sequence }
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        // SAFETY: given back once.
        unsafe { dav1d_picture_unref(&mut self.0) };
    }
}
