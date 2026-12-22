// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The guard of every pipeline made from a game's shaders outside the preparing step (`vka_pso.c`: the frame path, the
//! asynchronous and compute threads, the prewarm, the optimizer, the prefetch), `prep_guard.rs`'s idea for them. A
//! crash in the driver's compiler ended the game at the same place at every start: Monster Hunter Rise on Arm's r49p1
//! driver. Whether one shader does that by itself or two compiles at once is not known; against the second there is
//! `compile_lock.rs`, and where it is in use the record below is made inside its lock, so one compile is in flight.
//! The record is around the driver's function alone (`compile_lock.rs` replaces the two entries that make pipelines),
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

use std::ffi::{CStr, c_char, c_int, c_void};
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};

use crate::compile_lock;
use crate::prep_guard::{bytes, open_rw, put, words};

/// What a slot holds. A linked pipeline and its optimized twin are told apart: the linked one stays when only the other
/// cannot be made.
pub const PN_COMPILE_PIPELINE: u32 = 0;
pub const PN_COMPILE_OPTIMIZED: u32 = 1;
pub const PN_COMPILE_PARTS: u32 = 2;
pub const PN_COMPILE_COMPUTE: u32 = 3;
const KINDS: [&str; 4] = [
    "graphics pipeline",
    "optimized graphics pipeline",
    "shader parts",
    "compute pipeline",
];
/// [`pn_compile_enter`]: compile without a record (the guard is off or every slot is taken).
pub const PN_COMPILE_OFF: c_int = -1;
/// [`pn_compile_enter`]: do not compile.
pub const PN_COMPILE_LEFT_OUT: c_int = -2;
/// [`pn_compile_enter`] with [`PN_COMPILE_NOWAIT`]: another compile holds the driver (`compile_lock.rs`), so queue the
/// pipeline; a cache-only try made all the same is answered as a miss.
pub const PN_COMPILE_BUSY: c_int = -3;
/// Added to the kind: the caller can queue the pipeline instead of waiting for another thread's compile.
pub const PN_COMPILE_NOWAIT: u32 = 0x100;
/// [`pn_compile_enter`]'s token: the compile is recorded around each driver call until [`pn_compile_leave`].
const NOTED: c_int = 0;

/// Compiles recorded at once; the engine has fewer threads that compile.
pub const PN_COMPILE_SLOTS: usize = 32;
/// Pipelines left out or suspected at most, the oldest out first.
pub const PN_COMPILE_LIST_MAX: usize = 64;
/// Hits at which a pipeline is left out: what a crash in the driver's code on its own thread gives at once.
pub const PN_COMPILE_HITS: u32 = 2;
/// A pipeline's stages at most.
const STAGES: usize = 5;

