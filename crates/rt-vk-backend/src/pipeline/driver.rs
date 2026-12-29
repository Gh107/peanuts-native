// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The one way a shader module gets to the driver, for every module of the replay: its table's `vkCreateShaderModule` and
//! `vkDestroyShaderModule` are these.
//!
//! - Texture pool reads: every module that reads the pool reports the IDs it reads (rt-pso `pool_fb.rs`, vka_tex.c
//!   "Texture pool reads"), so every module of the library and every variant made from it at pipeline time carries the
//!   code; the replay's own modules read no pool and pass unchanged. A pixel module given EarlyFragmentTests (its stores
//!   would otherwise move its depth test after shading) gets a twin without them for the pipelines whose tests must stay
//!   late: alpha to coverage, or the alpha test on when its discard is the module's only one (`pn_pso_stages_pick`). A
//!   module the rewrite refuses is used as it is: its pool reads report nothing.
//! - A pixel shader's early kills become demotes where the device has them.
//! - 64-bit integers that only carry buffer addresses are pairs of 32-bit words on a device without shaderInt64
//!   (rt-pso `addr64.rs`; peanuts-docs/reference/shaders.md "Shaders with 64-bit integers on a driver without
//!   shaderInt64"). A module that rewrite refuses goes to the driver as it is.

use super::modmap;
use rt_pso::module::maker;
use rt_pso::relay_cache::PnPsoModuleInfo;
use rt_pso::{
    PN_PSO_PFB_EARLY, PoolFbArgs, demote_early_kill, lower_addr64, pool_reads, pos_invariant_if_on,
};
use rt_pso::{
    pn_pso_relay_forget, pn_pso_relay_init, pn_pso_relay_note, pn_pso_twin_add, pn_pso_twin_take,
};
use std::ffi::{CString, c_void};
use std::panic::catch_unwind;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// `vkCreateShaderModule`
pub type Create =
    unsafe extern "C" fn(*mut c_void, *const PnPsoModuleInfo, *const c_void, *mut u64) -> i32;
/// `vkDestroyShaderModule`
pub type Destroy = unsafe extern "C" fn(*mut c_void, u64, *const c_void);

/// Where a module reads the pool and where it reports it (set 1 binding 0, VKA_POOL_FB_SET, VKA_POOL_FB_BINDING).
const POOL: (u32, u32) = (1, 0);
/// Specialization constant of the alpha test's function (DMSH_VK_SPEC_ALPHA_FUNC).
const SPEC_ALPHA_FUNC: u32 = 1;
const SHADER_MODULE_CREATE_INFO: u32 = 16;

/// The device's module functions and what the modules made with them need.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbModuleDevice {
    /// `VkDevice`
    pub device: *mut c_void,
    /// The set and binding the pool reads are reported in.
    pub report_set: u32,
    pub report_binding: u32,
    /// The pool reads' flags (`vka_tex_pfb_flags`), 0: not reported.
    pub report: u32,
    pub max_vertex_out_components: u32,
    pub max_fragment_in_components: u32,
    /// `DM_VK_POOL_RELAY`
    pub relay: i32,
    /// `pn_pso_relay_init`'s folds and lowerings.
    pub fold: i32,
    /// shaderDemoteToHelperInvocation
    pub demote: bool,
    /// shaderInt64
    pub int64: bool,
    /// `DM_VK_I64_ADDR_LOWER` (restart): 1 rewrites with any device (a test on one that has shaderInt64), 0 never, -1
    /// only without shaderInt64.
    pub lower64: i32,
}

struct Driver {
    c: PnVkbModuleDevice,
    create: Create,
    destroy: Destroy,
    lower64: bool,
    counts: Counts,
}

#[derive(Default)]
struct Counts {
    reporting: AtomicU64,
    reads: AtomicU64,
    early: AtomicU64,
    blind: AtomicU64,
    lowered: AtomicU64,
    kept64: AtomicU64,
}

// SAFETY: a device handle and driver functions, which any thread may use.
unsafe impl Send for Driver {}
// SAFETY: as above.
unsafe impl Sync for Driver {}

