// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Present-thread live-crop pane capture for secondary-screen display views.
//!
//! When a consumer polls [`nxhost_pane`], the present thread records one scaled `vkCmdBlitImage`
//! plus `vkCmdCopyImageToBuffer` into the current frame's command buffer without waiting or making
//! an extra submission. A captured frame becomes readable once the present thread returns to that
//! frame slot after waiting on its fence ([`pn_vkb_pane_slot`]). While nobody asks, both present
//! hooks exit on a single relaxed atomic load (`UNTIL == 0`) with zero locking or allocation.

use super::{Gpu, PnVkbPresent};
use crate::framegen::vk::{
    AllocateInfo, BufferInfo, FormatProperties, ImageInfo, LAYOUT_GENERAL, LAYOUT_UNDEFINED,
    MEMORY_DEVICE_LOCAL, MemoryBarrier, MemoryRequirements, STAGE_TRANSFER, USAGE_TRANSFER_DST,
    USAGE_TRANSFER_SRC, make,
};
use crate::texture::replay;
use rt_texture::format::FEAT_BLIT_SRC;
use rt_texture::image::PnTexImg;
use std::ffi::{c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

/// Number of host-cached staging slots in the capture ring.
pub const PANE_SLOTS: usize = 3;
/// Maximum output dimension in pixels per side.
pub const PANE_SIDE: i32 = 640;

const ASPECT_COLOR: u32 = 1;
const FORMAT_RGBA8_UNORM: i32 = 37;
const FORMAT_RGBA8_SRGB: i32 = 43;
const FORMAT_BGRA8_SRGB: i32 = 50;
const LAYOUT_TRANSFER_SRC: i32 = 6;
const LAYOUT_TRANSFER_DST: i32 = 7;
const BUFFER_TRANSFER_DST: u32 = 2;
const MEMORY_HOST_VISIBLE: u32 = 2;
const MEMORY_HOST_COHERENT: u32 = 4;
const MEMORY_HOST_CACHED: u32 = 8;
const STAGE_HOST: u32 = 0x4000;
const ACCESS_TRANSFER_WRITE: u32 = 0x1000;
const ACCESS_HOST_READ: u32 = 0x2000;
const FILTER_LINEAR: i32 = 1;
const WHOLE_SIZE: u64 = !0;
const ASK_TTL_NS: u64 = 1_000_000_000;
const PERIOD_SLACK_NS: u64 = 4_000_000;
const STAGING_BYTES: u64 = (PANE_SIDE as u64) * (PANE_SIDE as u64) * 4;

/// `VkImageSubresourceLayers`.
#[repr(C)]
#[derive(Clone, Copy)]
struct SubresourceLayers {
    aspect: u32,
    level: u32,
    layer: u32,
    layers: u32,
}

/// `VkImageBlit`.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct BlitRegion {
    src: SubresourceLayers,
    src_box: [[i32; 3]; 2],
    dst: SubresourceLayers,
    dst_box: [[i32; 3]; 2],
}

/// `VkBufferImageCopy`.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct BufferCopyRegion {
    offset: u64,
    row_length: u32,
    image_height: u32,
    subresource: SubresourceLayers,
    at: [i32; 3],
    extent: [u32; 3],
}

