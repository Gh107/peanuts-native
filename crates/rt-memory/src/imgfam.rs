// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Image families (`DM_VK_IMG_FAMILY`): live resolution variants of one image share one allocation.
//!
//! Retired from `engine/gfx/vk_android/vka_imgfam.h` (`vka_tex.c` `img_create_`, now `rt-vk-backend` `texture/images.rs`, `imgmem_plan/allocator.rs`
//! `vka_imem_bind_fam`). An NVN texture is a description of storage in a pool; a game with dynamic
//! resolution initializes one description per render size at the same pool offset and keeps all of
//! them live. Descriptions of the family's shape are recorded in an opaque [`PnMemIfCensus`] when
//! initialized so the first image made of a family takes an allocation as large as the family's
//! largest declared description, and later images bind at offset 0 of it.
//!
//! Sharing stays within one pool, offset, and format for GPU-only (`CPU_NO_ACCESS`), non-sparse,
//! single-level, single-sample 2D images with flags exactly `COMPRESSIBLE | IMAGE` and no packaged
//! layout or stride. Access to [`PnMemIfCensus`] and [`PnMemIfHeaps`] is serialized externally by
//! the caller's locks (`g_tmu` in `vka_tex.c`, `g_imu` in `imgmem_plan/allocator.rs`).

use std::panic::{AssertUnwindSafe, catch_unwind};

/// NVN `NVN_TEXTURE_TARGET_2D`.
pub const PN_MEM_IF_NVN_TARGET_2D: u32 = 0x1;

/// NVN `NVN_TEXTURE_FLAGS_IMAGE | NVN_TEXTURE_FLAGS_COMPRESSIBLE`.
pub const PN_MEM_IF_NVN_FLAGS: u32 = 0x4 | 0x8;

/// NVN `NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS`.
pub const PN_MEM_IF_NVN_POOL_CPU_NO_ACCESS: u32 = 0x1;

/// Maximum byte length of a shared-allocation family key.
pub const PN_MEM_IF_KEY_MAX: usize = 96;

/// Maximum number of tracked shared family allocations in [`PnMemIfHeaps`].
pub const PN_MEM_IF_HEAPS_MAX: usize = 256;

/// Bind plan: image joins an existing allocation at index `*out_i` (ref already taken).
pub const PN_MEM_IF_JOIN: i32 = 0;

/// Bind plan: caller allocates a new allocation of `*out_size` bytes and registers it via
/// [`pn_mem_if_heap_add`].
pub const PN_MEM_IF_NEW: i32 = 1;

/// Bind plan: key is too long or the table is full; image keeps memory of its own.
pub const PN_MEM_IF_FULL: i32 = 2;

/// First-use decision: zero the whole allocation, then apply the image's content without clearing.
pub const PN_MEM_IF_USE_ALL: i32 = 0;

/// First-use decision: clear or fill the image over its own extent.
pub const PN_MEM_IF_USE_OWN: i32 = 1;

/// First-use decision: keep the bytes already drawn or zeroed by the family.
pub const PN_MEM_IF_USE_KEEP: i32 = 2;

/// One live texture description matching the image-family shape.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnMemIfDesc {
    pub serial: u64,
    pub pool: u64,
    pub off: i64,
    pub format: u32,
    pub w: u32,
    pub h: u32,
}

/// Opaque census of live image-family texture descriptions keyed by serial.
///
/// The caller must serialize all access externally (under `g_tmu` in `vka_tex.c`).
#[derive(Debug, Default)]
pub struct PnMemIfCensus {
    entries: Vec<PnMemIfDesc>,
}

impl PnMemIfCensus {
    /// Creates an empty description census.
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Number of live descriptions currently recorded.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no descriptions are recorded.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Removes the description matching `serial`, if present.
    pub fn del(&mut self, serial: u64) {
        if let Some(i) = self.entries.iter().position(|d| d.serial == serial) {
            self.entries.swap_remove(i);
        }
    }

    /// Inserts or replaces the description for `d.serial`. Returns `false` if allocation fails or
    /// the entry count would exceed `i32::MAX`.
    pub fn add(&mut self, d: &PnMemIfDesc) -> bool {
        self.del(d.serial);
        if i32::try_from(self.entries.len().saturating_add(1)).is_err() {
            return false;
        }
        if self.entries.try_reserve(1).is_err() {
            return false;
        }
        self.entries.push(*d);
        true
    }

