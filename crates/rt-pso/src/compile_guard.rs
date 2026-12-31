// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The guard of every pipeline made from a game's shaders outside the preparing step (`vka_pso.c`: the frame path, the
//! asynchronous and compute threads, the prewarm, the optimizer, the prefetch), `prep_guard.rs`'s idea for them. A
//! crash in the driver's compiler ended the game at the same place at every start: Monster Hunter Rise on Arm's r49p1
//! driver. Whether one shader does that by itself or two compiles at once is not known; against the second there is
//! `turn.rs`, and where it is in use the record below is made inside its lock, so one compile is in flight.
//! The record is around the driver's function alone (rt-vk-backend `pipeline/compile.rs` replaces the two entries that make pipelines),
//! not around the engine's own preparation of the pipeline.
//!
//! A thread writes the pipeline it is about to compile into its slot of `<pipeline cache>.inflight` and clears the slot
//! when the driver returns. The file is mapped, so that is a few stores, and what was stored survives a SIGSEGV and a
//! SIGKILL without a write call. The next start judges the slots still set by how the run ended ([`judge`]):
//!
//! - a crash on a thread that was in a compile: only that pipeline is meant, the others in flight are innocent. In the
//!   driver's code (pc or lr) it is left out at once; elsewhere, as in the heap, it is suspected as below;
//! - a crash in the driver on a thread of its own, an abort whose place says nothing, or no word at all (the low-memory
//!   killer, a hang the player ended): every pipeline in flight is suspected, and left out when it happens again before
//!   the pipeline was made once;
//! - a crash anywhere else, the player's Stop, a run that ended by itself or in the background: nothing.
//!
//! The pipelines left out and suspected are `<pipeline cache>.skip`. Both files carry a stamp of the driver build, the
//! shader library, the translator's version and the app's build: with another stamp they hold nothing, so nothing stays
//! left out for good. They lie in the game's temporary folder, which the app's Storage page clears.
//!
//! A driver the player installs may only pass the calls on to the phone's own. NBA 2K26 crashed in Arm's compiler with
//! such a one, then with the system's: files for each, so the second start knew nothing of the first. Those files stay
//! each driver's own. For a compiler that is known to crash ([`vendor_compiler`]) there is one list more,
//! `<the system's pipeline cache>.phone.skip`: the pipelines that crashed inside the phone's own library, whichever
//! driver led there. The crash handler adds them itself, so nothing else can get in: a crash in the installed driver's own code
//! says nothing about the phone's. Nor does it add a careful pipeline below an installed driver, which may have changed
//! what the compiler was given: the system's driver tries its own careful one first. The system's driver reads that list; an installed one does once it has crashed there
//! itself ([`LEADS_ON`]), as it may as well hold a compiler of its own.
//!
//! Where a crash in the compiler ends the one call and not the game (`contain.rs`), the pipeline goes into the same lists
//! at once ([`contained`]).

use std::ffi::{CStr, c_char, c_int, c_void};
use std::fmt::{self, Write as _};
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Mutex, Once};

use crate::contain;
use crate::prep_guard::{bytes, open_rw, put, words};

/// What a slot holds. A linked pipeline and its optimized twin are told apart: the linked one stays when only the other
/// cannot be made.
pub const PN_COMPILE_PIPELINE: u32 = 0;
pub const PN_COMPILE_OPTIMIZED: u32 = 1;
pub const PN_COMPILE_PARTS: u32 = 2;
pub const PN_COMPILE_COMPUTE: u32 = 3;
/// What is made in place of a graphics or a compute pipeline that is left out, with less for the compiler to do. It is
/// recorded as one of its own: a crash in it leaves it out too.
pub const PN_COMPILE_CAREFUL: u32 = 4;
pub const PN_COMPILE_CAREFUL_COMPUTE: u32 = 5;
/// A careful graphics pipeline that does not write what its pixel shader never reads.
pub const PN_COMPILE_TRIMMED: u32 = 6;
const KINDS: [&str; 7] = [
    "graphics pipeline",
    "optimized graphics pipeline",
    "shader parts",
    "compute pipeline",
    "careful graphics pipeline",
    "careful compute pipeline",
    "careful graphics pipeline without its unread outputs",
];
/// Compiles recorded at once; the engine has fewer threads that compile.
pub const PN_COMPILE_SLOTS: usize = 32;
/// Pipelines left out or suspected at most ([`merge`]). One that is left out took a start that crashed, and one forgotten
/// takes it again: this many starts is more than anybody makes, so the crashes come to an end.
pub const PN_COMPILE_LIST_MAX: usize = 4096;
/// Careful pipelines of a kind left out after which no more of it are tried, unless one was made on this driver: each
/// costs a start, or once a crash was contained in this run the time and the memory of one more compile. (That containing
/// is on is not enough: the driver may crash where it cannot be.) The one without unread outputs is only tried then.
fn careful_tries(kind: u32) -> usize {
    match kind {
        _ if contain::count() != 0 => 24,
        PN_COMPILE_TRIMMED => 0,
        _ => 2,
    }
}
/// Hits at which a pipeline is left out: what a crash in the driver's code on its own thread gives at once.
pub const PN_COMPILE_HITS: u32 = 2;
/// A pipeline's stages at most.
const STAGES: usize = 5;

/// "PNPSOCG1". Raise the digit when a pass that edits modules at draw time changes what it makes: the lists of the
/// pipelines the driver refused before are then dropped, as with a new library.
const MAGIC: u64 = 0x3147_434f_5350_4e50;
/// Set in a list's first word: a careful pipeline of this kind was made.
const fn careful_bit(kind: u32) -> u64 {
    match kind {
        PN_COMPILE_CAREFUL => 1 << 63,
        PN_COMPILE_CAREFUL_COMPUTE => 1 << 62,
        PN_COMPILE_TRIMMED => 1 << 58,
        _ => 0,
    }
}
const CAREFUL_KINDS: [u32; 3] = [
    PN_COMPILE_CAREFUL,
    PN_COMPILE_CAREFUL_COMPUTE,
    PN_COMPILE_TRIMMED,
];
const CAREFUL_MADE: u64 = careful_bit(PN_COMPILE_CAREFUL)
    | careful_bit(PN_COMPILE_CAREFUL_COMPUTE)
    | careful_bit(PN_COMPILE_TRIMMED);
/// Set in the first word of an installed driver's list: it passes its compiles on to the phone's library.
const LEADS_ON: u64 = 1 << 59;
/// Set too: a compile hung after a contained crash, which may have left a lock of the driver's taken. Crashes are no longer
/// contained with this driver build then: one that ends the game is worth more than a game that stands still.
const HUNG_AFTER: u64 = 1 << 57;
const FLAGS: u64 = CAREFUL_MADE | LEADS_ON | HUNG_AFTER;
/// The page: magic, stamp, state, crash (signal and thread), the crash's place, whether compiles overlapped where they
/// must not, 2 free; then the slots.
pub const PN_COMPILE_WORDS: usize = 512;
const W_STAMP: usize = 1;
const W_STATE: usize = 2;
const W_CRASH: usize = 3;
const W_PLACE: usize = 4;
const W_OVERLAP: usize = 5;
const HEAD: usize = 8;
/// A slot, and an entry of the list: thread and kind (list: hits and kind), key, stages, check.
const SLOT: usize = 8;
const CLAIMED: u64 = u64::MAX;

