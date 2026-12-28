// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Virtual memory pools (flags 0x200): GPU address ranges with no storage of their own, into which `nvnMemoryPoolMapVirtual`
//! maps pages of physical pools (`engine/gfx/nvn/nvn_vpool.c`). The replay reads them through the page table here.
//!
//! **An alias.** When one base describes every request (the same physical pool, the same physical minus virtual offset), the
//! pool's storage points straight at that memory of the physical pool: the same as one set of physical pages on the console,
//! and buffer addresses land on the block the physical pool registered. Super Mario Bros. Wonder has a single 128 MB virtual
//! pool, mapped whole by one request onto one physical pool at offset 0. (It once always failed: the game took the pool as
//! unusable, a buffer later carved from it got a null pool, and `MemoryPoolGetFlags` read null + 4 and crashed.)
//!
//! **Sparse.** Monster Hunter Rise: RE Engine's GPU heap is one 64 GB virtual pool, built from separately allocated 4 MB
//! physical pools mapped at offsets of their own; boot maps 45 of them over the first 180 MB. A virtual pool larger than the
//! whole application pool cannot be one alias of a physical pool, so at `Initialize` it gets an address range of its own
//! (reserved, inaccessible: the pool's size, at most 64 GB), and its mappings are kept in a page table. No page is aliased
//! into that range: it stays inaccessible, and the host and the replay read a mapped page through the table.
//!
//! NVN maps at 4 KB, and the table does too: the physical memory behind each virtual page, and the mapping generation that set
//! it. A texture of a sparse pool is uploaded from what the table points at, with unmapped pages read as 0, and uploaded again
//! only when a mapping in its range changes or the CPU writes a physical page behind it (the physical pools are
//! dirty-tracked). The game fills its sparse textures (flag 0x20, 32 GB into the pool) that way: it writes the tiles on the
//! CPU into 4 MB physical pools, then maps them; no GPU copy writes them.
//!
//! **Which of the two.** Every virtual pool gets a range at `Initialize`, since the game may create its textures and buffers
//! before mapping anything. Its first mapping decides: one that maps the whole pool from offset 0 makes it an alias (Mario's
//! pool: the range is given back, and no object of the pool came before it), anything else makes it sparse. OCTOPATH TRAVELER
//! (Unreal Engine 4) gives each streamed texture a virtual pool of its own (0x20000 to 0x560000 bytes, flags 0x2a1), creates
//! the texture in it, maps its mip tail from a 4 MB physical pool and later the higher mips from other pages of it, after
//! writing their texels there on the CPU: aliased, the texture had no storage (created before any mapping) and the later
//! mappings were refused (`[RED] MapVirtual: non-contiguous mapping`). A pool larger than the application pool is sparse from
//! the start.
//!
//! **Found by address, never through the pool object.** A texture keeps its pool's pointer, and the game may finalize the pool
//! and reuse its memory while the texture is still registered (Mario Kart World on the phone, m18: the replay wrote a stale
//! texture ID of a finalized pool, and its page table's pointer was the game's new bytes, 0xdb6db6db6db0ff06: SIGSEGV). A
//! finalized pool's range reads as unmapped (zeros), or as the pages of a newer pool reserved at the same address.

use crate::dirty;
use rt_config::log::{Hex, log};
use rt_ir::objects::{PnNvnMappingRequest, PnNvnMemoryPool};
use std::ffi::{c_int, c_void};
use std::ptr;
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release, SeqCst},
};
use std::sync::{Mutex, MutexGuard, PoisonError};

const PAGE: u64 = 0x1000;
/// The pages of one leaf of the table, and the bytes it covers.
const LEAF_PAGES: usize = 512;
const LEAF: u64 = LEAF_PAGES as u64 * PAGE;
const MOST_RESERVED: u64 = 64 << 30;

/// `PnNvnMemoryPool::vmode`.
const UNDECIDED: i32 = 0;
const ALIAS: i32 = 1;
const SPARSE: i32 = 2;

#[derive(Clone, Copy)]
struct Page {
    /// The physical memory; 0: none.
    at: u64,
    /// The mapping request that set it.
    generation: u64,
}

