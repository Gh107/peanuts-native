// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Shader-code pools: which uses of one the GPU needs its memory for (`engine/gfx/nvn/nvn_shpool.c`;
//! `DM_VK_PLACE_SHADER_POOLS`, `DM_VK_SHPOOL_LOG`).
//!
//! From Anka Native (EddizEge's MIT fork, v0.2.2; `app/NOTICE.md`), with its default changed: off (0) on Android for every
//! game, not a profile key.
//!
//! A pool with `NVN_MEMORY_POOL_FLAGS_SHADER_CODE` holds the game's shader programs. On the Vulkan replay the GPU never
//! reads them: `nvnProgramSetShaders` hands the host the code's address, the host hashes the code on the CPU from guest
//! memory (`programs`) and draws with its own SPIR-V library. Yet such pools became placed Vulkan memory (`vka_mem.c`
//! `gpb_pool_need`) as soon as the game took their address (`nvnMemoryPoolGetBufferAddress`, to compute program addresses)
//! or made a buffer object over them: Ocarina of Time (Anka Native's fb8) holds 205 of them, 345 MiB, all placed, the
//! largest 244 MiB, unswappable driver memory the GPU never reads; placed, they also undo the file-backed pools' shader kind
//! (`vka_mem.c` "File-backed pools": the placement punches the pool out of the file at once).
//!
//! `DM_VK_PLACE_SHADER_POOLS=0` (read once; the default on Android, every game; 1 = placed for their address as before)
//! places such a pool only for a use that hands the GPU data in it:
//! - a command that gives the GPU an address inside it, recorded (at record time, on the game's thread, as every other
//!   placement): vertex, index, uniform, storage and transform-feedback buffers, indirect and multi-draw arguments and
//!   counts, buffer copies and clears (both ends), buffer <-> texture copies, uniform updates, counter reports, conditional
//!   render. That is every NVN command that carries an address (the list of `NVNbufferAddress` parameters in `nvn.h`); the
//!   replay resolves only addresses that came in commands (`vka_addr`), so a range no command named is never looked up. The
//!   part placed is the command's range (a pool placed by parts: its granules; a smaller pool: whole), the rest of the pool's
//!   end when the command's size is not known here (index buffers of indirect draws, copies to or from textures,
//!   transform-feedback state);
//! - a texture over it (`nvnTextureInitialize`; the replay reads texture storage on the CPU, but a linear texture's
//!   write-back and a texture's address are GPU uses), and a mapping of it into a virtual pool: placed at once, as before,
//!   whatever their use;
//! - not: its address (`GetBufferAddress`) and buffer objects over it (`BufferInitialize`, `GetAddress`), the two ways a game
//!   names program addresses. A buffer object's data reaches the GPU only through a command naming its address, which places
//!   it then.
//!
//! What is not covered: a shader that dereferences a raw pointer (raw global memory, `vka_draw.c` `gmem_map`) into a
//! shader-code pool that no command named. Such a pointer comes from the game's own data, not from NVN; the replay's pointer
//! table holds placed memory only, so the load would read the sink (a wrong picture, no fault). Run with `DM_VK_SHPOOL_LOG=1`
//! first: it lists every use of each shader-code pool (count and bytes by kind) with the pools placed as before, so a game
//! that keeps data there shows it with `DM_VK_PLACE_SHADER_POOLS=1`. A pointer of that kind into a pool no NVN call names was
//! already the sink's for every other pool the replay places lazily; a shader-code pool differs only in that its address
//! taken no longer places it.
//!
//! `DM_VK_SHPOOL_LOG=1` (read once): one line per pool and kind of use, the first time (uncapped: each pool once per kind),
//! and a summary at presents 60 and 300 and every 1800 after.
//!
//! The table grows with the live shader-code pools. The game's threads read it at record time without a lock.
//! `Initialize` and `Finalize` write it. With `DM_VK_PLACE_SHADER_POOLS=1` and
//! no log there is no table, and a recorded draw or bind costs one relaxed load.

