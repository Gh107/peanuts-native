// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the next start makes ahead of the game: the pipelines its runs made ([`list`]), first of all those they used
//! ([`used`], Smoother next start, a switch per game).
//!
//! The replay says what it made and what it used; its prewarm threads take the records in the order [`pn_prewarm_plan`]
//! gives them. With learning off no file of [`used`] is read or written.

/// cbindgen:ignore
mod hashes;
/// cbindgen:ignore
pub mod list;
pub mod record;
/// cbindgen:ignore
pub mod used;

use crate::cache_files::write_whole;
use crate::learned::{PnLearnedPipeline, other_driver};
use crate::module::host::Few;
use crate::module::maker;
use crate::pso_cache::{PnPrewarmOrder, pn_pso_prewarm_order};
use crate::tf::PnTfLayout;
use hashes::Hashes;
use list::{List, Loaded};
use record::*;
use std::ffi::{CStr, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::*};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use used::Capture;

/// The list's file and what belongs to it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnPrewarmHost {
    /// The list, "": this run keeps none. The custom driver's name, null: the system's.
    pub list: *const c_char,
    pub driver: *const c_char,
    /// The profile's own list, which a first start makes ahead, and whether it is used (`DM_VK_PREWARM_SEED`).
    pub seed: *const u8,
    pub seed_len: usize,
    pub use_seed: bool,
    /// The shader library played.
    pub library: u64,
    /// The device has no vertex input dynamic state; mesh draws go through compute.
    pub static_input: bool,
    pub mesh_compute: bool,
    /// How often a line is said that is said once (`DM_VK_RED_REPEAT`).
    pub repeat: u32,
}

/// What there is to make ahead: the list's records, those the runs before used, and their capture pipelines.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnPrewarmKnown {
    pub records: u32,
    pub used: u32,
    pub captures: u32,
}

/// A record of the list for the thread that makes it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnPrewarmRecord {
    /// `PN_PREWARM_*`, and whether it can be made at all.
    pub kind: u8,
    pub usable: bool,
    pub len: u32,
    pub shaders: [u64; 5],
    /// What [`pn_prewarm_used`] is told at the pipeline's first use, 0 with learning off.
    pub hash: u64,
    /// `len` bytes of the key, or a compute pipeline's masks.
    pub key: *const u8,
}

/// A capture pipeline the runs before made: its shaders, whole key and capture layout.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnPrewarmCapture {
    pub shaders: [u64; 5],
    pub hash: u64,
    /// A `vka_gkey`.
    pub key: *const c_void,
    pub layout: *const PnTfLayout,
}

struct Files {
    list: String,
    used: String,
    captures: String,
    library: u64,
    static_input: bool,
    mesh_compute: bool,
    repeat: u32,
}

#[derive(Default)]
struct Used {
    /// The file as read: the runs before this one.
    before: Vec<PnLearnedPipeline>,
    run: Hashes,
    /// The entries the last save wrote, or the file's: what the next start makes first.
    next: u32,
    /// The capture pipelines made while the game ran, and whether this run wrote their file.
    captures: Vec<Capture>,
    wrote: bool,
}

#[derive(Default)]
struct Prewarm {
    files: OnceLock<Files>,
    list: Mutex<List>,
    loaded: OnceLock<Loaded>,
    /// Where the records to make start in `loaded`, in their order.
    places: OnceLock<Vec<usize>>,
    used: Mutex<Used>,
    used_dirty: AtomicBool,
    used_read: AtomicBool,
    /// The capture pipelines of the runs before.
    captures: OnceLock<Vec<Capture>>,
    /// The list is read and ordered.
    ready: AtomicBool,
    /// Records new to the list, and those made while the game ran with learning on.
    new: AtomicU32,
    learned: AtomicU32,
}

static STATE: LazyLock<Prewarm> = LazyLock::new(Prewarm::default);
/// The switch, -1: not read yet.
static LEARNING: AtomicI32 = AtomicI32::new(-1);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn log(line: String) {
    if let Some(m) = maker() {
        m.host.log(&line);
    }
}

fn red(line: String) {
    if let Some(m) = maker() {
        m.host.red(&line);
    }
}

fn learning() -> bool {
    LEARNING.load(Relaxed) > 0
}

