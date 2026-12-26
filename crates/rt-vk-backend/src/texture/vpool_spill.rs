// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Opt-in foundation for reclaiming resting virtual-pool GPU render targets
//! (`NVN_MEMORY_POOL_FLAGS_VIRTUAL | CPU_NO_ACCESS`, e.g. `pflags=0x2a1`, `flags=0x8`).
//!
//! Because these render targets have no CPU-accessible guest storage (`vpool=0`, `rs=0`),
//! [`super::limit::Tex::sweep_idle_wb`] cannot write them back to guest RAM. Reclaiming a live,
//! still-referenced target losslessly requires GPU -> host-backing spill and on-demand restore.
//!
//! # Wave 12 C hook specification (not yet active; default OFF)
//!
//! This module currently implements only the pure eligibility classifier, overflow-safe
//! subresource copy planner, backing-store compression/file-back policy, and opt-in census
//! accounting. No image is evicted here without a restore path.
//!
//! Activating lossless spill/restore in Wave 12 needs:
//! 1. **Spill (evict)** in `limit.rs` (when `vpool_spill_enabled()` and under memory pressure):
//!    - Allocate a staging buffer sized to `plan.staging_size` (capped at `VPOOL_SPILL_MAX_BYTES`).
//!    - Record `vkCmdCopyImageToBuffer` for each `VpoolSpillSubres` in `plan.copies` (from
//!      `VK_IMAGE_LAYOUT_GENERAL` for `VK_IMAGE_ASPECT_COLOR_BIT`).
//!    - After the copy fence completes, read staging bytes into either an unlinked flash file
//!      (`pread`/`pwrite`) or an LZ4-compressed host buffer, rejecting entries that fail
//!      `VpoolBackingPolicy::accepts(raw_bytes, stored_bytes, file_backed)`.
//!    - Store metadata keyed by `(serial, mem_addr, w, h, depth, levels, layers, vk_fmt)` and
//!      evict the Vulkan image with `give_up`.
//! 2. **Restore (recreate)** in `vka_tex.c` (`first_mode` / image creation before `ST_ZERO` clear):
//!    - Call `pn_vkb_vpool_spill_take(...)`; on hit, allocate staging, record
//!      `vkCmdCopyBufferToImage` for every planned subresource, set `gpu_owned = 1`, and free the
//!      host backing entry.
//! 3. **Invalidation** in `limit.rs` / `lifetime.rs`:
//!    - Drop any spilled entry whenever its texture is finalized, superseded by `newer_over`, or
//!      its pool is finalized so host backing storage never leaks.

use crate::diag::cfmt::Hex;
use rt_config::pn_rt_env_get;
use rt_texture::bcn::is_bcn_nvn_format;
use rt_texture::image::PnTexImg;
use rt_texture::texlimit::PN_TEX_TL_GPU_FRAMES;
use std::ffi::CStr;
use std::fmt::Write;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

/// `NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS` (`0x1`).
pub(super) const POOL_CPU_NO_ACCESS: u32 = 0x1;
/// `NVN_MEMORY_POOL_FLAGS_VIRTUAL` (`0x200`).
pub(super) const POOL_VIRTUAL: u32 = 0x200;
/// `VK_IMAGE_USAGE_TRANSFER_SRC_BIT` (`0x1`) | `VK_IMAGE_USAGE_TRANSFER_DST_BIT` (`0x2`).
pub(super) const USAGE_TRANSFER_RW: u32 = 0x1 | 0x2;
/// Maximum subresources tracked in a single spill plan (e.g. 16 mips * 6 faces).
pub(super) const VPOOL_SPILL_MAX_COPIES: usize = 96;
/// Default per-image staging cap (32 MiB) so one giant surface cannot spike RAM during spill.
pub(super) const VPOOL_SPILL_MAX_BYTES: u64 = 32 << 20;
/// Staging offset alignment matching Vulkan buffer copy requirements.
pub(super) const VPOOL_SPILL_ALIGN: u64 = 16;