use rt_config::log::{Hex, Lines, log};
use std::fmt::Write;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
    fence,
};
use std::sync::{Mutex, OnceLock, PoisonError};

const INLINE: usize = 1024;

/// The kinds of use, in the order of `nvn_internal.h` `SHK_*`. The first two are the ways to name a program's address; every
/// other one hands the GPU data.
const KINDS: [&str; PN_NVN_SHP_KINDS] = [
    "the pool's address",
    "a buffer object",
    "a texture",
    "a virtual pool mapping",
    "a vertex buffer",
    "an index buffer",
    "a uniform buffer",
    "a storage buffer",
    "indirect arguments",
    "a copy",
    "a uniform update",
    "a buffer clear",
    "a report",
    "transform feedback",
    "conditional render",
];
pub const PN_NVN_SHP_KINDS: usize = 15;
const ADDRESS_KINDS: usize = 2;

/// What to do for a use of guest memory.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnNvnShpUse {
    /// Not in a shader-code pool of the table, or those are placed like any other: as for any pool.
    AsBefore,
    /// A program's address: nothing is placed for it.
    Address,
    /// Data for the GPU: the range is placed.
    Data,
}

/// A range of guest memory.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnNvnShpRange {
    pub at: u64,
    pub size: u64,
}

/// Answers a thread remembers, one slot per 64 KB of address.
pub const PN_NVN_SHP_ANSWERS: usize = 64;

/// A remembered answer: the pool a range hit, or the gap between two pools a range fell in, with the table's count then.
/// While the count is the same (no `Initialize` or `Finalize` of a shader-code pool since), a range inside that pool or gap
/// has the same answer without the search. All zero holds no range.
///
/// The search over the sorted table was most of a lookup, a host hot spot on the game's threads (LEGO Horizon Adventures on a
/// Lenovo TB520FU: about 550,000 lookups a second on one thread over some 415 pools). Measured on the tablet's profile: the
/// search alone 1,703 samples; one answer 1,422, four (round robin) 1,193, 16 all checked 1,571, 64 by address 826.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnNvnShpAnswer {
    lo: u64,
    hi: u64,
    count: u32,
    pool: bool,
}

/// The live shader-code pools of the table. The recorder asks for a use only while it is not 0.
#[allow(non_upper_case_globals)] // a C name
#[unsafe(no_mangle)]
pub static mut pn_nvn_shp_live: i32 = 0;

pub(crate) fn live_count() -> &'static AtomicI32 {
    // SAFETY: it is aligned, and both sides only access it as an atomic.
    unsafe { AtomicI32::from_ptr(&raw mut pn_nvn_shp_live) }
}

/// `DM_VK_PLACE_SHADER_POOLS`, `DM_VK_SHPOOL_LOG`.
static PLACE: AtomicBool = AtomicBool::new(false);
static LOG: AtomicBool = AtomicBool::new(false);

/// The pools' ranges, sorted; they do not overlap.
static LO: [AtomicU64; INLINE] = [const { AtomicU64::new(0) }; INLINE];
static HI: [AtomicU64; INLINE] = [const { AtomicU64::new(0) }; INLINE];

// Keep the common case in the original arrays. Further blocks cover [1024, 2048), [2048, 4096), ...
// A reader may still be searching an older, longer table. Blocks never move or shrink, and are reused
// after a level change. Above INLINE, capacity stays below twice the peak count at 16 bytes per slot.
type Block = OnceLock<Box<[(AtomicU64, AtomicU64)]>>;
const BLOCKS: usize = (usize::BITS - INLINE.ilog2()) as usize;
static EXTRA: [Block; BLOCKS] = [const { OnceLock::new() }; BLOCKS];

fn extra(start: usize) -> &'static Block {
    &EXTRA[(start.ilog2() - INLINE.ilog2()) as usize]
}

