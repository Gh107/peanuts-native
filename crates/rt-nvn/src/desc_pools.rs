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
//!   ([`RESERVED`]: nvnDeviceGetInteger 0x11 / 0x12): 16 host entries for a 272-entry pool instead of 512.
//!   Applications never register into the reserved IDs (Fire Emblem: Three Houses' pools fill from 256 up); registrations
//!   into them are skipped, and the Android replay reads a bound handle's ID below 256 of a small pool as no descriptor
//!   (`vka_bind.c` `ubo_tex_id` / `ubo_samp_id`) instead of base + ID, which is in the previous pool's range.
//! - `limit`: the IDs the host table can address (textures [`PN_NVN_DP_TEX_IDS`], samplers 16,384); 0 for none. Only small
//!   pools are held to it: a large pool always gets a range at the table's end, and its IDs past the table are dropped where
//!   they are registered (`vka_tex_desc.c` `gpb_reg_samp`, `vka_tex.c` `treg`). Trails through Daybreak II keeps three
//!   1,048,576-entry texture pools live: bases 0, 1 M and 2 M.
//! - When every slot or the table is taken, the small pool least recently initialized, registered into or bound gives its
//!   slot up to a new small pool. A large pool is never given up and never takes a range given up, so the first pool and the
//!   scenes' pools keep their numbering. A pool given up registers nothing more: its IDs would be the first pool's. A command
//!   buffer recorded against it reads, when it is replayed, the first pool's numbering.

use crate::record::{PnNvnImpl, implementations};
use rt_config::log::Lines;
use rt_ir::objects::{PnNvnDescriptorPool, PnNvnMemoryPool};
use std::ffi::c_int;
use std::ffi::c_void;
use std::sync::{Mutex, PoisonError};

// Unreal Engine reads the requested size back at device setup (Octopath Traveler 0).
unsafe extern "C" fn memory_pool(d: &PnNvnDescriptorPool) -> *const PnNvnMemoryPool {
    d.pool
}

unsafe extern "C" fn memory_offset(d: &PnNvnDescriptorPool) -> i64 {
    d.off
}

unsafe extern "C" fn pool_size(d: &PnNvnDescriptorPool) -> c_int {
    d.n
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnTexturePoolGetMemoryPool" => memory_pool,
    c"nvnTexturePoolGetMemoryOffset" => memory_offset,
    c"nvnTexturePoolGetSize" => pool_size,
    c"nvnSamplerPoolGetMemoryPool" => memory_pool,
    c"nvnSamplerPoolGetMemoryOffset" => memory_offset,
    c"nvnSamplerPoolGetSize" => pool_size,
};

/// Pools a table numbers.
const SLOTS: usize = 1024;
/// The texture IDs the registry holds (`rt_texture::registry`).
pub const PN_NVN_DP_TEX_IDS: i32 = 16 << 20;
/// The reserved IDs at every pool's start.
const RESERVED: i32 = 256;
const SMALL: i32 = 512;
const SMALL_GRAIN: i32 = 16;
const LARGE_GRAIN: i32 = 256;

/// One pool, or a finalized pool's range.
#[derive(Clone, Copy)]
struct Pool {
    /// The pool object's address; 0: finalized.
    pool: usize,
    /// What the pool's IDs are added to: `lo`, or `lo - 256` for a small pool.
    base: i32,
    /// The host entries the range holds: `lo..lo + cap`. `cap` 0: an alias, a pool over another one's storage that shares
    /// its range, or a captured pool ([`pn_nvn_dp_put`]); never handed out as a free range.
    lo: i32,
    cap: i32,
    small: bool,
    /// Where the descriptors live (the memory pool's memory + offset), 0 when not known. In NVN two pool objects
    /// initialized over the same memory see the same descriptors.
    store: usize,
    /// The table's `clock` at the last use.
    used: u32,
}

/// A host table's pools.
struct Pools {
    e: [Pool; SLOTS],
    /// Slots made.
    n: u32,
    /// Where a new range starts.
    next: i32,
    limit: i32,
    /// The slot looked up last.
    hint: u32,
    clock: u32,
    /// Small pools given up for newer ones.
    evicted: u32,
}

