// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Two things the log says of the game's memory pools (`engine/gfx/nvn/nvn_pool.c`).
//!
//! **The census (`DM_NVN_POOLS=1`)**: what the pools hold, to tell which of them the GPU needs as its own memory (on Android
//! every pool with storage becomes placed Vulkan memory, committed whole: `peanuts-docs/reference/memory.md` "Placed pools
//! commit what the game only reserved"). Per pool: its flags and size, the bytes its buffers and its textures cover (a union
//! at 64 KiB), buffer-address queries, the bytes of it that physical mappings of virtual pools reach, and at the log the bytes
//! that are not zero (4 KiB pages). Logged at presents 1, 60 and 300, grouped by flags, then the largest pools. Coverage is
//! what was ever covered (a finalized buffer or texture, an unmapped range keep their bits). Off: nothing is kept.
//!
//! **Alignment**: pools whose GPU address is not on a 64 KB boundary. On hardware NVN maps every pool at a GPU address aligned
//! to the GPU's big page; here the GPU address is the storage's CPU address. `StandardAllocator` blocks of 64 KB and more are
//! 64 KB aligned for that (`rt-memory` `sa_align.rs`); a pool counted here took its storage from elsewhere (another allocator,
//! a static buffer, a part of a larger block), and an engine that cuts it at 64 KB relative to its GPU address loses the front
//! (Vanillaware's ring heaps).

use rt_config::log::{Hex, log};
use rt_ir::objects::{PnNvnMappingRequest, PnNvnMemoryPool};
use std::ffi::c_int;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// `NVN_MEMORY_POOL_FLAGS_VIRTUAL`.
const VIRTUAL: u32 = 0x200;
const SHADER_CODE: u32 = 0x40;
const COMPRESSIBLE: u32 = 0x80;
const PHYSICAL: u32 = 0x100;

/// The work the host has to do after registering a new NVN memory pool.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnNvnPoolPlacement {
    /// A virtual pool needs its own address range until its first mapping.
    pub reserve: bool,
    /// Only non-virtual shader pools participate in deferred placement.
    pub track_shader: bool,
    /// DM_MEM_FILEBACK kinds: 1 for shaders, 2 for possible texture storage.
    pub fileback: c_int,
}

/// Shader code takes precedence over the flags that rule out texture storage.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_pool_placement(flags: u32, storage: bool) -> PnNvnPoolPlacement {
    let shader = flags & SHADER_CODE != 0;
    PnNvnPoolPlacement {
        reserve: !storage && flags & VIRTUAL != 0,
        track_shader: storage && shader && flags & VIRTUAL == 0,
        fileback: if !storage {
            0
        } else if shader {
            1
        } else if flags & (COMPRESSIBLE | PHYSICAL | VIRTUAL) == 0 {
            2
        } else {
            0
        },
    }
}
const BLOCK: u64 = 1 << 16;
const PAGE: u64 = 4096;

/// What a pool is used for.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnNvnPoolUse {
    Buffer,
    Texture,
    /// Mapped into a virtual pool.
    Mapping,
    /// Its address is taken.
    Address,
}

/// The blocks of a pool that something covered, and how often.
#[derive(Default)]
struct Covered {
    times: u32,
    blocks: Vec<bool>,
}

struct Pool {
    object: usize,
    mem: u64,
    size: u64,
    flags: u32,
    /// By [`PnNvnPoolUse`]: buffers, textures, mappings.
    covered: [Covered; 3],
    addresses: u32,
    /// The largest end (offset + size) of a buffer or texture placed in the pool, and what it was when last logged: a line
    /// says when it has grown by 1 MiB or more or crosses 50, 75 or 90 % of the pool.
    high: u64,
    high_logged: u64,
}

struct Census {
    pools: Vec<Pool>,
    outside: u32,
}

static ON: AtomicBool = AtomicBool::new(false);
static CENSUS: Mutex<Census> = Mutex::new(Census {
    pools: Vec::new(),
    outside: 0,
});

