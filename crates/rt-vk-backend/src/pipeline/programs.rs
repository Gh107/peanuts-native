// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Shader parts compiled before a draw needs them. The build translates a game's shaders to SPIR-V, but the driver still
//! compiles each to its own code, 10-30 ms a part on the AYN Thor's Turnip, and until 2026-11-20 it did so at a program's
//! first draw: that draw was skipped (`DM_VK_PSO_ASYNC`) or the frame waited. So:
//!
//! - the profile lists the game's programs (`games/<id>/shader_pairs.tsv`, `pso_pairs.tsv`, `vk_programs.bin`,
//!   `pso_manifest.tsv`), whose parts the preparing step compiles before the game starts ([`super::prepare`]);
//! - a program the game sets (`nvnProgramSetShaders`) that the lists lack is learned, kept beside the prewarm list
//!   (`<prewarm list>.programs2`), and its parts are compiled on a thread of its own while no draw waits for a pipeline;
//!   the next start prepares what that thread did not reach. So is one a draw found no parts for;
//! - a draw whose pipeline is missing fetches its parts from the cache and links them on the frame path
//!   ([`super::make`]).
//!
//! The lists matter: Super Mario Odyssey sets 26,874 programs while it boots and draws with about 300 of them in its first
//! minute and a half. Compiled as they were set, in order, the first run's draws waited behind them (14,156 skipped
//! against 1,507).
//!
//! The parts are compiled for the state most draws have; a draw with another one misses as before. The lists and their
//! files are `rt_pso::programs`, the caches and their files [`super::parts_cache`].
//!
//! Only the programs whose draws missed are learned and prepared where the phone has under 10000 MiB of memory
//! (`DM_VK_PSO_PREP=2`: all, whatever the memory): the driver keeps a parts cache in memory once it is read, 460 MB more
//! for Super Mario Odyssey's 251 MB of parts.

use super::cache;
use super::describe::{COMPUTE, PIXEL, PnVkbPipelineShader, Shaders, VERTEX, key_of};
use super::driver::{log, red};
use super::gate::{pn_vkb_gate_enter, pn_vkb_gate_leave};
use super::make::{self, Host, STATS, host, repeat};
use super::modules::{pn_vkb_modules_hold, pn_vkb_modules_release};
use super::parts::PARTS;
use super::parts_cache::{Delta, PartsCache, patiently, slurp};
use super::slow_parts;
use super::threads::stay_back;
use super::workers::{one, pn_vkb_missing, pn_vkb_twins};
use rt_pso::cache_files::write_whole;
use rt_pso::module::host::Few;
use rt_pso::played::pn_played_id;
use rt_pso::prep_guard::pn_prep_gone_any;
use rt_pso::prewarm;
use rt_pso::prewarm::record::Key;
use rt_pso::programs::{Learned, Profile, Program, STAGES, Stamp};
use rt_pso::pso_cache::prewarm_prefetch_mode_for_ram;
use rt_pso::shard_idx;
use std::ffi::{CStr, c_char};
use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::sleep;
use std::time::Duration;

/// What the lists take of the replay, once the pipelines' cache is open.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbProgramsHost {
    /// The files of the profile, null: none. A vertex and a pixel shader's key a row (`DM_PROFILE_PAIRS`); programs with
    /// their state (`DM_PROFILE_PROGRAMS`); older records of real play (`DM_PROFILE_MANIFEST`).
    pub pairs: *const c_char,
    pub programs: *const c_char,
    pub played: *const c_char,
    /// The prewarm list, "" for none, and the profile's seed of it.
    pub list: *const c_char,
    pub seed: *const u8,
    pub seed_len: usize,
    /// The profile's `depth_mode`: 1 near is -w, 2 near is 0, 0 not said.
    pub depth_mode: i32,
    /// The phone's memory in MiB, and whether the driver is PanVK.
    pub total_mb: u64,
    pub panvk: bool,
    /// All programs are prepared, not only those whose draws missed.
    pub all: bool,
    /// The player set `DM_VK_PSO_PARTS_KEEP_MB`, `DM_VK_PSO_PREFETCH`, `DM_VK_PSO_PREP_THREADS`.
    pub keep_set: bool,
    pub prefetch_set: bool,
    pub threads_set: bool,
    /// `DM_VK_PSO_PARTS_RECLAIM`
    pub reclaim: bool,
    /// `DM_VK_PSO_SKIP_MIN_AVAIL_MB`: the memory Play anyway leaves free.
    pub skip_floor_mb: u64,
    /// `DM_VK_CLASSIC_RP`: there are no parts then.
    pub classic: Option<unsafe extern "C" fn() -> bool>,
    /// The game's depth mode now: near is 0.
    pub depth_zero: Option<unsafe extern "C" fn() -> bool>,
    /// The `VKA_NSTAGE` shaders of a program's stage keys; false: the library lacks one.
    pub shaders: Option<
        unsafe extern "C" fn(
            keys: *const [u8; 8],
            count: u32,
            out: *mut *const PnVkbPipelineShader,
        ) -> bool,
    >,
    /// The phone is hot.
    pub hot: Option<unsafe extern "C" fn() -> bool>,
}