    /// Drops every description belonging to `pool`.
    pub fn drop_pool(&mut self, pool: u64) {
        let mut i = 0;
        while i < self.entries.len() {
            if self.entries[i].pool == pool {
                self.entries.swap_remove(i);
            } else {
                i += 1;
            }
        }
    }

    /// Checks whether `(pool, off, format)` has another live description with a different size.
    /// Returns `(is_family, largest_w, largest_h)` by texel count, including `(w, h)`.
    pub fn family(&self, pool: u64, off: i64, format: u32, w: u32, h: u32) -> (bool, u32, u32) {
        let mut fam = false;
        let mut lw = w;
        let mut lh = h;
        for d in &self.entries {
            if d.pool != pool || d.off != off || d.format != format {
                continue;
            }
            if d.w != w || d.h != h {
                fam = true;
            }
            if u64::from(d.w) * u64::from(d.h) > u64::from(lw) * u64::from(lh) {
                lw = d.w;
                lh = d.h;
            }
        }
        (fam, lw, lh)
    }
}

/// One shared family allocation entry inside [`PnMemIfHeaps`].
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnMemIfHeap {
    pub key: [u8; PN_MEM_IF_KEY_MAX],
    pub klen: u32,
    pub h: u64,
    pub size: u64,
    pub cleared: u64,
    pub zb: u64,
    pub refs: i32,
}

impl Default for PnMemIfHeap {
    fn default() -> Self {
        Self {
            key: [0u8; PN_MEM_IF_KEY_MAX],
            klen: 0,
            h: 0,
            size: 0,
            cleared: 0,
            zb: 0,
            refs: 0,
        }
    }
}

/// Fixed-capacity table of shared image-family allocations.
///
/// The caller must serialize all access externally (under `g_imu` in `imgmem_plan/allocator.rs`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnMemIfHeaps {
    pub e: [PnMemIfHeap; PN_MEM_IF_HEAPS_MAX],
    pub n: i32,
    pub bytes: u64,
}

impl Default for PnMemIfHeaps {
    fn default() -> Self {
        Self {
            e: [PnMemIfHeap::default(); PN_MEM_IF_HEAPS_MAX],
            n: 0,
            bytes: 0,
        }
    }
}

impl PnMemIfHeaps {
    /// Creates an empty fixed-capacity allocation table.
    pub fn new() -> Self {
        Self::default()
    }

    fn active_len(&self) -> usize {
        self.n.clamp(0, PN_MEM_IF_HEAPS_MAX as i32) as usize
    }

    /// Returns the index of the smallest allocation matching `key` that holds `need` bytes, or `-1`.
    pub fn find(&self, key: &[u8], need: u64) -> i32 {
        if key.len() > PN_MEM_IF_KEY_MAX {
            return -1;
        }
        let mut best: i32 = -1;
        let len = self.active_len();
        for i in 0..len {
            let ent = &self.e[i];
            if ent.klen as usize == key.len()
                && &ent.key[..key.len()] == key
                && ent.size >= need
                && (best < 0 || ent.size < self.e[best as usize].size)
            {
                best = i as i32;
            }
        }
        best
    }

    /// Registers a new allocation `h` of `size` bytes under `key` with `refs = 1`.
    /// Returns its index, or `-1` if `key` is too long or the table is full.
    pub fn add(&mut self, key: &[u8], h: u64, size: u64) -> i32 {
        if key.len() > PN_MEM_IF_KEY_MAX || self.n < 0 || self.n as usize >= PN_MEM_IF_HEAPS_MAX {
            return -1;
        }
        let idx = self.n as usize;
        let mut ent = PnMemIfHeap::default();
        ent.key[..key.len()].copy_from_slice(key);
        ent.klen = key.len() as u32;
        ent.h = h;
        ent.size = size;
        ent.refs = 1;
        self.e[idx] = ent;
        self.bytes = self.bytes.saturating_add(size);
        self.n += 1;
        idx as i32
    }

    /// Returns the index of allocation handle `h`, or `-1` if absent.
    pub fn at(&self, h: u64) -> i32 {
        let len = self.active_len();
        self.e
            .iter()
            .take(len)
            .position(|x| x.h == h)
            .map_or(-1, |i| i as i32)
    }

