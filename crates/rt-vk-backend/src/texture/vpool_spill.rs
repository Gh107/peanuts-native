// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Opt-in lossless async spill and restore for resting virtual-pool GPU render targets
//! (`NVN_MEMORY_POOL_FLAGS_VIRTUAL | CPU_NO_ACCESS`, e.g. `pflags=0x2a1`, `flags=0x8`).
//!
//! Because these render targets have no CPU-accessible guest storage (`vpool=0`, `rs=0`),
//! [`super::limit::Tex::sweep_idle_wb`] cannot write them back to guest RAM. When
//! `DM_VK_VPOOL_SPILL=1` (default OFF), spill write-out runs in four non-blocking phases with no
//! `vkQueueWaitIdle`, no synchronous `vkQueueSubmit`, and no `pwrite()` under `g_tmu` or `g_pl_use`:
//!
//! 0. **Select (`sweep`)** under `g_tmu`: enqueue up to `VPOOL_SPILL_CAP` eligible idle targets.
//! 1. **Record (`record_queued`)** from `Tex::write_back` (strictly outside a render pass):
//!    allocate a transient host-visible staging buffer, emit `vkCmdCopyImageToBuffer` plus a
//!    `TRANSFER -> HOST` barrier on the recording command buffer, and tag `spill_fence`.
//! 2. **Off-thread write (`sweep` -> `"vpool-spill-io"`)**: once `done > spill_fence`, hand the
//!    staging buffer to the background writer thread which opens an unlinked temporary file under
//!    resolved `DM_TEMP` (`O_TMPFILE`, falling back to `mkstemp` + `unlink`) and calls
//!    `FileExt::write_all_at`. A staging buffer whose fence has not retired is never freed.
//! 3. **Commit (`sweep`)** under `g_tmu`: destroy completed staging buffers on the replay thread,
//!    re-verify every invariant (key, `img_handle`, `usage`, `last_frame`, `L.size`, `gpu_owned`,
//!    `!busy`, `m.z == 0`, no overlapping live image with `last_frame >= spilled_frame`), insert the
//!    `SpilledEntry`, and call `Tex::give_up`.
//!
//! On recreation, `vka_tex.c` skips `g_zwant` (zero-sharing) whenever
//! [`pn_vkb_vpool_spill_has`] returns true, and [`try_restore`] validates all invariants, copies
//! pixels synchronously via `pread` on the texture-miss path after dropping the `SPILL` mutex
//! (re-checking entry generation before removing it and recording the copy), emits
//! `vkCmdCopyBufferToImage` with barriers before the `ST_ZERO` clear, retires the staging buffer
//! via `pn_tex_retire_fence`, and sets `gpu_owned = 1`.

use super::vk::*;
use super::{Tex, lock};
use crate::diag::cfmt::Hex;
use rt_config::{PnConfigStrId, pn_rt_config_str};
use rt_texture::bcn::is_bcn_nvn_format;
use rt_texture::cache::PnTexCache;
use rt_texture::content::PnTexContent;
use rt_texture::image::PnTexImg;
use rt_texture::texlimit::PN_TEX_TL_GPU_FRAMES;
use rt_texture::texown::pn_tex_retire_fence;
use std::collections::HashMap;
use std::ffi::{CStr, c_void};
use std::fmt::Write;
use std::fs::File;
use std::io;
use std::path::Path;
use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};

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
/// Frames between opt-in virtual-pool spill sweeps.
const VPOOL_SPILL_SWEEP_FRAMES: u64 = 60;
/// Maximum images queued per sweep to bound per-frame command/staging overhead.
const VPOOL_SPILL_CAP: usize = 4;
/// Maximum concurrent in-flight/writing spill jobs.
const VPOOL_SPILL_MAX_INFLIGHT: usize = 4;
/// Maximum live spilled entries retained at once.
const VPOOL_SPILL_MAX_ENTRIES: usize = 256;
/// Maximum total bytes retained across all spilled entries (512 MiB).
const VPOOL_SPILL_TOTAL_MAX: u64 = 512 << 20;

/// Fast-path flags avoiding mutex acquisition when no entries or pending work exist.
static VPOOL_SPILL_NONEMPTY: AtomicBool = AtomicBool::new(false);
static VPOOL_SPILL_QUEUED: AtomicBool = AtomicBool::new(false);
static VPOOL_SPILL_HAS_WORK: AtomicBool = AtomicBool::new(false);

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
        || (geom.depth > 1 && geom.layers > 1)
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

/// Exact 8-field identity key for restoring a spilled virtual-pool image losslessly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct VpoolSpillKey {
    pub serial: u64,
    pub mem_addr: u64,
    pub w: u32,
    pub h: u32,
    pub depth: u32,
    pub levels: u32,
    pub layers: u32,
    pub vk_fmt: i32,
}

impl VpoolSpillKey {
    fn from_img(im: &PnTexImg) -> Self {
        Self {
            serial: im.serial,
            mem_addr: im.mem.addr() as u64,
            w: im.w,
            h: im.h,
            depth: im.depth,
            levels: im.levels,
            layers: im.layers,
            vk_fmt: im.f.vk,
        }
    }
}

/// Pure range-overlap predicate for `[a0, a0 + len0)` and `[a1, a1 + len1)`.
fn ranges_overlap(a0: u64, len0: u64, a1: u64, len1: u64) -> bool {
    if len0 == 0 || len1 == 0 {
        return false;
    }
    let e0 = a0.saturating_add(len0);
    let e1 = a1.saturating_add(len1);
    a0 < e1 && a1 < e0
}

/// Pure invalidation predicate: overlaps `[a, e)` AND `frame >= entry_frame` (same-frame included).
fn should_invalidate_range(
    entry_mem: u64,
    entry_storage_size: u64,
    entry_frame: u64,
    a: u64,
    e: u64,
    frame: u64,
) -> bool {
    e > a && ranges_overlap(entry_mem, entry_storage_size, a, e - a) && frame >= entry_frame
}

/// Validates that a newly created target can safely receive spilled pixels without corrupting
/// zero-shared, family-shared, rescaled, sparse-offset, child, or incompatible images.
fn restore_guards_ok(im: &PnTexImg) -> bool {
    im.m.z == 0
        && im.m.fam == 0
        && im.rsc == 0
        && im.base == 0
        && im.par.is_null()
        && im.astc_transcode == 0
        && !im.img.is_null()
        && !im.mem.is_null()
        && im.pdead == 0
        && im.gl_ahb == 0
        && im.is_video == 0
        && im.vbind == 0
        && im.soft == 0
        && im.f.kind < 3
        && im.game_samples() == 1
        && (im.usage & USAGE_TRANSFER_RW) == USAGE_TRANSFER_RW
        && im.L.size != 0
}

/// Checks whether any other live image overlaps `[im.mem, im.mem + im.L.size)` with
/// `o.last_frame >= min_frame` (same-frame writes included).
///
/// # Safety
/// Caller holds `g_tmu`; `c` and `im` are valid.
unsafe fn has_overlapping_live(c: *mut PnTexCache, im: *mut PnTexImg, min_frame: u64) -> bool {
    // SAFETY: caller holds `g_tmu`.
    unsafe {
        let mem = (*im).mem.addr() as u64;
        let len = (*im).L.size;
        if mem == 0 || len == 0 {
            return false;
        }
        for &o in (*c).live() {
            if o == im {
                continue;
            }
            let other = &*o;
            if other.mem.is_null() || other.L.size == 0 || other.last_frame < min_frame {
                continue;
            }
            if ranges_overlap(mem, len, other.mem.addr() as u64, other.L.size) {
                return true;
            }
        }
    }
    false
}

