// SPDX-License-Identifier: GPL-3.0-only
//! Load only mod libraries that serve observation gates still missing after module load.
//! The ABI in engine/host/dm_mod.h is shared with separately built libraries. Once init
//! has run the library stays mapped: it may have published callbacks even on failure.

use std::cell::Cell;
use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::OnceLock;

type Gate = unsafe extern "C" fn(*mut u64, i32);
type Vertex = unsafe extern "C" fn(u64, u64, u32, u64, i32, i32, i32, i32, f32, f32);
type Live = unsafe extern "C" fn(*const c_char, *mut c_char, usize) -> i32;

#[repr(C)]
struct Hooks {
    redirect: Option<unsafe extern "C" fn(*const c_char) -> *const c_char>,
    commit: Option<unsafe extern "C" fn(*const c_char, *const c_char)>,
    hidden: Option<unsafe extern "C" fn(*const c_char) -> i32>,
}

#[repr(C)]
struct Host {
    abi: u32,
    size: u32,
    log: unsafe extern "C" fn(*const c_char, ...),
    module_base: unsafe extern "C" fn(*const c_char, *mut u64) -> *mut u8,
    guest_x18: unsafe extern "C" fn() -> u64,
    pad_raw: unsafe extern "C" fn(*mut u32, *mut u64, *mut i32),
    aoc_usable: unsafe extern "C" fn(i32) -> i32,
    gate: unsafe extern "C" fn(*const c_char, i32, Option<Gate>) -> i32,
    hooks: unsafe extern "C" fn(*const Hooks) -> i32,
    main_build: unsafe extern "C" fn() -> *const c_char,
    frame: unsafe extern "C" fn() -> u64,
    vertex_hook: unsafe extern "C" fn(Option<Vertex>) -> i32,
    vp_adjust: unsafe extern "C" fn() -> *mut c_void,
    env_str: Option<Live>,
    env_get: unsafe extern "C" fn(*const c_char) -> *const c_char,
}

unsafe extern "C" {
    fn dm_module_base(name: *const c_char, size: *mut u64) -> *mut u8;
    fn dm_guest_x18() -> u64;
    fn dm_pad_raw(npad: *mut u32, buttons: *mut u64, axes: *mut i32);
    fn dm_aoc_usable(index: i32) -> i32;
    fn dm_main_build_id() -> *const c_char;
    fn vka_frame() -> u64;
    fn vka_vp_adjust_get() -> *mut c_void;
    static mut vka_vertex_hook: Option<Vertex>;
    fn gate_obs_present(id: i32) -> i32;
    fn gate_obs_attached(id: i32) -> i32;
    fn gate_obs_max() -> i32;
    fn gate_obs_set(id: i32, handler: Gate);
    // engine/host/hle_mod.c: one whole line on stderr. The mods call it through the table too.
    fn dm_mod_log(fmt: *const c_char, ...);
}

static HOOKS: [OnceLock<&Hooks>; 4] = [const { OnceLock::new() }; 4];
thread_local! { static LOADING: Cell<*const c_char> = const { Cell::new(c"".as_ptr()) }; }

unsafe extern "C" fn host_hooks(h: *const Hooks) -> i32 {
    // SAFETY: mods publish immutable static tables and stay loaded.
    let Some(h) = (unsafe { h.as_ref() }) else {
        return -1;
    };
    if HOOKS.iter().any(|slot| slot.set(h).is_ok()) {
        0
    } else {
        -1
    }
}

fn hooks() -> impl Iterator<Item = &'static Hooks> {
    HOOKS.iter().map_while(|slot| slot.get().copied())
}

// What host_os/fs asks the libraries.

/// The other RomFS file a library has for `rest`.
pub fn rom_redirect(rest: &CStr) -> Option<CString> {
    hooks().filter_map(|h| h.redirect).find_map(|redirect| {
        // SAFETY: a C string; the library's answer is null or one that stays until its next call.
        let other = unsafe { redirect(rest.as_ptr()).as_ref() }?;
        Some(unsafe { CStr::from_ptr(other) }.to_owned())
    })
}

/// A library's own file joins a Commit of the save in `dir`.
pub fn save_commit_extra(name: &CStr, dir: &CStr) {
    for commit in hooks().filter_map(|h| h.commit) {
        // SAFETY: C strings.
        unsafe { commit(name.as_ptr(), dir.as_ptr()) };
    }
}

/// Whether a file in a save is a library's own, which the game does not see.
pub fn save_hidden(file: &CStr) -> bool {
    let mut hidden = hooks().filter_map(|h| h.hidden);
    // SAFETY: a C string.
    hidden.any(|hidden| unsafe { hidden(file.as_ptr()) != 0 })
}

/// The three under C names for `engine/host/tests/t_mod.c`, which has no file system.
#[cfg(feature = "mod-host")]
mod for_tests {
    use super::*;

