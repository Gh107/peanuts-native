// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Memory pools and buffers. The live pools and the flushed ranges: `rt-memory` `live_pools` and `flushed`; the census:
//! [`crate::memory_pools`].

use super::shader_pools::{self, names_code};
use super::{backtrace, olog, textures};
use crate::flushed_textures::pn_nvn_ft_forget_pool;
use crate::memory_pools::*;
use crate::profile::profile;
use crate::record::{PnNvnImpl, implementations, log_first};
use crate::shader_pools::{Kind, pn_nvn_shp_remove};
use rt_config::log::{Hex, log};
use rt_config::nvn::{pools_counted, pools_traced};
use rt_ir::objects::PnNvnMemoryPool;
use rt_memory::dirty::host::nvn_dirty_add_range;
use rt_memory::dirty::pn_mem_dirty_remove;
use rt_memory::flushed::*;
use rt_memory::live_pools::*;
use rt_memory::virtual_pools::{pn_mem_vp_release, pn_mem_vp_reserve};
use std::cell::Cell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::{Once, PoisonError, RwLock, RwLockReadGuard};

unsafe extern "C" {
    // vka_mem.c
    safe fn gpb_pool_add(mem: *const c_void, size: u64);
    safe fn gpb_pool_del(mem: *const c_void, size: u64);
    pub(super) safe fn gpb_pool_need(at: *const c_void, size: u64, why: *const c_char);
    safe fn dm_gfx_pool_fileback(mem: *const c_void, size: u64, kind: c_int);
    safe fn vka_mem_bounds_insert(handle: u64, at: u64, len: u64, pool: u64) -> c_int;
    safe fn vka_mem_bounds_remove(handle: u64) -> c_int;
    // vka_tex.c
    safe fn gpb_alias_drop_pool(pool: *const c_void);
    // hle_svc.c
    safe fn dm_guest_unmapped(at: usize, size: usize) -> u64;
}

/// `NVN_MEMORY_POOL_FLAGS_VIRTUAL`.
const VIRTUAL: u32 = 0x200;

type Pool = *mut PnNvnMemoryPool;

/// The GPU is given an address in the range.
pub(super) fn need(at: *const u8, size: u64, why: &'static CStr) {
    gpb_pool_need(at.cast(), size, why.as_ptr());
}

/// At a present that has a census (`DM_NVN_POOLS`).
pub(super) fn census(present: u64) {
    extern "C" fn unmapped(at: usize, n: u64) -> c_int {
        dm_guest_unmapped(at, n as usize) as c_int
    }
    // SAFETY: a question about guest memory.
    unsafe { pn_nvn_census_log(present, unmapped) };
}

/// `NVNmemoryPoolBuilder` (`nvn_obj.h` `pool_builder_t`).
#[repr(C)]
pub(super) struct Builder {
    pub(super) dev: *mut c_void,
    pub(super) mem: *mut u8,
    pub(super) size: u64,
    pub(super) flags: u32,
}

unsafe extern "C" fn builder_defaults(b: *mut Builder) {
    // SAFETY: the game's object.
    unsafe { b.write_bytes(0, 1) };
}

unsafe extern "C" fn builder_set_device(b: &mut Builder, device: *mut c_void) {
    b.dev = device;
}

unsafe extern "C" fn builder_set_storage(b: &mut Builder, mem: *mut u8, size: usize) {
    (b.mem, b.size) = (mem, size as u64);
}

unsafe extern "C" fn builder_set_flags(b: &mut Builder, flags: c_int) {
    b.flags = flags as u32;
}

// New Pokémon Snap reads the pool and its size back.
unsafe extern "C" fn builder_device(b: &Builder) -> *mut c_void {
    b.dev
}

unsafe extern "C" fn builder_memory(b: &Builder) -> *mut u8 {
    b.mem
}

unsafe extern "C" fn builder_size(b: &Builder) -> usize {
    b.size as usize
}

unsafe extern "C" fn builder_flags(b: &Builder) -> c_int {
    b.flags as c_int
}

/// Who reads a texture's storage holds it; a pool leaves the table only while nobody does.
static IN_USE: RwLock<()> = RwLock::new(());

/// Never taken twice by one thread: a waiting `Finalize` would block the second.
#[unsafe(no_mangle)]
extern "C" fn nvn_pool_use(on: c_int) {
    thread_local! {
        static HELD: Cell<Option<RwLockReadGuard<'static, ()>>> = const { Cell::new(None) };
    }
    let before = HELD.take();
    debug_assert!(
        on == 0 || before.is_none(),
        "nvn_pool_use(1) twice in one thread"
    );
    drop(before);
    HELD.set((on != 0).then(|| IN_USE.read().unwrap_or_else(PoisonError::into_inner)));
}

