// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What an import wrote before the app was killed, kept for the next one.
//!
//! The writer (nup.rs) puts the files into the .nup in node order, so what is finished is a prefix of them. Beside the .nup lies its log: the import's id
//! (32 bytes); the file it is in the middle of (`part`: many games are one file of some GB); then a record for each finished file: where its bytes lie
//! (u64), their SHA-256, and 8 bytes of a SHA-256 over the id, the file's number and the record. The .nup's bytes reach the storage before the log names
//! them, so it holds after a power loss too; a record that does not hold ends the prefix.
//!
//! `load` cuts the log to what it took before the writer touches the .nup, so a log never speaks for bytes written after it. A file in the middle whose
//! bytes the writer took back since (an earlier file has the same) does no harm: its hash is of its true bytes, so it is found equal and taken back again.
//! The id is over the NCAs' headers, whose hashes cover every byte of the game, the names, and each file's place: another dump, another update or another
//! choice of add-ons starts over.

use std::fs::File;
use std::io;
use std::path::PathBuf;

use super::disk;
use super::nup::{Placed, Source};
use crate::nx::read_at::{FileAt, ReadAt, u64le};
use crate::nx::sha256_raw::Sha256;

const RECORD: usize = 48;
/// The file in the middle: its number, its bytes that are there, their hash so far, and 8 bytes of a SHA-256 over the id and these
const PART: usize = 16 + Sha256::STATE + 8;
const HEAD: u64 = 32 + PART as u64;

/// How much is written between two entries in the log: what a kill can cost
pub(super) fn every() -> u64 {
    super::tuned(super::Tune::LogEvery, 128 << 20)
}

/// What is there already
pub struct Kept {
    /// The files that are finished
    pub files: usize,
    /// Where the next file's bytes go; how many of them are there, and their hash so far
    pub pos: u64,
    pub part: u64,
    pub state: Sha256,
    /// All bytes that are there
    pub bytes: u64,
}

pub struct Log {
    /// None: it could not be written, and is given up; the import goes on
    file: Option<File>,
    path: PathBuf,
    id: [u8; 32],
    logged: usize,
    /// How far the .nup was when the log was last written
    synced: u64,
}

impl Drop for Log {
    /// The log never outlives an import that ends, well or not
    fn drop(&mut self) {
        self.file = None;
        let _ = disk::remove(&self.path);
    }
}

fn digest(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    parts.iter().for_each(|p| h.update(p));
    h.finish()
}

fn record(id: &[u8; 32], n: usize, at: u64, sha: &[u8; 32]) -> [u8; RECORD] {
    let mut r = [0; RECORD];
    r[..8].copy_from_slice(&at.to_le_bytes());
    r[8..40].copy_from_slice(sha);
    let sum = digest(&[id, &(n as u32).to_le_bytes(), &r[..40]]);
    r[40..].copy_from_slice(&sum[..8]);
    r
}

fn part(id: &[u8; 32], n: usize, bytes: u64, state: &[u8; Sha256::STATE]) -> [u8; PART] {
    let mut r = [0; PART];
    r[..8].copy_from_slice(&(n as u64).to_le_bytes());
    r[8..16].copy_from_slice(&bytes.to_le_bytes());
    r[16..PART - 8].copy_from_slice(state);
    let sum = digest(&[id, &r[..PART - 8]]);
    r[PART - 8..].copy_from_slice(&sum[..8]);
    r
}

/// Where the bytes after `size` bytes at `at` go
pub fn after(at: u64, size: u64) -> u64 {
    (at + size + 15) & !15
}

impl Log {
    /// The files that the log of an earlier import of the same game names and the .nup (`nup_size` bytes of it) holds: they are filled in in `placed`.
    /// Nothing: the log starts anew. `seed`: a hash of the NCAs' headers and the names; `blob`: where the first file's bytes go
    pub fn load(
        path: PathBuf,
        seed: &[u8; 32],
        files: &[Source],
        placed: &mut [Placed],
        blob: u64,
        nup_size: u64,
    ) -> (Self, Kept) {
        let mut h = Sha256::new();
        h.update(b"nup-resume 1");
        h.update(seed);
        h.update(&blob.to_le_bytes());
        for f in files {
            for v in [f.size, f.off, f.sec as u64] {
                h.update(&v.to_le_bytes());
            }
        }
        let mut log = Self {
            file: disk::open_kept(&path).ok(),
            path,
            id: h.finish(),
            logged: 0,
            synced: blob,
        };
        let mut kept = Kept {
            files: 0,
            pos: blob,
            part: 0,
            state: Sha256::new(),
            bytes: 0,
        };
        let mid = log.read(files, placed, blob, nup_size, &mut kept);
        (log.logged, log.synced) = (kept.files, kept.pos + kept.part);
        // nothing the log says past here is true once the writer goes on
        let start = |f: &File| -> io::Result<()> {
            disk::truncate(f, &log.path, HEAD + (kept.files * RECORD) as u64)?;
            disk::write_at(f, &log.path, 0, &log.id)?;
            disk::write_at(f, &log.path, 32, &mid)?;
            disk::sync(f, &log.path)
        };
        if log.file.as_ref().is_some_and(|f| start(f).is_err()) {
            log.give_up();
        }
        (log, kept)
    }

