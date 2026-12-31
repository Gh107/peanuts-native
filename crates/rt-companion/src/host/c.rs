// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the companion's side of the host asks of the rest of it: `engine/host` (`dm.h`, `hle.h`, `dm_input.h`, `plat.h`), the
//! companion runtime (`engine/peanuts/rt/peanuts_rt.h`) and other crates of the core. `tests/native/t_companion_abi.c` holds
//! the layouts against the headers.

use crate::nup::{self, Ops, Provider, Visitor};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fmt;
use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering::SeqCst};

pub type FaultHook = extern "C" fn(at: *mut c_void, is_write: c_int, context: *mut c_void) -> c_int;

unsafe extern "C" {
    // loader.c
    static g_mod: *const u8;
    static g_nmod: c_int;
    static dm_fps_state: *const u8;
    safe fn dm_module_dir() -> *const c_char;
    safe fn dm_main_dir() -> *const c_char;
    /// The pages it keeps after the last module, where nothing else can be in the way; null when `size` does not fit.
    pub safe fn dm_module_arena_tail(size: usize) -> *mut c_void;
    // crash.c
    pub safe fn dm_fault_hook_register(hook: FaultHook);
    pub safe fn dm_guest_write_prepare(at: *mut c_void, len: usize);
    // hle_svc.c
    pub safe fn dm_guest_as_contains(at: usize) -> c_int;
    pub safe fn dm_guest_unmapped(at: usize, len: usize) -> u64;
    pub fn dm_guest_heap_range(base: *mut u64, open: *mut usize);
    // rt-horizon host_os/pl.rs
    pub safe fn dm_shared_font_contains(at: usize, len: usize) -> c_int;
    // hle_thread.c
    pub safe fn dm_guest_code_range(from: u64, to: u64);
    pub safe fn dm_guest_stop_all(timeout_ns: u64) -> c_int;
    pub safe fn dm_guest_resume_all();
    pub safe fn dm_guest_stopped_in(from: u64, to: u64) -> c_int;
    // rt-horizon host_os/oe.rs
    pub safe fn dm_lang_index() -> c_int;
    // rt-horizon host_os/hid/pad.rs
    pub safe fn dm_companion_pad_set(buttons: u64, lx: i32, ly: i32, rx: i32, ry: i32);
    pub fn dm_pad_raw(npad: *mut u32, buttons: *mut u64, axes: *mut i32);
    pub static dm_pad_gate: AtomicPtr<c_void>;
    // rt-horizon host_os/fps_lock.rs
    pub fn dm_fps_plan_step_take(ns: *mut u64) -> c_int;
    pub safe fn dm_fps_lock_unreal() -> c_int;
    pub safe fn nxhost_fps_limit_get() -> c_int;
    // hle_fs.c (nup_image.h)
    pub static pn_nup_images: Ops;
    // plat.h: 0 when it worked
    fn plat_mem_read(at: u64, out: *mut c_void, len: usize) -> c_int;
    fn plat_mem_write(at: u64, from: *const c_void, len: usize) -> c_int;
    pub safe fn plat_slot_key_entry(slot: u32) -> u64;
    // vka_present.c
    pub fn nxhost_overlay_set(
        slot: c_int,
        px: *const c_void,
        w: c_int,
        h: c_int,
        stride: c_int,
    ) -> c_int;
    pub fn nxhost_overlay_state() -> c_int;
    // rt-nvn host/rate.rs: the game's own frame rate (60, 30 on present interval 2, or the host's cap)
    pub safe fn nvn_game_fps() -> c_int;
    // rt-scheduler audio_follow.rs
    pub safe fn pn_as_frame(now_ns: u64, fps: i32);
    pub safe fn pn_as_frame_ns(now_ns: u64, dt_ns: u64);
    // rt-horizon
    pub safe fn dm_ue_heap_live() -> c_int;
    pub fn dm_account_start_save_dir(base: *const c_char, out: *mut c_char, cap: usize) -> c_int;

    // peanuts_rt.h
    #[allow(improper_ctypes)] // the RomFS provider is opaque to it
    pub fn pn_rt_create(config: *const PnRtConfig) -> *mut PnRt;
    pub fn pn_rt_tick(rt: *mut PnRt);
    pub fn pn_rt_set_panel(rt: *mut PnRt, w: u32, h: u32);
    pub safe fn pn_rt_set_companions_disabled(disabled: c_int);
    pub fn pn_rt_set_present(rt: *mut PnRt, shown: c_int);
    pub fn pn_rt_lifecycle(rt: *mut PnRt, suspended: c_int);
    pub fn pn_rt_pad_gate(slot: c_int, buttons: *mut u64, axes: *mut i32) -> c_int;
    pub fn pn_rt_stop_stats(stops: *mut u64, failed: *mut u64, longest_us: *mut u64);
    pub fn pn_rt_touch(rt: *mut PnRt, finger: u32, x: u32, y: u32, down: c_int);
    pub fn pn_rt_status(rt: *mut PnRt, out: *mut c_char, cap: usize) -> usize;
}

