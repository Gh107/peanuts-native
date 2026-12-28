// SPDX-License-Identifier: GPL-3.0-only
//! RGBA images shared by the movie decoder and NVN. The pool and its locks stay in hle_codec_video.c.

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

#[cfg(test)]
mod tests {
    use super::*;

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
