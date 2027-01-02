// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The shadow buffer pool: guest memory on a GPU that cannot be given the guest's own pages (no placed maps, no exported memory).
//! Each segment has a buffer in memory the host sees (a slab). What the GPU will read is copied there before each submission, and
//! what the GPU wrote is copied back when its fence is done.
//!
//! Most of a slab does not change between submissions, so its chunks of 256 KiB are write-protected ([`rt_memory::dirty`]) and
//! only copied when a page was written. A chunk written in [`HOT_AFTER`] submissions in a row is left unprotected, since the
//! faults would cost more than the copies; it is copied for every submission until it is tried again after [`COOL_AFTER`].
//!
//! What a shader writes into a storage buffer is not known, only that it may be anything in it, and the CPU may write beside it
//! meanwhile. A chunk with such a buffer keeps what the guest's memory and the slab last had in common ([`Chunk::common`]), and
//! only what differs from it in the slab is copied back.
//!
//! The CPU may write into a page the GPU still works on, and the next submission reads that. So the page is copied then too, but
//! for the bytes that are the GPU's ([`Slab::beside`]).
//!
//! The memory is coherent, or cached and not coherent (`DM_VK_SHADOW_CACHED`): then the host's writes are flushed, and its reads
//! invalidated first.

#[cfg(any(target_os = "android", feature = "c-shadow"))]
mod host;

use super::segment::{Device, PnVkbSegDevice};
use super::vk::*;
use crate::texture::PnVkbFn;
use rt_config::log::{Hex, log};
use rt_memory::dirty;
use rt_memory::virtual_pools::{pn_mem_vp_any_pool, pn_mem_vp_run, pn_mem_vp_touches};
use std::ffi::c_void;
use std::ops::Range;
use std::ptr::{
    copy_nonoverlapping, from_ref, null, with_exposed_provenance, with_exposed_provenance_mut,
    without_provenance, without_provenance_mut,
};
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

const PAGE: usize = 4096;
/// One bit of a chunk's masks each.
const CHUNK_PAGES: usize = 64;
const CHUNK: usize = CHUNK_PAGES * PAGE;
const HOT_AFTER: u32 = 4;
const COOL_AFTER: u32 = 60;
/// A longer read has no known end.
const LONGEST_READ: u64 = 16 << 20;

/// The device, and what the pool asks the host for. No callback may be null.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbShadowHost {
    pub device: PnVkbSegDevice,
    /// `vkFlushMappedMemoryRanges`, `vkInvalidateMappedMemoryRanges`
    pub flush: PnVkbFn,
    pub invalidate: PnVkbFn,
    /// `nonCoherentAtomSize`
    pub atom: u64,
    /// How many pages of the range the guest has not mapped.
    pub guest_unmapped: unsafe extern "C" fn(at: usize, len: usize) -> u64,
    /// Copies guest memory, with zeros for what is not mapped.
    pub guest_read: unsafe extern "C" fn(to: *mut c_void, at: usize, len: usize) -> u64,
    /// The host is about to write guest memory: write protection goes.
    pub guest_write: unsafe extern "C" fn(at: *mut c_void, len: usize),
}

// SAFETY: the device's handles and tables, and functions, all for any thread.
unsafe impl Send for PnVkbShadowHost {}

/// A segment's copy.
#[derive(Clone, Copy, Debug)]
pub struct Segment {
    pub buffer: u64,
    pub memory: u64,
    /// The buffer's device address, 0 on a device without them.
    pub address: u64,
    pub mapped: *mut u8,
}

/// What the pool did since the start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Now.
    pub slabs: u64,
    pub hot_chunks: u64,
    pub syncs: u64,
    /// Slabs a sync passed over whole, since nothing was written anywhere.
    pub skipped: u64,
    /// Pages of 4 KiB copied for the GPU, and the time of all syncs.
    pub pages: u64,
    pub ns: u64,
    /// Per-phase sync timing split and re-protect counts.
    pub span_ns: u64,
    pub check_ns: u64,
    pub protect_ns: u64,
    pub cmp_ns: u64,
    pub copy_ns: u64,
    pub flush_ns: u64,
    pub unclean_slabs: u64,
    pub first_protect_calls: u64,
    pub reprotect_calls: u64,
    pub protect_batches: u64,
}

#[derive(Clone, Copy)]
enum ProtectKind {
    CopyOnly,
    First,
    CoolDown,
    Dirty(u64),
}

#[derive(Clone, Default)]
struct Chunk {
    /// Pages the GPU reads, and those whose copy has been made.
    active: u64,
    synced: u64,
    /// The tracker's clock when the chunk was last protected; none: it is not.
    stamp: Option<u64>,
    hot: bool,
    /// Submissions in a row: that found it written, or, of a hot one, since it became so.
    streak: u32,
    /// The last submission it was looked at for.
    epoch: u64,
    /// The newest of its pages' `written`.
    written: u64,
    /// Its bytes as they were last copied one way or the other, once a storage buffer in it was written; else empty.
    ///
    /// shortcut: kept until the slab goes, though no shader may write there any more; costs its size and one more copy a sync.
    common: Vec<u8>,
}

struct Slab {
    lo: usize,
    hi: usize,
    mapped: *mut u8,
    memory: u64,
    /// The memory's own size.
    size: u64,
    coherent: bool,
    /// True when the backing memory type has `MEMORY_HOST_CACHED` (safe for CPU comparison reads of `mapped`).
    cached: bool,
    chunks: Vec<Chunk>,
    /// Per page the fence of the last submission that writes it on the GPU.
    written: Vec<u64>,
    /// The GPU reads some of it, or all.
    active: bool,
    all: bool,
    /// The range that tracks it, null: none; refreshed when `dirty::changes()` moves.
    span: *const c_void,
    span_gen: usize,
    epoch: u64,
    /// The per-span `Range::latest` generation when every active page was synced and protected.
    clean: Option<u64>,
    /// The latest epoch in which `s.clean` fast-skipped the entire slab, so dirty chunks reset `streak` on the next visit.
    last_clean_epoch: u64,
}

