// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NCZ, an NCA compressed with zstd, the content of an NSZ (a PFS0) or an XCZ (an XCI); engine/peanuts/import/nx_internal.h "NCZ" declares the functions.
//! The importer only: the run-time reader (engine/peanuts/peanuts_nsp.c) still refuses compressed dumps, and the archive reader does not read them.
//! The layout, as nsz writes it (github.com/nicoboss/nsz, docs/formats.md and nsz/Decompressor.py; MIT), written here from that description:
//!   0x0000  the NCA's first 0x4000 bytes as they are (its header, encrypted)
//!   0x4000  "NCZSECTN", u64 count, then count entries of 0x40: u64 offset, u64 size (a range of the NCA), u64 crypto type, u64 0, the key (16), the
//!           counter (16, its first 8 bytes used). Types 3 (AES-CTR) and 4 (AES-CTR-EX) were decrypted and are encrypted again on the way out with that
//!           key and counter (the low 8 bytes are the position >> 4, big-endian); any other type is stored as it was.
//!   then    either "NCZBLOCK" (u8 version 2, u8 type 1, u8 0, u8 block size exponent, u32 block count, u64 body size) and a u32 stored size per block,
//!           then the blocks (one stored at its full size is raw, a smaller one is a zstd frame); or one zstd stream to the end of the file (solid).
//! The body is the NCA from 0x4000 on, decrypted: NCA byte x is body byte x - 0x4000. The ranges follow each other without a gap to the NCA's end; one that
//! starts below 0x4000 has its first bytes in the header copy only, and the bytes from 0x4000 to a first range that starts later are plain.
//!
//! The file is untrusted: nothing in it is used as an index or a length until it is checked. Only `core`, the C library, pthreads and the C zstd, and no
//! panic (importer.rs). Compared with the C before it by tests/test_nx_ncz_old_c.py.
use crate::nx_aes::aes_raw::Aes;
use crate::nx_sha256::{Sha256, nx_sha256_final, nx_sha256_init, nx_sha256_update};
use core::ffi::{CStr, c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of};
use core::ops::{Deref, DerefMut};
use core::ptr::{self, null, null_mut};
use core::slice;
use core::sync::atomic::{AtomicI32, AtomicU64, AtomicUsize, Ordering};

/// The NCA's first bytes, stored as they are; the body begins here
const HEAD: u64 = 0x4000;
/// Block sizes 512 B to 16 MiB (nsz writes 16 KiB to 4 GiB, 1 MiB by default; two blocks per reader thread are held)
const BLOCK_EXP: core::ops::RangeInclusive<u8> = 9..=24;

/// Ranges: one per BKTR subsection makes thousands in an update; more is no NCZ of a game
const MAX_RANGES: u64 = 0x10000;
/// A solid stream's zstd window: 128 MiB at most (nsz's levels make 8 MiB to 128 MiB; more would not fit an 8 GB phone's import)
const WINDOW_LOG: c_int = 27;
/// The unpack's and the check's unit
const SLOT: u64 = 4 << 20;
/// The check's blocks in flight at most
const RING_BYTES: u64 = 64 << 20;

/// Why a table is refused, with the numbers its message shows; `Ncz::refused` has the texts
#[derive(Clone, Copy, Debug, PartialEq)]
enum Refused {
    Xts,
    /// The type
    Type(u64),
    BadRange,
    /// The offset
    Gap(u64),
    NoBody,
    /// Version, type
    BlockLayout(u8, u8),
    /// The exponent
    BlockSize(u8),
    Mismatch,
    TableCut,
    NoData,
    /// The block, its stored size, its size
    BadBlock(u32, u32, u64),
    /// The bytes needed
    Cut(u64),
}
use Refused::*;

/// A range of the NCA with one encryption; `key` is an index in the keys, -1: not encrypted again
#[derive(Clone, Copy, Default)]
struct Range {
    off: u64,
    end: u64,
    crypt: u32,
    key: i32,
    ctr: [u8; 8],
}

/// The accepted tables. All zeros: none yet
struct Map {
    ranges: Array<Range>,
    keys: Array<[u8; 16]>,
    aes: Array<Aes>,
    /// Each block's offset (from the NCZ's start) and its stored size
    block_off: Array<u64>,
    block_stored: Array<u32>,
    /// The rebuilt NCA's size
    nca: u64,
    /// Where the stream (solid) or the first block begins, from the NCZ's start
    data: u64,
    /// 0: solid
    nblocks: u32,
    block_exp: u32,
}

/// A block, and where in it the position asked for lies
struct Block {
    off: u64,
    index: u32,
    stored: u32,
    len: u32,
    at: u32,
}

#[repr(C)]
struct RawRange {
    off: [u8; 8],
    size: [u8; 8],
    crypt: [u8; 8],
    zero: [u8; 8],
    key: [u8; 16],
    ctr: [u8; 8],
    ctr_low: [u8; 8],
}

#[repr(C)]
#[derive(Default)]
struct RawBlocks {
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

    /// What follows the range table (at `data`; zeros past the file's end): the head of a block table, or a solid stream (`nblocks` stays 0)
    fn block_head(&mut self, b: &RawBlocks, size: u64) -> Result<(), Refused> {
        if &b.magic != b"NCZBLOCK" {
            return if self.data >= size {
                Err(NoData)
            } else {
                Ok(())
            };
        }
        let (blocks, body) = (u32::from_le_bytes(b.count), u64::from_le_bytes(b.body));
        let table = self.data + size_of::<RawBlocks>() as u64;
        if table > size {
            return Err(TableCut);
        }
        if b.version != 2 || b.kind != 1 {
            return Err(BlockLayout(b.version, b.kind));
        }
        if !BLOCK_EXP.contains(&b.exp) {
            return Err(BlockSize(b.exp));
        }
        // rounded up without body + block size - 1, which wraps for a body near 2^64 and let a table of 0 blocks through
        let part = body & ((1 << b.exp) - 1) != 0;
        if body != self.body() || u64::from(blocks) != (body >> b.exp) + u64::from(part) {
            return Err(Mismatch);
        }
        let data = table + 4 * u64::from(blocks);
        if data > size {
            return Err(TableCut);
        }
        self.block_exp = b.exp.into();
        self.nblocks = blocks;
        self.data = data;
        Ok(())
    }

    /// The blocks' places from their stored sizes, which `block_stored` holds as the file has them
    fn place_blocks(&mut self, size: u64) -> Result<(), Refused> {
        let mut at = self.data;
        for i in 0..self.nblocks {
            let len = self.block_len(i);
            let k = i as usize;
            let (Some(st), Some(off)) = (self.block_stored.get_mut(k), self.block_off.get_mut(k))
            else {
                break;
            };
            *st = u32::from_le(*st);
            if *st == 0 || u64::from(*st) > len {
                return Err(BadBlock(i, *st, len));
            }
            *off = at;
            at += u64::from(*st);
        }
        if at > size { Err(Cut(at)) } else { Ok(()) }
    }

    /// The block that holds position `pos` of the body, and how many of `len` bytes from there it has. None: past the last block
    fn block(&self, pos: u64, len: usize) -> Option<(Block, usize)> {
        let index = (pos >> self.block_exp) as u32;
        let off = *self.block_off.get(index as usize)?;
        let stored = *self.block_stored.get(index as usize)?;
        let size = self.block_len(index);
        let at = pos & ((1 << self.block_exp) - 1);
        let b = Block {
            off,
            index,
            stored,
            len: size as u32,
            at: at as u32,
        };
        Some((b, (len as u64).min(size.saturating_sub(at)) as usize))
    }

