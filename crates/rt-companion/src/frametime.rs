// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! One present-thread writer, concurrent graph readers. Publish each interval
//! before its count. A reader racing a wrap may see a newer sample in that slot.
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};

pub(crate) const CAP: usize = 512; // PN_FT_CAP
static SAMPLES: [AtomicU32; CAP] = [const { AtomicU32::new(0) }; CAP];
static WRITTEN: AtomicU64 = AtomicU64::new(0);
static LAST: AtomicU64 = AtomicU64::new(0);
static HAVE_LAST: AtomicBool = AtomicBool::new(false);

#[unsafe(no_mangle)]
pub extern "C" fn pn_ft_push(now_ns: u64) {
    let last = LAST.load(Relaxed);
    LAST.store(now_ns, Relaxed);
    if !HAVE_LAST.load(Relaxed) {
        HAVE_LAST.store(true, Relaxed);
        return;
    }
    // A clock reversal or pause starts a new interval.
    let Some(delta) = now_ns.checked_sub(last) else {
        return;
    };
    if delta > 1_000_000_000 {
        return;
    }
    let w = WRITTEN.load(Relaxed);
    SAMPLES[w as usize % CAP].store(((delta + 500) / 1000) as u32, Relaxed);
    WRITTEN.store(w.wrapping_add(1), Release);
}

#[cfg(unix)]
#[unsafe(no_mangle)]
pub extern "C" fn pn_ft_note() {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: ts is writable for the duration of the call.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) } == 0 {
        pn_ft_push(ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64);
    }
}

/// # Safety
/// A non-null output must hold min(n, PN_FT_CAP) writable floats for positive n.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_ft_read(out: *mut f32, n: i32) -> i32 {
    if out.is_null() || n <= 0 {
        return 0;
    }
    let w = WRITTEN.load(Acquire);
    let count = w.min(CAP as u64).min(n as u64);
    for (i, seq) in (w - count..w).enumerate() {
        let us = SAMPLES[seq as usize % CAP].load(Relaxed);
        // SAFETY: i < count <= min(n, CAP). The output may be uninitialized.
        unsafe { out.add(i).write(us as f32 / 1000.0) };
    }
    count as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_ft_written() -> u64 {
    WRITTEN.load(Acquire)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_ft_reset() {
    WRITTEN.store(0, Release);
    HAVE_LAST.store(false, Relaxed);
}

#[test]
fn recent_intervals() {
    pn_ft_reset();
    assert_eq!(pn_ft_written(), 0);
    pn_ft_push(0);
    assert_eq!(pn_ft_written(), 0);
    for i in 1..=CAP as u64 + 2 {
        pn_ft_push(i * (i + 1) * 500);
    }
    assert_eq!(pn_ft_written(), CAP as u64 + 2);
    let mut out = [0.0; CAP];
    // SAFETY: out holds CAP writable floats.
    assert_eq!(
        unsafe { pn_ft_read(out.as_mut_ptr(), i32::MAX) },
        CAP as i32
    );
    assert_eq!(out[0], 0.003);
    assert_eq!(out[CAP - 1], 0.514);
    pn_ft_push(0);
    pn_ft_push(499);
    pn_ft_push(999);
    assert_eq!(pn_ft_written(), CAP as u64 + 4);
    // Identical intervals (e.g. locked 30.0 fps) must still advance the monotonic write counter.
    let before = pn_ft_written();
    pn_ft_push(999 + 33_333_333);
    pn_ft_push(999 + 66_666_666);
    assert_eq!(pn_ft_written(), before + 2);
    // SAFETY: out holds at least two writable floats.
    assert_eq!(unsafe { pn_ft_read(out.as_mut_ptr(), 2) }, 2);
    assert_eq!(out[..2], [33.333, 33.333]);
    // A gap over a second is a pause: it is not stored, but the next interval starts at its end.
    pn_ft_reset();
    for at in [0, 1_000_000_000, 3_000_000_000, 3_033_000_000] {
        pn_ft_push(at);
    }
    // SAFETY: as above.
    assert_eq!(unsafe { pn_ft_read(out.as_mut_ptr(), 8) }, 2);
    assert_eq!(out[..2], [1000.0, 33.0]);
    // SAFETY: nothing is written.
    unsafe {
        assert_eq!(pn_ft_read(out.as_mut_ptr(), 0), 0);
        assert_eq!(pn_ft_read(core::ptr::null_mut(), 4), 0);
    }
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_frameTimesSeq(
    _: *mut jni_sys::JNIEnv,
    _: jni_sys::jclass,
) -> i64 {
    pn_ft_written() as i64
}

/// # Safety
/// The VM supplies the current thread's environment and a local float array or null.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_Bridge_frameTimes(
    env: *mut jni_sys::JNIEnv,
    _: jni_sys::jclass,
    out: jni_sys::jfloatArray,
) -> i32 {
    if out.is_null() {
        return 0;
    }
    let mut buf = [0.0; CAP];
    // SAFETY: the VM owns out, and the copy is bounded by both arrays.
    unsafe {
        let f = &(**env).v1_1;
        let n = (f.GetArrayLength)(env, out).min(CAP as i32);
        let count = pn_ft_read(buf.as_mut_ptr(), n);
        if count > 0 {
            (f.SetFloatArrayRegion)(env, out, 0, count, buf.as_ptr());
        }
        count
    }
}
