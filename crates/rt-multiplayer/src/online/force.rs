// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The `pnforce` table: the hooks that take the place of the host's offline ones while online play is on. The loader asks it
//! ([`pn_force_lookup`]) before `swforce`. Each module of online play puts its own hooks in, and `app/host/CMakeLists.txt` keeps
//! them with `-u`. Here too are the stubs that run a hook on the thread's big host stack, or hand it the game's call site.

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_ulong, c_void};
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use rt_config::env_store::{self, online_env};
use rt_config::log::log;

/// Matches `hle_force_ent` in `engine/host/hle.h` (24 bytes, align 8 on arm64).
#[repr(C)]
pub(crate) struct ForceEntry {
    pub(crate) name: *const c_char,
    pub(crate) function: *const c_void,
    pub(crate) why: *const c_char,
}

// SAFETY: pointers refer only to immutable string literals and static entry stubs.
unsafe impl Sync for ForceEntry {}

/// Emits an arm64 trampoline stub that routes calls through `dm_bigstack_enter`.
#[cfg(target_os = "android")]
macro_rules! pn_force_big_stub {
    ($stub:ident, $target:ident) => {
        core::arch::global_asm!(
            ".text",
            ".p2align 2",
            concat!(".globl ", stringify!($stub)),
            concat!(".hidden ", stringify!($stub)),
            concat!(stringify!($stub), ":"),
            "adrp x16, {target}",
            "add x16, x16, :lo12:{target}",
            "b dm_bigstack_enter",
            target = sym $target,
        );
        unsafe extern "C" {
            static $stub: u8;
        }
    };
}
#[cfg(target_os = "android")]
pub(crate) use pn_force_big_stub;

/// The stub of a hook: a module of the hook's name with it, for [`online_hooks`]. What comes first may put the game's call site
/// (`x30`) in the register after the hook's own arguments. Off Android the hook itself is registered, and has no call site.
macro_rules! stub {
    ($hook:ident: $($line:expr),*) => {
        #[cfg(target_os = "android")]
        mod $hook {
            core::arch::global_asm!(
                ".text",
                ".p2align 2",
                concat!(".hidden pn_online_", stringify!($hook)),
                concat!(".globl pn_online_", stringify!($hook)),
                concat!("pn_online_", stringify!($hook), ":"),
                $($line,)*
                hook = sym super::$hook,
            );
            unsafe extern "C" {
                #[link_name = concat!("pn_online_", stringify!($hook))]
                pub(super) static STUB: u8;
            }
        }
    };
}
pub(crate) use stub;

/// Hooks that run on the thread's big host stack (`rt-scheduler` `big_stack.rs`): a game's thread can have 8 KB, and Android's
/// resolver, its interface list and Mbed TLS take more. Register arguments only. With a register, the hook gets the game's call
/// site there.
macro_rules! on_big_stack {
    ($($hook:ident $($site:literal)?;)*) => {$(
        crate::online::force::stub!($hook:
            $(concat!("mov ", $site, ", x30"),)?
            "adrp x16, {hook}",
            "add x16, x16, :lo12:{hook}",
            "b dm_bigstack_enter"
        );
    )*};
}
pub(crate) use on_big_stack;

/// Hooks that get the game's call site in a register, and run on the game's stack.
macro_rules! with_call_site {
    ($($hook:ident $site:literal;)*) => {$(
        crate::online::force::stub!($hook: concat!("mov ", $site, ", x30"), "b {hook}");
    )*};
}
pub(crate) use with_call_site;

/// A part of the `pnforce` table: the names the game's modules import, `plain` for the function itself or `stub` for the hook's
/// stub, and why, for the log.
macro_rules! online_hooks {
    (@plain $hook:ident) => { $hook as *const std::ffi::c_void };
    (@stub $hook:ident) => {{
        #[cfg(target_os = "android")]
        let entry = (&raw const $hook::STUB).cast();
        #[cfg(not(target_os = "android"))]
        let entry = $hook as *const std::ffi::c_void;
        entry
    }};
    ($table:ident: $($name:expr => $kind:ident $hook:ident, $why:expr;)*) => {
        #[unsafe(no_mangle)]
        #[unsafe(link_section = "pnforce")]
        static $table: [crate::online::force::ForceEntry; [$($name),*].len()] = [$(
            crate::online::force::ForceEntry {
                name: $name.as_ptr(),
                function: crate::online::force::online_hooks!(@$kind $hook),
                why: $why.as_ptr(),
            }
        ),*];
    };
}
pub(crate) use online_hooks;

