// SPDX-License-Identifier: GPL-3.0-only
// The way packets go into stb_vorbis, and how many samples each gives, are from igawa6's C implementation in engine/host/hle_movie.c.
//! The Vorbis sound of a movie (Link's Awakening), with stb_vorbis (`third_party/stb_vorbis`, its push-data API, floats out).
//!
//! The demuxer hands over raw Vorbis packets (WebM blocks); stb_vorbis reads Ogg pages, so each packet goes in as one page of its own
//! (`movie_stream.rs`): the three headers first (identification and setup from Configure, a comment header made up here: stb_vorbis only
//! checks its type), then one page per audio packet. The page CRC is filled in: stb_vorbis checks it while resynchronising after an error.

use crate::movie_stream::{
    pn_hz_movie_ogg_page, pn_hz_movie_vorbis_pcm, pn_hz_movie_vorbis_window,
};
use rt_config::log::log;
use std::ffi::{c_int, c_uint};
use std::ptr::null_mut;

/// The fields of `stb_vorbis` that are read, with the choices `app/host/CMakeLists.txt` compiles it with;
/// `tests/test_media_abi.py` compares them.
#[repr(C)]
pub(crate) struct Stream {
    _start: [u8; 144],
    pub blocks: [c_int; 2],
    _tables: [u8; 328],
    pub mode_count: c_int,
    pub modes: [Mode; 64],
}

/// Its `Mode`, whose first byte says whether it selects the long block.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Mode {
    pub long: u8,
    _rest: [u8; 5],
}

/// `stb_vorbis_info`.
#[repr(C)]
pub(crate) struct Facts {
    pub rate: c_uint,
    pub channels: c_int,
    _memory: [c_uint; 4],
}

// tests/native/t_media_abi.c has these numbers of the source.
const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(offset_of!(Stream, blocks) == 144 && offset_of!(Stream, mode_count) == 480);
    assert!(offset_of!(Stream, modes) == 484 && size_of::<Mode>() == 6);
    assert!(size_of::<Facts>() == 24);
};

unsafe extern "C" {
    fn stb_vorbis_open_pushdata(
        data: *const u8,
        size: c_int,
        used: *mut c_int,
        error: *mut c_int,
        memory: *const u8,
    ) -> *mut Stream;
    fn stb_vorbis_get_info(stream: *mut Stream) -> Facts;
    fn stb_vorbis_decode_frame_pushdata(
        stream: *mut Stream,
        data: *const u8,
        size: c_int,
        channels: *mut c_int,
        samples: *mut *mut *mut f32,
        count: *mut c_int,
    ) -> c_int;
    fn stb_vorbis_close(stream: *mut Stream);
}

/// A page's header and its segment table.
const PAGE: usize = 27 + 255;
/// A packet of this length fits no page.
const TOO_LONG: usize = 65025;

struct Open(*mut Stream);
// SAFETY: stb_vorbis binds a stream to no thread; it is used by one at a time.
unsafe impl Send for Open {}
impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: closed once.
        unsafe { stb_vorbis_close(self.0) };
    }
}

#[derive(Default)]
pub(crate) struct Vorbis {
    /// The identification and the setup header from Configure's MediaData, "csd-0" and "csd-1", as with Android's MediaCodec.
    pub headers: [Vec<u8>; 2],
    /// Opened at the first packet.
    stream: Option<Open>,
    page: u32,
    granule: i64,
    /// Bit i: mode i selects the long block.
    long_modes: u64,
    /// Decoded samples, interleaved, that are not handed out yet.
    kept: Vec<i16>,
    /// The last packet's block size, 0 at a stream's start.
    previous: c_int,
    red: bool,
}

macro_rules! red {
    ($vorbis:expr, $($text:tt)*) => {
        if !std::mem::replace(&mut $vorbis.red, true) {
            log(format_args!($($text)*));
        }
    };
}

impl Vorbis {
    /// Stop, or a seek: the next packet opens the decoder again from the headers. `stb_vorbis_flush_pushdata` is not used: it puts the decoder
    /// into its page search mode, and the packets it gets after that (one whole page per call) never gave a sample again (Smash: the opening
    /// movie lost its sound for good after the first Flush).
    pub(crate) fn close(&mut self) {
        self.stream = None;
    }

    /// Samples of the old position are dropped.
    pub(crate) fn forget(&mut self) {
        self.kept.clear();
        self.previous = 0;
    }

    /// A packet as a page behind `pages`; nothing when it is too long for one.
    fn page(&mut self, pages: &mut Vec<u8>, packet: &[u8], first: bool) {
        let from = pages.len();
        pages.reserve(packet.len() + PAGE);
        let (sequence, room) = (self.page, packet.len() + PAGE);
        self.page = self.page.wrapping_add(1);
        // SAFETY: room for the page behind what is there, all of which is written up to the length given back.
        unsafe {
            let to = pages.as_mut_ptr().add(from);
            let (at, n) = (packet.as_ptr(), packet.len());
            let n = pn_hz_movie_ogg_page(to, room, at, n, sequence, self.granule, first);
            pages.set_len(from + n);
        }
    }

