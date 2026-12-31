// SPDX-License-Identifier: GPL-3.0-or-later
//! Replay entry points for the Hokkaido / Banana Native compute mesh port.
//! Only successful replay conversions contribute to the direct payload totals.

use super::{PnMemuLayout, pn_pso_memu_cs, pn_pso_memu_layout_of, put_text};
use core::ffi::{c_char, c_int};
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

static DIRECT: AtomicU64 = AtomicU64::new(0);
static FALLBACK: AtomicU64 = AtomicU64::new(0);

/// # Safety
/// Same buffer requirements as pn_pso_memu_layout_of.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_memu_layout_of(
    w: *const u32,
    nw: usize,
    layout: *mut PnMemuLayout,
    err: *mut c_char,
    errn: usize,
) -> c_int {
    // SAFETY: buffers pass through unchanged.
    unsafe { pn_pso_memu_layout_of(w, nw, layout, err, errn) }
}

/// # Safety
/// Same buffer requirements as vka_memu_cs_ex.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_memu_cs(
    w: *const u32,
    nw: usize,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: buffers pass through unchanged.
    unsafe { vka_memu_cs_ex(w, nw, 0, out_nw, err, errn) }
}

/// # Safety
/// Same buffer requirements as pn_pso_memu_cs. Free the returned module with free().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_memu_cs_ex(
    w: *const u32,
    nw: usize,
    flags: u32,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    let mut mode = 0;
    // SAFETY: the caller supplies the buffers and mode is writable.
    let out = unsafe { pn_pso_memu_cs(w, nw, flags, &mut mode, out_nw, err, errn) };
    if !out.is_null() {
        count(mode);
    }
    out
}

/// [`vka_memu_cs_ex`] for the replay's Rust.
pub fn compute_form(w: &[u32], direct: bool) -> Result<Vec<u32>, String> {
    let (module, mode) = super::compute::convert(w, direct)?;
    count(mode);
    Ok(module)
}

fn count(mode: u32) {
    match mode {
        0 => {}
        1 => _ = DIRECT.fetch_add(1, Relaxed),
        _ => _ = FALLBACK.fetch_add(1, Relaxed),
    }
}

/// # Safety
/// When n is nonzero, b must be writable for n bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_memu_stats_fmt(
    b: *mut c_char,
    n: usize,
    draws: u64,
    batches: u64,
    splits: u64,
    skipped: u64,
    prepared: u64,
    dropped: u64,
    barriers: u64,
) {
    static LAST_DIRECT: AtomicU64 = AtomicU64::new(0);
    static LAST_FALLBACK: AtomicU64 = AtomicU64::new(0);
    let direct = DIRECT.load(Relaxed);
    let fallback = FALLBACK.load(Relaxed);
    let last_direct = LAST_DIRECT.swap(direct, Relaxed);
    let last_fallback = LAST_FALLBACK.swap(fallback, Relaxed);
    if draws == 0 && batches == 0 && direct == last_direct && fallback == last_fallback {
        // SAFETY: b has n bytes, including the terminator when n > 0.
        unsafe { put_text(b, n, "") };
        return;
    }
    let average = if batches == 0 {
        0.0
    } else {
        draws as f64 / batches as f64
    };
    let line = format!(
        "mesh draws through compute: {draws} draws in {batches} batches ({average:.1} a batch), \
         {splits} render passes split for one, {skipped} not prepared; {prepared} draws prepared past a game barrier \
         (DM_VK_MESH_EMU_BAR), {dropped} of them dropped at a barrier that ended the pass; \
         {barriers} compute barriers besides one full barrier a batch; direct payload {direct} direct, {fallback} fallback"
    );
    // SAFETY: put_text truncates to the supplied buffer and terminates it.
    unsafe { put_text(b, n, &line) };
}

#[test]
fn replay_stats() {
    fn stats(buf: &mut [u8], draws: u64, batches: u64) -> &str {
        // SAFETY: the whole slice is writable, including when empty.
        unsafe {
            vka_memu_stats_fmt(
                buf.as_mut_ptr().cast(),
                buf.len(),
                draws,
                batches,
                3,
                4,
                5,
                6,
                7,
            );
        }
        if buf.is_empty() {
            return "";
        }
        std::ffi::CStr::from_bytes_until_nul(buf)
            .unwrap()
            .to_str()
            .unwrap()
    }

    let mut buf = [0xff; 512];
    assert_eq!(stats(&mut buf, 0, 0), "");
    DIRECT.fetch_add(2, Relaxed);
    FALLBACK.fetch_add(1, Relaxed);
    assert!(stats(&mut buf, 0, 0).ends_with("direct payload 2 direct, 1 fallback"));
    assert_eq!(stats(&mut buf, 0, 0), "");
    assert_eq!(
        stats(&mut buf, 5, 2),
        "mesh draws through compute: 5 draws in 2 batches (2.5 a batch), \
        3 render passes split for one, 4 not prepared; 5 draws prepared past a game barrier \
        (DM_VK_MESH_EMU_BAR), 6 of them dropped at a barrier that ended the pass; \
        7 compute barriers besides one full barrier a batch; direct payload 2 direct, 1 fallback"
    );
    buf.fill(0xff);
    assert_eq!(stats(&mut buf[..5], 1, 0), "mesh");
    assert_eq!(buf[5], 0xff);
    DIRECT.fetch_add(1, Relaxed);
    stats(&mut [], 0, 0);
    assert_eq!(stats(&mut buf, 0, 0), "");
}