fn block(start: usize) -> &'static [(AtomicU64, AtomicU64)] {
    extra(start)
        .get()
        .expect("block published before live count")
}

fn slot(i: usize) -> (&'static AtomicU64, &'static AtomicU64) {
    if i < INLINE {
        return (&LO[i], &HI[i]);
    }
    let start = 1 << i.ilog2();
    let (lo, hi) = &block(start)[i - start];
    (lo, hi)
}

/// Odd while a writer changes the ranges.
static COUNT: AtomicU32 = AtomicU32::new(0);

/// What only the writers and the log use, beside the ranges.
struct Table {
    /// In the ranges' order.
    pools: Vec<Pool>,
    /// Live pools over memory that one in the table still has, each with its start: they come in when it ends.
    waiting: Vec<(Pool, u64)>,
    /// Uses and bytes by kind, of all pools since the start.
    uses: [(u64, u64); PN_NVN_SHP_KINDS],
    overlap_said: bool,
    /// The lines due, written once the table is free.
    lines: Lines,
}

struct Pool {
    object: usize,
    /// Its `Initialize` serial.
    serial: u64,
    size: u64,
    flags: u32,
    /// The kinds of use seen, as bits.
    kinds: u32,
}

static TABLE: Mutex<Table> = Mutex::new(Table {
    pools: Vec::new(),
    waiting: Vec::new(),
    uses: [(0, 0); PN_NVN_SHP_KINDS],
    overlap_said: false,
    lines: Lines::new(),
});

/// Takes a step with the table, then writes its lines.
fn table(step: impl FnOnce(&mut Table)) {
    let mut t = TABLE.lock().unwrap_or_else(PoisonError::into_inner);
    step(&mut t);
    let lines = std::mem::take(&mut t.lines);
    drop(t);
    lines.write();
}

fn live() -> usize {
    live_count().load(Relaxed) as usize
}

/// The first of the first `n` pools that starts at `a` or after.
fn lower(a: u64, mut n: usize) -> usize {
    // Pick the block once, keeping the binary search itself on a contiguous slice.
    while n > INLINE {
        let start = 1 << (n - 1).ilog2();
        let ranges = &block(start)[..n - start];
        if ranges[0].0.load(Relaxed) < a {
            return start + ranges.partition_point(|(lo, _)| lo.load(Relaxed) < a);
        }
        n = start;
    }
    LO[..n].partition_point(|lo| lo.load(Relaxed) < a)
}

fn range(i: usize) -> (u64, u64) {
    let (lo, hi) = slot(i);
    (lo.load(Relaxed), hi.load(Relaxed))
}

/// Runs `change`, which gives the new number of pools. The caller holds the table.
fn write(change: impl FnOnce() -> usize) {
    COUNT.store(COUNT.load(Relaxed).wrapping_add(1), Relaxed);
    fence(Release);
    let n = change();
    // Publish newly allocated blocks even to a reader that races this write and will retry.
    live_count().store(n as i32, Release);
    COUNT.store(COUNT.load(Relaxed).wrapping_add(1), Release);
}

fn put(i: usize, (lo, hi): (u64, u64)) {
    let (start, end) = slot(i);
    start.store(lo, Relaxed);
    end.store(hi, Relaxed);
}

/// The pool over `[a, a + n)`, or over the byte at `a` with `n` 0.
#[inline]
fn find(answers: &mut [PnNvnShpAnswer; PN_NVN_SHP_ANSWERS], a: u64, n: u64) -> Option<(u64, u64)> {
    let end = a.saturating_add(n.max(1));
    let slot = &mut answers[(a >> 16) as usize % PN_NVN_SHP_ANSWERS];
    // An odd count, a writer busy, matches no answer.
    if slot.count == COUNT.load(Acquire) && a >= slot.lo && end <= slot.hi {
        return slot.pool.then_some((slot.lo, slot.hi));
    }
    search(slot, a, end)
}

