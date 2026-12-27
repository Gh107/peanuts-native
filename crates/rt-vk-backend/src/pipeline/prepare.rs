// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The preparing step: before the game's code runs, behind the launcher's "Preparing shaders", the shader parts of the
//! programs the lists have and the cache lacks ([`super::programs`]) are compiled on a few threads. Once per driver and
//! shader library, minutes for a large game (Super Mario Odyssey: 20,741 pairs).
//!
//! What is done goes into a shard at a time ([`super::parts_cache`]), whose stamp says up to where: a step that is stopped,
//! by the player, by low memory or by the system, goes on from there at the next start. The memory it may take is
//! `rt_pso::prep_guard`'s budget, asked every second or 16 programs; the program each thread is at is on record
//! (`<parts>.inflight`), and one that a run ended in is left out.
//!
//! Play anyway: a thread ends once the program it is at is made, and the step waits for that: a single large shader takes
//! 40 s of it in Super Mario Odyssey. Leaving that thread to finish beside the game's start was tried (2026-11-20): the
//! game crashed in its own code in one of two starts. Only a thread past `DM_VK_PSO_PREP_STUCK_S` is left so
//! ([`pn_prep_gone`]): the step goes on without it and keeps what the others make.
//!
//! A driver may keep nothing of what it makes here: Samsung's 25.3.17 had 52 bytes after 14,603 programs and 277 s, and made
//! each part again when a draw asked for it. Where that is known to happen (`PnBackendDefaults.parts_unsure`) the step looks
//! after its first programs, before the launcher shows it, and with nothing kept it ends and counts as done. (Not where a
//! file of an earlier start has parts.)

use super::driver::log;
use super::make::{Host, host, repeat};
use super::modmap;
use super::modules::pn_vkb_modules_allow_drop;
use super::parts::PARTS;
use super::parts_cache::{Written, patiently, purge};
use super::programs::{Programs, programs};
use super::shaders::drop_modules;
use super::slow_parts;
use super::startup::{self, BUILDS};
use rt_pso::module::host::Few;
use rt_pso::played::pn_played_advise_drop;
use rt_pso::prep_guard::*;
use rt_pso::programs::Program;
use rt_pso::pso_gate::{PN_PSO_GATE_MAPS_BUDGET_PCT, pn_pso_prep_low_mem, prep_maps_full};
use rt_pso::shard_idx;
use std::ffi::c_int;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Mutex, PoisonError};
use std::thread::{JoinHandle, sleep};
use std::time::Duration;

const THREADS: usize = PN_PREP_SLOTS;
/// At no program.
const NONE: u32 = u32::MAX;
const PAUSE: Duration = Duration::from_millis(200);
const SECOND: u64 = 1_000_000_000;
/// After as many programs it is looked whether the driver keeps their parts.
const SURE: u64 = 16;
/// A cache with no more bytes than these holds none: its header and some of the driver's own. (A part takes thousands.)
const NOTHING: usize = 1024;

/// Tier 1 milestone target when Phase 2 runs without a seed list.
fn tier1_target(profile_len: usize, learned_len: usize) -> u32 {
    if profile_len == 0 {
        return learned_len as u32;
    }
    let share = (profile_len / 8).clamp(256, 2048);
    (learned_len + share).min(profile_len + learned_len) as u32
}

/// Whether a cache of `bytes` that parts were compiled into has none of them. Not of one the driver says nothing of, or
/// less than a header: nobody knows then.
fn keeps_none(bytes: Option<usize>) -> bool {
    bytes.is_some_and(|n| (32..=NOTHING).contains(&n))
}

/// One thread's place in the step.
#[derive(Default)]
struct Place {
    /// The program it is at, [`NONE`]: at none.
    at: AtomicU32,
    /// It is to end after its program, so that a new one takes its place: the driver's memory for a thread goes with it.
    renew: AtomicBool,
    ended: AtomicBool,
}

impl Place {
    fn start(&self) {
        self.at.store(NONE, SeqCst);
        self.renew.store(false, SeqCst);
        self.ended.store(false, SeqCst);
    }

    fn end(&self) {
        self.at.store(NONE, SeqCst);
        self.ended.store(true, SeqCst);
    }
}

