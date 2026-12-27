// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Temporary `VkDevice` compilation for boot-hold compute pipelines (`DM_VK_HOLD_COMPUTE_DEVICE`).
//!
//! Turnip keeps shader private memory at a `VkDevice`'s high-water mark for the lifetime of the device. Compiling
//! boot-hold compute pipelines on a short-lived second `VkDevice`, exporting its `VkPipelineCache`, destroying the
//! temporary device, and merging the exported cache bytes into the main cache returns that high-water mark to the OS.
//!
//! If any step fails (device creation, function lookup, cache export, header validation, or merge), the caller falls
//! back cleanly to compiling on the main device.

use super::cache;
use super::driver::log;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

const CACHE_INFO_TYPE: u32 = 17; // VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO

/// Host hooks needed to spin up and tear down a temporary compute-compile device.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbTempDevHost {
    /// Callback provided by `vka_dev.c` to create a temporary `VkDevice` matching the game device recipe.
    pub create_device: Option<unsafe extern "C" fn(out_dev: *mut *mut c_void) -> c_int>,
    /// `vkGetDeviceProcAddr`
    pub get_proc:
        Option<unsafe extern "C" fn(dev: *mut c_void, name: *const c_char) -> *mut c_void>,
    /// True when the active driver retains shader private memory per `VkDevice` (e.g. Mesa Turnip).
    pub default_on: bool,
}

type GetDeviceProcAddr = unsafe extern "C" fn(dev: *mut c_void, name: *const c_char) -> *mut c_void;

type DestroyDevice = unsafe extern "C" fn(*mut c_void, *const c_void);
type CreatePipelineCache =
    unsafe extern "C" fn(*mut c_void, *const CacheInfo, *const c_void, *mut u64) -> c_int;
type GetPipelineCacheData =
    unsafe extern "C" fn(*mut c_void, u64, *mut usize, *mut c_void) -> c_int;
type DestroyPipelineCache = unsafe extern "C" fn(*mut c_void, u64, *const c_void);

#[repr(C)]
struct CacheInfo {
    s_type: u32,
    next: *const c_void,
    flags: u32,
    size: usize,
    data: *const c_void,
}

// SAFETY: function pointers for the lifetime of the process.
unsafe impl Send for PnVkbTempDevHost {}
// SAFETY: as above.
unsafe impl Sync for PnVkbTempDevHost {}

static HOST: OnceLock<PnVkbTempDevHost> = OnceLock::new();
static FAILED: AtomicBool = AtomicBool::new(false);

/// Registers the temporary-device factory from `vka_dev.c`.
///
/// # Safety
/// `host` must be readable and contain valid process-lifetime function pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_temp_device_init(host: *const PnVkbTempDevHost) {
    if let Some(h) = unsafe { host.as_ref() } {
        let _ = HOST.set(*h);
    }
}

/// Evaluates whether the temporary boot-hold compute device path should be used.
pub fn should_use(switch_override: i32, default_on: bool, available: bool) -> bool {
    if !available {
        return false;
    }
    match switch_override {
        0 => false,
        1 => true,
        _ => default_on,
    }
}

/// Whether the temporary device is currently enabled for this run.
pub fn enabled(switch_override: i32) -> bool {
    if FAILED.load(Relaxed) {
        return false;
    }
    let Some(h) = HOST.get() else {
        return false;
    };
    let available = h.create_device.is_some() && h.get_proc.is_some();
    should_use(switch_override, h.default_on, available)
}

/// Live temporary `VkDevice` + empty `VkPipelineCache` for compiling boot-hold compute pipelines.
pub struct TempDevice {
    pub device: *mut c_void,
    pub cache: u64,
    get_proc: GetDeviceProcAddr,
    destroy_device: DestroyDevice,
    get_cache_data: GetPipelineCacheData,
    destroy_cache: DestroyPipelineCache,
}

// SAFETY: Vulkan device and cache handles may be used across threads with external synchronization on mutable ops.
unsafe impl Send for TempDevice {}

