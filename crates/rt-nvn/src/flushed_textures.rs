// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Textures the CPU fills in place, until a flush says so (`engine/gfx/nvn/nvn_texture.c`; `DM_VK_TEX_FOLLOW` and the profile's
//! `tex_flush_upload`).
//!
//! Tears of the Kingdom streams its textures (TexToGo, already in the GPU's block-linear layout) straight into CPU-cached
//! memory pools and publishes each with `nvnMemoryPoolFlushMappedRange` (9,436 calls at boot), without a packaged layout or
//! `WriteTexels`. They stayed GPU-only textures with content 0, and the G-buffer's base colour came out black. Textures that
//! can hold such data ([`filled_in_place`]) are registered by address range; a flush that covers part of one marks it
//! CPU-written (uploaded from guest memory, and again when its pages change), and it leaves the table.
//!
//! A flush looks up the textures near it instead of testing every registered one: DOOM Eternal registers about 13,000 and
//! flushes from its job threads, which spent most of their time there, one at a time. Each 64 KiB cell holds the positions of
//! the textures that touch it; a texture over 16 MiB (or an empty one) is in a list every lookup goes through.

use rt_ir::objects::{PnNvnMemoryPool, PnNvnTexture};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};

const CELL_SHIFT: u32 = 16;
const MAX_CELLS: u64 = 256;

/// Cell numbers come from guest addresses: one multiplication spreads them.
#[derive(Default)]
struct CellHasher(u64);

impl Hasher for CellHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, _: &[u8]) {
        unreachable!("a cell number is a u64")
    }

    fn write_u64(&mut self, cell: u64) {
        self.0 = cell.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(32);
    }
}

/// A texture's memory: `[lo, hi)`.
#[derive(Clone, Copy)]
struct Span {
    lo: u64,
    hi: u64,
}

impl Span {
    fn overlaps(self, a: u64, b: u64) -> bool {
        self.lo < b && a < self.hi
    }

    /// The first and last cell that hold it; none: it is in the wide list.
    fn cells(self) -> Option<(u64, u64)> {
        if self.hi <= self.lo {
            return None;
        }
        let (first, last) = (self.lo >> CELL_SHIFT, (self.hi - 1) >> CELL_SHIFT);
        (last - first < MAX_CELLS).then_some((first, last))
    }
}

/// The registered textures' positions by address, kept in step with the list of them.
#[derive(Default)]
struct Index {
    spans: Vec<Span>,
    /// An emptied cell keeps its list for the next texture there, until the table has to grow.
    cells: HashMap<u64, Vec<u32>, BuildHasherDefault<CellHasher>>,
    wide: Vec<u32>,
    /// The last lookup's answer.
    found: Vec<u32>,
}

fn drop_position(list: &mut Vec<u32>, i: u32) {
    if let Some(k) = list.iter().rposition(|&x| x == i) {
        list.swap_remove(k);
    }
}

impl Index {
    fn insert(&mut self, i: u32, span: Span) {
        let Some((first, last)) = span.cells() else {
            self.wide.push(i);
            return;
        };
        for cell in first..=last {
            if self.cells.len() == self.cells.capacity() {
                self.cells.retain(|_, list| !list.is_empty());
                self.cells.reserve(self.cells.len() + 1);
            }
            self.cells.entry(cell).or_default().push(i);
        }
    }

    fn unlink(&mut self, i: u32, span: Span) {
        let Some((first, last)) = span.cells() else {
            drop_position(&mut self.wide, i);
            return;
        };
        for cell in first..=last {
            if let Some(list) = self.cells.get_mut(&cell) {
                drop_position(list, i);
            }
        }
    }

    fn add(&mut self, span: Span) {
        self.insert(self.spans.len() as u32, span);
        self.spans.push(span);
    }

    fn remove(&mut self, i: usize) {
        let Some(&span) = self.spans.get(i) else {
            return;
        };
        self.unlink(i as u32, span);
        let last = self.spans.len() - 1;
        if i != last {
            let moved = self.spans[last];
            self.unlink(last as u32, moved);
            self.insert(i as u32, moved);
        }
        self.spans.swap_remove(i);
    }

