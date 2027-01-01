// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Texture readback for the companion runtime, the replay's side (formerly `engine/gfx/vk_android/vka_readback.inc`;
//! contract and pure rules match `engine/gfx/vk_android/vka_readback.h`).
//!
//! Path of one request:
//! - [`vka_rb_submit`] (any thread): claims one of two slots and copies the request; no Vulkan call, no replay lock.
//!   Requests queued for [`VKA_RB_TIMEOUT_MS`] without a present are answered [`VKA_RB_FAILED`] here so a paused game
//!   never leaves the slots occupied.
//! - [`vka_rb_record`] (present thread): walks live images under the table lock, runs the request's picker, holds the
//!   chosen image, records one `vkCmdCopyImageToBuffer` of level 0 into a host-visible buffer after the replay barrier,
//!   and emits a transfer-to-host memory barrier.
//! - [`vka_rb_submitted`] (present thread): records the present's fence on recorded slots, or fails them if submit failed.
//! - [`vka_rb_poll`] (present thread): once the present finishes waiting for a frame slot's fence, drops the image hold
//!   and hands completed copies to the `"vk-readback"` worker thread so pixel conversion never runs on the present thread.

use super::lifetime::{cache, pn_vkb_tex_hold};
use super::tex;
use super::vk::{
    ACCESS_HOST_READ, ACCESS_TRANSFER_WRITE, ASPECT_COLOR, AllocateInfo, BUFFER_TRANSFER_DST,
    BufferImageCopy, BufferInfo, Handle, LAYOUT_GENERAL, MEMORY_HOST_CACHED, MEMORY_HOST_COHERENT,
    MEMORY_HOST_VISIBLE, MemoryBarrier, MemoryRequirements, STAGE_HOST, STAGE_TRANSFER, WHOLE_SIZE,
};
use rt_texture::image::PnTexImg;
use std::cell::{Cell, UnsafeCell};
use std::ffi::{CString, c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};

/// Limits of one readback request (matches `vka_readback.h`).
pub(crate) const VKA_RB_MAX_SIDE: u32 = 2048;
pub(crate) const VKA_RB_MAX_BYTES: u64 = 16 << 20;
pub(crate) const VKA_RB_MAX_IN_FLIGHT: usize = 2;
pub(crate) const VKA_RB_TIMEOUT_MS: u64 = 2000;
pub(crate) const VKA_RB_MAX_CAND: usize = 512;

/// Requested pixel layout.
pub(crate) const VKA_RB_R8: u32 = 1;
pub(crate) const VKA_RB_RGBA8: u32 = 2;

/// Result statuses (matches `vka_readback.h` and the companion runtime).
pub(crate) const VKA_RB_READY: i32 = 1;
pub(crate) const VKA_RB_NOT_FOUND: i32 = -4;
pub(crate) const VKA_RB_MISMATCH: i32 = -5;
pub(crate) const VKA_RB_UNSUPPORTED: i32 = -6;
pub(crate) const VKA_RB_FAILED: i32 = -7;

/// Format classes returned in candidate descriptors and `block`.
pub(crate) const VKA_RB_F_OTHER: u8 = 0;
pub(crate) const VKA_RB_F_R8: u8 = 1;
pub(crate) const VKA_RB_F_RGBA8: u8 = 2;
pub(crate) const VKA_RB_F_RGBA8_SRGB: u8 = 3;
pub(crate) const VKA_RB_F_BGRA8: u8 = 4;
pub(crate) const VKA_RB_F_BGRA8_SRGB: u8 = 5;
pub(crate) const VKA_RB_F_BC1: u8 = 6;
pub(crate) const VKA_RB_F_BC2: u8 = 7;
pub(crate) const VKA_RB_F_BC3: u8 = 8;
pub(crate) const VKA_RB_F_BC4: u8 = 9;
pub(crate) const VKA_RB_F_BC5: u8 = 10;

/// Vulkan format numbers referenced by the pure rules.
const VK_FORMAT_R8_UNORM: i32 = 9;
const VK_FORMAT_R8G8B8A8_UNORM: i32 = 37;
const VK_FORMAT_R8G8B8A8_SRGB: i32 = 43;
const VK_FORMAT_B8G8R8A8_UNORM: i32 = 44;
const VK_FORMAT_B8G8R8A8_SRGB: i32 = 50;
const VK_FORMAT_A8B8G8R8_UNORM_PACK32: i32 = 51;
const VK_FORMAT_A8B8G8R8_SRGB_PACK32: i32 = 57;

const NVN_TEXTURE_TARGET_2D: i32 = 1;
const VK_SUCCESS: i32 = 0;
const RB_KEEP: u64 = 1 << 20;
const RB_MIN_BUF: u64 = 65536;
const RB_LIST_INTERVAL_NS: u64 = 5_000_000_000;

/// Slot lifecycle states:
/// `FREE -> CLAIM -> QUEUED -> PICKING -> RECORDED -> FLIGHT -> PACKING -> FREE`
/// (`PICKING -> QUEUED` when unsettled; `QUEUED -> CLAIM -> FREE` on timeout).
const RB_FREE: i32 = 0;
const RB_CLAIM: i32 = 1;
const RB_QUEUED: i32 = 2;
const RB_PICKING: i32 = 3;
const RB_RECORDED: i32 = 4;
const RB_FLIGHT: i32 = 5;
const RB_PACKING: i32 = 6;

/// One live image as shown to the request's picker (`vka_rb_cand`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RbCand {
    pub addr: u64,
    pub width: u32,
    pub height: u32,
    pub format: u8,
    pub plain_2d: u8,
    pub current: u8,
    pub render_target: u8,
    pub redrawn: u8,
    pub generation: u64,
}

/// Picker decision (`vka_rb_pick`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RbPick {
    pub status: i32,
    pub index: u32,
    pub candidates: u32,
}

/// Answer passed to `done` (`vka_rb_result`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RbResult {
    pub status: i32,
    pub addr: u64,
    pub width: u32,
    pub height: u32,
    pub generation: u64,
    pub candidates: u32,
    pub rows: *const u8,
    pub row_bytes: usize,
    pub bgra: c_int,
    pub block: u8,
}

impl Default for RbResult {
    fn default() -> Self {
        Self {
            status: VKA_RB_FAILED,
            addr: 0,
            width: 0,
            height: 0,
            generation: 0,
            candidates: 0,
            rows: null(),
            row_bytes: 0,
            bgra: 0,
            block: 0,
        }
    }
}

/// Request descriptor (`vka_rb_request`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RbRequest {
    pub addr: u64,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub pick: Option<unsafe extern "C" fn(user: *mut c_void, c: *const RbCand, n: u32) -> RbPick>,
    pub done: Option<unsafe extern "C" fn(user: *mut c_void, r: *const RbResult)>,
    pub user: *mut c_void,
    pub decode_blocks: u8,
}

impl Default for RbRequest {
    fn default() -> Self {
        Self {
            addr: 0,
            width: 0,
            height: 0,
            format: 0,
            pick: None,
            done: None,
            user: null_mut(),
            decode_blocks: 0,
        }
    }
}

/// Small host hook table for the two replay queries not already carried by [`super::PnVkbTexHost`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbReadbackHost {
    /// Non-zero when the replay runs and the GPU has not hung (`vka_ok() && !vka_hung()`).
    pub available: unsafe extern "C" fn() -> c_int,
    /// Last fence handed to the GPU queue (`vka_fence_queued()`).
    pub fence_queued: unsafe extern "C" fn() -> u64,
}

/// Non-zero while any slot is not free; the present thread runs readback hooks only then.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static vka_rb_on: AtomicI32 = AtomicI32::new(0);

/// Non-zero once a companion has submitted a request; GPU writes and colour targets are noted from then on.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static vka_rb_track: AtomicI32 = AtomicI32::new(0);

static HOST: AtomicPtr<PnVkbReadbackHost> = AtomicPtr::new(null_mut());

thread_local! {
    /// Set by a colour target's site for the write note that follows it (1: linear view, 2: sRGB view).
    static COLOR: Cell<u8> = const { Cell::new(0) };
}

/// Format class from `VkFormat` and whether an 8-bit sRGB texture is stored as its UNORM twin.
pub const fn format_class(vk_format: i32, stored_srgb: bool) -> u8 {
    match vk_format {
        VK_FORMAT_R8_UNORM => VKA_RB_F_R8,
        VK_FORMAT_R8G8B8A8_UNORM | VK_FORMAT_A8B8G8R8_UNORM_PACK32 => {
            if stored_srgb {
                VKA_RB_F_RGBA8_SRGB
            } else {
                VKA_RB_F_RGBA8
            }
        }
        VK_FORMAT_R8G8B8A8_SRGB | VK_FORMAT_A8B8G8R8_SRGB_PACK32 => VKA_RB_F_RGBA8_SRGB,
        VK_FORMAT_B8G8R8A8_UNORM => {
            if stored_srgb {
                VKA_RB_F_BGRA8_SRGB
            } else {
                VKA_RB_F_BGRA8
            }
        }
        VK_FORMAT_B8G8R8A8_SRGB => VKA_RB_F_BGRA8_SRGB,
        131..=134 => VKA_RB_F_BC1,
        135..=136 => VKA_RB_F_BC2,
        137..=138 => VKA_RB_F_BC3,
        139 => VKA_RB_F_BC4,
        141 => VKA_RB_F_BC5,
        _ => VKA_RB_F_OTHER,
    }
}

pub const fn is_block(fc: u8) -> bool {
    fc >= VKA_RB_F_BC1 && fc <= VKA_RB_F_BC5
}

pub const fn block_bytes(fc: u8) -> u32 {
    if fc == VKA_RB_F_BC1 || fc == VKA_RB_F_BC4 {
        8
    } else {
        16
    }
}

pub const fn bpp(format: u32) -> u32 {
    if format == VKA_RB_RGBA8 { 4 } else { 1 }
}

pub const fn in_bounds(w: u32, h: u32, format: u32) -> bool {
    (format == VKA_RB_R8 || format == VKA_RB_RGBA8)
        && w != 0
        && h != 0
        && w <= VKA_RB_MAX_SIDE
        && h <= VKA_RB_MAX_SIDE
        && (w as u64) * (h as u64) * (bpp(format) as u64) <= VKA_RB_MAX_BYTES
}

pub const fn copyable(fc: u8, format: u32) -> bool {
    if format == VKA_RB_R8 {
        fc == VKA_RB_F_R8
    } else {
        fc >= VKA_RB_F_RGBA8 && fc <= VKA_RB_F_BGRA8_SRGB
    }
}

pub const fn copyable_as(fc: u8, format: u32, decode_blocks: bool) -> bool {
    copyable(fc, format) || (decode_blocks && format == VKA_RB_RGBA8 && is_block(fc))
}

pub const fn copy_bytes(w: u32, h: u32, format: u32, block_class: u8) -> u64 {
    if block_class != 0 {
        let bx = (w.saturating_add(3) / 4) as u64;
        let by = (h.saturating_add(3) / 4) as u64;
        bx * by * (block_bytes(block_class) as u64)
    } else {
        (w as u64) * (h as u64) * (bpp(format) as u64)
    }
}

/// Snapshot of one live image read while the texture cache lock is held.
#[derive(Clone, Copy)]
struct ImageInfo {
    handle: *mut c_void,
    vk_image: u64,
    serial: u64,
    addr: u64,
    width: u32,
    height: u32,
    vk_format: i32,
    stored_srgb: bool,
    target: i32,
    aspect: u32,
    levels: u32,
    layers: u32,
    samples: u32,
    depth: u32,
    base: u32,
    has_rs: bool,
    has_vpool: bool,
    is_video: bool,
    has_par: bool,
    inited: bool,
    cpu_dirty: bool,
    linger: bool,
    scaled: bool,
    pool_gone: bool,
    rb_rt: u8,
    rb_redrawn: u8,
    rb_srgb: u8,
    rb_pok: u8,
    rb_gen: u64,
    rb_fence: u64,
    rb_pgen: u64,
    rb_pfence: u64,
}