/// Cached `DM_VK_VPOOL_SPILL` switch: `0` = uninitialized, `1` = off, `2` = on.
static VPOOL_SPILL_ENV: AtomicU8 = AtomicU8::new(0);

/// Returns whether the opt-in `DM_VK_VPOOL_SPILL` switch is enabled (default `false`).
pub(super) fn vpool_spill_enabled() -> bool {
    match VPOOL_SPILL_ENV.load(Relaxed) {
        1 => return false,
        2 => return true,
        _ => {}
    }
    let on = parse_spill_env();
    VPOOL_SPILL_ENV.store(if on { 2 } else { 1 }, Relaxed);
    on
}

fn parse_spill_env() -> bool {
    // SAFETY: static NUL-terminated ASCII key.
    let ptr = unsafe { pn_rt_env_get(c"DM_VK_VPOOL_SPILL".as_ptr()) };
    if ptr.is_null() {
        return false;
    }
    // SAFETY: `pn_rt_env_get` returns a NUL-terminated string valid for the process lifetime.
    let s = unsafe { CStr::from_ptr(ptr) }.to_bytes();
    parse_spill_flag(s)
}

fn parse_spill_flag(val: &[u8]) -> bool {
    matches!(
        val,
        b"1" | b"true" | b"TRUE" | b"on" | b"ON" | b"yes" | b"YES"
    )
}

/// Classification of an eligible virtual-pool GPU render target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum VpoolSpillClass {
    /// Single-sampled uncompressed color image with `TRANSFER_SRC | TRANSFER_DST`.
    ColorSingle,
}

/// Exact reason a GPU-written image is not eligible for virtual-pool spill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum VpoolSpillSkip {
    NotVirtualNoAccess,
    NotIdle,
    BusyOrHeld,
    SharedMemory,
    SparseOrMapped,
    Multisampled,
    DepthStencil,
    CompressedFormat,
    MissingTransferUsage,
    PoolDead,
    Special,
    InvalidGeometry,
    ExceedsCap,
}

/// Pure inputs for [`vpool_spill_classify`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct VpoolSpillIn {
    pub gpu_owned: bool,
    pub frame: u64,
    pub last_frame: u64,
    pub last_fence: u64,
    pub done: u64,
    pub pool_live: bool,
    pub pool_flags: u32,
    pub pool_sparse: bool,
    pub has_vpool: bool,
    pub has_rs: bool,
    pub is_child: bool,
    pub has_kids: bool,
    pub holds: i32,
    pub linger: u64,
    pub rw_pend: u32,
    pub cpu_dirty: bool,
    pub wb_pending: bool,
    pub tiled_wb_levels: u32,
    pub rsc: bool,
    pub mem_zero_shared: bool,
    pub mem_family: bool,
    pub gl_ahb: bool,
    pub is_video: bool,
    pub vbind: bool,
    pub astc_transcode: bool,
    pub soft: bool,
    pub pdead: bool,
    pub base: u32,
    pub usage: u32,
    pub samples: u32,
    pub fmt_kind: u8,
    pub bw: u8,
    pub bh: u8,
    pub bpb: u8,
    pub is_bcn_nvn: bool,
    pub w: u32,
    pub h: u32,
    pub depth: u32,
    pub layers: u32,
    pub levels: u32,
}

