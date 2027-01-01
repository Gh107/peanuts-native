// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the replay hands over once, when its device is ready: the facts the modules' words depend on, and the few
//! functions of its own the chain needs.

use super::library::Bind;
use crate::replay::c_words;
use rt_config::PnEngineConfig;
use rt_config::vulkan::PnShaderConfig;
use rt_gpu_hal::PnBackendDefaults;
use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// `ZSTD_decompress`.
/// cbindgen:ignore
pub type Decode = unsafe extern "C" fn(*mut c_void, usize, *const c_void, usize) -> usize;

/// The device, the switches and the profile, read once, and the replay's functions. The words go out as `malloc` memory.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnModuleHost {
    /// Lanes of a subgroup, the range the device may vary them in, and `VkShaderStageFlags` with subgroup operations and
    /// of the stages a pipeline may pin the size in.
    pub subgroup_size: u32,
    pub subgroup_min: u32,
    pub subgroup_max: u32,
    pub subgroup_stages: u32,
    pub subgroup_req_stages: u32,
    /// `VkSubgroupFeatureFlags` reported in `VkPhysicalDeviceVulkan11Properties::subgroupSupportedOperations` (0: unknown).
    pub subgroup_ops: u32,
    /// `maxComputeSharedMemorySize`
    pub shared_memory: u32,
    pub geometry: bool,
    pub tessellation: bool,
    /// Task and mesh shaders, and whether mesh draws go through compute instead.
    pub task: bool,
    pub mesh: bool,
    pub mesh_compute: bool,
    /// Invocations of a compute, a task and a mesh workgroup.
    pub compute_invocations: u32,
    pub task_invocations: u32,
    pub mesh_invocations: u32,
    /// `PN_QUIRK_MALI_TEXEL_ATOMIC_WRAP`
    pub texel_atomics: bool,
    /// The startup configuration (null: every switch at its default) and the driver's defaults.
    pub cfg: *const PnEngineConfig,
    pub defaults: *const PnBackendDefaults,
    /// The profile's `subgroup_one_lane` keys.
    pub one_lane: *const u64,
    pub one_lane_count: u32,
    /// The profile's `centroid_input` rows, key and location, and their words.
    pub centroid: *const u64,
    pub centroid_count: u32,
    /// The zstd decompressor.
    pub decode: Option<unsafe extern "C" fn(*mut c_void, usize, *const c_void, usize) -> usize>,
    /// The length of the texture pool's table, made first if it is not there yet (0: none), and in `reads` whether a
    /// module's pool reads are reported.
    pub pool: Option<unsafe extern "C" fn(reads: *mut bool) -> u32>,
    /// A handle table's record made its sampler's (`pn_pso_vka_tabpool_record`).
    pub table_record: Option<unsafe extern "C" fn(record: *mut c_void)>,
    /// Per-primitive inputs of a pixel shader made flat (`pn_pso_memu_fs_flat`), null: as it is, or refused with `err`.
    pub flat_inputs:
        Option<unsafe extern "C" fn(*const u32, usize, *mut usize, *mut c_char, usize) -> *mut u32>,
    /// The capture a transform feedback variant's words get (`vka_tf_words`), null for every other key.
    pub capture: Option<unsafe extern "C" fn(u64, *const u32, usize, *mut usize) -> *mut u32>,
    /// One log line, and one about something the replay cannot do as the game asks.
    pub log: Option<unsafe extern "C" fn(line: *const c_char)>,
    pub red: Option<unsafe extern "C" fn(line: *const c_char)>,
}

unsafe extern "C" {
    fn free(p: *mut c_void);
}

/// [`PnModuleHost`] with what it points to read.
pub struct Host {
    pub c: PnModuleHost,
    pub cfg: PnShaderConfig,
    pub defaults: PnBackendDefaults,
    pub one_lane: Vec<u64>,
    pub centroid: Vec<u64>,
    /// `DM_VK_FADD_REDUCE` (pure Rust, zero ABI churn on `PnModuleHost` / `PnEngineConfig`).
    pub fadd_reduce: bool,
    /// `DM_VK_RAWLOAD` (pure Rust, zero ABI churn on `PnModuleHost` / `PnEngineConfig`).
    pub rawload: u32,
    /// `DM_VK_RAWLOAD_ONE` (strips redundant pool-table body from two-body VS under mode 2).
    pub rawload_one: bool,
    /// `DM_VK_RAWLOAD_RUNS` (direct windowed rewrite for `cache_raw_loads` run helpers under mode 2).
    pub rawload_runs: bool,
    /// `DM_VK_UBO_ROWS` (opt-in, default off: hoist repeated scalar UBO array row loads to `v4float`).
    pub ubo_rows: bool,
    /// `DM_VK_RAWLOAD_BASE` (opt-in, default off: hoist one range check per constant-offset base group).
    pub rawload_base: bool,
}

// SAFETY: the pointers of `c` are read in `new` and never again; its functions may be called from any thread.
unsafe impl Send for Host {}
// SAFETY: as above.
unsafe impl Sync for Host {}

