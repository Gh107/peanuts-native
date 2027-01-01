// SPDX-License-Identifier: GPL-3.0-only
//! The pass that has the GPU decide a render condition (`DM_VK_RC_GPU=1`, restart; which conditions: [`super::conditions`]).
//! It was `vka_rcgpu.c`.
//!
//! A buffer has a region of [`MOST`] predicates for each command buffer slot, used again only after that slot's fence. The
//! pass (`selftest/rcpred.comp`, one invocation) reads both counters through their device addresses and writes a predicate,
//! and `vkCmdBeginConditionalRenderingEXT` / `End` go through the encoder, in order with the draws. Without the switch the
//! device is made without `VK_EXT_conditional_rendering`, and nothing here runs.

use super::PnVkbSpirv;
use super::vk::{ConditionInfo, Handle, made};
use crate::memory::vk::{AddressInfo, AllocateFlags, Requirements};
use crate::texture::vk::{
    AllocateInfo, BufferInfo, ComputePipelineInfo, PipelineLayoutInfo, PushRange, ShaderInfo,
    ShaderStage,
};
use std::collections::VecDeque;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::transmute;
use std::ptr::{from_ref, null, null_mut};
use std::sync::atomic::{AtomicPtr, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

/// Predicates of a submission at most (16 KB a slot); a condition past them is decided at record time.
const MOST: u32 = 4096;
/// `VK_BUFFER_USAGE_CONDITIONAL_RENDERING_BIT_EXT`, `_STORAGE_BUFFER_BIT`, `_SHADER_DEVICE_ADDRESS_BIT`.
const USAGE: u32 = 0x200 | 0x20 | 0x2_0000;
/// Tagged `word` encoding for direct occlusion-query predicates (`DM_VK_RC_GPU=1`).
/// The low 30 bits store the query ring slot index so `predicate.rs` scales by the active
/// `queryResultStride` (`4` normally, or `48` on Turnip `oq-copy.patch`).
pub(super) const OQ_WORD_FLAG: u32 = 1 << 31;
pub(super) const OQ_WORD_INV: u32 = 1 << 30;
const OQ_WORD_SLOT_MASK: u32 = 0x3fff_ffff;

/// Encodes a direct occlusion-query predicate slot index and polarity into `PnVkbCondition::word`.
#[inline]
pub(super) const fn oq_word(slot: u32, inv: bool) -> u32 {
    OQ_WORD_FLAG | if inv { OQ_WORD_INV } else { 0 } | (slot & OQ_WORD_SLOT_MASK)
}
/// `VK_BUFFER_USAGE_CONDITIONAL_RENDERING_BIT_EXT | VK_BUFFER_USAGE_TRANSFER_DST_BIT`.
const USAGE_OQ_PRED: u32 = 0x200 | 0x80;
const STAGE_TRANSFER: u32 = 0x1000;
const ACCESS_TRANSFER_WRITE: u32 = 0x1000;
const STAGE_CONDITIONAL: u32 = 0x4_0000;
const ACCESS_CONDITIONAL_READ: u32 = 0x10_0000;
const QUERY_RESULT_WAIT: u32 = 2;
const MEMORY_DEVICE_LOCAL: u32 = 1;
const MEMORY_HOST_VISIBLE_COHERENT: u32 = 0x2 | 0x4;
/// Bounded ring of GPU-predicated occlusion blocks read back for `DM_VK_OQ_AUTO`.
const RCG_RING: usize = 8192;
const SHADER_COMPUTE: u32 = 0x20;
const BIND_COMPUTE: i32 = 1;
const STAGE_COMPUTE: u32 = 0x800;
const STAGE_ALL: u32 = 0x1_0000;
const ACCESS_SHADER_WRITE: u32 = 0x40;
/// `VK_ACCESS_CONDITIONAL_RENDERING_READ_BIT_EXT`, `VK_ACCESS_MEMORY_WRITE_BIT`.
const ACCESS_AFTER: u32 = 0x10_0000 | 0x1_0000;
/// The site of the barriers in `DM_VK_GPUPROF`'s report.
const HERE: &CStr = c"predicate.rs";

/// What the pass needs of the replay (`vka_rcgpu.h`). It is handed over as the library is loaded, so what the device decides
/// is read where the replay keeps it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbPredicateHost {
    pub device: *const *mut c_void,
    /// The device has conditional rendering, and buffer device addresses.
    pub conditional_rendering: *const c_int,
    pub buffer_addresses: *const c_int,
    /// Command buffer slots.
    pub slots: u32,
    /// The pass's shader.
    pub code: PnVkbSpirv,
    pub memory_type: unsafe extern "C" fn(types: u32, want: u32, avoid: u32) -> u32,
    /// A full barrier, and one from stages and accesses to others; `line` of `file` says where.
    pub barrier: unsafe extern "C" fn(cmd: *mut c_void, file: *const c_char, line: c_int),
    pub barrier_stages: unsafe extern "C" fn(
        cmd: *mut c_void,
        src: u32,
        src_access: u32,
        dst: u32,
        dst_access: u32,
        file: *const c_char,
        line: c_int,
    ),
    /// Another pipeline was bound: the draws set all of their state again.
    pub pipeline_changed: unsafe extern "C" fn(),
    /// Has the encoder call `f` with a copy of `arg`, in order; 0 = it is off.
    pub encode: unsafe extern "C" fn(
        f: Option<unsafe extern "C" fn(arg: *const c_void)>,
        arg: *const c_void,
        size: usize,
    ) -> c_int,
    /// The entries of the replay's function table, read at each call: a wrapper may go over one later.
    pub proc_addr: *const c_void,
    pub create_buffer: *const c_void,
    pub destroy_buffer: *const c_void,
    pub buffer_requirements: *const c_void,
    pub allocate_memory: *const c_void,
    pub free_memory: *const c_void,
    pub bind_buffer_memory: *const c_void,
    pub buffer_address: *const c_void,
    pub create_layout: *const c_void,
    pub destroy_layout: *const c_void,
    pub create_shader: *const c_void,
    pub destroy_shader: *const c_void,
    pub create_pipelines: *const c_void,
    pub bind_pipeline: *const c_void,
    pub push_constants: *const c_void,
    pub dispatch: *const c_void,
}

