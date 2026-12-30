// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Image memory for the replay. Reserve runs and references under the table lock,
//! but never allocate, bind or free Vulkan objects while holding it.

use super::super::{
    PnVkbFn, Tex, tex,
    vk::{AllocateInfo, BufferInfo, Handle, MemoryRequirements, Vk},
};
use super::*;
use rt_memory::{
    extents::PnMemExtents,
    imgfam::*,
    zshare::{PN_MEM_ZSHARE_KEY_MAX, PnMemZShare},
};
use rt_texture::image::PnTexMemory as Memory;
use std::{
    cell::Cell,
    ffi::c_char,
    ptr::null,
    sync::{
        Mutex, MutexGuard, OnceLock,
        atomic::{AtomicI32, AtomicU64, Ordering::Relaxed},
    },
};

const UNIT: u64 = 256;
const LARGE: u64 = 4 << 20;
const UNSUPPORTED: i32 = -8; // VK_ERROR_FEATURE_NOT_PRESENT
thread_local! {static KIND:Cell<u8>=const {Cell::new(0)};}
static SHARED: AtomicU64 = AtomicU64::new(0);

#[repr(C)]
struct ImageInfo {
    stype: i32,
    next: *const c_void,
    image: u64,
}
#[repr(C)]
struct Requirements {
    stype: i32,
    next: *mut Dedicated,
    requirements: MemoryRequirements,
}
#[repr(C)]
struct Dedicated {
    stype: i32,
    next: *mut c_void,
    prefers: u32,
    requires: u32,
}
type Query = unsafe extern "C" fn(Handle, *const ImageInfo, *mut Requirements);
static DEVICE: OnceLock<(u64, Option<Query>)> = OnceLock::new();

pub(super) unsafe fn configure(max: u64, query: PnVkbFn) {
    // SAFETY: the replay passes vkGetImageMemoryRequirements2 or null.
    let query = unsafe { std::mem::transmute::<PnVkbFn, Option<Query>>(query) };
    let _ = DEVICE.set((max, query));
}

fn dedicated(t: &Tex, image: u64, prefer: bool) -> bool {
    let Some((_, Some(query))) = DEVICE.get() else {
        return prefer;
    };
    let info = ImageInfo {
        stype: 1_000_146_001,
        next: null(),
        image,
    };
    let mut d = Dedicated {
        stype: 1_000_127_000,
        next: std::ptr::null_mut(),
        prefers: 0,
        requires: 0,
    };
    let mut out = Requirements {
        stype: 1_000_146_003,
        next: &mut d,
        requirements: Default::default(),
    };
    // SAFETY: the image belongs to this device and both output structures live through the query.
    unsafe { query(t.device(), &info, &mut out) };
    d.requires != 0 || (prefer && d.prefers != 0)
}

fn zero_slack() -> bool {
    rt_memory::ffi::pn_mem_pool_zero_slack(rt_memory::ffi::pn_mem_pool_ram_tier(
        rt_memory::pn_mem_total_mb_cached(),
    ))
}

fn empty() -> Memory {
    // SAFETY: vka_imem consists of nullable handles and integer counters.
    unsafe { std::mem::zeroed() }
}

struct Block {
    dm: u64,
    free: PnMemExtents,
    kind: u8,
    runs: u32,
}
struct Pool {
    blocks: [Vec<Block>; 32],
    zero: PnMemZShare,
    families: PnMemIfHeaps,
    stats: PnImgMemStats,
}
static POOL: Mutex<Pool> = Mutex::new(Pool {
    blocks: [const { Vec::new() }; 32],
    zero: PnMemZShare::new(),
    // SAFETY: both C records contain only integers. Keep the large table off the stack.
    families: unsafe { std::mem::zeroed() },
    // SAFETY: all counters start at zero.
    stats: unsafe { std::mem::zeroed() },
});
fn pool() -> MutexGuard<'static, Pool> {
    POOL.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Block {
    fn take(
        &mut self,
        ty: u32,
        size: u64,
        align: u32,
        kind: u8,
        stats: &mut PnImgMemStats,
    ) -> Option<Memory> {
        let n = size.div_ceil(UNIT) as u32;
        let offset = self.free.alloc(n, align);
        if offset < 0 {
            return None;
        }
        self.runs += 1;
        if self.kind == 0 {
            self.kind = kind;
        }
        // blk is opaque to C. Identify the memory type and look up the block by
        // its live Vulkan handle, so growing the vector cannot invalidate a run.
        stats.runs += 1;
        stats.run_bytes += u64::from(n) * UNIT;
        stats.req_bytes += size;
        Some(Memory {
            dm: self.dm as _,
            off: offset as u64 * UNIT,
            size,
            units: n,
            blk: std::ptr::without_provenance_mut(ty as usize + 1),
            ..empty()
        })
    }
}

