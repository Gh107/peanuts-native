// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The checks, captures and controls that work on the replay itself: they call back into its C (`engine/gfx/vk_android`), so
//! they are there on Android, and for the desktop replay with the feature `c-host`. The rules they go by are beside this module.

mod capture;
mod conformance;
mod ctl;
mod dlss;
mod frame_replay;
mod fsr3;
mod hal_state;
mod live;
mod memu;
mod memu_batch;
mod nanscan;
pub(crate) mod perf;
mod png;
mod readiness;
mod replay;
mod replay_pipelines;
mod replay_shaders;
mod replay_worker;
mod rg_facts;
mod scene;
mod screenshot;
mod selftest;
mod tf;
mod vk;

use super::PnVkbDiagHost;
use super::cfmt::pn_vkb_json_string;
use rt_config::log::log;
use std::ffi::{CStr, CString, c_char, c_int};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The C replay's log line, `VLOG`.
macro_rules! say {
    ($($arg:tt)*) => { rt_config::log::log(format_args!("[vk] {}", format_args!($($arg)*))) };
}
/// `VRED`: something the replay cannot do.
macro_rules! red {
    ($($arg:tt)*) => { rt_config::log::log(format_args!("[RED] vk: {}", format_args!($($arg)*))) };
}
/// A shader beside this module as its words.
macro_rules! spirv {
    ($file:literal) => {{
        const BYTES: &[u8] = include_bytes!($file);
        static WORDS: [u32; BYTES.len() / 4] = super::words(BYTES);
        &WORDS as &[u32]
    }};
}
use {red, say, spirv};

const fn words<const N: usize>(bytes: &[u8]) -> [u32; N] {
    let mut words = [0; N];
    let mut i = 0;
    while i < N {
        words[i] = u32::from_le_bytes([
            bytes[4 * i],
            bytes[4 * i + 1],
            bytes[4 * i + 2],
            bytes[4 * i + 3],
        ]);
        i += 1;
    }
    words
}

/// The version of the shader translator and of the Vulkan library this build expects (`DMSH_CHAIN`, `DMSH_VK_CHAIN`).
pub(super) fn library_chains() -> [CString; 2] {
    const HEADERS: [(&str, &str); 2] = [
        (
            include_str!("../../../../engine/gfx/nvn/dmsh_chain.h"),
            "#define DMSH_CHAIN \"",
        ),
        (
            include_str!("../../../../engine/gfx/nvn/dmsh_chain_vk.h"),
            "#define DMSH_VK_CHAIN \"",
        ),
    ];
    HEADERS.map(|(header, define)| {
        let value = header
            .split_once(define)
            .and_then(|(_, v)| v.split_once('"'));
        CString::new(value.expect("the chain's version").0).expect("a version")
    })
}

/// A lock's data, whatever happened to its last holder.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A C string that is read only; null reads as empty.
///
/// # Safety
///
/// `of` is null or a string.
unsafe fn text(of: *const c_char) -> String {
    if of.is_null() {
        return String::new();
    }
    // SAFETY: the caller's string.
    unsafe { CStr::from_ptr(of) }.to_string_lossy().into_owned()
}

/// What a C function writes into `size` bytes.
fn written(size: usize, write: impl FnOnce(*mut c_char, usize)) -> String {
    let mut b = vec![0; size];
    write(b.as_mut_ptr(), size);
    // SAFETY: a string then, or the zeroes.
    unsafe { text(b.as_ptr()) }
}

/// Puts a text into a caller's `n` bytes, cut to them.
///
/// # Safety
///
/// `out` has `n` bytes.
unsafe fn put(out: *mut c_char, n: usize, said: &str) {
    if n == 0 {
        return;
    }
    let kept = said.len().min(n - 1);
    // SAFETY: the caller's.
    unsafe {
        out.copy_from_nonoverlapping(said.as_ptr().cast(), kept);
        out.add(kept).write(0);
    }
}

/// A JSON string.
fn json(s: &str) -> String {
    let s = CString::new(s).unwrap_or_default();
    // SAFETY: room for each byte's longest form, and a string.
    written(6 * s.count_bytes() + 3, |to, n| unsafe {
        pn_vkb_json_string(to, n, s.as_ptr());
    })
}

/// The phone's chip and API level.
#[cfg(target_os = "android")]
fn phone() -> (String, c_int) {
    unsafe extern "C" {
        safe fn android_get_device_api_level() -> c_int;
    }
    let property = |name: &CStr| {
        // SAFETY: room for a property.
        let value = written(libc::PROP_VALUE_MAX as usize, |to, _| unsafe {
            libc::__system_property_get(name.as_ptr(), to);
        });
        Some(value).filter(|v| !v.is_empty())
    };
    let chip = property(c"ro.soc.model").or_else(|| property(c"ro.board.platform"));
    (chip.unwrap_or_default(), android_get_device_api_level())
}
#[cfg(not(target_os = "android"))]
fn phone() -> (String, c_int) {
    (String::new(), 0)
}

unsafe extern "C" fn line(said: *const c_char) {
    // SAFETY: the diagnostics' line, a string.
    log(format_args!("[vk] {}", unsafe { text(said) }));
}

/// What the diagnostics ask the replay for.
static DIAG: PnVkbDiagHost = PnVkbDiagHost {
    cfg: Some(replay::vka_rt_cfg),
    live: Some(replay::vka_rt_live),
    frame: Some(replay::frame),
    log: Some(line),
    ..PnVkbDiagHost::NONE
};
