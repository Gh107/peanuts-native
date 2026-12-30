// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A driver function that crashes as Arm's compiler does, a read of 0x18, and the fault signal as `crash.c` has it.

use std::ffi::{c_int, c_void};
use std::sync::Once;

std::arch::global_asm!(
    ".text",
    ".globl t_crash, t_crash_end",
    "t_crash:",
    "mov eax, 0x18",
    "mov rax, [rax]",
    "ud2",
    "t_crash_end:",
);

unsafe extern "C" {
    /// Does not come back, but for `contain.rs`.
    pub fn t_crash() -> !;
    fn t_crash_end();
}

/// Its code.
pub fn code() -> (u64, u64) {
    let start = t_crash as unsafe extern "C" fn() -> !;
    let end = t_crash_end as unsafe extern "C" fn();
    (start as *const () as u64, end as *const () as u64)
}

unsafe extern "C" fn on_fault(sig: c_int, info: *mut libc::siginfo_t, context: *mut c_void) {
    // SAFETY: the signal's own.
    unsafe {
        if rt_pso::contain::pn_compile_fault((*info).si_addr(), 0, context) == 0 {
            libc::signal(sig, libc::SIG_DFL);
        }
    }
}

pub fn handle_faults() {
    static HANDLER: Once = Once::new();
    HANDLER.call_once(|| {
        // SAFETY: a handler of this type, as crash_install sets it.
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_fault as *const () as usize;
            sa.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
            assert_eq!(libc::sigaction(libc::SIGSEGV, &sa, std::ptr::null_mut()), 0);
        }
    });
}