impl ImageInfo {
    fn settled(&self, queued: u64) -> (bool, u64) {
        if self.rb_fence <= queued {
            (true, self.rb_gen)
        } else if self.rb_pok != 0 && self.rb_pfence <= queued {
            (true, self.rb_pgen)
        } else {
            (false, self.rb_gen)
        }
    }

    fn format_class(&self) -> u8 {
        let srgb = if self.rb_srgb != 0 {
            self.rb_srgb == 2
        } else {
            self.stored_srgb
        };
        format_class(self.vk_format, srgb)
    }

    fn plain_2d(&self) -> bool {
        self.target == NVN_TEXTURE_TARGET_2D
            && self.aspect == ASPECT_COLOR
            && self.samples == 1
            && self.layers == 1
            && self.depth <= 1
            && self.levels >= 1
            && self.base == 0
            && !self.has_rs
            && !self.has_vpool
            && !self.is_video
            && !self.has_par
    }
}

/// Host-visible staging buffer attached to one readback slot.
#[derive(Clone, Copy, Default)]
struct StagingBuf {
    buf: u64,
    mem: u64,
    map: *mut u8,
    cap: u64,
}

/// Backend operations abstracted so unit tests can drive the full state machine without Vulkan.
trait Backend: Sync {
    fn available(&self) -> bool;
    fn now_ns(&self) -> u64;
    fn fence_last(&self) -> u64;
    fn fence_queued(&self) -> u64;
    fn log(&self, line: &str);
    fn readback_log_enabled(&self) -> bool;
    fn lock_cache(&self);
    fn unlock_cache(&self);
    fn live_count(&self) -> usize;
    fn live_info(&self, idx: usize) -> ImageInfo;
    fn hold_image(&self, handle: *mut c_void);
    fn drop_image(&self, handle: *mut c_void);
    fn buf_alloc(&self, cap: u64) -> Option<StagingBuf>;
    fn buf_free(&self, buf: &mut StagingBuf);
    fn barrier_pre(&self, cb: Handle);
    fn copy_image_to_buffer(&self, cb: Handle, img: u64, buf: u64, width: u32, height: u32);
    fn barrier_host(&self, cb: Handle);
}

#[derive(Clone, Copy)]
struct SlotData {
    rq: RbRequest,
    res: RbResult,
    im: *mut c_void,
    im_serial: u64,
    im_vk_format: i32,
    fence: u64,
    buf: StagingBuf,
}

impl Default for SlotData {
    fn default() -> Self {
        Self {
            rq: RbRequest::default(),
            res: RbResult::default(),
            im: null_mut(),
            im_serial: 0,
            im_vk_format: 0,
            fence: 0,
            buf: StagingBuf::default(),
        }
    }
}

struct Slot {
    st: AtomicI32,
    t_queued: AtomicU64,
    data: UnsafeCell<SlotData>,
}

// SAFETY: `st` and `t_queued` are atomics; `data` is only accessed by the single thread that won ownership via atomic `st` transitions.
unsafe impl Sync for Slot {}

impl Slot {
    const fn new() -> Self {
        Self {
            st: AtomicI32::new(RB_FREE),
            t_queued: AtomicU64::new(0),
            data: UnsafeCell::new(SlotData {
                rq: RbRequest {
                    addr: 0,
                    width: 0,
                    height: 0,
                    format: 0,
                    pick: None,
                    done: None,
                    user: null_mut(),
                    decode_blocks: 0,
                },
                res: RbResult {
                    status: VKA_RB_FAILED,
                    addr: 0,
                    width: 0,
                    height: 0,
                    generation: 0,
                    candidates: 0,
                    rows: null(),
                    row_bytes: 0,
                    bgra: 0,
                    block: 0,
                },
                im: null_mut(),
                im_serial: 0,
                im_vk_format: 0,
                fence: 0,
                buf: StagingBuf {
                    buf: 0,
                    mem: 0,
                    map: null_mut(),
                    cap: 0,
                },
            }),
        }
    }
}

struct OnceFlags {
    timeout: AtomicBool,
    no_worker: AtomicBool,
    overflow: AtomicBool,
    not_found: AtomicBool,
    mismatch: AtomicBool,
    unsupported_fmt: AtomicBool,
    rescaled: AtomicBool,
    no_buf: AtomicBool,
    first_copy: AtomicBool,
    submit_fail: AtomicBool,
    wait_err: AtomicBool,
}

impl OnceFlags {
    const fn new() -> Self {
        Self {
            timeout: AtomicBool::new(false),
            no_worker: AtomicBool::new(false),
            overflow: AtomicBool::new(false),
            not_found: AtomicBool::new(false),
            mismatch: AtomicBool::new(false),
            unsupported_fmt: AtomicBool::new(false),
            rescaled: AtomicBool::new(false),
            no_buf: AtomicBool::new(false),
            first_copy: AtomicBool::new(false),
            submit_fail: AtomicBool::new(false),
            wait_err: AtomicBool::new(false),
        }
    }
}

struct PickScratch {
    cands: [RbCand; VKA_RB_MAX_CAND],
    imgs: [ImageInfo; VKA_RB_MAX_CAND],
    settled: [bool; VKA_RB_MAX_CAND],
}

// SAFETY: accessed only under `Engine::scratch` mutex during `pick` on the present thread.
unsafe impl Send for PickScratch {}

impl Default for PickScratch {
    fn default() -> Self {
        Self {
            cands: [RbCand::default(); VKA_RB_MAX_CAND],
            imgs: [ImageInfo {
                handle: null_mut(),
                vk_image: 0,
                serial: 0,
                addr: 0,
                width: 0,
                height: 0,
                vk_format: 0,
                stored_srgb: false,
                target: 0,
                aspect: 0,
                levels: 0,
                layers: 0,
                samples: 0,
                depth: 0,
                base: 0,
                has_rs: false,
                has_vpool: false,
                is_video: false,
                has_par: false,
                inited: false,
                cpu_dirty: false,
                linger: false,
                scaled: false,
                pool_gone: false,
                rb_rt: 0,
                rb_redrawn: 0,
                rb_srgb: 0,
                rb_pok: 0,
                rb_gen: 0,
                rb_fence: 0,
                rb_pgen: 0,
                rb_pfence: 0,
            }; VKA_RB_MAX_CAND],
            settled: [false; VKA_RB_MAX_CAND],
        }
    }
}

struct Engine<B: Backend + 'static> {
    backend: B,
    slots: [Slot; VKA_RB_MAX_IN_FLIGHT],
    on: &'static AtomicI32,
    track: &'static AtomicI32,
    start_fence: AtomicU64,
    list_next_ns: AtomicU64,
    worker: Mutex<bool>,
    worker_cv: Condvar,
    once: OnceFlags,
    scratch: Mutex<Option<Box<PickScratch>>>,
}

