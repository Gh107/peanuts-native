// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Guest memory's Vulkan objects. What to make and what is kept of it `rt-memory` decides; here it is made, recorded and given
//! back: a placed segment's buffer, memory and maps ([`segment`], [`alias`]), the copies of guest memory for a GPU that cannot have it
//! placed ([`shadow`]) and the windows over virtual pools ([`windows`]). When
//! a segment comes and goes, and what its pages hold meanwhile, is still in `vka_mem.c`.
//!
//! # Placement and lookup
//!
//! A guest pool stays anonymous until the GPU needs it. Placing the entire heap at once can commit
//! gigabytes of driver memory. Instead, gpb_pool_need shares overlapping segments by reference and
//! splits large pools at maxMemoryAllocationSize. Each lookup ends at the first hole or segment end.
//! A cached uniform range must fit inside this same boundary and one virtual mapping.
//! Each segment has one VkDeviceMemory, a VkBuffer and its device address. On Adreno 840
//! the placed pool uses coherent, cached, host-visible device-local memory. A placement
//! uses VK_EXT_map_memory_placed to preserve the guest address and the bytes at that address.
//!
//! To place a segment, protect the source against writes, copy its bytes into the driver's mapping,
//! then replace the guest range in one placed map. To give it back, copy nonzero pages to a fresh
//! anonymous mapping and move it into place with mremap. Writers wait in the fault or pre-write hook.
//! g_pl serializes placement and removal. Take g_rw only for table edits and reads, never for the
//! allocation, copy or prefault. A reader cannot use a pool before gpb_pool_need returns.

#[cfg(unix)]
mod alias;
/// Memory with a file needs Unix. No replay runs elsewhere, but the crate and its tests build there: no memory has a file.
#[cfg(not(unix))]
mod alias {
    use super::segment::Device;
    use std::ffi::c_int;

    pub(super) fn take_file(_memory: u64) -> c_int {
        -1
    }

    pub(super) fn close(_fd: c_int) {}

    impl Device<'_> {
        pub(super) fn age_blocks(&self, _all: bool) -> bool {
            false
        }
        pub(super) fn end_piece(&self, _buffer: u64, _keep: bool) -> bool {
            false
        }
    }
}
mod gident;
#[cfg(unix)]
mod placed_probe;
pub(crate) mod segment;
#[cfg(unix)]
mod shadow;
mod ubo_slots;
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) mod vk;
mod windows;

#[cfg(unix)]
pub use alias::*;
pub use gident::*;
#[cfg(unix)]
pub use placed_probe::*;
pub use segment::*;
#[cfg(unix)]
pub use shadow::*;
pub use windows::*;

/// Returns whether GPU-retired pool unplace/give-back should run asynchronously on the
/// give-back thread, delegating to `rt-memory` with `DM_VK_UNPLACE_ASYNC` read via
/// `rt_config::env_store`.
pub fn unplace_async_enabled(giveback_async: i32, hal_default: bool) -> bool {
    let unplace_env = rt_memory::seg_linger::unplace_async_from_env().then_some("1");
    rt_memory::seg_linger::resolve_giveback_async(giveback_async, hal_default, unplace_env)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_config::env_store::pn_rt_env_set_override;
    use std::ffi::CString;
    use std::ptr::null;

    #[test]
    fn unplace_async_respects_giveback_override_via_env_store() {
        let key = CString::new("DM_VK_UNPLACE_ASYNC").unwrap();
        let zero = CString::new("0").unwrap();
        let one = CString::new("1").unwrap();
        // SAFETY: valid NUL-terminated CStrings.
        unsafe {
            // Unset: falls back to HAL default when giveback_async is auto (-1).
            pn_rt_env_set_override(key.as_ptr(), null());
            assert!(!unplace_async_enabled(-1, false));
            assert!(unplace_async_enabled(-1, true));
            assert!(unplace_async_enabled(1, false));
            assert!(!unplace_async_enabled(0, true));

            // DM_VK_UNPLACE_ASYNC=1 enables async on auto (-1), but explicit GIVEBACK_ASYNC=0 wins.
            pn_rt_env_set_override(key.as_ptr(), one.as_ptr());
            assert!(unplace_async_enabled(-1, false));
            assert!(unplace_async_enabled(-1, true));
            assert!(!unplace_async_enabled(0, false));
            assert!(!unplace_async_enabled(0, true));

            // DM_VK_UNPLACE_ASYNC=0 leaves auto (-1) at HAL default.
            pn_rt_env_set_override(key.as_ptr(), zero.as_ptr());
            assert!(!unplace_async_enabled(-1, false));
            assert!(unplace_async_enabled(-1, true));
            assert!(unplace_async_enabled(1, false));
            assert!(!unplace_async_enabled(0, true));

            pn_rt_env_set_override(key.as_ptr(), null());
        }
    }
}

