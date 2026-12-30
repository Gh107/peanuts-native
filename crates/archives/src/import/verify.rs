// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A section's bytes checked against the hash layers of its NCA while the importer reads them: where the layers lie, which blocks of them are in use, each
//! block against its SHA-256, and the words of the errors. The importer only: the host's reader never sets a check.
//! Without this check a damaged or cut dump became a .nup with garbled files, and the build stopped later with a raw error (GitHub issue #561).
//! The hashes cover the bytes as stored, so the check sits below the decompression, in Nca::read_raw: the hash levels once in `check`, the data as it is
//! read. The cost on a phone is CPU only: the writer reads every byte anyway, and a read of a part of a block reads its rest (from the page cache, as a rule).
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
//! The files are untrusted and their sizes are 64-bit: nothing is used as a place or a length before it is checked against the section.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::nx::nca::{Check, FS_ROMFS, Nca};
use crate::nx::read_at::{u32le, u64le};
use crate::nx::sha256_raw::{Sha256, sha256};
use crate::nx::{Hex, NxError, Result, nx_err};

type Hash = [u8; 32];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Level {
    off: u64,
    size: u64,
    /// Its blocks that are checked: all of the data's; of a hash level those that hold hashes the next level uses
    blocks: u64,
    block: u32,
}

#[derive(Clone, Debug, PartialEq)]
struct Layers {
    master: Hash,
    /// Five (IVFC) or one (HierarchicalSha256: the table, one block)
    hash: Vec<Level>,
    data: Level,
    /// A short last block is hashed zero-padded to the block size (IVFC), else as it is
    pad: bool,
}

#[derive(Debug, PartialEq)]
enum Refused {
    /// No hash layers, or a layout this reader does not know: not checked
    Unknown,
    BadHeader,
    /// A level, from 1, lies outside the section
    Outside(usize),
    /// A hash level, from 1, too big to hold in memory, and its size
    Huge(usize, u64),
    TableOutside,
}
use Refused::*;

/// How many blocks of `block` bytes; a size so near 2^64 that the sum wraps has none, and then no hash is found for it
fn blocks_of(size: u64, block: u32) -> u64 {
    let block = u64::from(block);
    let up = size.wrapping_add(block).wrapping_sub(1);
    up.checked_div(block).unwrap_or(0)
}

/// SHA-256 of `b` followed by zeros up to `len` bytes
fn block_hash(b: &[u8], len: usize) -> Hash {
    static ZEROS: [u8; 4096] = [0; 4096];
    let mut h = Sha256::new();
    h.update(b);
    let mut z = len.saturating_sub(b.len());
    while z > 0 {
        let k = z.min(ZEROS.len());
        h.update(&ZEROS[..k]);
        z -= k;
    }
    h.finish()
}

fn hash_at(b: &[u8], i: u64) -> Option<&[u8]> {
    let at = usize::try_from(i).ok()?.checked_mul(32)?;
    b.get(at..at.checked_add(32)?)
}

/// Where section `sec`'s hash layers lie, from the NCA header: first its fs header against its own hash, as it is the anchor of everything below it (the
/// master hash, offsets and sizes). `size`: the section as the hashes see it. `sparse`: a sparse base holds only the ranges its update reads, and its
/// update's check covers them
fn layers(
    hdr: &[u8; 0xC00],
    sec: usize,
    hash_type: u8,
    sparse: bool,
    size: u64,
) -> std::result::Result<Layers, Refused> {
    let fh = &hdr[0x400 + 0x200 * sec..0x600 + 0x200 * sec];
    if sha256(fh) != hdr[0x280 + 0x20 * sec..0x2A0 + 0x20 * sec] {
        return Err(BadHeader);
    }
    match hash_type {
        _ if sparse => Err(Unknown),
        3 => ivfc(&fh[8..], size),
        2 => sha256_table(&fh[8..], size),
        _ => Err(Unknown),
    }
}