// SAFETY: addresses of the replay's statics and functions, which live as long as the process.
unsafe impl Send for PnVkbPredicateHost {}
// SAFETY: as above.
unsafe impl Sync for PnVkbPredicateHost {}

type Alloc = *const c_void;
type Begin = unsafe extern "C" fn(Handle, *const ConditionInfo);
type End = unsafe extern "C" fn(Handle);
type CopyQuery = unsafe extern "C" fn(Handle, u64, u32, u32, u64, u64, u64, u32);
type MapMem = unsafe extern "C" fn(Handle, u64, u64, u64, u32, *mut *mut c_void) -> i32;

macro_rules! entries {
    ($($name:ident($($arg:ident: $type:ty),*) $(-> $ret:ty)?;)*) => {
        /// The Vulkan functions, each with its contract.
        impl PnVkbPredicateHost {
            $(unsafe fn $name(&self, $($arg: $type),*) $(-> $ret)? {
                // SAFETY: the table's entry holds the function of this type; the rest is the caller's.
                unsafe { (*self.$name.cast::<unsafe extern "C" fn($($type),*) $(-> $ret)?>())($($arg),*) }
            })*
        }
    };
}

entries! {
    proc_addr(d: Handle, name: *const c_char) -> *const c_void;
    create_buffer(d: Handle, i: *const BufferInfo, a: Alloc, out: *mut u64) -> i32;
    destroy_buffer(d: Handle, buffer: u64, a: Alloc);
    buffer_requirements(d: Handle, buffer: u64, out: *mut Requirements);
    allocate_memory(d: Handle, i: *const AllocateInfo, a: Alloc, out: *mut u64) -> i32;
    free_memory(d: Handle, memory: u64, a: Alloc);
    bind_buffer_memory(d: Handle, buffer: u64, memory: u64, at: u64) -> i32;
    buffer_address(d: Handle, i: *const AddressInfo) -> u64;
    create_layout(d: Handle, i: *const PipelineLayoutInfo, a: Alloc, out: *mut u64) -> i32;
    destroy_layout(d: Handle, layout: u64, a: Alloc);
    create_shader(d: Handle, i: *const ShaderInfo, a: Alloc, out: *mut u64) -> i32;
    destroy_shader(d: Handle, shader: u64, a: Alloc);
    create_pipelines(d: Handle, cache: u64, n: u32, i: *const ComputePipelineInfo, a: Alloc, out: *mut u64) -> i32;
    bind_pipeline(cmd: Handle, point: i32, pipeline: u64);
    push_constants(cmd: Handle, layout: u64, stages: u32, at: u32, bytes: u32, from: *const c_void);
    dispatch(cmd: Handle, x: u32, y: u32, z: u32);
}

static HOST: OnceLock<PnVkbPredicateHost> = OnceLock::new();
/// Set at the first [`vka_rcg_ready`]: None = the GPU cannot decide.
static PASS: OnceLock<Option<Pass>> = OnceLock::new();
/// Direct 32-bit query-result predicate buffer for in-flight occlusion queries.
static OQ_PRED: OnceLock<Option<OqPredBuf>> = OnceLock::new();

