// SPDX-License-Identifier: GPL-3.0-only
// The decoders, and the way from one to the other, are from igawa6's C implementation in engine/host/hle_movie_av1.c.
//! AV1 for the `nn::codec` decoders (`host_os/codec_video.rs`): Fire Emblem Fortune's Weave's 82 movies are AV1 in WebM (2560x1440).
//!
//! Two decoders behind one type. The phone's hardware decoder through AMediaCodec ("video/av01"; Qualcomm's c2.qti.av1.decoder on the
//! Snapdragon 8 Gen 2 on), configured from the stream's first sequence header (its av1C record as csd-0: ISO-BMFF AV1 binding, 2.3.3),
//! gives NV12 in a ByteBuffer read through its stride, slice height and crop (`movie_picture.rs`). dav1d on the CPU could not keep up with
//! Ocarina of Time's 1920x1080 60 fps opening once the phone throttled (a Galaxy S25 at 2 GHz: 87 to 216 pictures in 5 s, the movie player
//! waiting for them); the hardware decoder costs the CPU nothing. Only a hardware decoder is taken: Android's own software ones are not
//! faster than dav1d, which decodes where there is none, for a stream it refuses, or with `DM_AV1_DAV1D=1` on any phone. The movie module
//! aborts on a decoder that does not initialize (`movie::detail::InitializeDecoderByTransferMemory`, subsdk2+0xf9b4), so without one a game
//! with AV1 movies could not run there.
//!
//! The decoder API takes no configuration for AV1, so the sequence header comes from the stream, where every key frame carries one (AV1
//! 5.5); a changed one makes a new decoder. A temporal unit goes in whole, its OBUs each with its size, as WebM and the SDK's demuxer keep
//! them. MediaCodec gives a picture a few packets late, with the time of the packet it came from. The calls and the parts of a stream are the
//! caller's in order: one thread at a time.

mod dav1d;
#[cfg(test)]
mod tests;

use crate::movie_av1::*;
use crate::movie_avc::ndk::*;
use crate::movie_convert::{Chroma, Picture as OwnPicture, Space, room};
use crate::movie_picture::*;
use crate::movie_stream::{pn_hz_movie_av1_sequence, pn_hz_movie_av1c};
use dav1d::{AGAIN, Data, Dav1d};
use rt_config::env_store;
use rt_config::log::log;
use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::SeqCst};

/// Pictures waiting to be given: the hardware decoder's, or after it failed the CPU decoder's of the packets it held.
const QUEUE: usize = 40;
/// Packets in the hardware decoder without a picture out before a decode waits for one.
const PENDING: usize = 8;
/// Packets in it with no picture out, after the waits for one, at which it is taken as failed.
const STALL: usize = 32;
/// The most that is kept of a stream since its key frame.
const KEPT_PACKETS: usize = 4096;
const KEPT_BYTES: usize = 64 << 20;
/// The times of the packets given to dav1d while pictures wait after a failure.
const TIMES: usize = 64;

/// The phone has a hardware AV1 decoder: -1 not known yet (the first stream finds out), 0 no, 1 yes.
static HARDWARE: AtomicI32 = AtomicI32::new(-1);
/// Streams whose hardware decoder failed this session; at the second, the later streams go to dav1d from their start.
static FAILURES: AtomicI32 = AtomicI32::new(0);

/// `DM_AV1_DAV1D`: `fp` decodes movies on dav1d with several frames at a time, never on the phone's hardware decoder. Fire Emblem Fortune's
/// Weave's 2560x1440 movies on the Thor's c2.qti.av1.decoder: 22 to 23 fps with 521 of 1200 frames dropped (NR14_00), dav1d frame-parallel at
/// 30 fps, 0 dropped in 1,500 to 1,800. Off by default; 0 keeps the hardware decoder.
fn policy() -> PnAv1Policy {
    let setting = env_store::av1_dav1d();
    // SAFETY: null or a C string that stays.
    unsafe { pn_hz_av1_policy(setting.map_or(null(), CStr::as_ptr), HARDWARE.load(SeqCst)) }
}

/// Whether what MediaCodec's dequeue functions gave is an error, after which a decoder gives nothing more: an index, -1 (try again later), -2
/// (output format changed) and -3 (output buffers changed) are not. Read as "no picture yet", such an error left the movie player without a
/// picture for every packet that followed.
fn failed(index: isize) -> bool {
    index < BUFFERS_CHANGED
}

/// A decoder's picture, valid until the decoder's next call.
pub(crate) struct Picture {
    luma: (*const u8, usize),
    chroma: Chroma,
    size: (usize, usize),
    colour: (Space, bool),
    /// The time of the packet it came from, from a decoder that gives pictures some packets late; else the caller's packet's time is the
    /// picture's.
    pub time: Option<i64>,
}

impl Picture {
    /// `None` without memory.
    pub(crate) fn copy(&self) -> Option<OwnPicture> {
        // SAFETY: the planes of a decoder's picture, which is valid until the decoder's next call.
        unsafe { OwnPicture::copy(self.luma, self.chroma, self.size, self.colour) }
    }
}

/// The decoder could not read a unit.
#[derive(Debug, PartialEq)]
pub(crate) struct Refused;

type Shown = Result<Option<Picture>, Refused>;

/// A picture of the queue, as NV12 without gaps.
struct Waiting {
    bytes: Vec<u8>,
    size: (usize, usize),
    colour: (Space, bool),
    time: i64,
}

