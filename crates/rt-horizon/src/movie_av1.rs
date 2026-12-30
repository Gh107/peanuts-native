// SPDX-License-Identifier: GPL-3.0-only
//! AV1 decoder selection and dav1d frame-parallel settings from hle_movie_av1.c.
//! The host probes the codec and owns all decoder and picture lifetimes.

use std::ffi::{CStr, c_char, c_long};

#[repr(C)]
pub struct PnAv1Policy {
    pub hardware: bool,
    pub parallel: bool,
}

/// Hardware availability is negative before the first probe. Only zero rules out a probe.
///
/// # Safety
/// `setting` is null or a valid C string for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_av1_policy(setting: *const c_char, available: i32) -> PnAv1Policy {
    let value = if setting.is_null() {
        &[][..]
    } else {
        // SAFETY: the host supplies DM_AV1_DAV1D as a C string.
        unsafe { CStr::from_ptr(setting) }.to_bytes()
    };
    PnAv1Policy {
        hardware: available != 0 && (value.is_empty() || value.starts_with(b"0")),
        parallel: value == b"fp",
    }
}

/// Software MediaCodec implementations for which the host uses dav1d instead.
///
/// # Safety
/// `name` is the terminated codec name copied by the host.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_av1_software(name: *const c_char) -> bool {
    // SAFETY: mc_open terminates the name with snprintf.
    let name = unsafe { CStr::from_ptr(name) }.to_bytes();
    name.starts_with(b"c2.android.")
        || name.starts_with(b"OMX.google.")
        || [b"dav1d".as_slice(), b"gav1", b".sw."]
            .iter()
            .any(|&tag| name.windows(tag.len()).any(|part| part == tag))
}

#[repr(C)]
pub struct PnAv1Workers {
    pub threads: i32,
    pub delay: i32,
}

/// Zero means no override. The default frame delay follows the resolved thread count.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_av1_workers(cores: c_long, threads: i32, delay: i32) -> PnAv1Workers {
    let threads = if threads == 0 {
        match cores {
            8.. => 8,
            6.. => 6,
            4.. => 4,
            _ => 2,
        }
    } else {
        threads.clamp(1, 16)
    };
    let delay = if delay == 0 {
        match threads {
            8.. => 5,
            4.. => 3,
            _ => 1,
        }
    } else {
        delay.clamp(1, 8)
    };
    PnAv1Workers { threads, delay }
}

#[repr(C)]
#[derive(Debug, PartialEq)]
pub struct PnAv1Rows {
    pub mean: f64,
    pub spread: f64,
}

/// Probe eight full rows at a candidate chroma plane boundary.
/// Missing rows retain the diagnostic sentinel for both measurements.
///
/// # Safety
/// The decoder keeps the first `n` bytes of `p` readable throughout the probe.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_av1_rows(
    p: *const u8,
    n: usize,
    row: usize,
    stride: usize,
) -> PnAv1Rows {
    if p.is_null() || stride == 0 || n > isize::MAX as usize || row.saturating_add(8) > n / stride {
        return PnAv1Rows {
            mean: -1.0,
            spread: -1.0,
        };
    }
    // SAFETY: the complete eight-row window fits in the supplied decoder buffer.
    let rows = unsafe { std::slice::from_raw_parts(p.add(row * stride), 8 * stride) };
    let (sum, squares) = rows.iter().fold((0.0, 0.0), |(sum, squares), &byte| {
        let v = f64::from(byte);
        (sum + v, squares + v * v)
    });
    let mean = sum / rows.len() as f64;
    let variance = squares / rows.len() as f64 - mean * mean;
    PnAv1Rows {
        mean,
        spread: variance.max(0.0).sqrt(),
    }
}

/// Geometry of the NV12 chroma plane and sampling steps in dav1d's source planes.
#[repr(C)]
#[derive(Debug, PartialEq, Eq)]
pub struct PnAv1PicturePlan {
    pub chroma_width: i32,
    pub chroma_height: i32,
    pub column_step: i32,
    pub row_step: i32,
    pub monochrome: bool,
    pub colour: i32,
}

