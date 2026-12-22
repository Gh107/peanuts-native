// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The descriptor pools' ranges in the host's texture and sampler tables (`engine/gfx/nvn/nvn_dpool.c` "Descriptor pools"):
//! each pool gets a base and its registrations go to base + ID, so two pools that use the same IDs do not meet.
//!
//! ASTLIBRA Revision keeps hundreds of small texture and sampler pools live during play (257 and 272 entries: NVN's 256
//! reserved descriptors, then 1 or 16 of the game's), makes thousands more and never finalizes them. With 16 ranges of 512
//! every pool from the 17th read the first pool's numbering (button icons on the title screen, scene art in the dialogue
//! box, the HUD drawn from the font page).
//!
//! - A small pool ([`SMALL`] entries or fewer) gets a range for its IDs past the reserved ones only
//!   ([`PN_NVN_DP_RESERVED`]: nvnDeviceGetInteger 0x11 / 0x12): 16 host entries for a 272-entry pool instead of 512.
//!   Applications never register into the reserved IDs (Fire Emblem: Three Houses' pools fill from 256 up); registrations
//!   into them are skipped, and the Android replay reads a bound handle's ID below 256 of a small pool as no descriptor
//!   (`vka_bind.c` `ubo_tex_id` / `ubo_samp_id`) instead of base + ID, which is in the previous pool's range.
//! - `limit`: the IDs the host table can address (textures [`PN_NVN_DP_TEX_IDS`], samplers 16,384); 0 for none. Only small
//!   pools are held to it: a large pool always gets a range at the table's end, and its IDs past the table are dropped where
//!   they are registered (`vka_tex_desc.c` `gpb_reg_samp`, `vka_treg.h` `treg`). Trails through Daybreak II keeps three
//!   1,048,576-entry texture pools live: bases 0, 1 M and 2 M.
//! - When every slot or the table is taken, the small pool least recently initialized, registered into or bound gives its
//!   slot up to a new small pool. A large pool is never given up and never takes a range given up, so the first pool and the
//!   scenes' pools keep their numbering. A pool given up registers nothing more: its IDs would be the first pool's. A command
//!   buffer recorded against it reads, when it is replayed, the first pool's numbering.

use std::ffi::c_void;
use std::ptr;

/// Pools a table numbers.
pub const PN_NVN_DP_SLOTS: usize = 1024;
/// The texture IDs the registry holds (`vka_treg.h`).
pub const PN_NVN_DP_TEX_IDS: i32 = 16 << 20;
/// The reserved IDs at every pool's start.
pub const PN_NVN_DP_RESERVED: i32 = 256;
const SMALL: i32 = 512;
const SMALL_GRAIN: i32 = 16;
const LARGE_GRAIN: i32 = 256;

/// One pool, or a finalized pool's range.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnNvnDescPool {
    /// Null: finalized.
    pub pool: *const c_void,
    /// What the pool's IDs are added to: `lo`, or `lo - 256` for a small pool.
    pub base: i32,
    /// The host entries the range holds: `lo..lo + cap`. `cap` 0: an alias, a pool over another one's storage that shares
    /// its range, or a captured pool ([`pn_nvn_dp_put`]); never handed out as a free range.
    pub lo: i32,
    pub cap: i32,
    pub small: bool,
    /// Where the descriptors live (the memory pool's memory + offset), null when not known. In NVN two pool objects
    /// initialized over the same memory see the same descriptors.
    pub store: *const c_void,
    /// The table's `clock` at the last use.
    pub used: u32,
}

/// A host table's pools. All zero but `limit` is the empty table. The caller holds its lock.
#[repr(C)]
pub struct PnNvnDescPools {
    pub e: [PnNvnDescPool; PN_NVN_DP_SLOTS],
    /// Slots made.
    pub n: u32,
    /// Where a new range starts.
    pub next: i32,
    pub limit: i32,
    /// The slot looked up last.
    pub hint: u32,
    pub clock: u32,
    /// Small pools given up for newer ones.
    pub evicted: u32,
}

