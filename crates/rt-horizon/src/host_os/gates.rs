// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The host gates. The rewriter puts a gate in the place of each SVC, each read of the system counter, each pass of a spin wait
//! loop and each place a hook only watches. `entry.S` brings the game's thread to [`gate_dispatch`] with its registers and the
//! gate's return address, which says which gate it is: offsets in a module are the same in two of them.

use super::die;
use rt_config::log::Hex;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU32, AtomicU64};

/// `OBS_PNK_TUNE` and `OBS_MAX` of `dm.h`.
const OBS_PNK_TUNE: usize = 39;
const OBS_MAX: usize = 40;

/// The game's registers x0 to x30, which take effect as the gate returns, and what the gate's number has from bit 8 up.
type Observer = unsafe extern "C" fn(regs: *mut u64, param: c_int);

unsafe extern "C" {
    // guest_clock.rs
    safe fn guest_clock_read_wait();
    safe fn guest_ticks_given() -> u64;
    safe fn dm_guest_suspend_wait();
    // hle_svc.c
    fn svc_dispatch(number: c_int, regs: *mut u64, at: u64) -> u64;
    // hle_thread.c
    fn thr_svc_enter(regs: *mut u64, at: u64);
    safe fn thr_svc_leave();
    safe fn dm_spin_wait(gate: u64, at: u64);
    fn pn_clock_poll(gate: u64, regs: *mut u64, is_svc: c_int, at: u64);
}

/// What serves each observation gate; one that nothing serves lets the game through.
static OBSERVERS: [AtomicPtr<c_void>; OBS_MAX] = {
    let mut all = [const { AtomicPtr::new(null_mut()) }; OBS_MAX];
    all[OBS_PNK_TUNE] = AtomicPtr::new(crate::pnk_tune::pn_pnk_tune_obs_gate as *mut c_void);
    all
};
/// The observation gates the loaded modules have.
static PRESENT: [AtomicBool; OBS_MAX] = [const { AtomicBool::new(false) }; OBS_MAX];

fn observer(gate: c_int) -> Option<usize> {
    usize::try_from(gate)
        .ok()
        .filter(|gate| (1..OBS_MAX).contains(gate))
}

fn out_of_range(gate: c_int) -> ! {
    die(format_args!("observation gate number out of range {gate}"))
}

#[unsafe(no_mangle)]
extern "C" fn gate_obs_set(gate: c_int, called: Option<Observer>) {
    let at = observer(gate).unwrap_or_else(|| out_of_range(gate));
    OBSERVERS[at].store(called.map_or(null_mut(), |f| f as *mut c_void), Release);
}

#[unsafe(no_mangle)]
extern "C" fn gate_obs_present(gate: c_int) -> c_int {
    observer(gate)
        .is_some_and(|at| PRESENT[at].load(Relaxed))
        .into()
}

/// Whether something serves it: `mods.rs` opens a mod library for a gate that nothing does.
#[unsafe(no_mangle)]
extern "C" fn gate_obs_attached(gate: c_int) -> c_int {
    observer(gate)
        .is_some_and(|at| !OBSERVERS[at].load(Relaxed).is_null())
        .into()
}

#[unsafe(no_mangle)]
extern "C" fn gate_obs_max() -> c_int {
    OBS_MAX as c_int
}

/// The game's x18 at a gate, for a mod library (`dm_mod.h`): the first of the thread's slots (`plat.h` `plat_slots_peek`), 0 on a
/// thread without them. Only Bionic keeps a place for the slots in the thread's block, so off Android it is 0.
#[unsafe(no_mangle)]
extern "C" fn dm_guest_x18() -> u64 {
    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    {
        let thread: *const *const u64;
        // SAFETY: Bionic's thread block, whose word 2 (TLS_SLOT_APP) is null or this thread's slots.
        unsafe {
            std::arch::asm!("mrs {}, tpidr_el0", out(reg) thread, options(nomem, nostack, preserves_flags));
            (*thread.add(2)).as_ref().copied().unwrap_or(0)
        }
    }
    #[cfg(not(all(target_os = "android", target_arch = "aarch64")))]
    0
}

const SVC: u32 = 0;
const COUNTER: u32 = 1;
const OBSERVE: u32 = 2;
const SPIN: u32 = 3;

struct Gate {
    /// 0 for a free place.
    ret: AtomicU64,
    kind: AtomicU32,
    /// The SVC's number, the register the counter goes to, or the observation gate's number and parameter.
    arg: AtomicI32,
    /// Where the instruction was in the game's own file.
    at: AtomicU64,
}