/// The packets of a stream since its last key frame (the last temporal unit with a sequence header), so that when the hardware decoder fails
/// the CPU decoder can start again from that key frame.
#[derive(Default)]
struct Kept {
    packets: Vec<(Vec<u8>, i64)>,
    bytes: usize,
    /// The pictures the hardware decoder gave since the key frame, which the CPU decoder's first pictures repeat.
    given: u64,
    /// More than the most came since the key frame: the CPU decoder starts at the next one.
    lost: bool,
}

impl Kept {
    fn packet(&mut self, data: &[u8], time: i64, key: bool) {
        if key {
            *self = Self::default();
        }
        if self.lost {
            return;
        }
        let fits = self.packets.len() < KEPT_PACKETS && self.bytes + data.len() <= KEPT_BYTES;
        match room(data.len()).filter(|_| fits) {
            Some(mut copy) => {
                copy.extend_from_slice(data);
                self.packets.push((copy, time));
                self.bytes += data.len();
            }
            None => {
                self.lost = true;
                self.packets = vec![];
                self.bytes = 0;
            }
        }
    }
}

/// An open decoder of MediaCodec's. Dropped, it is stopped and deleted.
struct Hardware(Codec);
// SAFETY: a codec in ByteBuffer mode is bound to no thread; it is used by one at a time.
unsafe impl Send for Hardware {}
impl Drop for Hardware {
    fn drop(&mut self) {
        // SAFETY: alive until here.
        unsafe {
            AMediaCodec_stop(self.0);
            AMediaCodec_delete(self.0);
        }
    }
}

pub(crate) struct Decoder {
    /// The sequence header the hardware decoder was configured with.
    sequence: Vec<u8>,
    hardware: Option<Hardware>,
    /// Its name.
    name: Option<String>,
    layout: PnHzYuvLayout,
    colour: (Space, bool),
    /// The end of the stream went in, and came out.
    end_sent: bool,
    end_done: bool,
    /// Packets in without a picture out.
    pending: usize,
    /// Pictures looked at for the log.
    probed: u32,
    /// The time of the next temporal unit.
    pub(crate) time: i64,
    waiting: VecDeque<Waiting>,
    /// The picture of the last call, as [`Picture`] points to it.
    given: Option<Waiting>,
    kept: Kept,
    /// Why and with what the hardware decoder failed.
    failure: Option<(&'static str, i64)>,
    /// Packets of the stream.
    packets: u64,
    /// After a failure, while pictures wait: the times of the packets given to dav1d, one a picture.
    times: VecDeque<i64>,
    /// dav1d decodes: no hardware decoder, `DM_AV1_DAV1D`, or a stream the hardware decoder refused, until [`Decoder::reset`].
    soft: bool,
    /// dav1d's last picture, before its context.
    picture: Option<dav1d::Picture>,
    dav1d: Option<Dav1d>,
    /// dav1d's picture as NV12: the luma of a 10 or 12 bit stream in 8 bits, and the chroma interleaved.
    luma: Vec<u8>,
    chroma: Vec<u8>,
    red: bool,
}

/// What happens to a stream once is said once.
macro_rules! red {
    ($decoder:expr, $($text:tt)*) => {
        if !std::mem::replace(&mut $decoder.red, true) {
            log(format_args!($($text)*));
        }
    };
}

fn once(said: &AtomicBool) -> bool {
    !said.swap(true, SeqCst)
}

impl Decoder {
    pub(crate) fn new() -> Self {
        Self {
            sequence: vec![],
            hardware: None,
            name: None,
            layout: layout((0, 0)),
            colour: (Space::Bt601, false),
            end_sent: false,
            end_done: false,
            pending: 0,
            probed: 0,
            time: 0,
            waiting: VecDeque::new(),
            given: None,
            kept: Kept::default(),
            failure: None,
            packets: 0,
            times: VecDeque::new(),
            soft: !policy().hardware,
            picture: None,
            dav1d: None,
            luma: vec![],
            chroma: vec![],
            red: false,
        }
    }

    /// The hardware decoder's name ("MediaCodec" before the first stream), or "dav1d".
    pub(crate) fn backend(&self) -> &str {
        if self.soft {
            "dav1d"
        } else {
            self.name.as_deref().unwrap_or("MediaCodec")
        }
    }

    fn unlock_picture(&mut self) {
        self.given = None;
        self.picture = None;
    }

    fn close(&mut self) {
        self.hardware = None;
        self.waiting.clear();
        self.end_sent = false;
        self.end_done = false;
        self.pending = 0;
        self.failure = None;
        self.times.clear();
    }

    /// A new stream starts at the next packet with a sequence header.
    pub(crate) fn reset(&mut self) {
        self.unlock_picture();
        self.close();
        self.sequence.clear();
        if let Some(dav1d) = &mut self.dav1d {
            dav1d.flush();
        }
        self.soft = !policy().hardware;
        self.kept = Kept::default();
        self.packets = 0;
    }