fn ivfc(p: &[u8], size: u64) -> std::result::Result<Layers, Refused> {
    if &p[..4] != b"IVFC" || u32le(p, 8) != 0x20 || u32le(p, 0xC) != 7 {
        return Err(Unknown);
    }
    let mut hash = Vec::new();
    for i in 0..6 {
        let r = &p[0x10 + 0x18 * i..];
        let (off, len, order) = (u64le(r, 0), u64le(r, 8), u32le(r, 16));
        if !(4..=24).contains(&order) {
            return Err(Unknown); // a block size no NCA has
        }
        if off > size || len > size - off {
            return Err(Outside(i + 1));
        }
        if i < 5 && len > 256 << 20 {
            return Err(Huge(i + 1, len));
        }
        hash.push(Level {
            off,
            size: len,
            blocks: 0,
            block: 1 << order,
        });
    }
    let mut data = hash.pop().unwrap_or_default();
    // A hash level can be longer than the level below it needs: a compressed section's levels are sized for its decompressed data, while they hold the
    // hashes of the stored data, which is shorter (Echoes of Wisdom's RomFS: level 5 has 958 blocks, the stored data needs the hashes in its first 686;
    // the other 272 are zeros, and level 4 holds zeros for them, not their hashes). The console's integrity storage checks a block only when a read needs
    // it, so nothing ever reads those; here too only the blocks that hold hashes the next level uses are checked.
    // The slack can run more than one level deep (Hollow Knight: Silksong's base RomFS: the data's 147,164 blocks need 288 of level 5's 794, so level 5's
    // hashes fill 1 of level 4's 2 blocks, and the second is zeros with a zero hash in level 3): what a level must hold is worked out from the data up.
    data.blocks = blocks_of(data.size, data.block);
    let mut below = data.blocks;
    for v in hash.iter_mut().rev() {
        v.blocks = blocks_of(below.wrapping_mul(32).min(v.size), v.block);
        below = v.blocks;
    }
    Ok(Layers {
        master: p[0xC0..0xE0].try_into().unwrap(),
        hash,
        data,
        pad: true,
    })
}

fn sha256_table(p: &[u8], size: u64) -> std::result::Result<Layers, Refused> {
    let block = u32le(p, 0x20);
    if u32le(p, 0x24) != 2 || block == 0 || block > 16 << 20 {
        return Err(Unknown);
    }
    let (toff, tsize) = (u64le(p, 0x28), u64le(p, 0x30));
    let (off, dsize) = (u64le(p, 0x38), u64le(p, 0x40));
    if toff > size || tsize > size - toff || off > size || dsize > size - off || tsize > 64 << 20 {
        return Err(TableOutside);
    }
    Ok(Layers {
        master: p[..0x20].try_into().unwrap(),
        hash: vec![Level {
            off: toff,
            size: tsize,
            blocks: 1,
            block: tsize as u32,
        }],
        data: Level {
            off,
            size: dsize,
            blocks: blocks_of(dsize, block),
            block,
        },
        pad: false,
    })
}

/// Whether the blocks in use of a hash level (its bytes `data`) match their hashes in `above`
fn level_matches(v: &Level, data: &[u8], above: &[u8]) -> bool {
    (0..v.blocks).all(|b| {
        let at = (b * u64::from(v.block)) as usize;
        let end = data.len().min(at + v.block as usize);
        // a short last block is IVFC's, zero-padded: a table is one whole block
        data.get(at..end)
            .is_some_and(|d| Some(&block_hash(d, v.block as usize)[..]) == hash_at(above, b))
    })
}

/// Whether an error says which file is damaged already: a patch's base (its own check), or a compressed file whose block does not decompress. That file
/// is the one to replace, so the error is passed on as it is
fn names_its_file(e: &NxError) -> bool {
    e.0.contains(" is damaged: ") || e.0.contains("the file is damaged")
}

/// The check of one section
pub struct Verify {
    l: Layers,
    /// The last hash level: one SHA-256 per block of the data level
    hash: Vec<u8>,
    /// A bit per block: checked
    done: Vec<AtomicU64>,
    /// "RomFS" or "ExeFS", for the messages
    part: &'static str,
    /// "<file>: the update v131072"
    what: String,
}

impl Verify {
    /// "<what> is damaged: <why>" (the app's card names the file from it: dev.peanuts.build.Compressed.failure)
    fn damaged(&self, why: impl std::fmt::Display) -> NxError {
        nx_err!("{} is damaged: {why}", self.what)
    }

    fn refused(&self, why: Refused) -> NxError {
        let part = self.part;
        match why {
            Unknown | BadHeader => self.damaged(format!(
                "the header of its {part} does not match its checksum"
            )),
            Outside(i) => self.damaged(format!("level {i} of its {part} lies outside it")),
            Huge(i, n) => self.damaged(format!("hash level {i} of its {part} is {n} bytes")),
            TableOutside => self.damaged(format!("the hash table of its {part} lies outside it")),
        }
    }

