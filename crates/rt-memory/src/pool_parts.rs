// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Large memory pools placed by parts, and joining the parts (`vka_mem.c` `gpb_pool_need`, "Joining parts";
//! peanuts-docs/reference/memory.md "Placed pools commit what the game only reserved"): the range arithmetic.
//!
//! When the GPU is given `[a, e)` in a pool placed by parts, the granules of the pool it touches become placed memory
//! (granules counted from the pool's start), not the whole pool. An ask that covers the whole pool
//! (nvnMemoryPoolGetBufferAddress) places all of it. The caller aligns the part outward to the placed-map alignment, as it
//! does a whole pool.
//!
//! An ask across a part placed earlier and one placed now lies in two segments: [`pn_mem_seg_run`] finds the run of
//! segments to join into one. A buffer of a virtual pool may lie across segments of several pools the same way
//! ([`pn_mem_seg_join_plan`]); [`PnJoinRefusals`] remembers the ranges that cannot be joined.

use std::ffi::c_void;

const MIB: u64 = 1 << 20;

/// The cap every join had before it was measured, in MiB: the measured cap is never less.
pub const PN_MEM_JOIN_MIN_MB: u64 = 256;
/// The most a join takes, in MiB: the range of `DM_VK_PLACE_JOIN_MB`.
pub const PN_MEM_JOIN_MAX_MB: u64 = 2048;

/// Whether a pool of `size` bytes is placed by parts. `part_min` 0: never. A pool of less than two granules is placed
/// whole: a part would be most of it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pool_by_parts(size: u64, part_min: u64, granule: u64) -> bool {
    part_min != 0 && granule != 0 && size >= part_min && size >= granule.wrapping_mul(2)
}

fn part(mem: u64, size: u64, a: u64, e: u64, granule: u64) -> Option<(u64, u64)> {
    let end = mem.wrapping_add(size);
    if granule == 0 || e <= a || a >= end || e <= mem || (a <= mem && e >= end) {
        return None;
    }
    // The ask as offsets in the pool.
    let start = a.saturating_sub(mem);
    let stop = e.min(end).wrapping_sub(mem);
    let start = start - start % granule;
    let stop = match stop % granule {
        0 => stop,
        over => stop.wrapping_add(granule - over),
    };
    // The last granule may be short, and the round up may wrap.
    let stop = if stop > size || stop < start {
        size
    } else {
        stop
    };
    if start == 0 && stop == size {
        return None;
    }
    Some((mem.wrapping_add(start), mem.wrapping_add(stop)))
}

/// The part of the pool `[mem, mem + size)` to place for the ask `[a, e)`: the granules it touches, clipped to the pool,
/// into `[*lo, *hi)`. False when the ask covers the whole pool or lies outside it: the caller places the whole pool.
///
/// # Safety
/// `lo` and `hi` must be writable; they are written only when the answer is true.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_pool_part(
    mem: u64,
    size: u64,
    a: u64,
    e: u64,
    granule: u64,
    lo: *mut u64,
    hi: *mut u64,
) -> bool {
    let Some(part) = part(mem, size, a, e, granule) else {
        return false;
    };
    // SAFETY: the caller's contract.
    unsafe { (*lo, *hi) = part };
    true
}

/// Whether `[a, e)`, cut to the pool, lies in granules that are all placed already. `placed` has a bit for each granule of the
/// pool, or is null for a pool that is not placed by parts.
///
/// # Safety
/// `placed` must be null or have the bits of a pool of `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_parts_placed(
    placed: *const u64,
    mem: u64,
    size: u64,
    granule: u64,
    a: u64,
    e: u64,
) -> bool {
    let (from, to) = (a.saturating_sub(mem), e.min(mem + size).saturating_sub(mem));
    // SAFETY: the caller's contract: the last granule asked for lies in the pool.
    let is = |k: u64| unsafe { placed.add((k >> 6) as usize).read() } >> (k & 63) & 1 != 0;
    !placed.is_null() && (to <= from || (from / granule..=(to - 1) / granule).all(is))
}

/// Notes the granules of `[lo, hi)`, a range of the pool, as placed.
///
/// # Safety
/// As for [`pn_mem_parts_placed`], and nobody else has the bits.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_parts_mark(
    placed: *mut u64,
    mem: u64,
    granule: u64,
    lo: u64,
    hi: u64,
) {
    if placed.is_null() || hi <= lo {
        return;
    }
    for k in (lo - mem) / granule..=(hi - 1 - mem) / granule {
        // SAFETY: the caller's contract.
        unsafe { *placed.add((k >> 6) as usize) |= 1 << (k & 63) };
    }
}