// SAFETY: `mapped` lives as long as the slab; `span` is only handed back to the tracker.
unsafe impl Send for Slab {}

struct Pool {
    host: Option<PnVkbShadowHost>,
    /// By `lo`. Two overlap only while segments are joined.
    slabs: Vec<Slab>,
    /// What the submission being recorded writes, and what those under way do, with their fences.
    recorded: Vec<Range<u64>>,
    /// How many of `recorded` a part of the submission took to the GPU already ([`mark`]).
    marked: usize,
    under_way: Vec<(u64, Range<u64>)>,
    /// Counts the submissions.
    epoch: u64,
    /// Reusable scratch buffers to avoid per-sync allocations.
    flushes: Vec<MappedRange>,
    protect_ranges: Vec<(usize, usize)>,
    protect_ok: Vec<bool>,
    protect_chunks: Vec<(usize, ProtectKind, bool, u64, u64)>,
    merge_buf: Vec<u8>,
    stats: Stats,
}

// SAFETY: `flushes` is a cleared-per-sync scratch vector whose `MappedRange.next` is always null.
unsafe impl Send for Pool {}

static POOL: Mutex<Pool> = Mutex::new(Pool {
    host: None,
    slabs: Vec::new(),
    recorded: Vec::new(),
    marked: 0,
    under_way: Vec::new(),
    epoch: 1,
    flushes: Vec::new(),
    protect_ranges: Vec::new(),
    protect_ok: Vec::new(),
    protect_chunks: Vec::new(),
    merge_buf: Vec::new(),
    stats: Stats {
        slabs: 0,
        hot_chunks: 0,
        syncs: 0,
        skipped: 0,
        pages: 0,
        ns: 0,
        span_ns: 0,
        check_ns: 0,
        protect_ns: 0,
        cmp_ns: 0,
        copy_ns: 0,
        flush_ns: 0,
        unclean_slabs: 0,
        first_protect_calls: 0,
        reprotect_calls: 0,
        protect_batches: 0,
    },
});

fn pool() -> MutexGuard<'static, Pool> {
    POOL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The bits of the pages `first..=last` of a chunk.
fn bits(first: usize, last: usize) -> u64 {
    (!0 >> (CHUNK_PAGES - 1 - (last - first))) << first
}

/// The pages a range of a slab's bytes, not empty, lies in.
fn pages(bytes: &Range<usize>) -> (usize, usize) {
    (bytes.start / PAGE, (bytes.end - 1) / PAGE)
}

/// The slabs `[from, to)` lies in, each with its bytes of it.
fn within(
    slabs: &mut [Slab],
    from: u64,
    to: u64,
) -> impl Iterator<Item = (&mut Slab, Range<usize>)> {
    slabs
        .iter_mut()
        .take_while(move |s| (s.lo as u64) < to)
        .filter(move |s| s.hi as u64 > from)
        .map(move |s| {
            let start = (from as usize).max(s.lo) - s.lo;
            let end = to.min(s.hi as u64) as usize - s.lo;
            (s, start..end)
        })
}

fn end_of(at: u64, len: u64) -> u64 {
    at.saturating_add(len)
}

/// The physical memory `[at, end)` stands for, part by part: a slab is of physical memory, and the game may name it through a
/// virtual pool. What is not mapped there is left out: the GPU cannot have written it.
fn physical(mut at: u64, end: u64, mut each: impl FnMut(u64, u64)) {
    while at < end && pn_mem_vp_any_pool() {
        let mut to = 0;
        // SAFETY: writable.
        let run = unsafe { pn_mem_vp_run(at, end - at, &mut to) };
        if run != 0 {
            each(to, to + run);
            at += run;
        } else if pn_mem_vp_touches(at, 1) {
            at = (at | (PAGE as u64 - 1)) + 1;
        } else {
            break;
        }
    }
    if at < end {
        each(at, end);
    }
}

impl PnVkbShadowHost {
    /// Guest memory into a slab, which is only written: reading memory that is not cached crawls.
    fn read_guest(&self, to: *mut u8, at: usize, len: usize) {
        // SAFETY: a part of a live slab, and guest memory the host says is mapped.
        unsafe {
            if (self.guest_unmapped)(at, len) == 0 {
                copy_nonoverlapping(with_exposed_provenance(at), to, len);
            } else {
                (self.guest_read)(to.cast(), at, len);
            }
        }
    }

    /// A slab's bytes into the guest's mapped pages.
    fn write_guest(&self, at: usize, from: *const u8, len: usize) {
        // SAFETY: as `read_guest`.
        unsafe {
            (self.guest_write)(without_provenance_mut(at), len);
            if (self.guest_unmapped)(at, len) == 0 {
                return copy_nonoverlapping(from, with_exposed_provenance_mut(at), len);
            }
            let mut done = 0;
            while done < len {
                let page = (at + done) & !(PAGE - 1);
                let part = (page + PAGE - at).min(len) - done;
                if (self.guest_unmapped)(page, PAGE) == 0 {
                    let to = with_exposed_provenance_mut(at + done);
                    copy_nonoverlapping(from.add(done), to, part);
                }
                done += part;
            }
        }
    }