/// A virtual pool with a range of its own.
struct Pool {
    /// The game's pool object: compared, never read.
    object: usize,
    /// The reserved range. The pool may be larger than it.
    base: u64,
    len: u64,
    size: u64,
    /// The page table, by [`LEAF`]; `None`: never mapped.
    leaves: Vec<Option<Box<[Page; LEAF_PAGES]>>>,
}

/// Sorted by base.
struct Pools(Vec<Pool>);

static POOLS: Mutex<Pools> = Mutex::new(Pools(Vec::new()));
/// How many there are, for readers without the lock.
static COUNT: AtomicUsize = AtomicUsize::new(0);
/// One more with every mapping request and every sparse pool that goes: a cache built from the tables holds while it is the
/// same. A pool that goes undecided had no page mapped and does not move it.
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn pools() -> MutexGuard<'static, Pools> {
    POOLS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn host_page() -> u64 {
    // SAFETY: no pointers.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as u64 }
}

impl Pool {
    fn page(&self, offset: u64) -> Option<&Page> {
        let leaf = self.leaves[(offset / LEAF) as usize].as_deref()?;
        Some(&leaf[(offset / PAGE) as usize % LEAF_PAGES])
    }

    /// The memory behind a page, `None` for one that is not mapped or lies past the pool.
    fn mapped(&self, offset: u64) -> Option<u64> {
        let page = (offset < self.size).then(|| self.page(offset))??;
        (page.at != 0).then_some(page.at)
    }

    /// The part of the pool that has an address in its range.
    fn addressed(&self) -> u64 {
        self.len.min(self.size)
    }

    /// Maps `size` bytes from `offset` to `physical` on; 0 unmaps them.
    fn set(&mut self, offset: u64, size: u64, physical: u64) {
        let generation = GENERATION.fetch_add(1, SeqCst) + 1;
        for o in (0..size).step_by(PAGE as usize) {
            let leaf = &mut self.leaves[((offset + o) / LEAF) as usize];
            if leaf.is_none() && physical == 0 {
                continue; // never mapped
            }
            let none = Page {
                at: 0,
                generation: 0,
            };
            leaf.get_or_insert_with(|| Box::new([none; LEAF_PAGES]))
                [((offset + o) / PAGE) as usize % LEAF_PAGES] = Page {
                at: if physical == 0 { 0 } else { physical + o },
                generation,
            };
        }
    }

    /// One request; `false` when it is refused.
    fn map(&mut self, r: &PnNvnMappingRequest) -> bool {
        let pool = self.object;
        let (voff, poff) = (r.voff as u64, r.poff as u64);
        let inside = |offset: i64, of: u64| {
            offset >= 0 && (offset as u64).checked_add(r.size).is_some_and(|e| e <= of)
        };
        if !inside(r.voff, self.size) {
            log(format_args!(
                "[RED] virtual pool {pool:#x}: request at {}+{} is beyond the pool's {}",
                Hex(voff),
                Hex(r.size),
                Hex(self.size)
            ));
            return false;
        }
        if (voff | r.size | poff) % PAGE != 0 {
            static UNALIGNED: AtomicU32 = AtomicU32::new(0);
            if UNALIGNED.load(Relaxed) < 8 {
                let n = UNALIGNED.fetch_add(1, Relaxed);
                if n < 8 {
                    let tail = if n == 7 {
                        " (later cases are not logged)"
                    } else {
                        ""
                    };
                    log(format_args!(
                        "[RED] virtual pool {pool:#x}: request {}+{} (physical offset {}) is not 4 KB aligned{tail}",
                        Hex(voff),
                        Hex(r.size),
                        Hex(poff)
                    ));
                }
            }
            return false;
        }
        // SAFETY: a request names a pool the game holds initialized, or none.
        let from = unsafe { r.phys.as_ref() };
        if let Some(p) = from.filter(|p| p.mem.is_null() || !inside(r.poff, p.size)) {
            log(format_args!(
                "[RED] virtual pool {pool:#x}: physical pool {:#x} ({} bytes, storage {:#x}) cannot supply {}+{}",
                r.phys.addr(),
                Hex(p.size),
                p.mem.addr(),
                Hex(poff),
                Hex(r.size)
            ));
            return false;
        }
        let physical = from.map_or(0, |p| p.mem.addr() as u64 + poff);
        self.set(voff, r.size, physical);

        // The game's textures read the table. The GPU cannot address the page: a request the host could alias says so too.
        static TABLE_ONLY: AtomicBool = AtomicBool::new(false);
        static NO_ALIAS: AtomicBool = AtomicBool::new(false);
        let beyond = voff + r.size > self.len;
        if beyond || ((self.base + voff) | r.size | voff | physical) % host_page() != 0 {
            if !TABLE_ONLY.swap(true, Relaxed) {
                log(format_args!(
                    "[nvn] virtual pool {pool:#x}: a request {} ({} {}+{}) is kept in the page table only: textures read it, the GPU cannot address it (later cases are not logged)",
                    if beyond {
                        "beyond the reservation"
                    } else {
                        "not aligned to the host page"
                    },
                    if from.is_some() { "map" } else { "unmap" },
                    Hex(voff),
                    Hex(r.size)
                ));
            }
        } else if from.is_some() && !NO_ALIAS.swap(true, Relaxed) {
            log(format_args!(
                "[RED] virtual pool {pool:#x}: aliasing physical pool pages is not yet on Android (memfd / placed Vulkan memory, peanuts-docs/development/android/PORTING.md)"
            ));
        }
        true
    }

