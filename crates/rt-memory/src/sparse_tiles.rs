// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on the C implementation in engine/gfx/vk_android/vka_sparse.c.
//! The memory behind sparse residency images (`vka_sparse.c`; `peanuts-docs/reference/nvn-objects.md`, "Sparse texture arrays
//! made at their full size"): 64 KiB slots of 64 MiB blocks, one for each tile the game has mapped, and where the tiles of an
//! image's levels lie. The Vulkan calls, the binds and their order on the queue, and the lock around every call here stay in C.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// The bytes of a tile, and the tiles of a block.
pub const PN_MEM_TILE: u64 = 65536;
pub const PN_MEM_TILE_BLOCK_TILES: u32 = 1024;
/// The most levels of an image that are bound tile by tile.
pub const PN_MEM_TILE_LEVELS: usize = 16;

const WORDS: usize = PN_MEM_TILE_BLOCK_TILES as usize / 64;

/// A block of device memory, and which of its slots are taken.
#[derive(Clone, Debug)]
struct Block {
    memory: u64,
    kind: u32,
    used: u32,
    taken: [u64; WORDS],
    /// The value of the sparse timeline after which nothing is bound to it, once it is empty.
    free_at: u64,
}

impl Block {
    fn has_room(&self, kind: u32) -> bool {
        self.kind == kind && self.used < PN_MEM_TILE_BLOCK_TILES
    }
}

/// The blocks by their number, `None` for one that was freed. A slot's ID counts through all of them from 1; 0 is none.
#[derive(Debug, Default)]
pub struct TileBlocks {
    blocks: Vec<Option<Block>>,
}

fn split(id: u32) -> Option<(usize, usize, u64)> {
    let at = id.checked_sub(1)?;
    let slot = at % PN_MEM_TILE_BLOCK_TILES;
    let block = (at / PN_MEM_TILE_BLOCK_TILES) as usize;
    Some((block, slot as usize / 64, 1 << (slot % 64)))
}

impl TileBlocks {
    pub const fn new() -> Self {
        Self { blocks: Vec::new() }
    }

    /// Takes a free slot of memory type `kind`, 0 when every block of it is full.
    pub fn take(&mut self, kind: u32) -> u32 {
        let mut blocks = self.blocks.iter_mut().enumerate();
        let found =
            blocks.find_map(|(i, b)| b.as_mut().filter(|b| b.has_room(kind)).map(|b| (i, b)));
        let Some((i, block)) = found else { return 0 };
        let Some(word) = block.taken.iter().position(|w| *w != u64::MAX) else {
            return 0;
        };
        let bit = block.taken[word].trailing_ones();
        block.taken[word] |= 1 << bit;
        block.used += 1;
        i as u32 * PN_MEM_TILE_BLOCK_TILES + word as u32 * 64 + bit + 1
    }

    /// A new block of memory type `kind`, all free.
    pub fn add(&mut self, kind: u32, memory: u64) {
        let block = Some(Block {
            memory,
            kind,
            used: 0,
            taken: [0; WORDS],
            free_at: 0,
        });
        match self.blocks.iter_mut().find(|b| b.is_none()) {
            Some(place) => *place = block,
            None => self.blocks.push(block),
        }
    }

    /// Gives slot `id` back, bound to nothing after the value `at` of the sparse timeline. `false`: it was not taken.
    pub fn give(&mut self, id: u32, at: u64) -> bool {
        let Some((i, word, bit)) = split(id) else {
            return false;
        };
        let Some(Some(block)) = self.blocks.get_mut(i) else {
            return false;
        };
        if block.taken[word] & bit == 0 {
            return false;
        }
        block.taken[word] &= !bit;
        block.used -= 1;
        block.free_at = block.free_at.max(at);
        true
    }

