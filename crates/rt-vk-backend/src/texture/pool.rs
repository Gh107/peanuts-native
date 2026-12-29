// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The game's texture and sampler pools as descriptor tables, and the IDs shaders read through them (`rt_texture::pool`).
//!
//! The tables are one set that is updated after it is bound (set 1): binding 0 the sampled images, 1 the samplers, 2 the
//! storage images. The bitmap the shaders report into has a set of its own (set 2), bound with the pool's in one call: in
//! the pool's set, after its 2^20 sampled images, 2^12 samplers and 2^16 storage images, Qualcomm's driver never wrote it
//! (0x8034a02c: no bit in 3,602 readbacks; the probe `pfbbisect`: not written beside 2^20 sampled images, written beside
//! 2^19 or fewer, and written in another set), while Turnip did.
//!
//! Every module made carries the code that sets a read ID's bit (`rt_pso` `pool_fb`). A submission with a draw or a
//! dispatch that reads the pool ends with the bitmap's first bytes copied to the host and the bitmap cleared
//! ([`pn_vkb_pool_reads_commit`]); a later submission takes what has arrived ([`pn_vkb_pool_reads_take`]).
//!
//! `DM_VK_POOL_FB` (restart): 1 (default) on, 0 off: the pool's reads name only images made otherwise, as in 0.2.2 to 0.2.7.
//! It needs `fragmentStoresAndAtomics` and room for one more storage buffer that is updated after it is bound; a module of
//! the vertex pipeline also `vertexPipelineStoresAndAtomics`, else it reports nothing. The idea and the bitmap's layout are
//! after Anka Native's texture-use feedback by EddizEge (MIT, its notice is in `app/NOTICE.md`), which needs a library built
//! with it; here no library changes.

use super::lifetime::{cache, lock_free_pressed};
use super::registry::pn_vkb_reg_get;
use super::vk::*;
use super::{PnVkbTexDevice, Tex, lock, tex};
use crate::diag::PnVkbRes;
use rt_ir::objects::{PnNvnTexDesc, PnNvnTextureView};
use rt_pso::{PN_PSO_PFB_EARLY, PN_PSO_PFB_VTX_STORES};
use rt_texture::image::PnTexImg;
use rt_texture::pool::{
    Again, READS_BYTES, READS_RING, Reads, Rest, Slots, table_sizes, vertex_reports,
};
use rt_texture::views::pn_tex_pool_placeholder_dim;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::{c_int, c_void};
use std::ptr::{from_ref, null};
use std::slice::from_raw_parts;
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};
use std::sync::{Mutex, OnceLock};

/// The bindings one stage has of the direct set (`DMSH_VK_STAGE_BINDINGS`), and those of the five graphics stages.
pub const PN_VKB_STAGE_BINDINGS: u32 = 64;
const DIRECT_BINDINGS: u32 = 5 * PN_VKB_STAGE_BINDINGS;
/// The set of the pool reads' bitmap in every pipeline layout, and its binding there.
pub const PN_VKB_POOL_READS_SET: u32 = 2;
pub const PN_VKB_POOL_READS_BINDING: u32 = 0;

/// Memory the CPU writes and the GPU reads and writes, kept as long as the process.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbKeptMemory {
    pub buffer: u64,
    pub offset: u64,
    pub ptr: *mut u8,
}

/// The pool's set.
struct Tables {
    /// Sampled images, samplers, storage images.
    slots: [u32; 3],
    layout: u64,
    /// 0: it could not be made.
    set: u64,
}

/// The pool reads' bitmap, its set, and the ring its copies wait in.
struct Bitmap {
    bits: PnVkbKeptMemory,
    ring: PnVkbKeptMemory,
    layout: u64,
    set: u64,
}

// SAFETY: the mapped memory is read by one thread at a time, under `READS`.
unsafe impl Send for Bitmap {}
// SAFETY: as above.
unsafe impl Sync for Bitmap {}

static TABLES: OnceLock<Tables> = OnceLock::new();
/// None: the reads are not reported.
static BITMAP: OnceLock<Option<Bitmap>> = OnceLock::new();
static READS: Mutex<Reads> = Mutex::new(Reads::new());
/// In-flight bitmap copies placed in `READS` and not yet freed.
static READS_INFLIGHT: AtomicU32 = AtomicU32::new(0);
/// The submission being recorded reads the pool.
static READING: AtomicBool = AtomicBool::new(false);
/// The places of [`READS`] that hold what a tail read of which the replay said that it does not read the pool.
static UNMARKED: [AtomicBool; READS_RING] = [const { AtomicBool::new(false) }; READS_RING];
/// The slots of the sampled images and of the storage images.
static SLOTS: [Mutex<Slots>; 2] = [const { Mutex::new(Slots::new()) }; 2];
/// Fast-path flags for lost and aside slots in each table.
static LOST_NONEMPTY: [AtomicBool; 2] = [const { AtomicBool::new(false) }; 2];
static STILL_LOST: [AtomicBool; 2] = [const { AtomicBool::new(false) }; 2];
/// The texture IDs registered anew, and those whose slots are to be written again.
static AGAIN: Mutex<Again> = Mutex::new(Again::new());
static AGAIN_NONEMPTY: AtomicBool = AtomicBool::new(false);

fn again_add(again: &mut Again, id: u32) {
    again.add(id);
    AGAIN_NONEMPTY.store(true, Release);
}

fn again_take() -> Option<u32> {
    if !AGAIN_NONEMPTY.load(Acquire) {
        return None;
    }
    let next = lock(&AGAIN).take();
    if next.is_none() {
        AGAIN_NONEMPTY.store(false, Release);
    }
    next
}

/// An image that has another `VkImage`, which the GPU has yet to fill: the slots that name it keep the one before.
struct Late {
    im: usize,
    /// The image that has the `VkImage` the slots name, with its views.
    old: usize,
    /// The fence of the submission that fills the new one.
    ready: u64,
}

static LATE: Mutex<Vec<Late>> = Mutex::new(Vec::new());
static LATE_NONEMPTY: AtomicBool = AtomicBool::new(false);

pub(super) fn late_nonempty() -> bool {
    LATE_NONEMPTY.load(Acquire)
}

/// The slots that name `im` keep what they hold until `ready` is done. false: none does. Else what goes now: `old`, which has
/// the `VkImage` that `im` had, or none when that is the one the slots name.
pub(super) fn slots_wait(
    im: *const PnTexImg,
    old: *mut PnTexImg,
    ready: u64,
) -> (bool, Option<*mut PnTexImg>) {
    if !SLOTS.iter().any(|s| lock(s).names(im.addr() as u64)) {
        return (false, Some(old));
    }
    let mut late = lock(&LATE);
    if let Some(l) = late.iter_mut().find(|l| l.im == im.addr()) {
        l.ready = ready;
        return (true, Some(old));
    }
    late.push(Late {
        im: im.addr(),
        old: old.expose_provenance(),
        ready,
    });
    LATE_NONEMPTY.store(true, Release);
    (true, None)
}

/// The slots that name `im` wait no longer: the image that has the `VkImage` they name goes.
pub(super) fn slots_go_on(im: *const PnTexImg) -> Option<*mut PnTexImg> {
    if !late_nonempty() {
        return None;
    }
    let mut late = lock(&LATE);
    let at = late.iter().position(|l| l.im == im.addr())?;
    let old = late.swap_remove(at).old;
    if late.is_empty() {
        LATE_NONEMPTY.store(false, Release);
    }
    Some(std::ptr::with_exposed_provenance_mut(old))
}