fn census() -> MutexGuard<'static, Census> {
    CENSUS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / 1_048_576.0
}

/// How full a pool of `size` bytes is up to `end`.
fn band(end: u64, size: u64) -> usize {
    if end.wrapping_mul(10) >= size.wrapping_mul(9) {
        3
    } else if end.wrapping_mul(4) >= size.wrapping_mul(3) {
        2
    } else {
        usize::from(end.wrapping_mul(2) >= size)
    }
}

impl Pool {
    fn place(&mut self, texture: bool, off: i64, n: u64, outside: &mut u32) {
        let what = if texture { "texture" } else { "buffer" };
        let inside = off >= 0 && off as u64 <= self.size && n <= self.size - off as u64;
        if !inside && *outside < 16 {
            *outside += 1;
            let sign = if off < 0 { "-" } else { "" };
            log(format_args!(
                "[RED] [nvn] pool {}+{}: a {what} at {sign}{}+{} lies outside the pool",
                Hex(self.mem),
                Hex(self.size),
                Hex(off.unsigned_abs()),
                Hex(n)
            ));
        }
        let end = (off as u64).wrapping_add(n);
        if off < 0 || end <= self.high {
            return;
        }
        self.high = end;
        let (now, before) = (band(end, self.size), band(self.high_logged, self.size));
        if now <= before && end - self.high_logged < 1 << 20 {
            return;
        }
        self.high_logged = end;
        let past = if now > before {
            ["", ", past 50 %", ", past 75 %", ", past 90 %"][now]
        } else {
            ""
        };
        log(format_args!(
            "[nvn] pool {}+{} high-water {} ({:.1} MiB free{past}) by a {what} at {}+{}",
            Hex(self.mem),
            Hex(self.size),
            Hex(end),
            mib(self.size.saturating_sub(end)),
            Hex(off as u64),
            Hex(n)
        ));
    }

    fn cover(&mut self, kind: PnNvnPoolUse, off: i64, n: u64) {
        let c = &mut self.covered[kind as usize];
        c.times += 1;
        if off < 0 || off as u64 >= self.size || n == 0 {
            return;
        }
        let end = n.saturating_add(off as u64).min(self.size);
        let blocks = (off as u64 / BLOCK) as usize..=((end - 1) / BLOCK) as usize;
        c.blocks[blocks].fill(true);
    }

    /// The bytes of the blocks `of` says.
    fn bytes(&self, of: impl Fn(usize) -> bool) -> u64 {
        let blocks = self.size.div_ceil(BLOCK);
        let covered = (0..blocks).filter(|&b| of(b as usize));
        covered.map(|b| BLOCK.min(self.size - b * BLOCK)).sum()
    }

    fn covered(&self, kind: PnNvnPoolUse) -> u64 {
        self.bytes(|b| self.covered[kind as usize].blocks[b])
    }

    fn uncovered(&self) -> u64 {
        self.bytes(|b| self.covered.iter().all(|c| !c.blocks[b]))
    }

    /// The bytes in pages that are not all zero. Reads the whole pool, but not what the guest has not mapped.
    fn not_zero(&self, unmapped: impl Fn(usize, u64) -> bool) -> u64 {
        let mut bytes = 0;
        for off in (0..self.size).step_by(PAGE as usize) {
            let (at, n) = ((self.mem + off) as usize, PAGE.min(self.size - off));
            if unmapped(at, n) {
                continue;
            }
            let words = std::ptr::with_exposed_provenance::<u64>(at);
            // SAFETY: the pool is the game's until its Finalize, which takes this lock, and the page is mapped.
            if (0..n as usize / 8).any(|i| unsafe { words.add(i).read_unaligned() } != 0) {
                bytes += n;
            }
        }
        bytes
    }
}

