// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The replay's SPIR-V rewrites with their Rust twins beside them. Each `pn_pso_sh_*` takes the C function (from
//! `engine/gfx/vk_android/vka_spvpatch.c`) and a mode:
//! - 0: the C function alone, as before;
//! - 1: shadow: the C function's result is used, the Rust one is made too and compared byte for byte (and the
//!   reason of a refusal), each difference counted per rewrite;
//! - 2: the Rust function alone; its result is copied into `malloc`'d memory, so the caller frees it with `free` as
//!   it frees the C function's.
//!
//! The counts are read by [`pn_pso_shadow_line`] for the replay's pipeline summary.

use core::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicU64, Ordering};

unsafe extern "C" {
    fn malloc(size: usize) -> *mut c_void;
}

const NAMES: [&str; 8] = [
    "spec_freeze",
    "dual_src",
    "fout_comps",
    "precise_depth",
    "vin_retype",
    "subgroup_rows",
    "has_cap",
    "pool_fb",
];
static COMPARED: [AtomicU64; NAMES.len()] = [const { AtomicU64::new(0) }; NAMES.len()];
static DIFFER: [AtomicU64; NAMES.len()] = [const { AtomicU64::new(0) }; NAMES.len()];
static USED_RUST: AtomicU64 = AtomicU64::new(0);

fn count(pass: usize, same: bool) {
    COMPARED[pass].fetch_add(1, Ordering::Relaxed);
    if !same {
        DIFFER[pass].fetch_add(1, Ordering::Relaxed);
    }
}

/// `words` copied into `malloc`'d memory (null when empty or out of memory), its length into `*out_nw`.
///
/// # Safety
/// `out_nw` must be null or point to a writable `usize`.
unsafe fn to_c(words: &[u32], out_nw: *mut usize) -> *mut u32 {
    // SAFETY: per contract.
    let p = unsafe { copy_c(words, out_nw) };
    if !p.is_null() {
        USED_RUST.fetch_add(1, Ordering::Relaxed);
    }
    p
}

/// As [`to_c`], not counted as a rewrite made in Rust.
///
/// # Safety
/// As [`to_c`].
unsafe fn copy_c(words: &[u32], out_nw: *mut usize) -> *mut u32 {
    if words.is_empty() {
        return core::ptr::null_mut();
    }
    // SAFETY: plain allocation; checked for null below.
    let p = unsafe { malloc(words.len() * 4) }.cast::<u32>();
    if p.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: `p` has room for `words.len()` words and does not overlap `words`.
    unsafe { core::ptr::copy_nonoverlapping(words.as_ptr(), p, words.len()) };
    if !out_nw.is_null() {
        // SAFETY: non-null and writable per contract.
        unsafe { *out_nw = words.len() };
    }
    p
}

/// The C result as words (empty for null).
///
/// # Safety
/// `p` must be null or point to `n` readable words.
unsafe fn c_words<'a>(p: *const u32, n: usize) -> &'a [u32] {
    if p.is_null() {
        &[]
    } else {
        // SAFETY: per contract.
        unsafe { core::slice::from_raw_parts(p, n) }
    }
}

/// The text the C function wrote into `err` on a refusal: up to its NUL, at most `errn` bytes (empty when null).
///
/// # Safety
/// `err` must be null or point to `errn` readable bytes.
unsafe fn c_text<'a>(err: *const c_char, errn: usize) -> &'a [u8] {
    if err.is_null() || errn == 0 {
        return b"";
    }
    // SAFETY: per contract.
    let b = unsafe { core::slice::from_raw_parts(err.cast::<u8>(), errn) };
    &b[..b.iter().position(|&c| c == 0).unwrap_or(errn)]
}

/// The C result's words: `*out_nw` of them when the result and `out_nw` are not null, else none.
///
/// # Safety
/// `o` must be null or the C function's result with `*out_nw` words.
unsafe fn c_result<'a>(o: *const u32, out_nw: *const usize) -> &'a [u32] {
    if o.is_null() || out_nw.is_null() {
        &[]
    } else {
        // SAFETY: per contract.
        unsafe { c_words(o, *out_nw) }
    }
}

