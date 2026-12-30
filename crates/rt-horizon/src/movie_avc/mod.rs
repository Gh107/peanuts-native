// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Android AVC decoder, ported from engine/host/plat/movie_avc_android.c. What it reads of a stream first is [`stream`]'s.
//! One owner calls the decoder serially; only `mavc_colour` may run beside it.
//! MediaCodec outputs presentation order, so the queue contains only pictures
//! already ready for the guest.
pub(crate) mod ndk;
pub(crate) mod stream;
#[cfg(test)]
mod tests;
use crate::movie_colour::{AVC_LOW_LATENCY, pn_hz_movie_h264_colour};
use crate::movie_convert::nv12_to_rgba;
use crate::movie_picture::*;
use ndk::*;
use rt_config::env_store::avc_reorder_auto;
use rt_config::log::log;
use std::{
    collections::VecDeque,
    ffi::CStr,
    ptr::{self, null_mut},
    sync::atomic::{AtomicI32, Ordering::Relaxed},
};
use stream::{Meter, Plan};

const QUEUE: usize = 16;
const HOLD_LIMIT: usize = 48 << 20;
const START: [u8; 4] = [0, 0, 0, 1];
const MIME: &CStr = c"video/avc";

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
pub(crate) struct Decoder {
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
    pub(crate) fn new() -> Box<Self> {
        Box::new(Self {
            low_latency: AVC_LOW_LATENCY.load(Relaxed),
            auto: avc_reorder_auto(),
            sets: Sets::default(),
            colour: AtomicI32::new(-1),
            dirty: false,
            meter: Meter::default(),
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
        })
    }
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
    /// A flush or seek: queued pictures are dropped.
    pub(crate) fn discard(&mut self) {
        self.held.clear();
        self.held_bytes = 0;
        self.meter.restart();
        self.queue.clear();
        if !self.codec.is_null() && (self.pending > 0 || self.sent) {
            unsafe {
                AMediaCodec_flush(self.codec);
            }
        }
        self.reset_io();
    }
    fn open(&mut self, bound: Option<u32>) -> bool {
        self.close();
        let Sets { sps, pps } = &self.sets;
        if sps.is_empty() || pps.is_empty() {
            warn_once!(self.red, "[RED] movie: AVC has no SPS / PPS, no pictures");
            return false;
        }
        let size = stream::size(sps);
        if size.is_none() {
            warn_once!(
                self.red,
                "[RED] movie: AVC SPS size not readable, configuring 1920\u{d7}1080"
            );
        }
        let (w, h) = size.unwrap_or((1920, 1080));
        let c = unsafe { AMediaCodec_createDecoderByType(MIME.as_ptr()) };
        if c.is_null() {
            warn_once!(
                self.red,
                "[RED] movie: the phone has no H.264 decoder (video/avc), no pictures"
            );
            return false;
        }
        let bounded = bound.and_then(|limit| {
            let sps = stream::with_bound(sps, limit, self.meter.buffering(limit))?;
            (sps.len() <= 600).then_some(sps)
        });
        if bound.is_some() && bounded.is_none() {
            self.why =
                "as the stream's SPS gives it: the SPS could not take the measured bound".into()
        }
        let bound = bound.filter(|_| bounded.is_some());
        let csd = [START.as_slice(), bounded.as_ref().unwrap_or(sps)].concat();
        self.mode = bound.map_or(Reorder::Original, |limit| Reorder::Bound {
            limit: limit as i32,
            over: false,
        });
        let csd1 = [START.as_slice(), pps].concat();
        let ordered = stream::in_order(sps);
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
            AMediaFormat_setBuffer(f, c"csd-0".as_ptr(), csd.as_ptr().cast(), csd.len());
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
        self.why = match self.meter.start(sps, pps) {
            Plan::Measure if !self.auto => {
                "as the stream's SPS gives it: not measured (DM_AVC_REORDER_AUTO=0)".into()
            }
            Plan::Measure if self.failed => {
                "as the stream's SPS gives it: a picture went past the measured bound".into()
            }
            Plan::Measure => {
                self.close();
                self.mode = Reorder::Holding(self.sets.clone());
                self.dirty = false;
                return true;
            }
            Plan::DecodeOrder => {
                "none: output order = decode order (POC type 2 or Baseline)".into()
            }
            Plan::Hrd => "as the stream's SPS gives it: the SPS has HRD parameters".into(),
            Plan::OwnBound(reorder) => {
                format!("the stream's own: bitstream_restriction max_num_reorder_frames {reorder}")
            }
            Plan::PocType1 => "as the stream's SPS gives it: POC type 1 is not measured".into(),
            Plan::Fields => "as the stream's SPS gives it: field pictures are not measured".into(),
            Plan::Unreadable => {
                "as the stream's SPS gives it: SPS / PPS not readable for measuring".into()
            }
        };
        false
    }
    fn finish(&mut self, whole: bool, cut: Option<&str>) -> bool {
        let Reorder::Holding(original) = std::mem::replace(&mut self.mode, Reorder::Original)
        else {
            return true;
        };
        let m = &self.meter;
        let depth = m.depth();
        let bound = m.bound().filter(|_| cut.is_none());
        self.why = if let Some(cut) = cut {
            format!("as the stream's SPS gives it: {cut}")
        } else if bound.is_some() {
            format!(
                "bound {depth}, measured over {} pictures{} (POC {}, packet times {}; the level's DPB {})",
                m.pictures,
                if whole { ", the whole stream" } else { "" },
                m.by_order,
                m.by_time,
                m.level
            )
        } else if m.bad {
            "as the stream's SPS gives it: a slice header not readable for measuring".into()
        } else {
            format!(
                "as the stream's SPS gives it: measured depth {depth} over {} pictures, not below the level's DPB {}",
                m.pictures, m.level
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
        let depth = self.meter.picture(v, pts);
        if !over && depth.is_none_or(|depth| depth > limit) {
            self.mode = Reorder::Bound { limit, over: true };
            let Some(depth) = depth else {
                log(format_args!(
                    "[movie] AVC: a slice header not readable under the measured reorder bound {limit}: given up at the next IDR"
                ));
                return;
            };
            log(format_args!(
                "[RED] movie: AVC picture reordered by {depth}, past the measured bound {limit}: pictures may be out of order until the next IDR, where the bound is given up"
            ))
        }
    }
    /// One access unit; false when it cannot be decoded.
    pub(crate) fn decode(&mut self, data: &[u8], pts: i64) -> bool {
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
                self.meter.picture(v, pts);
            }
            self.held_bytes += packet.bytes.len();
            self.held.push(packet);
            if self.held_bytes > HOLD_LIMIT {
                return self.finish(false, Some("too many bytes to hold while measuring"));
            }
            if self.meter.bad || self.meter.pictures >= self.meter.level as i32 {
                return self.finish(false, None);
            }
            return true;
        }
        let ok = self.send(&packet);
        self.scratch = packet.bytes;
        ok
    }
}