#[unsafe(no_mangle)]
extern "C" fn nvn_pool_fin() -> u64 {
    pn_mem_pool_gone_count()
}

#[unsafe(no_mangle)]
extern "C" fn nvn_pool_note(pool: *const PnNvnMemoryPool) {
    pn_mem_pool_note(pool);
}

/// # Safety
/// As for [`pn_mem_pool_live`].
#[unsafe(no_mangle)]
unsafe extern "C" fn nvn_pool_live(
    pool: *const PnNvnMemoryPool,
    flags: *mut u32,
    sparse: *mut c_int,
) -> u64 {
    // SAFETY: the caller's contract.
    unsafe { pn_mem_pool_live(pool, flags, sparse) }
}

/// Whether the CPU flushed any of the range.
#[unsafe(no_mangle)]
extern "C" fn nvn_flushed(at: *const c_void, size: u64) -> c_int {
    pn_mem_flushed_any(at.addr() as u64, size).into()
}

pub(super) unsafe extern "C" fn initialize(o: Pool, b: &Builder) -> u8 {
    static CENSUS: Once = Once::new();
    CENSUS.call_once(|| pn_nvn_census_on(pools_counted()));
    // SAFETY: the game's object.
    let pool = unsafe {
        let serial = pn_mem_pool_init(o, b.flags, b.mem, b.size);
        let placement = pn_nvn_pool_placement(b.flags, !b.mem.is_null());
        if placement.track_shader {
            shader_pools::add(&*o, serial);
        }
        if !b.mem.is_null() {
            gpb_pool_add(b.mem.cast(), b.size);
            if placement.fileback != 0 {
                dm_gfx_pool_fileback(b.mem.cast(), b.size, placement.fileback);
            }
            nvn_dirty_add_range(b.mem.cast(), b.size as usize);
            pn_nvn_pool_added(o);
        } else if b.flags & VIRTUAL != 0 {
            // A virtual pool's own addresses, until its first mapping decides what it is.
            pn_mem_vp_reserve(o, profile().app_pool);
        }
        *o
    };
    let (size, flags) = (Hex(pool.size), Hex(pool.flags.into()));
    if pool.mem.is_null() && pool.flags & VIRTUAL == 0 {
        log(format_args!(
            "[RED] MemoryPoolInitialize: non-virtual pool has no storage flags={flags} size={size}"
        ));
    }
    if pools_traced() {
        log(format_args!(
            "[nvn] MemoryPool {o:p} mem={:p} size={size} flags={flags}",
            pool.mem
        ));
        backtrace();
    }
    olog!(
        "MemoryPool {o:p} mem={:p} size={size} flags={flags}",
        pool.mem
    );
    1
}

pub(super) unsafe extern "C" fn finalize(o: Pool) {
    let using = IN_USE.write().unwrap_or_else(PoisonError::into_inner);
    let live = pn_mem_pool_gone(o);
    drop(using);
    // SAFETY: the game's object.
    let pool = unsafe { *o };
    // Finalized already. (One the game moved to another address is not in the table, and still goes.)
    if !live && pool.magic != PnNvnMemoryPool::MAGIC {
        return;
    }
    // SAFETY: as above.
    unsafe { pn_nvn_pool_removed(o) };
    pn_nvn_shp_remove(o.cast());
    if pool.flags & VIRTUAL != 0 {
        // Its storage is borrowed from a physical pool.
        // SAFETY: as above.
        unsafe { pn_mem_vp_release(o) };
    } else if !pool.mem.is_null() {
        pn_mem_dirty_remove(pool.mem.cast(), pool.size as usize);
        gpb_pool_del(pool.mem.cast(), pool.size);
        // Of this one: a new pool may live over the memory already.
        pn_mem_flushed_drop(o);
    }
    // A virtual pool with one mapping has textures in the table too.
    pn_nvn_ft_forget_pool(o);
    gpb_alias_drop_pool(o.cast());
    // SAFETY: as above.
    unsafe { (*o).magic = 0 };
}

unsafe extern "C" fn flush(o: Pool, off: i64, size: usize) {
    // SAFETY: the game's object.
    let pool = unsafe { &*o };
    if pool.mem.is_null() {
        return;
    }
    let at = pool.mem.wrapping_offset(off as isize);
    if pool.flags & VIRTUAL == 0 {
        pn_mem_flushed_add(o, at.addr() as u64, size as u64);
    }
    textures::flushed(at, size as u64);
}

unsafe extern "C" fn invalidate(_: Pool, _: i64, _: usize) {}