impl VpoolSpillIn {
    /// Builds classifier inputs from a live [`PnTexImg`] and pool query results.
    pub(super) fn from_img(
        im: &PnTexImg,
        frame: u64,
        done: u64,
        pool_live: bool,
        pool_flags: u32,
        pool_sparse: bool,
    ) -> Self {
        Self {
            gpu_owned: im.gpu_owned != 0,
            frame,
            last_frame: im.last_frame,
            last_fence: im.last_fence,
            done,
            pool_live,
            pool_flags,
            pool_sparse,
            has_vpool: !im.vpool.is_null(),
            has_rs: !im.rs.is_null(),
            is_child: !im.par.is_null(),
            has_kids: im.nkids != 0,
            holds: im.holds,
            linger: im.linger,
            rw_pend: im.rw_pend,
            cpu_dirty: im.cpu_dirty != 0,
            wb_pending: im.wb_pending != 0,
            tiled_wb_levels: im.tiled_wb_levels,
            rsc: im.rsc != 0,
            mem_zero_shared: im.m.z != 0,
            mem_family: im.m.fam != 0,
            gl_ahb: im.gl_ahb != 0,
            is_video: im.is_video != 0,
            vbind: im.vbind != 0,
            astc_transcode: im.astc_transcode != 0,
            soft: im.soft != 0,
            pdead: im.pdead != 0,
            base: im.base,
            usage: im.usage,
            samples: im.game_samples(),
            fmt_kind: im.f.kind,
            bw: im.f.bw,
            bh: im.f.bh,
            bpb: im.f.bpb,
            is_bcn_nvn: is_bcn_nvn_format(im.d.format),
            w: im.w,
            h: im.h,
            depth: im.depth,
            layers: im.layers,
            levels: im.levels,
        }
    }
}

/// Classifies whether a GPU-written image is a resting virtual-pool render target eligible for
/// lossless GPU -> host spill and restore.
pub(super) fn vpool_spill_classify(
    input: &VpoolSpillIn,
) -> Result<VpoolSpillClass, VpoolSpillSkip> {
    let is_vpool_rt =
        (input.pool_flags & POOL_VIRTUAL) != 0 && (input.pool_flags & POOL_CPU_NO_ACCESS) != 0;
    if !input.gpu_owned || !is_vpool_rt {
        return Err(VpoolSpillSkip::NotVirtualNoAccess);
    }
    if !input.pool_live {
        return Err(VpoolSpillSkip::PoolDead);
    }
    if input.pool_sparse || input.has_vpool || input.has_rs {
        return Err(VpoolSpillSkip::SparseOrMapped);
    }
    let rest = input.last_frame != 0
        && input.frame.saturating_sub(input.last_frame) >= PN_TEX_TL_GPU_FRAMES;
    let waits = input.last_fence != 0 && input.done < input.last_fence;
    if !rest || waits {
        return Err(VpoolSpillSkip::NotIdle);
    }
    if input.is_child
        || input.has_kids
        || input.holds != 0
        || input.linger != 0
        || input.rw_pend != 0
        || input.cpu_dirty
        || input.wb_pending
        || input.tiled_wb_levels != 0
        || input.rsc
    {
        return Err(VpoolSpillSkip::BusyOrHeld);
    }
    if input.mem_zero_shared || input.mem_family {
        return Err(VpoolSpillSkip::SharedMemory);
    }
    if input.gl_ahb
        || input.is_video
        || input.vbind
        || input.astc_transcode
        || input.soft
        || input.pdead
        || input.base != 0
    {
        return Err(VpoolSpillSkip::Special);
    }
    if input.fmt_kind >= 3 {
        return Err(VpoolSpillSkip::DepthStencil);
    }
    if input.samples != 1 {
        return Err(VpoolSpillSkip::Multisampled);
    }
    if input.is_bcn_nvn || input.bw != 1 || input.bh != 1 {
        return Err(VpoolSpillSkip::CompressedFormat);
    }
    if (input.usage & USAGE_TRANSFER_RW) != USAGE_TRANSFER_RW {
        return Err(VpoolSpillSkip::MissingTransferUsage);
    }
    if input.bpb == 0
        || input.w == 0
        || input.h == 0
        || input.depth == 0
        || input.layers == 0
        || input.levels == 0
    {
        return Err(VpoolSpillSkip::InvalidGeometry);
    }
    Ok(VpoolSpillClass::ColorSingle)
}

/// Geometry required to build a staging copy plan for one color image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct VpoolSpillGeom {
    pub w: u32,
    pub h: u32,
    pub depth: u32,
    pub layers: u32,
    pub levels: u32,
    pub bpb: u8,
}

/// Planned `VkBufferImageCopy` region for one `(level, layer)` subresource.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct VpoolSpillSubres {
    pub level: u32,
    pub layer: u32,
    pub buf_offset: u64,
    pub byte_len: u64,
    pub extent: [u32; 3],
}

