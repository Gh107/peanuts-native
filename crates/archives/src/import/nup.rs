// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The .nup writer. The file is as packer/nup.py and the host's reader (crates/rt-horizon/src/nup_image.rs) define it: superblock 0x80, TOC (packages 0x40,
//! dirs 0x18, files 0x50, children u32, string pool), blob of 16-byte-aligned raw extents (codec 0), equal files sharing one extent, then each package's
//! meta block as the nup packer places them.
//!
//! The blob is a pipeline. The files go in node order and every byte of the .nup is decided in that order (an extent's place, sharing an equal earlier
//! extent, the shortcut over the base's files), exactly as one thread writing file after file would; what runs in parallel is the reading (decrypt and
//! decompress) of consecutive slots. A slot (~4 MiB) is a run of segments: pieces of one big file, or many whole small files back to back (so neighbouring
//! files share the LZ4 block they lie in), cut where a block ends (Nca::piece_end) so none is decompressed by two workers. One thread hashes in order (a
//! file's hash is one serial chain), the caller's thread writes in order and keeps the bookkeeping.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};

use super::resume::{Kept, Log, after};
use super::tree::Tree;
use super::{Progress, STEP, Tune, disk, stopped, threads, tuned};
use crate::nx::nca::Nca;
use crate::nx::read_at::os_text;
use crate::nx::sha256_raw::{Sha256, sha256};
use crate::nx::{Result, nx_err};

/// Slots in flight, and their bytes (one slot always goes)
const SLOTS: usize = 16;
const BUDGET: usize = 64 << 20;
const MAX_SEGMENTS: usize = 4096;
const NO_DIR: u32 = u32::MAX;

/// A package's ExeFS or RomFS: the section and its files
pub struct Part {
    pub nca: Arc<Nca>,
    pub sec: usize,
    pub tree: Tree,
}

pub struct Package {
    /// 0 base, 1 update, 2 add-on
    pub kind: u8,
    pub title_id: u64,
    pub version: u32,
    /// 1: an update that needs no base
    pub flags: u8,
    /// "base", "update/<version>", ...: its files' steps in the progress are "<selector>/exefs" and "<selector>/romfs"
    pub selector: String,
    pub exefs: Option<Part>,
    pub romfs: Option<Part>,
    pub meta: Vec<u8>,
}

/// Records of a package's meta block (SPEC, 5): a type (u16), a zero (u16), a size (u32) and the bytes, no padding, sorted by type. The spec's own type
/// numbers: the nup packer from a55uka/nup 1d904e10 on writes them one lower and so has a type 0 record, which tells the readers (Nup.Meta.shifted,
/// peanuts-docs/development/android/NUP.md); this writer never writes a type 0
#[derive(Clone, Copy)]
pub enum Record {
    Npdm = 1,
    Nacp = 2,
    Icon = 3,
    Version = 4,
    Title = 5,
    Publisher = 6,
}