/// An image whose new `VkImage` is filled, now that `done` is.
pub(super) fn slots_ready(done: u64) -> Option<*mut PnTexImg> {
    if !late_nonempty() {
        return None;
    }
    let late = lock(&LATE);
    let l = late.iter().find(|l| l.ready <= done)?;
    Some(std::ptr::with_exposed_provenance_mut(l.im))
}

/// NVN texture format/target/flag constants for generic baked-lightmap detection.
const NVN_FORMAT_RGTC2_UNORM: i32 = 0x4B;
const NVN_FORMAT_BPTC_UNORM: i32 = 0x4D;
const NVN_FORMAT_BPTC_UFLOAT: i32 = 0x50;
const NVN_TEXTURE_FLAGS_IMAGE: i32 = 0x4;
const NVN_TEXTURE_TARGET_2D: i32 = 0x1;
const NVN_TEXTURE_TARGET_2D_ARRAY: i32 = 0x4;

/// Maximum byte size of a pool-named baked lightmap protected under mild/moderate pressure.
pub(super) const LIGHTMAP_PROTECT_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Frames to retain a re-registered slot's old live image as a zombie behind the frame gate.
const ZOMB_FRAMES: u64 = 3;
/// Maximum frames to defer a live slot swap before committing it.
const LATE_FRAMES: u64 = 4;
/// Upper bound on retained zombie images so pressure bursts stay bounded.
const ZOMB_MAX: usize = 256;
/// Maximum textures eagerly created per compute dispatch handle-table scan.
const HANDLE_PREFETCH_CAP: usize = 256;
/// Maximum UBO byte span scanned for bindless texture handles.
const HANDLE_UBO_MAX_BYTES: usize = 65536;
/// Descriptor/resource ABI constants matching `vka_bind.h` and Vulkan.
const VKA_R_BUF: u8 = 1;
const VKA_R_DRV: u8 = 4;
const VK_DESC_UNIFORM_BUFFER: u8 = 6;
const DMSH_PUSH_BANK: i16 = 24;

/// True for generic baked-lighting atlases: single-mip BC5 2D maps or 3-layer BC6H/BC7 2D arrays
/// backed by memory without special flags or multisampling.
pub(super) fn is_baked_lightmap_desc(is_img_reg: bool, has_mem: bool, d: &PnNvnTexDesc) -> bool {
    if is_img_reg
        || !has_mem
        || (d.flags != 0 && d.flags != NVN_TEXTURE_FLAGS_IMAGE)
        || d.levels != 1
        || d.samples > 1
    {
        return false;
    }
    if d.format == NVN_FORMAT_RGTC2_UNORM && d.target == NVN_TEXTURE_TARGET_2D && d.depth == 1 {
        return true;
    }
    d.target == NVN_TEXTURE_TARGET_2D_ARRAY
        && d.depth == 3
        && (d.format == NVN_FORMAT_BPTC_UFLOAT || d.format == NVN_FORMAT_BPTC_UNORM)
}

fn light_atlas_prefetch_enabled() -> bool {
    static CELL: OnceLock<bool> = OnceLock::new();
    *CELL.get_or_init(rt_config::pn_rt_config_light_atlas_prefetch_env)
}

fn swap_late_live_enabled() -> bool {
    static CELL: OnceLock<bool> = OnceLock::new();
    *CELL.get_or_init(rt_config::pn_rt_config_pool_swap_late_live_env)
}

