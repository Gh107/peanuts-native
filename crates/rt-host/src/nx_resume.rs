// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What an import wrote before the app was killed, kept for the next one, and the .nup's node records (engine/peanuts/import/nximport.c opens the files,
//! allocates and words the errors).
//!
//! The writer puts the files into the .nup in node order, so what is finished is a prefix of them. Beside the .nup lies its log: the import's id (32
//! bytes); the file it is in the middle of (`Part`: many games are one file of some GB); then a record for each finished file: where its bytes lie
//! (u64), their SHA-256, and 8 bytes of a SHA-256 over the id, the file's number and the record. The .nup's bytes reach the storage (`sync`) before the
//! log names them, so it holds after a power loss too; a record that does not hold ends the prefix.
//!
//! `load` cuts the log to what it took before the writer touches the .nup, so a log never speaks for bytes written after it. A file in the middle whose
//! bytes the writer took back since (an earlier file has the same) does no harm: its hash is of its true bytes, so it is found equal and taken back again.
//! The id is over the NCAs' headers, whose hashes cover every byte of the game, the names, and each file's
//! place: another dump, another update or another choice of add-ons starts over.
use core::{
    ffi::{CStr, c_char, c_int, c_void},
    mem::{MaybeUninit, offset_of},
    ptr, slice,
};

use crate::nx_sha256::{Sha256, nx_sha256_final, nx_sha256_init, nx_sha256_update};

/// NxNode (nx_internal.h); nximport.c checks the same offsets
#[repr(C)]
pub struct Node {
    name: *const c_char,
    is_dir: c_int,
    kids: *const *const Node,
    nkids: c_int,
    cap: c_int,
    size: u64,
    nca: *const c_void,
    sec: c_int,
    off: u64,
    id: u32,
    name_off: u32,
    ext_off: u64,
    ext_stored: u64,
    codec: c_int,
    sha: [u8; 32],
    shared: c_int,
    written: c_int,
}
const _: () = assert!(
    offset_of!(Node, size) == 32 && offset_of!(Node, off) == 56 && offset_of!(Node, ext_off) == 72
);
const _: () = assert!(
    offset_of!(Node, sha) == 92 && offset_of!(Node, written) == 128 && size_of::<Node>() == 136
);

/// NxResume (nximport.c)
#[repr(C)]
pub struct Resume {
    /// The .nup and its log; log -1: none is kept
    nup: c_int,
    log: c_int,
    /// The files that are finished (`load`), and in the log (`save`)
    files: u32,
    logged: u32,
    /// Where the next file's bytes go; the bytes that are there; how far the .nup was when the log was last written; the next file's bytes that are there
    pos: u64,
    bytes: u64,
    synced: u64,
    part: u64,
    /// The hash of those `part` bytes so far
    state: Sha256,
    id: [u8; 32],
    read: unsafe extern "C" fn(c_int, *mut c_void, usize, u64) -> c_int,
    write: unsafe extern "C" fn(c_int, *const c_void, usize, u64) -> c_int,
    sync: unsafe extern "C" fn(c_int) -> c_int,
    cut: unsafe extern "C" fn(c_int, u64) -> c_int,
}
const _: () = assert!(size_of::<Sha256>() == STATE && offset_of!(Resume, id) == 48 + STATE);

const RECORD: usize = 48;
const STATE: usize = 112;
/// The file in the middle: its number, its bytes that are there, their hash so far, and 8 bytes of a SHA-256 over the id and these
const PART: usize = 16 + STATE + 8;
const HEAD: u64 = 32 + PART as u64;
/// How much is written between two entries in the log: what a kill can cost
const EVERY: u64 = 128 << 20;

fn digest(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = MaybeUninit::<Sha256>::uninit();
    let mut out = [0; 32];
    // SAFETY: init writes the whole state; each part is a slice
    unsafe {
        nx_sha256_init(h.as_mut_ptr());
        for p in parts {
            nx_sha256_update(h.as_mut_ptr(), p.as_ptr(), p.len());
        }
        nx_sha256_final(h.as_mut_ptr(), &mut out);
    }
    out
}