/// `PLAT_SLOT_K18` of `plat.h`
pub const SLOT_X18: u32 = 0;
/// `DM_STICK_MAX` of `dm_input.h`
pub const STICK_MAX: f32 = 32767.0;

/// A C string of the host's that stays.
fn kept(text: *const c_char) -> Option<&'static CStr> {
    // SAFETY: null or a C string that stays for the process's life (the loader's folders).
    (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) })
}

/// The folder the modules and the rewriter's tables were read from.
pub fn module_dir() -> Option<&'static CStr> {
    kept(dm_module_dir())
}

/// The folder main and its tables were read from: [`module_dir`] or its variant folder.
pub fn main_dir() -> Option<&'static CStr> {
    kept(dm_main_dir())
}

/// The game steps its world by the time between its frames (`hle.h` `dm_fps_elapsed_step`).
pub fn elapsed_frame_step() -> bool {
    // SAFETY: null or the loader's frame step state page, which stays; the word is written by the game's thread and the host.
    unsafe {
        let page = (&raw const dm_fps_state).read_volatile();
        !page.is_null()
            && (*page.add(0x3c).cast::<AtomicI32>()).load(std::sync::atomic::Ordering::Relaxed) == 1
    }
}

/// Copies through the kernel, which says "no" where a load would fault. `out` can hold a part of it then.
pub fn kernel_read(at: u64, out: &mut [u8]) -> bool {
    // SAFETY: `out` is writable; the kernel checks the address.
    unsafe { plat_mem_read(at, out.as_mut_ptr().cast(), out.len()) == 0 }
}

pub fn kernel_write(at: u64, from: &[u8]) -> bool {
    // SAFETY: `from` is readable; the kernel checks the address.
    unsafe { plat_mem_write(at, from.as_ptr().cast(), from.len()) == 0 }
}

/// `CLOCK_MONOTONIC` in nanoseconds.
pub fn now_ns() -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: writes the time.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

// ---- the game's modules ----

/// A module of the game (`module_t`, `dm.h`). It is C's, so its fields are read where they are.
#[derive(Clone, Copy)]
pub struct Module(*const u8);

mod at {
    pub const SIZE_OF: usize = 792;
    pub const BASE: usize = 16;
    pub const SIZE: usize = 24;
    pub const TEXT_END: usize = 32;
    pub const PATCH_OFF: usize = 536;
    pub const PATCH_LEN: usize = 560;
    pub const BUILD_ID: usize = 584;
    pub const NRO: usize = 720;
    pub const LOADED: usize = 724;
}

impl Module {
    fn field<T: Copy>(self, at: usize) -> T {
        // SAFETY: a module of the loader's, which stays, and one of the fields above. The loader writes them before it counts the module.
        unsafe { self.0.add(at).cast::<T>().read_volatile() }
    }

