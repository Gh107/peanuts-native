// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The driver's pipeline cache and its file.
//!
//! `DM_VK_PCACHE` (restart): unset = `$DM_TEMP/vk_pipelines[-<driver>]-fp0.bin`, a path = that file, 0 = a cold run
//! (nothing read or saved). `DM_VK_GUEST_FPCR=1` keeps no file. Files of an earlier generation (compiled with the game's
//! FPCR) and their stamps are removed.
//!
//! The file is kept for one shader library at a time: its stamp `<file>.lib` ([`rt_pso::stamp`], written with each save)
//! names the library it was saved with and lists the shaders whose pipelines it holds with their entry hashes. A file of
//! another library is read when its shaders are mostly byte for byte the same in this one (a restamped library, a delta
//! update): the stale shaders it holds may be at most `DM_VK_PCACHE_KEEP` percent (restart; 50, 0 = never) of the live
//! ones, counted over every update the file was carried across. Otherwise, or with no stamp, the run starts empty and its
//! first save replaces the file: a driver that uploads every shader of a cache when it is opened (Mesa's
//! vk_pipeline_cache_load) would pay for all the shaders of every library ever played (peanuts-docs/reference/memory.md
//! "Pipeline cache of earlier shader libraries").
//!
//! It is saved with the prewarm list and the shader parts' caches ([`super::programs`]), on a thread of its own; one save
//! at a time. That thread writes it in pieces with rests between them ([`write_paced`]), and after a write that took long
//! the next one waits longer.

use super::compile;
use super::driver::{log, red};
use super::programs;
use super::shaders;
use rt_pso::cache_files::{
    cache_file_bytes, holds, pn_pso_cache_matches, write_paced, write_whole,
};
use rt_pso::module::host::Few;
use rt_pso::played::pn_played_content;
use rt_pso::prewarm::{pn_prewarm_due, pn_prewarm_save};
use rt_pso::pso_cache::should_save_blob;
use rt_pso::stamp::{self, Decision, Stamp};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};

/// A cache over this many bytes with fewer than [`FEW`] new pipelines waits longer for its save: a save copies and
/// writes all of it (Hogwarts Legacy's is 72 MB: 4.5 s, the game stopped for 2.8 s on a phone short of memory).
const BIG: usize = 32 << 20;
const FEW: u64 = 32;
/// From one save to the next at least this many times what the last paced write took, so that slow storage is not written to
/// all the time, and at most [`LONGEST_GAP`] seconds.
const GAP: u32 = 4;
const LONGEST_GAP: u64 = 600;
/// Seconds from one save to the next while memory is tight: see [`paced_wait`].
const PRESSURE_GAP: u64 = 60;
const INCOMPLETE: c_int = 5;
const OUT_OF_HOST_MEMORY: c_int = -1;
const UNKNOWN: c_int = -13;

/// The device, the switches and the replay's own part of a save.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbCacheHost {
    /// `VkDevice`, `vkCreatePipelineCache`, `vkGetPipelineCacheData`, `vkMergePipelineCaches`, `vkDestroyPipelineCache`
    pub device: *mut c_void,
    pub create: *mut c_void,
    pub data: *mut c_void,
    pub merge: *mut c_void,
    pub destroy: *mut c_void,
    /// Whose caches this driver reads.
    pub vendor: u32,
    pub device_id: u32,
    pub uuid: [u8; 16],
    /// `DM_VK_PCACHE`, the folder of the default file, the custom driver's name (null: the system's) and the file's
    /// generation (`VKA_PCACHE_GEN`); null or empty when unset.
    pub file: *const c_char,
    pub folder: *const c_char,
    pub driver: *const c_char,
    pub generation: *const c_char,
    /// `DM_VK_PCACHE=0`, `DM_VK_GUEST_FPCR=1`
    pub off: bool,
    pub guest_fp: bool,
    /// `DM_VK_PCACHE_KEEP`
    pub keep: i32,
    /// Pipelines made so far.
    pub made: *const u64,
    /// The shader library played, opened first if it is not yet (`vka_shader_lib_id`).
    pub library: Option<unsafe extern "C" fn() -> u64>,
    /// The records the prewarm list keeps at most (`DM_VK_PREWARM_KEEP`, live).
    pub list_keep: Option<unsafe extern "C" fn() -> u32>,
    pub now: Option<unsafe extern "C" fn() -> u64>,
    /// The saving thread, before its first save.
    pub thread: Option<unsafe extern "C" fn(name: *const c_char)>,
}

#[repr(C)]
struct CacheInfo {
    s_type: u32,
    next: *const c_void,
    flags: u32,
    size: usize,
    data: *const c_void,
}