fn record(id: &[u8; 32], n: u32, at: u64, sha: &[u8; 32]) -> [u8; RECORD] {
    let mut r = [0; RECORD];
    r[..8].copy_from_slice(&at.to_le_bytes());
    r[8..40].copy_from_slice(sha);
    let sum = digest(&[id, &n.to_le_bytes(), &r[..40]]);
    r[40..].copy_from_slice(&sum[..8]);
    r
}

fn part(id: &[u8; 32], n: u32, bytes: u64, state: &[u8; STATE]) -> [u8; PART] {
    let mut r = [0; PART];
    r[..8].copy_from_slice(&u64::from(n).to_le_bytes());
    r[8..16].copy_from_slice(&bytes.to_le_bytes());
    r[16..16 + STATE].copy_from_slice(state);
    let sum = digest(&[id, &r[..16 + STATE]]);
    r[16 + STATE..].copy_from_slice(&sum[..8]);
    r
}

impl Resume {
    /// `n` bytes of a file at `at` into `to`
    fn get(&self, to: &mut [u8], at: u64) -> bool {
        // SAFETY: the caller's function (nx_resume_load) and a buffer of the size given
        unsafe { (self.read)(self.log, to.as_mut_ptr().cast(), to.len(), at) == 0 }
    }
    fn put(&self, from: &[u8], at: u64) -> bool {
        // SAFETY: as above
        unsafe { (self.write)(self.log, from.as_ptr().cast(), from.len(), at) == 0 }
    }
    fn sync(&self, fd: c_int) -> bool {
        // SAFETY: as above
        unsafe { (self.sync)(fd) == 0 }
    }
}

fn after(at: u64, size: u64) -> u64 {
    (at + size + 15) & !15
}

/// The files the log of an earlier import of the same game names and the .nup holds (`nup_size` bytes of it): their nodes are filled in, and `r` says how
/// many they are, their bytes and where to go on. None: the log starts anew. `seed`: a hash of the NCAs' headers and the names; `blob`: where the first
/// file's bytes go
/// # Safety
/// `r` with its files and functions, `files` `nf` file nodes in node order.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_resume_load(
    r: *mut Resume,
    seed: *const [u8; 32],
    files: *const *mut Node,
    nf: u32,
    blob: u64,
    nup_size: u64,
) {
    // SAFETY: the caller's
    let (r, files) = unsafe {
        (
            &mut *r,
            if nf == 0 {
                &[][..]
            } else {
                slice::from_raw_parts(files, nf as usize)
            },
        )
    };
    (r.files, r.logged, r.pos, r.bytes, r.synced, r.part) = (0, 0, blob, 0, blob, 0);
    let mut h = MaybeUninit::<Sha256>::uninit();
    // SAFETY: init writes the whole state; the caller's seed and nodes
    unsafe {
        nx_sha256_init(h.as_mut_ptr());
        nx_sha256_update(h.as_mut_ptr(), b"nup-resume 1".as_ptr(), 12);
        nx_sha256_update(h.as_mut_ptr(), seed.cast(), 32);
        nx_sha256_update(h.as_mut_ptr(), blob.to_le_bytes().as_ptr(), 8);
        for &f in files {
            for v in [(*f).size, (*f).off, (*f).sec as u64] {
                nx_sha256_update(h.as_mut_ptr(), v.to_le_bytes().as_ptr(), 8);
            }
        }
        nx_sha256_final(h.as_mut_ptr(), &mut r.id);
    }
    if r.log < 0 {
        return;
    }
    let mut id = [0u8; 32];
    let same = r.get(&mut id, 0) && id == r.id;
    for (n, &f) in files.iter().enumerate().take_while(|_| same) {
        let mut rec = [0u8; RECORD];
        if !r.get(&mut rec, HEAD + (n * RECORD) as u64) {
            break;
        }
        let (mut at, mut sha) = ([0; 8], [0; 32]);
        at.copy_from_slice(&rec[..8]);
        sha.copy_from_slice(&rec[8..40]);
        let at = u64::from_le_bytes(at);
        // SAFETY: the caller's node
        let f = unsafe { &mut *f };
        let own = at == r.pos;
        let there = f.size == 0
            || at >= blob && f.size <= nup_size && at <= nup_size - f.size && (own || at < r.pos);
        if rec != record(&r.id, n as u32, at, &sha) || !there {
            break;
        }
        (f.ext_off, f.ext_stored, f.codec, f.sha, f.written) = (at, f.size, 0, sha, 1);
        f.shared = c_int::from(f.size != 0 && !own);
        if f.size != 0 && own {
            r.pos = after(at, f.size);
        }
        r.bytes += f.size;
        r.files += 1;
    }
    // the file it was in the middle of: the next one after the records
    let mut mid = [0u8; PART];
    if let Some(&f) = files.get(r.files as usize)
        && same
        && r.get(&mut mid, 32)
    {
        let (mut bytes, mut state) = ([0; 8], [0; STATE]);
        bytes.copy_from_slice(&mid[8..16]);
        state.copy_from_slice(&mid[16..16 + STATE]);
        let bytes = u64::from_le_bytes(bytes);
        // SAFETY: the caller's node
        let f = unsafe { &mut *f };
        let there = bytes > 0 && bytes < f.size && r.pos <= nup_size && bytes <= nup_size - r.pos;
        if there && mid == part(&r.id, r.files, bytes, &state) {
            (f.ext_stored, f.codec, f.shared, f.written) = (f.size, 0, 0, 1);
            r.part = bytes;
            r.bytes += bytes;
            // SAFETY: the state's own bytes, as `save` took them
            unsafe { ptr::copy_nonoverlapping(state.as_ptr(), (&raw mut r.state).cast(), STATE) };
        }
    }
    if r.part == 0 {
        mid = [0; PART];
    }
    (r.logged, r.synced) = (r.files, r.pos + r.part);
    // nothing the log says past here is true once the writer goes on
    // SAFETY: the caller's function
    let cut = unsafe { (r.cut)(r.log, HEAD + u64::from(r.files) * RECORD as u64) } == 0;
    if !(cut && r.put(&r.id, 0) && r.put(&mid, 32) && r.sync(r.log)) {
        r.log = -1; // nximport.c deletes it
    }
}