/// Complete staging layout for spilling and restoring all subresources of an image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct VpoolSpillPlan {
    pub staging_size: u64,
    pub copies: Vec<VpoolSpillSubres>,
}

/// Builds an overflow-safe, 16-byte-aligned staging copy plan covering every `(level, layer)`
/// subresource of `geom`, enforcing `max_staging` and [`VPOOL_SPILL_MAX_COPIES`].
pub(super) fn plan_vpool_spill(
    geom: &VpoolSpillGeom,
    max_staging: u64,
) -> Result<VpoolSpillPlan, VpoolSpillSkip> {
    if geom.bpb == 0
        || geom.w == 0
        || geom.h == 0
        || geom.depth == 0
        || geom.layers == 0
        || geom.levels == 0
    {
        return Err(VpoolSpillSkip::InvalidGeometry);
    }
    let total_copies = usize::try_from(geom.levels)
        .ok()
        .and_then(|l| {
            usize::try_from(geom.layers)
                .ok()
                .and_then(|a| l.checked_mul(a))
        })
        .ok_or(VpoolSpillSkip::InvalidGeometry)?;
    if total_copies > VPOOL_SPILL_MAX_COPIES {
        return Err(VpoolSpillSkip::ExceedsCap);
    }
    let mut copies = Vec::with_capacity(total_copies);
    let mut offset = 0u64;
    let bpb = u64::from(geom.bpb);
    for lv in 0..geom.levels {
        let mw = (geom.w >> lv.min(31)).max(1);
        let mh = (geom.h >> lv.min(31)).max(1);
        let md = (geom.depth >> lv.min(31)).max(1);
        let byte_len = u64::from(mw)
            .checked_mul(u64::from(mh))
            .and_then(|px| px.checked_mul(u64::from(md)))
            .and_then(|px| px.checked_mul(bpb))
            .ok_or(VpoolSpillSkip::InvalidGeometry)?;
        for layer in 0..geom.layers {
            let aligned = offset
                .checked_add(VPOOL_SPILL_ALIGN - 1)
                .map(|v| v & !(VPOOL_SPILL_ALIGN - 1))
                .ok_or(VpoolSpillSkip::InvalidGeometry)?;
            let next = aligned
                .checked_add(byte_len)
                .ok_or(VpoolSpillSkip::InvalidGeometry)?;
            if next > max_staging {
                return Err(VpoolSpillSkip::ExceedsCap);
            }
            copies.push(VpoolSpillSubres {
                level: lv,
                layer,
                buf_offset: aligned,
                byte_len,
                extent: [mw, mh, md],
            });
            offset = next;
        }
    }
    Ok(VpoolSpillPlan {
        staging_size: offset,
        copies,
    })
}

/// Host backing acceptance rule for unified-memory mobile SoCs.
///
/// Copying an uncompressed GPU image into uncompressed anonymous CPU heap saves 0 bytes of total
/// RAM. A spill is worthwhile only when backed by an unlinked file (evictable off RAM) or when
/// compression shrinks it to at most `max_ratio_num / max_ratio_den` of its raw size.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct VpoolBackingPolicy {
    pub file_backed: bool,
    pub max_ratio_num: u64,
    pub max_ratio_den: u64,
}

