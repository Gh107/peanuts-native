// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/android/aac_android.c.
//! AAC for the movie decoder (`host_os/movie.rs`) on the phone's own decoder, `AMediaCodec` "audio/mp4a-latm": raw AAC frames in, with
//! the stream's AudioSpecificConfig as csd-0, 16-bit PCM in the track's channel count out.
//!
//! It is used synchronously from the decoder's host thread: each frame is queued and the outputs that are ready are taken (waiting
//! up to 5 ms while nothing is held), so a frame comes out about one frame after it went in.
//!
//! The codec is reached through [`PnAacCodec`]: the phone's own functions, or a test's. `librt_host.a` is one object that desktop
//! tests link too, so the phone's are only named on Android.

use rt_config::log::log;
use std::alloc::Layout;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::iter::repeat_n;
use std::ptr::null_mut;

/// `AMediaCodecBufferInfo`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnAacBufferInfo {
    pub offset: i32,
    pub size: i32,
    pub time_us: i64,
    pub flags: u32,
}

/// The functions of `AMediaCodec` and `AMediaFormat` the decoder calls, each as `media/NdkMediaCodec.h` and
/// `media/NdkMediaFormat.h` have it; a codec and a format are the pointers these give.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnAacCodec {
    pub create_decoder: unsafe extern "C" fn(mime: *const c_char) -> *mut c_void,
    pub configure: unsafe extern "C" fn(
        codec: *mut c_void,
        format: *const c_void,
        surface: *mut c_void,
        crypto: *mut c_void,
        flags: u32,
    ) -> c_int,
    pub start: unsafe extern "C" fn(codec: *mut c_void) -> c_int,
    pub stop: unsafe extern "C" fn(codec: *mut c_void) -> c_int,
    pub delete_codec: unsafe extern "C" fn(codec: *mut c_void) -> c_int,
    pub name: unsafe extern "C" fn(codec: *mut c_void, name: *mut *mut c_char) -> c_int,
    pub release_name: unsafe extern "C" fn(codec: *mut c_void, name: *mut c_char),
    pub dequeue_input: unsafe extern "C" fn(codec: *mut c_void, wait_us: i64) -> isize,
    pub input: unsafe extern "C" fn(codec: *mut c_void, i: usize, size: *mut usize) -> *mut u8,
    pub queue_input: unsafe extern "C" fn(
        codec: *mut c_void,
        i: usize,
        offset: i64,
        size: usize,
        time_us: u64,
        flags: u32,
    ) -> c_int,
    pub dequeue_output:
        unsafe extern "C" fn(codec: *mut c_void, info: *mut PnAacBufferInfo, wait_us: i64) -> isize,
    pub output: unsafe extern "C" fn(codec: *mut c_void, i: usize, size: *mut usize) -> *mut u8,
    pub release_output: unsafe extern "C" fn(codec: *mut c_void, i: usize, render: bool) -> c_int,
    pub output_format: unsafe extern "C" fn(codec: *mut c_void) -> *mut c_void,
    pub new_format: unsafe extern "C" fn() -> *mut c_void,
    pub delete_format: unsafe extern "C" fn(format: *mut c_void) -> c_int,
    pub set_string:
        unsafe extern "C" fn(format: *mut c_void, key: *const c_char, value: *const c_char),
    pub set_int32: unsafe extern "C" fn(format: *mut c_void, key: *const c_char, value: i32),
    pub set_buffer: unsafe extern "C" fn(
        format: *mut c_void,
        key: *const c_char,
        data: *const c_void,
        size: usize,
    ),
    pub get_int32:
        unsafe extern "C" fn(format: *mut c_void, key: *const c_char, value: *mut i32) -> bool,
}

/// cbindgen:ignore
#[cfg(target_os = "android")]
mod phone {
    use super::*;