struct Step {
    host: &'static Host,
    programs: &'static Programs,
    /// What is to be prepared: the profile's programs from here on, then these learned ones.
    profile: &'static [Program],
    learned: Vec<Program>,
    /// How many of both lists were prepared before.
    before: (u32, u32),
    total: u32,
    /// Tier 1 milestone inside Phase 2 when Phase 1 did not already mark ready.
    tier1_target: u32,
    most_threads: u32,
    next: AtomicU32,
    /// Held while a program is given to a thread: the lowest one not done is known then.
    claims: Mutex<()>,
    /// The first program a thread left unmade when the step was stopped; those before it are all made.
    left: AtomicU32,
    places: [Place; THREADS],
    /// How many threads may work; all of them wait.
    target: AtomicI32,
    waits: AtomicBool,
    low_memory: AtomicBool,
    /// The driver keeps nothing of what is made here.
    unkept: AtomicBool,
    /// The launcher shows the step: its programs count there.
    shown: AtomicBool,
    /// A shard could not be written: what was persisted before stays the last word.
    failed: AtomicBool,
    since_purge: AtomicU32,
    since_renewal: AtomicU32,
    in_shard: AtomicU32,
    since_look: AtomicU32,
    shard_bytes: AtomicU64,
    shard_peak: AtomicU64,
    made: AtomicU64,
    /// In under 3 ms: found in the driver's cache.
    quick: AtomicU64,
    without: AtomicU64,
    left_out: AtomicU32,
    ns: AtomicU64,
    purges: AtomicU64,
    renewed: AtomicU64,
    shards: AtomicU64,
}

/// `RssAnon` of this process in MiB, 0: not known.
fn held_mb() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find_map(|l| l.strip_prefix("RssAnon:"));
    let kb = line.and_then(|l| l.split_whitespace().next()?.parse::<u64>().ok());
    kb.unwrap_or(0) >> 10
}

/// Whether the thread at place `i` is among the first `target` ones: one that was given up leaves its turn to the next.
fn works(i: usize, target: i32, gone: impl Fn(usize) -> bool) -> bool {
    ((0..i).filter(|i| !gone(*i)).count() as i32) < target
}

impl Step {
    fn program(&self, i: u32) -> &Program {
        let i = i as usize;
        self.profile
            .get(i)
            .unwrap_or_else(|| &self.learned[i - self.profile.len()])
    }

    fn stopped(&self) -> bool {
        BUILDS.skipped()
            || self.low_memory.load(SeqCst)
            || self.unkept.load(SeqCst)
            || PARTS.off.load(SeqCst)
    }

    /// The launcher shows the step from now on, with what is left of it.
    fn show(&self) {
        if self.shown.load(SeqCst) {
            return;
        }
        let done = self.made.load(SeqCst) + self.without.load(SeqCst);
        let done = done as u32 + self.left_out.load(SeqCst);
        let remaining = self.total.saturating_sub(done);
        startup::begin_tier2(remaining, self.most_threads);
        if !startup::ready_to_play() {
            startup::set_tier1_total(self.tier1_target);
        }
        self.shown.store(true, SeqCst);
    }

    /// One more program is done.
    fn count(&self) {
        if self.shown.load(SeqCst) {
            startup::step();
        }
        if startup::prewarm_v2() && !startup::ready_to_play() && self.tier1_target > 0 {
            let done = (self.made.load(SeqCst) + self.without.load(SeqCst)) as u32
                + self.left_out.load(SeqCst);
            startup::update_tier1_done(done);
            if done >= self.tier1_target
                && let Some(elapsed_s) =
                    startup::mark_tier1_ready(done.min(self.tier1_target), self.tier1_target)
            {
                log(&format!(
                    "preparing shaders: Tier 1 ready ({}/{}) in {elapsed_s:.1} s: ready to play",
                    done.min(self.tier1_target),
                    self.tier1_target
                ));
            }
        }
    }

    /// Whether the driver keeps the parts it made so far, None: too few to tell.
    fn keeps(&self) -> Option<bool> {
        let made = self.made.load(SeqCst);
        if made < SURE {
            return None;
        }
        let bytes = self.programs.cache.filled();
        // (the shards before this one too: it may have begun just now)
        let bytes = bytes.map(|n| n.max(self.shard_peak.load(SeqCst) as usize));
        let none = self.programs.sharding() && keeps_none(bytes);
        if none {
            log(&format!(
                "preparing shaders: the driver keeps nothing of the parts it makes ({} bytes after {made} programs): left out from here on, a draw's are made when it comes (DM_VK_PSO_PREP=2: all are prepared)",
                bytes.unwrap_or(0)
            ));
        }
        Some(!none)
    }

    /// Whether the thread at place `i` is one of those that may work now.
    fn may_work(&self, i: usize) -> bool {
        works(i, self.target.load(SeqCst), Crew::gone)
    }

    fn all_taken(&self) -> bool {
        self.next.load(SeqCst) >= self.total
    }