    /// Runs of consecutive physical memory behind `[a, a + n)`, for `run` until it gives `true`; also `true` at a page mapped
    /// after `generation`.
    fn walk(&self, a: u64, n: u64, generation: u64, mut run: impl FnMut(u64, u64) -> bool) -> bool {
        let start = a - self.base;
        let end = (start + n).min(self.size);
        let mut offset = start - start % PAGE;
        let mut open: Option<(u64, u64)> = None;
        while offset < end {
            let Some(page) = self.page(offset) else {
                offset += LEAF - offset % LEAF;
                continue;
            };
            offset += PAGE;
            if page.generation > generation {
                return true;
            }
            if page.at == 0 {
                continue;
            }
            match &mut open {
                Some((_, hi)) if *hi == page.at => *hi += PAGE,
                _ => {
                    if let Some((lo, hi)) = open.replace((page.at, page.at + PAGE))
                        && run(lo, hi - lo)
                    {
                        return true;
                    }
                }
            }
        }
        open.is_some_and(|(lo, hi)| run(lo, hi - lo))
    }

    /// The bytes from `a` on, at most `n`, whose memory is one physical run, and where that starts.
    fn run(&self, a: u64, n: u64) -> (u64, u64) {
        let offset = a - self.base;
        let n = n.min(self.addressed().saturating_sub(offset));
        let (mut run, mut physical) = (0, 0);
        while run < n {
            let within = (offset + run) % PAGE;
            let Some(at) = self.mapped(offset + run).map(|at| at + within) else {
                break;
            };
            if run == 0 {
                physical = at;
            } else if at != physical + run {
                break;
            }
            run += (PAGE - within).min(n - run);
        }
        (run, physical)
    }

    /// Every run of the pool that has an address: from, to, and the physical memory. `out` gives `false` when it wants no more.
    fn runs(&self, mut out: impl FnMut(u64, u64, u64) -> bool) -> bool {
        let pages = self.addressed() / PAGE;
        let mut open: Option<(u64, u64, u64)> = None;
        for (l, leaf) in self.leaves.iter().enumerate() {
            let first = (l * LEAF_PAGES) as u64;
            let leaf = leaf.as_deref().map_or(&[][..], |leaf| leaf);
            for (page, at) in (first..pages).zip(leaf) {
                let from = self.base + page * PAGE;
                match &mut open {
                    Some((lo, hi, physical)) if *hi == from && *physical + (*hi - *lo) == at.at => {
                        *hi += PAGE;
                    }
                    _ => {
                        let next = (at.at != 0).then_some((from, from + PAGE, at.at));
                        if let Some((lo, hi, physical)) = std::mem::replace(&mut open, next)
                            && !out(lo, hi, physical)
                        {
                            return false;
                        }
                    }
                }
            }
        }
        open.is_none_or(|(lo, hi, physical)| out(lo, hi, physical))
    }
}

