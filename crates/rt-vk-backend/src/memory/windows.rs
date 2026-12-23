// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Windows over an NVN virtual pool: a range that lies in several placed segments as one range of a buffer, a sparse buffer over
//! their memory or a mirror its pieces are copied into. [`rt_memory::vwin`] has the why, and decides; here the buffers are made
//! and the binds and copies recorded.
//!
//! One lock covers the table and the buffers it names, also while a window's pieces are looked up and placed.

use super::vk::*;
use super::{Gpu, PnVkbMemHost, PnVkbPlaced};
use rt_config::PnLiveControls;
use rt_config::log::Hex;
use rt_memory::pool_policy::PnRamTier;
use rt_memory::vwin::{
    PN_MEM_VW_GRAN, PN_MEM_VW_MIRROR, PN_MEM_VW_SPARSE, PnVwAutoIn, PnVwCopy, PnVwMirrorPlan,
    PnVwPiece, Refusal, Window, Windows, decide_mirror, gran_up, rw_window_cap_for_tier,
};
use std::ffi::c_void;
use std::ops::{Deref, DerefMut};
use std::ptr::null;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicU32,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The table; and how many windows there are, how many hold writes of the GPU's that the memory has not, and how many mirrors are as
/// the memory is, for those who only ask that.
static TABLE: Mutex<Option<Windows>> = Mutex::new(None);
static OPEN: AtomicU32 = AtomicU32::new(0);
static DIRTY: AtomicU32 = AtomicU32::new(0);
static GATHERED: AtomicU32 = AtomicU32::new(0);