fn pool_handles_enabled() -> bool {
    static CELL: OnceLock<bool> = OnceLock::new();
    *CELL.get_or_init(rt_config::pn_rt_config_pool_handles_env)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SlotShape {
    target: i32,
    format: i32,
    width: u32,
    height: u32,
    depth: u32,
    levels: u32,
}

impl SlotShape {
    fn from_desc(d: &PnNvnTexDesc) -> Self {
        Self {
            target: d.target,
            format: d.format,
            width: d.width,
            height: d.height,
            depth: d.depth,
            levels: d.levels,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct DeferredSwap {
    old_im: u64,
    new_im: u64,
    frame: u64,
    ready_fence: u64,
}

#[derive(Clone, Copy, Debug)]
struct Zombie {
    im: usize,
    frame: u64,
    ready_fence: u64,
}

const HANDLE_CACHE_SIZE: usize = 256;
const PUSH_CACHE_SIZE: usize = 16;

#[derive(Clone, Copy, Debug, Default)]
struct HandleCacheEntry {
    addr: u64,
    bytes: u64,
    fence: u64,
    hash: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct PushCacheEntry {
    fence: u64,
    bytes: usize,
    hash: u64,
}

#[inline]
fn has_any_pool_handle(scan_bytes: &[u8], tex_slots: u32, samp_slots: u32) -> bool {
    scan_bytes.chunks_exact(4).any(|c| {
        let w = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
        parse_pool_handle(w, tex_slots, samp_slots).is_some()
    })
}

struct PrefetchScratch {
    buf: Vec<u8>,
    candidates: Vec<(u32, u8)>,
    cache: Box<[HandleCacheEntry; HANDLE_CACHE_SIZE]>,
    push_cache: [PushCacheEntry; PUSH_CACHE_SIZE],
}

impl PrefetchScratch {
    fn new() -> Self {
        Self {
            buf: Vec::new(),
            candidates: Vec::new(),
            cache: Box::new([HandleCacheEntry::default(); HANDLE_CACHE_SIZE]),
            push_cache: [PushCacheEntry::default(); PUSH_CACHE_SIZE],
        }
    }
}

thread_local! {
    static PREFETCH_SCRATCH: RefCell<PrefetchScratch> = RefCell::new(PrefetchScratch::new());
}

#[inline]
fn handle_cache_slot(addr: u64, bytes: u64) -> usize {
    let mut h = addr ^ bytes.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h = h.wrapping_mul(0x517c_c1b7_2722_0a95);
    ((h >> 32) ^ h) as usize & (HANDLE_CACHE_SIZE - 1)
}

static DEFERRED: Mutex<BTreeMap<(bool, u32), DeferredSwap>> = Mutex::new(BTreeMap::new());
static DEFERRED_DONE: Mutex<BTreeMap<(bool, u32), (u64, u64)>> = Mutex::new(BTreeMap::new());
static DEFERRED_DONE_NONEMPTY: AtomicBool = AtomicBool::new(false);
static DEFERRED_NONEMPTY: AtomicBool = AtomicBool::new(false);
static ZOMBIES: Mutex<Vec<Zombie>> = Mutex::new(Vec::new());
static ZOMBIES_NONEMPTY: AtomicBool = AtomicBool::new(false);

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    let mut chunks = bytes.chunks_exact(8);
    for c in &mut chunks {
        h ^= u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
        h = h.wrapping_mul(0x100000001b3);
    }
    for &b in chunks.remainder() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[allow(clippy::too_many_arguments)]
fn should_defer_live_slot_swap(
    enabled: bool,
    pressed: bool,
    already_matured: bool,
    old_im: u64,
    new_im: u64,
    old_is_child: bool,
    old_pool_dead: bool,
    old_shape: SlotShape,
    new_shape: SlotShape,
) -> bool {
    enabled
        && !pressed
        && !already_matured
        && old_im != 0
        && new_im != 0
        && old_im != new_im
        && !old_is_child
        && !old_pool_dead
        && old_shape == new_shape
}

fn deferred_matured(cur_frame: u64, swap_frame: u64, done: u64, ready_fence: u64) -> bool {
    let aged = cur_frame.saturating_sub(swap_frame);
    (aged >= ZOMB_FRAMES && done >= ready_fence) || aged >= LATE_FRAMES
}

fn zombie_matured(cur_frame: u64, z_frame: u64, done: u64, ready_fence: u64) -> bool {
    let aged = cur_frame.saturating_sub(z_frame);
    (aged >= ZOMB_FRAMES && done >= ready_fence) || aged >= LATE_FRAMES
}

/// Drains matured deferred slot swaps (re-queuing their IDs) and expired zombies (dropping refs).
/// Caller holds the texture cache lock (`g_tmu`).
fn drain_deferred_and_zombies(t: &Tex) {
    if !DEFERRED_NONEMPTY.load(Acquire) && !ZOMBIES_NONEMPTY.load(Acquire) {
        return;
    }
    let frame = t.frame();
    // SAFETY: plain query.
    let done = unsafe { (t.host.lifetime.done)() };
    if DEFERRED_NONEMPTY.load(Acquire) {
        let mut def = lock(&DEFERRED);
        let mut matured = Vec::new();
        def.retain(|&k, &mut v| {
            if deferred_matured(frame, v.frame, done, v.ready_fence) {
                matured.push((k, v));
                false
            } else {
                true
            }
        });
        if def.is_empty() {
            DEFERRED_NONEMPTY.store(false, Release);
        }
        drop(def);
        if !matured.is_empty() {
            let mut done_map = lock(&DEFERRED_DONE);
            if done_map.len() > 4096 {
                done_map.clear();
            }
            let mut again = lock(&AGAIN);
            for (k, d) in matured {
                done_map.insert(k, (d.old_im, d.new_im));
                again_add(&mut again, k.1);
            }
            DEFERRED_DONE_NONEMPTY.store(true, Release);
        }
    }
    if ZOMBIES_NONEMPTY.load(Acquire) {
        let mut zombs = lock(&ZOMBIES);
        let mut expired = Vec::new();
        let mut i = 0;
        while i < zombs.len() {
            if zombie_matured(frame, zombs[i].frame, done, zombs[i].ready_fence) {
                expired.push(zombs.swap_remove(i));
            } else {
                i += 1;
            }
        }
        if zombs.is_empty() {
            ZOMBIES_NONEMPTY.store(false, Release);
        }
        drop(zombs);
        for z in expired {
            // SAFETY: caller holds cache lock; only unref if still tracked on live list.
            unsafe {
                let c = cache();
                let ptr: *mut PnTexImg = std::ptr::with_exposed_provenance_mut(z.im);
                if (*c).live().contains(&ptr) {
                    t.unref(c, ptr);
                }
            }
        }
    }
}

/// The views of `im` go: the slots that hold one are written again at the next submission.
pub(super) fn image_lost(im: *const PnTexImg) {
    let addr = im.addr() as u64;
    let mut again = lock(&AGAIN);
    for (table, slots) in SLOTS.iter().enumerate() {
        let mut any = false;
        lock(slots).lose(addr, |id| {
            any = true;
            again_add(&mut again, id);
        });
        if any {
            LOST_NONEMPTY[table].store(true, Release);
        }
    }
    drop(again);
    if DEFERRED_NONEMPTY.load(Acquire) {
        let mut def = lock(&DEFERRED);
        let mut drop_ids = Vec::new();
        def.retain(|&k, d| {
            if d.old_im == addr || d.new_im == addr {
                drop_ids.push(k.1);
                false
            } else {
                true
            }
        });
        if def.is_empty() {
            DEFERRED_NONEMPTY.store(false, Release);
        }
        drop(def);
        if !drop_ids.is_empty() {
            let mut again = lock(&AGAIN);
            for id in drop_ids {
                again_add(&mut again, id);
            }
        }
    }
    if ZOMBIES_NONEMPTY.load(Acquire) {
        let mut zombs = lock(&ZOMBIES);
        if let Some(pos) = zombs.iter().position(|z| z.im as u64 == addr) {
            // SAFETY: only real live `PnTexImg` pointers are ever inserted into `ZOMBIES`.
            let dying = unsafe { (*im).refs <= 0 };
            if dying {
                zombs.swap_remove(pos);
                if zombs.is_empty() {
                    ZOMBIES_NONEMPTY.store(false, Release);
                }
            }
        }
    }
}

/// Slots of images that went, evicted or not, which were given zeros, since the start: the placeholders and
/// [`pn_vkb_pool_rest`]'s.
pub(super) fn zeroed() -> u64 {
    SLOTS.iter().map(|slots| lock(slots).zeroed).sum()
}

impl Tex {
    /// A set of its own with these bindings: its layout and the set, or the `VkResult` that ended it.
    fn lone_set(
        &self,
        layout: &SetLayoutInfo,
        kinds: &[PoolSize],
        flags: u32,
    ) -> (u64, Result<u64, i32>) {
        let made = match Vk::make(self.device(), self.vk.create_set_layout, layout) {
            Ok(made) => made,
            Err(r) => return (0, Err(r)),
        };
        let pool = DescriptorPoolInfo {
            flags,
            sets: 1,
            count: kinds.len() as u32,
            sizes: kinds.as_ptr(),
            ..Default::default()
        };
        let set = Vk::make(self.device(), self.vk.create_descriptor_pool, &pool).and_then(|pool| {
            let info = SetInfo {
                pool,
                count: 1,
                layouts: &made,
                ..Default::default()
            };
            let mut set = 0;
            // SAFETY: one set of a pool made for it.
            match unsafe { (self.vk.allocate_sets)(self.device(), &info, &mut set) } {
                0 => Ok(set),
                r => Err(r),
            }
        });
        (made, set)
    }

    fn make_tables(&self) -> Tables {
        let d: &PnVkbTexDevice = &self.dev;
        let mut tables = Tables {
            slots: [0; 3],
            layout: 0,
            set: 0,
        };
        if !d.update_after_bind {
            self.say_red("no update-after-bind descriptor indexing: the texture and sampler pools have no tables");
            return tables;
        }
        let limits = [d.pool_images, d.pool_samplers, d.pool_storage_images];
        let slots = table_sizes(limits, DIRECT_BINDINGS, d.sampler_slots);
        let kinds = [
            DESCRIPTOR_SAMPLED_IMAGE,
            DESCRIPTOR_SAMPLER,
            DESCRIPTOR_STORAGE_IMAGE,
        ];
        let n = if slots[2] != 0 { 3 } else { 2 };
        let bindings: [_; 3] = std::array::from_fn(|k| SetLayoutBinding {
            binding: k as u32,
            kind: kinds[k],
            count: slots[k],
            stages: STAGE_SHADER_ALL,
            samplers: null(),
        });
        let sizes: [_; 3] = std::array::from_fn(|k| PoolSize {
            kind: kinds[k],
            count: slots[k],
        });
        let reported = self.bitmap().is_some();
        let flags = [BINDING_UPDATE_AFTER_BIND
            | BINDING_UPDATE_UNUSED_WHILE_PENDING
            | BINDING_PARTIALLY_BOUND; 3];
        let flags = BindingFlagsInfo {
            count: n as u32,
            flags: flags.as_ptr(),
            ..Default::default()
        };
        let layout = SetLayoutInfo {
            next: from_ref(&flags).cast(),
            flags: SET_LAYOUT_UPDATE_AFTER_BIND_POOL,
            count: n as u32,
            bindings: bindings.as_ptr(),
            ..Default::default()
        };
        let (layout, set) = self.lone_set(&layout, &sizes[..n], POOL_UPDATE_AFTER_BIND);
        (tables.slots, tables.layout) = (slots, layout);
        let [images, samplers, storage] = slots;
        match set {
            Ok(set) => {
                tables.set = set;
                self.log(format!(
                    "bindless tables: {images} textures, {samplers} samplers, {storage} images (update after bind){}",
                    if reported { "; the pool reads' bitmap in a set of its own" } else { "" }
                ));
            }
            Err(r) => self.say_red(&format!(
                "bindless set ({images} textures, {samplers} samplers, {storage} images): {r}"
            )),
        }
        tables
    }

    fn bitmap(&self) -> Option<&'static Bitmap> {
        BITMAP.get_or_init(|| self.make_bitmap()).as_ref()
    }

    /// The bitmap and its set, written once: before any module or pipeline layout.
    fn make_bitmap(&self) -> Option<Bitmap> {
        let d: &PnVkbTexDevice = &self.dev;
        if !d.pool_reads || !d.update_after_bind {
            return None;
        }
        if !d.fragment_stores {
            self.say_red("texture pool reads: the device has no fragmentStoresAndAtomics: pool reads are not reported (a texture read only through the pool is not made)");
            return None;
        }
        let room = d.pool_buffers;
        if room.stage <= PN_VKB_STAGE_BINDINGS || room.set <= PN_VKB_STAGE_BINDINGS {
            self.say_red(&format!(
                "texture pool reads: {} / {} update-after-bind storage buffers a stage / a layout leave no room beside set 0's: pool reads are not reported",
                room.stage, room.set
            ));
            return None;
        }
        if d.max_sets <= PN_VKB_POOL_READS_SET {
            self.say_red(&format!(
                "texture pool reads: {} descriptor sets a pipeline: no room for the bitmap's set; pool reads are not reported",
                d.max_sets
            ));
            return None;
        }
        let align = d.storage_buffer_align.max(256);
        let ring_bytes = u64::from(READS_BYTES) * READS_RING as u64;
        let bits = self.kept_memory(u64::from(READS_BYTES), align);
        let Some((bits, ring)) = bits.and_then(|b| Some((b, self.kept_memory(ring_bytes, align)?)))
        else {
            self.say_red("texture pool reads: no memory for the bitmap: not reported");
            return None;
        };
        let binding = SetLayoutBinding {
            binding: PN_VKB_POOL_READS_BINDING,
            kind: DESCRIPTOR_STORAGE_BUFFER,
            count: 1,
            stages: STAGE_SHADER_ALL,
            samplers: null(),
        };
        let layout = SetLayoutInfo {
            count: 1,
            bindings: &binding,
            ..Default::default()
        };
        let size = PoolSize {
            kind: DESCRIPTOR_STORAGE_BUFFER,
            count: 1,
        };
        let (layout, set) = self.lone_set(&layout, &[size], 0);
        let set = match set {
            Ok(set) => set,
            Err(r) => {
                self.say_red(&format!(
                    "texture pool reads: the bitmap's descriptor set: {r}; pool reads are not reported"
                ));
                return None;
            }
        };
        let part = BufferPart {
            buffer: bits.buffer,
            offset: bits.offset,
            range: u64::from(READS_BYTES),
        };
        let write = WriteSet {
            set,
            binding: PN_VKB_POOL_READS_BINDING,
            count: 1,
            kind: DESCRIPTOR_STORAGE_BUFFER,
            buffers: &part,
            ..Default::default()
        };
        // SAFETY: a set nothing uses yet.
        unsafe { (self.vk.update_sets)(self.device(), 1, &write, 0, null()) };
        lock(&READS).start();
        self.log(format!(
            "texture pool reads: the GPU reports the texture IDs shaders read through the pool (a bitmap in descriptor set {PN_VKB_POOL_READS_SET}); their images are made when read and kept while read (DM_VK_POOL_FB=0 off)"
        ));
        Some(Bitmap {
            bits,
            ring,
            layout,
            set,
        })
    }

    /// Zeroed.
    fn kept_memory(&self, bytes: u64, align: u64) -> Option<PnVkbKeptMemory> {
        let mut span = PnVkbKeptMemory {
            buffer: 0,
            offset: 0,
            ptr: std::ptr::null_mut(),
        };
        // SAFETY: room for the answer; what it names is mapped for as many bytes.
        unsafe {
            if (self.host.kept_memory)(bytes, align, &mut span) == 0 {
                return None;
            }
            span.ptr.write_bytes(0, bytes as usize);
        }
        Some(span)
    }

    pub(super) fn say_red(&self, line: &str) {
        self.red(&std::sync::atomic::AtomicI32::new(0), 1, || line.to_owned());
    }
}

/// The bitmap, None before it is made or when there is none.
fn reported() -> Option<&'static Bitmap> {
    BITMAP.get()?.as_ref()
}

/// Makes the pool's set, once; any thread. Before the first pipeline layout: one made earlier would have the direct set
/// alone, another layout than the same shaders' at a draw of a later run, and the pipelines compiled with it would never be
/// found in the driver's cache again (Super Mario Odyssey: 9 of 267 fetches in the run after the one that prepared them).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_pool_ready() {
    if let Some(t) = tex() {
        TABLES.get_or_init(|| t.make_tables());
    }
}

/// The pool's `VkDescriptorSet`, 0 = there is none.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_pool_set() -> u64 {
    TABLES.get().map_or(0, |t| t.set)
}

/// Its `VkDescriptorSetLayout`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_pool_layout() -> u64 {
    TABLES.get().map_or(0, |t| t.layout)
}

