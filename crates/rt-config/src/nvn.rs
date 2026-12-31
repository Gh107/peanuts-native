// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The switches of the NVN front end (`rt-nvn` `host`, `rt-memory` `dirty/host.rs`). It asks for one when it first needs it and
//! keeps the answer, unless the function here says otherwise. They are read as the C of `engine/gfx/nvn` read them.

use crate::env_store::{atoi, pn_env_get};
use std::ffi::{CStr, c_char, c_int, c_longlong, c_ulonglong};

unsafe extern "C" {
    fn strtoull(text: *const c_char, end: *mut *mut c_char, base: c_int) -> c_ulonglong;
    fn strtoll(text: *const c_char, end: *mut *mut c_char, base: c_int) -> c_longlong;
}

fn unsigned(value: &CStr, base: c_int) -> u64 {
    // SAFETY: a C string; no end is asked for.
    unsafe { strtoull(value.as_ptr(), std::ptr::null_mut(), base) }
}

fn number(value: &CStr) -> i32 {
    atoi(&value.to_string_lossy())
}

/// C's `atol`; 0 when it is not set.
fn long(value: &CStr) -> i64 {
    // SAFETY: a C string; no end is asked for.
    unsafe { strtoll(value.as_ptr(), std::ptr::null_mut(), 10) }
}

/// The numbers of `sscanf`'s `%d<separator>%d...`, up to the first that is none.
fn numbers(text: &CStr, separator: u8) -> Vec<i32> {
    let mut rest = text.to_bytes();
    let mut found = Vec::new();
    loop {
        rest = rest.trim_ascii_start();
        let sign = usize::from(matches!(rest.first(), Some(b'+' | b'-')));
        let digits = rest[sign..].iter().take_while(|b| b.is_ascii_digit());
        let end = sign + digits.count();
        if end == sign {
            return found;
        }
        found.push(atoi(&String::from_utf8_lossy(&rest[..end])));
        if rest.get(end) != Some(&separator) {
            return found;
        }
        rest = &rest[end + 1..];
    }
}

/// `DM_NVN_LOG`: the objects a game makes, in the log.
pub fn logged() -> bool {
    pn_env_get("DM_NVN_LOG").is_some()
}

/// `DM_NVN_PROF`: every NVN function is timed.
pub fn profiled() -> bool {
    pn_env_get("DM_NVN_PROF").is_some()
}

/// Whether calls are counted: `DM_NVN_TSV_CALLS` says so, else a per-frame table `DM_NVN_TSV` with its call rows does (nxnative
/// e250bb8b).
pub fn calls_counted() -> bool {
    match pn_env_get("DM_NVN_TSV_CALLS") {
        Some(value) => number(value) != 0,
        None => pn_env_get("DM_NVN_TSV").is_some(),
    }
}

/// `DM_VK_PLACE_SHADER_POOLS`: shader-code pools become placed memory like any other.
pub fn shader_pools_placed() -> bool {
    pn_env_get("DM_VK_PLACE_SHADER_POOLS").is_some_and(|v| number(v) != 0)
}

/// `DM_VK_SHPOOL_LOG`: each use of a shader-code pool.
pub fn shader_pools_logged() -> bool {
    pn_env_get("DM_VK_SHPOOL_LOG").is_some_and(|v| number(v) > 0)
}

/// `DM_NVN_TEXPOOL_RANGE`: the most IDs a texture pool takes of the host's table, a multiple of 256; 0: no limit.
pub fn texture_pool_range() -> i32 {
    let ids = pn_env_get("DM_NVN_TEXPOOL_RANGE").map_or(0, number);
    if ids > 0 {
        ids.wrapping_add(255) & !255
    } else {
        0
    }
}

/// `DM_NVN_REPORT_VALUE_TS`, as `rt-scheduler` `gpu_timestamps` reads it.
pub fn report_value_time() -> Option<&'static CStr> {
    pn_env_get("DM_NVN_REPORT_VALUE_TS")
}

/// `DM_VK_B2T_MIRROR`: a copy into a texture is made in its storage as well; on where it is not set.
pub fn copies_mirrored() -> bool {
    pn_env_get("DM_VK_B2T_MIRROR").is_none_or(|v| v.is_empty() || number(v) != 0)
}

