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
//! A pool initialized again at the same address is another pool: the table has its `Initialize` serial. A texture registered
//! with the one before is good again only over the same storage ([`pn_mem_texture_pool_gone`]). A reader that goes on
//! to read the texture's storage holds `nvn_pool_use` (`engine/gfx/nvn/nvn_pool.c`, a read lock) from its check until it is
//! done; `nvnMemoryPoolFinalize` takes it for writing before the pool leaves the table, so a pool cannot be finalized, and its
//! memory unmapped, under such a reader.

use rt_ir::objects::{PnNvnMemoryPool, PnNvnTexture};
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

/// `NVN_MEMORY_POOL_FLAGS_PHYSICAL` and `_VIRTUAL`: what lies at an offset of such a pool is not its own storage.
const BORROWED: u32 = 0x100 | 0x200;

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

/// How often a live pool went, by a `Finalize` or a new `Initialize` at its address: while it is the same, every pool that was
/// live still is.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pool_gone_count() -> u64 {
    GONE.load(Ordering::Acquire)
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
    let (mut serial, mut fields) = (0, (0, false));
    if !pool.is_null() {
        let live = live();
        if let Some(&s) = live.pools.get(&pool.addr()) {
            // SAFETY: the game keeps a pool object until its Finalize returns, which waits for this lock.
            fields = unsafe { ((*pool).flags, !(*pool).vp.is_null()) };
            serial = s;
        }
    }
    // SAFETY: the caller's contract.
    unsafe {
        if let Some(flags) = flags.as_mut() {
            *flags = fields.0;
        }
        if let Some(sparse) = sparse.as_mut() {
            *sparse = fields.1.into();
        }
    }
    serial
}

/// Whether nothing is left of the pool `texture` was registered with, whose serial was `serial` then (0: it was not live, which
/// this does not judge). A pool finalized and initialized again as the same object still has the texture when it holds all of its
/// bytes at the same offset and address: Breath of the Wild plays a second film through the texture ID of the first one.
///
/// # Safety
/// `texture` must be readable. Its pool may be any address: only a live pool's is read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_texture_pool_gone(
    texture: *const PnNvnTexture,
    serial: u64,
) -> bool {
    // SAFETY: the caller's contract.
    let t = unsafe { &*texture };
    if t.pool.is_null() || serial == 0 {
        return false;
    }
    let live = live();
    match live.pools.get(&t.pool.addr()) {
        None => true,
        Some(&now) if now == serial => false,
        // SAFETY: the game keeps a pool object until its Finalize returns, which waits for this lock.
        Some(_) => !unsafe { &*t.pool }.holds(t),
    }
}

/// Whether a pool's own storage has a texture where the texture says.
trait Holds {
    fn holds(&self, t: &PnNvnTexture) -> bool;
}

impl Holds for PnNvnMemoryPool {
    fn holds(&self, t: &PnNvnTexture) -> bool {
        let Ok(off) = u64::try_from(t.off) else {
            return false;
        };
        !self.mem.is_null()
            && self.flags & BORROWED == 0
            && t.L.size != 0
            && off
                .checked_add(t.L.size)
                .is_some_and(|end| end <= self.size)
            && t.mem.addr().checked_sub(self.mem.addr()) == usize::try_from(off).ok()
    }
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

        a_texture_is_good_again_over_the_same_storage(b);
        pn_mem_pool_gone(a);
        pn_mem_pool_gone(c);
    }

    /// `pool` is not live before, nor after.
    fn a_texture_is_good_again_over_the_same_storage(pool: &mut PnNvnMemoryPool) {
        let at = ptr::without_provenance_mut::<u8>;
        // SAFETY: the test's own objects, here and below.
        let init = |p: *mut _, flags, mem, size| unsafe { pn_mem_pool_init(p, flags, mem, size) };
        let gone = |t: &_, serial| unsafe { pn_mem_texture_pool_gone(t, serial) };
        let first = init(pool, 0x22, at(0x10_0000), 0x2000);
        // SAFETY: a texture object is integers and pointers.
        let mut t: PnNvnTexture = unsafe { std::mem::zeroed() };
        assert!(!gone(&t, first));
        (t.pool, t.off, t.mem, t.L.size) = (&raw mut *pool, 0x1000, at(0x10_1000), 0x1000);
        assert!(!gone(&t, first) && !gone(&t, 0));
        pn_mem_pool_gone(pool);
        assert!(gone(&t, first) && !gone(&t, 0));

        for (flags, mem, size, other) in [
            (0x22, 0x10_0000, 0x2000, false),
            (0x21, 0x10_0000, 0x8000, false),
            // too short by a byte, at another address, without storage, and storage that is not its own
            (0x22, 0x10_0000, 0x1FFF, true),
            (0x22, 0x10_1000, 0x2000, true),
            (0x22, 0x20_0000, 0x2000, true),
            (0x22, 0, 0x2000, true),
            (0x122, 0x10_0000, 0x2000, true),
            (0x222, 0x10_0000, 0x2000, true),
        ] {
            init(pool, flags, at(mem), size);
            assert_eq!(gone(&t, first), other, "{flags:#x} {mem:#x} {size:#x}");
            pn_mem_pool_gone(pool);
            assert!(gone(&t, first));
        }
        // a registration that names no bytes, or an impossible place
        let last = init(pool, 0x22, at(0x10_0000), 0x2000);
        for (off, size) in [(0x1000, 0), (-1, 0x1000), (i64::MAX, u64::MAX)] {
            (t.off, t.L.size) = (off, size);
            assert!(gone(&t, first) && !gone(&t, last));
        }
        pn_mem_pool_gone(pool);
    }
}