/// `why` into `err` as `snprintf` would.
///
/// # Safety
/// `err` must be null or point to `errn` writable bytes.
unsafe fn put_text(err: *mut c_char, errn: usize, why: &str) {
    if err.is_null() || errn == 0 {
        return;
    }
    let n = why.len().min(errn - 1);
    // SAFETY: `err` has room for `errn` > `n` bytes.
    unsafe {
        core::ptr::copy_nonoverlapping(why.as_ptr(), err.cast::<u8>(), n);
        *err.add(n) = 0;
    }
}

/// Whether `why`, cut to `errn` bytes with its NUL as `snprintf` cuts it, is the C function's text `ce`.
fn same_text(why: &str, ce: &[u8], errn: usize) -> bool {
    errn == 0 || why.as_bytes()[..why.len().min(errn - 1)] == *ce
}

/// The words of a module given as C words.
///
/// # Safety
/// `w` must be null or point to `nw` readable words.
unsafe fn input<'a>(w: *const u32, nw: usize) -> &'a [u32] {
    // SAFETY: per contract.
    unsafe { c_words(w, nw) }
}

pub type PnPsoSpecFreezeFn =
    unsafe extern "C" fn(*const u32, usize, u32, u32, *mut usize) -> *mut u32;
pub type PnPsoPoolFbFn = unsafe extern "C" fn(
    *const u32,
    usize,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    *mut usize,
    *mut c_int,
    *mut c_int,
    *mut c_char,
    usize,
) -> *mut u32;
pub type PnPsoDualSrcFn =
    unsafe extern "C" fn(*const u32, usize, *mut usize, *mut c_char, usize) -> *mut u32;
pub type PnPsoFoutCompsFn = unsafe extern "C" fn(*const u32, usize, *mut u8) -> c_int;
pub type PnPsoPreciseDepthFn = unsafe extern "C" fn(*const u32, usize, *mut usize) -> *mut u32;
pub type PnPsoHasCapFn = unsafe extern "C" fn(*const u32, usize, u32) -> c_int;
pub type PnPsoSubgroupRowsFn = unsafe extern "C" fn(*const u32, usize) -> c_int;
pub type PnPsoVinRetypeFn =
    unsafe extern "C" fn(*const u32, usize, u32, u32, *mut usize, *mut c_char, usize) -> *mut u32;

/// `vka_spv_spec_freeze` (`c`) in `mode` 0, 1 or 2.
///
/// # Safety
/// The arguments are those of `vka_spv_spec_freeze`; `c` must be that function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_sh_spec_freeze(
    c: PnPsoSpecFreezeFn,
    w: *const u32,
    nw: usize,
    spec_id: u32,
    value: u32,
    out_nw: *mut usize,
    mode: c_int,
) -> *mut u32 {
    if mode == 2 {
        // SAFETY: per contract.
        let r = std::panic::catch_unwind(|| {
            crate::spec_freeze(unsafe { input(w, nw) }, spec_id, value)
        });
        // SAFETY: `out_nw` per contract.
        return match r {
            Ok(Some(o)) => unsafe { to_c(&o, out_nw) },
            _ => core::ptr::null_mut(),
        };
    }
    // SAFETY: the C function with its own arguments.
    let o = unsafe { c(w, nw, spec_id, value, out_nw) };
    if mode == 1 {
        // SAFETY: per contract; the C result has `*out_nw` words when not null.
        let (module, cw) = unsafe { (input(w, nw), c_result(o, out_nw)) };
        let same = std::panic::catch_unwind(|| crate::spec_freeze(module, spec_id, value))
            .is_ok_and(|r| match r {
                Some(r) => !o.is_null() && r == cw,
                None => o.is_null(),
            });
        count(0, same);
    }
    o
}

