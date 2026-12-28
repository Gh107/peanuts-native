// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Android AVC decoder, ported from engine/host/plat/movie_avc_android.c.
//! One owner calls the decoder serially; only `mavc_colour` may run beside it.
//! MediaCodec outputs presentation order, so the queue contains only pictures
//! already ready for the guest.
mod ndk;
use crate::movie_colour::pn_hz_movie_h264_colour;
use crate::movie_picture::*;
use ndk::*;
use std::{
    collections::VecDeque,
    ffi::{CStr, c_char},
    io::Write,
    ptr::{self, null_mut},
    sync::atomic::{AtomicI32, Ordering::Relaxed},
};

const QUEUE: usize = 16;
const HOLD_LIMIT: usize = 48 << 20;
const START: [u8; 4] = [0, 0, 0, 1];
const MIME: &CStr = c"video/avc";

// android/av_android.h owns the SPS parser, slice history and RGBA conversion.
// The caller supplies its inline functions and game profile (hle_movie_avc.h).
#[repr(C)]
struct Meter {
    header: [u32; 8],
    refs: u32,
    dimensions: [u32; 3],
    vui: [i32; 3],
    own_reorder: u32,
    own_decbuf: u32,
    pps_id: u32,
    dpb: u32,
    bottom: i32,
    prev_msb: i32,
    prev_lsb: i32,
    poc: [i32; 64],
    pts: [i64; 64],
    history: i32,
    depth_poc: i32,
    depth_pts: i32,
    pictures: i32,
    bad: i32,
}
const _: () = {
    use std::mem::offset_of;
    assert!(size_of::<Meter>() == 880);
    assert!(offset_of!(Meter, refs) == 32);
    assert!(offset_of!(Meter, own_reorder) == 60);
    assert!(offset_of!(Meter, dpb) == 72);
    assert!(offset_of!(Meter, prev_msb) == 80);
    assert!(offset_of!(Meter, prev_lsb) == 84);
    assert!(offset_of!(Meter, history) == 856);
    assert!(offset_of!(Meter, depth_poc) == 860);
    assert!(offset_of!(Meter, depth_pts) == 864);
    assert!(offset_of!(Meter, pictures) == 868);
    assert!(offset_of!(Meter, bad) == 872);
};

type Size = unsafe extern "C" fn(*const u8, usize, *mut i32, *mut i32) -> i32;
type InOrder = unsafe extern "C" fn(*const u8, usize) -> i32;
type Rewrite = unsafe extern "C" fn(*const u8, usize, u32, u32, *mut u8, usize) -> usize;
type Start = unsafe extern "C" fn(*mut Meter, *const u8, usize, *const u8, usize) -> i32;
type Measure = unsafe extern "C" fn(*mut Meter, *const u8, usize, i64) -> i32;
type Convert = unsafe extern "C" fn(*const u8, *const u8, i32, i32, i32, *mut u8, i32, i32, i32);
struct Helpers {
    size: Size,
    in_order: InOrder,
    rewrite: Rewrite,
    start: Start,
    measure: Measure,
    convert: Convert,
}