    /// The hash levels from the first down, each read and checked against the one before; the last stays
    fn load_levels(&mut self, n: &Nca, sec: usize) -> Result<()> {
        let part = self.part;
        let mut above = self.l.master.to_vec(); // the first level's one block
        for (i, level) in self.l.hash.iter().enumerate() {
            let i = i + 1;
            let mut b = vec![0; level.size as usize]; // at most 256 MiB (ivfc, sha256_table)
            // the check's own read, not checked again
            n.read_unchecked(sec, level.off, &mut b).map_err(|e| {
                if names_its_file(&e) {
                    return e;
                }
                self.damaged(format!("hash level {i} of its {part} cannot be read ({e})"))
            })?;
            let hashes = above.len() as u64 / 32;
            if level.blocks > hashes {
                return Err(self.damaged(format!(
                    "level {i} of its {part} has {} blocks and only {hashes} checksums",
                    level.blocks
                )));
            }
            if !level_matches(level, &b, &above) {
                return Err(self.damaged(if self.l.hash.len() == 1 {
                    format!("the hash table of its {part} does not match its checksum")
                } else {
                    format!("hash level {i} of its {part} does not match its checksum")
                }));
            }
            above = b;
        }
        let (blocks, hashes) = (self.l.data.blocks, above.len() as u64 / 32);
        if blocks > hashes {
            return Err(self.damaged(format!(
                "the data of its {part} has {blocks} blocks and only {hashes} checksums"
            )));
        }
        self.hash = above;
        self.done = (0..blocks.div_ceil(64))
            .map(|_| AtomicU64::new(0))
            .collect();
        Ok(())
    }

    /// Whether block `b` of the data matches: `p` are its bytes, the last block's fewer
    fn matches(&self, b: u64, p: &[u8]) -> bool {
        let len = if self.l.pad {
            self.l.data.block as usize
        } else {
            p.len()
        };
        if hash_at(&self.hash, b) != Some(&block_hash(p, len)[..]) {
            return false;
        }
        self.done[(b >> 6) as usize].fetch_or(1 << (b & 63), Relaxed);
        true
    }

    /// Data blocks checked so far, of how many
    pub fn count(&self) -> (u64, u64) {
        let done = self
            .done
            .iter()
            .map(|w| u64::from(w.load(Relaxed).count_ones()));
        (done.sum(), self.l.data.blocks)
    }
}

impl Check for Verify {
    /// The blocks of the data level that [off, off + buf.len()) touches, each checked once: from buf when the read holds the whole block, else read whole
    /// first. Two threads that meet at one block both hash it
    fn read(&self, n: &Nca, sec: usize, off: u64, buf: &[u8]) -> Result<()> {
        let d = &self.l.data;
        let (end, data_end) = (off + buf.len() as u64, d.off + d.size);
        if buf.is_empty() || d.size == 0 || end <= d.off || off >= data_end {
            return Ok(());
        }
        let block = u64::from(d.block);
        let first = (off.max(d.off) - d.off) / block;
        let last = (end.min(data_end) - 1 - d.off) / block;
        for b in first..=last {
            let start = d.off + b * block;
            let len = (data_end - start).min(block);
            let word = self.done.get((b >> 6) as usize);
            if word.is_some_and(|w| w.load(Relaxed) & (1 << (b & 63)) != 0) {
                continue;
            }
            let good = if b >= d.blocks {
                false
            } else if start >= off && start + len <= end {
                let at = (start - off) as usize;
                self.matches(b, &buf[at..at + len as usize])
            } else {
                let mut whole = vec![0; len as usize];
                n.read_unchecked(sec, start, &mut whole).map_err(|e| {
                    if names_its_file(&e) {
                        return e;
                    }
                    self.damaged(format!(
                        "its {} cannot be read at {} ({e})",
                        self.part,
                        Hex(start)
                    ))
                })?;
                self.matches(b, &whole)
            };
            if !good {
                return Err(self.damaged(format!(
                    "the bytes at {} of its {} do not match their checksum",
                    Hex(start),
                    self.part
                )));
            }
        }
        Ok(())
    }

    fn blocks(&self) -> (u64, u32) {
        (self.l.data.off, self.l.data.block)
    }
}