/// The records that have bytes
pub fn meta_block(records: &[(Record, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (kind, b) in records.iter().filter(|r| !r.1.is_empty()) {
        out.extend((*kind as u16).to_le_bytes());
        out.extend([0, 0]);
        out.extend((b.len() as u32).to_le_bytes());
        out.extend_from_slice(b);
    }
    out
}

/// A file of the .nup: `size` bytes at `off` of a section
pub struct Source {
    pub nca: Arc<Nca>,
    pub sec: usize,
    pub off: u64,
    pub size: u64,
    name: Vec<u8>,
    /// Its index in `Plan::steps`
    step: usize,
}

/// Where a file's bytes went. `written`: it was taken up, so a later file may share its place
#[derive(Clone, Copy, Default)]
pub struct Placed {
    pub at: u64,
    pub sha: [u8; 32],
    pub shared: bool,
    pub written: bool,
}

#[derive(Clone, Copy)]
enum Kid {
    Dir(u32),
    File(u32),
}

struct Dir {
    name: Vec<u8>,
    kids: Vec<Kid>,
}

/// Every folder first, breadth first from the package roots (a folder's children are one run of child slots), then the files in the folders' order
struct Plan {
    dirs: Vec<Dir>,
    files: Vec<Source>,
    /// Each package's [exefs, romfs] folder
    parts: Vec<[u32; 2]>,
    steps: Vec<String>,
}

impl Plan {
    fn new(packages: &[Package]) -> Self {
        // where a folder comes from: a package's root, or a node of its ExeFS or RomFS
        enum From {
            Root(usize),
            Node(usize, usize, usize),
        }
        let part = |p: usize, k: usize| [&packages[p].exefs, &packages[p].romfs][k].as_ref();
        let mut from: Vec<From> = (0..packages.len()).map(From::Root).collect();
        let mut dirs: Vec<Dir> = Vec::new();
        let mut parts = vec![[NO_DIR; 2]; packages.len()];
        let mut names: Vec<Vec<u8>> = vec![Vec::new(); packages.len()];
        let mut i = 0;
        while i < from.len() {
            let mut kids = Vec::new();
            let mut new = Vec::new();
            match from[i] {
                From::Root(p) => {
                    for (k, name) in ["exefs", "romfs"].into_iter().enumerate() {
                        if part(p, k).is_some() {
                            parts[p][k] = (from.len() + new.len()) as u32;
                            kids.push(Kid::Dir(parts[p][k]));
                            names.push(name.into());
                            new.push(From::Node(p, k, 0));
                        }
                    }
                }
                From::Node(p, k, n) => {
                    let nodes = part(p, k).map_or(&[][..], |x| &x.tree.nodes);
                    for &kid in &nodes[n].kids {
                        if nodes[kid].is_dir {
                            kids.push(Kid::Dir((from.len() + new.len()) as u32));
                            names.push(nodes[kid].name.clone());
                            new.push(From::Node(p, k, kid));
                        } else {
                            kids.push(Kid::File(kid as u32)); // its node for now
                        }
                    }
                }
            }
            from.extend(new);
            dirs.push(Dir {
                name: std::mem::take(&mut names[i]),
                kids,
            });
            i += 1;
        }
        let mut files = Vec::new();
        for (d, from) in dirs.iter_mut().zip(&from) {
            let From::Node(p, k, _) = *from else { continue };
            let Some(part) = part(p, k) else { continue };
            for kid in &mut d.kids {
                let Kid::File(node) = kid else { continue };
                let n = &part.tree.nodes[*node as usize];
                *node = files.len() as u32;
                files.push(Source {
                    nca: part.nca.clone(),
                    sec: part.sec,
                    off: n.off,
                    size: n.size,
                    name: n.name.clone(),
                    step: 2 * p + k,
                });
            }
        }
        let steps = packages.iter().flat_map(|p| {
            [
                format!("{}/exefs", p.selector),
                format!("{}/romfs", p.selector),
            ]
        });
        Self {
            steps: steps.collect(),
            dirs,
            files,
            parts,
        }
    }

    /// The string pool, each name once, and where each folder's and then each file's name lies in it
    fn names(&self) -> (Vec<u8>, Vec<u32>) {
        let (mut pool, mut known) = (Vec::new(), HashMap::<&[u8], u32>::new());
        let all = self.dirs.iter().map(|d| &d.name[..]);
        let at = all
            .chain(self.files.iter().map(|f| &f.name[..]))
            .map(|n| {
                *known.entry(n).or_insert_with(|| {
                    pool.extend_from_slice(n);
                    (pool.len() - n.len()) as u32
                })
            })
            .collect();
        (pool, at)
    }
}

/// The base's RomFS as an update's files can share it: the base's NCA, and its files by where they lie in the section
struct BaseFiles<'a> {
    nca: &'a Arc<Nca>,
    by_off: Vec<usize>,
}

impl BaseFiles<'_> {
    /// The base's file whose bytes update file `f` has: one unbroken run of the base's bytes, where the base has a file of that very size
    fn same_as(&self, f: &Source, files: &[Source], placed: &[Placed]) -> Option<usize> {
        if !f.nca.patches(self.nca) {
            return None;
        }
        let off = f.nca.base_offset(f.sec, f.off, f.size)?;
        let from = self.by_off.partition_point(|&i| files[i].off < off);
        self.by_off[from..]
            .iter()
            .copied()
            .take_while(|&i| files[i].off == off)
            .find(|&i| placed[i].written && files[i].size == f.size)
    }
}

