// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Windows and their builders ([`crate::window`]). Acquiring and presenting are in `present`.

use super::device::lower_left;
use super::{code_place, with_caller};
use crate::record::{PnNvnImpl, implementations, log_first};
use crate::window::*;
use rt_config::log::{Hex, log};
use rt_config::nvn::fpslocker_interval;
use rt_ir::objects::PnNvnTexture;
use std::ffi::{c_int, c_void};

unsafe extern "C" fn builder_set_device(b: &mut PnNvnWindowBuilder, device: *mut c_void) {
    b.dev = device;
}

unsafe extern "C" fn builder_set_native(b: &mut PnNvnWindowBuilder, window: *mut c_void) {
    b.native = window;
}

unsafe extern "C" fn builder_set_textures(
    b: &mut PnNvnWindowBuilder,
    n: c_int,
    textures: *const *mut PnNvnTexture,
) {
    // SAFETY: the game's textures.
    if !unsafe { pn_nvn_window_textures(b, n, textures) } {
        log(format_args!("[RED] WindowBuilderSetTextures count {n}"));
    }
}

/// FPSLocker's interval mode changes the window's state as well as the pace of the presents.
fn owned(interval: c_int) -> c_int {
    if fpslocker_interval() { 1 } else { interval }
}

unsafe extern "C" fn builder_set_interval(b: &mut PnNvnWindowBuilder, interval: c_int) {
    b.interval = owned(interval);
}

/// Professor Layton and the New World of Steam reads it back before it builds its window.
unsafe extern "C" fn builder_interval(b: &PnNvnWindowBuilder) -> c_int {
    b.interval
}

unsafe extern "C" fn builder_set_active(b: &mut PnNvnWindowBuilder, n: c_int) {
    b.nactive = n as i16;
    log_first!(1, "[nvn] WindowBuilderSetNumActiveTextures {n}");
}

/// A window keeps the origin the device has now for the orientation of its presents, as a queue does for its raster. Brotato (Godot
/// 3.6.1's NVN renderer) initializes its window under NVN's default lower left origin and switches the device to the upper left
/// right after; its draws then follow the upper left and its presents the lower left (bottom row first). Presented by the device's
/// current origin, the logos and the menu were upside down on the phone: flipping only the present turned both right, where
/// switching the whole origin turned only the logos (two draws to the window) and not the menu (three).
unsafe extern "C" fn initialize(w: *mut PnNvnWindow, b: &PnNvnWindowBuilder) -> u8 {
    // SAFETY: the game's objects.
    let w = unsafe {
        pn_nvn_window_init(w, b, lower_left(b.dev), fpslocker_interval());
        &*w
    };
    // SAFETY: null, or a texture of the chain.
    let first = unsafe { w.tex[0].as_ref() }.filter(|_| w.ntex != 0);
    let (width, height, format) = first.map_or((0, 0, 0), |t| (t.d.width, t.d.height, t.d.format));
    log(format_args!(
        "[nvn] WindowInitialize swap chain {} textures, interval {}, first {}x{} format {}",
        w.ntex,
        w.interval,
        width as i32,
        height as i32,
        Hex(u64::from(format as u32))
    ));
    1
}

/// Link's Awakening reads it back every frame.
unsafe extern "C" fn interval(w: &PnNvnWindow) -> c_int {
    owned(w.interval)
}

unsafe extern "C" fn set_interval(w: &mut PnNvnWindow, interval: c_int, caller: u64) {
    let interval = owned(interval);
    if w.interval != interval {
        let (module, offset) = code_place(caller).unwrap_or(("?".into(), 0));
        log(format_args!(
            "[nvn] the game sets present interval {} → {interval} (from {module}+{})",
            w.interval,
            Hex(offset)
        ));
    }
    w.interval = interval;
}

unsafe extern "C" fn set_active(w: &mut PnNvnWindow, n: c_int) {
    w.nactive = n;
    log_first!(1, "[nvn] WindowSetNumActiveTextures {n} of {}", w.ntex);
}

unsafe extern "C" fn set_crop(
    w: *mut PnNvnWindow,
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
) {
    // SAFETY: the game's window.
    if unsafe { pn_nvn_window_set_crop(w, x, y, width, height) } {
        log(format_args!("[nvn] WindowCrop {x},{y} {width}x{height}"));
    }
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnWindowBuilderSetDefaults" => pn_nvn_window_builder_defaults,
    c"nvnWindowBuilderSetDevice" => builder_set_device,
    c"nvnWindowBuilderSetNativeWindow" => builder_set_native,
    c"nvnWindowBuilderSetTextures" => builder_set_textures,
    c"nvnWindowBuilderSetPresentInterval" => builder_set_interval,
    c"nvnWindowBuilderGetPresentInterval" => builder_interval,
    c"nvnWindowBuilderSetNumActiveTextures" => builder_set_active,
    c"nvnWindowInitialize" => initialize,
    c"nvnWindowGetPresentInterval" => interval,
    c"nvnWindowSetPresentInterval" => with_caller!(set_interval, 3),
    c"nvnWindowSetNumActiveTextures" => set_active,
    c"nvnWindowSetCrop" => set_crop,
};