/// Why [`pn_nvn_dp_id`] gave the ID it gave.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnNvnDescIdWhy {
    Placed,
    /// A reserved ID of a small pool: skipped.
    Reserved,
    /// The pool was given up for a newer one: skipped.
    GivenUp,
    /// The pool was never placed (the table was full of large pools and nothing was given up yet): numbered from 0.
    NeverPlaced,
}

/// A pool's ID in the host table.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnNvnDescId {
    /// -1: skip it.
    pub id: i32,
    pub why: PnNvnDescIdWhy,
    /// Whether the pool is a small one.
    pub small: bool,
}

const fn round_up(n: i32, grain: i32) -> i32 {
    n.wrapping_add(grain - 1) & !(grain - 1)
}

impl PnNvnDescPools {
    fn made(&self) -> &[PnNvnDescPool] {
        &self.e[..self.n as usize]
    }

    fn full(&self) -> bool {
        self.n as usize == PN_NVN_DP_SLOTS
    }

    fn slot(&self, pool: *const c_void) -> Option<usize> {
        let hint = self.hint as usize;
        if self.made().get(hint).is_some_and(|e| e.pool == pool) {
            return Some(hint);
        }
        self.made().iter().position(|e| e.pool == pool)
    }

    /// Whether a live pool other than slot `skip` uses the range that starts at `lo`.
    fn shared(&self, skip: usize, lo: i32) -> bool {
        let mut made = self.made().iter().enumerate();
        made.any(|(i, e)| i != skip && !e.pool.is_null() && e.lo == lo)
    }

    /// A new range at the table's end; none past the limit, which holds only for a small pool.
    fn grow(&mut self, size: i32, small: bool) -> Option<i32> {
        let end = self.next.wrapping_add(size);
        if small && self.limit != 0 && end > self.limit {
            return None;
        }
        Some(std::mem::replace(&mut self.next, end))
    }

    /// The least recently used live small pool that can give its slot up: with `need` > 0 one whose range holds `need`
    /// entries, with 0 any. One whose range another live pool shares is passed over (an alias's own slot is not, with
    /// `need` 0), at most 8 times.
    fn least_used_small(&self, need: i32) -> Option<usize> {
        let mut passed = [usize::MAX; 8];
        for k in 0..=passed.len() {
            let mut least: Option<usize> = None;
            for (i, e) in self.made().iter().enumerate() {
                if !e.pool.is_null()
                    && e.small
                    && (need == 0 || e.cap >= need)
                    && !passed.contains(&i)
                    // The clock may wrap.
                    && least.is_none_or(|v| (e.used.wrapping_sub(self.e[v].used) as i32) < 0)
                {
                    least = Some(i);
                }
            }
            let v = least?;
            let alias = need == 0 && self.e[v].cap == 0;
            if alias || !self.shared(v, self.e[v].lo) {
                return Some(v);
            }
            *passed.get_mut(k)? = v;
        }
        None
    }

    /// The base of a pool over the same storage, whose range the new one shares; none when there is no such range.
    fn alias(
        &mut self,
        pool: *const c_void,
        need: i32,
        small: bool,
        store: *const c_void,
    ) -> Option<i32> {
        let mut own: Option<usize> = None;
        for (i, e) in self.made().iter().enumerate() {
            if e.store == store
                && e.cap >= need
                && e.small == small
                && own.is_none_or(|o| e.cap > self.e[o].cap)
            {
                own = Some(i);
            }
        }
        let range = self.e[own?];
        if range.pool.is_null() {
            // The storage's own range, finalized: this pool takes it back.
            let e = &mut self.e[own?];
            (e.pool, e.used) = (pool, self.clock);
            return Some(range.base);
        }
        let mut slot = self
            .made()
            .iter()
            .position(|e| e.pool.is_null() && e.cap == 0);
        if slot.is_none() && !self.full() {
            slot = Some(self.n as usize);
            self.n += 1;
        }
        // No slot: the newest alias of this storage gives its own (the game made another object over the same memory
        // without finalizing the old one).
        let slot = slot.or_else(|| {
            self.made()
                .iter()
                .rposition(|e| e.store == store && e.cap == 0)
        })?;
        self.e[slot] = PnNvnDescPool {
            pool,
            cap: 0,
            used: self.clock,
            ..range
        };
        Some(range.base)
    }

