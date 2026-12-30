// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The replay's switches as live control sets them ([`super::super::live_switches`]): what the C side reads them with (`VKA_ENV`,
//! `VKA_ENV_STR` and `vka_env_str` in `vka.h`), and the frame boundary, where queued lines are applied.
//!
//! A line is applied at the first submission after the next present ([`vka_ctl_sub`], under the host's submit lock), so no
//! submission is being recorded. It goes into the table, then [`vka_env_gen`] moves: every call site reads its switch again on its
//! next call.

use super::super::cfmt::{G, strtol};
use super::super::live_switches::{Queued, ROOM, Switches, kind, sync_all, sync_key};
use super::replay::{vka_frame, vka_replay_device, vka_rt_live};
use super::{lock, red, say, text};
use rt_config::PnLiveControls;
use rt_config::env_store::pn_rt_env_refresh;
use rt_config::epochs::{pn_epoch_legacy_default, pn_epoch_legacy_log_once};
use rt_config::log::log;
use std::ffi::{CStr, CString, c_char, c_int};
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release, SeqCst};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};

unsafe extern "C" {
    // vka_framegen.c
    safe fn nxhost_framegen_set(on: c_int, multiplier: c_int, target_rate: c_int, flow_pct: c_int);
    // rt-horizon host_os/fps_lock.rs
    safe fn nxhost_fps_limit_set(fps: c_int);
}

/// 1: the call sites' zeroed caches read their switch on the first call.
#[allow(non_upper_case_globals)]
#[unsafe(no_mangle)]
static vka_env_gen: AtomicU32 = AtomicU32::new(1);

static SWITCHES: Mutex<Switches> = Mutex::new(Switches::new());
static PENDING: AtomicBool = AtomicBool::new(false);
static QUEUED_IN: AtomicU64 = AtomicU64::new(0);

/// The switches set live, for the statistics' line.
pub(super) fn switches_shown() -> String {
    lock(&SWITCHES).shown()
}

fn live() -> Option<&'static PnLiveControls> {
    // SAFETY: the process's controls, which stay, or null; every field is atomic.
    unsafe { vka_rt_live().as_ref() }
}

/// The launcher's environment is set (`nxlaunch.c`, after its `setenv` lines): a switch read before it is read again at its next
/// call. The present thread starts with the window, before the game's environment: `DM_VK_FSR` was read as unset and FSR stayed
/// off until a live change.
#[unsafe(no_mangle)]
extern "C" fn nxhost_env_changed() {
    pn_rt_env_refresh();
    vka_env_gen.fetch_add(1, SeqCst);
    if let Some(live) = live() {
        sync_all(live, &lock(&SWITCHES));
    }
}

/// A switch as it is now, for Rust code.
pub(super) fn switch(key: &CStr) -> Option<CString> {
    lock(&SWITCHES).get(key).map(CString::from)
}

/// A switch's value into `out`, cut to its size; whether it is set.
///
/// # Safety
///
/// `key` is a string, `out` has `n` bytes.
unsafe fn read(key: *const c_char, out: *mut c_char, n: usize) -> bool {
    let switches = lock(&SWITCHES);
    // SAFETY: the caller's.
    unsafe {
        let Some(value) = switches.get(CStr::from_ptr(key)) else {
            return false;
        };
        if n != 0 {
            let kept = value.count_bytes().min(n - 1);
            out.copy_from_nonoverlapping(value.as_ptr(), kept);
            out.add(kept).write(0);
        }
    }
    true
}

/// # Safety
///
/// As [`read`].
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_env_str(key: *const c_char, out: *mut c_char, n: usize) -> c_int {
    // SAFETY: the caller's.
    unsafe { read(key, out, n) }.into()
}

/// The same for code outside the host's hidden symbols: mod libraries get it in their table (`dm_mod.h` `env_str`).
///
/// # Safety
///
/// As [`read`].
#[unsafe(no_mangle)]
unsafe extern "C" fn nxhost_env_str(key: *const c_char, out: *mut c_char, n: usize) -> c_int {
    // SAFETY: the caller's.
    unsafe { read(key, out, n) }.into()
}

