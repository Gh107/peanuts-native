// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A section's bytes checked against the hash layers of its NCA while the importer reads them (nx_sec_verify, engine/peanuts/import/nx_internal.h): where
//! the layers lie, which blocks of them are in use, each block against its SHA-256, and the words of the errors. The importer only: the run-time reader
//! (the host's copy of nx_nca.c) never sets a check, and rt-host holds this file for its tests alone (lib.rs).
//! Without this check a damaged or cut dump became a .nup with garbled files, and the build stopped later with a raw error (GitHub issue #561).
//! The hashes cover the bytes as stored, so the check sits below the decompression, in nx_sec_read_raw: the hash levels once in nx_sec_verify, the data as
//! it is read. The cost on a phone is CPU only: the writer reads every byte anyway, and a read of a part of a block reads its rest (from the page cache, as
//! a rule).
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
//! The files are untrusted and their sizes are 64-bit: sums wrap as they did in C. Only `core` and the C library, and no panic (importer.rs), so also no
//! core::fmt: snprintf words the errors. Compared with the C before by tests/test_nca_verify_old_c.py.
use crate::nx_sha256::{Sha256, nx_sha256_final, nx_sha256_init, nx_sha256_update};
use core::ffi::{CStr, c_char, c_int, c_uint, c_ulonglong, c_void};
use core::mem::{MaybeUninit, offset_of};
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

type Hash = [u8; 32];