impl Pools {
    /// The pool whose range `a` lies in. The ranges are disjoint; an address past its pool's range is found by the pool's
    /// pointer. With a stale pointer it is the live pool reserved at `a`, if any.
    fn at(&self, object: usize, a: u64) -> Option<&Pool> {
        let next = self.0.partition_point(|p| p.base <= a);
        let hit = next
            .checked_sub(1)
            .map(|i| &self.0[i])
            .filter(|p| a - p.base < p.addressed());
        if hit.is_some_and(|p| p.object == object) {
            return hit;
        }
        self.0
            .iter()
            .find(|p| p.object == object && a >= p.base && a - p.base < p.size)
            .or(hit)
    }

    fn insert(&mut self, pool: Pool) {
        let i = self.0.partition_point(|p| p.base <= pool.base);
        self.0.insert(i, pool);
        COUNT.store(self.0.len(), Release);
    }

    /// The pool an object's `vp` names: its base.
    fn index(&self, vp: *const c_void) -> Option<usize> {
        self.0
            .binary_search_by_key(&(vp.addr() as u64), |p| p.base)
            .ok()
    }

    /// Gives an object's range back.
    fn remove(&mut self, o: &mut PnNvnMemoryPool) {
        let Some(i) = self.index(o.vp) else {
            return;
        };
        let pool = self.0.remove(i);
        // SAFETY: `pn_mem_vp_reserve` reserved exactly this range.
        unsafe {
            libc::munmap(
                ptr::with_exposed_provenance_mut(pool.base as usize),
                pool.len as usize,
            )
        };
        COUNT.store(self.0.len(), Release);
        if o.vmode == SPARSE {
            GENERATION.fetch_add(1, SeqCst);
        }
        o.vp = ptr::null_mut();
    }
}

/// `nvnMemoryPoolInitialize` of a virtual pool: its own address range, which becomes its storage. One larger than `app_pool`,
/// the application pool, is sparse at once. When no range is to be had, the pool stays without storage.
///
/// # Safety
/// `o` must point to the game's `NVNmemoryPool`, just initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_vp_reserve(o: *mut PnNvnMemoryPool, app_pool: u64) {
    // SAFETY: the caller's contract.
    let pool = unsafe { &mut *o };
    let len = pool.size.min(MOST_RESERVED).next_multiple_of(host_page());
    // SAFETY: a new mapping, at an address of the system's choice.
    let base = unsafe {
        libc::mmap(
            ptr::null_mut(),
            len as usize,
            libc::PROT_NONE,
            libc::MAP_ANONYMOUS | libc::MAP_PRIVATE,
            -1,
            0,
        )
    };
    if base == libc::MAP_FAILED {
        let error = std::io::Error::last_os_error();
        log(format_args!(
            "[RED] virtual pool {:#x}: cannot reserve {} bytes of address space (errno {})",
            o.addr(),
            Hex(len),
            error.raw_os_error().unwrap_or(0)
        ));
        return;
    }
    {
        let mut pools = pools();
        pools.insert(Pool {
            object: o.addr(),
            base: base.expose_provenance() as u64,
            len,
            size: pool.size,
            leaves: vec![None; pool.size.div_ceil(LEAF) as usize],
        });
        pool.vp = base;
        pool.vmode = if pool.size > app_pool {
            SPARSE
        } else {
            UNDECIDED
        };
    }
    pool.mem = base.cast();
    if pool.vmode == SPARSE {
        log(format_args!(
            "[nvn] virtual pool {:#x} ({} bytes, flags {}): sparse, own address range {:#x}+{}, physical pages are remapped into it",
            o.addr(),
            Hex(pool.size),
            Hex(pool.flags.into()),
            base.addr(),
            Hex(len)
        ));
    }
}

