// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on the C implementation in engine/gfx/vk_android/vka_guest_ext.h.
//! What a game that draws with Vulkan itself sees of Android's loader (`vka_guest.c`): Nintendo's VI surface extension in place of
//! Android's, and an instance version Android 17 can work with.
//!
//! This crate has no Vulkan types: the two structures here are laid out as Vulkan's (`tests/old_c/compare_guest_ext.c` hands
//! it Vulkan's own).

use std::ffi::{CStr, c_char, c_void};
use std::mem::offset_of;

/// `VK_VERSION_1_1` as an API version.
const API_1_1: u32 = 1 << 22 | 1 << 12;
const ANDROID_SURFACE: &CStr = c"VK_KHR_android_surface";
const VI_SURFACE: &CStr = c"VK_NN_vi_surface";
/// `VK_NN_VI_SURFACE_SPEC_VERSION`.
const VI_SURFACE_VERSION: u32 = 1;

/// `VkExtensionProperties`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbVkExtension {
    pub name: [c_char; 256],
    pub version: u32,
}

/// `VkApplicationInfo`. Zeroed, it is one that says nothing (`VK_STRUCTURE_TYPE_APPLICATION_INFO` is 0).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnVkbVkAppInfo {
    pub kind: u32,
    pub next: *const c_void,
    pub app_name: *const c_char,
    pub app_version: u32,
    pub engine_name: *const c_char,
    pub engine_version: u32,
    pub api_version: u32,
}

// Vulkan's layouts on 64 bits, which its ABI keeps.
const _: () = assert!(
    size_of::<PnVkbVkExtension>() == 260
        && size_of::<PnVkbVkAppInfo>() == 48
        && offset_of!(PnVkbVkAppInfo, app_name) == 16
        && offset_of!(PnVkbVkAppInfo, engine_name) == 32
        && offset_of!(PnVkbVkAppInfo, api_version) == 44
);

/// Whether the switch names this game: `selected` is its title ID. Null or empty names none.
///
/// # Safety
/// `selected` must be null or a string, `title` a string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_guest_title(selected: *const c_char, title: *const c_char) -> bool {
    if selected.is_null() {
        return false;
    }
    // SAFETY: strings per contract.
    let (selected, title) = unsafe { (CStr::from_ptr(selected), CStr::from_ptr(title)) };
    !selected.is_empty() && selected == title
}

/// The extension Android's loader is asked for when the game asks for `name`: `name` itself, but for VI's surface.
///
/// # Safety
/// `name` must be a string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_guest_extension(name: *const c_char) -> *const c_char {
    // SAFETY: a string per contract.
    if unsafe { CStr::from_ptr(name) } == VI_SURFACE {
        ANDROID_SURFACE.as_ptr()
    } else {
        name
    }
}

/// Android's `count` instance extensions as the game is told of them: its surface as Nintendo's.
///
/// # Safety
/// `extensions` must point to `count` extensions, as the loader filled them in.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_guest_extensions(extensions: *mut PnVkbVkExtension, count: u32) {
    if count == 0 {
        return;
    }
    // SAFETY: the caller's contract.
    for e in unsafe { std::slice::from_raw_parts_mut(extensions, count as usize) } {
        let name = ANDROID_SURFACE.to_bytes_with_nul();
        if !e.name.iter().zip(name).all(|(a, b)| *a as u8 == *b) {
            continue;
        }
        for (to, from) in e.name.iter_mut().zip(VI_SURFACE.to_bytes_with_nul()) {
            *to = *from as c_char;
        }
        e.version = VI_SURFACE_VERSION;
    }
}