    /// One temporal unit, or none for the end of the stream: a picture, or nothing to show (no sequence header seen yet, a unit without a
    /// shown frame).
    pub(crate) fn decode(&mut self, unit: &[u8]) -> Shown {
        self.unlock_picture();
        if self.soft && !self.waiting.is_empty() {
            return self.soft_after_failure(unit); // the hardware decoder failed in this stream: its pictures and the replay's first
        }
        if self.soft {
            return self.on_dav1d(unit);
        }
        let new = sequence(unit).filter(|s| self.hardware.is_none() || *s != self.sequence);
        if new.is_some_and(|sequence| !self.open_hardware(sequence)) {
            // no hardware decoder, or one that does not take the stream: dav1d from this temporal unit on
            log(format_args!("[movie] AV1: dav1d decodes the stream"));
            self.close();
            self.soft = true;
            return self.on_dav1d(unit);
        }
        if self.hardware.is_none() {
            return Ok(None); // the stream's first sequence header has not come
        }
        self.on_hardware(unit)
    }

    // ---- MediaCodec ----

    fn codec(&self) -> Codec {
        self.hardware.as_ref().map_or(null_mut(), |codec| codec.0)
    }

    fn fail(&mut self, why: &'static str, code: i64) {
        self.failure.get_or_insert((why, code));
    }

    fn open_hardware(&mut self, sequence: &[u8]) -> bool {
        self.close();
        let (mut head, mut w, mut h) = ([0; 4], 0, 0);
        let (at, n) = (sequence.as_ptr(), sequence.len());
        // SAFETY: the header's bytes; the others are written.
        if n > 512 || !unsafe { pn_hz_movie_av1c(at, n, head.as_mut_ptr(), &mut w, &mut h) } {
            red!(
                self,
                "[RED] movie: an AV1 sequence header the host cannot read ({n} bytes)"
            );
            return false;
        }
        const MIME: &CStr = c"video/av01";
        // SAFETY: a C string.
        let codec = unsafe { AMediaCodec_createDecoderByType(MIME.as_ptr()) };
        // Null is also a decoder the phone has but could not give now (its instances taken): this stream stays on dav1d and the next one asks
        // again. A software decoder is the phone's own answer and is kept for the session (below).
        if codec.is_null() {
            static SAID: AtomicBool = AtomicBool::new(false);
            if once(&SAID) {
                log(format_args!(
                    "[movie] AV1: MediaCodec gave no AV1 decoder: dav1d decodes this stream"
                ));
            }
            return false;
        }
        // SAFETY: the codec is alive until it is deleted, once; every key is a C string, and the format copies the record.
        unsafe {
            let mut its_name: *mut c_char = null_mut();
            AMediaCodec_getName(codec, &mut its_name);
            let name = if its_name.is_null() {
                c"MediaCodec".to_owned()
            } else {
                let name = CStr::from_ptr(its_name).to_owned();
                AMediaCodec_releaseName(codec, its_name);
                name
            };
            let text = cut(&name);
            if pn_hz_av1_software(name.as_ptr()) {
                log(format_args!(
                    "[movie] AV1: the phone's AV1 decoder is {text}, a software one: dav1d decodes"
                ));
                AMediaCodec_delete(codec);
                self.name = None;
                HARDWARE.store(0, SeqCst);
                return false;
            }
            let record = [&head, sequence].concat();
            let format = AMediaFormat_new();
            AMediaFormat_setString(format, c"mime".as_ptr(), MIME.as_ptr());
            for (key, value) in [
                (c"width", w),
                (c"height", h),
                (c"color-format", 21), // COLOR_FormatYUV420SemiPlanar: NV12 in the ByteBuffer
                (c"max-input-size", (w * h * 3 / 2).max(1 << 20)),
            ] {
                AMediaFormat_setInt32(format, key.as_ptr(), value);
            }
            let csd = record.as_ptr().cast();
            AMediaFormat_setBuffer(format, c"csd-0".as_ptr(), csd, record.len());
            let mut status = AMediaCodec_configure(codec, format, null_mut(), null_mut(), 0);
            AMediaFormat_delete(format);
            if status == 0 {
                status = AMediaCodec_start(codec);
            }
            let (profile, level) = (head[1] >> 5, head[1] & 31);
            if status != 0 {
                log(format_args!(
                    "[RED] movie: {text} refuses the AV1 stream ({status}, {w}x{h}, profile {profile}): dav1d decodes it"
                ));
                AMediaCodec_delete(codec);
                self.name = None;
                return false;
            }
            HARDWARE.store(1, SeqCst);
            self.hardware = Some(Hardware(codec));
            self.layout = layout((w, h));
            self.colour = (by_height(h), false);
            self.probed = 0;
            self.sequence = sequence.to_vec();
            log(format_args!(
                "[movie] AV1: {text} (hardware) decoding {w}x{h}, profile {profile} level {level}"
            ));
            self.name = Some(text);
        }
        true
    }