/// Why [`Pools::id`] gave the ID it gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Why {
    Placed,
    /// A reserved ID of a small pool: skipped.
    Reserved,
    /// The pool was given up for a newer one: skipped.
    GivenUp,
    /// The pool was never placed (the table was full of large pools and nothing was given up yet): numbered from 0.
    NeverPlaced,
}

/// A pool's ID in the host table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HostId {
    /// -1: skip it.
    id: i32,
    why: Why,
    /// Whether the pool is a small one.
    small: bool,
}

const fn round_up(n: i32, grain: i32) -> i32 {
    n.wrapping_add(grain - 1) & !(grain - 1)
}

impl Pools {
    const fn new(limit: i32) -> Self {
        const FREE: Pool = Pool {
            pool: 0,
            base: 0,
            lo: 0,
            cap: 0,
            small: false,
            store: 0,
            used: 0,
        };
        Self {
            e: [FREE; SLOTS],
            n: 0,
            next: 0,
            limit,
            hint: 0,
            clock: 0,
            evicted: 0,
        }
    }

    fn made(&self) -> &[Pool] {
        &self.e[..self.n as usize]
    }

    fn full(&self) -> bool {
        self.n as usize == SLOTS
    }

    fn slot(&self, pool: usize) -> Option<usize> {
        let hint = self.hint as usize;
        if self.made().get(hint).is_some_and(|e| e.pool == pool) {
            return Some(hint);
        }
        self.made().iter().position(|e| e.pool == pool)
    }