    pub fn name(self) -> &'static CStr {
        // SAFETY: as above; the name is the first field and ends inside it.
        unsafe { CStr::from_ptr(self.0.cast()) }
    }

    pub fn base(self) -> u64 {
        self.field(at::BASE)
    }

    pub fn size(self) -> u64 {
        self.field(at::SIZE)
    }

    pub fn end(self) -> u64 {
        self.base() + self.size()
    }

    pub fn text_end(self) -> u64 {
        self.field(at::TEXT_END)
    }

    /// The patch area relative to the base; negative before it, and outside the size then.
    pub fn patch(self) -> (i64, u64) {
        (self.field(at::PATCH_OFF), self.field(at::PATCH_LEN))
    }

    /// The first 16 bytes of the build ID as hex.
    pub fn build_id(self) -> &'static CStr {
        // SAFETY: as in `name`.
        unsafe { CStr::from_ptr(self.0.add(at::BUILD_ID).cast()) }
    }

    pub fn is_nro(self) -> bool {
        self.field::<c_int>(at::NRO) != 0
    }

    pub fn is_loaded(self) -> bool {
        // SAFETY: as in `field`; this one changes while the game runs, and is an atomic in C too.
        unsafe { (*self.0.add(at::LOADED).cast::<AtomicI32>()).load(SeqCst) != 0 }
    }
}

pub fn modules() -> impl Iterator<Item = Module> {
    // SAFETY: the loader's table and the count of its modules.
    let (table, n) = unsafe {
        (
            (&raw const g_mod).read_volatile(),
            (&raw const g_nmod).read_volatile(),
        )
    };
    // SAFETY: inside the table.
    (0..n.max(0) as usize).map(move |i| Module(unsafe { table.add(i * at::SIZE_OF) }))
}

/// One of the modules the pack starts with.
pub fn module(name: &[u8]) -> Option<Module> {
    modules().find(|m| !m.is_nro() && m.name().to_bytes() == name)
}

/// `dm.h` `dm_main_build`: the build of the game that runs, empty when there is none.
pub fn main_build() -> &'static CStr {
    modules()
        .find(|m| m.name() == c"main")
        .map_or(c"", Module::build_id)
}

// ---- peanuts_rt.h ----

#[repr(C)]
pub struct PnRt([u8; 0]);

/// A pointer the runtime hands back to each callback; none of the host's needs one.
pub type User = *mut c_void;

#[repr(C)]
pub struct PnRtMemory {
    pub user: User,
    pub read: Option<unsafe extern "C" fn(User, u64, *mut u8, usize) -> c_int>,
    pub write: Option<unsafe extern "C" fn(User, u64, *const u8, usize) -> c_int>,
    pub pointer_at: Option<extern "C" fn(User, u64, usize) -> *mut u8>,
    pub heap_range: Option<unsafe extern "C" fn(User, *mut u64, *mut u64)>,
}

#[repr(C)]
pub struct PnRtUiSink {
    pub user: User,
    pub publish_ui: Option<unsafe extern "C" fn(User, u32, u32, *const u32)>,
    pub publish_ui_partial:
        Option<unsafe extern "C" fn(User, u32, u32, *const u32, *const [i32; 4])>,
    pub clear_ui: Option<unsafe extern "C" fn(User)>,
}

#[repr(C)]
pub struct PnRtPad {
    pub user: User,
    pub set_button: Option<extern "C" fn(User, usize, c_int, c_int)>,
    pub set_stick: Option<extern "C" fn(User, usize, c_int, f32, f32)>,
    pub read: Option<unsafe extern "C" fn(User, *mut u32, *mut u64, *mut i32)>,
}

#[repr(C)]
pub struct PnRtHaptics {
    pub user: User,
    pub pulse: Option<extern "C" fn(User, f32, u32, c_int, c_int)>,
}

