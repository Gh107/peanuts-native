// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on igawa6's GameChat picture layout in engine/host/hle_misc.c.
//! Local and remote camera storage share a linear RGBA8 layout.

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PnChatCameraLayout {
    pub stride: u32,
    pub picture: u32,
    pub total: u64,
}

/// All fields are zero for a request outside the SDK's limits.
/// Rows start on 256-byte boundaries and each picture occupies whole pages.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_chat_camera_layout(w: i32, h: i32, n: i32) -> PnChatCameraLayout {
    if !(32..=1920).contains(&w) || !(32..=1080).contains(&h) || !(1..=4).contains(&n) {
        return PnChatCameraLayout::default();
    }
    let stride = (w as u32 * 4).next_multiple_of(256);
    let picture = (stride * h as u32).next_multiple_of(4096);
    PnChatCameraLayout {
        stride,
        picture,
        total: u64::from(picture) * n as u64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_and_pictures_are_padded_independently() {
        let layout = pn_hz_chat_camera_layout(65, 33, 3);
        assert_eq!(layout.stride, 512);
        assert_eq!(layout.picture, 20480);
        assert_eq!(layout.total, 61440);
        assert_eq!(pn_hz_chat_camera_layout(32, 32, 1).total, 8192);
        assert_eq!(pn_hz_chat_camera_layout(1920, 1080, 4).total, 33177600);
    }

    #[test]
    fn rejects_each_out_of_range_dimension_before_arithmetic() {
        for (w, h, n) in [
            (31, 32, 1),
            (1921, 32, 1),
            (32, 31, 1),
            (32, 1081, 1),
            (32, 32, 0),
            (32, 32, 5),
            (i32::MIN, i32::MAX, -1),
        ] {
            assert_eq!(
                pn_hz_chat_camera_layout(w, h, n),
                PnChatCameraLayout::default()
            );
        }
    }
}