/// After the first `done` files and `bytes` of the next one are written, which ends at `end` in the .nup: once enough was written since the last time,
/// it is brought to the storage and then enters the log. A log that cannot be written is given up; the import goes on.
/// # Safety
/// As `nx_resume_load`; `state` the hash of the `bytes`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_resume_save(
    r: *mut Resume,
    files: *const *mut Node,
    done: u32,
    end: u64,
    bytes: u64,
    state: *const Sha256,
) {
    // SAFETY: the caller's
    let r = unsafe { &mut *r };
    if (r.synced.wrapping_sub(end) as i64) > 0 {
        r.synced = end; // the bytes of a file an earlier one equals were taken back
    }
    if r.log < 0 || end < r.synced.wrapping_add(EVERY) {
        return;
    }
    let mut ok = r.sync(r.nup);
    while ok && r.logged < done {
        // SAFETY: done is at most the caller's nodes
        let f = unsafe { &**files.add(r.logged as usize) };
        let rec = record(&r.id, r.logged, f.ext_off, &f.sha);
        ok = r.put(&rec, HEAD + u64::from(r.logged) * RECORD as u64);
        r.logged += u32::from(ok);
    }
    if ok && bytes > 0 {
        let mut raw = [0; STATE];
        // SAFETY: the state's own bytes
        unsafe { ptr::copy_nonoverlapping(state.cast(), raw.as_mut_ptr(), STATE) };
        ok = r.put(&part(&r.id, done, bytes, &raw), 32);
    }
    if ok && r.sync(r.log) {
        r.synced = end;
    } else {
        r.log = -1;
    }
}

fn slot(sha: &[u8; 32], cap: u32) -> u32 {
    u32::from_le_bytes([sha[0], sha[1], sha[2], sha[3]]) & (cap - 1)
}