type Create = unsafe extern "C" fn(*mut c_void, *const CacheInfo, *const c_void, *mut u64) -> c_int;
type Data = unsafe extern "C" fn(*mut c_void, u64, *mut usize, *mut c_void) -> c_int;
type Merge = unsafe extern "C" fn(*mut c_void, u64, u32, *const u64) -> c_int;
type Destroy = unsafe extern "C" fn(*mut c_void, u64, *const c_void);

/// What the saving thread is to do next.
#[derive(Default)]
struct Wanted {
    save: bool,
    work: Option<fn()>,
    busy: bool,
    done: u64,
}

struct Cache {
    host: PnVkbCacheHost,
    /// "": no file.
    path: String,
    c_path: CString,
    handle: AtomicU64,
    /// The library the file is stamped with, 0: none, no stamp is written.
    library: AtomicU64,
    /// The file's size at its last read or save.
    bytes: AtomicUsize,
    /// What the saves know; held while one runs.
    saves: Mutex<Saves>,
    /// External synchronization for the main `VkPipelineCache`: shared during `vkCreate*Pipelines`,
    /// exclusive during `vkMergePipelineCaches`. Lock order: `saves` -> `main_sync` -> `compile::TURN`.
    main_sync: RwLock<()>,
    /// Threads that wait for the save that runs: it does not rest.
    hurry: AtomicU32,
    /// Seconds the next save keeps from the last one's start: the longest while the saving thread is at one, so that what
    /// is asked for meanwhile does not write the whole cache again right after it.
    gap: AtomicU64,
    /// A slow pipeline waits for its save: one refused for now is made as soon as it may be, by whoever asks next.
    slow: AtomicBool,
    /// The saves are [`PRESSURE_GAP`] apart for now (only for the log).
    under_pressure: AtomicBool,
    saved_made: AtomicU64,
    saved_at: AtomicU64,
    spent: AtomicU64,
    wanted: Mutex<Wanted>,
    wake: Condvar,
    threaded: AtomicBool,
}

#[derive(Default)]
struct Saves {
    /// The shaders the file was read with that this library has the same, and the stale estimate.
    kept: Stamp,
    /// The last cache written, or left because the file has it: its hash (0: none) and length.
    hash: u64,
    len: usize,
    /// How long the paced write of the save that runs took.
    took: Duration,
    /// The cache started from the file, and nothing was written since: a save looks whether there is anything new.
    as_read: bool,
}

/// A cache that holds the same as its file is as large, but for the padding between its entries: a driver may give them in
/// another order (Turnip does, up to some 60 bytes over 500 entries).
const PADDING: usize = 1024;

/// What a save came to.
struct Saved {
    bytes: usize,
    rested: Duration,
    /// The file held them already and was not written.
    same: bool,
}

// SAFETY: the host's handles and functions are for any thread, the stamp's entries are owned.
unsafe impl Send for Cache {}
// SAFETY: as above.
unsafe impl Sync for Cache {}

static CACHE: OnceLock<Cache> = OnceLock::new();

