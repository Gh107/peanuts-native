// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A crash inside a driver's compiler that ends the one call instead of the game (`DM_VK_PSO_CONTAIN`), for the drivers
//! that are known to crash there (`compile_lock` in rt-gpu-hal's `defaults.rs`).
//!
//! [`call`] goes into the driver through a few instructions of its own (`pn_contain_call`): they save on the stack what a
//! function must give back as it was, note the stack pointer in this call's [`Inside`], and call the driver. A fault then
//! comes to [`pn_compile_fault`], one of `crash.c`'s fault hooks: on a thread that is inside such a call, with the pc in the
//! driver's or the phone's compiler library, the signal returns not to the fault but right behind the call to the driver,
//! with the saved stack pointer and `VK_ERROR_UNKNOWN` as the result. From there both ways are the same instructions. Only
//! the driver's frames are left out, none of ours: what they allocated stays allocated, and a lock they held stays taken
//! (`turn.rs` lets the others go on after a while, `compile_guard::hung`).
//!
//! The signal returns as any other, so the mask and the alternate stack are as before the fault. In the hook there are only
//! atomics and the thread's id: no lock, no allocation, no thread-local value that a first use would make.

use crate::compile_guard::{in_driver, thread};
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};

/// `VK_ERROR_UNKNOWN`
const ERROR_UNKNOWN: c_int = -13;
/// Calls contained at once. One is in the compiler at a time, more only beside a hang; one too many goes in as it is.
const CALLS: usize = 8;

/// `vkCreateGraphicsPipelines` and `vkCreateComputePipelines`
///
/// cbindgen:ignore
pub type Create =
    unsafe extern "C" fn(*mut c_void, u64, u32, *const c_void, *const c_void, *mut u64) -> c_int;

/// A fault hook of `crash.c`: the address, whether it was a write, the signal's context; 1: handled.
pub type PnFaultHook = unsafe extern "C" fn(*mut c_void, c_int, *mut c_void) -> c_int;

/// Where the driver crashed: the instruction, and the address it wanted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crash {
    pub pc: u64,
    pub at: u64,
}

/// A call into the driver: its thread (0: free), the stack pointer to go back to (0: none, or taken), and the crash.
struct Inside {
    thread: AtomicU32,
    sp: AtomicU64,
    pc: AtomicU64,
    at: AtomicU64,
}

static INSIDE: [Inside; CALLS] = [const {
    Inside {
        thread: AtomicU32::new(0),
        sp: AtomicU64::new(0),
        pc: AtomicU64::new(0),
        at: AtomicU64::new(0),
    }
}; CALLS];
static ON: AtomicBool = AtomicBool::new(false);
static COUNT: AtomicU32 = AtomicU32::new(0);

pub fn set(on: bool) {
    ON.store(on && jump::CAN, Release);
}

pub fn on() -> bool {
    ON.load(Relaxed)
}

/// The crashes contained in this run.
pub fn count() -> u32 {
    COUNT.load(Relaxed)
}

/// The driver's function `f` with these arguments, and the crash that ended it. Its handles are null then.
///
/// # Safety
/// As `f` needs its arguments: `out` holds `n` handles.
pub unsafe fn call(
    f: Create,
    dev: *mut c_void,
    cache: u64,
    n: u32,
    info: *const c_void,
    alloc: *const c_void,
    out: *mut u64,
) -> (c_int, Option<Crash>) {
    let me = thread();
    let free = |i: &&Inside| i.thread.compare_exchange(0, me, Acquire, Relaxed).is_ok();
    let Some(inside) = INSIDE.iter().filter(|_| on()).find(free) else {
        // SAFETY: per contract.
        return (unsafe { f(dev, cache, n, info, alloc, out) }, None);
    };
    // SAFETY: per contract; the word is this call's until `thread` is 0 again.
    let r = unsafe { jump::call(dev, cache, n, info, alloc, out, f, inside.sp.as_ptr()) };
    let crash = Crash {
        pc: inside.pc.swap(0, Relaxed),
        at: inside.at.swap(0, Relaxed),
    };
    inside.sp.store(0, Relaxed);
    inside.thread.store(0, Release);
    if crash.pc == 0 {
        return (r, None);
    }
    COUNT.fetch_add(1, Relaxed);
    for i in 0..n as usize {
        // SAFETY: `n` handles per contract.
        unsafe { out.add(i).write(0) };
    }
    (r, Some(crash))
}

/// `crash.c`'s fault hook: 1 when the fault is a contained call's, whose thread then goes on behind it.
///
/// # Safety
/// `context` is null or the `ucontext_t` the kernel gave the signal handler.
pub unsafe extern "C" fn pn_compile_fault(
    at: *mut c_void,
    _: c_int,
    context: *mut c_void,
) -> c_int {
    if !on() || context.is_null() {
        return 0;
    }
    // SAFETY: per contract.
    let pc = unsafe { jump::pc(context) };
    if !in_driver(pc) {
        return 0; // (a guest's fault ends here)
    }
    let me = thread();
    let Some(inside) = INSIDE.iter().find(|i| i.thread.load(Relaxed) == me) else {
        return 0; // a thread of the driver's own
    };
    let sp = inside.sp.swap(0, Relaxed);
    if sp == 0 {
        return 0;
    }
    inside.at.store(at.addr() as u64, Relaxed);
    inside.pc.store(pc, Relaxed);
    // SAFETY: the stack pointer `pn_contain_call` noted, whose frame lies below the driver's; it has not returned, as this
    // thread is in the driver.
    unsafe { jump::back(context, sp, ERROR_UNKNOWN) };
    1
}