const RUNNING: u64 = 0;
/// In the background: the system may end the app there, which is no death of a compile.
const HELD: u64 = 1;
const ENDED: u64 = 2;

/// Whose code the crash was in.
const ELSEWHERE: u64 = 0;
const DRIVER: u64 = 1;
const UNKNOWN: u64 = 2;
/// The driver's, inside the phone's library, and the pipeline is in the phone's list.
const PHONE: u64 = 3;

/// One compile: a slot's or a list entry's words.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Compile {
    pub key: u64,
    pub kind: u32,
    pub shaders: [u64; STAGES],
}

/// A pipeline suspected (`hits` under [`PN_COMPILE_HITS`]) or left out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub what: Compile,
    pub hits: u32,
    told: bool,
}

fn mix(h: u64, w: u64) -> u64 {
    let h = (h ^ w).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^ (h >> 29)
}

fn hash(h: u64, b: &[u8]) -> u64 {
    let tail = b
        .chunks_exact(8)
        .remainder()
        .iter()
        .fold(b.len() as u64, |t, x| t << 8 | u64::from(*x));
    mix(words(b).fold(h, mix), tail)
}

impl Compile {
    /// The compile of `shaders` (library keys, 0 for a stage the pipeline lacks) with the pipeline state `state`: the
    /// key is the same at every start, no handle or address is in it.
    pub fn of(kind: u32, shaders: &[u64], state: &[u8]) -> Self {
        let mut c = Self {
            kind,
            ..Self::default()
        };
        c.key = hash(
            shaders
                .iter()
                .fold(mix(MAGIC, u64::from(kind)), |h, s| mix(h, *s)),
            state,
        );
        for (to, s) in c
            .shaders
            .iter_mut()
            .zip(shaders.iter().filter(|s| **s != 0))
        {
            *to = *s;
        }
        c
    }

    /// The words of a slot (`low`: the thread) or a list entry (`low`: the hits); the last tells a torn one.
    fn pack(&self, low: u32) -> [u64; SLOT] {
        let mut w = [0; SLOT];
        w[0] = u64::from(self.kind) << 32 | u64::from(low);
        w[1] = self.key;
        w[2..2 + STAGES].copy_from_slice(&self.shaders);
        w[SLOT - 1] = w[1..SLOT - 1].iter().fold(MAGIC, |h, x| mix(h, *x));
        w
    }

    fn unpack(w: &[u64]) -> Option<(Self, u32)> {
        let c = Self {
            key: *w.get(1)?,
            kind: (w[0] >> 32) as u32,
            shaders: w.get(2..2 + STAGES)?.try_into().ok()?,
        };
        let low = w[0] as u32;
        ((c.kind as usize) < KINDS.len() && low != 0 && c.pack(low) == *w).then_some((c, low))
    }
}

/// (allocates nothing: the crash handler writes it too)
impl fmt::Display for Compile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {:016x} (shaders",
            KINDS[self.kind as usize], self.key
        )?;
        for s in self.shaders.iter().filter(|s| **s != 0) {
            write!(f, " {s:016x}")?;
        }
        f.write_str(")")
    }
}

/// The compiles a run's page says it died in, each with the hits that gives it. Nothing for a page of another stamp, a
/// short or a damaged one.
pub fn judge(page: &[u64], stamp: u64) -> Vec<(Compile, u32)> {
    if page.len() < PN_COMPILE_WORDS || page[0] != MAGIC || page[W_STAMP] != stamp {
        return Vec::new();
    }
    let open = page[HEAD..HEAD + PN_COMPILE_SLOTS * SLOT]
        .chunks_exact(SLOT)
        .filter_map(Compile::unpack);
    if page[W_CRASH] == 0 {
        return match page[W_STATE] {
            RUNNING => open.map(|(c, _)| (c, 1)).collect(),
            _ => Vec::new(),
        };
    }
    let thread = page[W_CRASH] as u32;
    let open: Vec<(Compile, u32)> = open.collect();
    if let Some((c, _)) = open.iter().find(|(_, t)| *t == thread) {
        // (outside the driver's code it may be ours, or the heap's end; beside another compile it may be the two
        // together: the pipeline is only suspected)
        let hits = if matches!(page[W_PLACE], DRIVER | PHONE) && page[W_OVERLAP] == 0 {
            PN_COMPILE_HITS
        } else {
            1
        };
        return vec![(*c, hits)];
    }
    if page[W_PLACE] == ELSEWHERE {
        return Vec::new();
    }
    open.into_iter().map(|(c, _)| (c, 1)).collect()
}

/// Adds what [`judge`] found; a pipeline hit again becomes the newest. From a full list the oldest that is only suspected
/// goes, but for those just found, and one that is left out when there is none.
pub fn merge(list: &mut Vec<Entry>, found: &[(Compile, u32)]) {
    for (what, hits) in found {
        let before = list
            .iter()
            .position(|e| e.what.key == what.key)
            .map_or(0, |i| list.remove(i).hits);
        list.push(Entry {
            what: *what,
            hits: (before + hits).min(PN_COMPILE_HITS),
            told: false,
        });
    }
    while list.len() > PN_COMPILE_LIST_MAX {
        let before = &list[..list.len().saturating_sub(found.len())];
        let suspect = before.iter().position(|e| e.hits < PN_COMPILE_HITS);
        list.remove(suspect.unwrap_or(0));
    }
}

/// A `.skip` file's entries, whole and undamaged ones only, and its flags: the kinds of careful pipelines made
/// ([`careful_bit`]) and [`LEADS_ON`]. None for another stamp.
pub fn read_list(b: &[u8], stamp: u64) -> (Vec<Entry>, u64) {
    let w: Vec<u64> = words(b).take(2 + PN_COMPILE_LIST_MAX * SLOT).collect();
    if w.len() < 2 || w[0] & !FLAGS != MAGIC || w[1] != stamp {
        return (Vec::new(), 0);
    }
    let entries = w[2..].chunks_exact(SLOT).filter_map(Compile::unpack);
    let entries = entries.map(|(what, hits)| Entry {
        what,
        hits: hits.min(PN_COMPILE_HITS),
        told: false,
    });
    (entries.collect(), w[0] & FLAGS)
}

pub fn list_bytes(list: &[Entry], flags: u64, stamp: u64) -> Vec<u8> {
    let mut w = vec![MAGIC | flags, stamp];
    w.extend(list.iter().flat_map(|e| e.what.pack(e.hits)));
    bytes(&w)
}

/// The libraries of `/proc/self/maps`: each one's addresses (from its first mapping to its last) and its path. A file
/// that is loaded twice is two of them: what lies between the copies is neither.
fn modules(maps: &str) -> Vec<((u64, u64), &str)> {
    let mut all: Vec<((u64, u64), &str)> = Vec::new();
    let mut reached: Vec<u64> = Vec::new(); // the file offset of each one's last mapping
    for l in maps.lines() {
        // addresses, rights, offset, device, inode, then the path to the line's end, spaces and all
        let mut rest = l;
        let (mut range, mut offset) = (None, 0);
        for field in 0..5 {
            let (f, r) = rest.trim_start().split_once(' ').unwrap_or_default();
            rest = r;
            match field {
                0 => range = f.split_once('-'),
                2 => offset = u64::from_str_radix(f, 16).unwrap_or(0),
                _ => {}
            }
        }
        let hex = |s| u64::from_str_radix(s, 16).ok();
        let (path, Some((lo, hi))) = (rest.trim_start(), range) else {
            continue;
        };
        let (Some(lo), Some(hi)) = (hex(lo), hex(hi)) else {
            continue;
        };
        if path.is_empty() || path.starts_with('[') {
            continue;
        }
        // (a library's parts lie in the file's order: one from its start, or from further back, begins another copy)
        let same = all.iter().rposition(|(_, p)| *p == path);
        if let Some(i) = same.filter(|i| offset != 0 && offset >= reached[*i]) {
            all[i].0.1 = all[i].0.1.max(hi);
            reached[i] = offset;
        } else {
            all.push(((lo, hi), path));
            reached.push(offset);
        }
    }
    all
}