    /// Takes over what holds; the entry of the file in the middle, zeros when there is none
    fn read(
        &self,
        files: &[Source],
        placed: &mut [Placed],
        blob: u64,
        nup_size: u64,
        kept: &mut Kept,
    ) -> [u8; PART] {
        let none = [0u8; PART];
        let file = self.file.as_ref().and_then(|f| f.try_clone().ok());
        let Some(file) = file.and_then(|f| FileAt::of(f).ok()) else {
            return none;
        };
        let mut id = [0u8; 32];
        if file.read_at(0, &mut id).is_err() || id != self.id {
            return none;
        }
        for (n, (f, p)) in files.iter().zip(placed.iter_mut()).enumerate() {
            let mut rec = [0u8; RECORD];
            if file.read_at(HEAD + (n * RECORD) as u64, &mut rec).is_err() {
                break;
            }
            let (at, sha) = (u64le(&rec, 0), rec[8..40].try_into().unwrap());
            let own = at == kept.pos;
            let fits = f.size <= nup_size && at <= nup_size - f.size;
            let there = f.size == 0 || at >= blob && fits && (own || at < kept.pos);
            if rec != record(&self.id, n, at, &sha) || !there {
                break;
            }
            *p = Placed {
                at,
                sha,
                shared: f.size != 0 && !own,
                written: true,
            };
            if f.size != 0 && own {
                kept.pos = after(at, f.size);
            }
            kept.bytes += f.size;
            kept.files += 1;
        }
        // the file it was in the middle of: the next one after the records
        let mut mid = [0u8; PART];
        let Some(f) = files.get(kept.files) else {
            return none;
        };
        if file.read_at(32, &mut mid).is_err() {
            return none;
        }
        let bytes = u64le(&mid, 8);
        let state: [u8; Sha256::STATE] = mid[16..PART - 8].try_into().unwrap();
        let fits = kept.pos <= nup_size && bytes <= nup_size - kept.pos;
        if bytes == 0
            || bytes >= f.size
            || !fits
            || mid != part(&self.id, kept.files, bytes, &state)
        {
            return none;
        }
        let Some(state) = Sha256::load(&state) else {
            return none;
        };
        placed[kept.files].written = true;
        (kept.part, kept.state) = (bytes, state);
        kept.bytes += bytes;
        mid
    }

    fn give_up(&mut self) {
        self.file = None;
        let _ = disk::remove(&self.path);
    }

    /// After the first `done` files and `bytes` of the next one (`state`: their hash) are written, which ends at `end` in the .nup: once enough was written
    /// since the last time, it is brought to the storage and then enters the log. A log that cannot be written is given up; the import goes on
    pub fn save(
        &mut self,
        nup: (&File, &std::path::Path),
        placed: &[Placed],
        done: usize,
        end: u64,
        bytes: u64,
        state: &Sha256,
    ) {
        self.synced = self.synced.min(end); // the bytes of a file an earlier one equals were taken back
        let Some(log) = &self.file else { return };
        if end < self.synced + every() {
            return;
        }
        let mut write = || -> io::Result<()> {
            disk::sync(nup.0, nup.1)?;
            while self.logged < done {
                let p = &placed[self.logged];
                let rec = record(&self.id, self.logged, p.at, &p.sha);
                let at = HEAD + (self.logged * RECORD) as u64;
                disk::write_at(log, &self.path, at, &rec)?;
                self.logged += 1;
            }
            if bytes > 0 {
                let mid = part(&self.id, done, bytes, &state.save());
                disk::write_at(log, &self.path, 32, &mid)?;
            }
            disk::sync(log, &self.path)
        };
        match write() {
            Ok(()) => self.synced = end,
            Err(_) => self.file = None,
        }
    }
}
