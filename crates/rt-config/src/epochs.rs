// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Universal Epoch Gate registry and baseline window resolution across Vulkan, NVN, Host, and Packer.

use std::ffi::{c_char, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};

/// Floor epoch `F`: newest retired epoch whose legacy code path has been removed.
/// Currently `0` (no gates retired yet in `peanuts-docs/reference/env_gates_retired.tsv`).
pub const PN_EPOCH_FLOOR: u32 = 0;

/// Current epoch `E`: highest epoch supported by this runtime build.
/// Epochs 1..=3 cover the original Vulkan default gates; epoch 4 introduces the multi-subsystem gates.
pub const PN_EPOCH_CURRENT: u32 = 4;

/// Subsystem owning an Epoch Gate.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PnEpochSubsystem {
    Vulkan = 0,
    Nvn = 1,
    Host = 2,
    Packer = 3,
}

/// Numbered Epoch Gates across Vulkan, NVN, Host, and Packer.
///
/// Discriminants `1..=63` map directly to bit positions in the `u64` holds mask.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PnEpochGateId {
    /// Epoch 1 (Vulkan): declarative image remake (`DM_VK_IMG_DECL_REMAKE`).
    VkImgDeclRemake = 1,
    /// Epoch 2 (Vulkan): dead image sweep (`DM_VK_IMG_DEAD`).
    VkImgDead = 2,
    /// Epoch 2 (Vulkan): fresh-frame render-target lingering (`DM_VK_TEX_LINGER_FRESH`).
    VkTexLingerFresh = 3,
    /// Epoch 3 (Vulkan): single-upload GPU-once image residency (`DM_VK_IMG_GPU_ONCE`).
    VkImgGpuOnce = 4,
    /// Epoch 4 (Vulkan): cool 600-draw chunking baseline instead of 150-draw split thrash.
    VkChunkBaseline600 = 5,
    /// Epoch 4 (Vulkan): preserve Adreno UBWC compression by default.
    VkUbwcEnabled = 6,
    /// Epoch 4 (NVN): release `g_ft` entries on `nvnMemoryPoolFinalize` to stop texture-follow leaks.
    NvnDropPoolFtOnFinalize = 7,
    /// Epoch 4 (NVN): offload NVN command replay onto dedicated worker ring.
    NvnAsyncCmdWorker = 8,
    /// Epoch 4 (Host): tiered spin-to-futex wait budget replacing hot busy-wait loops.
    HostPowerAwareSpinFutex = 9,
    /// Epoch 4 (Host): zero-idle-cost `LocalStart` / co-op gating in single-player sessions.
    HostCoopZeroIdle = 10,
    /// Epoch 4 (Host): default `own` audio clock follower.
    HostAudioOwnClock = 11,
    /// Epoch 4 (Packer): targeted shader split when build matches registered profile manifest.
    PackerTargetedShaderSplit = 12,
    /// Epoch 4 (Packer): low-power `dm_spin_wait` rewriter lowering.
    PackerRewriterSpinWait = 13,
    /// Epoch 3 (Vulkan): skip re-uploading a tracked texture whose written bytes did not change (`DM_VK_REUP_SAME`).
    VkReupSame = 14,
    /// Epoch 3 (Vulkan): build uniform shadows from the previous clean shadow in the pass (`DM_VK_UB_INC`).
    VkUbInc = 15,
    /// Epoch 4 (Vulkan): a pixel shader's quad shuffles through fine derivatives where the fragment stage runs
    /// as one lane (`DM_VK_QUAD_DERIV`).
    VkQuadDeriv = 16,
    /// Epoch 4 (Vulkan): non-finite texels of a float texture uploaded from guest storage go in as 0
    /// (`DM_VK_UPLOAD_FINITE`).
    VkUploadFinite = 17,
}

impl TryFrom<u32> for PnEpochGateId {
    type Error = ();

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::VkImgDeclRemake),
            2 => Ok(Self::VkImgDead),
            3 => Ok(Self::VkTexLingerFresh),
            4 => Ok(Self::VkImgGpuOnce),
            5 => Ok(Self::VkChunkBaseline600),
            6 => Ok(Self::VkUbwcEnabled),
            7 => Ok(Self::NvnDropPoolFtOnFinalize),
            8 => Ok(Self::NvnAsyncCmdWorker),
            9 => Ok(Self::HostPowerAwareSpinFutex),
            10 => Ok(Self::HostCoopZeroIdle),
            11 => Ok(Self::HostAudioOwnClock),
            12 => Ok(Self::PackerTargetedShaderSplit),
            13 => Ok(Self::PackerRewriterSpinWait),
            14 => Ok(Self::VkReupSame),
            15 => Ok(Self::VkUbInc),
            16 => Ok(Self::VkQuadDeriv),
            17 => Ok(Self::VkUploadFinite),
            _ => Err(()),
        }
    }
}

