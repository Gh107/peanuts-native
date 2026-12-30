// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/gfx/vk_android/vka_capture.c.
//! The guest memory a frame uses: the pools, and what a record names outside them. Each region goes into the file once; from
//! then on a hash per 4 KiB says what changed before each submission.

use super::{Capture, Plain, plain};

const BLOCK: u64 = 4096;
/// The longest memory outside the pools that becomes a region of its own.
const OUTSIDE: u64 = 1 << 20;
/// Pools that may come between counting them and listing them.
const MORE_POOLS: usize = 64;

/// [`Region::kind`]: a memory pool's storage.
pub(super) const POOL: u32 = 0;
/// Memory a record names outside the pools (deferred handles, event words).
const NAMED: u32 = 1;

struct Region {
    lo: u64,
    size: u64,
    kind: u32,
    id: u32,
    /// A hash per block as the file has them; none before the region is written.
    hashes: Vec<u64>,
}

impl Region {
    fn end(&self) -> u64 {
        self.lo + self.size
    }

    /// Where its blocks start and how long they are.
    fn blocks(&self) -> impl Iterator<Item = (u64, usize)> + use<> {
        let (lo, size) = (self.lo, self.size);
        let at = (0..size.div_ceil(BLOCK)).map(|b| b * BLOCK);
        at.map(move |o| (lo + o, BLOCK.min(size - o) as usize))
    }
}

/// The regions by address.
#[derive(Default)]
pub(super) struct Memory(Vec<Region>);

impl Memory {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Which of two regions it finds that both have the address (a new pool around memory named before) is as it was in C.
    fn find(&self, addr: u64) -> Option<&Region> {
        let mut rest = &self.0[..];
        while !rest.is_empty() {
            let middle = (rest.len() - 1) / 2;
            let r = &rest[middle];
            if addr < r.lo {
                rest = &rest[..middle];
            } else if addr >= r.end() {
                rest = &rest[middle + 1..];
            } else {
                return Some(r);
            }
        }
        None
    }

    /// Whether a memory pool holds all of `[addr, addr + n)`.
    pub fn in_pool(&self, addr: u64, n: u64) -> bool {
        self.find(addr)
            .is_some_and(|r| r.kind == POOL && addr + n <= r.end())
    }

    fn add(&mut self, lo: u64, size: u64, kind: u32) {
        let (at, id) = (self.0.partition_point(|r| r.lo < lo), self.0.len() as u32);
        let hashes = Vec::new();
        let region = Region {
            lo,
            size,
            kind,
            id,
            hashes,
        };
        self.0.insert(at, region);
    }
}

/// The file's `CAP_ADDR`.
fn encoded(region: u32, offset: u64) -> u64 {
    0xCA << 56 | u64::from(region) << 36 | offset
}

/// Of a block of 4 KiB, or what is left of a region.
pub(in crate::diag) fn hash(p: &[u8]) -> u64 {
    let mut h = 0x9E37_79B9_7F4A_7C15 ^ p.len() as u64;
    let words = p.chunks_exact(8);
    let rest = words.remainder();
    for w in words {
        let v = u64::from_ne_bytes(w.try_into().unwrap_or_default());
        h = (h ^ v).wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^= h >> 32;
    }
    rest.iter()
        .fold(h, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3))
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::diag) struct RegionHead {
    pub index: u32,
    pub kind: u32,
    pub old_lo: u64,
    pub size: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::diag) struct ChangeHead {
    pub region: u32,
    pub pad: u32,
    pub offset: u64,
    pub len: u64,
}

// SAFETY: no gap between the fields.
unsafe impl Plain for RegionHead {}
// SAFETY: as above.
unsafe impl Plain for ChangeHead {}

impl Capture {
    /// Guest memory as the GPU would find it, in as few pieces as it lies in: the shadow pool has pages of its own.
    fn pieces(&self, addr: u64, len: u64, mut each: impl FnMut(*const u8, usize)) {
        let whole = |a: u64| std::ptr::with_exposed_provenance::<u8>(a as usize);
        // SAFETY: a plain query.
        if unsafe { (self.h.shadow_on)() } == 0 {
            each(whole(addr), len as usize);
            return;
        }
        let end = addr + len;
        let mut at = addr;
        while at < end {
            let n = (end - at).min(BLOCK - at % BLOCK) as usize;
            // SAFETY: a range inside one page.
            let page = unsafe { (self.h.page)(at as usize, n) };
            each(if page.is_null() { whole(at) } else { page }, n);
            at += n as u64;
        }
    }

