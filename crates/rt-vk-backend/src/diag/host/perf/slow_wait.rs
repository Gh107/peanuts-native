// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Logs waits of 200 ms or longer so stalls on a quiet GPU can be told apart from queue or gate waits.

use super::say;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

pub(crate) const SLOW_WAIT_NS: u64 = 200_000_000;
pub(crate) const SLOW_WAIT_CAP: u32 = 32;

const VK_SUCCESS: i32 = 0;
const VK_TIMEOUT: i32 = 2;
const VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO: i32 = 1000207004;

static LOGGED: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
struct VkSemaphoreWaitInfo {
    s_type: i32,
    p_next: *const c_void,
    flags: u32,
    semaphore_count: u32,
    p_semaphores: *const u64,
    p_values: *const u64,
}

#[derive(Clone, Copy)]
struct WaitSnap {
    want: u64,
    queued: u64,
    done: u64,
    last: u64,
    gate: i32,
}

fn take_slot(counter: &AtomicU32) -> bool {
    let mut n = counter.load(Ordering::Relaxed);
    loop {
        if n >= SLOW_WAIT_CAP {
            return false;
        }
        match counter.compare_exchange_weak(n, n + 1, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return true,
            Err(cur) => n = cur,
        }
    }
}

fn format_slow_wait(site: &str, wait_ns: u64, snap: WaitSnap) -> String {
    let idle = u8::from(snap.queued == snap.done);
    let ms = wait_ns as f64 / 1e6;
    format!(
        "slow_wait site={site} ms={ms:.1} want={} q={} done={} last={} idle={idle} gate={}",
        snap.want, snap.queued, snap.done, snap.last, snap.gate
    )
}

fn note_with_counter(
    counter: &AtomicU32,
    site: &str,
    wait_ns: u64,
    snap: WaitSnap,
) -> Option<String> {
    if wait_ns < SLOW_WAIT_NS || !take_slot(counter) {
        return None;
    }
    Some(format_slow_wait(site, wait_ns, snap))
}

fn note_part_with_counter(
    counter: &AtomicU32,
    wait_ns: u64,
    done_before: u64,
    done_after: u64,
) -> Option<String> {
    if wait_ns < SLOW_WAIT_NS || !take_slot(counter) {
        return None;
    }
    let ms = wait_ns as f64 / 1e6;
    Some(format!(
        "slow_wait site=part ms={ms:.1} done_before={done_before} done_after={done_after}"
    ))
}

pub(crate) fn note_part(wait_ns: u64, done_before: u64, done_after: u64) {
    if let Some(line) = note_part_with_counter(&LOGGED, wait_ns, done_before, done_after) {
        say!("{line}");
    }
}

/// Logs one diagnostic line when a wait takes at least 200 ms (capped at 32 lines per run).
///
/// # Safety
///
/// `site` must be a valid NUL-terminated C string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_slow_wait_note(
    site: *const c_char,
    wait_ns: u64,
    want: u64,
    queued: u64,
    done: u64,
    last: u64,
    gate: c_int,
) {
    if wait_ns < SLOW_WAIT_NS {
        return;
    }
    let name = if site.is_null() {
        "?"
    } else {
        // SAFETY: caller passes a static NUL-terminated ASCII site literal.
        unsafe { CStr::from_ptr(site) }.to_str().unwrap_or("?")
    };
    let snap = WaitSnap {
        want,
        queued,
        done,
        last,
        gate,
    };
    if let Some(line) = note_with_counter(&LOGGED, name, wait_ns, snap) {
        say!("{line}");
    }
}

