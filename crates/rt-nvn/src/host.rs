// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The front end in a host: what a game's calls do that reach the replay (`gpb_*`, `engine/gfx/nvn/nvn_gpu.h` and `nvn_obj.h`) or
//! the rest of the host (`engine/host/dm.h`, `plat/plat.h`), in order. What they decide is in the modules beside this one.
//!
//! Only a host holds it, as it calls back into C: the Android one, and with the feature `c-host` the desktop replay and the
//! comparison with the C it was ported from (`tests/old_c`).
//!
//! A game's objects are what it passes: they are read and written as NVN's driver would, without a check. C calls the functions
//! that have a C name here; `nvn_gpu.h`, `nvn_obj.h`, `dm.h` or the file that calls declares them.

mod cmd_memory;
mod commands;
mod desc_pools;
mod device;
mod frame;
#[cfg(feature = "old-c")]
#[path = "../tests/old_c/names.rs"]
mod names;
mod native_images;
mod pools;
mod present;
mod programs;
mod rate;
mod shader_pools;
mod submit;
mod syncs;
mod textures;
mod virtual_pools;
mod window;

use crate::record::PnNvnImpl;
use crate::slots::{
    PN_NVN_NAMES, PnNvnEntries, name_of, nvn_big_real, pn_nvn_lookup, pn_nvn_slots_fill,
};
use rt_config::log::log;
use rt_config::nvn::{calls_counted as counting, logged, profiled};
use rt_memory::dirty::host::code_place;
use std::ffi::{c_char, c_void};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

unsafe extern "C" {
    /// `crash.c`: the game's stack from a frame record on.
    safe fn dm_backtrace(frame: u64);
    // hle_time.c, rt-horizon host_os/guest_clock.rs
    safe fn now_ns() -> u64;
    safe fn guest_ns() -> u64;
    // nvn_entry.S
    fn nvn_unimpl_entry();
    fn nvn_prof_entry();
    fn nvn_big_entry();
}

/// The implementation of a function that runs on the large host stack, for the host's own call on the stack it has; null = none.
///
/// # Safety
///
/// `name` is a string.
#[unsafe(no_mangle)]
unsafe extern "C" fn nvn_host_call(name: *const c_char) -> *const c_void {
    // SAFETY: the caller's string.
    let name = unsafe { std::ffi::CStr::from_ptr(name) };
    let at = (0..PN_NVN_NAMES).find(|i| name_of(*i) == name);
    // SAFETY: the slots are filled before main.
    at.map_or(std::ptr::null(), |i| unsafe { nvn_big_real[i] })
}

/// The implementations here, for [`crate::slots`].
pub(crate) static TABLES: [&[PnNvnImpl]; 12] = [
    cmd_memory::TABLE,
    commands::TABLE,
    desc_pools::TABLE,
    device::TABLE,
    pools::TABLE,
    present::TABLE,
    programs::TABLE,
    submit::TABLE,
    syncs::TABLE,
    textures::TABLE,
    virtual_pools::TABLE,
    window::TABLE,
];

/// An implementation that takes the address of the game's call as one more parameter, its last of `$n`: what a C function has in its
/// return address. The game gets an entry that puts it there and goes on to `$to`.
macro_rules! with_caller {
    ($to:path, 3) => {
        with_caller!(@ $to, ["mov x2, x30", "b {to}"], ["mov rdx, [rsp]", "jmp {to}"])
    };
    ($to:path, 4) => {
        with_caller!(@ $to, ["mov x3, x30", "b {to}"], ["mov rcx, [rsp]", "jmp {to}"])
    };
    ($to:path, 5) => {
        with_caller!(@ $to, ["mov x4, x30", "b {to}"], ["mov r8, [rsp]", "jmp {to}"])
    };
    ($to:path, 6) => {
        with_caller!(@ $to, ["mov x5, x30", "b {to}"], ["mov r9, [rsp]", "jmp {to}"])
    };
    // On x86-64 the seventh is on the stack.
    ($to:path, 7) => {
        with_caller!(@ $to, ["mov x6, x30", "b {to}"],
            ["push qword ptr [rsp]", "call {to}", "add rsp, 8", "ret"])
    };
    // On arm64 so is the ninth; on x86-64 the seventh and the eighth come again.
    ($to:path, 9) => {
        with_caller!(@ $to,
            ["stp x29, x30, [sp, #-16]!", "mov x29, sp", "str x30, [sp, #-16]!", "bl {to}",
             "add sp, sp, #16", "ldp x29, x30, [sp], #16", "ret"],
            ["push qword ptr [rsp]", "push qword ptr [rsp + 24]", "push qword ptr [rsp + 24]",
             "call {to}", "add rsp, 24", "ret"])
    };
    (@ $to:path, [$($arm:literal),*], [$($intel:literal),*]) => {{
        #[unsafe(naked)]
        unsafe extern "C" fn entry() {
            #[cfg(target_arch = "aarch64")]
            std::arch::naked_asm!($($arm,)* to = sym $to);
            #[cfg(target_arch = "x86_64")]
            std::arch::naked_asm!($($intel,)* to = sym $to);
        }
        entry
    }};
}
use with_caller;