// Keep the block search and its retry loop off the cached path of every draw and bind.
#[inline(never)]
fn search(slot: &mut PnNvnShpAnswer, a: u64, end: u64) -> Option<(u64, u64)> {
    loop {
        let count = COUNT.load(Acquire);
        if count & 1 != 0 {
            std::thread::yield_now();
            continue;
        }
        let n = live_count().load(Acquire) as usize;
        // The last pool that starts before the range's end, and where the next one starts.
        let next = lower(end, n);
        let last = (next > 0).then(|| range(next - 1));
        let next = if next < n { range(next).0 } else { u64::MAX };
        fence(Acquire);
        if COUNT.load(Relaxed) != count {
            continue;
        }
        let hit = last.filter(|&(_, hi)| hi > a);
        // A miss: the gap from that pool's end to the next one's start.
        let (lo, hi) = hit.unwrap_or((last.map_or(0, |(_, hi)| hi), next));
        *slot = PnNvnShpAnswer {
            lo,
            hi,
            count,
            pool: hit.is_some(),
        };
        return hit;
    }
}

impl Table {
    fn remove(&mut self, object: usize) {
        self.waiting.retain(|(p, _)| p.object != object);
        let Some(i) = self.pools.iter().position(|p| p.object == object) else {
            return;
        };
        self.pools.remove(i);
        let n = self.pools.len();
        write(|| {
            (i..n).for_each(|k| put(k, range(k + 1)));
            n
        });
        for (pool, lo) in std::mem::take(&mut self.waiting) {
            if let Err(pool) = self.insert(pool, lo) {
                self.waiting.push((pool, lo));
            }
        }
    }

    /// Puts a pool into the table, returning it if it overlaps one there.
    fn insert(&mut self, pool: Pool, lo: u64) -> Result<(), Pool> {
        let (n, hi) = (self.pools.len(), lo.wrapping_add(pool.size));
        let i = lower(lo, n);
        if (i > 0 && range(i - 1).1 > lo) || (i < n && range(i).0 < hi) {
            return Err(pool);
        }
        // Allocate before the sequence goes odd so readers can keep using the old ranges.
        if n >= INLINE && n.is_power_of_two() {
            extra(n).get_or_init(|| (0..n).map(|_| Default::default()).collect());
        }
        self.pools.insert(i, pool);
        write(|| {
            (i..n).rev().for_each(|k| put(k + 1, range(k)));
            put(i, (lo, hi));
            n + 1
        });
        Ok(())
    }

    fn add(&mut self, pool: Pool, lo: u64) {
        // Initialized again without a Finalize.
        self.remove(pool.object);
        if let Err(pool) = self.insert(pool, lo) {
            if !std::mem::replace(&mut self.overlap_said, true) {
                self.lines.say(format_args!(
                    "[nvn] shader-code pools: pool {}+{} overlaps one in the table: it and later such pools are placed as before (not in the table) until that one ends",
                    Hex(lo),
                    Hex(pool.size)
                ));
            }
            self.waiting.push((pool, lo));
        }
    }

    /// Counts a use, for the log.
    fn count(&mut self, kind: usize, lo: u64, used: PnNvnShpRange, place: bool) {
        self.uses[kind].0 += 1;
        self.uses[kind].1 += used.size;
        let i = lower(lo, live());
        let Some(pool) = self.pools.get_mut(i).filter(|_| range(i).0 == lo) else {
            return;
        };
        if pool.kinds >> kind & 1 != 0 {
            return;
        }
        pool.kinds |= 1 << kind;
        let done = match (place, kind < ADDRESS_KINDS) {
            (true, true) => "placed (as before: the GPU is given the range)",
            (true, false) => "a data use (placed as before)",
            (false, true) => "not placed for it (program addresses; DM_VK_PLACE_SHADER_POOLS=0)",
            (false, false) => "a data use: that range placed (DM_VK_PLACE_SHADER_POOLS=0)",
        };
        self.lines.say(format_args!(
            "[nvn] shader-code pool {}+{:.1} MiB (flags {}, Initialize {}): first {} at {}+{}: {done}",
            Hex(lo),
            mib(pool.size),
            Hex(pool.flags.into()),
            pool.serial,
            KINDS[kind],
            Hex(used.at),
            Hex(used.size)
        ));
    }