/// Sets up the check of a section: the fs header against its SHA-256 in the NCA header, then a RomFS's IVFC levels or a PFS0's hash table, each block of a
/// level against its hash one level up, from the master hash in the fs header down. From then on every raw read of the data level is checked against them as
/// it is read, each block once. `what` names the file in the messages ("<file>: the update v131072"). None: a section without hash layers this reader knows
/// (nothing is checked then). An error: a level does not match or cannot be read, the file is damaged or incomplete. A patch (BKTR) section is set up after
/// Nca::set_base: its levels are read through the patched image
pub fn check(n: &mut Nca, sec: usize, what: &str) -> Result<Option<Arc<Verify>>> {
    let s = n.sec(sec)?;
    let mut v = Verify {
        l: Layers {
            master: [0; 32],
            hash: Vec::new(),
            data: Level::default(),
            pad: false,
        },
        hash: Vec::new(),
        done: Vec::new(),
        part: if s.fs_type == FS_ROMFS {
            "RomFS"
        } else {
            "ExeFS"
        },
        what: what.into(),
    };
    let size = n.raw_size(sec)?;
    v.l = match layers(
        &n.hdr,
        sec,
        s.hash_type,
        s.sparse.is_some(),
        size.unwrap_or(0),
    ) {
        Err(Unknown) => return Ok(None),
        Err(BadHeader) => return Err(v.refused(BadHeader)),
        _ if size.is_none() => {
            return Err(nx_err!("{}: patch section {sec} has no base yet", n.id));
        }
        Err(why) => return Err(v.refused(why)),
        Ok(l) => l,
    };
    v.load_levels(n, sec)?;
    if super::debug() {
        eprintln!(
            "nximport: {what}: section {sec} ({}) is checked as it is read: {} blocks of {} bytes from {:#x}",
            v.part, v.l.data.blocks, v.l.data.block, v.l.data.off
        );
    }
    let v = Arc::new(v);
    n.set_check(sec, v.clone());
    Ok(Some(v))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(h: &mut [u8], at: usize, v: &[u8]) {
        h[at..at + v.len()].copy_from_slice(v);
    }

    /// Section 1's layers from an fs header
    fn found(fh: &[u8; 0x200], hash_type: u8, size: u64) -> std::result::Result<Layers, Refused> {
        let mut hdr = [0; 0xC00];
        put(&mut hdr, 0x600, fh);
        put(&mut hdr, 0x2A0, &sha256(fh));
        let l = layers(&hdr, 1, hash_type, false, size);
        assert_eq!(layers(&hdr, 1, hash_type, true, size), Err(Unknown));
        hdr[0x600 + 0x1FF] ^= 1;
        assert_eq!(layers(&hdr, 1, hash_type, false, size), Err(BadHeader));
        l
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
        let l = found(&fh, 3, 1 << 40).unwrap();
        assert!(l.pad);
        let blocks: Vec<u64> = l.hash.iter().map(|v| v.blocks).collect();
        assert_eq!(blocks, [1, 1, 1, 1, 288]);
        assert_eq!(l.data.blocks, 147_164);
        assert_eq!(found(&fh, 3, 1 << 20), Err(Outside(5)));
        put(&mut fh, 0x18 + 8, &(1u64 << 30).to_le_bytes());
        assert_eq!(found(&fh, 3, 1 << 40), Err(Huge(1, 1 << 30)));
        fh[0x18 + 16] = 25;
        assert_eq!(found(&fh, 3, 1 << 40), Err(Unknown));
    }

    #[test]
    fn a_table_outside_and_a_size_near_the_end_of_64_bits() {
        let mut fh = [0; 0x200];
        put(&mut fh, 0x28, &0x200u32.to_le_bytes());
        fh[0x2C] = 2;
        put(&mut fh, 0x40, &0x100u64.to_le_bytes());
        put(&mut fh, 0x48, &(u64::MAX - 0x100).to_le_bytes());
        // the sum wraps: no blocks, so no hash is found for any byte of it
        assert_eq!(found(&fh, 2, u64::MAX).unwrap().data.blocks, 0);
        assert_eq!(found(&fh, 2, 0x1000), Err(TableOutside));
    }

    #[test]
    fn an_error_that_names_its_file_is_passed_on() {
        let named = |e: &str| names_its_file(&NxError(e.into()));
        assert!(named(
            "base.nsp: the base game is damaged: the bytes at 0x10 of its RomFS do not match their checksum"
        ));
        assert!(named(
            "base.nsz: 00.ncz: block 3 does not decompress (Data corruption detected): the file is damaged"
        ));
        assert!(!named("read past the end of the file") && !named(""));
    }
}