/// The dirty tracker's switches.
pub struct DirtyPages {
    /// `DM_DIRTY_FAULT_SITES`: every how many ms the log says which code writes into protected storage; 0: never.
    pub fault_sites_ms: i32,
    /// `DM_DIRTY_BLOCK_KB` and `DM_DIRTY_BLOCK_AT`.
    pub block_kb: u64,
    pub block_at: u64,
    /// `DM_DIRTY_FAULT_RUN_KB`: 128 each way, a span of 256 KiB, avoids that textures in the same 2 MiB of a densely packed pool are
    /// uploaded again.
    pub fault_run_kb: u64,
}

pub fn dirty_pages() -> DirtyPages {
    let number = |set: Option<&CStr>, default| set.map_or(default, |v| unsigned(v, 0));
    DirtyPages {
        fault_sites_ms: number(pn_env_get("DM_DIRTY_FAULT_SITES"), 0) as i32,
        block_kb: number(pn_env_get("DM_DIRTY_BLOCK_KB"), 64),
        block_at: number(pn_env_get("DM_DIRTY_BLOCK_AT"), 8192),
        fault_run_kb: number(pn_env_get("DM_DIRTY_FAULT_RUN_KB"), 128),
    }
}

/// `DM_NVN_API=<major>.<minor>`, over what the device answers; what is missing stays as it is.
pub fn api_version() -> (Option<i32>, Option<i32>) {
    let version = pn_env_get("DM_NVN_API").map_or(Vec::new(), |v| numbers(v, b'.'));
    (version.first().copied(), version.get(1).copied())
}

/// `DM_NVN_SHDUMP`: control sections are kept for a dump.
pub fn shaders_dumped() -> bool {
    pn_env_get("DM_NVN_SHDUMP").is_some()
}

/// `DM_NVN_PROGTRACE`: the keys of the shaders whose `SetShaders` the log names, with the game's stack.
pub fn traced_shaders() -> Option<&'static CStr> {
    pn_env_get("DM_NVN_PROGTRACE")
}

/// `DM_NVN_CMDSTAT`: what recording takes is counted.
pub fn commands_counted() -> bool {
    pn_env_get("DM_NVN_CMDSTAT").is_some()
}

/// `DM_NVN_CBLOG`: the command memory callbacks, in the log.
pub fn callbacks_logged() -> bool {
    pn_env_get("DM_NVN_CBLOG").is_some()
}

/// `DM_NVN_POOLS`: the census of the memory pools.
pub fn pools_counted() -> bool {
    pn_env_get("DM_NVN_POOLS").is_some()
}

/// `DM_NVN_VLOG`: each memory pool with the game's stack. Asked at each.
pub fn pools_traced() -> bool {
    pn_env_get("DM_NVN_VLOG").is_some()
}

/// `DM_VK_TBUF`: buffer textures are bound; off for 0.
pub fn texel_buffers() -> bool {
    pn_env_get("DM_VK_TBUF").is_none_or(|v| !v.to_bytes().starts_with(b"0"))
}

/// `DM_NVN_TEXINFO=<width>x<height>`: textures of that size are logged as they are made.
pub fn texture_told() -> Option<(u32, u32)> {
    match numbers(pn_env_get("DM_NVN_TEXINFO")?, b'x')[..] {
        [width, height, ..] => Some((width as u32, height as u32)),
        _ => None,
    }
}

/// `DM_FPSLOCKER_INTERVAL=1`: FPSLocker's row owns the present interval. Asked at each call.
pub fn fpslocker_interval() -> bool {
    pn_env_get("DM_FPSLOCKER_INTERVAL").is_some_and(|v| v == c"1")
}

/// `DM_DETCLOCK_PACE`: with a clock that steps by frame, a frame takes no less real time than a step.
pub fn det_clock_paced() -> bool {
    pn_env_get("DM_DETCLOCK_PACE").is_some_and(|v| number(v) != 0)
}

/// `DM_NVN_FRAMES`, `DM_NVN_TSV_CALLS` and `DM_NVN_TSV`: the first frames whose calls are listed in the log, whether the table has
/// call rows, and its file.
pub fn frame_table() -> (u64, bool, Option<&'static CStr>) {
    (
        pn_env_get("DM_NVN_FRAMES").map_or(3, |v| unsigned(v, 10)),
        pn_env_get("DM_NVN_TSV_CALLS").is_none_or(|v| number(v) != 0),
        pn_env_get("DM_NVN_TSV"),
    )
}

/// `DM_MEM_CAP_GB`: the memory at which the process ends itself; 0: none.
pub fn memory_cap_gb() -> i64 {
    pn_env_get("DM_MEM_CAP_GB").map_or(0, long)
}