/// The application info for Android's loader, whose highest version is `loader`: the game's own, or that with version 1.1 in `raised`
/// if the game asks for less and the loader has it.
///
/// Android 17's `libvulkan.so` calls `vkGetPhysicalDeviceImageFormatProperties2` from `vkGetPhysicalDeviceSurfaceFormatsKHR` without a
/// look at whether the driver has it (Android issue 558150893), and Mesa's drivers, as the specification says, have no 1.1 function on
/// a 1.0 instance.
///
/// # Safety
/// `info` must be null or valid, and `raised` writable; it need not be initialised.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_guest_app_info(
    info: *const PnVkbVkAppInfo,
    loader: u32,
    raised: *mut PnVkbVkAppInfo,
) -> *const PnVkbVkAppInfo {
    // SAFETY: the caller's contract.
    let asked = unsafe { info.as_ref() };
    if loader < API_1_1 || asked.is_some_and(|i| i.api_version >= API_1_1) {
        return info;
    }
    let value = PnVkbVkAppInfo {
        api_version: API_1_1,
        ..asked.copied().unwrap_or(PnVkbVkAppInfo {
            kind: 0,
            next: std::ptr::null(),
            app_name: std::ptr::null(),
            app_version: 0,
            engine_name: std::ptr::null(),
            engine_version: 0,
            api_version: 0,
        })
    };
    // SAFETY: the caller's contract.
    unsafe { raised.write(value) };
    raised
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    fn extension(name: &CStr, version: u32) -> PnVkbVkExtension {
        let mut e = PnVkbVkExtension {
            name: [0x55; 256],
            version,
        };
        for (to, from) in e.name.iter_mut().zip(name.to_bytes_with_nul()) {
            *to = *from as c_char;
        }
        e
    }

    fn name(e: &PnVkbVkExtension) -> &CStr {
        // SAFETY: `extension` ends it.
        unsafe { CStr::from_ptr(e.name.as_ptr()) }
    }

    #[test]
    fn only_the_title_the_switch_names_draws_itself() {
        // SAFETY: strings, or null for the first.
        let is = |s: Option<&CStr>| unsafe {
            pn_vkb_guest_title(s.map_or(ptr::null(), CStr::as_ptr), c"A-TITLE-ID".as_ptr())
        };
        assert!(is(Some(c"A-TITLE-ID")));
        for other in [c"A-TITLE-IE", c"A-TITLE-I", c"1", c""] {
            assert!(!is(Some(other)), "{other:?}");
        }
        assert!(!is(None));
    }

    #[test]
    fn the_game_sees_vi_and_android_its_own_surface() {
        let mut all = [
            extension(c"VK_KHR_surface", 25),
            extension(c"VK_KHR_android_surface", 6),
            extension(c"VK_KHR_android_surface2", 3),
            extension(c"", 0),
        ];
        // SAFETY: that many extensions.
        unsafe { pn_vkb_guest_extensions(all.as_mut_ptr(), all.len() as u32) };
        let seen = all.each_ref().map(|e| (name(e), e.version));
        assert_eq!(
            seen,
            [
                (c"VK_KHR_surface", 25),
                (c"VK_NN_vi_surface", 1),
                (c"VK_KHR_android_surface2", 3),
                (c"", 0)
            ]
        );
        // SAFETY: none are read.
        unsafe { pn_vkb_guest_extensions(ptr::null_mut(), 0) };
        // And back, when it asks for one.
        // SAFETY: strings.
        let asked = |n: &CStr| unsafe { pn_vkb_guest_extension(n.as_ptr()) };
        // SAFETY: a constant string.
        let android = unsafe { CStr::from_ptr(asked(name(&all[1]))) };
        assert_eq!(android, ANDROID_SURFACE);
        assert!(ptr::eq(asked(name(&all[0])), all[0].name.as_ptr()));
    }

    #[test]
    fn an_instance_is_at_least_1_1_where_the_loader_is() {
        let version = |major: u32, minor: u32, patch: u32| major << 22 | minor << 12 | patch;
        let game = |api_version| PnVkbVkAppInfo {
            kind: 0,
            next: ptr::null(),
            app_name: c"KH1".as_ptr(),
            app_version: 7,
            engine_name: c"eng".as_ptr(),
            engine_version: 3,
            api_version,
        };
        let mut out = game(99);
        for asked in [0, version(1, 0, 0), version(1, 0, 299)] {
            // SAFETY: valid.
            let got = unsafe { pn_vkb_guest_app_info(&game(asked), version(1, 1, 0), &mut out) };
            assert!(ptr::eq(got, &out));
            assert_eq!(out, game(version(1, 1, 0)), "the rest as the game says");
        }
        // SAFETY: null is no info.
        let got = unsafe { pn_vkb_guest_app_info(ptr::null(), version(1, 3, 0), &mut out) };
        assert!(ptr::eq(got, &out));
        assert_eq!(out.api_version, version(1, 1, 0));
        assert!(out.app_name.is_null() && out.next.is_null() && out.kind == 0);
        for (asked, loader) in [
            (version(1, 1, 0), version(1, 4, 0)),
            (version(1, 2, 0), version(1, 4, 0)),
            (version(1, 0, 299), version(1, 0, 0)),
        ] {
            let info = game(asked);
            // SAFETY: valid.
            let got = unsafe { pn_vkb_guest_app_info(&info, loader, &mut out) };
            assert!(ptr::eq(got, &info));
        }
        // SAFETY: null is no info.
        let got = unsafe { pn_vkb_guest_app_info(ptr::null(), version(1, 0, 0), &mut out) };
        assert!(got.is_null());
    }
}