/// Resolves the configured `DM_TEMP` directory via `rt-config` without ever falling back to
/// SELinux-denied paths such as `/data/local/tmp`.
fn resolved_dm_temp() -> Option<std::path::PathBuf> {
    let raw = pn_rt_config_str(PnConfigStrId::Temp);
    if raw.is_null() {
        return None;
    }
    // SAFETY: `pn_rt_config_str` returns a NUL-terminated string living for the process.
    let s = unsafe { CStr::from_ptr(raw) }.to_str().ok()?;
    if s.is_empty() {
        return None;
    }
    let path = std::path::PathBuf::from(s);
    path.is_dir().then_some(path)
}

/// Unlinked temporary file backing one spilled image (`pwrite` / `pread`).
struct SpillFile {
    file: File,
    #[cfg(not(unix))]
    path: std::path::PathBuf,
}

#[cfg(not(unix))]
impl Drop for SpillFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl SpillFile {
    fn open_unlinked() -> io::Result<Self> {
        let dir = resolved_dm_temp().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "DM_TEMP is not configured or not a directory",
            )
        })?;
        Self::open_unlinked_in(&dir)
    }

    #[cfg(unix)]
    fn open_unlinked_in(dir: &Path) -> io::Result<Self> {
        use std::ffi::CString;
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        use std::os::unix::io::FromRawFd;

        if !dir.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "spill temp directory does not exist",
            ));
        }

        #[cfg(any(target_os = "linux", target_os = "android"))]
        if let Ok(c_dir) = CString::new(dir.as_os_str().as_bytes()) {
            // SAFETY: valid NUL-terminated directory path; O_TMPFILE creates an unnamed inode.
            let fd = unsafe {
                libc::open(
                    c_dir.as_ptr(),
                    libc::O_RDWR | libc::O_TMPFILE | libc::O_CLOEXEC,
                    0o600,
                )
            };
            if fd >= 0 {
                // SAFETY: `fd` is newly opened and owned exclusively here.
                return Ok(Self {
                    file: unsafe { File::from_raw_fd(fd) },
                });
            }
        }

        // Fallback for filesystems without O_TMPFILE: mkstemp + immediate unlink.
        let mut template = dir
            .join("pn-vpool-spill-XXXXXX")
            .into_os_string()
            .into_vec();
        template.push(0);
        // SAFETY: `template` is mutable, NUL-terminated, and ends with `XXXXXX`.
        let fd = unsafe { libc::mkstemp(template.as_mut_ptr().cast()) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: best-effort close-on-exec and immediate unlink of the created template path.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
            libc::unlink(template.as_ptr().cast());
            Ok(Self {
                file: File::from_raw_fd(fd),
            })
        }
    }

    #[cfg(not(unix))]
    fn open_unlinked_in(dir: &Path) -> io::Result<Self> {
        use std::fs::OpenOptions;
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        for _ in 0..16 {
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!("pn-vpool-spill-{}-{id}.tmp", std::process::id()));
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => return Ok(Self { file, path }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "failed to create spill temp file",
        ))
    }

    #[cfg(unix)]
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        use std::os::unix::fs::FileExt;
        self.file.write_all_at(bytes, 0)
    }

    #[cfg(unix)]
    fn read_exact(&self, buf: &mut [u8]) -> io::Result<()> {
        use std::os::unix::fs::FileExt;
        self.file.read_exact_at(buf, 0)
    }

    #[cfg(not(unix))]
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = &self.file;
        f.seek(SeekFrom::Start(0))?;
        f.write_all(bytes)
    }

    #[cfg(not(unix))]
    fn read_exact(&self, buf: &mut [u8]) -> io::Result<()> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = &self.file;
        f.seek(SeekFrom::Start(0))?;
        f.read_exact(buf)
    }
}

/// Transient host-visible staging buffer. Never destroyed while `safe_to_free == false`, preventing
/// GPU use-after-free on cancellation, timeout, or device loss.
struct SpillStaging {
    buf: u64,
    mem: u64,
    mapped: usize,
    safe_to_free: bool,
}

// SAFETY: `mapped` is accessed exclusively by the owning thread after `done > spill_fence`,
// and Vulkan destruction always runs on the replay thread after `safe_to_free` becomes true.
unsafe impl Send for SpillStaging {}

impl SpillStaging {
    fn alloc(t: &Tex, size: u64, usage: u32, prefer_cached: bool) -> Result<Self, i32> {
        if size == 0 {
            return Err(OUT_OF_HOST_MEMORY);
        }
        let info = BufferInfo {
            size,
            usage,
            ..Default::default()
        };
        let buf = Vk::make(t.device(), t.vk.create_buffer, &info)?;
        let mut need = MemoryRequirements::default();
        // SAFETY: newly created buffer owned by this device.
        unsafe { (t.vk.buffer_requirements)(t.device(), buf, &mut need) };
        let coherent = MEMORY_HOST_VISIBLE | MEMORY_HOST_COHERENT;
        let memory_type = if prefer_cached {
            [coherent | MEMORY_HOST_CACHED, coherent]
                .into_iter()
                // SAFETY: plain query.
                .map(|want| unsafe { (t.host.memory_type)(need.types, want, 0) })
                .find(|ty| *ty != !0)
        } else {
            // SAFETY: plain query.
            let ty = unsafe { (t.host.memory_type)(need.types, coherent, 0) };
            (ty != !0).then_some(ty)
        };
        let Some(memory_type) = memory_type else {
            // SAFETY: buffer was never bound or submitted.
            unsafe { (t.vk.destroy_buffer)(t.device(), buf, null()) };
            return Err(OUT_OF_DEVICE_MEMORY);
        };
        let alloc_info = AllocateInfo {
            size: need.size.max(size),
            memory_type,
            ..Default::default()
        };
        let mem = match Vk::make(t.device(), t.vk.allocate_memory, &alloc_info) {
            Ok(m) => m,
            Err(r) => {
                // SAFETY: buffer was never bound or submitted.
                unsafe { (t.vk.destroy_buffer)(t.device(), buf, null()) };
                return Err(r);
            }
        };
        // SAFETY: both newly created for each other.
        let r = unsafe { (t.vk.bind_buffer_memory)(t.device(), buf, mem, 0) };
        if r != 0 {
            // SAFETY: never submitted.
            unsafe {
                (t.vk.destroy_buffer)(t.device(), buf, null());
                (t.vk.free_memory)(t.device(), mem, null());
            }
            return Err(r);
        }
        let mut mapped_ptr = std::ptr::null_mut();
        // SAFETY: host-visible allocation of `need.size` bytes.
        let r = unsafe { (t.vk.map_memory)(t.device(), mem, 0, size, 0, &mut mapped_ptr) };
        if r != 0 || mapped_ptr.is_null() {
            // SAFETY: never submitted.
            unsafe {
                (t.vk.destroy_buffer)(t.device(), buf, null());
                (t.vk.free_memory)(t.device(), mem, null());
            }
            return Err(if r != 0 { r } else { OUT_OF_HOST_MEMORY });
        }
        Ok(Self {
            buf,
            mem,
            mapped: mapped_ptr.addr(),
            safe_to_free: false,
        })
    }

    fn destroy_now(self, t: &Tex) {
        if !self.safe_to_free {
            // Refuse to free potentially GPU-in-flight staging memory.
            return;
        }
        // SAFETY: `safe_to_free` guarantees the GPU is done with this buffer and memory.
        unsafe {
            if self.mapped != 0 {
                (t.vk.unmap_memory)(t.device(), self.mem);
            }
            if self.buf != 0 {
                (t.vk.destroy_buffer)(t.device(), self.buf, null());
            }
            if self.mem != 0 {
                (t.vk.free_memory)(t.device(), self.mem, null());
            }
        }
    }
}

