// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the replay does around the draws of a submission (`vka_exec.c`), part by part as it leaves C.
//!
//! [`queries`] counts samples for the game's reports, [`times`] keeps the GPU times of the submissions and of the reports
//! inside them, and [`completion`] is what the CPU does for a submission once the GPU has done it. [`clears`] clears the
//! textures, in the pass over them where it can, and [`copies`] copies buffers, and between buffers and textures. [`blits`] copies between textures.
//! [`sampled`] draws rectangles out of a texture: DrawTexture, and the depth copies a blit cannot make. [`upscale`] stands in for NVN2's DLSS.
//! [`conditions`] decides whether the draws under a render condition are made, or leaves it to the GPU ([`predicate`]), and [`meshes`] looks ahead for
//! what a pass's mesh draws need before it opens.
//! [`gbar`] records the game's barriers as the narrowest that keep NVN's order.
//! [`kept_targets`] keeps a queue's render targets between its submissions, and [`targets_once`] attaches a view once that
//! a pass has in several slots. [`same_pass`] says whether a draw goes on in the open pass, and how much of very large targets a pass covers.

/// A command of the table, which has them all on a device that draws.
macro_rules! call {
    ($f:ident.$name:ident($($arg:expr),* $(,)?)) => {
        if let Some(call) = $f.$name {
            call($($arg),*);
        }
    };
}

/// Where a barrier or a write is made, for the lines that say so: the file and the line.
type Site = (&'static std::ffi::CStr, u32);

pub mod blits;
mod clear_shaders;
pub mod clears;
pub(crate) mod cmdhandle;
pub mod completion;
pub mod conditions;
pub mod copies;
mod dlss_shaders;
pub mod gbar;
pub mod instance;
pub mod kept_targets;
pub mod meshes;
pub mod predicate;
pub(crate) mod quads;
pub mod queries;
mod ran;
mod rect;
#[cfg(test)]
mod reference;
pub mod same_pass;
pub mod sampled;
pub mod targets_once;
pub mod times;
pub mod upscale;
pub(crate) mod vk;
pub mod writes;

use crate::diag::PnVkbEffect;
use crate::texture::PnVkbFn;
use rt_config::{PnEngineConfig, PnLiveControls};
use std::ffi::{CString, c_char, c_int, c_void};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering::Relaxed};
use vk::Device;
pub use vk::PnVkbExecFns;

/// Draw limits for one submission. Only the current part's limit changes on a split.
/// The live in-pass override is still read before each draw, even when the default is zero.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnVkbChunks {
    pub draws: u32,
    pub first: u32,
    pub limit: u32,
    pub pass_default: i32,
}

/// Hold window (in subsequent submissions) kept unsplit after a `res scale: down` target swap on Arm's driver.
const ARM_RES_HOLD_SUBS: u32 = 8;

/// Remaining submissions with mid-submission chunk splitting suppressed (`ARM_RES_HOLD_SUBS + 1` covers
/// the remainder of the current submission plus the next `ARM_RES_HOLD_SUBS` submissions).
static ARM_RES_HOLD: AtomicU32 = AtomicU32::new(0);

fn arm_res_atomic_enabled(arm_driver: bool, live: Option<&PnLiveControls>) -> bool {
    arm_driver && live.is_none_or(|l| l.arm_res_atomic.load(Relaxed))
}

/// Marks the current submission as having performed a `res scale: down` target swap on Arm's driver
/// when `DM_VK_ARM_RES_ATOMIC` is enabled, suppressing mid-submission chunk splits for the remainder
/// of this submission and the next `ARM_RES_HOLD_SUBS` (8) submissions.
pub(crate) fn note_arm_res_scale_down(arm_driver: bool, live: Option<&PnLiveControls>) {
    if arm_res_atomic_enabled(arm_driver, live) {
        ARM_RES_HOLD.store(ARM_RES_HOLD_SUBS + 1, Relaxed);
    }
}

/// Whether mid-submission chunk splitting is suppressed for the remainder of this submission.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_arm_res_swapped() -> bool {
    ARM_RES_HOLD.load(Relaxed) > 0
}