impl Pool {
    fn take(&mut self, ty: u32, size: u64, align: u32, kind: u8) -> Option<Memory> {
        let blocks = &mut self.blocks[ty as usize];
        if blocks.is_empty() {
            return None;
        }
        let n = size.div_ceil(UNIT) as u32;
        // Newest first. Preserve the replay's 64-block batches and tie order.
        let mut best = None;
        let mut candidates = [PnImgBlockCand::default(); 64];
        for (batch, chunk) in blocks.chunks(64).enumerate() {
            for (c, b) in candidates.iter_mut().zip(chunk) {
                c.total_units = b.free.units();
                c.used_units = b.free.used();
                c.runs = b.runs;
                c.kind = b.kind;
            }
            if let Some(i) = pick_block_index(
                &candidates[..chunk.len()],
                n,
                ImgBlockKind::from_raw(kind),
                true,
                true,
            ) {
                let free = candidates[i].free_units();
                if best.is_none_or(|(old, _)| free < old) {
                    best = Some((free, batch * 64 + i));
                }
            }
        }
        // Fragmentation can defeat the estimate. Try compatible blocks, then any block.
        let mut attempt = |b: &mut Block| b.take(ty, size, align, kind, &mut self.stats);
        best.and_then(|(_, i)| attempt(&mut blocks[i]))
            .or_else(|| {
                blocks
                    .iter_mut()
                    .filter(|b| kind == 0 || b.kind == 0 || b.kind == kind)
                    .find_map(&mut attempt)
            })
            .or_else(|| blocks.iter_mut().find_map(attempt))
    }

    fn own(&mut self, dm: u64, ty: u32, size: u64) -> Memory {
        self.stats.ded += 1;
        self.stats.ded_bytes += size;
        Memory {
            dm: dm as _,
            size,
            units: ty,
            ..empty()
        }
    }
}

fn allocate(t: &Tex, ty: u32, size: u64, image: u64) -> Result<u64, i32> {
    let own = crate::memory::vk::Dedicated::new(image, 0);
    let info = AllocateInfo {
        size,
        memory_type: ty,
        next: if image == 0 {
            null()
        } else {
            std::ptr::from_ref(&own).cast()
        },
        ..Default::default()
    };
    Vk::make(t.device(), t.vk.allocate_memory, &info)
}
fn free(t: &Tex, dm: u64) {
    // SAFETY: no bound images remain.
    unsafe { (t.vk.free_memory)(t.device(), dm, null()) }
}
fn bind(t: &Tex, img: u64, dm: u64, offset: u64) -> Result<(), i32> {
    // SAFETY: the run or reference stays reserved until the caller handles failure.
    match unsafe { (t.vk.bind_image_memory)(t.device(), img, dm, offset) } {
        0 => Ok(()),
        e => Err(e),
    }
}
fn fresh(t: &Tex, img: u64, ty: u32, size: u64, own: bool) -> Result<u64, i32> {
    let dm = allocate(t, ty, size, if own { img } else { 0 })?;
    if let Err(e) = bind(t, img, dm, 0) {
        free(t, dm);
        return Err(e);
    }
    Ok(dm)
}
fn own(t: &Tex, img: u64, ty: u32, size: u64) -> Result<Memory, i32> {
    // A VkMemoryDedicatedAllocateInfo names one image. Never bind such a
    // handle to a subsequent image, even if the size and memory type match.
    let reusable = (SPARE_MIN_BYTES..=SPARE_MAX_BYTES).contains(&size) && !dedicated(t, img, true);
    if reusable {
        let mut cap = 0;
        // SAFETY: cap is writable.
        let dm = unsafe { pn_imgmem_spare_acquire(ty, size, &mut cap) };
        if dm != 0 {
            if bind(t, img, dm, 0).is_ok() {
                let mut p = pool();
                p.stats.spare_hit += 1;
                return Ok(p.own(dm, ty, cap));
            }
            free(t, dm);
        }
    }
    let dm = fresh(t, img, ty, size, !reusable)?;
    // For a standalone allocation units is the spare's memory type, or
    // VK_MAX_MEMORY_TYPES when it must go straight back to the driver.
    Ok(pool().own(
        dm,
        if reusable || size < SPARE_MIN_BYTES {
            ty
        } else {
            32
        },
        size,
    ))
}

