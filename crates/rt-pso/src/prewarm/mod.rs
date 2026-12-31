// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the next start makes ahead of the game: the pipelines its runs made ([`list`]), first of all those they used
//! ([`used`], Smoother next start, a switch per game).
//!
//! The replay says what it made and what it used; its prewarm threads take the records in the order [`plan`]
//! gives them. With learning off no file of [`used`] is read or written.

/// cbindgen:ignore
pub(crate) mod hashes;
/// cbindgen:ignore
pub mod list;
/// cbindgen:ignore
pub mod priority;
pub mod record;
/// cbindgen:ignore
pub mod used;

use crate::cache_files::write_whole;
use crate::heavy::pn_heavy_has;
use crate::learned::{PnLearnedPipeline, other_driver};
use crate::module::host::Few;
use crate::module::maker;
use crate::pso_cache::{PrewarmOrder, pn_pso_prewarm_order};
use crate::tf::PnTfLayout;
use hashes::Hashes;
use list::{List, Loaded};
use priority::{Candidate, Costs, MESH_LANE};
use record::*;
use std::ffi::{CStr, c_char};
use std::panic::catch_unwind;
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
    /// The shader library played, the driver build's pipeline cache (`pn_vkb_cache_identity`), and whether one was read.
    pub library: u64,
    pub cache: u64,
    pub warm: bool,
    /// Only what is worth it is made ahead ([`priority`], `DM_VK_PREWARM_PICK`).
    pub pick: bool,
    /// The device has no vertex input dynamic state; mesh draws go through compute.
    pub static_input: bool,
    pub mesh_compute: bool,
    /// How often a line is said that is said once (`DM_VK_RED_REPEAT`).
    pub repeat: u32,
}

/// What there is to make ahead: the list's records for this driver, those the runs before used, and their capture pipelines.
#[derive(Clone, Copy, Debug, Default)]
pub struct Known {
    pub records: u32,
    pub used: u32,
    pub captures: u32,
}

/// A record of the list for the thread that makes it.
#[derive(Clone, Copy)]
pub struct Listed {
    /// `PN_PREWARM_*`, and whether it can be made at all.
    pub kind: u8,
    pub usable: bool,
    pub shaders: [u64; 5],
    /// What [`used`] is told at the pipeline's first use, and [`built`]; 0 when neither keeps anything.
    pub hash: u64,
    /// The key's bytes, or a compute pipeline's masks.
    pub key: &'static [u8],
}

#[derive(Default)]
struct Files {
    list: String,
    used: String,
    captures: String,
    costs: String,
    library: u64,
    cache: u64,
    warm: bool,
    pick: bool,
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
    /// How many of its records this driver can use.
    fitting: AtomicU32,
    /// Where the records to make start in `loaded`, in their order.
    places: OnceLock<Vec<usize>>,
    used: Mutex<Used>,
    used_dirty: AtomicBool,
    used_read: AtomicBool,
    /// What the records cost and how many runs asked for them, and whether the file lacks some of it.
    costs: Mutex<Costs>,
    costs_dirty: AtomicBool,
    /// The compute pipelines without retyped images of the profile's list.
    seeded: OnceLock<Hashes>,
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

/// Whether the list has the records of drivers with the other form of vertex input too, and a start leaves them out.
static BOTH_FORMS: AtomicBool = AtomicBool::new(true);

/// Off, the list is as the C wrote and read it (used by the comparison with it).
#[unsafe(no_mangle)]
pub extern "C" fn pn_prewarm_both_forms_set(on: bool) {
    BOTH_FORMS.store(on, Relaxed);
}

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

pub fn learning() -> bool {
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
        if seeded != 0 || use_seed && f.pick {
            let mut of_seed = Hashes::default();
            if let Ok(all) = record::open(seed) {
                for (r, key) in records(seed, all).filter(|(r, key)| r.usable(key)) {
                    if r.kind == PN_PREWARM_COMPUTE && r.len == 0 {
                        of_seed.add(r.hash(key));
                    }
                }
            }
            _ = self.seeded.set(of_seed);
        }
        let loaded = Loaded {
            bytes: l.bytes().to_vec(),
            count: l.count,
        };
        drop(l);
        let left = list::all(&loaded.bytes).filter(|(_, r, key)| !f.plans(r, key));
        let (mut mesh, mut other) = (0, 0);
        for (_, r, _) in left {
            *(if r.kind == PN_PREWARM_MESH {
                &mut mesh
            } else {
                &mut other
            }) += 1;
        }
        self.fitting.store(loaded.count - mesh - other, Relaxed);
        log(format!(
            "prewarm list {path}: {} pipeline keys ({own} of earlier runs on this device, {seeded} more from the profile's seed list{said}){}",
            loaded.count,
            left_out(other, mesh, f.static_input)
        ));
        _ = self.loaded.set(loaded);
    }

