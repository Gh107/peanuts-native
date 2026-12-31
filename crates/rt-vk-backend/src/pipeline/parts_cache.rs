// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The driver's caches of the shader parts and their files, apart from the pipelines' own ([`super::cache`]).
//!
//! - `<cache>.parts`, the main one: all parts in one file, where they fit in memory together.
//! - `<cache>.parts.sNNNN.bin`, the shards: what the preparing step writes, a cache at a time, so that none has to be
//!   held whole. With memory for them they are merged into the main one at the start, else a few are open at a time and
//!   the index (`.sidx`, `rt_pso::shard_idx`) says which one holds a shader's part.
//! - `<cache>.parts.delta`, the run's own: once the game runs the others are only read, and a part they lack is compiled
//!   into this small one, which is saved alone. (A save copied and wrote the whole main cache while the game ran: Tears
//!   of the Kingdom's 418 MB seven times in seven minutes, and a fetch on the frame path waited 78-129 ms behind the
//!   copy.) The next start merges it into the main one before the game.
//!
//! A cache in use is kept by who uses it, so no lock is held across a call of the driver.

#![deny(unused_doc_comments)]

use super::cache::{self, Owned, Unread};
use super::driver::{log, red};
use super::gate::built;
use super::make::{Host, repeat};
use super::vk::{CACHE_ONLY, Graphics};
use rt_pso::builds;
use rt_pso::cache_files::{shard_index, write_whole};
use rt_pso::description::Part;
use rt_pso::module::host::Few;
use rt_pso::prep_guard::pn_prep_me;
use rt_pso::shard_idx::{self, pick_victim, shard_can_merge, shard_lru_cap};
use std::ffi::{CStr, c_int};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::sleep;
use std::time::Duration;

/// No file of this size or over is read or written.
pub(super) const FILE_MOST: usize = 1 << 30;
/// As many shards as the names and the index have room for.
pub(super) const SHARDS_MOST: usize = 256;
const MIB: f64 = 1048576.0;
const COMPILE_REQUIRED: c_int = 1_000_297_000;

/// One of the driver's caches and when it was last of use.
struct Opened {
    own: Owned,
    used: AtomicU64,
    /// The preparing step's threads that may compile into it, a bit each ([`Inside`]).
    inside: AtomicU32,
    /// The driver did not answer when it was asked for its size.
    silent: AtomicBool,
    /// A compile was asked for with it.
    filled: AtomicBool,
}

type Shared = Arc<Opened>;

struct Shard {
    path: String,
    bytes: usize,
    /// The main cache holds it: its file goes when that one is written.
    merged: bool,
    open: Option<Shared>,
}

#[derive(Default)]
struct State {
    main: Option<Shared>,
    main_bytes: usize,
    /// The preparing step's: a shard that is not written yet, and which one it will be.
    active: Option<Shared>,
    active_at: usize,
    shards: Vec<Shard>,
    /// The next shard's number.
    next: usize,
    /// How many shards are open at a time.
    most: usize,
    walk: Option<Walk>,
    /// The run's own, while the game runs.
    delta: Option<Shared>,
}

/// The preparing step goes through the lists from their start, and through the closed shards beside it, three at a time: they
/// were filled in the lists' order, by a few threads. Without it only what an open shard holds would be found, the rest compiled again.
struct Walk {
    /// The shards before this one are looked through; those from it on are the step's own.
    end: usize,
    at: usize,
    /// Some of the [`Walk::OPEN`] from `at` on; None: one that cannot be read, or is open anyway.
    window: Vec<(usize, Option<Shared>)>,
    /// Parts looked for since one was found.
    vain: usize,
}

impl Walk {
    const OPEN: usize = 3;
    /// After as many parts in vain the first of them is left behind: the lists have changed.
    const PATIENCE: usize = 512;

    fn next(&mut self) {
        shard_idx::looked_through(self.at..self.at + 1);
        (self.at, self.vain) = (self.at + 1, 0);
        self.window.retain(|(i, _)| *i >= self.at);
    }
}

pub struct PartsCache {
    /// "": no file is kept.
    pub path: String,
    state: Mutex<State>,
    clock: AtomicU64,
    /// A delta merged at the start is not in the main file yet.
    owed: AtomicBool,
    /// The main file could not be written. It is not tried again: each try copies the whole cache and fills the storage.
    unwritten: AtomicBool,
    /// Held while the preparing step reads shards to look through: each is read once.
    reads: Mutex<()>,
}