struct OqPredBuf {
    buffer: u64,
    _memory: u64,
    stride: u32,
    ring_len: u32,
    map: AtomicPtr<u32>,
    copy: CopyQuery,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct RcgEntry {
    pub sub: u64,
    pub q: u64,
    pub draws: u32,
    pub inv: bool,
}

/// Bounded readback ring tracking GPU-predicated occlusion-query blocks for `DM_VK_OQ_AUTO`.
#[derive(Default)]
pub(super) struct RcgRing {
    entries: Vec<RcgEntry>,
    head: u64,
    tail: u64,
    pub gread: u64,
    pub gunread: u64,
    pub gskip: u64,
    pub gskipd: u64,
}

impl RcgRing {
    pub(super) fn push(&mut self, sub: u64, q: u64, draws: u32, inv: bool) {
        if self.entries.is_empty() {
            self.entries.resize(RCG_RING, RcgEntry::default());
        }
        if self.head > self.tail {
            let last_idx = ((self.head - 1) as usize) % RCG_RING;
            let last = &mut self.entries[last_idx];
            if last.sub == sub && last.q == q && last.inv == inv {
                last.draws = last.draws.saturating_add(draws);
                return;
            }
        }
        if self.head - self.tail >= RCG_RING as u64 {
            self.tail += 1;
        }
        let idx = (self.head as usize) % RCG_RING;
        self.entries[idx] = RcgEntry { sub, q, draws, inv };
        self.head += 1;
    }

    pub(super) fn resolve_with(
        &mut self,
        done_sub: u64,
        lo: u64,
        gpu_copied: u64,
        oq_head: u64,
        ring_len: u32,
        mut read_slot: impl FnMut(u64) -> Option<u32>,
    ) {
        while self.tail < self.head {
            let idx = (self.tail as usize) % RCG_RING;
            let ent = self.entries[idx];
            if ent.sub > done_sub {
                break;
            }
            if ent.q < lo || oq_head > ent.q.saturating_add(u64::from(ring_len)) {
                self.gunread = self.gunread.saturating_add(1);
                self.tail += 1;
                continue;
            }
            // Wait until the submission that issued vkCmdCopyQueryPoolResults for `ent.q` finishes.
            if ent.q >= gpu_copied {
                break;
            }
            if let Some(v) = read_slot(ent.q) {
                self.gread = self.gread.saturating_add(1);
                if if ent.inv { v != 0 } else { v == 0 } {
                    self.gskip = self.gskip.saturating_add(1);
                    self.gskipd = self.gskipd.saturating_add(u64::from(ent.draws));
                }
            } else {
                self.gunread = self.gunread.saturating_add(1);
            }
            self.tail += 1;
        }
    }
}

/// Tracks `(copy_submission, q_end)` pairs so CPU readback never observes `OqPredBuf` slots
/// before the GPU finishes the submission carrying `vkCmdCopyQueryPoolResults`.
#[derive(Default)]
struct OqCopyTracker {
    pending: VecDeque<(u64, u64)>,
    done_q: u64,
}

impl OqCopyTracker {
    fn record(&mut self, copy_sub: u64, q_end: u64) {
        if copy_sub == u64::MAX || q_end <= self.done_q {
            return;
        }
        if let Some(last) = self.pending.back_mut()
            && last.0 == copy_sub
        {
            last.1 = last.1.max(q_end);
            return;
        }
        if self.pending.len() >= RCG_RING {
            self.pending.pop_front();
        }
        self.pending.push_back((copy_sub, q_end));
    }

