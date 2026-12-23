// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The programs of LSFG 3.1 for `lsfg_chain.c`, read and translated on the loading thread.

use super::load::{Loading, say, start};
use super::{Device, NO_DLL, lock};
use crate::texture::replay;
use rt_framegen::{
    PnLsfgShaderArchive, PnPeStatus, archive_shaders, extract_pe_shaders, read_dll_file,
};
use std::ffi::{CString, c_char, c_int};
use std::sync::Mutex;

/// Each program's ID and SPIR-V.
type Programs = Vec<(u32, Vec<u32>)>;

static LOADING: Mutex<Loading<Programs>> = Mutex::new(Loading::Not);

fn open() -> Result<Programs, String> {
    let host = replay().map(|r| r.0);
    if let Some(host) = host {
        // SAFETY: the callback names the calling thread.
        unsafe { (host.background)(c"fg-load".as_ptr()) }
    }
    let path = Device::dll().ok_or(NO_DLL)?;
    let start = std::time::Instant::now();
    let bad = |s: PnPeStatus| format!("{path}: {}", s.text());
    let data = read_dll_file(std::path::Path::new(&path)).map_err(bad)?;
    let programs = extract_pe_shaders(&data).map_err(bad)?;
    let line = format!(
        "frame generation: {} shaders of LSFG 3.1 from {path} ({:.0} ms)",
        programs.len(),
        start.elapsed().as_secs_f64() * 1e3
    );
    if let (Some(host), Ok(line)) = (host, CString::new(line)) {
        // SAFETY: a text that ends in zero and outlives the call.
        unsafe { (host.log)(line.as_ptr()) }
    }
    Ok(programs)
}

/// Starts to load LSFG 3.1 from the DLL [`super::pn_vkb_fg_device`] named. 0: there is none, `why` says so.
///
/// # Safety
///
/// `why` is null or has `size` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_lsfg31_load(why: *mut c_char, size: c_int) -> c_int {
    let started = match Device::dll() {
        Some(_) => start(&LOADING, open),
        None => Err(NO_DLL.into()),
    };
    match started {
        Ok(()) => 1,
        Err(e) => {
            // SAFETY: per contract.
            unsafe { say(why, size, &e) }
            0
        }
    }
}

/// 1: the programs are in `out`, for good. 0: not yet, -1: there are none; `why` says it.
///
/// # Safety
///
/// `out` is writable; `why` is null or has `size` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_lsfg31_ready(
    out: *mut PnLsfgShaderArchive,
    why: *mut c_char,
    size: c_int,
) -> c_int {
    let mut loading = lock(&LOADING);
    let (text, answer) = match &mut *loading {
        Loading::Ready(programs) => {
            let programs = std::mem::take(programs);
            *loading = Loading::Not;
            // SAFETY: per contract.
            unsafe { out.write(archive_shaders(programs)) }
            return 1;
        }
        Loading::Failed(e) => (e.as_str(), -1),
        _ => ("getting ready, reading your Lossless.dll", 0),
    };
    // SAFETY: per contract.
    unsafe { say(why, size, text) }
    answer
}
