// SPDX-License-Identifier: GPL-3.0-only
//! The takeover of `nn::mem::StandardAllocator::Allocate(size)`.
//!
//! Found on 13 Sentinels 1.10 (main 4b632573…), whose malloc (main+0x310550) it is. The storage of a GPU memory pool comes from
//! malloc rounded only to 4 KB (main+0x3073b8); three ring heaps are cut out of it at 64 KB alignment relative to the GPU address
//! (main+0x30c118), and the pool is exactly their sum (main+0x307adc). With up to 60 KB lost at the start the third one (16 MB,
//! the main thread's allocations while a command buffer is recorded) did not fit and kept base 0, and the first allocation
//! while recording wrote through a null pointer (main+0x2fa9a0, the prologue's first battle).
//! Unicorn Overlord 1.05 (main c841ffe2…), the same engine: operator new (main+0x5a55d4) takes the calling thread's ring heap (bump
//! allocator main+0x5b8504) and one kept base 0. The first allocation from it returned 0, which the null check skipped, the next
//! 0x200, and its constructor (main+0x5a3224) wrote to 0x268.
//!
//! It was the profile key `alloc_big_align` of those games and is now every game's default, so storage from the SDK's allocator
//! gets the alignment its GPU address has on hardware whatever engine cuts it.

use super::{PnSaResult, STATS, mode, pn_mem_sa_align_for, resolve_profile_mode};
use rt_config::log::log;
use std::ffi::{CStr, c_char, c_void};
use std::mem::transmute;
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

unsafe extern "C" {
    // loader.c, and rt-horizon host_os/module.rs; a module_t stays C's
    fn module_sym(module: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dm_module_base(name: *const c_char, size: *mut u64) -> *mut u8;
}

/// `hle_force_ent` of `hle.h`.
#[repr(C)]
struct ForceEntry {
    name: *const c_char,
    function: *const c_void,
    why: *const c_char,
}

// SAFETY: literals and a function, never written.
unsafe impl Sync for ForceEntry {}

const ALLOCATE: &CStr = c"_ZN2nn3mem17StandardAllocator8AllocateEm";

// The loader reads the section as an array (plat.h plat_table), next to the entries of the C files.
#[used]
#[cfg_attr(target_vendor = "apple", unsafe(link_section = "__DATA,swforce"))]
#[cfg_attr(not(target_vendor = "apple"), unsafe(link_section = "swforce"))]
static TAKEOVER: ForceEntry = ForceEntry {
    name: ALLOCATE.as_ptr(),
    function: allocate as *const c_void,
    why: c"blocks of 64 KB and more 64 KB aligned for every game (a memory pool's GPU address on hardware, rt-memory sa_align.rs; DM_ALLOC_BIG_ALIGN=0 off), smaller ones passed straight to the SDK".as_ptr(),
};

static PROFILE_MODE: AtomicU32 = AtomicU32::new(0);

/// Called before the modules are loaded, with the profile's `alloc_big_align` mode (`0` unset -> default on, `1` on, `2` off).
///
/// C has to call something of this file: that takes it out of the archive, and the entry above with it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_sa_init(profile_mode: u32) {
    PROFILE_MODE.store(profile_mode, SeqCst);
}

type Allocate = unsafe extern "C" fn(*mut c_void, usize) -> *mut c_void;
type AllocateAligned = unsafe extern "C" fn(*mut c_void, usize, usize) -> *mut c_void;
type Size = unsafe extern "C" fn(*const c_void) -> usize;

/// The SDK's own functions.
struct Sdk {
    allocate: Allocate,
    allocate_aligned: AllocateAligned,
    /// `GetTotalFreeSize` and `GetAllocatableSize`, for the log line only (an SDK may lack them).
    free: Option<Size>,
    largest: Option<Size>,
    on: bool,
}