impl Decoder {
    /// SPS and PPS as Initialize or Configure give them, with or without Annex B start codes.
    pub(crate) fn parameter_sets(&mut self, sets: &[u8]) {
        nals(sets, |nal| {
            if matches!(nal[0] & 31, 7 | 8) {
                self.keep(nal)
            }
        })
    }

    /// SPS and PPS from an AVCDecoderConfigurationRecord (the MP4 avcC box).
    pub(crate) fn avcc(&mut self, p: &[u8]) {
        let n = p.len();
        if n < 7 || p[0] != 1 {
            warn_once!(
                self.red,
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
                    self.keep(&p[i..i + len])
                }
                i += len;
            }
        }
    }

    /// Pictures come out as RGBA (4 `w` bytes a row) instead of NV12: the native texture mode.
    pub(crate) fn set_rgba(&mut self) {
        self.rgba = true
    }

    pub(crate) fn queued(&self) -> usize {
        self.queue.len()
    }

    /// The next picture in presentation order at `to`, padded with black or cropped to `w` by `h`, and its time; `flush` lets every queued
    /// picture out (the end of the stream). Without a size only the time.
    ///
    /// # Safety
    /// `to` has room for `w * h * 4` bytes (RGBA) or `w * h * 3 / 2` (NV12); it need not be initialized.
    pub(crate) unsafe fn take(
        &mut self,
        flush: bool,
        to: *mut u8,
        w: usize,
        h: usize,
    ) -> Option<i64> {
        if flush && matches!(self.mode, Reorder::Holding(_)) {
            self.finish(true, None);
        }
        self.drain(0);
        if self.queue.is_empty() && flush {
            self.end(1)
        }
        let pic = self.queue.pop_front()?;
        if w == 0 || h == 0 {
            return Some(pic.pts);
        }
        let (cw, ch) = (w.min(pic.w), h.min(pic.h));
        let pad = cw < w || ch < h;
        let y = pic.bytes.as_ptr();
        // SAFETY: a queued picture is NV12 without gaps; the caller's contract for `to`.
        unsafe {
            let uv = y.add(pic.w * pic.h);
            if self.rgba {
                if pad {
                    for i in 0..w * h {
                        to.add(i * 4).cast::<[u8; 4]>().write([0, 0, 0, 255])
                    }
                }
                nv12_to_rgba(y, uv, pic.w, (cw, ch), to, w * 4, self.bt709, self.full);
            } else {
                if pad {
                    to.write_bytes(16, w * h);
                    to.add(w * h).write_bytes(128, w * h / 2)
                }
                for r in 0..ch {
                    ptr::copy_nonoverlapping(y.add(r * pic.w), to.add(r * w), cw)
                }
                let width = ((cw + 1) & !1).min(w);
                for r in 0..ch.div_ceil(2).min(h / 2) {
                    ptr::copy_nonoverlapping(uv.add(r * pic.w), to.add(w * h + r * w), width)
                }
            }
        }
        Some(pic.pts)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.discard();
        self.close()
    }
}