    /// The words of a slab that are no longer as in `common` into the guest's mapped pages, and into `common`. `at`: the guest's
    /// address of both, on a word, as is their length.
    ///
    /// Reads each page of `from` at most once (a later GPU write may be in flight), buffers changed mapped pages into `buf`,
    /// breaks `guest_write` runs on unchanged or unmapped pages, and merges words from the buffered snapshot.
    fn merge_guest(&self, at: usize, from: *const u8, common: &mut [u8], buf: &mut Vec<u8>) {
        if buf.len() < common.len() {
            buf.resize(common.len(), 0);
        }
        let mut done = 0;
        let mut run_start = 0usize;
        let mut run_off = 0usize;
        let mut run_len = 0usize;
        let flush_run =
            |run_start: usize, run_off: usize, run_len: usize, buf: &[u8], common: &mut [u8]| {
                if run_len == 0 {
                    return;
                }
                // SAFETY: every page in `[run_start, run_start + run_len)` passed `guest_unmapped == 0`.
                unsafe { (self.guest_write)(without_provenance_mut(run_start), run_len) };
                let mut off = 0;
                while off < run_len {
                    let plen = (PAGE - (run_start + off) % PAGE).min(run_len - off);
                    let page = run_start + off;
                    let buf_slice = &buf[run_off + off..run_off + off + plen];
                    let known = &mut common[run_off + off..run_off + off + plen];
                    for (i, (new, old)) in buf_slice
                        .chunks_exact(4)
                        .zip(known.chunks_exact(4))
                        .enumerate()
                    {
                        if new != old {
                            let word = |of: &[u8]| [of[0], of[1], of[2], of[3]];
                            // SAFETY: a word of the page.
                            unsafe { merge_word(page + 4 * i, word(new), word(old)) };
                        }
                    }
                    known.copy_from_slice(buf_slice);
                    off += plen;
                }
            };
        while done < common.len() {
            let len = (PAGE - (at + done) % PAGE).min(common.len() - done);
            // Read once: the GPU may be at work on the page for a later submission.
            // SAFETY: a part of a live slab, at most a page.
            unsafe { copy_nonoverlapping(from.add(done), buf.as_mut_ptr().add(done), len) };
            let (page, known) = (at + done, &common[done..done + len]);
            let changed = buf[done..done + len] != *known;
            // SAFETY: the guest's page.
            let mapped = changed && unsafe { (self.guest_unmapped)(page, len) } == 0;
            if mapped {
                if run_len == 0 {
                    run_start = page;
                    run_off = done;
                }
                run_len += len;
            } else {
                flush_run(run_start, run_off, run_len, buf, common);
                run_len = 0;
            }
            done += len;
        }
        flush_run(run_start, run_off, run_len, buf, common);
    }

    /// Whether mapped guest memory at `[at, at + expected.len())` equals `expected`. Returns `false` if any page in the range
    /// is unmapped.
    fn guest_equals_page(&self, at: usize, expected: &[u8]) -> bool {
        let len = expected.len();
        if len == 0 {
            return true;
        }
        // SAFETY: `at` is inside a live slab; mappedness is checked before reading guest bytes.
        unsafe {
            if (self.guest_unmapped)(at, len) != 0 {
                return false;
            }
            let guest = std::slice::from_raw_parts(with_exposed_provenance::<u8>(at), len);
            guest == expected
        }
    }

    /// The host's writes reach the GPU; the `VkResult`.
    fn flush(&self, ranges: &[MappedRange]) -> i32 {
        self.with(self.flush, ranges)
    }

    /// The GPU's writes reach the host.
    fn invalidate(&self, range: MappedRange) {
        let r = self.with(self.invalidate, &[range]);
        if r != 0 {
            log(format_args!(
                "[RED] vk: shadow pool: vkInvalidateMappedMemoryRanges {r}"
            ));
        }
    }

    fn with(&self, function: PnVkbFn, ranges: &[MappedRange]) -> i32 {
        type Any = unsafe extern "C" fn();
        type Ranges = unsafe extern "C" fn(Handle, u32, *const MappedRange) -> i32;
        // SAFETY: both functions are of this type, and the ranges of mapped memory.
        function.map_or(0, |function| unsafe {
            let function = std::mem::transmute::<Any, Ranges>(function);
            function(self.device.device, ranges.len() as u32, ranges.as_ptr())
        })
    }
}

/// The GPU made `new` of the guest's word `old`: in one go, so that nobody reads half of it, or, where the CPU has written into
/// the same word, only the bytes the GPU changed.
///
/// # Safety
/// `at` is a word of the guest's memory that can be written.
unsafe fn merge_word(at: usize, new: [u8; 4], old: [u8; 4]) {
    // SAFETY: as documented.
    let word = unsafe { AtomicU32::from_ptr(with_exposed_provenance_mut(at)) };
    let (from, to) = (u32::from_ne_bytes(old), u32::from_ne_bytes(new));
    if word.compare_exchange(from, to, Relaxed, Relaxed).is_ok() {
        return;
    }
    for i in (0..4).filter(|&i| new[i] != old[i]) {
        // SAFETY: as documented.
        unsafe { AtomicU8::from_ptr(with_exposed_provenance_mut(at + i)) }.store(new[i], Relaxed);
    }
}

impl Slab {
    /// The CPU's new bytes of a page the GPU is still at work on. Nothing else in it is touched: what the GPU wrote there is not
    /// in the guest's memory yet. `gpu`: what it writes in the chunk, by its start. Only for coherent memory: writing back a cache
    /// line would take the GPU's bytes in it along.
    fn beside(&mut self, host: &PnVkbShadowHost, page: usize, gpu: &[Range<u64>]) {
        let start = page * PAGE;
        let len = PAGE.min(self.hi - self.lo - start);
        let at = self.lo + start;
        // SAFETY: inside the slab, as every range below is.
        let to = unsafe { self.mapped.add(start) };
        let common = &mut self.chunks[page / CHUNK_PAGES].common;
        if common.is_empty() {
            let mut free = 0;
            for w in gpu {
                let from = (w.start.max(at as u64) as usize - at).min(len);
                if from > free {
                    // SAFETY: as above.
                    host.read_guest(unsafe { to.add(free) }, at + free, from - free);
                }
                free = free.max((w.end.max(at as u64) as usize - at).min(len));
            }
            if free < len {
                // SAFETY: as above.
                host.read_guest(unsafe { to.add(free) }, at + free, len - free);
            }
            return;
        }
        let known = &mut common[start % CHUNK..][..len];
        let mut now = [0u8; PAGE];
        let now = &mut now[..len];
        host.read_guest(now.as_mut_ptr(), at, len);
        let mut from = 0;
        while from < len {
            let new = (from..len).take_while(|&i| now[i] != known[i]).count();
            if new > 0 {
                // SAFETY: as above.
                unsafe { copy_nonoverlapping(now.as_ptr().add(from), to.add(from), new) };
            }
            from += new + 1;
        }
        known.copy_from_slice(now);
    }