/// `vka_spv_dual_src` (`c`) in `mode` 0, 1 or 2.
///
/// # Safety
/// The arguments are those of `vka_spv_dual_src`; `c` must be that function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_sh_dual_src(
    c: PnPsoDualSrcFn,
    w: *const u32,
    nw: usize,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
    mode: c_int,
) -> *mut u32 {
    if mode == 2 {
        // SAFETY: per contract.
        let r = std::panic::catch_unwind(|| crate::dual_src(unsafe { input(w, nw) }));
        // SAFETY: `out_nw`, `err` per contract.
        return match r {
            Ok(Ok(o)) => unsafe { to_c(&o, out_nw) },
            Ok(Err(why)) => {
                unsafe { put_text(err, errn, &why) };
                core::ptr::null_mut()
            }
            Err(_) => {
                unsafe { put_text(err, errn, "rt-pso panicked") };
                core::ptr::null_mut()
            }
        };
    }
    // SAFETY: the C function with its own arguments.
    let o = unsafe { c(w, nw, out_nw, err, errn) };
    if mode == 1 {
        // SAFETY: per contract.
        let (module, cw, ce) = unsafe {
            (
                input(w, nw),
                c_result(o, out_nw),
                if o.is_null() { c_text(err, errn) } else { b"" },
            )
        };
        let same = std::panic::catch_unwind(|| crate::dual_src(module)).is_ok_and(|r| match r {
            Ok(r) => !o.is_null() && r == cw,
            Err(why) => o.is_null() && same_text(&why, ce, errn),
        });
        count(1, same);
    }
    o
}

/// `vka_spv_pool_fb` (`c`) in `mode` 0, 1 or 2: the texture pool's read feedback (`crate::pool_fb`). `mode` comes
/// second here (the others take it last) so the C call keeps its line's statements where they were. With
/// `DM_VK_POS_INVARIANT` (the init's bit 2, value 4, [`crate::pn_pso_relay_init`]) a module with a position output
/// is first given [`crate::pos_invariant`]: the pool feedback rewrites those words, and when it leaves them (no pool
/// reads, or refused: `err` keeps why, logged here for the first 8 as the C logs a refusal) they are returned as
/// they are, with no sites and no early tests.
///
/// # Safety
/// The arguments are those of `vka_spv_pool_fb`; `c` must be that function. `sites` and `early` may be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_sh_pfb(
    c: PnPsoPoolFbFn,
    mode: c_int,
    w: *const u32,
    nw: usize,
    set: u32,
    tex_binding: u32,
    fb_set: u32,
    fb_binding: u32,
    flags: u32,
    alpha_spec: u32,
    out_nw: *mut usize,
    sites: *mut c_int,
    early: *mut c_int,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    let inv = if crate::relay_cache::pos_invariant_on() {
        // SAFETY: per contract.
        crate::pos_invariant::pos_invariant_made(unsafe { input(w, nw) })
    } else {
        None
    };
    let (w, nw) = inv.as_ref().map_or((w, nw), |v| (v.as_ptr(), v.len()));
    // SAFETY: per contract, `w` now possibly the invariant words, live until the end.
    let o = unsafe {
        sh_pfb(c, mode, w, nw, set, tex_binding, fb_set, fb_binding, flags, alpha_spec, out_nw, sites, early, err, errn)
    };
    match &inv {
        Some(v) if o.is_null() => {
            // SAFETY: `err` per contract.
            let why = unsafe { c_text(err, errn) };
            if !why.is_empty() && REFUSED.fetch_add(1, Ordering::Relaxed) < 8 {
                use std::io::Write as _;
                let line = format!(
                    "[dm] [RED] vk: texture pool reads: a module's pool reads report nothing ({}): a texture it alone reads through the pool is not made\n",
                    String::from_utf8_lossy(why)
                );
                let _ = std::io::stderr().write_all(line.as_bytes());
            }
            // SAFETY: null or writable per contract.
            unsafe {
                if !sites.is_null() {
                    *sites = 0;
                }
                if !early.is_null() {
                    *early = 0;
                }
                copy_c(v, out_nw)
            }
        }
        _ => o,
    }
}