    fn report(&mut self, presents: u64, place: bool) {
        let seen = |kind: usize| {
            self.pools
                .iter()
                .filter(|p| p.kinds >> kind & 1 != 0)
                .count()
        };
        let data = self.pools.iter().filter(|p| p.kinds >> ADDRESS_KINDS != 0);
        let mut uses = String::new();
        for (name, &(n, bytes)) in KINDS.iter().zip(&self.uses).filter(|(_, uses)| uses.0 > 0) {
            let comma = if uses.is_empty() { "" } else { ", " };
            let _ = write!(uses, "{comma}{name} {n} ({:.1} MiB)", mib(bytes));
        }
        self.lines.say(format_args!(
            "[nvn] shader-code pools at present {presents}: {} live, {:.0} MiB; address taken in {}, buffer objects in {}; pools with a GPU data use: {} ({:.0} MiB){}; uses (all pools, since the start): {}",
            self.pools.len(),
            mib(self.pools.iter().map(|p| p.size).sum()),
            seen(0),
            seen(1),
            data.clone().count(),
            mib(data.map(|p| p.size).sum()),
            if place {
                ""
            } else {
                ": their ranges placed (DM_VK_PLACE_SHADER_POOLS=0; the rest stays guest memory)"
            },
            if uses.is_empty() { "none" } else { &uses }
        ));
    }
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / 1_048_576.0
}

/// The switches, before the first pool.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_shp_setup(place: bool, log_uses: bool) {
    PLACE.store(place, Relaxed);
    LOG.store(log_uses, Relaxed);
    if place && !log_uses {
        return;
    }
    log(format_args!(
        "[nvn] shader-code pools: {}{}",
        if place {
            "placed as before (DM_VK_PLACE_SHADER_POOLS=1)"
        } else {
            "placed only for a command or texture that hands the GPU data in them, not for program addresses (DM_VK_PLACE_SHADER_POOLS=0)"
        },
        if log_uses {
            "; every use logged once per pool and kind (DM_VK_SHPOOL_LOG=1)"
        } else {
            ""
        }
    ));
}

/// A shader-code pool with storage is initialized: the object's address, its storage and its `Initialize` serial. Placed as
/// any other pool and with no log, there is no table.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_shp_add(
    object: *const std::ffi::c_void,
    storage: u64,
    size: u64,
    flags: u32,
    serial: u64,
) {
    if PLACE.load(Relaxed) && !LOG.load(Relaxed) {
        return;
    }
    let pool = Pool {
        object: object.addr(),
        serial,
        size,
        flags,
        kinds: 0,
    };
    table(|t| t.add(pool, storage));
}

/// A pool is finalized.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_shp_remove(object: *const std::ffi::c_void) {
    if live() != 0 {
        table(|t| t.remove(object.addr()));
    }
}

