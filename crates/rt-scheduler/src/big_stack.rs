// SPDX-License-Identifier: GPL-3.0-only
//! The big host stack a take-over runs on (`HLE_FORCE_BIG`, `engine/host/hle.h`), based on `engine/host/hle_bigstack.c`.
//!
//! A take-over runs on the stack of the guest thread that calls it, and a game can give a thread 4 or 8 KB. On the console
//! the call is one IPC of a few hundred bytes of stack; here one file open takes 6 to 7 KB, because paths are sized by
//! `PATH_MAX`, and a GPU driver may compile a shader in it.
//!
//! What a game reaches is a stub, one per take-over, that loads the implementation into `x16` and jumps to
//! `dm_bigstack_enter`. With `sp` in the guest address block, the entry moves to this thread's host stack (512 KB and a
//! guard page, made on first use) and calls the implementation there; on any other stack it jumps straight to it. `x0`-`x8`,
//! `d0`-`d7` and the caller's first two stack slots (a 9th and a 10th integer argument) come along. A function that takes
//! more on the stack cannot use it.
//!
//! What lies at the top of the host stack during a call, downwards: the game's return address, the `sp` of the entry's frame
//! on the guest stack, then the guest's `x19`-`x28`. [`caller`] and [`guest_ctx`] read it.
//!
//! The C names are weak, so that a host test with one of its own keeps that one. So is `dm_guest_as_contains`: the
//! host's (`hle_svc.c`) knows the guest address block, and a test without one has no guest stacks.

use core::ffi::{c_int, c_void};
use core::ptr::null_mut;
use rt_config::log::log;
use std::sync::OnceLock;

const SIZE: usize = 512 << 10;
const GUARD: usize = 16384;

/// The top of a thread's host stack.
static KEY: OnceLock<libc::pthread_key_t> = OnceLock::new();

unsafe extern "C" {
    safe fn dm_guest_as_contains(address: usize) -> c_int;
}

extern "C" fn free(top: *mut c_void) {
    // SAFETY: the mapping `make` returned the end of, whose thread is over.
    unsafe { libc::munmap(top.byte_sub(SIZE + GUARD), SIZE + GUARD) };
}

fn new_key() -> libc::pthread_key_t {
    let mut key = 0;
    // SAFETY: `key` is written before it is used.
    if unsafe { libc::pthread_key_create(&mut key, Some(free)) } != 0 {
        log(format_args!("FATAL big stack pthread_key_create"));
        std::process::abort();
    }
    key
}

/// The top of this thread's host stack, null before its first switch.
fn mine() -> *mut u64 {
    match KEY.get() {
        // SAFETY: a key that is never deleted.
        Some(&key) => unsafe { libc::pthread_getspecific(key) }.cast(),
        None => null_mut(),
    }
}

/// A host stack for this thread. Out of line: `top` runs on the game's stack, which can be nearly full.
#[cold]
#[inline(never)]
fn make(key: libc::pthread_key_t) -> *mut u64 {
    let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
    let access = libc::PROT_READ | libc::PROT_WRITE;
    // SAFETY: a new mapping, whose lowest pages become the guard: running off the host stack crashes there.
    unsafe {
        let low = libc::mmap(null_mut(), SIZE + GUARD, access, flags, -1, 0);
        if low == libc::MAP_FAILED {
            log(format_args!(
                "[RED] big stack mapping failed, staying on the guest stack this time"
            ));
            return null_mut();
        }
        libc::mprotect(low, GUARD, libc::PROT_NONE);
        let top = low.byte_add(GUARD + SIZE);
        libc::pthread_setspecific(key, top);
        top.cast()
    }
}

/// The host stack to switch to when `sp` is a guest one, null to stay.
extern "C" fn top(sp: usize) -> *mut u64 {
    if dm_guest_as_contains(sp) == 0 {
        return null_mut();
    }
    let key = *KEY.get_or_init(new_key);
    let top = mine();
    if top.is_null() { make(key) } else { top }
}

/// The game's call site for an implementation that returns to `ra`; after a switch that is `switched`, in the entry. Only a
/// thread's outermost take-over switches (one inside it is off the guest stack already), so the address at the top is that of
/// the call in progress.
extern "C" fn caller(ra: *mut c_void, switched: *mut c_void) -> *mut c_void {
    if ra != switched {
        return ra;
    }
    let top = mine();
    if top.is_null() {
        return ra;
    }
    // SAFETY: the entry stored it there before the call that `ra` ends.
    unsafe { top.sub(1).cast::<*mut c_void>().read() }
}