impl Census {
    fn remove(&mut self, which: impl Fn(&Pool) -> bool) {
        if let Some(i) = self.pools.iter().position(which) {
            self.pools.swap_remove(i);
        }
    }

    fn add(&mut self, object: usize, mem: u64, size: u64, flags: u32) {
        // Initialized again without a Finalize.
        self.remove(|p| p.object == object);
        let blocks = size.div_ceil(BLOCK) as usize;
        let covered = || Covered {
            times: 0,
            blocks: vec![false; blocks],
        };
        self.pools.push(Pool {
            object,
            mem,
            size,
            flags,
            covered: [covered(), covered(), covered()],
            addresses: 0,
            high: 0,
            high_logged: 0,
        });
    }

    fn used(&mut self, object: usize, mem: u64, kind: PnNvnPoolUse, off: i64, n: u64) {
        let mut pools = self.pools.iter_mut();
        let Some(pool) = pools.find(|p| p.object == object && p.mem == mem) else {
            return;
        };
        match kind {
            PnNvnPoolUse::Address => pool.addresses += 1,
            PnNvnPoolUse::Mapping => pool.cover(kind, off, n),
            PnNvnPoolUse::Buffer | PnNvnPoolUse::Texture => {
                pool.place(kind == PnNvnPoolUse::Texture, off, n, &mut self.outside);
                pool.cover(kind, off, n);
            }
        }
    }

    fn report(&self, present: u64, unmapped: impl Fn(usize, u64) -> bool) {
        /// A group's pools, their sizes, what buffers, textures, mappings and nothing cover, the bytes not zero, the
        /// address queries.
        #[derive(Default)]
        struct Group {
            flags: u32,
            pools: u32,
            bytes: [u64; 6],
            addresses: u64,
        }
        const GROUPS: usize = 32;
        const LARGEST: usize = 24;
        use PnNvnPoolUse::{Buffer, Mapping, Texture};
        let mut groups: Vec<Group> = Vec::new();
        let mut rows = Vec::new();
        for p in &self.pools {
            let covered = [Buffer, Texture, Mapping].map(|kind| p.covered(kind));
            let (none, not_zero) = (p.uncovered(), p.not_zero(&unmapped));
            // The pools of a flag past the last group count there.
            let known = groups.iter().position(|g| g.flags == p.flags);
            let g = known.unwrap_or_else(|| {
                if groups.len() < GROUPS {
                    groups.push(Group {
                        flags: p.flags,
                        ..Default::default()
                    });
                }
                groups.len() - 1
            });
            let g = &mut groups[g];
            g.pools += 1;
            g.addresses += u64::from(p.addresses);
            let [buffers, textures, mapped] = covered;
            let bytes = [p.size, buffers, textures, mapped, none, not_zero];
            for (sum, n) in g.bytes.iter_mut().zip(bytes) {
                *sum += n;
            }
            rows.push((p, bytes));
        }
        let sum = |i: usize| mib(rows.iter().map(|(_, bytes)| bytes[i]).sum());
        log(format_args!(
            "[nvn] pools at present {present}: {} pools, {:.0} MiB, {:.0} MiB not zero (by flags: count, MiB, covered by buffers, by textures, mapped into virtual pools, by none, not zero, address queries)",
            self.pools.len(),
            sum(0),
            sum(5)
        ));
        for g in &groups {
            let [all, buffers, textures, mapped, none, not_zero] = g.bytes.map(mib);
            log(format_args!(
                "[nvn]   flags {:#05x}: {}, {all:.0} MiB, buffers {buffers:.0}, textures {textures:.0}, mapped {mapped:.0}, none {none:.0}, not zero {not_zero:.0}, address queries {}",
                Hex(g.flags.into()),
                g.pools,
                g.addresses
            ));
        }
        rows.sort_by_key(|(p, _)| std::cmp::Reverse(p.size));
        for (p, bytes) in rows.iter().take(LARGEST) {
            let [_, buffers, textures, mapped, none, not_zero] = bytes.map(mib);
            let times = [Buffer, Texture, Mapping].map(|kind| p.covered[kind as usize].times);
            log(format_args!(
                "[nvn]   pool {}+{} flags {:#05x}: {} buffers {buffers:.1} MiB, {} textures {textures:.1} MiB, {} mappings {mapped:.1} MiB, none {none:.1} MiB, not zero {not_zero:.1} MiB, {} address queries, high-water {}",
                Hex(p.mem),
                Hex(p.size),
                Hex(p.flags.into()),
                times[0],
                times[1],
                times[2],
                p.addresses,
                Hex(p.high)
            ));
        }
    }
}