unsafe extern "C" fn buffer_address(pool: &PnNvnMemoryPool) -> u64 {
    // SAFETY: the game's object.
    unsafe { pn_nvn_pool_used(pool, PnNvnPoolUse::Address, 0, 0) };
    let at = pool.mem.addr() as u64;
    if at != 0 && !names_code(Kind::Address, at, pool.size) {
        need(pool.mem, pool.size, c"the pool's address");
    }
    at
}

unsafe extern "C" fn map(pool: &PnNvnMemoryPool) -> *mut u8 {
    pn_nvn_pool_map(pool.flags, pool.mem, 0)
}

unsafe extern "C" fn flags(pool: &PnNvnMemoryPool) -> c_int {
    pool.flags as c_int
}

unsafe extern "C" fn size(pool: &PnNvnMemoryPool) -> usize {
    pool.size as usize
}

unsafe extern "C" fn label(_: *mut c_void, _: *const c_char) {}

/// Buffers. One is a pool, an offset and a size; its GPU address and its CPU mapping are both the pool's storage + the offset.
mod buffer {
    use super::*;

    const MAGIC: u32 = u32::from_le_bytes(*b"BUF\0");

    /// `NVNbufferBuilder`.
    #[repr(C)]
    pub struct Builder {
        dev: *mut c_void,
        pool: *const PnNvnMemoryPool,
        off: i64,
        size: u64,
    }

    /// `NVNbuffer`. Guest ring allocators write the offset and the size themselves, at 0x18 and 0x20 (#723). What the driver
    /// has between them and the pool means nothing here.
    #[repr(C)]
    pub struct Buffer {
        magic: u32,
        pool: *const PnNvnMemoryPool,
        reserved: [u8; 8],
        off: i64,
        size: u64,
    }
    const _: () = {
        use std::mem::offset_of;
        assert!(offset_of!(Buffer, off) == 0x18 && offset_of!(Buffer, size) == 0x20);
    };

    impl Buffer {
        fn pool(&self) -> &PnNvnMemoryPool {
            // SAFETY: a buffer is made over a pool the game holds.
            unsafe { &*self.pool }
        }

        fn at(&self) -> *mut u8 {
            self.pool().mem.wrapping_offset(self.off as isize)
        }

        /// The GPU reaches a buffer by its address. (One in a shader-code pool: by a command that names it.)
        fn place(&self, why: &'static CStr) {
            let at = self.at();
            if !names_code(Kind::BufferObject, at.addr() as u64, self.size) {
                need(at, self.size, why);
            }
        }
    }

    pub unsafe extern "C" fn builder_defaults(b: &mut Builder) {
        // The device stays.
        (b.pool, b.off, b.size) = (std::ptr::null(), 0, 0);
    }

    pub unsafe extern "C" fn builder_set_device(b: &mut Builder, device: *mut c_void) {
        b.dev = device;
    }

    pub unsafe extern "C" fn builder_set_storage(
        b: &mut Builder,
        pool: *const PnNvnMemoryPool,
        off: i64,
        size: usize,
    ) {
        (b.pool, b.off, b.size) = (pool, off, size as u64);
    }

    pub unsafe extern "C" fn builder_size(b: &Builder) -> usize {
        b.size as usize
    }

    pub unsafe extern "C" fn builder_offset(b: &Builder) -> i64 {
        b.off
    }

    /// EA SPORTS FC 27's Frostbite renderer reads the storage back from its builders. The header the prototypes come from
    /// declares the pool by value.
    pub unsafe extern "C" fn builder_pool(b: &Builder) -> *const PnNvnMemoryPool {
        b.pool
    }

    pub unsafe extern "C" fn initialize(o: *mut Buffer, b: &Builder) -> u8 {
        let (off, size) = (Hex(b.off as u64), Hex(b.size));
        // SAFETY: null or the game's pool.
        let pool = unsafe { b.pool.as_ref() };
        let Some(pool) = pool.filter(|pool| !pool.mem.is_null()) else {
            log(format_args!(
                "[RED] BufferInitialize: pool has no storage (pool {:p} flags {} offset {off} size {size})",
                b.pool,
                Hex(pool.map_or(0, |pool| pool.flags.into()))
            ));
            return 0;
        };
        // The driver does not check the range, and the replay never goes by the buffer: it takes an address and a length from a
        // command and says itself when they leave the pool. Breath of the Wild creates a 256 KB buffer over a 144 KB pool for a
        // screen readback that feeds a compressing encoder (when the pause menu opens, and near a save commit); its one use is a
        // texture copy of the picture's own extent, inside the pool.
        if (b.off as u64).wrapping_add(b.size) > pool.size {
            log_first!(
                1,
                "[nvn] BufferInitialize: a buffer reaches past the end of its pool (offset {off} size {size} pool {}); only an access that leaves the pool is an error, and it is reported where it happens",
                Hex(pool.size)
            );
        }
        let buffer = Buffer {
            magic: MAGIC,
            pool: b.pool,
            reserved: [0; 8],
            off: b.off,
            size: b.size,
        };
        let backed = pn_nvn_buffer_span(pool.flags, pool.size, b.off, b.size);
        if backed != 0 {
            let [handle, at, mem] = [o.addr(), buffer.at().addr(), pool.mem.addr()];
            vka_mem_bounds_insert(handle as u64, at as u64, backed, mem as u64);
        }
        // SAFETY: the game's pool.
        unsafe { pn_nvn_pool_used(pool, PnNvnPoolUse::Buffer, b.off, b.size) };
        buffer.place(c"a buffer");
        // SAFETY: the game's object.
        unsafe { o.write(buffer) };
        olog!(
            "BufferInitialize {o:p} pool={:p} off={off} size={size}",
            b.pool
        );
        1
    }