/// At most a quarter of them is used: Tears of the Kingdom's main alone has 843 spin gates.
const PLACES: usize = 1 << 15;
/// By return address, each at its hash or the next free place. The loader fills it before the game's first thread starts, so
/// that a gate only reads.
static GATES: [Gate; PLACES] = [const {
    Gate {
        ret: AtomicU64::new(0),
        kind: AtomicU32::new(SVC),
        arg: AtomicI32::new(0),
        at: AtomicU64::new(0),
    }
}; PLACES];
static REGISTERED: AtomicU32 = AtomicU32::new(0);

/// The gate's place, or the free one where it would be.
fn place(ret: u64) -> &'static Gate {
    let mut i = ((ret >> 2).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - PLACES.ilog2())) as usize;
    loop {
        let gate = &GATES[i % PLACES];
        let here = gate.ret.load(Relaxed);
        if here == ret || here == 0 {
            return gate;
        }
        i += 1;
    }
}

/// A gate of a module being loaded (`<module>.gates.tsv`).
///
/// # Safety
///
/// `kind` is a string.
#[unsafe(no_mangle)]
unsafe extern "C" fn gate_register(ret: u64, kind: *const c_char, arg: c_int, at: u64) {
    // SAFETY: the caller's.
    let name = unsafe { CStr::from_ptr(kind) };
    let kind = match name.to_bytes() {
        b"svc" => SVC,
        b"cntpct" | b"cntvct" => COUNTER,
        b"obs" => OBSERVE,
        b"spin" => SPIN,
        _ => die(format_args!("unknown gate kind {}", name.to_string_lossy())),
    };
    if kind == OBSERVE {
        let number = arg & 0xff;
        PRESENT[observer(number).unwrap_or_else(|| out_of_range(number))].store(true, Relaxed);
    }
    if REGISTERED.fetch_add(1, Relaxed) as usize >= PLACES / 4 {
        die(format_args!("gate overflow"));
    }
    let gate = place(ret);
    if gate.ret.load(Relaxed) != 0 {
        die(format_args!("gate registered twice {}", Hex(ret)));
    }
    gate.kind.store(kind, Relaxed);
    gate.arg.store(arg, Relaxed);
    gate.at.store(at, Relaxed);
    gate.ret.store(ret, Relaxed);
}

/// The game's thread is at the gate that returns to `ret`. Its answer is what the instruction would have given.
///
/// # Safety
///
/// `regs` are the thread's x0 to x30, as `entry.S` saved them.
#[unsafe(no_mangle)]
unsafe extern "C" fn gate_dispatch(ret: u64, regs: *mut u64) -> u64 {
    let gate = place(ret);
    if gate.ret.load(Relaxed) != ret {
        die(format_args!("unknown gate at {}", Hex(ret)));
    }
    let (arg, at) = (gate.arg.load(Relaxed), gate.at.load(Relaxed));
    match gate.kind.load(Relaxed) {
        COUNTER => {
            guest_clock_read_wait();
            // SAFETY: the caller's registers.
            unsafe { pn_clock_poll(ret, regs, 0, at) };
            let ticks = guest_ticks_given();
            // SAFETY: as above; the rewriter's number of one of them.
            unsafe { regs.add(arg as usize).write(ticks) };
            ticks
        }
        OBSERVE => {
            let called = OBSERVERS[(arg & 0xff) as usize].load(Acquire);
            // SAFETY: null, or the function gate_obs_set was given.
            let called = unsafe { std::mem::transmute::<*mut c_void, Option<Observer>>(called) };
            if let Some(called) = called {
                // SAFETY: the caller's registers.
                unsafe { called(regs, arg >> 8) };
            }
            0
        }
        // Between thr_svc_enter and thr_svc_leave the registers are the context of a thread that is paused there. A suspended app
        // stops here too.
        SPIN => {
            // SAFETY: the caller's registers.
            unsafe { thr_svc_enter(regs, at) };
            dm_guest_suspend_wait();
            dm_spin_wait(ret, at);
            thr_svc_leave();
            0
        }
        _ => {
            // SAFETY: the caller's registers.
            unsafe { thr_svc_enter(regs, at) };
            dm_guest_suspend_wait();
            // SAFETY: as above.
            let answer = unsafe { svc_dispatch(arg, regs, at) };
            thr_svc_leave();
            answer
        }
    }
}
