// SPDX-License-Identifier: GPL-3.0-only
// The stand-in is based on igawa6's engine/host/tests/t_android_mavc.c.
//! A MediaCodec for the tests, for one thread. An H.264 decoder keeps as many pictures as its SPS allows, then gives them out by their times;
//! an AV1 decoder keeps [`AV1_KEEPS`], and its pictures have the last byte of their packet as luma.

use super::*;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::ffi::CStr;
use std::ptr::null_mut;

/// What a decoder was configured with.
#[derive(Default, Clone)]
pub struct Config {
    pub ints: BTreeMap<String, i32>,
    pub buffers: BTreeMap<String, Vec<u8>>,
}

impl Config {
    pub fn int(&self, key: &str) -> i32 {
        self.ints.get(key).copied().unwrap_or(0)
    }
    /// The SPS, without its start code.
    pub fn sps(&self) -> &[u8] {
        self.buffers.get("csd-0").map_or(&[], |sps| &sps[4..])
    }
}

thread_local! {
    /// Decoders made and configured since [`reset`], and the last configuration.
    pub static MADE: Cell<u32> = const { Cell::new(0) };
    pub static CONFIGURED: Cell<u32> = const { Cell::new(0) };
    pub static LAST: RefCell<Config> = RefCell::default();
    pub static AV1_KEEPS: Cell<usize> = const { Cell::new(0) };
    /// The name of the phone's AV1 decoder; `None`: it has none.
    pub static AV1_NAME: Cell<Option<&'static CStr>> = const { Cell::new(Some(c"c2.test.av1.decoder")) };
    /// After so many pictures out, taking one is an error.
    pub static FAILS_AFTER: Cell<Option<u32>> = const { Cell::new(None) };
    /// Decoders that are not deleted.
    pub static ALIVE: Cell<i32> = const { Cell::new(0) };
}

pub fn reset() {
    MADE.set(0);
    CONFIGURED.set(0);
    LAST.take();
}

#[derive(Default)]
struct Fake {
    config: Config,
    keep: usize,
    format_sent: bool,
    end: Option<bool>, // asked for, given
    waiting: Vec<(i64, u8)>,
    ready: VecDeque<(i64, u8)>,
    av1: bool,
    given: u32,
    input: Vec<u8>,
    output: Vec<u8>,
}

impl Fake {
    fn give(&mut self, keep: usize) {
        while self.waiting.len() > keep {
            let first = (0..self.waiting.len())
                .min_by_key(|&i| self.waiting[i].0)
                .unwrap();
            self.ready.push_back(self.waiting.swap_remove(first));
        }
    }
    fn picture(&self) -> usize {
        (self.config.int("width") * self.config.int("height") * 3 / 2) as usize
    }
}

unsafe fn text(s: *const c_char) -> String {
    unsafe { CStr::from_ptr(s) }.to_str().unwrap().to_owned()
}
unsafe fn format<'a>(f: Format) -> &'a mut Config {
    unsafe { &mut *f.cast::<Config>() }
}
unsafe fn codec<'a>(c: Codec) -> &'a mut Fake {
    unsafe { &mut *c.cast::<Fake>() }
}