impl<B: Backend + 'static> Engine<B> {
    const fn new(backend: B, on: &'static AtomicI32, track: &'static AtomicI32) -> Self {
        Self {
            backend,
            slots: [Slot::new(), Slot::new()],
            on,
            track,
            start_fence: AtomicU64::new(0),
            list_next_ns: AtomicU64::new(0),
            worker: Mutex::new(false),
            worker_cv: Condvar::new(),
            once: OnceFlags::new(),
            scratch: Mutex::new(None),
        }
    }

    fn log_once(&self, flag: &AtomicBool, msg: impl FnOnce() -> String) {
        if !flag.swap(true, Ordering::SeqCst) {
            self.backend.log(&msg());
        }
    }

    fn ensure_buf(&self, s: &mut SlotData, need: u64) -> bool {
        if s.buf.buf != 0 && s.buf.cap >= need && s.buf.cap <= need.max(RB_KEEP) {
            return true;
        }
        self.backend.buf_free(&mut s.buf);
        let cap = need.max(RB_MIN_BUF);
        let Some(buf) = self.backend.buf_alloc(cap) else {
            return false;
        };
        s.buf = buf;
        true
    }

    /// Returns the slot to `RB_FREE`, dropping its image hold and freeing any buffer larger than [`RB_KEEP`].
    unsafe fn release(&self, slot: &Slot) {
        // SAFETY: caller exclusively owns `slot` via its atomic state.
        let s = unsafe { &mut *slot.data.get() };
        if !s.im.is_null() {
            let im = s.im;
            s.im = null_mut();
            self.backend.drop_image(im);
        }
        if s.buf.cap > RB_KEEP {
            self.backend.buf_free(&mut s.buf);
        }
        s.fence = 0;
        slot.st.store(RB_FREE, Ordering::SeqCst);
        self.on.fetch_sub(1, Ordering::SeqCst);
    }

    /// Answers without pixels and releases the slot.
    unsafe fn fail(&self, slot: &Slot, status: i32) {
        // SAFETY: caller exclusively owns `slot`.
        let (done, user, res) = unsafe {
            let s = &mut *slot.data.get();
            s.res.status = status;
            s.res.rows = null();
            s.res.row_bytes = 0;
            (s.rq.done, s.rq.user, s.res)
        };
        if let Some(done) = done {
            // SAFETY: caller contract of `RbRequest::done`.
            unsafe { done(user, &res) };
        }
        // SAFETY: caller still owns `slot`.
        unsafe { self.release(slot) };
    }

    fn available(&self) -> bool {
        self.backend.available()
    }

    unsafe fn submit(&self, rq: *const RbRequest) -> bool {
        if rq.is_null() {
            return false;
        }
        // SAFETY: non-null caller pointer.
        let rq = unsafe { *rq };
        if rq.pick.is_none()
            || rq.done.is_none()
            || !in_bounds(rq.width, rq.height, rq.format)
            || !self.available()
        {
            return false;
        }
        if self.track.swap(1, Ordering::SeqCst) == 0 {
            self.start_fence
                .store(self.backend.fence_last() + 2, Ordering::SeqCst);
            self.backend.log(
                "readback: a companion asks for a game texture: GPU writes and colour targets are noted from now on",
            );
        }
        let t = self.backend.now_ns();
        let timeout_ns = VKA_RB_TIMEOUT_MS * 1_000_000;
        for slot in &self.slots {
            if !Self::try_claim_stale_slot(slot, t, timeout_ns) {
                continue;
            }
            self.log_once(&self.once.timeout, || {
                format!(
                    "readback: a request waited {VKA_RB_TIMEOUT_MS} ms without a present: answered as failed (first case)"
                )
            });
            // SAFETY: CAS granted exclusive ownership.
            unsafe { self.fail(slot, VKA_RB_FAILED) };
        }
        for slot in &self.slots {
            if slot
                .st
                .compare_exchange(RB_FREE, RB_CLAIM, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                continue;
            }
            // SAFETY: CAS granted exclusive ownership.
            unsafe {
                let s = &mut *slot.data.get();
                s.rq = rq;
                s.res = RbResult {
                    status: VKA_RB_FAILED,
                    width: rq.width,
                    height: rq.height,
                    ..Default::default()
                };
            }
            slot.t_queued.store(t, Ordering::Release);
            self.on.fetch_add(1, Ordering::SeqCst);
            slot.st.store(RB_QUEUED, Ordering::Release);
            return true;
        }
        false
    }

    fn try_claim_stale_slot(slot: &Slot, now_ns: u64, timeout_ns: u64) -> bool {
        if slot.st.load(Ordering::Acquire) != RB_QUEUED {
            return false;
        }
        let t_queued = slot.t_queued.load(Ordering::Acquire);
        if now_ns.saturating_sub(t_queued) < timeout_ns {
            return false;
        }
        if slot
            .st
            .compare_exchange(RB_QUEUED, RB_CLAIM, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return false;
        }
        // Re-check after winning ownership in case the slot was completed and re-queued between our read and CAS.
        if now_ns.saturating_sub(slot.t_queued.load(Ordering::Acquire)) < timeout_ns {
            slot.st.store(RB_QUEUED, Ordering::Release);
            return false;
        }
        true
    }

    fn list_locked(&self, rq: &RbRequest, what: &str, ncand: u32) {
        let t = self.backend.now_ns();
        let next = self.list_next_ns.load(Ordering::SeqCst);
        if !self.backend.readback_log_enabled() || t < next {
            return;
        }
        self.list_next_ns
            .store(t.saturating_add(RB_LIST_INTERVAL_NS), Ordering::SeqCst);
        let nlive = self.backend.live_count();
        let mut buf = String::new();
        let mut shown = 0usize;
        for i in 0..nlive {
            if shown >= 24 || buf.len() + 160 >= 3600 {
                break;
            }
            let im = self.backend.live_info(i);
            let matches = if rq.addr != 0 {
                im.addr == rq.addr
            } else {
                im.width == rq.width || im.height == rq.height
            };
            if !matches {
                continue;
            }
            let view = match im.rb_srgb {
                2 => "sRGB",
                1 => "linear",
                _ => "-",
            };
            let srgb_tag = if im.stored_srgb { " sRGB" } else { "" };
            let linger_tag = if im.linger { " lingering" } else { "" };
            let scaled_tag = if im.scaled { " scaled" } else { "" };
            buf.push_str(&format!(
                " [{:#x} serial {} {}x{} VkFormat {}{} target {} levels {} layers {} samples {} rt {} (view {}) redrawn {} gen {}{}{}]",
                im.addr, im.serial, im.width, im.height, im.vk_format, srgb_tag, im.target,
                im.levels, im.layers, im.samples, im.rb_rt, view, im.rb_redrawn, im.rb_gen,
                linger_tag, scaled_tag
            ));
            shown += 1;
        }
        let detail = if buf.is_empty() { " none" } else { &buf };
        self.backend.log(&format!(
            "readback: {what} for {:#x} {}x{} layout {} ({ncand} candidates); {shown} related of {nlive} live images:{detail}",
            rq.addr, rq.width, rq.height, rq.format
        ));
    }

    /// Picks the image for `s` under the cache lock. Returns `(Some(info), false)` on success,
    /// `(None, true)` if the request should stay queued, or `(None, false)` with `s.res.status` set.
    fn pick(&self, s: &mut SlotData) -> (Option<ImageInfo>, bool) {
        let rq = s.rq;
        let queued = self.backend.fence_queued();
        s.res.block = 0;
        if queued < self.start_fence.load(Ordering::SeqCst) {
            return (None, true);
        }
        let mut scratch_guard = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
        let scratch = scratch_guard.get_or_insert_with(|| Box::new(PickScratch::default()));
        let mut n = 0usize;
        let mut over = false;
        let mut picked: Option<ImageInfo> = None;
        let mut later = false;

        self.backend.lock_cache();
        let nlive = self.backend.live_count();
        for i in 0..nlive {
            let im = self.backend.live_info(i);
            let matches = if rq.addr != 0 {
                im.addr == rq.addr
            } else {
                im.width == rq.width && im.height == rq.height
            };
            if !matches || im.addr == 0 || im.vk_image == 0 || im.linger || im.pool_gone {
                continue;
            }
            if n == VKA_RB_MAX_CAND {
                over = true;
                break;
            }
            let (is_settled, generation) = im.settled(queued);
            scratch.settled[n] = is_settled;
            scratch.cands[n] = RbCand {
                addr: im.addr,
                width: im.width,
                height: im.height,
                format: im.format_class(),
                plain_2d: u8::from(im.plain_2d()),
                current: u8::from(im.inited && !im.cpu_dirty),
                render_target: im.rb_rt,
                redrawn: im.rb_redrawn,
                generation,
            };
            scratch.imgs[n] = im;
            n += 1;
        }
        let pk = if let Some(pick_fn) = rq.pick {
            // SAFETY: caller contract of `RbRequest::pick`; cache lock is held and no allocation happens in `pick_fn`.
            unsafe { pick_fn(rq.user, scratch.cands.as_ptr(), n as u32) }
        } else {
            RbPick {
                status: VKA_RB_FAILED,
                index: 0,
                candidates: 0,
            }
        };
        s.res.candidates = pk.candidates;
        s.res.status = pk.status;
        if pk.status == VKA_RB_READY && (pk.index as usize) < n {
            let idx = pk.index as usize;
            let cand = scratch.cands[idx];
            let im = scratch.imgs[idx];
            if !copyable_as(cand.format, rq.format, rq.decode_blocks != 0) {
                s.res.status = VKA_RB_UNSUPPORTED;
            } else if !scratch.settled[idx] {
                later = true;
            } else {
                self.backend.hold_image(im.handle);
                s.res.addr = cand.addr;
                s.res.generation = cand.generation;
                s.res.bgra = c_int::from(
                    cand.format == VKA_RB_F_BGRA8 || cand.format == VKA_RB_F_BGRA8_SRGB,
                );
                s.res.block = if is_block(cand.format) {
                    cand.format
                } else {
                    0
                };
                picked = Some(im);
            }
            if pk.candidates > 1 {
                self.list_locked(&rq, "more than one image matches", pk.candidates);
            }
        } else {
            if pk.status == VKA_RB_READY {
                s.res.status = VKA_RB_FAILED;
            }
            self.list_locked(&rq, "no image", pk.candidates);
        }
        self.backend.unlock_cache();

        if over {
            self.log_once(&self.once.overflow, || {
                format!(
                    "readback: more than {VKA_RB_MAX_CAND} live images at one address or of one size: the rest were not looked at"
                )
            });
        }
        (picked, later)
    }

    /// Records queued copies into the present's command buffer (present thread).
    unsafe fn record(&self, cb: Handle) {
        let mut any = false;
        for slot in &self.slots {
            if slot
                .st
                .compare_exchange(RB_QUEUED, RB_PICKING, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                continue;
            }
            // SAFETY: CAS granted exclusive ownership.
            let s = unsafe { &mut *slot.data.get() };
            let (picked, later) = self.pick(s);
            if later {
                slot.st.store(RB_QUEUED, Ordering::SeqCst);
                continue;
            }
            let Some(im) = picked else {
                let (st, w, h, fmt, addr) = (
                    s.res.status,
                    s.rq.width,
                    s.rq.height,
                    s.rq.format,
                    s.rq.addr,
                );
                if st == VKA_RB_NOT_FOUND {
                    self.log_once(&self.once.not_found, || {
                        format!(
                            "readback: no live texture {w}x{h} (layout {fmt}) at {addr:#x} matches a companion's request: it keeps its fallback (first case; DM_VK_READBACK_LOG=1 lists what is there)"
                        )
                    });
                } else if st == VKA_RB_MISMATCH {
                    self.log_once(&self.once.mismatch, || {
                        format!(
                            "readback: the texture at {addr:#x} is not a plain {w}x{h} 8-bit one of the layout asked ({fmt}), or not what the request's flags want: not read (first case)"
                        )
                    });
                } else {
                    self.log_once(&self.once.unsupported_fmt, || {
                        format!(
                            "readback: a texture's format has no copy in the layout asked ({fmt}): not read (first case)"
                        )
                    });
                }
                // SAFETY: still owns `slot`.
                unsafe { self.fail(slot, st) };
                continue;
            };
            s.im = im.handle;
            s.im_serial = im.serial;
            s.im_vk_format = im.vk_format;
            if im.scaled {
                let serial = im.serial;
                self.log_once(&self.once.rescaled, || {
                    format!(
                        "readback: texture serial {serial} is rescaled (DM_RES_SCALE): not read (first case)"
                    )
                });
                // SAFETY: still owns `slot`.
                unsafe { self.fail(slot, VKA_RB_UNSUPPORTED) };
                continue;
            }
            let row = if s.res.block != 0 {
                (s.rq.width.saturating_add(3) / 4) as u64 * block_bytes(s.res.block) as u64
            } else {
                s.rq.width as u64 * bpp(s.rq.format) as u64
            };
            let need = copy_bytes(s.rq.width, s.rq.height, s.rq.format, s.res.block);
            if !self.ensure_buf(s, need) {
                self.log_once(&self.once.no_buf, || {
                    format!(
                        "readback: no host-visible buffer of {need} bytes: not read (first case)"
                    )
                });
                // SAFETY: still owns `slot`.
                unsafe { self.fail(slot, VKA_RB_FAILED) };
                continue;
            }
            if !any {
                self.backend.barrier_pre(cb);
                any = true;
            }
            self.backend
                .copy_image_to_buffer(cb, im.vk_image, s.buf.buf, s.rq.width, s.rq.height);
            s.res.row_bytes = row as usize;
            let (serial, w, h, vk_fmt, bgra, block, addr) = (
                im.serial,
                s.rq.width,
                s.rq.height,
                im.vk_format,
                s.res.bgra,
                s.res.block,
                s.res.addr,
            );
            self.log_once(&self.once.first_copy, || {
                let suffix = if bgra != 0 {
                    " (B, G, R, A)"
                } else if block != 0 {
                    " (blocks, decoded for the companion)"
                } else {
                    ""
                };
                format!(
                    "readback: texture serial {serial} {w}x{h} VkFormat {vk_fmt}{suffix} at {addr:#x} is copied for a companion (first copy)"
                )
            });
            slot.st.store(RB_RECORDED, Ordering::SeqCst);
        }
        if any {
            self.backend.barrier_host(cb);
        }
    }

    /// Associates recorded slots with the present's fence, or fails them if submission failed (present thread).
    unsafe fn submitted(&self, fence: u64, ok: bool) {
        for slot in &self.slots {
            if slot.st.load(Ordering::SeqCst) != RB_RECORDED {
                continue;
            }
            if !ok {
                self.log_once(&self.once.submit_fail, || {
                    "readback: the present's submission failed (the device is lost?): not read (first case)".to_owned()
                });
                // SAFETY: present thread owns `RB_RECORDED` slots.
                unsafe { self.fail(slot, VKA_RB_FAILED) };
                continue;
            }
            // SAFETY: present thread owns `RB_RECORDED` slots.
            unsafe { (*slot.data.get()).fence = fence };
            slot.st.store(RB_FLIGHT, Ordering::SeqCst);
        }
    }

    /// Hands completed copies on `reuse` to the `"vk-readback"` worker thread (present thread).
    unsafe fn poll(&'static self, reuse: u64, waited: i32) {
        for slot in &self.slots {
            if slot.st.load(Ordering::SeqCst) != RB_FLIGHT {
                continue;
            }
            // SAFETY: present thread owns `RB_FLIGHT` slots.
            let s = unsafe { &mut *slot.data.get() };
            if s.fence != reuse {
                continue;
            }
            if waited != VK_SUCCESS {
                self.log_once(&self.once.wait_err, || {
                    format!(
                        "readback: the wait for a present's fence ended with {waited}: its copy is not handed over (first case)"
                    )
                });
                // SAFETY: present thread owns this slot.
                unsafe { self.fail(slot, VKA_RB_FAILED) };
                continue;
            }
            if !s.im.is_null() {
                let im = s.im;
                s.im = null_mut();
                self.backend.drop_image(im);
            }
            s.res.status = VKA_RB_READY;
            s.res.rows = s.buf.map;
            // SAFETY: present thread hands exclusive ownership to worker (or calls done locally if spawn fails).
            unsafe { self.hand_over(slot) };
        }
    }

    unsafe fn hand_over(&'static self, slot: &Slot) {
        let mut up = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if !*up {
            *up = std::thread::Builder::new()
                .name("vk-readback".to_owned())
                .spawn(move || self.worker_loop())
                .is_ok();
        }
        let started = *up;
        if started {
            slot.st.store(RB_PACKING, Ordering::SeqCst);
            self.worker_cv.notify_one();
        }
        drop(up);
        if !started {
            self.log_once(&self.once.no_worker, || {
                "readback: no worker thread: copies are handed over on the present thread"
                    .to_owned()
            });
            // SAFETY: worker did not start; caller retains ownership.
            unsafe {
                let s = &mut *slot.data.get();
                if let Some(done) = s.rq.done {
                    done(s.rq.user, &s.res);
                }
                self.release(slot);
            }
        }
    }

    fn worker_loop(&self) -> ! {
        loop {
            let mut slot_ref: Option<&Slot> = None;
            let mut guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                for slot in &self.slots {
                    if slot.st.load(Ordering::SeqCst) == RB_PACKING {
                        slot_ref = Some(slot);
                        break;
                    }
                }
                if slot_ref.is_some() {
                    break;
                }
                guard = self
                    .worker_cv
                    .wait(guard)
                    .unwrap_or_else(|e| e.into_inner());
            }
            drop(guard);
            let slot = slot_ref.expect("slot found");
            // SAFETY: `RB_PACKING` transfers exclusive ownership to the single worker thread.
            unsafe {
                let s = &*slot.data.get();
                if let Some(done) = s.rq.done {
                    done(s.rq.user, &s.res);
                }
                self.release(slot);
            }
        }
    }
}

