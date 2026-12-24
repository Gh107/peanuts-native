// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The hash layers an NCA carries for each of its sections: where they lie, which blocks of them are in use, and each block against its SHA-256. The
//! caller (engine/peanuts/import/nx_verify.c) allocates, reads the section and words the errors.
//!
//! The formats, from switchbrew's NCA page, with LibHac's IntegrityVerificationStorage and hactool's nca_section_check_hash_table for the padding rules:
//! - The NCA header holds the SHA-256 of each fs header (0x280 + 0x20 * section), over its decrypted 0x200 bytes.
//! - A RomFS section (hash type 3, HierarchicalIntegrity) has the IVFC header at fs header + 8: "IVFC", its version, the master hash's size (0x20), the
//!   level count (7), six level records of 0x18 from + 0x10 (logical offset, size, log2 of the block size), the master hash at + 0xC0. Each level is cut
//!   into blocks of its own block size, and each block's SHA-256 is in the level before it (the first level's in the master hash); a short last block is
//!   hashed zero-padded to the block size. The sixth level is the data.
//! - A PFS0 section (hash type 2, HierarchicalSha256) has at fs header + 8 the master hash (the SHA-256 of the hash table), the block size (u32 @ + 0x20),
//!   the layer count (2, @ + 0x24), the hash table's offset and size (@ + 0x28) and the PFS0's (@ + 0x38). Each PFS0 block's SHA-256 is in the hash table;
//!   a short last block is hashed as it is.
//!
//! The hashes cover the section's raw bytes: decrypted, a BKTR section's patched image, a compressed data level as it is stored (Echoes of Wisdom's
//! RomFS: its first data blocks match level 5 as stored, not decompressed).
//!
//! The files are untrusted and their sizes are 64-bit: sums wrap as they did in C. Only `core`, and no panic (importer.rs).
use crate::nx_sha256::{Sha256, nx_sha256_final, nx_sha256_init, nx_sha256_update};
use core::ffi::{CStr, c_char, c_int};
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

type Hash = [u8; 32];