/// The length of the table at `binding`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_pool_slots(binding: u32) -> u32 {
    TABLES
        .get()
        .map_or(0, |t| t.slots.get(binding as usize).copied().unwrap_or(0))
}

/// The slot of the texture `id` is to be written at the next submission.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_pool_again(id: u32) {
    again_add(&mut lock(&AGAIN), id);
}

/// The next such texture, in the order they came. false: that was all.
///
/// # Safety
///
/// `id` has room for one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_pool_next(id: *mut u32) -> bool {
    if !AGAIN_NONEMPTY.load(Acquire)
        && (DEFERRED_NONEMPTY.load(Acquire) || ZOMBIES_NONEMPTY.load(Acquire))
        && let Some(t) = tex()
    {
        drain_deferred_and_zombies(t);
    }
    let next = again_take();
    if let Some(next) = next {
        // SAFETY: as documented.
        unsafe { *id = next };
    }
    next.is_some()
}

/// Whether slot `id` of the table of sampled or storage (`storage`) images is to be written: it is to hold `view` of the
/// image `im` (0: of none that goes) and holds another, which `old` takes (0: none known). Not while the GPU has yet to fill
/// that image and the slot names the one it had before ([`slots_wait`]), nor while a re-registered slot's old live image of
/// the same shape stays queued behind the frame gate (`DM_VK_POOL_SWAP_LATE_LIVE`).
///
/// # Safety
///
/// `old` has room for one view.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_pool_slot_put(
    storage: bool,
    id: u32,
    view: u64,
    im: u64,
    old: *mut u64,
) -> bool {
    let mut matured_swap = None;
    if let Some(t) = tex()
        // Never defer storage image (binding 2) slot writes to an older image.
        && !storage
        && im != 0
        && swap_late_live_enabled()
    {
        let key = (storage, id);
        let prev = lock(&SLOTS[0]).live_image(id);
        if let Some(prev_im) = prev
            && prev_im != im
        {
            let already = DEFERRED_DONE_NONEMPTY.load(Acquire)
                && lock(&DEFERRED_DONE)
                    .get(&key)
                    .is_some_and(|&(o, n)| o == prev_im && n == im);
            if already {
                matured_swap = Some(key);
            } else {
                // Never defer a swap unless we have zombie capacity to pin `old_img`.
                let can_pin = lock(&ZOMBIES).len() < ZOMB_MAX;
                // SAFETY: `slot_put_locked` holds `g_tmu`; single pass confirms both pointers are live.
                let defer = if can_pin {
                    unsafe {
                        let c = cache();
                        let old_ptr: *mut PnTexImg =
                            std::ptr::with_exposed_provenance_mut(prev_im as usize);
                        let new_ptr: *mut PnTexImg =
                            std::ptr::with_exposed_provenance_mut(im as usize);
                        let (mut found_old, mut found_new) = (false, false);
                        for &p in (*c).live() {
                            found_old |= p == old_ptr;
                            found_new |= p == new_ptr;
                            if found_old && found_new {
                                break;
                            }
                        }
                        if found_old && found_new {
                            let old_img = &mut *old_ptr;
                            let new_img = &*new_ptr;
                            let ok = should_defer_live_slot_swap(
                                true,
                                lock_free_pressed(),
                                false,
                                prev_im,
                                im,
                                !old_img.par.is_null(),
                                old_img.pdead != 0 || old_img.refs <= 0,
                                SlotShape::from_desc(&old_img.d),
                                SlotShape::from_desc(&new_img.d),
                            );
                            if ok {
                                let frame = t.frame();
                                let ready_fence = new_img.last_fence.max((t.host.retire_fence)());
                                let mut zombs = lock(&ZOMBIES);
                                let pinned = zombs.iter().any(|z| z.im == prev_im as usize);
                                if !pinned && zombs.len() >= ZOMB_MAX {
                                    false
                                } else {
                                    if !pinned {
                                        old_img.refs += 1;
                                        zombs.push(Zombie {
                                            im: prev_im as usize,
                                            frame,
                                            ready_fence,
                                        });
                                        ZOMBIES_NONEMPTY.store(true, Release);
                                    }
                                    drop(zombs);
                                    lock(&DEFERRED).insert(
                                        key,
                                        DeferredSwap {
                                            old_im: prev_im,
                                            new_im: im,
                                            frame,
                                            ready_fence,
                                        },
                                    );
                                    DEFERRED_NONEMPTY.store(true, Release);
                                    true
                                }
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    }
                } else {
                    false
                };
                if defer {
                    // SAFETY: as documented.
                    unsafe { *old = 0 };
                    return false;
                }
            }
        }
    }
    let mut slots = lock(&SLOTS[usize::from(storage)]);
    let waits =
        late_nonempty() && slots.holds(id, im) && lock(&LATE).iter().any(|l| l.im as u64 == im);
    let held = if waits { None } else { slots.put(id, view, im) };
    drop(slots);
    if !waits && let Some(key) = matured_swap {
        let mut done_map = lock(&DEFERRED_DONE);
        done_map.remove(&key);
        if done_map.is_empty() {
            DEFERRED_DONE_NONEMPTY.store(false, Release);
        }
    }
    // SAFETY: as documented.
    unsafe { *old = held.unwrap_or(0) };
    held.is_some()
}

/// A slot whose image is gone and which was not written since, each once. false: that was all; those that [`pn_vkb_pool_rest`]
/// had nothing for come again from then on.
///
/// # Safety
///
/// `storage` and `id` have room for the slot's table and its place there.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_pool_next_lost(storage: *mut bool, id: *mut u32) -> bool {
    for (table, slots) in SLOTS.iter().enumerate() {
        if !LOST_NONEMPTY[table].load(Acquire) {
            continue;
        }
        let mut s = lock(slots);
        if let Some(lost) = s.next_lost() {
            // SAFETY: as documented.
            unsafe { (*storage, *id) = (table == 1, lost) };
            return true;
        }
        LOST_NONEMPTY[table].store(false, Release);
    }
    for (table, slots) in SLOTS.iter().enumerate() {
        if STILL_LOST[table].swap(false, AcqRel) {
            lock(slots).again();
            LOST_NONEMPTY[table].store(true, Release);
        }
    }
    super::rest::try_again();
    say_rested();
    false
}

/// Slots given zeros for an image that is gone: since the start, and as of the last submission that had any.
static RESTED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The first 16 submissions that had some, then each time their number has doubled.
fn say_rested() {
    static SAID: AtomicU32 = AtomicU32::new(0);
    let now = RESTED[0].load(Relaxed);
    if now == RESTED[1].load(Relaxed) {
        return;
    }
    let was = RESTED[1].swap(now, Relaxed);
    if now != was
        && (SAID.fetch_add(1, Relaxed) < 16 || now.ilog2() != was.max(1).ilog2())
        && let Some(tex) = tex()
    {
        tex.log(format!("texture pool: {} slots named an image that is gone, zeros in them now ({now} since the start)", now - was));
    }
}

/// The `VkImageView` of zeros that the lost slot `id` holds from now on, for a registration of `target` and `format`
/// (NVN's) with `layers`; made in `cmd` at first. 0: there is none, and the slot stays lost until the next submission.
///
/// # Safety
///
/// `cmd` is null or being recorded by this thread, outside a render pass.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_pool_rest(
    cmd: *mut c_void,
    storage: bool,
    id: u32,
    target: i32,
    format: i32,
    layers: u32,
) -> u64 {
    let rest = Rest::of(storage, target, format, layers);
    let view = tex().map_or(0, |t| t.rest_view(rest, cmd));
    let table = usize::from(storage);
    let mut slots = lock(&SLOTS[table]);
    if slots.put(id, view, 0).is_none() {
        slots.still_lost(id);
        STILL_LOST[table].store(true, Release);
    }
    RESTED[0].fetch_add(u64::from(view != 0), Relaxed);
    view
}