/// The addresses and the path of the library that holds `at`.
pub fn module_at(maps: &str, at: u64) -> Option<((u64, u64), String)> {
    let all = modules(maps);
    let (range, path) = all.iter().find(|((lo, hi), _)| (*lo..*hi).contains(&at))?;
    Some((*range, (*path).to_owned()))
}

/// Whether the library at `path` came with the phone, not with a driver the player installed.
fn of_system(path: &str) -> bool {
    ["/vendor/", "/odm/", "/system/", "/apex/"]
        .iter()
        .any(|d| path.starts_with(d))
}

/// The phone's own compiler, as the drivers that may lead to it see it ([`phone`]).
#[derive(Debug, PartialEq, Eq)]
pub struct Phone {
    /// The library's addresses, of every copy of it.
    pub code: Vec<(u64, u64)>,
    /// Which build of it this is: its path, size and first page, which holds its build ID.
    pub build: u64,
    /// The driver in use came with the phone. One the player installed may hold a compiler of its own.
    pub own_driver: bool,
}

/// The phone's own Vulkan driver in `maps`: the largest of the system's libraries named like one, as the small
/// `vulkan.<chip>.so` of some phones only leads to the large `libGLES_mali.so`. The same whichever driver is in use;
/// `entry` is a function of that one.
pub fn phone(maps: &str, entry: u64) -> Option<Phone> {
    let all = modules(maps);
    let named = |p: &str| {
        let name = p.rsplit('/').next().unwrap_or(p);
        name.starts_with("vulkan.") || name.starts_with("libGLES_")
    };
    let drivers = all.iter().filter(|(_, p)| of_system(p) && named(p));
    let (_, path) = drivers.max_by_key(|((lo, hi), _)| hi - lo)?;
    let copies = all.iter().filter(|(_, p)| p == path);
    Some(Phone {
        code: copies.map(|(r, _)| *r).collect(),
        build: build_of(path),
        own_driver: module_at(maps, entry).is_some_and(|(_, p)| of_system(&p)),
    })
}

/// A library's path, size and first page, which holds its build ID.
pub fn build_of(path: &str) -> u64 {
    let (mut size, mut head) = (0, Vec::new());
    if let Ok(f) = File::open(path) {
        size = f.metadata().map_or(0, |m| m.len());
        let _ = f.take(4096).read_to_end(&mut head);
    }
    hash(mix(hash(MAGIC, path.as_bytes()), size), &head)
}

/// The pipeline cache's path without the name of the driver the player installed (`cache.rs` puts it before the
/// generation: `vk_pipelines-<driver>-fp0.bin`), so the system's. A path the player gave stays.
pub fn shared_base(base: &str) -> String {
    const NAME: &str = "vk_pipelines";
    let (folder, name) = base.split_at(base.rfind(std::path::is_separator).map_or(0, |i| i + 1));
    match name.rfind("-fp").filter(|_| name.starts_with(NAME)) {
        Some(generation) => format!("{folder}{NAME}{}", &name[generation..]),
        None => base.to_owned(),
    }
}

/// Where the driver's code is: the library that holds its function `entry`, and the shader compilers that lie in
/// libraries of their own in the same driver folder (Qualcomm's `libllvm-qgl.so` beside `hw/vulkan.adreno.so`). The
/// folder is the `lib64` the driver is in, or the driver's own folder for one the player installed.
///
/// Not covered: a compiler whose name says neither `llvm` nor `compiler`, one in another partition's folder, and one
/// the driver loads only for the first compile, when that compile crashes ([`look_again`] is after it).
/// A crash there on a compiling thread needs two hits, on a thread of the driver's own it blames nothing.
pub fn driver_code(maps: &str, entry: u64) -> Vec<(u64, u64)> {
    let all = modules(maps);
    let Some((own, path)) = all.iter().find(|((lo, hi), _)| (*lo..*hi).contains(&entry)) else {
        return Vec::new();
    };
    let folder = match path.find("/lib64/") {
        Some(i) => &path[..i + 7],
        None => &path[..=path.rfind('/').unwrap_or(0)],
    };
    let compiler = |p: &str| {
        let name = p.rsplit('/').next().unwrap_or(p).to_ascii_lowercase();
        p.starts_with(folder) && (name.contains("llvm") || name.contains("compiler"))
    };
    let others = all.iter().filter(|(r, p)| r != own && compiler(p));
    std::iter::once(*own)
        .chain(others.map(|(r, _)| *r))
        .collect()
}

/// Which build of the app runs: the file its library is mapped from (the APK or the library in it), by path, size and
/// time. An update, or an install of the same version again, is another one; 0 when it cannot be told.
pub fn app_build(maps: &str, ours: u64) -> u64 {
    let Some((_, path)) = module_at(maps, ours) else {
        return 0;
    };
    let file = std::fs::metadata(&path).ok();
    let time = file.as_ref().and_then(|m| m.modified().ok());
    let time = time.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    let ids = [
        file.map_or(0, |m| m.len()),
        time.map_or(0, |t| t.as_nanos() as u64),
    ];
    ids.into_iter().fold(hash(MAGIC, path.as_bytes()), mix)
}

type Code = [[AtomicU64; 2]; 4];

#[repr(transparent)]
struct Page([AtomicU64; PN_COMPILE_WORDS]);

static PAGE: AtomicPtr<Page> = AtomicPtr::new(std::ptr::null_mut());
/// Kept open: the lock on it ends with the process.
static FILE: Mutex<Option<File>> = Mutex::new(None);
static STATE: AtomicU64 = AtomicU64::new(RUNNING);
/// The driver's code, first and end address of each library ([`driver_code`]); the function it is found by.
static DRIVER_CODE: Code = [const { [const { AtomicU64::new(0) }; 2] }; 4];
/// The phone's library ([`Phone::code`]), and its list, open for the crash handler; none where the list is not kept.
static PHONE_CODE: Code = [const { [const { AtomicU64::new(0) }; 2] }; 4];
static PHONE_LIST: AtomicPtr<File> = AtomicPtr::new(std::ptr::null_mut());
/// The driver is one the player installed.
static INSTALLED: AtomicBool = AtomicBool::new(false);
static DRIVER_ENTRY: AtomicU64 = AtomicU64::new(0);
/// Set until the first compile is done: the driver may have loaded its compiler for it.
static LOOK_AGAIN: AtomicBool = AtomicBool::new(false);
/// [`vendor_compiler`].
static VENDOR: AtomicBool = AtomicBool::new(false);
/// [`contain_crashes`].
static CONTAIN: AtomicBool = AtomicBool::new(true);
static LIST: Mutex<Live> = Mutex::new(Live {
    own: Kept::NONE,
    phone: Kept::NONE,
    driver: String::new(),
});
/// Whether the list has entries: a compile with none looks no further.
static LISTED: AtomicBool = AtomicBool::new(false);
/// The kinds of careful pipelines the driver crashes in too ([`careful_bit`], [`careful`]).
static HOPELESS: AtomicU64 = AtomicU64::new(0);

