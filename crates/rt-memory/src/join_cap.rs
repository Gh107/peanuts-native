// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The most memory a join of placed parts may make one segment of (`vka_mem.c`; `DM_VK_PLACE_JOIN_MB` fixes it).

use crate::pool_parts::pn_mem_join_cap;
use crate::pool_policy::{PnRamTier, low_mem_join_floor_mb};
use rt_config::log::log;
use std::ffi::c_int;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A measured cap holds this long.
const FRESH: Duration = Duration::from_millis(500);

/// The cap, and the reading it came from: a decision and the reason it logs name the same one.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnJoinCap {
    /// In bytes; 0: nothing is joined.
    pub cap: u64,
    pub avail: u64,
    pub reserve: u64,
    pub pressed: bool,
    /// Not fixed by the switch.
    pub measured: bool,
}

/// What the cap needs of the host.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnJoinHost {
    /// [`crate::pool_parts::pn_mem_join_mode`] of the switch, asked once.
    pub mode: extern "C" fn() -> i64,
    /// The memory available, the texture cache's reserve, and whether memory is under pressure.
    pub memory: unsafe extern "C" fn(avail: *mut u64, reserve: *mut u64, pressed: *mut c_int),
    pub tier: extern "C" fn() -> PnRamTier,
}

struct Cap {
    /// The switch's, in MiB, or -1; `None`: not asked yet.
    mode: Option<i64>,
    last: Option<(Instant, PnJoinCap)>,
}

fn measure(host: &PnJoinHost, floor_mb: u64) -> PnJoinCap {
    let (mut avail, mut reserve, mut pressed) = (0, 0, 0);
    // SAFETY: it writes the three.
    unsafe { (host.memory)(&mut avail, &mut reserve, &mut pressed) };
    PnJoinCap {
        cap: if pressed != 0 {
            floor_mb << 20
        } else {
            pn_mem_join_cap(avail, reserve)
        },
        avail,
        reserve,
        pressed: pressed != 0,
        measured: true,
    }
}

fn line(mode: i64, floor_mb: u64, now: &PnJoinCap) -> String {
    match mode {
        0 => "DM_VK_PLACE_JOIN_MB=0: parts of a pool that a range given to the GPU lies across are not joined".to_owned(),
        1.. => format!("memory pool joins: up to {mode} MiB (DM_VK_PLACE_JOIN_MB)"),
        _ => format!(
            "memory pool joins: up to half the memory available past the texture cache's reserve when a join is decided, {floor_mb} MiB under memory pressure (to 2048 MiB, now {} MiB: {} MiB available, reserve {} MiB{}; DM_VK_PLACE_JOIN_MB=<MiB> fixes it)",
            now.cap >> 20,
            now.avail >> 20,
            now.reserve >> 20,
            if now.pressed { ", under pressure" } else { "" }
        ),
    }
}

impl Cap {
    fn now(&mut self, host: &PnJoinHost, at: Instant) -> PnJoinCap {
        let known = self.mode;
        let mode = *self.mode.get_or_insert_with(|| (host.mode)());
        let cap = match self.last {
            _ if mode >= 0 => PnJoinCap {
                cap: (mode as u64) << 20,
                ..Default::default()
            },
            Some((then, last)) if at.duration_since(then) < FRESH => last,
            _ => {
                let cap = measure(host, low_mem_join_floor_mb((host.tier)()));
                self.last = Some((at, cap));
                cap
            }
        };
        if known.is_none() {
            let floor = low_mem_join_floor_mb((host.tier)());
            log(format_args!("[vk] {}", line(mode, floor, &cap)));
        }
        cap
    }
}

/// The cap now.
///
/// # Safety
/// `host` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_join_cap_now(host: *const PnJoinHost) -> PnJoinCap {
    static CAP: Mutex<Cap> = Mutex::new(Cap {
        mode: None,
        last: None,
    });
    // SAFETY: the caller's contract.
    let host = unsafe { &*host };
    let cap = CAP.lock().map(|mut cap| cap.now(host, Instant::now()));
    cap.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::Relaxed};

    static AVAILABLE: AtomicU64 = AtomicU64::new(0);
    static PRESSED: AtomicI32 = AtomicI32::new(0);

    extern "C" fn measured() -> i64 {
        -1
    }
    extern "C" fn fixed() -> i64 {
        512
    }
    extern "C" fn off() -> i64 {
        0
    }
    extern "C" fn tier() -> PnRamTier {
        PnRamTier::Mid
    }
    unsafe extern "C" fn memory(avail: *mut u64, reserve: *mut u64, pressed: *mut c_int) {
        // SAFETY: the three of `measure`.
        unsafe {
            *avail = AVAILABLE.load(Relaxed) << 20;
            *reserve = 1000 << 20;
            *pressed = PRESSED.load(Relaxed);
        }
    }

    #[test]
    fn it_is_measured_twice_a_second_or_fixed() {
        let mut cap = Cap {
            mode: None,
            last: None,
        };
        let mut host = PnJoinHost {
            mode: measured,
            memory,
            tier,
        };
        let start = Instant::now();
        AVAILABLE.store(3000, Relaxed);
        let first = cap.now(&host, start);
        assert_eq!((first.cap >> 20, first.measured), (1000, true));
        PRESSED.store(1, Relaxed);
        assert_eq!(cap.now(&host, start + FRESH / 2), first);
        let low = cap.now(&host, start + FRESH);
        let floor = low_mem_join_floor_mb(PnRamTier::Mid);
        assert_eq!((low.cap >> 20, low.pressed), (floor, true));
        for (mode, mb) in [(fixed as extern "C" fn() -> i64, 512), (off, 0)] {
            host.mode = mode;
            let mut cap = Cap {
                mode: None,
                last: None,
            };
            let now = cap.now(&host, start);
            assert_eq!(
                (now.cap >> 20, now.measured, now.pressed),
                (mb, false, false)
            );
        }
    }
}
