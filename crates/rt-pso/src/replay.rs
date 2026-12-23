// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Replay adapters returning modules that C can free.

use core::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicU64, Ordering};

unsafe extern "C" {
    fn malloc(size: usize) -> *mut c_void;
}

/// `words` copied into `malloc`'d memory (null when empty or out of memory), its length into `*out_nw`.
///
/// # Safety
/// `out_nw` must be null or point to a writable `usize`.
pub(crate) unsafe fn to_c(words: &[u32], out_nw: *mut usize) -> *mut u32 {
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
pub(crate) unsafe fn c_words<'a>(p: *const u32, n: usize) -> &'a [u32] {
    if p.is_null() {
        &[]
    } else {
        // SAFETY: per contract.
        unsafe { core::slice::from_raw_parts(p, n) }
    }
}

/// `why` into `err` as `snprintf` would.
///
/// # Safety
/// `err` must be null or point to `errn` writable bytes.
pub(crate) unsafe fn put_text(err: *mut c_char, errn: usize, why: &str) {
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

/// Returns a module owned by the caller (release with free), or null.
/// # Safety
/// w must contain nw readable words. Non-null outputs must be writable for their stated sizes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_spec_freeze_alloc(
    w: *const u32,
    nw: usize,
    spec_id: u32,
    value: u32,
    out_nw: *mut usize,
) -> *mut u32 {
    // SAFETY: per contract.
    let r =
        std::panic::catch_unwind(|| crate::spec_freeze(unsafe { c_words(w, nw) }, spec_id, value));
    // SAFETY: `out_nw` per contract.
    match r {
        Ok(Some(o)) => unsafe { to_c(&o, out_nw) },
        _ => core::ptr::null_mut(),
    }
}

/// Returns a module owned by the caller (release with free), or null.
/// # Safety
/// w must contain nw readable words. Non-null outputs must be writable for their stated sizes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_dual_src_alloc(
    w: *const u32,
    nw: usize,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: per contract.
    let r = std::panic::catch_unwind(|| crate::dual_src(unsafe { c_words(w, nw) }));
    // SAFETY: `out_nw`, `err` per contract.
    match r {
        Ok(Ok(o)) => {
            // SAFETY: the caller provides writable length and error buffers.
            let result = unsafe { to_c(&o, out_nw) };
            if result.is_null() {
                unsafe { put_text(err, errn, "out of memory") };
            }
            result
        }
        Ok(Err(why)) => {
            unsafe { put_text(err, errn, &why) };
            core::ptr::null_mut()
        }
        Err(_) => {
            unsafe { put_text(err, errn, "rt-pso panicked") };
            core::ptr::null_mut()
        }
    }
}

/// Record fragment facts even when no component mask was requested.
/// # Safety
/// w must contain nw readable words and fcomp must be null or writable for eight bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_fs_scan(
    w: *const u32,
    nw: usize,
    fcomp: *mut u8,
    key: u64,
    note: bool,
) -> c_int {
    if note {
        // SAFETY: per contract.
        unsafe { crate::pn_pso_facts_note(key, w, nw) };
    }
    if fcomp.is_null() {
        return 0;
    }
    // SAFETY: per contract.
    unsafe { crate::pn_pso_fout_comps(w, nw, fcomp) }
}

/// What [`pool_reads`] made of a module.
#[derive(Default)]
pub struct PoolReads {
    /// The module to make in its place, if any.
    pub words: Option<Vec<u32>>,
    pub sites: c_int,
    /// Given early depth tests: a kind of [`crate::PoolFbOut::early`].
    pub early: c_int,
    /// Why its pool reads report nothing; empty: they do, or there are none.
    pub why: String,
}

/// Texture pool feedback. With
/// `DM_VK_POS_INVARIANT` (the init's bit 2, value 4, [`crate::pn_pso_relay_init`]) a module with a position output
/// is first given [`crate::pos_invariant`]: the pool feedback rewrites those words, and when it leaves them (no pool
/// reads, or refused: `why`, logged here for the first 8 as the replay logs a refusal) they are returned as
/// they are, with no sites and no early tests.
pub fn pool_reads(words: &[u32], args: &crate::PoolFbArgs) -> PoolReads {
    static REFUSED: AtomicU64 = AtomicU64::new(0);
    let inv = crate::pos_invariant::pos_invariant_if_on(words);
    let result = std::panic::catch_unwind(|| crate::pool_fb(inv.as_deref().unwrap_or(words), args))
        .unwrap_or_else(|_| Err("rt-pso panicked".into()));
    let (made, why) = match result {
        Ok(made) => (made, String::new()),
        Err(why) => (None, why),
    };
    if inv.is_some() && !why.is_empty() && REFUSED.fetch_add(1, Ordering::Relaxed) < 8 {
        use std::io::Write as _;
        let _ = writeln!(
            std::io::stderr(),
            "[dm] [RED] vk: texture pool reads: a module's pool reads report nothing ({why}): a texture it alone reads through the pool is not made"
        );
    }
    match made {
        Some(o) => PoolReads {
            words: Some(o.words),
            sites: o.sites,
            early: o.early,
            why,
        },
        None => PoolReads {
            words: inv,
            why,
            ..PoolReads::default()
        },
    }
}