/// "PNPSOCG1". Raise the digit when a pass that edits modules at draw time changes what it makes: the lists of the
/// pipelines the driver refused before are then dropped, as with a new library.
const MAGIC: u64 = 0x3147_434f_5350_4e50;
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

    fn name(&self) -> String {
        let s: Vec<String> = self
            .shaders
            .iter()
            .filter(|s| **s != 0)
            .map(|s| format!("{s:016x}"))
            .collect();
        format!(
            "{} {:016x} (shaders {})",
            KINDS[self.kind as usize],
            self.key,
            s.join(" ")
        )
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
        let hits = if page[W_PLACE] == DRIVER && page[W_OVERLAP] == 0 {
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

/// Adds what [`judge`] found; a pipeline hit again becomes the newest.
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
    list.drain(..list.len().saturating_sub(PN_COMPILE_LIST_MAX));
}

/// A `.skip` file's entries: whole and undamaged ones only, none for another stamp.
pub fn read_list(b: &[u8], stamp: u64) -> Vec<Entry> {
    let w: Vec<u64> = words(b).take(2 + PN_COMPILE_LIST_MAX * SLOT).collect();
    if w.len() < 2 || w[0] != MAGIC || w[1] != stamp {
        return Vec::new();
    }
    let entries = w[2..].chunks_exact(SLOT).filter_map(Compile::unpack);
    entries
        .map(|(what, hits)| Entry {
            what,
            hits: hits.min(PN_COMPILE_HITS),
            told: false,
        })
        .collect()
}

pub fn list_bytes(list: &[Entry], stamp: u64) -> Vec<u8> {
    let mut w = vec![MAGIC, stamp];
    w.extend(list.iter().flat_map(|e| e.what.pack(e.hits)));
    bytes(&w)
}

/// The libraries of `/proc/self/maps`: each file's addresses (from its first mapping to its last) and its path.
fn modules(maps: &str) -> Vec<((u64, u64), &str)> {
    let mut all: Vec<((u64, u64), &str)> = Vec::new();
    for l in maps.lines() {
        // addresses, rights, offset, device, inode, then the path to the line's end, spaces and all
        let mut rest = l;
        let mut range = None;
        for field in 0..5 {
            let (f, r) = rest.trim_start().split_once(' ').unwrap_or_default();
            rest = r;
            if field == 0 {
                range = f.split_once('-');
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
        match all.iter_mut().find(|(_, p)| *p == path) {
            Some((r, _)) => *r = (r.0.min(lo), r.1.max(hi)),
            None => all.push(((lo, hi), path)),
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

/// Where the driver's code is: the library that holds its function `entry`, and the shader compilers that lie in
/// libraries of their own in the same driver folder (Qualcomm's `libllvm-qgl.so` beside `hw/vulkan.adreno.so`). The
/// folder is the `lib64` the driver is in, or the driver's own folder for one the player installed.
///
/// Not covered: a compiler whose name says neither `llvm` nor `compiler`, one in another partition's folder, and one
/// the driver loads only for the first compile, when that compile crashes ([`pn_compile_leave`] looks again after it).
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

#[repr(transparent)]
struct Page([AtomicU64; PN_COMPILE_WORDS]);

static PAGE: AtomicPtr<Page> = AtomicPtr::new(std::ptr::null_mut());
/// Kept open: the lock on it ends with the process.
static FILE: Mutex<Option<File>> = Mutex::new(None);
static STATE: AtomicU64 = AtomicU64::new(RUNNING);
/// The driver's code, first and end address of each library ([`driver_code`]); the function it is found by.
static DRIVER_CODE: [[AtomicU64; 2]; 4] = [const { [const { AtomicU64::new(0) }; 2] }; 4];
static DRIVER_ENTRY: AtomicU64 = AtomicU64::new(0);
/// Set until the first compile is done: the driver may have loaded its compiler for it.
static LOOK_AGAIN: AtomicBool = AtomicBool::new(false);
static LIST: Mutex<Live> = Mutex::new(Live {
    list: Vec::new(),
    path: String::new(),
    stamp: 0,
    driver: String::new(),
});
/// Whether the list has entries: a compile with none looks no further.
static LISTED: AtomicBool = AtomicBool::new(false);

struct Live {
    list: Vec<Entry>,
    path: String,
    stamp: u64,
    driver: String,
}

impl Live {
    fn save(&self) {
        LISTED.store(!self.list.is_empty(), Ordering::Release);
        // A rename replaces the file whole: a death between the two calls leaves the old one.
        let tmp = format!("{}.tmp", self.path);
        if let Err(e) = std::fs::write(&tmp, list_bytes(&self.list, self.stamp))
            .and_then(|()| std::fs::rename(&tmp, &self.path))
        {
            say(&format!(
                "[RED] vk: {} not written ({e}): a pipeline the driver crashes on is not remembered",
                self.path
            ));
        }
    }
}

/// (writeln, not eprintln: a log that takes no line must not end the process)
pub(crate) fn say(line: &str) {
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

    pub fn sync(p: &Page) {
        let w: Vec<u64> = p.0.iter().map(|x| x.load(Ordering::Relaxed)).collect();
        // (try_lock: a crash handler calls this too)
        if let Ok(f) = FILE.try_lock()
            && let Some(f) = f.as_ref()
        {
            put(f, &bytes(&w), 0);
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
    let base = text(base);
    // SAFETY: valid or null per contract.
    let Some(d) = (unsafe { driver.as_ref() }).filter(|_| on && !base.is_empty()) else {
        return;
    };
    // SAFETY: 16 bytes or null per contract.
    let uuid = if d.uuid.is_null() {
        [0; 16]
    } else {
        unsafe { *d.uuid.cast::<[u8; 16]>() }
    };
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
    let ids = [
        app_build(&maps, pn_compile_ended as *const () as u64),
        d.library,
        u64::from(d.vendor) << 32 | u64::from(d.device),
        u64::from(d.version),
    ];
    let stamp = hash(
        hash(ids.into_iter().fold(MAGIC, mix), &uuid),
        text(d.chain).as_bytes(),
    );
    DRIVER_ENTRY.store(d.entry as u64, Ordering::Relaxed);
    let code = driver_code(&maps, d.entry as u64);
    LOOK_AGAIN.store(code.len() == 1, Ordering::Relaxed);
    set_driver(&code);
    open(
        &base,
        stamp,
        format!("{}, driver version {:#x}", text(d.name), d.version),
        os::lock,
    );
}

/// Where the driver's code is, for the crash handler (empty: not known).
pub fn set_driver(code: &[(u64, u64)]) {
    for (i, to) in DRIVER_CODE.iter().enumerate() {
        let (lo, hi) = code.get(i).copied().unwrap_or_default();
        to[0].store(lo, Ordering::Relaxed);
        to[1].store(hi, Ordering::Relaxed);
    }
}

fn in_driver(at: u64) -> bool {
    let within = |r: &[AtomicU64; 2]| {
        r[0].load(Ordering::Relaxed) <= at && at < r[1].load(Ordering::Relaxed)
    };
    DRIVER_CODE.iter().any(within)
}

/// [`pn_compile_open`] with its stamp made and `lock` to take the file for this process.
pub fn open(base: &str, stamp: u64, driver: String, lock: fn(&File) -> bool) {
    PAGE.store(std::ptr::null_mut(), Ordering::Release);
    let Ok(mut live) = LIST.lock() else { return };
    let path = format!("{base}.skip");
    let list = read_list(&std::fs::read(&path).unwrap_or_default(), stamp);
    *live = Live {
        list,
        path,
        stamp,
        driver,
    };
    LISTED.store(!live.list.is_empty(), Ordering::Release);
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
    let found = judge(&words(&last).collect::<Vec<u64>>(), stamp);
    if !found.is_empty() {
        merge(&mut live.list, &found);
        live.save();
        let out = live
            .list
            .iter()
            .filter(|e| e.hits >= PN_COMPILE_HITS)
            .count();
        say(&format!(
            "[vk] compile guard: the last run ended while the driver compiled {}: {out} left out in all, {} suspected ({})",
            found
                .iter()
                .map(|(c, _)| c.name())
                .collect::<Vec<_>>()
                .join(", "),
            live.list.len() - out,
            live.path
        ));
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
}

/// This thread is about to compile the `n` shaders at `shaders` (each a pointer to the shader's library key, null for a
/// stage the pipeline lacks) with the pipeline state of `len` bytes at `state`. Returns the token for
/// [`pn_compile_leave`], [`PN_COMPILE_OFF`], or [`PN_COMPILE_LEFT_OUT`]: the caller goes on without the pipeline, as it
/// does without one the driver refused. The first refusal of each is one `[RED]` line. `kind` may carry
/// [`PN_COMPILE_NOWAIT`], which adds the answer [`PN_COMPILE_BUSY`].
///
/// # Safety
/// `shaders` must hold `n` pointers, each null or to a readable `uint64_t`, and `state` `len` readable bytes (either may
/// be null with a count of 0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_compile_enter(
    kind: u32,
    shaders: *const *const u64,
    n: u32,
    state: *const c_void,
    len: usize,
) -> c_int {
    let (nowait, kind) = (kind & PN_COMPILE_NOWAIT != 0, kind & !PN_COMPILE_NOWAIT);
    let listed = LISTED.load(Ordering::Acquire);
    let locked = compile_lock::active();
    if (page().is_none() && !listed && !locked) || kind as usize >= KINDS.len() {
        return PN_COMPILE_OFF;
    }
    let mut keys = [0u64; 16];
    let n = if shaders.is_null() {
        0
    } else {
        (n as usize).min(keys.len())
    };
    for (i, k) in keys.iter_mut().enumerate().take(n) {
        // SAFETY: `n` pointers, each null or readable, per contract.
        *k = unsafe { (*shaders.add(i)).as_ref() }.copied().unwrap_or(0);
    }
    // SAFETY: `len` readable bytes per contract.
    let state = if state.is_null() {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(state.cast::<u8>(), len) }
    };
    let what = Compile::of(kind, &keys[..n], state);
    if listed && left_out(&what) {
        return PN_COMPILE_LEFT_OUT;
    }
    if compile_lock::begin(what, nowait) {
        PN_COMPILE_BUSY
    } else {
        NOTED
    }
}

/// How a pipeline is made whole ahead of its draws (the prewarm). With pipeline libraries (`libraries`) that is the same
/// compile as the optimized twin a draw's linked pipeline gets later, so a crash in it leaves out the twin alone; a mesh
/// pipeline is never linked.
#[unsafe(no_mangle)]
pub extern "C" fn pn_compile_kind(prewarm: bool, libraries: bool, mesh: bool) -> u32 {
    if prewarm && libraries && !mesh {
        PN_COMPILE_OPTIMIZED
    } else {
        PN_COMPILE_PIPELINE
    }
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

/// Whether the compile that begins runs beside another, on a driver that must not have two (`compile_lock.rs`).
pub(crate) fn overlap(yes: bool) {
    if let Some(p) = page() {
        p.0[W_OVERLAP].store(u64::from(yes), Ordering::Release);
    }
}

/// `thread` hangs in the driver: its pipeline gets its hit now, since the run may end with the player's Stop. Its slot
/// then says nothing more, so a kill does not count the same hang again; when it comes back after all, the suspicion goes
/// ([`pn_compile_leave`]).
pub(crate) fn hung(thread: u32) {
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
        if let Ok(mut live) = LIST.lock() {
            merge(&mut live.list, &[(what, 1)]);
            live.save();
        }
    }
}

/// This thread's id.
pub fn thread() -> u32 {
    os::thread()
}

fn left_out(what: &Compile) -> bool {
    let Ok(mut live) = LIST.lock() else {
        return false;
    };
    let Live { list, driver, .. } = &mut *live;
    let Some(e) = list
        .iter_mut()
        .find(|e| e.what.key == what.key && e.hits >= PN_COMPILE_HITS)
    else {
        return false;
    };
    if !std::mem::replace(&mut e.told, true) {
        say(&format!(
            "[RED] vk: {} left out: earlier runs ended while the driver compiled it ({driver}); its draws or dispatches are skipped. To try again: Settings > Storage > \
             Game temporary files, or one run with DM_VK_PSO_PREP_GUARD=0",
            what.name()
        ));
    }
    true
}

/// The driver returned from the compile `token` stands for. `done`: it compiled (made or refused), so a suspect is one no
/// more; not after a cache-only try that missed, whose compile is still to come.
#[unsafe(no_mangle)]
pub extern "C" fn pn_compile_leave(token: c_int, done: bool) {
    if token != NOTED && token != PN_COMPILE_BUSY {
        return;
    }
    let what = compile_lock::end();
    if done && LOOK_AGAIN.swap(false, Ordering::Relaxed) {
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
        let code = driver_code(&maps, DRIVER_ENTRY.load(Ordering::Relaxed));
        if code.len() > 1 {
            set_driver(&code);
        }
    }
    if done
        && let Some(Compile { key, .. }) = what
        && LISTED.load(Ordering::Acquire)
        && let Ok(mut live) = LIST.lock()
        && let Some(at) = live.list.iter().position(|e| e.what.key == key)
    {
        live.list.remove(at);
        live.save();
    }
}

/// The crash handler's word (`crash.c`), before it prints anything: which thread, and whether the driver's code. Only
/// atomics and `gettid`. A second crash changes nothing.
#[unsafe(no_mangle)]
pub extern "C" fn pn_compile_crashed(sig: c_int, pc: u64, lr: u64) {
    const SIGABRT: c_int = 6;
    const SIGALRM: c_int = 14;
    // (the watchdogs' alarm is no crash: a compile that hangs is judged as a run that was ended)
    let Some(page) = page().filter(|_| sig != SIGALRM) else {
        return;
    };
    let place = if in_driver(pc) || in_driver(lr) {
        DRIVER
    } else if sig == SIGABRT || DRIVER_CODE[0][1].load(Ordering::Relaxed) == 0 {
        UNKNOWN // an abort's pc is libc's, whoever called it
    } else {
        ELSEWHERE
    };
    let who = (sig as u64) << 32 | u64::from(os::thread());
    if page.0[W_CRASH].load(Ordering::Acquire) != 0 {
        return;
    }
    page.0[W_PLACE].store(place, Ordering::Relaxed);
    let _ = page.0[W_CRASH].compare_exchange(0, who, Ordering::Release, Ordering::Relaxed);
    os::sync(page);
}

fn set_state(s: u64) {
    STATE.store(s, Ordering::Release);
    if let Some(p) = page() {
        p.0[W_STATE].store(s, Ordering::Release);
        os::sync(p);
    }
}

/// The run ends by itself or on the player's word (`pn_guard_stop`): what is in flight is no death.
#[unsafe(no_mangle)]
pub extern "C" fn pn_compile_ended() {
    set_state(ENDED);
}

/// The app went to the background or came back (`pn_guard_hold`).
pub(crate) fn hold(on: bool) {
    set_state(if on { HELD } else { RUNNING });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hang_counts_even_when_the_player_stops_the_game() {
        let d = std::env::temp_dir().join(format!("pn-compile-hung-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let base = d.join("pc.bin").to_str().unwrap().to_owned();
        let start = || open(&base, 1, String::new(), |_| true);
        let what = Compile::of(PN_COMPILE_PIPELINE, &[1], &[]);
        start();
        for _ in 0..2 {
            assert!(!left_out(&what));
            let slot = claim(&what).unwrap();
            hung(thread());
            hung(thread()); // (once)
            pn_compile_ended(); // Stop
            start();
            hold(false); // a new process
            let _ = slot;
        }
        assert!(
            left_out(&what),
            "the second start that hung in it was the last"
        );
        // one that comes back after all is no suspect
        let other = Compile::of(PN_COMPILE_PIPELINE, &[2], &[]);
        compile_lock::begin(other, false);
        let slot = claim(&other).unwrap();
        hung(thread());
        clear(slot);
        pn_compile_leave(NOTED, true);
        assert_eq!(LIST.lock().unwrap().list.len(), 1);
        PAGE.store(std::ptr::null_mut(), Ordering::Release);
        let _ = std::fs::remove_dir_all(&d);
    }
}
