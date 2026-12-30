// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The pipeline of a draw or a dispatch: found in the table ([`rt_pso::pipeline_table`]), or made on the frame path, or
//! given to a background thread ([`super::workers`]) while its draws are skipped, as Eden's asynchronous shaders do
//! (`DM_VK_PSO_ASYNC`). A skipped draw is missing from that frame only, except where the game keeps what it drew: those
//! draws ask again with [`pn_vkb_draw_pipeline_now`]. It is for slow compilers: Turnip on the Adreno 740 made Donkey Kong
//! Bananza's pixel shader parts in 77-213 ms, 96 pipelines and 13.7 s of frame waits in 40 s of wall punching. Mesh pipelines are always made on the frame path.
//!
//! The frame path is one thread, the replay's. The threads that make pipelines ahead ask here too, and never wait.

use super::cache;
use super::compile::pn_compile_busy;
use super::describe::*;
use super::driver::log;
use super::layouts::PnVkbLayout;
use super::make::{self, Ask, Host, Made, STATS, host, shaders};
use super::programs;
use super::threads::raise;
use super::workers::{self, Dispatch, Draw, SKIPPED, WAITED_NS};
use rt_pso::PnTfLayout;
use rt_pso::compile_guard::thread;
use rt_pso::grown::Grown;
use rt_pso::module::library::{Bind, GMEM_LOG, RW, SBUF, SBUF_UBO};
use rt_pso::pipeline_table::*;
use rt_pso::prewarm;
use rt_pso::prewarm::record::*;
use rt_pso::{
    PN_PSO_SYNC_BUDGET, PN_PSO_SYNC_COPYBACK, PN_PSO_SYNC_SMALL, pn_pso_sync_reason_name,
};
use std::cell::Cell;
use std::ffi::{CStr, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::*};

static DRAWS: LazyLock<Grown<GraphicsKey, Entry>> = LazyLock::new(|| Grown::new(8192));
static DISPATCHES: LazyLock<Grown<ComputeKey, Entry>> = LazyLock::new(|| Grown::new(1024));
static LINKED_DRAWS: AtomicU64 = AtomicU64::new(0);

/// [`pn_vkb_pending`]
const BEING_MADE: c_int = 1;
const LEFT_OUT: c_int = 2;

/// An entry of the table with its key.
type Pair = (&'static GraphicsKey, &'static Entry);
type ComputePair = (&'static ComputeKey, &'static Entry);
const RECENT_PLACES: usize = 1024;
const COMPUTE_RECENT_PLACES: usize = 128;

/// Generation counter for compute TLS cache invalidation (bumped if compute pipelines are ever cleared/reset).
static DISPATCH_CACHE_GEN: AtomicU64 = AtomicU64::new(0);

#[inline]
fn compute_place(key: &ComputeKey) -> usize {
    const STEP: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut h = (key.shader as u64).wrapping_mul(STEP) ^ key.layout.rotate_left(23);
    for &m in &key.retyped {
        h = (h ^ m).wrapping_mul(STEP).rotate_left(32);
    }
    ((h ^ (h >> 32)) as usize) & (COMPUTE_RECENT_PLACES - 1)
}

struct ComputeTlsCache {
    epoch: Cell<u64>,
    last: Cell<Option<ComputePair>>,
    recent: [Cell<Option<ComputePair>>; COMPUTE_RECENT_PLACES],
}

impl ComputeTlsCache {
    const fn new() -> Self {
        Self {
            epoch: Cell::new(0),
            last: Cell::new(None),
            recent: [const { Cell::new(None) }; COMPUTE_RECENT_PLACES],
        }
    }

    #[inline]
    fn sync_epoch(&self, epoch: u64) {
        if self.epoch.get() != epoch {
            self.last.set(None);
            for slot in &self.recent {
                slot.set(None);
            }
            self.epoch.set(epoch);
        }
    }

    #[inline]
    fn get(&self, key: &ComputeKey, epoch: u64) -> Option<&'static Entry> {
        self.sync_epoch(epoch);
        if let Some((k, e)) = self.last.get()
            && *k == *key
            && !e.making()
        {
            return Some(e);
        }
        let place = compute_place(key);
        if let Some((k, e)) = self.recent[place].get()
            && *k == *key
            && !e.making()
        {
            self.last.set(Some((k, e)));
            return Some(e);
        }
        None
    }

    #[inline]
    fn insert(&self, key: &'static ComputeKey, entry: &'static Entry, epoch: u64) {
        self.sync_epoch(epoch);
        if entry.making() {
            return;
        }
        let pair = Some((key, entry));
        self.last.set(pair);
        self.recent[compute_place(key)].set(pair);
    }
}

/// Another number once what the caches of recent draws and dispatches name is no longer to be used.
static DRAW_CACHE_GEN: AtomicU64 = AtomicU64::new(0);

/// `DM_VK_PIPE_FAST`, latched when the pipelines are opened.
static PIPE_FAST: AtomicI32 = AtomicI32::new(0);

/// Before the first draw.
pub fn open() {
    PIPE_FAST.store(rt_config::env_store::pipe_fast(), Relaxed);
}

/// The device's functions were installed: nothing remembered from before counts, not even by a thread that is not this one.
pub fn forget_recent() {
    DRAW_CACHE_GEN.fetch_add(1, Release);
    DISPATCH_CACHE_GEN.fetch_add(1, Release);
}

const DRAW_SETS: usize = RECENT_PLACES / 2;