    /// The least memory left free, in MiB.
    fn floor(&self) -> u64 {
        let set = self
            .host
            .cfg()
            .map_or(1024, |c| c.pso.pso_prep_min_avail_mb);
        let skipped = if BUILDS.skipped() {
            self.programs.c.skip_floor_mb
        } else {
            0
        };
        u64::from(set).max(skipped)
    }

    /// The next program for the thread at `place`, None: there is none.
    fn claim(&self, place: &Place) -> Option<u32> {
        let (floor, available) = (self.floor(), self.host.available_mb());
        let low = pn_pso_prep_low_mem(available, floor);
        let _claims = self.claims.lock().unwrap_or_else(PoisonError::into_inner);
        let i = self.next.fetch_add(1, SeqCst);
        if i < self.total && low && !self.stopped() && !self.low_memory.swap(true, SeqCst) {
            log(&format!(
                "preparing shaders: MemAvailable {available} MiB, under {floor} MiB (DM_VK_PSO_PREP_MIN_AVAIL_MB): stopped before program {i}; the rest is prepared at the next start"
            ));
        }
        let taken = i < self.total && !self.stopped();
        if i < self.total && !taken {
            self.left.fetch_min(i, SeqCst);
        }
        place.at.store(if taken { i } else { NONE }, SeqCst);
        taken.then_some(i)
    }

    /// A thread of the step.
    fn work(&self, me: usize) {
        let place = &self.places[me];
        let id = me as c_int;
        loop {
            if self.stopped() {
                self.left.fetch_min(self.next.load(SeqCst), SeqCst);
                return place.end();
            }
            // (with none left it ends below: the step waits for that)
            let held = !self.may_work(me) || self.waits.load(SeqCst);
            if held && !self.all_taken() {
                place.at.store(NONE, SeqCst);
                sleep(PAUSE);
                continue;
            }
            if place.renew.swap(false, SeqCst) {
                return place.end();
            }
            let Some(i) = self.claim(place) else {
                return place.end();
            };
            let since = self.host.now();
            let p = self.program(i);
            let hash = p.hash();
            if pn_prep_skip(hash) {
                self.left_out.fetch_add(1, SeqCst);
                self.count();
                continue;
            }
            pn_prep_slot(id, hash);
            let make = || self.programs.make(self.host, p, true);
            let made = catch_unwind(AssertUnwindSafe(make)).unwrap_or(false);
            pn_prep_slot(id, 0);
            if pn_prep_gone(id) {
                // given up while it compiled: the step went on without this thread
                return place.ended.store(true, SeqCst);
            }
            let ns = self.host.now() - since;
            let count = if made { &self.made } else { &self.without };
            count.fetch_add(1, SeqCst);
            self.quick
                .fetch_add((made && ns < 3_000_000).into(), SeqCst);
            self.ns.fetch_add(ns, SeqCst);
            self.count();
            for n in [
                &self.since_purge,
                &self.since_renewal,
                &self.in_shard,
                &self.since_look,
            ] {
                n.fetch_add(1, SeqCst);
            }
            if place.renew.swap(false, SeqCst) {
                return place.end();
            }
            if i % 16 == 15 {
                // SAFETY: the host's function.
                let hot = self.programs.c.hot.is_some_and(|f| unsafe { f() });
                if hot || (1..1536).contains(&self.host.available_mb()) {
                    sleep(Duration::from_millis(20));
                }
            }
        }
    }

    fn start(&'static self, me: usize) -> Option<JoinHandle<()>> {
        self.places[me].start();
        let thread = std::thread::Builder::new().name(format!("vk-psoprep{me}"));
        let work = move || {
            if let Some(f) = self.host.c.thread {
                // SAFETY: the host's function.
                unsafe { f(c"vk-psoprep".as_ptr()) };
            }
            self.work(me);
        };
        thread.spawn(work).ok()
    }

    /// The first program that is not known to be done, of `up` threads.
    fn low(&self, up: usize) -> u32 {
        let _claims = self.claims.lock().unwrap_or_else(PoisonError::into_inner);
        let at = |(i, p): (usize, &Place)| match p.at.load(SeqCst) {
            NONE => None,
            _ if pn_prep_gone(i as c_int) => None,
            at => Some(at),
        };
        let places = self.places[..up].iter().enumerate();
        let next = self.next.load(SeqCst).min(self.left.load(SeqCst));
        places.filter_map(at).fold(next.min(self.total), u32::min)
    }

    /// The first `upto` programs of this step are in the cache.
    fn mark(&self, upto: u32) {
        let of_profile = self.profile.len() as u32;
        let done = (upto.min(of_profile), upto.saturating_sub(of_profile));
        let p = self.programs;
        p.profile_done.store(self.before.0 + done.0, SeqCst);
        p.learned_done.store(self.before.1 + done.1, SeqCst);
    }