struct Table(MutexGuard<'static, Option<Windows>>);

fn table() -> Table {
    let mut held = TABLE.lock().unwrap_or_else(PoisonError::into_inner);
    held.get_or_insert_default();
    Table(held)
}

impl Deref for Table {
    type Target = Windows;

    fn deref(&self) -> &Windows {
        self.0.as_ref().expect("made with the lock")
    }
}

impl DerefMut for Table {
    fn deref_mut(&mut self) -> &mut Windows {
        self.0.as_mut().expect("made with the lock")
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        OPEN.store(self.wins.len() as u32, Release);
        DIRTY.store(self.dirty_count(), Release);
        GATHERED.store(self.gathered_count(), Release);
    }
}

fn any_dirty() -> bool {
    DIRTY.load(Acquire) > 0
}

/// Why a window's pieces are not its own now.
enum Stopped {
    /// The driver cannot bind them: a mirror can take them.
    Granule,
    Other,
}

/// A mirror's buffer and its memory.
struct Mirror {
    buffer: u64,
    memory: u64,
}

fn mib(bytes: u64) -> u64 {
    bytes >> 20
}

impl Gpu {
    /// What decides about a mirror for this range now.
    fn question(&self, live: Option<&PnLiveControls>, sparse: bool, writes: bool) -> PnVwAutoIn {
        // SAFETY: plain queries.
        unsafe {
            PnVwAutoIn {
                vmirror_live: live.map_or(-1, |l| l.vmirror.load(Relaxed)),
                sparse_ok: sparse,
                is_replay_thread: (self.mem.on_replay_thread)(),
                is_rw: writes,
                mem_strategy: (self.mem.strategy)(),
                ram_tier: (self.mem.ram_tier)(),
                sparse_refused: false,
            }
        }
    }

    fn sparse_ok(&self) -> bool {
        // SAFETY: a plain query.
        unsafe { (self.mem.sparse_ok)() }
    }

    fn hung(&self) -> bool {
        // SAFETY: a plain query.
        unsafe { (self.mem.hung)() != 0 }
    }

    /// The run of physical memory behind `addr` in a virtual pool: its bytes, at most `len`, and where it is.
    fn pool_run(&self, addr: u64, len: u64) -> (u64, u64) {
        let mut physical = 0;
        // SAFETY: room for one address.
        let run = unsafe { (self.mem.pool_run)(addr, len, &mut physical) };
        (run, physical)
    }

    /// The pieces of physical memory behind `[lo, hi)`, each inside one segment, by virtual address.
    fn pieces(&self, t: &mut Windows, lo: u64, hi: u64) {
        let mut at = lo;
        while at < hi {
            let (run, physical) = self.pool_run(at, hi - at);
            if run == 0 {
                at += 4096; // nothing mapped here
                continue;
            }
            let why = c"a buffer in an NVN virtual pool".as_ptr();
            // SAFETY: an address of the game's, not read here.
            unsafe { (self.mem.need)(physical as *const c_void, run, why) };
            let mut done = 0;
            while done < run {
                let mut s = PnVkbPlaced::default();
                // SAFETY: room for the answer.
                if !unsafe { (self.mem.placed)(physical + done, &mut s) } {
                    break; // not placed: it stays unbound
                }
                let n = (s.end - s.offset).min(run - done);
                if s.shadow {
                    // SAFETY: a note to the replay.
                    unsafe { (self.mem.reads)(physical + done, n) };
                }
                let piece = PnVwPiece {
                    v: at + done,
                    n,
                    mem: s.memory,
                    moff: s.offset,
                    msize: s.end,
                    buf: s.buffer,
                };
                t.piece_phys(piece, physical + done);
                done += n;
            }
            at += run;
        }
    }

    /// Makes window `w`'s pieces current; a sparse one's binds of what changed are queued.
    fn sync(&self, t: &mut Windows, w: usize) -> Result<(), Stopped> {
        static REFUSED: AtomicU32 = AtomicU32::new(0);
        static SAID: AtomicU32 = AtomicU32::new(0);
        let mut generation = (0, 0);
        // Read before the pieces: a change while they are looked up makes the next call look again.
        // SAFETY: room for both.
        unsafe { (self.mem.generations)(&mut generation.0, &mut generation.1) };
        if !t.stale(w, generation) {
            return Ok(());
        }
        let (lo, hi) = (t.wins[w].lo, t.wins[w].hi);
        self.pieces(t, lo, hi);
        if let Err(why) = t.commit(w, generation) {
            let granule = matches!(why, Refusal::Granule(_));
            if REFUSED.fetch_add(1, Relaxed) < 6 {
                let then = if granule {
                    "demotion to mirror pending"
                } else {
                    "the range stays cut at its first run"
                };
                let why = why.text(&t.wins[w], &t.staged);
                self.red(format!(
                    "virtual window {lo:#x}+{:#x}: {why}: {then}",
                    hi.wrapping_sub(lo)
                ));
            }
            return Err(if granule {
                Stopped::Granule
            } else {
                Stopped::Other
            });
        }
        let win = &t.wins[w];
        for b in &t.binds {
            // SAFETY: the window's buffer, and a segment's memory or none.
            unsafe { (self.mem.sparse_bind)(win.buf, b.off, b.size, b.mem, b.moff) };
        }
        if (!t.binds.is_empty() || win.mirror) && SAID.fetch_add(1, Relaxed) < 16 {
            self.log(format!(
                "virtual window {lo:#x}+{:#x}: its pieces of physical memory {} ({} binds)",
                hi.wrapping_sub(lo),
                if win.mirror {
                    "copied into a mirror buffer"
                } else {
                    "bound as one buffer"
                },
                t.binds.len()
            ));
        }
        Ok(())
    }

    fn buffer(&self, size: u64, flags: u32) -> Result<u64, i32> {
        let mut buffer = 0;
        let info = BufferInfo::new(size, flags);
        // SAFETY: a complete description and room for the handle.
        match unsafe { (self.vk.create_buffer)(self.device, &info, null(), &mut buffer) } {
            0 => Ok(buffer),
            r => Err(r),
        }
    }

    fn requirements(&self, buffer: u64) -> Requirements {
        let mut needs = Requirements::default();
        // SAFETY: a buffer of the device's and room for the answer.
        unsafe { (self.vk.requirements)(self.device, buffer, &mut needs) };
        needs
    }

    /// Whether `types` have the memory type of placed memory, and which it is.
    fn guest_type(&self, types: u32) -> Option<u32> {
        // SAFETY: a plain query.
        let guest = unsafe { (self.mem.guest_type)() };
        (guest != u32::MAX && types >> guest & 1 != 0).then_some(guest)
    }

    fn memory_type(&self, types: u32, want: u32) -> Option<u32> {
        // SAFETY: a plain query.
        let found = unsafe { (self.host.memory_type)(types, want, 0) };
        (found != u32::MAX).then_some(found)
    }

    /// A buffer for a mirror of `[lo, hi)`; `reuse`: in the place of a window there is already.
    fn mirror(
        &self,
        t: &Windows,
        (lo, hi): (u64, u64),
        plan: &PnVwMirrorPlan,
        reuse: bool,
        (writes, tier): (bool, PnRamTier),
    ) -> Option<Mirror> {
        static TOO_LARGE: AtomicI32 = AtomicI32::new(0);
        static REFUSED: AtomicI32 = AtomicI32::new(0);
        static NO_BUFFER: AtomicI32 = AtomicI32::new(0);
        static NO_MEMORY: AtomicI32 = AtomicI32::new(0);
        static ACTIVE: AtomicBool = AtomicBool::new(false);
        let (size, cap) = (hi.wrapping_sub(lo), plan.mirror_cap_bytes);
        let most = rw_window_cap_for_tier(tier);
        if writes && size > most {
            self.red_once(&TOO_LARGE, || {
                format!(
                    "virtual windows: RW mirror {lo:#x}+{size:#x} exceeds per-window cap {} MiB",
                    mib(most)
                )
            });
            return None;
        }
        let admitted = if reuse {
            t.admit_mirror_cap(lo, hi, cap)
        } else {
            t.admit_with_cap(lo, hi, PN_MEM_VW_MIRROR, cap)
        };
        if let Err(why) = admitted {
            self.red_once(&REFUSED, || refused(why));
            return None;
        }
        let buffer = match self.buffer(size, 0) {
            Ok(buffer) => buffer,
            Err(r) => {
                self.red_once(&NO_BUFFER, || {
                    format!("virtual window: vkCreateBuffer {r} ({size} bytes): a range stays cut at its first run")
                });
                return None;
            }
        };
        let needs = self.requirements(buffer);
        let kind = self
            .memory_type(needs.types, MEMORY_DEVICE_LOCAL)
            .or_else(|| self.guest_type(needs.types))
            .or_else(|| self.memory_type(needs.types, 0));
        let mut memory = 0;
        // SAFETY: a complete description and room for the handle; the buffer and the memory are new.
        let made = kind.is_some_and(|kind| unsafe {
            let info = AllocateInfo::new(needs.size, kind);
            (self.vk.allocate)(self.device, &info, null(), &mut memory) == 0
                && (self.vk.bind_buffer)(self.device, buffer, memory, 0) == 0
        });
        if !made {
            self.red_once(&NO_MEMORY, || {
                format!(
                    "virtual window: no mirror memory of {} bytes: a range stays cut at its first run",
                    needs.size
                )
            });
            self.destroy(Mirror { buffer, memory }, true);
            return None;
        }
        if plan.auto_triggered && !ACTIVE.swap(true, Relaxed) {
            self.log(format!(
                "virtual window: auto-mirror active (cap {} MiB)",
                mib(cap)
            ));
        }
        Some(Mirror { buffer, memory })
    }

    /// `memory_first`: before the buffer bound to it.
    fn destroy(&self, m: Mirror, memory_first: bool) {
        // SAFETY: both are this module's own and were never used.
        unsafe {
            let free = || {
                if m.memory != 0 {
                    (self.vk.free)(self.device, m.memory, null());
                }
            };
            if memory_first {
                free();
            }
            (self.vk.destroy_buffer)(self.device, m.buffer, null());
            if !memory_first {
                free();
            }
        }
    }

    /// A new window over `[lo, hi)`: a sparse buffer where that is possible, else a mirror.
    fn open(
        &self,
        t: &mut Windows,
        (lo, hi): (u64, u64),
        sparse: bool,
        question: &PnVwAutoIn,
        plan: &PnVwMirrorPlan,
    ) -> Option<usize> {
        static ALIGNMENT: AtomicI32 = AtomicI32::new(0);
        static NO_BUFFER: AtomicI32 = AtomicI32::new(0);
        static REFUSED: AtomicI32 = AtomicI32::new(0);
        let mut plan = *plan;
        let admitted = t.admit_with_cap(lo, hi, PN_MEM_VW_SPARSE, plan.mirror_cap_bytes);
        if sparse && let Err(why) = admitted {
            self.red_once(&REFUSED, || refused(why));
        } else if sparse {
            match self.buffer(hi.wrapping_sub(lo), BUFFER_SPARSE) {
                Ok(buffer) => {
                    let needs = self.requirements(buffer);
                    let aligned = needs.alignment != 0 && PN_MEM_VW_GRAN % needs.alignment == 0;
                    if aligned && self.guest_type(needs.types).is_some() {
                        return Some(t.add(lo, hi, PN_MEM_VW_SPARSE, buffer));
                    }
                    self.red_once(&ALIGNMENT, || {
                        // SAFETY: a plain query.
                        let guest = unsafe { (self.mem.guest_type)() };
                        format!(
                            "virtual window: sparse buffer needs alignment {}, memory types {} (guest type {guest} at {PN_MEM_VW_GRAN})",
                            needs.alignment,
                            Hex(needs.types.into())
                        )
                    });
                    self.destroy(Mirror { buffer, memory: 0 }, false);
                }
                Err(r) => self.red_once(&NO_BUFFER, || {
                    format!(
                        "virtual window: vkCreateBuffer {r} ({} bytes): sparse refused",
                        hi.wrapping_sub(lo)
                    )
                }),
            }
            plan = decide_mirror(&PnVwAutoIn {
                sparse_refused: true,
                ..*question
            });
        }
        if !plan.allow_mirror {
            return None;
        }
        let of = (question.is_rw, question.ram_tier);
        let mirror = self.mirror(t, (lo, hi), &plan, false, of)?;
        Some(t.add(lo, hi, PN_MEM_VW_MIRROR, mirror.buffer))
    }

    /// Makes a sparse window whose pieces the driver cannot bind a mirror; its buffer goes once the GPU is done with it.
    fn demote(
        &self,
        t: &mut Windows,
        w: usize,
        plan: &PnVwMirrorPlan,
        of: (bool, PnRamTier),
    ) -> bool {
        let range = (t.wins[w].lo, t.wins[w].hi);
        let Some(mirror) = self.mirror(t, range, plan, true, of) else {
            return false;
        };
        let Some(old) = t.demote_to_mirror(w, mirror.buffer).filter(|&b| b != 0) else {
            self.destroy(mirror, false);
            return false;
        };
        let gone = Box::new(Retired {
            gpu: *self,
            buffer: old,
        });
        // SAFETY: the callback takes what it is given here, once.
        unsafe {
            let fence = (self.host.retire_fence)();
            (self.host.after)(fence, Some(retired), Box::into_raw(gone).cast());
        }
        true
    }

    fn copies(&self, cmd: Handle, to: u64, copies: &[PnVwCopy]) {
        for c in copies {
            // SAFETY: the segments' buffers and the mirror's, inside their sizes.
            unsafe {
                if c.src == 0 {
                    (self.vk.cmd_fill)(cmd, to, c.dst_off, c.size, 0);
                } else {
                    let part = BufferCopy {
                        from: c.src_off,
                        to: c.dst_off,
                        size: c.size,
                    };
                    (self.vk.cmd_copy)(cmd, c.src, to, 1, &part);
                }
            }
        }
    }

    /// Mirror `w` is copied in the upload batch that is open, once in each. False: there is none to record into.
    fn copy(&self, t: &mut Windows, w: usize) -> bool {
        // SAFETY: a plain query.
        let batch = unsafe { (self.host.upload.batches)() };
        if t.plan_copies(w, batch) == 0 {
            return true;
        }
        // SAFETY: this thread records uploads; the batch is ended below.
        let cmd = unsafe { (self.mem.batch_begin)() };
        if cmd.is_null() {
            return false;
        }
        self.barrier(cmd, line!());
        self.copies(cmd, t.wins[w].buf, &t.copies);
        // SAFETY: as above.
        unsafe { (self.mem.batch_end)() };
        t.copied(w, batch);
        true
    }

    /// What shaders wrote into mirrors goes back into the memory behind them.
    fn scatter(&self, t: &mut Windows, cmd: Handle) {
        if t.plan_scatter_all() == 0 {
            return;
        }
        let barrier = |from, to, b: MemoryBarrier| {
            // SAFETY: a command buffer being recorded, outside a render pass.
            unsafe {
                (self.vk.cmd_barrier)(cmd, from, to, 0, 1, &b, 0, null(), 0, null());
            }
        };
        let written = MemoryBarrier::new(ACCESS_SHADER_WRITE, ACCESS_TRANSFER_READ);
        barrier(STAGE_SHADERS, STAGE_TRANSFER, written);
        for (s, &from) in t.scatters.iter().zip(&t.scatter_srcs) {
            let part = BufferCopy {
                from: s.src_off,
                to: s.dst_off,
                size: s.size,
            };
            // SAFETY: the mirror's buffer and a segment's, inside their sizes; a note to the replay.
            unsafe {
                (self.vk.cmd_copy)(cmd, from, s.dst_buf, 1, &part);
                if s.phys_addr != 0 {
                    (self.host.storage_written)(s.phys_addr, s.size);
                }
            }
        }
        let copied = MemoryBarrier::new(ACCESS_TRANSFER_WRITE, ACCESS_MEMORY);
        barrier(STAGE_TRANSFER, STAGE_ALL, copied);
    }

    /// Mirror `w` is filled in the commands being recorded.
    fn gather(&self, t: &mut Windows, w: usize, cmd: Handle) {
        if t.plan_gather(w) == 0 {
            return;
        }
        self.barrier(cmd, line!());
        self.copies(cmd, t.wins[w].buf, &t.copies);
        self.barrier(cmd, line!());
        t.mark_gathered(w);
    }
}

fn refused(why: Refusal) -> String {
    let why = why.text(&Window::default(), &[]);
    format!("virtual windows: {why}, a range stays cut at its first run")
}

/// A buffer the GPU may still use.
struct Retired {
    gpu: Gpu,
    buffer: u64,
}

unsafe extern "C" fn retired(it: *mut c_void) {
    // SAFETY: made by `Gpu::demote`, given once.
    let it = unsafe { Box::from_raw(it.cast::<Retired>()) };
    let (buffer, memory) = (it.buffer, 0);
    it.gpu.destroy(Mirror { buffer, memory }, false);
}

fn live() -> Option<&'static PnLiveControls> {
    let (_, dev) = crate::texture::replay()?;
    // SAFETY: null or the process's own.
    unsafe { dev.live.as_ref() }
}