    /// Reads guest memory; the regions are all readable.
    fn read_into(&self, addr: u64, out: &mut [u8]) {
        let mut at = 0;
        let to = out.as_mut_ptr();
        self.pieces(addr, out.len() as u64, |p, n| {
            // SAFETY: the pieces are as long as `out` together. The memory is the game's: it is copied before it is looked at.
            unsafe { std::ptr::copy_nonoverlapping(p, to.add(at), n) };
            at += n;
        });
    }

    fn block_hash(&self, (addr, len): (u64, usize)) -> u64 {
        let mut block = [0; BLOCK as usize];
        self.read_into(addr, &mut block[..len]);
        hash(&block[..len])
    }

    /// An address as the file has it. `len`: the bytes the record uses there, 0 when not known; `field`: where in the record it
    /// is, for the log.
    pub(super) fn address(&mut self, v: u64, len: u64, field: Option<u64>) -> u64 {
        if v == 0 {
            return 0;
        }
        if self.memory.find(v).is_none() && (1..=OUTSIDE).contains(&len) && self.readable(v, len) {
            let overlaps = |r: &&Region| r.lo < v + len && v < r.end();
            if let Some(r) = self.memory.0.iter().find(overlaps) {
                let line = format!(
                    "{v:#x} ({len} bytes) straddles region {:#x} ({} bytes): {}",
                    r.lo,
                    r.size,
                    self.objects.place(field)
                );
                self.fail("a record's memory straddles a region");
                self.red(&line);
                return v;
            }
            self.memory.add(v, len, NAMED);
        }
        if let Some(r) = self.memory.find(v) {
            return encoded(r.id, v - r.lo);
        }
        self.counts.outside += 1;
        if self.counts.outside <= 8 {
            let place = self.objects.place(field);
            self.red(&format!(
                "a record names {v:#x} ({len} bytes), outside every pool: kept as it is: {place}"
            ));
        }
        v
    }

    fn readable(&self, addr: u64, n: u64) -> bool {
        // SAFETY: a query.
        unsafe { (self.h.readable)(addr, n) != 0 }
    }

    /// The live memory pools: a region for each run of them that overlap, and their list.
    pub(super) fn write_pools(&mut self) {
        let ask = |lo: &mut [u64], size: &mut [u64]| {
            // SAFETY: two arrays of one length, not written when it is 0.
            let n = unsafe { (self.h.pools)(lo.as_mut_ptr(), size.as_mut_ptr(), lo.len() as i32) };
            n.max(0) as usize
        };
        let room = ask(&mut [], &mut []) + MORE_POOLS;
        let (mut lo, mut size) = (vec![0; room], vec![0; room]);
        let n = ask(&mut lo, &mut size).min(room);
        let pools = lo
            .into_iter()
            .zip(size)
            .take(n)
            .filter(|(_, size)| *size != 0);
        let mut pools: Vec<_> = pools.map(|(lo, size)| (lo, lo + size)).collect();
        pools.sort_by_key(|(lo, _)| *lo);
        let mut runs: Vec<(u64, u64)> = Vec::new();
        for (lo, end) in &pools {
            match runs.last_mut() {
                Some(run) if *lo < run.1 => run.1 = run.1.max(*end),
                _ => runs.push((*lo, *end)),
            }
        }
        for (lo, end) in runs {
            match self.memory.find(lo) {
                Some(r) if r.end() >= end => {}
                None if self.memory.find(end - 1).is_none() => self.memory.add(lo, end - lo, POOL),
                _ => self.fail("a pool grew over an existing region during the frame"),
            }
        }
        let list = pools
            .iter()
            .flat_map(|(lo, end)| [self.address(*lo, 0, None), end - lo]);
        let list: Vec<u64> = list.collect();
        self.put(b"PADD", plain(&list));
    }