// SAFETY: strings and functions that live as long as the process, for any thread.
unsafe impl Send for PnVkbProgramsHost {}
// SAFETY: as above.
unsafe impl Sync for PnVkbProgramsHost {}

pub struct Programs {
    pub c: PnVkbProgramsHost,
    pub profile: Profile,
    learned: Mutex<Learned>,
    learned_path: String,
    /// How many of each list are compiled into the cache; those of the learned ones the main file holds.
    pub profile_done: AtomicU32,
    pub learned_done: AtomicU32,
    learned_main: AtomicU32,
    /// The depth mode the parts are made for: near is 0.
    depth_zero: AtomicBool,
    pub cache: PartsCache,
    saves: Mutex<Saves>,
    /// The preparing step fills shards: nothing else is saved.
    sharding: AtomicBool,
    /// The background thread caught up: what it compiled is to be saved.
    due: AtomicBool,
    /// It compiles.
    busy: AtomicBool,
    idle: Mutex<Idle>,
    counts: Counts,
}

#[derive(Default)]
struct Saves {
    /// [`compiled`] at the last one, and when that was.
    made: u64,
    at: u64,
}

/// Since when no draw has looked for a part.
#[derive(Default)]
struct Idle {
    checked: u64,
    /// The game's start, 0: not yet.
    began: u64,
    asked: u64,
    since: u64,
}

/// The programs the game set.
static SET: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct Counts {
    new: AtomicU64,
    made: AtomicU64,
    ns: AtomicU64,
    /// The frame path's misses whose shader parts the cache lacked, and what the lists held of them: nothing, the program
    /// drawn with another state, the program as it was drawn (prepared for another depth mode or layout, or not yet).
    unready: AtomicU64,
    unlisted: AtomicU64,
    otherwise: AtomicU64,
    listed: AtomicU64,
}

static PROGRAMS: OnceLock<Programs> = OnceLock::new();

/// None: there are no parts (`VK_EXT_graphics_pipeline_library`), or the cache is not open yet.
pub fn programs() -> Option<&'static Programs> {
    PROGRAMS.get()
}

/// The parts compiled so far, what else changed their caches counted in.
fn compiled() -> u64 {
    PARTS.compiled.load(SeqCst)
}

fn changed() {
    PARTS.compiled.fetch_add(1, SeqCst);
}

