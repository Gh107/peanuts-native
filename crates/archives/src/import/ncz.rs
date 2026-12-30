// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NCZ, an NCA compressed with zstd, the content of an NSZ (a PFS0) or an XCZ (an XCI). The importer only: a game's reader refuses compressed dumps.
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
//! An `Ncz` is a `ReadAt`: the NCA reader asks it for the original NCA's bytes, or for the decrypted ones it holds. A block NCZ is read where it is; a solid
//! one is unpacked once into a temporary file first (`prepare`). The file is untrusted: nothing in it is an index or a length until it is checked.

use std::cell::RefCell;
use std::fs::File;
use std::io;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, OnceLock};

use super::{disk, stopped, threads};
use crate::nx::container::{Container, Entry};
use crate::nx::crypto::{Aes128Key, ctr_apply};
use crate::nx::read_at::{FileAt, ReadAt, os_text, u32le, u64le};
use crate::nx::sha256_raw::Sha256;
use crate::nx::{Hex, NxError, Result, nx_err};
use crate::zstd_dec::{Decoder, ZstdError};

/// The NCA's first bytes, stored as they are; the body begins here
const HEAD: u64 = 0x4000;
/// Block sizes 512 B to 16 MiB (nsz writes 16 KiB to 4 GiB, 1 MiB by default; two blocks per reader thread are held)
const BLOCK_EXP: RangeInclusive<u8> = 9..=24;
/// Ranges: one per BKTR subsection makes thousands in an update; more is no NCZ of a game
const MAX_RANGES: u64 = 0x10000;
/// A solid stream's zstd window: 128 MiB at most (nsz's levels make 8 MiB to 128 MiB; more would not fit an 8 GB phone's import)
const WINDOW_LOG: i32 = 27;
/// The unpack's and the check's unit
const SLOT: u64 = 4 << 20;
/// The unpack's pieces in flight
const UNPACK_SLOTS: usize = 4;
/// The check's bytes in flight at most
const RING_BYTES: u64 = 64 << 20;

/// A range of the NCA with one encryption; `key`: an index in the keys, None: not encrypted again
#[derive(Clone, Copy, Debug, PartialEq)]
struct Range {
    off: u64,
    end: u64,
    key: Option<usize>,
    ctr: [u8; 8],
}

/// Each block's offset (from the NCZ's start) and stored size; no blocks: solid
#[derive(Default)]
struct Blocks {
    exp: u32,
    off: Vec<u64>,
    stored: Vec<u32>,
}

/// The accepted tables
struct Map {
    ranges: Vec<Range>,
    keys: Vec<([u8; 16], Aes128Key)>,
    /// The rebuilt NCA's size
    nca: u64,
    /// Where the stream (solid) begins, from the NCZ's start
    data: u64,
    blocks: Option<Blocks>,
}

/// A block, and where in it the position asked for lies
struct Block {
    index: usize,
    len: u64,
    at: u64,
}

pub struct Ncz {
    /// The container's file, where the NCZ begins in it, and its size
    file: Arc<dyn ReadAt>,
    at: u64,
    size: u64,
    /// "<file name>: <entry>", which the messages begin with, and the two alone
    says: String,
    src: String,
    name: String,
    map: Map,
    /// Solid, once unpacked
    body: OnceLock<Unpacked>,
    /// The block caches' key: a closed NCZ's blocks are never taken for another's
    uid: u64,
}

/// The body in a temporary file; `path`: to delete with it, where a file cannot go while open
struct Unpacked {
    file: Option<FileAt>,
    path: Option<PathBuf>,
}

impl Drop for Unpacked {
    fn drop(&mut self) {
        self.file = None; // Windows deletes no open file
        if let Some(p) = &self.path {
            let _ = disk::remove(p);
        }
    }
}

/// The ranges from the one that holds NCA offset `off` on; none when it lies outside every range
fn ranges_from(r: &[Range], off: u64) -> &[Range] {
    let rest = &r[r.partition_point(|x| x.end <= off)..];
    if rest.first().is_some_and(|x| x.off <= off) {
        rest
    } else {
        &[]
    }
}

/// The ranges, the keys they name and the NCA's size
type Ranges = (Vec<Range>, Vec<[u8; 16]>, u64);