    fn output_format(&mut self) {
        // SAFETY: the codec is alive; the format is, until it is deleted, once.
        unsafe {
            let format = AMediaCodec_getOutputFormat(self.codec());
            let number = |key: &CStr| {
                let mut value = 0;
                AMediaFormat_getInt32(format, key.as_ptr(), &mut value).then_some(value)
            };
            let w = number(c"width").unwrap_or(self.layout.width);
            let h = number(c"height").unwrap_or(self.layout.height);
            let colour_format = number(c"color-format").unwrap_or(21);
            let stride = number(c"stride").filter(|&s| s >= w).unwrap_or(w);
            let slice = number(c"slice-height").filter(|&s| s >= h).unwrap_or(h);
            let (mut l, mut t, mut r, mut b) = (0, 0, w - 1, h - 1);
            if !AMediaFormat_getRect(format, crop_key(), &mut l, &mut t, &mut r, &mut b) {
                l = number(c"crop-left").unwrap_or(l);
                t = number(c"crop-top").unwrap_or(t);
                r = number(c"crop-right").unwrap_or(r);
                b = number(c"crop-bottom").unwrap_or(b);
            }
            if l < 0 || t < 0 || r < l || b < t || r >= stride || b >= slice {
                (l, t, r, b) = (0, 0, w - 1, h - 1);
            }
            self.layout = PnHzYuvLayout {
                kind: pn_hz_movie_yuv_kind(colour_format),
                stride,
                slice,
                left: l,
                top: t,
                width: r - l + 1,
                height: b - t + 1,
            };
            let space = match number(c"color-standard") {
                Some(1) => Space::Bt709,
                Some(6) => Space::Bt2020,
                Some(_) => Space::Bt601,
                None => by_height(self.layout.height),
            };
            self.colour = (space, number(c"color-range") == Some(1));
            AMediaFormat_delete(format);
            if self.layout.kind == PN_HZ_YUV_NONE {
                self.fail(
                    "an output colour format the host cannot read",
                    colour_format.into(),
                );
            }
            log(format_args!(
                "[movie] AV1 output: {w}\u{d7}{h} (crop {l},{t} {}\u{d7}{}), stride {stride}, slice height {slice}, colour format {:#x}, {} {} range",
                self.layout.width,
                self.layout.height,
                colour_format,
                match space {
                    Space::Bt2020 => "BT.2020",
                    Space::Bt709 => "BT.709",
                    _ => "BT.601",
                },
                if self.colour.1 { "full" } else { "limited" }
            ));
        }
    }

    /// A picture behind the others.
    fn queue(&mut self, picture: Waiting) {
        if self.waiting.len() == QUEUE {
            red!(
                self,
                "[RED] movie: AV1 picture queue full, the oldest picture dropped"
            );
            self.waiting.pop_front();
        }
        self.waiting.push_back(picture);
    }

    /// A copy of dav1d's picture, whose sides are made even by repeating the last column and row.
    fn queue_copy(&mut self, picture: &Picture, time: i64) {
        let ((width, height), Chroma::Pairs(chroma, step)) = (picture.size, picture.chroma) else {
            return; // NV12, as every picture of on_dav1d
        };
        let (w, h) = (width.next_multiple_of(2), height.next_multiple_of(2));
        let Some(mut bytes) = room(w * h * 3 / 2) else {
            return;
        };
        // SAFETY: dav1d's picture is valid until its next call; no row is past its last one.
        unsafe {
            for y in 0..h {
                let row = picture.luma.0.add(y.min(height - 1) * picture.luma.1);
                bytes.extend_from_slice(std::slice::from_raw_parts(row, width));
                if w > width {
                    bytes.push(*row.add(width - 1));
                }
            }
            for y in 0..h / 2 {
                let row = chroma.add(y * step);
                bytes.extend_from_slice(std::slice::from_raw_parts(row, w));
            }
        }
        let colour = picture.colour;
        self.queue(Waiting {
            bytes,
            size: (w, h),
            colour,
            time,
        });
    }

    /// The picture in an output buffer of `size` bytes, of which `picture` are the picture's.
    fn keep(&mut self, picture: &[u8], size: usize, time: i64) {
        let mut layout = self.layout;
        if layout.kind == PN_HZ_YUV_NONE {
            return;
        }
        let bottom = layout.top + layout.height;
        let n = picture.len();
        // SAFETY: a layout; the picture's bytes; room for the whole picture, which is written when the answer is true.
        unsafe {
            // The first pictures of each stream, where the decoder's first output format (slice height 1088) and the next one (1080) disagree,
            // and green stripes showed before Ocarina of Time's movies (Galaxy S25, c2.qti.av1.decoder): the buffer's size, and the 8 rows where
            // the chroma plane starts under each slice height. Chroma in a movie sits near 128 with a small spread; luma, or padding, does not.
            if self.probed < 3 {
                self.probed += 1;
                let rows = |row: i32| {
                    pn_hz_av1_rows(picture.as_ptr(), n, row as usize, layout.stride as usize)
                };
                let (crop, slice) = (rows(bottom), rows(layout.slice));
                log(format_args!(
                    "[movie] AV1 picture {} of the stream: {n} bytes (buffer {size}), layout stride {} slice {} crop {},{} {}x{} needs {}; after row {bottom}: mean {:.1} spread {:.1}; after row {}: mean {:.1} spread {:.1}",
                    self.probed,
                    layout.stride,
                    layout.slice,
                    layout.left,
                    layout.top,
                    layout.width,
                    layout.height,
                    pn_hz_movie_yuv_bytes(&layout),
                    crop.mean,
                    crop.spread,
                    layout.slice,
                    slice.mean,
                    slice.spread
                ));
            }
            if n < pn_hz_movie_yuv_bytes(&layout) && layout.slice > bottom {
                layout.slice = bottom; // a decoder whose slice height overstates its buffer: the picture's own height
            }
            let even = |n: i32| (n as usize).next_multiple_of(2);
            let (w, h) = (even(layout.width), even(layout.height));
            let bytes = w * h * 3 / 2;
            let Some(mut to) = room(bytes) else {
                return;
            };
            if !pn_hz_movie_yuv_to_nv12(picture.as_ptr(), n, &layout, to.as_mut_ptr(), bytes) {
                self.fail("a picture smaller than its output format", n as i64);
                return;
            }
            to.set_len(bytes);
            self.kept.given += 1;
            self.queue(Waiting {
                bytes: to,
                size: (w, h),
                colour: self.colour,
                time,
            });
        }
    }

