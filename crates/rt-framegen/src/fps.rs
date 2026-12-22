// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Launcher overlay counters. The present thread (or serialized guest queues)
//! owns the window. Only the published values are read by other threads.
use std::io::Write;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering::*};

unsafe extern "C" {
    safe fn now_ns() -> u64;
    safe fn vka_frame() -> u64;
    safe fn gpb_gpu_ms(frame: u64) -> f64;
}

const SECOND: u64 = 1_000_000_000;
static START: AtomicU64 = AtomicU64::new(0);
static LAST_BASE: AtomicU64 = AtomicU64::new(0);
static BASE: AtomicU64 = AtomicU64::new(0);
static SHOWN: AtomicU64 = AtomicU64::new(0);
static SUM_NS: AtomicU64 = AtomicU64::new(0);
static LAST_LOG: AtomicU64 = AtomicU64::new(0);

static PUBLISHED: AtomicU64 = AtomicU64::new(0);
static GAME_FPS: AtomicU32 = AtomicU32::new(0);
static OUTPUT_FPS: AtomicU32 = AtomicU32::new(0);
static FRAME_US: AtomicU32 = AtomicU32::new(0);
static STATE: AtomicI32 = AtomicI32::new(0);
static MULT: AtomicI32 = AtomicI32::new(0);