/// `nvnMemoryPoolFinalize` of a virtual pool.
///
/// # Safety
/// `o` must point to the game's `NVNmemoryPool`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_vp_release(o: *mut PnNvnMemoryPool) {
    // SAFETY: the caller's contract.
    let pool = unsafe { &mut *o };
    if !pool.vp.is_null() {
        pools().remove(pool);
    }
}

/// What became of a sparse pool's requests.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnMemVpMapped {
    /// The pool is not sparse: [`pn_mem_vp_alias`] takes them.
    NotSparse,
    Mapped,
    /// One was refused, and those after it were not looked at.
    Refused,
}

/// `nvnMemoryPoolMapVirtual`: decides what an undecided pool is, and maps the requests of a sparse one.
///
/// # Safety
/// `o` must point to the game's `NVNmemoryPool` and `requests` to `n` requests, each naming a pool or none.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_vp_map(
    o: *mut PnNvnMemoryPool,
    requests: *const PnNvnMappingRequest,
    n: c_int,
) -> PnMemVpMapped {
    // SAFETY: the caller's contract.
    let requests = unsafe { slice(requests, n) };
    let mut pools = pools();
    // SAFETY: the caller's contract. A request's pool is read only after this reference's last use.
    let pool = unsafe { &mut *o };
    if let Some(first) = requests.first()
        && !pool.vp.is_null()
        && pool.vmode == UNDECIDED
    {
        if !first.phys.is_null() && first.voff == 0 && first.size == pool.size {
            pools.remove(pool);
            pool.mem = ptr::null_mut();
            pool.vmode = ALIAS;
        } else {
            pool.vmode = SPARSE;
        }
    }
    if pool.vmode != SPARSE {
        return PnMemVpMapped::NotSparse;
    }
    let Some(i) = pools.index(pool.vp) else {
        return PnMemVpMapped::NotSparse;
    };
    if requests.iter().all(|r| pools.0[i].map(r)) {
        PnMemVpMapped::Mapped
    } else {
        PnMemVpMapped::Refused
    }
}

/// # Safety
/// `p` must point to `n` requests; with `n` 0 or less it may be anything.
unsafe fn slice<'a>(p: *const PnNvnMappingRequest, n: c_int) -> &'a [PnNvnMappingRequest] {
    match usize::try_from(n) {
        // SAFETY: the caller's contract.
        Ok(n) if n > 0 => unsafe { std::slice::from_raw_parts(p, n) },
        _ => &[],
    }
}

/// The requests of a pool that is not sparse: its storage becomes the physical pool's. `false` when one does not fit that.
///
/// # Safety
/// As for [`pn_mem_vp_map`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_vp_alias(
    o: *mut PnNvnMemoryPool,
    requests: *const PnNvnMappingRequest,
    n: c_int,
) -> bool {
    // SAFETY: the caller's contract.
    for r in unsafe { slice(requests, n) } {
        // Without a physical pool it unmaps: the storage stays as it is.
        if r.phys.is_null() {
            continue;
        }
        // SAFETY: a request names a pool the game holds initialized.
        let (from, from_size) = unsafe { ((*r.phys).mem, (*r.phys).size) };
        // SAFETY: the caller's contract.
        let pool = unsafe { &mut *o };
        if from.is_null() {
            log(format_args!(
                "[RED] MapVirtual: physical pool {:#x} has no storage",
                r.phys.addr()
            ));
            return false;
        }
        let ends = |offset: i64, of: u64| (offset as u64).wrapping_add(r.size) > of;
        if r.voff < 0 || ends(r.voff, pool.size) || ends(r.poff, from_size) {
            log(format_args!(
                "[RED] MapVirtual: request out of range (virtual {}+{} / pool {}, physical {} / pool {})",
                Hex(r.voff as u64),
                Hex(r.size),
                Hex(pool.size),
                Hex(r.poff as u64),
                Hex(from_size)
            ));
            return false;
        }
        let base = from
            .wrapping_offset(r.poff as isize)
            .wrapping_offset(-r.voff as isize);
        if pool.mem.is_null() {
            log(format_args!(
                "[nvn] MapVirtual: the storage of virtual pool {:#x} ({} bytes) points at physical pool {:#x} + {}",
                o.addr(),
                Hex(pool.size),
                r.phys.addr(),
                Hex(r.poff.wrapping_sub(r.voff) as u64)
            ));
        } else if pool.mem != base {
            log(format_args!(
                "[RED] MapVirtual: non-contiguous mapping (true sparse) not implemented: virtual pool {:#x} already maps to {:#x}, this request wants {:#x}",
                o.addr(),
                pool.mem.addr(),
                base.addr()
            ));
            return false;
        }
        pool.mem = base;
    }
    true
}