    /// A small pool's slot and range (start, entries) from the least recently used one, when every slot or the table is
    /// taken.
    fn give_up(&mut self, need: i32) -> Option<(usize, i32, i32)> {
        if self.full()
            && let Some(v) = self.least_used_small(0)
        {
            let PnNvnDescPool { lo, cap, .. } = self.e[v];
            if cap >= need && !self.shared(v, lo) {
                return Some((v, lo, cap));
            }
            // Its own range is too small, or shared.
            if let Some(lo) = self.grow(need, true) {
                return Some((v, lo, need));
            }
        }
        // The table is full.
        let v = self.least_used_small(need)?;
        Some((v, self.e[v].lo, self.e[v].cap))
    }

    fn add(&mut self, pool: *const c_void, n: i32, store: *const c_void) -> Option<i32> {
        // The first pool keeps base 0 and its whole range.
        let mut small = self.n > 0 && n > PN_NVN_DP_RESERVED && n <= SMALL;
        let need = if small {
            round_up(n - PN_NVN_DP_RESERVED, SMALL_GRAIN)
        } else {
            round_up(n, LARGE_GRAIN)
        };
        self.clock = self.clock.wrapping_add(1);
        if let Some(i) = self.made().iter().position(|e| e.pool == pool) {
            self.e[i].used = self.clock;
            self.hint = i as u32;
            return Some(self.e[i].base);
        }
        if !store.is_null()
            && let Some(base) = self.alias(pool, need, small, store)
        {
            return Some(base);
        }
        // The smallest finalized range that holds it.
        let made = self.made().iter().enumerate();
        let fit = made
            .filter(|&(i, e)| e.pool.is_null() && e.cap >= need && !self.shared(i, e.lo))
            .min_by_key(|(_, e)| e.cap)
            .map(|(i, _)| i);
        let (slot, mut lo, cap) = if let Some(i) = fit {
            (i, self.e[i].lo, self.e[i].cap)
        } else if !self.full()
            && let Some(lo) = self.grow(need, small)
        {
            self.n += 1;
            (self.n as usize - 1, lo, need)
        } else if small {
            let taken = self.give_up(need)?;
            self.evicted = self.evicted.wrapping_add(1);
            taken
        } else {
            return None;
        };
        if small && lo < PN_NVN_DP_RESERVED {
            // The first pool's range, from 0: a small pool there would number its IDs below 0, so it takes the range whole,
            // or a new one.
            if cap >= n {
                small = false;
            } else {
                lo = self.grow(cap, small)?;
            }
        }
        let base = if small { lo - PN_NVN_DP_RESERVED } else { lo };
        self.e[slot] = PnNvnDescPool {
            pool,
            base,
            lo,
            cap,
            small,
            store,
            used: self.clock,
        };
        self.hint = slot as u32;
        Some(base)
    }

    fn id(&mut self, pool: *const c_void, id: i32) -> PnNvnDescId {
        let Some(i) = self.slot(pool) else {
            let (id, why) = if self.evicted > 0 {
                (-1, PnNvnDescIdWhy::GivenUp)
            } else {
                (id, PnNvnDescIdWhy::NeverPlaced)
            };
            return PnNvnDescId {
                id,
                why,
                small: false,
            };
        };
        self.clock = self.clock.wrapping_add(1);
        self.hint = i as u32;
        let e = &mut self.e[i];
        e.used = self.clock;
        let (id, why) = if e.small && id < PN_NVN_DP_RESERVED {
            (-1, PnNvnDescIdWhy::Reserved)
        } else {
            (e.base.wrapping_add(id), PnNvnDescIdWhy::Placed)
        };
        PnNvnDescId {
            id,
            why,
            small: e.small,
        }
    }
}