/// Slots written so far, and of them changes of a slot's view.
///
/// # Safety
///
/// Both have room for a number.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_pool_slot_counts(writes: *mut u64, changes: *mut u64) {
    let [(w, c), (w2, c2)] = [0, 1].map(|k| {
        let s = lock(&SLOTS[k]);
        (s.writes, s.changes)
    });
    // SAFETY: as documented.
    unsafe { (*writes, *changes) = (w + w2, c + c2) };
}

/// `PN_PSO_PFB_*` for every module made, 0 = pool reads are not reported. The first call decides it and makes the bitmap.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_pool_reads_flags() -> u32 {
    static FORCED: OnceLock<bool> = OnceLock::new();
    let Some(t) = tex().filter(|t| t.bitmap().is_some()) else {
        return 0;
    };
    let forced = *FORCED.get_or_init(|| rt_config::pn_rt_config_force_no_vstores_env());
    if vertex_reports(t.dev.vertex_stores, forced) {
        PN_PSO_PFB_VTX_STORES | PN_PSO_PFB_EARLY
    } else {
        PN_PSO_PFB_EARLY
    }
}

/// The `VkDescriptorSetLayout` of the bitmap's set, 0 = pool reads are not reported.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_pool_reads_layout() -> u64 {
    reported().map_or(0, |b| b.layout)
}

/// That set.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_pool_reads_set() -> u64 {
    reported().map_or(0, |b| b.set)
}

/// The fence of the last submission that reads the pool.
static READ_UNTIL: AtomicU64 = AtomicU64::new(0);

/// The `VkImage` of `im` is another one ([`super::lifetime::pn_vkb_tex_image_take`]), whose content the command buffer being
/// recorded brings, and the slots that named `im` are written next. That reaches at once whatever the GPU has not run yet: what
/// read the pool before would find the new image without its content. So it ends first: what is recorded is submitted and waited
/// for. `begins`: the submission begins, and nothing in it has read the pool, so only those before it are waited for.
///
/// # Safety
/// What is being recorded is recorded by this thread, outside a render pass, with neither the cache's nor the pools' lock held.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_pool_settle(im: *const PnTexImg, begins: bool) {
    static SAID: AtomicU32 = AtomicU32::new(0);
    let Some(t) = tex() else {
        return;
    };
    // SAFETY: plain queries, and the caller's contract.
    unsafe {
        if (t.host.lifetime.done)() >= READ_UNTIL.load(Relaxed) || !t.leaves_slots(im) {
            return;
        }
        let ends = if begins {
            t.host.queue_idle
        } else {
            t.host.flush_wait
        };
        if ends() == 0 {
            return;
        }
    }
    READ_UNTIL.store(0, Relaxed);
    if SAID.fetch_add(1, Relaxed) < 8 {
        t.log("texture pool: waited for what still reads it, a texture it names has another image now".into());
    }
}