/// Err: why the table is refused, the words after the NCZ's name
fn read_ranges(tab: &[u8]) -> std::result::Result<Ranges, String> {
    let damaged = |why: &str| format!("has {why}: the file is damaged");
    let (mut ranges, mut keys) = (Vec::<Range>::new(), Vec::<[u8; 16]>::new());
    for t in tab.chunks_exact(0x40) {
        let (off, size, crypt) = (u64le(t, 0), u64le(t, 8), u64le(t, 16));
        match crypt {
            1 | 3..=6 => {}
            2 => return Err(damaged("an AES-XTS range, which no game's content uses")),
            _ => {
                return Err(damaged(&format!(
                    "a range of unknown encryption type {crypt}"
                )));
            }
        }
        if size == 0 {
            continue;
        }
        let end = off
            .checked_add(size)
            .ok_or_else(|| damaged("a bad range table"))?;
        match ranges.last() {
            Some(last) if last.end != off => {
                return Err(damaged(&format!(
                    "a gap or an overlap in its range table at {}",
                    Hex(off)
                )));
            }
            None if off > HEAD => ranges.push(Range {
                off: HEAD, // the plain bytes before the first range
                end: off,
                key: None,
                ctr: [0; 8],
            }),
            _ => {}
        }
        let key: [u8; 16] = t[0x20..0x30].try_into().unwrap();
        let key = matches!(crypt, 3 | 4).then(|| {
            keys.iter().position(|k| *k == key).unwrap_or_else(|| {
                keys.push(key);
                keys.len() - 1
            })
        });
        ranges.push(Range {
            off,
            end,
            key,
            ctr: t[0x30..0x38].try_into().unwrap(),
        });
    }
    match ranges.last() {
        Some(last) if last.end > HEAD => {
            let nca = last.end;
            Ok((ranges, keys, nca))
        }
        _ => Err("has no compressed bytes: the file is damaged".into()),
    }
}

/// XOR with the keystream of NCA offset `off` (CTR: encrypting and decrypting are the same): the counter is the range's 8 bytes, then off >> 4
fn ctr_xor(aes: &Aes128Key, high: [u8; 8], off: u64, p: &mut [u8]) {
    let ctr = u128::from(u64::from_be_bytes(high)) << 64 | u128::from(off >> 4);
    let inside = (off & 15) as usize;
    let (first, rest) = p.split_at_mut(if inside == 0 {
        0
    } else {
        p.len().min(16 - inside)
    });
    // a piece that begins inside a 16-byte block: that block's keystream from its middle
    let mut ks = ctr.to_be_bytes();
    aes.encrypt_block_in_place(&mut ks);
    for (b, k) in first.iter_mut().zip(&ks[inside..]) {
        *b ^= k;
    }
    let next = ctr.wrapping_add(u128::from(inside != 0));
    ctr_apply(aes, next.to_be_bytes(), rest);
}

impl Map {
    fn body(&self) -> u64 {
        self.nca - HEAD
    }

    fn encrypt(&self, mut off: u64, mut buf: &mut [u8]) {
        for r in ranges_from(&self.ranges, off) {
            let k = (r.end - off).min(buf.len() as u64);
            let (now, rest) = buf.split_at_mut(k as usize);
            if let Some(k) = r.key {
                ctr_xor(&self.keys[k].1, r.ctr, off, now);
            }
            if rest.is_empty() {
                return;
            }
            buf = rest;
            off += k;
        }
    }

    /// Whether NCA [off, off + len) lies in one encrypted range with this key and counter: the body then holds what a reader of it decrypts to
    fn is_plain(&self, key: &[u8; 16], ctr: &[u8], off: u64, len: u64) -> bool {
        if off < HEAD || off > self.nca || len > self.nca - off {
            return false;
        }
        ranges_from(&self.ranges, off).first().is_some_and(|r| {
            len <= r.end - off && r.ctr == *ctr && r.key.is_some_and(|k| self.keys[k].0 == *key)
        })
    }
}