/// Refusals of modules returned with their position invariant (the C logs only those it gets null for).
static REFUSED: AtomicU64 = AtomicU64::new(0);

/// [`pn_pso_sh_pfb`] without the position invariance.
#[allow(clippy::too_many_arguments)]
unsafe fn sh_pfb(
    c: PnPsoPoolFbFn,
    mode: c_int,
    w: *const u32,
    nw: usize,
    set: u32,
    tex_binding: u32,
    fb_set: u32,
    fb_binding: u32,
    flags: u32,
    alpha_spec: u32,
    out_nw: *mut usize,
    sites: *mut c_int,
    early: *mut c_int,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    let a = crate::PoolFbArgs {
        set,
        tex_binding,
        fb_set,
        fb_binding,
        flags,
        alpha_spec,
    };
    let put = |s: c_int, e: c_int| {
        // SAFETY: null or writable per contract.
        unsafe {
            if !sites.is_null() {
                *sites = s;
            }
            if !early.is_null() {
                *early = e;
            }
        }
    };
    if mode == 2 {
        // SAFETY: per contract.
        let r = std::panic::catch_unwind(|| crate::pool_fb(unsafe { input(w, nw) }, &a));
        put(0, 0);
        // SAFETY: `err` per contract (the C clears it first too).
        unsafe { put_text(err, errn, "") };
        // SAFETY: `out_nw`, `err` per contract.
        return match r {
            Ok(Ok(Some(o))) => {
                put(o.sites, o.early);
                unsafe { to_c(&o.words, out_nw) }
            }
            Ok(Ok(None)) => {
                unsafe { put_text(err, errn, "") };
                core::ptr::null_mut()
            }
            Ok(Err(why)) => {
                unsafe { put_text(err, errn, &why) };
                core::ptr::null_mut()
            }
            Err(_) => {
                unsafe { put_text(err, errn, "rt-pso panicked") };
                core::ptr::null_mut()
            }
        };
    }
    let (mut cs, mut ce) = (0, 0);
    // SAFETY: the C function with its own arguments (its sites and early read here, then given on).
    let o = unsafe {
        c(
            w,
            nw,
            set,
            tex_binding,
            fb_set,
            fb_binding,
            flags,
            alpha_spec,
            out_nw,
            &mut cs,
            &mut ce,
            err,
            errn,
        )
    };
    put(cs, ce);
    if mode == 1 {
        // SAFETY: per contract.
        let (module, cw, ct) = unsafe {
            (
                input(w, nw),
                c_result(o, out_nw),
                if o.is_null() { c_text(err, errn) } else { b"" },
            )
        };
        let same = std::panic::catch_unwind(|| crate::pool_fb(module, &a)).is_ok_and(|r| match r {
            Ok(Some(r)) => !o.is_null() && r.words == cw && r.sites == cs && r.early == ce,
            Ok(None) => o.is_null() && ct.is_empty(),
            Err(why) => o.is_null() && !ct.is_empty() && same_text(&why, ct, errn),
        });
        count(7, same);
    }
    o
}

/// A pixel shader module's scans in one call: its output components into `fcomp` (when not null), as
/// [`pn_pso_sh_fout_comps`] with `c` = `vka_spv_fout_comps` in `mode` 0, 1 or 2, and, when `note`, its facts for the
/// pass planner under `key` ([`crate::pn_pso_facts_note`]). Returns what the output components call returns (0
/// without `fcomp`).
///
/// # Safety
/// As [`pn_pso_sh_fout_comps`]; `fcomp` may be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_sh_fs_scan(
    c: PnPsoFoutCompsFn,
    w: *const u32,
    nw: usize,
    fcomp: *mut u8,
    key: u64,
    note: bool,
    mode: c_int,
) -> c_int {
    if note {
        // SAFETY: per contract.
        unsafe { crate::pn_pso_facts_note(key, w, nw) };
    }
    if fcomp.is_null() {
        return 0;
    }
    // SAFETY: per contract.
    unsafe { pn_pso_sh_fout_comps(c, w, nw, fcomp, mode) }
}