    /// Vulkan wants whole atoms, or all up to the memory's end.
    fn range(&self, bytes: Range<usize>, atom: u64) -> MappedRange {
        let atom = atom.max(1);
        let offset = bytes.start as u64 / atom * atom;
        let end = (bytes.end as u64).div_ceil(atom) * atom;
        let size = if end >= self.size {
            WHOLE_SIZE
        } else {
            end - offset
        };
        MappedRange::new(self.memory, offset, size)
    }

    fn whole(&self) -> MappedRange {
        MappedRange::new(self.memory, 0, WHOLE_SIZE)
    }

    /// A shader may write anything in these bytes: their chunks keep what is there now.
    /// `gpu`: what submissions and parts write that are not done; the guest does not have it yet, so it is not in common.
    fn store<'a>(
        &mut self,
        host: &PnVkbShadowHost,
        bytes: &Range<usize>,
        gpu: impl Iterator<Item = &'a Range<u64>> + Clone,
    ) {
        for c in bytes.start / CHUNK..=(bytes.end - 1) / CHUNK {
            if !self.chunks[c].common.is_empty() {
                continue;
            }
            let all = c * CHUNK..(c * CHUNK + CHUNK).min(self.hi - self.lo);
            if !self.coherent {
                host.invalidate(self.range(all.clone(), host.atom));
            }
            let mut common = vec![0; all.len()];
            // SAFETY: inside the slab.
            unsafe {
                copy_nonoverlapping(self.mapped.add(all.start), common.as_mut_ptr(), all.len());
            }
            let at = self.lo + all.start;
            let end = (at + all.len()) as u64;
            for write in gpu.clone() {
                let (from, to) = (write.start.max(at as u64), write.end.min(end));
                if from < to {
                    let part = &mut common[from as usize - at..to as usize - at];
                    host.read_guest(part.as_mut_ptr(), from as usize, part.len());
                }
            }
            self.chunks[c].common = common;
        }
    }

    /// The GPU reads these bytes.
    fn read(&mut self, bytes: &Range<usize>) {
        self.active = true;
        if self.all {
            return;
        }
        let (first, last) = pages(bytes);
        for c in first / CHUNK_PAGES..=last / CHUNK_PAGES {
            let start = c * CHUNK_PAGES;
            let read = bits(
                first.max(start) - start,
                (last - start).min(CHUNK_PAGES - 1),
            );
            let chunk = &mut self.chunks[c];
            if read & !chunk.active != 0 {
                chunk.active |= read;
                self.clean = None;
            }
        }
    }

    fn read_all(&mut self) {
        self.active = true;
        if !self.all {
            self.all = true;
            self.clean = None;
        }
    }
}

/// One slab's sync: what it works with.
struct Sync<'a> {
    host: &'a PnVkbShadowHost,
    epoch: u64,
    /// The newest fence the GPU is done with.
    done: u64,
    /// Hoisted once per `Pool::sync()` so every slab shares the same index generation snapshot.
    index_gen: usize,
    /// What the GPU writes that is not back yet: of submissions under way, and of this one's parts.
    under_way: &'a [(u64, Range<u64>)],
    parts: &'a [Range<u64>],
    stats: &'a mut Stats,
    flushes: &'a mut Vec<MappedRange>,
    protect_ranges: &'a mut Vec<(usize, usize)>,
    protect_ok: &'a mut Vec<bool>,
    protect_chunks: &'a mut Vec<(usize, ProtectKind, bool, u64, u64)>,
}