/// Whether slot `id` holds a view of an image that has gone or left it.
pub(super) fn slot_lost(storage: bool, id: u32) -> bool {
    lock(&SLOTS[usize::from(storage)]).lost(id)
}

/// The draw or dispatch being recorded reads the pool.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_pool_reads_draw() {
    if let Some(t) = tex() {
        // SAFETY: a plain query.
        READ_UNTIL.store(unsafe { (t.host.retire_fence)() }, Relaxed);
    }
    if reported().is_some() {
        READING.store(true, Relaxed);
    }
}

/// Records at the end of the submission `fence` the bitmap's copy to the host, for `ids` texture IDs, and its clearing, if
/// anything in it read the pool.
///
/// # Safety
///
/// `cmd` is null or being recorded by this thread, outside a render pass.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_pool_reads_commit(cmd: *mut c_void, fence: u64, ids: u32) {
    let unmarked = crate::tail::unmarked_pool();
    if cmd.is_null() || !READING.swap(false, Relaxed) && !unmarked {
        return;
    }
    // SAFETY: as documented.
    match unsafe { copy_reads(cmd, fence, ids) } {
        Some(k) => UNMARKED[k].store(unmarked, Relaxed),
        None => {
            READING.store(true, Relaxed);
            crate::tail::pool_not_seen();
        }
    }
}

/// `DM_NVN_TAIL_RELEASE=2`: a submission's tail begins, and from here on the bitmap is to hold what the tail reads. Records the
/// copy of what was read before into `cmd`; false: it does not, for it could not.
///
/// # Safety
///
/// As [`pn_vkb_pool_reads_commit`].
pub(crate) unsafe fn tail_begins(cmd: *mut c_void, fence: u64) -> bool {
    if cmd.is_null() || fence == 0 {
        return false;
    }
    // SAFETY: as documented.
    let copied = unsafe { copy_reads(cmd, fence, u32::MAX) }.is_some();
    if copied {
        READING.store(false, Relaxed);
    }
    copied
}

/// Records the bitmap's copy to the host, for `ids` texture IDs, and its clearing. Returns the place of [`READS`], None when
/// there is none, or no bitmap.
///
/// # Safety
///
/// `cmd` is being recorded by this thread, outside a render pass.
unsafe fn copy_reads(cmd: *mut c_void, fence: u64, ids: u32) -> Option<usize> {
    let (t, b) = (tex()?, reported()?);
    let (k, bytes) = {
        let mut reads = lock(&READS);
        let placed = reads.place(fence, ids)?;
        READS_INFLIGHT.fetch_add(1, Release);
        placed
    };
    let copy = BufferCopy {
        from: b.bits.offset,
        to: b.ring.offset + k as u64 * u64::from(READS_BYTES),
        size: u64::from(bytes),
    };
    let written = ACCESS_TRANSFER_READ | ACCESS_TRANSFER_WRITE;
    t.barrier(cmd, STAGE_ALL, STAGE_TRANSFER, ACCESS_SHADER_WRITE, written);
    // SAFETY: a command buffer being recorded and the memory made for this.
    unsafe { (t.vk.cmd_copy_buffer)(cmd, b.bits.buffer, b.ring.buffer, 1, &copy) };
    // the fill writes what the copy reads: without this Vulkan lets the two run in any order
    t.barrier(
        cmd,
        STAGE_TRANSFER,
        STAGE_TRANSFER,
        ACCESS_TRANSFER_READ,
        ACCESS_TRANSFER_WRITE,
    );
    // SAFETY: as above.
    unsafe { (t.vk.cmd_fill_buffer)(cmd, b.bits.buffer, b.bits.offset, u64::from(READS_BYTES), 0) };
    let read = ACCESS_SHADER_READ | ACCESS_SHADER_WRITE | ACCESS_HOST_READ;
    t.barrier(
        cmd,
        STAGE_TRANSFER,
        STAGE_ALL | STAGE_HOST,
        ACCESS_TRANSFER_WRITE,
        read,
    );
    Some(k)
}

/// Takes the IDs read in the submissions up to `done`: the images of those that have one are marked used in `frame` and by
/// `fence`, the slots of the others are written again.
///
/// # Safety
///
/// The caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_pool_reads_take(done: u64, frame: u64, fence: u64) {
    if (DEFERRED_NONEMPTY.load(Acquire) || ZOMBIES_NONEMPTY.load(Acquire))
        && let Some(t) = tex()
    {
        drain_deferred_and_zombies(t);
    }
    if READS_INFLIGHT.load(Acquire) == 0 {
        return;
    }
    let (Some(t), Some(b)) = (tex(), reported()) else {
        return;
    };
    let slots = pn_vkb_pool_slots(0);
    let mut reads = lock(&READS);
    let mut unmarked = Vec::new();
    for (k, look) in UNMARKED.iter().enumerate() {
        let Some(bytes) = reads.arrived(k, done) else {
            continue;
        };
        // SAFETY: this place of the ring, which the GPU is done with; the ring is aligned for more than a word.
        let words = unsafe {
            let at = b.ring.ptr.add(k * READS_BYTES as usize).cast::<u32>();
            from_raw_parts(at, bytes as usize / 4)
        };
        let look = look.swap(false, Relaxed);
        let slots = slots.min(reads.submitted_ids(k));
        for (i, word) in words.iter().enumerate() {
            let mut left = *word;
            while left != 0 {
                let id = i as u32 * 32 + left.trailing_zeros();
                left &= left - 1;
                if id == 0 || id >= slots {
                    continue;
                }
                if look {
                    unmarked.push(id);
                }
                // SAFETY: the caller's contract.
                let image = unsafe { t.pool_read(id as i32, frame, fence) };
                if image.is_some_and(|there| reads.note(id, there)) {
                    again_add(&mut lock(&AGAIN), id);
                }
            }
        }
        reads.free(k);
        READS_INFLIGHT.fetch_sub(1, Release);
    }
    let report = reads.report();
    drop(reads);
    if !unmarked.is_empty() {
        crate::tail::unmarked_reads(&unmarked);
    }
    if let Some(line) = report {
        t.log(line);
    }
}

/// Whether the image of `id` is to be made for a read, as its slot is written now.
/// Also eagerly prepares generic baked-lighting atlases (`DM_VK_LIGHT_ATLAS_PREFETCH`, default 1)
/// on sampled pool registration so indirect shader reads hit a valid image on first use.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_pool_reads_wanted(id: u32) -> bool {
    if reported().is_some() && lock(&READS).take_wanted(id) {
        return true;
    }
    if !light_atlas_prefetch_enabled() || tex().is_none() {
        return false;
    }
    // SAFETY: `write_tex` holds `g_tmu` when calling `pn_vkb_pool_reads_wanted`.
    let reg = unsafe { pn_vkb_reg_get(id as c_int).as_ref() };
    reg.is_some_and(|r| is_baked_lightmap_desc(r.img, !r.t.mem.is_null(), &r.t.d))
}

/// Checks whether a packed handle word names an in-bounds texture ID and non-zero sampler ID.
/// Rejecting `sid == 0` eliminates false positives from ordinary integer/float words in UBOs.
fn parse_pool_handle(word: u32, tex_slots: u32, samp_slots: u32) -> Option<u32> {
    let id = word & 0xFFFFF;
    let sid = word >> 20;
    if id == 0 || id >= tex_slots || sid == 0 || sid >= samp_slots {
        return None;
    }
    Some(id)
}