impl Blocks {
    /// The block that holds position `pos` of the body of `body` bytes. None: past the last block
    fn holding(&self, pos: u64, body: u64) -> Option<Block> {
        let index = usize::try_from(pos >> self.exp).ok()?;
        (index < self.off.len()).then(|| Block {
            index,
            len: self.len(index, body),
            at: pos & ((1 << self.exp) - 1),
        })
    }

    fn len(&self, index: usize, body: u64) -> u64 {
        (1u64 << self.exp).min(body - ((index as u64) << self.exp))
    }
}

/// A thread's last decompressed block (by NCZ uid and block index) and its decoder; gone when the thread ends
#[derive(Default)]
struct Cache {
    uid: u64,
    block: usize,
    out: Vec<u8>,
    dec: Scratch,
}

#[derive(Default)]
struct Scratch {
    dec: Option<Decoder>,
    input: Vec<u8>,
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
}

/// Frees this thread's block: the thread an import ran on goes on without it
pub fn thread_done() {
    CACHE.take();
}

fn decoder(d: &mut Option<Decoder>) -> Result<&mut Decoder> {
    if d.is_none() {
        *d = Decoder::new();
    }
    d.as_mut().ok_or_else(|| nx_err!("out of memory"))
}

impl Ncz {
    /// Reads and checks the tables of entry `e`
    pub fn open(c: &Container, e: &Entry) -> Result<Self> {
        let (src, name) = (c.leaf().to_string(), e.name.clone());
        let says = format!("{src}: {name}");
        let size = e.size;
        let file = c.file.clone();
        if file.len() < e.off || size > file.len() - e.off {
            return Err(nx_err!("{says} lies outside the file: the file is cut off"));
        }
        if size < HEAD + 0x10 {
            return Err(nx_err!(
                "{says} is too small for a compressed NCA: the file is cut off or damaged"
            ));
        }
        let read = |off: u64, b: &mut [u8]| file.read_at(e.off + off, b);
        let mut head = [0u8; 0x10];
        read(HEAD, &mut head)?;
        match &head[..8] {
            b"NCZSECTN" => {}
            b"NCZSECT2" => {
                return Err(nx_err!(
                    "{says} uses a newer NCZ layout (NCZSECT2) that cannot be read here: compress the game again with nsz"
                ));
            }
            _ => {
                return Err(nx_err!(
                    "{says} is not a compressed NCA (no NCZSECTN at 0x4000): the file is damaged"
                ));
            }
        }
        let n = u64le(&head, 8);
        if n == 0 || n > MAX_RANGES || HEAD + 0x10 + 0x40 * n > size {
            return Err(nx_err!(
                "{says} has a bad range table ({n} ranges): the file is damaged"
            ));
        }
        let mut tab = vec![0u8; 0x40 * n as usize];
        read(HEAD + 0x10, &mut tab)?;
        let (ranges, keys, nca) = read_ranges(&tab).map_err(|why| nx_err!("{says} {why}"))?;
        let mut map = Map {
            ranges,
            keys: keys.iter().map(|k| (*k, Aes128Key::new(k))).collect(),
            nca,
            data: HEAD + 0x10 + 0x40 * n,
            blocks: None,
        };
        // what follows the range table: the head of a block table, or a solid stream
        let mut b = [0u8; 0x18];
        let left = (size - map.data).min(0x18) as usize;
        read(map.data, &mut b[..left])?;
        if &b[..8] == b"NCZBLOCK" {
            if left < b.len() {
                return Err(nx_err!("{says}: its block table is cut off"));
            }
            let table = map.data + 0x18;
            let count =
                check_blocks(&b, map.body(), size - table).map_err(|why| nx_err!("{says}{why}"))?;
            let mut stored = vec![0u8; 4 * count as usize];
            read(table, &mut stored)?;
            map.data = table + 4 * u64::from(count);
            let mut blocks = Blocks {
                exp: b[11].into(),
                off: vec![0; count as usize],
                stored: stored.chunks_exact(4).map(|b| u32le(b, 0)).collect(),
            };
            let mut at = map.data;
            for i in 0..count as usize {
                let (st, len) = (blocks.stored[i], blocks.len(i, map.body()));
                if st == 0 || u64::from(st) > len {
                    return Err(nx_err!(
                        "{says}: block {i} claims {st} bytes for {len}: the file is damaged"
                    ));
                }
                blocks.off[i] = at;
                at += u64::from(st);
            }
            if at > size {
                return Err(nx_err!(
                    "{says} is cut off: its blocks need {at} bytes, {size} are there"
                ));
            }
            map.blocks = Some(blocks);
        } else if map.data >= size {
            return Err(nx_err!(
                "{says} is cut off: no compressed data after its tables"
            ));
        }
        static NEXT_UID: AtomicU64 = AtomicU64::new(1);
        Ok(Self {
            file,
            at: e.off,
            size,
            says,
            src,
            name,
            map,
            body: OnceLock::new(),
            uid: NEXT_UID.fetch_add(1, Ordering::Relaxed),
        })
    }