    /// The positions of the textures that overlap `[a, b)`, highest first.
    fn find(&mut self, a: u64, b: u64) -> &[u32] {
        let Self {
            spans,
            cells,
            wide,
            found,
        } = self;
        found.clear();
        let (first, last) = (a >> CELL_SHIFT, b.wrapping_sub(1) >> CELL_SHIFT);
        if b <= a || last - first >= spans.len() as u64 {
            // The range wraps, or has more cells than there are textures (all of memory): every texture is tested.
            let all = 0..spans.len() as u32;
            found.extend(all.rev().filter(|&i| spans[i as usize].overlaps(a, b)));
            return found;
        }
        found.extend(wide.iter().filter(|&&i| spans[i as usize].overlaps(a, b)));
        for cell in first..=last {
            // A texture in several of the range's cells is taken from the first of them.
            let list = cells.get(&cell).map_or(&[][..], Vec::as_slice);
            found.extend(list.iter().filter(|&&i| {
                let span = spans[i as usize];
                cell == first.max(span.lo >> CELL_SHIFT) && span.overlaps(a, b)
            }));
        }
        found.sort_unstable_by(|x, y| y.cmp(x));
        found
    }
}

/// `PnNvnTexture::modes`, for C.
pub const PN_NVN_TEX_SWIZZLED: u8 = 1;
pub const PN_NVN_TEX_STENCIL: u8 = 2;
const _: () = assert!(
    PN_NVN_TEX_SWIZZLED == PnNvnTexture::SWIZZLED && PN_NVN_TEX_STENCIL == PnNvnTexture::STENCIL
);

/// A copy of a registered texture object: the game may reuse its memory.
struct Texture(PnNvnTexture);

// SAFETY: its pointers are only compared or passed on.
unsafe impl Send for Texture {}

struct Registered {
    /// A texture that leaves gives its place to the last one.
    textures: Vec<Texture>,
    index: Index,
}

static REGISTERED: Mutex<Option<Registered>> = Mutex::new(None);
/// Flushes that marked a registered texture so far.
static MARKS: AtomicU64 = AtomicU64::new(0);

fn table() -> MutexGuard<'static, Option<Registered>> {
    REGISTERED.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Registered {
    fn new() -> Self {
        Self {
            textures: Vec::new(),
            index: Index::default(),
        }
    }

    fn add(&mut self, t: PnNvnTexture) {
        let lo = t.mem.addr() as u64;
        let hi = lo.wrapping_add(t.L.size);
        self.index.add(Span { lo, hi });
        self.textures.push(Texture(t));
    }

    fn remove(&mut self, i: usize) {
        self.index.remove(i);
        self.textures.swap_remove(i);
    }

    fn position(&self, serial: u64) -> Option<usize> {
        self.textures.iter().position(|t| t.0.serial == serial)
    }

    /// The pool's textures leave. By the pool, not its memory: a new pool may live there already, with textures of its own.
    fn forget(&mut self, pool: *const PnNvnMemoryPool) {
        let mut i = 0;
        while let Some(Texture(t)) = self.textures.get(i) {
            if std::ptr::eq(t.pool, pool) {
                self.remove(i);
            } else {
                i += 1;
            }
        }
    }

    /// Those in `[a, b)` are marked and leave. From the highest position down, so that the one moved into a place is one
    /// already looked at.
    fn flush(&mut self, a: u64, b: u64, mut mark: impl FnMut(&PnNvnTexture)) {
        let found = self.index.find(a, b).to_vec();
        for i in found {
            mark(&self.textures[i as usize].0);
            MARKS.fetch_add(1, Relaxed);
            self.remove(i as usize);
        }
    }
}

/// Whether the CPU may fill the texture's storage by writing to the pool: not a target or a linear texture, which are read or
/// written elsewhere, no packaged layout (uploaded anyway), and a pool the CPU can write.
///
/// Buffer textures are views onto the pool's memory, which the GPU reads directly; an upload would push Age of Calamity's
/// 1,048,576-texel R32F one past the 2D size limit. A sparse pool's addresses are no memory the CPU writes or flushes, and no
/// range the dirty tracking knows, so they read as dirty at once: every texture in one, a render target too, came out
/// CPU-written at its first use. What the CPU wrote into the physical pages behind one is seen through the page table
/// instead.
fn filled_in_place(t: &PnNvnTexture, pool: &PnNvnMemoryPool) -> bool {
    const BUFFER: i32 = 10;
    /// `COMPRESSIBLE`, `LINEAR` and `LINEAR_RENDER_TARGET`.
    const GPU_ONLY: i32 = 0x8 | 0x10 | 0x40;
    const CPU_NO_ACCESS: u32 = 0x1;
    pool.vp.is_null()
        && t.has_layout == 0
        && t.d.target != BUFFER
        && pool.flags & CPU_NO_ACCESS == 0
        && t.d.flags & GPU_ONLY == 0
}