    /// Takes the pictures that are ready; the first may take `wait` microseconds.
    fn drain(&mut self, mut wait: i64) {
        while self.hardware.is_some() && self.failure.is_none() {
            let codec = self.codec();
            let mut info = Info::default();
            // SAFETY: the codec is alive; an output buffer is until it is released, once.
            unsafe {
                let i = AMediaCodec_dequeueOutputBuffer(codec, &mut info, wait);
                match i {
                    FORMAT_CHANGED => {
                        self.output_format();
                        continue;
                    }
                    BUFFERS_CHANGED => continue,
                    _ if failed(i) => {
                        self.fail("dequeueOutputBuffer returned an error", i as i64);
                        return;
                    }
                    ..0 => return,
                    _ => {}
                }
                wait = 0;
                let mut size = 0;
                let buffer = AMediaCodec_getOutputBuffer(codec, i as usize, &mut size);
                let (offset, n) = (info.offset as usize, info.size as usize);
                if !buffer.is_null() && info.size > 0 && offset + n <= size {
                    let picture = std::slice::from_raw_parts(buffer.add(offset), n);
                    self.keep(picture, size - offset, info.pts);
                    self.pending = self.pending.saturating_sub(1);
                }
                self.end_done |= info.flags & EOS != 0;
                AMediaCodec_releaseOutputBuffer(codec, i as usize, false);
            }
            if self.end_done {
                return;
            }
        }
    }

    /// An input buffer, taking pictures out meanwhile (a full decoder frees inputs only when its outputs are taken); about a second at most.
    fn input(&mut self) -> Option<usize> {
        for _ in 0..50 {
            if self.failure.is_some() {
                break;
            }
            // SAFETY: the codec is alive.
            let i = unsafe { AMediaCodec_dequeueInputBuffer(self.codec(), 10000) };
            if i >= 0 {
                return Some(i as usize);
            }
            if failed(i) {
                self.fail("dequeueInputBuffer returned an error", i as i64);
                return None;
            }
            self.drain(10000);
        }
        self.fail("no input buffer for a second", self.pending as i64);
        None
    }

    fn on_hardware(&mut self, unit: &[u8]) -> Shown {
        if !unit.is_empty() {
            self.unit_to_hardware(unit);
        } else if !self.end_done {
            // the end of the stream: every picture still inside comes out, one a call
            if !self.end_sent {
                if let Some(i) = self.input() {
                    // SAFETY: the codec is alive, and the buffer is the host's.
                    unsafe { AMediaCodec_queueInputBuffer(self.codec(), i, 0, 0, 0, EOS) };
                    self.end_sent = true;
                }
            }
            for _ in 0..50 {
                if self.end_done || !self.waiting.is_empty() || self.failure.is_some() {
                    break;
                }
                self.drain(20000);
            }
        }
        if let Some((why, code)) = self.failure {
            self.leave_hardware(why, code);
            return self.soft_after_failure(&[]);
        }
        Ok(self.next_waiting())
    }

    fn unit_to_hardware(&mut self, unit: &[u8]) {
        if self.end_sent {
            // packets after an end of stream: a new stream
            // SAFETY: the codec is alive, here and below.
            unsafe { AMediaCodec_flush(self.codec()) };
            self.waiting.clear();
            self.end_sent = false;
            self.end_done = false;
            self.pending = 0;
        }
        let key = sequence(unit).is_some();
        self.kept.packet(unit, self.time, key);
        self.packets += 1;
        // DM_AV1_MC_FAIL=<n> (a diagnostic, off): the hardware decoder is taken as failed at the n-th packet of each stream, to check the way
        // back to dav1d on a phone whose decoder works
        let fail_at = env_store::av1_fail_at();
        if fail_at != 0 && self.packets == fail_at {
            self.fail("DM_AV1_MC_FAIL", fail_at as i64);
        }
        if self.failure.is_some() {
            return;
        }
        let Some(i) = self.input() else {
            return;
        };
        let codec = self.codec();
        let mut size = 0;
        // SAFETY: the input buffer is the host's until it is queued, with room for `size` bytes.
        let status = unsafe {
            let buffer = AMediaCodec_getInputBuffer(codec, i, &mut size);
            if buffer.is_null() || unit.len() > size {
                AMediaCodec_queueInputBuffer(codec, i, 0, 0, 0, 0);
                let n = unit.len() as i64;
                return self.fail("a temporal unit larger than the input buffer", n);
            }
            std::ptr::copy_nonoverlapping(unit.as_ptr(), buffer, unit.len());
            AMediaCodec_queueInputBuffer(codec, i, 0, unit.len(), self.time as u64, 0)
        };
        if status != 0 {
            return self.fail("queueInputBuffer returned an error", status.into());
        }
        self.pending += 1;
        self.drain(if self.waiting.is_empty() { 8000 } else { 0 });
        for _ in 0..10 {
            if self.pending <= PENDING || !self.waiting.is_empty() || self.failure.is_some() {
                break;
            }
            self.drain(20000);
        }
        if self.pending >= STALL {
            self.fail("no picture out", self.pending as i64);
        }
    }