    fn advance(&mut self, done_sub: u64) -> u64 {
        while let Some(&(sub, q_end)) = self.pending.front() {
            if sub > done_sub {
                break;
            }
            self.pending.pop_front();
            self.done_q = self.done_q.max(q_end);
        }
        self.done_q
    }
}

static OQ_COPY_TRACKER: Mutex<OqCopyTracker> = Mutex::new(OqCopyTracker {
    pending: VecDeque::new(),
    done_q: 0,
});

/// Records that `copy_sub` queued `vkCmdCopyQueryPoolResults` covering queries up to `q_end`.
pub(super) fn note_oq_copy_sub(copy_sub: u64, q_end: u64) {
    let mut tracker = OQ_COPY_TRACKER
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    tracker.record(copy_sub, q_end);
}

fn advance_copy_done_q(done_sub: u64) -> u64 {
    let mut tracker = OQ_COPY_TRACKER
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    tracker.advance(done_sub)
}

fn choose_oq_pred_mem_type(
    want_host_vis: bool,
    types: u32,
    pick: impl Fn(u32, u32, u32) -> u32,
) -> (u32, bool) {
    if want_host_vis {
        let host_vis = pick(types, MEMORY_HOST_VISIBLE_COHERENT, 0);
        if host_vis != u32::MAX {
            return (host_vis, true);
        }
    }
    let dev_local = pick(types, MEMORY_DEVICE_LOCAL, 0);
    if dev_local != u32::MAX {
        return (dev_local, false);
    }
    (pick(types, 0, 0), false)
}

static RCG_RING_STATE: Mutex<RcgRing> = Mutex::new(RcgRing {
    entries: Vec::new(),
    head: 0,
    tail: 0,
    gread: 0,
    gunread: 0,
    gskip: 0,
    gskipd: 0,
});

/// Records a draw executed under a direct GPU occlusion-query predicate.
pub(super) fn rcg_ring_record(sub: u64, q_seq: u64, draws: u32, inv: bool) {
    let mut ring = RCG_RING_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    ring.push(sub, q_seq, draws, inv);
}

/// Resolves completed `RcgRing` entries against the mapped predicate buffer (if host-visible)
/// and returns cumulative `(blocks_read, draws_skipped)`.
pub(super) fn rcg_ring_resolve_and_stats(
    done_sub: u64,
    lo: u64,
    copied: u64,
    oq_head: u64,
    ring_len: u32,
) -> (u64, u64) {
    let mut ring = RCG_RING_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let oq = OQ_PRED.get().and_then(Option::as_ref);
    let map_ptr = oq.map_or(null_mut(), |b| b.map.load(Relaxed));
    let stride_words = oq.map_or(1usize, |b| (b.stride / 4) as usize);
    let buf_slots = oq.map_or(ring_len, |b| b.ring_len);
    let gpu_copied = copied.min(advance_copy_done_q(done_sub));
    ring.resolve_with(done_sub, lo, gpu_copied, oq_head, buf_slots, |q_seq| {
        if map_ptr.is_null() || buf_slots == 0 {
            return None;
        }
        let slot = (q_seq % u64::from(buf_slots)) as usize;
        // SAFETY: `ent.sub <= done_sub` guarantees the GPU copy for this slot finished and
        // `slot_ok` guarantees the ring has not reused this slot; `map_ptr` covers
        // `buf_slots * stride_words` `u32` elements for the process lifetime.
        Some(unsafe { map_ptr.add(slot * stride_words).read_volatile() })
    });
    (ring.gread, ring.gskipd)
}

impl OqPredBuf {
    fn new(h: &'static PnVkbPredicateHost, ring_len: u32, stride: u32) -> Result<Self, String> {
        let stride = if stride >= 4 && stride % 4 == 0 && stride <= 256 {
            stride
        } else {
            4
        };
        // SAFETY: the replay's own device handle, set before any flush runs.
        let d = unsafe { *h.device };
        if d.is_null() || ring_len == 0 {
            return Err("no device for occlusion query predicate buffer".into());
        }
        // SAFETY: device proc lookup for `vkCmdCopyQueryPoolResults`.
        let copy = unsafe {
            let p = h.proc_addr(d, c"vkCmdCopyQueryPoolResults".as_ptr());
            transmute::<*const c_void, Option<CopyQuery>>(p)
        }
        .ok_or_else(|| "no vkCmdCopyQueryPoolResults".to_string())?;
        let info = BufferInfo {
            size: u64::from(ring_len) * u64::from(stride),
            usage: USAGE_OQ_PRED,
            ..Default::default()
        };
        let mut memory = 0;
        let mut map_ptr: *mut u32 = null_mut();
        // SAFETY: complete create/allocate/bind calls on the replay device.
        let buffer = unsafe {
            made(|out| h.create_buffer(d, &info, null(), out))
                .map_err(|r| format!("no OQ predicate buffer ({r})"))?
        };
        // SAFETY: complete allocate/bind calls on the replay device.
        let res = unsafe {
            let mut needs = Requirements::default();
            h.buffer_requirements(d, buffer, &mut needs);
            let want_host_vis = rt_config::oq_auto_env() != 0;
            let (memory_type, mapped) =
                choose_oq_pred_mem_type(want_host_vis, needs.types, |t, w, a| {
                    (h.memory_type)(t, w, a)
                });
            if memory_type == u32::MAX {
                Err("no OQ predicate memory type".to_string())
            } else {
                let alloc = AllocateInfo {
                    size: needs.size,
                    memory_type,
                    ..Default::default()
                };
                match made(|out| h.allocate_memory(d, &alloc, null(), out)) {
                    Ok(m) => {
                        memory = m;
                        let r = h.bind_buffer_memory(d, buffer, memory, 0);
                        if r == 0 {
                            if mapped {
                                let mp = h.proc_addr(d, c"vkMapMemory".as_ptr());
                                if let Some(map_fn) = transmute::<*const c_void, Option<MapMem>>(mp)
                                {
                                    let mut raw = null_mut();
                                    if map_fn(d, memory, 0, needs.size, 0, &mut raw) == 0 {
                                        map_ptr = raw.cast::<u32>();
                                    }
                                }
                            }
                            Ok(())
                        } else {
                            Err(format!("OQ predicate bind failed ({r})"))
                        }
                    }
                    Err(r) => Err(format!("no OQ predicate memory ({r})")),
                }
            }
        };
        if let Err(why) = res {
            // SAFETY: objects created here and never submitted.
            unsafe {
                if buffer != 0 {
                    h.destroy_buffer(d, buffer, null());
                }
                if memory != 0 {
                    h.free_memory(d, memory, null());
                }
            }
            return Err(why);
        }
        Ok(Self {
            buffer,
            _memory: memory,
            stride,
            ring_len,
            map: AtomicPtr::new(map_ptr),
            copy,
        })
    }
}

/// Ensures the direct occlusion-query predicate buffer is initialized with the active
/// `queryResultStride` (`4` normally, or the driver's advertised stride when `tu_oq_wfi2` is on).
pub(super) fn oq_pred_ready(ring_len: u32, tu_oq_wfi2: bool) -> bool {
    let Some(p) = pass() else {
        return false;
    };
    let stride = if tu_oq_wfi2 {
        crate::custom_driver::query_result_stride()
    } else {
        4
    };
    OQ_PRED
        .get_or_init(|| match OqPredBuf::new(p.host, ring_len, stride) {
            Ok(buf) => {
                if let Some(replay) = super::host() {
                    replay.log(format!(
                        "render conditions on the GPU: direct occlusion-query predicate buffer ready ({ring_len} slots, stride {} bytes)",
                        buf.stride
                    ));
                }
                Some(buf)
            }
            Err(why) => {
                if let Some(replay) = super::host() {
                    replay.red(format!("render conditions on the GPU: {why}"));
                }
                None
            }
        })
        .is_some()
}

/// Returns the active predicate buffer stride in bytes (`4` before initialization).
#[cfg(test)]
pub(super) fn oq_pred_stride() -> u32 {
    OQ_PRED
        .get()
        .and_then(Option::as_ref)
        .map_or(4, |b| b.stride)
}

#[repr(C)]
struct CopyCmd {
    cmd: Handle,
    pool: u64,
    first: u32,
    count: u32,
}

/// # Safety
///
/// `c` points to a [`CopyCmd`].
unsafe extern "C" fn record_copy(c: *const c_void) {
    // SAFETY: as documented.
    let c = unsafe { &*c.cast::<CopyCmd>() };
    let Some(oq) = OQ_PRED.get().and_then(Option::as_ref) else {
        return;
    };
    let stride = u64::from(oq.stride);
    // SAFETY: valid device pool, OQ predicate buffer, and command buffer being recorded outside a pass.
    unsafe {
        (oq.copy)(
            c.cmd,
            c.pool,
            c.first,
            c.count,
            oq.buffer,
            u64::from(c.first) * stride,
            stride,
            QUERY_RESULT_WAIT,
        );
    }
}

/// Coalesces adjacent `(first, count)` query runs into single contiguous blocks for batched
/// `vkCmdCopyQueryPoolResults` when `TU_OQ_WFI=2` is active.
pub(super) fn coalesce_runs(runs: impl Iterator<Item = (u32, u32)>) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for (first, count) in runs {
        if count == 0 {
            continue;
        }
        if let Some(last) = out.last_mut()
            && last.0.checked_add(last.1) == Some(first)
        {
            last.1 = last.1.saturating_add(count);
        } else {
            out.push((first, count));
        }
    }
    out
}