/// A file of at most `most` bytes; empty ones and those that cannot be read are none.
fn small_file(path: &str, most: usize, repeat: u32) -> Option<Vec<u8>> {
    static LONG: Few = Few::new();
    let len = std::fs::metadata(path).ok()?.len();
    if len > most as u64 {
        if LONG.within(repeat) {
            red(format!(
                "{path} is {len} bytes: not read (maximum {most} bytes)"
            ));
        }
        return None;
    }
    std::fs::read(path).ok().filter(|d| !d.is_empty())
}

impl Prewarm {
    fn list_path(&self) -> Option<&Files> {
        self.files.get().filter(|f| !f.list.is_empty())
    }

    /// The run's list: this device's own, then the profile's for what it lacks.
    fn read_list(&self, f: &Files, seed: &[u8], use_seed: bool) {
        let path = &f.list;
        let mut l = lock(&self.list);
        let mut own = 0;
        match std::fs::File::open(path).map(|_| std::fs::read(path).unwrap_or_default()) {
            Err(_) => log(format!(
                "prewarm list {path}: none yet (written as this run makes pipelines)"
            )),
            Ok(d) => {
                let taken = if d.is_empty() {
                    Err("unreadable")
                } else {
                    l.take(&d)
                };
                match taken {
                    Ok(t) => {
                        own = t.new;
                        if t.unusable != 0 {
                            log(format!(
                                "prewarm list {path}: {} records with impossible values or of the removed instanced draws skipped (dropped at the next save)",
                                t.unusable
                            ));
                            l.dirty = true;
                        }
                    }
                    Err(why) => {
                        log(format!(
                            "prewarm list {path}: {why}, not used (rewritten as this run makes pipelines)"
                        ));
                        l.dirty = true;
                    }
                }
            }
        }
        let (mut seeded, mut said) = (0, "");
        if seed.is_empty() {
            said = ": the profile has none";
        } else if !use_seed {
            said = ": not used";
        } else {
            match l.take(seed) {
                Ok(t) => {
                    seeded = t.new;
                    l.dirty |= seeded != 0; // kept in this device's list from now on
                }
                Err(why) => {
                    said = ": not used";
                    red(format!(
                        "prewarm seed of the profile (vk_prewarm.bin, {} bytes): {why}, not used: packer/vk_prewarm.py makes it again from a run of this host",
                        seed.len()
                    ));
                }
            }
        }
        let loaded = Loaded {
            bytes: l.bytes().to_vec(),
            count: l.count,
        };
        drop(l);
        log(format!(
            "prewarm list {path}: {} pipeline keys ({own} of earlier runs on this device, {seeded} more from the profile's seed list{said})",
            loaded.count
        ));
        _ = self.loaded.set(loaded);
    }

    /// The files of the runs before, once.
    fn read_used(&self) {
        const USED: usize = 24 + used::MOST * size_of::<PnLearnedPipeline>();
        const CAPTURES: usize = 24 + used::CAPTURES * size_of::<Capture>();
        let Some(f) = self.list_path() else { return };
        if self.used_read.swap(true, SeqCst) {
            return;
        }
        let mut captures = f.captures.clone();
        let mut d = small_file(&f.used, USED, f.repeat);
        if d.is_none()
            && let Some(other) = other_driver(&f.list, &f.used)
        {
            d = small_file(&other, USED, f.repeat);
            if d.is_some() {
                log(format!(
                    "Smoother next start: this driver's first run of the game: starting from {other}"
                ));
                captures = format!("{}.tf", other.strip_suffix(".hot").unwrap_or(&other));
            }
        }
        let path = &f.used;
        let mut before = Vec::new();
        match d.as_deref().map(used::used) {
            None => log(format!(
                "Smoother next start: on, {path} none yet (written as this run uses pipelines)"
            )),
            Some(Err(why)) => log(format!(
                "Smoother next start: on, {path} {why}: not used (this run's replaces it)"
            )),
            Some(Ok((all, library))) => {
                let other = library != 0 && f.library != 0 && library != f.library;
                log(format!(
                    "Smoother next start: on, {path}: {} pipelines of the runs before{}",
                    all.len(),
                    if other {
                        " (another shader library: what it no longer has is skipped)"
                    } else {
                        ""
                    }
                ));
                before = all;
            }
        }
        let mut u = lock(&self.used);
        u.next = before.len() as u32;
        u.before = before;
        drop(u);
        let made = small_file(&captures, CAPTURES, f.repeat);
        let made = match made.as_deref().map(used::captures) {
            None => Vec::new(),
            Some(Err(why)) => {
                log(format!("Smoother next start: {captures} {why}: not used"));
                Vec::new()
            }
            Some(Ok((all, skipped))) => {
                log(format!(
                    "Smoother next start: {captures}: {} transform feedback capture pipelines of the runs before{}",
                    all.len(),
                    if skipped {
                        " (some damaged: skipped)"
                    } else {
                        ""
                    }
                ));
                all
            }
        };
        _ = self.captures.set(made);
    }