/// A string of the host, "" for null.
unsafe fn text(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        // SAFETY: NUL-terminated per contract.
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `vka_pcache_name`
fn name(folder: &str, driver: Option<&str>, generation: &str) -> String {
    let dash = if driver.is_some() { "-" } else { "" };
    let driver = driver.unwrap_or_default();
    format!("{folder}/vk_pipelines{dash}{driver}{generation}.bin")
}

impl Cache {
    /// The file's name; what an earlier generation left is removed.
    fn new(host: PnVkbCacheHost) -> Self {
        // SAFETY: the host's strings.
        let (file, folder, generation) =
            unsafe { (text(host.file), text(host.folder), text(host.generation)) };
        let path = if host.off || host.guest_fp {
            String::new()
        } else if !file.is_empty() {
            file
        } else if !folder.is_empty() {
            // a custom driver keeps its own file, so switching drivers leaves the system driver's cache alone
            // SAFETY: as above.
            let driver = (!host.driver.is_null()).then(|| unsafe { text(host.driver) });
            let old = name(&folder, driver.as_deref(), "");
            if std::fs::remove_file(&old).is_ok() {
                log(&format!(
                    "pipeline cache {old} of the generation before {generation} (compiled with the game's FPCR) removed"
                ));
            }
            _ = std::fs::remove_file(format!("{old}.lib"));
            name(&folder, driver.as_deref(), &generation)
        } else {
            String::new()
        };
        Self {
            c_path: CString::new(path.as_str()).unwrap_or_default(),
            host,
            path,
            handle: AtomicU64::new(0),
            library: AtomicU64::new(0),
            bytes: AtomicUsize::new(0),
            saves: Mutex::default(),
            main_sync: RwLock::new(()),
            hurry: AtomicU32::new(0),
            gap: AtomicU64::new(0),
            slow: AtomicBool::new(false),
            under_pressure: AtomicBool::new(false),
            saved_made: AtomicU64::new(0),
            saved_at: AtomicU64::new(0),
            spent: AtomicU64::new(0),
            wanted: Mutex::default(),
            wake: Condvar::new(),
            threaded: AtomicBool::new(false),
        }
    }

    fn now(&self) -> u64 {
        // SAFETY: the host's function.
        self.host.now.map_or(0, |f| unsafe { f() })
    }

    fn made(&self) -> u64 {
        if self.host.made.is_null() {
            return 0;
        }
        // SAFETY: a counter of the host's, only ever changed atomically.
        unsafe { AtomicU64::from_ptr(self.host.made.cast_mut()) }.load(Relaxed)
    }

    /// Whether `data` is a cache this driver reads.
    fn is_ours(&self, data: &[u8]) -> bool {
        let h = &self.host;
        // SAFETY: over 32 bytes, and a UUID's 16.
        data.len() > 32
            && unsafe {
                pn_pso_cache_matches(
                    data.as_ptr(),
                    data.len(),
                    h.vendor,
                    h.device_id,
                    h.uuid.as_ptr(),
                )
            }
    }

    /// The file, if it is this device's.
    fn file(&self) -> Vec<u8> {
        if self.path.is_empty() {
            return Vec::new();
        }
        let data = std::fs::read(&self.path).unwrap_or_default();
        if data.len() <= 32 {
            return Vec::new();
        }
        if !self.is_ours(&data) {
            let path = &self.path;
            log(&format!(
                "pipeline cache {path} is another driver's or invalid: started empty"
            ));
            return Vec::new();
        }
        data
    }

    /// Whether a file of `n` bytes is read, by its stamp; what it lists that is still the same goes to `kept`.
    fn carried(&self, n: usize, library: u64, kept: &mut Stamp) -> bool {
        let (path, keep) = (&self.path, self.host.keep);
        let t0 = self.now();
        let old = stamp::load(Path::new(&format!("{path}.lib")));
        let (d, live, changed) = stamp::decide(&old, library, keep, pn_played_content, kept);
        let dead = kept.dead;
        let ms = (self.now() - t0) as f64 / 1e6;
        let other = format!("pipeline cache {path} ({n} bytes) is of another shader library");
        match d {
            Decision::Same => {}
            Decision::Carried => log(&format!(
                "{other}: kept, {live} of the {} shaders it lists are byte for byte the same in this one ({changed} changed or dropped: their pipelines are made again), {dead} stale shaders in the file in all, at most {keep}% of the kept ones allowed (DM_VK_PCACHE_KEEP; {ms:.0} ms)",
                old.entries.len()
            )),
            Decision::Unverified => log(&format!(
                "{other}: kept, its stamp (an older host's) names one library but lists no shaders; they are counted from this run on"
            )),
            Decision::Stale => log(&format!(
                "{other}: started empty, {live} of the {} shaders it lists are the same in this one, {} stale (changed or dropped by this and earlier updates), over DM_VK_PCACHE_KEEP={keep}% of them; the next save replaces it ({ms:.0} ms)",
                old.entries.len(),
                old.dead.saturating_add(changed as u64)
            )),
            Decision::Off => log(&format!(
                "{other}: started empty (DM_VK_PCACHE_KEEP=0; the next save replaces it)"
            )),
            Decision::NoStamp => log(&format!(
                "pipeline cache {path} ({n} bytes) is not stamped with its shader library: started empty (it may hold every library's shaders, which would all be loaded; the next save replaces it)"
            )),
        }
        if !d.reads() {
            *kept = Stamp::default();
        }
        d.reads()
    }

    fn create(&self, data: &[u8]) -> Result<u64, c_int> {
        let info = CacheInfo {
            s_type: 17,
            next: null(),
            flags: 0,
            size: data.len(),
            data: if data.is_empty() {
                null()
            } else {
                data.as_ptr().cast()
            },
        };
        let mut handle = 0;
        // SAFETY: the device's function, data that lives through the call.
        let r = unsafe {
            std::mem::transmute::<*mut c_void, Create>(self.host.create)(
                self.host.device,
                &info,
                null(),
                &mut handle,
            )
        };
        if r == 0 { Ok(handle) } else { Err(r) }
    }

    /// Makes the driver's cache, from the file where that is worth it: the bytes it was read from.
    fn read(&self) -> usize {
        let (mut data, mut saves) = (self.file(), lock(&self.saves));
        if !self.path.is_empty() {
            // SAFETY: the host's function.
            let library = self.host.library.map_or(0, |f| unsafe { f() });
            self.library.store(library, Relaxed);
            if !data.is_empty() && library != 0 {
                saves.as_read = self.carried(data.len(), library, &mut saves.kept);
                if !saves.as_read {
                    data.clear();
                }
            }
        }
        let mut made = self.create(&data);
        if made.is_err() && !data.is_empty() {
            data.clear();
            made = self.create(&data);
            saves.kept = Stamp::default(); // it started empty after all
            saves.as_read = false;
        }
        let (n, h) = (data.len(), &self.host);
        match made {
            Ok(handle) => {
                self.bytes.store(n, Relaxed);
                self.handle.store(handle, Relaxed);
                compile::watch(if saves.as_read { handle } else { 0 });
                let path = match () {
                    () if !self.path.is_empty() => &self.path,
                    () if h.off => "(none: DM_VK_PCACHE=0)",
                    () if h.guest_fp => "(none: DM_VK_GUEST_FPCR=1)",
                    () => "(not kept: no DM_TEMP or HOME)",
                };
                let kept = &saves.kept;
                log(&format!(
                    "pipeline cache {path}: {n} bytes read (its stamp lists {} shaders, {} stale)",
                    kept.entries.len(),
                    kept.dead
                ));
            }
            Err(r) => red(&format!(
                "vkCreatePipelineCache {r}: pipelines are built without a cache"
            )),
        }
        n
    }

    /// The bytes of a cache, or the driver's answer.
    fn size(&self, handle: u64) -> Result<usize, c_int> {
        // SAFETY: the device's function, which writes a size only.
        let get = unsafe { std::mem::transmute::<*mut c_void, Data>(self.host.data) };
        let mut n = 0;
        // SAFETY: as above.
        match unsafe { get(self.host.device, handle, &mut n, null_mut()) } {
            0 => Ok(n),
            r => Err(r),
        }
    }

    /// The driver's cache `handle` as it is now, `Err` when it kept growing or has `most` bytes. (Internally synchronized:
    /// no lock is held.)
    fn data(&self, handle: u64, most: usize) -> Result<Vec<u8>, Unread> {
        // SAFETY: the device's function.
        let get = unsafe { std::mem::transmute::<*mut c_void, Data>(self.host.data) };
        let device = self.host.device;
        let (mut r, mut last) = (INCOMPLETE, 0);
        for _ in 0..3 {
            let mut n = match self.size(handle) {
                Ok(n) if n != 0 => n,
                _ => return Err(Unread(UNKNOWN, last)),
            };
            if n >= most {
                return Err(Unread(OUT_OF_HOST_MEMORY, n));
            }
            n += n / 4; // room for what concurrent compiles add
            let mut data = Vec::<u8>::new();
            if data.try_reserve_exact(n).is_err() {
                return Err(Unread(OUT_OF_HOST_MEMORY, n));
            }
            // SAFETY: room for `n` bytes, of which the driver says how many it wrote.
            unsafe {
                r = get(device, handle, &mut n, data.as_mut_ptr().cast());
                if r == 0 {
                    data.set_len(n);
                }
            }
            if r == 0 && n < most {
                return Ok(data);
            }
            last = n;
            if r != INCOMPLETE {
                break;
            }
        }
        Err(Unread(r, last))
    }

    /// The right to save; a save that has it now hurries.
    fn alone(&self) -> MutexGuard<'_, Saves> {
        self.hurry.fetch_add(1, Relaxed);
        let saves = lock(&self.saves);
        self.hurry.fetch_sub(1, Relaxed);
        saves
    }

    /// The cache and its stamp to their files: the bytes written, and how long it rested (`paced`: see [`write_paced`]).
    fn write(&self, saves: &mut Saves, made: u64, paced: bool) -> Option<Saved> {
        static UNSAVED: Few = Few::new();
        static UNWRITTEN: Few = Few::new();
        let path = &self.path;
        let data = match self.data(self.handle.load(Relaxed), usize::MAX) {
            Ok(data) => data,
            Err(Unread(r, _)) => {
                if UNSAVED.within(4) {
                    red(&format!(
                        "pipeline cache not saved: vkGetPipelineCacheData {r} after 3 tries (pipelines being added meanwhile); the next save tries again"
                    ));
                }
                return None;
            }
        };
        let (save, hash) = should_save_blob(saves.hash, saves.len, &data);
        // A start whose pipelines were all in the file leaves it as it is: the driver found each of them in its cache, or
        // gives the file's very bytes. Compared here and not at the start, which would wait for it; one that has grown is
        // not even read. A file that was removed or changed meanwhile is written. Its stamp may still name an older library
        let all_there = || {
            let read = self.bytes.load(Relaxed);
            let as_large = data.len().abs_diff(read) <= PADDING;
            let as_read = || std::fs::metadata(path).is_ok_and(|m| m.len() == read as u64);
            compile::nothing_new() && as_large && as_read() || holds(path, &data)
        };
        if saves.as_read && save && all_there() {
            self.saved_made.store(made, Relaxed);
            (saves.hash, saves.len) = (hash, data.len());
            self.write_stamp(&saves.kept);
            return Some(Saved {
                bytes: data.len(),
                rested: Duration::ZERO,
                same: true,
            });
        }
        if !save {
            self.saved_made.store(made, Relaxed);
            return None;
        }
        saves.as_read = false;
        let t = Instant::now();
        let (written, rested) = match paced {
            true => write_paced(path, &data, &self.hurry),
            false => (write_whole(path, &data), Duration::ZERO),
        };
        if paced {
            saves.took = t.elapsed();
        }
        if !written {
            if UNWRITTEN.within(2) {
                red(&format!("pipeline cache not written to {path}"));
            }
            return None;
        }
        self.saved_made.store(made, Relaxed);
        self.bytes.store(data.len(), Relaxed);
        (saves.hash, saves.len) = (hash, data.len());
        self.write_stamp(&saves.kept);
        Some(Saved {
            bytes: data.len(),
            rested,
            same: false,
        })
    }

    /// The file's stamp, after it: the shaders it was read with that this library keeps, and those this run made. Written
    /// whole or not at all; one that cannot be written is removed, and the next run starts empty.
    fn write_stamp(&self, kept: &Stamp) {
        let stamp = format!("{}.lib", self.path);
        if !self
            .stamp(kept)
            .is_some_and(|text| holds(&stamp, &text) || write_whole(&stamp, &text))
        {
            _ = std::fs::remove_file(stamp);
        }
    }

    fn stamp(&self, kept: &Stamp) -> Option<Vec<u8>> {
        let library = self.library.load(Relaxed);
        if library == 0 {
            return None;
        }
        stamp::format(library, kept, &shaders::made())
    }

    /// `now`: on the thread that asks, which waits for it; else on the saving thread.
    fn save(&self, all: bool, now: bool) {
        let mut saves = if now { self.alone() } else { lock(&self.saves) };
        saves.took = Duration::ZERO;
        // before the count is read: a slow pipeline from here on asks for the next save
        self.slow.swap(false, Acquire);
        let (t, made) = (self.now(), self.made());
        let open = self.handle.load(Relaxed) != 0 && !self.path.is_empty();
        let written = if open && made != self.saved_made.load(Relaxed) {
            self.write(&mut saves, made, !now)
        } else {
            None
        };
        // SAFETY: the host's function.
        let keep = self.host.list_keep.map_or(16384, |f| unsafe { f() });
        let keys = pn_prewarm_save(keep, self.library.load(Relaxed));
        programs::save(all);
        let rested = written.as_ref().map_or(0, |s| s.rested.as_nanos() as u64);
        let spent = (self.now() - t).saturating_sub(rested);
        self.spent.fetch_add(spent, Relaxed);
        if written.is_some() || keys > 0 {
            log(&format!(
                "pipeline cache: {} bytes{} {} ({made} pipelines made this run), prewarm list {keys} keys, {:.0} ms and {:.0} ms of rests (on the saver thread)",
                written.as_ref().map_or(0, |s| s.bytes),
                if written.is_some_and(|s| s.same) {
                    ", nothing new for"
                } else {
                    " written to"
                },
                if self.path.is_empty() {
                    "(none)"
                } else {
                    &self.path
                },
                spent as f64 / 1e6,
                rested as f64 / 1e6
            ));
        }
        if !now {
            let gap = (saves.took * GAP).as_secs().min(LONGEST_GAP);
            self.gap.store(gap, Release);
        }
    }

    /// Synchronous checkpoint of the pipeline cache + stamp (and active parts cache when `save_parts` is set).
    fn checkpoint_now(&self, save_parts: bool) -> bool {
        let mut saves = self.alone();
        saves.took = Duration::ZERO;
        let t = self.now();
        let made = self.made();
        let open = self.handle.load(Relaxed) != 0 && !self.path.is_empty();
        let written = if open && made != self.saved_made.load(Relaxed) {
            self.write(&mut saves, made, false)
        } else {
            None
        };
        if open {
            self.saved_at.store(t, Relaxed);
        }
        drop(saves);
        if save_parts {
            programs::save(true);
        }
        if let Some(s) = written {
            log(&format!(
                "pipeline cache checkpoint: {} bytes{} {} ({made} pipelines made, {:.0} ms)",
                s.bytes,
                if s.same {
                    ", nothing new for"
                } else {
                    " written to"
                },
                self.path,
                (self.now() - t) as f64 / 1e6
            ));
            return true;
        }
        false
    }

    /// See [`pn_vkb_cache_save`].
    fn ask(&self, how: i32, every: i32, every_big: i32) {
        if self.handle.load(Relaxed) == 0 {
            return;
        }
        let t = self.now();
        if how == 0 {
            programs::reclaim(t);
        }
        if how != 1 {
            let trim = rt_gpu_hal::pn_hal_live_cache_trim();
            if self.under_pressure.swap(trim >= 1, Relaxed) != (trim >= 1) {
                log(&match trim {
                    0 => "pipeline cache: memory is no longer tight, saves as usual".to_string(),
                    _ => format!(
                        "pipeline cache: memory is tight (trim={trim}), saves at least {PRESSURE_GAP} s apart"
                    ),
                });
            }
            let (made, saved) = (self.made(), self.saved_made.load(Relaxed));
            if made == saved && !programs::due() && !pn_prewarm_due() {
                return;
            }
            if how == 2 {
                self.slow.store(true, Release);
            }
            let slow = self.slow.load(Relaxed);
            let mut wait = match how {
                2 => 3,
                _ if slow => every.clamp(1, 3), // (sooner, never later)
                _ => every.max(1),
            };
            if !slow && made != saved && made - saved < FEW && self.bytes.load(Relaxed) > BIG {
                wait = wait.max(every_big);
            }
            let wait = paced_wait(wait as u64, self.gap.load(Acquire), trim);
            if t - self.saved_at.load(Relaxed) < wait * 1_000_000_000 {
                return;
            }
            self.saved_at.store(t, Relaxed);
            if self.threaded.load(Relaxed) {
                lock(&self.wanted).save = true;
                self.wake.notify_one();
                return;
            }
        }
        self.saved_at.store(t, Relaxed);
        self.save(how == 1, true);
    }

    fn saver(&self) {
        if let Some(f) = self.host.thread {
            // SAFETY: the host's function.
            unsafe { f(c"vk-pcache".as_ptr()) };
        }
        loop {
            let idle = |w: &mut Wanted| !w.save && w.work.is_none();
            let mut guard = self
                .wake
                .wait_while(lock(&self.wanted), idle)
                .unwrap_or_else(PoisonError::into_inner);
            let Wanted { save, work, .. } = Wanted {
                save: std::mem::take(&mut guard.save),
                work: guard.work.take(),
                ..Default::default()
            };
            guard.busy = true;
            drop(guard);
            if save {
                self.gap.store(LONGEST_GAP, Release);
            }
            let done = catch_unwind(AssertUnwindSafe(|| {
                if let Some(work) = work {
                    work();
                }
                if save {
                    self.save(false, false);
                }
            }));
            if done.is_err() {
                self.gap.store(0, Release);
            }
            let mut guard = lock(&self.wanted);
            guard.busy = false;
            guard.done = guard.done.wrapping_add(1);
            self.wake.notify_all();
        }
    }
}