static DRIVER: OnceLock<Driver> = OnceLock::new();

pub(super) fn log(line: &str) {
    if let Some(m) = maker() {
        m.host.log(line);
    }
}

pub(super) fn red(line: &str) {
    if let Some(m) = maker() {
        m.host.red(line);
    }
}

impl Driver {
    fn pool_args(&self, flags: u32) -> PoolFbArgs {
        PoolFbArgs {
            set: POOL.0,
            tex_binding: POOL.1,
            fb_set: self.c.report_set,
            fb_binding: self.c.report_binding,
            flags,
            alpha_spec: SPEC_ALPHA_FUNC,
        }
    }

    /// The driver's own call, 64-bit addresses lowered first.
    ///
    /// # Safety
    /// The arguments of vkCreateShaderModule, `ci` with `words` as its code.
    unsafe fn last(
        &self,
        ci: &PnPsoModuleInfo,
        words: &[u32],
        a: *const c_void,
        m: *mut u64,
    ) -> i32 {
        let call = |w: &[u32]| {
            let ci = PnPsoModuleInfo {
                code_size: w.len() * 4,
                p_code: w.as_ptr(),
                ..*ci
            };
            // SAFETY: per contract, with live words.
            let r = unsafe { (self.create)(self.c.device, &ci, a, m) };
            // SAFETY: driver wrote `*m` on success.
            if r == 0 && unsafe { *m } != 0 {
                let id = modmap::content_id(w);
                if modmap::add(unsafe { *m }, id) == 2 {
                    static REUSED: AtomicU64 = AtomicU64::new(0);
                    if REUSED.fetch_add(1, Relaxed) < 4 {
                        log(
                            "shader module handle reused without destroy hook; replaced content id",
                        );
                    }
                }
            }
            r
        };
        if !self.lower64 {
            return call(words);
        }
        match lower_addr64(words) {
            Ok(Some((w, _))) => {
                let r = call(&w);
                if r == 0 {
                    // counted only when the driver took it
                    let n = self.counts.lowered.fetch_add(1, Relaxed) + 1;
                    if n.is_power_of_two() {
                        log(&format!(
                            "64-bit integers: {n} modules made without them (their addresses bit-cast from two 32-bit words; {} kept them; DM_VK_I64_ADDR_LOWER=0 off)",
                            self.counts.kept64.load(Relaxed)
                        ));
                    }
                }
                r
            }
            Ok(None) => call(words),
            Err(why) => {
                if self.counts.kept64.fetch_add(1, Relaxed) < 4 {
                    red(&format!(
                        "64-bit integers: a module kept them ({why}); rewrite on because {}, so the driver may refuse it",
                        if self.c.lower64 >= 0 {
                            "DM_VK_I64_ADDR_LOWER=1"
                        } else {
                            "the device lacks shaderInt64"
                        }
                    ));
                }
                call(words)
            }
        }
    }

    /// A module of `words`, its early kills made demotes.
    ///
    /// # Safety
    /// As [`Self::last`].
    unsafe fn demoted(
        &self,
        ci: &PnPsoModuleInfo,
        words: &[u32],
        a: *const c_void,
        m: *mut u64,
    ) -> i32 {
        let demoted = catch_unwind(|| demote_early_kill(words, self.c.demote));
        let w = demoted.ok().flatten();
        // SAFETY: per contract.
        unsafe { self.last(ci, w.as_deref().unwrap_or(words), a, m) }
    }

