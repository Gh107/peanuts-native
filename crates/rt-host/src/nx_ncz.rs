// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The rules of an NCZ, a compressed NCA (engine/peanuts/import/nx_ncz.c, which has the layout and declares these functions): its ranges and block table
//! parsed and checked, the block of a position, and the bytes encrypted again. nx_ncz.c reads the header, allocates, decompresses and words the refusals.
//! The file is untrusted: nothing in it is used as an index or a length until it is checked. The archive reader does not read NCZs.
//! Compared with the C before it by tests/test_nx_ncz_old_c.py.
use crate::nx_aes::aes_raw::Aes;
use core::slice;

/// The NCA's first bytes, stored as they are; the body begins here
const HEAD: u64 = 0x4000;
/// Block sizes 512 B to 16 MiB (nsz writes 16 KiB to 4 GiB, 1 MiB by default; two blocks per reader thread are held)
const BLOCK_EXP: core::ops::RangeInclusive<u8> = 9..=24;

/// Why a table is refused; the numbers its message shows go into `v`. nx_ncz.c has the same list
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refused {
    No = 0,
    Xts,
    /// v: type
    Type,
    BadRange,
    /// v: offset
    Gap,
    NoBody,
    /// v: version, type
    BlockLayout,
    /// v: exponent
    BlockSize,
    Mismatch,
    TableCut,
    NoData,
    /// v: block, stored size, size
    BadBlock,
    /// v: bytes needed
    Cut,
}
use Refused::*;

/// A range of the NCA with one encryption; `key` is an index in the keys, -1: not encrypted again
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Range {
    off: u64,
    end: u64,
    crypt: u32,
    key: i32,
    ctr: [u8; 8],
}

/// The tables, in arrays that nx_ncz.c allocates
#[repr(C)]
pub struct Map {
    ranges: *mut Range,
    keys: *mut [u8; 16],
    aes: *const Aes,
    block_off: *mut u64,
    block_stored: *mut u32,
    /// the rebuilt NCA's size
    nca: u64,
    /// where the stream (solid) or the first block begins, from the NCZ's start
    data: u64,
    nranges: u32,
    nkeys: u32,
    /// 0: solid
    nblocks: u32,
    block_exp: u32,
}

/// A block, and where in it the position asked for lies
#[repr(C)]
pub struct Block {
    off: u64,
    index: u32,
    stored: u32,
    len: u32,
    at: u32,
}

#[repr(C)]
pub struct RawRange {
    off: [u8; 8],
    size: [u8; 8],
    crypt: [u8; 8],
    zero: [u8; 8],
    key: [u8; 16],
    ctr: [u8; 8],
    ctr_low: [u8; 8],
}

#[repr(C)]
pub struct RawBlocks {
    magic: [u8; 8],
    version: u8,
    kind: u8,
    zero: u8,
    exp: u8,
    count: [u8; 4],
    body: [u8; 8],
}

const _: () = assert!(size_of::<RawRange>() == 0x40 && align_of::<RawRange>() == 1);
const _: () = assert!(size_of::<RawBlocks>() == 0x18 && align_of::<RawBlocks>() == 1);
const _: () =
    assert!(size_of::<Range>() == 32 && size_of::<Map>() == 72 && size_of::<Block>() == 24);

/// `n` elements; an empty table may have no array
///
/// # Safety
/// `p` has `n` elements, or `n` is 0.
unsafe fn table<'a, T>(p: *const T, n: u32) -> &'a [T] {
    if n == 0 {
        return &[];
    }
    unsafe { slice::from_raw_parts(p, n as usize) }
}

/// The ranges from the one that holds NCA offset `off` on; none when it lies outside every range
fn ranges_from(r: &[Range], off: u64) -> &[Range] {
    let i = r.partition_point(|x| x.end <= off);
    match r.get(i..) {
        Some(rest) if rest.first().is_some_and(|x| x.off <= off) => rest,
        _ => &[],
    }
}

