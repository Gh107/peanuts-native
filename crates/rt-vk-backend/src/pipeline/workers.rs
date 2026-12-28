// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The threads that make pipelines while the game runs:
//!
//! - `vk-psoasync` (`DM_VK_PSO_ASYNC`, 0-4): what draws and dispatches wait for, the most skipped draws first, in the order of
//!   [`rt_pso::pipeline_queue`], through the gate before anything made ahead. One whose parts came into the caches while
//!   it was queued is linked without the gate.
//! - `vk-cslane` (`DM_VK_CS_LANE`, 0-2): the dispatches', beside the gate, so that a compute and a graphics compile run at
//!   once. On Turnip the gate has one slot: Age of Calamity's retyped compute variants (1.5-2.4 s each) held it while
//!   88,553 draws were skipped and one waited 16.6 s in its first battle. Two threads: the longest wait 8.1-8.5 s, one:
//!   15.4 s. It waits while less than `DM_VK_CS_LANE mem=` MiB are available.
//! - `vk-psopt`: the optimized twins of the linked pipelines, one after another, while no draw waits.

use super::compile::in_driver;
use super::describe::*;
use super::driver::{log, red};
use super::gate::*;
use super::layouts::PnVkbLayout;
use super::make::{self, Ask, Host, PnVkbPipelineCounts, STATS};
use super::parts::PARTS;
use super::slow_parts;
use super::table::{self, build, build_dispatch, note_draw, publish};
use super::threads::{start, stay_back};
use rt_pso::compile_guard::thread;
use rt_pso::cs_lane_wait_us;
use rt_pso::heavy::pn_heavy_has;
use rt_pso::pipeline_queue::*;
use rt_pso::pipeline_table::{Claim, Entry};
use rt_pso::prewarm::record::Key;
use std::collections::VecDeque;
use std::ffi::{c_char, c_int};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::sleep;
use std::time::Duration;

/// What a graphics pipeline is made from.
pub struct Draw {
    pub shaders: Shaders<'static>,
    pub layout: PnVkbLayout,
    pub key: Key,
}

impl Draw {
    /// The shader its compile counts as, and whether that or its pixel shader is known to compile long.
    fn counts_as(&self) -> (u64, bool) {
        let (pre, fs) = (first(&self.shaders), self.shaders[PIXEL]);
        let long = |s: Option<&PnVkbPipelineShader>| s.is_some_and(|s| pn_heavy_has(s.key()));
        (key_of(pre.or(fs)), long(pre) || long(fs))
    }
}

/// What a compute pipeline is made from; `retyped`: the bindings of the images its module reads as another type.
pub struct Dispatch {
    pub shader: &'static PnVkbPipelineShader,
    pub layout: PnVkbLayout,
    pub retyped: [u64; 5],
}

impl Dispatch {
    /// # Safety
    /// `shader` lives as long as the process, `layout` is readable, `retyped` holds five.
    pub unsafe fn read(
        shader: *const PnVkbPipelineShader,
        layout: *const PnVkbLayout,
        retyped: *const u64,
    ) -> Self {
        // SAFETY: per contract.
        unsafe {
            Self {
                shader: &*shader,
                layout: *layout,
                retyped: *retyped.cast(),
            }
        }
    }

    pub fn is_retyped(&self) -> bool {
        self.retyped[..3] != [0; 3]
    }
}

enum What {
    Draw(Box<Draw>),
    Dispatch(Dispatch),
}

/// A pipeline draws are skipped for.
struct Wanted {
    job: Claim,
    what: What,
    counted: Counted,
}

/// One of the pipelines draws and dispatches are skipped for, until it is dropped: with a thread that panics too.
struct Counted;

impl Drop for Counted {
    fn drop(&mut self) {
        WAITING.fetch_sub(1, SeqCst);
    }
}

/// A slot of the gate, given back when dropped.
pub struct Pass {
    token: c_int,
    /// How long another build of the shader held it back.
    pub held_ns: u64,
}