/// `vka_ctlenv_strc` (`vka.h`): a string switch cached for one call site on one thread, refreshed when the generation moved.
/// Generation 0 never matches. A value is cut at 1023 bytes.
#[repr(C)]
struct CachedText {
    generation: u32,
    set: c_int,
    value: [c_char; 1024],
}

/// # Safety
///
/// The call site's cache on its own thread, and a string.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_env_str_slow(
    cache: *mut CachedText,
    generation: u32,
    key: *const c_char,
) -> *const c_char {
    // SAFETY: the caller's.
    unsafe {
        let c = &mut *cache;
        if c.generation != generation {
            c.set = read(key, c.value.as_mut_ptr(), c.value.len()).into();
            c.generation = generation;
        }
        if c.set != 0 {
            c.value.as_ptr()
        } else {
            std::ptr::null()
        }
    }
}

/// `vka_envc` (`vka.h`): a number switch cached for one call site.
#[repr(C)]
struct CachedNumber {
    generation: AtomicU32,
    /// A double's bits.
    value: AtomicU64,
}

/// # Safety
///
/// The call site's cache, and a string.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_env_slow(cache: *const CachedNumber, key: *const c_char, or: f64) -> f64 {
    // before the value: a change applied meanwhile makes the next call read again
    let now = vka_env_gen.load(SeqCst);
    let mut b = [0; 256];
    // SAFETY: the caller's.
    let (cache, value) = unsafe {
        let set = read(key, b.as_mut_ptr(), b.len());
        let number = || libc::strtod(b.as_ptr(), null_mut());
        (&*cache, if set { number() } else { gate_default(key, or) })
    };
    // Refresh the cache only to a newer generation, one thread at a time (u32::MAX while the value is written: readers take this
    // path meanwhile); a thread whose generation is older than the cache's, or that loses the race, returns its value uncached.
    let had = cache.generation.load(Relaxed);
    let newer = had != u32::MAX && now.wrapping_sub(had) as i32 > 0;
    let take = || {
        cache
            .generation
            .compare_exchange(had, u32::MAX, Acquire, Relaxed)
    };
    if newer && take().is_ok() {
        cache.value.store(value.to_bits(), Relaxed);
        cache.generation.store(now, Release);
    }
    value
}

/// The default an unset switch has for a game whose baseline is older than the one it has now, said once a run.
///
/// # Safety
///
/// `key` is a string.
unsafe fn gate_default(key: *const c_char, or: f64) -> f64 {
    let baseline = vka_replay_device().baseline;
    let (mut old, mut epoch) = (0.0, 0);
    // SAFETY: the caller's string, and room for the two.
    unsafe {
        if !pn_epoch_legacy_default(key, baseline, &mut old, &mut epoch) {
            return or;
        }
        if pn_epoch_legacy_log_once(key) {
            log(format_args!(
                "[gate] {}={}: its default before epoch {epoch}, which this game's baseline {baseline} has not taken",
                text(key),
                G(old)
            ));
        }
    }
    old
}

/// The control thread: an `env KEY=VALUE` line.
///
/// # Safety
///
/// Two strings.
#[unsafe(no_mangle)]
unsafe extern "C" fn dm_gfx_ctl_env(key: *const c_char, value: *const c_char) {
    // SAFETY: the caller's.
    let (key, value) = unsafe { (CStr::from_ptr(key), CStr::from_ptr(value)) };
    let (name, shown) = (key.to_string_lossy(), value.to_string_lossy());
    let queued = lock(&SWITCHES).queue(key, value);
    match queued {
        Queued::TooLong => say!("ctl: env {name}: key or value too long"),
        Queued::Full => red!(
            "ctl: env {name}={shown} dropped: {ROOM} other switches are queued for the next frame already (frame {} now)",
            vka_frame()
        ),
        Queued::Yes => {
            QUEUED_IN.store(vka_frame(), SeqCst);
            PENDING.store(true, SeqCst);
            say!(
                "ctl: env {name}={shown} queued for the next frame (frame {} now)",
                vka_frame()
            );
        }
    }
}