unsafe extern "C" {
    fn malloc(n: usize) -> *mut c_void;
    fn calloc(n: usize, size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn getenv(name: *const c_char) -> *const c_char;
    fn snprintf(out: *mut c_char, n: usize, fmt: *const c_char, ...) -> c_int;
    fn write(fd: c_int, p: *const c_void, n: usize) -> isize;
}
#[cfg(not(test))]
unsafe extern "C" {
    fn nx_err(fmt: *const c_char, ...);
    fn nximport_last_error() -> *const c_char;
    fn nx_sec_read_unchecked(
        n: *mut Nca,
        sec: c_int,
        off: u64,
        buf: *mut c_void,
        len: usize,
    ) -> c_int;
}
#[cfg(test)]
use tests::{nx_sec_read_unchecked, nximport_last_error};

/// nx_nca.c's nx_err with a C string literal as its format
#[cfg(not(test))]
macro_rules! err {
    ($fmt:literal $(, $a:expr)*) => { nx_err($fmt.as_ptr() $(, $a)*) };
}
#[cfg(test)]
macro_rules! err {
    ($fmt:literal $(, $a:expr)*) => {
        tests::LAST.with(|l| snprintf(l.get().cast(), 512, $fmt.as_ptr() $(, $a)*))
    };
}

/// "<what> is damaged: <why>" as the error (the app's card names the file from it: dev.peanuts.build.Compressed.failure). Always -1
macro_rules! damaged {
    ($what:expr, $fmt:literal $(, $a:expr)*) => {{
        let mut why = [0 as c_char; 384];
        snprintf(why.as_mut_ptr(), why.len(), $fmt.as_ptr() $(, $a)*);
        err!(c"%s is damaged: %s", $what, why.as_ptr());
        -1
    }};
}

// What this file reads of nx_internal.h's structs; the header checks the same offsets

type ReadFn = unsafe extern "C" fn(*mut Check, *mut Nca, c_int, u64, *const u8, usize) -> c_int;

/// NxCheck
#[repr(C)]
struct Check {
    read: Option<ReadFn>,
    free: Option<unsafe extern "C" fn(*mut Check)>,
    /// The checked blocks: from `at` on, `block` bytes each
    at: u64,
    block: u32,
}
const _: () = assert!(
    offset_of!(Check, free) == 8 && offset_of!(Check, at) == 16 && offset_of!(Check, block) == 24
);

/// The start of NxBktr
#[repr(C)]
struct Bktr {
    _tables: [u64; 4],
    total: u64,
}
const _: () = assert!(offset_of!(Bktr, total) == 32);

/// NxSection
#[repr(C)]
struct Section {
    present: c_int,
    fs_type: c_int,
    hash_type: c_int,
    crypt_type: c_int,
    _off: u64,
    size: u64,
    _ctr_data_off: [u64; 3],
    bktr: *const Bktr,
    _base_comp: [u64; 3],
    sparse: *const c_void,
    check: *mut Check,
}
const _: () = assert!(
    offset_of!(Section, crypt_type) == 12
        && offset_of!(Section, size) == 24
        && offset_of!(Section, bktr) == 56
        && offset_of!(Section, sparse) == 88
        && offset_of!(Section, check) == 96
        && size_of::<Section>() == 104
);

/// NxNca up to its sections
#[repr(C)]
pub struct Nca {
    _file: [u64; 3],
    id: [c_char; 0x41],
    hdr: [u8; 0xC00],
    _title_and_keys: [u8; 559],
    sec: [Section; 4],
}
const _: () = assert!(
    offset_of!(Nca, id) == 24 && offset_of!(Nca, hdr) == 89 && offset_of!(Nca, sec) == 3720
);

/// NxSection's fs_type of a RomFS (NX_FS_ROMFS)
const ROMFS: c_int = 0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Answer {
    Good,
    /// No hash layers, or a layout this reader does not know: not checked
    Unknown,
    BadHeader,
    NoBase,
    /// A level (`Layers::bad`) lies outside the section
    Outside,
    /// A hash level (`Layers::bad`) too big to hold in memory
    Huge,
    TableOutside,
    Mismatch,
    /// A block the caller must read whole first
    Part,
}
use Answer::*;

#[derive(Clone, Copy, Default)]
struct Level {
    off: u64,
    size: u64,
    /// Its blocks that are checked: all of the data's; of a hash level those that hold hashes the next level uses
    blocks: u64,
    block: u32,
}

#[derive(Clone, Copy, Default)]
struct Layers {
    master: Hash,
    hash: [Level; 5],
    data: Level,
    /// How many of `hash` there are: 5 (IVFC), 1 (HierarchicalSha256: the table, one block)
    levels: usize,
    /// A short last block is hashed zero-padded to the block size (IVFC), else as it is
    pad: bool,
    /// The level `Outside` and `Huge` name, from 0
    bad: usize,
}

/// A block of the data level, in the section
struct Block {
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
/// `hdr` is an NCA's 0xC00 header bytes, `sec` 0 to 3, `size` null or readable.
unsafe fn layers(
    hdr: *const u8,
    sec: c_int,
    hash_type: c_int,
    sparse: bool,
    size: *const u64,
    l: &mut Layers,
) -> Answer {
    // SAFETY: the fs header is 0x200 bytes inside hdr, and every field read is inside it (the last: the IVFC master hash at 8 + 0xC0)
    unsafe {
        *l = Layers::default();
        let fh = hdr.add(0x400 + 0x200 * sec as usize);
        if block_hash(fh, 0x200, 0x200)
            != hdr.add(0x280 + 0x20 * sec as usize).cast::<Hash>().read()
        {
            return BadHeader;
        }
        if sparse || (hash_type != 2 && hash_type != 3) {
            return Unknown;
        }
        if size.is_null() {
            return NoBase;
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
unsafe fn ivfc(p: *const u8, size: u64, l: &mut Layers) -> Answer {
    // SAFETY: the caller's header
    unsafe {
        if p.cast::<[u8; 4]>().read() != *b"IVFC" || u32le(p, 8) != 0x20 || u32le(p, 0xC) != 7 {
            return Unknown;
        }
        for (i, v) in l.hash.iter_mut().chain([&mut l.data]).enumerate() {
            let r = p.add(0x10 + 0x18 * i);
            let order = u32le(r, 16);
            if !(4..=24).contains(&order) {
                return Unknown; // a block size no NCA has
            }
            (v.off, v.size, v.block) = (u64le(r, 0), u64le(r, 8), 1 << order);
            l.bad = i;
            if v.off > size || v.size > size - v.off {
                return Outside;
            }
            if i < 5 && v.size > 256 << 20 {
                return Huge;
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
    (l.levels, l.pad) = (5, true);
    Good
}

/// # Safety
/// `p`: the 0x48 bytes of a HierarchicalSha256 header.
unsafe fn sha256_table(p: *const u8, size: u64, l: &mut Layers) -> Answer {
    // SAFETY: the caller's header
    unsafe {
        let block = u32le(p, 0x20);
        if u32le(p, 0x24) != 2 || block == 0 || block > 16 << 20 {
            return Unknown;
        }
        let (toff, tsize) = (u64le(p, 0x28), u64le(p, 0x30));
        let (off, dsize) = (u64le(p, 0x38), u64le(p, 0x40));
        if toff > size
            || tsize > size - toff
            || off > size
            || dsize > size - off
            || tsize > 64 << 20
        {
            return TableOutside;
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
    Good
}

/// The blocks in use of a hash level (its bytes at `data`) against their hashes at `above`: Good or Mismatch
/// # Safety
/// `v` a hash level from a `layers` that answered Good; `data` its size, `above` a hash for each of its blocks in use.
unsafe fn check_level(v: &Level, data: *const u8, above: *const Hash) -> Answer {
    // SAFETY: the caller's; a block in use starts inside its level, as blocks_of gave their number
    unsafe {
        for b in 0..v.blocks {
            let at = b * u64::from(v.block);
            let n = (v.size - at).min(v.block.into()) as usize;
            // a short last block is IVFC's, zero-padded: a table is one whole block
            if block_hash(data.add(at as usize), n, v.block as usize)
                != above.add(b as usize).read()
            {
                return Mismatch;
            }
        }
    }
    Good
}

/// The blocks of the data level that the section's bytes [off, off + len) at `buf` touch, each checked once. Good; Mismatch with the block in `at`; or
/// Part: `buf` holds block `at` only in part. The caller then reads that block whole, checks it with a call of its own, and calls again for the rest.
/// Any thread, also at once: `done` is a bit per block, set once the block matched. Two threads that meet at one block both hash it.
/// # Safety
/// `l` from a `layers` that answered Good, `hash` the last hash level with a hash for each block of the data, `done` the data's
/// blocks in bits, `buf` `len` bytes.
unsafe fn check_read(
    l: &Layers,
    hash: *const Hash,
    done: *const AtomicU64,
    off: u64,
    buf: *const u8,
    len: usize,
    at: &mut Block,
) -> Answer {
    // SAFETY: the caller's; `hash` and `done` are read for a block below d.blocks, `buf` for a block it holds whole
    unsafe {
        let (d, pad) = (&l.data, l.pad);
        let (end, data_end) = (off.wrapping_add(len as u64), d.off + d.size);
        if len == 0 || d.size == 0 || d.block == 0 || end <= d.off || off >= data_end {
            return Good;
        }
        let block = u64::from(d.block);
        let first = (off.max(d.off) - d.off) / block;
        let last = (end.min(data_end) - 1 - d.off) / block;
        for b in first..=last {
            let start = d.off + b * block;
            let n = (data_end - start).min(block);
            *at = Block {
                off: start,
                len: n as usize,
            };
            if b >= d.blocks {
                return Mismatch; // no hash: only a size so near 2^64 that blocks_of wrapped (the C read past its hashes here)
            }
            let (word, bit) = (&*done.add((b >> 6) as usize), 1 << (b & 63));
            if word.load(Relaxed) & bit != 0 {
                continue;
            }
            if start < off || start + n > end {
                return Part;
            }
            let p = buf.add((start - off) as usize);
            let whole = if pad { block } else { n } as usize;
            if block_hash(p, n as usize, whole) != hash.add(b as usize).read() {
                return Mismatch;
            }
            word.fetch_or(bit, Relaxed);
        }
    }
    Good
}

/// Whether an error says which file is damaged already: a patch's base (its own check), or a compressed file whose block does not decompress. That file
/// is the one to replace, so the error is passed on as it is.
/// # Safety
/// `err` a C string.
unsafe fn names_its_file(err: *const c_char) -> bool {
    // SAFETY: the caller's string
    let err = unsafe { CStr::from_ptr(err) }.to_bytes();
    [&b" is damaged: "[..], b"the file is damaged"]
        .iter()
        .any(|say| err.windows(say.len()).any(|w| w == *say))
}

/// The check of one section, an NxCheck to nx_nca.c
#[repr(C)] // `k` first: nx_nca.c holds the pointer to it
struct Verify {
    k: Check,
    l: Layers,
    /// The last hash level: one SHA-256 per block of the data level
    hash: *mut Hash,
    /// A bit per block: checked
    done: *mut AtomicU64,
    /// "RomFS" or "ExeFS", for the messages
    part: *const c_char,
    /// "<file>: the update v131072"
    what: [c_char; 320],
}

/// nximport_last_error's text, which the next error overwrites
/// # Safety
/// None but nx_nca.c's own.
unsafe fn last_error() -> [c_char; 256] {
    let mut why = [0; 256];
    // SAFETY: a C string, cut to `why`
    unsafe {
        snprintf(
            why.as_mut_ptr(),
            why.len(),
            c"%s".as_ptr(),
            nximport_last_error(),
        )
    };
    why
}

/// NxCheck's read: the blocks of the data level that [off, off + len) touches, each checked once: from buf when the read holds the whole block, else read
/// whole first
unsafe extern "C" fn v_read(
    k: *mut Check,
    n: *mut Nca,
    s: c_int,
    off: u64,
    buf: *const u8,
    len: usize,
) -> c_int {
    // SAFETY: k is a Verify nx_sec_verify finished: only the bits of `done` change after it, so any number of threads may be here; tmp holds a block
    unsafe {
        let v = &*k.cast::<Verify>();
        let mut b = Block { off: 0, len: 0 };
        let mut tmp: *mut u8 = null_mut();
        let mut r;
        loop {
            r = check_read(&v.l, v.hash, v.done, off, buf, len, &mut b);
            if r != Part {
                break;
            }
            // at most twice: the first block and the last
            if tmp.is_null() {
                tmp = malloc(v.l.data.block as usize).cast();
                if tmp.is_null() {
                    err!(c"out of memory");
                    return -1;
                }
            }
            if nx_sec_read_unchecked(n, s, b.off, tmp.cast(), b.len) != 0 {
                free(tmp.cast());
                if names_its_file(nximport_last_error()) {
                    return -1;
                }
                let why = last_error();
                return damaged!(
                    v.what.as_ptr(),
                    c"its %s cannot be read at %#llx (%s)",
                    v.part,
                    b.off as c_ulonglong,
                    why.as_ptr()
                );
            }
            let (at, n) = (b.off, b.len);
            r = check_read(&v.l, v.hash, v.done, at, tmp, n, &mut b);
            if r != Good {
                break;
            }
        }
        free(tmp.cast());
        if r == Good {
            return 0;
        }
        damaged!(
            v.what.as_ptr(),
            c"the bytes at %#llx of its %s do not match their checksum",
            b.off as c_ulonglong,
            v.part
        )
    }
}

/// NxCheck's free
unsafe extern "C" fn v_free(k: *mut Check) {
    let v = k.cast::<Verify>();
    // SAFETY: null, or a Verify no thread reads any more; its arrays are null or its own
    unsafe {
        if !v.is_null() {
            free((*v).hash.cast());
            free((*v).done.cast());
            free(v.cast());
        }
    }
}

/// A hash level's bytes (the check's own read, not checked again) in a new buffer; null with the error, which names the file
/// # Safety
/// `v` as `check_levels` has it, `i` a hash level of `l`.
unsafe fn read_level(n: *mut Nca, s: c_int, v: *const Verify, level: &Level, i: c_int) -> *mut u8 {
    // SAFETY: the buffer has the level's size, which `layers` limits to 256 MiB
    unsafe {
        let size = level.size as usize;
        let b = malloc(size.max(1)).cast::<u8>();
        if b.is_null() {
            err!(c"out of memory");
            return b;
        }
        if nx_sec_read_unchecked(n, s, level.off, b.cast(), size) == 0 {
            return b;
        }
        if !names_its_file(nximport_last_error()) {
            let why = last_error();
            let _ = damaged!(
                (*v).what.as_ptr(),
                c"hash level %d of its %s cannot be read (%s)",
                i,
                (*v).part,
                why.as_ptr()
            );
        }
        free(b.cast());
        null_mut()
    }
}

/// What `layers` found as nx_sec_verify's answer: 0 for a layout that is not checked, else -1 with the reason
/// # Safety
/// `part` and `what` C strings, `n` an NCA.
unsafe fn layers_error(
    r: Answer,
    l: &Layers,
    part: *const c_char,
    n: *const Nca,
    s: c_int,
    what: *const c_char,
) -> c_int {
    let level = l.bad as c_int + 1;
    // SAFETY: the caller's strings, and each format's own arguments
    unsafe {
        match r {
            BadHeader => {
                damaged!(
                    what,
                    c"the header of its %s does not match its checksum",
                    part
                )
            }
            NoBase => {
                err!(
                    c"%s: patch section %d has no base yet (nx_nca_set_base first)",
                    (&raw const (*n).id).cast::<c_char>(),
                    s
                );
                -1
            }
            Outside => damaged!(what, c"level %d of its %s lies outside it", level, part),
            Huge => damaged!(
                what,
                c"hash level %d of its %s is %llu bytes",
                level,
                part,
                l.hash.get(l.bad).map_or(0, |v| v.size) as c_ulonglong
            ),
            TableOutside => damaged!(what, c"the hash table of its %s lies outside it", part),
            _ => 0,
        }
    }
}

/// The hash levels from the first down, each read and checked against the one before; the last stays in v.hash. 0, or -1 with the reason
/// # Safety
/// `v` nx_sec_verify's own, with its layers, `what` and `part` set; `what` a C string.
unsafe fn check_levels(v: *mut Verify, n: *mut Nca, s: c_int, what: *const c_char) -> c_int {
    // SAFETY: no other thread knows v yet; a level's buffer has its size, and holds a hash for each block the next one is checked for
    unsafe {
        let (l, part, named) = ((*v).l, (*v).part, (&raw const (*v).what).cast::<c_char>());
        let mut hashes: u64 = 1; // the master hash: the first level's one block
        for (level, i) in l.hash.iter().take(l.levels).zip(1..) {
            let b = read_level(n, s, v, level, i);
            if b.is_null() {
                return -1;
            }
            let above = if i == 1 {
                &raw const l.master
            } else {
                (*v).hash
            };
            let few = level.blocks > hashes;
            let bad = few || check_level(level, b, above) != Good;
            free((*v).hash.cast());
            (*v).hash = b.cast();
            if few {
                return damaged!(
                    named,
                    c"level %d of its %s has %llu blocks and only %llu checksums",
                    i,
                    part,
                    level.blocks as c_ulonglong,
                    hashes as c_ulonglong
                );
            }
            if bad && l.levels == 1 {
                return damaged!(
                    what,
                    c"the hash table of its %s does not match its checksum",
                    part
                );
            }
            if bad {
                return damaged!(
                    named,
                    c"hash level %d of its %s does not match its checksum",
                    i,
                    part
                );
            }
            hashes = level.size / 32;
        }
        if l.data.blocks <= hashes {
            return 0;
        }
        damaged!(
            what,
            c"the data of its %s has %llu blocks and only %llu checksums",
            part,
            l.data.blocks as c_ulonglong,
            hashes as c_ulonglong
        )
    }
}

/// NX_DEBUG's line; a name longer than any the importer gives is cut
/// # Safety
/// `v` a whole check, `what` a C string.
unsafe fn say_checked(v: &Verify, s: c_int, what: *const c_char) {
    let mut line = [0 as c_char; 512];
    // SAFETY: snprintf stays inside the line, and says how long it is or would be
    unsafe {
        let n = snprintf(
            line.as_mut_ptr(),
            line.len(),
            c"nximport: %s: section %d (%s) is checked as it is read: %llu blocks of %u bytes from %#llx\n".as_ptr(),
            what,
            s,
            v.part,
            v.l.data.blocks as c_ulonglong,
            v.l.data.block as c_uint,
            v.l.data.off as c_ulonglong,
        );
        write(2, line.as_ptr().cast(), n.clamp(0, 511) as usize);
    }
}

/// Sets up the check of a section: the fs header against its SHA-256 in the NCA header, then a RomFS's IVFC levels or a PFS0's hash table, each block of a
/// level against its hash one level up, from the master hash in the fs header down. From then on every raw read of the data level is checked against them
/// as it is read (NxCheck), each block once. `what` names the file in the messages ("<file>: the update v131072"). 0 also for a section that has no hash
/// layers this reader knows (nothing is checked then); -1 when a level does not match or cannot be read: the file is damaged or incomplete. A patch (BKTR)
/// section is set up after nx_nca_set_base: its levels are read through the patched image.
/// # Safety
/// `n` an NCA nx_nca_open filled, which no other thread reads yet; `what` a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_sec_verify(n: *mut Nca, s: c_int, what: *const c_char) -> c_int {
    // SAFETY: the caller's NCA; `section` is one of its four; a zeroed Verify is a valid one
    unsafe {
        let section = (&raw mut (*n).sec)
            .cast::<Section>()
            .wrapping_offset(s as isize);
        if !(0..=3).contains(&s) || (*section).present == 0 {
            err!(
                c"%s: no section %d",
                (&raw const (*n).id).cast::<c_char>(),
                s
            );
            return -1;
        }
        if !(*section).check.is_null() {
            return 0;
        }
        let v = calloc(1, size_of::<Verify>()).cast::<Verify>();
        if v.is_null() {
            err!(c"out of memory");
            return -1;
        }
        let k = v.cast::<Check>();
        snprintf(
            (&raw mut (*v).what).cast(),
            size_of_val(&(*v).what),
            c"%s".as_ptr(),
            what,
        );
        (*v).part = if (*section).fs_type == ROMFS {
            c"RomFS".as_ptr()
        } else {
            c"ExeFS".as_ptr()
        };
        // the section as the hashes see it: a patch's image
        let size = match (*section).crypt_type {
            4 if (*section).bktr.is_null() => null(),
            4 => &raw const (*(*section).bktr).total,
            _ => &raw const (*section).size,
        };
        let r = layers(
            (&raw const (*n).hdr).cast(),
            s,
            (*section).hash_type,
            !(*section).sparse.is_null(),
            size,
            &mut (*v).l,
        );
        if r != Good {
            let rc = layers_error(r, &(*v).l, (*v).part, n, s, what);
            v_free(k);
            return rc;
        }
        if check_levels(v, n, s, what) != 0 {
            v_free(k);
            return -1;
        }
        let data = (*v).l.data;
        (*v).done = calloc(words(data.blocks) as usize + 1, size_of::<AtomicU64>()).cast();
        if (*v).done.is_null() {
            err!(c"out of memory");
            v_free(k);
            return -1;
        }
        k.write(Check {
            read: Some(v_read),
            free: Some(v_free),
            at: data.off,
            block: data.block,
        });
        (*section).check = k;
        if !getenv(c"NX_DEBUG".as_ptr()).is_null() {
            say_checked(&*v, s, what);
        }
        0
    }
}

/// The words of `done` for so many blocks
fn words(blocks: u64) -> u64 {
    blocks.wrapping_add(63) / 64
}

/// How many of a checked section's data blocks were checked so far, of how many (both 0 when it has no check): for the tests and NX_DEBUG
/// # Safety
/// `n` an NCA, the others writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_sec_check_count(
    n: *const Nca,
    s: c_int,
    checked: *mut u64,
    blocks: *mut u64,
) {
    // SAFETY: the caller's; every check is a Verify
    unsafe {
        *checked = 0;
        *blocks = 0;
        if !(0..=3).contains(&s) {
            return;
        }
        let section = (&raw const (*n).sec).cast::<Section>().add(s as usize);
        let k = (*section).check;
        if k.is_null() {
            return;
        }
        let v = &*k.cast::<Verify>();
        *blocks = v.l.data.blocks;
        for w in 0..words(v.l.data.blocks) as usize {
            *checked += u64::from((*v.done.add(w)).load(Relaxed).count_ones());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::UnsafeCell;

    // nx_nca.c's part: its last error, and a section whose bytes are IMG
    thread_local! {
        pub static LAST: UnsafeCell<[u8; 512]> = const { UnsafeCell::new([0; 512]) };
        static IMG: UnsafeCell<Vec<u8>> = const { UnsafeCell::new(Vec::new()) };
    }

    pub unsafe fn nximport_last_error() -> *const c_char {
        LAST.with(|l| l.get().cast())
    }

    pub unsafe fn nx_sec_read_unchecked(
        _: *mut Nca,
        _: c_int,
        off: u64,
        buf: *mut c_void,
        len: usize,
    ) -> c_int {
        // SAFETY: this thread's bytes, copied into the caller's len
        unsafe {
            let img = IMG.with(|i| &*i.get());
            let Some(b) = img.get(off as usize..off as usize + len) else {
                err!(c"past the end");
                return -1;
            };
            buf.cast::<u8>().copy_from_nonoverlapping(b.as_ptr(), len);
        }
        0
    }

    fn last() -> String {
        // SAFETY: a C string err! wrote on this thread
        let s = unsafe { CStr::from_ptr(nximport_last_error()) };
        s.to_str().unwrap().into()
    }

    #[test]
    fn a_section_is_set_up_read_and_freed() {
        let data: Vec<u8> = (0..250u8).collect();
        let table: Vec<u8> = data.chunks(100).flat_map(|b| sha(b, b.len())).collect();
        let mut img = table.clone();
        img.resize(0x100, 0);
        img.extend(&data);
        // SAFETY: a zeroed Nca is one without sections; every pointer below is to a local that outlives its use
        unsafe {
            let mut n: Box<Nca> = Box::new(core::mem::zeroed());
            let what = c"base.nsp: the base game".as_ptr();
            assert_eq!(nx_sec_verify(&mut *n, 1, what), -1);
            assert_eq!(last(), ": no section 1");
            let fh = table_header(100, &table, 250);
            put(&mut n.hdr, 0x600, &fh);
            put(&mut n.hdr, 0x2A0, &sha(&fh, 0x200));
            let size = img.len() as u64;
            let s = &mut n.sec[1];
            (s.present, s.fs_type, s.hash_type, s.crypt_type, s.size) = (1, 1, 2, 3, size);
            IMG.with(|i| *i.get() = img[..64].to_vec());
            assert_eq!(nx_sec_verify(&mut *n, 1, what), -1);
            assert_eq!(
                last(),
                "base.nsp: the base game is damaged: hash level 1 of its ExeFS cannot be read (past the end)"
            );
            assert!(n.sec[1].check.is_null());
            IMG.with(|i| *i.get() = img.clone());
            assert_eq!(nx_sec_verify(&mut *n, 1, what), 0);
            let k = n.sec[1].check;
            assert_eq!(((*k).at, (*k).block), (0x100, 100));
            let read = |n: &mut Nca, off: usize, b: &[u8]| {
                (*k).read.unwrap()(k, n, 1, off as u64, b.as_ptr(), b.len())
            };
            let count = |n: &Nca| {
                let (mut done, mut all) = (9, 9);
                nx_sec_check_count(n, 1, &mut done, &mut all);
                (done, all)
            };
            assert_eq!(count(&n), (0, 3));
            assert_eq!(read(&mut n, 0x100 + 50, &data[50..60]), 0); // its block read whole
            assert_eq!(count(&n), (1, 3));
            let mut bad = data.clone();
            bad[220] ^= 1;
            assert_eq!(read(&mut n, 0x100, &bad), -1);
            assert_eq!(
                last(),
                "base.nsp: the base game is damaged: the bytes at 0x1c8 of its ExeFS do not match their checksum"
            );
            assert_eq!(read(&mut n, 0x100, &data), 0);
            assert_eq!(count(&n), (3, 3));
            (*k).free.unwrap()(k);
        }
    }

    #[test]
    fn an_error_that_names_its_file_is_passed_on() {
        // SAFETY: C strings
        let named = |e: &CStr| unsafe { names_its_file(e.as_ptr()) };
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
    fn found(fh: &[u8; 0x200], hash_type: c_int, size: u64) -> (Answer, Layers) {
        let mut hdr = vec![0; 0xC00];
        put(&mut hdr, 0x600, fh);
        put(&mut hdr, 0x2A0, &sha(fh, 0x200));
        let mut l = Layers::default();
        // SAFETY: a whole NCA header
        let r = unsafe { super::layers(hdr.as_ptr(), 1, hash_type, false, &size, &mut l) };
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
        fn read(&self, off: u64, buf: &[u8]) -> (Answer, u64, usize) {
            let mut at = Block { off: 0, len: 0 };
            // SAFETY: a table of whole hashes, at most 64 blocks, the slice's own bytes
            let r = unsafe {
                let hash = self.table.as_ptr().cast();
                check_read(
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
        let (r, l) = found(&table_header(100, &table, 250), 2, 0x1000);
        assert_eq!((r, l.levels, l.data.blocks), (Good, 1, 3));
        let level = |t: &[u8]| {
            // SAFETY: a table of the level's size, and its one hash
            unsafe { check_level(&l.hash[0], t.as_ptr(), &l.master) }
        };
        assert_eq!(level(&table), Good);
        let mut bad = table.clone();
        bad[95] ^= 1;
        assert_eq!(level(&bad), Mismatch);
        let done = AtomicU64::new(0);
        let v = Read {
            l,
            table: &table,
            done,
        };
        assert_eq!(v.read(0x100 + 50, &data[50..]), (Part, 0x100, 100));
        assert_eq!(v.read(0x100, &data[..100]).0, Good);
        assert_eq!(v.done.load(Relaxed), 0b001);
        let mut bad = data.clone();
        bad[220] ^= 1;
        assert_eq!(v.read(0x100 + 50, &bad[50..]), (Mismatch, 0x100 + 200, 50));
        assert_eq!(v.done.load(Relaxed), 0b011);
        assert_eq!(v.read(0x100 + 50, &data[50..]).0, Good);
        assert_eq!(v.done.load(Relaxed), 0b111);
        // before the data, after it, and no bytes
        for (off, n) in [(0, 0x100), (0x100 + 250, 9), (0x100, 0)] {
            assert_eq!(v.read(off, &vec![0; n]).0, Good);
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
        let (r, l) = found(&fh, 3, 1 << 40);
        assert_eq!((r, l.levels, l.pad), (Good, 5, true));
        assert_eq!(l.hash.map(|v| v.blocks), [1, 1, 1, 1, 288]);
        assert_eq!(l.data.blocks, 147_164);
        let (r, l) = found(&fh, 3, 1 << 20);
        assert_eq!((r, l.bad), (Outside, 4));
        put(&mut fh, 0x18 + 8, &(1u64 << 30).to_le_bytes());
        assert_eq!(found(&fh, 3, 1 << 40).0, Huge);
        fh[0x18 + 16] = 25;
        assert_eq!(found(&fh, 3, 1 << 40).0, Unknown);
    }

    #[test]
    fn a_size_near_the_end_of_64_bits_has_no_hashes() {
        let (r, l) = found(&table_header(0x200, &[], u64::MAX - 0x100), 2, u64::MAX);
        assert_eq!((r, l.data.blocks), (Good, 0)); // the sum wrapped, as in C
        let v = Read {
            l,
            table: &[],
            done: AtomicU64::new(0),
        };
        assert_eq!(v.read(0x100, &[0; 0x200]), (Mismatch, 0x100, 0x200));
    }
}