unsafe fn text(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: NUL-terminated per contract.
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

impl Programs {
    fn new(host: &Host, c: PnVkbProgramsHost) -> Self {
        let cfg = host.cfg().map(|c| &c.pso);
        let (at, list) = (cache::path(), unsafe { text(c.list) });
        let of = |at: &str, end| match at {
            "" => String::new(),
            at => format!("{at}{end}"),
        };
        let parts = PartsCache::new(of(at, ".parts"));
        let mut found = parts.find();
        // SAFETY: the host's strings.
        let file = |p| {
            if c.all {
                slurp(&unsafe { text(p) }, false)
            } else {
                Vec::new()
            }
        };
        let covers = cfg.is_none_or(|c| c.pso_prep_cover);
        let profile = Profile::new(file(c.pairs), covers, &file(c.programs), &file(c.played));
        if profile.played != 0 {
            log(&format!(
                "shader parts: {} programs of the profile's real-play manifest (DM_PROFILE_MANIFEST) added to the preparing step",
                profile.played
            ));
        }
        if profile.dropped != 0 {
            log(&format!(
                "shader parts: {} of the profile's {} pairs left out of the preparing step: vertex shaders paired only with {} pixel-input cover shader(s) (vertex output padding, not programs the game draws; DM_VK_PSO_PREP_COVER=0)",
                profile.dropped, profile.pairs, profile.covers
            ));
        }
        let learned_path = of(&list, ".programs2");
        let learned = Learned::new(&profile.programs, &slurp(&learned_path, false));

        // How far the lists were compiled into this cache file, for which library and lists
        let stamp = Stamp::read(&slurp(&of(&parts.path, ".done"), false));
        let (mut done, mut learned_main) = ((0, 0), 0);
        let total = found.main + found.shards;
        let keep = keep_most(cfg.map_or(640, |c| c.pso_parts_keep_mb), c.keep_set);
        let same = |s: &Stamp| s.library == pn_played_id() && s.profile == profile.id;
        let mut any = found.main > 0 || found.count > 0;
        let mut kept = false;
        if let Some(s) = stamp.filter(|s| any && same(s)) {
            done = (s.profile_done, s.learned_done);
            learned_main = s.learned_main();
        } else {
            // A cache of another library or list, or one whose stamp is gone, is kept: the driver keys the parts by their
            // shaders' bytes and state, so the lists are walked again and the parts of unchanged shaders are found in it
            // (a fraction of a millisecond each against 10-22 ms). Every update of the app changes the library, and each
            // one prepared every program again: Tears of the Kingdom's 20,016 in 303 s. Over DM_VK_PSO_PARTS_KEEP_MB it
            // starts empty, so stale parts cannot pile up toward the limit of a file that is read
            kept = any && total <= keep;
            any = kept;
        }
        if !any {
            parts.start_empty();
            if !parts.path.is_empty() {
                _ = std::fs::remove_file(format!("{}.tier1_ok", parts.path));
            }
            (found.main, found.shards, found.count) = (0, 0, 0);
        }
        if kept {
            log(&format!(
                "shader parts cache {} ({total} bytes, {} shard(s)) is of another shader library or list, or its stamp is gone: kept, the lists are walked again; the parts of unchanged shaders are found in it, not compiled (over DM_VK_PSO_PARTS_KEEP_MB it starts empty)",
                parts.path, found.count
            ));
        } else if total > keep && !any {
            log(&format!(
                "shader parts cache {} ({:.1} MiB) exceeded {:.0} MiB cap on stamp mismatch: rebuilding cleanly",
                parts.path,
                total as f64 / 1048576.0,
                keep as f64 / 1048576.0
            ));
        }
        // (the last run's depth mode holds whatever the cache)
        let depth_zero = match stamp {
            Some(s) => s.depth_zero != 0,
            None => first_depth_mode(cfg.map_or(-1, |c| c.pso_prep_depth0), &list, &c),
        };
        done.0 = done.0.min(profile.programs.len() as u32);
        done.1 = done.1.min(learned.programs.len() as u32);

        let start = parts.open(found.main > 0, c.total_mb, c.panvk);
        if start.main == 0 && found.count == 0 {
            done = (0, 0);
            parts.no_stamp();
        }
        // (the stamp first: it is not to say that all is prepared while they are looked through. With no room for it all
        // stays as it is)
        let none = Stamp::new(pn_played_id(), profile.id, (0, 0), 0, depth_zero);
        if start.unknown
            && !shard_idx::begun()
            && done != (0, 0)
            && cfg.is_none_or(|c| c.pso_prep != 0)
            && write_whole(&of(&parts.path, ".done"), none.bytes())
        {
            log(&format!(
                "shader parts cache: what is in some of the {} shard(s) is not in the index (an earlier version's, or its file is gone): the lists are walked again to find it",
                found.count
            ));
            (done, learned_main) = ((0, 0), 0);
        }
        // the parts the last runs compiled while the game ran. A delta that does not read or merge: the learned programs it
        // held count as not prepared, so this start prepares them again
        match start.delta {
            Delta::Merged(n) => {
                changed();
                learned_main = done.1;
                log(&format!(
                    "shader parts cache: {n} bytes compiled in earlier runs' play ({}.delta) merged",
                    parts.path
                ));
            }
            Delta::Lost(n) if done.1 > learned_main => {
                log(&format!(
                    "shader parts cache: {}.delta {}: {} learned programs prepared again",
                    parts.path,
                    if n != 0 { "did not merge" } else { "is gone" },
                    done.1 - learned_main
                ));
                done.1 = learned_main;
            }
            _ => {}
        }
        log(&format!(
            "shader parts cache {}: {} bytes read (+{} shards, {:.1} MiB); programs: {} of the profile ({} prepared), {} set by the game in earlier runs ({} prepared){}{}",
            if parts.path.is_empty() {
                "(not kept)"
            } else {
                &parts.path
            },
            start.main,
            found.count,
            found.shards as f64 / 1048576.0,
            profile.programs.len(),
            done.0,
            learned.programs.len(),
            done.1,
            if start.any {
                ""
            } else {
                "; no cache made: the parts go into the pipelines' cache"
            },
            if c.all {
                ""
            } else {
                "; under 10000 MiB of memory: only the programs whose draws missed are prepared, not the profile's lists"
            }
        ));
        Self {
            c,
            profile,
            learned: Mutex::new(learned),
            learned_path,
            profile_done: AtomicU32::new(done.0),
            learned_done: AtomicU32::new(done.1),
            learned_main: AtomicU32::new(learned_main),
            depth_zero: AtomicBool::new(depth_zero),
            cache: parts,
            saves: Mutex::default(),
            sharding: AtomicBool::new(false),
            due: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            idle: Mutex::default(),
            counts: Counts::default(),
        }
    }

    pub fn learned(&self) -> MutexGuard<'_, Learned> {
        self.learned.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn learned_count(&self) -> u32 {
        self.learned().programs.len() as u32
    }

    pub fn classic(&self) -> bool {
        // SAFETY: the host's function, here and below.
        self.c.classic.is_some_and(|f| unsafe { f() })
    }

    pub fn save_learned(&self) {
        if self.learned_path.is_empty() {
            return;
        }
        let Some((file, n)) = self.learned().unsaved() else {
            return;
        };
        if write_whole(&self.learned_path, &file) {
            self.learned().saved(n);
        }
    }

    fn stamp(&self, in_game: bool) -> Stamp {
        let done = (
            self.profile_done.load(SeqCst),
            self.learned_done.load(SeqCst),
        );
        let main = if in_game {
            self.learned_main.load(SeqCst)
        } else {
            done.1
        };
        let depth_zero = self.depth_zero.load(SeqCst);
        Stamp::new(pn_played_id(), self.profile.id, done, main, depth_zero)
    }

    fn write_stamp(&self, s: &Stamp) -> bool {
        let path = &self.cache.path;
        !path.is_empty() && write_whole(&format!("{path}.done"), s.bytes())
    }

    pub fn sharding(&self) -> bool {
        self.sharding.load(SeqCst)
    }

    pub fn set_sharding(&self, on: bool) {
        self.sharding.store(on, SeqCst);
    }

    fn tier1_ok_path(&self) -> String {
        if self.cache.path.is_empty() {
            String::new()
        } else {
            format!("{}.tier1_ok", self.cache.path)
        }
    }

    pub fn tier1_ok_valid(&self) -> bool {
        let path = self.tier1_ok_path();
        if path.is_empty() {
            return false;
        }
        let bytes = slurp(&path, false);
        tier1_ok_matches(
            &bytes,
            pn_played_id(),
            self.profile.id,
            self.depth_zero.load(SeqCst),
        )
    }

    pub fn write_tier1_ok(&self) -> bool {
        let path = self.tier1_ok_path();
        let lib = pn_played_id();
        if path.is_empty() || lib == 0 {
            return false;
        }
        write_whole(
            &path,
            &encode_tier1_ok(lib, self.profile.id, self.depth_zero.load(SeqCst)),
        )
    }

    pub fn clear_tier1_ok(&self) {
        let path = self.tier1_ok_path();
        if !path.is_empty() {
            _ = std::fs::remove_file(path);
        }
    }

    /// The shards hold what is done now: the stamp says so.
    pub fn stamp_shards(&self) -> bool {
        let written = self.write_stamp(&self.stamp(false));
        if written {
            self.learned_main
                .store(self.learned_done.load(SeqCst), SeqCst);
        }
        written
    }

    /// The parts' cache, its stamp and the learned programs to their files: `now`, or when parts were made since and the
    /// last save is a while ago.
    fn save(&self, host: &Host, now: bool) {
        let mut saves = self.saves.lock().unwrap_or_else(PoisonError::into_inner);
        let t = host.now();
        self.save_learned();
        let in_game = self.cache.in_game();
        let made = compiled();
        if (!in_game && self.sharding()) || self.cache.path.is_empty() || made == saves.made {
            return;
        }
        // (the copy holds the driver's cache for all its bytes: a fetch on the frame path waited 78 ms for one of 250 MB.
        // Once the game runs only the run's own is copied and written, which is small)
        let wait = if in_game { 60 } else { 600 } * 1_000_000_000;
        if !now && t - saves.at < wait {
            return;
        }
        if !self.cache.ready() {
            return;
        }
        saves.at = t;
        let stamp = self.stamp(in_game); // (made before the copy: no more than that holds)
        if let Some((n, path)) = self.cache.save(|| self.write_stamp(&stamp)) {
            saves.made = made;
            if !in_game {
                self.learned_main.store(stamp.learned_done, SeqCst);
            }
            log(&format!(
                "shader parts cache: {n} bytes written to {path} ({} of the profile's programs and {} of the game's own prepared), {:.0} ms",
                stamp.profile_done,
                stamp.learned_done,
                (host.now() - t) as f64 / 1e6
            ));
        }
    }

    /// The game starts.
    pub fn begin_game(&self, host: &Host) {
        static UNWRITTEN: Few = Few::new();
        if !self.cache.any() || self.cache.path.is_empty() {
            return;
        }
        if self.cache.owes() {
            if pn_prep_gone_any() {
                _ = patiently(save_alone); // (one given up may be in the main cache)
            } else {
                cache::alone(|| self.save(host, true));
            }
        }
        // (the next save of a delta would replace the one that is not in the main file: one cache this run)
        if self.cache.owes() {
            if UNWRITTEN.within(repeat()) {
                red("shader parts cache: the main file was not written: no in-game cache this run");
            }
            return;
        }
        if host.cfg().is_some_and(|c| !c.pso.pso_parts_delta) || !self.cache.begin_game() {
            return;
        }
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        (idle.began, idle.since) = (host.now(), host.now());
        idle.asked = asked();
    }

    /// Gives the caches that are only read back when no draw has looked for a part for a while.
    fn reclaim(&self, host: &Host, now: u64) {
        const S: u64 = 1_000_000_000;
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.c.reclaim || now.saturating_sub(idle.checked) < 5 * S {
            return;
        }
        idle.checked = now;
        if idle.began == 0 || self.busy.load(SeqCst) {
            return;
        }
        if !self.cache.holds_much() || now.saturating_sub(idle.began) < 60 * S {
            return;
        }
        let asked = asked();
        if asked != idle.asked {
            (idle.asked, idle.since) = (asked, now);
            return;
        }
        let available = host.available_mb();
        let short = (1..2048).contains(&available);
        if now.saturating_sub(idle.since) < if short { 15 } else { 30 } * S {
            return;
        }
        if let Some((bytes, open)) = self.cache.let_go() {
            log(&format!(
                "shader parts cache: reclaimed {:.1} MiB ({open} shard cache(s)) after {:.0}s idle (avail {available} MiB; delta cache active)",
                bytes as f64 / 1048576.0,
                (now - idle.since) as f64 / 1e9
            ));
        }
    }

    /// The shader parts of one program compiled into the driver's cache, or found there; false: not a program of this kind
    /// (a missing shader, mesh, compute) or refused. `preparing`: by the preparing step, which drops the modules.
    pub fn make(&self, host: &Host, p: &Program, preparing: bool) -> bool {
        let Some(shaders) = self.shaders(p) else {
            return false;
        };
        let held = shaders.iter().flatten().filter(|_| preparing);
        held.clone().for_each(|s| pn_vkb_modules_hold(s.modules));
        let drawn = shaders[VERTEX].is_some() && shaders[COMPUTE..].iter().all(Option::is_none);
        let made = drawn
            .then(|| host.c.ahead.layout(&shaders, false))
            .flatten()
            .zip(p.key(!self.depth_zero.load(SeqCst), host.c.ahead.static_input))
            .is_some_and(|(layout, key)| make::prepare(host, !preparing, shaders, &layout, &key));
        for s in held {
            // SAFETY: held above.
            unsafe { pn_vkb_modules_release(s.modules) };
        }
        made
    }

    fn shaders(&self, p: &Program) -> Option<Shaders<'static>> {
        let mut out = [null(); 8];
        let count = p.count.into();
        // SAFETY: the host's function, as many keys, room for the stages; its shaders live as long as the process.
        unsafe {
            (count != 0 && self.c.shaders?(p.stages.as_ptr(), count, out.as_mut_ptr()))
                .then(|| out.map(|s: *const PnVkbPipelineShader| s.as_ref()))
        }
    }

    /// The game's depth mode picks the vertex shaders' entry: parts made for the other one are of no use, so the lists are
    /// prepared again.
    fn follow_depth_mode(&self) {
        // SAFETY: the host's function.
        let now = self.c.depth_zero.is_some_and(|f| unsafe { f() });
        if self.depth_zero.swap(now, SeqCst) != now {
            self.profile_done.store(0, SeqCst);
            self.learned_done.store(0, SeqCst);
            changed();
            log(&format!(
                "shader parts: the game's depth mode ({}) is not the one they were prepared for: prepared again at the next start",
                depth_name(now)
            ));
        }
    }

    /// Whether programs are compiled in the background now: 0 not, 1 with pauses, 2 one after another. (Not with classic
    /// render passes, whose parts need a render pass: upstream #3127.) One rule for the wait and the work, or the thread
    /// spins on a phone with little memory.
    fn mode(&self, host: &Host) -> i32 {
        let set = host.live().map_or(1, |l| l.pso_prefetch_mode.load(Relaxed));
        if !host.links() || !self.cache.ready() || self.classic() || slow_parts::whole() {
            return 0;
        }
        prewarm_prefetch_mode_for_ram(set, self.c.prefetch_set, self.c.total_mb)
    }

    /// Learns the programs that wait: all at once, so the file never lacks one when the run ends early.
    fn learn(&self) {
        let waiting = std::mem::take(&mut *QUEUE.lock());
        if waiting.is_empty() {
            return;
        }
        self.follow_depth_mode();
        let mut learned = self.learned();
        let new = waiting.into_iter().filter(|p| learned.add(*p)).count();
        self.counts.new.fetch_add(new as u64, Relaxed);
    }

    /// Sleeps between two programs ([`pause_us`]).
    fn rest(&self, host: &Host, took: u64, left: u32) {
        let end = host.now() + pause_us(took, left) * 1000;
        loop {
            self.learn();
            host.pause(true);
            let now = host.now();
            if now >= end {
                break;
            }
            sleep(Duration::from_micros(((end - now) / 1000).clamp(1, 10_000)));
        }
    }

    /// One turn of the background thread.
    fn turn(&self, host: &'static Host) {
        host.pause(true);
        let mut waiting = QUEUE.lock();
        while waiting.is_empty() {
            let n = self.learned_count();
            if self.mode(host) != 0 && self.learned_done.load(SeqCst) < n {
                break;
            }
            waiting = QUEUE
                .moved
                .wait(waiting)
                .unwrap_or_else(PoisonError::into_inner);
        }
        drop(waiting);
        self.learn();
        let mode = self.mode(host);
        if mode == 0 || self.learned_done.load(SeqCst) >= self.learned_count() {
            return;
        }
        // the draws' pipelines, their optimized twins and the list made ahead go first
        while pn_vkb_missing() > 0 || pn_vkb_twins() > 0 || super::prewarm::running() {
            self.learn();
            sleep(Duration::from_millis(5));
            host.pause(true);
        }
        self.learn();
        let at = self.learned_done.load(SeqCst);
        let Some(p) = self.learned().programs.get(at as usize).copied() else {
            return;
        };
        self.busy.store(true, SeqCst);
        let since = host.now();
        // SAFETY: no abort flag.
        let token = unsafe { pn_vkb_gate_enter(false, false, null()) };
        one(|| {
            let made = self.make(host, &p, false);
            self.counts.made.fetch_add(made.into(), Relaxed);
        });
        pn_vkb_gate_leave(token);
        self.busy.store(false, SeqCst);
        let took = host.now() - since;
        self.counts.ns.fetch_add(took, Relaxed);
        // (0 again if the depth mode changed meanwhile)
        _ = self
            .learned_done
            .compare_exchange(at, at + 1, SeqCst, SeqCst);
        let idle = QUEUE.lock().is_empty();
        let n = self.learned_count();
        if idle && at + 1 >= n {
            self.due.store(true, SeqCst);
        } else if mode == 1 {
            self.rest(host, took, n.saturating_sub(at + 1));
        }
    }

    /// A draw found a shader part missing: by what the lists held of it, the first 60 said.
    fn note_missing(&self, stages: &[u64], shaders: &Shaders, key: &Key) {
        let k = &key.state;
        let known = {
            let learned = self.learned();
            learned.knows(&Program::of(stages.iter().map(|s| s.to_be_bytes())))
        };
        let textures = k.tex_u.iter().chain(&k.tex_s).any(|t| *t != 0);
        let [variant, alpha, a2c, clamp, poly, patch] = [
            k.fs_variant,
            k.alpha_func,
            k.a2c,
            k.depth_clamp,
            k.poly_mode,
            k.patch_cp,
        ];
        let other = [variant, alpha, a2c, clamp, poly, patch]
            .iter()
            .any(|x| *x != 0)
            || k.samples > 1
            || k.vin_u | k.vin_s != 0
            || textures;
        let c = &self.counts;
        let by = match (known, other) {
            (false, _) => &c.unlisted,
            (true, true) => &c.otherwise,
            (true, false) => &c.listed,
        };
        by.fetch_add(1, Relaxed);
        if c.unready.fetch_add(1, Relaxed) < 60 && !self.classic() {
            let pending = (self.profile_done.load(SeqCst) as usize) < self.profile.programs.len()
                || self.learned_done.load(SeqCst) < self.learned_count();
            log(&format!(
                "shader parts: not in the cache for vertex {:016x} pixel {:016x} ({} stages; program {}): variant {variant} alpha {alpha} a2c {a2c} samples {} clamp {clamp} poly {poly} gl {} vin {:x}/{:x} tex {} gs {}",
                key_of(shaders[VERTEX]),
                key_of(shaders[PIXEL]),
                stages.len(),
                match (known, pending) {
                    (false, _) => "not in the lists",
                    (true, true) => "in the lists, not yet prepared",
                    (true, false) => "in the lists",
                },
                k.samples,
                k.gl_depth,
                k.vin_u,
                k.vin_s,
                i32::from(textures),
                k.gs_fx
            ));
        }
    }

    fn line(&self) -> Option<String> {
        let c = &self.counts;
        let set = SET.load(Relaxed);
        let [new, made, ns, unready, unlisted, otherwise, listed] = [
            &c.new,
            &c.made,
            &c.ns,
            &c.unready,
            &c.unlisted,
            &c.otherwise,
            &c.listed,
        ]
        .map(|x| x.load(Relaxed));
        let s = *STATS.lock();
        if set | s.frame_links | unready == 0 {
            return None;
        }
        let ms = |ns: u64| ns as f64 / 1e6;
        Some(format!(
            "shader parts: {} programs of the profile ({} prepared), {set} set by the game, {new} of them new to the lists ({made} compiled in the background, {:.0} ms); pipelines linked on the frame path {} ({:.1} ms in all, longest {:.2} ms), misses the cache had no parts for {unready}; parts fetched from the cache {}, not there {} ({:.1} ms in all, longest {:.2} ms; missing: pre-rasterization {}, fragment shader {}); misses by the lists: program in none {unlisted}, listed with another state {otherwise}, listed as drawn {listed}; pipeline states filled on the frame path {} ({:.1} ms in all, longest {:.2} ms)",
            self.profile.programs.len(),
            self.profile_done.load(SeqCst),
            ms(ns),
            s.frame_links,
            ms(s.frame_link_ns),
            ms(s.frame_link_max_ns),
            s.fetched,
            s.missed,
            ms(s.fetched_ns),
            ms(s.fetched_max_ns),
            s.missed_vertex,
            s.missed_pixel,
            s.described,
            ms(s.described_ns),
            ms(s.described_max_ns)
        ))
    }
}