    /// Whether NCA [off, off + len) lies in one encrypted range with this key and counter: the body then holds what a reader of it decrypts to
    fn is_plain(&self, key: &[u8; 16], ctr: &[u8; 8], off: u64, len: u64) -> bool {
        if off < HEAD || off > self.nca || len > self.nca - off {
            return false;
        }
        ranges_from(&self.ranges, off).first().is_some_and(|r| {
            matches!(r.crypt, 3 | 4)
                && len <= r.end - off
                && r.ctr == *ctr
                && self.keys.get(r.key as usize) == Some(key)
        })
    }
}

/// The range table into `ranges` (one more than the table has) and `keys` (each once): how many of both, and the NCA's size
fn read_ranges(
    tab: &[RawRange],
    ranges: &mut [Range],
    keys: &mut [[u8; 16]],
) -> Result<(usize, usize, u64), Refused> {
    let (mut n, mut nkeys) = (0, 0);
    let mut end = None;
    for t in tab {
        let off = u64::from_le_bytes(t.off);
        let size = u64::from_le_bytes(t.size);
        let crypt = u64::from_le_bytes(t.crypt);
        match crypt {
            1 | 3..=6 => {}
            2 => return Err(Xts),
            _ => return Err(Type(crypt)),
        }
        if size == 0 {
            continue;
        }
        let Some(stop) = off.checked_add(size) else {
            return Err(BadRange);
        };
        // the plain bytes before the first range
        let gap = (end.is_none() && off > HEAD).then_some(Range {
            off: HEAD,
            end: off,
            crypt: 1,
            ..Default::default()
        });
        if end.is_some_and(|e| e != off) {
            return Err(Gap(off));
        }
        let mut key = -1;
        if matches!(crypt, 3 | 4) {
            let known = keys.iter().take(nkeys).position(|k| *k == t.key);
            let k = known.unwrap_or(nkeys);
            if known.is_none() {
                let Some(new) = keys.get_mut(k) else {
                    return Err(BadRange);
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
                return Err(BadRange);
            };
            *slot = x;
            n += 1;
        }
        end = Some(stop);
    }
    match end {
        Some(nca) if nca > HEAD => Ok((n, nkeys, nca)),
        _ => Err(NoBody),
    }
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

// ---- what this file calls and shares with C

/// nx_internal.h's NxStore
#[repr(C)]
pub struct Store {
    size: u64,
    raw: Option<unsafe extern "C" fn(*mut Store, u64, *mut c_void, usize) -> c_int>,
    plain: Option<PlainFn>,
    unit_end: Option<unsafe extern "C" fn(*mut Store, u64) -> u64>,
}
type PlainFn = unsafe extern "C" fn(
    *mut Store,
    *const [u8; 16],
    *const [u8; 16],
    u64,
    *mut c_void,
    usize,
) -> c_int;

/// nx_internal.h's NxEntry
#[repr(C)]
pub struct Entry {
    name: [c_char; 0x100],
    off: u64,
    size: u64,
}

/// The start of NxContainer
#[repr(C)]
pub struct Container {
    fd: c_int,
    path: [c_char; 1024],
}

/// A pthread_mutex_t or a pthread_cond_t: room for the largest of them. tests/importer_c_side.c checks this and the structs above against the C headers
#[repr(C, align(16))]
struct Pthread([u64; 8]);

const _: () = assert!(size_of::<Store>() == 32 && offset_of!(Store, plain) == 16);
const _: () = assert!(offset_of!(Entry, off) == 256 && offset_of!(Entry, size) == 264);
const _: () = assert!(offset_of!(Container, path) == 4 && size_of::<Pthread>() == 64);

/// pthread_key_t
#[cfg(target_vendor = "apple")]
type Key = core::ffi::c_ulong;
#[cfg(not(target_vendor = "apple"))]
type Key = c_uint;

/// ZSTD_DCtx
#[repr(C)]
struct DCtx([u8; 0]);
/// ZSTD_inBuffer
#[repr(C)]
struct InBuffer {
    src: *const u8,
    size: usize,
    pos: usize,
}
/// ZSTD_outBuffer
#[repr(C)]
struct OutBuffer {
    dst: *mut u8,
    size: usize,
    pos: usize,
}
const ZSTD_D_WINDOW_LOG_MAX: c_int = 100;
const ZSTD_ERROR_WINDOW_TOO_LARGE: c_int = 16;

type Tick = Option<unsafe extern "C" fn(*mut c_void, u64)>;
type ThreadFn = unsafe extern "C" fn(*mut c_void) -> *mut c_void;

/// O_RDWR | O_CREAT | O_TRUNC with O_CLOEXEC; on Windows what nx_compat.h makes of it, O_BINARY and O_NOINHERIT
#[cfg(any(target_os = "linux", target_os = "android"))]
const CREATE: c_int = 2 | 0o100 | 0o1000 | 0o2000000;
#[cfg(target_vendor = "apple")]
const CREATE: c_int = 2 | 0x200 | 0x400 | 0x0100_0000;
#[cfg(windows)]
const CREATE: c_int = 2 | 0x100 | 0x200 | 0x8000 | 0x80;
const EEXIST: c_int = 17;
#[cfg(not(windows))]
const EINTR: c_int = 4;

unsafe extern "C" {
    // nx_nca.c and nximport.c. nx_file_size, nx_pread_all and nx_pwrite_all: 0, or -1 with their own text set (nx_err leaves errno alone)
    fn nx_err(fmt: *const c_char, ...);
    fn nximport_last_error() -> *const c_char;
    fn nx_file_size(fd: c_int, path: *const c_char, size: *mut u64) -> c_int;
    fn nx_pread_all(fd: c_int, buf: *mut c_void, n: usize, off: u64) -> c_int;
    fn nx_pwrite_all(fd: c_int, buf: *const c_void, n: usize, off: u64) -> c_int;
    /// The writer's reader threads
    fn nx_threads() -> c_int;
    static nx_stop: AtomicI32;

    // zstd's decompressor (third_party/zstd/zstddeclib.c, compiled into the importer)
    fn ZSTD_createDCtx() -> *mut DCtx;
    fn ZSTD_freeDCtx(d: *mut DCtx) -> usize;
    fn ZSTD_DCtx_setParameter(d: *mut DCtx, param: c_int, value: c_int) -> usize;
    fn ZSTD_decompressDCtx(
        d: *mut DCtx,
        dst: *mut u8,
        cap: usize,
        src: *const u8,
        n: usize,
    ) -> usize;
    fn ZSTD_decompressStream(d: *mut DCtx, out: *mut OutBuffer, input: *mut InBuffer) -> usize;
    fn ZSTD_isError(code: usize) -> c_uint;
    fn ZSTD_getErrorName(code: usize) -> *const c_char;
    fn ZSTD_getErrorCode(code: usize) -> c_int;

    fn pthread_mutex_init(m: *mut Pthread, attr: *const c_void) -> c_int;
    fn pthread_mutex_destroy(m: *mut Pthread) -> c_int;
    fn pthread_mutex_lock(m: *mut Pthread) -> c_int;
    fn pthread_mutex_unlock(m: *mut Pthread) -> c_int;
    fn pthread_cond_init(c: *mut Pthread, attr: *const c_void) -> c_int;
    fn pthread_cond_destroy(c: *mut Pthread) -> c_int;
    fn pthread_cond_wait(c: *mut Pthread, m: *mut Pthread) -> c_int;
    fn pthread_cond_broadcast(c: *mut Pthread) -> c_int;
    // pthread_t is a pointer or an integer of its size everywhere the importer runs
    fn pthread_create(t: *mut usize, attr: *const c_void, run: ThreadFn, arg: *mut c_void)
    -> c_int;
    fn pthread_join(t: usize, out: *mut *mut c_void) -> c_int;
    fn pthread_key_create(k: *mut Key, end: unsafe extern "C" fn(*mut c_void)) -> c_int;
    fn pthread_key_delete(k: Key) -> c_int;
    fn pthread_getspecific(k: Key) -> *mut c_void;
    fn pthread_setspecific(k: Key, v: *const c_void) -> c_int;

    #[cfg_attr(windows, link_name = "_open")]
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    #[cfg_attr(windows, link_name = "_close")]
    fn close(fd: c_int) -> c_int;
    #[cfg_attr(windows, link_name = "_unlink")]
    fn unlink(path: *const c_char) -> c_int;
    #[cfg(windows)]
    fn _mkdir(path: *const c_char) -> c_int;
    #[cfg(not(windows))]
    fn mkdir(path: *const c_char, mode: c_uint) -> c_int;
    #[cfg(not(windows))]
    fn pwrite(fd: c_int, p: *const c_void, n: usize, off: i64) -> isize;
    #[cfg_attr(target_os = "linux", link_name = "__errno_location")]
    #[cfg_attr(target_os = "android", link_name = "__errno")]
    #[cfg_attr(target_vendor = "apple", link_name = "__error")]
    #[cfg_attr(windows, link_name = "_errno")]
    fn errno() -> *mut c_int;
    fn strerror(e: c_int) -> *const c_char;
    fn snprintf(out: *mut c_char, n: usize, fmt: *const c_char, ...) -> c_int;
    fn malloc(n: usize) -> *mut c_void;
    fn calloc(n: usize, size: usize) -> *mut c_void;
    fn realloc(p: *mut c_void, n: usize) -> *mut c_void;
    fn free(p: *mut c_void);
}

/// It failed, and nx_err has the text
struct Told;
type Done<T = ()> = Result<T, Told>;

/// nx_err with a C string literal as its format, as the error
macro_rules! fail {
    ($fmt:literal $(, $a:expr)*) => {{
        nx_err($fmt.as_ptr() $(, $a)*);
        Err(Told)
    }};
}

/// fail! for a text that begins with an NCZ's file and entry
macro_rules! bad {
    ($z:expr, $fmt:literal $(, $a:expr)*) => { fail!($fmt, $z.src(), $z.name() $(, $a)*) };
}

/// A C function's 0, or its failure that has set the text
fn told(rc: c_int) -> Done {
    if rc == 0 { Ok(()) } else { Err(Told) }
}

// ---- memory of the C library

/// `n` elements. Only for types that may be all zeros, which the elements are at first
struct Array<T> {
    p: *mut T,
    n: usize,
}

impl<T> Array<T> {
    fn new(n: usize) -> Done<Self> {
        // SAFETY: calloc checks the product
        unsafe {
            let p = calloc(n, size_of::<T>()).cast::<T>();
            if p.is_null() {
                return fail!(c"out of memory");
            }
            Ok(Array { p, n })
        }
    }
}

impl<T> Deref for Array<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        if self.p.is_null() {
            return &[];
        }
        // SAFETY: calloc's n elements, valid from the start
        unsafe { slice::from_raw_parts(self.p, self.n) }
    }
}