/// Recent draws in sets of two, the one used last looked at first: two draws that share a place, in turn, both stay. After
/// Longshot's `pipe_fast.h`, whose keys leave out the state its device sets dynamically; here the whole key is compared.
struct DrawCache {
    epoch: Cell<u64>,
    ways: Box<[[Cell<Option<Pair>>; 2]]>,
    recent: Box<[Cell<u8>]>,
    /// Looked for, found first, found second.
    counts: [Cell<u64>; 3],
}

impl DrawCache {
    fn new() -> Self {
        Self {
            epoch: Cell::new(0),
            ways: (0..DRAW_SETS)
                .map(|_| [const { Cell::new(None) }; 2])
                .collect(),
            recent: vec![Cell::new(0); DRAW_SETS].into(),
            counts: [const { Cell::new(0) }; 3],
        }
    }

    /// True: the generation is another one, and everything is forgotten.
    fn sync_epoch(&self, epoch: u64) -> bool {
        if self.epoch.replace(epoch) == epoch {
            return false;
        }
        self.ways.iter().flatten().for_each(|w| w.set(None));
        self.recent.iter().for_each(|r| r.set(0));
        true
    }

    /// (one still being made is looked for in the table: the draw may take it over)
    fn get(&self, set: usize, parts: &GraphicsParts) -> Option<Pair> {
        let count = |i: usize| self.counts[i].set(self.counts[i].get() + 1);
        count(0);
        let first = usize::from(self.recent[set].get());
        for (n, way) in [first, first ^ 1].into_iter().enumerate() {
            let found = self.ways[set][way].get();
            if let Some((k, e)) = found.filter(|(k, e)| parts.is(k) && !e.making()) {
                self.recent[set].set(way as u8);
                count(1 + n);
                return Some((k, e));
            }
        }
        None
    }

    fn insert(&self, set: usize, pair: Pair) {
        if pair.1.making() {
            return;
        }
        let ways = &self.ways[set];
        let last = usize::from(self.recent[set].get());
        let same = (0..2).find(|&w| ways[w].get().is_some_and(|(k, _)| k == pair.0));
        let empty = (0..2).find(|&w| ways[w].get().is_none());
        let way = same.or(empty).unwrap_or(last ^ 1);
        ways[way].set(Some(pair));
        self.recent[set].set(way as u8);
    }

    /// Each time the lookups have doubled, from 65,536 on.
    fn report(&self) {
        let [looked, first, second] = [0, 1, 2].map(|i| self.counts[i].get());
        if looked >= 1 << 16 && looked.is_power_of_two() {
            log(&format!(
                "recent pipelines in sets of two: of {looked} changes of pipeline {:.1} % found first, {:.1} % second",
                first as f64 * 100.0 / looked as f64,
                second as f64 * 100.0 / looked as f64,
            ));
        }
    }
}

thread_local! {
    /// The same with `DM_VK_PIPE_FAST`, made at its first use.
    static DRAW_CACHE: DrawCache = DrawCache::new();
    /// The frame path's last draw: draws in a row often share their pipeline.
    static LAST: Cell<Option<Pair>> = const { Cell::new(None) };
    /// Its draws of the last frames, by [`GraphicsParts::place`]: nearly every draw finds its pipeline here, without the
    /// hash of a key of up to 1 KB. For 283 draws a frame over the lists of two games the lookups took 3-8 us instead of
    /// 8-30 on a PC; 88-97 % of the changes of pipeline were found, with 256 places 67-89 %.
    static RECENT: Box<[Cell<Option<Pair>>]> = vec![Cell::new(None); RECENT_PLACES].into();
    /// The frame path's last dispatch and recent dispatches by [`compute_place`].
    static COMPUTE_CACHE: ComputeTlsCache = const { ComputeTlsCache::new() };
    static PENDING: Cell<c_int> = const { Cell::new(0) };
}

#[cfg(test)]
fn bump_dispatch_cache_gen() -> u64 {
    DISPATCH_CACHE_GEN.fetch_add(1, Release) + 1
}

pub fn linked_draws() -> u64 {
    LINKED_DRAWS.load(Relaxed)
}

/// Waits for another thread that makes the same one. One of the prewarm's runs under the game's threads: it is raised for
/// the rest of its build.
fn wait_for(host: &Host, e: &Entry) {
    let since = host.now();
    if e.ahead {
        raise(e.maker());
    }
    e.wait();
    WAITED_NS.fetch_add(host.now() - since, Relaxed);
}

/// The library's keys of a pipeline's shaders, and above 0 with the layout its vertex shader captures with if it is that
/// variant. `None`: the library does not have one of them.
fn of_library(
    host: &Host,
    kind: u8,
    slots: [Option<&PnVkbPipelineShader>; 5],
) -> Option<([u64; 5], c_int, PnTfLayout)> {
    let mut layout = PnTfLayout::default();
    let mut keys = slots.map(key_of);
    let capture = match (kind, slots[0], host.c.capture) {
        // SAFETY: the host's function, a shader and a writable layout.
        (PN_PREWARM_GRAPHICS, Some(vs), Some(f)) => unsafe { f(vs, &mut layout) },
        _ => 0,
    };
    let of_library = |(i, s): (usize, &Option<&PnVkbPipelineShader>)| {
        s.is_none_or(|s| !s.is_variant() || i == 0 && capture > 0)
    };
    if !slots.iter().enumerate().all(of_library) {
        return None;
    }
    if capture > 0 {
        keys[0] = slots[0].map_or(0, |s| s.entry().key);
    }
    Some((keys, capture, layout))
}