/// A use of kind `kind` (`SHK_*`) at `a`, of `n` bytes; 0: the size is not known, to the pool's end. For
/// [`PnNvnShpUse::Data`], `place` (which may be null) takes the range to place.
///
/// # Safety
/// `answers` must point to the calling thread's [`PN_NVN_SHP_ANSWERS`] answers, zeroed at first; `place` must be null or
/// writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_shp_use(
    answers: *mut PnNvnShpAnswer,
    kind: u32,
    a: u64,
    n: u64,
    place: *mut PnNvnShpRange,
) -> PnNvnShpUse {
    let kind = kind as usize;
    if a == 0 || live() == 0 || kind >= PN_NVN_SHP_KINDS {
        return PnNvnShpUse::AsBefore;
    }
    // SAFETY: the caller's contract.
    let answers = unsafe { &mut *answers.cast() };
    let Some((lo, hi)) = find(answers, a, n) else {
        return PnNvnShpUse::AsBefore;
    };
    // Of a range from before the pool, its part in the pool.
    let at = a.max(lo);
    let size = if n == 0 { 0 } else { n - (at - a) };
    let whole = size == 0 || at.checked_add(size).is_none_or(|end| end > hi);
    let used = PnNvnShpRange {
        at,
        size: if whole { hi - at } else { size },
    };
    let placed = PLACE.load(Relaxed);
    // Only the log reads the counts: without it no lock is taken. Every game thread took one at each uniform buffer, texture
    // and vertex buffer bound in a shader-code pool.
    if LOG.load(Relaxed) {
        table(|t| t.count(kind, lo, used, placed));
    }
    if placed {
        return PnNvnShpUse::AsBefore;
    }
    if kind < ADDRESS_KINDS {
        return PnNvnShpUse::Address;
    }
    // SAFETY: the caller's contract.
    if let Some(place) = unsafe { place.as_mut() } {
        *place = used;
    }
    PnNvnShpUse::Data
}

/// Whether `[a, a + n)` lies in one live shader-code pool.
///
/// # Safety
/// `answers` as for [`pn_nvn_shp_use`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_shp_holds(answers: *mut PnNvnShpAnswer, a: u64, n: u64) -> bool {
    if n == 0 || live() == 0 {
        return false;
    }
    // SAFETY: the caller's contract.
    let answers = unsafe { &mut *answers.cast() };
    find(answers, a, n).is_some_and(|(lo, hi)| a >= lo && a.checked_add(n).is_some_and(|e| e <= hi))
}