/// The pause after a program that took so many ns while so many are left: three to four times as long.
fn pause_us(took: u64, left: u32) -> u64 {
    let (times, least, most) = if left > 64 {
        (4, 20_000, 150_000)
    } else {
        (3, 5_000, 100_000)
    };
    (took / 1000 * times).clamp(least, most)
}

/// How many bytes of another library's or list's parts are kept: 192 MiB at most unless the player says.
fn keep_most(mb: u32, set: bool) -> usize {
    let mb = if set { mb } else { mb.min(192) };
    (mb as usize) << 20
}

/// Marker `<parts>.tier1_ok`: magic + `(library_id, profile_id, depth_zero)`.
const TIER1_OK_MAGIC: u64 = 0x324b_4f31_5245_4954; // "TIER1OK2"
const TIER1_OK_LEN: usize = 25;

pub fn encode_tier1_ok(library: u64, profile: u64, depth_zero: bool) -> [u8; TIER1_OK_LEN] {
    let mut buf = [0u8; TIER1_OK_LEN];
    buf[0..8].copy_from_slice(&TIER1_OK_MAGIC.to_le_bytes());
    buf[8..16].copy_from_slice(&library.to_le_bytes());
    buf[16..24].copy_from_slice(&profile.to_le_bytes());
    buf[24] = u8::from(depth_zero);
    buf
}