/// A piece of a file in a slot; `share`: the base's file it has the bytes of, and then no bytes of its own, as an empty file
struct Segment {
    file: usize,
    off: u64,
    len: usize,
    share: Option<usize>,
    last: bool,
}

#[derive(Default)]
struct Slot {
    segments: Vec<Segment>,
    buf: Vec<u8>,
    used: usize,
}

/// A slot whose files are hashed: the hashes of those that end in it, and the hash so far of one that goes on in the next
struct Hashed {
    slot: Slot,
    sha: Vec<[u8; 32]>,
    after: Sha256,
}

type Read = Result<Slot>;

/// Reads the slots as they come
fn worker(jobs: &Mutex<Receiver<(Slot, SyncSender<Read>)>>, files: &[Source], stop: &AtomicBool) {
    loop {
        let job = jobs.lock().unwrap_or_else(|p| p.into_inner()).recv();
        let Ok((mut slot, put)) = job else { return };
        if stop.load(Ordering::Relaxed) {
            continue;
        }
        if slot.buf.len() < slot.used {
            slot.buf.resize(slot.used, 0);
        }
        let mut rest = &mut slot.buf[..];
        let read = slot
            .segments
            .iter()
            .filter(|s| s.len != 0)
            .try_for_each(|s| {
                let f = &files[s.file];
                let (now, later) = std::mem::take(&mut rest).split_at_mut(s.len);
                rest = later;
                f.nca.read(f.sec, f.off + s.off, now)
            });
        let _ = put.send(read.map(|()| slot));
    }
}

/// Hashes the slots in their order
fn hasher(slots: Receiver<Receiver<Read>>, put: Sender<Result<Hashed>>, mut h: Sha256) {
    for slot in slots {
        let Ok(read) = slot.recv() else { return };
        let done = read.map(|slot| {
            let (mut at, mut sha) = (0, Vec::new());
            for s in slot.segments.iter().filter(|s| s.len != 0) {
                if s.off == 0 {
                    h = Sha256::new();
                }
                h.update(&slot.buf[at..at + s.len]);
                at += s.len;
                if s.last {
                    sha.push(std::mem::take(&mut h).finish());
                }
            }
            Hashed {
                slot,
                sha,
                after: h.clone(),
            }
        });
        if put.send(done).is_err() {
            return;
        }
    }
}

struct Writer<'a> {
    file: File,
    path: &'a Path,
    plan: &'a Plan,
    placed: Vec<Placed>,
    base: Option<BaseFiles<'a>>,
    log: Log,
    progress: Progress<'a>,
    done: u64,
    total: u64,
}