    /// What the runs before learned of the records' costs, after the list.
    fn read_costs(&self, f: &Files) {
        let Some(d) = small_file(&f.costs, priority::FILE_MOST, f.repeat) else {
            return;
        };
        let read = {
            let l = lock(&self.list);
            Costs::read(&d, f.library, f.cache, f.warm, |hash| l.has(hash))
        };
        match read {
            Ok(costs) => *lock(&self.costs) = costs,
            Err(why) => log(format!(
                "prewarm costs {}: {why}: not used (this run's replace them)",
                f.costs
            )),
        }
    }

    /// See [`Costs::observe`]; records of the list only.
    fn observe(&self, hash: u64, ns: Option<u64>, requested: bool) {
        if !self.picks() || !lock(&self.list).has(hash) {
            return;
        }
        if lock(&self.costs).observe(hash, ns, requested) {
            self.costs_dirty.store(true, Relaxed);
        }
    }

    fn picks(&self) -> bool {
        self.list_path().is_some_and(|f| f.pick)
    }

    fn save_costs(&self, library: u64) {
        static UNWRITTEN: Few = Few::new();
        let Some(f) = self.list_path().filter(|f| f.pick) else {
            return;
        };
        if !self.costs_dirty.swap(false, SeqCst) {
            return;
        }
        let file = lock(&self.costs).file(library, f.cache);
        if !write_whole(&f.costs, &file) {
            self.costs_dirty.store(true, Relaxed);
            if UNWRITTEN.within(f.repeat) {
                red(format!("prewarm costs not written to {}", f.costs));
            }
        }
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

    /// `ns`: what the build took; the game asked for it.
    fn made(&self, r: Record, key: &[u8], ns: u64) {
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
            self.observe(r.hash(key), Some(ns), true);
            self.use_one(r.hash(key), true);
        }
    }

    /// A record of a pipeline this run drew with, as a driver with the other form of vertex input makes it: only for the
    /// list, which other devices read too.
    fn made_elsewhere(&self, r: Record, key: &[u8]) {
        if self.list_path().is_none() {
            return;
        }
        let mut l = lock(&self.list);
        l.dirty |= l.add(r, key);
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
        let Some(files) = self.files.get() else {
            return;
        };
        let from = self.loaded.get().map_or(0, |l| l.bytes.len());
        let l = lock(&self.list);
        for (_, r, key) in list::all(&l.bytes()[from..]) {
            if r.bad == 0 && files.plans(&r, key) {
                self.use_one(r.hash(key), true);
            }
        }
    }

    /// The records of [`priority`], at most `most`, mesh pipelines first, and how many those are. `among`: of these hashes
    /// only (bit 0 set).
    fn picked(&self, loaded: &Loaded, p: &Plan, among: Option<&Hashes>) -> (Vec<usize>, u32) {
        let Some(files) = self.list_path() else {
            return (Vec::new(), 0);
        };
        let costs = lock(&self.costs);
        let least = costs.least_sessions(p.pick_percent);
        let (mut all, mut fit, mut measured) = (Vec::new(), 0, 0);
        for (at, r, key) in list::all(&loaded.bytes) {
            if !files.fits(&r, key) {
                continue;
            }
            let hash = r.hash(key);
            if among.is_some_and(|a| !a.has(hash | 1)) {
                continue;
            }
            fit += 1;
            let score = costs.score(hash);
            measured += u32::from(score != 0);
            let base = r.kind == PN_PREWARM_COMPUTE && r.len == 0;
            let needed = base || r.kind == PN_PREWARM_MESH;
            let heavy = || r.shaders.iter().any(|&s| s != 0 && pn_heavy_has(s));
            if !needed && !costs.keeps(hash, least, p.pick_ms) && !heavy() {
                continue;
            }
            let of_seed = |s: &Hashes| costs.sessions(hash) == 0 && s.has(hash.max(1));
            let lane = match r.kind {
                PN_PREWARM_MESH => MESH_LANE,
                PN_PREWARM_COMPUTE if base && self.seeded.get().is_some_and(of_seed) => 3,
                PN_PREWARM_COMPUTE => 1,
                _ => 2,
            };
            all.push(Candidate { at, score, lane });
        }
        let picked = priority::pick(&all, p.most as usize);
        log(format!(
            "prewarm pick: {} of {fit} keys for this driver made ahead ({measured} asked for by earlier runs; kept: {least} runs or {} ms); {} left to their first use",
            picked.0.len(),
            p.pick_ms,
            fit - picked.0.len() as u32
        ));
        picked
    }