unsafe fn load_fn<T>(get_proc: GetDeviceProcAddr, dev: *mut c_void, name: &CStr) -> Option<T> {
    // SAFETY: `get_proc` follows Vulkan's `vkGetDeviceProcAddr` contract.
    let p = unsafe { get_proc(dev, name.as_ptr()) };
    if p.is_null() {
        return None;
    }
    // SAFETY: caller supplies matching `PFN_vk*` signature.
    Some(unsafe { std::mem::transmute_copy(&p) })
}

impl TempDevice {
    /// Creates a temporary `VkDevice` and an empty `VkPipelineCache`.
    pub fn open() -> Result<Self, String> {
        let host = HOST.get().ok_or("temp device host not initialized")?;
        let create_device = host.create_device.ok_or("no temp device creator")?;
        let get_proc = host.get_proc.ok_or("no vkGetDeviceProcAddr")?;

        let mut dev: *mut c_void = null_mut();
        // SAFETY: host callback creates a fresh `VkDevice` or returns a Vulkan error.
        let r = unsafe { create_device(&mut dev) };
        if r != 0 || dev.is_null() {
            return Err(format!("vkCreateDevice failed ({r})"));
        }

        // SAFETY: `dev` is a valid live `VkDevice`.
        let destroy_device: DestroyDevice =
            match unsafe { load_fn(get_proc, dev, c"vkDestroyDevice") } {
                Some(f) => f,
                None => {
                    log("hold compute: temp device missing vkDestroyDevice");
                    return Err("missing vkDestroyDevice".into());
                }
            };
        let create_cache: Option<CreatePipelineCache> =
            unsafe { load_fn(get_proc, dev, c"vkCreatePipelineCache") };
        let get_cache_data: Option<GetPipelineCacheData> =
            unsafe { load_fn(get_proc, dev, c"vkGetPipelineCacheData") };
        let destroy_cache: Option<DestroyPipelineCache> =
            unsafe { load_fn(get_proc, dev, c"vkDestroyPipelineCache") };

        let (Some(create_cache), Some(get_cache_data), Some(destroy_cache)) =
            (create_cache, get_cache_data, destroy_cache)
        else {
            unsafe { destroy_device(dev, null()) };
            return Err("missing pipeline cache entry points".into());
        };

        let ci = CacheInfo {
            s_type: CACHE_INFO_TYPE,
            next: null(),
            flags: 0,
            size: 0,
            data: null(),
        };
        let mut cache = 0u64;
        // SAFETY: valid device and create info.
        let r = unsafe { create_cache(dev, &ci, null(), &mut cache) };
        if r != 0 || cache == 0 {
            unsafe { destroy_device(dev, null()) };
            return Err(format!("vkCreatePipelineCache failed ({r})"));
        }

        Ok(Self {
            device: dev,
            cache,
            get_proc,
            destroy_device,
            get_cache_data,
            destroy_cache,
        })
    }

    /// Resolves a device function pointer on this temporary `VkDevice`.
    ///
    /// # Safety
    /// Caller must ensure `T` matches the Vulkan signature of `name`.
    pub unsafe fn proc_addr<T>(&self, name: &CStr) -> Option<T> {
        // SAFETY: valid live device.
        unsafe { load_fn(self.get_proc, self.device, name) }
    }

    /// Exports the cache blob from the temporary device before destroying it.
    pub fn export_cache(&self) -> Result<Vec<u8>, String> {
        let mut len = 0usize;
        // SAFETY: valid device and cache handle; querying size.
        let r = unsafe { (self.get_cache_data)(self.device, self.cache, &mut len, null_mut()) };
        if r != 0 || len <= 32 {
            return Err(format!(
                "vkGetPipelineCacheData size failed ({r}, {len} bytes)"
            ));
        }
        let mut data = Vec::<u8>::new();
        data.try_reserve_exact(len)
            .map_err(|_| format!("out of host memory exporting {len} bytes"))?;
        // SAFETY: `data` has capacity for `len` bytes.
        let r = unsafe {
            let mut written = len;
            let res = (self.get_cache_data)(
                self.device,
                self.cache,
                &mut written,
                data.as_mut_ptr().cast(),
            );
            if res == 0 {
                data.set_len(written.min(len));
            }
            res
        };
        if r != 0 {
            return Err(format!("vkGetPipelineCacheData copy failed ({r})"));
        }
        if !cache::is_ours(&data) {
            return Err("exported pipeline cache header does not match main device".into());
        }
        Ok(data)
    }