    pub fn is_solid(&self) -> bool {
        self.map.blocks.is_none()
    }

    /// The bytes of its body: what `prepare` decompresses
    pub fn body(&self) -> u64 {
        self.map.body()
    }

    /// Whether every encrypted range has this key
    pub fn has_key(&self, key: &[u8; 16]) -> bool {
        self.map.keys.iter().all(|k| k.0 == *key)
    }

    fn read(&self, off: u64, b: &mut [u8]) -> Result<()> {
        Ok(self.file.read_at(self.at + off, b)?)
    }

    /// Block `i` decompressed into `to`, which has its size
    fn decode(&self, b: &Blocks, i: usize, to: &mut [u8], s: &mut Scratch) -> Result<()> {
        let (off, stored) = (b.off[i], b.stored[i] as usize);
        if stored == to.len() {
            return self.read(off, to); // stored as it was: compressing it saved nothing
        }
        s.input.resize(stored, 0);
        self.read(off, &mut s.input)?;
        let why = match decoder(&mut s.dec)?.decode(&s.input, to) {
            Ok(n) if n == to.len() => return Ok(()),
            Ok(_) => "too short",
            Err(e) => e.name(),
        };
        Err(nx_err!(
            "{}: block {i} does not decompress ({why}): the file is damaged",
            self.says
        ))
    }

    /// The body's bytes [p, p + buf.len()), which lie in it
    fn body_read(&self, mut p: u64, mut buf: &mut [u8]) -> Result<()> {
        if let Some(Unpacked { file: Some(f), .. }) = self.body.get() {
            return Ok(f.read_at(p, buf)?);
        }
        let Some(blocks) = &self.map.blocks else {
            return Err(nx_err!("{} is read before it was unpacked", self.says));
        };
        CACHE.with_borrow_mut(move |c| {
            while !buf.is_empty() {
                let b = blocks
                    .holding(p, self.body())
                    .ok_or_else(|| nx_err!("{}: read past its last block", self.says))?;
                let k = (buf.len() as u64).min(b.len - b.at) as usize;
                let (now, rest) = buf.split_at_mut(k);
                if k as u64 == b.len {
                    self.decode(blocks, b.index, now, &mut c.dec)?; // a whole block: straight into the caller's buffer
                } else {
                    if (c.uid, c.block) != (self.uid, b.index) {
                        c.uid = 0;
                        c.out.resize(b.len as usize, 0);
                        self.decode(blocks, b.index, &mut c.out, &mut c.dec)?;
                        (c.uid, c.block) = (self.uid, b.index);
                    }
                    now.copy_from_slice(&c.out[b.at as usize..b.at as usize + k]);
                }
                buf = rest;
                p += k as u64;
            }
            Ok(())
        })
    }

    fn inside(&self, off: u64, len: usize) -> io::Result<()> {
        if off > self.map.nca || len as u64 > self.map.nca - off {
            return Err(io::Error::other(format!(
                "{}: read past the end of {} ({} + {len})",
                self.src,
                self.name,
                Hex(off)
            )));
        }
        Ok(())
    }
}