/// `DM_NVN_LOG`, read before the game runs.
static LOGGED: AtomicBool = AtomicBool::new(false);

/// A line about an object a game makes.
macro_rules! olog {
    ($($line:tt)*) => {
        if crate::host::LOGGED.load(std::sync::atomic::Ordering::Relaxed) {
            crate::host::told(format_args!($($line)*));
        }
    };
}
use olog;

#[cold]
fn told(line: std::fmt::Arguments) {
    log(format_args!("[nvn] {line}"));
}

fn die(why: std::fmt::Arguments) -> ! {
    log(format_args!("FATAL {why}"));
    std::process::abort()
}

/// The game's stack, from the call that led here.
#[inline(never)]
fn backtrace() {
    let frame: u64;
    // SAFETY: reads the frame pointer.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        std::arch::asm!("mov {}, x29", out(reg) frame, options(nomem, nostack, preserves_flags));
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!("mov {}, rbp", out(reg) frame, options(nomem, nostack, preserves_flags));
    }
    dm_backtrace(frame);
}

/// Whether the calls of the NVN functions are counted, by the thunks a game gets.
fn calls_counted() -> bool {
    static COUNTED: OnceLock<bool> = OnceLock::new();
    *COUNTED.get_or_init(counting)
}

/// What a game gets for an NVN name: the function, or its slot's thunk.
///
/// # Safety
/// `name` must be null or a C string.
unsafe extern "C" fn lookup(name: *const c_char) -> *const c_void {
    // SAFETY: the caller's contract.
    unsafe { pn_nvn_lookup(name, calls_counted()) }
}

/// `hle_force_ent` of `hle.h`: what every reference to a name binds to, whatever the modules define.
#[repr(C)]
struct ForceEntry {
    name: *const c_char,
    function: *const c_void,
    why: *const c_char,
}
// SAFETY: literals and functions, never written.
unsafe impl Sync for ForceEntry {}

/// `nvnBootstrapLoader` is all of NVN that a game's main imports, so with it the driver in the SDK is out.
///
/// The loader reads the section as an array (`plat.h` `plat_table`). Nothing refers to this one: the link line names it, and
/// [`pn_nvn_init`], or they stay in the archive.
#[unsafe(no_mangle)]
#[cfg_attr(target_vendor = "apple", unsafe(link_section = "__DATA,swforce"))]
#[cfg_attr(not(target_vendor = "apple"), unsafe(link_section = "swforce"))]
static pn_nvn_force: [ForceEntry; 9] = {
    let [a, b, c, d, e, f, g, h] = native_images::TAKEOVERS;
    let loader = ForceEntry {
        name: c"nvnBootstrapLoader".as_ptr(),
        function: lookup as *const c_void,
        why: c"the NVN graphics API is replaced wholesale with a host null device (Metal behind it); the SDK's NVN driver does not run".as_ptr(),
    };
    [loader, a, b, c, d, e, f, g, h]
};

/// Before `main`: a game may ask for a name with its first instruction, and the replay uses the syncs without a game.
extern "C" fn start() {
    LOGGED.store(logged(), Relaxed);
    commands::setup();
    syncs::setup();
    let entries = PnNvnEntries {
        unimplemented: nvn_unimpl_entry as *const c_void,
        big_stack: nvn_big_entry as *const c_void,
        profiled: nvn_prof_entry as *const c_void,
    };
    pn_nvn_slots_fill(&entries, profiled());
}

#[used]
#[unsafe(no_mangle)]
#[cfg_attr(
    target_vendor = "apple",
    unsafe(link_section = "__DATA,__mod_init_func")
)]
#[cfg_attr(not(target_vendor = "apple"), unsafe(link_section = ".init_array"))]
static pn_nvn_init: extern "C" fn() = start;