unsafe extern "C" {
    // the linker's bounds of the section
    static __start_pnforce: [ForceEntry; 0];
    static __stop_pnforce: [ForceEntry; 0];
    /// `plat.h`: a table of the host's, and its size in bytes.
    fn plat_table(name: *const c_char, size: *mut c_ulong) -> *const c_void;
}

/// Whether online play is on. That is the launcher's decision alone: `GameActivity.guard` keeps `PN_ONLINE*` and `PN_NEXTENDO_*`
/// out of files and settings. The host has no list of games: no account, no online; with one, online for this run.
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let env = online_env();
        let set = |v: Option<&CStr>| v.is_some_and(|v| !v.is_empty());
        let want = env
            .online
            .is_some_and(|v| v.to_bytes().first() == Some(&b'1'));
        let account = set(env.pid) && (set(env.token) || set(env.id_token));
        if want && !account {
            log(format_args!(
                "[RED] online: PN_ONLINE=1 without an account (PN_ONLINE_PID and PN_ONLINE_TOKEN/PN_ONLINE_ID_TOKEN): staying off"
            ));
        } else if want {
            let local = env_store::coop().is_some();
            log(format_args!(
                "online: PN_ONLINE=1: the network hooks of engine/peanuts/net replace upstream's offline ones{}",
                if local {
                    "; local wireless over IP (DM_COOP) keeps the datagram sockets the game makes while its LDN is open"
                } else {
                    ""
                }
            ));
        }
        want && account
    })
}

struct Hook {
    entry: &'static ForceEntry,
    asked: AtomicBool,
}

fn hooks() -> &'static HashMap<&'static CStr, Hook> {
    static HOOKS: OnceLock<HashMap<&CStr, Hook>> = OnceLock::new();
    HOOKS.get_or_init(|| {
        // SAFETY: the section holds nothing but entries.
        let entries = unsafe {
            let (first, end) = (&raw const __start_pnforce, &raw const __stop_pnforce);
            let bytes = end.addr() - first.addr();
            std::slice::from_raw_parts(first.cast::<ForceEntry>(), bytes / size_of::<ForceEntry>())
        };
        let mut hooks = HashMap::with_capacity(entries.len());
        for entry in entries {
            // SAFETY: a literal.
            let name = unsafe { CStr::from_ptr(entry.name) };
            let asked = AtomicBool::new(false);
            if hooks.insert(name, Hook { entry, asked }).is_some() {
                log(format_args!(
                    "[RED] online: {} is in the pnforce table twice",
                    name.to_string_lossy()
                ));
                std::process::abort();
            }
        }
        log(format_args!("online: {} network hooks", hooks.len()));
        hooks
    })
}

/// The online implementation of `name`, null while online play is off or when it is none of ours. `engine/host/loader.c` asks.
///
/// # Safety
/// `name` is a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_force_lookup(name: *const c_char) -> *const c_void {
    if !on() {
        return null_mut();
    }
    // SAFETY: the caller's.
    let name = unsafe { CStr::from_ptr(name) };
    let Some(hook) = hooks().get(name) else {
        return null_mut();
    };
    if !hook.asked.swap(true, Relaxed) {
        // SAFETY: a literal.
        let why = unsafe { CStr::from_ptr(hook.entry.why) };
        log(format_args!(
            "online: force {}  ({})",
            name.to_string_lossy(),
            why.to_string_lossy()
        ));
    }
    hook.entry.function
}

/// The offline implementation of `name` (`swforce`), for the cases the online one hands back. `rt-horizon`'s `npns.rs` asks too.
///
/// # Safety
/// `name` is a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_upstream(name: *const c_char) -> *const c_void {
    let mut bytes = 0;
    // SAFETY: the host's table, whose entries hold literals; the caller's name.
    unsafe {
        let table = plat_table(c"swforce".as_ptr(), &mut bytes).cast::<ForceEntry>();
        let name = CStr::from_ptr(name);
        (0..bytes as usize / size_of::<ForceEntry>())
            .map(|i| &*table.add(i))
            .find(|entry| CStr::from_ptr(entry.name) == name)
            .map_or(null_mut(), |entry| entry.function)
    }
}