    /// Releases one reference to allocation `h`.
    /// Returns `(1, zb)` when the last reference dropped and removed the entry, `(0, 0)` when
    /// other references remain, or `(-1, 0)` when `h` is not in the table.
    pub fn unref(&mut self, h: u64) -> (i32, u64) {
        let i = self.at(h);
        if i < 0 {
            return (-1, 0);
        }
        let idx = i as usize;
        self.e[idx].refs -= 1;
        if self.e[idx].refs > 0 {
            return (0, 0);
        }
        let zb = self.e[idx].zb;
        self.bytes = self.bytes.saturating_sub(self.e[idx].size);
        self.n -= 1;
        let last = self.n as usize;
        self.e[idx] = self.e[last];
        (1, zb)
    }

    /// Plans how an image requiring `need` bytes (with family max `cap`) binds under `key`.
    /// Returns `(plan, index_or_neg1, alloc_size)`.
    pub fn bind_plan(&mut self, key: &[u8], need: u64, cap: u64) -> (i32, i32, u64) {
        if key.len() > PN_MEM_IF_KEY_MAX {
            return (PN_MEM_IF_FULL, -1, 0);
        }
        let k = self.find(key, need);
        if k >= 0 {
            self.e[k as usize].refs += 1;
            return (PN_MEM_IF_JOIN, k, 0);
        }
        if self.n < 0 || self.n as usize >= PN_MEM_IF_HEAPS_MAX {
            return (PN_MEM_IF_FULL, -1, 0);
        }
        (PN_MEM_IF_NEW, -1, cap.max(need))
    }

    /// Returns the reference taken by a `PN_MEM_IF_JOIN` bind plan when the bind itself fails.
    pub fn bind_fail(&mut self, h: u64) {
        let _ = self.unref(h);
    }

    /// Decides how to handle the first use of an image of `size` bytes bound to allocation `h`.
    pub fn heap_use(&mut self, h: u64, size: u64, can_all: bool) -> i32 {
        let i = self.at(h);
        if i < 0 {
            return PN_MEM_IF_USE_OWN;
        }
        let ent = &mut self.e[i as usize];
        if ent.cleared == 0 && can_all {
            ent.cleared = ent.size;
            return PN_MEM_IF_USE_ALL;
        }
        if size > ent.cleared {
            ent.cleared = size;
            return PN_MEM_IF_USE_OWN;
        }
        PN_MEM_IF_USE_KEEP
    }
}

fn family_shape(
    target: u32,
    flags: u32,
    depth: u32,
    levels: u32,
    samples: u32,
    stride: u32,
    has_layout: i32,
) -> bool {
    has_layout == 0
        && flags == PN_MEM_IF_NVN_FLAGS
        && target == PN_MEM_IF_NVN_TARGET_2D
        && depth <= 1
        && levels <= 1
        && samples <= 1
        && stride == 0
}

fn family_pool(flags: u32, sparse: i32) -> bool {
    flags & PN_MEM_IF_NVN_POOL_CPU_NO_ACCESS != 0 && sparse == 0
}

/// Check the texture before locking the live pool registry. A finalized pool is ineligible.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_if_live_shape(
    target: u32,
    flags: u32,
    depth: u32,
    levels: u32,
    samples: u32,
    stride: u32,
    has_layout: i32,
    pool: *const rt_ir::objects::PnNvnMemoryPool,
) -> bool {
    family_shape(target, flags, depth, levels, samples, stride, has_layout)
        && crate::live_pools::pool_snapshot(pool)
            .is_some_and(|(_, flags, sparse)| family_pool(flags, sparse.into()))
}

/// Pure shape predicate: returns `1` if a texture may share an allocation with its resolution
/// variants, or `0` otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_if_shape(
    target: u32,
    flags: u32,
    depth: u32,
    levels: u32,
    samples: u32,
    stride: u32,
    has_layout: i32,
    has_pool: i32,
    pool_flags: u32,
    pool_sparse: i32,
) -> i32 {
    i32::from(
        has_pool != 0
            && family_shape(target, flags, depth, levels, samples, stride, has_layout)
            && family_pool(pool_flags, pool_sparse),
    )
}

/// Allocates a new opaque [`PnMemIfCensus`], returning null on allocation panic.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_if_census_new() -> *mut PnMemIfCensus {
    catch_unwind(AssertUnwindSafe(|| {
        Box::into_raw(Box::new(PnMemIfCensus::new()))
    }))
    .unwrap_or(core::ptr::null_mut())
}

