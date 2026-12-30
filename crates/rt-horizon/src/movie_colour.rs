// SPDX-License-Identifier: GPL-3.0-only
// The rule is based on igawa6's C implementation in engine/host/movie_vui.h.
//! The colour space an H.264 stream declares in its SPS's VUI, and the movie key `nv12-colorspace` (`host_os/movie.rs`
//! `md_format`) of a declared one, by the rule of the SDK's own decoder.
//!
//! Read in Kirby Star Allies 4.0.0a's subsdk0 (NintendoSDK_movie, SDK 4.4.1): NVMM's decoder picks an NvColorSpace in
//! `cbBeginSequence` (+0x62f80): BT.709 only when the stream declares matrix_coefficients 1, colour_primaries 1 and
//! transfer_characteristics 1 or 13, BT.2020 for matrix 9, else BT.601; full range from video_full_range_flag; no rule by
//! picture size. `ACodec::sendFormatChange` passes it on as `hw-buf-ColorSpace` and `movie::convertMessageToMediaData`
//! (+0x2d8c48) sets `nv12-colorspace` = `hw-buf-ColorSpace` / 32 + 1: 1 BT.601 limited, 2 BT.601 full, 3 BT.709 limited,
//! 4 BT.709 full, 5 BT.2020.
//!
//! Android's MediaCodec reports a default by resolution instead (BT.709 for HD) when the stream declares nothing: Devil May
//! Cry 3's HD movies drew red with 3 (#975); their SPSs have no VUI, so they get 1.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::Relaxed};

/// The matrix a movie's pictures are converted with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Matrix {
    Bt601 = 0,
    Bt709 = 1,
    Bt2020 = 2,
}

/// The bits of a NAL unit's payload, the highest of each byte first; `None` past the end.
pub(crate) struct Bits<'a> {
    pub nal: &'a [u8],
    /// In the NAL unit, not the payload.
    pub at: usize,
}

impl Bits<'_> {
    pub(crate) fn bit(&mut self) -> Option<u32> {
        let i = self.at / 8;
        // the 3 of 00 00 03 is no payload (H.264 7.4.1)
        if self.at % 8 == 0 && i >= 2 && self.nal.get(i - 2..=i) == Some(&[0, 0, 3]) {
            self.at += 8;
        }
        let bit = self.nal.get(self.at / 8)? >> (7 - self.at % 8) & 1;
        self.at += 1;
        Some(bit.into())
    }

    pub(crate) fn flag(&mut self) -> Option<bool> {
        Some(self.bit()? == 1)
    }

    /// u(n), at most 32 bits.
    pub(crate) fn u(&mut self, n: u32) -> Option<u32> {
        (0..n).try_fold(0, |v, _| Some(v << 1 | self.bit()?))
    }

    /// ue(v); `None` for more than 31 leading zeros too.
    pub(crate) fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1 << zeros) - 1 + self.u(zeros)?)
    }

    /// se(v).
    pub(crate) fn se(&mut self) -> Option<i32> {
        let code = self.ue()?;
        let half = (code / 2 + (code & 1)) as i32;
        Some(if code & 1 == 1 { half } else { -half })
    }

    /// A scaling list of `size` entries (7.3.2.1.1.1), read over.
    pub(crate) fn skip_scaling_list(&mut self, size: u32) -> Option<()> {
        let (mut last, mut next) = (8_i32, 8);
        for _ in 0..size {
            if next != 0 {
                let delta = self.se()?;
                next = last.wrapping_add(delta).wrapping_add(256) % 256;
            }
            if next != 0 {
                last = next;
            }
        }
        Some(())
    }
}