impl Map {
    fn body(&self) -> u64 {
        self.nca.wrapping_sub(HEAD)
    }

    fn block_len(&self, i: u32) -> u64 {
        let start = u64::from(i) << self.block_exp;
        (1 << self.block_exp).min(self.body().wrapping_sub(start))
    }
}

fn read_ranges(
    m: &mut Map,
    tab: &[RawRange],
    ranges: &mut [Range],
    keys: &mut [[u8; 16]],
    v: &mut [u64; 3],
) -> Refused {
    let (mut n, mut nkeys) = (0, 0);
    let mut end = None;
    for t in tab {
        let off = u64::from_le_bytes(t.off);
        let size = u64::from_le_bytes(t.size);
        let crypt = u64::from_le_bytes(t.crypt);
        match crypt {
            1 | 3..=6 => {}
            2 => return Xts,
            _ => {
                v[0] = crypt;
                return Type;
            }
        }
        if size == 0 {
            continue;
        }
        let Some(stop) = off.checked_add(size) else {
            return BadRange;
        };
        // the plain bytes before the first range
        let gap = (end.is_none() && off > HEAD).then_some(Range {
            off: HEAD,
            end: off,
            crypt: 1,
            ..Default::default()
        });
        if end.is_some_and(|e| e != off) {
            v[0] = off;
            return Gap;
        }
        let mut key = -1;
        if matches!(crypt, 3 | 4) {
            let known = keys.iter().take(nkeys).position(|k| *k == t.key);
            let k = known.unwrap_or(nkeys);
            if known.is_none() {
                let Some(new) = keys.get_mut(k) else {
                    return BadRange;
                };
                *new = t.key;
                nkeys += 1;
            }
            key = k as i32;
        }
        let this = Range {
            off,
            end: stop,
            crypt: crypt as u32,
            key,
            ctr: t.ctr,
        };
        for x in gap.into_iter().chain([this]) {
            let Some(slot) = ranges.get_mut(n) else {
                return BadRange;
            };
            *slot = x;
            n += 1;
        }
        end = Some(stop);
    }
    m.nca = end.unwrap_or(0);
    if m.nca <= HEAD {
        return NoBody;
    }
    m.nranges = n as u32;
    m.nkeys = nkeys as u32;
    m.data = HEAD + 0x10 + 0x40 * tab.len() as u64;
    No
}

/// What follows the range table (at `m.data`; zeros past the file's end): the head of a block table, or a solid stream (`m.nblocks` stays 0)
#[unsafe(no_mangle)]
pub extern "C" fn nx_ncz_block_head(
    m: &mut Map,
    b: &RawBlocks,
    size: u64,
    v: &mut [u64; 3],
) -> Refused {
    if &b.magic != b"NCZBLOCK" {
        return if m.data >= size { NoData } else { No };
    }
    let (blocks, body) = (u32::from_le_bytes(b.count), u64::from_le_bytes(b.body));
    let table = m.data + size_of::<RawBlocks>() as u64;
    if table > size {
        return TableCut;
    }
    if b.version != 2 || b.kind != 1 {
        (v[0], v[1]) = (b.version.into(), b.kind.into());
        return BlockLayout;
    }
    if !BLOCK_EXP.contains(&b.exp) {
        v[0] = b.exp.into();
        return BlockSize;
    }
    // rounded up without body + block size - 1, which wraps for a body near 2^64 and let a table of 0 blocks through
    let part = body & ((1 << b.exp) - 1) != 0;
    if body != m.body() || u64::from(blocks) != (body >> b.exp) + u64::from(part) {
        return Mismatch;
    }
    let data = table + 4 * u64::from(blocks);
    if data > size {
        return TableCut;
    }
    m.block_exp = b.exp.into();
    m.nblocks = blocks;
    m.data = data;
    No
}