    /// The hardware decoder failed inside a stream (an error from MediaCodec, an output the host cannot read, no input buffer, or no picture
    /// for [`STALL`] packets): before, an error read as "no picture yet" and every packet after it gave nothing, so the game's movie player
    /// waited for pictures that never came, at a black movie, for good. Now dav1d decodes the stream: the packets since its last key frame go to
    /// dav1d again, the pictures the hardware decoder gave from them are dropped, the rest wait behind the pictures already there, and the
    /// stream goes on on dav1d until Stop / Flush.
    fn leave_hardware(&mut self, why: &str, code: i64) {
        let failures = FAILURES.fetch_add(1, SeqCst) + 1;
        let kept = std::mem::take(&mut self.kept);
        log(format_args!(
            "[RED] movie: {} failed at packet {} of the stream ({why}, {code}): dav1d decodes the stream from its last key frame ({} packets again, {} of their pictures already given){}{}",
            self.name.as_deref().unwrap_or_default(),
            self.packets,
            kept.packets.len(),
            kept.given,
            if kept.lost {
                "; more packets than kept came since that key frame: the pictures start again at the next one"
            } else {
                ""
            },
            if failures == 2 {
                "; the session's later AV1 streams go to dav1d"
            } else {
                ""
            }
        ));
        if failures == 2 {
            HARDWARE.store(0, SeqCst);
        }
        self.hardware = None;
        self.end_sent = false;
        self.end_done = false;
        self.pending = 0;
        self.soft = true;
        self.times.clear();
        if let Some(dav1d) = &mut self.dav1d {
            dav1d.flush();
        }
        if kept.lost {
            return;
        }
        // Picture j of the replay is packet j's (one shown picture a temporal unit); the last ones come out of dav1d's frame threads when it is
        // drained (no data)
        let mut at = 0;
        let mut add = |decoder: &mut Self, unit: &[u8]| {
            let Ok(Some(picture)) = decoder.on_dav1d(unit) else {
                return false;
            };
            if at >= kept.given {
                let time = kept.packets.get(at as usize).map_or(decoder.time, |p| p.1);
                decoder.queue_copy(&picture, time);
            }
            at += 1;
            true
        };
        for (unit, _) in &kept.packets {
            add(self, unit);
        }
        while add(self, &[]) {}
    }

    fn next_waiting(&mut self) -> Option<Picture> {
        let next = self.waiting.pop_front()?;
        let (w, h) = next.size;
        let next = self.given.insert(next);
        Some(Picture {
            luma: (next.bytes.as_ptr(), w),
            chroma: Chroma::Pairs(next.bytes[w * h..].as_ptr(), w),
            size: next.size,
            colour: next.colour,
            time: Some(next.time),
        })
    }

    /// dav1d after a failure, while pictures wait: a new picture goes behind them with the time of the packet it came from (packets and shown
    /// pictures are one to one).
    fn soft_after_failure(&mut self, unit: &[u8]) -> Shown {
        if !unit.is_empty() && self.times.len() < TIMES {
            self.times.push_back(self.time);
        }
        let decoded = self.on_dav1d(unit);
        let refused = decoded.is_err();
        if let Ok(Some(picture)) = decoded {
            let time = self.times.pop_front().unwrap_or(self.time);
            self.queue_copy(&picture, time);
        }
        let next = self.next_waiting();
        if self.waiting.is_empty() {
            self.times.clear(); // dav1d's pictures go straight to the caller again, with the caller's times
        }
        if next.is_none() && refused {
            return Err(Refused);
        }
        Ok(next)
    }

    // ---- dav1d ----

    /// dav1d's planar picture as NV12: the luma in place for 8 bits, else shifted down; the chroma interleaved (subsampled from 4:2:2 and
    /// 4:4:4, grey for 4:0:0). `None` without memory.
    fn as_nv12(&mut self, picture: &dav1d::Picture) -> Option<Picture> {
        let (raw, sequence) = (picture.raw(), picture.sequence());
        let plan = pn_hz_av1_picture_plan(raw.width, raw.height, raw.layout, sequence.matrix);
        let (w, h) = (raw.width as usize, raw.height as usize);
        let (cw, ch) = (plan.chroma_width as usize, plan.chroma_height as usize);
        let shift = raw.bits - 8;
        // SAFETY: a sample of a row that is in the picture: 8 bits, or 16 for a deeper one.
        let sample = |row: *const u8, x: usize| unsafe {
            if shift != 0 {
                (row.cast::<u16>().add(x).read() >> shift) as u8
            } else {
                row.add(x).read()
            }
        };
        let row = |plane: usize, y: usize| {
            raw.planes[plane].wrapping_offset(y as isize * raw.strides[plane.min(1)])
        };
        let mut luma = (raw.planes[0], raw.strides[0] as usize);
        if shift != 0 {
            empty(&mut self.luma, w * h)?;
            for y in 0..h {
                let row = row(0, y);
                self.luma.extend((0..w).map(|x| sample(row, x)));
            }
            luma = (self.luma.as_ptr(), w);
        }
        empty(&mut self.chroma, cw * 2 * ch)?;
        if plan.monochrome {
            self.chroma.resize(cw * 2 * ch, 128);
        } else {
            let step = plan.column_step as usize;
            for y in 0..ch {
                let y = plan.row_step as usize * y;
                let (u, v) = (row(1, y), row(2, y));
                let pairs = (0..cw).flat_map(|x| [sample(u, step * x), sample(v, step * x)]);
                self.chroma.extend(pairs);
            }
        }
        Some(Picture {
            luma,
            chroma: Chroma::Pairs(self.chroma.as_ptr(), cw * 2),
            size: (w, h),
            colour: (Space::of_vpx(plan.colour), sequence.full_range != 0),
            time: None,
        })
    }