impl<T> DerefMut for Array<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        if self.p.is_null() {
            return &mut [];
        }
        // SAFETY: as deref
        unsafe { slice::from_raw_parts_mut(self.p, self.n) }
    }
}

impl<T> Drop for Array<T> {
    fn drop(&mut self) {
        // SAFETY: calloc's or null, freed once
        unsafe { free(self.p.cast()) }
    }
}

/// Bytes that only grow, not set to anything
struct Scratch {
    p: *mut u8,
    cap: usize,
}

impl Scratch {
    const NEW: Scratch = Scratch {
        p: null_mut(),
        cap: 0,
    };

    fn grow(&mut self, n: usize) -> Done {
        if self.cap < n {
            // SAFETY: null or realloc's own; on failure the old block stays
            let p = unsafe { realloc(self.p.cast(), n) };
            if p.is_null() {
                // SAFETY: a format with no argument
                return unsafe { fail!(c"out of memory") };
            }
            (self.p, self.cap) = (p.cast(), n);
        }
        Ok(())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // SAFETY: realloc's or null, freed once
        unsafe { free(self.p.cast()) }
    }
}

/// A thread's zstd context, made when first used, and its scratch for compressed bytes
struct Decoder {
    input: Scratch,
    d: *mut DCtx,
}

impl Decoder {
    const NEW: Decoder = Decoder {
        input: Scratch::NEW,
        d: null_mut(),
    };

    fn context(&mut self) -> Done<*mut DCtx> {
        // SAFETY: plain calls
        unsafe {
            if self.d.is_null() {
                self.d = ZSTD_createDCtx();
            }
            if self.d.is_null() {
                return fail!(c"out of memory");
            }
        }
        Ok(self.d)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: zstd's own or null, which it takes
        unsafe { ZSTD_freeDCtx(self.d) };
    }
}

// ---- the tables

/// NxNcz. The store is first: its callbacks get the NCZ back from it
#[repr(C)]
pub struct Ncz {
    store: Store,
    /// The NCZ in its container: the file, where it begins, its size
    fd: c_int,
    at: u64,
    size: u64,
    /// Its entry's name and its container's file name, for messages
    name: [c_char; 0x100],
    src: [c_char; 1024],
    map: Map,
    /// Solid, once unpacked: the body in a temporary file (else -1). `tmp_path`: still to delete, where a file cannot go while open
    tmp: c_int,
    tmp_path: [c_char; 1200],
    /// The block caches' key: a closed NCZ's blocks are never taken for another's
    uid: u64,
}
static NEXT_UID: AtomicU64 = AtomicU64::new(1);

impl Ncz {
    fn src(&self) -> *const c_char {
        self.src.as_ptr()
    }

    fn name(&self) -> *const c_char {
        self.name.as_ptr()
    }

    /// Sets the error text
    fn refused(&self, why: Refused) -> Told {
        // SAFETY: each call has the arguments its format names
        let r: Done = unsafe {
            match why {
                Xts => bad!(
                    self,
                    c"%s: %s has an AES-XTS range, which no game's content uses: the file is damaged"
                ),
                Type(t) => bad!(
                    self,
                    c"%s: %s has a range of unknown encryption type %llu: the file is damaged",
                    t
                ),
                BadRange => bad!(self, c"%s: %s has a bad range table: the file is damaged"),
                Gap(off) => bad!(
                    self,
                    c"%s: %s has a gap or an overlap in its range table at %#llx: the file is damaged",
                    off
                ),
                NoBody => bad!(self, c"%s: %s has no compressed bytes: the file is damaged"),
                BlockLayout(version, kind) => bad!(
                    self,
                    c"%s: %s uses block layout %u.%u, which cannot be read here: compress the game again with nsz",
                    c_uint::from(version),
                    c_uint::from(kind)
                ),
                BlockSize(exp) => {
                    let what = match exp {
                        31.. => c"very large",
                        21.. => c"large",
                        _ => c"small",
                    };
                    bad!(
                        self,
                        c"%s: %s uses %s blocks, more than this importer reads (16 MiB): compress the game again with a smaller block size",
                        what.as_ptr()
                    )
                }
                Mismatch => bad!(
                    self,
                    c"%s: %s: its block table does not match its range table: the file is damaged"
                ),
                TableCut => bad!(self, c"%s: %s: its block table is cut off"),
                NoData => bad!(
                    self,
                    c"%s: %s is cut off: no compressed data after its tables"
                ),
                BadBlock(i, stored, len) => bad!(
                    self,
                    c"%s: %s: block %u claims %u bytes for %llu: the file is damaged",
                    i,
                    stored,
                    len
                ),
                Cut(need) => bad!(
                    self,
                    c"%s: %s is cut off: its blocks need %llu bytes, %llu are there",
                    need,
                    self.size
                ),
            }
        };
        r.err().unwrap_or(Told)
    }