    #[unsafe(no_mangle)]
    unsafe extern "C" fn dm_mod_rom_redirect(rest: *const c_char) -> *const c_char {
        // SAFETY: the test's C string. (The copy is never freed.)
        rom_redirect(unsafe { CStr::from_ptr(rest) })
            .map_or(std::ptr::null(), |other| other.into_raw().cast_const())
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn dm_mod_save_commit_extra(name: *const c_char, dir: *const c_char) {
        // SAFETY: the test's C strings.
        unsafe { save_commit_extra(CStr::from_ptr(name), CStr::from_ptr(dir)) };
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn dm_mod_save_hidden(file: *const c_char) -> i32 {
        // SAFETY: the test's C string.
        save_hidden(unsafe { CStr::from_ptr(file) }).into()
    }
}

unsafe extern "C" fn host_gate(name: *const c_char, id: i32, handler: Option<Gate>) -> i32 {
    // SAFETY: registration runs during serialized startup. The mod supplies the gate name.
    unsafe {
        if let Some(handler) = handler {
            if id > 0 && id < gate_obs_max() && gate_obs_attached(id) == 0 {
                gate_obs_set(id, handler);
                dm_mod_log(c"mod %s: gate %s = %d".as_ptr(), LOADING.get(), name, id);
                return 0;
            }
        }
        dm_mod_log(
            c"[RED] mod %s: gate %s = %d refused (out of range or already served)".as_ptr(),
            LOADING.get(),
            name,
            id,
        );
    }
    -1
}

unsafe extern "C" fn host_vertex_hook(hook: Option<Vertex>) -> i32 {
    // SAFETY: the renderer owns the slot. Registration is serialized before drawing.
    unsafe {
        if let Some(hook) = hook {
            if vka_vertex_hook.is_none_or(|old| std::ptr::fn_addr_eq(old, hook)) {
                vka_vertex_hook = Some(hook);
                return 0;
            }
        }
        let name = LOADING.get();
        let reason = if hook.is_some() {
            c"another library's is set"
        } else {
            c"none given"
        };
        dm_mod_log(
            c"[RED] mod %s: vertex hook refused (%s)".as_ptr(),
            if *name == 0 {
                c"library".as_ptr()
            } else {
                name
            },
            reason.as_ptr(),
        );
    }
    -1
}

fn unserved() -> [bool; 256] {
    // SAFETY: the gate table is initialized before loading mods. Gate IDs occupy eight bits.
    let mut need = [false; 256];
    unsafe {
        for id in 1..gate_obs_max().min(256) {
            need[id as usize] = gate_obs_present(id) != 0 && gate_obs_attached(id) == 0;
        }
    }
    need
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dm_mod_load(libs: *const c_char, live: Option<Live>) -> &'static Host {
    static HOST: OnceLock<Host> = OnceLock::new();
    let host = HOST.get_or_init(|| Host {
        abi: 1,
        size: size_of::<Host>() as u32,
        log: dm_mod_log,
        module_base: dm_module_base,
        guest_x18: dm_guest_x18,
        pad_raw: dm_pad_raw,
        aoc_usable: dm_aoc_usable,
        gate: host_gate,
        hooks: host_hooks,
        main_build: dm_main_build_id,
        frame: vka_frame,
        vertex_hook: host_vertex_hook,
        vp_adjust: vka_vp_adjust_get,
        env_str: live,
        env_get: rt_config::env_store::pn_rt_env_get,
    });
    let mut need = unserved();
    if !need.contains(&true) {
        return host;
    }
    // SAFETY: main supplies the build's colon-separated names, the desktop test its paths.
    #[cfg(not(target_os = "android"))]
    let libs = {
        let paths = unsafe { rt_config::env_store::pn_rt_env_get(c"DM_MOD_LIBS".as_ptr()) };
        if paths.is_null() { libs } else { paths }
    };
    let names = unsafe { CStr::from_ptr(libs) };
    for bytes in names
        .to_bytes()
        .split(|&b| b == b':')
        .filter(|p| !p.is_empty())
    {
        let name = CString::new(bytes).unwrap();
        let path = name.as_ptr();
        // SAFETY: the shipped libraries export a zero-terminated list of gate numbers and
        // a dm_mod_init_t entry point. A rejected library has published no pointers yet.
        unsafe {
            let lib = libc::dlopen(path, libc::RTLD_NOW | libc::RTLD_LOCAL);
            if lib.is_null() {
                dm_mod_log(
                    c"[RED] mod %s: not opened (%s)".as_ptr(),
                    path,
                    libc::dlerror(),
                );
                continue;
            }
            let mut gates = libc::dlsym(lib, c"dm_mod_gates".as_ptr()).cast::<i32>();
            let init = libc::dlsym(lib, c"dm_mod_init".as_ptr());
            while !gates.is_null()
                && *gates != 0
                && !need.get(*gates as usize).copied().unwrap_or(false)
            {
                gates = gates.add(1);
            }
            if init.is_null() || gates.is_null() || *gates == 0 {
                if init.is_null() {
                    dm_mod_log(c"[RED] mod %s: no dm_mod_init".as_ptr(), path);
                }
                libc::dlclose(lib);
                continue;
            }
            let init: unsafe extern "C" fn(*const Host) -> i32 = std::mem::transmute(init);
            LOADING.set(path);
            let result = init(host);
            LOADING.set(c"".as_ptr());
            if result < 0 {
                dm_mod_log(
                    c"[RED] mod %s: its init refused this host (%d)".as_ptr(),
                    path,
                    result,
                );
            } else {
                dm_mod_log(c"mod %s: loaded".as_ptr(), path);
            }
            need = unserved();
        }
    }
    for (id, missing) in need.iter().enumerate() {
        if *missing {
            unsafe {
                dm_mod_log(c"[RED] observation gate %d: the loaded modules name it and no part of the host or a mod library serves it (the code it stands for does not run)".as_ptr(), id as i32)
            };
        }
    }
    host
}