/// How many blocks the head `b` of a block table announces, `room` bytes after it; or the words after the NCZ's name
fn check_blocks(b: &[u8; 0x18], body: u64, room: u64) -> std::result::Result<u32, String> {
    let (version, kind, exp) = (b[8], b[9], b[11]);
    let (count, says) = (u32le(b, 12), u64le(b, 16));
    if version != 2 || kind != 1 {
        return Err(format!(
            " uses block layout {version}.{kind}, which cannot be read here: compress the game again with nsz"
        ));
    }
    if !BLOCK_EXP.contains(&exp) {
        let what = match exp {
            31.. => "very large",
            21.. => "large",
            _ => "small",
        };
        return Err(format!(
            " uses {what} blocks, more than this importer reads (16 MiB): compress the game again with a smaller block size"
        ));
    }
    if says != body || u64::from(count) != body.div_ceil(1 << exp) {
        return Err(": its block table does not match its range table: the file is damaged".into());
    }
    if 4 * u64::from(count) > room {
        return Err(": its block table is cut off".into());
    }
    Ok(count)
}

impl ReadAt for Ncz {
    fn len(&self) -> u64 {
        self.map.nca
    }

    /// The bytes as the original NCA holds them, encrypted where it was
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<()> {
        self.inside(off, buf.len())?;
        let k = (buf.len() as u64).min(HEAD.saturating_sub(off)) as usize;
        let (head, body) = buf.split_at_mut(k);
        self.read(off, head).map_err(io::Error::other)?;
        if !body.is_empty() {
            let at = off + k as u64;
            self.body_read(at - HEAD, body).map_err(io::Error::other)?;
            self.map.encrypt(at, body);
        }
        Ok(())
    }

    fn read_plain(
        &self,
        key: &[u8; 16],
        tmpl: &[u8; 16],
        off: u64,
        buf: &mut [u8],
    ) -> io::Result<bool> {
        if !self.map.is_plain(key, &tmpl[..8], off, buf.len() as u64) {
            return Ok(false);
        }
        self.body_read(off - HEAD, buf).map_err(io::Error::other)?;
        Ok(true)
    }

    fn unit_end(&self, off: u64) -> Option<u64> {
        let b = self.map.blocks.as_ref()?;
        if off <= HEAD || off >= self.map.nca {
            return Some(off);
        }
        let inside = (1u64 << b.exp) - 1;
        Some((HEAD + ((off - HEAD + inside) & !inside)).min(self.map.nca))
    }
}

// ---- unpacking (solid) and checking (block)

impl Ncz {
    /// The temporary file of the body, in `dir` (made when missing), and its path while it still has one
    fn body_file(&self, dir: &Path) -> Result<Unpacked> {
        let src = &self.src;
        let made = private_dir(dir);
        made.map_err(|e| {
            nx_err!(
                "cannot make the folder for unpacking {src}: {}: {}",
                dir.display(),
                os_text(&e)
            )
        })?;
        let name: String = self.name.chars().take(40).collect();
        let path = dir.join(format!("{name}.body"));
        let create = || {
            private_file(&path).map_err(|e| {
                nx_err!(
                    "cannot unpack {src} into {}: {}",
                    dir.display(),
                    os_text(&e)
                )
            })
        };
        #[cfg_attr(windows, allow(unused_mut))]
        let mut f = create()?;
        // gone from the folder already: its space comes back when it is closed, even if the app is killed. Where a file that was removed while open cannot
        // be written, it is made again and keeps its name: it is deleted with the NCZ, and the app deletes the folder of an import it did not live to finish
        #[cfg(unix)]
        if disk::remove(&path).is_ok() {
            if disk::removed_takes_writes(&f, &path) {
                return Ok(Unpacked {
                    file: Some(opened(f)?),
                    path: None,
                });
            }
            f = create()?;
        }
        Ok(Unpacked {
            file: Some(opened(f)?),
            path: Some(path),
        })
    }

    /// Solid: decompressed into a temporary file in `dir` (made when missing), which is read from then on; without `dir` it is only hashed, and cannot be
    /// read afterwards. Block: every block read once (only for an NCA its own hash layers cannot check: nup.rs). Either way the rebuilt NCA's SHA-256 is the
    /// answer. `tick` is called on this thread with the bytes of the body as they go by
    pub fn prepare(&self, dir: Option<&Path>, tick: &mut dyn FnMut(u64)) -> Result<[u8; 32]> {
        if let Some(b) = &self.map.blocks {
            return self.check(b, tick);
        }
        let to = match dir {
            Some(d) => Some((d, self.body_file(d)?)),
            None => None,
        };
        let sha = self.unpack(to.as_ref().map(|(d, u)| (*d, u)), tick)?;
        if let Some((_, u)) = to {
            let _ = self.body.set(u);
        }
        Ok(sha)
    }