impl Sync<'_> {
    fn slab(&mut self, s: &mut Slab) {
        if s.span_gen != self.index_gen {
            let t0 = Instant::now();
            let span = dirty::pn_mem_dirty_span(without_provenance(s.lo), s.hi - s.lo);
            self.stats.span_ns += t0.elapsed().as_nanos() as u64;
            s.clean = None;
            if self.index_gen & 1 == 0 {
                s.span_gen = self.index_gen;
            }
            s.span = span;
        }
        s.epoch = self.epoch;
        let clean_key = if s.span.is_null() {
            None
        } else {
            // SAFETY: `s.span` was resolved at the current index generation (or checked above).
            unsafe { dirty::latest_since_span(s.span, without_provenance(s.lo), s.hi - s.lo) }
        };
        let is_clean = clean_key.is_some() && s.clean == clean_key;
        if is_clean {
            s.last_clean_epoch = self.epoch;
            self.stats.skipped += 1;
            return;
        }
        self.stats.unclean_slabs += 1;
        if s.span.is_null() {
            for c in 0..s.chunks.len() {
                let pages = (s.written.len() - c * CHUNK_PAGES).min(CHUNK_PAGES);
                let active = if s.all {
                    bits(0, pages - 1)
                } else {
                    s.chunks[c].active
                };
                if active == 0 {
                    continue;
                }
                self.untracked(s, c, active);
                s.chunks[c].epoch = self.epoch;
            }
            s.clean = None;
            return;
        }

        // Pass 1: classify active chunks and collect ONLY unprotected, cooling-down, or dirty chunks.
        // Clean, hot, and inactive chunks are never added to `protect_ranges`.
        self.protect_ranges.clear();
        self.protect_chunks.clear();
        let last_clean_epoch = s.last_clean_epoch;
        for c in 0..s.chunks.len() {
            let pages = (s.written.len() - c * CHUNK_PAGES).min(CHUNK_PAGES);
            let active = if s.all {
                bits(0, pages - 1)
            } else {
                s.chunks[c].active
            };
            if active == 0 {
                continue;
            }
            let at = s.lo + c * CHUNK;
            let len = (s.hi - at).min(CHUNK);
            let new = s.chunks[c].epoch != self.epoch;
            let chunk = &mut s.chunks[c];
            if chunk.epoch < last_clean_epoch && !chunk.hot {
                chunk.streak = 0;
            }
            if chunk.hot {
                if new {
                    chunk.streak += 1;
                    if chunk.streak >= COOL_AFTER {
                        (chunk.hot, chunk.streak) = (false, 0);
                        self.stats.reprotect_calls += 1;
                        self.protect_ranges.push((at, len));
                        self.protect_chunks
                            .push((c, ProtectKind::CoolDown, new, active, 0));
                        continue;
                    }
                }
                let mask = if new { active } else { active & !chunk.synced };
                self.protect_chunks
                    .push((c, ProtectKind::CopyOnly, new, active, mask));
                continue;
            }
            let Some(stamp) = chunk.stamp else {
                chunk.streak = 0;
                self.stats.first_protect_calls += 1;
                self.protect_ranges.push((at, len));
                self.protect_chunks
                    .push((c, ProtectKind::First, new, active, 0));
                continue;
            };
            let missing = active & !chunk.synced;
            let from = without_provenance(at);
            // SAFETY: `s.span` was resolved at the current index generation.
            let any_dirty =
                unsafe { dirty::pn_mem_dirty_since_span(s.span, from, len, stamp) } != 0;
            if !any_dirty {
                if new {
                    chunk.streak = 0;
                }
                self.protect_chunks
                    .push((c, ProtectKind::CopyOnly, new, active, missing));
                continue;
            }
            self.stats.reprotect_calls += 1;
            self.protect_ranges.push((at, len));
            self.protect_chunks
                .push((c, ProtectKind::Dirty(stamp), new, active, missing));
        }

        // Single batched `protect_spans()` call for this unclean slab (merges only contiguous ranges).
        let batch_stamp = if !self.protect_ranges.is_empty() {
            self.protect_ok.resize(self.protect_ranges.len(), false);
            self.stats.protect_batches += 1;
            let t_protect = Instant::now();
            // SAFETY: `s.span` came from `pn_mem_dirty_span` and is validated under `dirty::LOCK`.
            let stamp =
                unsafe { dirty::protect_spans(s.span, self.protect_ranges, self.protect_ok) };
            self.stats.protect_ns += t_protect.elapsed().as_nanos() as u64;
            stamp
        } else {
            None
        };

        // Pass 2: walk active chunks in ascending order so `self.flushes` stays in chunk order.
        let mut r_idx = 0usize;
        for idx in 0..self.protect_chunks.len() {
            let (c, kind, new, active, missing) = self.protect_chunks[idx];
            if matches!(kind, ProtectKind::CopyOnly) {
                self.copy(s, c, missing);
                s.chunks[c].epoch = self.epoch;
                continue;
            }
            let next_stamp = batch_stamp.filter(|_| self.protect_ok[r_idx]);
            r_idx += 1;
            match kind {
                ProtectKind::CopyOnly => unreachable!(),
                ProtectKind::First | ProtectKind::CoolDown => {
                    s.chunks[c].stamp = next_stamp;
                    self.copy(s, c, active);
                }
                ProtectKind::Dirty(old_stamp) => {
                    let at = s.lo + c * CHUNK;
                    let len = (s.hi - at).min(CHUNK);
                    let from = without_provenance(at);
                    // Read dirty mask BEFORE storing `next_stamp`.
                    // SAFETY: `s.span` is valid at the current index generation.
                    let dirty = unsafe { dirty::mask_since_span(s.span, from, len, old_stamp) };
                    let base = c * CHUNK_PAGES;
                    let mut candidates = active & dirty & !missing;
                    if next_stamp.is_some() {
                        let mut check = candidates;
                        while check != 0 {
                            let p = check.trailing_zeros() as usize;
                            check &= check - 1;
                            if s.written[base + p] > self.done {
                                continue;
                            }
                            let start = (base + p) * PAGE;
                            let plen = PAGE.min(s.hi - s.lo - start);
                            let equal = if !s.chunks[c].common.is_empty() {
                                let expected = &s.chunks[c].common[start % CHUNK..][..plen];
                                self.host.guest_equals_page(s.lo + start, expected)
                            } else if s.coherent && s.cached {
                                // SAFETY: `start..start + plen` lies inside the mapped, coherent, host-cached slab.
                                let expected = unsafe {
                                    std::slice::from_raw_parts(s.mapped.add(start), plen)
                                };
                                self.host.guest_equals_page(s.lo + start, expected)
                            } else {
                                false
                            };
                            if equal {
                                candidates &= !(1 << p);
                            }
                        }
                    }
                    let chunk = &mut s.chunks[c];
                    if candidates == 0 {
                        chunk.stamp = next_stamp;
                        if new {
                            chunk.streak = 0;
                        }
                        self.copy(s, c, missing);
                    } else {
                        chunk.streak += u32::from(new);
                        if chunk.streak >= HOT_AFTER {
                            (chunk.hot, chunk.streak, chunk.stamp) = (true, 0, None);
                            // Release the pages that were just re-protected for comparison so the hot chunk does not take an extra fault.
                            dirty::pn_mem_dirty_before_write(from.cast_mut(), len);
                        } else {
                            chunk.stamp = next_stamp;
                        }
                        self.copy(s, c, candidates | missing);
                    }
                }
            }
            s.chunks[c].epoch = self.epoch;
        }

        let mut clean = true;
        for c in 0..s.chunks.len() {
            let pages = (s.written.len() - c * CHUNK_PAGES).min(CHUNK_PAGES);
            let active = if s.all {
                bits(0, pages - 1)
            } else {
                s.chunks[c].active
            };
            if active == 0 {
                continue;
            }
            let chunk = &s.chunks[c];
            clean &= chunk.stamp.is_some() && active & !chunk.synced == 0;
        }
        s.clean = if clean { clean_key } else { None };
    }

    /// Nothing tells what was written: every active page once a submission.
    fn untracked(&mut self, s: &mut Slab, c: usize, active: u64) {
        let chunk = &s.chunks[c];
        let new = chunk.epoch != self.epoch;
        let missing = active & !chunk.synced;
        self.copy(s, c, if new { active } else { missing });
    }

    /// What the GPU writes in the chunk at `at` and is not back yet, by its start; also of a fence that is done, until [`Pool::done`].
    fn gpu_writes(&self, at: usize) -> Vec<Range<u64>> {
        let (from, to) = (at as u64, (at + CHUNK) as u64);
        let all = self.under_way.iter().map(|(_, w)| w).chain(self.parts);
        let mut here: Vec<_> = all
            .filter(|w| w.start < to && w.end > from)
            .cloned()
            .collect();
        here.sort_unstable_by_key(|w| w.start);
        here
    }

    /// Copies the pages of `mask` for the GPU. Of those it still writes only what is the CPU's: their other bytes come back with
    /// its fence.
    fn copy(&mut self, s: &mut Slab, c: usize, mut mask: u64) {
        if mask == 0 {
            return;
        }
        let base = c * CHUNK_PAGES;
        if s.chunks[c].written > self.done {
            let mut left = mask;
            let mut gpu = None;
            while left != 0 {
                let page = left.trailing_zeros() as usize;
                left &= left - 1;
                if s.written[base + page] <= self.done {
                    continue;
                }
                if s.coherent {
                    let gpu = gpu.get_or_insert_with(|| self.gpu_writes(s.lo + base * PAGE));
                    s.beside(self.host, base + page, gpu);
                    s.chunks[c].synced |= 1 << page;
                    self.stats.pages += 1;
                } else {
                    // shortcut: it waits for the fence, so a submission before that reads the old bytes; copy whole atoms the GPU
                    // does not write if a phone with cached memory shows it.
                    s.chunks[c].synced &= !(1 << page);
                }
                mask &= !(1 << page);
            }
        }
        s.chunks[c].synced |= mask;
        while mask != 0 {
            let first = mask.trailing_zeros() as usize;
            let run = (mask >> first).trailing_ones() as usize;
            mask &= !bits(first, first + run - 1);
            let start = (base + first) * PAGE;
            let end = (start + run * PAGE).min(s.hi - s.lo);
            // SAFETY: inside the slab.
            let to = unsafe { s.mapped.add(start) };
            let common = &mut s.chunks[c].common;
            if common.is_empty() {
                self.host.read_guest(to, s.lo + start, end - start);
            } else {
                let common = &mut common[start - c * CHUNK..end - c * CHUNK];
                self.host
                    .read_guest(common.as_mut_ptr(), s.lo + start, end - start);
                // SAFETY: as above.
                unsafe { copy_nonoverlapping(common.as_ptr(), to, common.len()) };
            }
            if !s.coherent {
                self.flush(s.range(start..end, self.host.atom));
            }
            self.stats.pages += run as u64;
        }
    }

    /// For the end of the pool's sync, joined with the last one where they touch.
    fn flush(&mut self, range: MappedRange) {
        let end = |r: &MappedRange| r.offset.saturating_add(r.size);
        if let Some(last) = self.flushes.last_mut()
            && last.memory == range.memory
            && (last.offset..=end(last)).contains(&range.offset)
        {
            last.size = match end(last).max(end(&range)) {
                WHOLE_SIZE => WHOLE_SIZE,
                end => end - last.offset,
            };
            return;
        }
        self.flushes.push(range);
    }
}