/// XOR with the keystream of NCA offset `off` (CTR: encrypting and decrypting are the same): the counter is the range's 8 bytes, then off >> 4
fn ctr_xor(aes: &Aes, high: [u8; 8], off: u64, mut p: &mut [u8]) {
    let mut ctr = u128::from(u64::from_be_bytes(high)) << 64 | u128::from(off >> 4);
    let inside = (off & 15) as usize;
    if inside != 0 {
        // the piece begins inside a 16-byte block: that block's keystream from its middle
        let ks = aes.encrypt_block(ctr.to_be_bytes());
        for k in ks.iter().skip(inside) {
            let Some((b, rest)) = p.split_first_mut() else {
                return;
            };
            *b ^= k;
            p = rest;
        }
        ctr = ctr.wrapping_add(1);
    }
    let d = p.as_mut_ptr();
    // SAFETY: in place over p
    unsafe { aes.ctr(&mut ctr.to_be_bytes(), d, d, p.len()) }
}

fn encrypt(ranges: &[Range], aes: &[Aes], mut off: u64, mut buf: &mut [u8]) {
    for r in ranges_from(ranges, off) {
        let k = (r.end - off).min(buf.len() as u64);
        let Some((now, rest)) = buf.split_at_mut_checked(k as usize) else {
            return;
        };
        if let (3 | 4, Some(aes)) = (r.crypt, aes.get(r.key as usize)) {
            ctr_xor(aes, r.ctr, off, now);
        }
        if rest.is_empty() {
            return;
        }
        buf = rest;
        off += k;
    }
}

/// The range table: ranges, keys (each once), the NCA's size
///
/// # Safety
/// `tab` has `n` entries, `m` has room for `n` + 1 ranges and `n` keys, zeroed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_ncz_ranges(
    m: &mut Map,
    tab: *const RawRange,
    n: u32,
    v: &mut [u64; 3],
) -> Refused {
    let (ranges, keys) = unsafe {
        (
            slice::from_raw_parts_mut(m.ranges, n as usize + 1),
            slice::from_raw_parts_mut(m.keys, n as usize),
        )
    };
    read_ranges(m, unsafe { table(tab, n) }, ranges, keys, v)
}

/// The blocks' places from their stored sizes, which `m.block_stored` holds as the file has them
///
/// # Safety
/// `m` as nx_ncz_block_head left it, with `m.nblocks` stored sizes and room for as many offsets, zeroed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_ncz_blocks(m: &Map, size: u64, v: &mut [u64; 3]) -> Refused {
    let n = m.nblocks as usize;
    let (stored, offs) = unsafe {
        (
            slice::from_raw_parts_mut(m.block_stored, n),
            slice::from_raw_parts_mut(m.block_off, n),
        )
    };
    let mut at = m.data;
    for (i, (st, off)) in (0u32..).zip(stored.iter_mut().zip(offs)) {
        *st = u32::from_le(*st);
        let len = m.block_len(i);
        if *st == 0 || u64::from(*st) > len {
            *v = [i.into(), (*st).into(), len];
            return BadBlock;
        }
        *off = at;
        at += u64::from(*st);
    }
    if at > size {
        v[0] = at;
        return Cut;
    }
    No
}

/// The block that holds position `pos` of the body, and how many of `len` bytes from there it has
///
/// # Safety
/// `m` is an accepted block NCZ's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_ncz_block(m: &Map, pos: u64, len: u64, b: &mut Block) -> usize {
    let index = (pos >> m.block_exp) as u32;
    let (offs, stored) = unsafe {
        (
            table(m.block_off, m.nblocks),
            table(m.block_stored, m.nblocks),
        )
    };
    let (Some(&off), Some(&stored)) = (offs.get(index as usize), stored.get(index as usize)) else {
        return 0;
    };
    let size = m.block_len(index);
    let at = pos & ((1 << m.block_exp) - 1);
    *b = Block {
        off,
        index,
        stored,
        len: size as u32,
        at: at as u32,
    };
    len.min(size.saturating_sub(at)) as usize
}