#[unsafe(no_mangle)]
extern "C" fn AMediaFormat_new() -> Format {
    Box::into_raw(Box::<Config>::default()).cast()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AMediaFormat_delete(f: Format) -> i32 {
    drop(unsafe { Box::from_raw(f.cast::<Config>()) });
    0
}
#[unsafe(no_mangle)]
extern "C" fn AMediaFormat_setString(_: Format, _: *const c_char, _: *const c_char) {}
#[unsafe(no_mangle)]
unsafe extern "C" fn AMediaFormat_setInt32(f: Format, key: *const c_char, value: i32) {
    unsafe { format(f).ints.insert(text(key), value) };
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AMediaFormat_setBuffer(
    f: Format,
    k: *const c_char,
    p: *const c_void,
    n: usize,
) {
    let bytes = unsafe { std::slice::from_raw_parts(p.cast::<u8>(), n) };
    unsafe { format(f).buffers.insert(text(k), bytes.to_vec()) };
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AMediaFormat_getInt32(f: Format, key: *const c_char, to: *mut i32) -> bool {
    match unsafe { format(f).ints.get(&text(key)) } {
        Some(&value) => {
            unsafe { *to = value };
            true
        }
        None => false,
    }
}
#[unsafe(no_mangle)]
extern "C" fn AMediaFormat_getRect(
    _: Format,
    _: *const c_char,
    _: *mut i32,
    _: *mut i32,
    _: *mut i32,
    _: *mut i32,
) -> bool {
    false
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AMediaCodec_createDecoderByType(mime: *const c_char) -> Codec {
    let av1 = unsafe { text(mime) } == "video/av01";
    if av1 && AV1_NAME.get().is_none() {
        return null_mut();
    }
    MADE.set(MADE.get() + 1);
    ALIVE.set(ALIVE.get() + 1);
    let fake = Fake {
        av1,
        ..Fake::default()
    };
    Box::into_raw(Box::new(fake)).cast()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AMediaCodec_configure(
    c: Codec,
    f: *const c_void,
    _: *mut c_void,
    _: *mut c_void,
    _: u32,
) -> i32 {
    let (c, config) = unsafe { (codec(c), format(f.cast_mut()).clone()) };
    CONFIGURED.set(CONFIGURED.get() + 1);
    LAST.replace(config.clone());
    c.keep = if c.av1 {
        AV1_KEEPS.get()
    } else if config.int("low-latency") != 0 {
        0
    } else if let Some(kept) = crate::movie_avc::stream::tests::kept(config.sps()) {
        kept as usize
    } else {
        return -1;
    };
    c.config = config;
    c.output = vec![0; c.picture()];
    c.input = vec![0; 1 << 16];
    0
}
#[unsafe(no_mangle)]
extern "C" fn AMediaCodec_start(_: Codec) -> i32 {
    0
}
#[unsafe(no_mangle)]
extern "C" fn AMediaCodec_stop(_: Codec) -> i32 {
    0
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AMediaCodec_delete(c: Codec) -> i32 {
    ALIVE.set(ALIVE.get() - 1);
    drop(unsafe { Box::from_raw(c.cast::<Fake>()) });
    0
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AMediaCodec_flush(c: Codec) -> i32 {
    let c = unsafe { codec(c) };
    c.waiting.clear();
    c.ready.clear();
    c.end = None;
    0
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AMediaCodec_getName(c: Codec, name: *mut *mut c_char) -> i32 {
    let av1 = AV1_NAME.get().filter(|_| unsafe { codec(c) }.av1);
    unsafe { *name = av1.unwrap_or(c"c2.test.avc.decoder").as_ptr().cast_mut() };
    0
}
#[unsafe(no_mangle)]
extern "C" fn AMediaCodec_releaseName(_: Codec, _: *mut c_char) {}
#[unsafe(no_mangle)]
unsafe extern "C" fn AMediaCodec_dequeueInputBuffer(c: Codec, _: i64) -> isize {
    if unsafe { codec(c) }.end.is_some() {
        -1
    } else {
        0
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AMediaCodec_getInputBuffer(c: Codec, _: usize, size: *mut usize) -> *mut u8 {
    let c = unsafe { codec(c) };
    unsafe { *size = c.input.len() };
    c.input.as_mut_ptr()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AMediaCodec_queueInputBuffer(
    c: Codec,
    _: usize,
    _: i64,
    size: usize,
    pts: u64,
    flags: u32,
) -> i32 {
    let c = unsafe { codec(c) };
    if flags & EOS != 0 {
        c.give(0);
        c.end = Some(false);
    } else if size > 0 {
        c.waiting.push((pts as i64, c.input[size - 1]));
        c.give(c.keep);
    }
    0
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AMediaCodec_dequeueOutputBuffer(c: Codec, info: *mut Info, _: i64) -> isize {
    let c = unsafe { codec(c) };
    if !c.format_sent && (!c.ready.is_empty() || c.end.is_some()) {
        c.format_sent = true;
        return FORMAT_CHANGED;
    }
    if !c.ready.is_empty() && FAILS_AFTER.get().is_some_and(|n| c.given >= n) {
        return -10000;
    }
    let (size, pts, flags) = if let Some((pts, luma)) = c.ready.pop_front() {
        c.given += 1;
        if c.av1 {
            let samples = c.output.len() * 2 / 3;
            c.output[..samples].fill(luma);
            c.output[samples..].fill(128);
        }
        (c.picture() as i32, pts, 0)
    } else if c.end == Some(false) {
        c.end = Some(true);
        (0, 0, EOS)
    } else {
        return -1;
    };
    let offset = 0;
    unsafe {
        *info = Info {
            offset,
            size,
            pts,
            flags,
        }
    };
    1
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AMediaCodec_getOutputBuffer(c: Codec, _: usize, size: *mut usize) -> *mut u8 {
    let c = unsafe { codec(c) };
    unsafe { *size = c.output.len() };
    if c.output.is_empty() {
        return null_mut();
    }
    c.output.as_mut_ptr()
}
#[unsafe(no_mangle)]
extern "C" fn AMediaCodec_releaseOutputBuffer(_: Codec, _: usize, _: bool) -> i32 {
    0
}
#[unsafe(no_mangle)]
unsafe extern "C" fn AMediaCodec_getOutputFormat(c: Codec) -> Format {
    let config = &unsafe { codec(c) }.config;
    let mut out = Config::default();
    for key in ["width", "height"] {
        out.ints.insert(key.into(), config.int(key));
    }
    out.ints.insert("color-format".into(), 21);
    Box::into_raw(Box::new(out)).cast()
}