    fn purge(&self) {
        purge();
        pn_played_advise_drop();
        self.purges.fetch_add(1, SeqCst);
    }

    /// Writes the shard that is being filled and says in the stamp what is done; the next one begins if there is `more`,
    /// else the step is at its end and `done` programs are. `persisted`: as many are known to be kept.
    fn flush(&self, up: usize, more: bool, done: Option<u32>, persisted: &mut u32) {
        let cache = &self.programs.cache;
        if self.failed.load(SeqCst) {
            drop(cache.take_filled(false, || (), || u32::MAX));
            return;
        }
        let at_swap = || {
            self.in_shard.store(0, SeqCst);
            self.shard_bytes.store(0, SeqCst);
            self.low(up)
        };
        let given_up = || {
            let gone = (0..up).filter(|i| Crew::gone(*i));
            gone.fold(0, |all, i| all | 1 << i)
        };
        let Some((filled, low)) = cache.take_filled(more, at_swap, given_up) else {
            return;
        };
        let mut empty = true;
        if let Some(filled) = filled {
            self.shard_peak.fetch_max(filled.size() as u64, SeqCst);
            match cache.write_shard(&filled) {
                Written::Empty => cache.skip_shard(&filled),
                Written::Failed => {
                    empty = false;
                    self.failed.store(true, SeqCst);
                    self.low_memory.store(true, SeqCst);
                }
                Written::File(number, place, bytes) => {
                    empty = false;
                    self.shards.fetch_add(1, SeqCst);
                    let upto = done.map_or(low, |d| d.min(low));
                    self.mark(upto);
                    // (before the stamp: a run ended between them would have programs done that the index does not know)
                    let known = place.is_none_or(|p| shard_idx::commit(&cache.path, p as u16));
                    if known && self.programs.stamp_shards() {
                        *persisted = upto.max(*persisted);
                    }
                    log(&format!(
                        "preparing shaders: flushed shard {number} ({:.1} MiB, up to program {upto})",
                        bytes as f64 / 1048576.0
                    ));
                }
            }
        }
        // (while old shards are looked through nothing may be compiled for long: how far that is counts too)
        let done = done.or_else(|| cache.walks().then_some(low));
        if let Some(done) = done.filter(|_| empty) {
            self.mark(done);
            if shard_idx::commit(&cache.path, 0) && self.programs.stamp_shards() {
                *persisted = done.max(*persisted);
            }
        }
        self.purge();
    }
}

/// The memory's budget and what the supervisor remembers of it.
struct Budget {
    input: PnPrepBudgetInput,
    peak: u64,
    looked: u64,
    waiting_since: u64,
    rounds: u32,
}

impl Budget {
    /// Looks at the memory again.
    fn look(&mut self, step: &Step) -> PnPrepBudgetDecision {
        let held = held_mb();
        self.peak = self.peak.max(held);
        if step.programs.sharding()
            && step.in_shard.load(SeqCst) > 0
            && let Some(bytes) = step.programs.cache.filled()
        {
            step.shard_bytes.store(bytes as u64, SeqCst);
            step.shard_peak.fetch_max(bytes as u64, SeqCst);
        }
        self.input = PnPrepBudgetInput {
            avail_mb: step.host.available_mb(),
            rss_anon_mb: held,
            shard_bytes: step.shard_bytes.load(SeqCst),
            min_avail_mb: step.floor(),
            done_since_purge: step.since_purge.load(SeqCst),
            done_since_recycle: step.since_renewal.load(SeqCst),
            done_in_shard: step.in_shard.load(SeqCst),
            current_target_threads: step.target.load(SeqCst),
            skipped: BUILDS.skipped().into(),
            ..self.input
        };
        let d = prep_budget_step(&self.input);
        step.target.store(d.target_threads, SeqCst);
        step.waits
            .store(d.actions & PN_PREP_ACT_THROTTLE_WAIT != 0, SeqCst);
        d
    }
}

/// The step's threads as the supervisor has them.
struct Crew {
    step: &'static Step,
    threads: [Option<JoinHandle<()>>; THREADS],
    /// Places in use, from the first.
    up: usize,
    /// How many threads there are to be, without those given up.
    most: usize,
}

impl Crew {
    fn new(step: &'static Step, most: usize) -> Self {
        let mut crew = Self {
            step,
            threads: Default::default(),
            up: 0,
            most,
        };
        for _ in 0..most {
            crew.add();
        }
        crew
    }

    /// One more thread, in a place of its own.
    fn add(&mut self) {
        self.threads[self.up] = self.step.start(self.up);
        self.up += usize::from(self.threads[self.up].is_some());
    }