/// What the files hold before they are opened.
pub struct Found {
    pub main: usize,
    pub shards: usize,
    pub count: usize,
}

/// What came of opening them.
pub struct Start {
    /// Read from the main file.
    pub main: usize,
    pub delta: Delta,
    /// There is a cache for the parts.
    pub any: bool,
    /// There are shards that stay closed until the index names them for a part, and it does not know what is in some.
    pub unknown: bool,
}

/// The delta of the runs before.
pub enum Delta {
    /// Its bytes are in the main cache now.
    Merged(usize),
    /// There is none, or it was not merged.
    Lost(usize),
    /// It becomes this run's own.
    Kept,
}

/// A shard the preparing step has filled.
pub struct Filled {
    cache: Shared,
    at: usize,
    /// A thread given up is still in the driver with it.
    hangs: bool,
}

impl Filled {
    /// Its bytes, 0 when that cannot be asked.
    pub fn size(&self) -> usize {
        if self.hangs {
            return 0;
        }
        self.cache.own.size().unwrap_or(0)
    }

    /// What it holds.
    fn read(&self) -> Result<Vec<u8>, String> {
        if !self.hangs {
            return self.cache.bytes();
        }
        let cache = self.cache.clone();
        let late = || Err("not read: a compile hangs in the driver with it".to_owned());
        patiently(move || cache.bytes()).unwrap_or_else(late)
    }
}

/// What `ask` answers, asked on a thread of its own, None: not within ten seconds. A driver may keep a cache to itself
/// while it compiles, and whoever asks it about one a compile hangs in waits as long as that does.
pub(super) fn patiently<T: Send + 'static>(ask: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    /// (the harness knows these threads by it)
    const STACK: usize = 512 << 10;
    let (answer, answered) = channel();
    let asks = std::thread::Builder::new()
        .name("vk-pcache-ask".into())
        .stack_size(STACK);
    asks.spawn(move || _ = answer.send(ask())).ok()?;
    answered.recv_timeout(Duration::from_secs(10)).ok()
}

pub enum Written {
    /// It held nothing.
    Empty,
    /// The file's number, its place in the list and its bytes.
    File(usize, Option<usize>, usize),
    Failed,
}

/// The whole file, empty when there is none; one that is too large is said and, with `remove`, gone.
pub(super) fn slurp(path: &str, remove: bool) -> Vec<u8> {
    static LARGE: Few = Few::new();
    if path.is_empty() {
        return Vec::new();
    }
    let size = std::fs::metadata(path).map_or(0, |m| m.len());
    if size >= FILE_MOST as u64 {
        if LARGE.within(repeat()) {
            red(&format!(
                "{path} is {size} bytes: not read (maximum {} bytes{})",
                FILE_MOST - 1,
                if remove { ", removing" } else { "" }
            ));
        }
        if remove {
            _ = std::fs::remove_file(path);
        }
        return Vec::new();
    }
    std::fs::read(path).unwrap_or_default()
}

/// The bytes of a cache file of this driver, 0: it is none.
fn header(path: &str) -> usize {
    cache::file_bytes(path, FILE_MOST)
}

/// Memory the allocator holds for nobody goes back to the system.
pub(super) fn purge() {
    #[cfg(target_os = "android")]
    {
        unsafe extern "C" {
            /// cbindgen:ignore
            fn mallopt(what: c_int, value: c_int) -> c_int;
        }
        const M_PURGE: c_int = -101;
        // SAFETY: no pointers.
        unsafe { mallopt(M_PURGE, 0) };
    }
}

impl Opened {
    fn new(own: Owned) -> Shared {
        Arc::new(Self {
            own,
            used: AtomicU64::new(0),
            inside: AtomicU32::new(0),
            silent: AtomicBool::new(false),
            filled: AtomicBool::new(false),
        })
    }

    /// From a file.
    fn read(path: &str) -> Option<(Shared, usize)> {
        let data = slurp(path, false);
        let own = cache::is_ours(&data).then(|| Owned::new(&data))??;
        Some((Self::new(own), data.len()))
    }

    fn empty() -> Option<Shared> {
        Owned::new(&[]).map(Self::new)
    }