/// `vka_spv_fout_comps` (`c`) in `mode` 0, 1 or 2.
///
/// # Safety
/// The arguments are those of `vka_spv_fout_comps`; `c` must be that function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_sh_fout_comps(
    c: PnPsoFoutCompsFn,
    w: *const u32,
    nw: usize,
    comp: *mut u8,
    mode: c_int,
) -> c_int {
    if mode == 2 {
        // SAFETY: per contract.
        return unsafe { crate::pn_pso_fout_comps(w, nw, comp) };
    }
    // SAFETY: the C function with its own arguments.
    let r = unsafe { c(w, nw, comp) };
    if mode == 1 {
        // SAFETY: per contract; `comp` holds 8 bytes.
        let (module, cm) = unsafe { (input(w, nw), core::slice::from_raw_parts(comp, 8)) };
        let same = std::panic::catch_unwind(|| crate::fout_comps(module)).is_ok_and(|m| match m {
            Some(m) => r == 0 && m[..] == cm[..],
            None => r != 0, // (on -1 the caller takes the full mask)
        });
        count(2, same);
    }
    r
}

/// `vka_spv_precise_depth` (`c`) in `mode` 0, 1 or 2.
///
/// # Safety
/// The arguments are those of `vka_spv_precise_depth`; `c` must be that function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_sh_precise_depth(
    c: PnPsoPreciseDepthFn,
    w: *const u32,
    nw: usize,
    out_nw: *mut usize,
    mode: c_int,
) -> *mut u32 {
    if mode == 2 {
        // SAFETY: per contract.
        let r = std::panic::catch_unwind(|| crate::precise_depth(unsafe { input(w, nw) }));
        // SAFETY: `out_nw` per contract.
        return match r {
            Ok(Some(o)) => unsafe { to_c(&o, out_nw) },
            _ => core::ptr::null_mut(),
        };
    }
    // SAFETY: the C function with its own arguments.
    let o = unsafe { c(w, nw, out_nw) };
    if mode == 1 {
        // SAFETY: per contract.
        let (module, cw) = unsafe { (input(w, nw), c_result(o, out_nw)) };
        let same =
            std::panic::catch_unwind(|| crate::precise_depth(module)).is_ok_and(|r| match r {
                Some(r) => !o.is_null() && r == cw,
                None => o.is_null(),
            });
        count(3, same);
    }
    o
}

/// `vka_spv_vin_retype` (`c`) in `mode` 0, 1 or 2.
///
/// # Safety
/// The arguments are those of `vka_spv_vin_retype`; `c` must be that function.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_pso_sh_vin_retype(
    c: PnPsoVinRetypeFn,
    w: *const u32,
    nw: usize,
    umask: u32,
    smask: u32,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
    mode: c_int,
) -> *mut u32 {
    if mode == 2 {
        // SAFETY: per contract.
        let r =
            std::panic::catch_unwind(|| crate::vin_retype(unsafe { input(w, nw) }, umask, smask));
        // SAFETY: `out_nw`, `err` per contract.
        return match r {
            Ok(Ok(o)) => unsafe { to_c(&o, out_nw) },
            Ok(Err(why)) => {
                unsafe { put_text(err, errn, &why) };
                core::ptr::null_mut()
            }
            Err(_) => {
                unsafe { put_text(err, errn, "rt-pso panicked") };
                core::ptr::null_mut()
            }
        };
    }
    // SAFETY: the C function with its own arguments.
    let o = unsafe { c(w, nw, umask, smask, out_nw, err, errn) };
    if mode == 1 {
        // SAFETY: per contract.
        let (module, cw, ce) = unsafe {
            (
                input(w, nw),
                c_result(o, out_nw),
                if o.is_null() { c_text(err, errn) } else { b"" },
            )
        };
        let same =
            std::panic::catch_unwind(|| crate::vin_retype(module, umask, smask)).is_ok_and(|r| {
                match r {
                    Ok(r) => !o.is_null() && r == cw,
                    Err(why) => o.is_null() && same_text(&why, ce, errn),
                }
            });
        count(4, same);
    }
    o
}

