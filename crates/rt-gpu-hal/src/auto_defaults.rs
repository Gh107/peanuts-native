// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/gfx/vk_android/vka_auto.h.
//! Automatic defaults by driver: the `DM_VK_*` switches whose unset value depends on what the driver reports, never on its
//! name. The value comes from [`PnBackendDefaults`]; the call sites read the same fields, and this table restates those that
//! differ from the general default, so that `vka_dev.c` can print one line per switch that Auto set at device creation:
//!
//! `[auto] KEY=value because driver_id=<n> (<driver name as reported>)[, <what else it keys on>]`
//!
//! The switch is left out when it is set (env.txt, the launcher's Advanced page, Extra environment). A digest or an issue log
//! then shows which defaults this driver took. `packer/tests/test_auto_defaults.py` checks that every rule names its driver
//! (the fourth argument of `add`), that its switch is one the host or rt-config reads, and that its
//! `peanuts-docs/reference/advanced_settings.tsv` row says so in its `default` text. `app/README.md` "Custom GPU drivers"
//! (Per-driver defaults) lists them.

use crate::defaults::PnBackendDefaults;
use core::ffi::{CStr, c_char};

/// What a rule asks besides the HAL's defaults.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnHalAutoFacts {
    /// The device lists `VK_EXT_mesh_shader`.
    pub mesh_ext: bool,
    /// NVN2 mesh draws through compute (`V.memu`).
    pub memu: bool,
    /// The device has vertex input dynamic state (before `DM_VK_VIN_DYN`).
    pub vin_dyn_ext: bool,
    /// The profile has `subgroup_one_lane` keys.
    pub prof_one_lane: bool,
    /// The profile has `mesh_prepass_cut` rows.
    pub prof_prepass_cut: bool,
    /// The profile's `push_desc_qcom_old` is off.
    pub prof_push_desc_off: bool,
    /// Scaled vertex formats the device reports without `VERTEX_BUFFER`.
    pub scaled_missing: u32,
}

/// One switch Auto set.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnHalAutoRule {
    pub key: *const c_char,
    /// What else the rule keys on, besides the driver; null for nothing.
    pub why: *const c_char,
    pub val: [c_char; 8],
}

const OLD: Option<&CStr> = Some(c"driver version before 512.800");

/// Gives `out` the rules that hold, in a fixed order.
fn rules(d: &PnBackendDefaults, f: &PnHalAutoFacts, mut out: impl FnMut(&'static CStr, i32, Option<&'static CStr>)) {
    // The fourth argument names the driver the default is for (test_auto_defaults.py)
    let mut add = |on: bool, key: &'static CStr, val: i32, _driver: &str, why: Option<&'static CStr>| {
        if on {
            out(key, val, why);
        }
    };
    let old_only = if d.prewarm_threads == 0 { OLD } else { None };
    let gate_wait = d.present_gate_wait_ms as i32;
    let scaled = f.scaled_missing > 0;
    let scaled_why = if scaled { Some(c"scaled vertex formats missing VERTEX_BUFFER") } else { OLD };
    add(d.mesh_through_compute && f.mesh_ext, c"DM_VK_MESH", 0, "Qualcomm", Some(c"mesh draws through compute")); // vka_dev.c mesh_qcom
    add(d.vin_dyn_off && f.vin_dyn_ext, c"DM_VK_VIN_DYN", 0, "Qualcomm", OLD); // vka_dev.c
    add(d.prewarm_threads == 0, c"DM_VK_PREWARM", 0, "Qualcomm", OLD); // vka_pso.c prewarm
    add(!d.dyn_filter, c"DM_VK_DYN_FILTER", 0, "Qualcomm", old_only); // vka_draw.c
    add(d.depth_only_blend, c"DM_VK_DEPTH_ONLY_BLEND", 1, "Qualcomm", OLD); // rt-vk-backend pipeline/describe.rs
    add(d.desc_lock, c"DM_VK_DESC_LOCK", 1, "Qualcomm", old_only); // vka_dev.c desc_lock_install
    add(d.pso_single_slot, c"DM_VK_PSO_SLOTS", 1, "Turnip", None); // rt-vk-backend pipeline/gate.rs
    add(d.present_gate_wait_ms > 0, c"DM_VK_PRESENT_GATE_WAIT", gate_wait, "Turnip", None); // vka_present.c
    add(d.present_queue, c"DM_VK_PRESENT_QUEUE", 1, "Turnip", None); // vka_dev.c, vka_present.c
    add(d.zshare_big_color, c"DM_VK_ZSHARE_MAX_MB", 0, "Turnip", None); // vka_tex.c
    add(d.fsr3_wave, c"DM_VK_FSR3_WAVE", 1, "Turnip", None); // rt-vk-backend diag/host/fsr3.rs
    add(!d.subgroup_gs, c"DM_VK_SUBGROUP_GS", 0, "Turnip", None); // rt-pso module/subgroups.rs
    add(d.shuffle_lds, c"DM_VK_SHUFFLE_LDS", 1, "Turnip", None); // rt-pso module/subgroups.rs
    add(d.quad_shfl, c"DM_VK_QUAD_SHFL", 1, "Turnip", None); // rt-pso module/chain.rs quad shuffles
    add(d.cs_warm, c"DM_VK_CS_WARM", 1, "Turnip", None); // rt-vk-backend compute_warm.rs
    add(d.push_delta, c"DM_VK_PUSH_DELTA", 1, "Turnip", None); // vka_draw.c partial pushes (#503); Qualcomm too
    add(d.one_lane_profile && f.prof_one_lane, c"DM_VK_ONE_LANE", 1, "Qualcomm", Some(c"the profile's subgroup_one_lane")); // rt-pso module/chain.rs one_lane_forced
    add(d.gs_fill, c"DM_VK_GS_FILL", 1, "Qualcomm", None); // rt-pso module/chain.rs gs_fill
    add(!d.img_decl, c"DM_VK_IMG_DECL", 0, "Qualcomm", OLD); // rt-pso img_decl.rs
    add(d.vin_scaled_cvt || scaled, c"DM_VK_VIN_SCALED_CVT", 1, "Qualcomm", scaled_why); // vka_dev.c, rt-vk-backend vin_format.rs
    add(!d.subgroup_pin, c"DM_VK_SUBGROUP_PIN", 0, "Qualcomm", OLD); // rt-pso module/subgroups.rs
    add(d.mesh_prepass_skip && !f.memu && f.prof_prepass_cut, c"DM_VK_MESH_PREPASS_SKIP", 1, "Qualcomm", Some(c"the profile's mesh_prepass_cut, mesh shaders on")); // vka_draw.c mesh_cut
    add(d.push_desc_profile_off && f.prof_push_desc_off, c"DM_VK_PUSH_DESC", 0, "Qualcomm", Some(c"driver version before 512.800, the profile's push_desc_qcom_old off")); // rt-vk-backend pipeline/layouts.rs
}