impl Sdk {
    fn find() -> Self {
        // SAFETY: C strings, and a module of the loader's (null when there is none).
        let sdk = unsafe {
            let base = dm_module_base(c"sdk".as_ptr(), null_mut());
            if base.is_null() {
                null_mut()
            } else {
                crate::module_of(base.cast())
            }
        };
        let find = |name: &CStr| match sdk.is_null() {
            true => null_mut(),
            // SAFETY: as above.
            false => unsafe { module_sym(sdk, name.as_ptr()) },
        };
        // SAFETY: null or the SDK's function of that mangled name.
        let (allocate, allocate_aligned) = unsafe {
            (
                transmute::<*mut c_void, Option<Allocate>>(find(ALLOCATE)),
                transmute::<*mut c_void, Option<AllocateAligned>>(find(
                    c"_ZN2nn3mem17StandardAllocator8AllocateEmm",
                )),
            )
        };
        let (Some(allocate), Some(allocate_aligned)) = (allocate, allocate_aligned) else {
            log(format_args!(
                "FATAL StandardAllocator::Allocate not found in the SDK"
            ));
            std::process::abort();
        };
        // SAFETY: as above.
        let (free, largest) = unsafe {
            (
                transmute::<*mut c_void, Option<Size>>(find(
                    c"_ZNK2nn3mem17StandardAllocator16GetTotalFreeSizeEv",
                )),
                transmute::<*mut c_void, Option<Size>>(find(
                    c"_ZNK2nn3mem17StandardAllocator18GetAllocatableSizeEv",
                )),
            )
        };
        let env = rt_config::env_store::alloc_big_align();
        let raw_mode = PROFILE_MODE.load(SeqCst);
        let profile_mode = match env {
            Some(v) if !v.is_empty() => raw_mode,
            _ => {
                let pp = rt_config::env_store::profile_path()
                    .and_then(|s| s.to_str().ok())
                    .filter(|s| !s.is_empty())
                    .map(std::path::Path::new);
                resolve_profile_mode(raw_mode, pp)
            }
        };
        let (on, why) = mode(env.map(CStr::to_bytes), profile_mode);
        log(format_args!(
            "StandardAllocator::Allocate: allocations ≥ 64 KB {} ({}; a memory pool's GPU address on hardware, see rt-memory sa_align.rs)",
            if on {
                "are 64 KB aligned"
            } else {
                "keep the SDK's alignment"
            },
            why.to_string_lossy(),
        ));
        Self {
            allocate,
            allocate_aligned,
            free,
            largest,
            on,
        }
    }
}

unsafe extern "C" fn allocate(heap: *mut c_void, size: usize) -> *mut c_void {
    static SDK: OnceLock<Sdk> = OnceLock::new();
    let sdk = SDK.get_or_init(Sdk::find);
    let align = pn_mem_sa_align_for(size, sdk.on);
    if align == 0 {
        // SAFETY: the guest's call as it came.
        return unsafe { (sdk.allocate)(heap, size) };
    }
    // SAFETY: the guest's call with an alignment; refused, it is asked again as it came.
    let (block, result) = unsafe {
        match (sdk.allocate_aligned)(heap, size, align) {
            block if !block.is_null() => (block, PnSaResult::Aligned),
            _ => match (sdk.allocate)(heap, size) {
                block if !block.is_null() => (block, PnSaResult::Fallback),
                block => (block, PnSaResult::Refused),
            },
        }
    };
    if STATS.note(size, result) {
        let c = STATS.counts();
        let mib = |bytes: f64| bytes / 1048576.0;
        // SAFETY: the SDK's functions, on the guest's heap. They may ask the kernel, so they run before the line is written (#2314).
        let room = |f: Option<Size>| f.map_or(-1.0, |f| mib(unsafe { f(heap) } as f64));
        let (red, how) = match result {
            PnSaResult::Aligned => ("", "64 KB aligned"),
            PnSaResult::Fallback => ("[RED] ", "refused 64 KB aligned, given unaligned:"),
            PnSaResult::Refused => ("[RED] ", "refused:"),
        };
        log(format_args!(
            "{red}StandardAllocator::Allocate: {how} {size:#x} at {block:p}; aligned so far {} ({:.1} MiB, {} a whole number of 4 KB pages), refused aligned {}, refused {}; at most {:.1} MiB left unused before them; heap free {:.1} MiB, largest block {:.1} MiB",
            c.n,
            mib(c.bytes as f64),
            c.pool_shape,
            c.fallback,
            c.refused,
            mib(c.unused_max as f64),
            room(sdk.free),
            room(sdk.largest),
        ));
    }
    block
}