/// Resolve the submission settings once, using the same part sizes as the render graph.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_chunks(
    draws: i32,
    first: i32,
    default_draws: u32,
    default_first: u32,
    default_pass: u32,
    no_midpass: bool,
) -> PnVkbChunks {
    use rt_gpu_hal::defaults::pn_hal_set_or;
    let mut cur = ARM_RES_HOLD.load(Relaxed);
    while cur > 0 {
        match ARM_RES_HOLD.compare_exchange_weak(cur, cur - 1, Relaxed, Relaxed) {
            Ok(_) => break,
            Err(next) => cur = next,
        }
    }
    let draws = pn_hal_set_or(draws, default_draws) as u32;
    let first = pn_hal_set_or(first, default_first) as u32;
    PnVkbChunks {
        draws,
        first,
        limit: rt_rendergraph::plan::part_draws(draws, first, 0),
        pass_default: if no_midpass { 0 } else { default_pass as i32 },
    }
}

/// Resolves the effective mid-pass chunk threshold and logs once when it changes.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_chunk_pass(cp_set: i32, pass_default: i32) -> i32 {
    static LAST_CP: AtomicI32 = AtomicI32::new(-2);
    static LAST_SET_NEG: AtomicI32 = AtomicI32::new(-1);
    let cp = if cp_set >= 0 { cp_set } else { pass_default };
    let set_neg = i32::from(cp_set < 0);
    let prev_cp = LAST_CP.swap(cp, Relaxed);
    let prev_neg = LAST_SET_NEG.swap(set_neg, Relaxed);
    if (prev_cp != cp || prev_neg != set_neg)
        && let Some(h) = host()
    {
        let why = if cp_set < 0 {
            if cp != 0 {
                "the engine default"
            } else {
                "off: no split inside a pass on this GPU"
            }
        } else if cp != 0 {
            "set"
        } else {
            "off: set"
        };
        h.log(format!("chunk pass in effect: {cp} draws ({why})"));
    }
    cp
}

/// Returns the `g_stat_draws` threshold where `chunk_check()` must next run (`0` = always enter,
/// `u64::MAX` = disabled for this part).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_chunk_next(
    always: bool,
    has_cb: bool,
    parts_full: bool,
    chunk_draws: u32,
    chunk_limit: u32,
    pass_draws: i32,
    chunk_d0: u64,
) -> u64 {
    if always {
        return 0;
    }
    if !has_cb || parts_full {
        return u64::MAX;
    }
    let mut delta = if chunk_draws != 0 {
        u64::from(chunk_limit)
    } else {
        u64::MAX
    };
    if pass_draws > 0 {
        delta = delta.min(pass_draws as u64);
    }
    if delta == u64::MAX {
        u64::MAX
    } else {
        chunk_d0.saturating_add(delta)
    }
}

#[test]
fn chunk_next_computes_exact_threshold() {
    assert_eq!(pn_vkb_chunk_next(true, true, false, 150, 24, 0, 100), 0);
    assert_eq!(
        pn_vkb_chunk_next(false, false, false, 150, 24, 0, 100),
        u64::MAX
    );
    assert_eq!(
        pn_vkb_chunk_next(false, true, true, 150, 24, 0, 100),
        u64::MAX
    );
    assert_eq!(
        pn_vkb_chunk_next(false, true, false, 0, 24, 0, 100),
        u64::MAX
    );
    assert_eq!(pn_vkb_chunk_next(false, true, false, 150, 24, 0, 100), 124);
    assert_eq!(pn_vkb_chunk_next(false, true, false, 0, 24, 40, 100), 140);
    assert_eq!(pn_vkb_chunk_next(false, true, false, 150, 80, 40, 100), 140);
    assert_eq!(pn_vkb_chunk_next(false, true, false, 150, 24, 40, 100), 124);
}

#[test]
fn arm_res_swapped_sets_on_arm_and_holds_for_eight_next_submissions() {
    let live = PnLiveControls::new();
    ARM_RES_HOLD.store(0, Relaxed);
    pn_vkb_chunks(-1, -1, 150, 24, 0, true);
    assert!(!pn_vkb_arm_res_swapped());

    note_arm_res_scale_down(false, Some(&live));
    assert!(!pn_vkb_arm_res_swapped(), "non-Arm driver stays splittable");
    assert_eq!(ARM_RES_HOLD.load(Relaxed), 0);

    live.arm_res_atomic.store(false, Relaxed);
    note_arm_res_scale_down(true, Some(&live));
    assert!(
        !pn_vkb_arm_res_swapped(),
        "DM_VK_ARM_RES_ATOMIC=0 leaves chunk splitting on"
    );
    assert_eq!(ARM_RES_HOLD.load(Relaxed), 0);

    live.arm_res_atomic.store(true, Relaxed);
    note_arm_res_scale_down(true, Some(&live));
    assert_eq!(ARM_RES_HOLD.load(Relaxed), ARM_RES_HOLD_SUBS + 1);
    assert!(
        pn_vkb_arm_res_swapped(),
        "active for remainder of current submission"
    );

    for sub in 1..=ARM_RES_HOLD_SUBS {
        pn_vkb_chunks(-1, -1, 150, 24, 0, true);
        assert!(
            pn_vkb_arm_res_swapped(),
            "hold stays active on next submission {sub}"
        );
    }

    pn_vkb_chunks(-1, -1, 150, 24, 0, true);
    assert!(
        !pn_vkb_arm_res_swapped(),
        "hold clears on the 9th subsequent submission"
    );
    assert_eq!(ARM_RES_HOLD.load(Relaxed), 0);
}