/// Dav1dPixelLayout orders the four layouts I400, I420, I422, I444.
/// Unspecified matrix coefficients follow VideoToolbox at the 720-line boundary.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_av1_picture_plan(
    width: i32,
    height: i32,
    layout: i32,
    matrix: u32,
) -> PnAv1PicturePlan {
    let colour = match matrix {
        1 => 2, // BT.709
        2 if height >= 720 => 2,
        9 | 10 => 5, // BT.2020 non-constant or constant luminance
        _ => 1,      // BT.601
    };
    PnAv1PicturePlan {
        chroma_width: width / 2 + width % 2,
        chroma_height: height / 2 + height % 2,
        column_step: if layout == 3 { 2 } else { 1 },
        row_step: if layout == 1 { 1 } else { 2 },
        monochrome: layout == 0,
        colour,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dav1d_chroma_and_matrix_follow_the_decoded_picture() {
        for (layout, mono, dx, dy) in [
            (0, true, 1, 2),
            (1, false, 1, 1),
            (2, false, 1, 2),
            (3, false, 2, 2),
        ] {
            let p = pn_hz_av1_picture_plan(1279, 719, layout, 2);
            assert_eq!((p.chroma_width, p.chroma_height, p.colour), (640, 360, 1));
            assert_eq!((p.monochrome, p.column_step, p.row_step), (mono, dx, dy));
        }
        for (matrix, colour) in [(1, 2), (2, 2), (6, 1), (9, 5), (10, 5), (0, 1)] {
            let p = pn_hz_av1_picture_plan(1280, 720, 1, matrix);
            assert_eq!(
                (p.chroma_width, p.chroma_height, p.colour),
                (640, 360, colour)
            );
        }
    }

    #[test]
    fn chroma_probe_needs_eight_complete_rows() {
        let mut bytes = [0; 18];
        bytes[2..].fill(126);
        for pair in bytes[2..].chunks_exact_mut(2) {
            pair[1] = 130;
        }
        // SAFETY: bytes stays live and n is at most its length.
        let probe = |n, row, stride| unsafe { pn_hz_av1_rows(bytes.as_ptr(), n, row, stride) };
        assert_eq!(
            probe(18, 1, 2),
            PnAv1Rows {
                mean: 128.0,
                spread: 2.0
            }
        );
        for (n, row, stride) in [
            (17, 1, 2),
            (18, 1, 0),
            (18, usize::MAX, 2),
            (18, 0, usize::MAX),
        ] {
            assert_eq!(
                probe(n, row, stride),
                PnAv1Rows {
                    mean: -1.0,
                    spread: -1.0
                }
            );
        }
    }

    #[test]
    fn hardware_probe_and_dav1d_overrides() {
        for available in [-1, 0, 1] {
            for (value, hardware, parallel) in [
                (std::ptr::null(), true, false),
                (c"".as_ptr(), true, false),
                (c"0".as_ptr(), true, false),
                (c"0x".as_ptr(), true, false),
                (c"1".as_ptr(), false, false),
                (c"fp".as_ptr(), false, true),
                (c"fp2".as_ptr(), false, false),
            ] {
                // SAFETY: null or a static C string.
                let p = unsafe { pn_hz_av1_policy(value, available) };
                assert_eq!(
                    (p.hardware, p.parallel),
                    (hardware && available != 0, parallel)
                );
            }
        }
    }

    #[test]
    fn software_names_preserve_prefix_and_substring_rules() {
        for (name, soft) in [
            (c"c2.android.av1.decoder", true),
            (c"OMX.google.av1", true),
            (c"vendor.dav1d", true),
            (c"vendor.gav1.decoder", true),
            (c"vendor.sw.av1", true),
            (c"c2.qti.av1.decoder", false),
            (c"vendor.c2.android.av1", false),
        ] {
            // SAFETY: static C strings.
            assert_eq!(unsafe { pn_hz_av1_software(name.as_ptr()) }, soft);
        }
    }

    #[test]
    fn workers_follow_cpu_count_and_overrides() {
        for (cores, threads, delay, expected) in [
            (-1, 0, 0, (2, 1)),
            (4, 0, 0, (4, 3)),
            (7, 0, 0, (6, 3)),
            (8, 0, 0, (8, 5)),
            (8, 3, 0, (3, 1)),
            (2, 20, 10, (16, 8)),
            (8, 1, 1, (1, 1)),
        ] {
            let plan = pn_hz_av1_workers(cores, threads, delay);
            assert_eq!((plan.threads, plan.delay), expected);
        }
    }
}