/// The summary of the log, at a present that has one.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_shp_report(presents: u64) {
    if LOG.load(Relaxed) {
        table(|t| t.report(presents, PLACE.load(Relaxed)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UBO: u32 = 6;

    /// The table is the process's: one test at a time.
    static ALONE: Mutex<()> = Mutex::new(());

    #[test]
    fn a_reader_beside_a_writer_sees_a_pool_whole_or_not_at_all() {
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        // Pool k is `[64k + k, 64k + k + 1)` KiB from 1 GiB. Every other pool in the tail comes and goes.
        let start = |k: u64| (1 << 30) + (64 * k + k) * 1024;
        let object = |k: u64| std::ptr::without_provenance(0x1000 + k as usize * 64);
        let add = |k| pn_nvn_shp_add(object(k), start(k), 1024, 0x40, k);
        // Keep the changing tail across the first block boundary, dropping back to INLINE on every removal.
        let base = INLINE as u64 + 1 - 32;
        (0..base + 32).for_each(add);
        let done = AtomicBool::new(false);
        std::thread::scope(|s| {
            for t in 0..3 {
                let done = &done;
                s.spawn(move || {
                    let mut answers = [PnNvnShpAnswer::default(); PN_NVN_SHP_ANSWERS];
                    let mut i = t;
                    while !done.load(Relaxed) {
                        i += 7;
                        let k = base + i % 32;
                        let found = find(&mut answers, start(k) + i % 1024, 1);
                        let whole = found == Some((start(k), start(k) + 1024));
                        assert!(
                            whole || ((k - base) % 2 == 0 && found.is_none()),
                            "{k}: {found:?}"
                        );
                        assert_eq!(find(&mut answers, start(k) + 1024, 1), None);
                    }
                });
            }
            for i in 0..20_000 {
                let k = base + i % 16 * 2;
                pn_nvn_shp_remove(object(k));
                add(k);
            }
            done.store(true, Relaxed);
        });
        (0..base + 32)
            .rev()
            .for_each(|k| pn_nvn_shp_remove(object(k)));
    }

    #[test]
    fn a_use_finds_its_pool_with_and_without_a_remembered_answer() {
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let mut answers = [PnNvnShpAnswer::default(); PN_NVN_SHP_ANSWERS];
        let object = |k: usize| std::ptr::without_provenance(0x1000 + k * 64);
        let mut ask = |kind, a, n| {
            let mut range = PnNvnShpRange::default();
            // SAFETY: this thread's own answers.
            let made = unsafe { pn_nvn_shp_use(answers.as_mut_ptr(), kind, a, n, &mut range) };
            // The remembered answer is the same one.
            // SAFETY: as above.
            let again = unsafe { pn_nvn_shp_use(answers.as_mut_ptr(), kind, a, n, &mut range) };
            assert_eq!(made, again);
            (made, range.at, range.size)
        };
        let none = (PnNvnShpUse::AsBefore, 0, 0);
        let data = |at, size| (PnNvnShpUse::Data, at, size);
        assert_eq!(ask(UBO, 0x2_0000, 16), none, "no pool yet");

        pn_nvn_shp_add(object(1), 0x20_0000, 0x1_0000, 0x40, 1);
        pn_nvn_shp_add(object(0), 0x10_0000, 0x1_0000, 0x40, 2);
        assert_eq!(live(), 2);
        assert_eq!(ask(UBO, 0x10_2000, 0x100), data(0x10_2000, 0x100));
        // A size not known runs to the pool's end, one past it is cut there, and one from before the pool starts with it.
        assert_eq!(ask(UBO, 0x10_3000, 0), data(0x10_3000, 0xd000));
        assert_eq!(ask(UBO, 0x10_3000, 0x2_0000), data(0x10_3000, 0xd000));
        assert_eq!(ask(UBO, 0x0f_ff00, 0x200), data(0x10_0000, 0x100));
        // The gap between the two, before the first and after the last.
        for a in [0x0f_0000, 0x11_0000, 0x1f_ffff, 0x21_0000, u64::MAX - 1] {
            assert_eq!(ask(UBO, a, 1), none, "{a:#x}");
        }
        // The two ways to name a program's address place nothing.
        for kind in [0, 1] {
            assert_eq!(ask(kind, 0x20_0000, 0x1_0000).0, PnNvnShpUse::Address);
        }
        assert_eq!(ask(PN_NVN_SHP_KINDS as u32, 0x20_0000, 1), none);

        let mut own = [PnNvnShpAnswer::default(); PN_NVN_SHP_ANSWERS];
        // SAFETY: this thread's own answers.
        let mut holds = |a, n| unsafe { pn_nvn_shp_holds(own.as_mut_ptr(), a, n) };
        assert!(holds(0x10_0100, 0x200) && holds(0x10_0000, 0x1_0000));
        assert!(!holds(0x10_fff0, 0x20) && !holds(0x0f_fff0, 0x20) && !holds(0x10_0100, 0));

        // A pool over another one's memory stays out until that one ends. One initialized again moves, and an answer from before does not hold.
        pn_nvn_shp_add(object(2), 0x20_8000, 0x1_0000, 0x40, 3);
        assert_eq!((live(), ask(UBO, 0x21_0000, 1)), (2, none));
        pn_nvn_shp_add(object(0), 0x30_0000, 0x1000, 0x40, 4);
        assert_eq!((live(), ask(UBO, 0x10_2000, 0x100)), (2, none));
        assert_eq!(ask(UBO, 0x30_0800, 0), data(0x30_0800, 0x800));
        pn_nvn_shp_add(object(3), 0x20_0000, 0x1000, 0x40, 5);
        pn_nvn_shp_add(object(4), 0x20_1000, 0x1000, 0x40, 6);
        pn_nvn_shp_remove(object(4));
        assert_eq!(live(), 2);
        pn_nvn_shp_remove(object(1));
        assert_eq!(live(), 3);
        assert_eq!(ask(UBO, 0x21_0000, 1), data(0x21_0000, 1));
        assert_eq!(ask(UBO, 0x20_0000, 1), data(0x20_0000, 1));
        assert_eq!(ask(UBO, 0x20_1000, 1), none, "ended while it waited");
        (2..4).for_each(|k| pn_nvn_shp_remove(object(k)));
        assert_eq!((live(), ask(UBO, 0x21_0000, 1)), (1, none));

        // Placed as any other pool.
        PLACE.store(true, Relaxed);
        assert_eq!(ask(UBO, 0x30_0800, 0), none);
        pn_nvn_shp_add(object(3), 0x50_0000, 0x1000, 0x40, 5);
        assert_eq!(live(), 1, "no table without a log");
        PLACE.store(false, Relaxed);
        pn_nvn_shp_remove(object(0));
        assert_eq!((live(), ask(UBO, 0x30_0800, 0)), (0, none));

        assert_eq!(live(), 0);
    }

    #[test]
    fn growth_preserves_ranges_gaps_and_waiting_pools() {
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let mut answers = [PnNvnShpAnswer::default(); PN_NVN_SHP_ANSWERS];
        let object = |k: usize| std::ptr::without_provenance(0x1000 + k * 64);
        let start = |k: usize| 0x1_0000 * (2 * k as u64 + 1);
        let add = |k: usize| pn_nvn_shp_add(object(k), start(k), 0x1000, 0x40, k as u64);
        let last = 4 * INLINE;
        // Fill the table in two passes to shift live ranges across every block boundary.
        (0..=last).step_by(2).for_each(add);
        assert_eq!(find(&mut answers, start(INLINE + 1), 1), None);
        (1..last).step_by(2).for_each(add);
        assert_eq!(live(), last + 1);
        let filled = start(INLINE + 1);
        assert_eq!(
            find(&mut answers, filled, 1),
            Some((filled, filled + 0x1000))
        );
        for k in 0..=last {
            let lo = start(k);
            assert_eq!(find(&mut answers, lo, 1), Some((lo, lo + 0x1000)));
            assert_eq!(find(&mut answers, lo + 0x1000, 1), None);
            // A lookup ending exactly at the next start belongs to the gap.
            assert_eq!(find(&mut answers, lo - 1, 1), None);
        }
        let lo = start(last);
        let mut used = PnNvnShpRange::default();
        // SAFETY: the answers and the output range belong to this thread.
        unsafe {
            let ptr = answers.as_mut_ptr();
            assert_eq!(
                pn_nvn_shp_use(ptr, 0, lo, 1, &mut used),
                PnNvnShpUse::Address
            );
            assert_eq!(
                pn_nvn_shp_use(ptr, UBO, lo + 32, 0, &mut used),
                PnNvnShpUse::Data
            );
            assert_eq!(
                used,
                PnNvnShpRange {
                    at: lo + 32,
                    size: 0x1000 - 32
                }
            );
            assert!(pn_nvn_shp_holds(ptr, lo, 0x1000));
        }
        pn_nvn_shp_add(object(last + 1), lo + 32, 64, 0x40, 0);
        assert_eq!(live(), last + 1);
        pn_nvn_shp_remove(object(last));
        assert_eq!(find(&mut answers, lo, 1), None);
        assert_eq!(find(&mut answers, lo + 32, 1), Some((lo + 32, lo + 96)));
        // Removing from the front shifts the promoted pool back into the inline arrays.
        (0..last).for_each(|k| pn_nvn_shp_remove(object(k)));
        assert_eq!(find(&mut answers, lo + 32, 1), Some((lo + 32, lo + 96)));
        pn_nvn_shp_remove(object(last + 1));
        assert_eq!(find(&mut answers, lo + 32, 1), None);
        assert_eq!(live(), 0);
    }
}