/// The base of a pool of `n` entries, for its Initialize: its own if it has one; the base of a pool over the same storage;
/// else the smallest finalized range that holds it, a new range at the table's end, or (a small pool only) the least
/// recently used small pool's slot. -1: no slot at all; the caller numbers it from 0, sharing the first pool's IDs. A pool
/// that takes a finalized range finds the old pool's registrations there until it registers its own, as an NVN pool's new
/// descriptors are whatever its memory held.
///
/// # Safety
/// `pools` must point to a [`PnNvnDescPools`] no other thread uses meanwhile. The other pointers are only compared.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_dp_add(
    pools: *mut PnNvnDescPools,
    pool: *const c_void,
    n: i32,
    store: *const c_void,
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { &mut *pools }.add(pool, n, store).unwrap_or(-1)
}

/// The host ID of a pool's ID, for a registration or a bind; marks the pool used.
///
/// # Safety
/// As for [`pn_nvn_dp_add`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_dp_id(
    pools: *mut PnNvnDescPools,
    pool: *const c_void,
    id: i32,
) -> PnNvnDescId {
    // SAFETY: the caller's contract.
    unsafe { &mut *pools }.id(pool, id)
}

/// The pool's slot, or -1.
///
/// # Safety
/// As for [`pn_nvn_dp_add`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_dp_slot(pools: *const PnNvnDescPools, pool: *const c_void) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { &*pools }.slot(pool).map_or(-1, |i| i as i32)
}

/// Live pools in the table, for the log.
///
/// # Safety
/// As for [`pn_nvn_dp_add`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_dp_live(pools: *const PnNvnDescPools) -> i32 {
    // SAFETY: the caller's contract.
    let made = unsafe { &*pools }.made();
    made.iter().filter(|e| !e.pool.is_null()).count() as i32
}

/// The pool's Finalize: its range is free for a later pool, at its place (the table does not shrink).
///
/// # Safety
/// As for [`pn_nvn_dp_add`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_dp_release(pools: *mut PnNvnDescPools, pool: *const c_void) {
    // SAFETY: the caller's contract.
    let pools = unsafe { &mut *pools };
    if let Some(i) = pools.slot(pool) {
        pools.e[i].pool = ptr::null();
    }
}