    #[link(name = "mediandk")]
    unsafe extern "C" {
        fn AMediaCodec_createDecoderByType(mime: *const c_char) -> *mut c_void;
        fn AMediaCodec_configure(
            codec: *mut c_void,
            format: *const c_void,
            surface: *mut c_void,
            crypto: *mut c_void,
            flags: u32,
        ) -> c_int;
        fn AMediaCodec_start(codec: *mut c_void) -> c_int;
        fn AMediaCodec_stop(codec: *mut c_void) -> c_int;
        fn AMediaCodec_delete(codec: *mut c_void) -> c_int;
        fn AMediaCodec_getName(codec: *mut c_void, name: *mut *mut c_char) -> c_int;
        fn AMediaCodec_releaseName(codec: *mut c_void, name: *mut c_char);
        fn AMediaCodec_dequeueInputBuffer(codec: *mut c_void, wait_us: i64) -> isize;
        fn AMediaCodec_getInputBuffer(codec: *mut c_void, i: usize, size: *mut usize) -> *mut u8;
        fn AMediaCodec_queueInputBuffer(
            codec: *mut c_void,
            i: usize,
            offset: i64, // off_t of a 64-bit phone, the only kind the host runs on
            size: usize,
            time_us: u64,
            flags: u32,
        ) -> c_int;
        fn AMediaCodec_dequeueOutputBuffer(
            codec: *mut c_void,
            info: *mut PnAacBufferInfo,
            wait_us: i64,
        ) -> isize;
        fn AMediaCodec_getOutputBuffer(codec: *mut c_void, i: usize, size: *mut usize) -> *mut u8;
        fn AMediaCodec_releaseOutputBuffer(codec: *mut c_void, i: usize, render: bool) -> c_int;
        fn AMediaCodec_getOutputFormat(codec: *mut c_void) -> *mut c_void;
        fn AMediaFormat_new() -> *mut c_void;
        fn AMediaFormat_delete(format: *mut c_void) -> c_int;
        fn AMediaFormat_setString(format: *mut c_void, key: *const c_char, value: *const c_char);
        fn AMediaFormat_setInt32(format: *mut c_void, key: *const c_char, value: i32);
        fn AMediaFormat_setBuffer(
            format: *mut c_void,
            key: *const c_char,
            data: *const c_void,
            size: usize,
        );
        fn AMediaFormat_getInt32(format: *mut c_void, key: *const c_char, value: *mut i32) -> bool;
    }

    pub const CODEC: Option<PnAacCodec> = Some(PnAacCodec {
        create_decoder: AMediaCodec_createDecoderByType,
        configure: AMediaCodec_configure,
        start: AMediaCodec_start,
        stop: AMediaCodec_stop,
        delete_codec: AMediaCodec_delete,
        name: AMediaCodec_getName,
        release_name: AMediaCodec_releaseName,
        dequeue_input: AMediaCodec_dequeueInputBuffer,
        input: AMediaCodec_getInputBuffer,
        queue_input: AMediaCodec_queueInputBuffer,
        dequeue_output: AMediaCodec_dequeueOutputBuffer,
        output: AMediaCodec_getOutputBuffer,
        release_output: AMediaCodec_releaseOutputBuffer,
        output_format: AMediaCodec_getOutputFormat,
        new_format: AMediaFormat_new,
        delete_format: AMediaFormat_delete,
        set_string: AMediaFormat_setString,
        set_int32: AMediaFormat_setInt32,
        set_buffer: AMediaFormat_setBuffer,
        get_int32: AMediaFormat_getInt32,
    });
}

/// A computer has no `AMediaCodec`.
///
/// cbindgen:ignore
#[cfg(not(target_os = "android"))]
mod phone {
    pub const CODEC: Option<super::PnAacCodec> = None;
}

const MIME: &CStr = c"audio/mp4a-latm";
// the values of AMEDIAFORMAT_KEY_*, which are MediaFormat.KEY_* of the Java API
const KEY_MIME: &CStr = c"mime";
const KEY_RATE: &CStr = c"sample-rate";
const KEY_CHANNELS: &CStr = c"channel-count";
const KEY_ADTS: &CStr = c"is-adts";
const KEY_ENCODING: &CStr = c"pcm-encoding";
const KEY_CONFIG: &CStr = c"csd-0";
// AudioFormat.ENCODING_PCM_*
const PCM_16: i32 = 2;
const PCM_FLOAT: i32 = 4;
// AMEDIACODEC_INFO_OUTPUT_*
const FORMAT_CHANGED: isize = -2;
const BUFFERS_CHANGED: isize = -3;

/// The most channels a decoder's output is taken in when they are not the track's.
const MOST_CHANNELS: usize = 8;