pub fn decode_tier1_ok(bytes: &[u8]) -> Option<(u64, u64, bool)> {
    if bytes.len() != TIER1_OK_LEN {
        return None;
    }
    let magic = u64::from_le_bytes(bytes[0..8].try_into().ok()?);
    if magic != TIER1_OK_MAGIC {
        return None;
    }
    let library = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
    let profile = u64::from_le_bytes(bytes[16..24].try_into().ok()?);
    let depth_zero = match bytes[24] {
        0 => false,
        1 => true,
        _ => return None,
    };
    Some((library, profile, depth_zero))
}

pub fn tier1_ok_matches(bytes: &[u8], library: u64, profile: u64, depth_zero: bool) -> bool {
    library != 0 && decode_tier1_ok(bytes) == Some((library, profile, depth_zero))
}

fn depth_name(zero: bool) -> &'static str {
    if zero { "near = 0" } else { "near = -w" }
}

/// The depth mode a first start prepares for, before any run has said it: parts for the other one are thrown away when the
/// game sets its own (Hyrule Warriors: Age of Calamity: 3,441 programs prepared in 77 s for nothing). By `DM_VK_PSO_PREP_DEPTH0`,
/// this device's prewarm list, the profile's seed, its `depth_mode`, else the mode of 18 of the 24 seeded games.
fn first_depth_mode(set: i32, list: &str, c: &PnVkbProgramsHost) -> bool {
    let seed = || match c.seed.is_null() {
        true => -1,
        // SAFETY: the seed's bytes, which live as long as the process.
        false => prewarm::depth_zero(unsafe { std::slice::from_raw_parts(c.seed, c.seed_len) }),
    };
    let named = |x: i32, why| (x >= 0).then_some((x != 0, why));
    let (zero, why) = named(set, "DM_VK_PSO_PREP_DEPTH0")
        .or_else(|| named(prewarm::depth_zero(&slurp(list, false)), "this device's prewarm list"))
        .or_else(|| named(seed(), "the profile's seed"))
        .or(match c.depth_mode {
            0 => None,
            2 => Some((true, "the profile's depth_mode zero")),
            _ => Some((false, "the profile's depth_mode gl")),
        })
        .unwrap_or((true, "no list or seed says: near = 0, the mode of 18 of the 24 seeded games; DM_VK_PSO_PREP_DEPTH0=0 for near = -w"));
    log(&format!(
        "shader parts: prepared for depth mode {} ({why})",
        depth_name(zero)
    ));
    zero
}

