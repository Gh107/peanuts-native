// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Which part of a shared block of memory a small memory pool has. Where a pool's memory comes from the system one buffer at a
//! time (an AHardwareBuffer, Arm's driver), each takes about 2 ms however small it is: Super Mario Odyssey makes 112 pools of
//! 90 KB in one loading frame, 255 ms. So small pools are pieces of blocks (`rt-vk-backend` `memory/alias.rs`), and this is the
//! arithmetic: two pieces never share a page, and a block goes when its last piece has.

/// A block and what lies in it.
#[derive(Debug)]
struct Block {
    memory: u64,
    file: i32,
    kind: u32,
    len: u64,
    /// By where they start: `[at, end)` and the buffer that has it.
    pieces: Vec<(u64, u64, u64)>,
    /// Empty when [`SmallBlocks::age`] last looked.
    old: bool,
}

/// Where a piece lies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    pub memory: u64,
    pub file: i32,
    pub at: u64,
}

/// A block nobody has a piece of any more: its memory is to be freed and its file closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gone {
    pub memory: u64,
    pub file: i32,
}

#[derive(Debug, Default)]
pub struct SmallBlocks {
    blocks: Vec<Block>,
}

impl Block {
    /// The first place for `len` bytes that starts at a multiple of `align`.
    fn room(&self, len: u64, align: u64) -> Option<u64> {
        let mut at = 0u64;
        for &(start, end, _) in &self.pieces {
            if at.checked_add(len)? <= start {
                return Some(at);
            }
            at = end.checked_next_multiple_of(align)?;
        }
        (at.checked_add(len)? <= self.len).then_some(at)
    }
}

impl SmallBlocks {
    pub const fn new() -> Self {
        Self { blocks: Vec::new() }
    }

    /// A piece for `buffer`, which can lie in the memory types `kinds`. `align`, at least the page size: pieces start at its
    /// multiples and take whole ones, so that no two share a page. `None`: no block has room.
    pub fn take(&mut self, buffer: u64, len: u64, align: u64, kinds: u32) -> Option<Piece> {
        let len = len.max(1).checked_next_multiple_of(align)?;
        for block in &mut self.blocks {
            if kinds >> block.kind & 1 == 0 {
                continue;
            }
            if let Some(at) = block.room(len, align) {
                let i = block.pieces.partition_point(|piece| piece.0 < at);
                block.pieces.insert(i, (at, at + len, buffer));
                block.old = false;
                return Some(Piece {
                    memory: block.memory,
                    file: block.file,
                    at,
                });
            }
        }
        None
    }

    /// A new block of `len` bytes of memory type `kind`.
    pub fn add(&mut self, memory: u64, file: i32, len: u64, kind: u32) {
        self.blocks.push(Block {
            memory,
            file,
            kind,
            len,
            pieces: Vec::new(),
            old: false,
        });
    }

    fn find(&self, buffer: u64) -> Option<(usize, usize)> {
        self.blocks.iter().enumerate().find_map(|(b, block)| {
            let p = block.pieces.iter().position(|piece| piece.2 == buffer)?;
            Some((b, p))
        })
    }

    /// The buffer's piece is free again; `None`: it has none. Its block goes with the last one, but for one empty block if `keep`.
    pub fn give(&mut self, buffer: u64, keep: bool) -> Option<Option<Gone>> {
        let (b, p) = self.find(buffer)?;
        self.blocks[b].pieces.remove(p);
        let empty = self.blocks.iter().filter(|x| x.pieces.is_empty()).count();
        if !self.blocks[b].pieces.is_empty() || (keep && empty < 2) {
            return Some(None);
        }
        let gone = self.blocks.remove(b);
        Some(Some(Gone {
            memory: gone.memory,
            file: gone.file,
        }))
    }

    /// Takes away the blocks that are empty and were at the last call, or all empty ones.
    pub fn age(&mut self, all: bool) -> Vec<Gone> {
        let mut gone = Vec::new();
        self.blocks.retain_mut(|block| {
            let empty = block.pieces.is_empty();
            if empty && (all || block.old) {
                gone.push(Gone {
                    memory: block.memory,
                    file: block.file,
                });
                return false;
            }
            block.old = empty;
            true
        });
        gone
    }