/// Into the prewarm's list, unless the pipeline is one of a shader the library does not have. `ns`: what the build took.
fn note(host: &Host, kind: u8, slots: [Option<&PnVkbPipelineShader>; 5], key: &[u8], ns: u64) {
    let Some((keys, capture, layout)) = of_library(host, kind, slots) else {
        return;
    };
    prewarm::made(kind, keys, key, (capture > 0).then_some(&layout), ns);
}

/// A pipeline a draw needed, missing since `since`: into the prewarm's list, and why it was not there.
/// `ns`: the build alone, without the wait for a thread.
pub fn note_draw(host: &Host, d: &Draw, since: u64, ns: u64, linked: bool, place: &str) {
    let s = &d.shaders;
    let (kind, slots) = if s[MESH].is_some() {
        (PN_PREWARM_MESH, [s[MESH], s[PIXEL], s[TASK], None, None])
    } else {
        (PN_PREWARM_GRAPHICS, [s[0], s[1], s[2], s[3], s[4]])
    };
    let key = GraphicsKey::state_bytes(&d.key);
    note(host, kind, slots, key, ns);
    let ms = (host.now() - since) as f64 / 1e6;
    let most = host.cfg().map_or(64, |c| c.pso.prewarm_why);
    prewarm::explain(kind, &slots.map(key_of), key, ms, linked, place, most);
}

/// The first draw with a pipeline whose vertex input is dynamic state: into the prewarm's list in the other form too, with
/// the input of this draw, for the drivers without that state. Another input the same pipeline is drawn with later is not
/// there: those drivers make that one when they meet it.
fn note_input(host: &Host, s: &Shaders, key: &Key) {
    if s[MESH].is_some() || key.vertex.vin_static != 0 {
        return;
    }
    let Some(vs) = s[0] else { return };
    let Some(input) = crate::key::dynamic_input(&vs.shader) else {
        return;
    };
    let slots = [s[0], s[1], s[2], s[3], s[4]];
    if let Some((keys, ..=0, _)) = of_library(host, PN_PREWARM_GRAPHICS, slots) {
        prewarm::made_with_input(keys, &key.state, input);
    }
}

/// A record without masks, with the integer ones (16 bytes) or with all five (an older host skips such a one). Without
/// the masks in the list no start made these variants ahead: 7 of Age of Calamity's, 0.8-3.9 s each, froze its first
/// battle for 15 s.
fn note_dispatch(host: &Host, d: &Dispatch, ns: u64) {
    let bytes: Vec<u8> = d.retyped.iter().flat_map(|m| m.to_ne_bytes()).collect();
    let n = match d.retyped {
        [0, 0, 0, ..] => 0,
        [_, _, 0, ..] => 16,
        _ => 40,
    };
    let slots = [Some(d.shader), None, None, None, None];
    note(host, PN_PREWARM_COMPUTE, slots, &bytes[..n], ns);
}

/// A linked one's optimized twin is queued.
pub fn publish(host: &'static Host, job: Claim, d: Box<Draw>, made: &Made) {
    let e = job.entry();
    let state = match made {
        Made { linked: true, .. } => State::Linked,
        Made { pipeline: 0, .. } => State::Refused,
        _ => State::Made,
    };
    job.publish(state, made.pipeline);
    if made.linked {
        workers::queue_twin(host, e, d);
    }
}

/// Makes the pipeline of a new entry, by any means. `record`: the one it is made ahead from, 0: none.
pub fn build(host: &'static Host, job: Claim, d: Box<Draw>, ask: Ask, since: u64, record: u64) {
    let made = make::graphics(host, ask, d.shaders, &d.layout, &d.key);
    if made.left_out {
        job.publish(State::LeftOut, 0);
        return;
    }
    if made.slow {
        cache::slow_one();
    }
    match ask {
        Ask::Prewarm if made.pipeline != 0 => prewarm::built(record, made.ns),
        Ask::Prewarm => {}
        Ask::Background => {
            note_draw(host, &d, since, made.ns, made.linked, " in the background");
        }
        _ => note_draw(host, &d, since, made.ns, made.linked, " on the frame path"),
    }
    publish(host, job, d, &made);
}

/// The entry of a draw, and whether it is new. `ahead`: asked by the prewarm for the record of that hash.
fn draw(
    host: &'static Host,
    key: GraphicsKey,
    d: impl FnOnce() -> Box<Draw>,
    ahead: Option<u64>,
) -> (&'static Entry, bool) {
    let mesh = key.shaders[MESH] != 0;
    let later = ahead.is_none() && !mesh && workers::threads(host) > 0;
    let maker = || ahead.map_or(0, |_| thread());
    let (e, job) = entry(&DRAWS, key, || Entry::new(ahead, maker()));
    let Some(job) = job else {
        if ahead.is_none() {
            prewarm::used(e.first_use());
            if e.making() && !later {
                wait_for(host, e);
            }
        }
        return (e, false);
    };
    let since = host.now();
    let d = d();
    if !later {
        let ask = if ahead.is_some() {
            Ask::Prewarm
        } else {
            Ask::Frame
        };
        build(host, job, d, ask, since, ahead.unwrap_or(0));
        return (e, true);
    }
    let made = make::graphics(host, Ask::FrameTry, d.shaders, &d.layout, &d.key);
    if made.part_missing {
        programs::missing(&d.shaders, &d.key);
    }
    if made.pipeline != 0 {
        note_draw(host, &d, since, made.ns, made.linked, " on the frame path");
        publish(host, job, d, &made);
    } else {
        workers::queue_draw(job, d, since);
    }
    (e, true)
}