    /// The NCZ's bytes at `off`
    /// # Safety
    /// `p` writable for `n` bytes.
    unsafe fn read(&self, p: *mut u8, n: usize, off: u64) -> Done {
        told(unsafe { nx_pread_all(self.fd, p.cast(), n, self.at.wrapping_add(off)) })
    }

    /// Reads and checks the tables
    fn load(&mut self) -> Done {
        let size = self.size;
        // SAFETY: each call has the arguments its format names, and each read the room it asks for
        unsafe {
            let mut file = 0;
            if nx_file_size(self.fd, self.src(), &mut file) != 0
                || file < self.at
                || size > file - self.at
            {
                return bad!(self, c"%s: %s lies outside the file: the file is cut off");
            }
            if size < HEAD + 0x10 {
                return bad!(
                    self,
                    c"%s: %s is too small for a compressed NCA: the file is cut off or damaged"
                );
            }
            let mut head = [[0u8; 8]; 2];
            self.read(head.as_mut_ptr().cast(), 0x10, HEAD)?;
            let [magic, count] = head;
            if &magic == b"NCZSECT2" {
                return bad!(
                    self,
                    c"%s: %s uses a newer NCZ layout (NCZSECT2) that cannot be read here: compress the game again with nsz"
                );
            }
            if &magic != b"NCZSECTN" {
                return bad!(
                    self,
                    c"%s: %s is not a compressed NCA (no NCZSECTN at 0x4000): the file is damaged"
                );
            }
            let n = u64::from_le_bytes(count);
            if n == 0 || n > MAX_RANGES || HEAD + 0x10 + 0x40 * n > size {
                return bad!(
                    self,
                    c"%s: %s has a bad range table (%llu ranges): the file is damaged",
                    n
                );
            }
            let tab = Array::<RawRange>::new(n as usize)?;
            self.map.ranges = Array::new(n as usize + 1)?;
            self.map.keys = Array::new(n as usize)?;
            self.read(tab.p.cast(), 0x40 * n as usize, HEAD + 0x10)?;
            let read = read_ranges(&tab, &mut self.map.ranges, &mut self.map.keys);
            // fewer than there is room for, never more
            (self.map.ranges.n, self.map.keys.n, self.map.nca) =
                read.map_err(|why| self.refused(why))?;
            self.map.data = HEAD + 0x10 + 0x40 * n;
            if !self.map.keys.is_empty() {
                self.map.aes = Array::new(self.map.keys.len())?;
            }
            for (a, k) in self.map.aes.iter_mut().zip(self.map.keys.iter()) {
                *a = Aes::new(k);
            }
            let mut b = RawBlocks::default();
            let left = (size - self.map.data).min(size_of::<RawBlocks>() as u64);
            self.read((&raw mut b).cast(), left as usize, self.map.data)?;
            let head = self.map.block_head(&b, size);
            head.map_err(|why| self.refused(why))?;
            if self.map.nblocks != 0 {
                let blocks = self.map.nblocks as usize;
                self.map.block_stored = Array::new(blocks)?;
                self.map.block_off = Array::new(blocks)?;
                let table = self.map.data - 4 * blocks as u64;
                self.read(self.map.block_stored.p.cast(), 4 * blocks, table)?;
                let placed = self.map.place_blocks(size);
                placed.map_err(|why| self.refused(why))?;
            }
        }
        self.store = Store {
            size: self.map.nca,
            raw: Some(st_raw),
            plain: Some(st_plain),
            unit_end: Some(st_unit_end),
        };
        Ok(())
    }

    /// Block `b` decompressed into `dst`
    /// # Safety
    /// `dst` writable for `b.len` bytes.
    unsafe fn decode(&self, b: &Block, dst: *mut u8, dec: &mut Decoder) -> Done {
        let (want, stored) = (b.len as usize, b.stored as usize);
        // SAFETY: the caller's dst, and a scratch of the stored size
        unsafe {
            if stored == want {
                return self.read(dst, want, b.off); // stored as it was: compressing it saved nothing
            }
            dec.input.grow(stored)?;
            self.read(dec.input.p, stored, b.off)?;
            let r = ZSTD_decompressDCtx(dec.context()?, dst, want, dec.input.p, stored);
            if r != want {
                let why = match ZSTD_isError(r) {
                    0 => c"too short".as_ptr(),
                    _ => ZSTD_getErrorName(r),
                };
                return bad!(
                    self,
                    c"%s: %s: block %u does not decompress (%s): the file is damaged",
                    b.index,
                    why
                );
            }
        }
        Ok(())
    }

    /// The body's bytes [p, p + len), which lie in it
    /// # Safety
    /// `buf` writable for `len` bytes.
    unsafe fn body_read(&self, mut p: u64, mut buf: *mut u8, mut len: usize) -> Done {
        // SAFETY: every piece is at most what is left of the caller's len; the cache is this thread's
        unsafe {
            if self.tmp >= 0 {
                return told(nx_pread_all(self.tmp, buf.cast(), len, p)); // solid, unpacked
            }
            if self.map.nblocks == 0 {
                return bad!(self, c"%s: %s is read before it was unpacked");
            }
            let t = &mut *cache()?;
            while len != 0 {
                let Some((b, k)) = self.map.block(p, len) else {
                    return Err(Told); // not reached: the callers have checked the range
                };
                if k == b.len as usize {
                    self.decode(&b, buf, &mut t.dec)?; // a whole block: straight into the caller's buffer
                } else {
                    if t.uid != self.uid || t.block != b.index {
                        t.out.grow(b.len as usize)?;
                        t.block = u32::MAX;
                        self.decode(&b, t.out.p, &mut t.dec)?;
                        (t.uid, t.block) = (self.uid, b.index);
                    }
                    buf.copy_from_nonoverlapping(t.out.p.add(b.at as usize), k);
                }
                buf = buf.add(k);
                p += k as u64;
                len -= k;
            }
        }
        Ok(())
    }

    /// `buf` holds the body's bytes of NCA [off, off + len), off >= 0x4000: encrypted as the NCA has them
    /// # Safety
    /// `buf` has `len` bytes, all written.
    unsafe fn encrypt(&self, off: u64, buf: *mut u8, len: usize) {
        let buf = unsafe { slice::from_raw_parts_mut(buf, len) };
        encrypt(&self.map.ranges, &self.map.aes, off, buf);
    }
}

/// Reads and checks the tables: 0 ok
/// # Safety
/// `out` writable, `c` an open container and `e` an entry of it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_ncz_open(
    out: *mut *mut Ncz,
    c: *const Container,
    e: *const Entry,
) -> c_int {
    // SAFETY: the caller's; a zeroed Ncz is a valid one, and it is the only one of it until it is given out
    unsafe {
        *out = null_mut();
        let p = calloc(1, size_of::<Ncz>()).cast::<Ncz>();
        if p.is_null() {
            nx_err(c"out of memory".as_ptr());
            return -1;
        }
        let z = &mut *p;
        (z.fd, z.at, z.size, z.tmp) = ((*c).fd, (*e).off, (*e).size, -1);
        z.uid = NEXT_UID.fetch_add(1, Ordering::SeqCst);
        let path = (&raw const (*c).path).cast::<c_char>();
        let mut dirs = CStr::from_ptr(path).to_bytes().iter();
        let leaf = dirs
            .rposition(|b| matches!(b, b'/' | b'\\'))
            .map_or(0, |i| i + 1);
        for (to, from) in [
            (&mut z.name[..], (&raw const (*e).name).cast()),
            (&mut z.src[..], path.add(leaf)),
        ] {
            snprintf(to.as_mut_ptr(), to.len(), c"%s".as_ptr(), from);
        }
        if z.load().is_err() {
            nx_ncz_close(p);
            return -1;
        }
        *out = p;
        0
    }
}