/// Whether there is a virtual pool with a range of its own.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vp_any_pool() -> bool {
    COUNT.load(Acquire) > 0
}

/// Changes with every mapping, and when a sparse pool goes; 0 while there was no mapping.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vp_generation() -> u64 {
    GENERATION.load(SeqCst)
}

/// Whether `[a, a + n)` touches a virtual pool's own range, which is inaccessible whatever the table maps.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vp_touches(a: u64, n: u64) -> bool {
    let touches = |p: &Pool| a.wrapping_add(n) > p.base && a < p.base + p.len;
    pools().0.iter().any(touches)
}

/// The bytes from `a` on, at most `n`, whose memory is one physical run, and where that starts; 0 for an address that is in no
/// virtual pool or not mapped.
///
/// # Safety
/// `physical` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_vp_run(a: u64, n: u64, physical: *mut u64) -> u64 {
    if !pn_mem_vp_any_pool() || n == 0 {
        return 0;
    }
    let (run, at) = pools().at(0, a).map_or((0, 0), |p| p.run(a, n));
    if run != 0 {
        // SAFETY: the caller's contract.
        unsafe { *physical = at };
    }
    run
}

/// The first `max` runs of every virtual pool: from, to, and the physical memory. How many there are.
///
/// # Safety
/// `from`, `to` and `physical` must each take `max` values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_vp_runs(
    from: *mut u64,
    to: *mut u64,
    physical: *mut u64,
    max: c_int,
) -> c_int {
    if !pn_mem_vp_any_pool() || max <= 0 {
        return 0;
    }
    let mut n = 0;
    let mut out = |lo, hi, at| {
        // SAFETY: the caller's contract: `n` is below `max`.
        unsafe {
            *from.add(n) = lo;
            *to.add(n) = hi;
            *physical.add(n) = at;
        }
        n += 1;
        n < max as usize
    };
    pools().0.iter().all(|p| p.runs(&mut out));
    n as c_int
}

/// Copies `[a, a + n)` of a pool; what is not mapped is 0. How many bytes were not.
///
/// # Safety
/// `to` must take `n` bytes. `object` may be any address.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_vp_copy(
    object: *const PnNvnMemoryPool,
    to: *mut u8,
    a: u64,
    n: u64,
) -> u64 {
    let pools = pools();
    let pool = pools.at(object.addr(), a);
    let (mut done, mut missing) = (0, 0);
    while done < n {
        let at = a + done;
        let len = pool
            .map_or(n, |p| PAGE - (at - p.base) % PAGE)
            .min(n - done);
        let from = pool.and_then(|p| Some(p.mapped(at - p.base)? + (at - p.base) % PAGE));
        // SAFETY: the caller's contract, and a mapped page is the game's memory until it is unmapped, which waits for the lock.
        unsafe {
            let to = to.add(done as usize);
            match from {
                Some(from) => ptr::copy_nonoverlapping(
                    ptr::with_exposed_provenance::<u8>(from as usize),
                    to,
                    len as usize,
                ),
                None => {
                    ptr::write_bytes(to, 0, len as usize);
                    missing += len;
                }
            }
        }
        done += len;
    }
    missing
}

/// Whether the content of `[a, a + n)` may have changed since an upload: a page mapped after `generation`, or a physical page
/// behind it written after `stamp`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vp_since(
    object: *const PnNvnMemoryPool,
    a: u64,
    n: u64,
    generation: u64,
    stamp: u64,
) -> bool {
    let written = |at: u64, n: u64| dirty::since(at as usize, n as usize, stamp);
    let pools = pools();
    pools
        .at(object.addr(), a)
        .is_none_or(|p| p.walk(a, n, generation, written))
}