    fn captures(&self) -> &[Capture] {
        self.captures.get().map_or(&[], Vec::as_slice)
    }

    /// A record this run used; `learned`: made while the game ran.
    fn use_one(&self, hash: u64, learned: bool) {
        if lock(&self.used).run.add(hash | 1) {
            self.used_dirty.store(true, Relaxed);
            self.learned.fetch_add(learned.into(), Relaxed);
        }
    }

    fn made(&self, r: Record, key: &[u8]) {
        if self.list_path().is_none() {
            return;
        }
        let mut l = lock(&self.list);
        if l.add(r, key) {
            l.dirty = true;
            self.new.fetch_add(1, Relaxed);
        }
        drop(l);
        if learning() {
            self.use_one(r.hash(key), true);
        }
    }

    fn made_capture(&self, r: Record, key: &[u8], layout: PnTfLayout) {
        static SAID: Few = Few::new();
        if self.list_path().is_none() || !learning() {
            return;
        }
        let c = Capture::new(r, key, layout);
        if !c.usable() {
            return;
        }
        let mut u = lock(&self.used);
        let new = u.captures.len() < used::CAPTURES && u.captures.iter().all(|o| o.hash != c.hash);
        if new {
            u.captures.push(c);
        }
        drop(u);
        if new && SAID.within(8) {
            log(format!(
                "Smoother next start: transform feedback capture pipeline of vertex shader {:016x} kept for the next start",
                r.shaders[0]
            ));
        }
        self.use_one(c.hash, true);
    }

    /// The list's file when it changed: its records, 0 when nothing did, -1 when it is not written.
    fn save_list(&self, keep: u32) -> i32 {
        static UNWRITTEN: Few = Few::new();
        let Some(f) = self.list_path() else { return 0 };
        let mut l = lock(&self.list);
        if !l.dirty {
            return 0;
        }
        let Some((file, n)) = l.file(keep) else {
            return -1;
        };
        l.dirty = false;
        drop(l);
        if write_whole(&f.list, &file) {
            return n as i32;
        }
        if UNWRITTEN.within(2) {
            red(format!("prewarm list not written to {}", f.list));
        }
        lock(&self.list).dirty = true; // tried again
        -1
    }

    fn save_used(&self, library: u64) {
        static UNWRITTEN: [Few; 2] = [Few::new(), Few::new()];
        let Some(f) = self.list_path().filter(|_| learning()) else {
            self.used_dirty.store(false, Relaxed);
            return;
        };
        if !self.used_dirty.swap(false, SeqCst) {
            return;
        }
        let unwritten = |i: usize, path: &str| {
            if UNWRITTEN[i].within(f.repeat) {
                red(format!("Smoother next start: {path} not written"));
            }
        };
        let mut u = lock(&self.used);
        let kept = used::merged(&u.run, &u.before);
        u.next = kept.len() as u32;
        let before = self.captures();
        let captures = used::kept_captures(&u.captures, before, &kept);
        let had = !before.is_empty() || u.wrote;
        drop(u);
        if !write_whole(&f.used, &used::used_file(&kept, library)) {
            self.used_dirty.store(true, Relaxed);
            unwritten(0, &f.used);
            return;
        }
        if captures.is_empty() && !had {
            return;
        }
        if write_whole(&f.captures, &used::captures_file(&captures)) {
            lock(&self.used).wrote = true;
        } else {
            unwritten(1, &f.captures);
        }
    }

    /// The switch turned while the game runs: on, what this run added to the list so far counts too; off, nothing more is
    /// kept and the files stay as they are. What this start made ahead was the start's.
    fn learn(&self, on: bool) {
        let ready = self.ready.load(Acquire);
        if on && ready {
            self.read_used(); // before learning counts as on: a save meanwhile would lose the runs before's entries
        }
        LEARNING.store(on.into(), SeqCst);
        if !on {
            self.used_dirty.store(false, Relaxed);
        }
        if !on || !ready {
            return;
        }
        let from = self.loaded.get().map_or(0, |l| l.bytes.len());
        let l = lock(&self.list);
        for (_, r, key) in list::all(&l.bytes()[from..]) {
            if r.bad == 0 {
                self.use_one(r.hash(key), true);
            }
        }
    }

