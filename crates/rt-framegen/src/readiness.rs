// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// LSFG readiness evaluation refactored from engine/gfx/vk_android/vka_framegen.c (igawa6).

use crate::dll::{PN_LSFG31_GROUP_THREADS, PN_LSFG31_SHARED_BYTES};
use core::ffi::c_char;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnLsfgReadiness {
    Ready = 0,
    ReadyDummyDescFallback = 1,
    MissingFloat16 = 2,
    MissingStorageFormat = 3,
    MissingLinearFilter = 4,
    DisabledBuild = 5,
    /// Too few threads in a compute group, or too little shared memory.
    SmallGroups = 6,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnLsfgReadinessInput {
    pub build_enabled: bool,
    pub shader_float16: bool,
    pub storage_extended_formats: bool,
    pub storage_write_without_format: bool,
    pub storage_r8: bool,
    pub storage_rgba8: bool,
    pub storage_rgba16f: bool,
    pub linear_filter_r8: bool,
    pub linear_filter_rgba8: bool,
    pub linear_filter_rgba16f: bool,
    pub has_null_descriptor: bool,
    pub force_no_null_desc: bool,
    pub panel_max_hz: u32,
    /// `maxComputeWorkGroupInvocations`, `maxComputeSharedMemorySize`.
    pub group_threads: u32,
    pub shared_bytes: u32,
}

impl Default for PnLsfgReadinessInput {
    fn default() -> Self {
        Self {
            build_enabled: true,
            shader_float16: true,
            storage_extended_formats: true,
            storage_write_without_format: true,
            storage_r8: true,
            storage_rgba8: true,
            storage_rgba16f: true,
            linear_filter_r8: true,
            linear_filter_rgba8: true,
            linear_filter_rgba16f: true,
            has_null_descriptor: true,
            force_no_null_desc: false,
            panel_max_hz: 120,
            group_threads: PN_LSFG31_GROUP_THREADS,
            shared_bytes: PN_LSFG31_SHARED_BYTES,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnLsfgReadinessReport {
    pub status: PnLsfgReadiness,
    pub can_run: bool,
    pub uses_dummy_descriptor: bool,
    pub panel_capped_60hz: bool,
}

pub fn evaluate_readiness(input: &PnLsfgReadinessInput) -> PnLsfgReadinessReport {
    let panel_capped_60hz = input.panel_max_hz > 0 && input.panel_max_hz <= 60;
    let status = if !input.build_enabled {
        PnLsfgReadiness::DisabledBuild
    } else if !input.shader_float16 {
        PnLsfgReadiness::MissingFloat16
    } else if !input.storage_extended_formats
        || !input.storage_write_without_format
        || !input.storage_r8
        || !input.storage_rgba8
        || !input.storage_rgba16f
    {
        PnLsfgReadiness::MissingStorageFormat
    } else if !input.linear_filter_r8 || !input.linear_filter_rgba8 || !input.linear_filter_rgba16f
    {
        PnLsfgReadiness::MissingLinearFilter
    } else if input.group_threads < PN_LSFG31_GROUP_THREADS || input.shared_bytes < PN_LSFG31_SHARED_BYTES
    {
        PnLsfgReadiness::SmallGroups
    } else if !input.has_null_descriptor || input.force_no_null_desc {
        PnLsfgReadiness::ReadyDummyDescFallback
    } else {
        PnLsfgReadiness::Ready
    };

    let can_run = matches!(
        status,
        PnLsfgReadiness::Ready | PnLsfgReadiness::ReadyDummyDescFallback
    );
    let uses_dummy_descriptor = status == PnLsfgReadiness::ReadyDummyDescFallback;

    PnLsfgReadinessReport {
        status,
        can_run,
        uses_dummy_descriptor,
        panel_capped_60hz,
    }
}

/// Evaluates LSFG GPU readiness without requiring `VK_EXT_robustness2` `nullDescriptor`.
///
/// # Safety
/// `input` must be a valid, aligned, non-null pointer. `out` may be null if only the status enum is needed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_fg_evaluate_readiness(
    input: *const PnLsfgReadinessInput,
    out: *mut PnLsfgReadinessReport,
) -> PnLsfgReadiness {
    if input.is_null() {
        return PnLsfgReadiness::DisabledBuild;
    }
    // SAFETY: Caller guarantees `input` points to a valid `PnLsfgReadinessInput`.
    let report = evaluate_readiness(unsafe { &*input });
    if !out.is_null() {
        // SAFETY: Caller guarantees `out` points to writable aligned storage.
        unsafe { *out = report };
    }
    report.status
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_fg_readiness_name(status: PnLsfgReadiness) -> *const c_char {
    let s: &'static [u8] = match status {
        PnLsfgReadiness::Ready => b"Ready\0",
        PnLsfgReadiness::ReadyDummyDescFallback => b"ReadyDummyDescFallback\0",
        PnLsfgReadiness::MissingFloat16 => b"MissingFloat16\0",
        PnLsfgReadiness::MissingStorageFormat => b"MissingStorageFormat\0",
        PnLsfgReadiness::MissingLinearFilter => b"MissingLinearFilter\0",
        PnLsfgReadiness::DisabledBuild => b"DisabledBuild\0",
        PnLsfgReadiness::SmallGroups => b"SmallGroups\0",
    };
    s.as_ptr().cast()
}