/// Seconds between two saves in play: what was asked for, no less than the gap after a long write, and [`PRESSURE_GAP`]
/// while memory is tight. Never "not at all": on a phone with 8 GB it can stay tight for as long as a game runs, and a
/// crash, a lost GPU or Android's low-memory killer then costs every pipeline made since.
fn paced_wait(asked: u64, gap: u64, trim: u8) -> u64 {
    let wait = asked.max(gap);
    if trim >= 1 {
        wait.max(PRESSURE_GAP)
    } else {
        wait
    }
}

/// The driver's cache, 0: pipelines are built without.
pub(crate) fn handle() -> u64 {
    CACHE.get().map_or(0, |c| c.handle.load(Relaxed))
}

/// Why a cache's bytes were not read: the driver's answer, and as many bytes it had. (At the limit: that is why.)
pub(super) struct Unread(pub c_int, pub usize);

/// One of the driver's pipeline caches, gone with the last who uses it.
pub(super) struct Owned(u64);

impl Owned {
    /// Made from the bytes of a file ([`is_ours`]), or empty.
    pub fn new(data: &[u8]) -> Option<Self> {
        CACHE.get()?.create(data).ok().map(Self)
    }

    /// A handle no driver knows.
    #[cfg(test)]
    pub fn of_none() -> Self {
        Self(1)
    }