    fn open_dav1d(&mut self, threads: i32, frame_delay: i32) -> bool {
        self.dav1d = Dav1d::open(threads, frame_delay);
        if self.dav1d.is_none() {
            red!(self, "[RED] movie: dav1d could not be opened");
        }
        self.dav1d.is_some()
    }

    /// One temporal unit on dav1d, or none to take a picture still inside.
    fn on_dav1d(&mut self, unit: &[u8]) -> Shown {
        if self.dav1d.is_none() {
            let threads = match (env_store::dav1d_threads(), cores()) {
                (Some(n), _) if n > 0 => n,
                (None, 8..) => 8,
                _ => 4,
            };
            let frame_delay = env_store::dav1d_frame_delay().unwrap_or(0); // 0: several frames at a time, as many as suit the CPU
            if !self.open_dav1d(threads, frame_delay) {
                return Err(Refused);
            }
            static SAID: AtomicBool = AtomicBool::new(false);
            if once(&SAID) {
                log(format_args!(
                    "[movie] AV1: dav1d {} decoding ({}, {threads} threads, max_frame_delay {frame_delay})",
                    dav1d::version(),
                    if policy().hardware {
                        "a stream the hardware decoder refused or failed"
                    } else if env_store::av1_dav1d().is_some() {
                        "DM_AV1_DAV1D"
                    } else {
                        "no hardware AV1 decoder"
                    }
                ));
            }
        }
        let Some(dav1d) = &mut self.dav1d else {
            return Err(Refused);
        };
        let mut got = None;
        if !unit.is_empty() {
            let mut data = Data::copy(unit, 0).ok_or(Refused)?;
            for _ in 0..TRIES {
                if data.left() == 0 {
                    break;
                }
                let error = dav1d.send(&mut data);
                if error != 0 && error != AGAIN {
                    red!(
                        self,
                        "[RED] movie: dav1d refused a temporal unit ({error}, first case)"
                    );
                    return Err(Refused);
                }
                // the later one of two is shown
                got = dav1d.picture().ok().or(got);
            }
            if data.left() != 0 {
                red!(
                    self,
                    "[RED] movie: dav1d took no more data, a temporal unit dropped (first case)"
                );
                return Err(Refused);
            }
        }
        if got.is_none() {
            got = dav1d.picture().ok();
        }
        let Some(picture) = got else {
            return Ok(None);
        };
        let shown = self.as_nv12(&picture);
        if shown.is_none() && !unit.is_empty() {
            self.no_memory(&picture);
        }
        self.picture = Some(picture); // its planes are what is shown
        shown.map(Some).ok_or(Refused)
    }

    fn no_memory(&mut self, picture: &dav1d::Picture) {
        let raw = picture.raw();
        red!(
            self,
            "[RED] movie: no memory for a {}x{} AV1 picture",
            raw.width,
            raw.height
        );
    }

    // ---- Several frames at a time (DM_AV1_DAV1D=fp) ----
    // Fire Emblem Fortune's Weave's movies are single-tile 2560x1440, so inside one frame dav1d can only overlap parsing, reconstruction and the
    // post-filters; one frame in flight left a decode waiting for its whole picture. Frame-parallel decoding keeps up to max_frame_delay frames
    // in flight: a picture leaves that many packets later, with its packet's time. DM_DAV1D_THREADS (task threads, 1 to 16) and
    // DM_DAV1D_FRAME_DELAY (frames in flight, 1 to 8); defaults from the Pad 3 A/B (NR14_00 at 50 to 70 Mbit/s): 8 / 5 dropped 8 to 24 frames of
    // 300 where 6 / 3 dropped 23 to 41 and 2 / 1 fell to 9 to 12 fps.

    /// Whether this decoder does that: then [`Decoder::send`] and [`Decoder::flush`] are its calls.
    pub(crate) fn parallel(&self) -> bool {
        self.soft && policy().parallel
    }

    fn open_parallel(&mut self) -> bool {
        if self.dav1d.is_some() {
            return true;
        }
        // Absent selects the default. Explicit zero or less requests the minimum.
        let asked = |value: Option<i32>| value.map_or(0, |n| n.max(1));
        let (threads, delay) = (env_store::dav1d_threads(), env_store::dav1d_frame_delay());
        let PnAv1Workers { threads, delay } =
            pn_hz_av1_workers(cores(), asked(threads), asked(delay));
        if !self.open_dav1d(threads, delay) {
            return false;
        }
        static OPENED: AtomicI32 = AtomicI32::new(0);
        if OPENED.fetch_add(1, SeqCst) < 64 {
            log(format_args!(
                "[movie] AV1: dav1d {} decoding frame-parallel (DM_AV1_DAV1D=fp), {threads} task threads, up to {delay} frames in flight (DM_DAV1D_THREADS / DM_DAV1D_FRAME_DELAY)",
                dav1d::version()
            ));
        }
        true
    }