/// Whether a mirror holds writes of the GPU's that the memory has not.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_win_any_dirty() -> bool {
    any_dirty()
}

/// The memory may have changed: no mirror is as it is any more. What shaders wrote into them is to be flushed first.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_win_outdated() {
    if GATHERED.load(Acquire) != 0 {
        table().invalidate_gathered();
    }
}

/// Records into `cmd` that what shaders wrote into mirrors goes back into the memory.
///
/// # Safety
/// `mem` lives as long as the process; `cmd` is null or being recorded by this thread, outside a render pass.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_win_flush(mem: *const PnVkbMemHost, cmd: *mut c_void) {
    if cmd.is_null() || !any_dirty() {
        return;
    }
    // SAFETY: as documented.
    if let Some(gpu) = Gpu::new(unsafe { &*mem }) {
        gpu.scatter(&mut table(), cmd);
    }
}

/// Before a draw or dispatch uses `[addr, addr + len)` of a virtual pool. With `cmd`: what its mirror needs is recorded. Without:
/// whether something would be, as that ends the render pass.
///
/// # Safety
/// As for [`pn_vkb_win_flush`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_win_prepare(
    mem: *const PnVkbMemHost,
    cmd: *mut c_void,
    addr: u64,
    len: u64,
    writes: bool,
) -> bool {
    // SAFETY: as documented; a plain query.
    let in_one = unsafe { ((*mem).in_one)(addr, len) };
    // Most storage buffers of most games: nothing below would do anything for them.
    if in_one && !any_dirty() && OPEN.load(Acquire) == 0 {
        return false;
    }
    // SAFETY: as documented.
    let Some(gpu) = Gpu::new(unsafe { &*mem }) else {
        return false;
    };
    if len == 0 || gpu.hung() {
        return false;
    }
    let sparse = gpu.sparse_ok();
    let question = gpu.question(live(), sparse, writes);
    let plan = decide_mirror(&question);
    if !sparse && !plan.allow_mirror {
        return false;
    }
    let only_asked = cmd.is_null();
    if only_asked && any_dirty() {
        return true;
    }
    // Without a window, and none needed: placed in one segment, in no virtual pool, or one run of it.
    let needs_none = || {
        let (mut buffer, mut offset) = (0, 0);
        in_one
            || gpu.pool_run(addr, 1).0 == 0
            // SAFETY: room for both answers.
            || unsafe { (gpu.host.gpu_run)(addr, len, &mut buffer, &mut offset) } >= len
    };
    let known = table().find(addr, len).is_some();
    if !known && needs_none() {
        if !only_asked && any_dirty() {
            gpu.scatter(&mut table(), cmd);
        }
        return false;
    }
    let most = rw_window_cap_for_tier(question.ram_tier);
    let mut t = table();
    let mut found = t.find(addr, len);
    if found.is_none() {
        if only_asked {
            return writes && !sparse && plan.allow_mirror && gran_up(len) <= most;
        }
        let range = (addr, addr.wrapping_add(gran_up(len)));
        found = gpu.open(&mut t, range, sparse, &question, &plan);
    }
    let dirty = t.dirty_count() > 0;
    let mirror = found.filter(|&w| {
        let win = &t.wins[w];
        win.mirror
            && (writes || win.rw_active || dirty)
            && (!writes || win.hi.wrapping_sub(win.lo) <= most)
    });
    let Some(w) = mirror else {
        if !only_asked && dirty {
            gpu.scatter(&mut t, cmd);
        }
        return false;
    };
    if only_asked {
        return t.need_gather(w, writes);
    }
    if dirty {
        gpu.scatter(&mut t, cmd);
    }
    if gpu.sync(&mut t, w).is_ok() && !t.wins[w].pieces.is_empty() && t.need_gather(w, writes) {
        gpu.gather(&mut t, w, cmd);
    }
    false
}

