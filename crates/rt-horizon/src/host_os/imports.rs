// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What an import that no module of the game defines binds to: the replay's own Vulkan, the host's function of that name (the
//! `swhle` table), or a stub with the name, which logs its first call and answers 0. The stubs are `entry.S`'s; each hands its
//! number to [`unimpl_c`].

use super::{HleEntry, Text, die};
use rt_config::log::{Hex, log};
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_ulong, c_void};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// The `.rept` count of `unimpl_stubs`.
const STUBS_MAX: usize = 4096;

unsafe extern "C" {
    // entry.S: two instructions each
    static unimpl_stubs: [u64; STUBS_MAX];
    // main.c
    static g_flag: [AtomicI32; 6];
    // plat.h
    fn plat_table(name: *const c_char, bytes: *mut c_ulong) -> *const c_void;
    // loader.c
    safe fn eos_sdk_in_modules() -> c_int;
    // vka_guest.c
    fn vka_guest_import(name: *const c_char) -> *mut c_void;
}
/// `imports` of `g_flag`.
const LOG_IMPORTS: usize = 4;

struct Stub {
    name: OnceLock<&'static CStr>,
    called: AtomicBool,
}
static STUBS: [Stub; STUBS_MAX] = [const {
    Stub {
        name: OnceLock::new(),
        called: AtomicBool::new(false),
    }
}; STUBS_MAX];

/// The stubs given out so far, by name.
fn given() -> MutexGuard<'static, HashMap<&'static CStr, usize>> {
    static GIVEN: OnceLock<Mutex<HashMap<&'static CStr, usize>>> = OnceLock::new();
    super::lock(GIVEN.get_or_init(Mutex::default))
}

/// The stub of a name: the one it has, or the next.
fn stub(name: &CStr) -> *mut c_void {
    let mut given = given();
    let next = given.len();
    let at = given.get(name).copied().unwrap_or_else(|| {
        if next == STUBS_MAX {
            die(format_args!("stub overflow"));
        }
        // Its own copy: a name nn::ro looks up is in the game's buffer, which it may use for the next one.
        let name = &*Box::leak(Box::<CStr>::from(name));
        given.insert(name, next);
        let _ = STUBS[next].name.set(name);
        next
    });
    // SAFETY: entry.S's stubs; only the address is taken.
    unsafe { (&raw const unimpl_stubs[at]).cast_mut().cast() }
}

/// The host's function of that name. Of two entries of one name the first.
fn hosted(name: &CStr) -> Option<*const c_void> {
    static HOSTED: OnceLock<HashMap<&'static CStr, usize>> = OnceLock::new();
    let hosted = HOSTED.get_or_init(|| {
        let mut bytes = 0;
        // SAFETY: a string, and room for the size.
        let table = unsafe { plat_table(c"swhle".as_ptr(), &mut bytes) }.cast::<HleEntry>();
        let mut hosted = HashMap::new();
        if !table.is_null() {
            // SAFETY: the entries the linker put side by side, `bytes` of them in all.
            let entries = unsafe {
                std::slice::from_raw_parts(table, bytes as usize / size_of::<HleEntry>())
            };
            for entry in entries {
                // SAFETY: a literal.
                let name = unsafe { CStr::from_ptr(entry.name) };
                hosted.entry(name).or_insert(entry.function as usize);
            }
        }
        hosted
    });
    hosted.get(name).map(|function| *function as *const c_void)
}

/// With `DM_HLECOUNT` a stub that counts the calls.
fn counted(kind: &CStr, name: &CStr, function: *mut c_void) -> u64 {
    // SAFETY: strings.
    unsafe { crate::hle_count::pn_hz_count_wrap(kind.as_ptr(), name.as_ptr(), function) as u64 }
}

/// The address an import binds to. The loader calls it as the modules are bound, `nn::ro` also later, under the loader's lock.
///
/// # Safety
///
/// `name` is a string.
#[unsafe(no_mangle)]
unsafe extern "C" fn resolve_import(_module: *const c_void, name: *const c_char) -> u64 {
    // SAFETY: the caller's string.
    let vulkan = unsafe { vka_guest_import(name) };
    if !vulkan.is_null() {
        return vulkan as u64;
    }
    // SAFETY: as above.
    let name = unsafe { CStr::from_ptr(name) };
    let Some(function) = hosted(name) else {
        return counted(c"STUB", name, stub(name));
    };
    // SAFETY: main.c's flags.
    if unsafe { &g_flag }[LOG_IMPORTS].load(Relaxed) != 0 {
        // SAFETY: zeroes are a value of it, and dladdr only writes it.
        let symbol = unsafe {
            let mut found: libc::Dl_info = std::mem::zeroed();
            libc::dladdr(function, &mut found);
            Text(found.dli_sname)
        };
        log(format_args!(
            "import {} -> {symbol}",
            name.to_string_lossy()
        ));
    }
    counted(c"HLE", name, function.cast_mut())
}

/// Whether [`resolve_import`] has more than a stub for it: a weak import without that is 0.
///
/// # Safety
///
/// `name` is a string.
#[unsafe(no_mangle)]
unsafe extern "C" fn hle_implements(name: *const c_char) -> c_int {
    // SAFETY: the caller's string.
    unsafe { !vka_guest_import(name).is_null() || hosted(CStr::from_ptr(name)).is_some() }.into()
}

#[unsafe(no_mangle)]
extern "C" fn stubs_report() {
    let stubs = given().len();
    log(format_args!("stubs={stubs}"));
}

/// Whether the offline Epic Online Services answer (`eos.rs`). Asked at each call: the modules that decide it are mapped after
/// main's imports are bound.
#[unsafe(no_mangle)]
extern "C" fn eos_standin_on() -> c_int {
    crate::eos::pn_hz_eos_on(eos_sdk_in_modules() != 0).into()
}

/// The game called stub `at`.
///
/// # Safety
///
/// `regs` are its x0 to x8, as `entry.S` saved them.
#[unsafe(no_mangle)]
unsafe extern "C" fn unimpl_c(at: u32, regs: *const u64) -> u64 {
    let stub = &STUBS[at as usize];
    let name = *stub.name.get().unwrap_or(&c"");
    let first = !stub.called.load(Relaxed) && !stub.called.swap(true, Relaxed);
    if name.to_bytes().starts_with(b"EOS_") && eos_standin_on() != 0 {
        // SAFETY: a string, and the caller's registers.
        return unsafe { crate::eos::pn_hz_eos_call(name.as_ptr(), regs, first) };
    }
    if first {
        // SAFETY: the caller's registers.
        let [x0, x1, x2] = unsafe { regs.cast::<[u64; 3]>().read() }.map(Hex);
        let name = name.to_string_lossy();
        log(format_args!("UNIMPL {name} (x0={x0} x1={x1} x2={x2})"));
    }
    0
}