    /// What a shard's file is to hold, or why that is not known.
    fn bytes(&self) -> Result<Vec<u8>, String> {
        let (r, n) = self.own.size().map_or_else(|r| (r, 0), |n| (0, n));
        if r != 0 || n >= FILE_MOST {
            return Err(format!(
                "size query failed or hit cap (VkResult {r}, {n} bytes)"
            ));
        }
        if n == 0 {
            return Ok(Vec::new());
        }
        let failed = |Unread(r, n)| format!("read failed (VkResult {r}, {n} bytes)");
        self.own.data(FILE_MOST).map_err(failed)
    }

    /// The part if this cache holds it.
    fn has(&self, host: &Host, info: &Graphics) -> Option<Result<u64, i32>> {
        let info = Graphics {
            flags: info.flags | CACHE_ONLY,
            ..*info
        };
        match host.graphics(self.own.handle(), &info) {
            Err(COMPILE_REQUIRED) => None,
            r => Some(r),
        }
    }
}

/// A thread of the preparing step that may compile into `cache`, until this is dropped.
struct Inside {
    cache: Shared,
    thread: u32,
}

impl Inside {
    /// Under the lock the cache was found under: whoever takes it away after that knows of this one.
    fn new(cache: Shared) -> Self {
        let thread = pn_prep_me().map_or(0, |i| 1 << i);
        cache.inside.fetch_or(thread, SeqCst);
        Self { cache, thread }
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        self.cache.inside.fetch_and(!self.thread, SeqCst);
    }
}

/// Waits until no thread of the step compiles into `c` but those that are `given_up` (a bit each); whether none does.
fn wait_alone(c: &Opened, given_up: impl Fn() -> u32) -> bool {
    loop {
        let inside = c.inside.load(SeqCst);
        if inside & !given_up() == 0 {
            return inside == 0;
        }
        sleep(Duration::from_millis(1));
    }
}