/// Frees a [`PnMemIfCensus`] returned by [`pn_mem_if_census_new`] (null-safe).
///
/// # Safety
/// `c` must be null or a unique pointer previously returned by [`pn_mem_if_census_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_if_census_free(c: *mut PnMemIfCensus) {
    if c.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller transfers unique ownership of a Box allocated by pn_mem_if_census_new.
        drop(unsafe { Box::from_raw(c) });
    }));
}

/// Returns the number of live descriptions in `c` (`0` when `c` is null).
///
/// # Safety
/// `c` must be null or a valid pointer to [`PnMemIfCensus`] serialized externally.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_if_census_len(c: *const PnMemIfCensus) -> i32 {
    let Some(census) = (unsafe { c.as_ref() }) else {
        return 0;
    };
    catch_unwind(AssertUnwindSafe(|| {
        i32::try_from(census.len()).unwrap_or(i32::MAX)
    }))
    .unwrap_or(0)
}

/// Removes the description for `serial` from `c` (null-safe).
///
/// # Safety
/// `c` must be null or a valid exclusive pointer to [`PnMemIfCensus`] serialized externally.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_if_del(c: *mut PnMemIfCensus, serial: u64) {
    let Some(census) = (unsafe { c.as_mut() }) else {
        return;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        census.del(serial);
    }));
}

/// Records or replaces `*d` in `c`. Returns `1` on success, `0` on null input or OOM.
///
/// # Safety
/// `c` and `d` must be null or valid pointers; access to `c` must be serialized externally.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_if_add(c: *mut PnMemIfCensus, d: *const PnMemIfDesc) -> i32 {
    let (Some(census), Some(desc)) = (unsafe { c.as_mut() }, unsafe { d.as_ref() }) else {
        return 0;
    };
    catch_unwind(AssertUnwindSafe(|| i32::from(census.add(desc)))).unwrap_or(0)
}

/// Drops all descriptions belonging to `pool` from `c` (null-safe).
///
/// # Safety
/// `c` must be null or a valid exclusive pointer to [`PnMemIfCensus`] serialized externally.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_if_drop_pool(c: *mut PnMemIfCensus, pool: u64) {
    let Some(census) = (unsafe { c.as_mut() }) else {
        return;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        census.drop_pool(pool);
    }));
}

/// Queries whether `(pool, off, format)` forms a multi-size family around `(w, h)`.
/// Returns `1` when another live description has a different size, `0` otherwise.
/// Always writes `(w, h)` or the largest live dimensions to `*lw`/`*lh` when non-null.
///
/// # Safety
/// `c`, `lw`, and `lh` must be null or valid pointers; access to `c` must be serialized externally.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_if_family(
    c: *const PnMemIfCensus,
    pool: u64,
    off: i64,
    format: u32,
    w: u32,
    h: u32,
    lw: *mut u32,
    lh: *mut u32,
) -> i32 {
    if let Some(out_w) = unsafe { lw.as_mut() } {
        *out_w = w;
    }
    if let Some(out_h) = unsafe { lh.as_mut() } {
        *out_h = h;
    }
    let Some(census) = (unsafe { c.as_ref() }) else {
        return 0;
    };
    let (fam, max_w, max_h) =
        catch_unwind(AssertUnwindSafe(|| census.family(pool, off, format, w, h)))
            .unwrap_or((false, w, h));
    if let Some(out_w) = unsafe { lw.as_mut() } {
        *out_w = max_w;
    }
    if let Some(out_h) = unsafe { lh.as_mut() } {
        *out_h = max_h;
    }
    i32::from(fam)
}

unsafe fn key_slice<'a>(key: *const u8, klen: u32) -> Option<&'a [u8]> {
    if klen as usize > PN_MEM_IF_KEY_MAX {
        return None;
    }
    if klen == 0 {
        return Some(&[]);
    }
    if key.is_null() {
        return None;
    }
    // SAFETY: caller promises `key` is valid for `klen` readable bytes.
    Some(unsafe { core::slice::from_raw_parts(key, klen as usize) })
}

/// Finds the smallest allocation matching `key[..klen]` that holds `need` bytes.
/// Returns its index, or `-1` if none or on invalid arguments.
///
/// # Safety
/// `t` must be null or valid; `key` must be valid for `klen` bytes when `klen > 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_if_heap_find(
    t: *const PnMemIfHeaps,
    key: *const u8,
    klen: u32,
    need: u64,
) -> i32 {
    let Some(tab) = (unsafe { t.as_ref() }) else {
        return -1;
    };
    let Some(slice) = (unsafe { key_slice(key, klen) }) else {
        return -1;
    };
    tab.find(slice, need)
}