/// `[addr, addr + len)` of a virtual pool as one range of a window's buffer, `*buffer` at `*offset`: `len`; or 0, where that is
/// not possible.
///
/// # Safety
/// `mem` lives as long as the process; both answers are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_win_run(
    mem: *const PnVkbMemHost,
    addr: u64,
    len: u64,
    writes: bool,
    buffer: *mut u64,
    offset: *mut u64,
) -> u64 {
    // SAFETY: as documented.
    let Some(gpu) = Gpu::new(unsafe { &*mem }) else {
        return 0;
    };
    let sparse = gpu.sparse_ok();
    let mut question = gpu.question(live(), sparse, writes);
    let plan = decide_mirror(&question);
    if !sparse && !plan.allow_mirror || len == 0 || gpu.hung() {
        return 0;
    }
    let mut t = table();
    let found = t.find(addr, len).or_else(|| {
        let range = (addr, addr.wrapping_add(gran_up(len)));
        gpu.open(&mut t, range, sparse, &question, &plan)
    });
    let Some(w) = found else { return 0 };
    // For a window that is a mirror already, or becomes one below: sparse was refused for it.
    question.sparse_refused = true;
    let instead = decide_mirror(&question);
    let win = &t.wins[w];
    if win.mirror && !(instead.allow_mirror || win.rw_active || win.gathered) {
        return 0;
    }
    let tier = question.ram_tier;
    if win.mirror && writes && win.hi.wrapping_sub(win.lo) > rw_window_cap_for_tier(tier) {
        return 0;
    }
    let mut now = gpu.sync(&mut t, w);
    if matches!(now, Err(Stopped::Granule))
        && instead.allow_mirror
        && gpu.demote(&mut t, w, &instead, (writes, tier))
    {
        now = gpu.sync(&mut t, w);
    }
    let win = &t.wins[w];
    let (mirror, gathered) = (win.mirror, win.gathered);
    if now.is_err() || win.pieces.is_empty() || mirror && writes && !gathered {
        return 0;
    }
    if mirror && !gathered && !gpu.copy(&mut t, w) {
        return 0;
    }
    if mirror && writes {
        t.mark_dirty(w, addr, len);
    }
    // SAFETY: as documented.
    unsafe {
        *buffer = t.wins[w].buf;
        *offset = addr - t.wins[w].lo;
    }
    len
}