    pub unsafe extern "C" fn finalize(o: *mut Buffer) {
        // SAFETY: null or the game's object.
        let Some(buffer) = (unsafe { o.as_mut() }) else {
            return;
        };
        if buffer.magic == MAGIC {
            vka_mem_bounds_remove(o.addr() as u64);
        }
        buffer.magic = 0;
    }

    /// Placed again here: a virtual pool's storage may have moved since the buffer was made.
    pub unsafe extern "C" fn address(b: &Buffer) -> u64 {
        b.place(c"a buffer's address");
        b.at().addr() as u64
    }

    /// Null for a pool the CPU has no access to, as in NVN, though the host's storage is CPU memory: EA SPORTS FC 27's Frostbite
    /// renderer takes a buffer's GPU address as `GetAddress` + (its data pointer - `Map`), with a null data pointer for such a
    /// buffer (`OpcodeCopySubresource`); a real pointer made the copy's destination address 0.
    pub unsafe extern "C" fn map(b: &Buffer) -> *mut u8 {
        pn_nvn_pool_map(b.pool().flags, b.pool().mem, b.off)
    }

    pub unsafe extern "C" fn size(b: &Buffer) -> usize {
        b.size as usize
    }

    pub unsafe extern "C" fn pool(b: &Buffer) -> *const PnNvnMemoryPool {
        b.pool
    }

    pub unsafe extern "C" fn offset(b: &Buffer) -> i64 {
        b.off
    }

    /// Memory is one.
    pub unsafe extern "C" fn flush(_: *const Buffer, _: i64, _: usize) {}
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnMemoryPoolBuilderSetDefaults" => builder_defaults,
    c"nvnMemoryPoolBuilderSetDevice" => builder_set_device,
    c"nvnMemoryPoolBuilderSetStorage" => builder_set_storage,
    c"nvnMemoryPoolBuilderSetFlags" => builder_set_flags,
    c"nvnMemoryPoolBuilderGetDevice" => builder_device,
    c"nvnMemoryPoolBuilderGetMemory" => builder_memory,
    c"nvnMemoryPoolBuilderGetSize" => builder_size,
    c"nvnMemoryPoolBuilderGetFlags" => builder_flags,
    c"nvnMemoryPoolInitialize" => initialize,
    c"nvnMemoryPoolFinalize" => finalize,
    c"nvnMemoryPoolFlushMappedRange" => flush,
    c"nvnMemoryPoolInvalidateMappedRange" => invalidate,
    c"nvnMemoryPoolGetBufferAddress" => buffer_address,
    c"nvnMemoryPoolGetFlags" => flags,
    c"nvnMemoryPoolMap" => map,
    c"nvnMemoryPoolGetSize" => size,
    c"nvnMemoryPoolSetDebugLabel" => label,
    c"nvnBufferBuilderSetDefaults" => buffer::builder_defaults,
    c"nvnBufferBuilderSetDevice" => buffer::builder_set_device,
    c"nvnBufferBuilderSetStorage" => buffer::builder_set_storage,
    c"nvnBufferBuilderGetSize" => buffer::builder_size,
    c"nvnBufferBuilderGetMemoryOffset" => buffer::builder_offset,
    c"nvnBufferBuilderGetMemoryPool" => buffer::builder_pool,
    c"nvnBufferInitialize" => buffer::initialize,
    c"nvnBufferFinalize" => buffer::finalize,
    c"nvnBufferSetDebugLabel" => label,
    c"nvnBufferGetAddress" => buffer::address,
    c"nvnBufferMap" => buffer::map,
    c"nvnBufferGetSize" => buffer::size,
    c"nvnBufferGetMemoryPool" => buffer::pool,
    c"nvnBufferGetMemoryOffset" => buffer::offset,
    c"nvnBufferFlushMappedRange" => buffer::flush,
    c"nvnBufferInvalidateMappedRange" => buffer::flush,
};
