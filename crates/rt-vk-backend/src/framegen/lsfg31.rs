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

fn readiness(d: &super::PnVkbFgDevice) -> rt_framegen::PnLsfgReadiness {
    // Each of R8, RGBA8 and RGBA16F must support both operations.
    let storage = d.formats & 0x2 != 0; // VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT
    let linear = d.formats & 0x1000 != 0; // VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT
    rt_framegen::readiness::evaluate_readiness(&rt_framegen::PnLsfgReadinessInput {
        shader_float16: d.float16,
        storage_extended_formats: d.extended_formats,
        storage_write_without_format: d.any_format_writes,
        storage_r8: storage,
        storage_rgba8: storage,
        storage_rgba16f: storage,
        linear_filter_r8: linear,
        linear_filter_rgba8: linear,
        linear_filter_rgba16f: linear,
        has_null_descriptor: d.null_descriptor,
        force_no_null_desc: d.force_dummy,
        group_threads: d.group_threads,
        shared_bytes: d.shared_bytes,
        ..Default::default()
    })
    .status
}

/// Checks LSFG 3.1 before loading the DLL or reusing its modules.
///
/// # Safety
/// `why` is null or has `size` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_lsfg31_check(why: *mut c_char, size: c_int) -> c_int {
    use rt_framegen::PnLsfgReadiness::*;
    let Some(d) = lock(&super::DEVICE).as_ref().map(|d| d.own) else {
        return 0;
    };
    let miss = match readiness(&d) {
        Ready => return 1,
        ReadyDummyDescFallback => {
            let suffix = if d.force_dummy {
                " (DM_VK_FORCE_NO_NULL_DESC=1)"
            } else {
                ""
            };
            super::message(
                false,
                format!(
                    "lsfg: nullDescriptor unavailable{suffix}, using 1x1 zeroed dummy descriptor fallback"
                ),
            );
            return 1;
        }
        MissingFloat16 => "shaderFloat16",
        MissingStorageFormat => {
            "storage images of R8, RGBA8 or RGBA16F, or writes to them without a format"
        }
        MissingLinearFilter => "filtered images of R8, RGBA8 or RGBA16F",
        SmallGroups => {
            "threads in a compute group or shared memory (LSFG 3.1 needs 1024 threads and 12 KiB)"
        }
        DisabledBuild => return 0,
    };
    // SAFETY: per contract.
    unsafe { say(why, size, &format!("the GPU lacks {miss}")) }
    0
}
