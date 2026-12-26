// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The game's live memory pools, for threads that read a texture's pool after the game's call returned (the Vulkan replay).
//!
//! A registered texture keeps its pool's pointer, a guest address: the game may finalize the pool and unmap the memory holding
//! the pool object (and the texture's storage) while the texture ID is still registered and not yet written by the replay
//! (Mario Kart World on the phone, m22 / m23: SIGSEGV reading the page table's pointer of an unmapped pool object, and earlier
//! in an upload of that texture's storage). So the replay never reads a pool object directly: [`pn_mem_pool_live`] answers
//! from this table, and reads the object only under its lock, which a `Finalize` takes before anything is released (the game
//! unmaps the object's memory after `Finalize` returns).
//!
//! A pool initialized again at the same address is another pool: the table has its `Initialize` serial. A reader that goes on
//! to read the texture's storage holds `nvn_pool_use` (`engine/gfx/nvn/nvn_pool.c`, a read lock) from its check until it is
//! done; `nvnMemoryPoolFinalize` takes it for writing before the pool leaves the table, so a pool cannot be finalized, and its
//! memory unmapped, under such a reader.

use rt_ir::objects::PnNvnMemoryPool;
use std::collections::HashMap;
use std::ffi::c_int;
use std::hash::{BuildHasherDefault, Hasher};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The keys are addresses: one multiplication spreads them.
#[derive(Default)]
pub(crate) struct AddressHasher(u64);

impl Hasher for AddressHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, _: &[u8]) {
        unreachable!("an address is a usize, a Vulkan handle a u64")
    }

    fn write_usize(&mut self, address: usize) {
        self.write_u64(address as u64);
    }

    fn write_u64(&mut self, handle: u64) {
        self.0 = handle.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(32);
    }
}

struct Live {
    /// A pool object's address and its serial.
    pools: HashMap<usize, u64, BuildHasherDefault<AddressHasher>>,
    /// The last serial given.
    serial: u64,
}

static LIVE: Mutex<Live> = Mutex::new(Live {
    pools: HashMap::with_hasher(BuildHasherDefault::new()),
    serial: 0,
});

/// Pools finalized, or initialized again at a live pool's address, so far.
static GONE: AtomicU64 = AtomicU64::new(0);

fn live() -> MutexGuard<'static, Live> {
    LIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Live {
    fn add(&mut self, pool: usize) -> u64 {
        self.serial += 1;
        if self.pools.insert(pool, self.serial).is_some() {
            GONE.fetch_add(1, Ordering::SeqCst);
        }
        self.serial
    }
}

/// `nvnMemoryPoolInitialize`: writes the pool object and gives its serial. A reader of a pool initialized again without a
/// `Finalize` sees its new fields only with its new serial.
///
/// # Safety
/// `pool` must point to the game's `NVNmemoryPool`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_pool_init(
    pool: *mut PnNvnMemoryPool,
    flags: u32,
    mem: *mut u8,
    size: u64,
) -> u64 {
    let mut live = live();
    // SAFETY: the caller's contract.
    unsafe {
        *pool = PnNvnMemoryPool {
            magic: PnNvnMemoryPool::MAGIC,
            flags,
            mem,
            size,
            vp: ptr::null_mut(),
            vmode: 0,
        }
    };
    live.add(pool.addr())
}

/// A pool object the host made itself (the frame replayer).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pool_note(pool: *const PnNvnMemoryPool) {
    live().add(pool.addr());
}

/// `nvnMemoryPoolFinalize`, before anything of the pool is released: whether it was live. One finalized already has nothing left to
/// release, and what lies at its start may be a new pool's.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pool_gone(pool: *const PnNvnMemoryPool) -> bool {
    let was_live = live().pools.remove(&pool.addr()).is_some();
    if was_live {
        GONE.fetch_add(1, Ordering::SeqCst);
    }
    was_live
}