    fn gone(i: usize) -> bool {
        pn_prep_gone(i as c_int)
    }

    /// Puts new threads in the places of those that ended, as many as may work now, and one in a new place for each that
    /// was given up.
    fn renew(&mut self) {
        let step = self.step;
        for i in 0..self.up {
            let thread = &mut self.threads[i];
            let ended = step.places[i].ended.load(SeqCst) && !Self::gone(i);
            let was = thread.take_if(|_| ended);
            let renewed = was.is_some();
            if let Some(t) = was {
                _ = t.join();
            } else if thread.is_some() {
                continue;
            }
            if step.may_work(i) && !step.all_taken() && !step.stopped() {
                *thread = step.start(i);
                let new = renewed && thread.is_some();
                step.renewed.fetch_add(new.into(), SeqCst);
            }
        }
        let there = (0..self.up).filter(|i| !Self::gone(*i)).count();
        if there < self.most && self.up < THREADS && !step.all_taken() && !step.stopped() {
            self.add();
        }
    }

    /// Whether a thread is at a program or will take one.
    fn works(&self) -> bool {
        // (or one could take the last program between the two looks, and `join` waits without end if that one hangs)
        let claims = &self.step.claims;
        let _claims = claims.lock().unwrap_or_else(PoisonError::into_inner);
        let more = !self.step.stopped() && !self.step.all_taken();
        if more && self.step.waits.load(SeqCst) {
            return true; // (all ended to be renewed, and none begins before there is memory)
        }
        let at_one = |i: usize| self.step.places[i].at.load(SeqCst) != NONE;
        (0..self.up).any(|i| self.threads[i].is_some() && !Self::gone(i) && (more || at_one(i)))
    }

    /// Waits for all but the ones given up, which are left to their call in the driver.
    fn join(&mut self) {
        for (i, t) in self.threads.iter_mut().map(Option::take).enumerate() {
            if let Some(t) = t.filter(|_| !Self::gone(i)) {
                _ = t.join();
            }
        }
    }
}