impl Writer<'_> {
    fn advance(&mut self, file: usize, mut n: u64) {
        let step = &self.plan.steps[self.plan.files[file].step];
        while n > 0 {
            let k = n.min(STEP);
            self.done += k;
            n -= k;
            (self.progress)(step, self.done, self.total);
        }
    }

    /// The next slot from file `*fi` at `*fo` on; both move on
    fn build(&mut self, slot: &mut Slot, fi: &mut usize, fo: &mut u64, size: usize) {
        slot.segments.clear();
        slot.used = 0;
        let files = &self.plan.files;
        while *fi < files.len() && slot.used < size && slot.segments.len() < MAX_SEGMENTS {
            let f = &files[*fi];
            let mut s = Segment {
                file: *fi,
                off: *fo,
                len: 0,
                share: None,
                last: true,
            };
            if *fo == 0 {
                self.placed[*fi].written = true;
                if f.size != 0 {
                    let base = self.base.as_ref();
                    s.share = base.and_then(|b| b.same_as(f, files, &self.placed));
                }
            }
            if f.size != 0 && s.share.is_none() {
                let want = (*fo + (size - slot.used) as u64).min(f.size);
                // a damaged table can name any place: the read then says so
                let at = |o: u64| f.off.saturating_add(o);
                let end = f.nca.piece_end(f.sec, at(*fo), at(want), at(f.size));
                let end = end.saturating_sub(f.off).clamp(want, f.size);
                s.len = (end - *fo) as usize;
                s.last = end == f.size;
            }
            slot.used += s.len;
            (*fi, *fo) = if s.last {
                (*fi + 1, 0)
            } else {
                (*fi, *fo + s.len as u64)
            };
            slot.segments.push(s);
        }
    }

    /// A hashed slot into the .nup
    fn put(&mut self, h: &Hashed, start: &mut u64, pos: &mut u64, known: &mut Known) -> Result<()> {
        let (mut at, mut sha) = (0, h.sha.iter());
        for s in &h.slot.segments {
            let size = self.plan.files[s.file].size;
            if size == 0 {
                self.placed[s.file].sha = sha256(b"");
                continue;
            }
            if let Some(b) = s.share {
                self.placed[s.file] = Placed {
                    shared: true,
                    ..self.placed[b]
                };
                self.advance(s.file, size);
                continue;
            }
            if s.off == 0 {
                *start = *pos;
            }
            let b = &h.slot.buf[at..at + s.len];
            disk::write_at(&self.file, self.path, *start + s.off, b)
                .map_err(|e| nx_err!("write failed: {}", os_text(&e)))?;
            at += s.len;
            self.advance(s.file, s.len as u64);
            if !s.last {
                continue;
            }
            let p = &mut self.placed[s.file];
            p.sha = *sha
                .next()
                .ok_or_else(|| nx_err!("a file's hash is missing"))?;
            if let Some(&same) = known.get(&(size, p.sha)) {
                (p.at, p.shared) = (same, true);
                disk::truncate(&self.file, self.path, *start)
                    .map_err(|e| nx_err!("truncate failed: {}", os_text(&e)))?;
            } else {
                p.at = *start;
                *pos = after(*start, size);
                known.insert((size, p.sha), *start);
            }
        }
        if let Some(z) = h.slot.segments.last() {
            let part = if z.last { 0 } else { z.off + z.len as u64 };
            let done = z.file + usize::from(z.last);
            let nup = (&self.file, self.path);
            self.log
                .save(nup, &self.placed, done, *pos + part, part, &h.after);
        }
        Ok(())
    }

    /// Every file's bytes from `kept.pos` on
    fn blob(&mut self, kept: Kept) -> Result<()> {
        let files = &self.plan.files;
        let size = tuned(Tune::Slot, 4 << 20) as usize;
        let mut known = Known::new();
        for (f, p) in files.iter().zip(&self.placed).take(kept.files) {
            if f.size != 0 && !p.shared {
                known.entry((f.size, p.sha)).or_insert(p.at);
            }
        }
        let stop = AtomicBool::new(false);
        let (to_worker, jobs) = channel();
        let jobs = Mutex::new(jobs);
        std::thread::scope(|scope| {
            let mut workers = 0;
            for _ in 0..threads() {
                let t = std::thread::Builder::new();
                match t.spawn_scoped(scope, || worker(&jobs, files, &stop)) {
                    Ok(_) => workers += 1,
                    Err(e) if workers == 0 => {
                        return Err(nx_err!("cannot create a worker thread: {}", os_text(&e)));
                    }
                    Err(_) => break,
                }
            }
            let (to_hasher, slots) = channel();
            let (put, hashed) = channel();
            std::thread::Builder::new()
                .spawn_scoped(scope, move || hasher(slots, put, kept.state))
                .map_err(|e| nx_err!("cannot create the hasher thread: {}", os_text(&e)))?;
            let mut run = || {
                let (mut fi, mut fo) = (kept.files, kept.part);
                let (mut pos, mut start) = (kept.pos, kept.pos);
                let mut built = None;
                let mut spare: Vec<Slot> = Vec::new();
                let mut inflight = VecDeque::<usize>::new();
                let mut bytes = 0;
                loop {
                    // the files are walked once, in order, so `written` means "earlier in order"
                    while (fi < files.len() || built.is_some()) && inflight.len() < SLOTS {
                        let slot: Slot = built.take().unwrap_or_else(|| {
                            let mut s = spare.pop().unwrap_or_default();
                            self.build(&mut s, &mut fi, &mut fo, size);
                            s
                        });
                        if bytes != 0 && bytes + slot.used > BUDGET {
                            built = Some(slot); // until the first in flight is written
                            break;
                        }
                        bytes += slot.used;
                        inflight.push_back(slot.used);
                        let (put, read) = sync_channel(1);
                        let gone = |_| nx_err!("a reader thread failed");
                        to_worker.send((slot, put)).map_err(|_| gone(()))?;
                        to_hasher.send(read).map_err(|_| gone(()))?;
                    }
                    let Some(used) = inflight.pop_front() else {
                        return Ok(());
                    };
                    let h = hashed.recv();
                    let mut h = h.map_err(|_| nx_err!("a reader thread failed"))??;
                    stopped()?;
                    self.put(&h, &mut start, &mut pos, &mut known)?;
                    bytes -= used;
                    if h.slot.buf.len() > 2 * size {
                        h.slot.buf = Vec::new(); // a slot that grew for a huge block gives the memory back
                    }
                    spare.push(h.slot);
                }
            };
            let done = run();
            stop.store(true, Ordering::Relaxed);
            drop(to_worker);
            drop(to_hasher);
            done
        })
    }
}