/// A list and its file (`path` empty: none).
struct Kept {
    list: Vec<Entry>,
    flags: u64,
    path: String,
    stamp: u64,
}

struct Live {
    /// This driver's.
    own: Kept,
    /// The phone's, where this driver leads there.
    phone: Kept,
    driver: String,
}

impl Kept {
    const NONE: Self = Self {
        list: Vec::new(),
        flags: 0,
        path: String::new(),
        stamp: 0,
    };

    fn read(path: String, stamp: u64) -> Self {
        let (list, flags) = read_list(&std::fs::read(&path).unwrap_or_default(), stamp);
        Self {
            list,
            flags,
            path,
            stamp,
        }
    }

    fn write(&self) -> bool {
        // A rename replaces the file whole: a death between the two calls leaves the old one.
        let tmp = format!("{}.tmp", self.path);
        if let Err(e) = std::fs::write(&tmp, list_bytes(&self.list, self.flags, self.stamp))
            .and_then(|()| std::fs::rename(&tmp, &self.path))
        {
            say(&format!(
                "[RED] vk: {} not written ({e}): a pipeline the driver crashes on is not remembered",
                self.path
            ));
            return false;
        }
        true
    }

    /// Adds what was found of one pipeline, to the end of the file where that says the same: a game may have thousands.
    fn add(&mut self, what: &Compile, hits: u32) {
        let known = self.list.iter().any(|e| e.what.key == what.key);
        let at_the_end = !known && self.list.len() < PN_COMPILE_LIST_MAX;
        merge(&mut self.list, &[(*what, hits)]);
        if let Some(e) = self.list.last_mut() {
            e.told = true; // (the crash was)
        }
        let file = || File::options().append(true).open(&self.path).ok();
        if !(at_the_end && file().is_some_and(|f| append(&f, what, hits))) {
            self.write();
        }
    }

    fn out(&self) -> impl Iterator<Item = &Entry> {
        self.list.iter().filter(|e| e.hits >= PN_COMPILE_HITS)
    }
}

impl Live {
    /// The pipelines left out, each once.
    fn out(&self) -> impl Iterator<Item = &Entry> {
        let own = |e: &&Entry| !self.own.out().any(|o| o.what.key == e.what.key);
        self.own.out().chain(self.phone.out().filter(own))
    }

    fn show(&self) {
        let made = self.own.flags | self.phone.flags;
        let out = |kind| self.out().filter(|e| e.what.kind == kind).count();
        let hopeless = CAREFUL_KINDS
            .into_iter()
            .filter(|k| made & careful_bit(*k) == 0 && out(*k) >= careful_tries(*k))
            .fold(0, |all, k| all | careful_bit(k));
        HOPELESS.store(hopeless, Ordering::Release);
        let any = !(self.own.list.is_empty() && self.phone.list.is_empty());
        LISTED.store(any, Ordering::Release);
    }

    fn save(&self) {
        self.show();
        self.own.write();
    }
}

/// (writeln, not eprintln: a log that takes no line must not end the process)
pub fn say(line: &str) {
    let _ = writeln!(std::io::stderr(), "[dm] {line}");
}

fn page() -> Option<&'static Page> {
    // SAFETY: null, or a page `map` gave that is never freed.
    unsafe { PAGE.load(Ordering::Acquire).as_ref() }
}

#[cfg(target_os = "android")]
mod os {
    use super::*;
    use std::os::fd::AsRawFd;

    /// Takes the file for this process; false while another one has it (a run that is still ending).
    pub fn lock(f: &File) -> bool {
        // SAFETY: an open descriptor.
        let r = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        // (a file system without locks is no other process)
        r == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EWOULDBLOCK)
    }

    pub fn map(f: &File) -> *mut Page {
        let (rw, len) = (libc::PROT_READ | libc::PROT_WRITE, size_of::<Page>());
        // SAFETY: a new shared mapping of a file of at least `len` bytes, page aligned.
        let p = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                rw,
                libc::MAP_SHARED,
                f.as_raw_fd(),
                0,
            )
        };
        if p == libc::MAP_FAILED {
            std::ptr::null_mut()
        } else {
            p.cast()
        }
    }

    pub fn thread() -> u32 {
        // SAFETY: no arguments; async-signal-safe.
        unsafe { libc::gettid() as u32 }
    }

    /// Writes to the log from the crash handler: no lock is taken.
    pub fn tell(line: &[u8]) {
        // SAFETY: a readable slice; async-signal-safe.
        unsafe { libc::write(2, line.as_ptr().cast(), line.len()) };
    }

    /// The mapping is the file.
    pub fn sync(_: &Page) {}
}

/// Hosts without the mapping (the unit tests' and the desktop tools'): the page is written after each change.
#[cfg(not(target_os = "android"))]
mod os {
    use super::*;

    pub fn lock(_: &File) -> bool {
        true
    }

    pub fn map(_: &File) -> *mut Page {
        Box::into_raw(Box::new(Page(
            [const { AtomicU64::new(0) }; PN_COMPILE_WORDS],
        )))
    }

    pub fn thread() -> u32 {
        use std::sync::atomic::AtomicU32;
        static NEXT: AtomicU32 = AtomicU32::new(1);
        thread_local!(static ME: u32 = NEXT.fetch_add(1, Ordering::Relaxed));
        ME.with(|m| *m)
    }

    pub fn tell(line: &[u8]) {
        let _ = std::io::stderr().write_all(line);
    }

    /// The last change is in the file once every thread is back from here: the page is read under the lock, and whoever
    /// finds it taken leaves the change to its holder, which looks again after letting go.
    pub fn sync(p: &Page) {
        static CHANGES: AtomicU64 = AtomicU64::new(0);
        CHANGES.fetch_add(1, Ordering::SeqCst);
        loop {
            // (try_lock: a crash handler calls this too)
            let Ok(file) = FILE.try_lock() else { return };
            let seen = CHANGES.load(Ordering::SeqCst);
            if let Some(f) = file.as_ref() {
                let w: Vec<u64> = p.0.iter().map(|x| x.load(Ordering::Relaxed)).collect();
                put(f, &bytes(&w), 0);
            }
            drop(file);
            if CHANGES.load(Ordering::SeqCst) == seen {
                return;
            }
        }
    }
}

/// The driver and the shaders the lists belong to.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnCompileDriver {
    /// The device's name, for the log.
    pub name: *const c_char,
    /// The shader translator's version (`DMSH_VK_CHAIN`).
    pub chain: *const c_char,
    /// `pipelineCacheUUID`, 16 bytes: it changes with every build of a driver.
    pub uuid: *const u8,
    /// A function of the driver: a crash in the library that holds it is the driver's.
    pub entry: *const c_void,
    /// The shader library (`vka_shader_lib_id`).
    pub library: u64,
    pub vendor: u32,
    pub device: u32,
    pub version: u32,
    /// `crash.c`'s `dm_fault_hook_register`: called with [`contain::pn_compile_fault`] where a crash in the compiler ends
    /// the call only.
    pub hook: Option<unsafe extern "C" fn(contain::PnFaultHook)>,
}