/// The sample rates by their index (ISO 14496-3 table 1.18).
const RATES: [i32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

/// What a decoder is configured with.
#[derive(Debug, PartialEq)]
struct Track {
    rate: i32,
    channels: i32,
    config: [u8; 64],
    config_len: usize,
}

impl Track {
    /// `rate` and `channels` as Configure had them, 0 or less when not known: the AudioSpecificConfig says them then, or they
    /// are 48 kHz and stereo. Without a configuration (none, or more than 64 bytes) an AAC-LC one is made from them.
    fn new(mut rate: i32, mut channels: i32, given: &[u8]) -> Self {
        let mut config = [0; 64];
        let mut config_len = 0;
        if let Some(room) = config.get_mut(..given.len()) {
            room.copy_from_slice(given);
            config_len = given.len();
        }
        if config_len >= 2 {
            // sampling frequency index and channel configuration
            let its_rate = RATES.get(usize::from((config[0] & 7) << 1 | config[1] >> 7));
            let its_channels = i32::from(config[1] >> 3 & 15);
            if let (Some(&its), true) = (its_rate, rate <= 0) {
                rate = its;
            }
            if (1..8).contains(&its_channels) && channels <= 0 {
                channels = if its_channels == 7 { 8 } else { its_channels };
            }
        }
        if rate <= 0 {
            rate = 48000;
        }
        if channels <= 0 {
            channels = 2;
        }
        if config_len == 0 {
            let index = RATES.iter().position(|&r| r == rate).unwrap_or(3) as u8;
            config[0] = 2 << 3 | index >> 1;
            config[1] = (index & 1) << 7 | (channels as u8 & 15) << 3;
            config_len = 2;
        }
        Self {
            rate,
            channels,
            config,
            config_len,
        }
    }
}

/// One frame of `from` in `to` channels, which are not as many: one channel goes to every output, one output is the mean of all,
/// and else the first ones are taken and the rest are silent (a decoder that turns a mono track with parametric stereo into
/// stereo, say).
fn map_frame(from: &[i16], to: usize, out: &mut Vec<i16>) {
    if let [one] = from {
        out.extend(repeat_n(*one, to));
    } else if to == 1 {
        let sum: i32 = from.iter().map(|&s| i32::from(s)).sum();
        out.push((sum / from.len() as i32) as i16);
    } else {
        let taken = from.len().min(to);
        out.extend_from_slice(&from[..taken]);
        out.extend(repeat_n(0, to - taken));
    }
}

/// A float sample in 16 bits: cut toward zero, held to what 16 bits have, and NaN silent.
fn from_float(v: f32) -> i16 {
    (v * 32767.0) as i16
}

/// The decoder of one AAC track.
pub struct PnAac {
    api: PnAacCodec,
    codec: *mut c_void,
    /// The track's.
    rate: i32,
    channels: usize,
    /// The decoder's output: as many channels as the track, or `MOST_CHANNELS` at most.
    out_channels: usize,
    float: bool,
    /// Samples in the track's channel count, not handed out yet.
    fifo: Vec<i16>,
    /// A frame dropped or a rate that is not the track's has been told.
    told: bool,
}

impl PnAac {
    /// One output buffer into the FIFO, in the track's channel count. Without memory for it, it is left out.
    fn keep(&mut self, data: &[u8]) {
        let (from, to) = (self.out_channels, self.channels);
        let frames = data.len() / (from * if self.float { 4 } else { 2 });
        if self.fifo.try_reserve_exact(frames * to).is_err() {
            return;
        }
        if self.float {
            let samples = data.chunks_exact(4);
            self.push(
                samples.map(|b| from_float(f32::from_ne_bytes([b[0], b[1], b[2], b[3]]))),
                frames,
            );
        } else {
            let samples = data.chunks_exact(2);
            self.push(samples.map(|b| i16::from_ne_bytes([b[0], b[1]])), frames);
        }
    }

    fn push(&mut self, mut samples: impl Iterator<Item = i16>, frames: usize) {
        let (from, to) = (self.out_channels, self.channels);
        if from == to {
            self.fifo.extend(samples.take(frames * to));
            return;
        }
        let mut frame = [0; MOST_CHANNELS];
        let Some(frame) = frame.get_mut(..from) else {
            return;
        };
        for _ in 0..frames {
            frame
                .iter_mut()
                .zip(&mut samples)
                .for_each(|(at, s)| *at = s);
            map_frame(frame, to, &mut self.fifo);
        }
    }

    /// The decoder's output is of another kind from here on.
    ///
    /// # Safety
    /// The codec is started.
    unsafe fn format_changed(&mut self) {
        // SAFETY: the caller's contract; the format is this call's own, and deleted once.
        unsafe {
            let format = (self.api.output_format)(self.codec);
            let get = |key: &CStr| {
                let mut v = 0;
                (self.api.get_int32)(format, key.as_ptr(), &mut v).then_some(v)
            };
            if let Some(v) = get(KEY_CHANNELS) {
                if (1..=MOST_CHANNELS as i32).contains(&v) {
                    self.out_channels = v as usize;
                }
            }
            if let Some(v) = get(KEY_ENCODING) {
                self.float = v == PCM_FLOAT;
            }
            if let Some(v) = get(KEY_RATE) {
                if v != self.rate && !self.told {
                    self.told = true;
                    log(format_args!(
                        "[RED] movie: the AAC decoder outputs {v} Hz for a {} Hz track (SBR); played as it comes",
                        self.rate
                    ));
                }
            }
            if self.out_channels != self.channels {
                log(format_args!(
                    "[movie] AAC: the decoder outputs {} channels for a {}-channel track: mapped",
                    self.out_channels, self.channels
                ));
            }
            (self.api.delete_format)(format);
        }
    }

    /// Takes every output that is ready, waiting for the first one only.
    ///
    /// # Safety
    /// The codec is started.
    unsafe fn drain(&mut self, mut wait_us: i64) {
        loop {
            let mut info = PnAacBufferInfo::default();
            // SAFETY: the caller's contract.
            let i = unsafe { (self.api.dequeue_output)(self.codec, &mut info, wait_us) };
            wait_us = 0;
            let i = match i {
                FORMAT_CHANGED => {
                    // SAFETY: the caller's contract.
                    unsafe { self.format_changed() };
                    continue;
                }
                BUFFERS_CHANGED => continue,
                _ => match usize::try_from(i) {
                    Ok(i) => i,
                    Err(_) => return,
                },
            };
            let mut room = 0;
            // SAFETY: the codec gave the index, and the buffer is the host's until it is released.
            unsafe {
                let buffer = (self.api.output)(self.codec, i, &mut room);
                let within = usize::try_from(info.offset)
                    .ok()
                    .zip(usize::try_from(info.size).ok())
                    .filter(|&(at, n)| n > 0 && at + n <= room);
                if let (false, Some((at, n))) = (buffer.is_null(), within) {
                    self.keep(std::slice::from_raw_parts(buffer.add(at), n));
                }
                (self.api.release_output)(self.codec, i, false);
            }
        }
    }

    /// One AAC frame into the decoder; one it takes no input for within 70 ms is dropped.
    ///
    /// # Safety
    /// The codec is started.
    unsafe fn feed(&mut self, packet: &[u8], time_us: i64) {
        // SAFETY: the caller's contract; the codec gave the index, and the input buffer has `room` bytes.
        unsafe {
            let mut i = (self.api.dequeue_input)(self.codec, 20_000);
            if i < 0 {
                self.drain(0);
                i = (self.api.dequeue_input)(self.codec, 50_000);
            }
            let Ok(i) = usize::try_from(i) else {
                if !self.told {
                    self.told = true;
                    log(format_args!(
                        "[RED] movie: the AAC decoder takes no input (first case): a frame is dropped"
                    ));
                }
                return;
            };
            let mut room = 0;
            let buffer = (self.api.input)(self.codec, i, &mut room);
            // a frame that does not fit is not cut: the buffer goes back empty
            let n = if buffer.is_null() || packet.len() > room {
                0
            } else {
                buffer.copy_from_nonoverlapping(packet.as_ptr(), packet.len());
                packet.len()
            };
            (self.api.queue_input)(self.codec, i, 0, n, time_us.max(0) as u64, 0);
        }
    }

    /// Whole frames from the FIFO, at most `most` samples; how many.
    ///
    /// # Safety
    /// `out` is writable for `most` samples.
    unsafe fn take(&mut self, out: *mut i16, most: usize) -> usize {
        let n = self.fifo.len().min(most);
        let n = n - n % self.channels;
        if n > 0 {
            // SAFETY: both hold `n` samples, and the FIFO is this decoder's own.
            unsafe { out.copy_from_nonoverlapping(self.fifo.as_ptr(), n) };
            self.fifo.drain(..n);
        }
        n
    }
}

/// A started decoder for `track`; null, with the reason in the log, when there is none.
///
/// # Safety
/// The functions of `api` do what the NDK's do.
unsafe fn open(api: PnAacCodec, track: &Track) -> *mut PnAac {
    let Track { rate, channels, .. } = *track;
    // SAFETY: the NDK's calls in the order it wants them; every string ends in a NUL, and setBuffer copies the configuration.
    unsafe {
        let codec = (api.create_decoder)(MIME.as_ptr());
        if codec.is_null() {
            return no_decoder();
        }
        let format = (api.new_format)();
        (api.set_string)(format, KEY_MIME.as_ptr(), MIME.as_ptr());
        for (key, value) in [
            (KEY_RATE, rate),
            (KEY_CHANNELS, channels),
            (KEY_ADTS, 0),
            (KEY_ENCODING, PCM_16),
        ] {
            (api.set_int32)(format, key.as_ptr(), value);
        }
        let config = track.config.as_ptr().cast();
        (api.set_buffer)(format, KEY_CONFIG.as_ptr(), config, track.config_len);
        let mut status = (api.configure)(codec, format, null_mut(), null_mut(), 0);
        (api.delete_format)(format);
        if status == 0 {
            status = (api.start)(codec);
        }
        if status != 0 {
            log(format_args!(
                "[RED] movie: AMediaCodec refuses the AAC configuration ({status}; {channels} channels {rate} Hz), outputting silence"
            ));
            (api.delete_codec)(codec);
            return null_mut();
        }
        let aac = std::alloc::alloc(Layout::new::<PnAac>()).cast::<PnAac>();
        if aac.is_null() {
            (api.stop)(codec);
            (api.delete_codec)(codec);
            return null_mut();
        }
        aac.write(PnAac {
            api,
            codec,
            rate,
            channels: channels as usize, // 1 or more
            out_channels: channels as usize,
            float: false,
            fifo: Vec::new(),
            told: false,
        });
        let mut name = null_mut();
        (api.name)(codec, &mut name);
        let shown = if name.is_null() {
            c"AMediaCodec"
        } else {
            CStr::from_ptr(name)
        };
        log(format_args!(
            "[movie] AAC: {}, {channels} channels {rate} Hz, AudioSpecificConfig {} bytes (object type {})",
            shown.to_string_lossy(),
            track.config_len,
            track.config[0] >> 3
        ));
        if !name.is_null() {
            (api.release_name)(codec, name);
        }
        aac
    }
}

fn no_decoder() -> *mut PnAac {
    log(format_args!(
        "[RED] movie: the phone has no AAC decoder (audio/mp4a-latm), outputting silence"
    ));
    null_mut()
}

/// A decoder for an AAC track; NULL, with the reason in the log, when the phone has none or it refuses the configuration.
///
/// `rate` and `channels`: the track's (Configure's MediaData), 0 when not known; filled from the AudioSpecificConfig `config`, or
/// 48 kHz stereo. Without a configuration an AAC-LC one is made from them. `codec`: the functions to decode with, NULL for the
/// phone's `AMediaCodec`.
///
/// # Safety
/// `codec` is NULL or functions that do what the NDK's do; `rate` and `channels` are writable; `config` is readable for `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_aac_new(
    codec: *const PnAacCodec,
    rate: *mut i32,
    channels: *mut i32,
    config: *const u8,
    n: i32,
) -> *mut PnAac {
    // SAFETY: the caller's contract.
    unsafe {
        let given = match usize::try_from(n) {
            Ok(n) if n > 0 => std::slice::from_raw_parts(config, n),
            _ => &[],
        };
        let track = Track::new(rate.read(), channels.read(), given);
        rate.write(track.rate);
        channels.write(track.channels);
        match codec.as_ref().copied().or(phone::CODEC) {
            Some(api) => open(api, &track),
            None => no_decoder(),
        }
    }
}