/// A written file's place by its size and hash
type Known = HashMap<(u64, [u8; 32]), u64>;

/// Writes the .nup. `ncas`: every NCA the job opened, in its order; `base`: the base game's program NCA, when its files are in a package. What an import of the
/// same files wrote before the app was killed stays (resume.rs); after an error or a Stop nothing is left
pub fn write(
    out: &Path,
    packages: &[Package],
    ncas: &[Arc<Nca>],
    base: Option<&Arc<Nca>>,
    progress: Progress<'_>,
) -> Result<()> {
    let plan = Plan::new(packages);
    let (pool, name_at) = plan.names();
    let (nd, nf) = (plan.dirs.len(), plan.files.len());
    let kids: usize = plan.dirs.iter().map(|d| d.kids.len()).sum();
    let at_pool = 0x30 + 0x40 * packages.len() + 0x18 * nd + 0x50 * nf + 4 * kids;
    let toc_size = at_pool + pool.len();
    if toc_size > 1 << 31 {
        return Err(nx_err!("TOC too large"));
    }
    let blob = after(0x80, toc_size as u64);
    let file = disk::open_kept(out)
        .map_err(|e| nx_err!("cannot create {}: {}", out.display(), os_text(&e)))?;
    let done = (|| {
        let mut h = Sha256::new();
        ncas.iter().for_each(|n| h.update(&n.hdr[..]));
        h.update(&pool);
        let mut placed = vec![Placed::default(); nf];
        let there = file.metadata().map_or(0, |m| m.len());
        let log = disk::with_end(out, ".done");
        let (log, kept) = Log::load(log, &h.finish(), &plan.files, &mut placed, blob, there);
        #[cfg(feature = "test-hooks")]
        for (to, n) in super::KEPT.iter().zip([kept.files as u64, kept.part]) {
            to.store(n, Ordering::Relaxed);
        }
        let truncate = |n: u64| {
            disk::truncate(&file, out, n).map_err(|e| nx_err!("truncate failed: {}", os_text(&e)))
        };
        if kept.bytes == 0 {
            truncate(0)?;
        }
        let base = base.map(|nca| {
            // program 0's base: the updates' patches of program 0 map into it
            let first = packages
                .iter()
                .position(|p| p.kind == 0 && p.title_id & 0xF == 0);
            let step = first.map(|p| 2 * p + 1);
            let own = |&i: &usize| Some(plan.files[i].step) == step;
            let mut by_off: Vec<usize> = (0..nf).filter(own).collect();
            by_off.sort_by_key(|&i| plan.files[i].off);
            BaseFiles { nca, by_off }
        });
        let mut w = Writer {
            file: file.try_clone().map_err(|e| nx_err!("{}", os_text(&e)))?,
            path: out,
            plan: &plan,
            placed,
            base,
            log,
            progress,
            done: kept.bytes,
            total: plan.files.iter().fold(0, |n, f| n.saturating_add(f.size)),
        };
        w.blob(kept)?;
        stopped()?; // a Stop while the last files went in: the .nup is not finished
        let used = plan.files.iter().zip(&w.placed).filter(|x| x.0.size != 0);
        let mut end = used.map(|(f, p)| p.at + f.size).fold(blob, u64::max);
        truncate(end)?;
        let write_at = |at: u64, b: &[u8]| {
            disk::write_at(&file, out, at, b).map_err(|e| nx_err!("write failed: {}", os_text(&e)))
        };
        // the meta blocks, one after the other behind the last extent (where the nup packer puts them); the file ends with them
        let mut meta_at = Vec::new();
        for p in packages {
            meta_at.push(end);
            if !p.meta.is_empty() {
                write_at(end, &p.meta)?;
                end += p.meta.len() as u64;
            }
        }
        (w.progress)("toc", w.done, w.total);
        let toc = toc(packages, &plan, &w.placed, &pool, &name_at, &meta_at);
        write_at(0, &superblock(packages, &toc, blob, end))?;
        write_at(0x80, &toc)?;
        disk::sync(&file, out).map_err(|e| nx_err!("fsync failed: {}", os_text(&e)))
    })(); // the log goes first: it never outlives its .nup
    drop(file);
    if done.is_err() {
        let _ = disk::remove(out);
    }
    done
}