    /// vkCreateShaderModule for `words`.
    ///
    /// # Safety
    /// As [`Self::last`].
    unsafe fn create(
        &self,
        ci: &PnPsoModuleInfo,
        words: &[u32],
        a: *const c_void,
        m: *mut u64,
    ) -> i32 {
        // the words as they came in are what the relay and the folds are made from
        let note = move |r: i32, why: &str| {
            let why = CString::new(why).unwrap_or_default();
            // SAFETY: `ci` holds `words`, `m` the module made.
            unsafe { pn_pso_relay_note(r, std::ptr::from_ref(ci).cast(), m.cast(), why.as_ptr()) }
        };
        let flags = self.c.report;
        if flags == 0 {
            let w = pos_invariant_if_on(words);
            // SAFETY: per contract.
            return note(
                unsafe { self.demoted(ci, w.as_deref().unwrap_or(words), a, m) },
                "",
            );
        }
        let made = pool_reads(words, &self.pool_args(flags));
        let Some(w) = made.words else {
            if !made.why.is_empty() && self.counts.blind.fetch_add(1, Relaxed) < 8 {
                red(&format!(
                    "texture pool reads: a module's pool reads report nothing ({}): a texture it alone reads through the pool is not made",
                    made.why
                ));
            }
            // SAFETY: per contract.
            return note(unsafe { self.demoted(ci, words, a, m) }, &made.why);
        };
        // SAFETY: per contract.
        let r = note(unsafe { self.demoted(ci, &w, a, m) }, &made.why);
        if r != 0 {
            return r;
        }
        let n = self.counts.reporting.fetch_add(1, Relaxed) + 1;
        self.counts.reads.fetch_add(made.sites as u64, Relaxed);
        if made.early != 0 {
            self.counts.early.fetch_add(1, Relaxed);
            let late = pool_reads(words, &self.pool_args(flags & !PN_PSO_PFB_EARLY)).words;
            if let Some(late) = late {
                let mut twin = 0;
                // SAFETY: per contract, into a place of our own.
                if unsafe { self.demoted(ci, &late, a, &mut twin) } == 0 && twin != 0 {
                    // SAFETY: the module just made.
                    pn_pso_twin_add(unsafe { *m }, twin, made.early);
                }
            } else {
                // no twin: the module without the mode serves every pipeline (late tests: correct, slower)
                // SAFETY: the module just made, which nothing uses yet.
                unsafe {
                    pn_pso_relay_forget(*m);
                    modmap::remove(*m);
                    (self.destroy)(self.c.device, *m, a);
                    *m = 0;
                    return note(self.demoted(ci, words, a, m), "");
                }
            }
        }
        if n.is_power_of_two() {
            let c = &self.counts;
            log(&format!(
                "texture pool reads: {n} modules report the pool IDs they read ({} reads given the code, {} pixel modules with early depth tests and a twin without, {} refused; DM_VK_POOL_FB=0 off)",
                c.reads.load(Relaxed),
                c.early.load(Relaxed),
                c.blind.load(Relaxed)
            ));
        }
        r
    }

    /// vkDestroyShaderModule, the module's twin with it.
    ///
    /// # Safety
    /// `m` is a module no pipeline is being made from.
    unsafe fn destroy(&self, m: u64, a: *const c_void) {
        let late = pn_pso_twin_take(m);
        pn_pso_relay_forget(m);
        modmap::remove(m);
        // SAFETY: per contract.
        unsafe {
            if late != 0 {
                modmap::remove(late);
                (self.destroy)(self.c.device, late, a);
            }
            (self.destroy)(self.c.device, m, a);
        }
    }
}

/// Makes a module of `words`; the driver's `VkResult` when it refused them.
pub fn create(words: &[u32]) -> Result<u64, i32> {
    let d = DRIVER.get().ok_or(-1)?;
    let ci = PnPsoModuleInfo {
        s_type: SHADER_MODULE_CREATE_INFO,
        p_next: std::ptr::null(),
        flags: 0,
        code_size: words.len() * 4,
        p_code: words.as_ptr(),
    };
    let mut m = 0;
    // SAFETY: a complete create info over live words.
    match unsafe { d.create(&ci, words, std::ptr::null(), &mut m) } {
        0 => Ok(m),
        r => Err(r),
    }
}

/// Destroys a module of [`create`] that no pipeline is being made from.
pub fn destroy(m: u64) {
    if let Some(d) = DRIVER.get().filter(|_| m != 0) {
        // SAFETY: the caller's module.
        unsafe { d.destroy(m, std::ptr::null()) };
    }
}