/// The caller's segment table (`vka_mem.c` `g_sg`): `n` segments sorted by start and disjoint, `stride` bytes apart. Each
/// starts with its bounds `[lo, hi)` as two `uint64_t` and has an `int` at `alias_off`, not 0 for an exported-alias segment, an
/// `int` at `refs_off`, the pools that hold it, and a pointer at `shadow_off`, not null for a shadow buffer's.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnSegTable {
    pub segs: *const c_void,
    pub stride: usize,
    pub alias_off: usize,
    pub refs_off: usize,
    pub shadow_off: usize,
    pub n: i32,
}

impl PnSegTable {
    /// # Safety
    /// The table must be as [`PnSegTable`] says and `i` below its `n`.
    unsafe fn bounds(&self, i: usize) -> [u64; 2] {
        // SAFETY: the caller's contract.
        unsafe { *self.segs.byte_add(i * self.stride).cast() }
    }

    /// # Safety
    /// As for [`Self::bounds`].
    unsafe fn is_alias(&self, i: usize) -> bool {
        // SAFETY: the caller's contract.
        unsafe {
            *self
                .segs
                .byte_add(i * self.stride + self.alias_off)
                .cast::<i32>()
                != 0
        }
    }

    /// Whether it can become one with a neighbour: a pool holds it, and its memory is neither an alias nor a shadow buffer's.
    ///
    /// # Safety
    /// As for [`Self::bounds`].
    unsafe fn joins(&self, i: usize) -> bool {
        // SAFETY: the caller's contract.
        unsafe {
            let segment = self.segs.byte_add(i * self.stride);
            let shadow = segment
                .byte_add(self.shadow_off)
                .cast::<*const c_void>()
                .read();
            segment.byte_add(self.refs_off).cast::<i32>().read() > 0
                && !self.is_alias(i)
                && shadow.is_null()
        }
    }

    /// The first and last segment of the run that holds `[a, e)` end to end.
    ///
    /// # Safety
    /// The table must be as [`PnSegTable`] says.
    unsafe fn run(&self, a: u64, e: u64) -> Option<(usize, usize)> {
        let n = usize::try_from(self.n).unwrap_or(0);
        if e <= a {
            return None;
        }
        // The segments that start at or before a.
        let (mut lo, mut hi) = (0, n);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            // SAFETY: mid < n.
            if unsafe { self.bounds(mid) }[0] <= a {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let first = lo.checked_sub(1)?;
        // SAFETY: first < n.
        let mut end = unsafe { self.bounds(first) }[1];
        if a >= end {
            return None;
        }
        let mut last = first;
        while end < e {
            last += 1;
            if last == n {
                return None;
            }
            // SAFETY: last < n.
            let [next, next_end] = unsafe { self.bounds(last) };
            if next != end {
                return None;
            }
            end = next_end;
        }
        Some((first, last))
    }
}

/// The first segments that lie end to end and can be one: two, and as many after them as fit in `cap` and `max_alloc` (0: any)
/// bytes, at most 32. False: there are none.
///
/// # Safety
/// `table` must be as [`PnSegTable`] says and not change meanwhile; `k0` and `k1` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_seg_contiguous(
    table: PnSegTable,
    cap: u64,
    max_alloc: u64,
    k0: *mut i32,
    k1: *mut i32,
) -> bool {
    let n = usize::try_from(table.n).unwrap_or(0);
    // SAFETY: the caller's contract; `i + 1` is below `n`.
    let next = |i: usize| unsafe {
        table.joins(i) && table.joins(i + 1) && table.bounds(i)[1] == table.bounds(i + 1)[0]
    };
    let Some(first) = (0..n.saturating_sub(1)).find(|&i| next(i)) else {
        return false;
    };
    // SAFETY: as above.
    let bytes = |last: usize| unsafe { table.bounds(last)[1] - table.bounds(first)[0] };
    let fits = |last: usize| bytes(last) <= cap && (max_alloc == 0 || bytes(last) <= max_alloc);
    let mut last = first + 1;
    while last + 1 < n && last + 1 - first < 32 && next(last) && fits(last + 1) {
        last += 1;
    }
    // SAFETY: the caller's contract.
    unsafe { (*k0, *k1) = (first as i32, last as i32) };
    true
}

/// The run of placed segments that holds `[a, e)`: their number, from `*k0` to `*k1`. 1: one segment holds it, nothing to
/// join. 0: some byte of it lies in no segment (`*k0` and `*k1` are not written).
///
/// # Safety
/// `table` must be as [`PnSegTable`] says and not change meanwhile; `k0` and `k1` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_seg_run(
    table: PnSegTable,
    a: u64,
    e: u64,
    k0: *mut i32,
    k1: *mut i32,
) -> i32 {
    // SAFETY: the caller's contract.
    let Some((first, last)) = (unsafe { table.run(a, e) }) else {
        return 0;
    };
    // SAFETY: as above.
    unsafe { (*k0, *k1) = (first as i32, last as i32) };
    (last - first + 1) as i32
}