impl Pool {
    fn sync(&mut self, done: u64) {
        let start = Instant::now();
        let Some(host) = &self.host else { return };
        self.stats.syncs += 1;
        let index_gen = dirty::changes();
        self.flushes.clear();
        let mut sync = Sync {
            host,
            epoch: self.epoch,
            done,
            index_gen,
            under_way: &self.under_way,
            parts: &self.recorded[..self.marked],
            stats: &mut self.stats,
            flushes: &mut self.flushes,
            protect_ranges: &mut self.protect_ranges,
            protect_ok: &mut self.protect_ok,
            protect_chunks: &mut self.protect_chunks,
        };
        for s in self.slabs.iter_mut().filter(|s| s.active) {
            sync.slab(s);
        }
        if !self.flushes.is_empty() {
            let t_flush = Instant::now();
            let (r, n) = (host.flush(&self.flushes), self.flushes.len());
            self.stats.flush_ns += t_flush.elapsed().as_nanos() as u64;
            if r != 0 {
                log(format_args!(
                    "[RED] vk: shadow pool: vkFlushMappedMemoryRanges {r} ({n} ranges)"
                ));
            }
        }
        self.stats.ns += start.elapsed().as_nanos() as u64;
    }

    /// The submission being recorded writes there.
    fn record(&mut self, at: u64, end: u64) {
        match self.recorded[self.marked..].last_mut() {
            Some(last) if at <= last.end && end >= last.start => {
                *last = at.min(last.start)..end.max(last.end);
            }
            _ => self.recorded.push(at..end),
        }
    }

    /// The recorded writes' pages are the GPU's until `fence` is done.
    fn mark(&mut self, fence: u64) {
        for write in &self.recorded {
            for (s, bytes) in within(&mut self.slabs, write.start, write.end) {
                let (first, last) = pages(&bytes);
                for written in &mut s.written[first..=last] {
                    *written = fence.max(*written);
                }
                for chunk in &mut s.chunks[first / CHUNK_PAGES..=last / CHUNK_PAGES] {
                    chunk.written = fence.max(chunk.written);
                }
            }
        }
        self.marked = self.recorded.len();
    }