    /// The calling thread decompresses each piece of the body and writes it to the file; a second thread encrypts it again and hashes it, in order
    fn unpack(
        &self,
        to: Option<(&Path, &Unpacked)>,
        tick: &mut dyn FnMut(u64),
    ) -> Result<[u8; 32]> {
        let mut head = vec![0u8; HEAD as usize];
        self.read(0, &mut head)?;
        let mut sha = Sha256::new();
        sha.update(&head);
        std::thread::scope(|scope| {
            let (put, got) = sync_channel::<(u64, Vec<u8>)>(UNPACK_SLOTS);
            let (give_back, spare) = sync_channel::<Vec<u8>>(UNPACK_SLOTS);
            for _ in 0..UNPACK_SLOTS {
                let _ = give_back.send(Vec::new());
            }
            let hasher = std::thread::Builder::new()
                .spawn_scoped(scope, move || {
                    for (p, mut b) in got {
                        self.map.encrypt(HEAD + p, &mut b);
                        sha.update(&b);
                        let _ = give_back.send(b);
                    }
                    sha.finish()
                })
                .map_err(|e| nx_err!("cannot create a thread: {}", os_text(&e)))?;
            let done = self.unpack_body(to, &spare, tick, |p, b| put.send((p, b)).is_ok());
            drop(put); // it hashes what it has, then ends
            let sha = hasher.join().map_err(|_| nx_err!("the hasher failed"))?;
            done.map(|()| sha)
        })
    }

    fn unpack_body(
        &self,
        to: Option<(&Path, &Unpacked)>,
        spare: &Receiver<Vec<u8>>,
        tick: &mut dyn FnMut(u64),
        put: impl Fn(u64, Vec<u8>) -> bool,
    ) -> Result<()> {
        let (says, body) = (&self.says, self.body());
        let mut st = Stream::new(self)?;
        let (mut done, mut last) = (0, 1);
        while done < body {
            stopped()?;
            let mut b = spare.recv().map_err(|_| nx_err!("the hasher failed"))?;
            b.resize((body - done).min(SLOT) as usize, 0);
            let mut n = 0;
            while n < b.len() {
                match st.step(&mut b, &mut n)? {
                    Some(Ok(r)) => last = r,
                    Some(Err(e)) if e.window_too_large() => {
                        return Err(nx_err!(
                            "{says} was compressed with a zstd window larger than 128 MiB, more than an import can hold: compress the game again with nsz's default level"
                        ));
                    }
                    Some(Err(e)) => {
                        return Err(nx_err!(
                            "{says} does not decompress ({} at {} of {body} bytes): the file is damaged",
                            e.name(),
                            done + n as u64
                        ));
                    }
                    None => {
                        return Err(nx_err!(
                            "{} is cut off: {} ends after {} of its {body} bytes",
                            self.src,
                            self.name,
                            done + n as u64
                        ));
                    }
                }
            }
            if let Some((dir, Unpacked { file: Some(f), .. })) = to {
                disk::write_at(f.file(), dir, done, &b).map_err(|e| {
                    nx_err!(
                        "unpacking {}: cannot write into {}: {}",
                        self.src,
                        dir.display(),
                        os_text(&e)
                    )
                })?;
            }
            if !put(done, b) {
                return Err(nx_err!("the hasher failed"));
            }
            done += n as u64;
            tick(n as u64);
        }
        // the stream must end here: a frame not finished is a cut-off file, more bytes out of it a damaged one
        while last != 0 {
            let mut n = 0;
            match st.step(&mut [0], &mut n)? {
                None => {
                    return Err(nx_err!(
                        "{} is cut off: {}'s compressed data ends early",
                        self.src,
                        self.name
                    ));
                }
                Some(Err(e)) => {
                    return Err(nx_err!(
                        "{says} does not decompress at its end ({}): the file is damaged",
                        e.name()
                    ));
                }
                Some(Ok(_)) if n != 0 => {
                    return Err(nx_err!(
                        "{says} holds more data than its range table says: the file is damaged"
                    ));
                }
                Some(Ok(r)) => last = r,
            }
        }
        Ok(())
    }

