// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the replay does around the draws of a submission (`vka_exec.c`), part by part as it leaves C.
//!
//! [`queries`] counts samples for the game's reports, [`times`] keeps the GPU times of the submissions and of the reports
//! inside them, and [`completion`] is what the CPU does for a submission once the GPU has done it.

pub mod completion;
pub mod queries;
#[cfg(test)]
mod reference;
pub mod times;

use crate::diag::PnVkbEffect;
use crate::texture::PnVkbFn;
use rt_config::{PnEngineConfig, PnLiveControls};
use std::ffi::{CString, c_char, c_int, c_void};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// A dispatchable handle: `VkDevice`, `VkCommandBuffer`.
type Handle = *mut c_void;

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
    /// Copies back what the GPU wrote into shadowed pools by `fence`.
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
    /// Nanoseconds a timestamp tick; 0 = the queue has no timestamps.
    pub tick_ns: f64,
    /// `vkGetDeviceProcAddr`, and two commands as the replay's table has them (in order with the encoder's calls).
    pub proc_addr: PnVkbFn,
    pub begin_query: PnVkbFn,
    pub end_query: PnVkbFn,
}

macro_rules! functions {
    ($($(#[$doc:meta])* $field:ident: $name:literal = fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        /// The functions this part calls; a missing one says so where it is needed.
        #[derive(Clone, Copy)]
        struct Fns {
            $($(#[$doc])* $field: Option<unsafe extern "C" fn($($arg),*) $(-> $ret)?>,)*
        }

        impl Fns {
            /// # Safety
            ///
            /// `d` holds the device and its own `vkGetDeviceProcAddr`.
            unsafe fn load(d: &PnVkbExecDevice) -> Self {
                type Get = unsafe extern "C" fn(Handle, *const c_char) -> PnVkbFn;
                // SAFETY: as documented; `Option` of a function pointer keeps its layout.
                let get: Option<Get> = unsafe { std::mem::transmute(d.proc_addr) };
                Self {
                    $($field: get.and_then(|get| {
                        // SAFETY: as documented; the function has the type Vulkan gives this name.
                        unsafe { std::mem::transmute(get(d.device, $name.as_ptr())) }
                    }),)*
                }
            }
        }
    };
}

functions! {
    create_pool: c"vkCreateQueryPool" = fn(Handle, *const QueryPoolInfo, *const c_void, *mut u64) -> i32;
    /// Reset by the host.
    reset: c"vkResetQueryPool" = fn(Handle, u64, u32, u32);
    results: c"vkGetQueryPoolResults" = fn(Handle, u64, u32, u32, usize, *mut u64, u64, u32) -> i32;
    cmd_reset: c"vkCmdResetQueryPool" = fn(Handle, u64, u32, u32);
    cmd_time: c"vkCmdWriteTimestamp" = fn(Handle, u32, u64, u32);
}

/// `VkQueryPoolCreateInfo`.
#[repr(C)]
struct QueryPoolInfo {
    stype: i32,
    next: *const c_void,
    flags: u32,
    kind: i32,
    count: u32,
    statistics: u32,
}

impl QueryPoolInfo {
    const OCCLUSION: i32 = 0;
    const TIMESTAMP: i32 = 2;

    fn new(kind: i32, count: u32) -> Self {
        Self {
            stype: 11,
            next: std::ptr::null(),
            flags: 0,
            kind,
            count,
            statistics: 0,
        }
    }
}

const RESULT_64: u32 = 1;
const RESULT_AVAILABILITY: u32 = 4;
const STAGE_TOP: u32 = 1;
const STAGE_BOTTOM: u32 = 0x2000;

type BeginQuery = unsafe extern "C" fn(Handle, u64, u32, u32);
type EndQuery = unsafe extern "C" fn(Handle, u64, u32);

/// A device and its functions.
struct Device {
    d: PnVkbExecDevice,
    fns: Fns,
    begin_query: Option<BeginQuery>,
    end_query: Option<EndQuery>,
}

// SAFETY: a device and its functions may be used from any thread; what Vulkan wants serialized, the callers serialize.
unsafe impl Send for Device {}
// SAFETY: as above; nothing in it changes.
unsafe impl Sync for Device {}

impl Device {
    /// A pool of `count` queries, or the `VkResult`.
    fn pool(&self, kind: i32, count: u32) -> Result<u64, i32> {
        const FEATURE_NOT_PRESENT: i32 = -8;
        let create = self.fns.create_pool.ok_or(FEATURE_NOT_PRESENT)?;
        let mut pool = 0;
        // SAFETY: the device's own function and a complete description.
        match unsafe {
            create(
                self.d.device,
                &QueryPoolInfo::new(kind, count),
                std::ptr::null(),
                &mut pool,
            )
        } {
            0 => Ok(pool),
            r => Err(r),
        }
    }

    /// `N` words a query from `first` on into `out`, without waiting: the `VkResult`.
    fn results<const N: usize>(
        &self,
        pool: u64,
        first: u32,
        out: &mut [[u64; N]],
        flags: u32,
    ) -> i32 {
        let Some(get) = self.fns.results else {
            return -8;
        };
        let stride = size_of::<[u64; N]>();
        // SAFETY: `out` has room for as many queries as are asked for.
        unsafe {
            get(
                self.d.device,
                pool,
                first,
                out.len() as u32,
                size_of_val(out),
                out.as_mut_ptr().cast(),
                stride as u64,
                RESULT_64 | flags,
            )
        }
    }

    fn reset(&self, pool: u64, first: u32, count: u32) {
        if let Some(reset) = self.fns.reset {
            // SAFETY: queries of the pool that no command buffer in flight uses.
            unsafe { reset(self.d.device, pool, first, count) }
        }
    }
}

/// What this part keeps.
struct Exec {
    counter: queries::Counter,
    times: times::Times,
    completion: completion::Completion,
}

impl Exec {
    const fn new(rules: queries::Proofs) -> Self {
        Self {
            counter: queries::Counter::new(rules),
            times: times::Times::new(),
            completion: completion::Completion::new(),
        }
    }
}

static EXEC: Exec = Exec::new(queries::Proofs::RULE_L6);
static HOST: OnceLock<PnVkbExecHost> = OnceLock::new();
static DEVICE: OnceLock<Device> = OnceLock::new();

fn host() -> Option<&'static PnVkbExecHost> {
    HOST.get()
}

fn device() -> Option<&'static Device> {
    DEVICE.get()
}

impl PnVkbExecHost {
    fn cfg(&self) -> Option<&PnEngineConfig> {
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

impl Device {
    /// # Safety
    ///
    /// The functions are the Vulkan ones they are named after.
    unsafe fn new(d: &PnVkbExecDevice) -> Self {
        // SAFETY: as documented; `Option` of a function pointer keeps its layout.
        unsafe {
            Self {
                d: *d,
                fns: Fns::load(d),
                begin_query: std::mem::transmute::<PnVkbFn, Option<BeginQuery>>(d.begin_query),
                end_query: std::mem::transmute::<PnVkbFn, Option<EndQuery>>(d.end_query),
            }
        }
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