unsafe extern "C" fn destroy_spill_staging(arg: *mut c_void) {
    // SAFETY: boxed by `try_restore` and retired through `host.after`.
    let mut staging = unsafe { Box::from_raw(arg.cast::<SpillStaging>()) };
    staging.safe_to_free = true;
    if let Some(t) = super::tex() {
        staging.destroy_now(t);
    }
}

struct SpillQueued {
    key: VpoolSpillKey,
    im_addr: usize,
    img_handle: usize,
    usage: u32,
    pool: u64,
    spilled_frame: u64,
    storage_size: u64,
    bytes: u64,
    plan: VpoolSpillPlan,
}

struct SpillInFlight {
    key: VpoolSpillKey,
    im_addr: usize,
    img_handle: usize,
    usage: u32,
    pool: u64,
    spilled_frame: u64,
    storage_size: u64,
    bytes: u64,
    plan: VpoolSpillPlan,
    staging: Option<SpillStaging>,
    spill_fence: u64,
    cancelled: bool,
}

struct WritingMeta {
    job_id: u64,
    key: VpoolSpillKey,
    pool: u64,
    spilled_frame: u64,
    storage_size: u64,
    cancelled: bool,
}

struct WriteJob {
    job_id: u64,
    key: VpoolSpillKey,
    im_addr: usize,
    img_handle: usize,
    usage: u32,
    pool: u64,
    spilled_frame: u64,
    storage_size: u64,
    bytes: u64,
    plan: VpoolSpillPlan,
    staging: SpillStaging,
}

struct ReadyToEvict {
    key: VpoolSpillKey,
    im_addr: usize,
    img_handle: usize,
    usage: u32,
    pool: u64,
    spilled_frame: u64,
    storage_size: u64,
    bytes: u64,
    plan: VpoolSpillPlan,
    file: Arc<SpillFile>,
}

struct SpilledEntry {
    entry_gen: u64,
    key: VpoolSpillKey,
    pool: u64,
    spilled_frame: u64,
    storage_size: u64,
    bytes: u64,
    plan: VpoolSpillPlan,
    file: Arc<SpillFile>,
}

#[derive(Default)]
struct SpillState {
    next_sweep_frame: u64,
    next_job_id: u64,
    next_entry_gen: u64,
    queued: Vec<SpillQueued>,
    in_flight: Vec<SpillInFlight>,
    writing: Vec<WritingMeta>,
    ready_to_evict: Vec<ReadyToEvict>,
    to_free: Vec<SpillStaging>,
    entries: HashMap<VpoolSpillKey, SpilledEntry>,
    total_bytes: u64,
    spilled_n: u64,
    spilled_bytes: u64,
    restored_n: u64,
    restored_bytes: u64,
    invalidated_n: u64,
    cancelled_n: u64,
    failed_n: u64,
}

impl SpillState {
    fn sync_atomics(&self) {
        VPOOL_SPILL_NONEMPTY.store(!self.entries.is_empty(), Ordering::Release);
        VPOOL_SPILL_QUEUED.store(!self.queued.is_empty(), Ordering::Release);
        VPOOL_SPILL_HAS_WORK.store(
            !self.queued.is_empty()
                || !self.in_flight.is_empty()
                || !self.writing.is_empty()
                || !self.ready_to_evict.is_empty()
                || !self.to_free.is_empty(),
            Ordering::Release,
        );
    }

    fn has_active_for(&self, serial: u64, im_addr: usize) -> bool {
        self.queued
            .iter()
            .any(|q| q.key.serial == serial || q.im_addr == im_addr)
            || self
                .in_flight
                .iter()
                .any(|f| f.key.serial == serial || f.im_addr == im_addr)
            || self.writing.iter().any(|w| w.key.serial == serial)
            || self
                .ready_to_evict
                .iter()
                .any(|r| r.key.serial == serial || r.im_addr == im_addr)
            || self.entries.values().any(|e| e.key.serial == serial)
    }

    fn invalidate_serial_locked(&mut self, serial: u64) -> usize {
        let mut dropped = 0usize;
        let before_q = self.queued.len();
        self.queued.retain(|q| q.key.serial != serial);
        dropped += before_q - self.queued.len();

        for f in &mut self.in_flight {
            if f.key.serial == serial && !f.cancelled {
                f.cancelled = true;
                dropped += 1;
            }
        }
        for w in &mut self.writing {
            if w.key.serial == serial && !w.cancelled {
                w.cancelled = true;
                dropped += 1;
            }
        }
        let before_r = self.ready_to_evict.len();
        self.ready_to_evict.retain(|r| r.key.serial != serial);
        dropped += before_r - self.ready_to_evict.len();

        let keys: Vec<_> = self
            .entries
            .keys()
            .copied()
            .filter(|k| k.serial == serial)
            .collect();
        for k in keys {
            if let Some(e) = self.entries.remove(&k) {
                self.total_bytes = self.total_bytes.saturating_sub(e.bytes);
                dropped += 1;
            }
        }
        if dropped != 0 {
            self.invalidated_n += dropped as u64;
        }
        self.sync_atomics();
        dropped
    }

    fn invalidate_range_locked(&mut self, start: u64, end: u64, frame: u64) -> usize {
        if end <= start {
            return 0;
        }
        let mut dropped = 0usize;
        let before_q = self.queued.len();
        self.queued.retain(|q| {
            !should_invalidate_range(
                q.key.mem_addr,
                q.storage_size,
                q.spilled_frame,
                start,
                end,
                frame,
            )
        });
        dropped += before_q - self.queued.len();

        for f in &mut self.in_flight {
            if !f.cancelled
                && should_invalidate_range(
                    f.key.mem_addr,
                    f.storage_size,
                    f.spilled_frame,
                    start,
                    end,
                    frame,
                )
            {
                f.cancelled = true;
                dropped += 1;
            }
        }
        for w in &mut self.writing {
            if !w.cancelled
                && should_invalidate_range(
                    w.key.mem_addr,
                    w.storage_size,
                    w.spilled_frame,
                    start,
                    end,
                    frame,
                )
            {
                w.cancelled = true;
                dropped += 1;
            }
        }
        let before_r = self.ready_to_evict.len();
        self.ready_to_evict.retain(|r| {
            !should_invalidate_range(
                r.key.mem_addr,
                r.storage_size,
                r.spilled_frame,
                start,
                end,
                frame,
            )
        });
        dropped += before_r - self.ready_to_evict.len();

        let keys: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, e)| {
                should_invalidate_range(
                    e.key.mem_addr,
                    e.storage_size,
                    e.spilled_frame,
                    start,
                    end,
                    frame,
                )
            })
            .map(|(k, _)| *k)
            .collect();
        for k in keys {
            if let Some(e) = self.entries.remove(&k) {
                self.total_bytes = self.total_bytes.saturating_sub(e.bytes);
                dropped += 1;
            }
        }
        if dropped != 0 {
            self.invalidated_n += dropped as u64;
        }
        self.sync_atomics();
        dropped
    }

    fn invalidate_pool_locked(&mut self, pool: u64) -> usize {
        let mut dropped = 0usize;
        let before_q = self.queued.len();
        self.queued.retain(|q| q.pool != pool);
        dropped += before_q - self.queued.len();

        for f in &mut self.in_flight {
            if f.pool == pool && !f.cancelled {
                f.cancelled = true;
                dropped += 1;
            }
        }
        for w in &mut self.writing {
            if w.pool == pool && !w.cancelled {
                w.cancelled = true;
                dropped += 1;
            }
        }
        let before_r = self.ready_to_evict.len();
        self.ready_to_evict.retain(|r| r.pool != pool);
        dropped += before_r - self.ready_to_evict.len();

        let keys: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, e)| e.pool == pool)
            .map(|(k, _)| *k)
            .collect();
        for k in keys {
            if let Some(e) = self.entries.remove(&k) {
                self.total_bytes = self.total_bytes.saturating_sub(e.bytes);
                dropped += 1;
            }
        }
        if dropped != 0 {
            self.invalidated_n += dropped as u64;
        }
        self.sync_atomics();
        dropped
    }

    fn remove_entry_if_gen_locked(
        &mut self,
        key: &VpoolSpillKey,
        entry_gen: u64,
    ) -> Option<SpilledEntry> {
        if self
            .entries
            .get(key)
            .is_none_or(|e| e.entry_gen != entry_gen)
        {
            return None;
        }
        let entry = self.entries.remove(key)?;
        self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
        self.sync_atomics();
        Some(entry)
    }
}