/// The driver's compiler is the phone maker's and known to crash (`compile_lock` in rt-gpu-hal's `defaults.rs`): the
/// phone's list is kept too. Before [`pn_compile_open`].
pub fn vendor_compiler(on: bool) {
    VENDOR.store(on, Ordering::Relaxed);
}

/// `DM_VK_PSO_CONTAIN`: with [`vendor_compiler`], a crash in the compiler ends the call only (`contain.rs`). Before
/// [`pn_compile_open`].
pub fn contain_crashes(on: bool) {
    CONTAIN.store(on, Ordering::Relaxed);
}

/// Opens the guard beside the pipeline cache `base` (`on` = `DM_VK_PSO_PREP_GUARD`): judges what the last run left in
/// flight and starts this run's page. Without a cache file there is no guard.
///
/// # Safety
/// `base` must be null or NUL-terminated; `driver` null or valid, its strings NUL-terminated or null, its `uuid` 16
/// bytes or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_compile_open(
    base: *const c_char,
    on: bool,
    driver: *const PnCompileDriver,
) {
    // SAFETY: NUL-terminated per contract.
    let text = |p: *const c_char| match p.is_null() {
        true => String::new(),
        false => unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned(),
    };
    PAGE.store(std::ptr::null_mut(), Ordering::Release);
    LISTED.store(false, Ordering::Release);
    contain::set(false);
    let base = text(base);
    // SAFETY: valid or null per contract.
    let Some(d) = (unsafe { driver.as_ref() }).filter(|_| on && !base.is_empty()) else {
        return;
    };
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
    // SAFETY: per contract.
    unsafe { open_in(&maps, &base, d, os::lock) };
}

/// [`pn_compile_open`] in a process with these mappings.
///
/// # Safety
/// `d`'s pointers are as [`pn_compile_open`] needs them.
pub unsafe fn open_in(maps: &str, base: &str, d: &PnCompileDriver, lock: fn(&File) -> bool) {
    // SAFETY: NUL-terminated per contract.
    let text = |p: *const c_char| match p.is_null() {
        true => String::new(),
        false => unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned(),
    };
    // SAFETY: 16 bytes or null per contract.
    let uuid = if d.uuid.is_null() {
        [0; 16]
    } else {
        unsafe { *d.uuid.cast::<[u8; 16]>() }
    };
    let shaders = [
        app_build(maps, pn_compile_ended as *const () as u64),
        d.library,
        hash(MAGIC, text(d.chain).as_bytes()),
    ];
    let shaders = shaders.into_iter().fold(MAGIC, mix);
    let device = u64::from(d.vendor) << 32 | u64::from(d.device);
    let stamp = hash(mix(mix(shaders, device), u64::from(d.version)), &uuid);
    let entry = d.entry as u64;
    DRIVER_ENTRY.store(entry, Ordering::Relaxed);
    let code = driver_code(maps, entry);
    LOOK_AGAIN.store(code.len() == 1, Ordering::Relaxed);
    set_driver(&code);
    // (its stamp has no word of the driver's about itself: an installed one may say what it likes)
    let phones = VENDOR.load(Ordering::Relaxed).then_some(maps);
    let phones = phones.and_then(|m| phone(m, entry)).map(|p| {
        store(&PHONE_CODE, &p.code);
        let path = format!("{}.phone.skip", shared_base(base));
        (Kept::read(path, mix(shaders, p.build)), p.own_driver)
    });
    let driver = format!("{}, driver version {:#x}", text(d.name), d.version);
    let on = CONTAIN.load(Ordering::Relaxed) && VENDOR.load(Ordering::Relaxed);
    if let Some(register) = d.hook.filter(|_| on) {
        static HOOKED: Once = Once::new();
        // SAFETY: crash.c's function, which takes a hook of this type.
        HOOKED.call_once(|| unsafe { register(contain::pn_compile_fault) });
    }
    contain::set(on);
    open_lists(base, stamp, phones, driver, lock);
}

/// Where the driver's code is, for the crash handler (empty: not known).
pub fn set_driver(code: &[(u64, u64)]) {
    store(&DRIVER_CODE, code);
}

fn store(to: &Code, code: &[(u64, u64)]) {
    for (i, to) in to.iter().enumerate() {
        let (lo, hi) = code.get(i).copied().unwrap_or_default();
        to[0].store(lo, Ordering::Relaxed);
        to[1].store(hi, Ordering::Relaxed);
    }
}

fn within(code: &Code, at: u64) -> bool {
    start(code, at).is_some()
}

/// The first address of the library of `code` that holds `at`.
fn start(code: &Code, at: u64) -> Option<u64> {
    let mut all = code.iter().map(|r| {
        let word = |i: usize| r[i].load(Ordering::Relaxed);
        word(0)..word(1)
    });
    all.find(|r| r.contains(&at)).map(|r| r.start)
}

/// Whether `at` is the driver's code, or the phone's own. For the fault hook too: only atomics.
pub fn in_driver(at: u64) -> bool {
    within(&DRIVER_CODE, at) || within(&PHONE_CODE, at)
}

/// Where [`in_driver`]'s address lies, as the crash report says it.
pub fn place(at: u64) -> String {
    let of = |code, name: &str| start(code, at).map(|s| format!("{name}+{:#x}", at - s));
    of(&PHONE_CODE, "the phone's driver")
        .or_else(|| of(&DRIVER_CODE, "the driver"))
        .unwrap_or_else(|| format!("{at:#x}"))
}

/// [`pn_compile_open`] with its stamp made and `lock` to take the file for this process.
pub fn open(base: &str, stamp: u64, driver: String, lock: fn(&File) -> bool) {
    open_lists(base, stamp, None, driver, lock);
}

