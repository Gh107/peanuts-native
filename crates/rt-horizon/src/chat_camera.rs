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

use std::ffi::c_void;

pub const PN_CHAT_CAMERA_SLOTS: usize = 16;
/// 'CH' in the high half distinguishes a camera picture from a decoder image.
pub const PN_CHAT_CAMERA_TAG: u32 = 0x4348_0000;

/// The game owns both pointers. They are only compared or returned to the host.
#[repr(C)]
#[derive(Default)]
struct PnChatCameraSlot {
    key: *const c_void,
    mem: *mut u8,
    width: u32,
    height: u32,
    count: u32,
}

/// Zero-initialized by the host and accessed under its camera lock.
#[repr(C)]
#[derive(Default)]
pub struct PnChatCameraStore {
    slots: [PnChatCameraSlot; PN_CHAT_CAMERA_SLOTS],
}

#[repr(C)]
#[derive(Default)]
pub struct PnChatCameraImage {
    pub mem: *mut u8,
    pub size: u32,
    pub w: u32,
    pub h: u32,
    pub stride: u32,
}

/// The host has checked and cleared the storage with pn_hz_chat_camera_layout.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_chat_camera_register(
    store: &mut PnChatCameraStore,
    key: *const c_void,
    mem: *mut u8,
    w: u32,
    h: u32,
    n: u32,
) -> bool {
    let Some(slot) = store
        .slots
        .iter_mut()
        .find(|s| s.key.is_null() || s.key == key)
    else {
        return false;
    };
    *slot = PnChatCameraSlot {
        key,
        mem,
        width: w,
        height: h,
        count: n,
    };
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_chat_camera_release(store: &mut PnChatCameraStore, key: *const c_void) {
    for slot in &mut store.slots {
        if slot.key == key {
            *slot = PnChatCameraSlot::default();
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_chat_camera_handle(
    store: &PnChatCameraStore,
    key: *const c_void,
    picture: i32,
) -> u32 {
    let Some(slot) = store
        .slots
        .iter()
        .rposition(|s| s.key == key && (picture as u32) < s.count)
    else {
        return 0;
    };
    PN_CHAT_CAMERA_TAG | (slot as u32) << 8 | picture as u32
}

/// A null picture means the handle does not belong to a live storage.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_chat_camera_image(
    store: &PnChatCameraStore,
    handle: u32,
) -> PnChatCameraImage {
    let index = ((handle >> 8) & 0xff) as usize;
    let picture = handle & 0xff;
    let Some(slot) = store.slots.get(index) else {
        return PnChatCameraImage::default();
    };
    if handle & 0xffff_0000 != PN_CHAT_CAMERA_TAG || slot.key.is_null() || picture >= slot.count {
        return PnChatCameraImage::default();
    }
    let layout = pn_hz_chat_camera_layout(slot.width as i32, slot.height as i32, slot.count as i32);
    PnChatCameraImage {
        mem: slot
            .mem
            .wrapping_add(picture as usize * layout.picture as usize),
        size: layout.picture,
        w: slot.width,
        h: slot.height,
        stride: layout.stride,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn picture_handles_select_live_padded_images() {
        let mut store = PnChatCameraStore::default();
        let mut storage = vec![0u8; 61440];
        let base = storage.as_mut_ptr();
        let key = base.cast();
        assert!(pn_hz_chat_camera_register(&mut store, key, base, 65, 33, 3));
        assert_eq!(pn_hz_chat_camera_handle(&store, key, -1), 0);
        assert_eq!(pn_hz_chat_camera_handle(&store, key, 3), 0);
        let handle = pn_hz_chat_camera_handle(&store, key, 2);
        assert_eq!(handle, 0x4348_0002);
        let image = pn_hz_chat_camera_image(&store, handle);
        assert_eq!(image.mem, base.wrapping_add(40960));
        assert_eq!(
            (image.w, image.h, image.stride, image.size),
            (65, 33, 512, 20480)
        );
        for invalid in [0x4348_0003, 0x4348_1000, 0x10100, 0x4349_0002] {
            assert!(pn_hz_chat_camera_image(&store, invalid).mem.is_null());
        }
        pn_hz_chat_camera_release(&mut store, key);
        assert!(pn_hz_chat_camera_image(&store, handle).mem.is_null());
        assert_eq!(pn_hz_chat_camera_handle(&store, key, 0), 0);
    }

    #[test]
    fn a_full_table_can_replace_an_existing_storage() {
        let mut store = PnChatCameraStore::default();
        let mut keys = [0u8; PN_CHAT_CAMERA_SLOTS + 1];
        for (i, key) in keys.iter_mut().enumerate() {
            let p = std::ptr::from_mut(key);
            assert_eq!(
                pn_hz_chat_camera_register(&mut store, p.cast(), p, 32, 32, 1),
                i < PN_CHAT_CAMERA_SLOTS
            );
        }
        let last = keys.as_mut_ptr().wrapping_add(15);
        assert!(pn_hz_chat_camera_register(
            &mut store,
            last.cast(),
            last,
            32,
            32,
            2
        ));
        assert_eq!(
            pn_hz_chat_camera_handle(&store, last.cast(), 1),
            0x4348_0f01
        );
    }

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