    /// Blocks, pieces, and the bytes of both.
    pub fn stats(&self) -> (usize, usize, u64, u64) {
        let pieces = || self.blocks.iter().flat_map(|block| &block.pieces);
        (
            self.blocks.len(),
            pieces().count(),
            self.blocks.iter().map(|block| block.len).sum(),
            pieces().map(|piece| piece.1 - piece.0).sum(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: u64 = 4096;
    const BLOCK: u64 = 1 << 20;

    #[test]
    fn pieces_lie_end_to_end_and_a_hole_is_used_again() {
        let mut b = SmallBlocks::new();
        assert_eq!(b.take(1, 100, PAGE, 1), None);
        b.add(7, 70, BLOCK, 0);
        let at = |b: &mut SmallBlocks, buffer, len| b.take(buffer, len, PAGE, 1).unwrap().at;
        assert_eq!(at(&mut b, 1, 100), 0);
        assert_eq!(at(&mut b, 2, 2 * PAGE), PAGE);
        assert_eq!(at(&mut b, 3, 1), 3 * PAGE);
        assert_eq!(b.give(2, true), Some(None));
        assert_eq!(at(&mut b, 4, 3 * PAGE), 4 * PAGE);
        assert_eq!(at(&mut b, 5, PAGE + 1), PAGE);
        assert_eq!(b.stats(), (1, 4, BLOCK, 7 * PAGE));
        // Not in a memory type the buffer cannot lie in, and not where the block ends
        assert_eq!(b.take(6, 1, PAGE, 2), None);
        assert_eq!(b.take(6, BLOCK - 7 * PAGE + 1, PAGE, 1), None);
        assert_eq!(at(&mut b, 6, BLOCK - 7 * PAGE), 7 * PAGE);
        assert_eq!(b.take(8, u64::MAX, PAGE, 1), None);
    }

    #[test]
    fn a_block_goes_with_its_last_piece_and_an_empty_one_ages() {
        let mut b = SmallBlocks::new();
        for (memory, buffer) in [(7, 1), (8, 2)] {
            b.add(memory, memory as i32 * 10, PAGE, 0);
            assert_eq!(b.take(buffer, 1, PAGE, 1).unwrap().memory, memory);
        }
        // One empty block is kept, a second is not, and none for who keeps none
        assert_eq!(b.give(1, true), Some(None));
        assert_eq!(
            b.give(2, true),
            Some(Some(Gone {
                memory: 8,
                file: 80
            }))
        );
        assert_eq!(b.age(false), []);
        assert_eq!(b.take(3, 1, PAGE, 1).unwrap().memory, 7);
        assert_eq!(b.age(false), []);
        assert_eq!(
            b.give(3, false),
            Some(Some(Gone {
                memory: 7,
                file: 70
            }))
        );
        b.add(9, 90, PAGE, 0);
        assert_eq!(b.age(false), []);
        assert_eq!(
            b.age(false),
            [Gone {
                memory: 9,
                file: 90
            }]
        );
        b.add(9, 90, PAGE, 0);
        assert_eq!(b.age(true).len(), 1);
        assert_eq!(b.give(3, false), None);
        assert_eq!(b.stats(), (0, 0, 0, 0));
    }

    /// Pools come and go at random. Each writes its number into all of its pages, and finds nothing else there when it ends.
    #[test]
    fn nobody_has_a_page_of_a_neighbour() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut below = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) % n
        };
        for align in [PAGE, 4 * PAGE, 16 * PAGE] {
            let mut b = SmallBlocks::new();
            let mut memory: Vec<(u64, Vec<u64>)> = Vec::new();
            let mut pools: Vec<(u64, Piece, u64)> = Vec::new();
            let mut most = 0;
            for buffer in 1..20_000u64 {
                if below(2) == 0 || pools.len() > 60 {
                    if pools.is_empty() {
                        continue;
                    }
                    let (buffer, piece, pages) =
                        pools.swap_remove(below(pools.len() as u64) as usize);
                    let bytes = &memory.iter().find(|m| m.0 == piece.memory).unwrap().1;
                    let own = &bytes[(piece.at / PAGE) as usize..][..pages as usize];
                    assert!(own.iter().all(|&page| page == buffer));

                    if let Some(gone) = b.give(buffer, below(2) == 0).unwrap() {
                        assert!(pools.iter().all(|pool| pool.1.memory != gone.memory));
                        memory.retain(|m| m.0 != gone.memory);
                    }
                    continue;
                }
                let len = 1 + below(BLOCK / 8);
                let piece = b.take(buffer, len, align, 1).unwrap_or_else(|| {
                    b.add(buffer << 32, 0, BLOCK, 0);
                    memory.push((buffer << 32, vec![0; (BLOCK / PAGE) as usize]));
                    b.take(buffer, len, align, 1).unwrap()
                });
                assert_eq!(piece.at % align, 0);
                let pages = len.div_ceil(PAGE);
                let bytes = &mut memory.iter_mut().find(|m| m.0 == piece.memory).unwrap().1;
                bytes[(piece.at / PAGE) as usize..][..pages as usize].fill(buffer);
                pools.push((buffer, piece, pages));
                let (blocks, count, all, used) = b.stats();
                assert_eq!((blocks, count), (memory.len(), pools.len()));
                assert!(used <= all);
                most = most.max(blocks);
            }
            // 60 pools of 64 KiB on average are 4 blocks' worth
            assert!(most <= 12, "{most} blocks");
        }
    }
}