/// Prepares what the lists have and the cache lacks.
fn prepare(host: &'static Host, programs: &'static Programs) {
    static NO_THREAD: Few = Few::new();
    let cfg = host.cfg().map(|c| &c.pso);
    if cfg.is_some_and(|c| c.pso_prep == 0) || !host.links() || programs.cache.path.is_empty() {
        return;
    }
    if programs.classic() {
        log("preparing shaders: skipped under classic render passes (DM_VK_CLASSIC_RP=1)");
        return;
    }
    if startup::prewarm_v2() && BUILDS.skipped() {
        log("preparing shaders: skipped (Play anyway / Ready to play)");
        return;
    }
    let force_all = cfg.is_some_and(|c| c.pso_prep >= 2);
    if startup::prewarm_v2() && !force_all && programs.tier1_ok_valid() {
        log(
            "preparing shaders: skipped (Tier 1 already completed for this shader library and profile; DM_VK_PSO_PREP=2 prepares remaining Tier 2 shaders)",
        );
        return;
    }
    let before = (
        programs.profile_done.load(SeqCst),
        programs.learned_done.load(SeqCst),
    );
    let profile = &programs.profile.programs[before.0 as usize..];
    // (what the game set beside the lists was drawn with another state, and took seconds as parts where they are slow)
    let learned = if slow_parts::whole() {
        Vec::new()
    } else {
        programs.learned().programs[before.1 as usize..].to_vec()
    };
    let of_learned = learned.len();
    let total = (profile.len() + of_learned) as u32;
    if total == 0 {
        return;
    }
    let guarded = cfg.is_none_or(|c| c.pso_prep_guard);
    let stuck_ms = u64::from(cfg.map_or(90, |c| c.pso_prep_stuck_s)) * 1000;
    if let Some(line) = pn_prep_open(&programs.cache.path, guarded, stuck_ms) {
        log(&line);
    }
    let set = cfg.map_or(4, |c| c.pso_prep_threads);
    let explicit = programs.c.threads_set;
    let most = pn_prep_threads(set, explicit, host.available_mb() as u32, THREADS as i32);
    let t1_target = if startup::ready_to_play() {
        0
    } else {
        tier1_target(profile.len(), of_learned)
    };
    let step: &'static Step = Box::leak(Box::new(Step {
        host,
        programs,
        profile,
        learned,
        before,
        total,
        tier1_target: t1_target,
        most_threads: most as u32,
        next: AtomicU32::new(0),
        claims: Mutex::default(),
        left: AtomicU32::new(NONE),
        places: Default::default(),
        target: AtomicI32::new(most),
        waits: AtomicBool::new(false),
        low_memory: AtomicBool::new(false),
        unkept: AtomicBool::new(false),
        shown: AtomicBool::new(false),
        failed: AtomicBool::new(false),
        since_purge: AtomicU32::new(0),
        since_renewal: AtomicU32::new(0),
        in_shard: AtomicU32::new(0),
        since_look: AtomicU32::new(0),
        shard_bytes: AtomicU64::new(0),
        shard_peak: AtomicU64::new(0),
        made: AtomicU64::new(0),
        quick: AtomicU64::new(0),
        without: AtomicU64::new(0),
        left_out: AtomicU32::new(0),
        ns: AtomicU64::new(0),
        purges: AtomicU64::new(0),
        renewed: AtomicU64::new(0),
        shards: AtomicU64::new(0),
    }));
    let base = held_mb();
    let mut budget = Budget {
        input: PnPrepBudgetInput {
            total_ram_mb: programs.c.total_mb,
            baseline_rss_mb: base,
            configured_threads: set,
            explicit_threads: explicit.into(),
            is_panvk: programs.c.panvk.into(),
            ..Default::default()
        },
        peak: base,
        looked: 0,
        waiting_since: 0,
        rounds: 0,
    };
    let d = budget.look(step);
    if d.actions & PN_PREP_ACT_STOP != 0 {
        log(&format!(
            "preparing shaders: skipped before start (MemAvailable {} MiB < floor {} MiB)",
            budget.input.avail_mb, d.stop_floor_mb
        ));
        return;
    }
    let target = d.target_threads.clamp(1, most);
    step.target.store(target, SeqCst);

    // The threads that make the prewarm list hold back meanwhile: the modules of the programs done are destroyed
    BUILDS.hold(true);
    let quiet = BUILDS.quiet();
    let kept = PARTS.any_compiled();
    let droppable = modmap::allow_drop_with_kept(quiet, kept);
    pn_vkb_modules_allow_drop(droppable);
    let meanwhile = Meanwhile(step);
    let from_start = before.0 == 0 && (before.1 == 0 || !profile.is_empty());
    let Some(sharded) = programs.cache.begin_shards(from_start) else {
        return;
    };
    programs.set_sharding(sharded);
    let since = host.now();
    budget.looked = since;
    log(&format!(
        "preparing shaders: the shader parts of {total} programs ({} of the profile, {of_learned} set by the game in earlier runs) on {most} threads (budget target {target}, baseline RssAnon {base} MiB, floor {} MiB, max delta {} MiB{}), before the game starts",
        profile.len(),
        d.stop_floor_mb,
        d.max_rss_delta_mb,
        if sharded { ", sharded" } else { "" }
    ));
    // (a file with parts says that it keeps them. Without that they would not count: they are found, and nothing goes into
    // the shard that is looked at)
    let mut unsure = host.defaults().is_some_and(|d| d.parts_unsure)
        && cfg.is_none_or(|c| c.pso_prep < 2)
        && !programs.cache.holds_over(NOTHING);
    if !unsure {
        step.show();
    }
    let mut persisted = 0;
    let mut crew = Crew::new(step, most as usize);
    if crew.up == 0 {
        if NO_THREAD.within(repeat()) {
            super::driver::red("preparing shaders: no thread could be started: nothing prepared");
        }
        return step.flush(0, false, None, &mut persisted);
    }
    loop {
        sleep(PAUSE);
        let low = step.low(crew.up);
        crew.renew();
        if !crew.works() {
            break;
        }
        if unsure {
            let keeps = step.keeps();
            unsure = keeps.is_none();
            if keeps == Some(false) {
                step.unkept.store(true, SeqCst);
            } else if !unsure || host.now() - since > 10 * SECOND {
                step.show(); // (the first programs may take long: the player is to see why)
            }
        }
        // (no more saves once the player goes on: the threads are ending)
        if !BUILDS.skipped() && !PARTS.off.load(SeqCst) {
            keep_within(step, &mut budget, crew.up, low, &mut persisted, droppable);
        }
    }
    crew.join();
    pn_vkb_modules_allow_drop(false);
    let up = crew.up;
    let done = finish(step, up, step.low(up), persisted);
    let mut wrote_tier1_ok = false;
    if startup::prewarm_v2() {
        if done == total {
            programs.clear_tier1_ok();
        } else if BUILDS.skipped()
            && startup::ready_to_play()
            && !PARTS.off.load(SeqCst)
            && !step.failed.load(SeqCst)
        {
            wrote_tier1_ok = programs.write_tier1_ok();
            if wrote_tier1_ok {
                log(
                    "preparing shaders: wrote .tier1_ok marker; future starts will not re-block on Tier 2 unless DM_VK_PSO_PREP=2 or shader library/profile changes",
                );
            }
        }
    }
    if done < total && !PARTS.off.load(SeqCst) {
        let why = if BUILDS.skipped() {
            "skipped"
        } else if step.low_memory.load(SeqCst) {
            "budget/lowmem"
        } else {
            "incomplete"
        };
        log(&format!(
            "preparing shaders: stopped at {done} of {total} programs ({why}): the rest is prepared at the next start"
        ));
    }
    let quiet = BUILDS.quiet();
    let kept = PARTS.any_compiled();
    let dropped = if modmap::allow_drop_with_kept(quiet, kept) {
        drop_modules()
    } else {
        0
    };
    step.purge();
    drop(meanwhile);
    let count = |n: &AtomicU64| n.load(SeqCst);
    log(&format!(
        "preparing shaders: done, {total} programs in {:.1} s ({} with their shader parts made, {} of them in under 3 ms: found in the cache; {} without: a shader the library lacks or the driver refused; {:.0} ms of compiles over {up} threads); {dropped} shader modules made for it dropped; budget: peak RssAnon {} MiB (baseline {base} MiB), peak shard {:.1} MiB, purges {}, recycles {}, shards {}, final MemAvailable {} MiB",
        (host.now() - since) as f64 / 1e9,
        count(&step.made),
        count(&step.quick),
        count(&step.without),
        count(&step.ns) as f64 / 1e6,
        budget.peak,
        count(&step.shard_peak) as f64 / 1048576.0,
        count(&step.purges),
        step.renewed.load(SeqCst),
        count(&step.shards),
        host.available_mb()
    ));
    let dedup = startup::dedup_saved();
    let tier1_s = startup::tier1_elapsed_s();
    if startup::prewarm_v2() && (dedup > 0 || tier1_s > 0.0 || wrote_tier1_ok) {
        log(&format!(
            "prewarm2: dedup_saved {dedup}, tier1_ready_s {tier1_s:.1}, tier1_ok {}",
            i32::from(wrote_tier1_ok)
        ));
    }
}