    /// Slot `id`'s memory and the offset in it.
    pub fn memory(&self, id: u32) -> Option<(u64, u64)> {
        let (i, ..) = split(id)?;
        let block = self.blocks.get(i)?.as_ref()?;
        let slot = u64::from((id - 1) % PN_MEM_TILE_BLOCK_TILES);
        Some((block.memory, slot * PN_MEM_TILE))
    }

    /// Takes out the empty blocks whose last unbind has run, while another block of their type has room. `now`: the sparse
    /// timeline's value, read once and only when there is such a block; `free` gets the memory of each.
    pub fn trim(&mut self, now: impl FnOnce() -> u64, mut free: impl FnMut(u64)) {
        let mut now = Some(now);
        let mut value = 0;
        for i in 0..self.blocks.len() {
            let Some(block) = self.blocks[i].as_ref().filter(|b| b.used == 0) else {
                continue;
            };
            let mut others = self.blocks.iter().enumerate().filter(|(j, _)| *j != i);
            if !others.any(|(_, b)| b.as_ref().is_some_and(|b| b.has_room(block.kind))) {
                continue;
            }
            if let Some(read) = now.take() {
                value = read();
            }
            if block.free_at <= value {
                free(block.memory);
                self.blocks[i] = None;
            }
        }
    }

    /// How many blocks there are, and the slots taken in them.
    pub fn count(&self) -> (u32, u64) {
        let blocks = self.blocks.iter().flatten();
        blocks.fold((0, 0), |(n, used), b| (n + 1, used + u64::from(b.used)))
    }
}

/// Where the tiles of an image's levels lie in its list of slots, layer after layer.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTileLevels {
    /// The image and a tile, in texels.
    pub width: u32,
    pub height: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub layers: u32,
    /// The levels made of tiles: the later ones lie in the mip tail.
    pub levels: u32,
    /// By level: its first tile in a layer's run, and its tiles across and down.
    pub first: [u32; PN_MEM_TILE_LEVELS],
    pub across: [u32; PN_MEM_TILE_LEVELS],
    pub down: [u32; PN_MEM_TILE_LEVELS],
    /// The tiles of a layer.
    pub layer_tiles: u32,
}

/// The texels of a level that a tile holds.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTileRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl PnTileLevels {
    /// `None` for more levels than there is room for, or a tile without a size.
    pub fn new(size: [u32; 2], tile: [u32; 2], layers: u32, levels: u32) -> Option<Self> {
        if levels as usize > PN_MEM_TILE_LEVELS || tile.contains(&0) {
            return None;
        }
        let mut l = Self {
            width: size[0],
            height: size[1],
            tile_width: tile[0],
            tile_height: tile[1],
            layers,
            levels,
            ..Default::default()
        };
        for level in 0..levels as usize {
            let [w, h] = l.size(level as u32);
            l.first[level] = l.layer_tiles;
            l.across[level] = w.div_ceil(tile[0]);
            l.down[level] = h.div_ceil(tile[1]);
            l.layer_tiles += l.across[level] * l.down[level];
        }
        Some(l)
    }

    fn size(&self, level: u32) -> [u32; 2] {
        [self.width, self.height].map(|n| (n >> level).max(1))
    }

    /// The tile (`x`, `y`) of a level and layer in the image's list, `None` outside it.
    pub fn index(&self, level: u32, layer: u32, x: u32, y: u32) -> Option<usize> {
        let l = level as usize;
        if level >= self.levels || layer >= self.layers {
            return None;
        }
        if x >= self.across[l] || y >= self.down[l] {
            return None;
        }
        let in_layer = self.first[l] as usize + y as usize * self.across[l] as usize + x as usize;
        Some(layer as usize * self.layer_tiles as usize + in_layer)
    }

    /// What the tile (`x`, `y`) of a level holds: one at the level's edge ends there.
    pub fn rect(&self, level: u32, x: u32, y: u32) -> PnTileRect {
        let [w, h] = self.size(level);
        let (x, y) = (x * self.tile_width, y * self.tile_height);
        PnTileRect {
            x,
            y,
            width: self.tile_width.min(w.saturating_sub(x)),
            height: self.tile_height.min(h.saturating_sub(y)),
        }
    }
}

