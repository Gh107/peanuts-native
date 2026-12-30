// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A copy out of the game's memory that a page which is gone does not end the process with.
//!
//! The read cache (`memory.rs`) says what was readable up to 2 s ago. A range the game unmapped or closed since (a heap it
//! shrank, a pool it freed) faults the copy. The host's crash handler asks its fault hooks first (`crash.c`), and
//! [`read_fault`] knows a fault of this copy by its instruction: the signal then returns to the copy's other end, which says
//! "not readable". The copy keeps nothing on the stack and only registers a call may lose, so there is nothing to put back,
//! and the signal mask is the one from before, as after any signal.

use std::ffi::{c_int, c_void};

unsafe extern "C" {
    /// 1: copied, 0: `from` was not readable to its end.
    fn pn_companion_copy(to: *mut u8, from: *const u8, len: usize) -> c_int;
    static pn_companion_copy_end: u8;
    static pn_companion_copy_back: u8;
}

// A value of the game's may change meanwhile: what is left below 64 bytes goes in one load each of 32, 16, 8, 4, 2 and 1
// bytes, so an aligned number is never half old and half new.
#[cfg(target_arch = "aarch64")]
std::arch::global_asm!(
    ".text",
    ".p2align 4",
    ".globl pn_companion_copy",
    ".hidden pn_companion_copy",
    ".type pn_companion_copy, %function",
    "pn_companion_copy:",
    "subs x2, x2, #64",
    "b.lo 2f",
    "1:",
    "ldp q0, q1, [x1], #32",
    "ldp q2, q3, [x1], #32",
    "subs x2, x2, #64",
    "stp q0, q1, [x0], #32",
    "stp q2, q3, [x0], #32",
    "b.hs 1b",
    "2:", // the low six bits of x2 are what is left
    "tbz x2, #5, 3f",
    "ldp q0, q1, [x1], #32",
    "stp q0, q1, [x0], #32",
    "3:",
    "tbz x2, #4, 4f",
    "ldr q0, [x1], #16",
    "str q0, [x0], #16",
    "4:",
    "tbz x2, #3, 5f",
    "ldr x3, [x1], #8",
    "str x3, [x0], #8",
    "5:",
    "tbz x2, #2, 6f",
    "ldr w3, [x1], #4",
    "str w3, [x0], #4",
    "6:",
    "tbz x2, #1, 7f",
    "ldrh w3, [x1], #2",
    "strh w3, [x0], #2",
    "7:",
    "tbz x2, #0, 8f",
    "ldrb w3, [x1]",
    "strb w3, [x0]",
    "8:",
    "mov w0, #1",
    "ret",
    ".globl pn_companion_copy_end",
    ".hidden pn_companion_copy_end",
    "pn_companion_copy_end:",
    ".globl pn_companion_copy_back",
    ".hidden pn_companion_copy_back",
    "pn_companion_copy_back:",
    "mov w0, #0",
    "ret",
    ".size pn_companion_copy, . - pn_companion_copy",
);

// (for the tests: no game runs on such a machine)
#[cfg(target_arch = "x86_64")]
std::arch::global_asm!(
    ".text",
    ".p2align 4",
    ".globl pn_companion_copy",
    ".hidden pn_companion_copy",
    ".type pn_companion_copy, @function",
    "pn_companion_copy:",
    "mov rcx, rdx",
    "rep movsb",
    "mov eax, 1",
    "ret",
    ".globl pn_companion_copy_end",
    ".hidden pn_companion_copy_end",
    "pn_companion_copy_end:",
    ".globl pn_companion_copy_back",
    ".hidden pn_companion_copy_back",
    "pn_companion_copy_back:",
    "xor eax, eax",
    "ret",
    ".size pn_companion_copy, . - pn_companion_copy",
);

/// Whether all of `from` was readable. `to` can hold a part of it when it was not.
pub fn copy(from: u64, to: &mut [u8]) -> bool {
    // SAFETY: `to` is writable, and a load of `from` that faults comes back through `read_fault`.
    unsafe {
        pn_companion_copy(
            to.as_mut_ptr(),
            std::ptr::without_provenance(from as usize),
            to.len(),
        ) != 0
    }
}

/// A fault hook of `crash.c`: 1 when the fault is a read of [`copy`]'s, whose thread goes on behind it.
pub extern "C" fn read_fault(_: *mut c_void, is_write: c_int, context: *mut c_void) -> c_int {
    if is_write != 0 || context.is_null() {
        return 0;
    }
    // SAFETY: the context the kernel gave the signal handler.
    let registers = unsafe { &mut (*context.cast::<libc::ucontext_t>()).uc_mcontext };
    #[cfg(target_arch = "aarch64")]
    let pc = &mut registers.pc;
    #[cfg(target_arch = "x86_64")]
    let pc = &mut registers.gregs[libc::REG_RIP as usize];
    let from = pn_companion_copy as *const () as usize;
    let to = (&raw const pn_companion_copy_end).addr();
    if !(from..to).contains(&(*pc as usize)) {
        return 0;
    }
    *pc = (&raw const pn_companion_copy_back).addr() as _;
    1
}