/// Protects the physical pages behind `[a, a + n)`, before an upload, as for any texture.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vp_protect(object: *const PnNvnMemoryPool, a: u64, n: u64) {
    let protect = |at: u64, n: u64| {
        dirty::protect(at as usize, n as usize);
        false
    };
    if let Some(p) = pools().at(object.addr(), a) {
        p.walk(a, n, u64::MAX, protect);
    }
}

/// Whether every page of `[a, a + n)` has memory behind it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vp_mapped(object: *const PnNvnMemoryPool, a: u64, n: u64) -> bool {
    pools().at(object.addr(), a).is_some_and(|p| {
        let start = a - p.base;
        (start - start % PAGE..start + n)
            .step_by(PAGE as usize)
            .all(|o| p.mapped(o).is_some())
    })
}

/// Whether some page of `[a, a + n)` has memory behind it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vp_any(object: *const PnNvnMemoryPool, a: u64, n: u64) -> bool {
    pools()
        .at(object.addr(), a)
        .is_some_and(|p| p.walk(a, n, u64::MAX, |_, _| true))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pool with these pages mapped: offset, physical memory, pages.
    fn pool(base: u64, len: u64, size: u64, maps: &[(u64, u64, u64)]) -> Pool {
        let mut pool = Pool {
            object: 1,
            base,
            len,
            size,
            leaves: vec![None; size.div_ceil(LEAF) as usize],
        };
        for &(offset, physical, pages) in maps {
            pool.set(offset, pages * PAGE, physical);
        }
        pool
    }

    fn runs(pool: &Pool, most: usize) -> Vec<(u64, u64, u64)> {
        let mut made = Vec::new();
        pool.runs(|lo, hi, physical| {
            made.push((lo - pool.base, hi - pool.base, physical));
            made.len() < most
        });
        made
    }

    #[test]
    fn runs_join_over_leaves_and_end_at_holes_gaps_and_the_range() {
        const MB: u64 = 1 << 20;
        let maps = [
            (2 * MB - 0x2000, 0x48_0000_0000, 5),
            // After a hole of one page.
            (2 * MB + 0x4000, 0x48_0000_6000, 2),
            // Next to it, elsewhere in physical memory.
            (2 * MB + 0x6000, 0x49_0000_0000, 2),
            // Over the end of the range, and past it.
            (4 * MB, 0x4a_0000_0000, 4),
            (5 * MB, 0x4b_0000_0000, 2),
        ];
        let mut p = pool(0x62_0000_0000, 4 * MB + 0x2000, 6 * MB, &maps);
        let first = (2 * MB - 0x2000, 2 * MB + 0x3000, 0x48_0000_0000);
        let second = (2 * MB + 0x4000, 2 * MB + 0x6000, 0x48_0000_6000);
        let third = (2 * MB + 0x6000, 2 * MB + 0x8000, 0x49_0000_0000);
        let last = (4 * MB, 4 * MB + 0x2000, 0x4a_0000_0000);
        assert_eq!(runs(&p, 16), [first, second, third, last]);
        assert_eq!(runs(&p, 2), [first, second]);
        assert_eq!(p.run(p.base + 4 * MB, 0x10000), (0x2000, 0x4a_0000_0000));
        assert_eq!(
            p.run(p.base + 2 * MB + 0x5800, 0x10000),
            (0x800, 0x48_0000_7800)
        );
        assert_eq!(p.run(p.base + 2 * MB + 0x3000, 0x1000), (0, 0));

        // A pool smaller than its range ends at its size.
        (p.len, p.size) = (6 * MB, 2 * MB + 0x1000);
        assert_eq!(runs(&p, 16), [(first.0, 2 * MB + 0x1000, first.2)]);
    }

    fn object(size: u64) -> PnNvnMemoryPool {
        PnNvnMemoryPool {
            magic: PnNvnMemoryPool::MAGIC,
            flags: 0x200,
            mem: ptr::null_mut(),
            size,
            vp: ptr::null_mut(),
            vmode: 0,
        }
    }

    /// `write` from memory the process cannot read fails.
    fn kernel_reads(a: u64, n: u64) -> bool {
        let _alone = crate::test_pipes();
        let mut ends = [0; 2];
        // SAFETY: the pipe is this function's; the kernel checks the address.
        unsafe {
            assert_eq!(libc::pipe(ends.as_mut_ptr()), 0);
            let from = ptr::with_exposed_provenance(a as usize);
            let wrote = libc::write(ends[1], from, n as usize);
            for fd in ends {
                libc::close(fd);
            }
            wrote == n as isize
        }
    }

    /// Frame capture hashes and copies a record's memory in place: it must not take a range that touches a pool's own.
    #[test]
    fn a_pools_own_range_is_what_the_kernel_cannot_read() {
        let page = host_page();
        let mut physical = object(0x4000);
        let mut storage = vec![0u8; 0x8000];
        let aligned = storage.as_mut_ptr().align_offset(PAGE as usize);
        physical.mem = storage[aligned..].as_mut_ptr();
        // Memory with room for the pool's range in the middle, so that both sides of it can be read.
        let mut o = object(2 * page);
        // SAFETY: the objects are this test's; the range is mapped again where the pool has it.
        let around = unsafe {
            pn_mem_vp_reserve(&mut o, u64::MAX);
            let base = o.mem.expose_provenance() as u64;
            for side in [base - page, base + 2 * page] {
                let at = ptr::with_exposed_provenance_mut(side as usize);
                // Something else may lie there already. macOS has no such flag: it takes the address as a hint.
                #[cfg(target_os = "macos")]
                const KEEP: libc::c_int = 0;
                #[cfg(not(target_os = "macos"))]
                const KEEP: libc::c_int = libc::MAP_FIXED_NOREPLACE;
                let flags = libc::MAP_ANONYMOUS | libc::MAP_PRIVATE | KEEP;
                libc::mmap(at, page as usize, libc::PROT_READ, flags, -1, 0);
            }
            base
        };
        let request = PnNvnMappingRequest {
            phys: &physical,
            poff: 0,
            voff: 0,
            size: PAGE,
            storage_class: 0,
            reserved: 0,
        };
        // SAFETY: as above.
        assert_eq!(
            unsafe { pn_mem_vp_map(&mut o, &request, 1) },
            PnMemVpMapped::Mapped
        );
        assert!(pn_mem_vp_mapped(&o, around, PAGE) && pn_mem_vp_any(&o, around, 2 * page));
        for (what, a) in [
            ("a mapped page", around),
            ("a page not mapped", around + page),
            ("a range into the pool", around - 8),
        ] {
            assert!(!kernel_reads(a, 16) && pn_mem_vp_touches(a, 16), "{what}");
        }
        for a in [around - page, around + 2 * page] {
            assert!(!pn_mem_vp_touches(a, 16));
        }
        let own = storage.as_ptr().expose_provenance() as u64;
        assert!(kernel_reads(own, 16) && !pn_mem_vp_touches(own, 16));
        // SAFETY: as above.
        unsafe { pn_mem_vp_release(&mut o) };
        assert!(o.vp.is_null() && !pn_mem_vp_touches(around, 16));
        assert!(
            !pn_mem_vp_any(&o, around, PAGE),
            "a stale pool pointer reads nothing"
        );
    }

    #[test]
    fn unaligned_requests_are_refused_without_moving_generation() {
        let mut o = object(0x100000);
        // SAFETY: local object reserved and released within this test.
        unsafe { pn_mem_vp_reserve(&mut o, 0x10000) };
        let gen_before = pn_mem_vp_generation();
        for (voff, size) in [(0x1, 0x10000), (0xc, 0x30000)] {
            let req = PnNvnMappingRequest {
                phys: ptr::null(),
                poff: 0,
                voff,
                size,
                storage_class: 0,
                reserved: 0,
            };
            // SAFETY: local object and local request.
            assert_eq!(
                unsafe { pn_mem_vp_map(&mut o, &req, 1) },
                PnMemVpMapped::Refused
            );
        }
        assert_eq!(pn_mem_vp_generation(), gen_before);
        // SAFETY: local object reserved above.
        unsafe { pn_mem_vp_release(&mut o) };
    }
}