impl Pass {
    /// `frame`: a draw waits for what is made. `key`: its shader, `long`: known to compile long.
    pub fn wait(frame: bool, long: bool, key: u64) -> Self {
        // SAFETY: nothing to give up for.
        let token = unsafe { pn_vkb_gate_enter(frame, long, null()) };
        let mut pass = Self { token, held_ns: 0 };
        pass.held_ns = pn_vkb_gate_hold(token, key);
        pass
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        pn_vkb_gate_leave(self.token);
    }
}

/// `work` of a thread that goes on whatever becomes of it.
pub fn one(work: impl FnOnce()) {
    _ = catch_unwind(AssertUnwindSafe(work));
}

/// A queue and those who wait for something in it.
struct Work<Q> {
    queue: Mutex<Q>,
    came: Condvar,
}

impl<Q: Default> Default for Work<Q> {
    fn default() -> Self {
        Self {
            queue: Mutex::default(),
            came: Condvar::new(),
        }
    }
}

impl<Q> Work<Q> {
    fn lock(&self) -> MutexGuard<'_, Q> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn put(&self, put: impl FnOnce(&mut Q)) {
        put(&mut self.lock());
        self.came.notify_one();
    }

    fn take<T>(&self, mut take: impl FnMut(&mut Q) -> Option<T>) -> T {
        let mut queue = self.lock();
        loop {
            if let Some(job) = take(&mut queue) {
                return job;
            }
            queue = self
                .came
                .wait(queue)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

type Twins = VecDeque<(&'static Entry, Box<Draw>)>;

static MISSING: LazyLock<Work<Queue<Wanted>>> = LazyLock::new(Work::default);
static LANE: LazyLock<Work<Queue<Wanted>>> = LazyLock::new(Work::default);
static TWINS: LazyLock<Work<Twins>> = LazyLock::new(Work::default);
/// Pipelines draws and dispatches are skipped for: queued or being made.
static WAITING: AtomicI32 = AtomicI32::new(0);
static TWINS_WAITING: AtomicU64 = AtomicU64::new(0);
static TWINS_MADE: AtomicU64 = AtomicU64::new(0);
/// Draws and dispatches skipped for a pipeline that was still being made.
pub static SKIPPED: AtomicU64 = AtomicU64::new(0);
/// The frame path's waits for a thread that made the same pipeline, in ns.
pub static WAITED_NS: AtomicU64 = AtomicU64::new(0);

/// What the threads made, for the log line.
#[derive(Default)]
struct Counts {
    queued: u64,
    made: u64,
    /// Linked from parts without the gate.
    fetched: u64,
    ns: u64,
    longest_ns: u64,
    deepest: i32,
    /// The draws not skipped, by reason (a small target, memory written, the frame's budget, a copied-back target);
    /// their time, and of them those the cache had after all and those a thread was making already.
    kept: [u64; 4],
    kept_ns: u64,
    kept_cached: u64,
    kept_waited: u64,
}

static COUNTS: Mutex<Counts> = Mutex::new(Counts {
    queued: 0,
    made: 0,
    fetched: 0,
    ns: 0,
    longest_ns: 0,
    deepest: 0,
    kept: [0; 4],
    kept_ns: 0,
    kept_cached: 0,
    kept_waited: 0,
});

fn counts() -> MutexGuard<'static, Counts> {
    COUNTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Adds what is counted here and in the table.
pub fn count(all: &mut PnVkbPipelineCounts) {
    all.linked_draws = table::linked_draws();
    all.skipped = SKIPPED.load(Relaxed);
    all.kept_ns = counts().kept_ns;
    all.waited_ns = WAITED_NS.load(Relaxed);
}

/// A draw was not skipped; whether it is the first of its reason.
pub fn kept(reason: usize, ns: u64, cached: bool, waited: bool) -> bool {
    let mut c = counts();
    c.kept[reason] += 1;
    c.kept_ns += ns;
    c.kept_cached += u64::from(cached);
    c.kept_waited += u64::from(waited);
    c.kept[reason] == 1
}

pub fn waiting_draws() -> i32 {
    WAITING.load(SeqCst)
}

/// The most `vk-psoasync` threads `force_async` may ask for.
const MAX_ASYNC: usize = 4;

/// The configured background thread count, fixed at the first question; 0: the frame path makes it.
static CONFIGURED: OnceLock<usize> = OnceLock::new();
/// Threads a live [`AsyncScope`] forces: the highest count any live scope asks for.
static FORCED: AtomicUsize = AtomicUsize::new(0);
/// Extra `vk-psoasync` threads started beside the configured ones.
static EXTRA: Mutex<usize> = Mutex::new(0);

/// Live `force_async` scopes: their ids and the thread counts they ask for.
struct Scopes {
    next: u64,
    live: Vec<(u64, usize)>,
}

static SCOPES: Mutex<Scopes> = Mutex::new(Scopes {
    next: 1,
    live: Vec::new(),
});

fn scopes() -> MutexGuard<'static, Scopes> {
    SCOPES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn configured(host: &'static Host) -> usize {
    *CONFIGURED.get_or_init(|| {
        let most = host.cfg().map_or(0, |c| c.pso.pso_async).clamp(0, 4);
        let n = (0..most)
            .filter(|_| start(host, c"vk-psoasync", make_missing))
            .count();
        if most > 0 {
            log(&format!(
                "asynchronous pipelines: {n} of {most} background threads (DM_VK_PSO_ASYNC): a pipeline the cache lacks is made off the frame path and its draws are skipped until then"
            ));
        }
        n
    })
}

/// The threads that make what draws wait for, `max(configured, forced)` and at most 4; 0: the frame path makes it.
///
/// `FORCED` is stored under `SCOPES` and read here with `SeqCst`, and read again under `EXTRA`: a scope that dropped
/// meanwhile is not started for, and two callers cannot start threads past the same target. Extra threads are never
/// stopped; when `FORCED` returns to 0 they stay parked on `MISSING` and `threads` returns the configured count again.
pub fn threads(host: &'static Host) -> usize {
    let configured = configured(host);
    let target = configured.max(FORCED.load(SeqCst).min(MAX_ASYNC));
    if target <= configured {
        return configured;
    }
    let mut extra = EXTRA.lock().unwrap_or_else(PoisonError::into_inner);
    let target = configured.max(FORCED.load(SeqCst).min(MAX_ASYNC));
    while configured + *extra < target {
        if !start(host, c"vk-psoasync", make_missing) {
            break;
        }
        *extra += 1;
    }
    target.min(configured + *extra)
}

/// Forces extra `vk-psoasync` threads (at most 4) for as long as it lives, and never lowers the configured count.
///
/// A scope that asks for fewer threads than another live scope does not lower it; dropping the last scope sets the
/// forced count back to 0.
pub struct AsyncScope {
    id: u64,
}

fn ask(n: usize) -> AsyncScope {
    let id = {
        let mut live = scopes();
        let id = live.next;
        live.next += 1;
        live.live.push((id, n.min(MAX_ASYNC)));
        let most = live.live.iter().map(|(_, n)| *n).max().unwrap_or(0);
        FORCED.store(most, SeqCst);
        id
    };
    AsyncScope { id }
}

/// Forces extra `vk-psoasync` threads (at most 4) for as long as the returned scope lives; starts them now when the host
/// is already open, and never lowers the configured count.
pub fn force_async(host: &'static Host, n: usize) -> AsyncScope {
    let scope = ask(n);
    _ = threads(host);
    scope
}

/// Forces extra `vk-psoasync` threads (at most 4) before the pipeline host is open; [`threads`] starts them on demand
/// once it is. The first pipeline lookup opens the host, so a scenario that runs first needs this until then.
pub fn force_async_pending(n: usize) -> AsyncScope {
    ask(n)
}

impl Drop for AsyncScope {
    fn drop(&mut self) {
        let mut live = scopes();
        live.live.retain(|(id, _)| *id != self.id);
        let most = live.live.iter().map(|(_, n)| *n).max().unwrap_or(0);
        FORCED.store(most, SeqCst);
    }
}

fn queued(cost: u64, since: u64, job: Claim, what: What) -> Job<Wanted> {
    let deep = WAITING.fetch_add(1, SeqCst) + 1;
    let mut c = counts();
    c.deepest = c.deepest.max(deep);
    c.queued += 1;
    Job {
        what: Wanted {
            job,
            what,
            counted: Counted,
        },
        since,
        cost,
    }
}

/// A draw's pipeline, missing since `since`.
pub fn queue_draw(job: Claim, d: Box<Draw>, since: u64) {
    let cost = d.shaders.iter().flatten().map(|s| s.cost()).sum();
    let job = queued(cost, since, job, What::Draw(d));
    MISSING.put(|q| q.push(job));
}

/// A dispatch's: to the lane, or without one to the draws'.
pub fn queue_dispatch(host: &'static Host, job: Claim, d: Dispatch) {
    let since = host.now();
    let job = queued(d.shader.cost(), since, job, What::Dispatch(d));
    let to = if lane(host) { &LANE } else { &MISSING };
    to.put(|q| q.push(job));
}

/// Takes back a draw's pipeline no thread has yet, with the time it is missing since.
pub fn take_back(entry: &'static Entry) -> Option<(Claim, Box<Draw>, u64)> {
    let mine = |w: &Wanted| std::ptr::eq(w.job.entry(), entry) && matches!(w.what, What::Draw(_));
    let Job { what, since, .. } = MISSING.lock().take_back(mine)?;
    match what.what {
        What::Draw(d) => Some((what.job, d, since)),
        What::Dispatch(_) => None,
    }
}

/// One is made, `took` ns of its thread's time, `waited` ns after it was missing.
fn done(took: u64, waited: u64) {
    let mut c = counts();
    c.longest_ns = c.longest_ns.max(waited);
    c.ns += took;
    c.made += 1;
}

fn make_missing(host: &'static Host) {
    loop {
        host.pause(false);
        let (job, oldest) = MISSING.take(|q| {
            if q.is_empty() {
                None
            } else {
                let by_draws = host.live().is_none_or(|l| l.pso_order.load(Relaxed));
                let skipped = |w: &Wanted| w.job.entry().skipped();
                q.take(host.now(), by_draws.then_some(skipped))
            }
        });
        one(|| missing(host, job, oldest));
        stay_back();
    }
}

fn missing(host: &'static Host, wanted: Job<Wanted>, oldest: bool) {
    let missing_since = wanted.since;
    let Wanted { job, what, counted } = wanted.what;
    // (a draw that is not skipped may wait for this build and raise this thread)
    job.entry().taken_by(thread());
    let (key, long) = match &what {
        What::Draw(d) => d.counts_as(),
        What::Dispatch(d) => (d.shader.key(), pn_heavy_has(d.shader.key())),
    };
    let what = match what {
        What::Draw(d) => {
            let made = make::graphics(host, Ask::BackgroundTry, d.shaders, &d.layout, &d.key);
            if made.pipeline != 0 {
                let place = " in the background, from its parts";
                note_draw(host, &d, missing_since, made.ns, true, place);
                publish(host, job, d, &made);
                let mut c = counts();
                c.made += 1;
                c.fetched += 1;
                return;
            }
            What::Draw(d)
        }
        dispatch => dispatch,
    };
    let pass = Pass::wait(true, long, key);
    let since = host.now();
    match what {
        What::Draw(d) => build(host, job, d, Ask::Background, missing_since, 0),
        What::Dispatch(d) => {
            let module = d.shader.compute_module(d.retyped);
            build_dispatch(host, job, &d, module, Ask::Background, 0);
        }
    }
    drop((counted, pass));
    let now = host.now();
    let (took, waited) = (now - since, now - missing_since);
    MISSING.lock().made(oldest, took, waited);
    done(took, waited);
}

/// Whether dispatches have threads of their own, started at the first one.
fn lane(host: &'static Host) -> bool {
    static THREADS: OnceLock<usize> = OnceLock::new();
    let most = host.cfg().map_or(2, |c| c.pso.cs_lane);
    if most == 0 {
        return false;
    }
    let up = *THREADS.get_or_init(|| {
        let n = (0..most.min(2))
            .filter(|_| start(host, c"vk-cslane", make_dispatches))
            .count();
        if n == 0 {
            red("compute lane: no thread; compute pipelines go through the graphics queue");
        } else {
            log(&format!(
                "compute lane: {n} thread{} beside the graphics gate (DM_VK_CS_LANE)",
                if n > 1 { "s" } else { "" }
            ));
        }
        n
    });
    up > 0
}

fn make_dispatches(host: &'static Host) {
    let least_mb = host.cfg().map_or(1024, |c| c.pso.cs_lane_mem_mb);
    loop {
        host.pause(false);
        let job = LANE.take(Queue::take_cheapest);
        one(|| make_dispatch(host, job, least_mb));
        stay_back();
    }
}

/// One of the lane's threads that compiles, until it is dropped.
struct Active;

static ACTIVE: AtomicU32 = AtomicU32::new(0);

impl Active {
    /// Waits for the memory.
    fn wait(host: &Host, least_mb: u32) -> Self {
        let since = host.now();
        loop {
            let active = ACTIVE.load(SeqCst);
            let waited = (host.now() - since) / 1_000_000;
            match cs_lane_wait_us(least_mb, host.available_mb(), active, waited) {
                0 => {
                    let mine = ACTIVE.compare_exchange(active, active + 1, SeqCst, SeqCst);
                    if mine.is_ok() {
                        return Self;
                    }
                }
                us => {
                    sleep(Duration::from_micros(us.into()));
                    host.pause(false);
                }
            }
        }
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, SeqCst);
    }
}

fn make_dispatch(host: &Host, wanted: Job<Wanted>, least_mb: u32) {
    let active = Active::wait(host, least_mb);
    let Wanted { job, what, counted } = wanted.what;
    job.entry().taken_by(thread());
    let since = host.now();
    if let What::Dispatch(d) = &what {
        let module = d.shader.compute_module(d.retyped);
        build_dispatch(host, job, d, module, Ask::Background, 0);
    }
    drop(active);
    let now = host.now();
    done(now - since, now - wanted.since);
    drop(counted);
}

/// The optimized twin of a linked pipeline, which takes its place. `DM_VK_GPL_OPT=0`: the linked ones stay.
pub fn queue_twin(host: &'static Host, entry: &'static Entry, d: Box<Draw>) {
    static UP: OnceLock<bool> = OnceLock::new();
    if host.live().is_some_and(|l| !l.gpl_opt.load(Relaxed)) {
        return;
    }
    let up = *UP.get_or_init(|| {
        let up = start(host, c"vk-psopt", make_twins);
        if !up {
            red("pipeline optimizer thread not started: linked pipelines stay");
        }
        up
    });
    if up {
        TWINS_WAITING.fetch_add(1, SeqCst);
        // (the one that says whether the parts are worth it goes first)
        let first = slow_parts::asks(d.counts_as().0);
        TWINS.put(|q| {
            if first {
                q.push_front((entry, d));
            } else {
                q.push_back((entry, d));
            }
        });
    }
}

/// Whether the next twin is the one that says if the parts are worth it: it waits for no draw.
fn asked_next() -> bool {
    let twins = TWINS.lock();
    twins
        .front()
        .is_some_and(|(_, d)| slow_parts::asks(d.counts_as().0))
}

fn make_twins(host: &'static Host) {
    loop {
        host.pause(true);
        let (entry, d) = TWINS.take(VecDeque::pop_front);
        let mut asked = slow_parts::asks(d.counts_as().0);
        while waiting_draws() > 0 && !asked {
            sleep(Duration::from_millis(2)); // (Turnip compiles one at a time)
            host.pause(true);
            if asked_next() {
                break;
            }
            asked = slow_parts::asks(d.counts_as().0);
        }
        if !asked && asked_next() {
            TWINS.lock().insert(1, (entry, d)); // (this one's turn comes after it)
            continue;
        }
        one(|| make_twin(host, entry, &d, asked));
        TWINS_WAITING.fetch_sub(1, SeqCst);
    }
}

fn make_twin(host: &Host, entry: &Entry, d: &Draw, asked: bool) {
    let (key, long) = d.counts_as();
    // (whatever comes of it, the question does not stay open)
    let mut answer = slow_parts::Answer::new(asked.then_some(key));
    let pass = Pass::wait(asked, long && !asked, key);
    let before = in_driver();
    let made = make::graphics(host, Ask::Twin, d.shaders, &d.layout, &d.key);
    drop(pass);
    if made.pipeline != 0 {
        answer.took = Some(in_driver() - before);
        entry.replace(made.pipeline); // (else the linked one stays)
        TWINS_MADE.fetch_add(1, Relaxed);
    }
}

/// Pipelines draws and dispatches are skipped for now.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_missing() -> c_int {
    waiting_draws()
}

/// Linked pipelines whose optimized twin is still to be made.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_twins() -> u64 {
    TWINS_WAITING.load(SeqCst)
}