    pub fn handle(&self) -> u64 {
        self.0
    }

    pub fn size(&self) -> Result<usize, c_int> {
        CACHE.get().map_or(Err(UNKNOWN), |c| c.size(self.0))
    }

    pub fn data(&self, most: usize) -> Result<Vec<u8>, Unread> {
        let c = CACHE.get().ok_or(Unread(UNKNOWN, 0))?;
        c.data(self.0, most)
    }

    /// Adds all that `from` holds.
    pub fn merge(&self, from: &Self) -> bool {
        CACHE.get().is_some_and(|c| {
            // SAFETY: the device's function, two live caches of which nothing else uses this one.
            unsafe {
                let f = std::mem::transmute::<*mut c_void, Merge>(c.host.merge);
                f(c.host.device, self.0, 1, &from.0) == 0
            }
        })
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        if let Some(c) = CACHE.get() {
            // SAFETY: the device's function, a cache nothing uses any more.
            unsafe {
                std::mem::transmute::<*mut c_void, Destroy>(c.host.destroy)(
                    c.host.device,
                    self.0,
                    null(),
                );
            }
        }
    }
}

/// Whether `data` is a cache this driver reads.
pub(super) fn is_ours(data: &[u8]) -> bool {
    CACHE.get().is_some_and(|c| c.is_ours(data))
}