    /// The channels and the rate of the stream.
    fn open(&mut self) -> Option<(i32, i32)> {
        if self.headers.iter().any(Vec::is_empty) {
            red!(
                self,
                "[RED] movie: the Vorbis decoder got no headers (csd-0 / csd-1), outputting silence"
            );
            return None;
        }
        const COMMENT: &[u8] = b"\x03vorbis\0\0\0\0\0\0\0\0\x01";
        self.page = 0;
        self.granule = 0;
        let headers = std::mem::take(&mut self.headers);
        let mut pages = vec![];
        self.page(&mut pages, &headers[0], true);
        self.page(&mut pages, COMMENT, false);
        self.page(&mut pages, &headers[1], false);
        self.headers = headers;
        let (mut used, mut error) = (0, 0);
        // SAFETY: the pages; an open stream, whose fields these are.
        unsafe {
            let (at, n) = (pages.as_ptr(), pages.len() as c_int);
            let stream = stb_vorbis_open_pushdata(at, n, &mut used, &mut error, null_mut());
            if stream.is_null() {
                red!(
                    self,
                    "[RED] movie: Vorbis headers cannot be decoded (stb_vorbis error {error}), outputting silence"
                );
                return None;
            }
            self.stream = Some(Open(stream));
            let modes = (*stream).modes.iter().take((*stream).mode_count as usize);
            let long = modes.enumerate().filter(|(_, mode)| mode.long != 0);
            self.long_modes = long.fold(0, |bits, (i, _)| bits | 1 << i);
            let Facts { rate, channels, .. } = stb_vorbis_get_info(stream);
            log(format_args!(
                "[movie] Vorbis: {channels} channels {rate} Hz"
            ));
            Some((channels, rate as i32))
        }
    }

    /// One packet: its samples, interleaved, for an output of its own. `None` when it has none: the first packet of a stream only primes the
    /// overlap. `opened` gets the channels and the rate when the packet opens the decoder.
    ///
    /// stb_vorbis ends a packet's samples at its window's right_start, which depends on the next window, while the specification ends them at the
    /// window's centre. With blocksizes 256 / 2048, a long window before a short one gives 1,472 samples, not 1,024, and the short one 128, not
    /// 576. The total is the same, but an output no longer matches the time of the next packet, and Smash's movie player played whole blocks of
    /// silence around each change. So the samples are kept here and each packet leaves with (previous blocksize + its blocksize) / 4 of them, as
    /// with Android's MediaCodec. Samples still kept after the last packet lie past the centre of its window: the specification has none there, so
    /// they are dropped.
    pub(crate) fn decode(
        &mut self,
        packet: &[u8],
        opened: impl FnOnce(i32, i32),
    ) -> Option<Vec<i16>> {
        if self.stream.is_none() {
            let (channels, rate) = self.open()?;
            opened(channels, rate);
        }
        if packet.len() >= TOO_LONG {
            red!(
                self,
                "[RED] movie: Vorbis packet of {} bytes, larger than a page",
                packet.len()
            );
            return None;
        }
        let mut page = vec![];
        self.page(&mut page, packet, false);
        let stream = self.stream.as_ref()?.0;
        let (mut channels, mut count, mut samples) = (0, 0, null_mut());
        // SAFETY: an open stream and its fields; the samples are `count` of each channel, valid until the next call.
        let samples_out = unsafe {
            let first = packet.first().map_or(-1, |&byte| byte.into());
            let [short, long] = (*stream).blocks;
            let modes = ((*stream).mode_count, self.long_modes);
            let previous = &mut self.previous;
            let mine = pn_hz_movie_vorbis_window(first, modes.0, modes.1, short, long, previous);
            let (at, n) = (page.as_ptr(), page.len() as c_int);
            let (to, out) = (&mut channels, &mut samples);
            stb_vorbis_decode_frame_pushdata(stream, at, n, to, out, &mut count);
            if count <= 0 || channels <= 0 || samples.is_null() {
                return None;
            }
            self.granule += i64::from(count);
            let values = count as usize * channels as usize;
            self.kept.reserve(values);
            let to = self.kept.as_mut_ptr().add(self.kept.len());
            let planes = samples.cast_const().cast();
            pn_hz_movie_vorbis_pcm(to, planes, count as usize, channels as usize);
            self.kept.set_len(self.kept.len() + values);
            mine * channels as usize
        };
        self.give(samples_out)
    }

    /// Up to `n` of the values kept; `None` when none are.
    fn give(&mut self, n: usize) -> Option<Vec<i16>> {
        let n = n.min(self.kept.len());
        (n != 0).then(|| self.kept.drain(..n).collect())
    }
}

#[cfg(test)]
pub(crate) mod tests;