/// Scans a compute dispatch's uniform buffers (overlaying pending GPU writes via `read_ubo`)
/// and its compute push-constant block for bindless texture handles whose sampled pool slots
/// do not yet hold a live image, preparing them via `make_view` (`vka_tex_id_view`, which
/// calls `slot_put_locked` + `pool_write` with `vka_tail_settle`).
///
/// # Safety
///
/// `cmd` is a valid recording command buffer outside a render pass; `res` has `n` entries;
/// `push_compute` is null or readable for `push_size` bytes; caller does NOT hold `g_tmu`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_pool_prefetch_compute(
    cmd: *mut c_void,
    res: *const PnVkbRes,
    n: u32,
    fence: u64,
    _gw_seq: u64,
    push_compute: *const u8,
    push_size: usize,
    read_ubo: Option<unsafe extern "C" fn(addr: u64, size: u64, out: *mut c_void) -> c_int>,
    make_view: Option<
        unsafe extern "C" fn(
            id: c_int,
            cb: *mut c_void,
            dim: u8,
            storage: c_int,
            layout: *mut u32,
        ) -> u64,
    >,
) {
    if !pool_handles_enabled() || cmd.is_null() || res.is_null() || n == 0 {
        return;
    }
    let (Some(t), Some(tables), Some(make_view)) = (tex(), TABLES.get(), make_view) else {
        return;
    };
    if tables.set == 0 {
        return;
    }
    let [tex_slots, samp_slots, _] = tables.slots;
    // SAFETY: caller provides `n` valid `PnVkbRes` entries.
    let items = unsafe { from_raw_parts(res, n as usize) };
    PREFETCH_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        let PrefetchScratch {
            buf,
            candidates,
            cache,
            push_cache,
        } = &mut *scratch;
        let mut made = 0usize;
        for x in items {
            if made >= HANDLE_PREFETCH_CAP {
                break;
            }
            if x.desc != VK_DESC_UNIFORM_BUFFER {
                continue;
            }
            let mut push_slot: Option<(usize, PushCacheEntry)> = None;
            let mut ubo_slot: Option<(usize, HandleCacheEntry)> = None;
            let scan_bytes: &[u8] = if x.what == VKA_R_DRV && x.bank == DMSH_PUSH_BANK {
                if !push_compute.is_null() && push_size >= 4 {
                    // SAFETY: caller guarantees `push_compute` is readable for `push_size` bytes.
                    let push_bytes = unsafe {
                        from_raw_parts(push_compute, push_size.min(HANDLE_UBO_MAX_BYTES))
                    };
                    let hash = fnv1a64(push_bytes);
                    let slot = (hash as usize) & (PUSH_CACHE_SIZE - 1);
                    let pe = &push_cache[slot];
                    if pe.fence == fence && pe.bytes == push_bytes.len() && pe.hash == hash {
                        continue;
                    }
                    push_slot = Some((
                        slot,
                        PushCacheEntry {
                            fence,
                            bytes: push_bytes.len(),
                            hash,
                        },
                    ));
                    push_bytes
                } else {
                    continue;
                }
            } else if x.what == VKA_R_BUF
                && x.addr != 0
                && x.size >= 4
                && x.size <= HANDLE_UBO_MAX_BYTES as u64
                && let Some(read_fn) = read_ubo
            {
                let nbytes = x.size as usize;
                buf.resize(nbytes, 0);
                // SAFETY: `buf` is writable for `nbytes` bytes; `read_ubo` safely resolves
                // virtual pools and overlays deferred `OP_UPDATE_UB` / pending GPU writes.
                let clean = unsafe { read_fn(x.addr, x.size, buf.as_mut_ptr().cast()) != 0 };
                if clean {
                    let hash = fnv1a64(buf);
                    let slot = handle_cache_slot(x.addr, x.size);
                    let entry = &cache[slot];
                    if entry.addr == x.addr
                        && entry.bytes == x.size
                        && entry.fence == fence
                        && entry.hash == hash
                    {
                        continue;
                    }
                    ubo_slot = Some((
                        slot,
                        HandleCacheEntry {
                            addr: x.addr,
                            bytes: x.size,
                            fence,
                            hash,
                        },
                    ));
                }
                buf.as_slice()
            } else {
                continue;
            };
            if !has_any_pool_handle(scan_bytes, tex_slots, samp_slots) {
                if let Some((slot, pe)) = push_slot {
                    push_cache[slot] = pe;
                }
                if let Some((slot, e)) = ubo_slot {
                    cache[slot] = e;
                }
                continue;
            }
            candidates.clear();
            let remaining = HANDLE_PREFETCH_CAP - made;
            // Batch all candidate checks under a single `g_tmu` acquisition.
            // SAFETY: caller does not hold `g_tmu`.
            unsafe {
                (t.host.write_back.lock)(1);
                let slots0 = lock(&SLOTS[0]);
                for c in scan_bytes.chunks_exact(4) {
                    if candidates.len() >= remaining {
                        break;
                    }
                    let w = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                    let Some(id) = parse_pool_handle(w, tex_slots, samp_slots) else {
                        continue;
                    };
                    if slots0.live_image(id).is_some() {
                        continue;
                    }
                    let Some(r) = pn_vkb_reg_get(id as c_int).as_ref() else {
                        continue;
                    };
                    if r.img || r.t.serial == 0 || r.t.mem.is_null() {
                        continue;
                    }
                    let target = r.target();
                    // Skip MSAA targets (NVN 2D_MS = 5, 2D_MS_ARRAY = 6).
                    if target == 5 || target == 6 {
                        continue;
                    }
                    let format = r.format();
                    let layers = if r.has_v && (r.v.set & PnNvnTextureView::LAYERS) != 0 {
                        u32::from(r.v.layers)
                    } else {
                        0
                    };
                    let dim =
                        pn_tex_pool_placeholder_dim(false, target, format, layers, r.t.d.depth);
                    if !candidates.iter().any(|&(cid, _)| cid == id) {
                        candidates.push((id, dim));
                    }
                }
                drop(slots0);
                (t.host.write_back.lock)(0);
            }
            // `make_view` (`vka_tex_id_view`) handles `slot_put_locked` + `pool_write` (with `vka_tail_settle`).
            for (id, dim) in candidates.drain(..) {
                // SAFETY: `cmd` is valid and caller does not hold `g_tmu`.
                if unsafe { make_view(id as c_int, cmd, dim, 0, std::ptr::null_mut()) } != 0 {
                    made += 1;
                }
            }
            if made < HANDLE_PREFETCH_CAP {
                if let Some((slot, pe)) = push_slot {
                    push_cache[slot] = pe;
                }
                if let Some((slot, e)) = ubo_slot {
                    cache[slot] = e;
                }
            }
        }
    });
}