#[test]
fn submission_limits_keep_zero_overrides_and_driver_defaults_separate() {
    let defaults = pn_vkb_chunks(-1, -1, 600, 24, 150, false);
    assert_eq!(
        (
            defaults.draws,
            defaults.first,
            defaults.limit,
            defaults.pass_default
        ),
        (600, 24, 24, 150)
    );
    let off = pn_vkb_chunks(0, -1, 600, 24, 150, false);
    assert_eq!((off.limit, off.pass_default), (0, 150));
    let fixed = pn_vkb_chunks(150, 0, 600, 24, 150, true);
    assert_eq!((fixed.limit, fixed.pass_default), (150, 0));
    assert_eq!(pn_vkb_chunks(12, 24, 600, 0, 0, false).limit, 12);
}

/// The replay, as this part needs it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbExecHost {
    pub cfg: extern "C" fn() -> *const PnEngineConfig,
    pub live: extern "C" fn() -> *mut PnLiveControls,
    pub log: unsafe extern "C" fn(line: *const c_char),
    pub red: unsafe extern "C" fn(line: *const c_char),
    pub red_repeat: unsafe extern "C" fn() -> c_int,
    /// The host's clock in ns.
    pub now: extern "C" fn() -> u64,
    /// The guest's clock in ns, which its reports are in.
    pub guest_now: extern "C" fn() -> u64,
    /// Stores bytes in the game's memory, announced to whoever follows its writes.
    pub store: unsafe extern "C" fn(addr: u64, bytes: *const c_void, len: usize),
    /// Stores an event's effect (kind 1).
    pub event: unsafe extern "C" fn(e: *const PnVkbEffect),
    /// The game's reports hold 0 for a timestamp's counter (the profile's `render_cond`).
    pub zero_counters: extern "C" fn() -> bool,
    /// `DM_NVN_GPU_TS`, null = not set, and the profile's value.
    pub report_times: extern "C" fn(profile: *mut u32) -> *const c_char,
    /// The GPU clock floor: a submission counted for the tail is done, and one of `frame` ended `ns` after the frame began.
    pub floor_done: extern "C" fn(counted: c_int),
    pub floor_span: extern "C" fn(frame: u64, ns: u64),
    /// `DM_VK_SYNCLOG` has lines left for the game's waits.
    pub sync_log: extern "C" fn() -> bool,
    /// Whether pools are shadowed, and the copy back of what the GPU wrote into them by `fence`.
    pub shadow_on: extern "C" fn() -> c_int,
    pub shadow_done: extern "C" fn(fence: u64),
}

/// The device, once it is set up.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbExecDevice {
    pub device: *mut c_void,
    /// `hostQueryReset` and `occlusionQueryPrecise`.
    pub host_query_reset: bool,
    pub precise: bool,
    /// A pass can announce an attachment feedback loop, and the driver keeps one with a query out of tile memory where it is
    /// not forced (`PnBackendDefaults::oq_sysmem`).
    pub feedback_loops: bool,
    pub system_memory: bool,
    /// How a whole depth or stencil level is cleared where `DM_VK_DS_CLEAR_PASS` does not say (`PnBackendDefaults::ds_clear_pass`).
    pub depth_clear: i32,
    /// Nanoseconds a timestamp tick; 0 = the queue has no timestamps.
    pub tick_ns: f64,
    /// Descriptors are pushed; else the replay has sets.
    pub push_descriptors: bool,
    /// `PnGpuBackend` discriminant (`vka_hal_backend()`): drives backend-specific query defaults
    /// (zero = `TurnipAdreno`, matching zero-initialized C test structs).
    pub backend: u8,
    /// `vkGetDeviceProcAddr`, for what the replay's table has not.
    pub proc_addr: PnVkbFn,
    pub fns: PnVkbExecFns,
}