struct LiveBackend;

impl Backend for LiveBackend {
    fn available(&self) -> bool {
        let host = HOST.load(Ordering::Acquire);
        if host.is_null() {
            return false;
        }
        // SAFETY: `pn_vkb_rb_init` stores a valid static/leaked host table.
        unsafe { ((*host).available)() != 0 }
    }

    fn now_ns(&self) -> u64 {
        let Some(t) = tex() else {
            return 0;
        };
        // SAFETY: plain query.
        unsafe { (t.host.limit.now)() }
    }

    fn fence_last(&self) -> u64 {
        let Some(t) = tex() else {
            return 0;
        };
        // SAFETY: plain query.
        unsafe { (t.host.images.fence_last)() }
    }

    fn fence_queued(&self) -> u64 {
        let host = HOST.load(Ordering::Acquire);
        if host.is_null() {
            return 0;
        }
        // SAFETY: `pn_vkb_rb_init` stores a valid static/leaked host table.
        unsafe { ((*host).fence_queued)() }
    }

    fn log(&self, line: &str) {
        if let Some(t) = tex() {
            t.log(line.to_owned());
        }
    }

    fn readback_log_enabled(&self) -> bool {
        tex()
            .and_then(|t| t.live())
            .is_some_and(|l| l.readback_log.load(Ordering::Relaxed) != 0)
    }

    fn lock_cache(&self) {
        if let Some(t) = tex() {
            // SAFETY: cache lock hook.
            unsafe { (t.host.write_back.lock)(1) };
        }
    }

    fn unlock_cache(&self) {
        if let Some(t) = tex() {
            // SAFETY: cache unlock hook.
            unsafe { (t.host.write_back.lock)(0) };
        }
    }

    fn live_count(&self) -> usize {
        // SAFETY: caller holds the cache lock.
        unsafe { (*cache()).live().len() }
    }

    fn live_info(&self, idx: usize) -> ImageInfo {
        // SAFETY: caller holds the cache lock and `idx < live_count()`.
        unsafe {
            let im_ptr = (*cache()).live()[idx];
            let im = &*im_ptr;
            let pool_gone = tex().is_some_and(|t| t.pool_gone(im_ptr));
            ImageInfo {
                handle: im_ptr.cast(),
                vk_image: im.img.addr() as u64,
                serial: im.serial,
                addr: im.mem.addr() as u64,
                width: im.d.width,
                height: im.d.height,
                vk_format: im.f.vk,
                stored_srgb: im.f.srgb != 0,
                target: im.d.target,
                aspect: im.aspect,
                levels: im.levels,
                layers: im.layers,
                samples: im.samples,
                depth: im.depth,
                base: im.base,
                has_rs: !im.rs.is_null(),
                has_vpool: !im.vpool.is_null(),
                is_video: im.is_video != 0,
                has_par: !im.par.is_null(),
                inited: im.inited != 0,
                cpu_dirty: im.cpu_dirty != 0,
                linger: im.linger != 0,
                scaled: im.rsc != 0,
                pool_gone,
                rb_rt: im.rb_rt,
                rb_redrawn: im.rb_redrawn,
                rb_srgb: im.rb_srgb,
                rb_pok: im.rb_pok,
                rb_gen: im.rb_gen,
                rb_fence: im.rb_fence,
                rb_pgen: im.rb_pgen,
                rb_pfence: im.rb_pfence,
            }
        }
    }

    fn hold_image(&self, handle: *mut c_void) {
        if tex().is_none() {
            return;
        }
        let im: *mut PnTexImg = handle.cast();
        // SAFETY: caller holds the cache lock and `im` is live; `pn_vkb_tex_hold` increments holds only when `tex()` is Some.
        unsafe {
            pn_vkb_tex_hold(im);
            (*im).rb_holds = (*im).rb_holds.saturating_add(1);
        }
    }

    fn drop_image(&self, handle: *mut c_void) {
        let Some(t) = tex() else {
            return;
        };
        let im: *mut PnTexImg = handle.cast();
        // SAFETY: takes the cache lock, drops the readback hold count, unholds, and unrefs `im`.
        unsafe {
            (t.host.write_back.lock)(1);
            if (*im).rb_holds != 0 {
                (*im).rb_holds -= 1;
            }
            t.unhold(&mut *im);
            t.unref(cache(), im);
            (t.host.write_back.lock)(0);
        }
    }

    fn buf_alloc(&self, cap: u64) -> Option<StagingBuf> {
        let t = tex()?;
        let bi = BufferInfo {
            size: cap,
            usage: BUFFER_TRANSFER_DST,
            ..Default::default()
        };
        let mut buf = 0u64;
        // SAFETY: valid device and `BufferInfo`.
        if unsafe { (t.vk.create_buffer)(t.device(), &bi, null(), &mut buf) } != VK_SUCCESS {
            return None;
        }
        let mut mr = MemoryRequirements::default();
        // SAFETY: valid buffer handle.
        unsafe { (t.vk.buffer_requirements)(t.device(), buf, &mut mr) };
        let host_coherent = MEMORY_HOST_VISIBLE | MEMORY_HOST_COHERENT;
        // SAFETY: plain query.
        let mut mt =
            unsafe { (t.host.memory_type)(mr.types, host_coherent | MEMORY_HOST_CACHED, 0) };
        if mt == u32::MAX {
            // SAFETY: plain query.
            mt = unsafe { (t.host.memory_type)(mr.types, host_coherent, 0) };
        }
        let ai = AllocateInfo {
            size: mr.size,
            memory_type: mt,
            ..Default::default()
        };
        let mut mem = 0u64;
        // SAFETY: clean up buffer on failure.
        if mt == u32::MAX
            || unsafe { (t.vk.allocate_memory)(t.device(), &ai, null(), &mut mem) } != VK_SUCCESS
        {
            unsafe { (t.vk.destroy_buffer)(t.device(), buf, null()) };
            return None;
        }
        let mut map = null_mut();
        // SAFETY: bind and map the freshly allocated memory; clean up both on failure.
        if unsafe { (t.vk.bind_buffer_memory)(t.device(), buf, mem, 0) } != VK_SUCCESS
            || unsafe { (t.vk.map_memory)(t.device(), mem, 0, WHOLE_SIZE, 0, &mut map) }
                != VK_SUCCESS
        {
            unsafe {
                (t.vk.destroy_buffer)(t.device(), buf, null());
                (t.vk.free_memory)(t.device(), mem, null());
            }
            return None;
        }
        Some(StagingBuf {
            buf,
            mem,
            map: map.cast(),
            cap,
        })
    }

    fn buf_free(&self, buf: &mut StagingBuf) {
        if buf.buf == 0 {
            return;
        }
        if let Some(t) = tex() {
            // SAFETY: buffer and memory are owned by this slot and no GPU work references them.
            unsafe {
                (t.vk.unmap_memory)(t.device(), buf.mem);
                (t.vk.destroy_buffer)(t.device(), buf.buf, null());
                (t.vk.free_memory)(t.device(), buf.mem, null());
            }
        }
        *buf = StagingBuf::default();
    }

    fn barrier_pre(&self, cb: Handle) {
        if let Some(t) = tex() {
            let site = CString::new("readback").expect("static string");
            // SAFETY: valid command buffer during present recording.
            unsafe { (t.host.barrier)(cb, site.as_ptr(), 0) };
        }
    }

    fn copy_image_to_buffer(&self, cb: Handle, img: u64, buf: u64, width: u32, height: u32) {
        if let Some(t) = tex() {
            let region = BufferImageCopy {
                buffer_offset: 0,
                row_length: 0,
                image_height: 0,
                aspect: ASPECT_COLOR,
                level: 0,
                layer: 0,
                layers: 1,
                offset: [0, 0, 0],
                extent: [width, height, 1],
            };
            // SAFETY: image is held and buffer has room for the full level-0 copy.
            unsafe {
                (t.vk.cmd_copy_image_to_buffer)(cb, img, LAYOUT_GENERAL, buf, 1, &raw const region);
            }
        }
    }

    fn barrier_host(&self, cb: Handle) {
        if let Some(t) = tex() {
            let mb = MemoryBarrier {
                src_access: ACCESS_TRANSFER_WRITE,
                dst_access: ACCESS_HOST_READ,
                ..Default::default()
            };
            // SAFETY: valid command buffer during present recording.
            unsafe {
                (t.vk.cmd_pipeline_barrier)(
                    cb,
                    STAGE_TRANSFER,
                    STAGE_HOST,
                    0,
                    1,
                    (&raw const mb).cast(),
                    0,
                    null(),
                    0,
                    null(),
                );
            }
        }
    }
}

static ENGINE: Engine<LiveBackend> = Engine::new(LiveBackend, &vka_rb_on, &vka_rb_track);
static RB_TICK: AtomicU64 = AtomicU64::new(0);

/// Registers the replay host queries needed by texture readback.
///
/// # Safety
/// `host` must point to a valid [`PnVkbReadbackHost`] whose function pointers stay valid for the process lifetime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_rb_init(host: *const PnVkbReadbackHost) {
    if host.is_null() {
        return;
    }
    // SAFETY: caller contract.
    let copy = Box::new(unsafe { *host });
    HOST.store(Box::into_raw(copy), Ordering::Release);
}

/// Sets the calling thread's pending colour-target view marker (1: linear, 2: sRGB).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_rb_set_color(c: u8) {
    COLOR.with(|cell| cell.set(c));
}

/// Returns and clears the calling thread's pending colour-target view marker.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_rb_take_color() -> u8 {
    COLOR.with(|cell| cell.replace(0))
}

/// Notes that a new image was first used while readback tracking is active.
///
/// # Safety
/// Caller holds the texture cache lock and `im` is a valid image.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_rb_created_locked(im: *mut PnTexImg) {
    if im.is_null() {
        return;
    }
    let f = ENGINE.backend.fence_last() + 1;
    // SAFETY: caller holds the cache lock.
    unsafe {
        (*im).rb_fence = f;
        (*im).rb_gen = 0;
        (*im).rb_pok = 0;
    }
}

fn note_written_fields(
    im: &mut PnTexImg,
    fence_next: u64,
    frame: u64,
    tick: &AtomicU64,
    color: u8,
) {
    if fence_next != im.rb_fence {
        im.rb_pgen = im.rb_gen;
        im.rb_pfence = im.rb_fence;
        im.rb_pok = 1;
        im.rb_fence = fence_next;
    }
    im.rb_gen = tick.fetch_add(1, Ordering::Relaxed) + 1;
    if color == 0 {
        return;
    }
    if im.rb_rt == 0 {
        im.rb_rt = 1;
        im.rb_frame = frame;
    } else if im.rb_frame != frame {
        im.rb_redrawn = 1;
    }
    im.rb_srgb = color;
}

/// Notes that the GPU writes `im` while readback tracking is active.
///
/// # Safety
/// Caller holds the texture cache lock and `im` is a valid image.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_rb_written_locked(im: *mut PnTexImg) {
    if im.is_null() {
        return;
    }
    let Some(t) = tex() else {
        return;
    };
    let fence_next = ENGINE.backend.fence_last() + 1;
    let frame = t.frame();
    let color = COLOR.with(|cell| cell.replace(0));
    // SAFETY: caller holds the cache lock.
    unsafe { note_written_fields(&mut *im, fence_next, frame, &RB_TICK, color) };
}

/// Non-zero when a readback request can be accepted right now.
#[unsafe(no_mangle)]
pub extern "C" fn vka_rb_available() -> c_int {
    c_int::from(ENGINE.available())
}

/// Queues one readback request without blocking or touching the GPU.
///
/// # Safety
/// `rq` must be null or point to a valid [`RbRequest`] matching `vka_rb_request`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rb_submit(rq: *const RbRequest) -> c_int {
    // SAFETY: caller contract.
    c_int::from(unsafe { ENGINE.submit(rq) })
}