/// Also deletes its temporary file
/// # Safety
/// `z` null or from nx_ncz_open, not used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_ncz_close(z: *mut Ncz) {
    // SAFETY: the caller's; the NCZ's own descriptor, tables and memory, given up here
    unsafe {
        if z.is_null() {
            return;
        }
        if (*z).tmp >= 0 {
            close((*z).tmp);
        }
        if (*z).tmp_path[0] != 0 {
            unlink((*z).tmp_path.as_ptr());
        }
        ptr::drop_in_place(z);
        free(z.cast());
    }
}

/// # Safety
/// `z` from nx_ncz_open.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_ncz_store(z: *mut Ncz) -> *mut Store {
    z.cast()
}

/// # Safety
/// `z` from nx_ncz_open.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_ncz_solid(z: *const Ncz) -> c_int {
    unsafe { ((*z).map.nblocks == 0).into() }
}

/// The bytes of its body (what nx_ncz_prepare decompresses)
/// # Safety
/// `z` from nx_ncz_open.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_ncz_body(z: *const Ncz) -> u64 {
    unsafe { (*z).map.body() }
}

/// 1 when every encrypted range has this key
/// # Safety
/// `z` from nx_ncz_open, `key` 16 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_ncz_keys(z: *const Ncz, key: *const [u8; 16]) -> c_int {
    // SAFETY: the caller's
    let (keys, key) = unsafe { (&(*z).map.keys, &*key) };
    keys.iter().all(|k| k == key).into()
}

// ---- blocks

/// A thread's last decompressed block (by NCZ uid and block index) and its scratch; freed when the thread ends (pthread key) or by nx_ncz_thread_done
struct Cache {
    uid: u64,
    block: u32,
    out: Scratch,
    dec: Decoder,
}

unsafe extern "C" fn cache_free(p: *mut c_void) {
    let t = p.cast::<Cache>();
    // SAFETY: cache()'s, given up by its thread
    unsafe {
        ptr::drop_in_place(t);
        free(p);
    }
}

/// The caches' pthread key, made once. None: there is none to have
fn cache_key() -> Option<Key> {
    /// The key + 1, 0 before there is one
    static KEY: AtomicUsize = AtomicUsize::new(0);
    let known = KEY.load(Ordering::Acquire);
    if known != 0 {
        return Some((known - 1) as Key);
    }
    let mut k = 0;
    // SAFETY: a key of our own; a thread that made one too late gives it back
    unsafe {
        if pthread_key_create(&mut k, cache_free) != 0 {
            return None;
        }
        let won = KEY.compare_exchange(0, k as usize + 1, Ordering::AcqRel, Ordering::Acquire);
        match won {
            Ok(_) => Some(k),
            Err(other) => {
                pthread_key_delete(k);
                Some((other - 1) as Key)
            }
        }
    }
}

fn cache() -> Done<*mut Cache> {
    // SAFETY: the key's value is this thread's own cache or null
    unsafe {
        let Some(key) = cache_key() else {
            return fail!(c"out of memory");
        };
        let mut t = pthread_getspecific(key).cast::<Cache>();
        if t.is_null() {
            t = malloc(size_of::<Cache>()).cast();
            if t.is_null() {
                return fail!(c"out of memory");
            }
            t.write(Cache {
                uid: 0,
                block: u32::MAX,
                out: Scratch::NEW,
                dec: Decoder::NEW,
            });
            if pthread_setspecific(key, t.cast()) != 0 {
                cache_free(t.cast());
                return fail!(c"out of memory");
            }
        }
        Ok(t)
    }
}

/// Frees this thread's block cache (the writer's threads free theirs when they end)
#[unsafe(no_mangle)]
pub extern "C" fn nx_ncz_thread_done() {
    let Some(key) = cache_key() else {
        return;
    };
    // SAFETY: this thread's own cache, which it no longer has afterwards
    unsafe {
        let t = pthread_getspecific(key);
        if !t.is_null() {
            pthread_setspecific(key, null());
            cache_free(t);
        }
    }
}

// ---- the store

unsafe extern "C" fn st_raw(
    s: *mut Store,
    mut off: u64,
    buf: *mut c_void,
    mut len: usize,
) -> c_int {
    let mut buf = buf.cast::<u8>();
    // SAFETY: the store is the start of its Ncz; buf has the caller's len bytes
    unsafe {
        let z = &*s.cast::<Ncz>();
        if off > z.map.nca || len as u64 > z.map.nca - off {
            nx_err(
                c"%s: read past the end of %s (%#llx + %zu)".as_ptr(),
                z.src(),
                z.name(),
                off,
                len,
            );
            return -1;
        }
        if off < HEAD {
            // the header copy
            let k = (len as u64).min(HEAD - off) as usize;
            if z.read(buf, k, off).is_err() {
                return -1;
            }
            buf = buf.add(k);
            off += k as u64;
            len -= k;
        }
        if len == 0 {
            return 0;
        }
        if z.body_read(off - HEAD, buf, len).is_err() {
            return -1;
        }
        z.encrypt(off, buf, len);
    }
    0
}

/// The decrypted bytes the reader wants, when the range lies in one of the NCZ's ranges with this key and counter: its body bytes are those already
unsafe extern "C" fn st_plain(
    s: *mut Store,
    key: *const [u8; 16],
    tmpl: *const [u8; 16],
    off: u64,
    buf: *mut c_void,
    len: usize,
) -> c_int {
    // SAFETY: as st_raw; the counter is the first 8 of the template's 16 bytes
    unsafe {
        let z = &*s.cast::<Ncz>();
        if !z.map.is_plain(&*key, &*tmpl.cast(), off, len as u64) {
            return 0;
        }
        match z.body_read(off - HEAD, buf.cast(), len) {
            Ok(()) => 1,
            Err(Told) => -1,
        }
    }
}

unsafe extern "C" fn st_unit_end(s: *mut Store, off: u64) -> u64 {
    // SAFETY: as st_raw
    let m = unsafe { &(*s.cast::<Ncz>()).map };
    if m.nblocks == 0 || off <= HEAD || off >= m.nca {
        return off;
    }
    let inside = (1 << m.block_exp) - 1;
    (HEAD + ((off - HEAD + inside) & !inside)).min(m.nca)
}

// ---- unpacking (solid) and checking (block)

fn stopped() -> Done {
    // SAFETY: nximport.c's flag; a format with no argument
    unsafe {
        if nx_stop.load(Ordering::SeqCst) != 0 {
            return fail!(c"the import was stopped");
        }
    }
    Ok(())
}

/// Sleeps on `cv` until `ready`, which reads what `mu` guards
/// # Safety
/// Both set up, `mu` locked by this thread.
unsafe fn wait(cv: *mut Pthread, mu: *mut Pthread, ready: impl Fn() -> bool) {
    while !ready() {
        // SAFETY: the caller's
        unsafe { pthread_cond_wait(cv, mu) };
    }
}

/// Solid: the calling thread decompresses each slot of the body and writes it to the temporary file; a second thread encrypts it again and hashes it,
/// in order. A slot is the caller's until it is put, then the hasher's until it is got
struct Unpack {
    ncz: *const Ncz,
    sha: Sha256,
    mu: Pthread,
    cv: Pthread,
    slot: [UnpackSlot; UNPACK_SLOTS as usize],
    /// Slots filled by the decompressor / hashed; end: no more slots
    put: u64,
    got: u64,
    end: bool,
}
struct UnpackSlot {
    buf: *mut u8,
    len: usize,
    p: u64,
}
const UNPACK_SLOTS: u64 = 4;