/// What holds while the step runs, given back when it ends, by a panic too: then its threads end, as nobody looks after them.
struct Meanwhile(&'static Step);

impl Drop for Meanwhile {
    fn drop(&mut self) {
        self.0.low_memory.store(true, SeqCst);
        self.0.programs.set_sharding(false);
        self.0.programs.cache.end_walk();
        pn_vkb_modules_allow_drop(false);
        BUILDS.hold(false);
    }
}

/// Once a second or every 16 programs: what the memory asks for. `droppable`: no thread but the step's makes pipelines,
/// and no kept part is known by a module.
fn keep_within(
    step: &'static Step,
    budget: &mut Budget,
    up: usize,
    low: u32,
    persisted: &mut u32,
    droppable: bool,
) {
    let now = step.host.now();
    if step.since_look.load(SeqCst) < 16 && now - budget.looked < SECOND {
        return;
    }
    step.since_look.store(0, SeqCst);
    budget.looked = now;
    let d = budget.look(step);
    let input = &budget.input;
    let (has, held) = (|a: u32| d.actions & a != 0, input.rss_anon_mb);
    if has(PN_PREP_ACT_STOP) {
        if !step.low_memory.swap(true, SeqCst) {
            log(&format!(
                "preparing shaders: budget stop at program {low} (MemAvailable {} MiB < {} MiB, RssAnon {held} MiB)",
                input.avail_mb, d.stop_floor_mb
            ));
        }
        return;
    }
    // a large library's modules can use up the maps while GiBs are free, and then the driver's own allocations fail
    let (maps, most) = step.host.c.gate.maps();
    if prep_maps_full(maps.into(), most.into()) {
        if !step.low_memory.swap(true, SeqCst) {
            log(&format!(
                "preparing shaders: {maps} of {most} memory maps, over the budget of {PN_PSO_GATE_MAPS_BUDGET_PCT} %: stopped at program {low}; the rest is prepared at the next start"
            ));
        }
        return;
    }
    let mut purged = false;
    // (not for a few programs: the shards' numbers are not many)
    let worth = has(PN_PREP_ACT_THROTTLE_WAIT)
        || input.done_in_shard >= 64
        || input.shard_bytes >= 16 << 20;
    if has(PN_PREP_ACT_FLUSH_SHARD)
        && step.programs.sharding()
        && step.in_shard.load(SeqCst) > 0
        && worth
    {
        step.flush(up, true, None, persisted);
        step.programs.save_learned();
        purged = true;
    }
    if has(PN_PREP_ACT_DROP_MODS) && droppable {
        drop_modules();
    }
    if has(PN_PREP_ACT_PURGE_HEAP) {
        step.since_purge.store(0, SeqCst);
        if !purged {
            step.purge();
        }
    }
    if has(PN_PREP_ACT_RECYCLE_WORKER) {
        step.since_renewal.store(0, SeqCst);
        for p in &step.places[..up] {
            p.renew.store(true, SeqCst);
        }
    }
    if !has(PN_PREP_ACT_THROTTLE_WAIT) {
        (budget.waiting_since, budget.rounds) = (0, 0);
        return;
    }
    if budget.waiting_since == 0 {
        budget.waiting_since = now;
    }
    budget.rounds += 1;
    let long = now - budget.waiting_since >= 15 * SECOND || budget.rounds >= 15;
    if long && !step.low_memory.swap(true, SeqCst) {
        log(&format!(
            "preparing shaders: RssAnon stayed at {held} MiB (baseline {}, max delta {}) after {} throttle cycles: stopping cleanly at program {low}",
            input.baseline_rss_mb, d.max_rss_delta_mb, budget.rounds
        ));
    }
}

/// All threads ended: what they made is kept. How many programs are.
fn finish(step: &Step, up: usize, low: u32, mut persisted: u32) -> u32 {
    let programs = step.programs;
    let done = step.left.load(SeqCst).min(step.total).min(low);
    let left_out = step.left_out.load(SeqCst);
    if left_out != 0 {
        log(&format!(
            "preparing shaders: {left_out} program(s) left out (a run ended inside them)"
        ));
    }
    if PARTS.off.load(SeqCst) {
        if programs.sharding() {
            step.failed.store(true, SeqCst);
            step.flush(up, false, None, &mut persisted);
        }
        programs.set_sharding(false);
        log(&format!(
            "preparing shaders: stopped at {done} of {} programs (gpl disabled): monolithic pipelines will be used",
            step.total
        ));
        return done;
    }
    if !programs.sharding() {
        step.mark(done);
        // (one given up may be in the main cache)
        if pn_prep_gone_any() {
            _ = patiently(super::programs::save_alone);
        } else {
            super::programs::save_alone();
        }
        return done;
    }
    let done = if step.failed.load(SeqCst) {
        persisted
    } else {
        done
    };
    if done == step.total {
        programs.cache.walk_done();
    }
    step.flush(up, false, Some(done), &mut persisted);
    if step.unkept.load(SeqCst) {
        // all of them, or every start would look again; another driver or shader library does
        step.mark(step.total);
        if programs.stamp_shards() {
            persisted = step.total;
        }
    }
    programs.save_learned();
    programs.set_sharding(false);
    persisted
}

/// Before the game's code runs: the preparing step, then the parts' caches as the game takes them.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_programs_prepare() {
    let (Some(host), Some(programs)) = (host(), programs()) else {
        return;
    };
    super::workers::one(|| prepare(host, programs));
    super::workers::one(|| programs.begin_game(host));
}