/// `buf` holds the body's bytes of NCA [off, off + len), off >= 0x4000: encrypted as the NCA has them
///
/// # Safety
/// `m` is an accepted NCZ's with its keys set up in `m.aes`; `buf` has `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_ncz_encrypt(m: &Map, off: u64, buf: *mut u8, len: usize) {
    unsafe {
        let (ranges, aes) = (table(m.ranges, m.nranges), table(m.aes, m.nkeys));
        encrypt(ranges, aes, off, slice::from_raw_parts_mut(buf, len))
    }
}

/// Whether NCA [off, off + len) lies in one encrypted range with this key and counter: the body then holds what a reader of it decrypts to
///
/// # Safety
/// `m` is an accepted NCZ's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_ncz_is_plain(
    m: &Map,
    key: &[u8; 16],
    ctr: &[u8; 8],
    off: u64,
    len: u64,
) -> bool {
    if off < HEAD || off > m.nca || len > m.nca - off {
        return false;
    }
    let (ranges, keys) = unsafe { (table(m.ranges, m.nranges), table(m.keys, m.nkeys)) };
    ranges_from(ranges, off).first().is_some_and(|r| {
        matches!(r.crypt, 3 | 4)
            && len <= r.end - off
            && r.ctr == *ctr
            && keys.get(r.key as usize) == Some(key)
    })
}

/// A range below 0x4000, a CTR one, an empty one, a plain one and one that repeats the first key: every byte of the body
/// against its counter's keystream
#[test]
fn body_encrypted_by_its_ranges() {
    let raw = |off: u64, size: u64, crypt: u64, key: u8| RawRange {
        off: off.to_le_bytes(),
        size: size.to_le_bytes(),
        crypt: crypt.to_le_bytes(),
        zero: [0; 8],
        key: [key; 16],
        ctr: [key ^ 0x5a; 8],
        ctr_low: [0; 8],
    };
    let tab = [
        raw(0xc00, 0x3405, 3, 7),
        raw(0, 0, 4, 9),
        raw(0x4005, 0x20, 1, 0),
        raw(0x4025, 0x30, 4, 8),
        raw(0x4055, 0xb, 3, 7),
    ];
    let (mut ranges, mut keys, mut v) = ([Range::default(); 6], [[0; 16]; 5], [0; 3]);
    let mut m = Map {
        ranges: ranges.as_mut_ptr(),
        keys: keys.as_mut_ptr(),
        aes: core::ptr::null(),
        block_off: core::ptr::null_mut(),
        block_stored: core::ptr::null_mut(),
        nca: 0,
        data: 0,
        nranges: 0,
        nkeys: 0,
        nblocks: 0,
        block_exp: 0,
    };
    assert_eq!(
        read_ranges(&mut m, &tab, &mut ranges, &mut keys, &mut v),
        No
    );
    assert_eq!((m.nranges, m.nkeys, m.nca), (4, 2, 0x4060));
    assert_eq!(ranges.map(|r| r.key)[..4], [0, -1, 1, 0]);
    let aes = [Aes::new(&keys[0]), Aes::new(&keys[1])];
    let ranges = &ranges[..4];

    let mut whole = [0u8; 0x60];
    encrypt(ranges, &aes, HEAD, &mut whole);
    let ks = |a: &Aes, key: u8, off: u64| {
        let c = u128::from(u64::from_be_bytes([key ^ 0x5a; 8])) << 64 | u128::from(off >> 4);
        a.encrypt_block(c.to_be_bytes())[(off & 15) as usize]
    };
    for (i, b) in (0x4000..).zip(whole) {
        let want = match i {
            0x4005..0x4025 => 0,
            0x4025..0x4055 => ks(&aes[1], 8, i),
            _ => ks(&aes[0], 7, i),
        };
        assert_eq!(b, want, "{i:#x}");
    }
}