    /// The regions the file does not have yet. The hashes are taken first: a write after them shows as a change at the next
    /// submission. The bytes go straight into the file, as a phone that runs the game has no room for a copy of a pool.
    pub(super) fn write_new_regions(&mut self) {
        for i in 0..self.memory.len() {
            let r = &self.memory.0[i];
            if !r.hashes.is_empty() {
                continue;
            }
            let hashes = r.blocks().map(|b| self.block_hash(b)).collect();
            let head = RegionHead {
                index: r.id,
                kind: r.kind,
                old_lo: r.lo,
                size: r.size,
            };
            let head = plain(std::slice::from_ref(&head));
            let tag = u32::from_le_bytes(*b"REGN");
            // SAFETY: the chunk's bytes, as many as it is said to have.
            unsafe {
                (self.h.begin)(tag, self.submit, head.len() as u64 + r.size);
                (self.h.bytes)(head.as_ptr().cast(), head.len());
            }
            self.pieces(r.lo, r.size, |p, n| {
                // SAFETY: memory of the region.
                unsafe { (self.h.bytes)(p.cast(), n) }
            });
            self.memory.0[i].hashes = hashes;
        }
    }

    /// The new regions, and what changed in the others since the last submission.
    pub(super) fn write_memory(&mut self) {
        self.write_new_regions();
        let mut out = Vec::new();
        for i in 0..self.memory.len() {
            let mut run: Option<(u64, u64)> = None;
            for (b, (addr, len)) in self.memory.0[i].blocks().enumerate() {
                let now = self.block_hash((addr, len));
                let had = &mut self.memory.0[i].hashes[b];
                if now != *had {
                    *had = now;
                    let end = addr + len as u64;
                    run = Some((run.map_or(addr, |(from, _)| from), end));
                } else if let Some(run) = run.take() {
                    self.add_change(i, run, &mut out);
                }
            }
            if let Some(run) = run {
                self.add_change(i, run, &mut out);
            }
        }
        self.put_some(b"PDIF", &out);
    }

    fn add_change(&self, region: usize, (from, to): (u64, u64), out: &mut Vec<u8>) {
        let r = &self.memory.0[region];
        let head = ChangeHead {
            region: r.id,
            pad: 0,
            offset: from - r.lo,
            len: to - from,
        };
        out.extend_from_slice(plain(&[head]));
        let at = out.len();
        out.resize(at + head.len as usize, 0);
        self.read_into(from, &mut out[at..]);
    }

    /// Every region's hashes as the frame left them, for the replayer to compare.
    pub(super) fn write_hashes(&self) {
        let mut out = Vec::new();
        for r in &self.memory.0 {
            out.extend_from_slice(plain(&[r.id, r.blocks().count() as u32]));
            for b in r.blocks() {
                out.extend_from_slice(&self.block_hash(b).to_ne_bytes());
            }
        }
        self.put(b"PHSH", &out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regions_are_found_by_address() {
        let mut m = Memory::default();
        for (lo, size, kind) in [
            (0x5000, 0x1000, POOL),
            (0x1000, 0x1800, POOL),
            (0x3000, 8, NAMED),
        ] {
            m.add(lo, size, kind);
        }
        let id = |a| m.find(a).map(|r| r.id);
        assert_eq!(
            [0x1000, 0x27ff, 0x3007, 0x5fff].map(id),
            [Some(1), Some(1), Some(2), Some(0)]
        );
        assert_eq!([0, 0xfff, 0x2800, 0x3008, 0x6000].map(id), [None; 5]);
        assert!(m.in_pool(0x1000, 0x1800) && !m.in_pool(0x1000, 0x1801) && !m.in_pool(0x3000, 8));
        let sizes: Vec<_> = m.0[0].blocks().collect();
        assert_eq!(sizes, [(0x1000, 0x1000), (0x2000, 0x800)]);
    }

    #[test]
    fn a_hash_depends_on_every_byte_and_the_length() {
        let bytes: Vec<u8> = (0..21).collect();
        let whole = hash(&bytes);
        for i in 0..bytes.len() {
            let mut other = bytes.clone();
            other[i] ^= 1;
            assert_ne!(hash(&other), whole, "byte {i}");
        }
        assert_ne!(hash(&[0; 8]), hash(&[0; 9]));
    }
}