    fn plan(&self, p: &Plan) -> PrewarmOrder {
        let Plan { most, only, .. } = *p;
        let Some(loaded) = self.loaded.get() else {
            return PrewarmOrder::default();
        };
        let learning = learning();
        let (mut places, mesh) = if self.picks() {
            // (the choice is made here: below, what the runs before used only comes first in each part of it)
            let among = (only && learning).then(|| {
                let mut used = Hashes::default();
                for e in &lock(&self.used).before {
                    used.add(e.hash | 1);
                }
                used
            });
            self.picked(loaded, p, among.as_ref())
        } else {
            // (with learning on every record is ordered first, and the order is cut)
            let n = if learning {
                loaded.count
            } else {
                loaded.count.min(most)
            };
            list::in_order(loaded, n as usize, |r, key| {
                self.files.get().is_none_or(|f| f.plans(r, key))
            })
        };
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

    /// See [`watch`].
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
            let made = f.fits(&r, key);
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
            costs: format!("{list}.{driver}.cost"),
            list,
            library: h.library,
            cache: h.cache,
            warm: h.warm,
            pick: h.pick && rt_config::env_store::prewarm_policy().0,
            static_input: h.static_input,
            mesh_compute: h.mesh_compute,
            repeat: h.repeat,
        };
        if STATE.files.set(files).is_err() {
            return;
        }
        if let Some(f) = STATE.list_path() {
            STATE.read_list(f, seed, h.use_seed);
            if f.pick {
                STATE.read_costs(f);
            }
        }
        if learning() {
            STATE.read_used();
        }
    });
}

/// The list is read and its prewarm planned: [`watch`] has numbers from now.
pub fn ready() {
    STATE.ready.store(true, Release);
}

/// Whether [`ready`] was called. Until then no switch may be read for [`watch`]: the configuration may not be there yet,
/// and the first value [`pn_prewarm_learning`] is given holds for the run.
pub fn is_ready() -> bool {
    STATE.ready.load(Acquire)
}

pub fn known() -> Known {
    Known {
        records: STATE.fitting.load(Relaxed),
        used: lock(&STATE.used).before.len() as u32,
        captures: STATE.captures().len() as u32,
    }
}

/// What [`plan`] is to choose.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    /// At most so many records.
    pub most: u32,
    /// None but those the runs before used.
    pub only: bool,
    /// See [`Costs::least_sessions`] and [`Costs::keeps`].
    pub pick_percent: u32,
    pub pick_ms: u32,
}

/// Orders the records to make ahead: mesh pipelines first, and in each part those the runs before used, the last run's
/// first. Once.
pub fn plan(p: &Plan) -> PrewarmOrder {
    STATE.plan(p)
}

/// The record at place `i` of the plan.
pub fn record(i: u32) -> Option<Listed> {
    let (_, r, key) = STATE.record(i)?;
    let usable = r.usable(key);
    Some(Listed {
        kind: r.kind,
        usable,
        shaders: r.shaders,
        hash: if usable && learning() { r.hash(key) } else { 0 },
        key,
    })
}

/// The record at place `i` cannot be made any more: dropped at the next save.
pub fn broken(i: u32) {
    if let Some((at, ..)) = STATE.record(i) {
        lock(&STATE.list).drop_at(at);
    }
}

/// Capture pipeline `i` of the runs before.
pub fn capture(i: u32) -> Option<&'static Capture> {
    STATE.captures().get(i as usize)
}