/// The pipeline of `e` for a draw of now.
fn used(e: &Entry) -> u64 {
    let (state, pipeline) = e.now();
    if state == State::Linked {
        LINKED_DRAWS.fetch_add(1, Relaxed);
    }
    let pending = state == State::Making;
    if pending {
        SKIPPED.fetch_add(1, Relaxed);
        e.skip();
    }
    PENDING.set(if pending { BEING_MADE } else { 0 });
    pipeline
}

/// Makes the pipeline of a new entry. `record`: the one it is made ahead from, 0: none.
pub fn build_dispatch(host: &Host, job: Claim, d: &Dispatch, module: u64, ask: Ask, record: u64) {
    let made = make::dispatch(host, ask, d.shader, d.layout.layout, module, &d.retyped);
    if made.left_out {
        job.publish(State::LeftOut, 0);
        if ask == Ask::Frame {
            PENDING.set(LEFT_OUT);
        }
        return;
    }
    publish_dispatch(job, &made);
    // (noted before the save, so that the save after a long one has its key; one too large stays out of the list, and a
    // refused one with retyped images)
    let kept = !made.too_large && (made.pipeline != 0 || !d.is_retyped());
    if ask != Ask::Prewarm && kept {
        note_dispatch(host, d, made.ns);
    } else if ask == Ask::Prewarm && made.pipeline != 0 {
        prewarm::built(record, made.ns);
    }
    if made.slow {
        cache::slow_one();
    }
}

fn publish_dispatch(job: Claim, made: &Made) {
    let state = if made.pipeline == 0 {
        State::Refused
    } else {
        State::Made
    };
    job.publish(state, made.pipeline);
}

#[inline]
fn dispatch_result(e: &Entry, frame: bool) -> (u64, bool) {
    let (state, pipeline) = e.now();
    if state == State::LeftOut && frame {
        PENDING.set(LEFT_OUT);
    }
    (pipeline, false)
}

/// The pipeline of a dispatch, and whether it is new. `frame`: one of the frame's, whose pipeline a background thread may
/// make when it `may_skip` (`DM_VK_CS_ASYNC`; with retyped images `DM_VK_CS_ASYNC_RETYPE`): Ocarina of Time's effect shaders
/// took 3.5-4.4 s each on Qualcomm's driver the first time an effect appeared. A skipped dispatch leaves its outputs as they
/// were ([`pn_vkb_dispatch_keeps`]).
fn dispatch(
    host: &'static Host,
    d: Dispatch,
    frame: bool,
    may_skip: bool,
    ahead: Option<u64>,
) -> (u64, bool) {
    let live = host.live();
    let on = |of: fn(&rt_config::PnLiveControls) -> &std::sync::atomic::AtomicBool| {
        live.is_none_or(|l| of(l).load(Relaxed))
    };
    // SAFETY: the host's function.
    let left = |key| host.c.left.is_some_and(|f| unsafe { f(key) });
    if on(|l| &l.skip_ndve) && left(d.shader.key()) {
        return (0, false);
    }
    let key = ComputeKey {
        shader: std::ptr::from_ref(d.shader).addr(),
        layout: d.layout.layout,
        retyped: d.retyped,
    };
    let epoch = DISPATCH_CACHE_GEN.load(Acquire);
    let base_unknown =
        d.retyped[0] | d.retyped[1] | d.retyped[2] == 0 && !d.shader.compute_module_known();
    if ahead.is_none() && !base_unknown {
        if let Some(e) = COMPUTE_CACHE.with(|c| c.get(&key, epoch)) {
            return dispatch_result(e, frame);
        }
        if let Some((k, e)) = DISPATCHES.find(&key, |k| *k == key)
            && !e.making()
        {
            prewarm::used(e.first_use());
            COMPUTE_CACHE.with(|c| c.insert(k, e, epoch));
            return dispatch_result(e, frame);
        }
    }
    let module = d.shader.compute_module(d.retyped);
    if module == 0 {
        return (0, false); // (a retyped one that cannot be made: the caller takes the base pipeline)
    }
    let later = frame
        && may_skip
        && ahead.is_none()
        && (!d.is_retyped() || on(|l| &l.cs_async_retype))
        && on(|l| &l.cs_async)
        && workers::threads(host) > 0;
    let maker = || ahead.map_or(0, |_| thread());
    let (e, job) = entry(&DISPATCHES, key, || Entry::new(ahead, maker()));
    let Some(job) = job else {
        if ahead.is_some() {
            return (0, false);
        }
        prewarm::used(e.first_use());
        if e.making() {
            if later {
                SKIPPED.fetch_add(1, Relaxed);
                e.skip();
                PENDING.set(BEING_MADE);
                return (0, false);
            }
            wait_for(host, e);
        }
        if !e.making()
            && let Some((k, found)) = DISPATCHES.find(&key, |k| *k == key)
        {
            COMPUTE_CACHE.with(|c| c.insert(k, found, epoch));
        }
        return dispatch_result(e, frame);
    };
    if !later {
        let ask = if ahead.is_some() {
            Ask::Prewarm
        } else {
            Ask::Frame
        };
        build_dispatch(host, job, &d, module, ask, ahead.unwrap_or(0));
        if ahead.is_none()
            && !e.making()
            && let Some((k, found)) = DISPATCHES.find(&key, |k| *k == key)
        {
            COMPUTE_CACHE.with(|c| c.insert(k, found, epoch));
        }
        return (e.now().1, true);
    }
    let layout = d.layout.layout;
    let made = make::dispatch(host, Ask::FrameTry, d.shader, layout, module, &d.retyped);
    if made.left_out {
        job.publish(State::LeftOut, 0);
        PENDING.set(LEFT_OUT);
    } else if made.pipeline != 0 {
        publish_dispatch(job, &made);
        note_dispatch(host, &d, made.ns);
    } else {
        workers::queue_dispatch(host, job, d);
        PENDING.set(BEING_MADE);
        SKIPPED.fetch_add(1, Relaxed);
    }
    if (made.left_out || made.pipeline != 0)
        && let Some((k, found)) = DISPATCHES.find(&key, |k| *k == key)
    {
        COMPUTE_CACHE.with(|c| c.insert(k, found, epoch));
    }
    (made.pipeline, true)
}