    fn done(&mut self, fence: u64) {
        let Some(host) = &self.host else { return };
        self.under_way.retain(|(of, write)| {
            if *of > fence {
                return true;
            }
            for (s, bytes) in within(&mut self.slabs, write.start, write.end) {
                if !s.coherent {
                    host.invalidate(s.range(bytes.clone(), host.atom));
                }
                let mut at = bytes.start;
                while at < bytes.end {
                    let c = at / CHUNK;
                    let left = &s.chunks[c..=(bytes.end - 1) / CHUNK];
                    let whole = left.iter().take_while(|c| c.common.is_empty());
                    let end = bytes.end.min((c + whole.count().max(1)) * CHUNK);
                    let common = &mut s.chunks[c].common;
                    // SAFETY: inside the slab, as whole words of it are.
                    let slab = |at: usize| unsafe { s.mapped.add(at) };
                    if common.is_empty() {
                        host.write_guest(s.lo + at, slab(at), end - at);
                    } else {
                        let words = at & !3..end.next_multiple_of(4);
                        let common = &mut common[words.start - c * CHUNK..words.end - c * CHUNK];
                        host.merge_guest(
                            s.lo + words.start,
                            slab(words.start),
                            common,
                            &mut self.merge_buf,
                        );
                    }
                    at = end;
                }
            }
            false
        });
    }
}

impl Device<'_> {
    /// The memory type for a slab's buffer. `cached`: the CPU reads the GPU's results through its cache, even where that costs
    /// flushes and invalidates.
    fn shadow_type(&self, types: u32, cached: bool) -> Option<u32> {
        const SEEN: u32 = MEMORY_HOST_VISIBLE;
        const COHERENT: u32 = SEEN | MEMORY_HOST_COHERENT;
        const CACHED: u32 = SEEN | MEMORY_HOST_CACHED;
        let first = |wanted: &[u32]| wanted.iter().find_map(|w| self.memory_type(types, *w));
        let guest = self.at.guest_type;
        cached
            .then(|| {
                first(&[
                    COHERENT | CACHED | MEMORY_DEVICE_LOCAL,
                    COHERENT | CACHED,
                    CACHED | MEMORY_DEVICE_LOCAL,
                    CACHED,
                ])
            })
            .flatten()
            .or_else(|| (guest < 32 && types >> guest & 1 != 0).then_some(guest))
            .or_else(|| {
                first(&[
                    COHERENT | CACHED | MEMORY_DEVICE_LOCAL,
                    COHERENT | CACHED,
                    COHERENT,
                ])
            })
    }

    fn type_flags(&self, memory_type: u32) -> u32 {
        // SAFETY: the device's own table.
        let memory = unsafe { &*self.at.memory.cast::<MemoryTypes>() };
        memory.types[memory_type as usize][0]
    }

    /// A buffer of `len` bytes, bound and mapped; its memory's type and size. The error: what failed, for a line.
    fn shadow(&self, len: u64, cached: bool, out: &mut Segment) -> Result<(u32, u64), String> {
        let failed = |name: &'static str| move |r: i32| format!("{name} {r}");
        out.buffer = self
            .buffer(len, null(), self.guest_usage())
            .map_err(failed("vkCreateBuffer"))?;
        let wanted = self.requirements(out.buffer);
        let kind = self
            .shadow_type(wanted.types, cached)
            .ok_or_else(|| format!("no host-visible memory type ({})", Hex(wanted.types.into())))?;
        let addresses = AllocateFlags::addresses();
        let next = if self.at.addresses {
            from_ref(&addresses).cast()
        } else {
            null()
        };
        out.memory = self
            .allocate(wanted.size, kind, next)
            .map_err(|r| format!("vkAllocateMemory {r} ({} bytes)", wanted.size))?;
        self.bind(out.buffer, out.memory)
            .map_err(failed("vkBindBufferMemory"))?;
        out.mapped = self.map(out.memory).map_err(failed("vkMapMemory"))?.cast();
        if out.mapped.is_null() {
            return Err(failed("vkMapMemory")(0));
        }
        Ok((kind, wanted.size))
    }
}

/// The device the pool lives on, before anything else is asked of it.
///
/// # Safety
/// `host`'s functions are the ones they are named after, and its callbacks may be called on any thread.
pub unsafe fn start(host: PnVkbShadowHost) {
    pool().host = Some(host);
}

/// A slab for the guest's `[lo, hi)`, filled with what is there. None: it cannot be made; what Vulkan refused is logged.
pub fn alloc(lo: usize, hi: usize, cached: bool) -> Option<Segment> {
    static LOGGED: AtomicU32 = AtomicU32::new(u32::MAX);
    let host = pool().host;
    // SAFETY: the host's own device.
    let device = host
        .as_ref()
        .and_then(|h| Some((h, unsafe { Device::new(&h.device) }?)));
    let (host, device) = device.filter(|_| hi > lo)?;
    let len = hi - lo;
    let mut seg = Segment {
        buffer: 0,
        memory: 0,
        address: 0,
        mapped: std::ptr::null_mut(),
    };
    let red = |why: String| {
        let (lo, len) = (Hex(lo as u64), Hex(len as u64));
        log(format_args!("[RED] vk: shadow pool {lo}+{len}: {why}"));
    };
    let (kind, size) = match device.shadow(len as u64, cached, &mut seg) {
        Ok(made) => made,
        Err(why) => {
            red(why);
            device.destroy(seg.buffer, seg.memory);
            return None;
        }
    };
    let flags = device.type_flags(kind);
    let coherent = flags & MEMORY_HOST_COHERENT != 0;
    let cached = flags & MEMORY_HOST_CACHED != 0;
    if LOGGED.swap(kind, Relaxed) != kind {
        let how = if coherent {
            "coherent"
        } else {
            "cached, flushed and invalidated"
        };
        let flags = Hex(flags.into());
        log(format_args!(
            "[vk] shadow pool memory: type {kind} ({flags}), {how}"
        ));
    }
    let slab = Slab {
        lo,
        hi,
        mapped: seg.mapped,
        memory: seg.memory,
        size,
        coherent,
        cached,
        chunks: vec![Chunk::default(); len.div_ceil(CHUNK)],
        written: vec![0; len.div_ceil(PAGE)],
        active: false,
        all: false,
        span: null(),
        span_gen: usize::MAX,
        epoch: 0,
        clean: None,
        last_clean_epoch: 0,
    };
    host.read_guest(slab.mapped, lo, len);
    let flushed = if coherent {
        0
    } else {
        host.flush(&[slab.whole()])
    };
    if flushed != 0 {
        red(format!("vkFlushMappedMemoryRanges {flushed}"));
        device.unmap(seg.memory);
        device.destroy(seg.buffer, seg.memory);
        return None;
    }
    seg.address = device.address(seg.buffer);
    let mut pool = pool();
    let at = pool.slabs.partition_point(|s| s.lo < lo);
    pool.slabs.insert(at, slab);
    Some(seg)
}