// C ABI of hle_movie_avc.h, for hle_movie.c. The caller owns the decoder and gives the ranges it names.
#[unsafe(no_mangle)]
extern "C" fn mavc_new() -> *mut Decoder {
    Box::into_raw(Decoder::new())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn mavc_free(a: *mut Decoder) {
    if !a.is_null() {
        drop(unsafe { Box::from_raw(a) })
    }
}
#[unsafe(no_mangle)]
extern "C" fn mavc_drop(a: &mut Decoder) {
    a.discard()
}
#[unsafe(no_mangle)]
extern "C" fn mavc_queued(a: &Decoder) -> i32 {
    a.queued() as i32
}
#[unsafe(no_mangle)]
extern "C" fn mavc_set_rgba(a: Option<&mut Decoder>) {
    if let Some(a) = a {
        a.set_rgba()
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
    unsafe { (*matrix, *full) = (colour & 3, colour >> 2) };
    1
}
unsafe fn bytes<'a>(p: *const u8, n: usize) -> &'a [u8] {
    if n == 0 || p.is_null() {
        return &[];
    }
    unsafe { std::slice::from_raw_parts(p, n) }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn mavc_param_sets(a: &mut Decoder, p: *const u8, n: usize) {
    a.parameter_sets(unsafe { bytes(p, n) })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn mavc_avcc(a: &mut Decoder, p: *const u8, n: usize) {
    if n == 0 || !p.is_null() {
        a.avcc(unsafe { bytes(p, n) })
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn mavc_decode(a: &mut Decoder, p: *const u8, n: i32, pts: i64) -> i32 {
    if n <= 0 {
        return 0;
    }
    if p.is_null() || !a.decode(unsafe { bytes(p, n as usize) }, pts) {
        return -1;
    }
    0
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
    let (w, h) = (w.max(0) as usize, h.max(0) as usize);
    let Some(time) = (unsafe { a.take(flush != 0, dst, w, h) }) else {
        return 0;
    };
    if !pts.is_null() {
        unsafe { *pts = time }
    }
    1
}