/// The game's RomFS through callbacks: `nup.rs` has the ones of the host.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnRtRomfs {
    pub user: *const Provider,
    pub open: Option<unsafe extern "C" fn(&Provider, *const c_char, *mut u64) -> c_int>,
    pub read: Option<unsafe extern "C" fn(&Provider, c_int, u64, *mut c_void, u64) -> i64>,
    pub close: Option<unsafe extern "C" fn(&Provider, c_int)>,
    pub list:
        Option<unsafe extern "C" fn(&Provider, *const c_char, Option<Visitor>, User) -> c_int>,
}

impl PnRtRomfs {
    /// Over a provider that lives as long as the process.
    pub fn over(provider: *const Provider) -> Self {
        Self {
            user: provider,
            open: Some(nup::pn_nup_romfs_open),
            read: Some(nup::pn_nup_romfs_read),
            close: Some(nup::pn_nup_romfs_close),
            list: Some(nup::pn_nup_romfs_list),
        }
    }
}

#[repr(C)]
pub struct PnRtCode {
    pub user: User,
    pub code_rewritten: Option<extern "C" fn(User, u64, usize) -> c_int>,
    pub slot18_offset: u32,
    pub code_block: Option<extern "C" fn(User, usize) -> u64>,
    pub text_end: u64,
    pub sites_tsv: *const c_char,
}

#[repr(C)]
pub struct PnRtGuest {
    pub user: User,
    pub stop: Option<extern "C" fn(User, u32) -> c_int>,
    pub resume: Option<extern "C" fn(User)>,
    pub stopped_in: Option<extern "C" fn(User, u64, u64) -> c_int>,
}

pub type PnRtLogFn = unsafe extern "C" fn(c_int, *const c_char, *const c_char);

#[repr(C)]
pub struct PnRtConfig {
    pub package_dir: *const c_char,
    pub romfs_dir: *const c_char,
    pub romfs_overlay_dirs: *const c_char,
    pub data_dir: *const c_char,
    pub save_dir: *const c_char,
    pub sysfont_dir: *const c_char,
    pub title_id: u64,
    pub build_id_hex: *const c_char,
    pub main_base: u64,
    pub main_size: u64,
    pub panel_w: u32,
    pub panel_h: u32,
    pub memory: PnRtMemory,
    pub ui: PnRtUiSink,
    pub pad: PnRtPad,
    pub haptics: PnRtHaptics,
    pub log: Option<PnRtLogFn>,
    pub log_level: c_int,
    pub language: c_int,
    pub romfs: PnRtRomfs,
    pub helper: PnRtCode,
    pub guest: PnRtGuest,
}

const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<PnRtConfig>() == 344);
    assert!(offset_of!(PnRtConfig, memory) == 88 && offset_of!(PnRtConfig, ui) == 128);
    assert!(offset_of!(PnRtConfig, pad) == 160 && offset_of!(PnRtConfig, haptics) == 192);
    assert!(offset_of!(PnRtConfig, log) == 208 && offset_of!(PnRtConfig, language) == 220);
    assert!(offset_of!(PnRtConfig, romfs) == 224 && offset_of!(PnRtConfig, helper) == 264);
    assert!(offset_of!(PnRtConfig, guest) == 312);
};

// ---- the phone's log ----

#[derive(Clone, Copy)]
#[repr(i32)]
pub enum Priority {
    Info = 4,
    Warn = 5,
    Error = 6,
}

/// A line of the phone's log with the tag "peanuts", cut where `__android_log_print` cuts one.
pub fn logcat(priority: Priority, line: fmt::Arguments) {
    let text = super::text::Text::<1024>::of(line);
    #[cfg(target_os = "android")]
    {
        #[link(name = "log")]
        unsafe extern "C" {
            fn __android_log_write(
                priority: c_int,
                tag: *const c_char,
                text: *const c_char,
            ) -> c_int;
        }
        // SAFETY: C strings.
        unsafe {
            __android_log_write(
                priority as c_int,
                c"peanuts".as_ptr(),
                text.c_str().as_ptr(),
            )
        };
    }
    #[cfg(not(target_os = "android"))]
    eprintln!(
        "[log {} peanuts] {}",
        priority as c_int,
        text.c_str().to_string_lossy()
    );
}