/// `vka_spv_subgroup_rows` (`c`) in `mode` 0, 1 or 2.
///
/// # Safety
/// The arguments are those of `vka_spv_subgroup_rows`; `c` must be that function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_sh_subgroup_rows(
    c: PnPsoSubgroupRowsFn,
    w: *const u32,
    nw: usize,
    mode: c_int,
) -> c_int {
    if mode == 2 {
        // SAFETY: per contract.
        return unsafe { crate::pn_pso_subgroup_rows(w, nw) };
    }
    // SAFETY: the C function with its own arguments.
    let r = unsafe { c(w, nw) };
    if mode == 1 {
        // SAFETY: per contract.
        let module = unsafe { input(w, nw) };
        let same = std::panic::catch_unwind(|| crate::subgroup_rows(module))
            .is_ok_and(|x| i32::from(x) == r);
        count(5, same);
    }
    r
}

/// `vka_spv_has_cap` (`c`) in `mode` 0, 1 or 2.
///
/// # Safety
/// The arguments are those of `vka_spv_has_cap`; `c` must be that function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_sh_has_cap(
    c: PnPsoHasCapFn,
    w: *const u32,
    nw: usize,
    cap: u32,
    mode: c_int,
) -> c_int {
    if mode == 2 {
        // SAFETY: per contract.
        return unsafe { crate::pn_pso_has_cap(w, nw, cap) };
    }
    // SAFETY: the C function with its own arguments.
    let r = unsafe { c(w, nw, cap) };
    if mode == 1 {
        // SAFETY: per contract.
        let module = unsafe { input(w, nw) };
        let same = std::panic::catch_unwind(|| crate::has_cap(module, cap))
            .is_ok_and(|x| i32::from(x) == r);
        count(6, same);
    }
    r
}

/// The shadow's counts as one line for the replay's pipeline summary, into `out` (`n` bytes, NUL-terminated, cut to
/// fit); an empty string when nothing was compared or made in Rust. Returns the length written.
///
/// # Safety
/// `out` must be null or point to `n` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_shadow_line(out: *mut c_char, n: usize) -> usize {
    let mut s = String::new();
    let total: u64 = COMPARED.iter().map(|c| c.load(Ordering::Relaxed)).sum();
    if total > 0 {
        let differ: u64 = DIFFER.iter().map(|c| c.load(Ordering::Relaxed)).sum();
        s = format!(
            "; shader rewrites compared with Rust (DM_VK_SPV_RT=1): {total}, {differ} differ"
        );
        for (k, name) in NAMES.iter().enumerate() {
            let d = DIFFER[k].load(Ordering::Relaxed);
            if d > 0 {
                s.push_str(&format!(
                    " ({name} {d} of {})",
                    COMPARED[k].load(Ordering::Relaxed)
                ));
            }
        }
        let by: Vec<String> = NAMES
            .iter()
            .zip(&COMPARED)
            .map(|(name, c)| (name, c.load(Ordering::Relaxed)))
            .filter(|&(_, c)| c > 0)
            .map(|(name, c)| format!("{name} {c}"))
            .collect();
        s.push_str(&format!(" [{}]", by.join(", ")));
    }
    // the vertex stage pool read relay's counts ride on the same line (crate::relay_cache)
    s.push_str(&crate::relay_cache::relay_summary());
    let rust = USED_RUST.load(Ordering::Relaxed);
    if rust > 0 {
        s.push_str(&format!(
            "; {rust} shader module rewrite(s) made in Rust (DM_VK_SPV_RT=2)"
        ));
    }
    // SAFETY: per contract.
    unsafe { put_text(out, n, &s) };
    if out.is_null() {
        0
    } else {
        s.len().min(n.saturating_sub(1))
    }
}