/// cbindgen:ignore
#[cfg(any(
    all(
        target_arch = "aarch64",
        any(target_os = "android", target_os = "linux")
    ),
    all(target_arch = "x86_64", target_os = "linux")
))]
mod jump {
    use super::*;

    pub const CAN: bool = true;

    unsafe extern "C" {
        /// Calls `f` with the first six arguments; the stack pointer of its frame goes to `sp` before.
        #[link_name = "pn_contain_call"]
        pub fn call(
            dev: *mut c_void,
            cache: u64,
            n: u32,
            info: *const c_void,
            alloc: *const c_void,
            out: *mut u64,
            f: Create,
            sp: *mut u64,
        ) -> c_int;
        /// The instruction behind that call.
        fn pn_contain_back();
    }

    // x18 is the platform's: code of the system's may keep its shadow call stack there, which has to be where it was, as
    // `longjmp` puts it back too.
    #[cfg(target_arch = "aarch64")]
    std::arch::global_asm!(
        ".text",
        ".p2align 2",
        ".globl pn_contain_call",
        ".hidden pn_contain_call",
        ".type pn_contain_call, %function",
        "pn_contain_call:",
        "stp x29, x30, [sp, #-176]!",
        "mov x29, sp",
        "stp x19, x20, [sp, #16]",
        "stp x21, x22, [sp, #32]",
        "stp x23, x24, [sp, #48]",
        "stp x25, x26, [sp, #64]",
        "stp x27, x28, [sp, #80]",
        "stp d8, d9, [sp, #96]",
        "stp d10, d11, [sp, #112]",
        "stp d12, d13, [sp, #128]",
        "stp d14, d15, [sp, #144]",
        "mrs x9, fpcr",
        "stp x18, x9, [sp, #160]",
        "mov x9, sp",
        "str x9, [x7]",
        "blr x6",
        ".globl pn_contain_back",
        ".hidden pn_contain_back",
        "pn_contain_back:",
        "ldp x18, x9, [sp, #160]",
        "msr fpcr, x9",
        "ldp d14, d15, [sp, #144]",
        "ldp d12, d13, [sp, #128]",
        "ldp d10, d11, [sp, #112]",
        "ldp d8, d9, [sp, #96]",
        "ldp x27, x28, [sp, #80]",
        "ldp x25, x26, [sp, #64]",
        "ldp x23, x24, [sp, #48]",
        "ldp x21, x22, [sp, #32]",
        "ldp x19, x20, [sp, #16]",
        "ldp x29, x30, [sp], #176",
        "ret",
        ".size pn_contain_call, . - pn_contain_call",
    );

    // (for the tests: no game runs on such a machine)
    #[cfg(target_arch = "x86_64")]
    std::arch::global_asm!(
        ".text",
        ".p2align 4",
        ".globl pn_contain_call",
        ".hidden pn_contain_call",
        ".type pn_contain_call, @function",
        "pn_contain_call:",
        "push rbp",
        "mov rbp, rsp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "sub rsp, 8",
        "mov rax, [rbp + 24]",
        "mov [rax], rsp",
        "call [rbp + 16]",
        ".globl pn_contain_back",
        ".hidden pn_contain_back",
        "pn_contain_back:",
        "add rsp, 8",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
        ".size pn_contain_call, . - pn_contain_call",
    );

    /// # Safety
    /// `context` is a `ucontext_t`.
    pub unsafe fn pc(context: *const c_void) -> u64 {
        // SAFETY: per contract.
        let registers = unsafe { &(*context.cast::<libc::ucontext_t>()).uc_mcontext };
        #[cfg(target_arch = "aarch64")]
        return registers.pc;
        #[cfg(target_arch = "x86_64")]
        return registers.gregs[libc::REG_RIP as usize] as u64;
    }

    /// The interrupted thread goes on behind the call whose frame is at `sp`, which returns `r`.
    ///
    /// # Safety
    /// `context` is the signal's, `sp` what `call` noted on this thread, inside which it still is.
    pub unsafe fn back(context: *mut c_void, sp: u64, r: c_int) {
        // SAFETY: per contract.
        let registers = unsafe { &mut (*context.cast::<libc::ucontext_t>()).uc_mcontext };
        let to = pn_contain_back as *const () as u64;
        #[cfg(target_arch = "aarch64")]
        {
            registers.regs[0] = u64::from(r as u32);
            registers.sp = sp;
            registers.pc = to;
        }
        #[cfg(target_arch = "x86_64")]
        for (at, value) in [
            (libc::REG_RAX, i64::from(r)),
            (libc::REG_RSP, sp as i64),
            (libc::REG_RIP, to as i64),
        ] {
            registers.gregs[at as usize] = value;
        }
    }
}

/// Another machine: nothing is contained.
///
/// cbindgen:ignore
#[cfg(not(any(
    all(
        target_arch = "aarch64",
        any(target_os = "android", target_os = "linux")
    ),
    all(target_arch = "x86_64", target_os = "linux")
)))]
mod jump {
    use super::*;

    pub const CAN: bool = false;

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn call(
        dev: *mut c_void,
        cache: u64,
        n: u32,
        info: *const c_void,
        alloc: *const c_void,
        out: *mut u64,
        f: Create,
        _: *mut u64,
    ) -> c_int {
        // SAFETY: the caller's.
        unsafe { f(dev, cache, n, info, alloc, out) }
    }

    pub unsafe fn pc(_: *const c_void) -> u64 {
        0
    }

    pub unsafe fn back(_: *mut c_void, _: u64, _: c_int) {}
}