/// `phone`: the phone's list, and whether the driver is the phone's own.
fn open_lists(
    base: &str,
    stamp: u64,
    phone: Option<(Kept, bool)>,
    driver: String,
    lock: fn(&File) -> bool,
) {
    PAGE.store(std::ptr::null_mut(), Ordering::Release);
    PHONE_LIST.store(std::ptr::null_mut(), Ordering::Release);
    let Ok(mut live) = LIST.lock() else { return };
    *live = Live {
        own: Kept::read(format!("{base}.skip"), stamp),
        phone: Kept::NONE,
        driver,
    };
    if phone.is_none() {
        store(&PHONE_CODE, &[]);
    }
    let mut phones = Kept::NONE;
    let mut leads = false; // an installed driver, which may lead to the phone's library
    if let Some((kept, own)) = phone {
        (phones, leads) = (kept, !own);
        // (rewritten only when it is another build's, new or damaged: a run that is still ending may add to it)
        let whole = list_bytes(&phones.list, phones.flags, phones.stamp);
        let whole = std::fs::read(&phones.path).ok() == Some(whole) || phones.write();
        // (what is added to a damaged one is not read again: without it a crash goes into the driver's own list)
        let f = File::options().append(true).open(&phones.path);
        if let Some(f) = f.ok().filter(|_| whole) {
            PHONE_LIST.store(Box::into_raw(Box::new(f)), Ordering::Release); // (kept to the process's end)
        }
    }
    INSTALLED.store(leads, Ordering::Relaxed);
    if !leads || live.own.flags & LEADS_ON != 0 {
        live.phone = std::mem::replace(&mut phones, Kept::NONE);
    }
    if contain::on() {
        let hung = live.own.flags & HUNG_AFTER != 0;
        contain::set(!hung);
        say(if hung {
            "[RED] vk: a compile hung after a contained crash in an earlier run: a crash in the driver's compiler ends the game again"
        } else {
            "[vk] a crash in the driver's compiler ends the one compile, not the game (DM_VK_PSO_CONTAIN=0: off)"
        });
    }
    live.show();
    let name = format!("{base}.inflight");
    let Some(f) = open_rw(&name) else {
        return say(&format!(
            "[RED] vk: {name} not opened: a pipeline the driver crashes on ends the game again at the next start"
        ));
    };
    if !lock(&f) {
        return say(&format!(
            "[vk] compile guard: another process has {name}: its list is read, this run's compiles are not recorded"
        ));
    }
    let mut last = Vec::new();
    let _ = (&f)
        .take(8 * PN_COMPILE_WORDS as u64)
        .read_to_end(&mut last);
    let last: Vec<u64> = words(&last).collect();
    let found = judge(&last, stamp);
    if !found.is_empty() {
        if last[W_PLACE] == PHONE && leads {
            // It leads to the phone's library, whose list has the pipeline: that one goes with an update of the phone,
            // which this driver may not tell of.
            live.own.flags |= LEADS_ON;
            if live.phone.path.is_empty() {
                live.phone = phones;
            }
        } else {
            merge(&mut live.own.list, &found);
        }
        live.save();
        let out = live.out().count();
        say(&format!(
            "[vk] compile guard: the last run ended while the driver compiled {}: {out} left out in all, {} suspected ({})",
            found
                .iter()
                .map(|(c, _)| c.to_string())
                .collect::<Vec<_>>()
                .join(", "),
            live.own.list.len() - live.own.out().count(),
            live.own.path
        ));
    }
    for kind in [PN_COMPILE_CAREFUL, PN_COMPILE_CAREFUL_COMPUTE] {
        if !careful(kind) {
            say(&format!(
                "[RED] vk: compile guard: the driver crashes in the {}s too ({} left out, none made): no more are tried",
                KINDS[kind as usize],
                careful_tries(kind)
            ));
        }
    }
    // The whole page is written before it is mapped: a store into a hole of the file is a SIGBUS on a full disk.
    let mut clean = [0u64; PN_COMPILE_WORDS];
    clean[..3].copy_from_slice(&[MAGIC, stamp, STATE.load(Ordering::Acquire)]);
    put(&f, &bytes(&clean), 0);
    let whole = f
        .metadata()
        .is_ok_and(|m| m.len() >= 8 * PN_COMPILE_WORDS as u64);
    let p = if whole {
        os::map(&f)
    } else {
        std::ptr::null_mut()
    };
    if p.is_null() {
        return say(&format!(
            "[RED] vk: {name} not mapped: this run's compiles are not recorded"
        ));
    }
    // SAFETY: a whole page, not shared with another thread yet.
    for (w, c) in unsafe { &*p }.0.iter().zip(clean) {
        w.store(c, Ordering::Relaxed);
    }
    if let Ok(mut g) = FILE.lock() {
        *g = Some(f);
    }
    PAGE.store(p, Ordering::Release);
    show_state(); // (the run may have ended meanwhile)
}

/// Puts `what` into a free slot of the page: this thread is in the driver with it.
pub fn claim(what: &Compile) -> Option<usize> {
    let page = page()?;
    let w = what.pack(os::thread());
    for (i, slot) in page.0[HEAD..HEAD + PN_COMPILE_SLOTS * SLOT]
        .chunks_exact(SLOT)
        .enumerate()
    {
        if slot[0].load(Ordering::Relaxed) != 0
            || slot[0]
                .compare_exchange(0, CLAIMED, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
        {
            continue;
        }
        for (to, x) in slot.iter().zip(w).skip(1) {
            to.store(x, Ordering::Relaxed);
        }
        slot[0].store(w[0], Ordering::Release); // last: a death before it leaves a slot that says nothing
        os::sync(page);
        return Some(i);
    }
    None
}

/// Empties slot `i`.
pub fn clear(i: usize) {
    if let Some(page) = page().filter(|_| i < PN_COMPILE_SLOTS) {
        page.0[HEAD + i * SLOT].store(0, Ordering::Release);
        os::sync(page);
    }
}

/// Whether the compile that begins runs beside another, on a driver that must not have two (`turn.rs`).
pub fn overlap(yes: bool) {
    if let Some(p) = page() {
        p.0[W_OVERLAP].store(u64::from(yes), Ordering::Release);
    }
}

/// `thread` hangs in the driver: its pipeline gets its hit now, since the run may end with the player's Stop. Its slot
/// then says nothing more, so a kill does not count the same hang again; when it comes back after all, the suspicion goes
/// ([`made`]). After a contained crash the hang is no word about this pipeline ([`HUNG_AFTER`]).
pub fn hung(thread: u32) {
    let after = contain::count() != 0;
    if after && let Ok(mut live) = LIST.lock() {
        live.own.flags |= HUNG_AFTER;
        live.save();
        say(
            "[RED] vk: that is after a contained crash, which may have left a lock of the driver's taken: from the next start on a crash in its compiler ends the game again",
        );
    }
    let Some(page) = page() else { return };
    let slots = page.0[HEAD..HEAD + PN_COMPILE_SLOTS * SLOT].chunks_exact(SLOT);
    for slot in slots {
        let w: Vec<u64> = slot.iter().map(|x| x.load(Ordering::Acquire)).collect();
        let Some((what, _)) = Compile::unpack(&w).filter(|(_, t)| *t == thread) else {
            continue;
        };
        if slot[0]
            .compare_exchange(w[0], CLAIMED, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            continue; // it came back just now
        }
        os::sync(page);
        if !after && let Ok(mut live) = LIST.lock() {
            merge(&mut live.own.list, &[(what, 1)]);
            live.save();
        }
    }
}

/// The driver crashed at `pc` in `what` on this thread, which goes on (`contain.rs`): what the next start would have found
/// in the page of a run that ended there. Before the slot is cleared.
pub fn contained(what: &Compile, pc: u64) {
    let beside = page().is_some_and(|p| p.0[W_OVERLAP].load(Ordering::Acquire) != 0);
    let hits = if beside { 1 } else { PN_COMPILE_HITS };
    let phones = page().is_some_and(|p| of_phone(p, what, pc)) && add_to_phones(what);
    let Ok(mut live) = LIST.lock() else { return };
    if phones && INSTALLED.load(Ordering::Relaxed) {
        // (its file has it; from the next start on this driver reads that one)
        live.phone.list.push(Entry {
            what: *what,
            hits,
            told: true,
        });
        if live.own.flags & LEADS_ON == 0 {
            live.own.flags |= LEADS_ON;
            live.own.write();
        }
    } else {
        live.own.add(what, hits);
    }
    live.show();
}

/// This thread's id.
pub fn thread() -> u32 {
    os::thread()
}

/// Whether `what` is not to be compiled; the first time it is asked that is said in the log. `again`: a careful one is
/// made in its place.
pub fn left_out(what: &Compile, again: bool) -> bool {
    if !LISTED.load(Ordering::Acquire) {
        return false;
    }
    let Ok(mut live) = LIST.lock() else {
        return false;
    };
    let Live { own, phone, driver } = &mut *live;
    let mut all = own.list.iter_mut().chain(&mut phone.list);
    let Some(e) = all.find(|e| e.what.key == what.key && e.hits >= PN_COMPILE_HITS) else {
        return false;
    };
    if !std::mem::replace(&mut e.told, true) {
        say(&format!(
            "[RED] vk: {} left out: the driver crashed or the run ended while it was compiled in an earlier run ({driver}); {}. To try again: Settings > Storage > \
             Game temporary files, or one run with DM_VK_PSO_PREP_GUARD=0",
            what,
            match what.kind {
                PN_COMPILE_OPTIMIZED =>
                    "its draws use one linked from parts; where there is no link, a careful one or none",
                PN_COMPILE_PARTS => "they are made when a draw needs them, not ahead",
                _ if again =>
                    "it is made without optimization and with its constants set (DM_VK_PSO_CAREFUL=0: skipped)",
                _ => "its draws or dispatches are skipped",
            }
        ));
    }
    true
}

/// Whether careful pipelines of `kind` ([`CAREFUL_KINDS`]) are worth a try on this
/// driver ([`careful_tries`]): one compiler may take the one and crash in the other.
pub fn careful(kind: u32) -> bool {
    HOPELESS.load(Ordering::Acquire) & careful_bit(kind) == 0
}

/// The driver made or refused `what`: a suspect is one no more.
pub fn made(what: &Compile) {
    if !LISTED.load(Ordering::Acquire) {
        return;
    }
    let Ok(mut live) = LIST.lock() else { return };
    let own = &mut live.own.list;
    if let Some(at) = own.iter().position(|e| e.what.key == what.key) {
        own.remove(at);
        live.save();
    }
}

/// The driver made a careful pipeline of `kind`: they are worth a try from now on.
pub fn careful_made(kind: u32) {
    let Ok(mut live) = LIST.lock() else { return };
    let all = live.own.flags | careful_bit(kind);
    if std::mem::replace(&mut live.own.flags, all) != all {
        live.save();
    }
    let phone = &mut live.phone;
    let all = phone.flags | careful_bit(kind);
    if !phone.path.is_empty() && std::mem::replace(&mut phone.flags, all) != all {
        // (in place: the crash handler adds to this file)
        if let Ok(f) = File::options().write(true).open(&phone.path) {
            put(&f, &bytes(&[MAGIC | all]), 0);
        }
    }
}

/// Whether the driver's code has to be looked for again ([`look_again`]): the first compile is done, for which it may
/// have loaded its compiler. Stays so until it was.
pub fn look_due() -> bool {
    LOOK_AGAIN.load(Ordering::Relaxed)
}

/// Looks for the driver's code again. Reads this process's mappings, which takes milliseconds: not for a thread a frame
/// waits for.
pub fn look_again() {
    if !LOOK_AGAIN.swap(false, Ordering::Relaxed) {
        return;
    }
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
    let code = driver_code(&maps, DRIVER_ENTRY.load(Ordering::Relaxed));
    if code.len() > 1 {
        set_driver(&code);
    }
}

/// A line of the log made without the heap; what does not fit is cut.
struct Line([u8; 320], usize);

impl fmt::Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let room = &mut self.0[self.1..];
        let n = room.len().min(s.len());
        room[..n].copy_from_slice(&s.as_bytes()[..n]);
        self.1 += n;
        Ok(())
    }
}