/// Whether the storage a texture was registered with, `size` bytes at `mem`, `off` into `pool`, is still that pool's: the pool is
/// live with the `serial` it had then, or was initialized again since with the same bytes at the same offset. The Legend of
/// Zelda: Breath of the Wild plays its second movie into the texture ID of its first, whose pool it made again.
///
/// # Safety
/// `pool` is null or the address of a pool object the game may still name: it is only read while the pool is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_pool_registration_live(
    pool: *const PnNvnMemoryPool,
    serial: u64,
    mem: u64,
    off: i64,
    size: u64,
) -> bool {
    let live = live();
    let Some(&now) = live.pools.get(&pool.addr()) else {
        return false;
    };
    // SAFETY: the game keeps a pool object until its Finalize returns, which waits for this lock.
    now == serial || holds(unsafe { &*pool }, mem, off, size)
}

/// Whether the `size` bytes at `mem` are those `off` into `pool`, one with storage of its own.
fn holds(pool: &PnNvnMemoryPool, mem: u64, off: i64, size: u64) -> bool {
    const PHYSICAL_OR_VIRTUAL: u32 = 0x100 | 0x200; // NVN_MEMORY_POOL_FLAGS_*
    let base = pool.mem.addr() as u64;
    base != 0
        && mem != 0
        && size != 0
        && pool.flags & PHYSICAL_OR_VIRTUAL == 0
        && u64::try_from(off).is_ok_and(|off| {
            base.checked_add(off) == Some(mem)
                && off.checked_add(size).is_some_and(|end| end <= pool.size)
        })
}

/// How often a live pool went, by a `Finalize` or a new `Initialize` at its address: while it is the same, every pool that was
/// live still is.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pool_gone_count() -> u64 {
    GONE.load(Ordering::Acquire)
}

pub(crate) fn pool_snapshot(pool: *const PnNvnMemoryPool) -> Option<(u64, u32, bool)> {
    if pool.is_null() {
        return None;
    }
    let live = live();
    let &serial = live.pools.get(&pool.addr())?;
    // SAFETY: the game keeps a pool object until its Finalize returns, which waits for this lock.
    Some(unsafe { (serial, (*pool).flags, !(*pool).vp.is_null()) })
}

/// A live pool's serial, its flags and whether it reads through a page table; 0 and zeros when it is not live. `flags` and
/// `sparse` may be null.
///
/// # Safety
/// `flags` and `sparse` must be null or writable. `pool` may be any address: only a live pool's is read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_pool_live(
    pool: *const PnNvnMemoryPool,
    flags: *mut u32,
    sparse: *mut c_int,
) -> u64 {
    let (serial, pool_flags, is_sparse) = pool_snapshot(pool).unwrap_or_default();
    // SAFETY: the caller's contract.
    unsafe {
        if let Some(flags) = flags.as_mut() {
            *flags = pool_flags;
        }
        if let Some(sparse) = sparse.as_mut() {
            *sparse = is_sparse.into();
        }
    }
    serial
}