/// Compatibility status of a kit's `engine_baseline` against the app's `[F .. E]` window.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnBaselineWindowStatus {
    /// `baseline < PN_EPOCH_FLOOR`: kit relies on retired legacy paths and needs a silent kit update.
    BelowFloor = 0,
    /// `PN_EPOCH_FLOOR <= baseline <= PN_EPOCH_CURRENT`: fully supported within the active window.
    InWindow = 1,
    /// `baseline > PN_EPOCH_CURRENT`: kit targets a newer app version; active gates up to `E` apply.
    AboveCurrent = 2,
}

/// Metadata describing one registered Epoch Gate.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnEpochGateInfo {
    pub id: PnEpochGateId,
    pub subsystem: PnEpochSubsystem,
    pub epoch: u32,
    pub old_default: i32,
    pub retired: bool,
}

/// Authoritative table of all Universal Epoch Gates.
pub const EPOCH_GATES: &[PnEpochGateInfo] = &[
    PnEpochGateInfo {
        id: PnEpochGateId::VkImgDeclRemake,
        subsystem: PnEpochSubsystem::Vulkan,
        epoch: 1,
        old_default: 0,
        retired: false,
    },
    PnEpochGateInfo {
        id: PnEpochGateId::VkImgDead,
        subsystem: PnEpochSubsystem::Vulkan,
        epoch: 2,
        old_default: 0,
        retired: false,
    },
    PnEpochGateInfo {
        id: PnEpochGateId::VkTexLingerFresh,
        subsystem: PnEpochSubsystem::Vulkan,
        epoch: 2,
        old_default: 0,
        retired: false,
    },
    PnEpochGateInfo {
        id: PnEpochGateId::VkImgGpuOnce,
        subsystem: PnEpochSubsystem::Vulkan,
        epoch: 3,
        old_default: 0,
        retired: false,
    },
    PnEpochGateInfo {
        id: PnEpochGateId::VkChunkBaseline600,
        subsystem: PnEpochSubsystem::Vulkan,
        epoch: 4,
        old_default: 150,
        retired: false,
    },
    PnEpochGateInfo {
        id: PnEpochGateId::VkUbwcEnabled,
        subsystem: PnEpochSubsystem::Vulkan,
        epoch: 4,
        old_default: 0,
        retired: false,
    },
    PnEpochGateInfo {
        id: PnEpochGateId::NvnDropPoolFtOnFinalize,
        subsystem: PnEpochSubsystem::Nvn,
        epoch: 4,
        old_default: 0,
        retired: false,
    },
    PnEpochGateInfo {
        id: PnEpochGateId::NvnAsyncCmdWorker,
        subsystem: PnEpochSubsystem::Nvn,
        epoch: 4,
        old_default: 0,
        retired: false,
    },
    PnEpochGateInfo {
        id: PnEpochGateId::HostPowerAwareSpinFutex,
        subsystem: PnEpochSubsystem::Host,
        epoch: 4,
        old_default: 0,
        retired: false,
    },
    PnEpochGateInfo {
        id: PnEpochGateId::HostCoopZeroIdle,
        subsystem: PnEpochSubsystem::Host,
        epoch: 4,
        old_default: 0,
        retired: false,
    },
    PnEpochGateInfo {
        id: PnEpochGateId::HostAudioOwnClock,
        subsystem: PnEpochSubsystem::Host,
        epoch: 4,
        old_default: 0,
        retired: false,
    },
    PnEpochGateInfo {
        id: PnEpochGateId::PackerTargetedShaderSplit,
        subsystem: PnEpochSubsystem::Packer,
        epoch: 4,
        old_default: 0,
        retired: false,
    },
    PnEpochGateInfo {
        id: PnEpochGateId::PackerRewriterSpinWait,
        subsystem: PnEpochSubsystem::Packer,
        epoch: 4,
        old_default: 0,
        retired: false,
    },
    PnEpochGateInfo {
        id: PnEpochGateId::VkReupSame,
        subsystem: PnEpochSubsystem::Vulkan,
        epoch: 3,
        old_default: 0,
        retired: false,
    },
    PnEpochGateInfo {
        id: PnEpochGateId::VkUbInc,
        subsystem: PnEpochSubsystem::Vulkan,
        epoch: 3,
        old_default: 0,
        retired: false,
    },
    PnEpochGateInfo {
        id: PnEpochGateId::VkQuadDeriv,
        subsystem: PnEpochSubsystem::Vulkan,
        epoch: 4,
        old_default: 0,
        retired: false,
    },
    PnEpochGateInfo {
        id: PnEpochGateId::VkUploadFinite,
        subsystem: PnEpochSubsystem::Vulkan,
        epoch: 4,
        old_default: 0,
        retired: false,
    },
];