impl Host {
    /// # Safety
    /// The pointers are null (not `defaults`) or point to what they say; the functions are the ones described.
    pub unsafe fn new(c: &PnModuleHost) -> Self {
        let list = |p: *const u64, n: u32| {
            if p.is_null() || n == 0 {
                Vec::new()
            } else {
                // SAFETY: `n` keys per contract.
                unsafe { std::slice::from_raw_parts(p, n as usize) }.to_vec()
            }
        };
        Self {
            c: *c,
            // SAFETY: null or readable per contract.
            cfg: unsafe { c.cfg.as_ref() }.map_or_else(PnShaderConfig::default, |c| c.shader),
            // SAFETY: readable per contract.
            defaults: unsafe { *c.defaults },
            one_lane: list(c.one_lane, c.one_lane_count),
            centroid: list(c.centroid, c.centroid_count),
            fadd_reduce: rt_config::pn_rt_config_fadd_reduce_env(),
            rawload: rt_config::pn_rt_config_rawload_env(),
            rawload_one: rt_config::rawload_one_env(),
            rawload_runs: rt_config::rawload_runs_env(),
            ubo_rows: rt_config::ubo_rows_env(),
            rawload_base: rt_config::rawload_base_env(),
        }
    }

    /// Whether identity guest memory (`DM_VK_GIDENT`) is currently active.
    pub fn gident_active(&self) -> bool {
        rt_config::pn_rt_config_gident_active()
    }

    /// Whether the 1-page identity probe passed and no `PlacedMap` fallback poisoned it.
    pub fn gident_all_identity(&self) -> bool {
        rt_config::gident_all_identity()
    }

    /// Verified guest VA window and zero page for `DM_VK_RAWLOAD=2`.
    pub fn rawload_window(&self) -> Option<rt_config::RawloadWindow> {
        rt_config::rawload_window()
    }

    pub fn log(&self, line: &str) {
        say(self.c.log, line);
    }

    pub fn red(&self, line: &str) {
        say(self.c.red, line);
    }

    /// The texture pool's length and whether its reads are reported.
    pub fn pool(&self) -> (u32, bool) {
        let mut reads = false;
        // SAFETY: the replay's function, a writable flag.
        let slots = self.c.pool.map_or(0, |f| unsafe { f(&mut reads) });
        (slots, reads)
    }

    pub fn table_record(&self, record: &mut Bind) {
        if let Some(f) = self.c.table_record {
            // SAFETY: the replay's function takes one binding record.
            unsafe { f(std::ptr::from_mut(record).cast()) };
        }
    }

    pub fn flat_inputs(&self, w: &[u32]) -> Result<Option<Vec<u32>>, String> {
        let Some(f) = self.c.flat_inputs else {
            return Ok(None);
        };
        let (mut n, mut why) = (0, [0 as c_char; 160]);
        // SAFETY: readable words, writable length and text.
        let out = unsafe { f(w.as_ptr(), w.len(), &mut n, why.as_mut_ptr(), why.len()) };
        if let Some(o) = taken(out, n) {
            return Ok(Some(o));
        }
        // SAFETY: terminated by the callee.
        let why = unsafe { CStr::from_ptr(why.as_ptr()) }.to_string_lossy();
        if why.is_empty() {
            Ok(None)
        } else {
            Err(why.into_owned())
        }
    }

    pub fn capture(&self, key: u64, w: &[u32]) -> Option<Vec<u32>> {
        let mut n = 0;
        // SAFETY: readable words, a writable length.
        let out = unsafe { self.c.capture?(key, w.as_ptr(), w.len(), &mut n) };
        taken(out, n)
    }

    /// Whether `DM_VK_FS_NAN_ZERO` requests finite-output sanitization for fragment shader `key`.
    pub fn fs_nan_zero_wanted(&self, key: u64) -> bool {
        match self.cfg.fs_nan_zero_mode {
            1 => true,
            2 => {
                let n = (self.cfg.fs_nan_zero_nkeys as usize).min(self.cfg.fs_nan_zero_keys.len());
                self.cfg.fs_nan_zero_keys[..n].contains(&key)
            }
            _ => false,
        }
    }
}

/// The words a function of the replay made, its memory given back.
fn taken(p: *mut u32, n: usize) -> Option<Vec<u32>> {
    if p.is_null() {
        return None;
    }
    // SAFETY: `n` words in `malloc` memory that is ours now.
    unsafe {
        let words = c_words(p, n).to_vec();
        free(p.cast());
        Some(words)
    }
}

fn say(f: Option<unsafe extern "C" fn(*const c_char)>, line: &str) {
    if let (Some(f), Ok(line)) = (f, CString::new(line)) {
        // SAFETY: a terminated line.
        unsafe { f(line.as_ptr()) };
    }
}

/// Lines said a few times only.
#[derive(Default)]
pub struct Few(AtomicU32);

impl Few {
    pub const fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    pub fn within(&self, most: u32) -> bool {
        self.0.fetch_add(1, Relaxed) < most
    }
}

/// `""` for one, `"s"` for more.
pub fn s(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// Counts said at the 1st, 2nd, 4th, 8th...
pub fn doubled(k: u64) -> bool {
    k & (k - 1) == 0
}
