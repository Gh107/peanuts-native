// SPDX-License-Identifier: GPL-3.0-only
//! The loader's modules as `dm.h` declares them: main, the SDK, the game's other NSOs and its NROs, all mapped at start.

use crate::ue_cvar::PnUeCvar;
use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::sync::atomic::{AtomicI32, AtomicU32};

/// `module_t` of `dm.h`, whose assertions hold it to these places. The atomic fields change while the game runs.
#[repr(C)]
pub struct Module {
    name: [c_char; 16],
    pub base: *mut u8,
    pub size: usize,
    pub text_end: u64,
    ro_off: u64,
    pub data_off: u64,
    pub key_page_off: u64,
    pub key_page_size: u64,
    ue_malloc_vt: u64,
    ue_malloc_slot: c_uint,
    ue: [u64; 7],
    pub fps_target_ptr: u64,
    pub fps_target_field: u32,
    pub ue_cvar: [PnUeCvar; 8],
    pub n_ue_cvar: c_int,
    fps_state_off: u64,
    fps_limit_state_off: u64,
    /// FPSLocker's code and data pages.
    fpslocker: [u64; 2],
    fpslocker_active: [AtomicU32; 2],
    fpslocker_plan: *mut c_void,
    /// The rewriter's patch area relative to the base, below 0 before it.
    pub patch_off: i64,
    image: [u64; 3],
    back: [u64; 2],
    build_id: [c_char; 33],
    key_idx: [c_uint; 4],
    symbols: [*const c_void; 3],
    nsym: c_uint,
    symh: *mut u32,
    symh_mask: c_uint,
    init: [u64; 4],
    nro: c_int,
    loaded: AtomicI32,
    sha256: [u8; 32],
    nro_size: u32,
    pristine: *mut u8,
    pristine_len: usize,
    loads: AtomicU32,
    hook: c_int,
}
// SAFETY: written while the modules are loaded, before anything here runs, but for the atomic fields.
unsafe impl Sync for Module {}
const _: () = {
    use std::mem::offset_of;
    assert!(size_of::<Module>() == 792);
    assert!(offset_of!(Module, patch_off) == 536 && offset_of!(Module, build_id) == 584);
    assert!(offset_of!(Module, nro) == 720);
};

unsafe extern "C" {
    // loader.c
    static g_mod: *const Module;
    static g_nmod: c_int;
}

impl Module {
    pub fn name(&self) -> &CStr {
        // SAFETY: the loader ends it with a 0.
        unsafe { CStr::from_ptr(self.name.as_ptr()) }
    }

    /// The first 16 bytes of the NSO's build ID in hex, empty for older rewriters' output.
    pub fn build_id(&self) -> &CStr {
        // SAFETY: as above.
        unsafe { CStr::from_ptr(self.build_id.as_ptr()) }
    }

    /// Where the read-only data starts and where the rewriter's part behind the game's own ends; `None` for an image without them.
    pub fn read_only(&self) -> Option<(usize, usize)> {
        let len = match self.back[0] as usize {
            0 => self.size,
            back => back,
        };
        let known = self.text_end != 0 && self.ro_off != 0 && (self.ro_off as usize) < self.size;
        known.then_some((self.ro_off as usize, len))
    }

    /// The data page of FPSLocker's plan, 0 for none.
    pub fn fpslocker_data(&self) -> u64 {
        self.fpslocker[1]
    }

    pub fn is_nro(&self) -> bool {
        self.nro != 0
    }
}

/// All of them. The loader makes the list before anything here runs, and never moves it.
pub fn modules() -> &'static [Module] {
    // SAFETY: the loader's list and its length; the fields read here never change once a module is mapped.
    unsafe {
        if g_mod.is_null() {
            return &[];
        }
        std::slice::from_raw_parts(g_mod, usize::try_from(g_nmod).unwrap_or(0))
    }
}

/// main's build ID, empty for none.
pub fn main_build() -> &'static CStr {
    let main = modules().iter().find(|m| m.name() == c"main");
    main.map_or(c"", Module::build_id)
}

/// [`main_build`], for a mod library (`dm_mod.h` `main_build`) and the crates beside this one.
#[cfg(any(target_os = "android", feature = "c-imports"))]
#[unsafe(no_mangle)]
extern "C" fn dm_main_build_id() -> *const c_char {
    main_build().as_ptr()
}

/// Where a loaded module is and its size, null and 0 without it (`dm_mod.h` `module_base`).
///
/// # Safety
///
/// `name` is a string, `size` null or room for one.
#[cfg(any(target_os = "android", feature = "c-imports"))]
#[unsafe(no_mangle)]
unsafe extern "C" fn dm_module_base(name: *const c_char, size: *mut u64) -> *mut u8 {
    // SAFETY: the caller's.
    let (name, size) = unsafe { (CStr::from_ptr(name), size.as_mut()) };
    let found = modules().iter().find(|m| m.name() == name);
    if let Some(size) = size {
        *size = found.map_or(0, |m| m.size as u64);
    }
    found.map_or(std::ptr::null_mut(), |m| m.base)
}