static SPILL: OnceLock<Mutex<SpillState>> = OnceLock::new();
static WRITER: OnceLock<Option<mpsc::SyncSender<WriteJob>>> = OnceLock::new();

fn spill_state() -> &'static Mutex<SpillState> {
    SPILL.get_or_init(|| Mutex::new(SpillState::default()))
}

fn writer_tx() -> Option<&'static mpsc::SyncSender<WriteJob>> {
    WRITER
        .get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<WriteJob>(VPOOL_SPILL_MAX_INFLIGHT);
            let spawned = std::thread::Builder::new()
                .name("vpool-spill-io".to_owned())
                .spawn(move || writer_loop(rx));
            spawned.ok().map(|_| tx)
        })
        .as_ref()
}

/// Off-thread writer loop. Holds neither `g_tmu` nor `g_pl_use` and makes zero Vulkan calls.
fn writer_loop(rx: mpsc::Receiver<WriteJob>) {
    while let Ok(mut job) = rx.recv() {
        let len = job.plan.staging_size as usize;
        let write_res = (|| -> io::Result<SpillFile> {
            let file = SpillFile::open_unlinked()?;
            // SAFETY: `job.staging` is owned exclusively by this thread after `done > spill_fence`
            // and its mapped region is at least `job.plan.staging_size` bytes.
            let slice = unsafe { std::slice::from_raw_parts(job.staging.mapped as *const u8, len) };
            file.write_all(slice)?;
            Ok(file)
        })();
        job.staging.safe_to_free = true;
        let mut state = lock(spill_state());
        state.to_free.push(job.staging);
        let cancelled = state
            .writing
            .iter()
            .find(|w| w.job_id == job.job_id)
            .is_none_or(|w| w.cancelled);
        state.writing.retain(|w| w.job_id != job.job_id);
        match write_res {
            Ok(file) if !cancelled => {
                state.ready_to_evict.push(ReadyToEvict {
                    key: job.key,
                    im_addr: job.im_addr,
                    img_handle: job.img_handle,
                    usage: job.usage,
                    pool: job.pool,
                    spilled_frame: job.spilled_frame,
                    storage_size: job.storage_size,
                    bytes: job.bytes,
                    plan: job.plan,
                    file: Arc::new(file),
                });
            }
            Ok(_) => {
                state.cancelled_n += 1;
            }
            Err(_) => {
                state.failed_n += 1;
            }
        }
        state.sync_atomics();
    }
}

/// Returns whether any spilled entry currently exists (lock-free fast path).
pub(super) fn has_spilled() -> bool {
    VPOOL_SPILL_NONEMPTY.load(Ordering::Acquire)
}

/// Returns whether any candidate is waiting for `record_queued` (lock-free fast path).
pub(super) fn has_queued() -> bool {
    VPOOL_SPILL_QUEUED.load(Ordering::Acquire)
}

/// Returns whether any spill job or completed staging buffer awaits draining (lock-free fast path).
pub(super) fn has_work() -> bool {
    VPOOL_SPILL_HAS_WORK.load(Ordering::Acquire)
}

/// Lock-free-fast-pathed check used by `vka_tex.c` to skip zero-sharing (`g_zwant`) when a
/// texture serial has a spilled virtual-pool image awaiting restore.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_vpool_spill_has(serial: u64) -> bool {
    if serial == 0 || !VPOOL_SPILL_NONEMPTY.load(Ordering::Acquire) {
        return false;
    }
    lock(spill_state())
        .entries
        .values()
        .any(|e| e.key.serial == serial)
}

/// Lock-free-fast-pathed serial invalidation exported for `vka_tex.c` (`pdead` revive and
/// early-return `img_first_use` paths).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_vpool_spill_invalidate_serial(serial: u64) {
    invalidate_serial(serial);
}

/// Lock-free-fast-pathed range invalidation exported for `vka_tex.c` early-return
/// `img_first_use` paths (`m.fam`, `ST_TRACK`, `ST_SPARSE`, `ST_FILL`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_vpool_spill_invalidate_range(addr: u64, size: u64, frame: u64) {
    if size == 0 {
        return;
    }
    invalidate_range(addr, addr.saturating_add(size), frame);
}

/// Invalidates any spilled or in-flight state for `serial`.
pub(super) fn invalidate_serial(serial: u64) {
    if serial == 0
        || (!VPOOL_SPILL_NONEMPTY.load(Ordering::Acquire)
            && !VPOOL_SPILL_HAS_WORK.load(Ordering::Acquire))
    {
        return;
    }
    lock(spill_state()).invalidate_serial_locked(serial);
}

/// Invalidates any spilled or in-flight state overlapping `[start, end)` with
/// `frame >= spilled_frame` (including same-frame overwrites).
pub(super) fn invalidate_range(start: u64, end: u64, frame: u64) {
    if end <= start
        || (!VPOOL_SPILL_NONEMPTY.load(Ordering::Acquire)
            && !VPOOL_SPILL_HAS_WORK.load(Ordering::Acquire))
    {
        return;
    }
    lock(spill_state()).invalidate_range_locked(start, end, frame);
}

/// Invalidates any spilled or in-flight state owned by finalized `pool`.
pub(super) fn invalidate_pool(pool: u64) {
    if pool == 0
        || (!VPOOL_SPILL_NONEMPTY.load(Ordering::Acquire)
            && !VPOOL_SPILL_HAS_WORK.load(Ordering::Acquire))
    {
        return;
    }
    lock(spill_state()).invalidate_pool_locked(pool);
}

fn fill_copy_regions(plan: &VpoolSpillPlan, out: &mut Vec<BufferImageCopy>) {
    out.clear();
    out.reserve(plan.copies.len());
    for s in &plan.copies {
        out.push(BufferImageCopy {
            buffer_offset: s.buf_offset,
            row_length: 0,
            image_height: 0,
            aspect: ASPECT_COLOR,
            level: s.level,
            layer: s.layer,
            layers: 1,
            offset: [0; 3],
            extent: s.extent,
        });
    }
}