/// Writes `line` into `n` bytes at `out`, cut and terminated.
///
/// # Safety
/// `out` has `n` writable bytes.
pub unsafe fn put(line: &str, out: *mut c_char, n: usize) {
    if n == 0 {
        return;
    }
    let k = line.len().min(n - 1);
    // SAFETY: per contract.
    unsafe {
        std::ptr::copy_nonoverlapping(line.as_ptr(), out.cast::<u8>(), k);
        *out.add(k) = 0;
    }
}

/// The parts, links and twins as text.
///
/// # Safety
/// `out` has `n` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_parts_line(out: *mut c_char, n: usize) {
    let c = *STATS.lock();
    let [input, vertex, pixel, output, both] = c.parts;
    let ms = |ns: u64| ns as f64 / 1e6;
    let line = format!(
        "libraries {input} vertex input / {vertex} pre-rasterization / {pixel} fragment shader / {output} fragment output / {both} combined, {:.0} ms; {} linked ({:.1} ms), {} optimized in the background, {} waiting; cache-only tries {} hit / {} missed ({:.0} ms in the misses){}",
        ms(c.parts_ns),
        c.linked,
        ms(c.link_ns),
        TWINS_MADE.load(Relaxed),
        TWINS_WAITING.load(SeqCst),
        c.cache_hits,
        c.cache_misses,
        ms(c.cache_miss_ns),
        if PARTS.off.load(SeqCst) {
            "; OFF for this run (pre-rasterization refused)"
        } else {
            ""
        }
    );
    // SAFETY: per contract.
    unsafe { put(&line, out, n) };
}