/// Copies ended occlusion queries into the direct predicate buffer in order with the encoder.
/// When `batch` is true (`TU_OQ_WFI=2`), adjacent runs are merged into single-block 32-bit
/// `vkCmdCopyQueryPoolResults` calls with exact stride 4 and `VK_QUERY_RESULT_WAIT_BIT`.
pub(super) fn copy_oq_queries(
    cmd: Handle,
    pool: u64,
    runs: impl Iterator<Item = (u32, u32)>,
    batch: bool,
) -> bool {
    let (Some(p), Some(_oq)) = (pass(), OQ_PRED.get().and_then(Option::as_ref)) else {
        return false;
    };
    if cmd.is_null() || pool == 0 {
        return false;
    }
    let blocks: Vec<(u32, u32)> = if batch {
        coalesce_runs(runs)
    } else {
        runs.filter(|&(_, n)| n != 0).collect()
    };
    if blocks.is_empty() {
        return false;
    }
    // SAFETY: command buffer is being recorded outside a pass.
    unsafe {
        (p.host.barrier_stages)(
            cmd,
            STAGE_CONDITIONAL,
            ACCESS_CONDITIONAL_READ,
            STAGE_TRANSFER,
            ACCESS_TRANSFER_WRITE,
            HERE.as_ptr(),
            line!() as c_int,
        );
    }
    for (first, count) in blocks {
        let c = CopyCmd {
            cmd,
            pool,
            first,
            count,
        };
        let arg = from_ref(&c).cast();
        // SAFETY: the encoder copies `CopyCmd` by value.
        unsafe {
            if (p.host.encode)(Some(record_copy), arg, size_of::<CopyCmd>()) == 0 {
                record_copy(arg);
            }
        }
    }
    // SAFETY: command buffer is being recorded outside a pass.
    unsafe {
        (p.host.barrier_stages)(
            cmd,
            STAGE_TRANSFER,
            ACCESS_TRANSFER_WRITE,
            STAGE_CONDITIONAL,
            ACCESS_CONDITIONAL_READ,
            HERE.as_ptr(),
            line!() as c_int,
        );
    }
    true
}