/// The parts the frame path has looked for.
fn asked() -> u64 {
    let s = STATS.lock();
    s.fetched + s.missed
}

/// Programs that wait to be learned, for the background thread.
struct Queue {
    waiting: Mutex<Vec<Program>>,
    moved: Condvar,
    /// 0: there is no thread yet, 1: it runs, 2: there can be none.
    thread: AtomicI32,
}

static QUEUE: Queue = Queue {
    waiting: Mutex::new(Vec::new()),
    moved: Condvar::new(),
    thread: AtomicI32::new(0),
};

impl Queue {
    fn lock(&self) -> MutexGuard<'_, Vec<Program>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `ready`: whether the device is there and the lists are open, which it sees to.
    fn push(&self, p: Program, ready: unsafe extern "C" fn() -> bool) {
        if self.thread.compare_exchange(0, 1, SeqCst, SeqCst).is_ok() {
            let thread = std::thread::Builder::new().name("vk-psopre".into());
            if thread.spawn(move || background(ready)).is_err() {
                self.thread.store(2, SeqCst);
            }
        }
        if self.thread.load(SeqCst) == 1 {
            self.lock().push(p);
            self.moved.notify_one();
        }
    }
}

fn background(ready: unsafe extern "C" fn() -> bool) {
    // SAFETY: the host's function. (A program can be set before the device is there)
    while !unsafe { ready() } {
        sleep(Duration::from_millis(50));
    }
    let (Some(host), Some(programs)) = (host(), programs()) else {
        QUEUE.thread.store(2, SeqCst);
        QUEUE.lock().clear();
        return;
    };
    if let Some(f) = host.c.thread {
        // SAFETY: the host's function.
        unsafe { f(c"vk-psopre".as_ptr()) };
    }
    stay_back();
    loop {
        one(|| programs.turn(host));
    }
}

