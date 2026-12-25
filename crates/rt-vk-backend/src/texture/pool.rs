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

use super::vk::*;
use super::{PnVkbTexDevice, Tex, lock, tex};
use rt_pso::{PN_PSO_PFB_EARLY, PN_PSO_PFB_VTX_STORES};
use rt_texture::image::PnTexImg;
use rt_texture::pool::{
    Again, READS_BYTES, READS_RING, Reads, Rest, Slots, table_sizes, vertex_reports,
};
use std::ffi::c_void;
use std::ptr::{from_ref, null};
use std::slice::from_raw_parts;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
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
/// The submission being recorded reads the pool.
static READING: AtomicBool = AtomicBool::new(false);
/// The places of [`READS`] that hold what a tail read of which the replay said that it does not read the pool.
static UNMARKED: [AtomicBool; READS_RING] = [const { AtomicBool::new(false) }; READS_RING];
/// The slots of the sampled images and of the storage images.
static SLOTS: [Mutex<Slots>; 2] = [const { Mutex::new(Slots::new()) }; 2];
/// The texture IDs registered anew, and those whose slots are to be written again.
static AGAIN: Mutex<Again> = Mutex::new(Again::new());

/// An image that has another `VkImage`, which the GPU has yet to fill: the slots that name it keep the one before.
struct Late {
    im: usize,
    /// The image that has the `VkImage` the slots name, with its views.
    old: usize,
    /// The fence of the submission that fills the new one.
    ready: u64,
}

static LATE: Mutex<Vec<Late>> = Mutex::new(Vec::new());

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
    (true, None)
}

/// The slots that name `im` wait no longer: the image that has the `VkImage` they name goes.
pub(super) fn slots_go_on(im: *const PnTexImg) -> Option<*mut PnTexImg> {
    let mut late = lock(&LATE);
    let at = late.iter().position(|l| l.im == im.addr())?;
    Some(std::ptr::with_exposed_provenance_mut(
        late.swap_remove(at).old,
    ))
}

/// An image whose new `VkImage` is filled, now that `done` is.
pub(super) fn slots_ready(done: u64) -> Option<*mut PnTexImg> {
    let late = lock(&LATE);
    let l = late.iter().find(|l| l.ready <= done)?;
    Some(std::ptr::with_exposed_provenance_mut(l.im))
}

/// The views of `im` go: the slots that hold one are written again at the next submission.
pub(super) fn image_lost(im: *const PnTexImg) {
    let mut again = lock(&AGAIN);
    for slots in &SLOTS {
        lock(slots).lose(im.addr() as u64, |id| again.add(id));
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
    lock(&AGAIN).add(id);
}

/// The next such texture, in the order they came. false: that was all.
///
/// # Safety
///
/// `id` has room for one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_pool_next(id: *mut u32) -> bool {
    let next = lock(&AGAIN).take();
    if let Some(next) = next {
        // SAFETY: as documented.
        unsafe { *id = next };
    }
    next.is_some()
}

/// Whether slot `id` of the table of sampled or storage (`storage`) images is to be written: it is to hold `view` of the
/// image `im` (0: of none that goes) and holds another, which `old` takes (0: none known). Not while the GPU has yet to fill
/// that image and the slot names the one it had before ([`slots_wait`]).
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
    let mut slots = lock(&SLOTS[usize::from(storage)]);
    let waits = slots.holds(id, im) && lock(&LATE).iter().any(|l| l.im as u64 == im);
    let held = if waits { None } else { slots.put(id, view, im) };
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
        if let Some(lost) = lock(slots).next_lost() {
            // SAFETY: as documented.
            unsafe { (*storage, *id) = (table == 1, lost) };
            return true;
        }
    }
    SLOTS.iter().for_each(|slots| lock(slots).again());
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
    let mut slots = lock(&SLOTS[usize::from(storage)]);
    if slots.put(id, view, 0).is_none() {
        slots.still_lost(id);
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
    let (k, bytes) = lock(&READS).place(fence, ids)?;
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
                    lock(&AGAIN).add(id);
                }
            }
        }
        reads.free(k);
    }
    let report = reads.report();
    drop(reads);
    crate::tail::unmarked_reads(&unmarked);
    if let Some(line) = report {
        t.log(line);
    }
}

/// Whether the image of `id` is to be made for a read, as its slot is written now.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_pool_reads_wanted(id: u32) -> bool {
    reported().is_some() && lock(&READS).take_wanted(id)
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