/// Frame generation's settings as last asked for, by the in-game panel ([`nxhost_framegen_request`]) or a control line; at first the
/// start's. A control line changes only the settings it names, the others stay as the panel set them.
struct FrameGeneration {
    on: c_int,
    multiplier: c_int,
    target: c_int,
    flow: c_int,
}

static FRAME_GENERATION: Mutex<Option<FrameGeneration>> = Mutex::new(None);

impl FrameGeneration {
    /// With `vka_framegen.c`'s defaults.
    fn at_start() -> Self {
        let switches = lock(&SWITCHES);
        let number = |key: &CStr, or| {
            let value = switches.get(key);
            value.map_or(or, |v| strtol(v.to_bytes(), &mut 0))
        };
        FrameGeneration {
            on: (number(c"DM_LSFG", 0) != 0).into(),
            multiplier: number(c"DM_LSFG_MULT", 2),
            target: number(c"DM_LSFG_TARGET", 0),
            flow: number(c"DM_LSFG_FLOW", 0),
        }
    }

    /// Whether a line was one of the settings, taken here (`env KEY=`: the setting's default).
    fn take(&mut self, key: &CStr, value: &CStr) -> bool {
        let number = |or| match value.to_bytes() {
            b"" => or,
            v => strtol(v, &mut 0),
        };
        match key.to_bytes() {
            b"DM_LSFG" => self.on = (number(0) != 0).into(),
            b"DM_LSFG_MULT" => self.multiplier = number(2),
            b"DM_LSFG_TARGET" => self.target = number(0),
            b"DM_LSFG_FLOW" => self.flow = number(0),
            _ => return false,
        }
        true
    }
}

/// The in-game panel (`nxlaunch.c` `frameGenSet`).
#[unsafe(no_mangle)]
extern "C" fn nxhost_framegen_request(on: c_int, multiplier: c_int, target: c_int, flow: c_int) {
    let mut kept = lock(&FRAME_GENERATION);
    *kept = Some(FrameGeneration {
        on: (on != 0).into(),
        multiplier,
        target,
        flow,
    });
    // under the lock, as `apply`: the two set in the order they took it
    nxhost_framegen_set(on, multiplier, target, flow);
}

fn apply() {
    let lines = lock(&SWITCHES).apply();
    if let Some(live) = live() {
        lines.iter().for_each(|l| sync_key(live, &l.0, Some(&l.1)));
    }
    let mut kept = lock(&FRAME_GENERATION);
    let generation = kept.get_or_insert_with(FrameGeneration::at_start);
    let mut changed = false;
    for (key, value, applied) in &lines {
        let (name, shown) = (key.to_string_lossy(), value.to_string_lossy());
        if !applied {
            red!("ctl: env {name}={shown} dropped: {ROOM} switches are set live already");
            continue;
        }
        changed |= generation.take(key, value);
        if key.as_c_str() == c"DM_FPS_LIMIT" {
            nxhost_fps_limit_set(match value.to_bytes() {
                b"" => -1, // as at the start
                v => strtol(v, &mut 0),
            });
        }
        say!(
            "ctl: env {name}={shown} applied at frame {} ({})",
            vka_frame(),
            kind(key)
        );
    }
    // Set under the lock (it only stores atomics and logs): a panel request between unlocking and setting would otherwise be
    // overwritten with these older settings.
    if changed {
        let g = generation;
        nxhost_framegen_set(g.on, g.multiplier, g.target, g.flow);
    }
    drop(kept);
    // the present reads DM_VK_PRETRANSFORM through VKA_ENV and makes a new swapchain when it changed (vka_present.c)
    vka_env_gen.fetch_add(1, SeqCst);
}

/// `gpb_sub_begin`: the submit lock is held, no submission is being recorded.
#[unsafe(no_mangle)]
extern "C" fn vka_ctl_sub() {
    if !PENDING.load(Relaxed) || vka_frame() == QUEUED_IN.load(SeqCst) {
        return;
    }
    PENDING.store(false, SeqCst);
    apply();
}