/// The shaders by stage as the table tells them apart.
fn addresses(sh: &Shaders) -> [usize; 8] {
    sh.map(|s| s.map_or(0, |s| std::ptr::from_ref(s).addr()))
}

/// The pipeline of a draw with these `VKA_NSTAGE` shaders, that layout and `vka_gkey`; 0: its draw is skipped
/// ([`pn_vkb_pending`] says why). The frame path's thread only; for a pipeline already made it takes no lock and allocates
/// nothing.
///
/// # Safety
/// `sh` points to that many pointers, each null or a shader that lives as long as the process (`vka_shader`); the others
/// are readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_draw_pipeline(
    sh: *const *const PnVkbPipelineShader,
    layout: *const PnVkbLayout,
    key: *const c_void,
) -> u64 {
    // SAFETY: per contract.
    let (sh, layout, key) = unsafe { (shaders(sh), &*layout, &*key.cast::<Key>()) };
    let at = addresses(&sh);
    let parts = GraphicsParts {
        shaders: &at,
        layout: layout.layout,
        state: key,
    };
    let mode = PIPE_FAST.load(Relaxed);
    if mode > 0 && DRAW_CACHE.with(|c| c.sync_epoch(DRAW_CACHE_GEN.load(Acquire))) {
        LAST.set(None);
    }
    if let Some((k, e)) = LAST.get()
        && parts.is(k)
    {
        return used(e);
    }
    let find = || DRAWS.find(&parts, |k| parts.is(k)); // hashes about 1 KB
    let place = parts.place(if mode > 0 { DRAW_SETS } else { RECENT_PLACES });
    let recent = if mode > 0 {
        let recent = DRAW_CACHE.with(|c| {
            let found = c.get(place, &parts);
            c.report();
            found
        });
        if mode > 1 {
            checked(recent, find)
        } else {
            recent
        }
    } else {
        // (one still being made is looked for in the table: the draw may take it over)
        RECENT
            .with(|r| r[place].get())
            .filter(|(k, e)| parts.is(k) && !e.making())
    };
    if let Some((k, e)) = recent {
        LAST.set(Some((k, e)));
        return used(e);
    }
    let mut found = find();
    match found.filter(|(_, e)| !e.making()) {
        Some((_, e)) => prewarm::used(e.first_use()),
        None => {
            let new = || {
                Box::new(Draw {
                    shaders: sh,
                    layout: *layout,
                    key: *key,
                })
            };
            let Some(host) = host() else { return 0 };
            _ = catch_unwind(AssertUnwindSafe(|| draw(host, parts.key(), new, None)));
            if found.is_none() {
                found = find();
            }
        }
    }
    if let (Some((_, e)), Some(host)) = (found, host())
        && e.first_draw()
    {
        _ = catch_unwind(AssertUnwindSafe(|| note_input(host, &sh, key)));
    }
    LAST.set(found);
    if mode == 0 {
        RECENT.with(|r| r[place].set(found));
    } else if let Some(found) = found {
        DRAW_CACHE.with(|c| c.insert(place, found));
    }
    found.map_or(0, |(_, e)| used(e))
}

/// `DM_VK_PIPE_FAST=2`: a hit is what the table has for the draw; if not, it is said and the table's counts.
fn checked(recent: Option<Pair>, find: impl FnOnce() -> Option<Pair>) -> Option<Pair> {
    static WRONG: AtomicU64 = AtomicU64::new(0);
    let hit = recent?;
    let table = find().filter(|(_, e)| !e.making());
    if table.is_some_and(|(_, e)| std::ptr::eq(e, hit.1)) {
        return recent;
    }
    let n = WRONG.fetch_add(1, Relaxed) + 1;
    if n.is_power_of_two() {
        super::driver::red(&format!(
            "recent pipelines: a draw's is not the table's ({n} so far); the table's is used"
        ));
    }
    table
}

/// Whether the frame path's last lookup without a pipeline has one coming: 1 a background thread makes it; 2 a dispatch's
/// that is left out, as the driver crashed on it before (the base pipeline must not stand in for a retyped one); 0 the
/// driver refused it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_pending() -> c_int {
    PENDING.get()
}

/// The slot of `workers::kept` a `PN_PSO_SYNC_*` reason counts in, in the order the asynchronous line prints them.
fn kept_slot(why: c_int) -> usize {
    match why {
        PN_PSO_SYNC_SMALL => 0,
        PN_PSO_SYNC_BUDGET => 2,
        PN_PSO_SYNC_COPYBACK => 3,
        _ => 1, // PN_PSO_SYNC_WRITES
    }
}