/// Returns the bitmask bit corresponding to `gate_id`.
#[inline]
pub const fn gate_hold_bit(gate_id: PnEpochGateId) -> u64 {
    let shift = gate_id as u32;
    if shift >= 64 {
        0
    } else {
        1u64 << shift
    }
}

/// Resolves whether a gate is active given a `baseline`, `holds` bitmask, and explicit `floor`.
///
/// Retired gates (`gate.retired` or `gate.epoch <= floor`) always evaluate to `true` because
/// their legacy fallback paths have been deleted. Otherwise, an explicit hold bit keeps the
/// old behavior (`false`), and unheld gates activate when `baseline >= gate.epoch`.
#[inline]
pub fn resolve_epoch_gate_with_floor(
    baseline: u32,
    gate_id: PnEpochGateId,
    holds: u64,
    floor: u32,
) -> bool {
    let Some(gate) = find_gate(gate_id) else {
        return false;
    };
    if gate.retired || gate.epoch <= floor {
        return true;
    }
    if (holds & gate_hold_bit(gate_id)) != 0 {
        return false;
    }
    baseline >= gate.epoch
}

/// Looks up gate metadata by ID.
#[inline]
pub fn find_gate(gate_id: PnEpochGateId) -> Option<&'static PnEpochGateInfo> {
    EPOCH_GATES.iter().find(|g| g.id == gate_id)
}

/// Maps a switch environment variable name to its registered Epoch Gate ID.
#[inline]
pub fn gate_id_from_env_key(key: &str) -> Option<PnEpochGateId> {
    match key {
        "DM_VK_IMG_DECL_REMAKE" => Some(PnEpochGateId::VkImgDeclRemake),
        "DM_VK_IMG_DEAD" => Some(PnEpochGateId::VkImgDead),
        "DM_VK_TEX_LINGER_FRESH" => Some(PnEpochGateId::VkTexLingerFresh),
        "DM_VK_IMG_GPU_ONCE" => Some(PnEpochGateId::VkImgGpuOnce),
        "DM_VK_REUP_SAME" => Some(PnEpochGateId::VkReupSame),
        "DM_VK_UB_INC" => Some(PnEpochGateId::VkUbInc),
        "DM_VK_QUAD_DERIV" => Some(PnEpochGateId::VkQuadDeriv),
        "DM_VK_UPLOAD_FINITE" => Some(PnEpochGateId::VkUploadFinite),
        _ => None,
    }
}

/// Returns the legacy default value and epoch for `key` when `baseline < gate.epoch`.
///
/// Returns `false` if any pointer is null, `key` is invalid UTF-8, `key` does not match a
/// registered epoch gate, or `baseline >= gate.epoch`.
///
/// # Safety
///
/// `key` must be either null or a valid, NUL-terminated C string. `out_old_default` and
/// `out_epoch` must be either null or valid, writable, aligned pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_epoch_legacy_default(
    key: *const c_char,
    baseline: u32,
    out_old_default: *mut f64,
    out_epoch: *mut u32,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if key.is_null() || out_old_default.is_null() || out_epoch.is_null() {
            return false;
        }
        let Ok(name) = unsafe { CStr::from_ptr(key) }.to_str() else {
            return false;
        };
        let Some(gate_id) = gate_id_from_env_key(name) else {
            return false;
        };
        let Some(gate) = find_gate(gate_id) else {
            return false;
        };
        if baseline >= gate.epoch {
            return false;
        }
        unsafe {
            *out_old_default = gate.old_default as f64;
            *out_epoch = gate.epoch;
        }
        true
    }))
    .unwrap_or(false)
}