unsafe extern "C" fn open_already() -> bool {
    true
}

/// A draw found a shader part missing in the caches. Its program goes into the learned list with the state its parts are
/// told apart by, so the next start prepares it.
pub fn missing(shaders: &Shaders, key: &Key) {
    let Some(programs) = programs() else { return };
    let stages: Vec<u64> = shaders.iter().flatten().map(|s| s.key()).collect();
    if let Some(p) = Program::of_draw(&stages, &key.state) {
        QUEUE.push(p, open_already);
    }
    programs.note_missing(&stages[..stages.len().min(STAGES)], shaders, key);
}

/// Whether the background thread compiled what is to be saved.
pub fn due() -> bool {
    programs().is_some_and(|p| p.due.load(SeqCst))
}

/// See [`Programs::save`].
pub fn save(now: bool) {
    if let (Some(host), Some(p)) = (host(), programs()) {
        let due = p.due.swap(false, SeqCst);
        p.save(host, now || due);
    }
}

/// See [`Programs::save`]: now, while nothing else is saved.
pub fn save_alone() {
    cache::alone(|| save(true));
}

/// See [`Programs::reclaim`].
pub fn reclaim(now: u64) {
    if let (Some(host), Some(p)) = (host(), programs()) {
        p.reclaim(host, now);
    }
}