/// The bytes of a cache file of this driver under `most` bytes, 0: it is none.
pub(super) fn file_bytes(path: &str, most: usize) -> usize {
    CACHE.get().map_or(0, |c| {
        let h = &c.host;
        cache_file_bytes(path, most, h.vendor, h.device_id, &h.uuid)
    })
}

/// The driver build's `pipelineCacheUUID`.
pub(super) fn uuid() -> [u8; 16] {
    CACHE.get().map_or([0; 16], |c| c.host.uuid)
}

/// The file, "" when the cache is not kept.
pub(super) fn path() -> &'static str {
    CACHE.get().map_or("", |c| &c.path)
}

/// Runs `work`, which asks for no save, while no save does.
pub(super) fn alone(work: impl FnOnce()) {
    let _saves = CACHE.get().map(Cache::alone);
    work();
}

/// Has the saving thread run `work`, one at a time; nothing while there is no such thread.
pub(super) fn soon(work: fn()) {
    if let Some(c) = CACHE.get().filter(|c| c.threaded.load(Relaxed)) {
        lock(&c.wanted).work = Some(work);
        c.wake.notify_one();
    }
}

/// A slow pipeline was made: saved three seconds after the last save, or when the gap after a long write is over.
pub(super) fn slow_one() {
    if let Some(c) = CACHE.get() {
        _ = catch_unwind(AssertUnwindSafe(|| c.ask(2, 0, 0)));
    }
}