/// Hands over what the pass needs of the replay. The first call counts.
///
/// # Safety
///
/// `h` points to it; what it names lives as long as the process, and the entries are the Vulkan functions they are named after.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_predicate_host(h: *const PnVkbPredicateHost) {
    // SAFETY: as documented.
    if let Some(h) = unsafe { h.as_ref() } {
        let _ = HOST.set(*h);
    }
}

struct Pass {
    host: &'static PnVkbPredicateHost,
    begin: Begin,
    end: End,
    buffer: u64,
    memory: u64,
    address: u64,
    layout: u64,
    pipeline: u64,
}

impl Pass {
    /// The predicate buffer and the pipeline, or what is missing, with nothing left behind.
    fn new(h: &'static PnVkbPredicateHost) -> Result<Self, String> {
        // SAFETY: the replay's own, set with the device.
        let (d, conditional, addresses) = unsafe {
            (
                *h.device,
                *h.conditional_rendering != 0,
                *h.buffer_addresses != 0,
            )
        };
        if !conditional {
            return Err(" (DM_VK_RC_GPU=1): the device has no VK_EXT_conditional_rendering (or its conditionalRendering feature); decided at record time".into());
        }
        if !addresses {
            return Err(" (DM_VK_RC_GPU=1): the device has no buffer device address; decided at record time".into());
        }
        // SAFETY: the device's functions by their names, null = it has none.
        let (begin, end) = unsafe {
            let begin = h.proc_addr(d, c"vkCmdBeginConditionalRenderingEXT".as_ptr());
            let end = h.proc_addr(d, c"vkCmdEndConditionalRenderingEXT".as_ptr());
            (
                transmute::<*const c_void, Option<Begin>>(begin),
                transmute::<*const c_void, Option<End>>(end),
            )
        };
        let (Some(begin), Some(end)) = (begin, end) else {
            return Err(": no vkCmdBeginConditionalRenderingEXT; decided at record time".into());
        };
        let mut p = Self {
            host: h,
            begin,
            end,
            buffer: 0,
            memory: 0,
            address: 0,
            layout: 0,
            pipeline: 0,
        };
        match p.fill(d) {
            Ok(()) => Ok(p),
            Err(why) => {
                p.free(d);
                Err(why)
            }
        }
    }

    fn fill(&mut self, d: Handle) -> Result<(), String> {
        let h = self.host;
        let buffer = BufferInfo {
            size: u64::from(h.slots) * u64::from(MOST) * 4,
            usage: USAGE,
            ..Default::default()
        };
        // SAFETY: the device's functions, complete descriptions that outlive each call, and objects made here.
        unsafe {
            self.buffer = made(|out| h.create_buffer(d, &buffer, null(), out))
                .map_err(|_| ": no predicate buffer")?;
            let mut needs = Requirements::default();
            h.buffer_requirements(d, self.buffer, &mut needs);
            let mut memory_type = (h.memory_type)(needs.types, MEMORY_DEVICE_LOCAL, 0);
            if memory_type == u32::MAX {
                memory_type = (h.memory_type)(needs.types, 0, 0);
            }
            let addresses = AllocateFlags::addresses();
            let memory = AllocateInfo {
                next: from_ref(&addresses).cast(),
                size: needs.size,
                memory_type,
                ..Default::default()
            };
            if memory_type != u32::MAX {
                self.memory =
                    made(|out| h.allocate_memory(d, &memory, null(), out)).unwrap_or_default();
            }
            if self.memory == 0 || h.bind_buffer_memory(d, self.buffer, self.memory, 0) != 0 {
                return Err(": no predicate memory".into());
            }
            self.address = h.buffer_address(d, &AddressInfo::new(self.buffer));
            let constants = PushRange {
                stages: SHADER_COMPUTE,
                offset: 0,
                size: size_of::<Constants>() as u32,
            };
            let layout = PipelineLayoutInfo {
                ranges: 1,
                push: &constants,
                ..Default::default()
            };
            if self.address != 0 {
                self.layout =
                    made(|out| h.create_layout(d, &layout, null(), out)).unwrap_or_default();
            }
            if self.layout == 0 {
                return Err(": no predicate pass".into());
            }
            let shader = ShaderInfo {
                size: h.code.bytes,
                code: h.code.words,
                ..Default::default()
            };
            let module = made(|out| h.create_shader(d, &shader, null(), out))
                .map_err(|_| ": no predicate pass")?;
            let pipeline = ComputePipelineInfo {
                stage: ShaderStage {
                    stage: SHADER_COMPUTE,
                    module,
                    name: c"main".as_ptr(),
                    ..Default::default()
                },
                layout: self.layout,
                ..Default::default()
            };
            let made = made(|out| h.create_pipelines(d, 0, 1, &pipeline, null(), out));
            h.destroy_shader(d, module, null());
            self.pipeline = made.map_err(|r| format!(": predicate pipeline {r}"))?;
        }
        Ok(())
    }