fn toc(
    packages: &[Package],
    plan: &Plan,
    placed: &[Placed],
    pool: &[u8],
    name_at: &[u32],
    meta_at: &[u64],
) -> Vec<u8> {
    let (nd, nf) = (plan.dirs.len(), plan.files.len());
    let kids: usize = plan.dirs.iter().map(|d| d.kids.len()).sum();
    let at_pool = 0x30 + 0x40 * packages.len() + 0x18 * nd + 0x50 * nf + 4 * kids;
    let mut t = Vec::with_capacity(at_pool + pool.len());
    t.extend(b"TOC\x01");
    t.extend((packages.len() as u32).to_le_bytes());
    for v in [nd, nf, at_pool, pool.len()] {
        t.extend((v as u64).to_le_bytes());
    }
    t.resize(0x30, 0);
    for (i, p) in packages.iter().enumerate() {
        let from = t.len();
        t.extend(p.title_id.to_le_bytes());
        for v in [i as u32, plan.parts[i][0], plan.parts[i][1], p.version] {
            t.extend(v.to_le_bytes());
        }
        t.extend([p.kind, p.flags]);
        t.resize(from + 0x20, 0);
        if !p.meta.is_empty() {
            t.extend(meta_at[i].to_le_bytes());
            t.extend((p.meta.len() as u32).to_le_bytes());
        }
        t.resize(from + 0x40, 0);
    }
    let name = |t: &mut Vec<u8>, i: usize, n: &[u8]| {
        t.extend(name_at[i].to_le_bytes());
        t.extend((n.len() as u32).to_le_bytes());
    };
    let mut kid = 0u32;
    for (i, d) in plan.dirs.iter().enumerate() {
        name(&mut t, i, &d.name);
        t.extend(kid.to_le_bytes());
        t.extend((d.kids.len() as u32).to_le_bytes());
        t.extend([0; 8]);
        kid += d.kids.len() as u32;
    }
    for (i, (f, p)) in plan.files.iter().zip(placed).enumerate() {
        name(&mut t, nd + i, &f.name);
        for v in [f.size, p.at, f.size] {
            t.extend(v.to_le_bytes());
        }
        t.extend(p.sha);
        t.extend([0; 0x10]); // codec 0: as it is
    }
    for k in plan.dirs.iter().flat_map(|d| &d.kids) {
        let id = match *k {
            Kid::Dir(i) => i,
            Kid::File(i) => nd as u32 + i,
        };
        t.extend(id.to_le_bytes());
    }
    t.extend(pool);
    t
}

fn superblock(packages: &[Package], toc: &[u8], blob: u64, end: u64) -> [u8; 0x80] {
    let mut sb = [0u8; 0x80];
    let mut put = |at: usize, b: &[u8]| sb[at..at + b.len()].copy_from_slice(b);
    put(0, b"NUP\x01");
    put(4, &0x80u16.to_le_bytes());
    put(6, &1u16.to_le_bytes());
    put(8, &0x80u64.to_le_bytes());
    put(0x10, &(toc.len() as u64).to_le_bytes());
    put(0x18, &sha256(toc));
    put(0x38, &blob.to_le_bytes());
    put(0x40, &end.to_le_bytes());
    put(0x48, &(packages.len() as u32).to_le_bytes());
    let mut id = Sha256::new();
    for p in packages {
        id.update(&p.title_id.to_le_bytes());
        id.update(&p.version.to_le_bytes());
        id.update(&[p.kind]);
    }
    put(0x50, &id.finish()[..16]);
    sb
}