    fn plan(&self, most: u32, only: bool) -> PnPrewarmOrder {
        let Some(loaded) = self.loaded.get() else {
            return PnPrewarmOrder::default();
        };
        let learning = learning();
        // (with learning on every record is ordered first, and the order is cut)
        let n = if learning {
            loaded.count
        } else {
            loaded.count.min(most)
        };
        let (mut places, mesh) = list::in_order(loaded, n as usize);
        let hash =
            |at: &usize| Record::read(&loaded.bytes[*at..]).map_or(0, |(r, key, _)| r.hash(key));
        let hashes: Vec<u64> = places.iter().filter(|_| learning).map(hash).collect();
        let u = lock(&self.used);
        let hashes = if hashes.is_empty() {
            std::ptr::null()
        } else {
            hashes.as_ptr()
        };
        // SAFETY: as many hashes as places, or null, and the entries of the runs before.
        let order = unsafe {
            pn_pso_prewarm_order(
                places.as_mut_ptr(),
                hashes,
                places.len() as u32,
                mesh,
                most,
                only,
                u.before.as_ptr(),
                u.before.len(),
            )
        };
        _ = self.places.set(places);
        order
    }

    fn record(&self, i: u32) -> Option<(usize, Record, &[u8])> {
        let at = *self.places.get()?.get(i as usize)?;
        let (r, key, _) = Record::read(self.loaded.get()?.bytes.get(at..)?)?;
        Some((at, r, key))
    }

    /// See [`pn_prewarm_watch`].
    fn watch(&self, ahead: bool, set: bool, most: u32, made: u32) -> [i32; 5] {
        if !self.ready.load(Acquire) {
            return [-1, 0, 0, 0, 0];
        }
        let learning = learning();
        let kept = if learning { &self.learned } else { &self.new }.load(Relaxed) as i32;
        let Some(f) = self.list_path() else {
            return [0, kept, 0, 0, 0];
        };
        let (mut here, mut all) = (0, 0);
        for (_, r, key) in list::all(lock(&self.list).bytes()).filter(|(_, r, _)| r.bad == 0) {
            all += 1;
            let made = match r.kind {
                PN_PREWARM_MESH => !f.mesh_compute,
                PN_PREWARM_GRAPHICS => Key::of(key).vertex.vin_static == u32::from(f.static_input),
                _ => true,
            };
            here += u32::from(made && r.usable(key));
        }
        let u = lock(&self.used);
        let next = if ahead {
            here + if learning {
                u.captures.len().max(self.captures().len()) as u32
            } else {
                0
            }
        } else if learning && !set {
            u.next.max(u.run.len() as u32)
        } else {
            0
        };
        [
            1,
            kept,
            next.min(most) as i32,
            all,
            if learning { made as i32 } else { 0 },
        ]
    }
}

/// The host's string, "" for null.
unsafe fn text(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        // SAFETY: NUL-terminated per contract.
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

unsafe fn slice<'a>(p: *const u8, n: usize) -> &'a [u8] {
    if p.is_null() || n == 0 {
        &[]
    } else {
        // SAFETY: readable per contract.
        unsafe { std::slice::from_raw_parts(p, n) }
    }
}

/// Whether Smoother next start learns; `on` is the switch's value at the first call (`PN_SHADERWATCH`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_prewarm_learning(on: bool) -> bool {
    _ = LEARNING.compare_exchange(-1, on.into(), SeqCst, SeqCst);
    learning()
}

/// [`pn_prewarm_learning`] turned while the game runs.
#[unsafe(no_mangle)]
pub extern "C" fn pn_prewarm_learn(on: bool) {
    _ = catch_unwind(|| STATE.learn(on));
}