    /// What a failed [`Self::fill`] made. The pipeline is the last of it.
    fn free(&self, d: Handle) {
        let h = self.host;
        // SAFETY: objects of the device that nothing uses.
        unsafe {
            if self.layout != 0 {
                h.destroy_layout(d, self.layout, null());
            }
            if self.buffer != 0 {
                h.destroy_buffer(d, self.buffer, null());
            }
            if self.memory != 0 {
                h.free_memory(d, self.memory, null());
            }
        }
    }
}

/// The push constants of `selftest/rcpred.comp`: the counters' addresses and known values, the predicate's address, and the
/// flags (`PN_VKB_PREDICATE_*`) as two words.
type Constants = [u64; 6];

fn pass() -> Option<&'static Pass> {
    PASS.get()?.as_ref()
}

/// Whether the GPU can decide. The first call makes the pass; only called with `DM_VK_RC_GPU=1` ([`super::conditions`]).
#[unsafe(no_mangle)]
pub extern "C" fn vka_rcg_ready() -> c_int {
    let pass = PASS.get_or_init(|| {
        let replay = super::host()?;
        let Some(h) = HOST.get() else {
            replay.red("render conditions on the GPU: vka_rcgpu.h handed nothing over".into());
            return None;
        };
        match Pass::new(h) {
            Ok(pass) => {
                replay.log("render conditions: the GPU decides those on counters no report of the replay writes (DM_VK_RC_GPU=1: VK_EXT_conditional_rendering, a predicate pass at each such condition)".into());
                Some(pass)
            }
            Err(why) => {
                replay.red(format!("render conditions on the GPU{why}"));
                None
            }
        }
    });
    pass.is_some().into()
}

/// Records the pass for predicate `index` of `slot`, at the condition's place in `cmd`: the GPU's work before it has written
/// memory, and conditional rendering after it can read the word at `word`. 0 = not recorded.
///
/// # Safety
///
/// `cmd` is null or being recorded, outside a pass; `word` is writable; on the replay thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rcg_pred(
    cmd: *mut c_void,
    slot: u32,
    index: u32,
    flags: u32,
    a: u64,
    b: u64,
    known_a: u64,
    known_b: u64,
    word: *mut u32,
) -> c_int {
    let Some(p) = pass().filter(|p| !cmd.is_null() && slot < p.host.slots && index < MOST) else {
        return 0;
    };
    let (h, at) = (p.host, (slot * MOST + index) * 4);
    let to = p.address + u64::from(at);
    let constants: Constants = [a, b, known_a, known_b, to, flags.into()];
    // SAFETY: as documented; the pass's own objects.
    unsafe {
        *word = at;
        // earlier writes (copies, inline updates, fills, shader stores, earlier submissions) before the read
        (h.barrier)(cmd, HERE.as_ptr(), line!() as c_int);
        h.bind_pipeline(cmd, BIND_COMPUTE, p.pipeline);
        let bytes = size_of_val(&constants) as u32;
        let from = constants.as_ptr().cast();
        h.push_constants(cmd, p.layout, SHADER_COMPUTE, 0, bytes, from);
        h.dispatch(cmd, 1, 1, 1);
        // (another layout's push constants: the draws' cached bindings are pushed again)
        (h.pipeline_changed)();
        // The predicate to conditional rendering, and every later command after the pass's reads: the block's inline updates,
        // copies and fills (`copies.rs`: no barrier of their own) and shader stores may write the counters right after it
        (h.barrier_stages)(
            cmd,
            STAGE_COMPUTE,
            ACCESS_SHADER_WRITE,
            STAGE_ALL,
            ACCESS_AFTER,
            HERE.as_ptr(),
            line!() as c_int,
        );
    }
    1
}

/// How many predicates a submission may have.
#[unsafe(no_mangle)]
pub extern "C" fn vka_rcg_per() -> u32 {
    MOST
}

/// What [`vka_rcg_cmd`] hands to the encoder.
#[repr(C)]
struct Command {
    cmd: Handle,
    word: u64,
    end: c_int,
}