/// The pipeline [`pn_vkb_draw_pipeline`] just returned none of, for a draw whose result the game keeps (`why`: a
/// `PN_PSO_SYNC_*`): skipped, such draws left Super Mario Odyssey black for a whole first run. The queued job is taken
/// back and made here; when a thread has it already the frame waits for that build, but not for the frame's budget alone:
/// that draw stays skipped. `count`, `w`, `h` are for the log.
///
/// # Safety
/// As [`pn_vkb_draw_pipeline`], with the same shaders.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_draw_pipeline_now(
    sh: *const *const PnVkbPipelineShader,
    why: c_int,
    count: i64,
    w: u32,
    h: u32,
) -> u64 {
    // SAFETY: per contract.
    let sh = unsafe { shaders(sh) };
    let entry = LAST.get().map(|(_, e)| e);
    let (Some(e), Some(host)) = (entry, host()) else {
        return 0;
    };
    let (state, pipeline) = e.now();
    if state != State::Making {
        if pipeline == 0 {
            PENDING.set(0); // refused
        }
        return pipeline;
    }
    let budget = why == PN_PSO_SYNC_BUDGET;
    if budget && pn_compile_busy() {
        return 0; // still queued: the budget does not wait for another thread's compile
    }
    SKIPPED.fetch_sub(1, Relaxed); // (counted as skipped by the lookup)
    let hits = STATS.lock().cache_hits;
    let since = host.now();
    let mut waited = false;
    if let Some((job, d, missing)) = workers::take_back(e) {
        _ = catch_unwind(AssertUnwindSafe(|| {
            build(host, job, d, Ask::Frame, missing, 0)
        }));
    } else if budget {
        SKIPPED.fetch_add(1, Relaxed);
        return 0;
    } else if e.making() {
        waited = true;
        raise(e.maker());
        e.wait();
    }
    let ns = host.now() - since;
    let cached = STATS.lock().cache_hits != hits;
    let first = workers::kept(kept_slot(why), ns, cached, waited);
    PENDING.set(0);
    let pipeline = e.now().1;
    if first {
        // SAFETY: a string of the process.
        let why = unsafe { CStr::from_ptr(pn_pso_sync_reason_name(why)) };
        let key = |at: usize| key_of(sh[at]);
        log(&format!(
            "asynchronous pipelines: a draw not skipped, its pipeline made on the frame path ({}; first of this kind): vertex {:016x} pixel {:016x} geometry {:016x}, {count} vertices or indices, target {w}x{h}, {:.1} ms{}{}{}",
            why.to_string_lossy(),
            key(VERTEX),
            key(PIXEL),
            key(GEOMETRY),
            ns as f64 / 1e6,
            if cached {
                ", from the pipeline cache"
            } else {
                ""
            },
            if waited {
                ", waited for a background thread that had it"
            } else {
                ""
            },
            if pipeline == 0 { ", refused" } else { "" },
        ));
    }
    pipeline
}

/// The pipeline of a dispatch, with its images at the five masks `retyped` read as another type (uint, sint, float, raw
/// RGBA16F, raw RG16F), 0: none, as [`pn_vkb_pending`] says. `frame`: one of the frame's; with `may_skip` a background thread
/// may make it.
///
/// # Safety
/// `cs` is a shader that lives as long as the process, `layout` readable, `retyped` holds five.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_dispatch_pipeline(
    cs: *const PnVkbPipelineShader,
    layout: *const PnVkbLayout,
    retyped: *const u64,
    frame: bool,
    may_skip: bool,
) -> u64 {
    if frame {
        PENDING.set(0);
    }
    // SAFETY: per contract.
    let d = unsafe { Dispatch::read(cs, layout, retyped) };
    let Some(host) = host() else { return 0 };
    catch_unwind(AssertUnwindSafe(|| {
        dispatch(host, d, frame, may_skip, None).0
    }))
    .unwrap_or(0)
}

/// Whether what a dispatch of `x` by `y` by `z` groups writes is read as a value, so that it is never skipped: one invocation
/// that writes a storage buffer, a storage texel buffer or raw global memory sets counters the CPU reads back (Unravel Two's
/// particles, whose old count led past the end of their buffer) or the group counts of a later indirect dispatch (Princess
/// Peach: Showtime!). The counts of an `indirect` one are not known here.
///
/// # Safety
/// `cs` is a shader that lives as long as the process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_dispatch_keeps(
    cs: *const PnVkbPipelineShader,
    x: i32,
    y: i32,
    z: i32,
    indirect: bool,
) -> bool {
    // SAFETY: per contract.
    let cs = unsafe { &*cs };
    !indirect && [x, y, z] == [1; 3] && cs.entry().local == [1; 3] && writes_buffer(cs.binds())
}

/// Only a shader that stores through raw global memory has its write log, so the log alone tells, as in `draw_writes`
/// (`vka_draw.c`).
fn writes_buffer(binds: &[Bind]) -> bool {
    const STORAGE_TEXEL_BUFFER: u8 = 5; // VkDescriptorType
    binds.iter().any(|b| {
        b.kind == GMEM_LOG
            || b.flags & RW != 0
                && (matches!(b.kind, SBUF | SBUF_UBO) || b.desc == STORAGE_TEXEL_BUFFER)
    })
}

/// Makes a draw's pipeline ahead of it, from the prewarm's record of hash `record`; false: it is there, or another thread
/// makes it.
pub fn draw_ahead(host: &'static Host, d: Draw, record: u64) -> bool {
    let k = GraphicsKey {
        shaders: addresses(&d.shaders),
        layout: d.layout.layout,
        state: d.key,
    };
    draw(host, k, || Box::new(d), Some(record)).1
}