/// Verifies whether `at` still matches the snapshot captured when spilling began.
///
/// # Safety
/// Caller holds `g_tmu`; `c` is valid.
#[allow(clippy::too_many_arguments)]
unsafe fn image_still_spillable(
    t: &Tex,
    c: *mut PnTexCache,
    key: VpoolSpillKey,
    im_addr: usize,
    img_handle: usize,
    usage: u32,
    spilled_frame: u64,
    storage_size: u64,
    frame: u64,
    done: u64,
) -> Option<*mut PnTexImg> {
    // SAFETY: caller holds `g_tmu`.
    unsafe {
        let ent =
            rt_texture::serial_map::pn_tex_map_get(&raw mut (*c).images, key.serial).as_ref()?;
        let at = ent.im;
        if at.is_null() || at.addr() != im_addr {
            return None;
        }
        let im = &*at;
        if im.img.addr() != img_handle
            || im.usage != usage
            || im.last_frame != spilled_frame
            || im.L.size != storage_size
            || VpoolSpillKey::from_img(im) != key
        {
            return None;
        }
        let (mut pool_flags, mut sparse) = (0u32, 0);
        let live_gen = (t.host.images.pool_live)(im.pool, &mut pool_flags, &mut sparse);
        let input = VpoolSpillIn::from_img(
            im,
            frame,
            done,
            im.pgen != 0 && live_gen == im.pgen,
            pool_flags,
            sparse != 0,
        );
        if vpool_spill_classify(&input).is_err() {
            return None;
        }
        if has_overlapping_live(c, at, spilled_frame) || t.newer_over(c, at) {
            return None;
        }
        Some(at)
    }
}

/// Phase 1 (called from `Tex::write_back` under `g_tmu`, strictly outside a render pass):
/// records `vkCmdCopyImageToBuffer` into `cmd` for queued virtual-pool spill candidates.
///
/// # Safety
/// Caller holds `g_tmu`; `c` is valid; `cmd` is a primary command buffer outside a render pass.
pub(super) unsafe fn record_queued(t: &Tex, c: *mut PnTexCache, cmd: Handle) {
    if cmd.is_null() || !VPOOL_SPILL_QUEUED.load(Ordering::Acquire) {
        return;
    }
    let queued = {
        let mut state = lock(spill_state());
        if state.queued.is_empty() {
            state.sync_atomics();
            return;
        }
        let q = std::mem::take(&mut state.queued);
        state.sync_atomics();
        q
    };
    let frame = t.frame();
    // SAFETY: plain query.
    let done = unsafe { (t.host.lifetime.done)() };
    // SAFETY: cache lock is held.
    let spill_fence = unsafe {
        (*c).recorded
            .load(Ordering::Acquire)
            .max((t.host.images.fence_last)())
    };
    let mut regions = Vec::new();
    let mut recorded_any = false;
    let mut new_in_flight = Vec::new();
    let mut failed = 0u64;
    let mut cancelled = 0u64;

    for q in queued {
        // SAFETY: caller holds `g_tmu`.
        let Some(at) = (unsafe {
            image_still_spillable(
                t,
                c,
                q.key,
                q.im_addr,
                q.img_handle,
                q.usage,
                q.spilled_frame,
                q.storage_size,
                frame,
                done,
            )
        }) else {
            cancelled += 1;
            continue;
        };
        let Ok(mut staging) =
            SpillStaging::alloc(t, q.plan.staging_size, BUFFER_TRANSFER_DST, true)
        else {
            failed += 1;
            continue;
        };
        if !recorded_any {
            t.barrier(
                cmd,
                STAGE_ALL,
                STAGE_TRANSFER,
                ACCESS_MEMORY_WRITE,
                ACCESS_TRANSFER_READ,
            );
            recorded_any = true;
        }
        fill_copy_regions(&q.plan, &mut regions);
        // SAFETY: `at` is a live image in `LAYOUT_GENERAL` and `staging.buf` is sized to
        // `q.plan.staging_size`.
        unsafe {
            let image = (*at).img as u64;
            (t.vk.cmd_copy_image_to_buffer)(
                cmd,
                image,
                LAYOUT_GENERAL,
                staging.buf,
                regions.len() as u32,
                regions.as_ptr(),
            );
        }
        // `staging.safe_to_free` stays false until `done > spill_fence`.
        staging.safe_to_free = false;
        new_in_flight.push(SpillInFlight {
            key: q.key,
            im_addr: q.im_addr,
            img_handle: q.img_handle,
            usage: q.usage,
            pool: q.pool,
            spilled_frame: q.spilled_frame,
            storage_size: q.storage_size,
            bytes: q.bytes,
            plan: q.plan,
            staging: Some(staging),
            spill_fence,
            cancelled: false,
        });
    }
    if recorded_any {
        t.barrier(
            cmd,
            STAGE_TRANSFER,
            STAGE_HOST,
            ACCESS_TRANSFER_WRITE,
            ACCESS_HOST_READ,
        );
    }
    let mut state = lock(spill_state());
    state.in_flight.extend(new_in_flight);
    state.failed_n += failed;
    state.cancelled_n += cancelled;
    state.sync_atomics();
}