#[cfg(test)]
mod tests {
    use super::{NOTHING, keeps_none, tier1_target, works};

    #[test]
    fn tier1_target_clamps_profile_share_and_handles_empty() {
        assert_eq!(tier1_target(0, 0), 0);
        assert_eq!(tier1_target(0, 120), 120);
        assert_eq!(tier1_target(50, 0), 50);
        assert_eq!(tier1_target(500, 10), 266);
        assert_eq!(tier1_target(8000, 100), 1100);
        assert_eq!(tier1_target(32_330, 500), 2548);
    }

    #[test]
    fn a_cache_with_no_more_than_its_header_keeps_none() {
        // Samsung's 25.3.17 after 85 programs; 25.3.3 after 434
        assert!(keeps_none(Some(52)));
        assert!(!keeps_none(Some(3_763_510)));
        assert!(keeps_none(Some(32)) && keeps_none(Some(NOTHING)));
        assert!(!keeps_none(Some(NOTHING + 1)));
        assert!(
            !keeps_none(None) && !keeps_none(Some(0)),
            "the driver does not say"
        );
    }

    #[test]
    fn a_thread_given_up_leaves_its_turn_to_the_next() {
        let who = |target, gone: &[usize]| -> Vec<usize> {
            let gone = |i: usize| gone.contains(&i);
            (0..4)
                .filter(|i| works(*i, target, gone) && !gone(*i))
                .collect()
        };
        assert_eq!(who(1, &[]), [0]);
        assert_eq!(
            who(1, &[0]),
            [1],
            "or nobody would work, and the step never end"
        );
        assert_eq!(who(2, &[0, 2]), [1, 3]);
        assert!(who(0, &[]).is_empty(), "held back for memory");
    }
}