unsafe extern "C" fn hook_create(
    device: *mut c_void,
    ci: *const PnPsoModuleInfo,
    a: *const c_void,
    m: *mut u64,
) -> i32 {
    let Some(d) = DRIVER.get() else {
        return -1;
    };
    // SAFETY: the caller's create info.
    let info = unsafe { ci.as_ref() }.filter(|c| !c.p_code.is_null() && c.code_size >= 20);
    let Some(info) = info else {
        // SAFETY: the caller's own arguments.
        return unsafe { (d.create)(device, ci, a, m) };
    };
    // SAFETY: `code_size` readable bytes per Vulkan's contract.
    unsafe {
        let words = std::slice::from_raw_parts(info.p_code, info.code_size / 4);
        d.create(info, words, a, m)
    }
}

unsafe extern "C" fn hook_destroy(_: *mut c_void, m: u64, a: *const c_void) {
    if let Some(d) = DRIVER.get() {
        // SAFETY: the caller's module.
        unsafe { d.destroy(m, a) };
    }
}

/// The relay's own modules pass by the pool reads: it gives them their code itself.
unsafe extern "C" fn relay_make(w: *const u32, n: usize, out: *mut u64) -> i32 {
    let Some(d) = DRIVER.get() else {
        return -1;
    };
    let ci = PnPsoModuleInfo {
        s_type: SHADER_MODULE_CREATE_INFO,
        p_next: std::ptr::null(),
        flags: 0,
        code_size: n * 4,
        p_code: w,
    };
    // SAFETY: `n` readable words and a writable handle per the callback's contract.
    unsafe { d.last(&ci, std::slice::from_raw_parts(w, n), std::ptr::null(), out) }
}

unsafe extern "C" fn relay_drop(m: u64) {
    if let Some(d) = DRIVER.get() {
        modmap::remove(m);
        // SAFETY: a module of `relay_make`.
        unsafe { (d.destroy)(d.c.device, m, std::ptr::null()) };
    }
}

/// Puts the module functions of this file into the replay's table, over the ones there. Once, before any module is made
/// and after [`rt_pso::module::pn_module_open`], whose log it uses.
///
/// # Safety
/// `device` is readable; the two point to the table's `vkCreateShaderModule` and `vkDestroyShaderModule`, writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_modules_install(
    device: *const PnVkbModuleDevice,
    create: *mut *mut c_void,
    destroy: *mut *mut c_void,
) {
    // SAFETY: per contract.
    let (Some(c), Some(create), Some(destroy)) =
        (unsafe { (device.as_ref(), create.as_mut(), destroy.as_mut()) })
    else {
        return;
    };
    let lower64 = rt_pso::pn_pso_addr64_wanted(c.lower64, i32::from(c.int64)) != 0;
    log(&format!(
        "64-bit integers in shaders: the device {} shaderInt64; address-only ones {}",
        if c.int64 { "has" } else { "lacks" },
        if lower64 {
            "rewritten to 32-bit words"
        } else {
            "kept"
        }
    ));
    if create.is_null() || destroy.is_null() || DRIVER.get().is_some() {
        return;
    }
    // SAFETY: the table's entries, non-null, are these functions.
    let (next_create, next_destroy) = unsafe {
        (
            std::mem::transmute::<*mut c_void, Create>(*create),
            std::mem::transmute::<*mut c_void, Destroy>(*destroy),
        )
    };
    let _ = DRIVER.set(Driver {
        c: *c,
        create: next_create,
        destroy: next_destroy,
        lower64,
        counts: Counts::default(),
    });
    *create = hook_create as *mut c_void;
    *destroy = hook_destroy as *mut c_void;
    modmap::enable();
    super::table::forget_recent();
    pn_pso_relay_init(
        c.relay,
        c.report,
        c.max_vertex_out_components,
        c.max_fragment_in_components,
        Some(relay_make),
        Some(relay_drop),
        c.fold,
    );
}