/// Records queued readback copies into the present's command buffer (present thread).
///
/// # Safety
/// `cb` must be a valid recording command buffer on the present thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rb_record(cb: Handle) {
    // SAFETY: caller contract.
    unsafe { ENGINE.record(cb) };
}

/// Records the present's fence for copies recorded in this command buffer, or fails them (present thread).
///
/// # Safety
/// Must be called on the present thread after the present submission.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rb_submitted(fence: u64, ok: c_int) {
    // SAFETY: caller contract.
    unsafe { ENGINE.submitted(fence, ok != 0) };
}

/// Hands completed copies on `reuse` to the worker thread, or fails them if the wait failed (present thread).
///
/// # Safety
/// Must be called on the present thread after waiting for `reuse` and before resetting it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rb_poll(reuse: u64, waited: c_int) {
    // SAFETY: caller contract.
    unsafe { ENGINE.poll(reuse, waited) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::thread::ThreadId;
    use std::time::Duration;

    const VK_ERROR_DEVICE_LOST: i32 = -4;
    const VK_FORMAT_BC1_RGBA_UNORM_BLOCK: i32 = 133;

    struct FakeImg {
        px: Vec<u8>,
        info: ImageInfo,
        rb_frame: u64,
        holds: i32,
        rb_holds: u16,
        refs: i32,
    }

    struct FakeBuf {
        mem: Vec<u8>,
        cap: u64,
    }

    struct RecordedCopy {
        vk_image: u64,
        buf_id: u64,
        w: u32,
        h: u32,
    }

    struct MockState {
        ok: bool,
        hung: bool,
        now_ns: u64,
        frame: u64,
        fence_last: u64,
        fence_queued: u64,
        fail_buf: bool,
        readback_log: bool,
        images: Vec<FakeImg>,
        buffers: Vec<(u64, Box<FakeBuf>)>,
        next_buf_id: u64,
        live_buf_bytes: u64,
        copies: Vec<RecordedCopy>,
        barriers_pre: usize,
        barriers_host: usize,
        logs: Vec<String>,
        tick: AtomicU64,
    }

    impl MockState {
        fn new() -> Self {
            Self {
                ok: true,
                hung: false,
                now_ns: 1_000_000_000,
                frame: 0,
                fence_last: 10,
                fence_queued: 10,
                fail_buf: false,
                readback_log: true,
                images: Vec::new(),
                buffers: Vec::new(),
                next_buf_id: 1,
                live_buf_bytes: 0,
                copies: Vec::new(),
                barriers_pre: 0,
                barriers_host: 0,
                logs: Vec::new(),
                tick: AtomicU64::new(0),
            }
        }

        fn add_image(
            &mut self,
            addr: u64,
            w: u32,
            h: u32,
            vk_format: i32,
            srgb: bool,
            seed: u8,
        ) -> usize {
            let bpp = if vk_format == VK_FORMAT_R8_UNORM {
                1
            } else {
                4
            };
            let px = vec![seed; (w as usize) * (h as usize) * bpp];
            let idx = self.images.len();
            let vk_image = (idx as u64 + 1) * 0x1000;
            let mut img = FakeImg {
                px,
                info: ImageInfo {
                    handle: null_mut(),
                    vk_image,
                    serial: addr >> 12,
                    addr,
                    width: w,
                    height: h,
                    vk_format,
                    stored_srgb: srgb,
                    target: NVN_TEXTURE_TARGET_2D,
                    aspect: ASPECT_COLOR,
                    levels: 1,
                    layers: 1,
                    samples: 1,
                    depth: 1,
                    base: 0,
                    has_rs: false,
                    has_vpool: false,
                    is_video: false,
                    has_par: false,
                    inited: true,
                    cpu_dirty: false,
                    linger: false,
                    scaled: false,
                    pool_gone: false,
                    rb_rt: 0,
                    rb_redrawn: 0,
                    rb_srgb: 0,
                    rb_pok: 0,
                    rb_gen: 0,
                    rb_fence: 0,
                    rb_pgen: 0,
                    rb_pfence: 0,
                },
                rb_frame: 0,
                holds: 0,
                rb_holds: 0,
                refs: 1,
            };
            img.info.handle = (idx + 1) as *mut c_void;
            self.images.push(img);
            idx
        }

        fn note_created(&mut self, idx: usize) {
            let f = self.fence_last + 1;
            let info = &mut self.images[idx].info;
            info.rb_fence = f;
            info.rb_gen = 0;
            info.rb_pok = 0;
        }

        fn note_written(&mut self, idx: usize, color: u8) {
            let f = self.fence_last + 1;
            let fr = self.frame;
            let img = &mut self.images[idx];
            let info = &mut img.info;
            if f != info.rb_fence {
                info.rb_pgen = info.rb_gen;
                info.rb_pfence = info.rb_fence;
                info.rb_pok = 1;
                info.rb_fence = f;
            }
            info.rb_gen = self.tick.fetch_add(1, Ordering::Relaxed) + 1;
            if color == 0 {
                return;
            }
            if info.rb_rt == 0 {
                info.rb_rt = 1;
                img.rb_frame = fr;
            } else if img.rb_frame != fr {
                info.rb_redrawn = 1;
            }
            info.rb_srgb = color;
        }

        fn gpu_run(&mut self) {
            let copies = std::mem::take(&mut self.copies);
            for copy in copies {
                let img = self
                    .images
                    .iter()
                    .find(|im| im.info.vk_image == copy.vk_image)
                    .expect("image exists");
                let bpp = if img.info.vk_format == VK_FORMAT_R8_UNORM {
                    1
                } else {
                    4
                };
                let n = (copy.w as usize) * (copy.h as usize) * bpp;
                let buf = self
                    .buffers
                    .iter_mut()
                    .find(|(id, _)| *id == copy.buf_id)
                    .expect("buffer exists");
                let copy_len = n.min(buf.1.mem.len()).min(img.px.len());
                buf.1.mem[..copy_len].copy_from_slice(&img.px[..copy_len]);
            }
        }
    }

    // SAFETY: test mock accessed strictly through Mutex.
    unsafe impl Send for MockState {}

    struct MockBackend {
        state: Mutex<MockState>,
    }

    impl MockBackend {
        fn new() -> Self {
            Self {
                state: Mutex::new(MockState::new()),
            }
        }

        fn lock(&self) -> std::sync::MutexGuard<'_, MockState> {
            self.state.lock().unwrap_or_else(|e| e.into_inner())
        }
    }

    impl Backend for &'static MockBackend {
        fn available(&self) -> bool {
            let st = self.lock();
            st.ok && !st.hung
        }

        fn now_ns(&self) -> u64 {
            self.lock().now_ns
        }

        fn fence_last(&self) -> u64 {
            self.lock().fence_last
        }

        fn fence_queued(&self) -> u64 {
            self.lock().fence_queued
        }

        fn log(&self, line: &str) {
            self.lock().logs.push(line.to_owned());
        }

        fn readback_log_enabled(&self) -> bool {
            self.lock().readback_log
        }

        fn lock_cache(&self) {}
        fn unlock_cache(&self) {}

        fn live_count(&self) -> usize {
            self.lock().images.len()
        }

        fn live_info(&self, idx: usize) -> ImageInfo {
            self.lock().images[idx].info
        }

        fn hold_image(&self, handle: *mut c_void) {
            let idx = (handle as usize) - 1;
            let mut st = self.lock();
            let im = &mut st.images[idx];
            im.refs += 1;
            im.holds += 1;
            im.rb_holds += 1;
        }

        fn drop_image(&self, handle: *mut c_void) {
            let idx = (handle as usize) - 1;
            let mut st = self.lock();
            let im = &mut st.images[idx];
            if im.rb_holds != 0 {
                im.rb_holds -= 1;
            }
            if im.holds > 0 {
                im.holds -= 1;
            }
            im.refs -= 1;
        }

        fn buf_alloc(&self, cap: u64) -> Option<StagingBuf> {
            let mut st = self.lock();
            if st.fail_buf {
                return None;
            }
            let id = st.next_buf_id;
            st.next_buf_id += 1;
            let mut buf = Box::new(FakeBuf {
                mem: vec![0xEE; cap as usize],
                cap,
            });
            let map = buf.mem.as_mut_ptr();
            st.live_buf_bytes += cap;
            st.buffers.push((id, buf));
            Some(StagingBuf {
                buf: id,
                mem: id,
                map,
                cap,
            })
        }

        fn buf_free(&self, buf: &mut StagingBuf) {
            if buf.buf == 0 {
                return;
            }
            let mut st = self.lock();
            if let Some(pos) = st.buffers.iter().position(|(id, _)| *id == buf.buf) {
                let (_, removed) = st.buffers.remove(pos);
                st.live_buf_bytes -= removed.cap;
            }
            *buf = StagingBuf::default();
        }

        fn barrier_pre(&self, _cb: Handle) {
            self.lock().barriers_pre += 1;
        }

        fn copy_image_to_buffer(&self, _cb: Handle, img: u64, buf: u64, width: u32, height: u32) {
            self.lock().copies.push(RecordedCopy {
                vk_image: img,
                buf_id: buf,
                w: width,
                h: height,
            });
        }

        fn barrier_host(&self, _cb: Handle) {
            self.lock().barriers_host += 1;
        }
    }

    struct Answer {
        calls: AtomicUsize,
        data: Mutex<AnswerData>,
    }

    #[derive(Default)]
    struct AnswerData {
        status: i32,
        addr: u64,
        generation: u64,
        cands: u32,
        first: [u8; 8],
        row: usize,
        bgra: i32,
        block: u8,
        thread: Option<ThreadId>,
    }

    impl Answer {
        fn new() -> Box<Self> {
            Box::new(Self {
                calls: AtomicUsize::new(0),
                data: Mutex::new(AnswerData::default()),
            })
        }

        fn wait_calls(&self, want: usize) -> bool {
            for _ in 0..2000 {
                if self.calls.load(Ordering::SeqCst) >= want {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            self.calls.load(Ordering::SeqCst) == want
        }

        fn snap(&self) -> AnswerData {
            let g = self.data.lock().unwrap_or_else(|e| e.into_inner());
            AnswerData {
                status: g.status,
                addr: g.addr,
                generation: g.generation,
                cands: g.cands,
                first: g.first,
                row: g.row,
                bgra: g.bgra,
                block: g.block,
                thread: g.thread,
            }
        }
    }

    unsafe extern "C" fn on_done(user: *mut c_void, r: *const RbResult) {
        // SAFETY: user points to an `Answer` kept alive for the test.
        let (a, r) = unsafe { (&*user.cast::<Answer>(), &*r) };
        {
            let mut g = a.data.lock().unwrap_or_else(|e| e.into_inner());
            g.status = r.status;
            g.addr = r.addr;
            g.generation = r.generation;
            g.cands = r.candidates;
            g.row = r.row_bytes;
            g.bgra = r.bgra;
            g.block = r.block;
            g.thread = Some(std::thread::current().id());
            if !r.rows.is_null() {
                // SAFETY: mock buffer is always >= 64 KiB.
                unsafe {
                    std::ptr::copy_nonoverlapping(r.rows, g.first.as_mut_ptr(), 8);
                }
            }
        }
        a.calls.fetch_add(1, Ordering::SeqCst);
    }

    unsafe extern "C" fn on_pick(_user: *mut c_void, c: *const RbCand, n: u32) -> RbPick {
        // SAFETY: valid slice passed by `Engine::pick`.
        let cands = unsafe { std::slice::from_raw_parts(c, n as usize) };
        let mut p = RbPick {
            status: VKA_RB_NOT_FOUND,
            index: 0,
            candidates: 0,
        };
        for (i, cand) in cands.iter().enumerate() {
            if cand.plain_2d == 0 || cand.current == 0 {
                continue;
            }
            if p.status != VKA_RB_READY || cand.generation > cands[p.index as usize].generation {
                p.status = VKA_RB_READY;
                p.index = i as u32;
            }
            p.candidates += 1;
        }
        p
    }

    unsafe extern "C" fn on_pick_oob(_user: *mut c_void, _c: *const RbCand, n: u32) -> RbPick {
        RbPick {
            status: VKA_RB_READY,
            index: n.saturating_add(3),
            candidates: n,
        }
    }

    fn make_req(addr: u64, w: u32, h: u32, format: u32, ans: &Answer) -> RbRequest {
        RbRequest {
            addr,
            width: w,
            height: h,
            format,
            pick: Some(on_pick),
            done: Some(on_done),
            user: (ans as *const Answer).cast_mut().cast(),
            decode_blocks: 0,
        }
    }

    fn wait_free(on: &AtomicI32) -> bool {
        for _ in 0..2000 {
            if on.load(Ordering::SeqCst) == 0 {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        on.load(Ordering::SeqCst) == 0
    }

    fn present(
        engine: &'static Engine<&'static MockBackend>,
        mock: &'static MockBackend,
        fence: u64,
        waited: i32,
        submit_ok: bool,
    ) -> usize {
        if engine.on.load(Ordering::Relaxed) != 0 {
            unsafe {
                engine.poll(fence, waited);
                engine.record(null_mut());
                engine.submitted(fence, submit_ok);
            }
        }
        let mut st = mock.lock();
        let n = st.copies.len();
        if submit_ok {
            st.gpu_run();
        } else {
            st.copies.clear();
        }
        n
    }

    #[test]
    fn pure_rules_match_contract() {
        assert_eq!(
            format_class(VK_FORMAT_R8G8B8A8_UNORM, false),
            VKA_RB_F_RGBA8
        );
        assert_eq!(
            format_class(VK_FORMAT_R8G8B8A8_UNORM, true),
            VKA_RB_F_RGBA8_SRGB
        );
        assert_eq!(
            format_class(VK_FORMAT_B8G8R8A8_UNORM, true),
            VKA_RB_F_BGRA8_SRGB
        );
        assert_eq!(format_class(VK_FORMAT_R8_UNORM, false), VKA_RB_F_R8);
        assert_eq!(
            format_class(VK_FORMAT_A8B8G8R8_SRGB_PACK32, false),
            VKA_RB_F_RGBA8_SRGB
        );
        assert_eq!(
            format_class(VK_FORMAT_A8B8G8R8_UNORM_PACK32, false),
            VKA_RB_F_RGBA8
        );
        assert_eq!(
            format_class(VK_FORMAT_A8B8G8R8_UNORM_PACK32, true),
            VKA_RB_F_RGBA8_SRGB
        );
        assert_eq!(
            format_class(VK_FORMAT_R8G8B8A8_SRGB, false),
            VKA_RB_F_RGBA8_SRGB
        );
        assert_eq!(
            format_class(VK_FORMAT_B8G8R8A8_SRGB, false),
            VKA_RB_F_BGRA8_SRGB
        );
        assert_eq!(format_class(131, false), VKA_RB_F_BC1);
        assert_eq!(format_class(134, true), VKA_RB_F_BC1);
        assert_eq!(format_class(135, false), VKA_RB_F_BC2);
        assert_eq!(format_class(137, false), VKA_RB_F_BC3);
        assert_eq!(format_class(138, true), VKA_RB_F_BC3);
        assert_eq!(format_class(139, false), VKA_RB_F_BC4);
        assert_eq!(format_class(140, false), VKA_RB_F_OTHER);
        assert_eq!(format_class(141, false), VKA_RB_F_BC5);
        assert_eq!(format_class(143, false), VKA_RB_F_OTHER);
        assert_eq!(format_class(97, false), VKA_RB_F_OTHER);
        assert_eq!(format_class(122, false), VKA_RB_F_OTHER);

        assert!(!copyable(VKA_RB_F_BC3, VKA_RB_RGBA8));
        assert!(copyable_as(VKA_RB_F_BC3, VKA_RB_RGBA8, true));
        assert!(!copyable_as(VKA_RB_F_BC3, VKA_RB_R8, true));
        assert!(copyable(VKA_RB_F_BGRA8_SRGB, VKA_RB_RGBA8));
        assert!(!copyable(VKA_RB_F_R8, VKA_RB_RGBA8));
        assert!(!copyable(VKA_RB_F_OTHER, VKA_RB_R8));
        assert_eq!(
            copy_bytes(800, 800, VKA_RB_RGBA8, VKA_RB_F_BC3),
            200 * 200 * 16
        );
        assert_eq!(copy_bytes(30, 5, VKA_RB_RGBA8, VKA_RB_F_BC1), 8 * 2 * 8);
        assert_eq!(copy_bytes(256, 256, VKA_RB_RGBA8, 0), 256 * 256 * 4);
        assert_eq!(copy_bytes(32, 32, VKA_RB_R8, 0), 32 * 32);
        assert!(in_bounds(2048, 2048, VKA_RB_RGBA8));
        assert!(!in_bounds(2049, 16, VKA_RB_R8));
        assert!(!in_bounds(0, 16, VKA_RB_R8));
        assert!(!in_bounds(16, 16, 3));
    }

    #[test]
    fn note_written_tracks_batches_and_color_target_views() {
        // SAFETY: `PnTexImg` is all integers, pointers, and POD fields; zeroed matches C's `{0}`.
        let mut im: PnTexImg = unsafe { std::mem::zeroed() };
        let tick = AtomicU64::new(0);
        note_written_fields(&mut im, 13, 5, &tick, 2);
        assert_eq!(im.rb_fence, 13);
        assert_eq!(im.rb_gen, 1);
        assert_eq!(im.rb_rt, 1);
        assert_eq!(im.rb_frame, 5);
        assert_eq!(im.rb_redrawn, 0);
        assert_eq!(im.rb_srgb, 2);
        note_written_fields(&mut im, 14, 6, &tick, 1);
        assert_eq!(im.rb_pfence, 13);
        assert_eq!(im.rb_pgen, 1);
        assert_eq!(im.rb_pok, 1);
        assert_eq!(im.rb_fence, 14);
        assert_eq!(im.rb_gen, 2);
        assert_eq!(im.rb_redrawn, 1);
        assert_eq!(im.rb_srgb, 1);
        // Non-color write keeps previous view flag.
        note_written_fields(&mut im, 14, 7, &tick, 0);
        assert_eq!(im.rb_gen, 3);
        assert_eq!(im.rb_srgb, 1);
    }

    #[test]
    fn thread_local_color_round_trip() {
        assert_eq!(pn_vkb_rb_take_color(), 0);
        pn_vkb_rb_set_color(2);
        assert_eq!(pn_vkb_rb_take_color(), 2);
        assert_eq!(pn_vkb_rb_take_color(), 0);
    }

    #[test]
    fn full_state_machine_matches_vka_readback_test() {
        static ON: AtomicI32 = AtomicI32::new(0);
        static TRACK: AtomicI32 = AtomicI32::new(0);
        let mock: &'static MockBackend = Box::leak(Box::new(MockBackend::new()));
        let engine: &'static Engine<&'static MockBackend> =
            Box::leak(Box::new(Engine::new(mock, &ON, &TRACK)));

        let me = std::thread::current().id();
        const F0: u64 = 100;
        const F1: u64 = 101;
        const F2: u64 = 102;

        let (fog, bgra, bc, big) = {
            let mut st = mock.lock();
            let fog = st.add_image(0x900_000, 256, 256, VK_FORMAT_R8G8B8A8_UNORM, true, 0x11);
            let bgra = st.add_image(0xA00_000, 64, 64, VK_FORMAT_B8G8R8A8_UNORM, false, 0x22);
            let bc = st.add_image(
                0xB00_000,
                128,
                128,
                VK_FORMAT_BC1_RGBA_UNORM_BLOCK,
                false,
                0x33,
            );
            let big = st.add_image(0xC00_000, 1024, 512, VK_FORMAT_R8G8B8A8_UNORM, false, 0x44);
            (fog, bgra, bc, big)
        };

        assert_eq!(ON.load(Ordering::SeqCst), 0);
        assert_eq!(TRACK.load(Ordering::SeqCst), 0);

        // 1. First request waits until pre-tracking batches are on the queue, then rides F1.
        let a1 = Answer::new();
        let r1 = make_req(0x900_000, 256, 256, VKA_RB_RGBA8, &a1);
        assert!(unsafe { engine.submit(&r1) });
        assert_eq!(ON.load(Ordering::SeqCst), 1);
        assert_eq!(TRACK.load(Ordering::SeqCst), 1);
        assert_eq!(present(engine, mock, F0, VK_SUCCESS, true), 0);
        assert_eq!(a1.calls.load(Ordering::SeqCst), 0);

        {
            let mut st = mock.lock();
            st.fence_last = 12;
            st.fence_queued = 12;
        }
        assert_eq!(present(engine, mock, F1, VK_SUCCESS, true), 1);
        {
            let st = mock.lock();
            assert_eq!(st.barriers_pre, 1);
            assert_eq!(st.barriers_host, 1);
            assert_eq!(st.images[fog].holds, 1);
            assert_eq!(st.images[fog].rb_holds, 1);
            assert_eq!(st.images[fog].refs, 2);
        }
        assert_eq!(a1.calls.load(Ordering::SeqCst), 0);
        present(engine, mock, F2, VK_SUCCESS, true);
        assert_eq!(a1.calls.load(Ordering::SeqCst), 0);
        present(engine, mock, F0, VK_SUCCESS, true);
        assert_eq!(a1.calls.load(Ordering::SeqCst), 0);
        assert_eq!(mock.lock().images[fog].holds, 1);
        present(engine, mock, F1, VK_SUCCESS, true);
        assert!(a1.wait_calls(1));
        let d1 = a1.snap();
        assert_eq!(d1.status, VKA_RB_READY);
        assert_eq!(d1.addr, 0x900_000);
        assert_eq!(d1.first[0], 0x11);
        assert_eq!(d1.row, 256 * 4);
        assert_eq!(d1.bgra, 0);
        assert_eq!(d1.cands, 1);
        assert_ne!(d1.thread, Some(me));
        assert!(wait_free(&ON));
        {
            let st = mock.lock();
            assert_eq!(st.images[fog].holds, 0);
            assert_eq!(st.images[fog].rb_holds, 0);
            assert_eq!(st.images[fog].refs, 1);
            assert_eq!(st.buffers.len(), 1);
        }

        // 2. Unsettled write reports previous generation and previous pixels.
        let gen13 = {
            let mut st = mock.lock();
            st.frame = 5;
            st.note_written(fog, 2);
            st.fence_last = 13;
            st.fence_queued = 13;
            let gen13 = st.images[fog].info.rb_gen;
            st.frame = 6;
            st.note_written(fog, 2);
            assert_eq!(st.images[fog].info.rb_rt, 1);
            assert_eq!(st.images[fog].info.rb_redrawn, 1);
            assert_eq!(st.images[fog].info.rb_srgb, 2);
            assert_eq!(st.images[fog].info.rb_gen, gen13 + 1);
            assert_eq!(st.images[fog].info.rb_fence, 14);
            assert_eq!(st.images[fog].info.rb_pfence, 13);
            gen13
        };
        let a2 = Answer::new();
        let r2 = make_req(0x900_000, 256, 256, VKA_RB_RGBA8, &a2);
        assert!(unsafe { engine.submit(&r2) });
        assert_eq!(present(engine, mock, F0, VK_SUCCESS, true), 1);
        mock.lock().images[fog].px[..16].fill(0x99);
        present(engine, mock, F1, VK_SUCCESS, true);
        present(engine, mock, F2, VK_SUCCESS, true);
        present(engine, mock, F0, VK_SUCCESS, true);
        assert!(a2.wait_calls(1));
        assert_eq!(a2.snap().status, VKA_RB_READY);
        assert_eq!(a2.snap().generation, gen13);
        assert_eq!(a2.snap().first[0], 0x11);
        assert!(wait_free(&ON));

        // Once batch 14 is queued, the new generation and pixels come back.
        {
            let mut st = mock.lock();
            st.fence_last = 14;
            st.fence_queued = 14;
        }
        let a3 = Answer::new();
        let r3 = make_req(0x900_000, 256, 256, VKA_RB_RGBA8, &a3);
        assert!(unsafe { engine.submit(&r3) });
        present(engine, mock, F1, VK_SUCCESS, true);
        present(engine, mock, F2, VK_SUCCESS, true);
        present(engine, mock, F0, VK_SUCCESS, true);
        present(engine, mock, F1, VK_SUCCESS, true);
        assert!(a3.wait_calls(1));
        assert_eq!(a3.snap().generation, gen13 + 1);
        assert_eq!(a3.snap().first[0], 0x99);
        assert!(wait_free(&ON));

        // Fresh image stays queued until its creation batch is on the queue.
        let fresh = {
            let mut st = mock.lock();
            let idx = st.add_image(0xD00_000, 32, 32, VK_FORMAT_R8_UNORM, false, 0x55);
            st.note_created(idx);
            idx
        };
        let a4 = Answer::new();
        let r4 = make_req(0xD00_000, 32, 32, VKA_RB_R8, &a4);
        assert!(unsafe { engine.submit(&r4) });
        assert_eq!(present(engine, mock, F2, VK_SUCCESS, true), 0);
        assert_eq!(present(engine, mock, F0, VK_SUCCESS, true), 0);
        assert_eq!(a4.calls.load(Ordering::SeqCst), 0);
        assert_eq!(mock.lock().images[fresh].holds, 0);
        assert_eq!(ON.load(Ordering::SeqCst), 1);
        {
            let mut st = mock.lock();
            st.fence_last = 15;
            st.fence_queued = 15;
        }
        assert_eq!(present(engine, mock, F1, VK_SUCCESS, true), 1);
        assert_eq!(mock.lock().images[fresh].holds, 1);
        present(engine, mock, F2, VK_SUCCESS, true);
        present(engine, mock, F0, VK_SUCCESS, true);
        present(engine, mock, F1, VK_SUCCESS, true);
        assert!(a4.wait_calls(1));
        assert_eq!(a4.snap().status, VKA_RB_READY);
        assert_eq!(a4.snap().first[0], 0x55);
        assert_eq!(a4.snap().row, 32);
        assert!(wait_free(&ON));

        // 3. Colour target view sets format class; BGRA8 reports bgra = 1.
        {
            let mut st = mock.lock();
            st.note_written(bgra, 1);
            st.fence_last = 16;
            st.fence_queued = 16;
        }
        let a5 = Answer::new();
        let r5 = make_req(0xA00_000, 64, 64, VKA_RB_RGBA8, &a5);
        assert!(unsafe { engine.submit(&r5) });
        present(engine, mock, F0, VK_SUCCESS, true);
        present(engine, mock, F1, VK_SUCCESS, true);
        present(engine, mock, F2, VK_SUCCESS, true);
        present(engine, mock, F0, VK_SUCCESS, true);
        assert!(a5.wait_calls(1));
        assert_eq!(a5.snap().status, VKA_RB_READY);
        assert_eq!(a5.snap().bgra, 1);
        assert!(wait_free(&ON));

        // 3b. Block-compressed with decode_blocks=1 returns raw BC1 blocks and row_bytes.
        let a_bc = Answer::new();
        let mut r_bc = make_req(0xB00_000, 128, 128, VKA_RB_RGBA8, &a_bc);
        r_bc.decode_blocks = 1;
        assert!(unsafe { engine.submit(&r_bc) });
        assert_eq!(present(engine, mock, F1, VK_SUCCESS, true), 1);
        present(engine, mock, F2, VK_SUCCESS, true);
        present(engine, mock, F0, VK_SUCCESS, true);
        present(engine, mock, F1, VK_SUCCESS, true);
        assert!(a_bc.wait_calls(1));
        assert_eq!(a_bc.snap().status, VKA_RB_READY);
        assert_eq!(a_bc.snap().block, VKA_RB_F_BC1);
        assert_eq!(a_bc.snap().row, (128 / 4) * 8);
        assert!(wait_free(&ON));
        let _ = bc;

        // 4. Failures.
        let e1 = Answer::new();
        let q1 = make_req(0xEEE_000, 16, 16, VKA_RB_RGBA8, &e1);
        assert!(unsafe { engine.submit(&q1) });
        assert_eq!(present(engine, mock, F1, VK_SUCCESS, true), 0);
        assert_eq!(e1.calls.load(Ordering::SeqCst), 1);
        assert_eq!(e1.snap().status, VKA_RB_NOT_FOUND);
        assert_eq!(e1.snap().thread, Some(me));
        assert_eq!(ON.load(Ordering::SeqCst), 0);

        let e2 = Answer::new();
        let q2 = make_req(0xB00_000, 128, 128, VKA_RB_RGBA8, &e2);
        assert!(unsafe { engine.submit(&q2) });
        assert_eq!(present(engine, mock, F2, VK_SUCCESS, true), 0);
        assert_eq!(e2.calls.load(Ordering::SeqCst), 1);
        assert_eq!(e2.snap().status, VKA_RB_UNSUPPORTED);
        assert_eq!(ON.load(Ordering::SeqCst), 0);

        // Rescaled image rejected.
        mock.lock().images[fog].info.scaled = true;
        let e3 = Answer::new();
        let q3 = make_req(0x900_000, 256, 256, VKA_RB_RGBA8, &e3);
        assert!(unsafe { engine.submit(&q3) });
        assert_eq!(present(engine, mock, F0, VK_SUCCESS, true), 0);
        assert_eq!(e3.snap().status, VKA_RB_UNSUPPORTED);
        {
            let mut st = mock.lock();
            assert_eq!(st.images[fog].holds, 0);
            assert_eq!(st.images[fog].rb_holds, 0);
            assert_eq!(st.images[fog].refs, 1);
            st.images[fog].info.scaled = false;
        }

        // Buffer alloc failure.
        mock.lock().fail_buf = true;
        let e4 = Answer::new();
        let q4 = make_req(0xC00_000, 1024, 512, VKA_RB_RGBA8, &e4);
        assert!(unsafe { engine.submit(&q4) });
        assert_eq!(present(engine, mock, F1, VK_SUCCESS, true), 0);
        assert_eq!(e4.snap().status, VKA_RB_FAILED);
        {
            let mut st = mock.lock();
            assert_eq!(st.images[big].holds, 0);
            assert_eq!(st.images[big].refs, 1);
            st.fail_buf = false;
        }

        // Present submit failure.
        let e5 = Answer::new();
        let q5 = make_req(0x900_000, 256, 256, VKA_RB_RGBA8, &e5);
        assert!(unsafe { engine.submit(&q5) });
        assert_eq!(present(engine, mock, F2, VK_SUCCESS, false), 1);
        assert_eq!(e5.snap().status, VKA_RB_FAILED);
        assert_eq!(mock.lock().images[fog].holds, 0);
        assert_eq!(ON.load(Ordering::SeqCst), 0);

        // Fence wait error (device lost).
        let e6 = Answer::new();
        let q6 = make_req(0x900_000, 256, 256, VKA_RB_RGBA8, &e6);
        assert!(unsafe { engine.submit(&q6) });
        assert_eq!(present(engine, mock, F0, VK_SUCCESS, true), 1);
        present(engine, mock, F1, VK_SUCCESS, true);
        present(engine, mock, F2, VK_SUCCESS, true);
        present(engine, mock, F0, VK_ERROR_DEVICE_LOST, true);
        assert_eq!(e6.calls.load(Ordering::SeqCst), 1);
        assert_eq!(e6.snap().status, VKA_RB_FAILED);
        assert_eq!(e6.snap().thread, Some(me));
        assert_eq!(mock.lock().images[fog].holds, 0);
        assert_eq!(ON.load(Ordering::SeqCst), 0);

        // Hung device, invalid bounds, null callbacks, out-of-range pick index.
        mock.lock().hung = true;
        let e7 = Answer::new();
        let q7 = make_req(0x900_000, 256, 256, VKA_RB_RGBA8, &e7);
        assert!(!engine.available());
        assert!(!unsafe { engine.submit(&q7) });
        assert_eq!(e7.calls.load(Ordering::SeqCst), 0);
        mock.lock().hung = false;
        let bad = make_req(0x900_000, 4096, 16, VKA_RB_RGBA8, &e7);
        assert!(!unsafe { engine.submit(&bad) });
        assert!(!unsafe { engine.submit(null()) });
        let e_oob = Answer::new();
        let mut q_oob = make_req(0x900_000, 256, 256, VKA_RB_RGBA8, &e_oob);
        q_oob.pick = Some(on_pick_oob);
        assert!(unsafe { engine.submit(&q_oob) });
        present(engine, mock, F1, VK_SUCCESS, true);
        assert_eq!(e_oob.snap().status, VKA_RB_FAILED);
        assert_eq!(ON.load(Ordering::SeqCst), 0);

        // 5. Large copy buffer (2 MiB) is freed after handover; small buffer (<= 1 MiB) stays.
        let b1 = Answer::new();
        let rb1 = make_req(0xC00_000, 1024, 512, VKA_RB_RGBA8, &b1);
        assert!(unsafe { engine.submit(&rb1) });
        assert_eq!(present(engine, mock, F1, VK_SUCCESS, true), 1);
        assert!(mock.lock().live_buf_bytes >= (2 << 20));
        present(engine, mock, F2, VK_SUCCESS, true);
        present(engine, mock, F0, VK_SUCCESS, true);
        present(engine, mock, F1, VK_SUCCESS, true);
        assert!(b1.wait_calls(1));
        assert_eq!(b1.snap().status, VKA_RB_READY);
        assert_eq!(b1.snap().first[7], 0x44);
        assert!(wait_free(&ON));
        assert!(mock.lock().live_buf_bytes <= (1 << 20));

        // 6. Timeout when presents stop; in-flight copy is never timed out.
        let s1 = Answer::new();
        let s2 = Answer::new();
        let s3 = Answer::new();
        let s4 = Answer::new();
        let t1 = make_req(0x900_000, 256, 256, VKA_RB_RGBA8, &s1);
        let t2 = make_req(0xA00_000, 64, 64, VKA_RB_RGBA8, &s2);
        let t3 = make_req(0x900_000, 256, 256, VKA_RB_RGBA8, &s3);
        let t4 = make_req(0xA00_000, 64, 64, VKA_RB_RGBA8, &s4);
        assert!(unsafe { engine.submit(&t1) });
        assert!(unsafe { engine.submit(&t2) });
        assert!(!unsafe { engine.submit(&t3) });
        assert_eq!(s3.calls.load(Ordering::SeqCst), 0);
        mock.lock().now_ns += 1_999_000_000;
        assert!(!unsafe { engine.submit(&t3) });
        assert_eq!(s1.calls.load(Ordering::SeqCst), 0);
        mock.lock().now_ns += 2_000_000;
        assert!(unsafe { engine.submit(&t3) });
        assert_eq!(s1.snap().status, VKA_RB_FAILED);
        assert_eq!(s2.snap().status, VKA_RB_FAILED);
        assert_eq!(s1.snap().thread, Some(me));
        assert_eq!(ON.load(Ordering::SeqCst), 1);
        assert!(unsafe { engine.submit(&t4) });
        let before_barriers = mock.lock().barriers_pre;
        assert_eq!(present(engine, mock, F2, VK_SUCCESS, true), 2);
        assert_eq!(mock.lock().barriers_pre, before_barriers + 1);
        present(engine, mock, F0, VK_SUCCESS, true);
        present(engine, mock, F1, VK_SUCCESS, true);
        present(engine, mock, F2, VK_SUCCESS, true);
        assert!(s3.wait_calls(1) && s4.wait_calls(1));
        assert_eq!(s3.snap().status, VKA_RB_READY);
        assert_eq!(s4.snap().status, VKA_RB_READY);
        assert!(wait_free(&ON));
        {
            let st = mock.lock();
            assert_eq!(st.images[fog].holds, 0);
            assert_eq!(st.images[fog].refs, 1);
            assert_eq!(st.images[bgra].holds, 0);
            assert!(st.buffers.len() <= 2);
            assert!(st.live_buf_bytes <= (2 << 20));
        }

        // In-flight copy keeps its slot and hold past timeout.
        let h1 = Answer::new();
        let h2 = Answer::new();
        let u1 = make_req(0x900_000, 256, 256, VKA_RB_RGBA8, &h1);
        let u2 = make_req(0xA00_000, 64, 64, VKA_RB_RGBA8, &h2);
        assert!(unsafe { engine.submit(&u1) });
        assert_eq!(present(engine, mock, F0, VK_SUCCESS, true), 1);
        assert_eq!(mock.lock().images[fog].holds, 1);
        mock.lock().now_ns += 5_000_000_000;
        assert!(unsafe { engine.submit(&u2) });
        assert_eq!(h1.calls.load(Ordering::SeqCst), 0);
        assert_eq!(mock.lock().images[fog].holds, 1);
        present(engine, mock, F1, VK_SUCCESS, true);
        present(engine, mock, F2, VK_SUCCESS, true);
        present(engine, mock, F0, VK_SUCCESS, true);
        present(engine, mock, F1, VK_SUCCESS, true);
        assert!(h1.wait_calls(1) && h2.wait_calls(1));
        assert_eq!(h1.snap().status, VKA_RB_READY);
        assert_eq!(h2.snap().status, VKA_RB_READY);
        assert!(wait_free(&ON));
        assert_eq!(mock.lock().images[fog].holds, 0);

        let logs = mock.lock().logs.join("\n");
        assert!(logs.contains("first copy"), "{logs}");
        assert!(logs.contains("waited 2000 ms without a present"), "{logs}");
        assert!(logs.contains("rescaled"), "{logs}");
        assert!(logs.contains("ended with -4"), "{logs}");
    }

    #[test]
    fn overflow_over_max_cand_logs_once() {
        static ON: AtomicI32 = AtomicI32::new(0);
        static TRACK: AtomicI32 = AtomicI32::new(0);
        let mock: &'static MockBackend = Box::leak(Box::new(MockBackend::new()));
        let engine: &'static Engine<&'static MockBackend> =
            Box::leak(Box::new(Engine::new(mock, &ON, &TRACK)));
        {
            let mut st = mock.lock();
            st.fence_last = 10;
            st.fence_queued = 20;
            for i in 0..(VKA_RB_MAX_CAND + 5) {
                st.add_image(
                    0x500_000 + (i as u64) * 0x1000,
                    64,
                    64,
                    VK_FORMAT_R8G8B8A8_UNORM,
                    false,
                    1,
                );
            }
        }
        let ans = Answer::new();
        let req = make_req(0, 64, 64, VKA_RB_RGBA8, &ans);
        assert!(unsafe { engine.submit(&req) });
        mock.lock().fence_queued = 20;
        present(engine, mock, 1, VK_SUCCESS, true);
        present(engine, mock, 1, VK_SUCCESS, true);
        assert!(ans.wait_calls(1));
        assert!(wait_free(&ON));
        let logs = mock.lock().logs.join("\n");
        assert!(
            logs.contains("more than 512 live images"),
            "missing overflow log: {logs}"
        );
    }

    #[test]
    fn small_buffer_is_reused_and_log_rate_limited() {
        static ON: AtomicI32 = AtomicI32::new(0);
        static TRACK: AtomicI32 = AtomicI32::new(0);
        let mock: &'static MockBackend = Box::leak(Box::new(MockBackend::new()));
        let engine: &'static Engine<&'static MockBackend> =
            Box::leak(Box::new(Engine::new(mock, &ON, &TRACK)));
        {
            let mut st = mock.lock();
            st.fence_last = 10;
            st.fence_queued = 20;
            st.add_image(0x700_000, 64, 64, VK_FORMAT_R8G8B8A8_UNORM, false, 0x2A);
        }
        for _ in 0..2 {
            let ans = Answer::new();
            let req = make_req(0x700_000, 64, 64, VKA_RB_RGBA8, &ans);
            assert!(unsafe { engine.submit(&req) });
            assert_eq!(present(engine, mock, 1, VK_SUCCESS, true), 1);
            present(engine, mock, 1, VK_SUCCESS, true);
            assert!(ans.wait_calls(1));
            assert!(wait_free(&ON));
        }
        assert_eq!(mock.lock().next_buf_id, 2); // allocated only once

        // Rate-limited diagnostic listing for missing images (at most once per 5 s).
        let miss1 = Answer::new();
        let miss2 = Answer::new();
        let r1 = make_req(0x0DEA_D000, 64, 64, VKA_RB_RGBA8, &miss1);
        let r2 = make_req(0x0DEA_D000, 64, 64, VKA_RB_RGBA8, &miss2);
        assert!(unsafe { engine.submit(&r1) });
        present(engine, mock, 2, VK_SUCCESS, true);
        assert!(unsafe { engine.submit(&r2) });
        present(engine, mock, 3, VK_SUCCESS, true);
        let list_count = mock
            .lock()
            .logs
            .iter()
            .filter(|l| l.starts_with("readback: no image for"))
            .count();
        assert_eq!(list_count, 1);
        mock.lock().now_ns += RB_LIST_INTERVAL_NS;
        let miss3 = Answer::new();
        let r3 = make_req(0x0DEA_D000, 64, 64, VKA_RB_RGBA8, &miss3);
        assert!(unsafe { engine.submit(&r3) });
        present(engine, mock, 4, VK_SUCCESS, true);
        let list_count = mock
            .lock()
            .logs
            .iter()
            .filter(|l| l.starts_with("readback: no image for"))
            .count();
        assert_eq!(list_count, 2);
    }

    #[test]
    fn multiple_flight_slots_wait_on_their_own_fences() {
        static ON: AtomicI32 = AtomicI32::new(0);
        static TRACK: AtomicI32 = AtomicI32::new(0);
        let mock: &'static MockBackend = Box::leak(Box::new(MockBackend::new()));
        let engine: &'static Engine<&'static MockBackend> =
            Box::leak(Box::new(Engine::new(mock, &ON, &TRACK)));
        let (im_a, im_b) = {
            let mut st = mock.lock();
            st.fence_last = 10;
            st.fence_queued = 20;
            let a = st.add_image(0x810_000, 64, 64, VK_FORMAT_R8G8B8A8_UNORM, false, 0xA1);
            let b = st.add_image(0x820_000, 64, 64, VK_FORMAT_R8G8B8A8_UNORM, false, 0xB2);
            (a, b)
        };
        let ans_a = Answer::new();
        let ans_b = Answer::new();
        let req_a = make_req(0x810_000, 64, 64, VKA_RB_RGBA8, &ans_a);
        let req_b = make_req(0x820_000, 64, 64, VKA_RB_RGBA8, &ans_b);
        assert!(unsafe { engine.submit(&req_a) });
        assert_eq!(present(engine, mock, 11, VK_SUCCESS, true), 1);
        assert!(unsafe { engine.submit(&req_b) });
        assert_eq!(present(engine, mock, 12, VK_SUCCESS, true), 1);
        assert_eq!(mock.lock().images[im_a].holds, 1);
        assert_eq!(mock.lock().images[im_b].holds, 1);

        // Completing fence 12 must finish only request B.
        present(engine, mock, 12, VK_SUCCESS, true);
        assert!(ans_b.wait_calls(1));
        assert_eq!(ans_b.snap().first[0], 0xB2);
        assert_eq!(ans_a.calls.load(Ordering::SeqCst), 0);
        assert_eq!(mock.lock().images[im_a].holds, 1);
        assert_eq!(ON.load(Ordering::SeqCst), 1);

        // Completing fence 11 finishes request A and frees both holds.
        present(engine, mock, 11, VK_SUCCESS, true);
        assert!(ans_a.wait_calls(1));
        assert_eq!(ans_a.snap().first[0], 0xA1);
        assert!(wait_free(&ON));
        let st = mock.lock();
        assert_eq!(st.images[im_a].holds, 0);
        assert_eq!(st.images[im_b].holds, 0);
    }

    #[test]
    fn rb_srgb_overrides_stored_srgb_both_directions() {
        let base = ImageInfo {
            handle: null_mut(),
            vk_image: 1,
            serial: 1,
            addr: 0x1000,
            width: 64,
            height: 64,
            vk_format: VK_FORMAT_R8G8B8A8_UNORM,
            stored_srgb: true,
            target: NVN_TEXTURE_TARGET_2D,
            aspect: ASPECT_COLOR,
            levels: 1,
            layers: 1,
            samples: 1,
            depth: 1,
            base: 0,
            has_rs: false,
            has_vpool: false,
            is_video: false,
            has_par: false,
            inited: true,
            cpu_dirty: false,
            linger: false,
            scaled: false,
            pool_gone: false,
            rb_rt: 1,
            rb_redrawn: 0,
            rb_srgb: 1, // linear view overrides stored sRGB
            rb_pok: 0,
            rb_gen: 0,
            rb_fence: 0,
            rb_pgen: 0,
            rb_pfence: 0,
        };
        assert_eq!(base.format_class(), VKA_RB_F_RGBA8);
        let mut srgb_over_lin = base;
        srgb_over_lin.stored_srgb = false;
        srgb_over_lin.rb_srgb = 2; // sRGB view overrides stored linear
        assert_eq!(srgb_over_lin.format_class(), VKA_RB_F_RGBA8_SRGB);

        let mut bgra_lin_over_srgb = base;
        bgra_lin_over_srgb.vk_format = VK_FORMAT_B8G8R8A8_UNORM;
        bgra_lin_over_srgb.stored_srgb = true;
        bgra_lin_over_srgb.rb_srgb = 1;
        assert_eq!(bgra_lin_over_srgb.format_class(), VKA_RB_F_BGRA8);
        let mut bgra_srgb_over_lin = bgra_lin_over_srgb;
        bgra_srgb_over_lin.stored_srgb = false;
        bgra_srgb_over_lin.rb_srgb = 2;
        assert_eq!(bgra_srgb_over_lin.format_class(), VKA_RB_F_BGRA8_SRGB);
    }

    #[test]
    fn plain_2d_rejects_every_non_plain_image_attribute() {
        let valid = ImageInfo {
            handle: null_mut(),
            vk_image: 1,
            serial: 1,
            addr: 0x1000,
            width: 64,
            height: 64,
            vk_format: VK_FORMAT_R8G8B8A8_UNORM,
            stored_srgb: false,
            target: NVN_TEXTURE_TARGET_2D,
            aspect: ASPECT_COLOR,
            levels: 1,
            layers: 1,
            samples: 1,
            depth: 1,
            base: 0,
            has_rs: false,
            has_vpool: false,
            is_video: false,
            has_par: false,
            inited: true,
            cpu_dirty: false,
            linger: false,
            scaled: false,
            pool_gone: false,
            rb_rt: 0,
            rb_redrawn: 0,
            rb_srgb: 0,
            rb_pok: 0,
            rb_gen: 0,
            rb_fence: 0,
            rb_pgen: 0,
            rb_pfence: 0,
        };
        assert!(valid.plain_2d());

        let mut bad = valid;
        bad.has_par = true;
        assert!(!bad.plain_2d());

        bad = valid;
        bad.base = 1;
        assert!(!bad.plain_2d());

        bad = valid;
        bad.layers = 2;
        assert!(!bad.plain_2d());

        bad = valid;
        bad.samples = 4;
        assert!(!bad.plain_2d());

        bad = valid;
        bad.depth = 2;
        assert!(!bad.plain_2d());

        bad = valid;
        bad.has_rs = true;
        assert!(!bad.plain_2d());

        bad = valid;
        bad.has_vpool = true;
        assert!(!bad.plain_2d());

        bad = valid;
        bad.is_video = true;
        assert!(!bad.plain_2d());
    }

    #[test]
    fn timeout_claim_rechecks_atomic_timestamp() {
        let slot = Slot::new();
        let timeout_ns = VKA_RB_TIMEOUT_MS * 1_000_000;
        slot.t_queued.store(1_000, Ordering::Release);
        slot.st.store(RB_QUEUED, Ordering::Release);
        assert!(!Engine::<&'static MockBackend>::try_claim_stale_slot(
            &slot,
            1_000 + timeout_ns - 1,
            timeout_ns
        ));
        assert_eq!(slot.st.load(Ordering::Acquire), RB_QUEUED);
        assert!(Engine::<&'static MockBackend>::try_claim_stale_slot(
            &slot,
            1_000 + timeout_ns,
            timeout_ns
        ));
        assert_eq!(slot.st.load(Ordering::Acquire), RB_CLAIM);
    }
}