/// The compiles in the page and their threads. For the crash handler: allocates nothing.
fn in_flight(page: &Page) -> impl Iterator<Item = (Compile, u32)> {
    page.0[HEAD..HEAD + PN_COMPILE_SLOTS * SLOT]
        .chunks_exact(SLOT)
        .filter_map(|s| {
            let w: [u64; SLOT] = std::array::from_fn(|i| s[i].load(Ordering::Acquire));
            Compile::unpack(&w)
        })
}

/// The compiles a crash on `thread` may be about, a line each, as [`judge`] sees them: its own, or on a thread that has
/// none every one in flight, unless the crash is known to be outside the driver's code. For the crash handler.
fn tell_in_flight(page: &Page, thread: u32, place: u64, mut tell: impl FnMut(&[u8])) {
    let own = in_flight(page).any(|(_, t)| t == thread);
    let place_name = match place {
        PHONE => "in the phone's driver",
        DRIVER => "in the driver's code",
        ELSEWHERE => "outside the driver's code",
        _ => "at a place that says nothing about the driver (an abort, or its code is not known)",
    };
    for (what, t) in in_flight(page).filter(|(_, t)| *t == thread || !own && place != ELSEWHERE) {
        let other = if own { "" } else { "on another thread, " };
        let mut l = Line([0; 320], 0);
        let _ = writeln!(
            l,
            "[dm] [RED] vk: crash {other}{place_name} while thread {t:#x} compiled {what}"
        );
        tell(&l.0[..l.1]);
    }
}

/// Adds an entry to a list's file, false where it would not be read again. For the crash handler too: `lseek` and one
/// `write`.
fn append(mut f: &File, what: &Compile, hits: u32) -> bool {
    let mut b = [0; 8 * SLOT];
    for (to, w) in b.chunks_exact_mut(8).zip(what.pack(hits)) {
        to.copy_from_slice(&w.to_ne_bytes());
    }
    // (after a stamp and whole entries only: a run that was still ending may have left half of one)
    let whole = f.seek(SeekFrom::End(0)).is_ok_and(|n| n % 64 == 16);
    whole && f.write_all(&b).is_ok()
}

fn add_to_phones(what: &Compile) -> bool {
    // SAFETY: null, or a file `open_lists` gave that is never freed.
    let list = unsafe { PHONE_LIST.load(Ordering::Acquire).as_ref() };
    list.is_some_and(|f| append(f, what, PN_COMPILE_HITS))
}

/// Whether the crash at `pc` in this thread's `what` goes for every driver: only what surely is the phone's compiler, with
/// this pipeline alone in it. (With `DM_VK_PSO_SLOTS` of 2 or more nobody notes an overlap: the slots in use tell, one that
/// is being written too.)
fn of_phone(page: &Page, what: &Compile, pc: u64) -> bool {
    let alone = || {
        let slots = page.0[HEAD..HEAD + PN_COMPILE_SLOTS * SLOT].chunks_exact(SLOT);
        let used = slots.filter(|s| s[0].load(Ordering::Acquire) != 0);
        used.count() == 1 && page.0[W_OVERLAP].load(Ordering::Acquire) == 0
    };
    let careful = careful_bit(what.kind) != 0;
    within(&PHONE_CODE, pc) && alone() && !(careful && INSTALLED.load(Ordering::Relaxed))
}

