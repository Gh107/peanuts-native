// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The tracker in the host: its switches, its hooks into the fault signal, the crash report and the host's own writes, and the
//! names of the game's code (`engine/gfx/nvn/nvn_dirty.h` declares what C calls). Only a host holds it, as it calls back into
//! the C one: the Android host, the desktop replay and the tests that bring those functions (the feature `c-dirty`).

use super::report::{fault_sites, pn_mem_dirty_explain};
use super::{
    PnMemDirtySetup, pn_mem_dirty_add, pn_mem_dirty_before_write, pn_mem_dirty_fault,
    pn_mem_dirty_start,
};
use rt_config::log::Hex;
use rt_config::nvn::dirty_pages;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::{Once, OnceLock};

/// The first fields of `module_t` (`dm.h`), a module of the game.
#[repr(C)]
struct Module {
    name: [c_char; 16],
    base: *const u8,
}

type FaultHook = extern "C" fn(at: *mut c_void, is_write: c_int, context: *mut c_void) -> c_int;

unsafe extern "C" {
    // crash.c
    safe fn dm_fault_hook_register(hook: FaultHook);
    safe fn dm_fault_explain_register(explain: extern "C" fn(at: *mut c_void));
    safe fn dm_guest_write_prep_register(prepare: extern "C" fn(at: *mut c_void, len: usize));
    /// `loader.c`: null for an address outside the game's modules. It only compares it.
    safe fn module_of(at: *const c_void) -> *mut c_void;
    /// `rt-vk-backend` memory/shadow/host.rs: `DM_DIRTY_CHUNK`, from the replay's live controls and the HAL.
    safe fn vka_dirty_chunk_skip() -> c_int;
}

/// `DM_DIRTY_FAULT_SITES`, once the first pool began.
static SITES_MS: OnceLock<i32> = OnceLock::new();

/// The module a code address of the game lies in, and the offset in it.
pub fn code_place(at: u64) -> Option<(String, u64)> {
    let module = module_of(std::ptr::without_provenance(at as usize));
    // SAFETY: null or a module of the loader's, which stays, with its name as a C string.
    let (name, base) = unsafe {
        let module = module.cast::<Module>().as_ref()?;
        (CStr::from_ptr(module.name.as_ptr()), module.base)
    };
    let offset = at.wrapping_sub(base.addr() as u64);
    Some((name.to_string_lossy().into_owned(), offset))
}

/// The instruction and the return address of an arm64 fault, from its `ucontext_t`; 0 on other machines.
fn registers(context: *mut c_void) -> (u64, u64) {
    #[cfg(all(
        target_arch = "aarch64",
        any(target_os = "android", target_os = "linux")
    ))]
    if !context.is_null() {
        // SAFETY: the context the kernel gave the signal handler.
        let registers = unsafe { &(*context.cast::<libc::ucontext_t>()).uc_mcontext };
        return (registers.pc, registers.regs[30]);
    }
    let _ = context;
    (0, 0)
}

/// In the fault signal: no lock, no allocation.
#[unsafe(no_mangle)]
extern "C" fn pn_mem_dirty_on_fault(
    at: *mut c_void,
    is_write: c_int,
    context: *mut c_void,
) -> c_int {
    if is_write == 0 {
        return 0;
    }
    let (pc, lr) = registers(context);
    pn_mem_dirty_fault(at, pc, lr).into()
}

/// A memory pool begins. The first one sets the tracker up.
#[unsafe(no_mangle)]
pub extern "C" fn nvn_dirty_add_range(mem: *const c_void, size: usize) {
    static START: Once = Once::new();
    START.call_once(|| {
        let switches = dirty_pages();
        let _ = SITES_MS.set(switches.fault_sites_ms);
        let setup = PnMemDirtySetup {
            block_kb: switches.block_kb as usize,
            block_at: switches.block_at,
            fault_run_kb: switches.fault_run_kb as usize,
            fault_sites: switches.fault_sites_ms != 0,
            skip_chunks: vka_dirty_chunk_skip,
        };
        // SAFETY: a setup.
        unsafe { pn_mem_dirty_start(&setup) };
        dm_fault_explain_register(pn_mem_dirty_explain);
        dm_fault_hook_register(pn_mem_dirty_on_fault);
        dm_guest_write_prep_register(pn_mem_dirty_before_write);
    });
    pn_mem_dirty_add(mem, size);
}

/// Once per prepared submission: the lines of `DM_DIRTY_FAULT_SITES`.
#[unsafe(no_mangle)]
pub extern "C" fn nvn_dirty_fault_sites_tick() {
    if let Some(&ms) = SITES_MS.get().filter(|&&ms| ms != 0) {
        fault_sites(ms as u64, |at| match code_place(at) {
            Some((module, offset)) => format!("{module}+{}", Hex(offset)),
            None => format!("host {}", Hex(at)),
        });
    }
}