/// The background threads as text, "" without any.
///
/// # Safety
/// `out` has `n` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_async_line(out: *mut c_char, n: usize) {
    let mut line = String::new();
    if make::host().is_some_and(|h| threads(h) > 0) {
        let (cheap, old) = {
            let q = MISSING.lock();
            (q.cheapest, q.oldest)
        };
        let (mut slots, mut held) = (0, [0; 2]);
        let [frame, ahead] = &mut held;
        // SAFETY: three numbers to write.
        unsafe { pn_vkb_gate_waits(&mut slots, frame, ahead) };
        let ms = |ns: u64| ns as f64 / 1e6;
        let c = counts();
        let [small, writes, budget, copyback] = c.kept;
        // (what was not skipped comes after the skipped, so that a cut line still has it)
        line = format!(
            "asynchronous: {} queued, {} made ({} of them linked from parts without the gate; {:.0} ms in all, longest wait from the miss {:.0} ms), deepest queue {}, draws skipped waiting {}, not skipped {small} pipelines of small targets + {writes} writing memory + {budget} within the frame's budget + {copyback} copied-back targets ({:.0} ms of frame time, {} were in the cache, {} waited for a background thread); background compiles {slots} at once (by memory, DM_VK_PSO_SLOTS), their gate held the frame's {:.0} ms and the speculative ones {:.0} ms; taken least cost first, the oldest in turn: {} cheapest (mean wait {:.0} ms), {} oldest (mean wait {:.0} ms)",
            c.queued,
            c.made,
            c.fetched,
            ms(c.ns),
            ms(c.longest_ns),
            c.deepest,
            SKIPPED.load(Relaxed),
            ms(c.kept_ns),
            c.kept_cached,
            c.kept_waited,
            ms(held[0]),
            ms(held[1]),
            cheap.count,
            cheap.mean_ms(),
            old.count,
            old.mean_ms(),
        );
    }
    // SAFETY: per contract.
    unsafe { put(&line, out, n) };
}