impl Default for VpoolBackingPolicy {
    fn default() -> Self {
        Self {
            file_backed: false,
            max_ratio_num: 1,
            max_ratio_den: 2,
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
impl VpoolBackingPolicy {
    /// Returns whether storing `stored_bytes` for a `raw_bytes` image saves real RAM.
    pub(super) fn accepts(&self, raw_bytes: u64, stored_bytes: u64) -> bool {
        if raw_bytes == 0 {
            return false;
        }
        if self.file_backed {
            return true;
        }
        if self.max_ratio_den == 0 {
            return false;
        }
        u128::from(stored_bytes) * u128::from(self.max_ratio_den)
            <= u128::from(raw_bytes) * u128::from(self.max_ratio_num)
    }
}

/// Read-only census tally of resting virtual-pool GPU render targets (`pflags & 0x201 == 0x201`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct VpoolSpillCensus {
    pub eligible_n: u32,
    pub eligible_bytes: u64,
    pub depth_n: u32,
    pub depth_bytes: u64,
    pub msaa_n: u32,
    pub msaa_bytes: u64,
    pub shared_n: u32,
    pub shared_bytes: u64,
    pub cap_n: u32,
    pub cap_bytes: u64,
    pub other_n: u32,
    pub other_bytes: u64,
    pub top_serial: u64,
    pub top_bytes: u64,
    pub top_flags: u32,
    pub top_pflags: u32,
}

impl VpoolSpillCensus {
    pub(super) fn record(&mut self, im: &PnTexImg, input: &VpoolSpillIn) {
        let is_vpool_rt =
            (input.pool_flags & POOL_VIRTUAL) != 0 && (input.pool_flags & POOL_CPU_NO_ACCESS) != 0;
        if !input.gpu_owned || !is_vpool_rt {
            return;
        }
        let rest = input.last_frame != 0
            && input.frame.saturating_sub(input.last_frame) >= PN_TEX_TL_GPU_FRAMES;
        if !rest || input.is_child {
            return;
        }
        let bytes = im.bytes;
        match vpool_spill_classify(input) {
            Ok(VpoolSpillClass::ColorSingle) => {
                let geom = VpoolSpillGeom {
                    w: input.w,
                    h: input.h,
                    depth: input.depth,
                    layers: input.layers,
                    levels: input.levels,
                    bpb: input.bpb,
                };
                match plan_vpool_spill(&geom, VPOOL_SPILL_MAX_BYTES) {
                    Ok(_) => {
                        self.eligible_n += 1;
                        self.eligible_bytes += bytes;
                        if bytes > self.top_bytes {
                            self.top_bytes = bytes;
                            self.top_serial = im.serial;
                            self.top_flags = im.d.flags as u32;
                            self.top_pflags = input.pool_flags;
                        }
                    }
                    Err(_) => {
                        self.cap_n += 1;
                        self.cap_bytes += bytes;
                    }
                }
            }
            Err(VpoolSpillSkip::DepthStencil) => {
                self.depth_n += 1;
                self.depth_bytes += bytes;
            }
            Err(VpoolSpillSkip::Multisampled) => {
                self.msaa_n += 1;
                self.msaa_bytes += bytes;
            }
            Err(VpoolSpillSkip::SharedMemory) => {
                self.shared_n += 1;
                self.shared_bytes += bytes;
            }
            Err(_) => {
                self.other_n += 1;
                self.other_bytes += bytes;
            }
        }
    }

    pub(super) fn format_line(&self) -> String {
        let mib = |b: u64| b as f64 / 1_048_576.0;
        let mut line = format!(
            "ctl: vpool spill candidates (DM_VK_VPOOL_SPILL, dry-run): color={:.1} MiB ({}), depth={:.1} MiB ({}), msaa={:.1} MiB ({}), shared={:.1} MiB ({}), over_cap={:.1} MiB ({}), other={:.1} MiB ({})",
            mib(self.eligible_bytes),
            self.eligible_n,
            mib(self.depth_bytes),
            self.depth_n,
            mib(self.msaa_bytes),
            self.msaa_n,
            mib(self.shared_bytes),
            self.shared_n,
            mib(self.cap_bytes),
            self.cap_n,
            mib(self.other_bytes),
            self.other_n,
        );
        if self.top_serial != 0 {
            let _ = write!(
                line,
                " (top: serial {} {:.1} MiB flags={} pflags={})",
                self.top_serial,
                mib(self.top_bytes),
                Hex(u64::from(self.top_flags)),
                Hex(u64::from(self.top_pflags)),
            );
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_vpool_rt() -> VpoolSpillIn {
        VpoolSpillIn {
            gpu_owned: true,
            frame: 300,
            last_frame: 100,
            last_fence: 50,
            done: 60,
            pool_live: true,
            pool_flags: 0x2a1, // VIRTUAL | COMPRESSIBLE | GPU_CACHED | CPU_NO_ACCESS
            usage: USAGE_TRANSFER_RW,
            samples: 1,
            fmt_kind: 0,
            bw: 1,
            bh: 1,
            bpb: 4,
            w: 1600,
            h: 900,
            depth: 1,
            layers: 1,
            levels: 1,
            ..Default::default()
        }
    }

    #[test]
    fn vpool_spill_env_defaults_off_and_parses_booleans() {
        assert!(!parse_spill_flag(b""));
        assert!(!parse_spill_flag(b"0"));
        assert!(!parse_spill_flag(b"false"));
        assert!(parse_spill_flag(b"1"));
        assert!(parse_spill_flag(b"true"));
        assert!(parse_spill_flag(b"on"));
        assert!(!vpool_spill_enabled());
    }

    #[test]
    fn classifies_pflags_0x2a1_targets_and_rejects_unsafe_cases() {
        let ok = base_vpool_rt();
        assert_eq!(vpool_spill_classify(&ok), Ok(VpoolSpillClass::ColorSingle));

        // Normal CPU-accessible pools (0x24) belong to sweep_idle_wb, never vpool spill.
        assert_eq!(
            vpool_spill_classify(&VpoolSpillIn {
                pool_flags: 0x24,
                ..ok
            }),
            Err(VpoolSpillSkip::NotVirtualNoAccess)
        );
        assert_eq!(
            vpool_spill_classify(&VpoolSpillIn {
                pool_flags: 0x200, // missing CPU_NO_ACCESS
                ..ok
            }),
            Err(VpoolSpillSkip::NotVirtualNoAccess)
        );
        assert_eq!(
            vpool_spill_classify(&VpoolSpillIn {
                pool_live: false,
                ..ok
            }),
            Err(VpoolSpillSkip::PoolDead)
        );
        assert_eq!(
            vpool_spill_classify(&VpoolSpillIn {
                has_vpool: true,
                ..ok
            }),
            Err(VpoolSpillSkip::SparseOrMapped)
        );
        assert_eq!(
            vpool_spill_classify(&VpoolSpillIn { has_rs: true, ..ok }),
            Err(VpoolSpillSkip::SparseOrMapped)
        );
        assert_eq!(
            vpool_spill_classify(&VpoolSpillIn {
                last_frame: 250,
                ..ok
            }),
            Err(VpoolSpillSkip::NotIdle)
        );
        assert_eq!(
            vpool_spill_classify(&VpoolSpillIn { done: 49, ..ok }),
            Err(VpoolSpillSkip::NotIdle)
        );
        assert_eq!(
            vpool_spill_classify(&VpoolSpillIn { holds: 1, ..ok }),
            Err(VpoolSpillSkip::BusyOrHeld)
        );
        assert_eq!(
            vpool_spill_classify(&VpoolSpillIn {
                mem_family: true,
                ..ok
            }),
            Err(VpoolSpillSkip::SharedMemory)
        );
        assert_eq!(
            vpool_spill_classify(&VpoolSpillIn {
                mem_zero_shared: true,
                ..ok
            }),
            Err(VpoolSpillSkip::SharedMemory)
        );
        assert_eq!(
            vpool_spill_classify(&VpoolSpillIn { fmt_kind: 3, ..ok }),
            Err(VpoolSpillSkip::DepthStencil)
        );
        assert_eq!(
            vpool_spill_classify(&VpoolSpillIn { samples: 4, ..ok }),
            Err(VpoolSpillSkip::Multisampled)
        );
        assert_eq!(
            vpool_spill_classify(&VpoolSpillIn {
                is_bcn_nvn: true,
                ..ok
            }),
            Err(VpoolSpillSkip::CompressedFormat)
        );
        assert_eq!(
            vpool_spill_classify(&VpoolSpillIn { usage: 0x1, ..ok }),
            Err(VpoolSpillSkip::MissingTransferUsage)
        );
        assert_eq!(
            vpool_spill_classify(&VpoolSpillIn { base: 1, ..ok }),
            Err(VpoolSpillSkip::Special)
        );
    }

    #[test]
    fn plans_mip_chain_and_enforces_caps_and_alignment() {
        let geom = VpoolSpillGeom {
            w: 16,
            h: 12,
            depth: 1,
            layers: 2,
            levels: 3,
            bpb: 4,
        };
        let plan = plan_vpool_spill(&geom, 1 << 20).expect("valid plan");
        assert_eq!(plan.copies.len(), 6);
        // Level 0: 16x12x4 = 768 (aligned 16), 2 layers
        assert_eq!(plan.copies[0].buf_offset, 0);
        assert_eq!(plan.copies[0].byte_len, 768);
        assert_eq!(plan.copies[1].buf_offset, 768);
        // Level 1: 8x6x4 = 192
        assert_eq!(plan.copies[2].extent, [8, 6, 1]);
        assert_eq!(plan.copies[2].byte_len, 192);
        // Level 2: 4x3x4 = 48
        assert_eq!(plan.copies[4].extent, [4, 3, 1]);
        assert_eq!(plan.copies[4].byte_len, 48);
        assert_eq!(plan.staging_size, 2 * (768 + 192 + 48));

        // Unaligned level sizes are padded to 16 bytes for Vulkan copies.
        let tiny = VpoolSpillGeom {
            w: 1,
            h: 1,
            depth: 1,
            layers: 2,
            levels: 1,
            bpb: 1,
        };
        let tp = plan_vpool_spill(&tiny, 1024).expect("tiny plan");
        assert_eq!(tp.copies[0].buf_offset, 0);
        assert_eq!(tp.copies[1].buf_offset, 16);
        assert_eq!(tp.staging_size, 17);

        // Per-image cap blocks oversized targets.
        let huge = VpoolSpillGeom {
            w: 4096,
            h: 4096,
            depth: 1,
            layers: 1,
            levels: 1,
            bpb: 4,
        };
        assert_eq!(
            plan_vpool_spill(&huge, VPOOL_SPILL_MAX_BYTES),
            Err(VpoolSpillSkip::ExceedsCap)
        );
    }

    #[test]
    fn backing_policy_requires_file_back_or_real_compression() {
        let compressed_only = VpoolBackingPolicy::default();
        assert!(!compressed_only.accepts(1024, 1024));
        assert!(!compressed_only.accepts(1024, 600));
        assert!(compressed_only.accepts(1024, 512));
        assert!(!compressed_only.accepts(0, 0));

        let file_backed = VpoolBackingPolicy {
            file_backed: true,
            ..Default::default()
        };
        assert!(file_backed.accepts(1024, 1024));
    }

    #[test]
    fn census_groups_vpool_candidates_and_formats_summary() {
        // SAFETY: all-zero image with test fields populated.
        let mut im: PnTexImg = unsafe { std::mem::zeroed() };
        im.serial = 42;
        im.bytes = 8 << 20;
        im.d.flags = 0x8;
        let mut c = VpoolSpillCensus::default();
        let ok = base_vpool_rt();
        c.record(&im, &ok);
        c.record(&im, &VpoolSpillIn { fmt_kind: 3, ..ok });
        c.record(&im, &VpoolSpillIn { samples: 4, ..ok });
        c.record(
            &im,
            &VpoolSpillIn {
                mem_family: true,
                ..ok
            },
        );
        // Non-virtual pool target must be ignored.
        c.record(
            &im,
            &VpoolSpillIn {
                pool_flags: 0x24,
                ..ok
            },
        );
        assert_eq!((c.eligible_n, c.eligible_bytes), (1, 8 << 20));
        assert_eq!((c.depth_n, c.msaa_n, c.shared_n), (1, 1, 1));
        let line = c.format_line();
        assert!(line.contains("color=8.0 MiB (1)"), "{line}");
        assert!(line.contains("depth=8.0 MiB (1)"), "{line}");
        assert!(line.contains("msaa=8.0 MiB (1)"), "{line}");
        assert!(line.contains("shared=8.0 MiB (1)"), "{line}");
        assert!(
            line.contains("serial 42 8.0 MiB flags=0x8 pflags=0x2a1"),
            "{line}"
        );
    }
}