/// Phase 0 (candidate selection when `enabled`), Phase 2 (dispatch fence-retired staging buffers
/// to the background writer thread), and Phase 3 (destroy finished staging buffers and commit
/// completed spills via `Tex::give_up`). Never blocks or performs file I/O under `g_tmu`.
///
/// # Safety
/// Caller holds `g_tmu`; `c` is valid.
pub(super) unsafe fn sweep(t: &Tex, c: *mut PnTexCache, frame: u64, enabled: bool) {
    static SPILLED_LOG: AtomicU32 = AtomicU32::new(0);
    // SAFETY: plain query.
    let done = unsafe { (t.host.lifetime.done)() };

    // Always drain completed staging buffers so runtime toggle-off never leaks GPU memory.
    let (to_free, ready, retired_jobs) = {
        let mut state = lock(spill_state());
        let to_free = std::mem::take(&mut state.to_free);
        let ready = std::mem::take(&mut state.ready_to_evict);

        let mut keep_in_flight = Vec::with_capacity(state.in_flight.len());
        let mut retired_jobs = Vec::new();
        let in_flight = std::mem::take(&mut state.in_flight);
        for mut inf in in_flight {
            if done <= inf.spill_fence {
                keep_in_flight.push(inf);
                continue;
            }
            // Fence retired: staging memory is now completely idle on the GPU.
            let Some(mut staging) = inf.staging.take() else {
                continue;
            };
            if inf.cancelled || !enabled {
                staging.safe_to_free = true;
                state.to_free.push(staging);
                state.cancelled_n += 1;
                continue;
            }
            retired_jobs.push((inf, staging));
        }
        state.in_flight = keep_in_flight;
        state.sync_atomics();
        (to_free, ready, retired_jobs)
    };

    for staging in to_free {
        staging.destroy_now(t);
    }

    // Phase 2: validate retired copies and hand them to the background writer thread.
    if !retired_jobs.is_empty() {
        let mut back_in_flight = Vec::new();
        let mut free_now = Vec::new();
        let mut cancelled = 0u64;
        let mut failed = 0u64;
        for (mut inf, mut staging) in retired_jobs {
            // SAFETY: caller holds `g_tmu`.
            let valid = unsafe {
                image_still_spillable(
                    t,
                    c,
                    inf.key,
                    inf.im_addr,
                    inf.img_handle,
                    inf.usage,
                    inf.spilled_frame,
                    inf.storage_size,
                    frame,
                    done,
                )
                .is_some()
            };
            if !valid {
                staging.safe_to_free = true;
                free_now.push(staging);
                cancelled += 1;
                continue;
            }
            let Some(tx) = writer_tx() else {
                staging.safe_to_free = true;
                free_now.push(staging);
                failed += 1;
                continue;
            };
            let job_id = {
                let mut state = lock(spill_state());
                state.next_job_id += 1;
                state.next_job_id
            };
            let job = WriteJob {
                job_id,
                key: inf.key,
                im_addr: inf.im_addr,
                img_handle: inf.img_handle,
                usage: inf.usage,
                pool: inf.pool,
                spilled_frame: inf.spilled_frame,
                storage_size: inf.storage_size,
                bytes: inf.bytes,
                plan: inf.plan.clone(),
                staging,
            };
            {
                let mut state = lock(spill_state());
                state.writing.push(WritingMeta {
                    job_id,
                    key: inf.key,
                    pool: inf.pool,
                    spilled_frame: inf.spilled_frame,
                    storage_size: inf.storage_size,
                    cancelled: false,
                });
                state.sync_atomics();
            }
            match tx.try_send(job) {
                Ok(()) => {}
                Err(mpsc::TrySendError::Full(job)) => {
                    let mut state = lock(spill_state());
                    state.writing.retain(|w| w.job_id != job_id);
                    state.sync_atomics();
                    inf.staging = Some(job.staging);
                    back_in_flight.push(inf);
                }
                Err(mpsc::TrySendError::Disconnected(mut job)) => {
                    let mut state = lock(spill_state());
                    state.writing.retain(|w| w.job_id != job_id);
                    state.sync_atomics();
                    job.staging.safe_to_free = true;
                    free_now.push(job.staging);
                    failed += 1;
                }
            }
        }
        for s in free_now {
            s.destroy_now(t);
        }
        if !back_in_flight.is_empty() || cancelled != 0 || failed != 0 {
            let mut state = lock(spill_state());
            state.in_flight.extend(back_in_flight);
            state.cancelled_n += cancelled;
            state.failed_n += failed;
            state.sync_atomics();
        }
    }

    // Phase 3: commit completed unlinked-file writes by inserting entry and evicting via give_up.
    for r in ready {
        if !enabled {
            lock(spill_state()).cancelled_n += 1;
            continue;
        }
        // SAFETY: caller holds `g_tmu`.
        let Some(at) = (unsafe {
            image_still_spillable(
                t,
                c,
                r.key,
                r.im_addr,
                r.img_handle,
                r.usage,
                r.spilled_frame,
                r.storage_size,
                frame,
                done,
            )
        }) else {
            lock(spill_state()).cancelled_n += 1;
            continue;
        };
        let inserted = {
            let mut state = lock(spill_state());
            if state.entries.len() >= VPOOL_SPILL_MAX_ENTRIES
                || state.total_bytes.saturating_add(r.bytes) > VPOOL_SPILL_TOTAL_MAX
            {
                state.cancelled_n += 1;
                false
            } else {
                if let Some(old) = state.entries.remove(&r.key) {
                    state.total_bytes = state.total_bytes.saturating_sub(old.bytes);
                }
                state.next_entry_gen += 1;
                let entry_gen = state.next_entry_gen;
                state.total_bytes = state.total_bytes.saturating_add(r.bytes);
                state.spilled_n += 1;
                state.spilled_bytes = state.spilled_bytes.saturating_add(r.bytes);
                state.entries.insert(
                    r.key,
                    SpilledEntry {
                        entry_gen,
                        key: r.key,
                        pool: r.pool,
                        spilled_frame: r.spilled_frame,
                        storage_size: r.storage_size,
                        bytes: r.bytes,
                        plan: r.plan,
                        file: r.file,
                    },
                );
                state.sync_atomics();
                true
            }
        };
        if !inserted {
            continue;
        }
        // SAFETY: `image_still_spillable` verified `at` is live, idle, and unheld.
        unsafe { t.give_up(c, at) };
        if SPILLED_LOG.fetch_add(1, Ordering::Relaxed) < 16 {
            t.log(format!(
                "vpool spill: serial {} {}x{} VkFormat {} ({:.1} MiB) spilled to unlinked file (DM_VK_VPOOL_SPILL)",
                r.key.serial,
                r.key.w,
                r.key.h,
                r.key.vk_fmt,
                r.bytes as f64 / 1_048_576.0
            ));
        }
    }

    if !enabled {
        let mut state = lock(spill_state());
        if !state.queued.is_empty() {
            state.cancelled_n += state.queued.len() as u64;
            state.queued.clear();
            state.sync_atomics();
        }
        return;
    }

    // Phase 0: enqueue up to VPOOL_SPILL_CAP eligible resting targets.
    {
        let mut state = lock(spill_state());
        if frame < state.next_sweep_frame
            && state.next_sweep_frame.saturating_sub(frame) <= VPOOL_SPILL_SWEEP_FRAMES
        {
            return;
        }
        let active = state.queued.len() + state.in_flight.len() + state.writing.len();
        if active >= VPOOL_SPILL_MAX_INFLIGHT {
            state.next_sweep_frame = frame.saturating_add(VPOOL_SPILL_SWEEP_FRAMES);
            return;
        }
        let room = (VPOOL_SPILL_MAX_INFLIGHT - active).min(VPOOL_SPILL_CAP);
        let mut queued_now = 0usize;
        // SAFETY: caller holds `g_tmu`.
        for &at in unsafe { (*c).live() } {
            if queued_now >= room {
                break;
            }
            if state.entries.len()
                + state.queued.len()
                + state.in_flight.len()
                + state.writing.len()
                + state.ready_to_evict.len()
                >= VPOOL_SPILL_MAX_ENTRIES
            {
                break;
            }
            // SAFETY: live image under `g_tmu`.
            let im = unsafe { &*at };
            if im.gpu_owned == 0
                || im.img.is_null()
                || im.mem.is_null()
                || im.L.size == 0
                || state.has_active_for(im.serial, at.addr())
            {
                continue;
            }
            let (mut pool_flags, mut sparse) = (0u32, 0);
            // SAFETY: plain query under `g_tmu`.
            let live_gen =
                unsafe { (t.host.images.pool_live)(im.pool, &mut pool_flags, &mut sparse) };
            let input = VpoolSpillIn::from_img(
                im,
                frame,
                done,
                im.pgen != 0 && live_gen == im.pgen,
                pool_flags,
                sparse != 0,
            );
            if vpool_spill_classify(&input).is_err() {
                continue;
            }
            let geom = VpoolSpillGeom {
                w: input.w,
                h: input.h,
                depth: input.depth,
                layers: input.layers,
                levels: input.levels,
                bpb: input.bpb,
            };
            let Ok(plan) = plan_vpool_spill(&geom, VPOOL_SPILL_MAX_BYTES) else {
                continue;
            };
            if state.total_bytes.saturating_add(im.bytes) > VPOOL_SPILL_TOTAL_MAX {
                continue;
            }
            // SAFETY: caller holds `g_tmu`.
            if unsafe { has_overlapping_live(c, at, im.last_frame) || t.newer_over(c, at) } {
                continue;
            }
            state.queued.push(SpillQueued {
                key: VpoolSpillKey::from_img(im),
                im_addr: at.addr(),
                img_handle: im.img.addr(),
                usage: im.usage,
                pool: im.pool.addr() as u64,
                spilled_frame: im.last_frame,
                storage_size: im.L.size,
                bytes: im.bytes,
                plan,
            });
            queued_now += 1;
        }
        state.next_sweep_frame = frame.saturating_add(VPOOL_SPILL_SWEEP_FRAMES);
        state.sync_atomics();
    }
}