/// The guest's `sp`, `fp`, return address and `x19`-`x28` as they were at its call, when `sp` is on this thread's host stack
/// (`GetThreadContext3` during a native wait); 0 when it is not.
unsafe extern "C" fn guest_ctx(
    sp: usize,
    sp_out: *mut u64,
    fp_out: *mut u64,
    lr_out: *mut u64,
    x19_28: *mut u64,
) -> c_int {
    let top = mine();
    if top.is_null() || !(top.addr() - SIZE..top.addr()).contains(&sp) {
        return 0;
    }
    // SAFETY: a call is in progress on this stack, so the entry has filled its top and its frame is still on the guest
    // stack; the caller gives room for the four results.
    unsafe {
        let frame = top.sub(2).read();
        sp_out.write(frame + 0xa0);
        fp_out.write((frame as usize as *const u64).byte_add(0x90).read());
        lr_out.write(top.sub(1).read());
        for pair in 0..5 {
            let at = top.sub(4 + 2 * pair);
            x19_28.add(2 * pair).write(at.read());
            x19_28.add(2 * pair + 1).write(at.add(1).read());
        }
    }
    1
}

/// A function another definition of the same name replaces. Hidden, so that a call goes straight to it: a linker's stub on the
/// way would lose `x16`.
#[cfg(target_vendor = "apple")]
macro_rules! weak {
    ($name:literal) => {
        concat!(
            ".globl _",
            $name,
            "\n.private_extern _",
            $name,
            "\n.weak_definition _",
            $name,
            "\n.p2align 2\n_",
            $name,
            ":"
        )
    };
}
#[cfg(not(target_vendor = "apple"))]
macro_rules! weak {
    ($name:literal) => {
        concat!(
            ".weak ",
            $name,
            "\n.hidden ",
            $name,
            "\n.p2align 2\n",
            $name,
            ":"
        )
    };
}

// The entry's frame, on the stack it was called on (0xa0 bytes): x0-x8 and x16 at 0, d0-d7 at 0x50, x29 and x30 at 0x90.
core::arch::global_asm!(
    ".text",
    weak!("dm_bigstack_enter"),
    "sub sp, sp, #0xa0",
    "stp x29, x30, [sp, #0x90]",
    "add x29, sp, #0x90",
    "stp x0, x1, [sp, #0x00]",
    "stp x2, x3, [sp, #0x10]",
    "stp x4, x5, [sp, #0x20]",
    "stp x6, x7, [sp, #0x30]",
    "stp x8, x16, [sp, #0x40]",
    "stp d0, d1, [sp, #0x50]",
    "stp d2, d3, [sp, #0x60]",
    "stp d4, d5, [sp, #0x70]",
    "stp d6, d7, [sp, #0x80]",
    "mov x0, sp",
    "bl {top}",
    "mov x17, x0",
    "ldp x0, x1, [sp, #0x00]",
    "ldp x2, x3, [sp, #0x10]",
    "ldp x4, x5, [sp, #0x20]",
    "ldp x6, x7, [sp, #0x30]",
    "ldp x8, x16, [sp, #0x40]",
    "ldp d0, d1, [sp, #0x50]",
    "ldp d2, d3, [sp, #0x60]",
    "ldp d4, d5, [sp, #0x70]",
    "ldp d6, d7, [sp, #0x80]",
    "cbz x17, 2f",
    "mov x9, sp",
    "ldr x10, [x9, #0x98]",
    "mov sp, x17",
    "stp x9, x10, [sp, #-16]!",
    // for guest_ctx: a pause inside a native wait reports them as the guest's roots
    "stp x19, x20, [sp, #-16]!",
    "stp x21, x22, [sp, #-16]!",
    "stp x23, x24, [sp, #-16]!",
    "stp x25, x26, [sp, #-16]!",
    "stp x27, x28, [sp, #-16]!",
    // the caller's first two stack slots, where the implementation looks for them
    "ldp x11, x12, [x9, #0xa0]",
    "stp x11, x12, [sp, #-16]!",
    "blr x16",
    "3:", // where the implementation returns to
    "ldr x9, [sp, #96]", // the entry's frame, above the two slots and x19-x28
    "mov sp, x9",
    "ldp x29, x30, [sp, #0x90]",
    "add sp, sp, #0xa0",
    "ret",
    "2:",
    "ldp x29, x30, [sp, #0x90]",
    "add sp, sp, #0xa0",
    "br x16",
    weak!("dm_bigstack_caller"),
    "adr x1, 3b",
    "b {caller}",
    weak!("dm_bigstack_guest_ctx"),
    "b {guest_ctx}",
    weak!("dm_guest_as_contains"),
    "mov w0, #0",
    "ret",
    top = sym top,
    caller = sym caller,
    guest_ctx = sym guest_ctx,
);