#[unsafe(no_mangle)]
pub extern "C" fn vka_fps_fg(state: i32, mult: i32) {
    STATE.store(state, SeqCst);
    MULT.store(mult, SeqCst);
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_fps_note(shown: i32, generated: i32) {
    if shown == 0 {
        return;
    }
    let t = now_ns();
    let start = START.load(Relaxed);
    if start == 0 {
        START.store(t, Relaxed);
    }
    let frames = SHOWN.load(Relaxed) + 1;
    SHOWN.store(frames, Relaxed);
    if generated == 0 {
        let last = LAST_BASE.load(Relaxed);
        if last != 0 {
            let dt = t.wrapping_sub(last);
            if dt < SECOND {
                SUM_NS.store(SUM_NS.load(Relaxed) + dt, Relaxed);
            }
        }
        LAST_BASE.store(t, Relaxed);
        BASE.store(BASE.load(Relaxed) + 1, Relaxed);
    }
    if start == 0 || t.saturating_sub(start) < SECOND {
        return;
    }
    let seconds = (t - start) as f64 / 1e9;
    let base = BASE.load(Relaxed);
    let game = base as f64 / seconds;
    let output = frames as f64 / seconds;
    let ns = SUM_NS.load(Relaxed).checked_div(base).unwrap_or(0);
    GAME_FPS.store((game * 100.0).round() as u32, Relaxed);
    OUTPUT_FPS.store((output * 100.0).round() as u32, Relaxed);
    FRAME_US.store((ns / 1000) as u32, Relaxed);
    PUBLISHED.store(t, Release);
    START.store(t, Relaxed);
    for counter in [&BASE, &SHOWN, &SUM_NS] {
        counter.store(0, Relaxed);
    }
    if t.saturating_sub(LAST_LOG.load(Relaxed)) >= 15 * SECOND {
        LAST_LOG.store(t, Relaxed);
        let suffix = match STATE.load(SeqCst) {
            1 => " (frame generation on)",
            2 => " (frame generation on, not generating)",
            ..=-1 => " (frame generation unavailable)",
            _ => "",
        };
        let ms = ns as f64 / 1e6;
        let line = format!(
            "[dm] [vk] fps: {game:.1} game frames a second ({ms:.1} ms), {output:.1} presented{suffix}\n"
        );
        let _ = std::io::stderr().write_all(line.as_bytes());
    }
}

// The replay has timestamps for frames through f - 9. Keep the inclusive
// f - 41 ..= f - 9 window and ignore unavailable samples.
fn gpu_ms() -> f32 {
    let f = vka_frame();
    let mut sum = 0.0;
    let mut count = 0;
    for i in f.saturating_sub(41)..f.saturating_sub(8) {
        let ms = gpb_gpu_ms(i);
        if ms >= 0.0 {
            sum += ms;
            count += 1;
        }
    }
    if count == 0 {
        -1.0
    } else {
        (sum / count as f64) as f32
    }
}

/// # Safety
/// A non-null output must hold min(n, 6) writable floats for positive n.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_fps(out: *mut f32, n: i32) -> i32 {
    let t = PUBLISHED.load(Acquire);
    let fresh = t != 0 && now_ns().wrapping_sub(t) < 2_500_000_000;
    if !out.is_null() && n > 0 {
        let mut values = [0.0; 6];
        values[3] = STATE.load(SeqCst) as f32;
        values[4] = MULT.load(SeqCst) as f32;
        values[5] = -1.0;
        if fresh {
            values[0] = GAME_FPS.load(Relaxed) as f32 / 100.0;
            values[1] = OUTPUT_FPS.load(Relaxed) as f32 / 100.0;
            values[2] = FRAME_US.load(Relaxed) as f32 / 1000.0;
            if n > 5 {
                values[5] = gpu_ms();
            }
        }
        // SAFETY: both buffers hold the requested prefix.
        unsafe { out.copy_from_nonoverlapping(values.as_ptr(), (n as usize).min(6)) };
    }
    fresh.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    static TIME: AtomicU64 = AtomicU64::new(1);
    static FRAME: AtomicU64 = AtomicU64::new(50);
    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    #[unsafe(no_mangle)]
    extern "C" fn now_ns() -> u64 {
        TIME.load(Relaxed)
    }
    #[unsafe(no_mangle)]
    extern "C" fn vka_frame() -> u64 {
        FRAME.load(Relaxed)
    }
    #[unsafe(no_mangle)]
    extern "C" fn gpb_gpu_ms(i: u64) -> f64 {
        if i == 9 { -1.0 } else { i as f64 }
    }

    #[test]
    fn overlay_window() {
        let _guard = TEST_LOCK.lock().unwrap();
        FRAME.store(50, Relaxed);
        let mut v = [0.0; 6];
        vka_fps_fg(1, 2);
        vka_fps_note(0, 0);
        vka_fps_note(1, 0);
        TIME.store(500_000_001, Relaxed);
        vka_fps_note(1, 0);
        TIME.store(SECOND + 1, Relaxed);
        vka_fps_note(1, 1);
        // SAFETY: v holds six floats.
        unsafe {
            assert_eq!(nxhost_fps(v.as_mut_ptr(), 5), 1);
            assert_eq!(v, [2.0, 3.0, 250.0, 1.0, 2.0, 0.0]);
            assert_eq!(nxhost_fps(v.as_mut_ptr(), 6), 1);
            assert_eq!(v[5], 25.5);
        }
        TIME.store(3_500_000_001, Relaxed);
        unsafe {
            assert_eq!(nxhost_fps(v.as_mut_ptr(), 6), 0);
            assert_eq!(v, [0.0, 0.0, 0.0, 1.0, 2.0, -1.0]);
            assert_eq!(nxhost_fps(std::ptr::null_mut(), 6), 0);
            let mut unchanged = [42.0; 6];
            assert_eq!(nxhost_fps(unchanged.as_mut_ptr(), 0), 0);
            assert_eq!(unchanged, [42.0; 6]);
        }
        vka_fps_fg(2, 3);
        let mut out = [0.0; 6];
        unsafe {
            assert_eq!(nxhost_fps(out.as_mut_ptr(), 12), 0);
            assert_eq!(out[3], 2.0);
            assert_eq!(out[4], 3.0);
            assert_eq!(out[5], -1.0);
        }
        vka_fps_fg(-1, 0);
        TIME.store(16 * SECOND + 1, Relaxed);
        vka_fps_note(1, 0);
        TIME.store(17 * SECOND + 1, Relaxed);
        vka_fps_note(1, 0);
        unsafe {
            assert_eq!(nxhost_fps(out.as_mut_ptr(), 6), 1);
            assert_eq!(out[2], 0.0);
            assert_eq!(out[3], -1.0);
        }
    }

    #[test]
    fn gpu_ms_handles_early_and_empty_windows() {
        let _guard = TEST_LOCK.lock().unwrap();
        FRAME.store(5, Relaxed);
        assert_eq!(gpu_ms(), -1.0);
        FRAME.store(50, Relaxed);
        assert_eq!(gpu_ms(), 25.5);
    }
}