/// The slot of the i-th piece
/// # Safety
/// `u` an Unpack.
unsafe fn unpack_slot(u: *mut Unpack, i: u64) -> *mut UnpackSlot {
    let first = unsafe { &raw mut (*u).slot }.cast::<UnpackSlot>();
    first.wrapping_add((i % UNPACK_SLOTS) as usize)
}

unsafe extern "C" fn unpack_hasher(arg: *mut c_void) -> *mut c_void {
    let u = arg.cast::<Unpack>();
    // SAFETY: the Unpack outlives this thread; put, got and end are used under its lock, the hash by this thread alone
    unsafe {
        let (mu, cv) = (&raw mut (*u).mu, &raw mut (*u).cv);
        pthread_mutex_lock(mu);
        loop {
            wait(cv, mu, || (*u).got != (*u).put || (*u).end);
            if (*u).got == (*u).put {
                break;
            }
            let s = unpack_slot(u, (*u).got);
            pthread_mutex_unlock(mu);
            (*(*u).ncz).encrypt(HEAD + (*s).p, (*s).buf, (*s).len);
            nx_sha256_update(&raw mut (*u).sha, (*s).buf, (*s).len);
            pthread_mutex_lock(mu);
            (*u).got += 1;
            pthread_cond_broadcast(cv);
        }
        pthread_mutex_unlock(mu);
    }
    null_mut()
}

/// Whether the body file behaves as on storage that refuses writes to a file unlinked while open
static TEST_REFUSES: AtomicI32 = AtomicI32::new(0);

/// For the tests only (nx_internal.h, issue #829)
#[unsafe(no_mangle)]
pub extern "C" fn nx_ncz_test_unlinked_refuses(on: c_int) {
    TEST_REFUSES.store(on, Ordering::Relaxed);
}

/// A write to the body file just unlinked: whether it goes through. Android's FUSE for shared storage on some phones refuses every write to a file unlinked
/// while open (ENOENT at the first write: a Retroid Pocket 5 on Android 13, issue #829, where every solid .nsz stopped the import at once)
#[cfg(not(windows))]
fn unlinked_writes(fd: c_int) -> bool {
    if TEST_REFUSES.load(Ordering::Relaxed) != 0 {
        return false;
    }
    loop {
        // SAFETY: one byte; the body's first, written over by the body
        let k = unsafe { pwrite(fd, c"".as_ptr().cast(), 1, 0) };
        // SAFETY: this thread's errno
        if k >= 0 || unsafe { *errno() } != EINTR {
            return k == 1;
        }
    }
}

impl Ncz {
    /// The temporary file of the body, in `dir` (made when missing)
    /// # Safety
    /// `dir` a C string.
    unsafe fn body_file(&mut self, dir: *const c_char) -> Done<c_int> {
        // SAFETY: C strings, and the arguments each format names
        unsafe {
            #[cfg(windows)]
            let made = _mkdir(dir);
            #[cfg(not(windows))]
            let made = mkdir(dir, 0o700);
            if made != 0 && *errno() != EEXIST {
                return fail!(
                    c"cannot make the folder for unpacking %s: %s: %s",
                    self.src(),
                    dir,
                    strerror(*errno())
                );
            }
            snprintf(
                self.tmp_path.as_mut_ptr(),
                self.tmp_path.len(),
                c"%s/%.40s.body".as_ptr(),
                dir,
                self.name(),
            );
            let fd = self.create(dir)?;
            // gone from the folder already: its space comes back when it is closed, even if the app is killed. Where a file unlinked while open cannot be
            // written (unlinked_writes), it is made again and keeps its name: nx_ncz_close deletes it, and the app the folder an import it did not live to
            // finish left
            #[cfg(not(windows))]
            if unlink(self.tmp_path.as_ptr()) == 0 {
                if !unlinked_writes(fd) {
                    close(fd);
                    return self.create(dir);
                }
                self.tmp_path[0] = 0;
            }
            Ok(fd)
        }
    }

    /// Makes the file `tmp_path` names
    /// # Safety
    /// `dir` a C string.
    unsafe fn create(&mut self, dir: *const c_char) -> Done<c_int> {
        // SAFETY: C strings, and the arguments the format names
        unsafe {
            let fd = open(self.tmp_path.as_ptr(), CREATE, 0o600 as c_int);
            if fd < 0 {
                self.tmp_path[0] = 0;
                return fail!(
                    c"cannot unpack %s into %s: %s",
                    self.src(),
                    dir,
                    strerror(*errno())
                );
            }
            Ok(fd)
        }
    }
}

/// A solid NCZ's zstd stream, read from the file 1 MiB at a time
struct Stream {
    dec: Decoder,
    input: InBuffer,
    /// What is still to read, from the NCZ's start
    at: u64,
    end: u64,
}

impl Stream {
    const PIECE: usize = 1 << 20;

    fn new(z: &Ncz) -> Done<Stream> {
        let mut dec = Decoder::NEW;
        dec.input.grow(Self::PIECE)?;
        let d = dec.context()?;
        // SAFETY: the context just made; a format with no argument
        unsafe {
            if ZSTD_isError(ZSTD_DCtx_setParameter(d, ZSTD_D_WINDOW_LOG_MAX, WINDOW_LOG)) != 0 {
                return fail!(c"zstd: cannot set the window limit");
            }
        }
        let input = InBuffer {
            src: dec.input.p,
            size: 0,
            pos: 0,
        };
        Ok(Stream {
            dec,
            input,
            at: z.map.data,
            end: z.size,
        })
    }

    /// One step of the decompressor into `out`: what it says. None: the file has no more
    /// # Safety
    /// `out` a buffer with room.
    unsafe fn step(&mut self, z: &Ncz, out: &mut OutBuffer) -> Done<Option<usize>> {
        // SAFETY: the scratch has PIECE bytes
        unsafe {
            if self.input.pos == self.input.size {
                if self.at == self.end {
                    return Ok(None);
                }
                let k = (self.end - self.at).min(Self::PIECE as u64);
                z.read(self.dec.input.p, k as usize, self.at)?;
                self.at += k;
                (self.input.size, self.input.pos) = (k as usize, 0);
            }
            Ok(Some(ZSTD_decompressStream(
                self.dec.d,
                out,
                &mut self.input,
            )))
        }
    }
}