/// Whether the segments that hold `[a, e)` can be joined into one, and the run (`*k0` to `*k1`, written unless the answer is
/// -4):
///
/// - 0: one segment holds it already
/// - 1: placed segments, to join
/// - 2: exported-alias segments, to join
/// - -1: refused, placed and exported-alias segments mixed
/// - -2: refused, the whole run is larger than `cap`
/// - -3: refused, the whole run is larger than `max_alloc` (0: no such limit)
/// - -4: refused, some byte of `[a, e)` lies in no segment
///
/// # Safety
/// As for [`pn_mem_seg_run`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_seg_join_plan(
    table: PnSegTable,
    a: u64,
    e: u64,
    cap: u64,
    max_alloc: u64,
    k0: *mut i32,
    k1: *mut i32,
) -> i32 {
    // SAFETY: the caller's contract.
    let Some((first, last)) = (unsafe { table.run(a, e) }) else {
        return -4;
    };
    // SAFETY: as above.
    unsafe { (*k0, *k1) = (first as i32, last as i32) };
    if first == last {
        return 0;
    }
    // SAFETY: the run lies in the table.
    let (lo, hi, aliases) = unsafe {
        let aliases = (first..=last).filter(|&k| table.is_alias(k)).count();
        (table.bounds(first)[0], table.bounds(last)[1], aliases)
    };
    let size = hi.wrapping_sub(lo);
    if aliases != 0 && aliases != last - first + 1 {
        -1
    } else if cap == 0 || size > cap {
        -2
    } else if max_alloc != 0 && size > max_alloc {
        -3
    } else if aliases != 0 {
        2
    } else {
        1
    }
}

/// The largest run of segments one join takes, in bytes, when memory is not under pressure (`vka_mem.c` `join_mem`; under
/// pressure `pn_mem_join_floor_mb`: lmkd kills by stall time, and a second copy of a large run is exactly what would stall).
///
/// A join holds the joined bytes twice for a moment (the new allocation before the old ones are freed), so its size is what
/// the phone has free for it when the join is decided: half of what MemAvailable (`avail`, 0 when not known) holds past the
/// texture cache's own `reserve` (`texlimit.rs`: the RAM kept free for the game and the system, which a join must not take
/// either), from [`PN_MEM_JOIN_MIN_MB`] to [`PN_MEM_JOIN_MAX_MB`]. A run that is refused stays in parts, and the draws that
/// need it in one piece are skipped for good, so a cap fixed for the smallest phone cost every phone those draws
/// (NieR:Automata's 288 to 368 MiB runs past the old 256). `DM_VK_PLACE_JOIN_MB` fixes the cap instead
/// ([`pn_mem_join_mode`]).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_join_cap(avail: u64, reserve: u64) -> u64 {
    let half = avail.saturating_sub(reserve) / 2;
    (half & !(MIB - 1)).clamp(PN_MEM_JOIN_MIN_MB * MIB, PN_MEM_JOIN_MAX_MB * MIB)
}

/// Where the cap comes from: the fixed cap in MiB (0: joins off) when `DM_VK_PLACE_JOIN_MB` is set, held to
/// [`PN_MEM_JOIN_MAX_MB`] (the bytes it becomes stay in range), or -1 for the measured cap ([`pn_mem_join_cap`]): not set,
/// -1, or not a number.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_join_mode(env_set: bool, env: f64) -> i64 {
    if env_set && env >= 0.0 {
        env.min(PN_MEM_JOIN_MAX_MB as f64) as i64
    } else {
        -1
    }
}

/// An ask of the GPU for `[a, e)` (`vka_mem.c` `pool_need`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnPoolAsk {
    /// The generation of the pools not wholly placed.
    pub generation: u64,
    pub a: u64,
    pub e: u64,
    /// Whether it needs the range in one piece.
    pub join: bool,
}

/// Whether the record of an ask with nothing left to do (`vka_mem.c` `t_neg`) answers a later one: only when the recorded
/// ask did all the later one needs. An ask that only placed (`gpb_pool_place`: a texture's storage) leaves a range across
/// two parts not joined, so a joining ask of the same range (the same texture as a linear or buffer texture, its address, a
/// command naming it) must not be answered from it.
///
/// # Safety
/// Both must point to a [`PnPoolAsk`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_ask_answers(rec: *const PnPoolAsk, ask: *const PnPoolAsk) -> bool {
    // SAFETY: the caller's contract.
    let (rec, ask) = unsafe { (&*rec, &*ask) };
    rec.generation == ask.generation && ask.a >= rec.a && ask.e <= rec.e && (rec.join || !ask.join)
}