/// Ends a decoder; NULL is none.
///
/// # Safety
/// `aac` is NULL or came from `pn_hz_aac_new`, and is not used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_aac_free(aac: *mut PnAac) {
    if aac.is_null() {
        return;
    }
    // SAFETY: the caller's contract; `open` allocated it with the layout a Box has.
    unsafe {
        let aac = Box::from_raw(aac);
        (aac.api.stop)(aac.codec);
        (aac.api.delete_codec)(aac.codec);
    }
}

/// One AAC frame in (none with `n` of 0 or less); 16-bit PCM, interleaved in the track's channel count, out: at most `most`
/// samples, one output's worth. Returns the samples written, 0 while the decoder is still priming. Samples beyond `most` wait for
/// the next call.
///
/// # Safety
/// `aac` came from `pn_hz_aac_new`, and no other thread uses it; `packet` is readable for `n` bytes, `out` writable for `most`
/// samples.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_aac_decode(
    aac: *mut PnAac,
    packet: *const u8,
    n: i32,
    time_us: i64,
    out: *mut i16,
    most: i32,
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        let aac = &mut *aac;
        if let Ok(n @ 1..) = usize::try_from(n) {
            aac.feed(std::slice::from_raw_parts(packet, n), time_us);
        }
        aac.drain(if aac.fifo.is_empty() { 5000 } else { 0 });
        aac.take(out, usize::try_from(most).unwrap_or(0)) as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(rate: i32, channels: i32, given: &[u8]) -> (i32, i32, usize) {
        let t = Track::new(rate, channels, given);
        assert!(given.is_empty() || given.len() > 64 || t.config[..t.config_len] == *given);
        (t.rate, t.channels, t.config_len)
    }

    #[test]
    fn the_configuration_says_what_configure_did_not() {
        assert_eq!(of(0, 0, &[0x12, 0x10]), (44100, 2, 2)); // AAC-LC, 44.1 kHz, stereo
        assert_eq!(of(0, 0, &[0x11, 0xb8, 0x55]), (48000, 8, 3)); // configuration 7 is 7.1
        assert_eq!(of(0, 0, &[0x16, 0x08]), (7350, 1, 2)); // the last rate of the table
        assert_eq!(of(32000, 0, &[0x12, 0x10]), (32000, 2, 2)); // what Configure said stays
        assert_eq!(of(0, 6, &[0x12, 0x10]), (44100, 6, 2));
        // an index past the rates, no channel configuration or a reserved one
        assert_eq!(of(0, 0, &[0x17, 0x80]), (48000, 2, 2));
        assert_eq!(of(-1, -1, &[0x12, 0x40]), (44100, 2, 2));
        assert_eq!(of(0, 0, &[0x12]), (48000, 2, 1)); // too short to say anything
        assert_eq!(of(0, 0, &[0x12; 64]).2, 64);
    }

    #[test]
    fn a_configuration_is_made_when_there_is_none() {
        let made = |rate, channels, given: &[u8]| {
            let t = Track::new(rate, channels, given);
            assert_eq!(t.config_len, 2);
            [t.config[0], t.config[1]]
        };
        assert_eq!(made(48000, 2, &[]), [0x11, 0x90]);
        assert_eq!(made(44100, 1, &[]), [0x12, 0x08]);
        assert_eq!(made(12345, 2, &[]), [0x11, 0x90]); // a rate of none: 48 kHz
        assert_eq!(made(0, 0, &[0xff; 65]), [0x11, 0x90]); // too long to be one
    }

    #[test]
    fn frames_in_another_channel_count() {
        let map = |from: &[i16], to| {
            let mut out = Vec::new();
            map_frame(from, to, &mut out);
            out
        };
        assert_eq!(map(&[5], 3), [5, 5, 5]);
        assert_eq!(map(&[10, 21], 1), [15]);
        assert_eq!(map(&[-10, -31], 1), [-20]); // toward zero
        assert_eq!(map(&[i16::MIN; 8], 1), [i16::MIN]);
        assert_eq!(map(&[1, 2], 4), [1, 2, 0, 0]);
        assert_eq!(map(&[1, 2, 3, 4, 5, 6], 2), [1, 2]);
    }

    #[test]
    fn floats_in_16_bits() {
        let given = [0.0, 1.0, -1.0, 2.0, -2.0, -1.00002, 0.5, f32::NAN];
        assert_eq!(
            given.map(from_float),
            [0, 32767, -32767, 32767, -32768, -32767, 16383, 0]
        );
        assert_eq!(from_float(f32::INFINITY), 32767);
        assert_eq!(from_float(f32::NEG_INFINITY), -32768);
    }

    /// A codec whose outputs are listed: a wait's answer, with the buffer's offset and size.
    struct Fake {
        outputs: Vec<(isize, i32, i32)>,
        data: [u8; 64],
        input: [u8; 8],
        queued: Vec<(usize, u64)>,
        inputs: Vec<isize>,
        waits: Vec<i64>,
        released: usize,
        ended: usize,
        format: [Option<i32>; 3],
        status: c_int,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                outputs: Vec::new(),
                data: std::array::from_fn(|i| i as u8),
                input: [0; 8],
                queued: Vec::new(),
                inputs: Vec::new(),
                waits: Vec::new(),
                released: 0,
                ended: 0,
                format: [None; 3],
                status: 0,
            }
        }
    }

    thread_local!(static FAKE: std::cell::RefCell<Fake> = std::cell::RefCell::new(Fake::new()));

    fn fake<T>(f: impl FnOnce(&mut Fake) -> T) -> T {
        FAKE.with_borrow_mut(f)
    }

    const HANDLE: *mut c_void = std::ptr::dangling_mut::<u64>().cast();

    unsafe extern "C" fn create(_: *const c_char) -> *mut c_void {
        HANDLE
    }
    unsafe extern "C" fn configure(
        _: *mut c_void,
        _: *const c_void,
        _: *mut c_void,
        _: *mut c_void,
        _: u32,
    ) -> c_int {
        fake(|f| f.status)
    }
    unsafe extern "C" fn fine(_: *mut c_void) -> c_int {
        0
    }
    unsafe extern "C" fn end(_: *mut c_void) -> c_int {
        fake(|f| f.ended += 1);
        0
    }
    unsafe extern "C" fn name(_: *mut c_void, _: *mut *mut c_char) -> c_int {
        -1
    }
    unsafe extern "C" fn release_name(_: *mut c_void, _: *mut c_char) {}
    unsafe extern "C" fn dequeue_input(_: *mut c_void, _: i64) -> isize {
        fake(|f| f.inputs.pop().unwrap_or(0))
    }
    unsafe extern "C" fn input(_: *mut c_void, _: usize, size: *mut usize) -> *mut u8 {
        // SAFETY: the decoder's own.
        unsafe { size.write(8) };
        fake(|f| f.input.as_mut_ptr())
    }
    unsafe extern "C" fn queue_input(
        _: *mut c_void,
        _: usize,
        _: i64,
        size: usize,
        time: u64,
        _: u32,
    ) -> c_int {
        fake(|f| f.queued.push((size, time)));
        0
    }
    unsafe extern "C" fn dequeue_output(
        _: *mut c_void,
        info: *mut PnAacBufferInfo,
        wait: i64,
    ) -> isize {
        fake(|f| {
            f.waits.push(wait);
            if f.outputs.is_empty() {
                return -1;
            }
            let (i, offset, size) = f.outputs.remove(0);
            // SAFETY: the decoder's own.
            unsafe { ((*info).offset, (*info).size) = (offset, size) };
            i
        })
    }
    unsafe extern "C" fn output(_: *mut c_void, _: usize, size: *mut usize) -> *mut u8 {
        // SAFETY: the decoder's own.
        unsafe { size.write(64) };
        fake(|f| f.data.as_mut_ptr())
    }
    unsafe extern "C" fn release_output(_: *mut c_void, _: usize, _: bool) -> c_int {
        fake(|f| f.released += 1);
        0
    }
    unsafe extern "C" fn format(_: *mut c_void) -> *mut c_void {
        HANDLE
    }
    unsafe extern "C" fn new_format() -> *mut c_void {
        HANDLE
    }
    unsafe extern "C" fn set_string(_: *mut c_void, _: *const c_char, _: *const c_char) {}
    unsafe extern "C" fn set_int32(_: *mut c_void, _: *const c_char, _: i32) {}
    unsafe extern "C" fn set_buffer(_: *mut c_void, _: *const c_char, _: *const c_void, _: usize) {}
    unsafe extern "C" fn get_int32(_: *mut c_void, key: *const c_char, v: *mut i32) -> bool {
        // SAFETY: one of this file's keys.
        let key = unsafe { CStr::from_ptr(key) };
        let at = [KEY_CHANNELS, KEY_ENCODING, KEY_RATE]
            .iter()
            .position(|&k| k == key);
        match at.and_then(|at| fake(|f| f.format[at])) {
            // SAFETY: the decoder's own.
            Some(value) => unsafe { v.write(value) },
            None => return false,
        }
        true
    }

    const CODEC: PnAacCodec = PnAacCodec {
        create_decoder: create,
        configure,
        start: fine,
        stop: fine,
        delete_codec: end,
        name,
        release_name,
        dequeue_input,
        input,
        queue_input,
        dequeue_output,
        output,
        release_output,
        output_format: format,
        new_format,
        delete_format: fine,
        set_string,
        set_int32,
        set_buffer,
        get_int32,
    };

    /// A stereo decoder on the fake codec.
    struct Decoder(*mut PnAac);

    impl Decoder {
        fn new() -> Self {
            fake(|f| *f = Fake::new());
            let (mut rate, mut channels) = (48000, 2);
            // SAFETY: a codec's functions, and no configuration.
            let aac =
                unsafe { pn_hz_aac_new(&CODEC, &mut rate, &mut channels, std::ptr::null(), 0) };
            assert!(!aac.is_null());
            Self(aac)
        }

        fn decode(&self, packet: &[u8], time: i64, most: i32) -> Vec<i16> {
            let mut out = [0; 64];
            let n = packet.len() as i32;
            // SAFETY: a live decoder; `most` is never over 64 here.
            let n = unsafe {
                pn_hz_aac_decode(self.0, packet.as_ptr(), n, time, out.as_mut_ptr(), most)
            };
            out[..n as usize].to_vec()
        }
    }

    impl Drop for Decoder {
        fn drop(&mut self) {
            // SAFETY: not used again.
            unsafe { pn_hz_aac_free(self.0) };
        }
    }

    #[test]
    fn samples_beyond_the_room_wait_for_the_next_call() {
        let d = Decoder::new();
        fake(|f| f.outputs = vec![(-2, 0, 0), (0, 0, 16), (-3, 0, 0), (1, 4, 9)]);
        let first = d.decode(&[1, 2, 3], -5, 5);
        let sample = |at: u8| i16::from_ne_bytes([at, at + 1]);
        assert_eq!(first, [0, 2, 4, 6].map(sample)); // whole frames only
        assert_eq!(d.decode(&[], 0, -1), []);
        assert_eq!(
            d.decode(&[], 0, 64),
            [8, 10, 12, 14, 4, 6, 8, 10].map(sample)
        );
        fake(|f| {
            assert_eq!(f.waits, [5000, 0, 0, 0, 0, 0, 0]);
            assert_eq!(f.queued, [(3, 0)]);
            assert_eq!((f.input[..4].to_vec(), f.released), (vec![1, 2, 3, 0], 2));
        });
        drop(d);
        assert_eq!(fake(|f| f.ended), 1);
    }

    #[test]
    fn a_frame_without_room_is_not_cut_or_is_dropped() {
        let d = Decoder::new();
        d.decode(&[7; 9], 11, 0);
        fake(|f| f.inputs = vec![0, -1]); // taken the second time
        d.decode(&[7; 8], 12, 0);
        fake(|f| f.inputs = vec![-1, -1]);
        d.decode(&[7; 8], 13, 0);
        assert_eq!(fake(|f| f.queued.clone()), [(0, 11), (8, 12)]);
    }

    #[test]
    fn an_output_outside_its_buffer_is_left_out() {
        let d = Decoder::new();
        // before the buffer, past its end, of no size: none is read, each is given back
        let outside = [(0, -4, 32), (0, 60, 8), (0, 0, 65), (0, 8, 0), (0, 8, -8)];
        fake(|f| f.outputs = outside.to_vec());
        assert_eq!(d.decode(&[], 0, 64), []);
        assert_eq!(fake(|f| f.released), 5);
        fake(|f| f.outputs = vec![(0, 60, 4)]);
        assert_eq!(d.decode(&[], 0, 64).len(), 2);
    }

    #[test]
    fn an_output_of_another_kind_is_mapped() {
        let d = Decoder::new();
        fake(|f| {
            f.data[..4].copy_from_slice(&0.5f32.to_ne_bytes());
            f.data[4..8].copy_from_slice(&(-3.0f32).to_ne_bytes());
            f.format = [Some(1), Some(4), Some(96000)];
            f.outputs = vec![(-2, 0, 0), (0, 0, 8)];
        });
        assert_eq!(d.decode(&[], 0, 64), [16383, 16383, -32768, -32768]);
        fake(|f| {
            f.format = [Some(9), Some(2), None]; // more channels than are taken: as before
            f.outputs = vec![(-2, 0, 0), (0, 4, 2)];
        });
        assert_eq!(d.decode(&[], 0, 64).len(), 2);
    }

    #[test]
    fn no_decoder_for_a_refused_configuration_or_without_a_codec() {
        fake(|f| {
            *f = Fake::new();
            f.status = -10000;
        });
        let (mut rate, mut channels) = (0, 0);
        let config = [0x12, 0x10];
        let api = CODEC;
        for codec in [&raw const api, std::ptr::null()] {
            // SAFETY: a codec's functions or none, and a configuration of two bytes.
            let aac = unsafe { pn_hz_aac_new(codec, &mut rate, &mut channels, config.as_ptr(), 2) };
            assert!(aac.is_null());
            assert_eq!((rate, channels), (44100, 2));
        }
        assert_eq!(fake(|f| f.ended), 1);
        // SAFETY: none.
        unsafe { pn_hz_aac_free(null_mut()) };
    }
}