/// Fills the slots with the body, writes it into `fd` (-1: it is only hashed) and gives the slots to the hasher, which `hasher` holds once it runs
/// # Safety
/// `u` set up with its lock; `tick` callable with `user`; `dir` a C string when there is a file.
unsafe fn unpack_body(
    z: &Ncz,
    u: *mut Unpack,
    st: &mut Stream,
    fd: c_int,
    dir: *const c_char,
    hasher: &mut Option<usize>,
    (tick, user): (Tick, *mut c_void),
) -> Done {
    // SAFETY: put and got are used under the lock, a slot only while it is the caller's; each call has the arguments its format names
    unsafe {
        let (mu, cv) = (&raw mut (*u).mu, &raw mut (*u).cv);
        // the NCA's first bytes, then the body
        let head = (*unpack_slot(u, 0)).buf;
        z.read(head, HEAD as usize, 0)?;
        nx_sha256_init(&raw mut (*u).sha);
        nx_sha256_update(&raw mut (*u).sha, head, HEAD as usize);
        (*u).ncz = z;
        let mut th = 0;
        if pthread_create(&mut th, null(), unpack_hasher, u.cast()) != 0 {
            return fail!(c"cannot create a thread: %s", strerror(*errno()));
        }
        *hasher = Some(th);
        let body = z.map.body();
        let (mut done, mut last) = (0, 1);
        while done < body {
            stopped()?;
            pthread_mutex_lock(mu);
            wait(cv, mu, || (*u).put - (*u).got != UNPACK_SLOTS);
            let s = unpack_slot(u, (*u).put);
            pthread_mutex_unlock(mu);
            let mut out = OutBuffer {
                dst: (*s).buf,
                size: (body - done).min(SLOT) as usize,
                pos: 0,
            };
            while out.pos < out.size {
                let Some(r) = st.step(z, &mut out)? else {
                    break;
                };
                if ZSTD_isError(r) != 0 {
                    if ZSTD_getErrorCode(r) == ZSTD_ERROR_WINDOW_TOO_LARGE {
                        return bad!(
                            z,
                            c"%s: %s was compressed with a zstd window larger than 128 MiB, more than an import can hold: compress the game again with nsz's default level"
                        );
                    }
                    return bad!(
                        z,
                        c"%s: %s does not decompress (%s at %llu of %llu bytes): the file is damaged",
                        ZSTD_getErrorName(r),
                        done + out.pos as u64,
                        body
                    );
                }
                last = r;
            }
            if out.pos < out.size {
                return bad!(
                    z,
                    c"%s is cut off: %s ends after %llu of its %llu bytes",
                    done + out.pos as u64,
                    body
                );
            }
            ((*s).p, (*s).len) = (done, out.pos);
            if fd >= 0 && nx_pwrite_all(fd, (*s).buf.cast(), out.pos, done) != 0 {
                return fail!(
                    c"unpacking %s: cannot write into %s: %s",
                    z.src(),
                    dir,
                    strerror(*errno())
                );
            }
            done += out.pos as u64;
            pthread_mutex_lock(mu);
            (*u).put += 1;
            pthread_cond_broadcast(cv);
            pthread_mutex_unlock(mu);
            if let Some(tick) = tick {
                tick(user, out.pos as u64);
            }
        }
        // the stream must end here: a frame not finished is a cut-off file, more bytes out of it a damaged one
        let mut one = 0;
        while last != 0 {
            let mut out = OutBuffer {
                dst: &mut one,
                size: 1,
                pos: 0,
            };
            let Some(r) = st.step(z, &mut out)? else {
                return bad!(z, c"%s is cut off: %s's compressed data ends early");
            };
            if ZSTD_isError(r) != 0 {
                return bad!(
                    z,
                    c"%s: %s does not decompress at its end (%s): the file is damaged",
                    ZSTD_getErrorName(r)
                );
            }
            if out.pos != 0 {
                return bad!(
                    z,
                    c"%s: %s holds more data than its range table says: the file is damaged"
                );
            }
            last = r;
        }
        Ok(())
    }
}

/// # Safety
/// `dir` null (the body is only hashed: nximport_cli check) or a C string; `tick` callable with `user`.
unsafe fn unpack(
    z: &mut Ncz,
    dir: *const c_char,
    sha: *mut [u8; 32],
    tick: (Tick, *mut c_void),
) -> Done {
    // SAFETY: an Unpack of zeros is a valid one. It stays where it is while the hasher runs, which is joined before anything of it goes
    unsafe {
        let u = calloc(1, size_of::<Unpack>()).cast::<Unpack>();
        if u.is_null() {
            return fail!(c"out of memory");
        }
        let (mu, cv) = (&raw mut (*u).mu, &raw mut (*u).cv);
        pthread_mutex_init(mu, null());
        pthread_cond_init(cv, null());
        let (mut fd, mut hasher) = (-1, None);
        let mut run = || -> Done {
            for i in 0..UNPACK_SLOTS {
                let buf = malloc(SLOT as usize);
                if buf.is_null() {
                    return fail!(c"out of memory");
                }
                (*unpack_slot(u, i)).buf = buf.cast();
            }
            let mut st = Stream::new(z)?;
            if !dir.is_null() {
                fd = z.body_file(dir)?;
            }
            unpack_body(z, u, &mut st, fd, dir, &mut hasher, tick)
        };
        let done = run();
        if let Some(th) = hasher {
            // it hashes what was put, then ends
            pthread_mutex_lock(mu);
            (*u).end = true;
            pthread_cond_broadcast(cv);
            pthread_mutex_unlock(mu);
            pthread_join(th, null_mut());
        }
        if done.is_ok() {
            nx_sha256_final(&raw mut (*u).sha, sha);
            z.tmp = fd;
        } else {
            if fd >= 0 {
                close(fd);
            }
            if z.tmp_path[0] != 0 {
                unlink(z.tmp_path.as_ptr());
                z.tmp_path[0] = 0;
            }
        }
        for i in 0..UNPACK_SLOTS {
            free((*unpack_slot(u, i)).buf.cast());
        }
        pthread_mutex_destroy(mu);
        pthread_cond_destroy(cv);
        free(u.cast());
        done
    }
}

/// Block: worker threads decompress groups of consecutive blocks into a ring; the calling thread encrypts each group again and hashes it, in order.
/// A group's slot is its worker's from the claim until it is read, then the caller's
struct Check {
    ncz: *const Ncz,
    mu: Pthread,
    cv_work: Pthread,
    cv_main: Pthread,
    slot: Array<CheckSlot>,
    /// A group's bytes, the last one's fewer
    group: u64,
    groups: u32,
    claim: u32,
    done: u32,
    stop: bool,
}
struct CheckSlot {
    buf: *mut u8,
    len: usize,
    /// Under the lock; the rest is the slot's owner's
    read: bool,
    failed: bool,
    err: [c_char; 512],
}

/// The slot of group `g`
/// # Safety
/// `b` a Check with its slots.
unsafe fn check_slot(b: *mut Check, g: u32) -> *mut CheckSlot {
    // SAFETY: the array itself does not change while the workers run
    let (p, n) = unsafe { ((*b).slot.p, (*b).slot.n) };
    p.wrapping_add((g as usize).checked_rem(n).unwrap_or(0))
}

/// Group `g`'s blocks into its slot
/// # Safety
/// `s` this thread's, with room for a group.
unsafe fn read_group(z: &Ncz, p: u64, len: u64, s: *mut CheckSlot, dec: &mut Decoder) {
    // SAFETY: every block is one of the group's, which the buffer holds
    unsafe {
        ((*s).len, (*s).failed) = (len as usize, false);
        let mut at = 0;
        while at < len as usize {
            let Some((b, k)) = z.map.block(p + at as u64, len as usize - at) else {
                break; // not reached: a group ends with the body
            };
            if z.decode(&b, (*s).buf.add(at), dec).is_err() {
                (*s).failed = true;
                let err = (&raw mut (*s).err).cast();
                snprintf(err, 512, c"%s".as_ptr(), nximport_last_error());
                return;
            }
            at += k;
        }
    }
}

unsafe extern "C" fn check_worker(arg: *mut c_void) -> *mut c_void {
    let b = arg.cast::<Check>();
    let mut dec = Decoder::NEW;
    // SAFETY: the Check outlives this thread; claim, done, stop and read are used under its lock
    unsafe {
        let (mu, cv) = (&raw mut (*b).mu, &raw mut (*b).cv_work);
        pthread_mutex_lock(mu);
        loop {
            let free = || ((*b).claim - (*b).done) as usize != (*b).slot.n;
            wait(cv, mu, || {
                (*b).stop || ((*b).claim != (*b).groups && free())
            });
            if (*b).stop || (*b).claim == (*b).groups {
                break;
            }
            let g = (*b).claim;
            (*b).claim += 1;
            let s = check_slot(b, g);
            pthread_mutex_unlock(mu);
            let z = &*(*b).ncz;
            let p = u64::from(g) * (*b).group;
            read_group(z, p, (z.map.body() - p).min((*b).group), s, &mut dec);
            pthread_mutex_lock(mu);
            (*s).read = true;
            pthread_cond_broadcast(&raw mut (*b).cv_main);
        }
        pthread_mutex_unlock(mu);
    }
    null_mut()
}