/// How a flush publishes registered textures. Follow checks for GPU writes before uploading.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnNvnFlushRoute {
    Off,
    Follow,
    CpuWritten,
}

/// Use the same live mode for registration policy and callback selection within a flush.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_ft_route(mode: i32, profile_key: i32) -> PnNvnFlushRoute {
    if rt_texture::pn_tex_tf_key(mode, profile_key) != 0 {
        PnNvnFlushRoute::CpuWritten
    } else if mode != 0 {
        PnNvnFlushRoute::Follow
    } else {
        PnNvnFlushRoute::Off
    }
}

/// A texture is initialized: registered, if the CPU may fill it in place.
///
/// # Safety
/// `t` must point to a texture object, whose pool is null or an initialized one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_ft_add(t: *const PnNvnTexture) {
    // SAFETY: the caller's contract.
    let (t, pool) = unsafe { (*t, (*t).pool.as_ref()) };
    if !t.mem.is_null() && pool.is_some_and(|pool| filled_in_place(&t, pool)) {
        table().get_or_insert_with(Registered::new).add(t);
    }
}

/// A texture is finalized.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_ft_forget(serial: u64) {
    if serial != 0
        && let Some(r) = &mut *table()
        && let Some(i) = r.position(serial)
    {
        r.remove(i);
    }
}

/// A pool is finalized: its textures leave.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_ft_forget_pool(pool: *const PnNvnMemoryPool) {
    if let Some(r) = &mut *table() {
        r.forget(pool);
    }
}

/// Whether the texture is registered: its storage holds whatever the CPU has written.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_ft_has(serial: u64) -> bool {
    serial != 0
        && table()
            .as_ref()
            .is_some_and(|r| r.position(serial).is_some())
}

/// The CPU flushed `size` bytes at `at`: `mark` is called with each registered texture there, which leaves the table.
///
/// # Safety
/// `mark` must not come back into this table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_ft_flush(
    at: u64,
    size: u64,
    mark: unsafe extern "C" fn(t: *const PnNvnTexture),
) {
    if at != 0
        && size != 0
        && let Some(r) = &mut *table()
    {
        // SAFETY: the caller's contract.
        r.flush(at, at.wrapping_add(size), |t| unsafe { mark(t) });
    }
}