static BLOCKS: Mutex<TileBlocks> = Mutex::new(TileBlocks::new());

fn blocks() -> MutexGuard<'static, TileBlocks> {
    BLOCKS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Takes a free 64 KiB slot of memory type `kind`: its ID, 0 when the caller has to add a block first.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_tile_take(kind: u32) -> u32 {
    blocks().take(kind)
}

/// Adds a block of `PN_MEM_TILE_BLOCK_TILES` tiles, the device memory `memory` of type `kind`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_tile_add(kind: u32, memory: u64) {
    blocks().add(kind, memory);
}

/// Gives slot `id` back; `at`: the value of the sparse timeline after which nothing is bound to it. `false`: it was not taken.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_tile_give(id: u32, at: u64) -> bool {
    blocks().give(id, at)
}

/// The device memory of slot `id`, and where it starts there into `offset`. 0 for a slot that is none.
///
/// # Safety
/// `offset` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_tile_memory(id: u32, offset: *mut u64) -> u64 {
    let (memory, at) = blocks().memory(id).unwrap_or_default();
    // SAFETY: the caller's contract.
    unsafe { offset.write(at) };
    memory
}

/// Hands `free` the memory of each empty block whose last unbind has run, while another block of its type has room. `now` gives
/// the sparse timeline's value, and is asked once and only when there is such a block.
///
/// # Safety
/// Neither may call back into the tiles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_tile_trim(
    now: unsafe extern "C" fn() -> u64,
    free: unsafe extern "C" fn(memory: u64),
) {
    // SAFETY: the caller's contract.
    blocks().trim(|| unsafe { now() }, |memory| unsafe { free(memory) });
}

/// The slots taken, and how many blocks there are into `count`.
///
/// # Safety
/// `count` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_tile_used(count: *mut u32) -> u64 {
    let (n, used) = blocks().count();
    // SAFETY: the caller's contract.
    unsafe { count.write(n) };
    used
}

/// Lays out the tiles of an image into `out`: `levels` of them, `width` x `height` texels at level 0, in tiles of `tile_width` x
/// `tile_height`. `false`: more than `PN_MEM_TILE_LEVELS`.
///
/// # Safety
/// `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_tile_levels(
    out: *mut PnTileLevels,
    width: u32,
    height: u32,
    tile_width: u32,
    tile_height: u32,
    layers: u32,
    levels: u32,
) -> bool {
    let l = PnTileLevels::new([width, height], [tile_width, tile_height], layers, levels);
    // SAFETY: the caller's contract.
    l.is_some_and(|l| unsafe {
        out.write(l);
        true
    })
}

/// The tile (`x`, `y`) of a level and layer in the image's list of slots, -1 outside the image.
///
/// # Safety
/// `l` must point to an image's levels.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_tile_index(
    l: *const PnTileLevels,
    level: u32,
    layer: u32,
    x: u32,
    y: u32,
) -> i64 {
    // SAFETY: the caller's contract.
    unsafe { &*l }
        .index(level, layer, x, y)
        .map_or(-1, |i| i as i64)
}