/// Host wait for a Vulkan timeline semaphore (`vka_tl_wait`), logging waits of 200 ms or longer.
///
/// # Safety
///
/// `dev`, `wait_fn`, and `counter_fn` must be valid Vulkan device/function pointers from `vka_dev.c`.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_vkb_tl_wait(
    dev: *mut c_void,
    wait_fn: *const c_void,
    counter_fn: *const c_void,
    sem: u64,
    val: u64,
    timeout_ns: u64,
    tl_poll: c_int,
    queued: u64,
    done: u64,
    last: u64,
    gate: c_int,
) -> i32 {
    let t0 = Instant::now();
    let r = if tl_poll == 0 {
        let info = VkSemaphoreWaitInfo {
            s_type: VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            semaphore_count: 1,
            p_semaphores: &sem,
            p_values: &val,
        };
        // SAFETY: caller passes `vk.vkWaitSemaphores` for `dev`.
        let wait: unsafe extern "C" fn(*mut c_void, *const VkSemaphoreWaitInfo, u64) -> i32 =
            unsafe { std::mem::transmute(wait_fn) };
        // SAFETY: valid device, stack-pinned wait info, and timeout.
        unsafe { wait(dev, &info, timeout_ns) }
    } else {
        // SAFETY: caller passes `vk.vkGetSemaphoreCounterValue` for `dev`.
        let get_counter: unsafe extern "C" fn(*mut c_void, u64, *mut u64) -> i32 =
            unsafe { std::mem::transmute(counter_fn) };
        let limit = Duration::from_nanos(timeout_ns);
        loop {
            let mut cur = 0u64;
            // SAFETY: valid device, semaphore handle, and stack output.
            let res = unsafe { get_counter(dev, sem, &mut cur) };
            if res != VK_SUCCESS {
                break res;
            }
            if cur >= val {
                break VK_SUCCESS;
            }
            if t0.elapsed() >= limit {
                break VK_TIMEOUT;
            }
            std::thread::sleep(Duration::from_micros(250));
        }
    };
    let waited = t0.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    let snap = WaitSnap {
        want: val,
        queued,
        done,
        last,
        gate,
    };
    if let Some(line) = note_with_counter(&LOGGED, "tl", waited, snap) {
        say!("{line}");
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suppresses_waits_below_200ms() {
        let c = AtomicU32::new(0);
        let snap = WaitSnap {
            want: 7,
            queued: 7,
            done: 7,
            last: 8,
            gate: 0,
        };
        assert!(note_with_counter(&c, "fence", 199_999_999, snap).is_none());
        assert!(note_part_with_counter(&c, 199_999_999, 1, 2).is_none());
        assert_eq!(c.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn formats_slow_wait_with_idle_and_part() {
        let c = AtomicU32::new(0);
        let idle = note_with_counter(
            &c,
            "qidle",
            250_000_000,
            WaitSnap {
                want: 10,
                queued: 42,
                done: 42,
                last: 43,
                gate: 1,
            },
        )
        .expect("should format >= 200ms");
        let busy = note_with_counter(
            &c,
            "tl",
            400_500_000,
            WaitSnap {
                want: 12,
                queued: 45,
                done: 42,
                last: 46,
                gate: 0,
            },
        )
        .expect("should format >= 200ms");
        let part = note_part_with_counter(&c, 310_000_000, 11, 12).expect("part >= 200ms");
        assert_eq!(
            idle,
            "slow_wait site=qidle ms=250.0 want=10 q=42 done=42 last=43 idle=1 gate=1"
        );
        assert_eq!(
            busy,
            "slow_wait site=tl ms=400.5 want=12 q=45 done=42 last=46 idle=0 gate=0"
        );
        assert_eq!(
            part,
            "slow_wait site=part ms=310.0 done_before=11 done_after=12"
        );
    }

    #[test]
    fn caps_output_at_32_lines() {
        let c = AtomicU32::new(0);
        let mut count = 0;
        for i in 0..40 {
            let snap = WaitSnap {
                want: i,
                queued: 1,
                done: 1,
                last: 1,
                gate: 0,
            };
            if note_with_counter(&c, "up", SLOW_WAIT_NS, snap).is_some() {
                count += 1;
            }
        }
        assert_eq!(count, SLOW_WAIT_CAP);
        assert_eq!(c.load(Ordering::Relaxed), SLOW_WAIT_CAP);
    }
}