    /// Whether a live pool other than slot `skip` uses the range that starts at `lo`.
    fn shared(&self, skip: usize, lo: i32) -> bool {
        let mut made = self.made().iter().enumerate();
        made.any(|(i, e)| i != skip && e.pool != 0 && e.lo == lo)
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
                if e.pool != 0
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
    fn alias(&mut self, pool: usize, need: i32, small: bool, store: usize) -> Option<i32> {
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
        if range.pool == 0 {
            // The storage's own range, finalized: this pool takes it back.
            let e = &mut self.e[own?];
            (e.pool, e.used) = (pool, self.clock);
            return Some(range.base);
        }
        let mut slot = self.made().iter().position(|e| e.pool == 0 && e.cap == 0);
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
        self.e[slot] = Pool {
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
            let Pool { lo, cap, .. } = self.e[v];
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

    /// The base of a pool of `n` entries, for its Initialize: its own if it has one; the base of a pool over the same
    /// storage; else the smallest finalized range that holds it, a new range at the table's end, or (a small pool only) the
    /// least recently used small pool's slot. None: no slot at all; it is numbered from 0, sharing the first pool's IDs. A
    /// pool that takes a finalized range finds the old pool's registrations there until it registers its own, as an NVN
    /// pool's new descriptors are whatever its memory held.
    fn add(&mut self, pool: usize, n: i32, store: usize) -> Option<i32> {
        // The first pool keeps base 0 and its whole range.
        let mut small = self.n > 0 && n > RESERVED && n <= SMALL;
        let need = if small {
            round_up(n - RESERVED, SMALL_GRAIN)
        } else {
            round_up(n, LARGE_GRAIN)
        };
        self.clock = self.clock.wrapping_add(1);
        if let Some(i) = self.made().iter().position(|e| e.pool == pool) {
            self.e[i].used = self.clock;
            self.hint = i as u32;
            return Some(self.e[i].base);
        }
        if store != 0
            && let Some(base) = self.alias(pool, need, small, store)
        {
            return Some(base);
        }
        // The smallest finalized range that holds it.
        let made = self.made().iter().enumerate();
        let fit = made
            .filter(|&(i, e)| e.pool == 0 && e.cap >= need && !self.shared(i, e.lo))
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
        if small && lo < RESERVED {
            // The first pool's range, from 0: a small pool there would number its IDs below 0, so it takes the range whole,
            // or a new one.
            if cap >= n {
                small = false;
            } else {
                lo = self.grow(cap, small)?;
            }
        }
        let base = if small { lo - RESERVED } else { lo };
        self.e[slot] = Pool {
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

    /// The host ID of a pool's ID, for a registration or a bind; marks the pool used.
    fn id(&mut self, pool: usize, id: i32) -> HostId {
        let Some(i) = self.slot(pool) else {
            let (id, why) = if self.evicted > 0 {
                (-1, Why::GivenUp)
            } else {
                (id, Why::NeverPlaced)
            };
            return HostId {
                id,
                why,
                small: false,
            };
        };
        self.clock = self.clock.wrapping_add(1);
        self.hint = i as u32;
        let e = &mut self.e[i];
        e.used = self.clock;
        let (id, why) = if e.small && id < RESERVED {
            (-1, Why::Reserved)
        } else {
            (e.base.wrapping_add(id), Why::Placed)
        };
        HostId {
            id,
            why,
            small: e.small,
        }
    }

    fn live(&self) -> usize {
        self.made().iter().filter(|e| e.pool != 0).count()
    }

    /// The pool's Finalize: its range is free for a later pool, at its place (the table does not shrink).
    fn release(&mut self, pool: usize) {
        if let Some(i) = self.slot(pool) {
            self.e[i].pool = 0;
        }
    }

    /// Adds a pool with the base a frame capture gives it; nothing when every slot is taken.
    fn put(&mut self, pool: usize, base: i32) {
        if !self.full() {
            self.e[self.n as usize] = Pool {
                pool,
                base,
                lo: base,
                cap: 0,
                small: false,
                store: 0,
                used: 0,
            };
            self.n += 1;
        }
    }
}

/// What `DM_NVN_TEXPOOL_RANGE` holds a texture pool to, by slot of the texture table. It is set at each Initialize, also
/// when the pool takes a finalized range, which may be larger than the pool.
#[derive(Clone, Copy)]
struct Held {
    /// The IDs the pool may register; 0 for none (a captured pool, which has no Initialize).
    ids: i32,
    registered: u64,
    highest: i32,
}

/// How often the lines were due that are said at 1, 10, 100, ... times: a line per call buries the log.
struct Said {
    full: u32,
    given_up: u32,
    lost: u32,
    reserved: u32,
    past: u32,
    /// The lines due, written once the tables are free.
    lines: Lines,
}

fn due(count: &mut u32) -> Option<u32> {
    *count = count.wrapping_add(1);
    let power = (0..9).any(|e| 10u32.pow(e) == *count);
    power.then_some(*count)
}

/// Both of the host's tables.
struct Tables {
    textures: Pools,
    samplers: Pools,
    held: [Held; SLOTS],
    said: Said,
}

/// Small sampler pools are held to 16,384 IDs, the sampler table's size before it held 32,768 (`vka_tex_desc.c`
/// `gpb_reg_samp`): kept on purpose, so they recycle as before.
static TABLES: Mutex<Tables> = Mutex::new(Tables::new(PN_NVN_DP_TEX_IDS, 4096 * 4));

/// Takes a step with the tables, then writes its lines.
fn tables<R>(step: impl FnOnce(&mut Tables) -> R) -> R {
    let mut t = TABLES.lock().unwrap_or_else(PoisonError::into_inner);
    let done = step(&mut t);
    let lines = std::mem::take(&mut t.said.lines);
    drop(t);
    lines.write();
    done
}

/// The IDs Vulkan's descriptor set 1 addresses (`rt_texture::registry::PN_TEX_GPU_IDS`).
const SET_1_IDS: i32 = 1 << 20;

impl Tables {
    const fn new(textures: i32, samplers: i32) -> Self {
        const FREE: Held = Held {
            ids: 0,
            registered: 0,
            highest: 0,
        };
        Self {
            textures: Pools::new(textures),
            samplers: Pools::new(samplers),
            held: [FREE; SLOTS],
            said: Said {
                full: 0,
                given_up: 0,
                lost: 0,
                reserved: 0,
                past: 0,
                lines: Lines::new(),
            },
        }
    }

    fn of(&mut self, texture: bool) -> (&mut Pools, &'static str, &mut Said) {
        let (pools, kind) = if texture {
            (&mut self.textures, "texture")
        } else {
            (&mut self.samplers, "sampler")
        };
        (pools, kind, &mut self.said)
    }

    fn add(&mut self, texture: bool, pool: usize, n: i32, store: usize) {
        let (t, kind, said) = self.of(texture);
        let (had, given_up) = (t.n, t.evicted);
        let base = t.add(pool, n, store);
        let (slots, live, next, limit) = (t.n as usize, t.live(), t.next, t.limit);
        let Some(base) = base else {
            if let Some(times) = due(&mut said.full) {
                said.lines.say(format_args!(
                    "[RED] {kind} pools: no slot left ({live} live, table {next} of {limit}, {times} times so far): later ones share the first pool's numbering"
                ));
            }
            return;
        };
        if t.n > had {
            if had > 0 && slots <= 64 {
                said.lines.say(format_args!(
                    "[nvn] pool #{slots} ({kind}, {n} entries): numbered from {base} in the host table, separate from the earlier pools"
                ));
            }
            if [128, 256, 512, SLOTS].contains(&slots) {
                said.lines.say(format_args!(
                    "[nvn] {kind} pools: {slots} slots, {live} live, table {next} of {limit}"
                ));
            }
        }
        if t.evicted > given_up && due(&mut said.given_up).is_some() {
            said.lines.say(format_args!(
                "[nvn] {kind} pools: {} older ones given up for newer ones ({live} live, {slots} slots, table {next} of {limit}: the game makes new pools without finalizing the old)",
                t.evicted
            ));
        }
    }

    fn id(&mut self, texture: bool, pool: usize, id: i32) -> HostId {
        let (t, kind, said) = self.of(texture);
        let got = t.id(pool, id);
        if got.why == Why::GivenUp
            && let Some(times) = due(&mut said.lost)
        {
            said.lines.say(format_args!(
                "[RED] a {kind} pool given up for a newer one is used again ({times} times so far, {} given up): its registrations are skipped, binds read the first pool's numbering",
                t.evicted
            ));
        }
        if got.why == Why::Reserved
            && let Some(times) = due(&mut said.reserved)
        {
            said.lines.say(format_args!(
                "[RED] the game uses reserved {kind} ID {id} of a small pool ({times} times so far): skipped"
            ));
        }
        got
    }

    /// Holds a texture pool to `range` IDs.
    fn hold(&mut self, pool: usize, n: i32, range: i32) {
        let Some(i) = self.textures.slot(pool) else {
            return;
        };
        let ids = round_up(n, LARGE_GRAIN).min(range);
        let base = self.textures.e[i].base;
        self.held[i] = Held {
            ids,
            registered: 0,
            highest: 0,
        };
        let past = if base + ids > SET_1_IDS {
            ": past the 2^20 IDs Vulkan's set 1 addresses"
        } else {
            ""
        };
        self.said.lines.say(format_args!(
            "[nvn] texture pool #{}: {n} entries, IDs 0-{} from host ID {base} (DM_NVN_TEXPOOL_RANGE){past}",
            i + 1,
            ids - 1
        ));
    }

    /// Whether the held texture pool may register `id`. The pool's use is logged at each power of two of its registrations
    /// from 64.
    fn may_register(&mut self, pool: usize, id: i32) -> bool {
        let Some(i) = self.textures.slot(pool) else {
            return true;
        };
        let (base, held) = (self.textures.e[i].base, &mut self.held[i]);
        held.highest = held.highest.max(id);
        held.registered += 1;
        let Held {
            ids,
            registered,
            highest,
        } = *held;
        if registered >= 64 && registered.is_power_of_two() {
            self.said.lines.say(format_args!(
                "[nvn] texture pool #{} (host base {base}, range {ids}): {registered} registrations, highest ID {highest}",
                i + 1
            ));
        }
        if ids == 0 || id < ids {
            return true;
        }
        self.said.past += 1;
        if self.said.past <= 8 {
            self.said.lines.say(format_args!(
                "[RED] texture pool #{}: ID {id} is past its host range of {ids} (DM_NVN_TEXPOOL_RANGE): the registration is dropped",
                i + 1
            ));
        }
        false
    }
}

/// A texture (or sampler) pool's Initialize: `n` entries over the storage at `store` (null when not known). Gives the end of
/// the host table's used part.
///
/// `range` is `DM_NVN_TEXPOOL_RANGE`, for texture pools; 0 is off. Ys X: Nordics makes three texture pools of 1,048,576
/// entries and uses them in turn, one a frame: they are numbered from 0, 1048576 and 2097152, past the IDs Vulkan's set 1
/// addresses. The switch gives each texture pool at most that many IDs, so that several large pools fit below 2^20, and
/// drops its IDs from there, or from its own size, with a red line (16384 for that game, whose IDs stay below 500).
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_dp_init(
    texture: bool,
    pool: *const c_void,
    n: i32,
    store: *const c_void,
    range: i32,
) -> i32 {
    let entries = if range > 0 { n.min(range) } else { n };
    tables(|t| {
        t.add(texture, pool.addr(), entries, store.addr());
        if range > 0 {
            t.hold(pool.addr(), n, range);
        }
        t.of(texture).0.next
    })
}

/// The host ID of a registration, -1 to drop it: a reserved ID of a small pool, a pool given up for a newer one (its IDs
/// would overwrite the first pool's), or one past `range` (as for [`pn_nvn_dp_init`]).
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_dp_reg(texture: bool, pool: *const c_void, id: i32, range: i32) -> i32 {
    tables(|t| {
        let got = t.id(texture, pool.addr(), id).id;
        let dropped = range > 0 && got >= 0 && !t.may_register(pool.addr(), id);
        if dropped { -1 } else { got }
    })
}

/// What a bound pool's IDs are added to: 0, the first pool's numbering, for a pool with no slot. `first`, which may be
/// null, takes its lowest ID with host entries: 256 for a small pool, whose reserved IDs would land in the previous pool's
/// range, else 0.
///
/// # Safety
/// `first` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_dp_base(
    texture: bool,
    pool: *const c_void,
    first: *mut i32,
) -> i32 {
    let got = tables(|t| t.id(texture, pool.addr(), RESERVED));
    let placed = got.id >= 0;
    // SAFETY: the caller's contract.
    if let Some(first) = unsafe { first.as_mut() } {
        *first = if placed && got.small { RESERVED } else { 0 };
    }
    if placed { got.id - RESERVED } else { 0 }
}

/// The pool's Finalize.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_dp_release(texture: bool, pool: *const c_void) {
    tables(|t| t.of(texture).0.release(pool.addr()));
}

/// A captured descriptor pool's bases, as its Initialize gave them (`vka_replay.c`, which runs without the game).
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_dp_put(pool: *const c_void, tex_base: i32, samp_base: i32) {
    tables(|t| {
        t.textures.put(pool.addr(), tex_base);
        t.samplers.put(pool.addr(), samp_base);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_queries_return_the_original_storage_and_unrounded_size() {
        let storage = std::mem::MaybeUninit::<PnNvnMemoryPool>::uninit();
        let d = PnNvnDescriptorPool {
            pool: storage.as_ptr(),
            off: (1 << 35) + 128,
            n: 257,
        };
        // SAFETY: an initialized descriptor. None of the queries dereference its pool.
        unsafe {
            assert_eq!(memory_pool(&d), storage.as_ptr());
            assert_eq!(memory_offset(&d), (1 << 35) + 128);
            assert_eq!(pool_size(&d), 257);
        }
    }

    const SAMPLERS: i32 = 4096 * 4;

    struct Table(Box<Pools>);

    impl Table {
        fn new(limit: i32) -> Self {
            Self(Box::new(Pools::new(limit)))
        }

        /// Pool `k` of `n` entries over storage of its own.
        fn add(&mut self, k: usize, n: i32) -> i32 {
            self.0.add(pool(k), n, store(k)).unwrap_or(-1)
        }

        fn id(&mut self, k: usize, id: i32) -> HostId {
            self.0.id(pool(k), id)
        }

        /// The base of a pool with a slot.
        fn base(&mut self, k: usize) -> Option<i32> {
            let got = self.id(k, RESERVED);
            (got.why == Why::Placed).then_some(got.id - RESERVED)
        }

        fn release(&mut self, k: usize) {
            self.0.release(pool(k));
        }

        fn live(&self) -> u32 {
            self.0.live() as u32
        }
    }

    /// Pool objects and storage are only addresses.
    fn pool(k: usize) -> usize {
        0x10_0000 + k * 64
    }

    fn store(k: usize) -> usize {
        0x1000_0000 + k * 8704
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
        for k in 0..SLOTS {
            t.add(k, 256);
        }
        t.release(3);
        assert_eq!((t.add(SLOTS, 256), t.0.evicted), (3 * 256, 0));
    }

    #[test]
    fn thousands_of_small_pools_leave_the_scenes_and_the_newest_alone() {
        // ASTLIBRA Revision: new 272-entry pools over fresh memory, none finalized.
        for (limit, kept) in [(PN_NVN_DP_TEX_IDS, SLOTS as u32), (SAMPLERS, 700)] {
            let mut t = Table::new(limit);
            t.add(0, 4096);
            for k in 1..=5000 {
                let base = t.add(k, 272);
                assert!(base + RESERVED >= 4096 && base + 272 <= limit);
                for newest in k.saturating_sub(3).max(1)..=k {
                    assert!(t.base(newest).unwrap() + RESERVED >= 4096);
                }
                assert_eq!(t.base(0), Some(0));
            }
            assert!(t.0.next <= limit.min(4096 + SLOTS as i32 * 16));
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
            assert!(base + RESERVED >= 4096 && base + 257 <= SAMPLERS);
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
            assert!(t.add(k, 272) + RESERVED >= end);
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
        let alias = |t: &mut Table, k| t.0.add(pool(k), 4096, store(1)).unwrap();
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
        let skipped = |why, small| HostId { id: -1, why, small };
        assert_eq!(t.id(1, 256), skipped(Why::GivenUp, false));
        assert_eq!(t.id(1100, 10), skipped(Why::Reserved, true));
        assert_eq!((t.id(0, 10).id, t.id(0, 256).id), (10, 256));

        // Nothing given up yet: every slot is a large pool's.
        let mut t = Table::new(PN_NVN_DP_TEX_IDS);
        for k in 0..=SLOTS {
            t.add(k, 256);
        }
        let got = t.id(SLOTS, 300);
        assert_eq!((got.id, got.why), (300, Why::NeverPlaced));
    }

    #[test]
    fn a_captured_pool_keeps_its_base() {
        let mut t = Table::new(PN_NVN_DP_TEX_IDS);
        t.0.put(pool(7), 70_000);
        assert_eq!(t.id(7, 123).id, 70_123);
        assert_eq!((t.0.slot(pool(7)), t.0.slot(pool(8))), (Some(0), None));
    }

    #[test]
    fn the_least_recently_used_pool_is_found_across_a_wrapped_clock() {
        for clock in [0, u32::MAX - 700, u32::MAX / 2 - 700] {
            let mut t = Table::new(SAMPLERS);
            t.0.clock = clock;
            t.add(0, 4096);
            for k in 1..=768 {
                t.add(k, 272);
            }
            assert_eq!(t.0.evicted, 0);
            t.id(1, 256);
            t.add(2000, 272);
            assert_eq!((t.base(1).is_some(), t.base(2)), (true, None), "{clock:#x}");
        }
    }

    #[test]
    fn a_range_switch_holds_a_texture_pool_to_its_ids() {
        let mut t = Box::new(Tables::new(PN_NVN_DP_TEX_IDS, SAMPLERS));
        t.add(true, pool(0), 16384, store(0));
        t.hold(pool(0), 1 << 20, 16384);
        t.add(true, pool(1), 300, store(1));
        t.hold(pool(1), 300, 16384);
        assert!(t.may_register(pool(0), 16383) && !t.may_register(pool(0), 16384));
        assert!(t.may_register(pool(1), 511) && !t.may_register(pool(1), 512));
        assert_eq!((t.held[0].registered, t.held[0].highest), (2, 16384));
        // A captured pool has no Initialize, so no limit.
        t.textures.put(pool(2), 70_000);
        assert!(t.may_register(pool(2), 1 << 20));
    }

    #[test]
    fn a_line_is_due_at_powers_of_ten() {
        let mut count = 0;
        let times: Vec<_> = (0..1000).filter_map(|_| due(&mut count)).collect();
        assert_eq!(times, [1, 10, 100, 1000]);
    }
}