/// Adds allocation `h` of `size` bytes under `key[..klen]` with `refs = 1`.
/// Returns its index, or `-1` if the key is too long, the table is full, or `t` is null.
///
/// # Safety
/// `t` must be null or a valid exclusive pointer; `key` must be valid for `klen` bytes when `klen > 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_if_heap_add(
    t: *mut PnMemIfHeaps,
    key: *const u8,
    klen: u32,
    h: u64,
    size: u64,
) -> i32 {
    let Some(tab) = (unsafe { t.as_mut() }) else {
        return -1;
    };
    let Some(slice) = (unsafe { key_slice(key, klen) }) else {
        return -1;
    };
    tab.add(slice, h, size)
}

/// Finds the entry index for allocation handle `h`, or `-1` if absent or `t` is null.
///
/// # Safety
/// `t` must be null or a valid pointer to [`PnMemIfHeaps`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_if_heap_at(t: *const PnMemIfHeaps, h: u64) -> i32 {
    let Some(tab) = (unsafe { t.as_ref() }) else {
        return -1;
    };
    tab.at(h)
}

/// Drops one reference to allocation `h`.
/// Returns `1` when the last image freed it (writing its zeroing buffer to `*zb` if non-null),
/// `0` when other references remain, or `-1` if absent or `t` is null.
///
/// # Safety
/// `t` and `zb` must be null or valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_if_heap_unref(t: *mut PnMemIfHeaps, h: u64, zb: *mut u64) -> i32 {
    if let Some(out_zb) = unsafe { zb.as_mut() } {
        *out_zb = 0;
    }
    let Some(tab) = (unsafe { t.as_mut() }) else {
        return -1;
    };
    let (res, out) = tab.unref(h);
    if res == 1
        && let Some(out_zb) = unsafe { zb.as_mut() }
    {
        *out_zb = out;
    }
    res
}

/// Decides how to bind an image requiring `need` bytes (with family max `cap`) under `key[..klen]`.
/// Returns `PN_MEM_IF_JOIN`, `PN_MEM_IF_NEW`, or `PN_MEM_IF_FULL`.
///
/// # Safety
/// `t`, `out_i`, and `out_size` must be null or valid pointers; `key` must be valid for `klen`
/// bytes when `klen > 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_if_bind_plan(
    t: *mut PnMemIfHeaps,
    key: *const u8,
    klen: u32,
    need: u64,
    cap: u64,
    out_i: *mut i32,
    out_size: *mut u64,
) -> i32 {
    if let Some(pi) = unsafe { out_i.as_mut() } {
        *pi = -1;
    }
    if let Some(ps) = unsafe { out_size.as_mut() } {
        *ps = 0;
    }
    let Some(tab) = (unsafe { t.as_mut() }) else {
        return PN_MEM_IF_FULL;
    };
    let Some(slice) = (unsafe { key_slice(key, klen) }) else {
        return PN_MEM_IF_FULL;
    };
    let (plan, idx, size) = tab.bind_plan(slice, need, cap);
    if let Some(pi) = unsafe { out_i.as_mut() } {
        *pi = idx;
    }
    if let Some(ps) = unsafe { out_size.as_mut() } {
        *ps = size;
    }
    plan
}

/// Gives back the reference taken by `PN_MEM_IF_JOIN` when the subsequent bind fails (null-safe).
///
/// # Safety
/// `t` must be null or a valid exclusive pointer to [`PnMemIfHeaps`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_if_bind_fail(t: *mut PnMemIfHeaps, h: u64) {
    let Some(tab) = (unsafe { t.as_mut() }) else {
        return;
    };
    tab.bind_fail(h);
}

/// Decides clearing behavior on first use of an image of `size` bytes bound to allocation `h`.
/// Returns `PN_MEM_IF_USE_ALL`, `PN_MEM_IF_USE_OWN`, or `PN_MEM_IF_USE_KEEP`.
///
/// # Safety
/// `t` must be null or a valid exclusive pointer to [`PnMemIfHeaps`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_if_heap_use(
    t: *mut PnMemIfHeaps,
    h: u64,
    size: u64,
    can_all: i32,
) -> i32 {
    let Some(tab) = (unsafe { t.as_mut() }) else {
        return PN_MEM_IF_USE_OWN;
    };
    tab.heap_use(h, size, can_all != 0)
}