// The answers; nx_verify.c holds the same list
const OK: c_int = 0;
/// No hash layers, or a layout this reader does not know: not checked
const UNKNOWN: c_int = 1;
const BAD_HEADER: c_int = 2;
const NO_BASE: c_int = 3;
/// A level (`Layers::bad`) lies outside the section
const OUTSIDE: c_int = 4;
/// A hash level (`Layers::bad`) too big to hold in memory
const HUGE: c_int = 5;
const TABLE_OUTSIDE: c_int = 6;
const MISMATCH: c_int = 7;
/// A block the caller must read whole first
const PART: c_int = 8;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Level {
    off: u64,
    size: u64,
    /// Its blocks that are checked: all of the data's; of a hash level those that hold hashes the next level uses
    blocks: u64,
    block: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Layers {
    master: Hash,
    hash: [Level; 5],
    data: Level,
    /// How many of `hash` there are: 5 (IVFC), 1 (HierarchicalSha256: the table, one block)
    levels: c_int,
    /// A short last block is hashed zero-padded to the block size (IVFC), else as it is
    pad: c_int,
    /// The level OUTSIDE and HUGE name, from 0
    bad: c_int,
}

/// A block of the data level, in the section
#[repr(C)]
pub struct Block {
    off: u64,
    len: usize,
}

/// # Safety
/// `at + 4` bytes readable at `p`.
unsafe fn u32le(p: *const u8, at: usize) -> u32 {
    u32::from_le_bytes(unsafe { p.add(at).cast::<[u8; 4]>().read() })
}

/// # Safety
/// `at + 8` bytes readable at `p`.
unsafe fn u64le(p: *const u8, at: usize) -> u64 {
    u64::from_le_bytes(unsafe { p.add(at).cast::<[u8; 8]>().read() })
}

fn blocks_of(size: u64, block: u32) -> u64 {
    let block = u64::from(block);
    let up = size.wrapping_add(block).wrapping_sub(1);
    up.checked_div(block).unwrap_or(0)
}

/// SHA-256 of the `n` bytes at `p` followed by `len - n` zeros
/// # Safety
/// `p` readable for `n` bytes.
unsafe fn block_hash(p: *const u8, n: usize, len: usize) -> Hash {
    static ZEROS: [u8; 4096] = [0; 4096];
    let mut h = MaybeUninit::<Sha256>::uninit();
    let mut out = [0; 32];
    // SAFETY: init writes the whole state; every piece of zeros fits ZEROS
    unsafe {
        nx_sha256_init(h.as_mut_ptr());
        nx_sha256_update(h.as_mut_ptr(), p, n);
        let mut z = len.saturating_sub(n);
        while z > 0 {
            let k = z.min(ZEROS.len());
            nx_sha256_update(h.as_mut_ptr(), ZEROS.as_ptr(), k);
            z -= k;
        }
        nx_sha256_final(h.as_mut_ptr(), &mut out);
    }
    out
}

/// Where section `sec`'s hash layers lie, from the NCA header: first its fs header against its own hash, as it is the anchor of everything below it (the
/// master hash, offsets and sizes). `size` is the section as the hashes see it (a patch's image), null for a patch that has no base yet.
/// `sparse`: a sparse base holds only the ranges its update reads, and its update's check covers them.
/// # Safety
/// `hdr` is an NCA's 0xC00 header bytes, `sec` 0 to 3, `size` null or readable, `l` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_verify_layers(
    hdr: *const u8,
    sec: c_int,
    hash_type: c_int,
    sparse: c_int,
    size: *const u64,
    l: *mut Layers,
) -> c_int {
    // SAFETY: the fs header is 0x200 bytes inside hdr, and every field read is inside it (the last: the IVFC master hash at 8 + 0xC0)
    unsafe {
        let l = &mut *l;
        *l = Layers::default();
        let fh = hdr.add(0x400 + 0x200 * sec as usize);
        if block_hash(fh, 0x200, 0x200)
            != hdr.add(0x280 + 0x20 * sec as usize).cast::<Hash>().read()
        {
            return BAD_HEADER;
        }
        if sparse != 0 || (hash_type != 2 && hash_type != 3) {
            return UNKNOWN;
        }
        if size.is_null() {
            return NO_BASE;
        }
        if hash_type == 3 {
            ivfc(fh.add(8), *size, l)
        } else {
            sha256_table(fh.add(8), *size, l)
        }
    }
}

/// # Safety
/// `p`: the 0xE0 bytes of an IVFC header.
unsafe fn ivfc(p: *const u8, size: u64, l: &mut Layers) -> c_int {
    // SAFETY: the caller's header
    unsafe {
        if p.cast::<[u8; 4]>().read() != *b"IVFC" || u32le(p, 8) != 0x20 || u32le(p, 0xC) != 7 {
            return UNKNOWN;
        }
        for (i, v) in l.hash.iter_mut().chain([&mut l.data]).enumerate() {
            let r = p.add(0x10 + 0x18 * i);
            let order = u32le(r, 16);
            if !(4..=24).contains(&order) {
                return UNKNOWN; // a block size no NCA has
            }
            (v.off, v.size, v.block) = (u64le(r, 0), u64le(r, 8), 1 << order);
            l.bad = i as c_int;
            if v.off > size || v.size > size - v.off {
                return OUTSIDE;
            }
            if i < 5 && v.size > 256 << 20 {
                return HUGE;
            }
        }
        l.master = p.add(0xC0).cast::<Hash>().read();
    }
    // A hash level can be longer than the level below it needs: a compressed section's levels are sized for its decompressed data, while they hold the
    // hashes of the stored data, which is shorter (Echoes of Wisdom's RomFS: level 5 has 958 blocks, the stored data needs the hashes in its first 686;
    // the other 272 are zeros, and level 4 holds zeros for them, not their hashes). The console's integrity storage checks a block only when a read needs
    // it, so nothing ever reads those; here too only the blocks that hold hashes the next level uses are checked.
    // The slack can run more than one level deep (Hollow Knight: Silksong's base RomFS: the data's 147,164 blocks need 288 of level 5's 794, so level 5's
    // hashes fill 1 of level 4's 2 blocks, and the second is zeros with a zero hash in level 3): what a level must hold is worked out from the data up.
    l.data.blocks = blocks_of(l.data.size, l.data.block);
    let mut below = l.data.blocks;
    for v in l.hash.iter_mut().rev() {
        v.blocks = blocks_of(below.wrapping_mul(32).min(v.size), v.block);
        below = v.blocks;
    }
    (l.levels, l.pad) = (5, 1);
    OK
}