/// [`pool_reads`] for C. Returns a module owned by the caller (release with free), or null.
/// # Safety
/// module must contain word_count readable words. Non-null outputs must be writable for their stated lengths.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_pso_pool_fb_alloc(
    module: *const u32,
    word_count: usize,
    set: u32,
    tex_binding: u32,
    fb_set: u32,
    fb_binding: u32,
    flags: u32,
    alpha_spec: u32,
    output_count: *mut usize,
    sites: *mut c_int,
    early: *mut c_int,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    let args = crate::PoolFbArgs {
        set,
        tex_binding,
        fb_set,
        fb_binding,
        flags,
        alpha_spec,
    };
    // SAFETY: the caller supplies word_count readable words; all output slots are null or writable.
    unsafe {
        let made = pool_reads(c_words(module, word_count), &args);
        let words = made.words.as_deref();
        let ptr = words.map_or(core::ptr::null_mut(), |v| to_c(v, output_count));
        let lost = words.is_some() && ptr.is_null();
        if !sites.is_null() {
            *sites = if lost { 0 } else { made.sites };
        }
        if !early.is_null() {
            *early = if lost { 0 } else { made.early };
        }
        put_text(err, errn, if lost { "out of memory" } else { &made.why });
        ptr
    }
}

/// Returns a module owned by the caller (release with free), or null.
/// # Safety
/// module must contain word_count readable words. Non-null outputs must be writable for their stated lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_precise_depth_alloc(
    module: *const u32,
    word_count: usize,
    output_count: *mut usize,
) -> *mut u32 {
    // SAFETY: per contract.
    let r =
        std::panic::catch_unwind(|| crate::precise_depth(unsafe { c_words(module, word_count) }));
    // SAFETY: `output_count` per contract.
    match r {
        Ok(Some(o)) => unsafe { to_c(&o, output_count) },
        _ => core::ptr::null_mut(),
    }
}
/// Returns a module owned by the caller (release with free), or null.
/// # Safety
/// w must contain nw readable words. Non-null outputs must be writable for their stated lengths.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_pso_vin_retype_alloc(
    w: *const u32,
    nw: usize,
    umask: u32,
    smask: u32,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: per contract.
    let r = std::panic::catch_unwind(|| crate::vin_retype(unsafe { c_words(w, nw) }, umask, smask));
    // SAFETY: `out_nw`, `err` per contract.
    match r {
        Ok(Ok(o)) => unsafe {
            let p = to_c(&o, out_nw);
            if p.is_null() {
                put_text(err, errn, "out of memory");
            }
            p
        },
        Ok(Err(why)) => {
            unsafe { put_text(err, errn, &why) };
            core::ptr::null_mut()
        }
        Err(_) => {
            unsafe { put_text(err, errn, "rt-pso panicked") };
            core::ptr::null_mut()
        }
    }
}

/// Add transform feedback to a vertex module. Free the result with free.
/// # Safety
/// w holds nw words, layout is readable, and non-null outputs are writable for their stated sizes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_xfb_alloc(
    w: *const u32,
    nw: usize,
    layout: *const crate::tf::PnTfLayout,
    max_loc: u32,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: inputs and output buffers are valid per contract.
    unsafe {
        put_text(err, errn, "");
        if layout.is_null() {
            put_text(err, errn, "missing layout");
            return core::ptr::null_mut();
        }
        let result = std::panic::catch_unwind(|| crate::tf::xfb(c_words(w, nw), &*layout, max_loc));
        match result {
            Ok(Ok(words)) => {
                let p = to_c(&words, out_nw);
                if !p.is_null() {
                    return p;
                }
                put_text(err, errn, "no memory");
            }
            Ok(Err(why)) => put_text(err, errn, &why),
            Err(_) => put_text(err, errn, "transform feedback rewrite failed"),
        }
        core::ptr::null_mut()
    }
}