/// `DM_NVN_POOLS`: whether the census is kept. Before the first pool.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_census_on(on: bool) {
    ON.store(on, Relaxed);
}

/// A pool with storage is initialized: its alignment is looked at, and the census takes it.
///
/// # Safety
/// `pool` must point to an initialized pool object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_pool_added(pool: *const PnNvnMemoryPool) {
    static UNALIGNED: AtomicU32 = AtomicU32::new(0);
    // SAFETY: the caller's contract.
    let (mem, size, flags) = unsafe { ((*pool).mem.addr() as u64, (*pool).size, (*pool).flags) };
    if size >= BLOCK && mem % BLOCK != 0 {
        let count = UNALIGNED.fetch_add(1, Relaxed) + 1;
        if count <= 8 || count.is_power_of_two() {
            log(format_args!(
                "[nvn] memory pool {} size {} flags {}: GPU address {} is {} past a 64 KB boundary (hardware: big-page aligned); {count} such pools so far",
                Hex(pool.addr() as u64),
                Hex(size),
                Hex(flags.into()),
                Hex(mem),
                Hex(mem % BLOCK)
            ));
        }
    }
    if ON.load(Relaxed) && flags & VIRTUAL == 0 {
        census().add(pool.addr(), mem, size, flags);
    }
}

/// A pool is finalized.
///
/// # Safety
/// `pool` must point to a pool object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_pool_removed(pool: *const PnNvnMemoryPool) {
    if ON.load(Relaxed) {
        // SAFETY: the caller's contract.
        let (object, mem) = (pool.addr(), unsafe { (*pool).mem.addr() } as u64);
        census().remove(|p| p.object == object && p.mem == mem);
    }
}

/// A use of the pool, for the census: `n` bytes at `off`.
///
/// # Safety
/// `pool` must be null or point to a pool object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_pool_used(
    pool: *const PnNvnMemoryPool,
    kind: PnNvnPoolUse,
    off: i64,
    n: u64,
) {
    if ON.load(Relaxed) && !pool.is_null() {
        // SAFETY: the caller's contract.
        let mem = unsafe { (*pool).mem.addr() } as u64;
        census().used(pool.addr(), mem, kind, off, n);
    }
}

/// The census in the log. `unmapped` says whether the guest has not mapped `n` bytes at an address.
///
/// # Safety
/// `unmapped` must be right about the pools' storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_census_log(
    present: u64,
    unmapped: unsafe extern "C" fn(at: usize, n: u64) -> c_int,
) {
    if ON.load(Relaxed) {
        // SAFETY: the caller's contract.
        census().report(present, |at, n| unsafe { unmapped(at, n) } != 0);
    }
}

/// Bytes of a buffer backed by this pool for the replay's bounds table. Virtual storage
/// can move, and an oversized buffer still names the part that fits.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_buffer_span(flags: u32, capacity: u64, offset: i64, size: u64) -> u64 {
    if flags & VIRTUAL != 0 || offset < 0 {
        return 0;
    }
    size.min(capacity.saturating_sub(offset as u64))
}