use crate::texture::{PnVkbTexHost, replay};
use rt_memory::pool_policy::PnRamTier;
use rt_memory::strategy::PnMemChoice;
use std::ffi::{CString, c_char, c_int, c_void};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
use vk::{Handle, Vk};

/// The part of a placed segment an address lies in.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbPlaced {
    /// `VkDeviceMemory`, and the `VkBuffer` bound to it at 0.
    pub memory: u64,
    pub buffer: u64,
    /// The address's offset in both, and where the part ends in them.
    pub offset: u64,
    pub end: u64,
    /// The GPU has a copy of the memory (`DM_VK_SHADOW`), which has to be told of reads.
    pub shadow: bool,
}

/// What this module asks `vka_mem.c` for, beside the replay's own callbacks ([`PnVkbTexHost`]). No callback may be null.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbMemHost {
    /// The segments' generation and the virtual pools': what was looked up holds while both stand.
    pub generations: unsafe extern "C" fn(segments: *mut u64, pools: *mut u64),
    /// Where `addr` is placed; false: nowhere.
    pub placed: unsafe extern "C" fn(addr: u64, out: *mut PnVkbPlaced) -> bool,
    /// Whether the range lies in one segment.
    pub in_one: unsafe extern "C" fn(addr: u64, len: u64) -> bool,
    /// How many of the bytes from `addr` on a virtual pool maps in one run, and where in physical memory; 0: none.
    pub pool_run: unsafe extern "C" fn(addr: u64, len: u64, physical: *mut u64) -> u64,
    /// The GPU is given these addresses: what is not placed yet is.
    pub need: unsafe extern "C" fn(addr: *const c_void, len: u64, why: *const c_char),
    /// The GPU reads these bytes of a segment with a copy.
    pub reads: unsafe extern "C" fn(addr: u64, len: u64),
    /// `vks_buf_bind`: a bind of a sparse buffer is queued; memory 0 = none.
    pub sparse_bind:
        unsafe extern "C" fn(buffer: u64, at: u64, len: u64, memory: u64, offset: u64) -> c_int,
    /// Sparse buffers can take the guest's memory.
    pub sparse_ok: unsafe extern "C" fn() -> bool,
    /// The upload batch to record into, null = there is none now; then its end.
    pub batch_begin: unsafe extern "C" fn() -> *mut c_void,
    pub batch_end: unsafe extern "C" fn(),
    pub hung: unsafe extern "C" fn() -> c_int,
    pub on_replay_thread: unsafe extern "C" fn() -> bool,
    pub strategy: unsafe extern "C" fn() -> PnMemChoice,
    pub ram_tier: unsafe extern "C" fn() -> PnRamTier,
    /// The memory type of placed memory, `UINT32_MAX` = none.
    pub guest_type: unsafe extern "C" fn() -> u32,
}

/// The device as this module uses it.
#[derive(Clone, Copy)]
struct Gpu {
    mem: &'static PnVkbMemHost,
    host: &'static PnVkbTexHost,
    device: Handle,
    vk: &'static Vk,
}

impl Gpu {
    /// None before the replay has handed over its device.
    fn new(mem: &'static PnVkbMemHost) -> Option<Self> {
        static VK: OnceLock<Option<Vk>> = OnceLock::new();
        let (host, dev) = replay()?;
        // SAFETY: the replay's table holds the functions it names.
        let vk = VK.get_or_init(|| unsafe { Vk::load(&dev.fns) }).as_ref()?;
        Some(Self {
            mem,
            host,
            device: dev.device,
            vk,
        })
    }

    fn log(&self, line: String) {
        if let Ok(line) = CString::new(line) {
            // SAFETY: a text that ends in zero and outlives the call.
            unsafe { (self.host.log)(line.as_ptr()) }
        }
    }

    fn red(&self, line: String) {
        if let Ok(line) = CString::new(line) {
            // SAFETY: as `log`.
            unsafe { (self.host.red)(line.as_ptr()) }
        }
    }

    /// Once, or as often as `DM_VK_RED_REPEAT` asks.
    fn red_once(&self, said: &AtomicI32, line: impl FnOnce() -> String) {
        // SAFETY: a plain query.
        if said.fetch_add(1, Relaxed) < unsafe { (self.host.red_repeat)() } {
            self.red(line());
        }
    }

    /// Everything before done and seen by everything after.
    fn barrier(&self, cmd: Handle, line: u32) {
        // SAFETY: a command buffer being recorded.
        unsafe { (self.host.barrier)(cmd, c"windows.rs".as_ptr(), line as c_int) }
    }
}