/// Synchronously persists the pipeline cache + stamp (and active parts cache when `save_parts` is set), then purges allocator heap.
pub(super) fn checkpoint(save_parts: bool) -> bool {
    let Some(c) = CACHE.get() else { return false };
    let saved = catch_unwind(AssertUnwindSafe(|| c.checkpoint_now(save_parts))).unwrap_or(false);
    super::parts_cache::purge();
    saved
}

/// Acquires a shared guard for the main `VkPipelineCache` when `cache` matches it (and is non-zero),
/// preventing concurrent `vkMergePipelineCaches` on `main` during `vkCreate*Pipelines`.
pub(crate) fn read_main_if(cache: u64) -> Option<RwLockReadGuard<'static, ()>> {
    if cache == 0 {
        return None;
    }
    let c = CACHE.get()?;
    if cache != c.handle.load(Relaxed) {
        return None;
    }
    Some(c.main_sync.read().unwrap_or_else(PoisonError::into_inner))
}

/// Merges a worker-local scratch pipeline cache into the main cache, serialized against saves,
/// other merges, and concurrent `vkCreate*Pipelines` targeting `main`.
pub(super) fn merge_into_main(from: &Owned) -> bool {
    let Some(c) = CACHE.get() else { return false };
    let _saves = lock(&c.saves);
    let _main = c.main_sync.write().unwrap_or_else(PoisonError::into_inner);
    let main = c.handle.load(Relaxed);
    if main == 0 {
        return false;
    }
    // SAFETY: serialized against saves/merges via `c.saves` and against creates on `main` via `c.main_sync`.
    unsafe {
        let f = std::mem::transmute::<*mut c_void, Merge>(c.host.merge);
        f(c.host.device, main, 1, &from.0) == 0
    }
}

