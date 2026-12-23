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