/// The live pool whose storage, or a virtual pool's own address range, holds `addr`: its size, start and flags; 0 when there is
/// none, and the others are left. It asks every pool, for the diagnostics only.
///
/// # Safety
/// `start` and `flags` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_pool_at(addr: u64, start: *mut u64, flags: *mut u32) -> u64 {
    let live = live();
    for &pool in live.pools.keys() {
        // SAFETY: the game keeps a pool object until its Finalize returns, which waits for this lock.
        let (mem, size, f) = unsafe {
            let pool = &*(pool as *const PnNvnMemoryPool);
            (pool.mem.addr() as u64, pool.size, pool.flags)
        };
        if addr.checked_sub(mem).is_some_and(|off| off < size) {
            // SAFETY: the caller's contract.
            unsafe { (*start, *flags) = (mem, f) };
            return size;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(pool: *const PnNvnMemoryPool) -> (u64, u32, c_int) {
        let (mut flags, mut sparse) = (7, 7);
        // SAFETY: both are writable.
        let serial = unsafe { pn_mem_pool_live(pool, &mut flags, &mut sparse) };
        (serial, flags, sparse)
    }

    #[test]
    fn a_registration_outlives_its_pool_only_over_the_same_storage() {
        // SAFETY: a pool object is integers and pointers.
        let mut pool: PnNvnMemoryPool = unsafe { std::mem::zeroed() };
        (pool.mem, pool.size) = (ptr::without_provenance_mut(0x10_0000), 8192);
        let ok = |p: &PnNvnMemoryPool| holds(p, 0x10_1000, 4096, 4096);
        assert!(ok(&pool), "to the last byte");
        assert!(!holds(&pool, 0x10_1000, 4096, 4097), "past the end");
        assert!(!holds(&pool, 0x10_1000, 0, 4096), "at another offset");
        assert!(!holds(&pool, 0x10_1000, -4096, 4096) && !holds(&pool, 0x10_1000, 4096, 0));
        assert!(!holds(&pool, 0x10_1000, 4096, u64::MAX));
        pool.mem = ptr::without_provenance_mut(0x10_1000);
        assert!(!ok(&pool), "the storage moved");
        pool.mem = ptr::null_mut();
        assert!(!holds(&pool, 4096, 4096, 4096), "no storage");
        for flags in [0x100, 0x200] {
            (pool.mem, pool.flags) = (ptr::without_provenance_mut(0x10_0000), flags);
            assert!(!ok(&pool), "a virtual or physical pool");
        }
    }

    /// The table is the process's, so its tests are one.
    #[test]
    fn a_pool_is_live_from_its_initialize_to_its_finalize() {
        // SAFETY: a pool object is integers and pointers.
        let mut pools: [PnNvnMemoryPool; 3] = unsafe { std::mem::zeroed() };
        let [a, b, c] = &mut pools;
        let start = pn_mem_pool_gone_count();
        assert_eq!((ask(a), ask(ptr::null())), ((0, 0, 0), (0, 0, 0)));
        // SAFETY: the test's own objects.
        let init = |p: &mut _, flags| unsafe { pn_mem_pool_init(p, flags, ptr::null_mut(), 64) };
        let (first, second) = (init(a, 0x22), init(b, 0x200));
        assert!(first != 0 && second > first && pn_mem_pool_gone_count() == start);
        assert_eq!(
            (a.magic, a.flags, a.size),
            (PnNvnMemoryPool::MAGIC, 0x22, 64)
        );
        b.vp = ptr::dangling_mut();
        assert_eq!((ask(a), ask(b)), ((first, 0x22, 0), (second, 0x200, 1)));

        a.mem = ptr::without_provenance_mut(0x10_0000);
        let at = |addr| {
            let (mut start, mut flags) = (7, 7);
            // SAFETY: both are writable.
            let size = unsafe { pn_mem_pool_at(addr, &mut start, &mut flags) };
            (size, start, flags)
        };
        assert_eq!(
            (at(0x10_0000), at(0x10_003F)),
            ((64, 0x10_0000, 0x22), (64, 0x10_0000, 0x22))
        );
        assert_eq!((at(0x10_0040), at(0xF_FFFF)), ((0, 7, 7), (0, 7, 7)));

        // Initialized again at a live pool's address: another pool.
        let again = init(a, 0x4);
        assert!(again > second && pn_mem_pool_gone_count() == start + 1);
        assert_eq!(ask(a), (again, 0x4, 0));

        assert!(pn_mem_pool_gone(b) && !pn_mem_pool_gone(b));
        assert_eq!((ask(b), pn_mem_pool_gone_count()), ((0, 0, 0), start + 2));

        // The frame replayer's own pool keeps its fields.
        c.flags = 0x8;
        pn_mem_pool_note(c);
        assert_eq!((ask(c).1, ask(c).0 > again), (0x8, true));
        // The answers' places may be null.
        // SAFETY: null is allowed.
        let serial = unsafe { pn_mem_pool_live(c, ptr::null_mut(), ptr::null_mut()) };
        assert_eq!(serial, ask(c).0);
        pn_mem_pool_gone(a);
        pn_mem_pool_gone(c);
    }
}