impl PartsCache {
    /// Of the files at `path`, "" for none.
    pub fn new(path: String) -> Self {
        Self {
            path,
            state: Mutex::default(),
            clock: AtomicU64::new(0),
            owed: AtomicBool::new(false),
            unwritten: AtomicBool::new(false),
            reads: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn delta_path(&self) -> String {
        format!("{}.delta", self.path)
    }

    fn touch(&self, c: &Opened) {
        let now = self.clock.fetch_add(1, Relaxed) + 1;
        c.used.store(now, Relaxed);
    }

    /// Looks for the files.
    pub fn find(&self) -> Found {
        let mut found = Found {
            main: 0,
            shards: 0,
            count: 0,
        };
        if self.path.is_empty() {
            return found;
        }
        found.main = header(&self.path);
        let path = Path::new(&self.path);
        let folder = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        let base = path.file_name().unwrap_or_default().to_string_lossy();
        let mut numbers: Vec<usize> = std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .filter_map(|e| {
                let name = e.ok()?.file_name();
                shard_index(name.to_str()?.strip_prefix(&*base)?, SHARDS_MOST)
            })
            .collect();
        numbers.sort_unstable();
        let mut s = self.lock();
        for i in numbers {
            let path = self.shard_path(i);
            let bytes = header(&path);
            if bytes != 0 {
                s.shards.push(Shard {
                    path,
                    bytes,
                    merged: false,
                    open: None,
                });
                s.next = i + 1;
                found.shards += bytes;
            }
        }
        found.count = s.shards.len();
        found
    }

    fn shard_path(&self, i: usize) -> String {
        format!("{}.s{i:04}.bin", self.path)
    }

    /// The files say nothing of what is prepared.
    pub fn no_stamp(&self) {
        if !self.path.is_empty() {
            _ = std::fs::remove_file(format!("{}.done", self.path));
        }
    }

    /// The files are of no use and go, the stamp first: it is never left with other files than its own.
    pub fn start_empty(&self) {
        self.no_stamp();
        if !self.path.is_empty() {
            _ = std::fs::remove_file(&self.path);
        }
        shard_idx::clear(&self.path);
        let mut s = self.lock();
        for shard in s.shards.drain(..) {
            _ = std::fs::remove_file(shard.path);
        }
        s.next = 0;
    }

    /// Opens what [`PartsCache::find`] found; `main`: the main file too.
    pub fn open(&self, main: bool, ram_mb: u64, panvk: bool) -> Start {
        let mut s = self.lock();
        let data = if main {
            slurp(&self.path, true)
        } else {
            Vec::new()
        };
        let own = (data.len() > 32).then(|| Owned::new(&data)).flatten();
        let bytes = if own.is_some() { data.len() } else { 0 };
        drop(data);
        s.main = own.map(Opened::new);
        s.most = shard_lru_cap(ram_mb, panvk) as usize;
        if s.main.is_none() && s.shards.is_empty() {
            s.main = Opened::empty();
        }
        let mut merged = 0;
        if !s.shards.is_empty() {
            let all: usize = s.shards.iter().map(|s| s.bytes).sum();
            if shard_can_merge(ram_mb, panvk, bytes as u64, all as u64) {
                merged = Self::merge_shards(&mut s, ram_mb);
            } else {
                self.open_newest(&mut s, all, panvk);
            }
            shard_idx::load(&self.path, s.shards.len());
        }
        s.main_bytes = if s.main.is_some() { bytes + merged } else { 0 };
        let delta = match &s.main {
            Some(main) => self.merge_delta(main),
            None if header(&self.delta_path()) != 0 => Delta::Kept,
            None => Delta::Lost(0),
        };
        let unknown = s.stay_closed() && shard_idx::first_unknown(s.shards.len()).is_some();
        Start {
            unknown,
            main: bytes,
            delta,
            any: s.main.is_some() || !s.shards.is_empty(),
        }
    }

    fn merge_shards(s: &mut State, ram_mb: u64) -> usize {
        if s.main.is_none() {
            s.main = Opened::empty();
        }
        let Some(main) = s.main.clone() else { return 0 };
        let (mut bytes, mut count) = (0, 0);
        for shard in &mut s.shards {
            let Some((c, n)) = Opened::read(&shard.path) else {
                continue;
            };
            if main.own.merge(&c.own) {
                shard.merged = true;
                bytes += n;
                count += 1;
            }
        }
        if count != 0 {
            purge();
            log(&format!(
                "shader parts cache: merged {count} shard(s) ({:.1} MiB) into runtime cache (RAM {ram_mb} MiB)",
                bytes as f64 / MIB
            ));
        }
        bytes
    }

    fn open_newest(&self, s: &mut State, all: usize, panvk: bool) {
        let (most, mut open) = (s.most, 0);
        for shard in s.shards.iter_mut().rev() {
            if open == most {
                break;
            }
            let Some((c, n)) = Opened::read(&shard.path) else {
                continue;
            };
            self.touch(&c);
            (shard.open, shard.bytes) = (Some(c), n);
            open += 1;
        }
        log(&format!(
            "shader parts cache: {} shard(s) ({:.1} MiB) in bounded LRU (cap {most}, {open} open, {})",
            s.shards.len(),
            all as f64 / MIB,
            if panvk { "PanVK" } else { "RAM policy" }
        ));
    }

    fn merge_delta(&self, main: &Opened) -> Delta {
        if self.path.is_empty() {
            return Delta::Lost(0);
        }
        let data = slurp(&self.delta_path(), true);
        let own = cache::is_ours(&data).then(|| Owned::new(&data)).flatten();
        if own.is_some_and(|d| main.own.merge(&d)) {
            self.owed.store(true, Relaxed);
            return Delta::Merged(data.len());
        }
        Delta::Lost(data.len())
    }

    /// Whether a part can be compiled into a cache that is kept.
    pub fn ready(&self) -> bool {
        let s = self.lock();
        s.main.is_some() || s.delta.is_some()
    }

    /// Whether the game runs, its parts compiled into a cache of the run's own.
    pub fn in_game(&self) -> bool {
        self.lock().delta.is_some()
    }

    /// The game starts: from here on parts are compiled into the run's own cache; false: that one could not be made.
    pub fn begin_game(&self) -> bool {
        let no_main = self.lock().main.is_none();
        let own = no_main.then(|| Opened::read(&self.delta_path())).flatten();
        let own = own.map(|(c, _)| c).or_else(Opened::empty);
        let made = own.is_some();
        self.lock().delta = own;
        made
    }

    /// Whether there is anything to read or compile into.
    pub fn any(&self) -> bool {
        let s = self.lock();
        s.main.is_some() || !s.shards.is_empty()
    }

    /// Whether the main parts cache is open (so Phase 1 can write cold seed shader parts without touching shard state).
    pub fn has_main(&self) -> bool {
        self.lock().main.is_some()
    }

    /// Whether a delta merged at the start is not in the main file yet.
    pub fn owes(&self) -> bool {
        self.owed.load(Relaxed)
    }

    /// Makes a compiled part, or answers from the caches. `what`: what the list of builds calls it. `frame`: a frame
    /// waits for it.
    pub fn make(
        &self,
        host: &Host,
        part: Part,
        (vertex, pixel): (u64, u64),
        frame: bool,
        what: Option<&'static CStr>,
        info: &Graphics,
    ) -> Result<u64, i32> {
        let fetch = info.flags & CACHE_ONLY != 0;
        let compile = |c: Option<&Opened>| {
            let into = c.map_or_else(cache::handle, |c| c.own.handle());
            compile(host, into, what, [vertex, pixel], info)
        };
        // what the index knows it by
        let kind = part as u8;
        let shader = match part {
            Part::Vertex => vertex,
            Part::Pixel => pixel,
            _ => vertex ^ pixel.wrapping_mul(0x9e37_79b9_7f4a_7c15),
        };
        let (main, active, at, delta, open) = {
            let s = self.lock();
            let open: Vec<(usize, Shared)> = s
                .shards
                .iter()
                .enumerate()
                .rev()
                .filter_map(|(i, s)| Some((i, s.open.clone()?)))
                .collect();
            let (main, delta) = (s.main.clone(), s.delta.clone());
            (
                main,
                s.active.clone().map(Inside::new),
                s.active_at,
                delta,
                open,
            )
        };
        if delta.is_none() && active.is_none() {
            return compile(main.as_deref());
        }
        if let Some(r) = main.and_then(|c| c.has(host, info)) {
            return r;
        }
        for (i, c) in &open {
            if let Some(r) = c.has(host, info) {
                self.touch(c);
                if delta.is_none() && r.is_ok() && self.lock().walk.is_some() {
                    shard_idx::found(kind, shader, *i as u16);
                }
                return r;
            }
        }
        let Some(delta) = delta else {
            if let Some((i, r)) = self.walked(host, info) {
                if r.is_ok() {
                    shard_idx::found(kind, shader, i as u16);
                }
                return r;
            }
            let active = active.as_ref().map(|a| &a.cache);
            let r = compile(active.map(|c| &**c));
            if let Some(c) = active.filter(|_| !fetch) {
                c.filled.store(true, SeqCst);
            }
            if r.is_ok_and(|p| p != 0) && shader != 0 && !fetch {
                let s = self.lock();
                // (an empty shard before it may have left it its number meanwhile)
                let same = |now: &Shared| active.is_some_and(|c| Arc::ptr_eq(c, now));
                let at = if s.active.as_ref().is_some_and(same) {
                    s.active_at
                } else {
                    at
                };
                if at < SHARDS_MOST {
                    shard_idx::record(kind, shader, at as u16);
                }
            }
            return r;
        };
        if !fetch {
            if let Some(r) = delta.has(host, info) {
                return r;
            }
            if let Some(r) = self.closed(host, kind, shader, frame, info) {
                return r;
            }
        }
        compile(Some(&*delta))
    }

    /// The closed shards the preparing step looks through now that are not read yet, None: it looks through none.
    fn unread(&self) -> Option<Vec<(usize, Option<String>)>> {
        let s = self.lock();
        let w = s.walk.as_ref()?;
        let closed = |i: usize| s.shards.get(i).filter(|s| s.open.is_none());
        let unread = (w.at..w.end.min(w.at + Walk::OPEN))
            .filter(|i| w.window.iter().all(|(read, _)| read != i))
            .map(|i| (i, closed(i).map(|s| s.path.clone())));
        Some(unread.collect())
    }

    /// The part from one of the closed shards the preparing step looks through, and which.
    fn walked(&self, host: &Host, info: &Graphics) -> Option<(usize, Result<u64, i32>)> {
        if !self.unread()?.is_empty() {
            // (not the state's lock: where the driver takes one call at a time this waits behind a compile)
            let _one = self.reads.lock().unwrap_or_else(PoisonError::into_inner);
            for (i, path) in self.unread()? {
                let c = path.and_then(|p| Opened::read(&p)).map(|(c, _)| c);
                if let Some(w) = self.lock().walk.as_mut().filter(|w| i >= w.at) {
                    w.window.push((i, c));
                }
            }
        }
        let window = self.lock().walk.as_ref()?.window.clone();
        let look = |(i, c): &(usize, Option<Shared>)| Some((*i, c.as_ref()?.has(host, info)?));
        let found = window.iter().find_map(look);
        let mut s = self.lock();
        let w = s.walk.as_mut()?;
        w.vain += 1;
        match found {
            Some((i, _)) if i + 1 >= w.at + Walk::OPEN => w.next(),
            Some(_) => w.vain = 0,
            None if w.vain >= Walk::PATIENCE && w.at < w.end => w.next(),
            None => {}
        }
        found
    }

    /// Whether the preparing step looks through closed shards.
    pub fn walks(&self) -> bool {
        self.lock().walk.is_some()
    }

    /// All of the lists were gone through: what the shards hold for them is known, and the next index written says so.
    pub fn walk_done(&self) {
        if let Some(w) = &self.lock().walk {
            shard_idx::looked_through(0..w.end);
        }
    }

    /// The preparing step is over.
    pub fn end_walk(&self) {
        self.lock().walk = None;
    }

    /// The part from a shard that is not open, which then is.
    fn closed(
        &self,
        host: &Host,
        kind: u8,
        shader: u64,
        frame: bool,
        info: &Graphics,
    ) -> Option<Result<u64, i32>> {
        let (count, most) = {
            let s = self.lock();
            (s.shards.len(), s.most.max(1))
        };
        let (lo, hi, budget) = shard_idx::plan(count as i32, most as i32, frame, kind, shader)?;
        let mut left = budget;
        for i in (lo.max(0) as usize..=hi.max(0) as usize).rev() {
            if left == 0 {
                break;
            }
            let path = {
                let s = self.lock();
                let closed = s.shards.get(i).filter(|s| !s.merged && s.open.is_none());
                match closed {
                    Some(s) => s.path.clone(),
                    None => continue,
                }
            };
            left -= 1;
            let Some((c, bytes)) = Opened::read(&path) else {
                continue;
            };
            let Some(r) = c.has(host, info) else { continue };
            if r.is_err() {
                return Some(r);
            }
            let mut s = self.lock();
            let free = s
                .shards
                .get(i)
                .is_some_and(|s| !s.merged && s.open.is_none());
            let gone = if free {
                let gone = s.close_one(most);
                self.touch(&c);
                if shader != 0 {
                    shard_idx::hit(kind, shader, i as u16);
                }
                (s.shards[i].bytes, s.shards[i].open) = (bytes, Some(c));
                gone
            } else {
                Some(c)
            };
            drop(s);
            drop(gone);
            return Some(r);
        }
        None
    }

    /// Writes what the driver compiled since to the main file, or to the run's own once the game runs; the bytes, None:
    /// nothing was written. `stamp` writes the stamp.
    pub fn save(&self, stamp: impl Fn() -> bool) -> Option<(usize, String)> {
        static REFUSED: Few = Few::new();
        static UNWRITTEN: Few = Few::new();
        let (c, own) = {
            let s = self.lock();
            let own = s.delta.is_some();
            if !own && self.unwritten.load(Relaxed) {
                return None;
            }
            (s.delta.clone().or_else(|| s.main.clone())?, own)
        };
        let path = if own {
            self.delta_path()
        } else {
            self.path.clone()
        };
        let data = match c.own.data(FILE_MOST) {
            Ok(data) => data,
            Err(Unread(_, n)) => {
                if n >= FILE_MOST && REFUSED.within(repeat()) {
                    red(&format!(
                        "shader parts cache {path} would be {} MiB (cap {} MiB): save refused",
                        n >> 20,
                        FILE_MOST >> 20
                    ));
                }
                return None;
            }
        };
        drop(c);
        // (before its stamp: the older one says less than the file then holds)
        if !write_whole(&path, &data) || !stamp() {
            if UNWRITTEN.within(repeat()) {
                red(&format!("shader parts cache not written to {path}"));
            }
            self.unwritten.fetch_or(!own, Relaxed);
            return None;
        }
        if !own {
            self.all_in_main(data.len());
        }
        Some((data.len(), path))
    }

    /// The main file holds the merged delta and the merged shards now: their files go.
    fn all_in_main(&self, bytes: usize) {
        _ = std::fs::remove_file(self.delta_path());
        self.owed.store(false, Relaxed);
        let mut s = self.lock();
        s.main_bytes = bytes;
        let (mut left, count) = (0, s.shards.len());
        let mut to = Vec::with_capacity(count);
        s.shards.retain(|shard| {
            if shard.merged {
                _ = std::fs::remove_file(&shard.path);
            }
            let stays = !shard.merged && shard.bytes != 0;
            to.push(if stays { left } else { -1 });
            left += i32::from(stays);
            stays
        });
        if s.shards.len() != count || s.shards.is_empty() {
            shard_idx::remap(&self.path, &to);
        }
        if s.shards.is_empty() {
            s.next = 0;
        }
    }

    /// The memory of the caches that are only read while the game runs, given back: how much, and how many shards were
    /// open. The run's own stays.
    pub fn let_go(&self) -> Option<(usize, usize)> {
        let (main, open, bytes) = {
            let mut s = self.lock();
            let main = s.main.take();
            let mut bytes = std::mem::take(&mut s.main_bytes);
            let mut open = Vec::new();
            for shard in &mut s.shards {
                if let Some(c) = shard.open.take() {
                    bytes += shard.bytes;
                    open.push(c);
                }
            }
            (main, open, bytes)
        };
        let n = open.len();
        if main.is_none() && n == 0 {
            return None;
        }
        drop(main);
        drop(open);
        purge();
        Some((bytes, n))
    }

    /// Whether what [`PartsCache::let_go`] gives back is worth it.
    pub fn holds_much(&self) -> bool {
        let s = self.lock();
        s.main_bytes >= 32 << 20 || !s.shards.is_empty()
    }

    /// The preparing step begins: its parts go into shards. None: there is no cache for them at all; `Some(false)`: they
    /// go into the main one. `from_start`: with the first of the lists' programs.
    pub fn begin_shards(&self, from_start: bool) -> Option<bool> {
        let new = Opened::empty();
        let mut s = self.lock();
        let sharded = new.is_some();
        if sharded {
            s.active = new;
            s.active_at = s.shards.len();
            let end = s.shards.len();
            let at = if !s.stay_closed() {
                // (what is found in the main cache does not go into the index: a later start that keeps them closed begins anew)
                if shard_idx::first_unknown(end).is_some() {
                    shard_idx::forget();
                }
                None
            } else if from_start {
                shard_idx::begin();
                Some(0)
            } else {
                shard_idx::first_unknown(end).filter(|_| shard_idx::begun())
            };
            s.walk = at.map(|at| Walk {
                end,
                at,
                window: Vec::new(),
                vain: 0,
            });
        }
        (sharded || s.main.is_some()).then_some(sharded)
    }

    /// Whether a file of its own from an earlier start, of this driver, has more than `bytes`. (Not all together: many empty
    /// ones have.)
    pub fn holds_over(&self, bytes: usize) -> bool {
        header(&self.path) > bytes
            || header(&self.delta_path()) > bytes
            || self.lock().shards.iter().any(|s| s.bytes > bytes)
    }

    /// The bytes of the shard being filled, None: the driver does not say. Asked while threads compile into it, any of
    /// which may turn out to hang.
    pub fn filled(&self) -> Option<usize> {
        let Some(c) = self.lock().active.clone() else {
            return Some(0);
        };
        if c.silent.load(Relaxed) {
            return None;
        }
        let asked = c.clone();
        let size = patiently(move || asked.own.size().unwrap_or(0));
        c.silent.store(size.is_none(), Relaxed);
        size
    }

    /// Takes the shard that was being filled, the next one begins if `next`; None: that one could not be made. `at_swap`
    /// runs at the moment of the change. Waits for the threads that still compile into it, but for those that hang there
    /// (`given_up`, a bit each).
    pub fn take_filled<T>(
        &self,
        next: bool,
        at_swap: impl FnOnce() -> T,
        given_up: impl Fn() -> u32,
    ) -> Option<(Option<Filled>, T)> {
        let new = if next { Some(Opened::empty()?) } else { None };
        let (old, at, seen) = {
            let mut s = self.lock();
            let seen = at_swap();
            let old = std::mem::replace(&mut s.active, new);
            let at = s.active_at;
            s.active_at += usize::from(next);
            (old, at, seen)
        };
        let filled = |cache: Shared| Filled {
            hangs: !wait_alone(&cache, given_up),
            cache,
            at,
        };
        Some((old.map(filled), seen))
    }

    /// Writes a filled shard to a file of its own.
    pub fn write_shard(&self, filled: &Filled) -> Written {
        static READ: Few = Few::new();
        static WRITE: Few = Few::new();
        static COUNT: Few = Few::new();
        let say = |few: &Few, line: String| {
            if few.within(repeat()) {
                red(&format!(
                    "preparing shaders: {line}; stopping at last persisted watermark"
                ));
            }
            Written::Failed
        };
        // (the driver's data are never empty: at the least its header)
        if !filled.cache.filled.load(SeqCst) {
            return Written::Empty;
        }
        let i = self.lock().next;
        let data = match filled.read() {
            Ok(data) => data,
            Err(why) => return say(&READ, format!("shard {i} {why}")),
        };
        if data.len() <= 32 {
            return Written::Empty; // (no more than its header, as which it would not be found again)
        }
        if i >= SHARDS_MOST {
            return say(&COUNT, format!("shard count cap ({SHARDS_MOST}) reached"));
        }
        let path = self.shard_path(i);
        if !write_whole(&path, &data) {
            return say(&WRITE, format!("shard {i} not written to {path}"));
        }
        let bytes = data.len();
        let mut s = self.lock();
        let place = (s.shards.len() < SHARDS_MOST).then(|| {
            s.shards.push(Shard {
                path,
                bytes,
                merged: false,
                open: None,
            });
            let place = s.shards.len() - 1;
            shard_idx::looked_through(place..place + 1);
            place
        });
        s.next = i + 1;
        Written::File(i, place, bytes)
    }

    /// `filled` had nothing in it: the one being filled now takes its place.
    pub fn skip_shard(&self, filled: &Filled) {
        let mut s = self.lock();
        s.active_at = s.shards.len();
        shard_idx::shift(filled.at as u16);
    }
}

impl State {
    /// More shards than are open at a time, and none of them in the main cache.
    fn stay_closed(&self) -> bool {
        self.shards.len() > self.most && self.shards.iter().all(|s| !s.merged)
    }

    /// Closes the shard that was of use the longest ago when `most` are open.
    fn close_one(&mut self, most: usize) -> Option<Shared> {
        let used = |s: &Shard| s.open.as_ref().map_or(0, |c| c.used.load(Relaxed));
        let last: Vec<u64> = self.shards.iter().map(used).collect();
        let open: Vec<u8> = self
            .shards
            .iter()
            .map(|s| s.open.is_some().into())
            .collect();
        let at = usize::try_from(pick_victim(&last, &open, most as u32)).ok()?;
        self.shards[at].open.take()
    }
}

/// Has the driver make a part with `cache`, 0: with none.
pub fn compile(
    host: &Host,
    cache: u64,
    what: Option<&'static CStr>,
    shaders: [u64; 2],
    info: &Graphics,
) -> Result<u64, i32> {
    let build = what
        .filter(|_| info.flags & CACHE_ONLY == 0)
        .and_then(|what| builds::begin(what, shaders));
    let made = host.graphics(cache, info);
    built(build);
    made
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_pso::prep_guard::pn_prep_slot;

    #[test]
    fn a_filled_shard_waits_for_its_compiles_but_not_for_one_that_hangs() {
        let shard = Opened::new(Owned::of_none());
        assert!(wait_alone(&shard, || 0), "nobody is inside");
        let ended = AtomicBool::new(false);
        std::thread::scope(|s| {
            let (in_it, are_in) = channel();
            for me in [2, 5] {
                let (shard, ended, in_it) = (shard.clone(), &ended, in_it.clone());
                s.spawn(move || {
                    pn_prep_slot(me, 1);
                    let inside = Inside::new(shard);
                    pn_prep_slot(me, 0);
                    in_it.send(()).unwrap();
                    if me == 5 {
                        sleep(Duration::from_millis(20));
                        ended.store(true, SeqCst);
                    } else {
                        std::mem::forget(inside); // it hangs
                    }
                });
            }
            are_in.recv().unwrap();
            are_in.recv().unwrap();
            assert!(!wait_alone(&shard, || 1 << 2), "one is still inside");
            assert!(ended.load(SeqCst), "the other one was waited for");
        });
    }

    #[test]
    fn the_shard_not_used_the_longest_is_closed() {
        let open = |used| {
            let c = Opened::new(Owned::of_none());
            c.used.store(used, SeqCst);
            Some(c)
        };
        let shards = [open(5), None, open(2), open(9)].map(|open| Shard {
            path: String::new(),
            bytes: 1,
            merged: false,
            open,
        });
        let mut s = State {
            shards: shards.into(),
            ..Default::default()
        };
        assert!(s.close_one(4).is_none(), "room for one more");
        assert!(s.close_one(3).is_some());
        let left: Vec<bool> = s.shards.iter().map(|s| s.open.is_some()).collect();
        assert_eq!(left, [true, false, false, true]);
    }
}