/// # Safety
/// `p`: the 0x48 bytes of a HierarchicalSha256 header.
unsafe fn sha256_table(p: *const u8, size: u64, l: &mut Layers) -> c_int {
    // SAFETY: the caller's header
    unsafe {
        let block = u32le(p, 0x20);
        if u32le(p, 0x24) != 2 || block == 0 || block > 16 << 20 {
            return UNKNOWN;
        }
        let (toff, tsize) = (u64le(p, 0x28), u64le(p, 0x30));
        let (off, dsize) = (u64le(p, 0x38), u64le(p, 0x40));
        if toff > size
            || tsize > size - toff
            || off > size
            || dsize > size - off
            || tsize > 64 << 20
        {
            return TABLE_OUTSIDE;
        }
        l.master = p.cast::<Hash>().read();
        l.hash[0] = Level {
            off: toff,
            size: tsize,
            blocks: 1,
            block: tsize as u32,
        };
        l.data = Level {
            off,
            size: dsize,
            blocks: blocks_of(dsize, block),
            block,
        };
    }
    l.levels = 1;
    OK
}

/// The blocks in use of a hash level (its bytes at `data`) against their hashes at `above`: OK or MISMATCH
/// # Safety
/// `v` a hash level from an nx_verify_layers that answered OK; `data` its size, `above` a hash for each of its blocks in use.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_verify_level(
    v: *const Level,
    data: *const u8,
    above: *const Hash,
) -> c_int {
    // SAFETY: the caller's; a block in use starts inside its level, as blocks_of gave their number
    unsafe {
        let v = &*v;
        for b in 0..v.blocks {
            let at = b * u64::from(v.block);
            let n = (v.size - at).min(v.block.into()) as usize;
            // a short last block is IVFC's, zero-padded: a table is one whole block
            if block_hash(data.add(at as usize), n, v.block as usize)
                != above.add(b as usize).read()
            {
                return MISMATCH;
            }
        }
    }
    OK
}

/// The blocks of the data level that the section's bytes [off, off + len) at `buf` touch, each checked once. OK; MISMATCH with the block in `at`; or
/// PART: `buf` holds block `at` only in part. The caller then reads that block whole, checks it with a call of its own, and calls again for the rest.
/// Any thread, also at once: `done` is a bit per block, set once the block matched. Two threads that meet at one block both hash it.
/// # Safety
/// `l` from an nx_verify_layers that answered OK, `hash` the last hash level with a hash for each block of the data, `done` the data's
/// blocks in bits, `buf` `len` bytes, `at` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_verify_read(
    l: *const Layers,
    hash: *const Hash,
    done: *const AtomicU64,
    off: u64,
    buf: *const u8,
    len: usize,
    at: *mut Block,
) -> c_int {
    // SAFETY: the caller's; `hash` and `done` are read for a block below d.blocks, `buf` for a block it holds whole
    unsafe {
        let (d, pad) = (&(*l).data, (*l).pad != 0);
        let (end, data_end) = (off.wrapping_add(len as u64), d.off + d.size);
        if len == 0 || d.size == 0 || d.block == 0 || end <= d.off || off >= data_end {
            return OK;
        }
        let block = u64::from(d.block);
        let first = (off.max(d.off) - d.off) / block;
        let last = (end.min(data_end) - 1 - d.off) / block;
        for b in first..=last {
            let start = d.off + b * block;
            let n = (data_end - start).min(block);
            at.write(Block {
                off: start,
                len: n as usize,
            });
            if b >= d.blocks {
                return MISMATCH; // no hash: only a size so near 2^64 that blocks_of wrapped (the C read past its hashes here)
            }
            let (word, bit) = (&*done.add((b >> 6) as usize), 1 << (b & 63));
            if word.load(Relaxed) & bit != 0 {
                continue;
            }
            if start < off || start + n > end {
                return PART;
            }
            let p = buf.add((start - off) as usize);
            let whole = if pad { block } else { n } as usize;
            if block_hash(p, n as usize, whole) != hash.add(b as usize).read() {
                return MISMATCH;
            }
            word.fetch_or(bit, Relaxed);
        }
    }
    OK
}