    /// Destroys the temporary cache and device, then merges the exported bytes into the main pipeline cache.
    pub fn finish_and_merge(self, export: bool) -> bool {
        let exported = if export {
            self.export_cache()
        } else {
            Ok(Vec::new())
        };
        drop(self);
        let data = match exported {
            Ok(d) => d,
            Err(why) => {
                FAILED.store(true, Relaxed);
                log(&format!("hold compute: temp device export failed ({why})"));
                return false;
            }
        };
        if data.is_empty() {
            return true;
        }
        let Some(src) = cache::Owned::new(&data) else {
            FAILED.store(true, Relaxed);
            log("hold compute: failed to import exported cache on main device");
            return false;
        };
        let ok = cache::merge_into_main(&src);
        if ok {
            log(&format!(
                "hold compute: merged {:.1} MiB cache from temporary device into main cache",
                data.len() as f64 / 1_048_576.0
            ));
        } else {
            FAILED.store(true, Relaxed);
            log("hold compute: failed to merge temporary device cache into main cache");
        }
        ok
    }
}

impl Drop for TempDevice {
    fn drop(&mut self) {
        // SAFETY: owned temporary handles, destroyed in Vulkan order (cache then device).
        unsafe {
            if self.cache != 0 {
                (self.destroy_cache)(self.device, self.cache, null());
                self.cache = 0;
            }
            if !self.device.is_null() {
                (self.destroy_device)(self.device, null());
                self.device = null_mut();
            }
        }
    }
}

/// Computes target shared mesh arena size (in 32-bit words) given the last requested size, current size,
/// configured cap (MiB), and device `maxStorageBufferRange / 4`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_memu_arena_want(
    asked: u32,
    cur: u32,
    cfg_mb: u32,
    max_range_words: u32,
) -> u32 {
    const START_WORDS: u32 = 4 << 20; // 16 MiB initial size
    const DEFAULT_CAP_MB: u32 = 128;
    let cap_mb = cfg_mb.clamp(1, DEFAULT_CAP_MB);
    let mut maxw = cap_mb << 18;
    if max_range_words != 0 && maxw > max_range_words {
        maxw = max_range_words;
    }
    let mut want = if cur != 0 { cur } else { START_WORDS };
    if want > maxw {
        want = maxw;
    }
    if asked > cur && cur < maxw {
        let mut w = u64::from(want);
        while w < u64::from(asked) && w < u64::from(maxw) {
            w = w.saturating_mul(2);
        }
        want = w.min(u64::from(maxw)) as u32;
    } else if asked > maxw {
        static CAP_SAID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if CAP_SAID.fetch_add(1, Relaxed) < 4 {
            log(&format!(
                "mesh draws through compute: asked {:.1} MiB > cap {} MiB",
                asked as f64 / 262_144.0,
                maxw >> 18
            ));
        }
    }
    want
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memu_arena_want_starts_at_16m_grows_doubling_and_caps_at_128m() {
        assert_eq!(pn_vkb_memu_arena_want(0, 0, 256, 0), 4 << 20);
        assert_eq!(pn_vkb_memu_arena_want(10 << 20, 4 << 20, 256, 0), 16 << 20);
        assert_eq!(pn_vkb_memu_arena_want(80 << 20, 16 << 20, 256, 0), 32 << 20);
        assert_eq!(pn_vkb_memu_arena_want(80 << 20, 32 << 20, 64, 0), 16 << 20);
        assert_eq!(pn_vkb_memu_arena_want(0, 4 << 20, 128, 2 << 20), 2 << 20);
    }

    #[test]
    fn should_use_respects_override_and_availability() {
        assert!(!should_use(1, true, false));
        assert!(!should_use(0, true, true));
        assert!(should_use(1, false, true));
        assert!(should_use(-1, true, true));
        assert!(!should_use(-1, false, true));
    }
}