fn regular(t: &Tex, img: u64, ty: u32, mr: &MemoryRequirements, kind: u8) -> Result<Memory, i32> {
    let size = mr.size;
    let align = (mr.alignment / UNIT).max(1);
    if size >= LARGE
        || mr.alignment > LARGE
        || !align.is_power_of_two()
        || ty >= 32
        || t.live().is_some_and(|l| !l.imgmem.load(Relaxed))
    {
        return own(t, img, ty, size);
    }
    let bytes = pn_imgmem_block_bytes(0, zero_slack());
    if DEVICE.get().is_none_or(|(max, _)| bytes > *max) || dedicated(t, img, true) {
        return own(t, img, ty, size);
    }
    let take = |p: &mut Pool| p.take(ty, size, align as u32, kind);
    let mut run = take(&mut pool());
    if run.is_none() {
        let new = allocate(t, ty, bytes, 0);
        let mut p = pool();
        run = take(&mut p);
        match new {
            Ok(dm) if run.is_none() => {
                let mut block = Block {
                    dm,
                    free: PnMemExtents::new((bytes / UNIT) as u32),
                    kind: 0,
                    runs: 0,
                };
                run = block.take(ty, size, align as u32, kind, &mut p.stats);
                if run.is_some() {
                    p.blocks[ty as usize].insert(0, block);
                    p.stats.blocks += 1;
                } else {
                    drop(p);
                    free(t, dm);
                }
            }
            Ok(dm) => {
                drop(p);
                free(t, dm);
            }
            Err(_) => p.stats.fail += 1,
        }
    }
    let Some(m) = run else {
        return own(t, img, ty, size);
    };
    if let Err(e) = bind(t, img, m.dm as u64, m.off) {
        release(t, m);
        return Err(e);
    }
    Ok(m)
}