#[derive(Default, Clone, PartialEq)]
struct Sets {
    sps: Vec<u8>,
    pps: Vec<u8>,
}
struct Packet {
    bytes: Vec<u8>,
    pts: i64,
    picture: bool,
}
struct Picture {
    bytes: Vec<u8>,
    w: usize,
    h: usize,
    pts: i64,
}
enum Reorder {
    Original,
    Holding(Sets),
    Bound { limit: i32, over: bool },
}
struct Decoder {
    api: Helpers,
    low_latency: bool,
    auto: bool,
    sets: Sets,
    colour: AtomicI32, // matrix | full << 2 of the last SPS, -1 before one: read off the decoder's thread
    dirty: bool,
    meter: Meter,
    mode: Reorder,
    failed: bool,
    held: Vec<Packet>,
    held_bytes: usize,
    scratch: Vec<u8>,
    codec: Codec,
    name: String,
    width: i32,
    height: i32,
    layout: PnHzYuvLayout,
    bt709: bool,
    full: bool,
    rgba: bool,
    queue: VecDeque<Picture>,
    pending: usize,
    sent: bool,
    done: bool,
    in_order: bool,
    misses: u8,
    red: bool,
    red_fmt: bool,
    why: String,
}
fn log(msg: std::fmt::Arguments<'_>) {
    // One write, so that C's lines do not land in the middle of it.
    let _ = std::io::stderr().write_all(format!("[dm] {msg}\n").as_bytes());
}
macro_rules! warn_once {
    ($flag:expr, $($arg:tt)*) => {
        if !$flag {
            $flag = true;
            log(format_args!($($arg)*));
        }
    };
}
fn layout(w: i32, h: i32) -> PnHzYuvLayout {
    PnHzYuvLayout {
        kind: PN_HZ_YUV_NV12,
        stride: w,
        slice: h,
        left: 0,
        top: 0,
        width: w,
        height: h,
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn mavc_create(
    low: i32,
    auto: *const c_char,
    size: Size,
    in_order: InOrder,
    rewrite: Rewrite,
    start: Start,
    measure: Measure,
    convert: Convert,
) -> *mut Decoder {
    Box::into_raw(Box::new(Decoder {
        api: Helpers {
            size,
            in_order,
            rewrite,
            start,
            measure,
            convert,
        },
        low_latency: low != 0,
        auto: auto.is_null() || unsafe { *auto } != 48,
        sets: Sets::default(),
        colour: AtomicI32::new(-1),
        dirty: false,
        meter: unsafe { std::mem::zeroed() },
        mode: Reorder::Original,
        failed: false,
        held: vec![],
        held_bytes: 0,
        scratch: vec![],
        codec: null_mut(),
        name: String::new(),
        width: 0,
        height: 0,
        layout: layout(0, 0),
        bt709: false,
        full: false,
        rgba: false,
        queue: VecDeque::with_capacity(QUEUE),
        pending: 0,
        sent: false,
        done: false,
        in_order: false,
        misses: 0,
        red: false,
        red_fmt: false,
        why: String::new(),
    }))
}

// Annex B start codes or four-byte big-endian lengths.
fn nals<'a>(p: &'a [u8], mut visit: impl FnMut(&'a [u8])) {
    let next = |i: usize| {
        p[i..]
            .windows(3)
            .position(|w| w == [0, 0, 1])
            .map_or(p.len(), |j| i + j)
    };
    let mut i = next(0);
    if i <= 1 && i < p.len() {
        while i < p.len() {
            let begin = i + 3;
            i = next(begin);
            let mut end = i;
            while end > begin && p[end - 1] == 0 {
                end -= 1
            }
            if end > begin {
                visit(&p[begin..end])
            }
        }
    } else {
        let mut rest = p;
        while rest.len() >= 4 {
            let n = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
            rest = &rest[4..];
            if n == 0 || n > rest.len() {
                break;
            }
            visit(&rest[..n]);
            rest = &rest[n..];
        }
    }
}
impl Decoder {
    fn keep(&mut self, nal: &[u8]) {
        if nal.len() > 512 {
            warn_once!(
                self.red,
                "[RED] movie: AVC parameter set of {} bytes, too long",
                nal.len()
            );
            return;
        }
        let sps = nal[0] & 31 == 7;
        let dst = if sps {
            &mut self.sets.sps
        } else {
            &mut self.sets.pps
        };
        if dst == nal {
            return;
        }
        dst.clear();
        dst.extend_from_slice(nal);
        self.dirty = true;
        if sps {
            self.failed = false;
            let (mut matrix, mut full) = (0, 0);
            let read =
                unsafe { pn_hz_movie_h264_colour(nal.as_ptr(), nal.len(), &mut matrix, &mut full) };
            self.colour
                .store(if read { matrix | full << 2 } else { -1 }, Relaxed)
        }
    }
    fn reset_io(&mut self) {
        self.pending = 0;
        self.sent = false;
        self.done = false;
    }
    fn close(&mut self) {
        if !self.codec.is_null() {
            unsafe {
                AMediaCodec_stop(self.codec);
                AMediaCodec_delete(self.codec);
            }
            self.codec = null_mut();
        }
        self.reset_io();
    }
    fn discard(&mut self) {
        self.held.clear();
        self.held_bytes = 0;
        self.meter.history = 0;
        self.meter.prev_msb = 0;
        self.meter.prev_lsb = 0;
        self.queue.clear();
        if !self.codec.is_null() && (self.pending > 0 || self.sent) {
            unsafe {
                AMediaCodec_flush(self.codec);
            }
        }
        self.reset_io();
    }
    fn open(&mut self, mut bound: Option<i32>) -> bool {
        self.close();
        let Sets { sps, pps } = &self.sets;
        if sps.is_empty() || pps.is_empty() {
            warn_once!(self.red, "[RED] movie: AVC has no SPS / PPS, no pictures");
            return false;
        }
        let (mut w, mut h) = (1920, 1080);
        if unsafe { (self.api.size)(sps.as_ptr(), sps.len(), &mut w, &mut h) } == 0 {
            warn_once!(
                self.red,
                "[RED] movie: AVC SPS size not readable, configuring 1920\u{d7}1080"
            );
        }
        let c = unsafe { AMediaCodec_createDecoderByType(MIME.as_ptr()) };
        if c.is_null() {
            warn_once!(
                self.red,
                "[RED] movie: the phone has no H.264 decoder (video/avc), no pictures"
            );
            return false;
        }
        let mut csd = [0u8; 604];
        csd[..4].copy_from_slice(&START);
        let mut n = 0;
        if let Some(limit) = bound {
            let buffering = (self.meter.refs + limit as u32).min(self.meter.dpb);
            n = unsafe {
                (self.api.rewrite)(
                    sps.as_ptr(),
                    sps.len(),
                    limit as u32,
                    buffering,
                    csd[4..].as_mut_ptr(),
                    600,
                )
            };
            if n == 0 {
                bound = None;
                self.why =
                    "as the stream's SPS gives it: the SPS could not take the measured bound".into()
            }
        }
        if n == 0 {
            n = sps.len();
            csd[4..4 + n].copy_from_slice(sps)
        }
        self.mode = bound.map_or(Reorder::Original, |limit| Reorder::Bound {
            limit,
            over: false,
        });
        let csd1 = [START.as_slice(), pps].concat();
        let ordered = unsafe { (self.api.in_order)(sps.as_ptr(), sps.len()) } != 0;
        self.in_order = self.low_latency && ordered;
        self.misses = 0;
        // The format copies the parameter sets. Only a started codec is owned by self.
        unsafe {
            let f = AMediaFormat_new();
            if f.is_null() {
                AMediaCodec_delete(c);
                return false;
            }
            AMediaFormat_setString(f, c"mime".as_ptr(), MIME.as_ptr());
            AMediaFormat_setInt32(f, c"width".as_ptr(), w);
            AMediaFormat_setInt32(f, c"height".as_ptr(), h);
            AMediaFormat_setInt32(f, c"color-format".as_ptr(), 21);
            AMediaFormat_setInt32(
                f,
                c"max-input-size".as_ptr(),
                (w.saturating_mul(h).saturating_mul(3) / 2).max(1 << 20),
            );
            AMediaFormat_setBuffer(f, c"csd-0".as_ptr(), csd.as_ptr().cast(), 4 + n);
            AMediaFormat_setBuffer(f, c"csd-1".as_ptr(), csd1.as_ptr().cast(), csd1.len());
            if self.in_order {
                AMediaFormat_setInt32(f, c"low-latency".as_ptr(), 1)
            }
            let mut status = AMediaCodec_configure(c, f, null_mut(), null_mut(), 0);
            AMediaFormat_delete(f);
            if status == 0 {
                status = AMediaCodec_start(c)
            }
            if status != 0 {
                warn_once!(
                    self.red,
                    "[RED] movie: AMediaCodec refuses the AVC configuration ({status}, {w}\u{d7}{h}), no pictures"
                );
                AMediaCodec_delete(c);
                return false;
            }
            let mut name = null_mut();
            AMediaCodec_getName(c, &mut name);
            self.name = if name.is_null() {
                "AMediaCodec".into()
            } else {
                let text = CStr::from_ptr(name).to_string_lossy().into_owned();
                AMediaCodec_releaseName(c, name);
                text
            };
        }
        self.codec = c;
        self.width = w;
        self.height = h;
        self.layout = layout(w, h);
        self.bt709 = h >= 720;
        self.full = false;
        let latency = if self.in_order {
            ", output order = decode order: low latency"
        } else if ordered {
            ", output order = decode order: low latency off (avc_low_latency)"
        } else {
            ""
        };
        log(format_args!(
            "[movie] AVC: {} decoding {w}\u{d7}{h}, profile {}{latency}",
            self.name,
            sps.get(1).copied().unwrap_or(0)
        ));
        log(format_args!(
            "[movie] AVC: reorder {}",
            if self.why.is_empty() {
                "as the stream's SPS gives it"
            } else {
                &self.why
            }
        ));
        self.why.clear();
        self.dirty = false;
        true
    }
    fn format(&mut self) {
        let f = unsafe { AMediaCodec_getOutputFormat(self.codec) };
        if f.is_null() {
            return;
        }
        let get = |key: &CStr, default: i32| {
            let mut v = 0;
            if unsafe { AMediaFormat_getInt32(f, key.as_ptr(), &mut v) } {
                v
            } else {
                default
            }
        };
        let w = get(c"width", self.width);
        let h = get(c"height", self.height);
        let cf = get(c"color-format", 21);
        let stride = get(c"stride", w).max(w);
        let slice = get(c"slice-height", h).max(h);
        let (mut l, mut t, mut r, mut b) = (0, 0, w.saturating_sub(1), h.saturating_sub(1));
        #[cfg(target_os = "android")]
        let crop = unsafe { AMEDIAFORMAT_KEY_DISPLAY_CROP };
        #[cfg(not(target_os = "android"))]
        let crop = c"crop".as_ptr();
        if !unsafe { AMediaFormat_getRect(f, crop, &mut l, &mut t, &mut r, &mut b) } {
            l = get(c"crop-left", l);
            t = get(c"crop-top", t);
            r = get(c"crop-right", r);
            b = get(c"crop-bottom", b);
        }
        let mut y = layout(w, h);
        if l >= 0 && t >= 0 && r >= l && b >= t && r < stride && b < slice {
            y.left = l;
            y.top = t;
            y.width = r - l + 1;
            y.height = b - t + 1
        }
        y.kind = pn_hz_movie_yuv_kind(cf);
        y.stride = stride;
        y.slice = slice;
        self.layout = y;
        self.bt709 = get(c"color-standard", i32::from(y.height >= 720)) == 1;
        self.full = get(c"color-range", 0) == 1;
        unsafe {
            AMediaFormat_delete(f);
        }
        if y.kind == PN_HZ_YUV_NONE {
            warn_once!(
                self.red_fmt,
                "[RED] movie: {} outputs colour format {cf:#x}, which the host cannot read: no pictures",
                self.name
            );
        }
        log(format_args!(
            "[movie] AVC output: {w}\u{d7}{h} (crop {},{} {}\u{d7}{}), stride {stride}, slice height {slice}, colour format {cf:#x}, {} {} range",
            y.left,
            y.top,
            y.width,
            y.height,
            if self.bt709 { "BT.709" } else { "BT.601" },
            if self.full { "full" } else { "limited" }
        ));
    }
    fn picture(&mut self, p: *const u8, n: usize, pts: i64) {
        let mut y = self.layout;
        if y.kind == PN_HZ_YUV_NONE || y.width <= 0 || y.height <= 0 {
            return;
        }
        if n < unsafe { pn_hz_movie_yuv_bytes(&y) } {
            y.slice = y.slice.min(y.top + y.height)
        }
        let w = (y.width as usize + 1) & !1;
        let h = (y.height as usize + 1) & !1;
        let len = w * h * 3 / 2;
        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(len).is_err() {
            return;
        }
        // SAFETY: the codec buffer is held until releaseOutputBuffer. The
        // converter initializes exactly len bytes on success, none on failure.
        if !unsafe { pn_hz_movie_yuv_to_nv12(p, n, &y, bytes.as_mut_ptr(), len) } {
            warn_once!(
                self.red_fmt,
                "[RED] movie: {} gave a {n}-byte picture, smaller than its format (stride {}, slice height {})",
                self.name,
                y.stride,
                y.slice
            );
            return;
        }
        unsafe { bytes.set_len(len) }
        if self.queue.len() == QUEUE {
            warn_once!(
                self.red,
                "[RED] movie: AVC picture queue full, dropping the oldest picture"
            );
            self.queue.pop_front();
        }
        self.queue.push_back(Picture { bytes, w, h, pts });
    }
    fn drain(&mut self, mut wait: i64) {
        while !self.codec.is_null() {
            let mut info = Info::default();
            let i = unsafe { AMediaCodec_dequeueOutputBuffer(self.codec, &mut info, wait) };
            match i {
                FORMAT_CHANGED => {
                    self.format();
                    continue;
                }
                BUFFERS_CHANGED => continue,
                ..=-1 => return,
                _ => {}
            }
            wait = 0;
            let mut size = 0;
            let p = unsafe { AMediaCodec_getOutputBuffer(self.codec, i as usize, &mut size) };
            if !p.is_null()
                && info.offset >= 0
                && info.size > 0
                && info.offset as usize + info.size as usize <= size
            {
                self.picture(
                    unsafe { p.add(info.offset as usize) },
                    info.size as usize,
                    info.pts,
                );
                self.pending = self.pending.saturating_sub(1);
            }
            self.done |= info.flags & EOS != 0;
            unsafe {
                AMediaCodec_releaseOutputBuffer(self.codec, i as usize, false);
            }
            if self.done {
                return;
            }
        }
    }
    fn slot(&mut self) -> Option<usize> {
        for _ in 0..50 {
            let i = unsafe { AMediaCodec_dequeueInputBuffer(self.codec, 10000) };
            if i >= 0 {
                return Some(i as usize);
            }
            self.drain(10000);
        }
        None
    }
    fn send(&mut self, packet: &Packet) -> bool {
        if self.sent {
            unsafe {
                AMediaCodec_flush(self.codec);
            }
            self.reset_io()
        }
        let Some(i) = self.slot() else {
            warn_once!(
                self.red,
                "[RED] movie: {} takes no input (first case): a packet is dropped",
                self.name
            );
            return false;
        };
        let mut cap = 0;
        let dst = unsafe { AMediaCodec_getInputBuffer(self.codec, i, &mut cap) };
        let n = packet.bytes.len();
        if dst.is_null() || n > cap {
            unsafe {
                AMediaCodec_queueInputBuffer(self.codec, i, 0, 0, 0, 0);
            }
            warn_once!(
                self.red,
                "[RED] movie: AVC access unit of {n} bytes, the input buffer has {cap}"
            );
            return false;
        }
        unsafe { ptr::copy_nonoverlapping(packet.bytes.as_ptr(), dst, n) }
        if unsafe { AMediaCodec_queueInputBuffer(self.codec, i, 0, n, packet.pts.max(0) as u64, 0) }
            != 0
        {
            warn_once!(self.red, "[RED] movie: AVC packet not queued (first case)");
            return false;
        }
        self.pending += usize::from(packet.picture);
        self.drain(if self.queue.is_empty() { 8000 } else { 0 });
        for _ in 0..10 {
            if self.pending <= 8 || !self.queue.is_empty() {
                break;
            }
            self.drain(20000);
        }
        if self.in_order && self.misses < 3 && packet.picture {
            for _ in 0..4 {
                if self.pending == 0 {
                    break;
                }
                self.drain(10000)
            }
            if self.pending == 0 {
                self.misses = 0
            } else {
                self.misses += 1;
                if self.misses == 3 {
                    log(format_args!(
                        "[movie] AVC: {} keeps pictures back in low latency too: packets no longer wait for theirs",
                        self.name
                    ))
                }
            }
        }
        true
    }
    fn end(&mut self, limit: usize) {
        if self.codec.is_null() || self.done {
            return;
        }
        if !self.sent {
            let Some(i) = self.slot() else { return };
            unsafe {
                AMediaCodec_queueInputBuffer(self.codec, i, 0, 0, 0, EOS);
            }
            self.sent = true;
        }
        for _ in 0..50 {
            if self.done || self.queue.len() >= limit {
                break;
            }
            self.drain(20000)
        }
    }

    // Hold the first DPB window only when the stream has no usable bound.
    fn start(&mut self) -> bool {
        let Sets { sps, pps } = &self.sets;
        let reason = unsafe {
            (self.api.start)(
                &mut self.meter,
                sps.as_ptr(),
                sps.len(),
                pps.as_ptr(),
                pps.len(),
            )
        };
        self.why = match reason {
            0 if !self.auto => {
                "as the stream's SPS gives it: not measured (DM_AVC_REORDER_AUTO=0)".into()
            }
            0 if self.failed => {
                "as the stream's SPS gives it: a picture went past the measured bound".into()
            }
            0 => {
                self.close();
                self.mode = Reorder::Holding(self.sets.clone());
                self.dirty = false;
                return true;
            }
            1 => "none: output order = decode order (POC type 2 or Baseline)".into(),
            3 => "as the stream's SPS gives it: the SPS has HRD parameters".into(),
            4 => format!(
                "the stream's own: bitstream_restriction max_num_reorder_frames {}",
                self.meter.own_reorder
            ),
            5 => "as the stream's SPS gives it: POC type 1 is not measured".into(),
            6 => "as the stream's SPS gives it: field pictures are not measured".into(),
            _ => "as the stream's SPS gives it: SPS / PPS not readable for measuring".into(),
        };
        false
    }
    fn finish(&mut self, whole: bool, cut: Option<&str>) -> bool {
        let Reorder::Holding(original) = std::mem::replace(&mut self.mode, Reorder::Original)
        else {
            return true;
        };
        let m = &self.meter;
        let depth = m.depth_poc.max(m.depth_pts);
        let bound = (cut.is_none() && m.bad == 0 && m.pictures > 0 && depth < m.dpb as i32)
            .then_some(depth);
        self.why = if let Some(cut) = cut {
            format!("as the stream's SPS gives it: {cut}")
        } else if bound.is_some() {
            format!(
                "bound {depth}, measured over {} pictures{} (POC {}, packet times {}; the level's DPB {})",
                m.pictures,
                if whole { ", the whole stream" } else { "" },
                m.depth_poc,
                m.depth_pts,
                m.dpb
            )
        } else if m.bad != 0 {
            "as the stream's SPS gives it: a slice header not readable for measuring".into()
        } else {
            format!(
                "as the stream's SPS gives it: measured depth {depth} over {} pictures, not below the level's DPB {}",
                m.pictures, m.dpb
            )
        };
        if self.held.is_empty() {
            self.dirty = true;
            return true;
        }
        // A mid-window SPS change belongs to the next packet. Replay the old
        // window with its original parameter sets before switching streams.
        let next = std::mem::replace(&mut self.sets, original);
        let packets = std::mem::take(&mut self.held);
        self.held_bytes = 0;
        let ok = self.open(bound) && packets.iter().all(|p| self.send(p));
        if self.sets != next {
            self.sets = next;
            self.dirty = true
        }
        ok
    }
    fn check_bound(&mut self, v: &[u8], pts: i64) {
        let Reorder::Bound { limit, over } = self.mode else {
            return;
        };
        if over && v[0] & 31 == 5 {
            self.end(QUEUE);
            self.close();
            self.mode = Reorder::Original;
            self.failed = true;
            self.dirty = true;
            return;
        }
        let depth = unsafe { (self.api.measure)(&mut self.meter, v.as_ptr(), v.len(), pts) };
        if !over && (depth < 0 || depth > limit) {
            self.mode = Reorder::Bound { limit, over: true };
            if depth < 0 {
                log(format_args!(
                    "[movie] AVC: a slice header not readable under the measured reorder bound {limit}: given up at the next IDR"
                ))
            } else {
                log(format_args!(
                    "[RED] movie: AVC picture reordered by {depth}, past the measured bound {limit}: pictures may be out of order until the next IDR, where the bound is given up"
                ))
            }
        }
    }
    fn decode(&mut self, data: &[u8], pts: i64) -> bool {
        let mut bytes = std::mem::take(&mut self.scratch);
        bytes.clear();
        let mut slice = None;
        nals(data, |nal| {
            match nal[0] & 31 {
                7 | 8 => {
                    self.keep(nal);
                    return;
                }
                9 => return,
                1..=5 if slice.is_none() => slice = Some(nal),
                _ => {}
            }
            bytes.extend_from_slice(&START);
            bytes.extend_from_slice(nal)
        });
        if bytes.is_empty() {
            self.scratch = bytes;
            return true;
        }
        if self.dirty
            && matches!(self.mode, Reorder::Holding(_))
            && !self.finish(false, Some("the parameter sets changed while measuring"))
        {
            return false;
        }
        if !self.dirty {
            if let Some(v) = slice {
                self.check_bound(v, pts)
            }
        }
        if !matches!(self.mode, Reorder::Holding(_))
            && (self.dirty || self.codec.is_null())
            && !self.start()
            && !self.open(None)
        {
            return false;
        }
        let packet = Packet {
            bytes,
            pts,
            picture: slice.is_some(),
        };
        if matches!(self.mode, Reorder::Holding(_)) {
            if let Some(v) = slice {
                unsafe {
                    (self.api.measure)(&mut self.meter, v.as_ptr(), v.len(), pts);
                }
            }
            self.held_bytes += packet.bytes.len();
            self.held.push(packet);
            if self.held_bytes > HOLD_LIMIT {
                return self.finish(false, Some("too many bytes to hold while measuring"));
            }
            if self.meter.bad != 0 || self.meter.pictures >= self.meter.dpb as i32 {
                return self.finish(false, None);
            }
            return true;
        }
        let ok = self.send(&packet);
        self.scratch = packet.bytes;
        ok
    }
}

// C ABI from hle_movie_avc.h. The caller owns the decoder, provides the
// indicated input ranges and reserves w*h*4 (RGBA) or w*h*3/2 (NV12).
#[unsafe(no_mangle)]
unsafe extern "C" fn mavc_free(a: *mut Decoder) {
    if !a.is_null() {
        let mut a = unsafe { Box::from_raw(a) };
        a.discard();
        a.close()
    }
}
#[unsafe(no_mangle)]
extern "C" fn mavc_drop(a: &mut Decoder) {
    a.discard()
}
#[unsafe(no_mangle)]
extern "C" fn mavc_queued(a: &Decoder) -> i32 {
    a.queue.len() as i32
}
#[unsafe(no_mangle)]
extern "C" fn mavc_set_rgba(a: Option<&mut Decoder>) {
    if let Some(a) = a {
        a.rgba = true
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn mavc_colour(a: *const Decoder, matrix: *mut i32, full: *mut i32) -> i32 {
    if a.is_null() {
        return 0;
    }
    // Only this field: the decoder's thread can be inside `mavc_decode`.
    let colour = unsafe { &*ptr::addr_of!((*a).colour) }.load(Relaxed);
    if colour < 0 {
        return 0;
    }
    unsafe {
        *matrix = colour & 3;
        *full = colour >> 2;
    }
    1
}
#[unsafe(no_mangle)]
unsafe extern "C" fn mavc_param_sets(a: &mut Decoder, p: *const u8, n: usize) {
    if n > 0 && !p.is_null() {
        nals(unsafe { std::slice::from_raw_parts(p, n) }, |nal| {
            if matches!(nal[0] & 31, 7 | 8) {
                a.keep(nal)
            }
        })
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn mavc_avcc(a: &mut Decoder, p: *const u8, n: usize) {
    if n > 0 && p.is_null() {
        return;
    }
    let p = if n == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(p, n) }
    };
    if n < 7 || p[0] != 1 {
        warn_once!(
            a.red,
            "[RED] movie: unrecognized avcC record ({n} bytes, version {})",
            p.first().map_or(-1, |&v| v as i32)
        );
        return;
    }
    let mut i = 5;
    for mask in [31, 255] {
        if i >= n {
            break;
        }
        let count = p[i] & mask;
        i += 1;
        for _ in 0..count {
            if i + 2 > n {
                break;
            }
            let len = u16::from_be_bytes([p[i], p[i + 1]]) as usize;
            i += 2;
            if i + len > n {
                return;
            }
            if len > 0 {
                a.keep(&p[i..i + len])
            }
            i += len;
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn mavc_decode(a: &mut Decoder, p: *const u8, n: i32, pts: i64) -> i32 {
    if n <= 0 {
        return 0;
    }
    if p.is_null() {
        return -1;
    }
    if a.decode(unsafe { std::slice::from_raw_parts(p, n as usize) }, pts) {
        0
    } else {
        -1
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn mavc_take(
    a: &mut Decoder,
    flush: i32,
    dst: *mut u8,
    w: i32,
    h: i32,
    pts: *mut i64,
) -> i32 {
    if flush != 0 && matches!(a.mode, Reorder::Holding(_)) {
        a.finish(true, None);
    }
    a.drain(0);
    if a.queue.is_empty() && flush != 0 {
        a.end(1)
    }
    let Some(pic) = a.queue.pop_front() else {
        return 0;
    };
    if !pts.is_null() {
        unsafe { *pts = pic.pts }
    }
    if w <= 0 || h <= 0 {
        return 1;
    }
    let (w, h) = (w as usize, h as usize);
    let (cw, ch) = (w.min(pic.w), h.min(pic.h));
    let pad = cw < w || ch < h;
    let y = pic.bytes.as_ptr();
    let uv = unsafe { y.add(pic.w * pic.h) };
    // Write through raw pointers: the guest destination can be uninitialized.
    unsafe {
        if a.rgba {
            if pad {
                for i in 0..w * h {
                    dst.add(i * 4).cast::<u32>().write_unaligned(0xff000000)
                }
            }
            (a.api.convert)(
                y,
                uv,
                cw as i32,
                ch as i32,
                pic.w as i32,
                dst,
                (w * 4) as i32,
                a.bt709 as i32,
                a.full as i32,
            );
        } else {
            if pad {
                dst.write_bytes(16, w * h);
                dst.add(w * h).write_bytes(128, w * h / 2)
            }
            for r in 0..ch {
                ptr::copy_nonoverlapping(y.add(r * pic.w), dst.add(r * w), cw)
            }
            let width = ((cw + 1) & !1).min(w);
            for r in 0..ch.div_ceil(2).min(h / 2) {
                ptr::copy_nonoverlapping(uv.add(r * pic.w), dst.add(w * h + r * w), width)
            }
        }
    }
    1
}

// Only the standalone MediaCodec test inspects the reorder transitions.
#[cfg(not(target_os = "android"))]
#[unsafe(no_mangle)]
unsafe extern "C" fn mavc_test_state(a: &Decoder, sps: *const u8, n: usize) -> i32 {
    match &a.mode {
        Reorder::Holding(sets)
            if !sps.is_null() && sets.sps == unsafe { std::slice::from_raw_parts(sps, n) } =>
        {
            1
        }
        Reorder::Bound { over: true, .. } => 2,
        _ if a.failed => 3,
        _ => 0,
    }
}