/// The textures registered now, and the flushes that marked one so far.
///
/// # Safety
/// Both must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_ft_stats(registered: *mut u64, marks: *mut u64) {
    let n = table().as_ref().map_or(0, |r| r.textures.len() as u64);
    // SAFETY: the caller's contract.
    unsafe { (*registered, *marks) = (n, MARKS.load(Relaxed)) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_ir::objects::PnNvnTexLayout;

    #[test]
    fn flush_route_respects_the_profile_until_mode_two() {
        use PnNvnFlushRoute::*;
        for (mode, without_key, with_key) in [
            (0, Off, CpuWritten),
            (1, Follow, CpuWritten),
            (2, Follow, Follow),
        ] {
            assert_eq!(pn_nvn_ft_route(mode, 0), without_key);
            assert_eq!(pn_nvn_ft_route(mode, 1), with_key);
        }
    }

    struct Random(u64);

    impl Random {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
    }

    /// A lookup against a test of every texture.
    fn check(index: &mut Index, a: u64, b: u64) -> Vec<u32> {
        let spans = index.spans.iter().enumerate().rev();
        let every: Vec<u32> = spans
            .filter(|(_, s)| s.lo < b && a < s.hi)
            .map(|(i, _)| i as u32)
            .collect();
        assert_eq!(index.find(a, b), every, "[{a:#x}, {b:#x})");
        every
    }

    #[test]
    fn a_flush_finds_what_a_test_of_every_texture_finds() {
        let mut random = Random(0x2545_F491_4F6C_DD1D);
        let mut index = Index::default();
        let (mut flushes, mut found) = (0, 0);
        for _ in 0..60_000 {
            match random.below(10) {
                // Mostly textures of up to 4 MiB in 256 MiB of pools, a few over the 16 MiB of the cells, some empty.
                0..=3 if index.spans.len() < 4096 => {
                    let lo = random.below(256 << 20);
                    let size = match random.below(50) {
                        0 => (16 << 20) + random.below(64 << 20),
                        1 => 0,
                        _ => 1 + random.below(4 << 20),
                    };
                    index.add(Span { lo, hi: lo + size });
                }
                4 | 5 if !index.spans.is_empty() => {
                    let n = index.spans.len();
                    index.remove(random.below(n as u64) as usize);
                    assert_eq!(index.spans.len(), n - 1);
                }
                _ => {
                    let a = random.below(256 << 20);
                    let n = 1 + match random.below(4) {
                        0 => random.below(64 << 20),
                        _ => random.below(256 << 10),
                    };
                    let hits = check(&mut index, a, a + n);
                    for &i in &hits {
                        index.remove(i as usize);
                    }
                    assert!(index.find(a, a + n).is_empty());
                    flushes += 1;
                    found += hits.len();
                }
            }
        }
        assert!(flushes > 20_000 && found > 10_000);
    }

    #[test]
    fn a_flush_of_all_memory_or_a_wrapped_one_finds_the_same() {
        let mut random = Random(0x9E37_79B9_7F4A_7C15);
        let mut index = Index::default();
        for _ in 0..500 {
            let lo = random.below(1 << 39);
            let hi = lo + random.below(32 << 20);
            index.add(Span { lo, hi });
        }
        assert_eq!(check(&mut index, 0, u64::MAX).len(), 500);
        assert!(check(&mut index, 1 << 38, 1 << 39).len() > 100);
        // `a + n` past the end of the address space: only what C's own test of an entry lets through.
        let lo = index.spans[7].lo;
        check(&mut index, lo, lo - 1);
        check(&mut index, 1 << 38, 1 << 37);
        check(&mut index, 0, 0);
    }

    #[test]
    fn nothing_registered_finds_nothing() {
        let mut index = Index::default();
        index.remove(0);
        assert!(index.find(0, 1 << 40).is_empty());
    }

    fn texture(serial: u64, at: usize, size: u64) -> PnNvnTexture {
        // SAFETY: null pointers and zeros, as an Initialize starts.
        let t: PnNvnTexture = unsafe { std::mem::zeroed() };
        PnNvnTexture {
            serial,
            mem: std::ptr::without_provenance_mut(at),
            L: PnNvnTexLayout { size, ..t.L },
            ..t
        }
    }

    #[test]
    fn a_pool_that_goes_takes_its_own_textures() {
        // SAFETY: null pointers and zeros.
        let pools: [PnNvnMemoryPool; 2] = unsafe { std::mem::zeroed() };
        let mut r = Registered::new();
        // The second pool is made over the first one's memory, and has a texture there, before that one ends.
        for (serial, at, pool) in [
            (1, 0x1000, 0),
            (2, 0x2000, 1),
            (3, 0x1000, 1),
            (4, 0x3000, 0),
        ] {
            let t = texture(serial, at, 0x1000);
            let pool = std::ptr::from_ref(&pools[pool]).cast_mut();
            r.add(PnNvnTexture { pool, ..t });
        }
        let mut left = |pool| {
            r.forget(&pools[pool]);
            let mut serials: Vec<_> = r.textures.iter().map(|t| t.0.serial).collect();
            serials.sort_unstable();
            serials
        };
        assert_eq!(left(0), [2, 3]);
        assert!(left(1).is_empty());
    }

    #[test]
    fn a_flush_marks_a_texture_once() {
        let mut r = Registered::new();
        for serial in 1..=4 {
            r.add(texture(serial, serial as usize * 0x1000, 0x1000));
        }
        let mut marked = Vec::new();
        r.flush(0x1800, 0x3001, |t| marked.push(t.serial));
        assert_eq!((marked, r.position(4)), (vec![3, 2, 1], Some(0)));
        r.flush(0, 0x4000, |_| panic!("they left"));
    }

    #[test]
    fn only_what_the_cpu_can_fill_in_place_is_registered() {
        // SAFETY: null pointers and zeros.
        let pool: PnNvnMemoryPool = unsafe { std::mem::zeroed() };
        let plain = texture(1, 0x1000, 0x1000);
        let with = |change: fn(&mut PnNvnTexture)| {
            let mut t = plain;
            change(&mut t);
            t
        };
        assert!(filled_in_place(&plain, &pool));
        for t in [
            with(|t| t.has_layout = 1),
            with(|t| t.d.target = 10),
            with(|t| t.d.flags = 0x8),
            with(|t| t.d.flags = 0x10),
            with(|t| t.d.flags = 0x40),
        ] {
            assert!(!filled_in_place(&t, &pool));
        }
        let sparse = PnNvnMemoryPool {
            vp: std::ptr::without_provenance_mut(1),
            ..pool
        };
        let hidden = PnNvnMemoryPool { flags: 1, ..pool };
        assert!(!filled_in_place(&plain, &sparse) && !filled_in_place(&plain, &hidden));
    }
}
