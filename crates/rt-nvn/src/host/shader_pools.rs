// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Shader-code pools: the switches, and what a use of one places. The table and its rules: [`crate::shader_pools`].

use super::pools;
use crate::shader_pools::*;
use rt_config::log::log;
use rt_config::nvn::{shader_pools_logged, shader_pools_placed};
use rt_ir::objects::PnNvnMemoryPool;
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_int};
use std::sync::OnceLock;

unsafe extern "C" {
    // vka_mem.c
    fn dm_gfx_fileback_line(to: *mut c_char, size: usize) -> c_int;
    // hle_svc.c
    safe fn dm_guest_unmapped(at: usize, size: usize) -> u64;
}

/// Whether they are placed like any other pool: not by default, as the GPU never reads shader code.
fn placed() -> bool {
    static PLACED: OnceLock<bool> = OnceLock::new();
    *PLACED.get_or_init(|| {
        let place = shader_pools_placed();
        pn_nvn_shp_setup(place, shader_pools_logged());
        place
    })
}

/// 1: they stay unplaced for their address (`vka_mem.c` `fb_kinds`: the file-backed shader kind pays off).
#[unsafe(no_mangle)]
extern "C" fn nvn_shader_pools_deferred() -> c_int {
    (!placed()).into()
}

/// A shader-code pool begins; `serial` is its `Initialize`'s.
pub(super) fn add(pool: &PnNvnMemoryPool, serial: u64) {
    placed();
    let storage = pool.mem.addr() as u64;
    pn_nvn_shp_add(
        (&raw const *pool).cast(),
        storage,
        pool.size,
        pool.flags,
        serial,
    );
}

/// Runs `ask` with the answers this thread remembers.
fn answers<R>(ask: impl FnOnce(*mut PnNvnShpAnswer) -> R) -> R {
    thread_local! {
        static ANSWERS: UnsafeCell<[PnNvnShpAnswer; PN_NVN_SHP_ANSWERS]> =
            const { UnsafeCell::new([PnNvnShpAnswer::NONE; PN_NVN_SHP_ANSWERS]) };
    }
    ANSWERS.with(|answers| ask(answers.get().cast()))
}

fn used(kind: Kind, at: u64, size: u64, place: *mut PnNvnShpRange) -> PnNvnShpUse {
    // SAFETY: this thread's answers; `place` is null or a range.
    answers(|answers| unsafe { pn_nvn_shp_use(answers, kind as u32, at, size, place) })
}

/// Whether `[at, at + size)` lies in one live pool of the table and is there: the host reads program code on the CPU.
pub(super) fn code_readable(at: u64, size: u64) -> bool {
    // SAFETY: this thread's answers.
    answers(|answers| unsafe { pn_nvn_shp_holds(answers, at, size) })
        && dm_guest_unmapped(at as usize, size as usize) == 0
}

/// Whether the use names a program's address: nothing is placed for it.
pub(super) fn names_code(kind: Kind, at: u64, size: u64) -> bool {
    used(kind, at, size, std::ptr::null_mut()) == PnNvnShpUse::Address
}

/// Whether the use hands the GPU data, which the caller places.
pub(super) fn is_data(kind: Kind, at: u64, size: u64) -> bool {
    used(kind, at, size, std::ptr::null_mut()) == PnNvnShpUse::Data
}

/// A recorded command names an address while there are such pools: data is placed.
pub(super) fn named(kind: Kind, at: u64, size: u64) {
    let mut range = PnNvnShpRange::default();
    if used(kind, at, size, &mut range) == PnNvnShpUse::Data {
        pools::need(
            std::ptr::with_exposed_provenance(range.at as usize),
            range.size,
            c"a command naming an address in a shader-code pool",
        );
    }
}

/// The log's lines at some presents, with the file-backed pools' totals (`DM_MEM_FILEBACK`: the lines per pool stop at 8, then
/// every 64th).
pub(super) fn report(presents: u64) {
    if !(presents == 60 || presents == 300 || (presents != 0 && presents % 1800 == 0)) {
        return;
    }
    let mut line = [0u8; 420];
    // SAFETY: room for the line.
    if unsafe { dm_gfx_fileback_line(line.as_mut_ptr().cast(), line.len()) } != 0 {
        let line = CStr::from_bytes_until_nul(&line).unwrap_or_default();
        log(format_args!(
            "[nvn] file-backed pools at present {presents}: {}",
            line.to_string_lossy()
        ));
    }
    pn_nvn_shp_report(presents);
}