/// The same for a dispatch's.
pub fn dispatch_ahead(host: &'static Host, d: Dispatch, record: u64) -> bool {
    dispatch(host, d, false, false, Some(record)).1
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_pso::PN_PSO_SYNC_WRITES;
    use rt_pso::module::library::{CBUF, IMG};

    #[test]
    fn a_write_into_a_buffer_is_told_from_other_bindings() {
        let bind = |kind, desc, flags| Bind {
            kind,
            desc,
            flags,
            ..Default::default()
        };
        // VkDescriptorType: 7 a storage buffer, 5 a storage texel buffer, 3 a storage image, 6 a uniform buffer
        let read = bind(SBUF, 7, 0);
        assert!(!writes_buffer(&[]));
        assert!(!writes_buffer(&[read, bind(CBUF, 6, 0), bind(IMG, 3, RW)]));
        for written in [bind(SBUF, 7, RW), bind(SBUF_UBO, 7, RW), bind(IMG, 5, RW)] {
            assert!(writes_buffer(&[read, written]), "{written:?}");
        }
        assert!(!writes_buffer(&[bind(IMG, 5, 0)]));
        // raw global memory: the pool table (DMSH_VK_KIND_GMEM_MAP) is there for a load too, the write log for a store only
        let map = bind(20, 7, 0);
        assert!(!writes_buffer(&[map]));
        for log in [bind(GMEM_LOG, 7, RW), bind(GMEM_LOG, 7, 0)] {
            assert!(writes_buffer(&[map, log]), "{log:?}");
        }
    }

    #[test]
    fn pending_pipeline_counts_as_warm_skip_not_refusal() {
        let making = Entry::new(None, 0);
        let before = SKIPPED.load(Relaxed);
        assert_eq!(used(&making), 0);
        assert_eq!(PENDING.get(), BEING_MADE);
        assert_eq!(SKIPPED.load(Relaxed), before + 1);

        let table = Grown::<u32, Entry>::new(4);
        let (e, job) = entry(&table, 1, || Entry::new(None, 0));
        job.expect("fresh entry").publish(State::Refused, 0);
        let before_refused = SKIPPED.load(Relaxed);
        assert_eq!(used(e), 0);
        assert_eq!(PENDING.get(), 0);
        assert_eq!(SKIPPED.load(Relaxed), before_refused);
    }

    #[test]
    fn each_sync_reason_counts_in_its_own_slot() {
        let slots = [
            PN_PSO_SYNC_SMALL,
            PN_PSO_SYNC_WRITES,
            PN_PSO_SYNC_BUDGET,
            PN_PSO_SYNC_COPYBACK,
        ]
        .map(kept_slot);
        assert_eq!(slots, [0, 1, 2, 3]);
    }

    fn leak_entry(state: State, pipeline: u64) -> &'static Entry {
        if state == State::Making {
            return Box::leak(Box::new(Entry::new(None, 0)));
        }
        let table = Box::leak(Box::new(Grown::<u32, Entry>::new(4)));
        let (te, job) = entry(table, 0, || Entry::new(None, 0));
        job.expect("fresh entry").publish(state, pipeline);
        te
    }

    fn leak_compute(key: ComputeKey, state: State, pipeline: u64) -> ComputePair {
        (Box::leak(Box::new(key)), leak_entry(state, pipeline))
    }

    /// Keys of draws that all share one set.
    fn colliding_draws<const N: usize>() -> [&'static GraphicsKey; N] {
        // SAFETY: a key is plain numbers.
        let state: Key = unsafe { std::mem::zeroed() };
        let key = |vertex: usize| {
            let mut shaders = [0; 8];
            shaders[VERTEX] = vertex;
            GraphicsKey {
                shaders,
                layout: 5,
                state,
            }
        };
        let mut keys = (1..).map(|i| key(0x10_0000 + i * 0x40));
        let first = keys.next().unwrap();
        let set = parts(&first).place(DRAW_SETS);
        let mut all =
            std::iter::once(first).chain(keys.filter(|k| parts(k).place(DRAW_SETS) == set));
        std::array::from_fn(|_| &*Box::leak(Box::new(all.next().unwrap())))
    }

    fn parts(k: &GraphicsKey) -> GraphicsParts<'_> {
        GraphicsParts {
            shaders: &k.shaders,
            layout: k.layout,
            state: &k.state,
        }
    }

    #[test]
    fn two_draws_of_one_set_in_turn_both_stay_and_a_third_takes_the_older_place() {
        let cache = DrawCache::new();
        let [a, b, c] = colliding_draws();
        let set = parts(a).place(DRAW_SETS);
        let get = |k: &GraphicsKey| cache.get(set, &parts(k)).map(|(_, e)| e.now().1);
        cache.insert(set, (a, leak_entry(State::Made, 1)));
        assert_eq!((get(a), get(b)), (Some(1), None));
        cache.insert(set, (b, leak_entry(State::Made, 2)));
        for _ in 0..4 {
            assert_eq!((get(a), get(b)), (Some(1), Some(2)));
        }
        assert_eq!(get(a), Some(1)); // now b is the older one
        cache.insert(set, (c, leak_entry(State::Made, 3)));
        assert_eq!((get(a), get(b), get(c)), (Some(1), None, Some(3)));
        // the same key again takes its own place, not the other's
        cache.insert(set, (a, leak_entry(State::Made, 4)));
        assert_eq!((get(a), get(c)), (Some(4), Some(3)));
        // the same place, another layout
        let other = GraphicsKey { layout: 6, ..*a };
        assert_eq!(get(&other), None);
    }

    #[test]
    fn a_draw_being_made_is_left_to_the_table_and_a_new_generation_forgets() {
        let cache = DrawCache::new();
        let [a, b] = colliding_draws();
        let set = parts(a).place(DRAW_SETS);
        cache.insert(set, (a, leak_entry(State::Making, 0)));
        assert!(cache.get(set, &parts(a)).is_none() && cache.ways[set][0].get().is_none());
        cache.insert(set, (a, leak_entry(State::Made, 1)));
        cache.insert(set, (b, leak_entry(State::Made, 2)));
        assert!(!cache.sync_epoch(0));
        assert!(cache.sync_epoch(7) && !cache.sync_epoch(7));
        assert!(cache.get(set, &parts(a)).is_none() && cache.get(set, &parts(b)).is_none());
        assert_eq!(cache.recent[set].get(), 0);
    }

    #[test]
    fn a_checked_hit_that_is_not_the_tables_gives_way() {
        let [a, b] = colliding_draws();
        let (e, other) = (leak_entry(State::Made, 1), leak_entry(State::Made, 2));
        let of = |p: Option<Pair>| p.map(|(_, e)| e.now().1);
        assert_eq!(of(checked(Some((a, e)), || Some((a, e)))), Some(1));
        assert_eq!(of(checked(Some((a, e)), || Some((b, other)))), Some(2));
        assert_eq!(of(checked(Some((a, e)), || None)), None);
        assert_eq!(of(checked(None, || unreachable!())), None);
    }

    #[test]
    fn compute_tls_cache_hits_misses_and_evicts_on_collision() {
        let cache = ComputeTlsCache::new();
        let epoch = 1;
        let base = ComputeKey {
            shader: 0x10_0000,
            layout: 42,
            retyped: [0; 5],
        };
        let (k_base, e_base) = leak_compute(base, State::Made, 1001);
        assert!(cache.get(&base, epoch).is_none());

        cache.insert(k_base, e_base, epoch);
        assert_eq!(cache.get(&base, epoch).unwrap().now(), (State::Made, 1001));

        // Any single field difference in ComputeKey must miss.
        let mut diff_shader = base;
        diff_shader.shader += 8;
        assert!(cache.get(&diff_shader, epoch).is_none());

        let mut diff_layout = base;
        diff_layout.layout += 1;
        assert!(cache.get(&diff_layout, epoch).is_none());

        for i in 0..5 {
            let mut diff_mask = base;
            diff_mask.retyped[i] = 1;
            assert!(cache.get(&diff_mask, epoch).is_none());
        }

        // Find a distinct key that collides into the same recent slot as `base`.
        let slot = compute_place(&base);
        let mut colliding_key = ComputeKey {
            shader: base.shader + 0x100,
            ..base
        };
        while compute_place(&colliding_key) != slot {
            colliding_key.shader += 0x100;
        }
        let (k_col, e_col) = leak_compute(colliding_key, State::Made, 2002);

        // Colliding lookup misses (exact key comparison) and inserting evicts `base` from `recent`.
        assert!(cache.get(&colliding_key, epoch).is_none());
        cache.insert(k_col, e_col, epoch);
        assert_eq!(
            cache.get(&colliding_key, epoch).unwrap().now(),
            (State::Made, 2002)
        );
        // `base` was evicted from both `last` and `recent[slot]`.
        assert!(cache.get(&base, epoch).is_none());

        // Non-colliding key stays in `recent` and promotes to `last` on hit.
        let mut other_key = ComputeKey {
            shader: base.shader + 0x80,
            ..base
        };
        while compute_place(&other_key) == slot {
            other_key.shader += 0x80;
        }
        let (k_other, e_other) = leak_compute(other_key, State::Made, 3003);
        cache.insert(k_other, e_other, epoch);
        assert_eq!(
            cache.get(&colliding_key, epoch).unwrap().now(),
            (State::Made, 2002)
        );
        assert_eq!(
            cache.get(&other_key, epoch).unwrap().now(),
            (State::Made, 3003)
        );
        assert_eq!(cache.last.get().unwrap().0, &other_key);
    }

    #[test]
    fn compute_tls_cache_invalidates_on_generation_bump_and_skips_making() {
        let cache = ComputeTlsCache::new();
        let gen1 = bump_dispatch_cache_gen();
        let k1 = ComputeKey {
            shader: 0x20_0000,
            layout: 7,
            retyped: [1, 2, 3, 4, 5],
        };
        let (k1_ref, e1_made) = leak_compute(k1, State::Made, 777);
        let k_making = ComputeKey {
            shader: 0x20_0100,
            layout: 7,
            retyped: [0; 5],
        };
        let (km_ref, e_making) = leak_compute(k_making, State::Making, 0);

        // In-flight entries are never cached.
        cache.insert(km_ref, e_making, gen1);
        assert!(cache.get(&k_making, gen1).is_none());

        // Made entry hits under gen1, then is invalidated immediately when gen bumps.
        cache.insert(k1_ref, e1_made, gen1);
        assert_eq!(cache.get(&k1, gen1).unwrap().now(), (State::Made, 777));

        let gen2 = bump_dispatch_cache_gen();
        assert!(gen2 > gen1);
        assert!(cache.get(&k1, gen2).is_none());
        assert!(cache.last.get().is_none());
        assert!(cache.recent[compute_place(&k1)].get().is_none());

        // Re-inserting under gen2 works cleanly.
        cache.insert(k1_ref, e1_made, gen2);
        assert_eq!(cache.get(&k1, gen2).unwrap().now(), (State::Made, 777));

        // `dispatch_result` marks LEFT_OUT only on frame lookups.
        let (_, e_left) = leak_compute(k1, State::LeftOut, 0);
        PENDING.set(0);
        assert_eq!(dispatch_result(e_left, false), (0, false));
        assert_eq!(PENDING.get(), 0);
        assert_eq!(dispatch_result(e_left, true), (0, false));
        assert_eq!(PENDING.get(), LEFT_OUT);
        PENDING.set(0);
    }
}