/// Whether an error says which file is damaged already: a patch's base (its own check), or a compressed file whose block does not decompress. That file
/// is the one to replace, so nx_verify.c passes the error on as it is.
/// # Safety
/// `err` a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_names_its_file(err: *const c_char) -> bool {
    // SAFETY: the caller's string
    let err = unsafe { CStr::from_ptr(err) }.to_bytes();
    [&b" is damaged: "[..], b"the file is damaged"]
        .iter()
        .any(|say| err.windows(say.len()).any(|w| w == *say))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_that_names_its_file_is_passed_on() {
        // SAFETY: C strings
        let named = |e: &CStr| unsafe { nx_names_its_file(e.as_ptr()) };
        assert!(named(c"base.nsp: the base game is damaged: the bytes at 0x10 of its RomFS do not match their checksum"));
        assert!(named(c"base.nsz: 00.ncz: block 3 does not decompress (Data corruption detected): the file is damaged"));
        assert!(!named(c"read past the end of the file"));
        assert!(!named(c""));
    }

    fn put(h: &mut [u8], at: usize, v: &[u8]) {
        h[at..at + v.len()].copy_from_slice(v);
    }

    fn sha(b: &[u8], len: usize) -> Hash {
        // SAFETY: the slice's own bytes
        unsafe { block_hash(b.as_ptr(), b.len(), len) }
    }

    /// Section 1's layers from an fs header `fh`
    fn layers(fh: &[u8; 0x200], hash_type: c_int, size: u64) -> (c_int, Layers) {
        let mut hdr = vec![0; 0xC00];
        put(&mut hdr, 0x600, fh);
        put(&mut hdr, 0x2A0, &sha(fh, 0x200));
        let mut l = Layers::default();
        // SAFETY: a whole NCA header
        let r = unsafe { nx_verify_layers(hdr.as_ptr(), 1, hash_type, 0, &size, &mut l) };
        (r, l)
    }

    /// A HierarchicalSha256 header: the table at 0, the data at 0x100
    fn table_header(block: u32, table: &[u8], size: u64) -> [u8; 0x200] {
        let mut fh = [0; 0x200];
        put(&mut fh, 8, &sha(table, table.len()));
        put(&mut fh, 0x28, &block.to_le_bytes());
        fh[0x2C] = 2;
        put(&mut fh, 0x38, &(table.len() as u64).to_le_bytes());
        put(&mut fh, 0x40, &0x100u64.to_le_bytes());
        put(&mut fh, 0x48, &size.to_le_bytes());
        fh
    }

    struct Read<'a> {
        l: Layers,
        table: &'a [u8],
        done: AtomicU64,
    }

    impl Read<'_> {
        fn read(&self, off: u64, buf: &[u8]) -> (c_int, u64, usize) {
            let mut at = Block { off: 0, len: 0 };
            // SAFETY: a table of whole hashes, at most 64 blocks, the slice's own bytes
            let r = unsafe {
                let hash = self.table.as_ptr().cast();
                nx_verify_read(
                    &self.l,
                    hash,
                    &self.done,
                    off,
                    buf.as_ptr(),
                    buf.len(),
                    &mut at,
                )
            };
            (r, at.off, at.len)
        }
    }

    #[test]
    fn a_read_checks_whole_blocks_and_asks_for_the_others() {
        let data: Vec<u8> = (0..250u8).collect(); // blocks of 100, the last 50 bytes, hashed as they are
        let table: Vec<u8> = data.chunks(100).flat_map(|b| sha(b, b.len())).collect();
        let (r, l) = layers(&table_header(100, &table, 250), 2, 0x1000);
        assert_eq!((r, l.levels, l.data.blocks), (OK, 1, 3));
        let level = |t: &[u8]| {
            // SAFETY: a table of the level's size, and its one hash
            unsafe { nx_verify_level(&l.hash[0], t.as_ptr(), &l.master) }
        };
        assert_eq!(level(&table), OK);
        let mut bad = table.clone();
        bad[95] ^= 1;
        assert_eq!(level(&bad), MISMATCH);
        let done = AtomicU64::new(0);
        let v = Read {
            l,
            table: &table,
            done,
        };
        assert_eq!(v.read(0x100 + 50, &data[50..]), (PART, 0x100, 100));
        assert_eq!(v.read(0x100, &data[..100]).0, OK);
        assert_eq!(v.done.load(Relaxed), 0b001);
        let mut bad = data.clone();
        bad[220] ^= 1;
        assert_eq!(v.read(0x100 + 50, &bad[50..]), (MISMATCH, 0x100 + 200, 50));
        assert_eq!(v.done.load(Relaxed), 0b011);
        assert_eq!(v.read(0x100 + 50, &data[50..]).0, OK);
        assert_eq!(v.done.load(Relaxed), 0b111);
        // before the data, after it, and no bytes
        for (off, n) in [(0, 0x100), (0x100 + 250, 9), (0x100, 0)] {
            assert_eq!(v.read(off, &vec![0; n]).0, OK);
        }
    }

    #[test]
    fn slack_in_the_hash_levels_is_not_in_use() {
        // Hollow Knight: Silksong's shape: 147,164 blocks of data in levels sized for more
        let size = [0x40, 0x40, 0x40, 0x8000, 794 * 0x4000, 147_164 * 0x4000];
        let mut fh = [0; 0x200];
        put(&mut fh, 8, b"IVFC");
        (fh[0x10], fh[0x14]) = (0x20, 7);
        for (i, size) in size.iter().enumerate() {
            put(&mut fh, 0x18 + 0x18 * i + 8, &u64::to_le_bytes(*size));
            fh[0x18 + 0x18 * i + 16] = 14;
        }
        let (r, l) = layers(&fh, 3, 1 << 40);
        assert_eq!((r, l.levels, l.pad), (OK, 5, 1));
        assert_eq!(l.hash.map(|v| v.blocks), [1, 1, 1, 1, 288]);
        assert_eq!(l.data.blocks, 147_164);
        let (r, l) = layers(&fh, 3, 1 << 20);
        assert_eq!((r, l.bad), (OUTSIDE, 4));
        put(&mut fh, 0x18 + 8, &(1u64 << 30).to_le_bytes());
        assert_eq!(layers(&fh, 3, 1 << 40).0, HUGE);
        fh[0x18 + 16] = 25;
        assert_eq!(layers(&fh, 3, 1 << 40).0, UNKNOWN);
    }

    #[test]
    fn a_size_near_the_end_of_64_bits_has_no_hashes() {
        let (r, l) = layers(&table_header(0x200, &[], u64::MAX - 0x100), 2, u64::MAX);
        assert_eq!((r, l.data.blocks), (OK, 0)); // the sum wrapped, as in C
        let v = Read {
            l,
            table: &[],
            done: AtomicU64::new(0),
        };
        assert_eq!(v.read(0x100, &[0; 0x200]), (MISMATCH, 0x100, 0x200));
    }
}
