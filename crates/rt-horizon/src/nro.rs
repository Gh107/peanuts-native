// SPDX-License-Identifier: GPL-3.0-only
//! A module a game loads at run time (NRO), as `loader.c` tells nn::ro's hooks of it (`host_os/ro.rs`).

use std::ffi::{c_char, c_int, c_void};

/// An NRO of the pack. The addresses hold for the whole run.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnNro {
    /// `loader.c`'s own (`module_t`).
    pub module: *mut c_void,
    pub name: *const c_char,
    pub base: *mut u8,
    /// DT_INIT and DT_FINI, 0 for none.
    pub init: u64,
    pub fini: u64,
    /// The bytes of its file by nro.tsv.
    pub size: u32,
    pub loaded: bool,
}
// SAFETY: loader.c never moves or frees a module.
unsafe impl Send for PnNro {}

unsafe extern "C" {
    /// The NRO of the pack with this SHA-256 (32 bytes): 1 with it in `out`, 0 when there is none.
    pub fn nro_find(sha256: *const u8, out: *mut PnNro) -> c_int;
}