/// Reads the list, the profile's and, with learning on, what the runs before used. Once.
///
/// # Safety
/// `host` is readable, its strings null or terminated, `seed` null or `seed_len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_prewarm_open(host: *const PnPrewarmHost) {
    _ = catch_unwind(|| {
        // SAFETY: per contract.
        let (h, list, driver, seed) = unsafe {
            let h = &*host;
            (h, text(h.list), text(h.driver), slice(h.seed, h.seed_len))
        };
        let driver = if h.driver.is_null() {
            "system"
        } else {
            &driver
        };
        let files = Files {
            used: format!("{list}.{driver}.hot"),
            captures: format!("{list}.{driver}.tf"),
            list,
            library: h.library,
            static_input: h.static_input,
            mesh_compute: h.mesh_compute,
            repeat: h.repeat,
        };
        if STATE.files.set(files).is_err() {
            return;
        }
        if let Some(f) = STATE.list_path() {
            STATE.read_list(f, seed, h.use_seed);
        }
        if learning() {
            STATE.read_used();
        }
    });
}

/// The list is read and its prewarm planned: [`pn_prewarm_watch`] has numbers from now.
#[unsafe(no_mangle)]
pub extern "C" fn pn_prewarm_ready() {
    STATE.ready.store(true, Release);
}

/// Whether [`pn_prewarm_ready`] was called. Until then no switch may be read for [`pn_prewarm_watch`]: the configuration
/// may not be there yet, and the first value [`pn_prewarm_learning`] is given holds for the run.
#[unsafe(no_mangle)]
pub extern "C" fn pn_prewarm_is_ready() -> bool {
    STATE.ready.load(Acquire)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_prewarm_known() -> PnPrewarmKnown {
    PnPrewarmKnown {
        records: STATE.loaded.get().map_or(0, |l| l.count),
        used: lock(&STATE.used).before.len() as u32,
        captures: STATE.captures().len() as u32,
    }
}

/// Orders the records to make ahead, at most `most`: mesh pipelines first, and in each part those the runs before used,
/// the last run's first. `only`: no others. Once.
#[unsafe(no_mangle)]
pub extern "C" fn pn_prewarm_plan(most: u32, only: bool) -> PnPrewarmOrder {
    catch_unwind(|| STATE.plan(most, only)).unwrap_or_default()
}

/// The record at place `i` of the plan.
///
/// # Safety
/// `out` is writable. What it points to lives as long as the process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_prewarm_record(i: u32, out: *mut PnPrewarmRecord) -> bool {
    let Some((_, r, key)) = STATE.record(i) else {
        return false;
    };
    let usable = r.usable(key);
    let record = PnPrewarmRecord {
        kind: r.kind,
        usable,
        len: r.len,
        shaders: r.shaders,
        hash: if usable && learning() { r.hash(key) } else { 0 },
        key: key.as_ptr(),
    };
    // SAFETY: per contract.
    unsafe { *out = record };
    true
}

/// The record at place `i` cannot be made any more: dropped at the next save.
#[unsafe(no_mangle)]
pub extern "C" fn pn_prewarm_broken(i: u32) {
    if let Some((at, ..)) = STATE.record(i) {
        lock(&STATE.list).drop_at(at);
    }
}

/// Capture pipeline `i` of the runs before.
///
/// # Safety
/// `out` is writable. What it points to lives as long as the process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_prewarm_capture(i: u32, out: *mut PnPrewarmCapture) -> bool {
    let Some(c) = STATE.captures().get(i as usize) else {
        return false;
    };
    // SAFETY: per contract.
    unsafe {
        *out = PnPrewarmCapture {
            shaders: c.record.shaders,
            hash: c.hash,
            key: std::ptr::from_ref(&c.key).cast(),
            layout: &c.layout,
        }
    };
    true
}

/// A pipeline made while the game ran, by its `kind`, shaders and `len` key bytes: into the list unless it is there.
/// `capture`: it is one of its vertex shader's transform feedback variant with that layout, which the list never takes.
///
/// # Safety
/// `shaders` holds five keys, `key` `len` bytes, `capture` is null or readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_prewarm_made(
    kind: u8,
    shaders: *const u64,
    key: *const u8,
    len: u32,
    capture: *const PnTfLayout,
) {
    _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: per contract.
        let (shaders, key, capture) = unsafe {
            (
                *shaders.cast::<[u64; 5]>(),
                slice(key, len as usize),
                capture.as_ref(),
            )
        };
        let r = Record {
            kind,
            len,
            shaders,
            ..Record::default()
        };
        match capture {
            Some(layout) => STATE.made_capture(r, key, *layout),
            None => STATE.made(r, key),
        }
    }));
}