/// Writes the pieces and a NUL into the `n` bytes at `out` as `snprintf` does: cut off where it is full.
///
/// # Safety
/// `out` is null or has room for `n` bytes.
unsafe fn text(out: *mut c_char, n: usize, pieces: &[&[u8]]) {
    if out.is_null() || n == 0 {
        return;
    }
    // SAFETY: room for n bytes per contract.
    let out = unsafe { core::slice::from_raw_parts_mut(out.cast::<u8>(), n) };
    let room = n - 1;
    let mut at = 0;
    for piece in pieces {
        let n = piece.len().min(room - at);
        out[at..at + n].copy_from_slice(&piece[..n]);
        at += n;
    }
    out[at] = 0;
}

/// The automatic defaults this driver takes, in a fixed order; returns how many it wrote to `out` (at most `max`). None
/// without defaults.
///
/// # Safety
/// `defaults` is null or valid, `facts` is valid, and `out` has room for `max` rules.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_auto_rules(defaults: *const PnBackendDefaults, facts: *const PnHalAutoFacts, out: *mut PnHalAutoRule, max: usize) -> usize {
    // SAFETY: both are null or valid per contract.
    let (Some(d), Some(f)) = (unsafe { defaults.as_ref() }, unsafe { facts.as_ref() }) else { return 0 };
    if out.is_null() {
        return 0;
    }
    let mut n = 0;
    rules(d, f, |key, val, why| {
        if n == max {
            return;
        }
        let mut rule = PnHalAutoRule { key: key.as_ptr(), why: why.map_or(core::ptr::null(), CStr::as_ptr), val: [0; 8] };
        // SAFETY: val has room for its length; n < max, and out has room for max rules.
        unsafe {
            text(rule.val.as_mut_ptr(), rule.val.len(), &[val.to_string().as_bytes()]);
            out.add(n).write(rule);
        }
        n += 1;
    });
    n
}

/// The log line for one rule (no newline), into the `n` bytes at `out`. `name`: the driver's name as reported, printed only.
///
/// # Safety
/// `out` has room for `n` bytes, `rule` is one of `pn_hal_auto_rules`, and `name` is null or a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_auto_line(out: *mut c_char, n: usize, rule: *const PnHalAutoRule, driver_id: i32, name: *const c_char) {
    // SAFETY: rule is null or valid per contract.
    let Some(r) = (unsafe { rule.as_ref() }) else { return };
    // SAFETY: a rule's strings are static or its own, NUL-terminated or null; name is a C string or null.
    let bytes = |p: *const c_char| if p.is_null() { &b""[..] } else { unsafe { CStr::from_ptr(p) }.to_bytes() };
    let id = driver_id.to_string();
    let name = match bytes(name) {
        b"" => b"?",
        name => name,
    };
    let why = bytes(r.why);
    let comma: &[u8] = if r.why.is_null() { b"" } else { b", " };
    // SAFETY: out has room for n bytes per contract.
    unsafe { text(out, n, &[b"[auto] ", bytes(r.key), b"=", bytes(r.val.as_ptr()), b" because driver_id=", id.as_bytes(), b" (", name, b")", comma, why]) };
}

/// A Qualcomm driver's version as Qualcomm writes it (512.676.53), for the log, into the `n` bytes at `out`. Whether it is
/// "before 512.800" is `qcom_driver_before_512_800`'s.
///
/// # Safety
/// `out` has room for `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_qcom_version(driver_version: u32, out: *mut c_char, n: usize) {
    let version = format!("{}.{}.{}", driver_version >> 22, driver_version >> 12 & 0x3ff, driver_version & 0xfff);
    // SAFETY: out has room for n bytes per contract.
    unsafe { text(out, n, &[version.as_bytes()]) };
}