/// A pipeline made while the game ran: into the list unless it is there. `capture`: it is one of its vertex shader's
/// transform feedback variant with that layout, which the list never takes. `ns`: what the build took.
pub fn made(kind: u8, shaders: [u64; 5], key: &[u8], capture: Option<&PnTfLayout>, ns: u64) {
    let r = Record {
        kind,
        len: key.len() as u32,
        shaders,
        ..Record::default()
    };
    match capture {
        Some(layout) => STATE.made_capture(r, key, *layout),
        None => STATE.made(r, key, ns),
    }
}

/// The game drew with a vertex pipeline of these shaders whose vertex input is dynamic state here: into the list as a driver
/// without that state makes it, `vertex` in its key. The list, and a profile's made from it, then serves both kinds of
/// driver: with keys of the one kind only, Super Mario Odyssey's first start on a Mali-G615 made 12 of 1,525 pipelines
/// ahead and drew its first scene black.
pub fn made_with_input(shaders: [u64; 5], state: &PnVkbKey, vertex: PnVkbKeyVertex) {
    if !BOTH_FORMS.load(Relaxed) {
        return;
    }
    let key = Key::with_input(*state, vertex);
    let r = Record {
        kind: PN_PREWARM_GRAPHICS,
        len: KEY as u32,
        shaders,
        ..Record::default()
    };
    STATE.made_elsewhere(r, key.bytes());
}

/// A pipeline was made ahead from the record of `hash` in `ns`. The game has not asked for it yet ([`used`]).
pub fn built(hash: u64, ns: u64) {
    if hash != 0 && learning() {
        STATE.observe(hash, Some(ns), false);
    }
}

/// The first use of a pipeline made ahead from the record of `hash` ([`PnPrewarmRecord::hash`], or a capture's).
pub fn used(hash: u64) {
    if hash == 0 {
        return;
    }
    if learning() {
        STATE.observe(hash, None, true);
        STATE.use_one(hash, false);
    }
}

/// Whether what the run used, or what it cost, waits for a save.
pub fn pn_prewarm_due() -> bool {
    STATE.used_dirty.load(Relaxed) || STATE.costs_dirty.load(Relaxed)
}

/// Writes the list, its newest `keep` records (0: all), and what the runs used, as far as they changed. The records
/// written, 0: the list did not change, -1: it could not be written.
pub fn pn_prewarm_save(keep: u32, library: u64) -> i32 {
    let n = catch_unwind(|| STATE.save_list(keep)).unwrap_or(-1);
    _ = catch_unwind(|| STATE.save_used(library));
    _ = catch_unwind(|| STATE.save_costs(library));
    n
}

/// Says why a pipeline that took `ms` was not made ahead, for the first `most` of them (`DM_VK_PREWARM_WHY`).
/// `place`: where it was made.
pub fn explain(
    kind: u8,
    shaders: &[u64; 5],
    key: &[u8],
    ms: f64,
    linked: bool,
    place: &str,
    most: i32,
) {
    static SAID: AtomicI32 = AtomicI32::new(0);
    let Some(loaded) = STATE.loaded.get() else {
        return;
    };
    if SAID.load(Relaxed) >= most || SAID.fetch_add(1, Relaxed) >= most {
        return;
    }
    let linked = if linked { ", linked" } else { "" };
    let made = format!("pipeline made{place} ({ms:.1} ms{linked}), not in the prewarm list:");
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
}

/// The numbers of the Peanuts tab (dev.peanuts.shaders.HostWatch):
///
/// - `[0]` 1 this run keeps a list, 0 it keeps none, -1 it is not read yet;
/// - `[1]` the pipelines made while the game ran, which the next start makes first; with learning off those new to the
///   list;
/// - `[2]` what the next start makes ahead on this driver, at most `most`; `ahead`: it makes the list (else, unless
///   that was `set`, what the runs used);
/// - `[3]` the list's records, every driver's;
/// - `[4]` those of the runs before this start made ahead: `made`.
pub fn watch(ahead: bool, set: bool, most: u32, made: u32) -> [i32; 5] {
    STATE.watch(ahead, set, most, made)
}

