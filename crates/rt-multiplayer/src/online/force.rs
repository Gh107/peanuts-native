// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Android `pnforce` linker-table entries and big-stack entry stubs for Peanuts Online hooks.

use std::ffi::{c_char, c_void};

/// Matches `hle_force_ent` in `engine/host/hle.h` (24 bytes, align 8 on arm64).
#[repr(C)]
pub(crate) struct ForceEntry {
    pub(crate) name: *const c_char,
    pub(crate) function: *const c_void,
    pub(crate) why: *const c_char,
}

// SAFETY: pointers refer only to immutable string literals and static entry stubs.
unsafe impl Sync for ForceEntry {}

/// Emits an arm64 trampoline stub that routes calls through `dm_bigstack_enter`.
macro_rules! pn_force_big_stub {
    ($stub:ident, $target:ident) => {
        core::arch::global_asm!(
            ".text",
            ".p2align 2",
            concat!(".globl ", stringify!($stub)),
            concat!(".hidden ", stringify!($stub)),
            concat!(stringify!($stub), ":"),
            "adrp x16, {target}",
            "add x16, x16, :lo12:{target}",
            "b dm_bigstack_enter",
            target = sym $target,
        );
        unsafe extern "C" {
            static $stub: u8;
        }
    };
}

pub(crate) use pn_force_big_stub;