/// The crash handler's word (`crash.c`), before it prints anything: which thread, and whether the driver's code. Then
/// what was being compiled, for the log. Only atomics and system calls. A second crash changes nothing.
#[unsafe(no_mangle)]
pub extern "C" fn pn_compile_crashed(sig: c_int, pc: u64, lr: u64) {
    const SIGABRT: c_int = 6;
    const SIGALRM: c_int = 14;
    // (the watchdogs' alarm is no crash: a compile that hangs is judged as a run that was ended)
    let Some(page) = page().filter(|_| sig != SIGALRM) else {
        return;
    };
    if page.0[W_CRASH].load(Ordering::Acquire) != 0 {
        return;
    }
    let thread = os::thread();
    let own = in_flight(page)
        .find(|(_, t)| *t == thread)
        .filter(|(c, _)| of_phone(page, c, pc))
        .filter(|_| STATE.load(Ordering::SeqCst) != ENDED);
    let place = if own.is_some_and(|(what, _)| add_to_phones(&what)) {
        PHONE
    } else if in_driver(pc) || in_driver(lr) {
        DRIVER
    } else if sig == SIGABRT || DRIVER_CODE[0][1].load(Ordering::Relaxed) == 0 {
        UNKNOWN // an abort's pc is libc's, whoever called it
    } else {
        ELSEWHERE
    };
    let who = (sig as u64) << 32 | u64::from(thread);
    page.0[W_PLACE].store(place, Ordering::Relaxed);
    let _ = page.0[W_CRASH].compare_exchange(0, who, Ordering::Release, Ordering::Relaxed);
    os::sync(page);
    tell_in_flight(page, thread, place, os::tell);
}

/// Puts [`STATE`] into the page. Whoever changes it does this after: the last to write looks once more, so the page ends
/// with the last change. An end there stays one at every moment, as a kill may follow at once.
fn show_state() {
    let Some(p) = page() else { return };
    let shown = &p.0[W_STATE];
    loop {
        let was = shown.load(Ordering::SeqCst);
        let now = STATE.load(Ordering::SeqCst);
        if was == now || was == ENDED {
            break;
        }
        let _ = shown.compare_exchange(was, now, Ordering::SeqCst, Ordering::SeqCst);
    }
    os::sync(p);
}

/// The run ends by itself or on the player's word (nxlaunch.c): what is in flight is no death. Only atomics.
#[unsafe(no_mangle)]
pub extern "C" fn pn_compile_ended() {
    STATE.store(ENDED, Ordering::SeqCst);
    show_state();
}

/// The app went to the background or came back (`vka_pso_pause`, called at every submission): the system may end it
/// there, which is no death of a compile either. After [`pn_compile_ended`] nothing changes any more.
#[unsafe(no_mangle)]
pub extern "C" fn pn_compile_hold(on: bool) {
    let (from, to) = if on { (RUNNING, HELD) } else { (HELD, RUNNING) };
    if STATE.load(Ordering::Relaxed) == from
        && STATE
            .compare_exchange(from, to, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    {
        show_state();
    }
}

/// Whether compiles are looked at at all: they are recorded, or some are left out.
pub fn on() -> bool {
    page().is_some() || LISTED.load(Ordering::Acquire)
}

/// The tests' new process.
#[doc(hidden)]
pub fn new_process() {
    STATE.store(RUNNING, Ordering::SeqCst);
    if let Some(p) = page() {
        p.0[W_STATE].store(RUNNING, Ordering::SeqCst);
        os::sync(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The guard is process-wide: one test at a time.
    static ONE: Mutex<()> = Mutex::new(());

    #[test]
    fn the_file_ends_as_the_page_does_whatever_threads_wrote_it() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let d = std::env::temp_dir().join(format!("pn-compile-threads-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let base = d.join("pc.bin").to_str().unwrap().to_owned();
        open(&base, 1, String::new(), |_| true);
        for round in 0..200 {
            std::thread::scope(|s| {
                for k in 0..8 {
                    s.spawn(move || {
                        let what = Compile::of(PN_COMPILE_PIPELINE, &[k], &[]);
                        for _ in 0..5 {
                            clear(claim(&what).unwrap());
                        }
                    });
                }
            });
            let file: Vec<u64> =
                words(&std::fs::read(format!("{base}.inflight")).unwrap()).collect();
            assert!(
                file[HEAD..HEAD + PN_COMPILE_SLOTS * SLOT]
                    .chunks_exact(SLOT)
                    .all(|slot| slot[0] == 0),
                "round {round}: a cleared slot is still in the file"
            );
        }
        PAGE.store(std::ptr::null_mut(), Ordering::Release);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_crash_names_the_pipeline_of_its_thread() {
        let page = Page([const { AtomicU64::new(0) }; PN_COMPILE_WORDS]);
        let put = |slot: usize, what: &Compile, thread| {
            for (to, w) in page.0[HEAD + slot * SLOT..].iter().zip(what.pack(thread)) {
                to.store(w, Ordering::Relaxed);
            }
        };
        let told = |thread, place| {
            let mut all = Vec::new();
            tell_in_flight(&page, thread, place, |l| {
                all.push(String::from_utf8(l.to_vec()).unwrap());
            });
            all
        };
        assert!(told(7, DRIVER).is_empty(), "nothing was being compiled");
        let one = Compile::of(PN_COMPILE_PIPELINE, &[0x11, 0, 0x22], &[]);
        let two = Compile::of(PN_COMPILE_COMPUTE, &[1, 2, 3, 4, 5], &[]);
        put(0, &one, 7);
        put(3, &two, 0x6b5c);
        page.0[HEAD + SLOT].store(CLAIMED, Ordering::Relaxed); // (being written)
        assert_eq!(
            told(7, DRIVER),
            [format!(
                "[dm] [RED] vk: crash in the driver's code while thread 0x7 compiled graphics pipeline {:016x} (shaders 0000000000000011 0000000000000022)\n",
                one.key
            )]
        );
        let l = told(0x6b5c, ELSEWHERE);
        assert!(l.len() == 1 && l[0].contains("outside") && l[0].ends_with("0005)\n"));
        assert_eq!(told(9, DRIVER).len(), 2, "a thread of the driver's own");
        assert!(told(9, DRIVER)[0].contains("crash on another thread, in the driver's"));
        let abort = told(9, UNKNOWN);
        assert_eq!(abort.len(), 2, "each gets a suspicion, so each is named");
        assert!(abort[0].contains("says nothing") && !abort[0].contains("outside"));
        assert!(told(9, ELSEWHERE).is_empty(), "a crash of something else");
    }

    #[test]
    fn a_hang_counts_even_when_the_player_stops_the_game() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let d = std::env::temp_dir().join(format!("pn-compile-hung-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let base = d.join("pc.bin").to_str().unwrap().to_owned();
        let start = || open(&base, 1, String::new(), |_| true);
        let what = Compile::of(PN_COMPILE_PIPELINE, &[1], &[]);
        start();
        for _ in 0..2 {
            assert!(!left_out(&what, false));
            let slot = claim(&what).unwrap();
            hung(thread());
            hung(thread()); // (once)
            pn_compile_ended(); // Stop
            start();
            new_process();
            let _ = slot;
        }
        assert!(
            left_out(&what, false),
            "the second start that hung in it was the last"
        );
        // one that comes back after all is no suspect
        let other = Compile::of(PN_COMPILE_PIPELINE, &[2], &[]);
        let slot = claim(&other).unwrap();
        hung(thread());
        clear(slot);
        made(&other);
        assert_eq!(LIST.lock().unwrap().own.list.len(), 1);
        PAGE.store(std::ptr::null_mut(), Ordering::Release);
        let _ = std::fs::remove_dir_all(&d);
    }
}