/// The depth mode a list's graphics pipelines were made in, by majority: 1 near is 0, 0 near is -w, -1 it says nothing.
pub fn depth_zero(d: &[u8]) -> i32 {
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

/// The log's words for the records a start leaves out because they are for other drivers, by reason.
fn left_out(other: u32, mesh: u32, static_input: bool) -> String {
    let mut said = String::new();
    if other != 0 {
        let with = if static_input { "with" } else { "without" };
        said += &format!(
            ", {other} of them only for drivers {with} vertex input dynamic state: not for this one"
        );
    }
    if mesh != 0 {
        said += &format!(
            ", {mesh} of them mesh pipelines: not for this driver, where mesh draws go through compute"
        );
    }
    said
}

impl Files {
    /// Whether a start plans with the record: not with one that is in the list for other drivers.
    fn plans(&self, r: &Record, key: &[u8]) -> bool {
        !BOTH_FORMS.load(Relaxed) || self.fits(r, key)
    }

    fn fits(&self, r: &Record, key: &[u8]) -> bool {
        match r.kind {
            PN_PREWARM_MESH => !self.mesh_compute,
            PN_PREWARM_GRAPHICS => Key::of(key).vertex.vin_static == u32::from(self.static_input),
            _ => true,
        }
    }
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    /// A list with a pipeline in both forms of vertex input, as a run with the dynamic state writes it.
    #[test]
    fn a_driver_makes_the_records_of_its_own_form_of_vertex_input() {
        let r = |len: usize| Record {
            len: len as u32,
            shaders: [1, 2, 0, 0, 0],
            ..Record::default()
        };
        let mut state = PnVkbKey::default();
        (state.ncolor, state.samples, state.topo) = (1, 1, 3);
        let input = Key::with_input(state, PnVkbKeyVertex::default());
        let dynamic = Key::of(&input.bytes()[..size_of::<PnVkbKey>()]);
        let dynamic = &dynamic.bytes()[..DYNAMIC_KEY];
        for static_input in [false, true] {
            let s = Prewarm::default();
            _ = s.files.set(Files {
                list: "/nonexistent/prewarm-test".into(),
                static_input,
                ..Files::default()
            });
            s.made(r(DYNAMIC_KEY), dynamic, 1);
            s.made_elsewhere(r(KEY), input.bytes());
            s.made_elsewhere(r(KEY), input.bytes());
            assert_eq!(
                s.new.load(Relaxed),
                1,
                "the other form is none of this run's"
            );
            let file = lock(&s.list).file(0).unwrap().0;
            let s = Prewarm {
                files: s.files,
                ..Prewarm::default()
            };
            s.read_list(s.files.get().unwrap(), &file, true);
            assert_eq!(s.loaded.get().unwrap().count, 2);
            assert_eq!(s.fitting.load(Relaxed), 1);
            // (one place: a record of the other form must not take it)
            let order = s.plan(&Plan {
                most: 1,
                only: false,
                pick_percent: 12,
                pick_ms: 50,
            });
            assert_eq!(order.count, 1);
            let (_, r, key) = s.record(0).unwrap();
            assert!(r.usable(key));
            assert_eq!(key.len(), if static_input { KEY } else { DYNAMIC_KEY });
        }
    }

    #[test]
    fn the_log_says_why_records_are_left_out() {
        assert_eq!(left_out(0, 0, true), "");
        assert!(left_out(3, 0, true).starts_with(", 3 of them only for drivers with vertex"));
        let mesh = left_out(0, 2, true);
        assert!(mesh.starts_with(", 2 of them mesh pipelines") && !mesh.contains("vertex input"));
        assert!(left_out(3, 2, false).contains("without vertex input"));
    }

    #[test]
    fn a_one_record_budget_follows_cost_only_when_enabled() {
        for (pick, expected) in [(false, 1), (true, 2)] {
            let state = Prewarm::default();
            _ = state.files.set(Files {
                list: "test".into(),
                pick,
                ..Files::default()
            });
            let mut list = List::default();
            for shader in [1, 2] {
                let r = Record {
                    kind: PN_PREWARM_COMPUTE,
                    shaders: [shader, 0, 0, 0, 0],
                    ..Record::default()
                };
                assert!(list.add(r, &[]));
                lock(&state.costs).observe(r.hash(&[]), Some(shader * 10_000_000), true);
            }
            _ = state.loaded.set(Loaded {
                bytes: list.bytes().to_vec(),
                count: list.count,
            });
            let order = state.plan(&Plan {
                most: 1,
                only: false,
                pick_percent: 12,
                pick_ms: 50,
            });
            assert_eq!(order.count, 1);
            assert_eq!(state.record(0).unwrap().1.shaders[0], expected);
        }
    }
}