/// # Safety
///
/// `c` points to a [`Command`].
unsafe extern "C" fn record(c: *const c_void) {
    // SAFETY: as documented.
    let c = unsafe { &*c.cast::<Command>() };
    let Some(p) = pass() else {
        return;
    };
    // SAFETY: the device's functions, on a command buffer being recorded.
    unsafe {
        if c.end != 0 {
            (p.end)(c.cmd);
        } else if (c.word as u32) & OQ_WORD_FLAG != 0 {
            let Some(oq) = OQ_PRED.get().and_then(Option::as_ref) else {
                return;
            };
            let slot = c.word & u64::from(OQ_WORD_SLOT_MASK);
            (p.begin)(
                c.cmd,
                &ConditionInfo {
                    buffer: oq.buffer,
                    offset: slot * u64::from(oq.stride),
                    flags: u32::from((c.word as u32) & OQ_WORD_INV != 0),
                    ..Default::default()
                },
            );
        } else {
            (p.begin)(
                c.cmd,
                &ConditionInfo {
                    buffer: p.buffer,
                    offset: c.word,
                    ..Default::default()
                },
            );
        }
    }
}

/// Begins conditional rendering by the predicate at `word`, or ends it, in order with the encoder's calls.
///
/// # Safety
///
/// `cmd` is being recorded; on the replay thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_rcg_cmd(cmd: *mut c_void, word: u32, end: c_int) {
    let Some(p) = pass() else {
        return;
    };
    let c = Command {
        cmd,
        word: word.into(),
        end,
    };
    let arg = from_ref(&c).cast();
    // SAFETY: the encoder copies the command.
    unsafe {
        if (p.host.encode)(Some(record), arg, size_of::<Command>()) == 0 {
            record(arg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesce_runs_merges_adjacent_and_splits_wraparound() {
        let merged = coalesce_runs([(4, 2), (6, 3), (9, 1)].into_iter());
        assert_eq!(merged, vec![(4, 6)]);

        let wrapped = coalesce_runs([(16380, 4), (0, 5), (5, 2)].into_iter());
        assert_eq!(wrapped, vec![(16380, 4), (0, 7)]);

        let filtered = coalesce_runs([(2, 0), (2, 3), (10, 0), (5, 4)].into_iter());
        assert_eq!(filtered, vec![(2, 7)]);
    }

    #[test]
    fn rcg_ring_coalesces_resolves_polarity_and_handles_overwritten_slots() {
        let mut ring = RcgRing::default();
        ring.push(4, 1, 2, false); // evicted before lo=2
        ring.push(5, 10, 2, false);
        ring.push(5, 10, 3, false); // coalesces to 5 draws
        ring.push(6, 11, 4, true); // inverted: non-zero means skipped
        ring.push(7, 12, 1, false); // not done yet

        // Draw 5 and 6 finished, but GPU copy has only retired up to query 10.
        ring.resolve_with(6, 2, 11, 20, 16, |q| match q {
            10 => Some(0), // non-inverted 0 => skipped (5 draws)
            11 => Some(7), // copy not completed on GPU yet -> must not be read
            _ => None,
        });
        assert_eq!(ring.gread, 1);
        assert_eq!(ring.gunread, 1);
        assert_eq!(ring.gskip, 1);
        assert_eq!(ring.gskipd, 5);
        assert_eq!(ring.head - ring.tail, 2);

        // Once GPU copy retires through query 12, draw 6 resolves while draw 7 still waits.
        ring.resolve_with(6, 2, 12, 20, 16, |q| match q {
            11 => Some(7), // inverted non-zero => skipped (4 draws)
            _ => None,
        });
        assert_eq!(ring.gread, 2);
        assert_eq!(ring.gunread, 1);
        assert_eq!(ring.gskip, 2);
        assert_eq!(ring.gskipd, 9);
        assert_eq!(ring.head - ring.tail, 1);
        assert_eq!(oq_pred_stride(), 4);
    }

    #[test]
    fn oq_copy_tracker_gates_readback_on_copy_submission_completion() {
        let mut tracker = OqCopyTracker::default();
        tracker.record(10, 64);
        tracker.record(10, 80);
        tracker.record(12, 96);
        assert_eq!(tracker.advance(9), 0);
        assert_eq!(tracker.advance(10), 80);
        assert_eq!(tracker.advance(11), 80);
        assert_eq!(tracker.advance(12), 96);
        assert_eq!(tracker.advance(15), 96);
    }

    #[test]
    fn oq_pred_memory_prefers_device_local_unless_auto_enabled() {
        let pick = |_types: u32, want: u32, _avoid: u32| match want {
            MEMORY_DEVICE_LOCAL => 1,
            MEMORY_HOST_VISIBLE_COHERENT => 2,
            _ => 3,
        };
        assert_eq!(choose_oq_pred_mem_type(false, 0b1111, pick), (1, false));
        assert_eq!(choose_oq_pred_mem_type(true, 0b1111, pick), (2, true));
        let no_host = |_types: u32, want: u32, _avoid: u32| match want {
            MEMORY_DEVICE_LOCAL => 1,
            _ => u32::MAX,
        };
        assert_eq!(choose_oq_pred_mem_type(true, 0b10, no_host), (1, false));
    }
}