/// The written file with `f`'s bytes in the map of `cap` slots (a power of two, never full), or null
/// # Safety
/// `map` `cap` slots, each null or a file node; `f` a file node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_sha_find(map: *const *mut Node, cap: u32, f: *const Node) -> *mut Node {
    // SAFETY: the caller's
    unsafe {
        let mut s = slot(&(*f).sha, cap);
        loop {
            let x = *map.add(s as usize);
            if x.is_null() || (*x).size == (*f).size && (*x).sha == (*f).sha {
                return x;
            }
            s = (s + 1) & (cap - 1);
        }
    }
}

/// # Safety
/// As `nx_sha_find`, with a free slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_sha_put(map: *mut *mut Node, cap: u32, f: *mut Node) {
    // SAFETY: the caller's
    unsafe {
        let mut s = slot(&(*f).sha, cap);
        while !(*map.add(s as usize)).is_null() {
            s = (s + 1) & (cap - 1);
        }
        *map.add(s as usize) = f;
    }
}

/// The written file of the base's files (`n`, by their place `off`) that begins at `off` and has `size` bytes, or null
/// # Safety
/// `base` `n` file nodes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_base_file(
    base: *const *mut Node,
    n: u32,
    off: u64,
    size: u64,
) -> *mut Node {
    // SAFETY: the caller's; no array without files
    unsafe {
        let base = if n == 0 {
            &[][..]
        } else {
            slice::from_raw_parts(base, n as usize)
        };
        let from = base.partition_point(|&f| (*f).off < off);
        let here = base[from..].iter().take_while(|&&f| (*f).off == off);
        here.copied()
            .find(|&f| (*f).written != 0 && (*f).size == size)
            .unwrap_or(ptr::null_mut())
    }
}

/// The .nup's string pool: each name of the folders and files once, in their order; every node learns where its name is (`name_off`). -> the pool's
/// bytes. Without a `pool`: only the bytes it can take at most. `index`: `slots` zeroes, a power of two above the number of nodes
/// # Safety
/// The nodes, a `pool` of that many bytes, `index` as said.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nup_names(
    dirs: *const *mut Node,
    nd: u32,
    files: *const *mut Node,
    nf: u32,
    pool: *mut u8,
    index: *mut u32,
    slots: u32,
) -> usize {
    // SAFETY: the caller's nodes and memory; the names written are at most those counted
    unsafe {
        let node = |i: u32| {
            if i < nd {
                *dirs.add(i as usize)
            } else {
                *files.add((i - nd) as usize)
            }
        };
        let name = |x: *mut Node| CStr::from_ptr((*x).name).to_bytes();
        if pool.is_null() {
            return (0..nd + nf).map(|i| name(node(i)).len()).sum();
        }
        let mut used = 0;
        for i in 0..nd + nf {
            let (x, n) = (node(i), name(node(i)));
            let hash = n.iter().fold(2166136261u32, |h, &b| {
                (h ^ u32::from(b)).wrapping_mul(16777619)
            });
            let mut s = hash & (slots - 1);
            (*x).name_off = loop {
                let at = index.add(s as usize);
                if *at == 0 {
                    *at = i + 1;
                    ptr::copy_nonoverlapping(n.as_ptr(), pool.add(used), n.len());
                    used += n.len();
                    break (used - n.len()) as u32;
                }
                let other = node(*at - 1);
                if name(other) == n {
                    break (*other).name_off;
                }
                s = (s + 1) & (slots - 1);
            };
        }
        used
    }
}

unsafe fn put<const N: usize>(at: *mut u8, v: [u8; N]) {
    // SAFETY: the caller's N bytes
    unsafe { ptr::copy_nonoverlapping(v.as_ptr(), at, N) }
}