static LEGACY_GATE_LOGGED: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(crate) fn gate_log_once_bit(mask: &AtomicU64, gate_id: PnEpochGateId) -> bool {
    let bit = gate_hold_bit(gate_id);
    if bit == 0 {
        return false;
    }
    (mask.fetch_or(bit, Ordering::Relaxed) & bit) == 0
}

/// Returns `true` the first time `key` is reported as a legacy default in this process.
///
/// Returns `false` if `key` is null, invalid UTF-8, not a registered epoch gate, or was
/// already reported earlier in this process.
///
/// # Safety
///
/// `key` must be either null or a valid, NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_epoch_legacy_log_once(key: *const c_char) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if key.is_null() {
            return false;
        }
        let Ok(name) = unsafe { CStr::from_ptr(key) }.to_str() else {
            return false;
        };
        let Some(gate_id) = gate_id_from_env_key(name) else {
            return false;
        };
        gate_log_once_bit(&LEGACY_GATE_LOGGED, gate_id)
    }))
    .unwrap_or(false)
}

/// Safe Rust helper resolving whether `gate_id` is active under `PN_EPOCH_FLOOR`.
#[inline]
pub fn epoch_active(baseline: u32, gate_id: PnEpochGateId, holds: u64) -> bool {
    resolve_epoch_gate_with_floor(baseline, gate_id, holds, PN_EPOCH_FLOOR)
}

/// Resolves whether `gate_id` is active for `baseline` and `holds` bitmask under `PN_EPOCH_FLOOR`.
/// Returns `false` if `gate_id` is not a valid `PnEpochGateId`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_epoch_active(baseline: u32, gate_id: u32, holds: u64) -> bool {
    catch_unwind(|| {
        let Ok(gate) = PnEpochGateId::try_from(gate_id) else {
            return false;
        };
        resolve_epoch_gate_with_floor(baseline, gate, holds, PN_EPOCH_FLOOR)
    })
    .unwrap_or(false)
}

/// Returns the current retired floor epoch `F`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_epoch_floor() -> u32 {
    catch_unwind(|| PN_EPOCH_FLOOR).unwrap_or(PN_EPOCH_FLOOR)
}

/// Returns the highest supported epoch `E`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_epoch_current() -> u32 {
    catch_unwind(|| PN_EPOCH_CURRENT).unwrap_or(PN_EPOCH_CURRENT)
}

/// Returns the hold-mask bit for `gate_id`, or `0` if `gate_id` is invalid.
#[unsafe(no_mangle)]
pub extern "C" fn pn_epoch_hold_bit(gate_id: u32) -> u64 {
    catch_unwind(|| PnEpochGateId::try_from(gate_id).map_or(0, gate_hold_bit)).unwrap_or(0)
}

/// Classifies `baseline` against an explicit `[floor .. current]` window.
#[inline]
pub const fn epoch_window_status_with_floor(
    baseline: u32,
    floor: u32,
    current: u32,
) -> PnBaselineWindowStatus {
    if baseline < floor {
        PnBaselineWindowStatus::BelowFloor
    } else if baseline <= current {
        PnBaselineWindowStatus::InWindow
    } else {
        PnBaselineWindowStatus::AboveCurrent
    }
}

/// Classifies `baseline` against `[PN_EPOCH_FLOOR .. PN_EPOCH_CURRENT]`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_epoch_window_status(baseline: u32) -> PnBaselineWindowStatus {
    catch_unwind(|| epoch_window_status_with_floor(baseline, PN_EPOCH_FLOOR, PN_EPOCH_CURRENT))
        .unwrap_or(PnBaselineWindowStatus::BelowFloor)
}

/// Copies gate metadata into `out`; returns `false` if `out` is null or the gate is unknown.
///
/// # Safety
///
/// `out` must be either null or a valid, writable, aligned pointer to `PnEpochGateInfo`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_epoch_gate_info(gate_id: u32, out: *mut PnEpochGateInfo) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if out.is_null() {
            return false;
        }
        let Ok(gate) = PnEpochGateId::try_from(gate_id) else {
            return false;
        };
        let Some(info) = find_gate(gate) else {
            return false;
        };
        unsafe {
            *out = *info;
        }
        true
    }))
    .unwrap_or(false)
}
