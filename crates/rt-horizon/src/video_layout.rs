// SPDX-License-Identifier: GPL-3.0-only
//! Video decoder buffer layouts and timing samples. The pool and its locks stay in hle_codec_video.c.

/// A Metal buffer over one picture needs a 16 KiB page boundary.
pub const PN_VIDEO_ALIGNMENT: u64 = 0x4000;

#[repr(C)]
pub struct PnVideoLayout {
    pub bytes: u64,
    pub stride: u32,
}

/// The SDK supplies 16-bit dimensions. Widen before rounding the row and multiplying by height.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_video_layout(width: u16, height: u16) -> PnVideoLayout {
    let stride = (u32::from(width) * 4).next_multiple_of(64);
    let bytes = (u64::from(stride) * u64::from(height)).next_multiple_of(PN_VIDEO_ALIGNMENT);
    PnVideoLayout { bytes, stride }
}

/// Writes and native handle lookups must both fit the complete picture in the pool.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_video_fits(bytes: u64, index: u32, capacity: u64) -> bool {
    bytes
        .checked_mul(u64::from(index) + 1)
        .is_some_and(|end| end <= capacity)
}

#[repr(C)]
#[derive(Debug, Default, PartialEq)]
pub struct PnVideoTiming {
    pub p50: f32,
    pub p95: f32,
    pub max: f32,
    pub late: u32,
}

/// Summarize a completed codec sampling window in place. Keep the upper
/// median for even windows and count only gaps strictly over 1.5 times it.
///
/// # Safety
/// The decoder lock gives exclusive access to `n` initialized samples.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_video_timing(samples: *mut f32, n: u32) -> PnVideoTiming {
    if n == 0 {
        return PnVideoTiming::default();
    }
    // SAFETY: the decoder supplies one populated prefix of its fixed array.
    let samples = unsafe { std::slice::from_raw_parts_mut(samples, n as usize) };
    samples.sort_unstable_by(f32::total_cmp);
    let p50 = samples[samples.len() / 2];
    let p95 = samples[(u64::from(n) * 95 / 100) as usize];
    let late = samples.iter().rev().take_while(|&&x| x > 1.5 * p50).count() as u32;
    PnVideoTiming {
        p50,
        p95,
        max: samples[samples.len() - 1],
        late,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codec_percentiles_and_strict_late_threshold() {
        fn timing(window: &mut [f32]) -> PnVideoTiming {
            // SAFETY: the writable slice covers all counted samples.
            unsafe { pn_hz_video_timing(window.as_mut_ptr(), window.len() as u32) }
        }
        assert_eq!(timing(&mut []), PnVideoTiming::default());
        assert_eq!(
            timing(&mut [7., 6., 4., 1., 3., 2.]),
            PnVideoTiming {
                p50: 4.,
                p95: 7.,
                max: 7.,
                late: 1
            }
        );
        let mut window = std::array::from_fn::<_, 40, _>(|i| (40 - i) as f32);
        assert_eq!(
            timing(&mut window),
            PnVideoTiming {
                p50: 21.,
                p95: 39.,
                max: 40.,
                late: 9
            }
        );
        assert_eq!(window[0], 1.);
    }

    #[test]
    fn rows_and_pictures_round_independently() {
        for (w, h, stride, bytes) in [
            (0, 1, 0, 0),
            (16, 256, 64, 16384),
            (17, 128, 128, 16384),
            (17, 129, 128, 32768),
            (2560, 1440, 10240, 14745600),
            (65535, 65535, 262144, 17179607040),
        ] {
            let layout = pn_hz_video_layout(w, h);
            assert_eq!((layout.stride, layout.bytes), (stride, bytes));
        }
    }

    #[test]
    fn a_slot_needs_its_last_byte() {
        assert!(pn_hz_video_fits(16384, 1, 32768));
        assert!(!pn_hz_video_fits(16384, 1, 32767));
        assert!(!pn_hz_video_fits(16384, u32::MAX, 32768));
        assert!(!pn_hz_video_fits(u64::MAX, 1, u64::MAX));
    }
}