/// The slot of the sampled texture `id` holds the null view (`null`) or one of its image; `made`: the bytes of the image made
/// for a read of it, -1 = none was.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_pool_reads_slot(id: u32, null: bool, made: i64) {
    if reported().is_none() {
        return;
    }
    let mut reads = lock(&READS);
    reads.slot_holds(id, null);
    if let Ok(bytes) = u64::try_from(made) {
        reads.made(id, bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_path_flags_track_again_lost_and_aside_transitions() {
        let mut out = 0u32;
        while unsafe { pn_vkb_pool_next(&mut out) } {}
        assert!(!AGAIN_NONEMPTY.load(Acquire));
        assert!(!unsafe { pn_vkb_pool_next(&mut out) });

        pn_vkb_pool_again(42);
        assert!(AGAIN_NONEMPTY.load(Acquire));
        assert!(unsafe { pn_vkb_pool_next(&mut out) });
        assert_eq!(out, 42);
        assert!(!unsafe { pn_vkb_pool_next(&mut out) });
        assert!(!AGAIN_NONEMPTY.load(Acquire));

        let mut storage = false;
        let mut id = 0u32;
        while unsafe { pn_vkb_pool_next_lost(&mut storage, &mut id) } {}
        assert!(!LOST_NONEMPTY[0].load(Acquire));
        assert!(!LOST_NONEMPTY[1].load(Acquire));

        let fake_im = 0x1234_usize;
        assert!(lock(&SLOTS[0]).put(7, 99, fake_im as u64).is_some());
        image_lost(std::ptr::with_exposed_provenance(fake_im));
        assert!(LOST_NONEMPTY[0].load(Acquire));
        assert!(AGAIN_NONEMPTY.load(Acquire));
        assert!(unsafe { pn_vkb_pool_next_lost(&mut storage, &mut id) });
        assert!(!storage);
        assert_eq!(id, 7);

        // Simulate rest-view failure putting slot 7 aside.
        {
            let mut s = lock(&SLOTS[0]);
            s.still_lost(7);
            STILL_LOST[0].store(true, Release);
        }
        assert!(!unsafe { pn_vkb_pool_next_lost(&mut storage, &mut id) });
        assert!(LOST_NONEMPTY[0].load(Acquire), "aside slot re-armed");
        assert!(unsafe { pn_vkb_pool_next_lost(&mut storage, &mut id) });
        assert_eq!(id, 7);
        assert!(!unsafe { pn_vkb_pool_next_lost(&mut storage, &mut id) });
        assert!(!LOST_NONEMPTY[0].load(Acquire));
        while unsafe { pn_vkb_pool_next(&mut id) } {}
        assert!(!AGAIN_NONEMPTY.load(Acquire));
    }

    #[test]
    fn baked_lightmap_detection_is_generic_and_strict() {
        let base = PnNvnTexDesc {
            target: NVN_TEXTURE_TARGET_2D,
            format: NVN_FORMAT_RGTC2_UNORM,
            flags: 0,
            samples: 1,
            width: 512,
            height: 512,
            depth: 1,
            levels: 1,
            stride: 0,
            pkg_block_h: 0,
        };
        assert!(is_baked_lightmap_desc(false, true, &base));
        // IMAGE flag is also accepted.
        assert!(is_baked_lightmap_desc(
            false,
            true,
            &PnNvnTexDesc {
                flags: NVN_TEXTURE_FLAGS_IMAGE,
                ..base
            }
        ));
        // 3-layer BC6H / BC7 2D arrays are accepted at any size.
        for fmt in [NVN_FORMAT_BPTC_UFLOAT, NVN_FORMAT_BPTC_UNORM] {
            let arr = PnNvnTexDesc {
                target: NVN_TEXTURE_TARGET_2D_ARRAY,
                format: fmt,
                depth: 3,
                width: 256,
                height: 128,
                ..base
            };
            assert!(is_baked_lightmap_desc(false, true, &arr));
            assert!(!is_baked_lightmap_desc(
                false,
                true,
                &PnNvnTexDesc { depth: 4, ..arr }
            ));
        }
        // Reject image registrations, missing memory, mipmaps, MSAA, wrong target/format/flags.
        assert!(!is_baked_lightmap_desc(true, true, &base));
        assert!(!is_baked_lightmap_desc(false, false, &base));
        assert!(!is_baked_lightmap_desc(
            false,
            true,
            &PnNvnTexDesc { levels: 2, ..base }
        ));
        assert!(!is_baked_lightmap_desc(
            false,
            true,
            &PnNvnTexDesc { samples: 2, ..base }
        ));
        assert!(!is_baked_lightmap_desc(
            false,
            true,
            &PnNvnTexDesc {
                flags: 0x10,
                ..base
            }
        ));
        assert!(!is_baked_lightmap_desc(
            false,
            true,
            &PnNvnTexDesc {
                format: NVN_FORMAT_BPTC_UNORM,
                ..base
            }
        ));
    }

    #[test]
    fn deferred_live_slot_swap_and_zombie_expiry_rules() {
        let s = SlotShape {
            target: NVN_TEXTURE_TARGET_2D,
            format: NVN_FORMAT_RGTC2_UNORM,
            width: 256,
            height: 256,
            depth: 1,
            levels: 1,
        };
        assert!(should_defer_live_slot_swap(
            true, false, false, 10, 20, false, false, s, s
        ));
        assert!(!should_defer_live_slot_swap(
            false, false, false, 10, 20, false, false, s, s
        ));
        assert!(!should_defer_live_slot_swap(
            true, true, false, 10, 20, false, false, s, s
        ));
        assert!(!should_defer_live_slot_swap(
            true, false, true, 10, 20, false, false, s, s
        ));
        assert!(!should_defer_live_slot_swap(
            true, false, false, 10, 10, false, false, s, s
        ));
        assert!(!should_defer_live_slot_swap(
            true, false, false, 10, 20, true, false, s, s
        ));
        assert!(!should_defer_live_slot_swap(
            true, false, false, 10, 20, false, true, s, s
        ));
        let other = SlotShape { width: 512, ..s };
        assert!(!should_defer_live_slot_swap(
            true, false, false, 10, 20, false, false, s, other
        ));

        assert!(!deferred_matured(102, 100, 50, 50));
        assert!(!deferred_matured(103, 100, 49, 50));
        assert!(deferred_matured(103, 100, 50, 50));
        assert!(deferred_matured(104, 100, 0, 50));

        assert!(!zombie_matured(102, 100, 50, 50));
        assert!(zombie_matured(103, 100, 50, 50));
        assert!(zombie_matured(104, 100, 0, 50));

        assert_eq!(parse_pool_handle(0, 1024, 256), None);
        assert_eq!(parse_pool_handle(42, 1024, 256), None); // sid == 0 rejected
        assert_eq!(parse_pool_handle(42 | (5 << 20), 1024, 256), Some(42));
        assert_eq!(parse_pool_handle(1024 | (5 << 20), 1024, 256), None);
        assert_eq!(parse_pool_handle(42 | (256 << 20), 1024, 256), None);
        assert_ne!(fnv1a64(b"abcd"), fnv1a64(b"abce"));
        assert_eq!(fnv1a64(b"abcd"), fnv1a64(b"abcd"));
        assert_ne!(fnv1a64(b""), fnv1a64(b"\0"));
        assert_ne!(fnv1a64(b"12345678"), fnv1a64(b"12345679"));
        assert_ne!(fnv1a64(b"123456789abcdef"), fnv1a64(b"123456789abcdeg"));
        assert!(handle_cache_slot(0x1000, 64) < HANDLE_CACHE_SIZE);
        assert!(handle_cache_slot(u64::MAX, 65536) < HANDLE_CACHE_SIZE);
        assert!(!has_any_pool_handle(&0u32.to_le_bytes(), 1024, 64));
        assert!(has_any_pool_handle(
            &((1u32 << 20) | 5).to_le_bytes(),
            1024,
            64
        ));
    }

    #[test]
    fn slots_live_image_matches_put_lose_and_rest() {
        let mut s = Slots::new();
        assert_eq!(s.live_image(5), None);
        assert!(s.put(5, 100, 0x2000).is_some());
        assert_eq!(s.live_image(5), Some(0x2000));
        s.lose(0x2000, |_| {});
        assert!(s.lost(5));
        assert_eq!(s.live_image(5), None);
        assert!(s.put(5, 101, 0).is_some());
        assert_eq!(s.live_image(5), None);
        assert!(s.put(5, 102, 0x3000).is_some());
        assert_eq!(s.live_image(5), Some(0x3000));
    }
}