/// Adds a pool with the base a frame capture gives it (`vka_replay.c`); nothing when every slot is taken.
///
/// # Safety
/// As for [`pn_nvn_dp_add`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_dp_put(pools: *mut PnNvnDescPools, pool: *const c_void, base: i32) {
    // SAFETY: the caller's contract.
    let pools = unsafe { &mut *pools };
    if !pools.full() {
        pools.e[pools.n as usize] = PnNvnDescPool {
            pool,
            base,
            lo: base,
            cap: 0,
            small: false,
            store: ptr::null(),
            used: 0,
        };
        pools.n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLERS: i32 = 4096 * 4;

    struct Table(Box<PnNvnDescPools>);

    impl Table {
        fn new(limit: i32) -> Self {
            // SAFETY: null pointers and zeros, as the C side's statics start.
            let mut pools: Box<PnNvnDescPools> = unsafe { Box::new(std::mem::zeroed()) };
            pools.limit = limit;
            Self(pools)
        }

        /// Pool `k` of `n` entries over storage of its own.
        fn add(&mut self, k: usize, n: i32) -> i32 {
            // SAFETY: the table is this test's own.
            unsafe { pn_nvn_dp_add(&mut *self.0, pool(k), n, store(k)) }
        }

        fn id(&mut self, k: usize, id: i32) -> PnNvnDescId {
            // SAFETY: the table is this test's own.
            unsafe { pn_nvn_dp_id(&mut *self.0, pool(k), id) }
        }

        /// The base of a pool with a slot.
        fn base(&mut self, k: usize) -> Option<i32> {
            let got = self.id(k, PN_NVN_DP_RESERVED);
            (got.why == PnNvnDescIdWhy::Placed).then_some(got.id - PN_NVN_DP_RESERVED)
        }

        fn release(&mut self, k: usize) {
            // SAFETY: the table is this test's own.
            unsafe { pn_nvn_dp_release(&mut *self.0, pool(k)) }
        }

        fn live(&self) -> u32 {
            // SAFETY: the table is this test's own.
            unsafe { pn_nvn_dp_live(&*self.0) as u32 }
        }
    }

    /// Pool objects and storage are only addresses.
    fn pool(k: usize) -> *const c_void {
        ptr::without_provenance(0x10_0000 + k * 64)
    }

    fn store(k: usize) -> *const c_void {
        ptr::without_provenance(0x1000_0000 + k * 8704)
    }

    #[test]
    fn a_finalized_pools_range_is_used_again() {
        // Mario Tennis Fever makes a 4,096-entry pool for each sub-menu and finalizes it when it is left.
        let mut t = Table::new(0);
        assert_eq!(t.add(0, 131_072), 0);
        for menu in 1..=40 {
            assert_eq!(t.add(menu, 4096), 131_072);
            assert_eq!(t.base(menu), Some(131_072));
            t.release(menu);
            assert_eq!(t.base(menu), None);
        }
        assert_eq!((t.0.next, t.base(0)), (131_072 + 4096, Some(0)));

        // Only by one it holds, and never a live pool's.
        let mut t = Table::new(0);
        assert_eq!((t.add(0, 4096), t.add(1, 4096)), (0, 4096));
        t.release(0);
        assert_eq!((t.add(2, 8192), t.add(3, 4096)), (8192, 0));
    }

    #[test]
    fn a_release_makes_room_in_a_full_table() {
        let mut t = Table::new(0);
        for k in 0..PN_NVN_DP_SLOTS {
            t.add(k, 256);
        }
        t.release(3);
        assert_eq!((t.add(PN_NVN_DP_SLOTS, 256), t.0.evicted), (3 * 256, 0));
    }

    #[test]
    fn thousands_of_small_pools_leave_the_scenes_and_the_newest_alone() {
        // ASTLIBRA Revision: new 272-entry pools over fresh memory, none finalized.
        for (limit, kept) in [(PN_NVN_DP_TEX_IDS, PN_NVN_DP_SLOTS as u32), (SAMPLERS, 700)] {
            let mut t = Table::new(limit);
            t.add(0, 4096);
            for k in 1..=5000 {
                let base = t.add(k, 272);
                assert!(base + PN_NVN_DP_RESERVED >= 4096 && base + 272 <= limit);
                for newest in k.saturating_sub(3).max(1)..=k {
                    assert!(t.base(newest).unwrap() + PN_NVN_DP_RESERVED >= 4096);
                }
                assert_eq!(t.base(0), Some(0));
            }
            assert!(t.0.next <= limit.min(4096 + PN_NVN_DP_SLOTS as i32 * 16));
            assert!(t.live() >= kept);
            assert_eq!(t.0.evicted, 5001 - t.live());
            let mut newest: Vec<_> = (4990..=5000).map(|k| t.base(k).unwrap()).collect();
            newest.sort_unstable();
            assert!(newest.windows(2).all(|w| w[0] + 16 <= w[1]));
        }
    }

    #[test]
    fn small_pools_take_no_entries_for_the_reserved_ids() {
        let mut t = Table::new(SAMPLERS);
        assert_eq!(t.add(0, 4096), 0);
        assert_eq!(
            (t.add(1, 272), t.add(2, 257)),
            (4096 - 256, 4096 + 16 - 256)
        );
        assert!(t.id(1, 256).small && !t.id(0, 256).small);
        // The table fills up: the pool in use keeps its range.
        for k in 3..2003 {
            let base = t.add(k, 257);
            assert!(base + PN_NVN_DP_RESERVED >= 4096 && base + 257 <= SAMPLERS);
            assert_eq!(t.base(1), Some(4096 - 256));
        }
        assert_eq!(t.base(0), Some(0));
        assert!(t.0.next <= SAMPLERS && t.0.evicted > 0);
        assert_eq!(t.0.evicted, 2003 - t.live());
    }

    #[test]
    fn large_pools_are_never_given_up_or_held_to_the_limit() {
        // Trails through Daybreak II; Fire Emblem: Three Houses; Dark Souls Remastered's 12 sampler pools.
        let mut t = Table::new(PN_NVN_DP_TEX_IDS);
        assert_eq!([0, 1, 2].map(|k| t.add(k, 1 << 20)), [0, 1 << 20, 2 << 20]);
        let mut t = Table::new(SAMPLERS);
        assert_eq!((t.add(0, 3856), t.add(1, 4096)), (0, 4096));
        let mut t = Table::new(SAMPLERS);
        for k in 0..12 {
            assert_eq!(t.add(k, 2304), k as i32 * 2304);
        }
        assert_eq!(t.0.evicted, 0);

        let mut t = Table::new(PN_NVN_DP_TEX_IDS);
        let bases = [1 << 20, 4096, 4096, 4096, 4096].map(|n| t.add(t.0.n as usize, n));
        let end = (1 << 20) + 4 * 4096;
        for k in 5..3005 {
            assert!(t.add(k, 272) + PN_NVN_DP_RESERVED >= end);
        }
        assert_eq!([0, 1, 2, 3, 4].map(|k| t.base(k).unwrap()), bases);
        // The slots ran out, the table did not: a 512-entry pool takes a slot and a new range.
        let (next, evicted) = (t.0.next, t.0.evicted);
        for i in 0..4 {
            assert_eq!(t.add(4000 + i as usize, 512), next + i * 256 - 256);
        }
        assert_eq!(t.0.evicted, evicted + 4);
        assert_eq!(t.add(5000, 4096), -1);
    }

    #[test]
    fn pools_over_the_same_storage_share_a_range() {
        let mut t = Table::new(0);
        t.add(0, 4096);
        let base = t.add(1, 4096);
        // SAFETY: the table is this test's own.
        let alias = |t: &mut Table, k| unsafe { pn_nvn_dp_add(&mut *t.0, pool(k), 4096, store(1)) };
        assert_eq!(alias(&mut t, 2), base);
        // One of the two is finalized: its range is not free yet.
        t.release(1);
        assert_eq!((t.add(3, 4096), t.base(2)), (8192, Some(base)));
        // The storage's next pool takes the range back; with both gone it is free.
        assert_eq!(alias(&mut t, 4), base);
        t.release(2);
        t.release(4);
        assert_eq!(t.add(5, 4096), base);
    }

    #[test]
    fn an_id_without_a_range_is_skipped() {
        let mut t = Table::new(PN_NVN_DP_TEX_IDS);
        t.add(0, 4096);
        for k in 1..=1100 {
            t.add(k, 272);
        }
        let skipped = |why, small| PnNvnDescId { id: -1, why, small };
        assert_eq!(t.id(1, 256), skipped(PnNvnDescIdWhy::GivenUp, false));
        assert_eq!(t.id(1100, 10), skipped(PnNvnDescIdWhy::Reserved, true));
        assert_eq!((t.id(0, 10).id, t.id(0, 256).id), (10, 256));

        // Nothing given up yet: every slot is a large pool's.
        let mut t = Table::new(PN_NVN_DP_TEX_IDS);
        for k in 0..=PN_NVN_DP_SLOTS {
            t.add(k, 256);
        }
        let got = t.id(PN_NVN_DP_SLOTS, 300);
        assert_eq!((got.id, got.why), (300, PnNvnDescIdWhy::NeverPlaced));
    }

    #[test]
    fn a_captured_pool_keeps_its_base() {
        let mut t = Table::new(PN_NVN_DP_TEX_IDS);
        // SAFETY: the table is this test's own.
        unsafe { pn_nvn_dp_put(&mut *t.0, pool(7), 70_000) };
        assert_eq!(t.id(7, 123).id, 70_123);
        // SAFETY: as above.
        let slots = [7, 8].map(|k| unsafe { pn_nvn_dp_slot(&*t.0, pool(k)) });
        assert_eq!(slots, [0, -1]);
    }
}