    /// A picture to `emit`, with its packet's time: 8-bit 4:2:0 as its three planes, anything else as NV12. `emit` copies what it keeps.
    fn emit(&mut self, picture: dav1d::Picture, emit: &mut dyn FnMut(&Picture, i64)) {
        let raw = picture.raw();
        const I420: i32 = 1;
        let shown = if raw.bits == 8 && raw.layout == I420 {
            let sequence = picture.sequence();
            let (w, h) = (raw.width, raw.height);
            let colour = pn_hz_av1_picture_plan(w, h, I420, sequence.matrix).colour;
            Some(Picture {
                luma: (raw.planes[0], raw.strides[0] as usize),
                chroma: Chroma::Planes(raw.planes[1], raw.planes[2], raw.strides[1] as usize),
                size: (w as usize, h as usize),
                colour: (Space::of_vpx(colour), sequence.full_range != 0),
                time: None,
            })
        } else {
            self.as_nv12(&picture)
        };
        match shown {
            Some(shown) => emit(&shown, raw.time),
            None => self.no_memory(&picture),
        }
    }

    /// One temporal unit; the pictures that are ready go to `emit`, in order, possibly from earlier units.
    ///
    /// A send that finds a picture waiting takes it and sends again. One look after the send: a second one in a row would drain (wait for the
    /// next frame in flight), which only the end of the stream wants.
    pub(crate) fn send(
        &mut self,
        unit: &[u8],
        time: i64,
        emit: &mut dyn FnMut(&Picture, i64),
    ) -> Result<(), Refused> {
        self.unlock_picture();
        if !self.open_parallel() {
            return Err(Refused);
        }
        let mut data = Data::copy(unit, time).ok_or(Refused)?;
        for _ in 0..TRIES {
            let Some(dav1d) = self.dav1d.as_mut().filter(|_| data.left() != 0) else {
                break;
            };
            match dav1d.send(&mut data) {
                0 => {}
                AGAIN => self.take_ready(emit)?,
                error => {
                    red!(
                        self,
                        "[RED] movie: dav1d refused a temporal unit ({error}, first case)"
                    );
                    return Err(Refused);
                }
            }
        }
        if data.left() != 0 {
            red!(
                self,
                "[RED] movie: dav1d took no more data, a temporal unit dropped (first case)"
            );
            return Err(Refused);
        }
        self.take_ready(emit)
    }

    fn take_ready(&mut self, emit: &mut dyn FnMut(&Picture, i64)) -> Result<(), Refused> {
        match self.dav1d.as_mut().map_or(Err(AGAIN), Dav1d::picture) {
            Ok(picture) => self.emit(picture, emit),
            Err(AGAIN) => {}
            Err(error) => {
                red!(
                    self,
                    "[RED] movie: dav1d decode error ({error}, first case)"
                );
                return Err(Refused);
            }
        }
        Ok(())
    }

    /// The end of the stream: every picture still in flight, in order.
    pub(crate) fn flush(&mut self, emit: &mut dyn FnMut(&Picture, i64)) {
        self.unlock_picture();
        for k in 0..TRIES {
            match self.dav1d.as_mut().map(Dav1d::picture) {
                Some(Ok(picture)) => self.emit(picture, emit),
                // the first look may not drain (a send came just before); the next one does
                Some(Err(AGAIN)) if k == 0 => {}
                Some(Err(AGAIN)) | None => break,
                Some(Err(error)) => {
                    red!(
                        self,
                        "[RED] movie: dav1d error draining the stream ({error}, first case)"
                    );
                    break;
                }
            }
        }
    }
}

const TRIES: usize = 64;

fn cores() -> std::ffi::c_long {
    // SAFETY: no memory is involved.
    unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) }
}

/// Room for `n` bytes in a buffer that is kept.
fn empty(buffer: &mut Vec<u8>, n: usize) -> Option<()> {
    buffer.clear();
    buffer.try_reserve_exact(n).ok()
}

/// The first 63 bytes, as the log has them.
fn cut(name: &CString) -> String {
    let bytes = name.as_bytes();
    String::from_utf8_lossy(&bytes[..bytes.len().min(63)]).into_owned()
}

fn by_height(height: i32) -> Space {
    if height >= 720 {
        Space::Bt709
    } else {
        Space::Bt601
    }
}

fn layout((width, height): (i32, i32)) -> PnHzYuvLayout {
    PnHzYuvLayout {
        kind: PN_HZ_YUV_NV12,
        stride: width,
        slice: height,
        left: 0,
        top: 0,
        width,
        height,
    }
}

/// The sequence header OBU of a temporal unit.
fn sequence(unit: &[u8]) -> Option<&[u8]> {
    let mut n = 0;
    // SAFETY: the unit's bytes; the header is within them.
    unsafe {
        let at = pn_hz_movie_av1_sequence(unit.as_ptr(), unit.len(), &mut n);
        (!at.is_null()).then(|| std::slice::from_raw_parts(at, n))
    }
}

fn crop_key() -> *const c_char {
    #[cfg(target_os = "android")]
    // SAFETY: a constant of the library's.
    unsafe {
        AMEDIAFORMAT_KEY_DISPLAY_CROP
    }
    #[cfg(not(target_os = "android"))]
    c"crop".as_ptr()
}