/// Restores a spilled virtual-pool image before the `ST_ZERO` clear in `pn_vkb_tex_image_clear`.
/// Returns `true` when every subresource was copied back and `im.gpu_owned = 1` was set.
///
/// # Safety
/// Caller holds `g_tmu`; `c` and `im` are valid; `im` is in `LAYOUT_GENERAL`; `cmd` is being
/// recorded outside a render pass (or null).
pub(super) unsafe fn try_restore(
    t: &Tex,
    c: *mut PnTexCache,
    im: *mut PnTexImg,
    cmd: Handle,
) -> bool {
    static RESTORED_LOG: AtomicU32 = AtomicU32::new(0);
    static LOST_RED: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    if !VPOOL_SPILL_NONEMPTY.load(Ordering::Acquire)
        && !VPOOL_SPILL_HAS_WORK.load(Ordering::Acquire)
    {
        return false;
    }
    // SAFETY: caller's contract.
    let image = unsafe { &mut *im };
    let key = VpoolSpillKey::from_img(image);
    let frame = t.frame();

    // Check exact entry metadata and clone `Arc<SpillFile>` before dropping `SPILL`.
    let meta = {
        let mut state = lock(spill_state());
        if let Some(e) = state.entries.get(&key) {
            Some((
                e.entry_gen,
                e.spilled_frame,
                e.bytes,
                e.plan.clone(),
                Arc::clone(&e.file),
            ))
        } else {
            // A different image is being initialized with the same serial or overlapping storage.
            if image.serial != 0 {
                state.invalidate_serial_locked(image.serial);
            }
            if !image.mem.is_null() && image.L.size != 0 {
                let start = image.mem.addr() as u64;
                state.invalidate_range_locked(start, start.saturating_add(image.L.size), frame);
            }
            None
        }
    };
    let Some((entry_gen, spilled_frame, bytes, plan, file)) = meta else {
        return false;
    };

    if cmd.is_null() || !restore_guards_ok(image) {
        lock(spill_state()).remove_entry_if_gen_locked(&key, entry_gen);
        t.red_once(&LOST_RED, || {
            format!(
                "vpool spill restore skipped (incompatible image/cmd): serial {} {}x{} VkFormat {} m.z={} m.fam={} rsc={} base={}",
                key.serial,
                key.w,
                key.h,
                key.vk_fmt,
                image.m.z,
                image.m.fam,
                image.rsc,
                image.base
            )
        });
        return false;
    }

    // SAFETY: caller holds `g_tmu`.
    if unsafe { has_overlapping_live(c, im, spilled_frame) } {
        let mut state = lock(spill_state());
        if state.remove_entry_if_gen_locked(&key, entry_gen).is_some() {
            state.invalidated_n += 1;
        }
        return false;
    }

    // Allocate staging and read spilled pixels synchronously WITHOUT holding `SPILL`.
    let Ok(mut staging) = SpillStaging::alloc(t, plan.staging_size, BUFFER_TRANSFER_SRC, false)
    else {
        let mut state = lock(spill_state());
        if state.remove_entry_if_gen_locked(&key, entry_gen).is_some() {
            state.failed_n += 1;
        }
        t.red_once(&LOST_RED, || {
            format!(
                "vpool spill restore lost pixels (staging alloc failed): serial {} {}x{} ({:.1} MiB)",
                key.serial,
                key.w,
                key.h,
                plan.staging_size as f64 / 1_048_576.0
            )
        });
        return false;
    };

    // SAFETY: `staging.mapped` is a host-visible allocation of `plan.staging_size` bytes.
    let read_res = {
        let dst = unsafe {
            std::slice::from_raw_parts_mut(staging.mapped as *mut u8, plan.staging_size as usize)
        };
        file.read_exact(dst)
    };
    drop(file);
    if let Err(err) = read_res {
        staging.safe_to_free = true;
        staging.destroy_now(t);
        let mut state = lock(spill_state());
        if state.remove_entry_if_gen_locked(&key, entry_gen).is_some() {
            state.failed_n += 1;
        }
        t.red_once(&LOST_RED, || {
            format!(
                "vpool spill restore lost pixels (read failed: {err}): serial {} {}x{} ({:.1} MiB)",
                key.serial,
                key.w,
                key.h,
                plan.staging_size as f64 / 1_048_576.0
            )
        });
        return false;
    }

    // Re-lock `SPILL` and commit only if the exact entry generation is still live.
    let still_live = {
        let mut state = lock(spill_state());
        if state.remove_entry_if_gen_locked(&key, entry_gen).is_some() {
            state.restored_n += 1;
            state.restored_bytes = state.restored_bytes.saturating_add(bytes);
            true
        } else {
            state.cancelled_n += 1;
            false
        }
    };
    if !still_live {
        staging.safe_to_free = true;
        staging.destroy_now(t);
        return false;
    }

    let mut regions = Vec::new();
    fill_copy_regions(&plan, &mut regions);
    t.barrier(
        cmd,
        STAGE_ALL,
        STAGE_TRANSFER,
        ACCESS_MEMORY_WRITE,
        ACCESS_TRANSFER_WRITE,
    );
    // SAFETY: `image.img` is live in `LAYOUT_GENERAL`; `staging.buf` holds the restored bytes.
    unsafe {
        (t.vk.cmd_copy_buffer_to_image)(
            cmd,
            staging.buf,
            image.img as u64,
            LAYOUT_GENERAL,
            regions.len() as u32,
            regions.as_ptr(),
        );
    }
    t.barrier(
        cmd,
        STAGE_TRANSFER,
        STAGE_ALL,
        ACCESS_TRANSFER_WRITE,
        ACCESS_MEMORY,
    );

    // Retire restore staging after both replay and any upload batch fence.
    // SAFETY: plain queries and `host.after` owns the leaked box until GPU completion.
    unsafe {
        let fence = pn_tex_retire_fence((t.host.retire_fence)(), (t.host.images.fence_last)());
        let raw = Box::into_raw(Box::new(staging)).cast();
        (t.host.after)(fence, Some(destroy_spill_staging), raw);
    }

    image.gpu_owned = 1;
    image.from_mem = 0;
    image.mode = PnTexContent::Zero as u8;
    if RESTORED_LOG.fetch_add(1, Ordering::Relaxed) < 16 {
        t.log(format!(
            "vpool spill restore: serial {} {}x{} VkFormat {} ({:.1} MiB) restored from unlinked file",
            key.serial,
            key.w,
            key.h,
            key.vk_fmt,
            bytes as f64 / 1_048_576.0
        ));
    }
    true
}