    /// Worker threads decompress groups of consecutive blocks; the calling thread encrypts each group again and hashes it, in order
    fn check(&self, blocks: &Blocks, tick: &mut dyn FnMut(u64)) -> Result<[u8; 32]> {
        let mut sha = Sha256::new();
        let mut head = vec![0u8; HEAD as usize];
        self.read(0, &mut head)?;
        sha.update(&head);
        let (body, group) = (self.body(), (1u64 << blocks.exp).max(SLOT));
        let groups = body.div_ceil(group) as usize;
        // each worker holds one group and has another one ready
        let workers = threads()
            .min(groups)
            .min((RING_BYTES / group / 2) as usize)
            .max(1);
        let read_group = |g: usize, s: &mut Scratch| {
            let p = g as u64 * group;
            let mut b = vec![0u8; (body - p).min(group) as usize];
            let first = (p >> blocks.exp) as usize;
            for (i, to) in b.chunks_mut(1 << blocks.exp).enumerate() {
                self.decode(blocks, first + i, to, s)?;
            }
            Ok(b)
        };
        std::thread::scope(|scope| {
            // worker w reads groups w, w + workers, ... into a channel of its own, so the groups are taken in order
            let mut from: Vec<Receiver<Result<Vec<u8>>>> = Vec::new();
            for w in 0..workers {
                let (put, got) = sync_channel(1);
                let read_group = &read_group;
                std::thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        let mut s = Scratch::default();
                        for g in (w..groups).step_by(workers) {
                            if put.send(read_group(g, &mut s)).is_err() {
                                return;
                            }
                        }
                    })
                    .map_err(|e| nx_err!("cannot create a thread: {}", os_text(&e)))?;
                from.push(got);
            }
            for g in 0..groups {
                stopped()?;
                let b = from[g % workers].recv();
                let mut b = b.map_err(|_| nx_err!("a reader thread failed"))??;
                self.map.encrypt(HEAD + g as u64 * group, &mut b);
                sha.update(&b);
                tick(b.len() as u64);
            }
            Ok::<_, NxError>(())
        })?;
        Ok(sha.finish())
    }
}

/// A solid NCZ's zstd stream, read from the file 1 MiB at a time
struct Stream<'a> {
    z: &'a Ncz,
    dec: Decoder,
    input: Vec<u8>,
    pos: usize,
    /// What is still to read, from the NCZ's start
    at: u64,
}

impl<'a> Stream<'a> {
    fn new(z: &'a Ncz) -> Result<Self> {
        let mut dec = Decoder::new().ok_or_else(|| nx_err!("out of memory"))?;
        if !dec.window_limit(WINDOW_LOG) {
            return Err(nx_err!("zstd: cannot set the window limit"));
        }
        Ok(Self {
            z,
            dec,
            input: Vec::new(),
            pos: 0,
            at: z.map.data,
        })
    }

    /// One step of the decompressor into out[*n..]: what it says (0: a frame ended). None: the file has no more
    fn step(
        &mut self,
        out: &mut [u8],
        n: &mut usize,
    ) -> Result<Option<std::result::Result<usize, ZstdError>>> {
        if self.pos == self.input.len() {
            let k = (self.z.size - self.at).min(1 << 20);
            if k == 0 {
                return Ok(None);
            }
            self.input.resize(k as usize, 0);
            self.pos = 0;
            self.z.read(self.at, &mut self.input)?;
            self.at += k;
        }
        Ok(Some(self.dec.step(&self.input, &mut self.pos, out, n)))
    }
}

fn opened(f: File) -> Result<FileAt> {
    FileAt::of(f).map_err(NxError::from)
}

fn private_dir(p: &Path) -> io::Result<()> {
    #[cfg_attr(windows, allow(unused_mut))]
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    match b.create(p) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        done => done,
    }
}

fn private_file(p: &Path) -> io::Result<File> {
    let mut o = File::options();
    o.read(true).write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(p)
}