/// The slab of `[lo, hi)` goes. `waited`: the GPU is done with it, so its buffer and memory go too; else they stay for good.
///
/// # Safety
/// `buffer` and `memory` are the slab's, and not used after this.
pub unsafe fn free(lo: usize, hi: usize, buffer: u64, memory: u64, waited: bool) {
    let mut pool = pool();
    let at = pool
        .slabs
        .iter()
        .position(|s| (s.lo, s.hi, s.memory) == (lo, hi, memory))
        .or_else(|| {
            (memory == 0)
                .then(|| pool.slabs.iter().position(|s| (s.lo, s.hi) == (lo, hi)))
                .flatten()
        });
    if let Some(at) = at {
        pool.slabs.remove(at);
    }
    let host = pool.host;
    drop(pool);
    // SAFETY: the host's own device.
    if let Some(device) = host
        .as_ref()
        .filter(|_| waited)
        .and_then(|h| unsafe { Device::new(&h.device) })
    {
        if memory != 0 {
            device.unmap(memory);
        }
        device.destroy(buffer, memory);
    }
}

/// A new submission is recorded.
pub fn begin() {
    pool().epoch += 1;
}

/// The GPU reads these bytes from now on; more than 16 MiB: all from `at` on.
pub fn read(at: u64, len: u64) {
    if len == 0 {
        return;
    }
    let mut pool = pool();
    if len > LONGEST_READ {
        for s in pool.slabs.iter_mut().filter(|s| s.hi as u64 > at) {
            s.read_all();
        }
        return;
    }
    for (s, bytes) in within(&mut pool.slabs, at, end_of(at, len)) {
        s.read(&bytes);
    }
}

/// The GPU may read everything.
pub fn read_all() {
    pool().slabs.iter_mut().for_each(Slab::read_all);
}

/// The submission being recorded writes these bytes, all of them.
pub fn write(at: u64, len: u64) {
    physical(at, end_of(at, len), |at, end| pool().record(at, end));
}

/// A shader of the submission being recorded may write any of these bytes, a storage buffer's: what it leaves alone stays the
/// CPU's.
pub fn store(at: u64, len: u64) {
    physical(at, end_of(at, len), |at, end| {
        let mut pool = pool();
        let pool = &mut *pool;
        let Some(host) = &pool.host else { return };
        for (s, bytes) in within(&mut pool.slabs, at, end) {
            let parts = &pool.recorded[..pool.marked];
            s.store(
                host,
                &bytes,
                pool.under_way.iter().map(|(_, w)| w).chain(parts),
            );
        }
        pool.record(at, end);
    });
}

/// Copies what the GPU reads and the guest has written, before a submission or a part of one. `done`: the newest fence the GPU is
/// done with.
pub fn sync(done: u64) {
    pool().sync(done);
}

/// A part of the submission goes to the GPU: what was recorded so far is its own until `fence`.
pub fn mark(fence: u64) {
    if fence != 0 {
        pool().mark(fence);
    }
}

/// The submission goes to the GPU with `fence`; whether it writes anything, for [`done`].
pub fn commit(fence: u64) -> bool {
    let mut pool = pool();
    pool.mark(fence);
    let pool = &mut *pool;
    let any = !pool.recorded.is_empty();
    pool.under_way
        .extend(pool.recorded.drain(..).map(|w| (fence, w)));
    pool.marked = 0;
    any
}

/// The submission was not made.
pub fn discard() {
    let mut pool = pool();
    pool.recorded.clear();
    pool.marked = 0;
}

/// The GPU is done with `fence`: the guest gets what was written.
pub fn done(fence: u64) {
    pool().done(fence);
}

/// Slabs the GPU reads whose writes nobody tracks: every page it reads of them is copied for each submission.
pub fn untracked() -> u64 {
    let pool = pool();
    let loose = pool.slabs.iter().filter(|s| s.active && s.span.is_null());
    loose.count() as u64
}

pub fn stats() -> Stats {
    let pool = pool();
    let hot = pool.slabs.iter().flat_map(|s| &s.chunks).filter(|c| c.hot);
    Stats {
        slabs: pool.slabs.len() as u64,
        hot_chunks: hot.count() as u64,
        ..pool.stats
    }
}

/// Before a frame capture reads the slabs, with the GPU idle.
pub fn capture(done: u64) {
    let mut pool = pool();
    pool.sync(done);
    if let Some(host) = &pool.host {
        for s in pool.slabs.iter().filter(|s| !s.coherent) {
            host.invalidate(s.whole());
        }
    }
}

/// The GPU's copy of a part of one page; null: it has none.
pub fn page(at: usize, len: usize) -> *const u8 {
    let pool = pool();
    let next = pool.slabs.partition_point(|s| s.lo <= at);
    let slab = next.checked_sub(1).map(|i| &pool.slabs[i]);
    let Some(s) = slab.filter(|s| len != 0 && at < s.hi && len <= s.hi - at) else {
        return null();
    };
    let (first, last) = pages(&(at - s.lo..at - s.lo + len));
    let synced = s.chunks[first / CHUNK_PAGES].synced;
    if first != last || synced >> (first % CHUNK_PAGES) & 1 == 0 {
        return null();
    }
    // SAFETY: inside the slab.
    unsafe { s.mapped.add(at - s.lo) }
}

/// Before a captured frame is replayed again: every copy is made anew. No submission is under way.
pub fn reset() {
    for s in &mut pool().slabs {
        s.clean = None;
        s.last_clean_epoch = 0;
        s.written.fill(0);
        for chunk in &mut s.chunks {
            (chunk.synced, chunk.stamp, chunk.written) = (0, None, 0);
            chunk.common = Vec::new();
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