/// Compact stats line emitted alongside the texture cache census.
pub(super) fn stats_line() -> String {
    let s = lock(spill_state());
    let mib = |b: u64| b as f64 / 1_048_576.0;
    format!(
        "ctl: vpool spill total: spilled={} ({:.1} MiB), restored={} ({:.1} MiB), live={} ({:.1} MiB), queued={}, inflight={}, writing={}, invalidated={}, cancelled={}, failed={}",
        s.spilled_n,
        mib(s.spilled_bytes),
        s.restored_n,
        mib(s.restored_bytes),
        s.entries.len(),
        mib(s.total_bytes),
        s.queued.len(),
        s.in_flight.len(),
        s.writing.len(),
        s.invalidated_n,
        s.cancelled_n,
        s.failed_n,
    )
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
            "ctl: vpool spill candidates (dry-run): color={:.1} MiB ({}), depth={:.1} MiB ({}), msaa={:.1} MiB ({}), shared={:.1} MiB ({}), over_cap={:.1} MiB ({}), other={:.1} MiB ({})",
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

    fn make_test_entry(
        serial: u64,
        mem_addr: u64,
        storage_size: u64,
        spilled_frame: u64,
        pool: u64,
    ) -> SpilledEntry {
        let dir = std::env::temp_dir();
        let file = SpillFile::open_unlinked_in(&dir).expect("temp file");
        let plan = plan_vpool_spill(
            &VpoolSpillGeom {
                w: 4,
                h: 4,
                depth: 1,
                layers: 1,
                levels: 1,
                bpb: 4,
            },
            1024,
        )
        .expect("plan");
        let key = VpoolSpillKey {
            serial,
            mem_addr,
            w: 4,
            h: 4,
            depth: 1,
            levels: 1,
            layers: 1,
            vk_fmt: 37,
        };
        SpilledEntry {
            entry_gen: 1,
            key,
            pool,
            spilled_frame,
            storage_size,
            bytes: storage_size,
            plan,
            file: Arc::new(file),
        }
    }

    #[test]
    fn classifies_pflags_0x2a1_targets_and_rejects_unsafe_cases() {
        let ok = base_vpool_rt();
        assert_eq!(vpool_spill_classify(&ok), Ok(VpoolSpillClass::ColorSingle));

        assert_eq!(
            vpool_spill_classify(&VpoolSpillIn {
                pool_flags: 0x24,
                ..ok
            }),
            Err(VpoolSpillSkip::NotVirtualNoAccess)
        );
        assert_eq!(
            vpool_spill_classify(&VpoolSpillIn {
                pool_flags: 0x200,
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
        assert_eq!(plan.copies[0].buf_offset, 0);
        assert_eq!(plan.copies[0].byte_len, 768);
        assert_eq!(plan.copies[1].buf_offset, 768);
        assert_eq!(plan.copies[2].extent, [8, 6, 1]);
        assert_eq!(plan.copies[2].byte_len, 192);
        assert_eq!(plan.copies[4].extent, [4, 3, 1]);
        assert_eq!(plan.copies[4].byte_len, 48);
        assert_eq!(plan.staging_size, 2 * (768 + 192 + 48));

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
        assert_eq!(
            plan_vpool_spill(
                &VpoolSpillGeom {
                    w: 16,
                    h: 16,
                    depth: 2,
                    layers: 2,
                    levels: 1,
                    bpb: 4,
                },
                VPOOL_SPILL_MAX_BYTES
            ),
            Err(VpoolSpillSkip::InvalidGeometry)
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
    fn unlinked_file_round_trip_preserves_bytes() {
        let file = SpillFile::open_unlinked_in(&std::env::temp_dir()).expect("open unlinked");
        let payload: Vec<u8> = (0..4096).map(|i| (i * 37 + 13) as u8).collect();
        file.write_all(&payload).expect("pwrite");
        let mut back = vec![0u8; payload.len()];
        file.read_exact(&mut back).expect("pread");
        assert_eq!(back, payload);
    }

    #[test]
    fn invalidation_handles_storage_tail_and_same_frame() {
        let mut state = lock(spill_state());
        state.queued.clear();
        state.in_flight.clear();
        state.writing.clear();
        state.ready_to_evict.clear();
        state.entries.clear();
        state.total_bytes = 0;
        state.invalidated_n = 0;
        state.sync_atomics();

        // Entry staging_size is 64 bytes, but storage_size (im.L.size) is 4096 bytes.
        let entry = make_test_entry(701, 0x10_0000, 4096, 100, 0x5555);
        state.total_bytes = entry.bytes;
        state.entries.insert(entry.key, entry);
        state.sync_atomics();
        drop(state);

        // Exported fast-path check hits exact serial and misses others.
        assert!(!pn_vkb_vpool_spill_has(0));
        assert!(pn_vkb_vpool_spill_has(701));
        assert!(!pn_vkb_vpool_spill_has(702));

        let mut state = lock(spill_state());
        // Older frame overlapping the range must NOT invalidate.
        assert_eq!(state.invalidate_range_locked(0x10_0000, 0x10_0040, 99), 0);
        assert_eq!(state.entries.len(), 1);

        // Same-frame overwrite touching only the block-linear tail (> staging_size) MUST invalidate.
        assert_eq!(state.invalidate_range_locked(0x10_0800, 0x10_1000, 100), 1);
        assert!(state.entries.is_empty());
        assert_eq!(state.total_bytes, 0);
        assert_eq!(state.invalidated_n, 1);
        drop(state);
        assert!(!pn_vkb_vpool_spill_has(701));

        // Serial and pool invalidation also mark in-flight and writing jobs cancelled.
        let mut state = lock(spill_state());
        let e2 = make_test_entry(702, 0x20_0000, 4096, 100, 0x7777);
        state.writing.push(WritingMeta {
            job_id: 1,
            key: e2.key,
            pool: 0x7777,
            spilled_frame: 100,
            storage_size: 4096,
            cancelled: false,
        });
        state.entries.insert(e2.key, e2);
        state.sync_atomics();
        assert_eq!(state.invalidate_pool_locked(0x7777), 2);
        assert!(state.entries.is_empty());
        assert!(state.writing[0].cancelled);
        state.writing.clear();
        state.sync_atomics();

        // Guarded removal must reject a stale generation and succeed only on exact match.
        let mut e = make_test_entry(801, 0x40_0000, 4096, 100, 0x9999);
        e.entry_gen = 42;
        let key = e.key;
        state.total_bytes = e.bytes;
        state.entries.insert(key, e);
        state.sync_atomics();
        assert!(state.remove_entry_if_gen_locked(&key, 41).is_none());
        assert_eq!(state.entries.len(), 1);
        assert!(state.remove_entry_if_gen_locked(&key, 42).is_some());
        assert!(state.entries.is_empty());
        assert_eq!(state.total_bytes, 0);
        state.sync_atomics();
    }

    #[test]
    fn restore_guards_reject_zero_shared_and_special_images() {
        // SAFETY: all-zero image with valid test fields populated.
        let mut im: PnTexImg = unsafe { std::mem::zeroed() };
        im.img = std::ptr::without_provenance_mut(0x1000);
        im.mem = std::ptr::without_provenance(0x2000);
        im.L.size = 4096;
        im.samples = 1;
        im.d.samples = 1;
        im.usage = USAGE_TRANSFER_RW;
        assert!(restore_guards_ok(&im));

        im.m.z = 1;
        assert!(!restore_guards_ok(&im));
        im.m.z = 0;

        im.m.fam = 1;
        assert!(!restore_guards_ok(&im));
        im.m.fam = 0;

        im.rsc = 1;
        assert!(!restore_guards_ok(&im));
        im.rsc = 0;

        im.base = 1;
        assert!(!restore_guards_ok(&im));
        im.base = 0;

        im.par = 0x3000usize as *mut PnTexImg;
        assert!(!restore_guards_ok(&im));
        im.par = std::ptr::null_mut();

        im.astc_transcode = 1;
        assert!(!restore_guards_ok(&im));
        im.astc_transcode = 0;
        assert!(restore_guards_ok(&im));
    }

    #[test]
    fn ranges_overlap_rejects_empty_and_adjacent() {
        assert!(!ranges_overlap(0x1000, 0, 0x1000, 64));
        assert!(!ranges_overlap(0x1000, 64, 0x1000, 0));
        assert!(!ranges_overlap(0x1000, 64, 0x1040, 64));
        assert!(ranges_overlap(0x1000, 64, 0x103f, 64));
        assert!(should_invalidate_range(
            0x1000, 4096, 100, 0x1f00, 0x2100, 100
        ));
        assert!(!should_invalidate_range(
            0x1000, 4096, 100, 0x1f00, 0x2100, 99
        ));
        assert!(!should_invalidate_range(
            0x1000, 4096, 100, 0x2000, 0x2100, 101
        ));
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
