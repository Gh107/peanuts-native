// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_VK_CAPS_OFF`: device capabilities the replay counts as missing, so a device that has them takes the paths of one
//! that does not (a diagnosis: replaying a capture on Adreno with the paths Mali's system driver takes). Read once, when
//! the HAL is set up, never per draw.

use core::ffi::{c_char, CStr};
use std::io::Write as _;

/// `null_desc`: no `nullDescriptor`; unbound slots get the replay's stand-in descriptors.
pub const PN_CAP_OFF_NULL_DESC: u32 = 1 << 0;
/// `image_alias`: images are not aliased over one another (`PN_QUIRK_NO_IMAGE_ALIASING`).
pub const PN_CAP_OFF_IMAGE_ALIAS: u32 = 1 << 1;
/// `inst_div`: no `vertexAttributeInstanceRateDivisor`; instance divisors above 1 are drawn as 1.
pub const PN_CAP_OFF_INST_DIV: u32 = 1 << 2;
/// `dual_src`: no `dualSrcBlend`.
pub const PN_CAP_OFF_DUAL_SRC: u32 = 1 << 3;
/// `logic_op`: no `logicOp`.
pub const PN_CAP_OFF_LOGIC_OP: u32 = 1 << 4;
/// `shader_layer`: a vertex shader cannot select a layer or viewport (`vertex_layer.rs`).
pub const PN_CAP_OFF_SHADER_LAYER: u32 = 1 << 5;

const NAMES: [(&str, u32); 6] = [
    ("null_desc", PN_CAP_OFF_NULL_DESC),
    ("image_alias", PN_CAP_OFF_IMAGE_ALIAS),
    ("inst_div", PN_CAP_OFF_INST_DIV),
    ("dual_src", PN_CAP_OFF_DUAL_SRC),
    ("logic_op", PN_CAP_OFF_LOGIC_OP),
    ("shader_layer", PN_CAP_OFF_SHADER_LAYER),
];

/// The bits of a comma-separated list of names (`all` is every one, `none` or `0` none), and the names it does not know.
pub fn parse_caps_off(list: &str) -> (u32, Vec<String>) {
    let mut bits = 0;
    let mut unknown = Vec::new();
    for name in list.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        if name == "none" || name == "0" {
            continue;
        } else if name == "all" {
            bits |= NAMES.iter().fold(0, |b, (_, bit)| b | bit);
        } else if let Some((_, bit)) = NAMES.iter().find(|(n, _)| *n == name) {
            bits |= bit;
        } else {
            unknown.push(name.to_string());
        }
    }
    (bits, unknown)
}

/// Reads `list` (the value of `DM_VK_CAPS_OFF`, NULL when unset), sets each of the device's flags it names to 0 (any
/// pointer may be NULL), logs what it turned off and any name it does not know, and returns the bits; pass them to
/// `pn_hal_evaluate` as `caps_off`.
///
/// # Safety
/// `list` is NULL or a NUL-terminated string; each flag pointer is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_caps_off(
    list: *const c_char,
    null_desc: *mut i32,
    inst_div: *mut i32,
    dual_src: *mut i32,
    logic_op: *mut i32,
) -> u32 {
    if list.is_null() {
        return 0;
    }
    // SAFETY: the caller passes a NUL-terminated string.
    let text = unsafe { CStr::from_ptr(list) }.to_string_lossy();
    let (bits, unknown) = parse_caps_off(&text);
    for (bit, flag) in [
        (PN_CAP_OFF_NULL_DESC, null_desc),
        (PN_CAP_OFF_INST_DIV, inst_div),
        (PN_CAP_OFF_DUAL_SRC, dual_src),
        (PN_CAP_OFF_LOGIC_OP, logic_op),
    ] {
        if bits & bit != 0 && !flag.is_null() {
            // SAFETY: the caller passes NULL or a pointer valid for writes.
            unsafe { *flag = 0 };
        }
    }
    if bits & PN_CAP_OFF_SHADER_LAYER != 0 {
        crate::vertex_layer::without();
    }
    let mut err = std::io::stderr();
    if bits != 0 {
        let names: Vec<&str> = NAMES.iter().filter(|(_, b)| bits & b != 0).map(|(n, _)| *n).collect();
        let _ = writeln!(err, "[dm] hal: DM_VK_CAPS_OFF: the replay counts {} as missing", names.join(", "));
    }
    if !unknown.is_empty() {
        let _ = writeln!(
            err,
            "[dm] [RED] hal: DM_VK_CAPS_OFF names {} it does not know (it knows null_desc, image_alias, inst_div, dual_src, logic_op, shader_layer, all, none)",
            unknown.join(", ")
        );
    }
    bits
}