/// The groups in order, as the workers read them
/// # Safety
/// `b` with its workers running; `tick` callable with `user`.
unsafe fn check_groups(
    z: &Ncz,
    b: *mut Check,
    h: &mut Sha256,
    (tick, user): (Tick, *mut c_void),
) -> Done {
    // SAFETY: as check_worker; a slot that is read is this thread's until `done` counts it
    unsafe {
        let mu = &raw mut (*b).mu;
        for g in 0..(*b).groups {
            let s = check_slot(b, g);
            pthread_mutex_lock(mu);
            wait(&raw mut (*b).cv_main, mu, || (*s).read);
            pthread_mutex_unlock(mu);
            if (*s).failed {
                return fail!(c"%s", (&raw const (*s).err).cast::<c_char>());
            }
            stopped()?;
            z.encrypt(HEAD + u64::from(g) * (*b).group, (*s).buf, (*s).len);
            nx_sha256_update(h, (*s).buf, (*s).len);
            if let Some(tick) = tick {
                tick(user, (*s).len as u64);
            }
            pthread_mutex_lock(mu);
            (*s).read = false;
            (*b).done += 1;
            pthread_cond_broadcast(&raw mut (*b).cv_work);
            pthread_mutex_unlock(mu);
        }
    }
    Ok(())
}

/// # Safety
/// `b` with its lock, which stays where it is; `tick` callable with `user`.
unsafe fn check_with(
    z: &Ncz,
    b: *mut Check,
    sha: *mut [u8; 32],
    tick: (Tick, *mut c_void),
) -> Done {
    // SAFETY: the workers are joined before this returns
    unsafe {
        let mut want = nx_threads();
        let nslot = ((2 * want) as u32 as u64)
            .min(RING_BYTES.checked_div((*b).group).unwrap_or(0))
            .max(2);
        want = want.min(nslot as c_int);
        (*b).slot = Array::new(nslot as usize)?;
        let mut threads = Array::<usize>::new(want as usize)?;
        for s in (*b).slot.iter_mut() {
            s.buf = malloc((*b).group as usize).cast();
            if s.buf.is_null() {
                return fail!(c"out of memory");
            }
        }
        let head = (*check_slot(b, 0)).buf;
        z.read(head, HEAD as usize, 0)?;
        let mut h = MaybeUninit::uninit();
        nx_sha256_init(h.as_mut_ptr());
        let h = h.assume_init_mut();
        nx_sha256_update(h, head, HEAD as usize);
        let mut up = 0;
        for t in threads.iter_mut() {
            if pthread_create(t, null(), check_worker, b.cast()) != 0 {
                break;
            }
            up += 1;
        }
        if up == 0 {
            return fail!(c"cannot create a thread: %s", strerror(*errno()));
        }
        let done = check_groups(z, b, h, tick);
        pthread_mutex_lock(&raw mut (*b).mu);
        (*b).stop = true;
        pthread_cond_broadcast(&raw mut (*b).cv_work);
        pthread_mutex_unlock(&raw mut (*b).mu);
        for t in threads.iter().take(up) {
            pthread_join(*t, null_mut());
        }
        if done.is_ok() {
            nx_sha256_final(h, sha);
        }
        done
    }
}

/// # Safety
/// `tick` callable with `user`.
unsafe fn check_blocks(z: &Ncz, sha: *mut [u8; 32], tick: (Tick, *mut c_void)) -> Done {
    let group = (1 << z.map.block_exp).max(SLOT);
    let mut b = Check {
        ncz: z,
        mu: Pthread([0; 8]),
        cv_work: Pthread([0; 8]),
        cv_main: Pthread([0; 8]),
        slot: Array {
            p: null_mut(),
            n: 0,
        },
        group,
        groups: z.map.body().div_ceil(group) as u32,
        claim: 0,
        done: 0,
        stop: false,
    };
    let b = &raw mut b;
    // SAFETY: b does not move from here on, and no thread uses it after check_with
    unsafe {
        pthread_mutex_init(&raw mut (*b).mu, null());
        pthread_cond_init(&raw mut (*b).cv_work, null());
        pthread_cond_init(&raw mut (*b).cv_main, null());
        let done = check_with(z, b, sha, tick);
        for s in (*b).slot.iter() {
            free(s.buf.cast());
        }
        pthread_mutex_destroy(&raw mut (*b).mu);
        pthread_cond_destroy(&raw mut (*b).cv_work);
        pthread_cond_destroy(&raw mut (*b).cv_main);
        done
    }
}

/// nx_internal.h has what it does: 0 ok
/// # Safety
/// `z` from nx_ncz_open, not used by another thread meanwhile; `dir` null or a C string; `sha` 32 writable bytes; `tick` null or callable with `user`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_ncz_prepare(
    z: *mut Ncz,
    dir: *const c_char,
    sha: *mut [u8; 32],
    tick: Tick,
    user: *mut c_void,
) -> c_int {
    // SAFETY: the caller's
    let done = unsafe {
        let z = &mut *z;
        if z.map.nblocks != 0 {
            check_blocks(z, sha, (tick, user))
        } else if z.tmp >= 0 {
            bad!(z, c"%s: %s is unpacked already")
        } else {
            unpack(z, dir, sha, (tick, user))
        }
    };
    if done.is_ok() { 0 } else { -1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    // What tests/nx_ncz/compare.c has for real (nx_zip.rs's tests have the other three)
    #[unsafe(no_mangle)]
    extern "C" fn nx_pwrite_all(_: c_int, _: *const c_void, _: usize, _: u64) -> c_int {
        -1
    }
    #[unsafe(no_mangle)]
    extern "C" fn nximport_last_error() -> *const c_char {
        c"".as_ptr()
    }
    #[unsafe(no_mangle)]
    extern "C" fn nx_threads() -> c_int {
        1
    }
    #[unsafe(no_mangle)]
    static nx_stop: AtomicI32 = AtomicI32::new(0);
    // no zstd here: nothing decompresses
    #[unsafe(no_mangle)]
    extern "C" fn ZSTD_createDCtx() -> *mut DCtx {
        null_mut()
    }
    #[unsafe(no_mangle)]
    extern "C" fn ZSTD_freeDCtx(_: *mut DCtx) -> usize {
        0
    }
    #[unsafe(no_mangle)]
    extern "C" fn ZSTD_DCtx_setParameter(_: *mut DCtx, _: c_int, _: c_int) -> usize {
        0
    }
    #[unsafe(no_mangle)]
    extern "C" fn ZSTD_decompressDCtx(
        _: *mut DCtx,
        _: *mut u8,
        _: usize,
        _: *const u8,
        _: usize,
    ) -> usize {
        0
    }
    #[unsafe(no_mangle)]
    extern "C" fn ZSTD_decompressStream(
        _: *mut DCtx,
        _: *mut OutBuffer,
        _: *mut InBuffer,
    ) -> usize {
        0
    }
    #[unsafe(no_mangle)]
    extern "C" fn ZSTD_isError(_: usize) -> c_uint {
        1
    }
    #[unsafe(no_mangle)]
    extern "C" fn ZSTD_getErrorName(_: usize) -> *const c_char {
        c"".as_ptr()
    }
    #[unsafe(no_mangle)]
    extern "C" fn ZSTD_getErrorCode(_: usize) -> c_int {
        0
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
        let (mut ranges, mut keys) = ([Range::default(); 6], [[0; 16]; 5]);
        assert_eq!(
            read_ranges(&tab, &mut ranges, &mut keys),
            Ok((4, 2, 0x4060))
        );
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
}