/// The texels of a level that its tile (`x`, `y`) holds.
///
/// # Safety
/// `l` must point to an image's levels.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_tile_rect(
    l: *const PnTileLevels,
    level: u32,
    x: u32,
    y: u32,
) -> PnTileRect {
    // SAFETY: the caller's contract.
    unsafe { &*l }.rect(level, x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: u32 = PN_MEM_TILE_BLOCK_TILES;

    fn full(kind: u32, memory: u64) -> TileBlocks {
        let mut t = TileBlocks::new();
        t.add(kind, memory);
        assert!((1..=ALL).all(|id| t.take(kind) == id));
        t
    }

    #[test]
    fn a_slot_is_one_tile_of_a_block_of_its_type() {
        let mut t = full(3, 0xa);
        assert_eq!(t.take(3), 0, "the block is full");
        t.add(3, 0xb);
        assert_eq!(t.take(4), 0, "another memory type");
        let id = t.take(3);
        assert_eq!(id, ALL + 1);
        assert_eq!(t.memory(id), Some((0xb, 0)));
        assert_eq!(t.memory(ALL), Some((0xa, 1023 * PN_MEM_TILE)));
        assert_eq!(t.count(), (2, u64::from(ALL) + 1));
    }

    #[test]
    fn a_slot_given_back_is_the_next_one_taken_and_not_given_twice() {
        let mut t = full(0, 0xa);
        assert!(t.give(70, 5));
        assert!(!t.give(70, 5));
        assert!(!t.give(0, 5) && !t.give(ALL + 1, 5));
        assert_eq!((t.take(0), t.take(0)), (70, 0));
    }

    #[test]
    fn an_empty_block_goes_once_its_unbinds_ran_and_another_has_room() {
        let mut t = full(0, 0xa);
        t.add(0, 0xb);
        let id = t.take(0);
        assert!(t.give(id, 7));
        // the other one is full: this block is the room there is
        t.trim(|| panic!("not asked"), |_| panic!("not freed"));
        assert!(t.give(1, 3));
        t.trim(|| 6, |_| panic!("its unbind has not run"));
        let mut gone = Vec::new();
        t.trim(|| 7, |memory| gone.push(memory));
        assert_eq!(gone, [0xb]);
        assert_eq!(t.memory(id), None);
        // the next block takes its number
        t.add(1, 0xc);
        assert_eq!(t.take(1), ALL + 1);
    }

    #[test]
    fn of_two_empty_blocks_one_stays() {
        let mut t = TileBlocks::new();
        t.add(0, 0xa);
        t.add(0, 0xb);
        let mut gone = Vec::new();
        t.trim(|| 0, |memory| gone.push(memory));
        assert_eq!((gone, t.count()), (vec![0xa], (1, 0)));
    }

    #[test]
    fn mario_kart_worlds_arrays_lie_level_after_level() {
        // 8192x8192 ASTC 8x8 (16 bytes a block, so 64x64 blocks a tile), 68 layers
        let l = PnTileLevels::new([8192, 8192], [512, 512], 68, 5).unwrap();
        assert_eq!(l.across[..5], [16, 8, 4, 2, 1]);
        assert_eq!(l.first[..5], [0, 256, 320, 336, 340]);
        assert_eq!(l.layer_tiles, 341);
        assert_eq!(l.index(1, 2, 3, 4), Some(2 * 341 + 256 + 4 * 8 + 3));
        assert_eq!(l.index(1, 68, 0, 0), None);
        assert_eq!(l.index(1, 0, 8, 0), None);
        assert_eq!(l.index(1, 0, 0, 8), None);
        assert_eq!(l.index(5, 0, 0, 0), None);
    }

    #[test]
    fn a_tile_at_the_edge_ends_with_its_level() {
        let l = PnTileLevels::new([1000, 300], [256, 256], 1, 2).unwrap();
        assert_eq!((l.across[0], l.down[0]), (4, 2));
        let rect = |level, x, y| {
            let r = l.rect(level, x, y);
            [r.x, r.y, r.width, r.height]
        };
        assert_eq!(rect(0, 0, 0), [0, 0, 256, 256]);
        assert_eq!(rect(0, 3, 1), [768, 256, 232, 44]);
        assert_eq!(rect(1, 1, 0), [256, 0, 244, 150]);
    }

    #[test]
    fn more_levels_than_there_is_room_for_are_refused() {
        assert!(PnTileLevels::new([1, 1], [64, 64], 1, 16).is_some());
        assert!(PnTileLevels::new([1, 1], [64, 64], 1, 17).is_none());
    }
}