/// The .nup's node records (packer/nup.py): 0x18 bytes for each folder, 0x50 for each file, then the folders' children as numbers (the folders first)
/// # Safety
/// `dirs` and `files` the nodes in the order of their ids, `out` the records' zeroed bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nup_nodes(
    out: *mut u8,
    dirs: *const *const Node,
    nd: u32,
    files: *const *const Node,
    nf: u32,
) {
    // SAFETY: the caller's nodes; every write lies in the records of nd folders, nf files and the folders' children
    unsafe {
        let name = |at: *mut u8, x: &Node| {
            put(at, x.name_off.to_le_bytes());
            put(
                at.add(4),
                (CStr::from_ptr(x.name).to_bytes().len() as u32).to_le_bytes(),
            );
        };
        let at_files = out.add(0x18 * nd as usize);
        let kids = at_files.add(0x50 * nf as usize);
        let mut kid = 0u32;
        for i in 0..nd as usize {
            let (d, at) = (&**dirs.add(i), out.add(0x18 * i));
            name(at, d);
            put(at.add(8), kid.to_le_bytes());
            put(at.add(12), (d.nkids as u32).to_le_bytes());
            for k in 0..d.nkids as usize {
                let x = &**d.kids.add(k);
                put(
                    kids.add(4 * kid as usize),
                    (if x.is_dir != 0 { x.id } else { nd + x.id }).to_le_bytes(),
                );
                kid += 1;
            }
        }
        for i in 0..nf as usize {
            let (f, at) = (&**files.add(i), at_files.add(0x50 * i));
            name(at, f);
            put(at.add(8), f.size.to_le_bytes());
            put(at.add(0x10), f.ext_off.to_le_bytes());
            put(at.add(0x18), f.ext_stored.to_le_bytes());
            put(at.add(0x20), f.sha);
            put(at.add(0x40), [f.codec as u8]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, vec, vec::Vec};

    std::thread_local! {
        /// Two files (0 the .nup, 1 its log), how many bytes of each reached the storage, and the writes still allowed
        static DISK: RefCell<([Vec<u8>; 2], [usize; 2], usize)> = const { RefCell::new(([Vec::new(), Vec::new()], [0, 0], usize::MAX)) };
    }
    unsafe extern "C" fn read(fd: c_int, to: *mut c_void, n: usize, at: u64) -> c_int {
        DISK.with_borrow(
            |d| match d.0[fd as usize].get(at as usize..at as usize + n) {
                // SAFETY: the module's buffer of n bytes
                Some(b) => unsafe {
                    ptr::copy_nonoverlapping(b.as_ptr(), to.cast(), n);
                    0
                },
                None => -1,
            },
        )
    }
    unsafe extern "C" fn write(fd: c_int, from: *const c_void, n: usize, at: u64) -> c_int {
        DISK.with_borrow_mut(|d| {
            if d.2 == 0 {
                return -1;
            }
            d.2 -= 1;
            let f = &mut d.0[fd as usize];
            f.resize(f.len().max(at as usize + n), 0);
            // SAFETY: the module's n bytes
            f[at as usize..at as usize + n]
                .copy_from_slice(unsafe { slice::from_raw_parts(from.cast(), n) });
            0
        })
    }
    unsafe extern "C" fn cut(fd: c_int, n: u64) -> c_int {
        DISK.with_borrow_mut(|d| d.0[fd as usize].resize(n as usize, 0));
        0
    }
    unsafe extern "C" fn sync(fd: c_int) -> c_int {
        DISK.with_borrow_mut(|d| d.1[fd as usize] = d.0[fd as usize].len());
        0
    }

    fn node(size: u64, off: u64) -> Node {
        Node {
            name: c"x".as_ptr(),
            is_dir: 0,
            kids: ptr::null(),
            nkids: 0,
            cap: 0,
            size,
            nca: ptr::null(),
            sec: 1,
            off,
            id: 0,
            name_off: 0,
            ext_off: 0,
            ext_stored: 0,
            codec: 0,
            sha: [0; 32],
            shared: 0,
            written: 0,
        }
    }
    fn resume() -> Resume {
        Resume {
            nup: 0,
            log: 1,
            files: 9,
            logged: 9,
            pos: 9,
            bytes: 9,
            synced: 9,
            part: 9,
            state: hash(0),
            id: [0; 32],
            read,
            write,
            sync,
            cut,
        }
    }
    /// A hash that has `n` bytes so far
    fn hash(n: usize) -> Sha256 {
        let mut h = MaybeUninit::<Sha256>::uninit();
        // SAFETY: init writes the whole state
        unsafe {
            nx_sha256_init(h.as_mut_ptr());
            nx_sha256_update(h.as_mut_ptr(), vec![7; n].as_ptr(), n);
            h.assume_init()
        }
    }
    fn end(mut h: Sha256) -> [u8; 32] {
        let mut out = [0; 32];
        // SAFETY: a state of init's
        unsafe { nx_sha256_final(&mut h, &mut out) };
        out
    }
    const BLOB: u64 = 0x100;
    /// 200 files: every fifth empty, every seventh one that shares the first file's bytes, the others 1 MiB and a bit
    fn game() -> Vec<Node> {
        (0..200u64)
            .map(|i| {
                node(
                    if i % 5 == 1 {
                        0
                    } else if i % 7 == 3 {
                        (1 << 20) + 5
                    } else {
                        (1 << 20) + 5 + i
                    },
                    i << 21,
                )
            })
            .collect()
    }
    fn ptrs(g: &mut [Node]) -> Vec<*mut Node> {
        g.iter_mut().map(|n| n as *mut Node).collect()
    }
    /// The writer's bookkeeping for files from..to; -> where the next goes
    fn wrote(g: &mut [Node], from: usize, to: usize, mut pos: u64) -> u64 {
        for i in from..to {
            let first = g[0].ext_off;
            let f = &mut g[i];
            f.sha = [i as u8; 32];
            if f.size == 0 {
                f.ext_off = 0;
            } else if i % 7 == 3 {
                (f.ext_off, f.shared) = (first, 1);
            } else {
                f.ext_off = pos;
                pos = after(pos, f.size);
            }
        }
        DISK.with_borrow_mut(|d| d.0[0].resize(pos as usize, 7));
        pos
    }

    #[test]
    fn a_killed_import_goes_on_after_its_last_logged_file() {
        let seed = [3; 32];
        let (mut g, mut r) = (game(), resume());
        let p = ptrs(&mut g);
        // SAFETY: the test's nodes and functions
        unsafe { nx_resume_load(&mut r, &seed, p.as_ptr(), 200, BLOB, 0) };
        assert_eq!(
            (r.files, r.pos, r.bytes, r.log),
            (0, BLOB, 0, 1),
            "nothing there yet"
        );
        let mut pos = BLOB;
        for n in 0..190 {
            pos = wrote(&mut g, n, n + 1, pos);
            // SAFETY: as above
            unsafe { nx_resume_save(&mut r, p.as_ptr(), n as u32 + 1, pos, 0, ptr::null()) };
        }
        let logged = r.logged;
        assert!(
            logged > 0 && logged < 190,
            "a log entry each 128 MiB: {logged}"
        );
        assert!(pos - r.synced < EVERY);

        // killed: the same game again
        let load = |seed: &[u8; 32], g: &mut Vec<Node>, size: u64| {
            let (mut r, p) = (resume(), ptrs(g));
            // SAFETY: as above
            unsafe { nx_resume_load(&mut r, seed, p.as_ptr(), 200, BLOB, size) };
            r
        };
        let log = DISK.with_borrow(|d| d.0[1].clone());
        let mut again = game();
        let r2 = load(&seed, &mut again, pos);
        assert_eq!((r2.files, r2.pos), (logged, r.synced));
        assert_eq!(
            r2.bytes,
            g[..logged as usize].iter().map(|f| f.size).sum::<u64>()
        );
        for (a, b) in again.iter().zip(&g).take(logged as usize) {
            assert_eq!(
                (a.ext_off, a.sha, a.shared, a.ext_stored, a.written),
                (b.ext_off, b.sha, b.shared, b.size, 1)
            );
        }

        // a .nup that lost its end, a log cut inside a record, a record changed: as far as they hold, and the log says no more after it
        let put = |change: &dyn Fn(&mut Vec<u8>)| {
            DISK.with_borrow_mut(|d| {
                d.0[1] = log.clone();
                change(&mut d.0[1]);
            })
        };
        let head = HEAD as usize;
        let short = load(&seed, &mut game(), r.synced - 1).files;
        assert!(short < logged);
        assert_eq!(
            load(&seed, &mut game(), pos).files,
            short,
            "what it did not take is gone for good"
        );
        put(&|l| l.truncate(head + 3 * RECORD + 20));
        assert_eq!(load(&seed, &mut game(), pos).files, 3);
        put(&|l| l[head + 70 * RECORD + 9] ^= 1);
        assert_eq!(load(&seed, &mut game(), pos).files, 70);
        put(&|_| ());
        assert_eq!(load(&seed, &mut game(), 0).files, 0, "the .nup is gone");
        assert_eq!(
            load(&seed, &mut game(), pos).files,
            0,
            "and a new one is not taken for it"
        );

        // another dump, another list of files: from the start, with a log of its own
        DISK.with_borrow_mut(|d| d.0[1] = log.clone());
        let mut other = game();
        other[199].size += 1;
        assert_eq!(load(&seed, &mut other, pos).files, 0);
        assert_eq!(
            load(&seed, &mut game(), pos).files,
            0,
            "the first game's log is gone"
        );
        DISK.with_borrow_mut(|d| d.0[1] = log.clone());
        assert_eq!(load(&[4; 32], &mut game(), pos).files, 0);
    }

    #[test]
    fn a_large_file_goes_on_in_its_middle() {
        let seed = [5; 32];
        let game = || vec![node(100, 0), node(3 << 30, 1 << 20), node(7, 0)];
        let start = |g: &mut Vec<Node>, size: u64| {
            let (mut r, p) = (resume(), ptrs(g));
            // SAFETY: the test's nodes and functions
            unsafe { nx_resume_load(&mut r, &seed, p.as_ptr(), 3, BLOB, size) };
            r
        };
        let mut g = game();
        let mut r = start(&mut g, 0);
        assert_eq!((r.part, r.log), (0, 1));
        g[0].ext_off = BLOB;
        let pos = after(BLOB, 100);
        let p = ptrs(&mut g);
        for bytes in [EVERY - 200, EVERY + 5, EVERY + 9] {
            // SAFETY: as above
            unsafe {
                nx_resume_save(
                    &mut r,
                    p.as_ptr(),
                    1,
                    pos + bytes,
                    bytes,
                    &hash(bytes as usize % 1000),
                )
            };
        }
        let log = DISK.with_borrow(|d| d.0[1].clone());
        let size = pos + EVERY + 9;
        let mut again = game();
        let r2 = start(&mut again, size);
        assert_eq!(
            (r2.files, r2.pos, r2.part, r2.bytes),
            (1, pos, EVERY + 5, 100 + EVERY + 5),
            "the last entry in the log"
        );
        assert_eq!((again[1].written, again[1].ext_stored), (1, 3 << 30));
        assert!(
            end(r2.state) == end(hash((EVERY as usize + 5) % 1000)),
            "its hash goes on"
        );
        assert_eq!(
            start(&mut game(), size).part,
            EVERY + 5,
            "again, as nothing was written since"
        );

        // the large file was one that is there already: its bytes go, and the next entry is EVERY after that, not after where it ended
        // SAFETY: as above
        unsafe {
            nx_resume_save(&mut r, p.as_ptr(), 2, pos + 5, 0, ptr::null());
            assert_eq!(r.synced, pos + 5);
            nx_resume_save(&mut r, p.as_ptr(), 2, pos + 5 + EVERY, 0, ptr::null());
        }
        assert_eq!((r.logged, r.synced), (2, pos + 5 + EVERY));

        // a .nup that ends before, one changed byte, a part of a file that is not the next one
        let put = |change: &dyn Fn(&mut Vec<u8>)| {
            DISK.with_borrow_mut(|d| {
                d.0[1] = log.clone();
                change(&mut d.0[1]);
            })
        };
        put(&|_| ());
        assert_eq!(start(&mut game(), pos + EVERY + 4).part, 0);
        assert_eq!(start(&mut game(), size).part, 0, "gone for good");
        put(&|l| l[60] ^= 1);
        assert_eq!(start(&mut game(), size).part, 0);
        put(&|l| l.truncate(HEAD as usize));
        let r4 = start(&mut game(), size);
        assert_eq!((r4.files, r4.part), (0, 0));
    }

    #[test]
    fn a_log_that_cannot_be_written_does_not_stop_the_import() {
        let (mut g, mut r) = (game(), resume());
        let p = ptrs(&mut g);
        DISK.with_borrow_mut(|d| d.2 = 5);
        // SAFETY: the test's nodes and functions
        unsafe { nx_resume_load(&mut r, &[1; 32], p.as_ptr(), 200, BLOB, 0) };
        let pos = wrote(&mut g, 0, 200, BLOB);
        // SAFETY: as above
        unsafe { nx_resume_save(&mut r, p.as_ptr(), 200, pos, 0, ptr::null()) };
        assert_eq!(r.log, -1);
        r.log = -1;
        // SAFETY: as above
        unsafe { nx_resume_load(&mut r, &[1; 32], p.as_ptr(), 200, BLOB, pos) };
        assert_eq!(r.files, 0);
    }

    #[test]
    fn each_name_is_in_the_pool_once() {
        let mut g: Vec<Node> = ["", "exefs", "romfs", "a", "main", "a", "", "romfs", "b"]
            .iter()
            .map(|_| node(1, 0))
            .collect();
        let names = [
            c"", c"exefs", c"romfs", c"a", c"main", c"a", c"", c"romfs", c"b",
        ];
        for (n, name) in g.iter_mut().zip(names) {
            n.name = name.as_ptr();
        }
        let p = ptrs(&mut g);
        let (d, f) = p.split_at(4);
        // SAFETY: the test's nodes, a pool of the size asked for, 16 slots
        unsafe {
            let most = nx_nup_names(
                d.as_ptr(),
                4,
                f.as_ptr(),
                5,
                ptr::null_mut(),
                ptr::null_mut(),
                0,
            );
            assert_eq!(most, 22);
            let (mut pool, mut index) = (vec![0u8; most], [0u32; 16]);
            let n = nx_nup_names(
                d.as_ptr(),
                4,
                f.as_ptr(),
                5,
                pool.as_mut_ptr(),
                index.as_mut_ptr(),
                16,
            );
            assert_eq!(&pool[..n], b"exefsromfsamainb");
        }
        assert_eq!(
            g.iter().map(|n| n.name_off).collect::<Vec<_>>(),
            [0, 0, 5, 10, 11, 10, 0, 5, 15]
        );
    }

    #[test]
    fn a_base_file_is_the_written_one_of_that_place_and_size() {
        let mut g = vec![
            node(5, 0),
            node(0, 16),
            node(9, 16),
            node(7, 16),
            node(3, 32),
        ];
        for (n, w) in g.iter_mut().zip([1, 1, 0, 1, 1]) {
            n.written = w;
        }
        let p = ptrs(&mut g);
        // SAFETY: the test's nodes
        let at = |off, size| unsafe {
            p.iter()
                .position(|&x| x == nx_base_file(p.as_ptr(), 5, off, size))
        };
        assert_eq!(
            [
                at(16, 7),
                at(16, 9),
                at(16, 0),
                at(32, 3),
                at(48, 3),
                at(8, 5)
            ],
            [Some(3), None, Some(1), Some(4), None, None]
        );
        // SAFETY: no nodes
        assert!(unsafe { nx_base_file(ptr::null(), 0, 0, 1) }.is_null());
    }

    #[test]
    fn equal_bytes_are_found_in_the_map() {
        let mut g = game();
        wrote(&mut g, 0, 200, BLOB);
        let p = ptrs(&mut g);
        let mut map = vec![ptr::null_mut::<Node>(); 512];
        for &f in &p {
            // SAFETY: the test's nodes, a map with free slots
            unsafe {
                assert!(nx_sha_find(map.as_ptr(), 512, f).is_null());
                nx_sha_put(map.as_mut_ptr(), 512, f);
                assert_eq!(nx_sha_find(map.as_ptr(), 512, f), f);
            }
        }
    }
}