/// The matrix, and whether the pictures use the full range, of an SPS NAL unit with its header byte (7.3.2.1.1, E.1.1);
/// `None` when it ends early.
fn sps_colour(sps: &[u8]) -> Option<(Matrix, bool)> {
    let mut b = Bits { nal: sps, at: 8 };
    let profile = b.u(8)?;
    b.u(16)?; // constraint flags, level
    b.ue()?; // the SPS's id
    if matches!(
        profile,
        44 | 83 | 86 | 100 | 110 | 118 | 122 | 128 | 134 | 135 | 138 | 139 | 244
    ) {
        let chroma = b.ue()?;
        if chroma == 3 {
            b.u(1)?;
        }
        b.ue()?; // bit depths
        b.ue()?;
        b.u(1)?;
        if b.flag()? {
            for list in 0..if chroma == 3 { 12 } else { 8 } {
                if b.flag()? {
                    b.skip_scaling_list(if list < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    b.ue()?; // log2_max_frame_num
    match b.ue()? {
        0 => {
            b.ue()?;
        }
        1 => {
            b.u(1)?;
            b.ue()?; // two offsets, then those of a cycle
            b.ue()?;
            for _ in 0..b.ue()? {
                b.ue()?;
            }
        }
        _ => {}
    }
    b.ue()?; // reference frames, gaps
    b.u(1)?;
    b.ue()?; // the size in macroblocks
    b.ue()?;
    if !b.flag()? {
        b.u(1)?; // frame_mbs_only
    }
    b.u(1)?;
    if b.flag()? {
        for _side in 0..4 {
            b.ue()?; // the crop
        }
    }
    const UNSPECIFIED: u32 = 2;
    let (mut primaries, mut transfer, mut matrix) = (UNSPECIFIED, UNSPECIFIED, UNSPECIFIED);
    let mut full = false;
    if b.flag()? {
        // vui_parameters
        if b.flag()? && b.u(8)? == 255 {
            b.u(32)?; // the aspect ratio's own sides
        }
        if b.flag()? {
            b.u(1)?; // overscan
        }
        if b.flag()? {
            b.u(3)?;
            full = b.flag()?;
            if b.flag()? {
                (primaries, transfer, matrix) = (b.u(8)?, b.u(8)?, b.u(8)?);
            }
        }
    }
    let matrix = match (matrix, primaries, transfer) {
        (9, ..) => Matrix::Bt2020,
        (1, 1, 1 | 13) => Matrix::Bt709,
        _ => Matrix::Bt601,
    };
    Some((matrix, full))
}

/// The colour space the SPS NAL unit `sps` (with its header byte) declares: `matrix` 0 BT.601, 1 BT.709, 2 BT.2020, and `full`
/// 1 for the full range. False, with nothing written, when it cannot be read: the caller keeps its own default.
///
/// # Safety
/// `sps` is readable for `n` bytes; `matrix` and `full` are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_movie_h264_colour(
    sps: *const u8,
    n: usize,
    matrix: *mut i32,
    full: *mut i32,
) -> bool {
    if n == 0 {
        return false;
    }
    // SAFETY: the caller's contract.
    let Some((its_matrix, its_full)) = sps_colour(unsafe { std::slice::from_raw_parts(sps, n) })
    else {
        return false;
    };
    // SAFETY: the caller's contract.
    unsafe {
        matrix.write(its_matrix as i32);
        full.write(i32::from(its_full));
    }
    true
}

/// The profile's `avc_low_latency`: an H.264 movie whose output order is its decode order is decoded in low latency mode.
pub(crate) static AVC_LOW_LATENCY: AtomicBool = AtomicBool::new(true);

/// The profile's `movie_nv12_colorspace`: the key `nv12-colorspace` of every movie, 0 for what the stream declares.
pub(crate) static NV12_COLORSPACE: AtomicI32 = AtomicI32::new(0);

/// What the profile says of movies. Called at the start of the game.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_movie_profile(avc_low_latency: i32, nv12_colorspace: i32) {
    AVC_LOW_LATENCY.store(avc_low_latency != 0, Relaxed);
    NV12_COLORSPACE.store(nv12_colorspace, Relaxed);
}

/// The key `nv12-colorspace` of a declared colour space: `matrix` 0 BT.601, 1 BT.709, 2 BT.2020; `full` not 0 for the full range,
/// which BT.2020 has no key of its own for. Never 0.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_movie_colorspace(matrix: i32, full: i32) -> i32 {
    match matrix {
        2 => 5,
        0 => 1 + i32::from(full != 0),
        _ => 3 + i32::from(full != 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An RBSP written bit by bit.
    #[derive(Default)]
    struct Writer {
        bytes: Vec<u8>,
        bits: usize,
    }

    impl Writer {
        fn u(&mut self, value: u32, n: u32) -> &mut Self {
            for bit in (0..n).rev() {
                if self.bits % 8 == 0 {
                    self.bytes.push(0);
                }
                *self.bytes.last_mut().unwrap() |=
                    ((value >> bit & 1) as u8) << (7 - self.bits % 8);
                self.bits += 1;
            }
            self
        }

        fn ue(&mut self, value: u32) -> &mut Self {
            let bits = (value + 1).ilog2();
            self.u(0, bits).u(value + 1, bits + 1)
        }

        /// The NAL unit: the header byte, the stop bit, and emulation prevention bytes where they are due.
        fn nal(&mut self) -> Vec<u8> {
            self.u(1, 1);
            let (mut out, mut zeros) = (vec![0x67], 0);
            for &byte in &self.bytes {
                if zeros == 2 && byte <= 3 {
                    out.push(3);
                    zeros = 0;
                }
                out.push(byte);
                zeros = if byte == 0 { zeros + 1 } else { 0 };
            }
            out
        }
    }

    /// What the VUI says of the colours: the range, and the primaries, the transfer and the matrix.
    #[derive(Clone, Copy)]
    struct Signal {
        full: bool,
        colours: Option<[u32; 3]>,
    }

    /// A 1920x1080 SPS as an encoder writes it: `high` with chroma, bit depths and two scaling lists. `vui`: a VUI at all.
    fn sps(high: bool, vui: bool, signal: Option<Signal>) -> Vec<u8> {
        let mut w = Writer::default();
        w.u(if high { 100 } else { 66 }, 8).u(0, 16).ue(0);
        if high {
            w.ue(1).ue(0).ue(0).u(0, 1).u(1, 1);
            for list in 0..8 {
                let has = list == 1 || list == 6;
                w.u(has.into(), 1);
                if has {
                    for j in 0..if list < 6 { 16 } else { 64 } {
                        w.ue(if j == 0 { 2 } else { 0 });
                    }
                }
            }
        }
        // the order count of type 1: always zero, two offsets and an empty cycle
        w.ue(0).ue(1).u(1, 1).ue(0).ue(0).ue(0);
        w.ue(4).u(0, 1).ue(119).ue(67).u(1, 1).u(1, 1);
        w.u(1, 1).ue(0).ue(0).ue(0).ue(4); // cropped to 1080
        w.u(vui.into(), 1);
        if vui {
            w.u(1, 1).u(255, 8).u(0, 32); // an extended aspect ratio of zeros: emulation prevention
            w.u(0, 1).u(signal.is_some().into(), 1);
            if let Some(s) = signal {
                w.u(5, 3)
                    .u(s.full.into(), 1)
                    .u(s.colours.is_some().into(), 1);
                for v in s.colours.into_iter().flatten() {
                    w.u(v, 8);
                }
            }
            w.u(0, 4);
        }
        w.nal()
    }

    #[track_caller]
    fn says(vui: bool, signal: Option<Signal>, matrix: Matrix, full: bool) {
        for high in [false, true] {
            assert_eq!(sps_colour(&sps(high, vui, signal)), Some((matrix, full)));
        }
    }

    fn colours(full: bool, primaries: u32, transfer: u32, matrix: u32) -> Option<Signal> {
        Some(Signal {
            full,
            colours: Some([primaries, transfer, matrix]),
        })
    }

    #[test]
    fn a_stream_that_declares_nothing_is_bt601_whatever_its_size() {
        says(false, None, Matrix::Bt601, false);
        says(true, None, Matrix::Bt601, false);
    }

    #[test]
    fn the_range_comes_from_its_flag_alone() {
        let full = Some(Signal {
            full: true,
            colours: None,
        });
        says(true, full, Matrix::Bt601, true);
        says(true, colours(true, 9, 14, 9), Matrix::Bt2020, true);
    }

    #[test]
    fn bt709_only_when_all_three_say_so() {
        says(true, colours(false, 1, 1, 1), Matrix::Bt709, false);
        says(true, colours(true, 1, 13, 1), Matrix::Bt709, true); // sRGB's transfer counts too
        says(true, colours(false, 1, 6, 1), Matrix::Bt601, false);
        says(true, colours(false, 2, 2, 1), Matrix::Bt601, false);
        says(true, colours(false, 1, 1, 6), Matrix::Bt601, false);
        says(true, colours(false, 9, 14, 9), Matrix::Bt2020, false);
    }

    /// x264's SPS for a 1280x720 film: a VUI with timing and no colours, and emulation prevention bytes in it.
    #[test]
    fn an_encoder_s_own_sps() {
        let x264 = [
            0x67, 0x64, 0x00, 0x1f, 0xac, 0xd9, 0x40, 0x50, 0x05, 0xbb, 0x01, 0x10, 0x00, 0x00,
            0x03, 0x00, 0x10, 0x00, 0x00, 0x03, 0x03, 0xc0, 0xf1, 0x83, 0x19, 0x60,
        ];
        assert_eq!(sps_colour(&x264), Some((Matrix::Bt601, false)));
    }

    #[test]
    fn an_sps_cut_short_gives_nothing() {
        let whole = sps(true, true, colours(true, 1, 1, 1));
        let ends = (0..=whole.len())
            .find(|&n| sps_colour(&whole[..n]).is_some())
            .expect("the whole SPS is read");
        assert!(ends + 2 >= whole.len(), "read after {ends} bytes");
        // noise with no end of zeros or of a cycle
        assert_eq!(sps_colour(&[0x67, 66, 0, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(sps_colour(&[0x67, 66, 0, 0, 0xd0, 0, 0, 0, 1]), None);
    }

    /// A delta no encoder writes: the largest code there is, in a list of a stream that goes on.
    #[test]
    fn a_scaling_list_of_noise_does_not_overflow() {
        let mut w = Writer::default();
        w.u(100, 8).u(0, 16).ue(0).ue(1).ue(0).ue(0).u(0, 1).u(1, 1);
        w.u(1, 1).u(0, 31).u(1, 1).u(0x7fff_fffe, 31); // ue(v) 0xffff_fffd, the largest delta
        let _ = sps_colour(&w.nal());
        let mut w = Writer::default();
        w.u(100, 8).u(0, 16).ue(0).ue(1).ue(0).ue(0).u(0, 1).u(1, 1);
        w.u(1, 1).ue(5).u(0, 31).u(1, 1).u(0x7fff_fffe, 31);
        let _ = sps_colour(&w.nal());
    }

    #[test]
    fn the_key_of_every_colour_space() {
        let keys = [(0, 0), (0, 1), (1, 0), (1, 1), (2, 0), (2, 1)]
            .map(|(matrix, full)| pn_hz_movie_colorspace(matrix, full));
        assert_eq!(keys, [1, 2, 3, 4, 5, 5]);
    }

    #[test]
    fn the_c_entry_writes_only_an_answer() {
        let (mut matrix, mut full) = (-1, -1);
        let good = sps(false, true, colours(true, 1, 1, 1));
        // SAFETY: live slices and values; no bytes are read of an empty one.
        unsafe {
            assert!(!pn_hz_movie_h264_colour(
                good.as_ptr(),
                4,
                &mut matrix,
                &mut full
            ));
            assert!(!pn_hz_movie_h264_colour(
                std::ptr::null(),
                0,
                &mut matrix,
                &mut full
            ));
            assert_eq!((matrix, full), (-1, -1));
            assert!(pn_hz_movie_h264_colour(
                good.as_ptr(),
                good.len(),
                &mut matrix,
                &mut full
            ));
        }
        assert_eq!((matrix, full), (1, 1));
    }
}