/// Both a pool and its buffers hide the storage when the game cannot map it on the CPU.
/// This does not change their GPU addresses.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_pool_map(flags: u32, storage: *mut u8, offset: i64) -> *mut u8 {
    const CPU_NO_ACCESS: u32 = 1;
    if flags & CPU_NO_ACCESS != 0 {
        std::ptr::null_mut()
    } else {
        storage.wrapping_offset(offset as isize)
    }
}

/// Account for the physical ranges requested, even on a failed mapping. Finish
/// the census before asking the host to place data in shader-code pools.
///
/// # Safety
/// For a positive count, `requests` describes that many live mapping requests.
/// Each non-null physical pool stays readable during the calls to `used` and `bind`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_mapping_uses(
    requests: *const PnNvnMappingRequest,
    count: c_int,
    kind: c_int,
    used: unsafe extern "C" fn(*const PnNvnMemoryPool, PnNvnPoolUse, i64, u64),
    bind: extern "C" fn(c_int, u64, u64),
) {
    if count <= 0 {
        return;
    }
    // SAFETY: the caller provides the complete array and the pools it names.
    let requests = unsafe { std::slice::from_raw_parts(requests, count as usize) };
    for r in requests {
        if !r.phys.is_null() {
            // SAFETY: the caller keeps each physical pool live for the census.
            unsafe { used(r.phys, PnNvnPoolUse::Mapping, r.poff, r.size) };
        }
    }
    for r in requests {
        // SAFETY: physical pools are live. Read only the storage pointer.
        if !r.phys.is_null() {
            let mem = unsafe { (*r.phys).mem };
            if !mem.is_null() {
                bind(
                    kind,
                    (mem.addr() as u64).wrapping_add_signed(r.poff),
                    r.size,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_backed_bytes_of_physical_buffers_enter_the_bounds_table() {
        assert_eq!(pn_nvn_buffer_span(0, 144 << 10, 0, 256 << 10), 144 << 10);
        assert_eq!(pn_nvn_buffer_span(0, 128, 32, 16), 16);
        assert_eq!(pn_nvn_buffer_span(1, 128, 64, u64::MAX), 64);
        for off in [-1, 128, 129] {
            assert_eq!(pn_nvn_buffer_span(0, 128, off, 32), 0);
        }
        assert_eq!(pn_nvn_buffer_span(VIRTUAL | 1, 128, 32, 32), 0);
        assert_eq!(pn_nvn_buffer_span(0, 128, 32, 0), 0);
    }

    #[test]
    fn no_cpu_access_hides_the_pool_and_every_buffer() {
        let mut bytes = [0u8; 64];
        let base = bytes.as_mut_ptr();
        for offset in [0, 17] {
            assert_eq!(
                pn_nvn_pool_map(2, base, offset),
                base.wrapping_add(offset as usize)
            );
            assert!(pn_nvn_pool_map(1, base, offset).is_null());
        }
    }

    #[test]
    fn mapping_uses_physical_offsets_and_ignores_unmaps_and_empty_storage() {
        static SEEN: Mutex<Vec<(i32, u64, u64)>> = Mutex::new(Vec::new());
        extern "C" fn census(_: *const PnNvnMemoryPool, kind: PnNvnPoolUse, off: i64, n: u64) {
            SEEN.lock().unwrap().push((kind as i32, off as u64, n));
        }
        extern "C" fn note(kind: i32, address: u64, bytes: u64) {
            SEEN.lock().unwrap().push((kind, address, bytes));
        }
        let pool = PnNvnMemoryPool {
            magic: 0,
            flags: 0,
            mem: std::ptr::without_provenance_mut(0x10000),
            size: 0x8000,
            vp: std::ptr::null_mut(),
            vmode: 0,
        };
        let empty = PnNvnMemoryPool {
            mem: std::ptr::null_mut(),
            ..pool
        };
        let first = PnNvnMappingRequest {
            phys: &pool,
            poff: 64,
            voff: 2048,
            size: 1024,
            storage_class: 0,
            reserved: 0,
        };
        let requests = [
            first,
            PnNvnMappingRequest {
                phys: std::ptr::null(),
                ..first
            },
            PnNvnMappingRequest {
                phys: &empty,
                ..first
            },
            PnNvnMappingRequest {
                poff: -32,
                size: 8,
                ..first
            },
        ];
        // SAFETY: all objects live across these calls. The callback records addresses only.
        unsafe {
            pn_nvn_mapping_uses(std::ptr::null(), 0, 3, census, note);
            pn_nvn_mapping_uses(requests.as_ptr(), requests.len() as i32, 3, census, note);
        }
        assert_eq!(
            &*SEEN.lock().unwrap(),
            &[
                (PnNvnPoolUse::Mapping as i32, 64, 1024),
                (PnNvnPoolUse::Mapping as i32, 64, 1024),
                (PnNvnPoolUse::Mapping as i32, (-32i64) as u64, 8),
                (3, 0x10040, 1024),
                (3, 0xffe0, 8),
            ]
        );
    }

    #[test]
    fn the_blocks_something_covered_are_counted_once() {
        let mut memory = vec![0u64; 3 * 8192 + 1024];
        let size = memory.len() as u64 * 8;
        memory[0] = 1;
        memory[2 * 512 + 511] = 1;
        let mut c = Census {
            pools: Vec::new(),
            outside: 0,
        };
        let mem = memory.as_ptr().expose_provenance() as u64;
        c.add(1, mem, size, 0x22);
        c.used(1, mem, PnNvnPoolUse::Buffer, 10, 20);
        c.used(1, mem, PnNvnPoolUse::Buffer, 100, 65_536);
        c.used(1, mem, PnNvnPoolUse::Texture, 3 * 65_536, u64::MAX);
        c.used(1, mem, PnNvnPoolUse::Mapping, -1, 8);
        c.used(1, mem, PnNvnPoolUse::Address, 0, 0);
        c.used(1, mem + 8, PnNvnPoolUse::Buffer, 0, size);
        let p = &c.pools[0];
        let covered = [PnNvnPoolUse::Buffer, PnNvnPoolUse::Texture].map(|kind| p.covered(kind));
        assert_eq!(covered, [2 * 65_536, 8192], "the last block is a part");
        assert_eq!((p.uncovered(), p.addresses), (65_536, 1));
        assert_eq!(p.covered.each_ref().map(|c| c.times), [2, 1, 1]);
        assert_eq!(
            (p.not_zero(|_, _| false), p.not_zero(|_, _| true)),
            (8192, 0)
        );
        assert_eq!(p.not_zero(|at, _| at as u64 == mem), 4096);
        // Initialized again: the old one goes.
        c.add(1, mem, 4096, 0x22);
        assert_eq!((c.pools.len(), c.pools[0].addresses), (1, 0));
    }

    #[test]
    fn a_pools_bands_are_a_half_three_quarters_and_nine_tenths() {
        assert_eq!(
            [0, 49, 50, 74, 75, 89, 90, 200].map(|end| band(end, 100)),
            [0, 0, 1, 1, 2, 2, 3, 3]
        );
    }

    #[test]
    fn pool_placement_distinguishes_reservations_shaders_and_texture_candidates() {
        let plan = |flags, storage| {
            let p = pn_nvn_pool_placement(flags, storage);
            (p.reserve, p.track_shader, p.fileback)
        };
        assert_eq!(plan(VIRTUAL | SHADER_CODE, false), (true, false, 0));
        assert_eq!(plan(SHADER_CODE, false), (false, false, 0));
        assert_eq!(plan(0x22, true), (false, false, 2));
        for excluded in [PHYSICAL, VIRTUAL, COMPRESSIBLE] {
            assert_eq!(plan(excluded | 0x22, true), (false, false, 0));
            assert_eq!(
                plan(excluded | SHADER_CODE, true),
                (false, excluded != VIRTUAL, 1)
            );
        }
    }
}