/// Names the cache's file, once; the files of an earlier generation are removed. "": the cache is not kept.
///
/// # Safety
/// `host` is readable, its strings null or terminated, its functions callable from any thread, `made` null or a counter
/// that is only changed atomically.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_cache_open(host: *const PnVkbCacheHost) -> *const c_char {
    _ = catch_unwind(|| {
        // SAFETY: per contract.
        CACHE.get_or_init(|| Cache::new(unsafe { *host }));
    });
    pn_vkb_cache_path()
}

/// Makes the driver's cache from the file, or empty. 0: there is none, pipelines are built without. `bytes`: what was read.
///
/// # Safety
/// After [`pn_vkb_cache_open`], once; `bytes` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_cache_read(bytes: *mut usize) -> u64 {
    let read = CACHE.get().map(|c| {
        let n = catch_unwind(AssertUnwindSafe(|| c.read())).unwrap_or(0);
        (n, c.handle.load(Relaxed))
    });
    let (n, handle) = read.unwrap_or_default();
    // SAFETY: per contract.
    unsafe { *bytes = n };
    handle
}

/// Starts the thread that saves; without it a save is made where it is asked for.
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_cache_start() {
    let Some(c) = CACHE.get() else { return };
    let thread = std::thread::Builder::new().name("vk-pcache".into());
    c.threaded
        .store(thread.spawn(|| c.saver()).is_ok(), Relaxed);
}

/// Saves the cache and the lists beside it when something is new: `how` 0 every `every` seconds (a large cache with few
/// new pipelines every `every_big`), 2 three seconds after the last save (a slow pipeline was made; refused for now, it is
/// made by the next call that may), 1 now, on this thread. After a long write 0 and 2 wait four times as long as it took.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_cache_save(how: i32, every: i32, every_big: i32) {
    if let Some(c) = CACHE.get() {
        _ = catch_unwind(AssertUnwindSafe(|| c.ask(how, every, every_big)));
    }
}

/// The file, "" when the cache is not kept.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_cache_path() -> *const c_char {
    CACHE.get().map_or(c"".as_ptr(), |c| c.c_path.as_ptr())
}

/// The shader library the file is stamped with, 0: none.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_cache_library() -> u64 {
    CACHE.get().map_or(0, |c| c.library.load(Relaxed))
}

/// Whose pipeline cache this is: the device and the driver build's `pipelineCacheUUID`, and the file's generation.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_cache_identity() -> u64 {
    CACHE.get().map_or(0, |c| {
        let h = &c.host;
        let mut all = h.uuid.to_vec();
        all.extend(h.vendor.to_le_bytes());
        all.extend(h.device_id.to_le_bytes());
        if !h.generation.is_null() {
            // SAFETY: NUL-terminated for the process, per `pn_vkb_cache_open`'s contract.
            all.extend(unsafe { CStr::from_ptr(h.generation) }.to_bytes());
        }
        rt_pso::pso_cache::blob_hash(&all)
    })
}

/// The time saves took so far, in ns.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_cache_save_ns() -> u64 {
    CACHE.get().map_or(0, |c| c.spent.load(Relaxed))
}

/// Waits until the saver thread has no queued or running work and returns the active gap (seconds).
#[doc(hidden)]
pub fn wait_saver_idle_for_test() -> u64 {
    let Some(c) = CACHE.get() else { return 0 };
    if !c.threaded.load(Relaxed) {
        return c.gap.load(Acquire);
    }
    let _guard = c
        .wake
        .wait_while(lock(&c.wanted), |w| w.save || w.work.is_some() || w.busy)
        .unwrap_or_else(PoisonError::into_inner);
    c.gap.load(Acquire)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tight_memory_spaces_the_saves_and_never_stops_them() {
        assert_eq!(paced_wait(20, 0, 0), 20);
        assert_eq!(paced_wait(3, 45, 0), 45);
        for trim in 1..=2 {
            assert_eq!(paced_wait(3, 0, trim), PRESSURE_GAP);
            assert_eq!(paced_wait(20, 45, trim), PRESSURE_GAP);
            assert_eq!(paced_wait(PRESSURE_GAP + 30, 0, trim), PRESSURE_GAP + 30);
        }
    }

    #[test]
    fn read_main_if_ignores_zero_and_main_sync_excludes_writer() {
        assert!(read_main_if(0).is_none());
        let main_sync = RwLock::new(());
        let r1 = main_sync.read().unwrap();
        let r2 = main_sync.try_read();
        assert!(r2.is_ok(), "concurrent pipeline creates share main_sync");
        assert!(
            main_sync.try_write().is_err(),
            "merge must wait while a pipeline create holds main_sync"
        );
        drop(r2);
        drop(r1);
        assert!(main_sync.try_write().is_ok());
    }
}