/// A shader's words.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbSpirv {
    pub words: *const u32,
    pub bytes: usize,
}

impl PnVkbSpirv {
    const fn from_words(code: &'static [u32]) -> Self {
        Self {
            words: code.as_ptr(),
            bytes: size_of_val(code),
        }
    }
}

const TRIANGLE: PnVkbSpirv = PnVkbSpirv::from_words(&crate::present::shaders::ROT_VERT);
const TURN: PnVkbSpirv = PnVkbSpirv::from_words(&crate::present::shaders::ROT_FRAG);

/// What this part keeps.
struct Exec {
    counter: queries::Counter,
    times: times::Times,
    completion: completion::Completion,
    rects: rect::Rects,
    sampled: sampled::Sampled,
}

impl Exec {
    const fn new(rules: queries::Proofs) -> Self {
        Self {
            counter: queries::Counter::new(rules),
            times: times::Times::new(),
            completion: completion::Completion::new(),
            rects: rect::Rects::new(),
            sampled: sampled::Sampled::new(),
        }
    }

    #[cfg(test)]
    const fn with_slots(rules: queries::Proofs, slots: usize) -> Self {
        Self {
            counter: queries::Counter::new(rules),
            times: times::Times::with_slots(slots),
            completion: completion::Completion::new(),
            rects: rect::Rects::new(),
            sampled: sampled::Sampled::new(),
        }
    }
}

static EXEC: Exec = Exec::new(queries::Proofs::RULE_L6);
static HOST: OnceLock<PnVkbExecHost> = OnceLock::new();
static DEVICE: OnceLock<Device> = OnceLock::new();

pub(crate) fn host() -> Option<&'static PnVkbExecHost> {
    HOST.get()
}

fn device() -> Option<&'static Device> {
    DEVICE.get()
}

/// The device and its `vkGetDeviceProcAddr`.
pub(crate) fn proc_addr() -> Option<(*mut c_void, PnVkbFn)> {
    device().map(|d| (d.d.device, d.d.proc_addr))
}

impl PnVkbExecHost {
    pub(crate) fn cfg(&self) -> Option<&PnEngineConfig> {
        // SAFETY: null or the process's configuration.
        unsafe { (self.cfg)().as_ref() }
    }

    fn live(&self) -> Option<&PnLiveControls> {
        // SAFETY: null or the process's controls, which are atomics.
        unsafe { (self.live)().as_ref() }
    }

    #[cold]
    fn log(&self, line: String) {
        if let Ok(line) = CString::new(line) {
            // SAFETY: a NUL-terminated text that outlives the call.
            unsafe { (self.log)(line.as_ptr()) }
        }
    }

    #[cold]
    fn red(&self, line: String) {
        if let Ok(line) = CString::new(line) {
            // SAFETY: as above.
            unsafe { (self.red)(line.as_ptr()) }
        }
    }

    /// [`Self::red`] once a `said`, or as often as `DM_VK_RED_REPEAT` asks.
    #[cold]
    fn red_once(&self, said: &AtomicI32, line: impl FnOnce() -> String) {
        // SAFETY: a plain query.
        if said.fetch_add(1, Relaxed) < unsafe { (self.red_repeat)() } {
            self.red(line());
        }
    }

    fn store(&self, addr: u64, words: &[u64]) {
        // SAFETY: a report's place in the game's memory, as the game recorded it.
        unsafe { (self.store)(addr, words.as_ptr().cast(), size_of_val(words)) }
    }

    /// A timestamp report: the time, or 0 for its counter where the game's conditions read it (as the GPU writes it).
    fn store_report(&self, addr: u64, ticks: u64) {
        let counter = if (self.zero_counters)() { 0 } else { ticks };
        self.store(addr, &[counter, ticks]);
    }
}

/// Hands over the replay's callbacks. The first call counts.
///
/// # Safety
///
/// `h` points to them, and they stay callable from any thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_exec_host(h: *const PnVkbExecHost) {
    // SAFETY: as documented.
    if let Some(h) = unsafe { h.as_ref() } {
        let _ = HOST.set(*h);
    }
}

/// Hands over the device, before the first submission that has one. The first call counts.
///
/// # Safety
///
/// `d` points to what its type says; the functions are the Vulkan ones they are named after.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_exec_device(d: *const PnVkbExecDevice) {
    // SAFETY: as documented.
    if let Some(d) = unsafe { d.as_ref() } {
        // SAFETY: as documented.
        let _ = DEVICE.set(unsafe { Device::new(d) });
    }
}