/// Reads the lists and the parts' caches, once, after the pipelines' cache and before any thread compiles.
///
/// # Safety
/// `host` is readable and as [`PnVkbProgramsHost`] says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_programs_open(host: *const PnVkbProgramsHost) {
    let Some(own) = make::host().filter(|h| h.c.parts) else {
        return;
    };
    // SAFETY: per contract.
    let c = unsafe { *host };
    one(|| {
        slow_parts::recall(own);
        PROGRAMS.get_or_init(|| Programs::new(own, c));
    });
}

/// The game set a program of these `count` stage keys. From its threads: nothing else is done here. `ready`: whether the
/// device is there and the lists are open, which it sees to.
///
/// # Safety
/// `stages` points to that many keys, `ready` is callable from any thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_program_set(
    stages: *const [u8; 8],
    count: u32,
    ready: unsafe extern "C" fn() -> bool,
) {
    if count == 0 || count as usize > STAGES {
        return;
    }
    // SAFETY: per contract.
    let stages = unsafe { std::slice::from_raw_parts(stages, count as usize) };
    one(|| {
        SET.fetch_add(1, Relaxed);
        QUEUE.push(Program::of(stages.iter().copied()), ready);
    });
}

/// The line of the shader parts and the frame path's links, "" while there is nothing to say.
///
/// # Safety
/// `out` points to `n` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_programs_line(out: *mut c_char, n: usize) {
    let line = programs().and_then(Programs::line).unwrap_or_default();
    // SAFETY: per contract.
    unsafe { super::workers::put(&line, out, n) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_compile_is_followed_by_a_long_pause() {
        let ms = |ms: u64, left| pause_us(ms * 1_000_000, left);
        assert_eq!(
            [ms(0, 10), ms(10, 10), ms(50, 64)],
            [5_000, 30_000, 100_000]
        );
        assert_eq!(
            [ms(0, 65), ms(10, 65), ms(50, 100)],
            [20_000, 40_000, 150_000]
        );
    }

    #[test]
    fn stale_parts_are_kept_up_to_192_mib_unless_the_player_says() {
        assert_eq!(keep_most(640, false), 192 << 20);
        assert_eq!(keep_most(100, false), 100 << 20);
        assert_eq!(keep_most(640, true), 640 << 20);
        assert_eq!(keep_most(0, true), 0);
    }

    #[test]
    fn tier1_ok_marker_round_trips_and_invalidates_on_mismatch() {
        let bytes = encode_tier1_ok(0x1122_3344_5566_7788, 0x99aa_bbcc_ddee_ff00, true);
        assert_eq!(
            decode_tier1_ok(&bytes),
            Some((0x1122_3344_5566_7788, 0x99aa_bbcc_ddee_ff00, true))
        );
        assert!(tier1_ok_matches(
            &bytes,
            0x1122_3344_5566_7788,
            0x99aa_bbcc_ddee_ff00,
            true
        ));
        assert!(!tier1_ok_matches(
            &bytes,
            0x1122_3344_5566_7788,
            0x99aa_bbcc_ddee_ff00,
            false
        ));
        assert!(!tier1_ok_matches(
            &bytes,
            0x1122,
            0x99aa_bbcc_ddee_ff00,
            true
        ));
        assert!(!tier1_ok_matches(
            &bytes,
            0x1122_3344_5566_7788,
            0x1234,
            true
        ));
        assert!(!tier1_ok_matches(&encode_tier1_ok(0, 1, true), 0, 1, true));
        assert_eq!(decode_tier1_ok(&bytes[..8]), None);
        let mut corrupt = bytes;
        corrupt[24] = 2;
        assert_eq!(decode_tier1_ok(&corrupt), None);
        let mut bad_magic = bytes;
        bad_magic[0] ^= 0xff;
        assert_eq!(decode_tier1_ok(&bad_magic), None);
    }
}