#[cfg(test)]
mod tests {
    use super::super::gate;
    use super::super::make::PnVkbPipelineHost;
    use super::*;
    use rt_config::PnEngineConfig;
    use rt_pso::grown::Grown;
    use rt_pso::pipeline_table::{ComputeKey, State, entry};

    static CFG: LazyLock<PnEngineConfig> = LazyLock::new(|| {
        let mut cfg = PnEngineConfig::cool_baseline();
        cfg.pso.pso_async = 0;
        cfg
    });

    unsafe extern "C" fn test_cfg() -> *const PnEngineConfig {
        &*CFG
    }

    /// A host with the configured switch at 0, so only `force_async` can turn asynchronous pipelines on.
    fn test_host() -> &'static Host {
        static HOST: OnceLock<&'static Host> = OnceLock::new();
        HOST.get_or_init(|| {
            let mut c: PnVkbPipelineHost = unsafe { std::mem::zeroed() };
            c.cfg = Some(test_cfg);
            Box::leak(Box::new(Host { c, make_part: None }))
        })
    }

    #[test]
    fn force_async_raises_the_async_threads_only_while_it_lives() {
        let _guard = make::test_lock();
        let host = test_host();
        assert_eq!(threads(host), 0);
        let pending = force_async_pending(2);
        assert_eq!(threads(host), 2);
        drop(pending);
        assert_eq!(threads(host), 0);
        let scope = force_async(host, 2);
        assert_eq!(threads(host), 2);
        drop(scope);
        assert_eq!(threads(host), 0);
        let scope = force_async(host, 9);
        assert_eq!(threads(host), 4);
        drop(scope);
        assert_eq!(threads(host), 0);
    }

    #[test]
    fn two_force_scopes_keep_the_highest_and_the_last_drop_restores_configured() {
        let _guard = make::test_lock();
        let host = test_host();
        let high = force_async(host, 2);
        let higher = force_async(host, 4);
        assert_eq!(threads(host), 4);
        drop(high);
        assert_eq!(threads(host), 4);
        drop(higher);
        assert_eq!(threads(host), 0);

        let high = force_async(host, 3);
        let low = force_async(host, 1);
        drop(low);
        assert_eq!(threads(host), 3);
        drop(high);
        assert_eq!(threads(host), 0);

        let one = force_async(host, 1);
        assert_eq!(threads(host), 1);
        drop(one);
        assert_eq!(threads(host), 0);
    }

    /// A thread that panics with a job in hand, in each of the places it can be: what it held is given back, those who wait
    /// go on, and the thread takes the next job.
    #[test]
    fn a_panic_leaves_nothing_behind() {
        let table = Grown::new(4);
        let claim = |shader| {
            let key = ComputeKey {
                shader,
                layout: 1,
                retyped: [0; 5],
            };
            entry(&table, key, || Entry::new(None, 0))
        };
        let work: [fn(Job<Wanted>); 4] = [
            |_| panic!("before the gate"),
            |_| {
                let token = gate::tests::taken();
                let _pass = Pass { token, held_ns: 0 };
                let _active = Active;
                panic!("in the driver");
            },
            |job| {
                let Wanted { job, what, .. } = job.what;
                drop(what);
                let _held = job;
                panic!("before it is published");
            },
            |job| job.what.job.publish(State::Made, 7),
        ];
        std::thread::scope(|s| {
            for (i, work) in work.into_iter().enumerate() {
                let (e, job) = claim(i);
                let d = Draw {
                    shaders: [None; 8],
                    layout: PnVkbLayout::default(),
                    key: Key::of(&[]),
                };
                ACTIVE.fetch_add(1, SeqCst);
                let job = queued(0, 0, job.unwrap(), What::Draw(Box::new(d)));
                assert_eq!(waiting_draws(), 1);
                let waiter = s.spawn(|| {
                    e.wait();
                    e.now()
                });
                one(|| work(job));
                let ended = waiter.join().unwrap();
                assert_eq!(ended, [(State::Refused, 0), (State::Made, 7)][i / 3]);
                assert_eq!(waiting_draws(), 0);
                if i != 1 {
                    ACTIVE.fetch_sub(1, SeqCst);
                }
                assert_eq!((ACTIVE.load(SeqCst), gate::tests::busy()), (0, 0));
            }
        });
    }
}