/// The refused ranges remembered.
pub const PN_MEM_JOIN_REFUSALS: usize = 64;

/// A range that cannot be joined while the segment table is at `generation`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnJoinRefusal {
    pub generation: u64,
    pub a: u64,
    pub e: u64,
}

/// The last refused joins across pools. All zero is the empty list. The caller holds its lock.
#[repr(C)]
pub struct PnJoinRefusals {
    pub e: [PnJoinRefusal; PN_MEM_JOIN_REFUSALS],
    /// The entry the next refusal takes.
    pub next: u32,
}

impl PnJoinRefusals {
    fn holds(&self, generation: u64, a: u64, e: u64) -> bool {
        self.e
            .iter()
            .any(|r| r.generation == generation && r.e > r.a && a <= r.a && r.e <= e)
    }
}

/// Whether `[a, e)`, or a part of it, was refused while the segment table is at `generation`.
///
/// # Safety
/// `refusals` must point to a zeroed or used [`PnJoinRefusals`] no other thread changes meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_join_refused(
    refusals: *const PnJoinRefusals,
    generation: u64,
    a: u64,
    e: u64,
) -> bool {
    // SAFETY: the caller's contract.
    unsafe { &*refusals }.holds(generation, a, e)
}

/// Remembers that `[a, e)` was refused while the segment table is at `generation`, in place of the oldest refusal.
///
/// # Safety
/// `refusals` must point to a zeroed or used [`PnJoinRefusals`] no other thread uses meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_join_refuse(
    refusals: *mut PnJoinRefusals,
    generation: u64,
    a: u64,
    e: u64,
) {
    // SAFETY: the caller's contract.
    let refusals = unsafe { &mut *refusals };
    if e <= a || refusals.holds(generation, a, e) {
        return;
    }
    let i = refusals.next as usize % PN_MEM_JOIN_REFUSALS;
    refusals.e[i] = PnJoinRefusal { generation, a, e };
    refusals.next = (i as u32 + 1) % PN_MEM_JOIN_REFUSALS as u32;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A segment of the caller's table: more than its bounds, as `vka_mem.c`'s `seg_t`.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Seg {
        lo: u64,
        hi: u64,
        shadow: u64,
        refs: i32,
        alias: i32,
    }

    fn seg(lo: u64, hi: u64) -> Seg {
        let (shadow, refs, alias) = (0, 1, 0);
        Seg {
            lo,
            hi,
            shadow,
            refs,
            alias,
        }
    }

    fn table(segs: &[Seg]) -> PnSegTable {
        PnSegTable {
            segs: segs.as_ptr().cast(),
            stride: size_of::<Seg>(),
            alias_off: std::mem::offset_of!(Seg, alias),
            refs_off: std::mem::offset_of!(Seg, refs),
            shadow_off: std::mem::offset_of!(Seg, shadow),
            n: segs.len() as i32,
        }
    }

    /// The run's length, first and last segment.
    fn run(segs: &[Seg], a: u64, e: u64) -> (i32, i32, i32) {
        let (mut k0, mut k1) = (-1, -1);
        // SAFETY: the table is the slice's.
        let n = unsafe { pn_mem_seg_run(table(segs), a, e, &mut k0, &mut k1) };
        (n, k0, k1)
    }

    fn plan(segs: &[Seg], a: u64, e: u64, cap: u64, max_alloc: u64) -> (i32, i32, i32) {
        let (mut k0, mut k1) = (-1, -1);
        // SAFETY: the table is the slice's.
        let plan =
            unsafe { pn_mem_seg_join_plan(table(segs), a, e, cap, max_alloc, &mut k0, &mut k1) };
        (plan, k0, k1)
    }

    const NONE: (i32, i32, i32) = (0, -1, -1);

    /// Pokopia's 3.4 GiB pool.
    const POOL: u64 = 0x41_479f_b000;
    const SIZE: u64 = 0xdac0_0000;

    #[test]
    fn only_a_large_pool_is_placed_by_parts() {
        let (min, granule) = (1024 * MIB, 64 * MIB);
        assert!(pn_mem_pool_by_parts(SIZE, min, granule));
        assert!(!pn_mem_pool_by_parts(332 * MIB, min, granule));
        assert!(!pn_mem_pool_by_parts(SIZE, 0, granule));
        assert!(!pn_mem_pool_by_parts(SIZE, min, 0));
        assert!(!pn_mem_pool_by_parts(96 * MIB, 64 * MIB, granule));
        assert!(pn_mem_pool_by_parts(128 * MIB, 64 * MIB, granule));
    }

    #[test]
    fn the_first_segments_end_to_end_are_joined_up_to_the_cap() {
        let of = |segs: &[Seg], cap, most| {
            let (mut k0, mut k1) = (-1, -1);
            // SAFETY: the table is the slice's.
            let any = unsafe { pn_mem_seg_contiguous(table(segs), cap, most, &mut k0, &mut k1) };
            any.then_some((k0, k1))
        };
        let segs = [seg(0, 1), seg(2, 4), seg(4, 6), seg(6, 8), seg(8, 10)];
        assert_eq!(of(&segs, 100, 0), Some((1, 4)));
        assert_eq!(of(&segs, 6, 0), Some((1, 3)));
        assert_eq!(of(&segs, 100, 6), Some((1, 3)));
        assert_eq!(of(&segs, 1, 0), Some((1, 2)), "two at least");
        assert_eq!(of(&segs[..2], 100, 0), None);
        assert_eq!(of(&[], 100, 0), None);
        let with = |change: fn(&mut Seg)| {
            let mut segs = segs;
            change(&mut segs[2]);
            of(&segs, 100, 0)
        };
        assert_eq!(with(|s| s.refs = 0), Some((3, 4)), "it only lingers");
        assert_eq!(with(|s| s.alias = 1), Some((3, 4)));
        assert_eq!(with(|s| s.shadow = 1), Some((3, 4)));
        let many: Vec<_> = (0..40).map(|i| seg(i, i + 1)).collect();
        assert_eq!(of(&many, 100, 0), Some((0, 31)));
    }

    #[test]
    fn a_granule_is_placed_once_it_was_marked() {
        let mut bits = [0u64; 2];
        // SAFETY: a pool of 100 granules of 16 bytes at 0x1000.
        unsafe {
            pn_mem_parts_mark(bits.as_mut_ptr(), 0x1000, 16, 0x1010, 0x1030);
            pn_mem_parts_mark(
                bits.as_mut_ptr(),
                0x1000,
                16,
                0x1000 + 16 * 63,
                0x1000 + 16 * 65,
            );
            pn_mem_parts_mark(bits.as_mut_ptr(), 0x1000, 16, 0x1000, 0x1000);
            pn_mem_parts_mark(std::ptr::null_mut(), 0x1000, 16, 0x1000, 0x1010);
        }
        let is = |a, e| {
            // SAFETY: as above.
            unsafe { pn_mem_parts_placed(bits.as_ptr(), 0x1000, 1600, 16, a, e) }
        };
        assert!(is(0x1010, 0x1030) && is(0x102f, 0x1030) && !is(0x100f, 0x1020));
        assert!(!is(0x1010, 0x1031) && is(0x1000 + 16 * 63, 0x1000 + 16 * 65));
        assert!(!is(0x1000 + 1599, u64::MAX), "cut to the pool");
        assert!(is(0, 0x1000), "nothing of it");
        // SAFETY: null.
        assert!(!unsafe { pn_mem_parts_placed(std::ptr::null(), 0x1000, 1600, 16, 0, 0x1000) });
    }

    #[test]
    fn a_part_is_the_granules_the_ask_touches() {
        const G: u64 = 64 * MIB;
        let of = |a, e| part(POOL, SIZE, a, e, G);
        let granules = |first, last| Some((POOL + first * G, POOL + last * G));
        let end = POOL + SIZE;
        // Pokopia's first ask, a buffer 0x25c0000 into the pool.
        assert_eq!(of(POOL + 0x25c_0000, POOL + 0x25d_0000), granules(0, 1));
        assert_eq!(of(POOL + G - 4096, POOL + G + 4096), granules(0, 2));
        assert_eq!(of(POOL + G, POOL + 2 * G), granules(1, 2));
        // The last granule is short (3,500 MiB: 54 granules and 44 MiB).
        let last = Some((POOL + 54 * G, end));
        assert_eq!(of(end - 4096, end), last);
        assert_eq!(of(end - 4096, end + G), last);
        assert_eq!(of(POOL - 4096, POOL + 4096), granules(0, 1));
        // The whole pool, and asks outside it.
        assert_eq!(of(POOL, end), None);
        assert_eq!(of(POOL - G, end + G), None);
        assert_eq!(of(end, end + 4096), None);
        assert_eq!(of(POOL - 8192, POOL), None);
        assert_eq!(of(POOL + 4096, POOL + 4096), None);
        assert_eq!(part(POOL, SIZE, POOL, POOL + 4096, 0), None);
        let both = part(POOL, 2 * G, POOL + 4096, POOL + 2 * G - 4096, G);
        assert_eq!(both, None);
        // Near the top of the address space.
        let top = 0xffff_ffff_ffff_0000 - 4 * G;
        let ask = part(top, 4 * G, top + 3 * G + 4096, top + 4 * G, G);
        assert_eq!(ask, Some((top + 3 * G, top + 4 * G)));

        let (mut lo, mut hi) = (1, 2);
        // SAFETY: both are writable.
        assert!(!unsafe { pn_mem_pool_part(POOL, SIZE, POOL, end, G, &mut lo, &mut hi) });
        assert_eq!((lo, hi), (1, 2));
        // SAFETY: as above.
        assert!(unsafe { pn_mem_pool_part(POOL, SIZE, POOL, POOL + 1, G, &mut lo, &mut hi) });
        assert_eq!((lo, hi), (POOL, POOL + G));
    }

    #[test]
    fn the_cap_is_half_of_the_free_memory_past_the_reserve() {
        let cap = |avail, reserve| pn_mem_join_cap(avail, reserve) / MIB;
        // MemAvailable not known, and little of it: the old fixed 256 MiB.
        assert_eq!((cap(0, 0), cap(300 * MIB, 0)), (256, 256));
        // A 368 MiB run (NieR:Automata) joins with 1 GB free.
        assert_eq!(cap(1000 * MIB, 0), 500);
        assert_eq!(pn_mem_join_cap(1000 * MIB + 12345, 0), 500 * MIB);
        assert_eq!(cap(16000 * MIB, 0), 2048);
        assert_eq!(cap(1512 * MIB, 512 * MIB), 500);
        // A 12 GB phone under its eighth.
        assert_eq!(cap(4000 * MIB, 1536 * MIB), 1232);
        assert_eq!(cap(600 * MIB, 512 * MIB), 256);
        assert_eq!(cap(400 * MIB, 512 * MIB), 256);
    }

    #[test]
    fn the_players_line_fixes_the_cap() {
        assert_eq!(pn_mem_join_mode(false, 0.0), -1);
        assert_eq!(pn_mem_join_mode(true, 1024.0), 1024);
        assert_eq!(pn_mem_join_mode(true, 0.0), 0);
        assert_eq!(pn_mem_join_mode(true, -1.0), -1);
        assert_eq!(pn_mem_join_mode(true, f64::NAN), -1);
        for large in [2049.0, 9e18, 1e30, f64::INFINITY] {
            assert_eq!(pn_mem_join_mode(true, large), 2048);
        }
    }

    #[test]
    fn a_run_holds_the_ask_end_to_end() {
        let segs = [
            seg(0x1000, 0x2000),
            seg(0x2000, 0x3000),
            seg(0x3000, 0x5000),
            seg(0x6000, 0x7000),
        ];
        assert_eq!(run(&segs, 0x1100, 0x1200), (1, 0, 0));
        assert_eq!(run(&segs, 0x1000, 0x2000), (1, 0, 0));
        assert_eq!(run(&segs, 0x1f00, 0x2100), (2, 0, 1));
        assert_eq!(run(&segs, 0x1f00, 0x4000), (3, 0, 2));
        // Across a gap, before the first segment, past the last one, in the gap, an empty ask, no segments.
        assert_eq!(run(&segs, 0x4f00, 0x6100), NONE);
        assert_eq!(run(&segs, 0x0f00, 0x1100), NONE);
        assert_eq!(run(&segs, 0x6f00, 0x7100), NONE);
        assert_eq!(run(&segs, 0x5000, 0x5100), NONE);
        assert_eq!(run(&segs, 0x1100, 0x1100), NONE);
        assert_eq!(run(&[], 0x1100, 0x1200), NONE);
    }

    #[test]
    fn a_plan_says_why_a_range_is_not_joined() {
        let alias = |lo, hi| Seg {
            alias: 1,
            ..seg(lo, hi)
        };
        let segs = [
            seg(0x100_0000, 0x140_0000),
            seg(0x140_0000, 0x180_0000),
            alias(0x180_0000, 0x1c0_0000),
            alias(0x1c0_0000, 0x200_0000),
            seg(0x300_0000, 0x340_0000),
        ];
        let cap = 16 * MIB;
        let plan = |a, e, cap, max_alloc| plan(&segs, a, e, cap, max_alloc);
        assert_eq!(plan(0x100_0000, 0x120_0000, cap, 0), (0, 0, 0));
        assert_eq!(plan(0x120_0000, 0x160_0000, cap, 0), (1, 0, 1));
        assert_eq!(plan(0x190_0000, 0x1e0_0000, cap, 0), (2, 2, 3));
        assert_eq!(plan(0x160_0000, 0x1a0_0000, cap, 0), (-1, 1, 2));
        assert_eq!(plan(0x13f_f000, 0x140_1000, 6 * MIB, 0), (-2, 0, 1));
        assert_eq!(plan(0x13f_f000, 0x140_1000, 0, 0), (-2, 0, 1));
        assert_eq!(plan(0x13f_f000, 0x140_1000, cap, 6 * MIB), (-3, 0, 1));
        assert_eq!(plan(0x13f_f000, 0x140_1000, 8 * MIB, 8 * MIB), (1, 0, 1));
        assert_eq!(plan(0x1e0_0000, 0x310_0000, 64 * MIB, 0), (-4, -1, -1));
    }

    #[test]
    fn a_refused_range_refuses_what_holds_it_until_the_segments_change() {
        // SAFETY: zeros, as the C side's static starts.
        let mut list: PnJoinRefusals = unsafe { std::mem::zeroed() };
        // SAFETY: the list is this test's own.
        let refused = |l: &PnJoinRefusals, g, a, e| unsafe { pn_mem_join_refused(l, g, a, e) };
        // SAFETY: as above.
        let refuse = |l: &mut PnJoinRefusals, g, a, e| unsafe { pn_mem_join_refuse(l, g, a, e) };
        assert!(!refused(&list, 0, 0, u64::MAX));
        refuse(&mut list, 42, 0x160_0000, 0x1a0_0000);
        assert!(refused(&list, 42, 0x160_0000, 0x1a0_0000));
        assert!(refused(&list, 42, 0x140_0000, 0x1c0_0000));
        assert!(!refused(&list, 42, 0x160_0000, 0x180_0000));
        assert!(!refused(&list, 43, 0x160_0000, 0x1a0_0000));
        // Known already, and empty: nothing to add.
        refuse(&mut list, 42, 0x140_0000, 0x1c0_0000);
        refuse(&mut list, 42, 5, 5);
        assert_eq!(list.next, 1);
        // The oldest one goes.
        for k in 0..PN_MEM_JOIN_REFUSALS as u64 {
            refuse(&mut list, 43, k * 16, k * 16 + 8);
        }
        assert_eq!(list.next, 1);
        assert!(!refused(&list, 42, 0x160_0000, 0x1a0_0000));
        assert!(refused(&list, 43, 0, 8));
    }

    #[test]
    fn a_placing_asks_record_does_not_answer_a_joining_ask() {
        let (a, e) = (0x40_37fe_0000, 0x40_3802_0000);
        let ask = |generation, a, e, join| PnPoolAsk {
            generation,
            a,
            e,
            join,
        };
        // SAFETY: both are references.
        let answers = |rec: PnPoolAsk, ask: PnPoolAsk| unsafe { pn_mem_ask_answers(&rec, &ask) };
        let (placed, joined) = (ask(7, a, e, false), ask(7, a, e, true));
        assert!(answers(placed, placed));
        assert!(!answers(placed, joined));
        assert!(!answers(placed, ask(7, a + 0x1000, e - 0x1000, true)));
        assert!(answers(joined, joined) && answers(joined, placed));
        assert!(!answers(joined, ask(8, a, e, true)));
        assert!(!answers(joined, ask(7, a, e + 1, false)));
        assert!(!answers(joined, ask(7, a - 1, e, false)));
    }

    /// A pool's segments, placed as `vka_mem.c` `cover` does (each gap in the part a segment of its own) and joined as
    /// `vka_mem_join_due` does.
    struct Pool {
        mem: u64,
        size: u64,
        segs: Vec<Seg>,
    }

    impl Pool {
        const GRANULE: u64 = 16 * MIB;

        fn new(mem: u64, size: u64) -> Self {
            let segs = Vec::new();
            Self { mem, size, segs }
        }

        fn cover(&mut self, lo: u64, hi: u64) {
            let mut a = lo;
            while a < hi {
                let i = self.segs.partition_point(|s| s.hi <= a);
                match self.segs.get(i).copied() {
                    Some(s) if s.lo <= a => a = s.hi,
                    next => {
                        let e = next.map_or(hi, |s| s.lo.min(hi));
                        self.segs.insert(i, seg(a, e));
                        a = e;
                    }
                }
            }
        }

        /// One ask and the next submission's join: the segments it lay across before the join (1: none).
        fn ask(&mut self, a: u64, e: u64, join: bool) -> i32 {
            if run(&self.segs, a, e).0 == 1 {
                return 1;
            }
            let (lo, hi) = part(self.mem, self.size, a, e, Self::GRANULE).unwrap();
            self.cover(lo, hi);
            let (n, k0, k1) = run(&self.segs, a, e);
            if n > 1 && join {
                let (k0, k1) = (k0 as usize, k1 as usize);
                self.segs[k0].hi = self.segs[k1].hi;
                self.segs.drain(k0 + 1..=k1);
            }
            n
        }

        fn largest(&self) -> u64 {
            self.segs.iter().map(|s| s.hi - s.lo).max().unwrap()
        }
    }

    fn random(x: &mut u64) -> u64 {
        *x ^= *x << 13;
        *x ^= *x >> 7;
        *x ^= *x << 17;
        *x
    }

    #[test]
    fn a_buffer_across_two_parts_ends_in_one_segment() {
        // Pokopia (v0.2.6 log): a part placed earlier, then a buffer from its last granule into the next one.
        const G: u64 = Pool::GRANULE;
        let (b, e) = (0x41_a99d_ab00, 0x41_a99d_ab00 + 0x2_0a60);
        let edge = POOL + (b - POOL).next_multiple_of(G);
        assert!(b < edge && edge < e);
        for join in [false, true] {
            let mut pool = Pool::new(POOL, SIZE);
            assert_eq!(pool.ask(b - 0x10_0000, b - 0xf_f000, join), 1);
            assert_eq!(pool.ask(b, e, join), 2);
            assert_eq!(run(&pool.segs, b, e).0, if join { 1 } else { 2 });
            if join {
                let whole = (pool.segs[0].lo, pool.segs[0].hi);
                assert_eq!(whole, (edge - G, edge + G));
            }
        }
        // Both parts placed by other asks first: nothing to place, still joined.
        let mut pool = Pool::new(POOL, SIZE);
        pool.ask(edge - 0x2000, edge - 0x1000, true);
        pool.ask(edge + 0x1000, edge + 0x2000, true);
        assert_eq!(pool.segs.len(), 2);
        assert_eq!(pool.ask(edge - 0x800, edge + 0x800, true), 2);
        assert_eq!(pool.segs.len(), 1);
    }

    #[test]
    fn every_ask_ends_in_one_segment_and_only_touched_granules_are_placed() {
        const G: u64 = Pool::GRANULE;
        let mut pool = Pool::new(POOL, SIZE);
        let mut touched = [false; SIZE.div_ceil(G) as usize];
        let (mut x, mut across, mut asks) = (0x9e37_79b9_7f4a_7c15, 0, Vec::new());
        for _ in 0..400 {
            let len = if random(&mut x) % 32 == 0 {
                1 + random(&mut x) % (48 * MIB)
            } else {
                256 + random(&mut x) % (512 * 1024)
            };
            let off = random(&mut x) % SIZE;
            let end = (off + len).min(SIZE);
            touched[(off / G) as usize..=((end - 1) / G) as usize].fill(true);
            let (a, e) = (POOL + off, POOL + end);
            across += i32::from(pool.ask(a, e, true) > 1);
            asks.push((a, e));
            assert_eq!(run(&pool.segs, a, e).0, 1);
        }
        assert!(across > 0);
        assert!(asks.iter().all(|&(a, e)| run(&pool.segs, a, e).0 == 1));
        assert!(pool.segs.windows(2).all(|w| w[0].hi <= w[1].lo));
        let aligned = |at: u64| (at - POOL).is_multiple_of(G) || at == POOL + SIZE;
        assert!(pool.segs.iter().all(|s| aligned(s.lo) && aligned(s.hi)));
        let placed: u64 = pool.segs.iter().map(|s| s.hi - s.lo).sum();
        let granules = (0..).zip(touched).filter(|&(_, t)| t);
        let want: u64 = granules.map(|(k, _)| G.min(SIZE - k * G)).sum();
        assert_eq!(placed, want);
        assert!(placed < SIZE);
    }

    #[test]
    fn textures_that_are_only_placed_do_not_grow_one_segment() {
        // Kirby and the Forgotten Land's 1.4 GiB pool, textures of 172 KiB to 1.3 MiB end to end. With joins every texture
        // across a segment's end joins the whole segments, so one keeps growing (352 MiB on the Thor, then refused).
        let (mem, size) = (0x40_377e_c000, 0x5aa0_0000);
        let (mut x, mut a, mut textures) = (0x2545_f491_4f6c_dd1d, mem + 0x1000, Vec::new());
        loop {
            let e = a + 0x2_b400 + random(&mut x) % 0x12_aa00;
            if e > mem + 512 * MIB {
                break;
            }
            textures.push((a, e));
            a = e;
        }
        let place = |join| {
            let mut pool = Pool::new(mem, size);
            for &(a, e) in &textures {
                pool.ask(a, e, join);
            }
            pool
        };
        assert!(place(true).largest() > 256 * MIB);
        let mut pool = place(false);
        assert_eq!(pool.largest(), Pool::GRANULE);
        // A command over a texture across two granules joins just those.
        let across = textures.iter().find(|t| run(&pool.segs, t.0, t.1).0 > 1);
        let &(a, e) = across.unwrap();
        assert_eq!(pool.ask(a, e, true), 2);
        let (n, k, _) = run(&pool.segs, a, e);
        assert_eq!(n, 1);
        let joined = pool.segs[k as usize];
        assert_eq!(joined.hi - joined.lo, 2 * Pool::GRANULE);
    }
}