#[unsafe(no_mangle)]
extern "C" fn vka_imem_set_next_kind(kind: u8) {
    KIND.set(kind);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_imem_bind(
    img: u64,
    ty: u32,
    mr: *const MemoryRequirements,
    out: *mut Memory,
) -> i32 {
    let kind = KIND.replace(0);
    // SAFETY: the replay passes the image requirements and a writable vka_imem.
    unsafe {
        write(
            out,
            tex()
                .ok_or(-3)
                .and_then(|t| regular(t, img, ty, &*mr, kind)),
        )
    }
}
unsafe fn write(out: *mut Memory, result: Result<Memory, i32>) -> i32 {
    let code = result.as_ref().err().copied().unwrap_or(0);
    // SAFETY: caller supplied a writable vka_imem.
    unsafe { out.write(result.unwrap_or_else(|_| empty())) };
    code
}

fn destroy_buffer(t: &Tex, buffer: u64) {
    if buffer != 0 {
        // SAFETY: either binding failed or the last reference is gone.
        unsafe { (t.vk.destroy_buffer)(t.device(), buffer, null()) }
    }
}
fn zero_buffer(t: &Tex, dm: u64, ty: u32, size: u64) -> u64 {
    let info = BufferInfo {
        size: size & !3,
        usage: 2,
        ..Default::default()
    }; // TRANSFER_DST
    if info.size == 0 {
        return 0;
    }
    let Ok(buffer) = Vk::make(t.device(), t.vk.create_buffer, &info) else {
        return 0;
    };
    let mut mr = MemoryRequirements::default();
    // SAFETY: an unbound buffer and writable requirements. It may alias this allocation only if it fits.
    unsafe {
        (t.vk.buffer_requirements)(t.device(), buffer, &mut mr);
        if ty < 32
            && mr.types & (1 << ty) != 0
            && mr.size <= size
            && (t.vk.bind_buffer_memory)(t.device(), buffer, dm, 0) == 0
        {
            return buffer;
        }
    }
    destroy_buffer(t, buffer);
    0
}

// The texture table serializes first creation for a key. Reserve existing
// allocations before dropping the pool lock, including for a bind that fails.
fn zero(t: &Tex, img: u64, ty: u32, size: u64, key: &[u8], first: &mut i32) -> Result<Memory, i32> {
    let mut dm = 0;
    let exists = pool().zero.ref_key(key, Some(&mut dm)) >= 0;
    if exists {
        if let Err(e) = bind(t, img, dm, 0) {
            release(
                t,
                Memory {
                    dm: dm as _,
                    size,
                    z: 1,
                    ..empty()
                },
            );
            return Err(e);
        }
    } else {
        dm = fresh(t, img, ty, size, false)?;
        let mut p = pool();
        if p.zero.add(key, dm, size) < 0 {
            return Ok(Memory {
                dm: dm as _,
                ..empty()
            });
        }
        SHARED.fetch_add(size, Relaxed);
        *first = 1;
    }
    Ok(Memory {
        dm: dm as _,
        size,
        z: 1,
        ..empty()
    })
}

fn family(
    t: &Tex,
    img: u64,
    ty: u32,
    need: u64,
    cap: u64,
    key: &[u8],
    grew: &mut u64,
) -> Result<Memory, i32> {
    let mut p = pool();
    let (plan, i, size) = p.families.bind_plan(key, need, cap);
    let dm = match plan {
        PN_MEM_IF_JOIN => {
            let dm = p.families.e[i as usize].h;
            drop(p);
            if let Err(e) = bind(t, img, dm, 0) {
                release(
                    t,
                    Memory {
                        dm: dm as _,
                        fam: 1,
                        ..empty()
                    },
                );
                return Err(e);
            }
            let mut p = pool();
            p.stats.fam_images += 1;
            p.stats.fam_saved += need;
            dm
        }
        PN_MEM_IF_NEW => {
            drop(p);
            let dm = fresh(t, img, ty, size, false)?;
            *grew = size;
            let buffer = zero_buffer(t, dm, ty, size);
            let mut p = pool();
            let i = p.families.add(key, dm, size);
            if i < 0 {
                let m = p.own(dm, ty, size);
                drop(p);
                destroy_buffer(t, buffer);
                return Ok(m);
            }
            p.families.e[i as usize].zb = buffer;
            SHARED.fetch_add(size, Relaxed);
            dm
        }
        _ => return Err(UNSUPPORTED),
    };
    Ok(Memory {
        dm: dm as _,
        size: need,
        fam: 1,
        ..empty()
    })
}

unsafe fn shared_key<'a>(
    t: &Tex,
    img: u64,
    key: *const u8,
    n: u32,
    max: usize,
) -> Result<&'a [u8], i32> {
    if n as usize > max || (n != 0 && key.is_null()) || dedicated(t, img, false) {
        return Err(UNSUPPORTED);
    }
    // SAFETY: the texture caller supplies n readable bytes for this bind.
    Ok(if n == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(key, n as usize) }
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_imem_bind_zero(
    img: u64,
    ty: u32,
    mr: *const MemoryRequirements,
    key: *const u8,
    n: u32,
    out: *mut Memory,
    first: *mut i32,
) -> i32 {
    // SAFETY: the C caller passes readable requirements and key, and distinct writable outputs.
    unsafe {
        *first = 0;
        write(
            out,
            tex().ok_or(-3).and_then(|t| {
                let key = shared_key(t, img, key, n, PN_MEM_ZSHARE_KEY_MAX)?;
                zero(t, img, ty, (*mr).size, key, &mut *first)
            }),
        )
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_imem_bind_fam(
    img: u64,
    ty: u32,
    mr: *const MemoryRequirements,
    cap: u64,
    key: *const u8,
    n: u32,
    out: *mut Memory,
    first: *mut i32,
    grew: *mut u64,
) -> i32 {
    // SAFETY: the C caller passes readable requirements and key, and distinct writable outputs.
    unsafe {
        *grew = 0;
        *first = 0;
        write(
            out,
            tex().ok_or(-3).and_then(|t| {
                let key = shared_key(t, img, key, n, PN_MEM_IF_KEY_MAX)?;
                let m = family(t, img, ty, (*mr).size, cap, key, &mut *grew)?;
                *first = i32::from(m.fam != 0 && *grew != 0);
                Ok(m)
            }),
        )
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_imem_fam_use(m: *const Memory, buffer: *mut u64, len: *mut u64) -> i32 {
    // SAFETY: one live image and two writable outputs.
    let m = unsafe { &*m };
    let mut result = (0, 0);
    let mut p = pool();
    let dm = m.dm as u64;
    let i = p.families.at(dm);
    let zb = if i >= 0 {
        p.families.e[i as usize].zb
    } else {
        0
    };
    let usage = p.families.heap_use(dm, m.size, zb != 0);
    if usage == PN_MEM_IF_USE_ALL {
        result = (zb, p.families.e[i as usize].size & !3);
        p.stats.fam_zeroed += 1;
    } else if usage == PN_MEM_IF_USE_OWN {
        p.stats.fam_own += 1;
    }
    // SAFETY: the caller's outputs can be uninitialized.
    unsafe {
        buffer.write(result.0);
        len.write(result.1);
    }
    usage
}

fn release(t: &Tex, m: Memory) {
    let dm = m.dm as u64;
    if dm == 0 {
        return;
    }
    if m.fam != 0 || m.z != 0 {
        let mut p = pool();
        let (last, buffer) = if m.fam != 0 {
            let before = p.families.bytes;
            let result = p.families.unref(dm);
            SHARED.fetch_sub(before - p.families.bytes, Relaxed);
            result
        } else {
            let last = p.zero.unref(dm);
            if last == 1 {
                SHARED.fetch_sub(m.size, Relaxed);
            }
            (last, 0)
        };
        drop(p);
        if last < 0 {
            static BAD: AtomicI32 = AtomicI32::new(0);
            let kind = if m.fam != 0 { "family" } else { "zero-shared" };
            t.red_once(&BAD, || {
                format!("{kind} image memory given back twice or never taken (left as it is)")
            });
        } else if last == 1 {
            destroy_buffer(t, buffer);
            free(t, dm);
        }
    } else if m.blk.is_null() {
        if !(m.size >= SPARE_MIN_BYTES
            && m.units < 32
            && !zero_slack()
            && pn_imgmem_spare_park(dm, m.units, m.size))
        {
            free(t, dm);
        }
        if m.size != 0 {
            let mut p = pool();
            p.stats.ded -= 1;
            p.stats.ded_bytes -= m.size;
        }
    } else {
        let mut p = pool();
        let Pool { blocks, stats, .. } = &mut *p;
        let list = &mut blocks[m.blk as usize - 1];
        let Some(i) = list.iter().position(|b| b.dm == dm) else {
            return;
        };
        let b = &mut list[i];
        if b.free.release((m.off / UNIT) as u32, m.units) == -2 {
            drop(p);
            static BAD: AtomicI32 = AtomicI32::new(0);
            t.red_once(&BAD,||format!("image memory block: units {}+{} given back twice or never given (left as they are)",m.off/UNIT,m.units));
            return;
        }
        stats.runs -= 1;
        stats.run_bytes -= u64::from(m.units) * UNIT;
        stats.req_bytes -= m.size;
        b.runs -= 1;
        if b.free.used() == 0 {
            b.kind = 0;
            if zero_slack()
                || list
                    .iter()
                    .enumerate()
                    .any(|(j, x)| j != i && x.free.used() == 0)
            {
                list.remove(i);
                stats.blocks -= 1;
                stats.freed += 1;
                drop(p);
                free(t, dm);
            }
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_imem_free(m: *mut Memory) {
    // SAFETY: caller has destroyed the image and owns its memory record.
    if let Some(t) = tex() {
        release(t, unsafe { m.replace(empty()) })
    }
}

#[unsafe(no_mangle)]
extern "C" fn vka_imem_trim(all: i32) {
    let Some(t) = tex() else { return };
    loop {
        let dm = pn_imgmem_spare_drain_one();
        if dm == 0 {
            break;
        }
        free(t, dm);
    }
    let drop_all = all != 0 || rt_gpu_hal::pn_hal_live_cache_trim() >= 1 || zero_slack();
    let mut gone = Vec::new();
    {
        let mut p = pool();
        for list in &mut p.blocks {
            let mut kept = drop_all;
            list.retain(|b| {
                if b.free.used() != 0 {
                    return true;
                }
                if !kept {
                    kept = true;
                    return true;
                }
                gone.push(b.dm);
                false
            });
        }
        p.stats.blocks -= gone.len() as u64;
        p.stats.freed += gone.len() as u64;
    }
    for dm in gone.into_iter().rev() {
        free(t, dm);
    }
}

#[unsafe(no_mangle)]
extern "C" fn vka_imem_zowned() {
    pool().zero.note_own();
}
#[unsafe(no_mangle)]
extern "C" fn vka_imem_zbytes_nolock() -> u64 {
    SHARED.load(Relaxed)
}
#[unsafe(no_mangle)]
extern "C" fn vka_imem_zbytes() -> u64 {
    let p = pool();
    p.zero.stats().2 + p.families.bytes
}
#[unsafe(no_mangle)]
extern "C" fn vka_imem_allocations() -> u64 {
    let p = pool();
    p.stats.blocks + p.stats.ded + p.zero.stats().1 + p.families.n as u64
}
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_imem_stats(out: *mut c_char, n: usize) {
    let p = pool();
    let mut s = p.stats;
    (
        s.z_images, s.z_allocs, s.z_bytes, s.z_saved, s.z_made, s.z_owned,
    ) = p.zero.stats();
    s.fam_n = p.families.n as u64;
    s.fam_bytes = p.families.bytes;
    drop(p);
    s.block_size = pn_imgmem_block_bytes(0, zero_slack());
    // SAFETY: the caller supplies n writable bytes.
    unsafe { pn_imgmem_stats_fmt(&s, out, n) }
}