/// `DM_SLOWFRAME`: what a dropped frame took, in the log.
pub fn slow_frames_told() -> bool {
    pn_env_get("DM_SLOWFRAME").is_some()
}

/// `DM_LONGFRAME`: the long-frame lines; off for 0.
pub fn long_frames_told() -> bool {
    pn_env_get("DM_LONGFRAME").is_none_or(|v| v != c"0")
}

/// `DM_RT`: the acquiring thread tells the system its deadline; off for 0.
pub fn deadline_declared() -> bool {
    pn_env_get("DM_RT").is_none_or(|v| v != c"0")
}

/// `DM_PRESENT_HZ`, where it is set; 0: no limit.
pub fn present_hz() -> Option<i32> {
    pn_env_get("DM_PRESENT_HZ").map(number)
}

/// `DM_PRESENT_INTERVAL`, where it is set: whether it is `display`, one frame a tick.
pub fn present_every_tick() -> Option<bool> {
    pn_env_get("DM_PRESENT_INTERVAL").map(|v| v == c"display")
}

/// `DM_FPS_HOLD`, where it is set: whether late frames may be held longer than the cap's vsyncs.
pub fn frames_held() -> Option<bool> {
    pn_env_get("DM_FPS_HOLD").map(|v| v != c"off")
}

/// `DM_FPS_TARGET`; 0: none. (In the Android host rt-horizon's `host_os/fps_lock.rs` answers, with the player's choice.)
pub fn frame_rate_target() -> i32 {
    pn_env_get("DM_FPS_TARGET").map_or(0, number)
}

/// A sleep before some presents, to imitate a slow phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresentLag {
    /// Every how many presents, for how many in a row, and how long.
    pub every: u32,
    pub run: u32,
    pub ms: i32,
}

/// `DM_TEST_PRESENT_LAG=<every>,<ms>[,<run>][;...]`, at most 4.
pub fn present_lags() -> Vec<PresentLag> {
    pn_env_get("DM_TEST_PRESENT_LAG").map_or(Vec::new(), lags)
}

fn lags(value: &CStr) -> Vec<PresentLag> {
    let one = |part: &[u8]| {
        let part = std::ffi::CString::new(part).ok()?;
        let (every, ms, run) = match numbers(&part, b',')[..] {
            [every, ms] => (every, ms, 1),
            [every, ms, run, ..] => (every, ms, run.max(1)),
            _ => return None,
        };
        (every > 0).then_some(PresentLag {
            every: every as u32,
            run: run as u32,
            ms,
        })
    };
    let parts = value.to_bytes().split(|&b| b == b';');
    parts.map_while(one).take(4).collect()
}

/// `DM_MARK_DRAWS`: the first frame with that many draws is logged; 0: none.
pub fn marked_draws() -> i64 {
    pn_env_get("DM_MARK_DRAWS").map_or(0, long)
}

/// `DM_MARK_KEYS_STOP`: the scripted input ends there. Asked at the mark.
pub fn mark_ends_keys() -> bool {
    pn_env_get("DM_MARK_KEYS_STOP").is_some_and(|v| v != c"0")
}

#[test]
fn numbers_as_sscanf_reads_them() {
    for (text, separator, found) in [
        (c"53.313", b'.', &[53, 313][..]),
        (c" 53. -1x", b'.', &[53, -1]),
        (c"53 .1", b'.', &[53]),
        (c"53.", b'.', &[53]),
        (c"x", b'.', &[]),
        (c"", b'.', &[]),
        (c"1280x720p", b'x', &[1280, 720]),
        (c"1280-720", b'x', &[1280]),
    ] {
        assert_eq!(numbers(text, separator), found, "{text:?}");
    }
}

#[test]
fn a_lag_a_frame_and_hitches() {
    let lag = |every, ms, run| PresentLag { every, run, ms };
    assert_eq!(lags(c"1,10;1200,30,3"), [lag(1, 10, 1), lag(1200, 30, 3)]);
    assert_eq!(lags(c"7,9,0;8,1,-2"), [lag(7, 9, 1), lag(8, 1, 1)]);
    // It ends at the first that is none.
    assert_eq!(lags(c"7,9;8;9,1"), [lag(7, 9, 1)]);
    assert_eq!((lags(c""), lags(c"0,5")), (vec![], vec![]));
    assert_eq!(lags(c"1,1;1,1;1,1;1,1;1,1").len(), 4);
}