const _: () = {
    assert!(size_of::<SubresourceLayers>() == 16);
    assert!(size_of::<BlitRegion>() == 80);
    assert!(size_of::<BufferCopyRegion>() == 56);
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PaneState {
    #[default]
    Free,
    Recorded,
    Ready,
    Read,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PaneAsk {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub max_w: i32,
    pub max_h: i32,
    pub period_ns: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PaneCrop {
    pub src_x0: i32,
    pub src_y0: i32,
    pub src_x1: i32,
    pub src_y1: i32,
    pub crop_w: i32,
    pub crop_h: i32,
    pub out_w: i32,
    pub out_h: i32,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PaneSlotMeta {
    pub state: PaneState,
    pub w: i32,
    pub h: i32,
    pub swap_rb: bool,
    pub frame_slot: u32,
    #[cfg_attr(not(test), allow(dead_code))]
    pub seq: u64,
}

/// Pure 3-slot ring state machine shared between the present thread and the consumer thread.
#[derive(Debug, Default)]
pub(crate) struct PaneRing {
    pub slots: [PaneSlotMeta; PANE_SLOTS],
    pub ask: PaneAsk,
    pub last_ns: u64,
    pub seq: u64,
}

impl PaneRing {
    pub(crate) const fn new() -> Self {
        Self {
            slots: [PaneSlotMeta {
                state: PaneState::Free,
                w: 0,
                h: 0,
                swap_rb: false,
                frame_slot: 0,
                seq: 0,
            }; PANE_SLOTS],
            ask: PaneAsk {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
                max_w: 0,
                max_h: 0,
                period_ns: 0,
            },
            last_ns: 0,
            seq: 0,
        }
    }

    pub(crate) fn has_recorded(&self) -> bool {
        self.slots.iter().any(|s| s.state == PaneState::Recorded)
    }

    /// Picks a free slot if capture is due at `now_ns`, returning `(slot_index, ask)`.
    pub(crate) fn reserve_if_due(&self, now_ns: u64) -> Option<(usize, PaneAsk)> {
        if now_ns.saturating_sub(self.last_ns) < self.ask.period_ns {
            return None;
        }
        let idx = self.slots.iter().position(|s| s.state == PaneState::Free)?;
        Some((idx, self.ask))
    }

    /// Marks `idx` as recorded on `frame_slot`, returning its sequence number.
    pub(crate) fn mark_recorded(
        &mut self,
        idx: usize,
        frame_slot: u32,
        w: i32,
        h: i32,
        swap_rb: bool,
        now_ns: u64,
    ) -> u64 {
        self.seq = self.seq.saturating_add(1);
        self.slots[idx] = PaneSlotMeta {
            state: PaneState::Recorded,
            w,
            h,
            swap_rb,
            frame_slot,
            seq: self.seq,
        };
        self.last_ns = now_ns;
        self.seq
    }

    /// Promotes any slot recorded on `frame_slot` to `Ready`, dropping stale unread `Ready` slots.
    /// Unsubmitted captures are freed without publication. Returns the number retired.
    pub(crate) fn retire_frame_slot(&mut self, frame_slot: u32, submitted: bool) -> u32 {
        let mut promoted = 0u32;
        for i in 0..PANE_SLOTS {
            if self.slots[i].state == PaneState::Recorded && self.slots[i].frame_slot == frame_slot
            {
                if !submitted {
                    self.slots[i].state = PaneState::Free;
                    promoted += 1;
                    continue;
                }
                for s in &mut self.slots {
                    if s.state == PaneState::Ready {
                        s.state = PaneState::Free;
                    }
                }
                self.slots[i].state = PaneState::Ready;
                promoted += 1;
            }
        }
        promoted
    }

    /// Moves a `Ready` slot into `Read` state and returns its index and metadata.
    pub(crate) fn take_ready(&mut self) -> Option<(usize, PaneSlotMeta)> {
        let idx = self
            .slots
            .iter()
            .position(|s| s.state == PaneState::Ready)?;
        self.slots[idx].state = PaneState::Read;
        Some((idx, self.slots[idx]))
    }

    /// Releases a `Read` slot back to `Free`.
    pub(crate) fn finish_read(&mut self, idx: usize) {
        if self
            .slots
            .get(idx)
            .is_some_and(|s| s.state == PaneState::Read)
        {
            self.slots[idx].state = PaneState::Free;
        }
    }
}

/// Computes the minimum capture interval for `rate` frames per second (with 4 ms slack).
pub(crate) fn compute_period_ns(rate: c_int) -> u64 {
    if rate < 1 {
        return 0;
    }
    (1_000_000_000u64 / rate as u64).saturating_sub(PERIOD_SLACK_NS)
}

/// Validates and computes source blit coordinates and clamped output dimensions.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_crop(
    cx: i32,
    cy: i32,
    cw: i32,
    ch: i32,
    img_w: u32,
    img_h: u32,
    ask: PaneAsk,
    bottom_up: bool,
) -> Option<PaneCrop> {
    if img_w == 0 || img_h == 0 || img_w > i32::MAX as u32 || img_h > i32::MAX as u32 {
        return None;
    }
    if !ask.x.is_finite() || !ask.y.is_finite() || !ask.w.is_finite() || !ask.h.is_finite() {
        return None;
    }
    let (mut cx, mut cy, mut cw, mut ch) = (cx, cy, cw, ch);
    let in_bounds = cx >= 0
        && cy >= 0
        && cw > 0
        && ch > 0
        && cx.checked_add(cw).is_some_and(|e| e <= img_w as i32)
        && cy.checked_add(ch).is_some_and(|e| e <= img_h as i32);
    if !in_bounds {
        (cx, cy, cw, ch) = (0, 0, img_w as i32, img_h as i32);
    }
    let x0 = cx.checked_add((ask.x * cw as f32) as i32)?;
    let y0 = cy.checked_add((ask.y * ch as f32) as i32)?;
    let w = (ask.w * cw as f32) as i32;
    let h = (ask.h * ch as f32) as i32;
    if w < 8
        || h < 8
        || x0 < cx
        || y0 < cy
        || x0.checked_add(w)? > cx + cw
        || y0.checked_add(h)? > cy + ch
    {
        return None;
    }
    let max_w = ask.max_w.min(PANE_SIDE);
    let max_h = ask.max_h.min(PANE_SIDE);
    if max_w < 1 || max_h < 1 {
        return None;
    }
    let mut scale = 1.0f64;
    if max_w < w {
        scale = f64::from(max_w) / f64::from(w);
    }
    if f64::from(max_h) < f64::from(h) * scale {
        scale = f64::from(max_h) / f64::from(h);
    }
    let ow = (f64::from(w) * scale) as i32;
    let oh = (f64::from(h) * scale) as i32;
    if !(1..=PANE_SIDE).contains(&ow) || !(1..=PANE_SIDE).contains(&oh) {
        return None;
    }
    let (src_y0, src_y1) = if bottom_up {
        let top = i64::from(cy) + i64::from(cy) + i64::from(ch) - i64::from(y0);
        let bot = top - i64::from(h);
        (i32::try_from(top).ok()?, i32::try_from(bot).ok()?)
    } else {
        (y0, y0.checked_add(h)?)
    };
    Some(PaneCrop {
        src_x0: x0,
        src_y0,
        src_x1: x0 + w,
        src_y1,
        crop_w: w,
        crop_h: h,
        out_w: ow,
        out_h: oh,
    })
}

/// Copies packed pixels into `dst` byte-wise, forcing opaque alpha and swapping R/B when `swap_rb`
/// is set. Safe for arbitrarily aligned caller buffers.
pub(crate) fn convert_pixels_to_bytes(src: &[u32], dst: &mut [u8], swap_rb: bool) {
    for (&v, out) in src.iter().zip(dst.chunks_exact_mut(4)) {
        let rgb = if swap_rb {
            (v & 0xff00) | ((v >> 16) & 0xff) | ((v & 0xff) << 16)
        } else {
            v & 0x00ff_ffff
        };
        out.copy_from_slice(&(0xff00_0000 | rgb).to_ne_bytes());
    }
}

struct StagingBuf {
    buffer: u64,
    mem: u64,
    mapped: usize,
}

/// Vulkan objects owned by the present thread (never destroyed while a recorded copy is in flight).
#[derive(Default)]
struct PaneGpu {
    image: u64,
    image_mem: u64,
    format: i32,
    last_src_fmt: i32,
    last_src_feats: u32,
    bufs: [Option<StagingBuf>; PANE_SLOTS],
}

// SAFETY: `mapped` pointers are only read while the owning slot is in `PaneState::Read` after the
// recording frame slot's fence has signalled.
unsafe impl Send for PaneGpu {}

struct PaneGlobal {
    ring: PaneRing,
    gpu: PaneGpu,
}

static PANE: Mutex<PaneGlobal> = Mutex::new(PaneGlobal {
    ring: PaneRing::new(),
    gpu: PaneGpu {
        image: 0,
        image_mem: 0,
        format: 0,
        last_src_fmt: 0,
        last_src_feats: 0,
        bufs: [const { None }; PANE_SLOTS],
    },
});
/// Single relaxed-load idle gate: `0` when nobody has polled [`nxhost_pane`] recently.
static UNTIL: AtomicU64 = AtomicU64::new(0);
/// Count of slots currently in `Recorded` so disabling capture never wedges in-flight slots.
static IN_FLIGHT: AtomicU32 = AtomicU32::new(0);
/// Set permanently after a Vulkan allocation failure so present stops retrying.
static BAD: AtomicBool = AtomicBool::new(false);

fn pane_lock() -> std::sync::MutexGuard<'static, PaneGlobal> {
    PANE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ns() -> Option<u64> {
    let (host, _) = replay()?;
    // SAFETY: `host.limit.now` is a monotonic clock query.
    Some(unsafe { (host.limit.now)() })
}

fn pick_pane_format(src_vk_format: i32) -> i32 {
    if src_vk_format == FORMAT_RGBA8_SRGB || src_vk_format == FORMAT_BGRA8_SRGB {
        FORMAT_RGBA8_SRGB
    } else {
        FORMAT_RGBA8_UNORM
    }
}

fn blit_src_supported(gpu: &Gpu, src_vk_format: i32) -> bool {
    let cached = {
        let g = pane_lock();
        (g.gpu.last_src_fmt == src_vk_format).then_some(g.gpu.last_src_feats)
    };
    let feats = match cached {
        Some(f) => f,
        None => {
            let Some((_, dev)) = replay() else {
                return false;
            };
            let mut props = FormatProperties::default();
            // SAFETY: valid physical device and output struct.
            unsafe { (gpu.vk.base.format_properties)(dev.physical, src_vk_format, &mut props) };
            let mut g = pane_lock();
            g.gpu.last_src_fmt = src_vk_format;
            g.gpu.last_src_feats = props.optimal;
            props.optimal
        }
    };
    (feats & FEAT_BLIT_SRC) != 0
}

/// Vulkan entry points needed to allocate and roll back staging buffers in [`allocate_staging_slots`].
struct StagingOps {
    device: crate::framegen::vk::Handle,
    create_buffer: unsafe extern "C" fn(
        crate::framegen::vk::Handle,
        *const BufferInfo,
        *const c_void,
        *mut u64,
    ) -> i32,
    destroy_buffer: unsafe extern "C" fn(crate::framegen::vk::Handle, u64, *const c_void),
    buffer_requirements:
        unsafe extern "C" fn(crate::framegen::vk::Handle, u64, *mut MemoryRequirements),
    memory_type: unsafe extern "C" fn(u32, u32, u32) -> u32,
    allocate_memory: unsafe extern "C" fn(
        crate::framegen::vk::Handle,
        *const AllocateInfo,
        *const c_void,
        *mut u64,
    ) -> i32,
    free_memory: unsafe extern "C" fn(crate::framegen::vk::Handle, u64, *const c_void),
    bind_buffer_memory: unsafe extern "C" fn(crate::framegen::vk::Handle, u64, u64, u64) -> i32,
    map_memory: unsafe extern "C" fn(
        crate::framegen::vk::Handle,
        u64,
        u64,
        u64,
        u32,
        *mut *mut c_void,
    ) -> i32,
}

fn allocate_staging_slots(
    ops: &StagingOps,
    bufs: &mut [Option<StagingBuf>; PANE_SLOTS],
) -> Result<(), String> {
    let mut created = [false; PANE_SLOTS];
    let rollback = |bufs: &mut [Option<StagingBuf>; PANE_SLOTS], created: &[bool; PANE_SLOTS]| {
        for slot in 0..PANE_SLOTS {
            if created[slot]
                && let Some(prev) = bufs[slot].take()
            {
                // SAFETY: newly created on `ops.device` during this call and never submitted.
                unsafe {
                    (ops.destroy_buffer)(ops.device, prev.buffer, null());
                    (ops.free_memory)(ops.device, prev.mem, null());
                }
            }
        }
    };
    for slot in 0..PANE_SLOTS {
        if bufs[slot].is_some() {
            continue;
        }
        let bi = BufferInfo {
            size: STAGING_BYTES,
            usage: BUFFER_TRANSFER_DST,
            ..Default::default()
        };
        let buf = match make(ops.device, ops.create_buffer, &bi) {
            Ok(b) => b,
            Err(r) => {
                rollback(bufs, &created);
                return Err(format!("pane: no staging buffer {slot} ({r})"));
            }
        };
        let mut req = MemoryRequirements::default();
        // SAFETY: newly created buffer on `ops.device`.
        unsafe { (ops.buffer_requirements)(ops.device, buf, &mut req) };
        let coherent = MEMORY_HOST_VISIBLE | MEMORY_HOST_COHERENT;
        // SAFETY: plain query preferring host-cached coherent memory.
        let mut ty = unsafe { (ops.memory_type)(req.types, coherent | MEMORY_HOST_CACHED, 0) };
        if ty == !0 {
            // SAFETY: plain fallback query.
            ty = unsafe { (ops.memory_type)(req.types, coherent, 0) };
        }
        if ty == !0 {
            // SAFETY: never bound or submitted.
            unsafe { (ops.destroy_buffer)(ops.device, buf, null()) };
            rollback(bufs, &created);
            return Err(format!("pane: no host-visible memory type for slot {slot}"));
        }
        let ai = AllocateInfo {
            size: req.size,
            memory_type: ty,
            ..Default::default()
        };
        let mem = match make(ops.device, ops.allocate_memory, &ai) {
            Ok(m) => m,
            Err(r) => {
                // SAFETY: never bound or submitted.
                unsafe { (ops.destroy_buffer)(ops.device, buf, null()) };
                rollback(bufs, &created);
                return Err(format!("pane: no staging memory for slot {slot} ({r})"));
            }
        };
        // SAFETY: newly created buffer and memory.
        let bind = unsafe { (ops.bind_buffer_memory)(ops.device, buf, mem, 0) };
        let mut map = null_mut();
        let mapped = if bind == 0 {
            // SAFETY: host-visible allocation.
            unsafe { (ops.map_memory)(ops.device, mem, 0, WHOLE_SIZE, 0, &mut map) }
        } else {
            bind
        };
        if mapped != 0 || map.is_null() {
            // SAFETY: never submitted.
            unsafe {
                (ops.destroy_buffer)(ops.device, buf, null());
                (ops.free_memory)(ops.device, mem, null());
            }
            rollback(bufs, &created);
            return Err(format!(
                "pane: failed to map staging slot {slot} ({mapped})"
            ));
        }
        bufs[slot] = Some(StagingBuf {
            buffer: buf,
            mem,
            mapped: map.addr(),
        });
        created[slot] = true;
    }
    Ok(())
}

fn ensure_gpu_resources(gpu: &Gpu, fmt: i32) -> bool {
    let mut g = pane_lock();
    if g.gpu.image != 0 && g.gpu.format == fmt {
        return true;
    }
    if g.gpu.image != 0 {
        if g.ring.has_recorded() {
            return false;
        }
        // SAFETY: no slot is in `Recorded`, so the GPU is done with the old image.
        unsafe {
            (gpu.vk.base.destroy_image)(gpu.device, g.gpu.image, null());
            (gpu.vk.base.free_memory)(gpu.device, g.gpu.image_mem, null());
        }
        g.gpu.image = 0;
        g.gpu.image_mem = 0;
    }
    let img_info = ImageInfo {
        dimensions: 1,
        format: fmt,
        extent: [PANE_SIDE as u32, PANE_SIDE as u32, 1],
        levels: 1,
        layers: 1,
        samples: 1,
        usage: USAGE_TRANSFER_DST | USAGE_TRANSFER_SRC,
        ..Default::default()
    };
    let mut res = make(gpu.device, gpu.vk.base.create_image, &img_info);
    let mut image_mem = 0u64;
    if let Ok(image) = res {
        let mut req = MemoryRequirements::default();
        // SAFETY: newly created image on `gpu.device`.
        unsafe { (gpu.vk.base.image_requirements)(gpu.device, image, &mut req) };
        // SAFETY: plain query.
        let ty = unsafe { (gpu.replay.memory_type)(req.types, MEMORY_DEVICE_LOCAL, 0) };
        if ty == !0 {
            res = Err(-2);
        } else {
            let ai = AllocateInfo {
                size: req.size,
                memory_type: ty,
                ..Default::default()
            };
            match make(gpu.device, gpu.vk.base.allocate_memory, &ai) {
                Ok(mem) => {
                    image_mem = mem;
                    // SAFETY: newly created image and memory.
                    let bind =
                        unsafe { (gpu.vk.base.bind_image_memory)(gpu.device, image, mem, 0) };
                    if bind != 0 {
                        res = Err(bind);
                    }
                }
                Err(r) => res = Err(r),
            }
        }
        if res.is_err() {
            // SAFETY: never used on the GPU.
            unsafe {
                (gpu.vk.base.destroy_image)(gpu.device, image, null());
                if image_mem != 0 {
                    (gpu.vk.base.free_memory)(gpu.device, image_mem, null());
                }
            }
            image_mem = 0;
        }
    }
    let Ok(image) = res else {
        let code = res.err().unwrap_or(-2);
        BAD.store(true, Ordering::Release);
        drop(g);
        gpu.red(format!("pane: no memory for capture image ({code})"));
        return false;
    };
    let ops = StagingOps {
        device: gpu.device,
        create_buffer: gpu.vk.base.create_buffer,
        destroy_buffer: gpu.vk.base.destroy_buffer,
        buffer_requirements: gpu.vk.base.buffer_requirements,
        memory_type: gpu.replay.memory_type,
        allocate_memory: gpu.vk.base.allocate_memory,
        free_memory: gpu.vk.base.free_memory,
        bind_buffer_memory: gpu.vk.base.bind_buffer_memory,
        map_memory: gpu.vk.base.map_memory,
    };
    if let Err(msg) = allocate_staging_slots(&ops, &mut g.gpu.bufs) {
        // SAFETY: never submitted or bound to a recorded command buffer.
        unsafe {
            (gpu.vk.base.destroy_image)(gpu.device, image, null());
            if image_mem != 0 {
                (gpu.vk.base.free_memory)(gpu.device, image_mem, null());
            }
        }
        g.gpu.format = 0;
        BAD.store(true, Ordering::Release);
        drop(g);
        gpu.red(msg);
        return false;
    }
    g.gpu.image = image;
    g.gpu.image_mem = image_mem;
    g.gpu.format = fmt;
    true
}

/// Publish completed pane captures and discard those whose submission failed.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_pane_slot(slot: u32, submitted: bool) {
    if UNTIL.load(Ordering::Relaxed) == 0 && IN_FLIGHT.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut g = pane_lock();
    let retired = g.ring.retire_frame_slot(slot, submitted);
    if retired != 0 {
        IN_FLIGHT.fetch_sub(retired, Ordering::Release);
    }
}

/// Records one scaled live-crop capture into `cmd` if a consumer is actively polling.
///
/// # Safety
/// `present` is null or from [`super::pn_vkb_present_new`], `cmd` is a primary command buffer
/// being recorded on the present thread outside a render pass, and `image` is null or a live
/// [`PnTexImg`] in `GENERAL` layout.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_vkb_pane_record(
    present: *mut PnVkbPresent,
    cmd: *mut c_void,
    slot: u32,
    image: *const PnTexImg,
    cx: c_int,
    cy: c_int,
    cw: c_int,
    ch: c_int,
    bottom_up: bool,
    swap_rb: bool,
) {
    let until = UNTIL.load(Ordering::Relaxed);
    if until == 0 || BAD.load(Ordering::Relaxed) || cmd.is_null() {
        return;
    }
    let Some(now) = now_ns() else { return };
    if now > until {
        return;
    }
    // SAFETY: documented by caller.
    let (Some(p), Some(im)) = (unsafe { (present.as_mut(), image.as_ref()) }) else {
        return;
    };
    if im.inited == 0
        || im.game_samples() != 1
        || im.aspect != ASPECT_COLOR
        || im.f.kind != 0
        || (im.usage & USAGE_TRANSFER_SRC) == 0
        || im.img.is_null()
    {
        return;
    }
    let (idx, ask) = {
        let g = pane_lock();
        let Some(pick) = g.ring.reserve_if_due(now) else {
            return;
        };
        pick
    };
    let Some(crop) = compute_crop(cx, cy, cw, ch, im.w, im.h, ask, bottom_up) else {
        return;
    };
    let Some(gpu) = p.gpu() else { return };
    if !blit_src_supported(&gpu, im.f.vk) {
        return;
    }
    let dst_fmt = pick_pane_format(im.f.vk);
    if !ensure_gpu_resources(&gpu, dst_fmt) {
        return;
    }
    let (pane_img, dst_buf) = {
        let g = pane_lock();
        let Some(buf) = g.gpu.bufs[idx].as_ref() else {
            return;
        };
        (g.gpu.image, buf.buffer)
    };
    if pane_img == 0 || dst_buf == 0 {
        return;
    }
    gpu.barrier(cmd, line!());
    gpu.image_barrier(cmd, pane_img, LAYOUT_UNDEFINED, LAYOUT_TRANSFER_DST);
    let sub = SubresourceLayers {
        aspect: ASPECT_COLOR,
        level: 0,
        layer: 0,
        layers: 1,
    };
    let blit = BlitRegion {
        src: sub,
        src_box: [[crop.src_x0, crop.src_y0, 0], [crop.src_x1, crop.src_y1, 1]],
        dst: sub,
        dst_box: [[0, 0, 0], [crop.out_w, crop.out_h, 1]],
    };
    // SAFETY: `im.img` is live in `GENERAL` and `pane_img` is in `TRANSFER_DST`.
    unsafe {
        (gpu.vk.blit_image)(
            cmd,
            im.img as u64,
            LAYOUT_GENERAL,
            pane_img,
            LAYOUT_TRANSFER_DST,
            1,
            &blit,
            FILTER_LINEAR,
        );
    }
    gpu.image_barrier(cmd, pane_img, LAYOUT_TRANSFER_DST, LAYOUT_TRANSFER_SRC);
    let copy = BufferCopyRegion {
        offset: 0,
        row_length: 0,
        image_height: 0,
        subresource: sub,
        at: [0, 0, 0],
        extent: [crop.out_w as u32, crop.out_h as u32, 1],
    };
    // SAFETY: `pane_img` is in `TRANSFER_SRC` and `dst_buf` holds `STAGING_BYTES`.
    unsafe {
        (gpu.vk.copy_image_to_buffer)(cmd, pane_img, LAYOUT_TRANSFER_SRC, dst_buf, 1, &copy);
    }
    let mb = MemoryBarrier {
        src_access: ACCESS_TRANSFER_WRITE,
        dst_access: ACCESS_HOST_READ,
        ..Default::default()
    };
    // SAFETY: valid barrier on recording command buffer.
    unsafe {
        (gpu.vk.base.cmd_pipeline_barrier)(
            cmd,
            STAGE_TRANSFER,
            STAGE_HOST,
            0,
            1,
            &mb,
            0,
            null(),
            0,
            null(),
        );
    }
    let seq = {
        let mut g = pane_lock();
        let seq = g
            .ring
            .mark_recorded(idx, slot, crop.out_w, crop.out_h, swap_rb, now);
        IN_FLIGHT.fetch_add(1, Ordering::Release);
        seq
    };
    if seq == 1 {
        gpu.log(format!(
            "pane: {}x{} of {}x{} copied to {}x{}",
            crop.crop_w, crop.crop_h, cw, ch, crop.out_w, crop.out_h
        ));
    }
}

/// Polls the newest live-crop pane frame into `px` (RGBA8, `most_w * most_h * 4` bytes).
///
/// Returns `(width << 16) | height`, or `0` when no new frame is ready. Passing `rate < 1` disables
/// further captures immediately.
///
/// # Safety
/// `px` must be null or point to at least `most_w.min(640) * most_h.min(640) * 4` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_pane(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    most_w: c_int,
    most_h: c_int,
    rate: c_int,
    px: *mut c_void,
) -> c_int {
    if rate < 1 {
        UNTIL.store(0, Ordering::Relaxed);
        return 0;
    }
    if most_w <= 0 || most_h <= 0 {
        return 0;
    }
    let max_w = most_w.min(PANE_SIDE);
    let max_h = most_h.min(PANE_SIDE);
    let Some(now) = now_ns() else {
        return 0;
    };
    let period_ns = compute_period_ns(rate);
    let (slot_idx, meta, mapped) = {
        let mut g = pane_lock();
        g.ring.ask = PaneAsk {
            x,
            y,
            w,
            h,
            max_w,
            max_h,
            period_ns,
        };
        let Some((idx, meta)) = g.ring.take_ready() else {
            UNTIL.store(now.saturating_add(ASK_TTL_NS), Ordering::Relaxed);
            return 0;
        };
        let mapped = g.gpu.bufs[idx].as_ref().map_or(0, |b| b.mapped);
        (idx, meta, mapped)
    };
    UNTIL.store(now.saturating_add(ASK_TTL_NS), Ordering::Relaxed);
    let mut ret = 0;
    if !px.is_null()
        && mapped != 0
        && meta.w > 0
        && meta.h > 0
        && meta.w <= max_w
        && meta.h <= max_h
    {
        let n = (meta.w as usize) * (meta.h as usize);
        // SAFETY: the slot is in `PaneState::Read` after fence completion, and `px` has room for
        // `max_w * max_h` RGBA8 pixels as documented.
        unsafe {
            let src = std::slice::from_raw_parts(mapped as *const u32, n);
            let dst = std::slice::from_raw_parts_mut(px.cast::<u8>(), n * 4);
            convert_pixels_to_bytes(src, dst, meta.swap_rb);
        }
        ret = (meta.w << 16) | meta.h;
    }
    pane_lock().ring.finish_read(slot_idx);
    ret
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(x: f32, y: f32, w: f32, h: f32, max_w: i32, max_h: i32) -> PaneAsk {
        PaneAsk {
            x,
            y,
            w,
            h,
            max_w,
            max_h,
            period_ns: 0,
        }
    }

    #[test]
    fn crop_math_clamping_downscale_and_origin_flip() {
        // Basic crop with downscale preserving aspect ratio.
        let c = compute_crop(
            0,
            0,
            1280,
            720,
            1280,
            720,
            ask(0.25, 0.25, 0.5, 0.5, 320, 320),
            false,
        )
        .expect("valid crop");
        assert_eq!(
            (c.src_x0, c.src_y0, c.src_x1, c.src_y1),
            (320, 180, 960, 540)
        );
        assert_eq!((c.out_w, c.out_h), (320, 180));

        // Bottom-up origin flips Y vertically inside the source crop rectangle.
        let bu = compute_crop(
            0,
            0,
            1280,
            720,
            1280,
            720,
            ask(0.25, 0.25, 0.5, 0.5, 320, 320),
            true,
        )
        .expect("valid bottom-up crop");
        assert_eq!((bu.src_y0, bu.src_y1), (540, 180));

        // Out-of-bounds incoming crop falls back to full image extent.
        let fb = compute_crop(
            -10,
            0,
            2000,
            720,
            1280,
            720,
            ask(0.0, 0.0, 1.0, 1.0, 999, 999),
            false,
        )
        .expect("fallback crop");
        assert_eq!(
            (fb.crop_w, fb.crop_h, fb.out_w, fb.out_h),
            (1280, 720, 640, 360)
        );

        // Rejects too-small crops, out-of-bounds normalized rects, and non-finite inputs.
        assert!(
            compute_crop(
                0,
                0,
                100,
                100,
                100,
                100,
                ask(0.0, 0.0, 0.05, 0.5, 64, 64),
                false
            )
            .is_none()
        );
        assert!(
            compute_crop(
                0,
                0,
                100,
                100,
                100,
                100,
                ask(0.8, 0.0, 0.5, 0.5, 64, 64),
                false
            )
            .is_none()
        );
        assert!(
            compute_crop(
                0,
                0,
                100,
                100,
                100,
                100,
                ask(f32::NAN, 0.0, 0.5, 0.5, 64, 64),
                false
            )
            .is_none()
        );
        assert!(
            compute_crop(
                0,
                0,
                100,
                100,
                100,
                100,
                ask(0.0, 0.0, 0.5, 0.5, 0, 64),
                false
            )
            .is_none()
        );
    }

    #[test]
    fn rate_limit_and_pixel_conversion() {
        assert_eq!(compute_period_ns(0), 0);
        assert_eq!(compute_period_ns(-5), 0);
        assert_eq!(compute_period_ns(60), 16_666_666 - 4_000_000);
        assert_eq!(compute_period_ns(1000), 0); // 1 ms - 4 ms saturates to 0

        let src = [0x1122_3344u32, 0x00aa_bbccu32];
        // Unaligned destination slice verifies byte-wise writes avoid UB.
        let mut raw = [0u8; 9];
        convert_pixels_to_bytes(&src, &mut raw[1..], false);
        assert_eq!(&raw[1..5], &0xff22_3344u32.to_ne_bytes());
        assert_eq!(&raw[5..9], &0xffaa_bbccu32.to_ne_bytes());
        convert_pixels_to_bytes(&src, &mut raw[1..], true);
        assert_eq!(&raw[1..5], &0xff44_3322u32.to_ne_bytes());
        assert_eq!(&raw[5..9], &0xffcc_bbaa_u32.to_ne_bytes());
    }

    #[test]
    fn bottom_up_crop_handles_large_coords_without_overflow() {
        // cy=1_100_000_000 would overflow `2 * cy` in i32.
        let c = compute_crop(
            0,
            1_100_000_000,
            100,
            100,
            100,
            1_200_000_000,
            ask(0.0, 0.2, 0.5, 0.5, 64, 64),
            true,
        )
        .expect("large bottom-up coords must compute without i32 overflow");
        assert_eq!((c.src_y0, c.src_y1), (1_100_000_080, 1_100_000_030));
    }

    static GLOBAL_TEST_MU: Mutex<()> = Mutex::new(());

    #[test]
    fn disable_retire_reenable_does_not_wedge_slots() {
        let _guard = GLOBAL_TEST_MU
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        IN_FLIGHT.store(0, Ordering::Release);
        {
            let mut g = pane_lock();
            g.ring = PaneRing::new();
            g.ring.ask.period_ns = 0;
            for frame_slot in 0..PANE_SLOTS as u32 {
                let (idx, _) = g.ring.reserve_if_due(100).expect("slot free");
                g.ring.mark_recorded(idx, frame_slot, 16, 16, false, 100);
                IN_FLIGHT.fetch_add(1, Ordering::Release);
            }
            assert!(g.ring.reserve_if_due(200).is_none());
        }
        // Disable capture (rate < 1) while all 3 slots are still in Recorded state.
        // SAFETY: null px is safe when disabling capture.
        assert_eq!(
            unsafe { nxhost_pane(0.0, 0.0, 1.0, 1.0, 64, 64, 0, null_mut()) },
            0
        );
        assert_eq!(UNTIL.load(Ordering::Relaxed), 0);
        assert_eq!(IN_FLIGHT.load(Ordering::Acquire), PANE_SLOTS as u32);

        // Retiring each frame slot must still drain IN_FLIGHT even while UNTIL == 0.
        for frame_slot in 0..PANE_SLOTS as u32 {
            pn_vkb_pane_slot(frame_slot, true);
        }
        assert_eq!(IN_FLIGHT.load(Ordering::Acquire), 0);
        let mut g = pane_lock();
        assert!(!g.ring.has_recorded());
        let (ri, _) = g.ring.take_ready().expect("last retired slot ready");
        g.ring.finish_read(ri);
        // All slots are Free again after re-enabling.
        assert!(g.ring.slots.iter().all(|s| s.state == PaneState::Free));
    }

    #[test]
    fn non_positive_max_size_returns_zero_without_draining_or_refreshing() {
        let _guard = GLOBAL_TEST_MU
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        UNTIL.store(0, Ordering::Relaxed);
        IN_FLIGHT.store(0, Ordering::Release);
        {
            let mut g = pane_lock();
            g.ring = PaneRing::new();
            g.ring.slots[0] = PaneSlotMeta {
                state: PaneState::Ready,
                w: 16,
                h: 16,
                swap_rb: false,
                frame_slot: 0,
                seq: 1,
            };
        }
        // SAFETY: null px is documented safe.
        assert_eq!(
            unsafe { nxhost_pane(0.0, 0.0, 1.0, 1.0, 0, 64, 30, null_mut()) },
            0
        );
        assert_eq!(
            unsafe { nxhost_pane(0.0, 0.0, 1.0, 1.0, 64, -1, 30, null_mut()) },
            0
        );
        assert_eq!(UNTIL.load(Ordering::Relaxed), 0);
        assert_eq!(pane_lock().ring.slots[0].state, PaneState::Ready);
        pane_lock().ring = PaneRing::new();
    }

    #[test]
    fn unsubmitted_capture_does_not_displace_ready_pixels() {
        let mut r = PaneRing::new();
        r.mark_recorded(0, 2, 160, 90, false, 1);
        r.retire_frame_slot(2, true);
        r.mark_recorded(1, 3, 160, 90, false, 2);
        assert_eq!(r.retire_frame_slot(3, false), 1);
        assert_eq!(r.slots[1].state, PaneState::Free);
        assert_eq!(r.take_ready().unwrap().0, 0);
    }

    #[test]
    fn ring_state_transitions_and_stale_drop() {
        let mut r = PaneRing::new();
        r.ask.period_ns = 10_000_000;
        r.last_ns = 100_000_000;

        // Rate limiter blocks until period elapses.
        assert!(r.reserve_if_due(105_000_000).is_none());
        let (i0, _) = r.reserve_if_due(110_000_000).expect("slot 0 due");
        assert_eq!(i0, 0);
        assert_eq!(r.mark_recorded(i0, 2, 160, 90, false, 110_000_000), 1);
        assert!(r.has_recorded());

        // Second capture fills slot 1 on frame slot 3.
        let (i1, _) = r.reserve_if_due(125_000_000).expect("slot 1 due");
        assert_eq!(i1, 1);
        assert_eq!(r.mark_recorded(i1, 3, 160, 90, true, 125_000_000), 2);

        // Retiring frame slot 2 makes slot 0 Ready; retiring slot 3 drops unread slot 0 and promotes slot 1.
        r.retire_frame_slot(2, true);
        assert_eq!(r.slots[0].state, PaneState::Ready);
        r.retire_frame_slot(3, true);
        assert_eq!(r.slots[0].state, PaneState::Free);
        assert_eq!(r.slots[1].state, PaneState::Ready);
        assert!(!r.has_recorded());

        // Consumer reads slot 1 and returns it to Free.
        let (ri, meta) = r.take_ready().expect("ready slot");
        assert_eq!((ri, meta.seq, meta.swap_rb), (1, 2, true));
        assert_eq!(r.slots[1].state, PaneState::Read);
        assert!(r.take_ready().is_none());
        r.finish_read(ri);
        assert_eq!(r.slots[1].state, PaneState::Free);
    }

    #[test]
    fn idle_fast_path_leaves_until_zero() {
        let _guard = GLOBAL_TEST_MU
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert_eq!(UNTIL.load(Ordering::Relaxed), 0);
        pn_vkb_pane_slot(0, true);
        // SAFETY: null pointers are explicitly safe on the idle fast path.
        unsafe {
            pn_vkb_pane_record(null_mut(), null_mut(), 0, null(), 0, 0, 0, 0, false, false);
        }
        assert_eq!(UNTIL.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn staging_oom_rolls_back_all_previously_created_slots() {
        #[derive(Default)]
        struct FakeDev {
            next_buf: AtomicU64,
            next_mem: AtomicU64,
            fail_create_at: AtomicU64,
            fail_alloc_at: AtomicU64,
            fail_bind_at: AtomicU64,
            fail_map_at: AtomicU64,
            live_bufs: Mutex<Vec<u64>>,
            live_mems: Mutex<Vec<u64>>,
            map_storage: [u8; 4],
        }
        static FAIL_MEM_TY: AtomicBool = AtomicBool::new(false);

        unsafe extern "C" fn create_buf(
            dev: crate::framegen::vk::Handle,
            _ci: *const BufferInfo,
            _alloc: *const c_void,
            out: *mut u64,
        ) -> i32 {
            // SAFETY: test passes valid &FakeDev cast as Handle.
            let d = unsafe { &*(dev as *const FakeDev) };
            let n = d.next_buf.fetch_add(1, Ordering::Relaxed) + 1;
            if d.fail_create_at.load(Ordering::Relaxed) == n {
                return -2;
            }
            d.live_bufs.lock().unwrap().push(n);
            unsafe { *out = n };
            0
        }
        unsafe extern "C" fn destroy_buf(
            dev: crate::framegen::vk::Handle,
            buf: u64,
            _alloc: *const c_void,
        ) {
            let d = unsafe { &*(dev as *const FakeDev) };
            let mut live = d.live_bufs.lock().unwrap();
            let pos = live.iter().position(|&b| b == buf).expect("live buffer");
            live.remove(pos);
        }
        unsafe extern "C" fn buf_reqs(
            _dev: crate::framegen::vk::Handle,
            _buf: u64,
            out: *mut MemoryRequirements,
        ) {
            unsafe {
                *out = MemoryRequirements {
                    size: STAGING_BYTES,
                    alignment: 16,
                    types: 1,
                };
            }
        }
        unsafe extern "C" fn mem_ty(_bits: u32, _req: u32, _opt: u32) -> u32 {
            if FAIL_MEM_TY.load(Ordering::Relaxed) {
                !0
            } else {
                0
            }
        }
        unsafe extern "C" fn alloc_mem(
            dev: crate::framegen::vk::Handle,
            _ai: *const AllocateInfo,
            _alloc: *const c_void,
            out: *mut u64,
        ) -> i32 {
            let d = unsafe { &*(dev as *const FakeDev) };
            let n = d.next_mem.fetch_add(1, Ordering::Relaxed) + 1;
            if d.fail_alloc_at.load(Ordering::Relaxed) == n {
                return -2;
            }
            d.live_mems.lock().unwrap().push(n);
            unsafe { *out = n };
            0
        }
        unsafe extern "C" fn free_mem(
            dev: crate::framegen::vk::Handle,
            mem: u64,
            _alloc: *const c_void,
        ) {
            let d = unsafe { &*(dev as *const FakeDev) };
            let mut live = d.live_mems.lock().unwrap();
            let pos = live.iter().position(|&m| m == mem).expect("live memory");
            live.remove(pos);
        }
        unsafe extern "C" fn bind_buf(
            dev: crate::framegen::vk::Handle,
            buf: u64,
            _mem: u64,
            _off: u64,
        ) -> i32 {
            let d = unsafe { &*(dev as *const FakeDev) };
            if d.fail_bind_at.load(Ordering::Relaxed) == buf {
                -4
            } else {
                0
            }
        }
        unsafe extern "C" fn map_mem(
            dev: crate::framegen::vk::Handle,
            mem: u64,
            _off: u64,
            _size: u64,
            _flags: u32,
            out: *mut *mut c_void,
        ) -> i32 {
            let d = unsafe { &*(dev as *const FakeDev) };
            if d.fail_map_at.load(Ordering::Relaxed) == mem {
                return -3;
            }
            unsafe { *out = d.map_storage.as_ptr() as *mut c_void };
            0
        }

        let _guard = GLOBAL_TEST_MU
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for (fail_create, fail_alloc, fail_bind, fail_map, fail_ty, label) in [
            (2, 0, 0, 0, false, "create_buffer fails on slot 1"),
            (0, 2, 0, 0, false, "allocate_memory fails on slot 1"),
            (0, 0, 2, 0, false, "bind_buffer_memory fails on slot 1"),
            (0, 0, 0, 3, false, "map_memory fails on slot 2"),
            (0, 0, 0, 0, true, "memory_type == !0 on slot 0"),
        ] {
            let dev = FakeDev::default();
            dev.fail_create_at.store(fail_create, Ordering::Relaxed);
            dev.fail_alloc_at.store(fail_alloc, Ordering::Relaxed);
            dev.fail_bind_at.store(fail_bind, Ordering::Relaxed);
            dev.fail_map_at.store(fail_map, Ordering::Relaxed);
            FAIL_MEM_TY.store(fail_ty, Ordering::Relaxed);
            let ops = StagingOps {
                device: (&dev as *const FakeDev) as crate::framegen::vk::Handle,
                create_buffer: create_buf,
                destroy_buffer: destroy_buf,
                buffer_requirements: buf_reqs,
                memory_type: mem_ty,
                allocate_memory: alloc_mem,
                free_memory: free_mem,
                bind_buffer_memory: bind_buf,
                map_memory: map_mem,
            };
            let mut bufs: [Option<StagingBuf>; PANE_SLOTS] = [const { None }; PANE_SLOTS];
            assert!(allocate_staging_slots(&ops, &mut bufs).is_err(), "{label}");
            assert!(bufs.iter().all(Option::is_none), "{label}: bufs cleared");
            assert!(
                dev.live_bufs.lock().unwrap().is_empty(),
                "{label}: no leaked buffers"
            );
            assert!(
                dev.live_mems.lock().unwrap().is_empty(),
                "{label}: no leaked memory"
            );
        }
        FAIL_MEM_TY.store(false, Ordering::Relaxed);

        // Pre-existing bufs[0] must be preserved when a later slot fails.
        let dev = FakeDev::default();
        dev.fail_alloc_at.store(1, Ordering::Relaxed);
        let ops = StagingOps {
            device: (&dev as *const FakeDev) as crate::framegen::vk::Handle,
            create_buffer: create_buf,
            destroy_buffer: destroy_buf,
            buffer_requirements: buf_reqs,
            memory_type: mem_ty,
            allocate_memory: alloc_mem,
            free_memory: free_mem,
            bind_buffer_memory: bind_buf,
            map_memory: map_mem,
        };
        let mut bufs: [Option<StagingBuf>; PANE_SLOTS] = [
            Some(StagingBuf {
                buffer: 99,
                mem: 88,
                mapped: 77,
            }),
            None,
            None,
        ];
        assert!(allocate_staging_slots(&ops, &mut bufs).is_err());
        assert_eq!(bufs[0].as_ref().map(|b| (b.buffer, b.mem)), Some((99, 88)));
        assert!(bufs[1].is_none() && bufs[2].is_none());
        assert!(dev.live_bufs.lock().unwrap().is_empty());
        assert!(dev.live_mems.lock().unwrap().is_empty());
    }
}