/// The first use of a pipeline made ahead from the record of `hash` ([`PnPrewarmRecord::hash`], or a capture's).
#[unsafe(no_mangle)]
pub extern "C" fn pn_prewarm_used(hash: u64) {
    if hash != 0 && learning() {
        STATE.use_one(hash, false);
    }
}

/// Whether what the run used waits for a save.
#[unsafe(no_mangle)]
pub extern "C" fn pn_prewarm_due() -> bool {
    STATE.used_dirty.load(Relaxed)
}

/// Writes the list, its newest `keep` records (0: all), and what the runs used, as far as they changed. The records
/// written, 0: the list did not change, -1: it could not be written.
#[unsafe(no_mangle)]
pub extern "C" fn pn_prewarm_save(keep: u32, library: u64) -> i32 {
    let n = catch_unwind(|| STATE.save_list(keep)).unwrap_or(-1);
    _ = catch_unwind(|| STATE.save_used(library));
    n
}

/// Says why a pipeline that took `ms` was not made ahead, for the first `most` of them (`DM_VK_PREWARM_WHY`).
///
/// # Safety
/// As [`pn_prewarm_made`]; `path` is terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_prewarm_explain(
    kind: u8,
    shaders: *const u64,
    key: *const u8,
    len: u32,
    ms: f64,
    linked: bool,
    path: *const c_char,
    most: i32,
) {
    static SAID: AtomicI32 = AtomicI32::new(0);
    let Some(loaded) = STATE.loaded.get() else {
        return;
    };
    if SAID.load(Relaxed) >= most || SAID.fetch_add(1, Relaxed) >= most {
        return;
    }
    _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: per contract.
        let (shaders, key, path) = unsafe {
            (
                &*shaders.cast::<[u64; 5]>(),
                slice(key, len as usize),
                text(path),
            )
        };
        let linked = if linked { ", linked" } else { "" };
        let made = format!("pipeline made{path} ({ms:.1} ms{linked}), not in the prewarm list:");
        log(match list::nearest(loaded, kind, shaders, key) {
            None => format!(
                "{made} no record with these shaders ({} {:016x} fs {:016x}; first met in this run)",
                if kind == PN_PREWARM_MESH {
                    "mesh"
                } else {
                    "vs"
                },
                shaders[0],
                shaders[1]
            ),
            Some((n, parts)) => format!(
                "{made} {n} records with these shaders, the nearest differs in {}",
                if parts.is_empty() {
                    "nothing: the same key (the prewarm threads had not reached it yet)"
                } else {
                    &parts
                }
            ),
        });
    }));
}

/// The numbers of the Peanuts tab (dev.peanuts.shaders.HostWatch):
///
/// - `out[0]` 1 this run keeps a list, 0 it keeps none, -1 it is not read yet;
/// - `out[1]` the pipelines made while the game ran, which the next start makes first; with learning off those new to the
///   list;
/// - `out[2]` what the next start makes ahead on this driver, at most `most`; `ahead`: it makes the list (else, unless
///   that was `set`, what the runs used);
/// - `out[3]` the list's records, every driver's;
/// - `out[4]` those of the runs before this start made ahead: `made`.
///
/// # Safety
/// `out` has room for five.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_prewarm_watch(
    ahead: bool,
    set: bool,
    most: u32,
    made: u32,
    out: *mut i32,
) {
    let all = catch_unwind(|| STATE.watch(ahead, set, most, made)).unwrap_or_default();
    // SAFETY: per contract.
    unsafe { *out.cast::<[i32; 5]>() = all };
}

/// The depth mode a list's graphics pipelines were made in, by majority: 1 near is 0, 0 near is -w, -1 it says nothing.
///
/// # Safety
/// `data` is null or `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_prewarm_depth_zero(data: *const u8, len: usize) -> i32 {
    // SAFETY: per contract.
    let d = unsafe { slice(data, len) };
    let votes = catch_unwind(|| {
        let Ok(cursor) = record::open(d) else {
            return (0, 0);
        };
        let graphics =
            records(d, cursor).filter(|(r, key)| r.usable(key) && r.kind != PN_PREWARM_COMPUTE);
        graphics.fold((0, 0), |(zero, gl), (_, key)| {
            let g = i32::from(Key::of(key).state.gl_depth != 0);
            (zero + 1 - g, gl + g)
        })
    });
    match votes.unwrap_or_default() {
        (0, 0) => -1,
        (zero, gl) => (zero > gl).into(),
    }
}
