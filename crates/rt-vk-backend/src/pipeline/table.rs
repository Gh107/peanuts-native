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
use super::threads::raise;
use super::workers::{self, Dispatch, Draw, SKIPPED, WAITED_NS};
use rt_pso::PnTfLayout;
use rt_pso::compile_guard::thread;
use rt_pso::grown::Grown;
use rt_pso::pipeline_table::*;
use rt_pso::prewarm;
use rt_pso::prewarm::record::*;
use rt_pso::{PN_PSO_SYNC_BUDGET, PN_PSO_SYNC_SMALL, pn_pso_sync_reason_name};
use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering::*};

static DRAWS: LazyLock<Grown<GraphicsKey, Entry>> = LazyLock::new(|| Grown::new(8192));
static DISPATCHES: LazyLock<Grown<ComputeKey, Entry>> = LazyLock::new(|| Grown::new(1024));
static LINKED_DRAWS: AtomicU64 = AtomicU64::new(0);

/// [`pn_vkb_pending`]
const BEING_MADE: c_int = 1;
const LEFT_OUT: c_int = 2;

thread_local! {
    /// The frame path's last draw: draws in a row often share their pipeline.
    static LAST: RefCell<Option<(GraphicsKey, &'static Entry)>> = const { RefCell::new(None) };
    static PENDING: Cell<c_int> = const { Cell::new(0) };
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

/// Into the prewarm's list, unless the pipeline is one of a shader the library does not have.
fn note(host: &Host, kind: u8, slots: [Option<&PnVkbPipelineShader>; 5], key: &[u8]) {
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
        return;
    }
    if capture > 0 {
        keys[0] = slots[0].map_or(0, |s| s.entry().key);
    }
    prewarm::made(kind, keys, key, (capture > 0).then_some(&layout));
}

/// A pipeline a draw needed, missing since `since`: into the prewarm's list, and why it was not there.
pub fn note_draw(host: &Host, d: &Draw, since: u64, linked: bool, place: &str) {
    let s = &d.shaders;
    let (kind, slots) = if s[MESH].is_some() {
        (PN_PREWARM_MESH, [s[MESH], s[PIXEL], s[TASK], None, None])
    } else {
        (PN_PREWARM_GRAPHICS, [s[0], s[1], s[2], s[3], s[4]])
    };
    let key = GraphicsKey::state_bytes(&d.key);
    note(host, kind, slots, key);
    let ms = (host.now() - since) as f64 / 1e6;
    let most = host.cfg().map_or(64, |c| c.pso.prewarm_why);
    prewarm::explain(kind, &slots.map(key_of), key, ms, linked, place, most);
}

/// A record without masks, with the integer ones (16 bytes) or with all five (an older host skips such a one). Without
/// the masks in the list no start made these variants ahead: 7 of Age of Calamity's, 0.8-3.9 s each, froze its first
/// battle for 15 s.
fn note_dispatch(host: &Host, d: &Dispatch) {
    let bytes: Vec<u8> = d.retyped.iter().flat_map(|m| m.to_ne_bytes()).collect();
    let n = match d.retyped {
        [0, 0, 0, ..] => 0,
        [_, _, 0, ..] => 16,
        _ => 40,
    };
    let slots = [Some(d.shader), None, None, None, None];
    note(host, PN_PREWARM_COMPUTE, slots, &bytes[..n]);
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

/// Makes the pipeline of a new entry, by any means.
pub fn build(host: &'static Host, job: Claim, d: Box<Draw>, ask: Ask, since: u64) {
    let made = make::graphics(host, ask, d.shaders, &d.layout, &d.key);
    if made.left_out {
        job.publish(State::LeftOut, 0);
        return;
    }
    if made.slow {
        cache::slow_one();
    }
    match ask {
        Ask::Prewarm => {}
        Ask::Background => note_draw(host, &d, since, made.linked, " in the background"),
        _ => note_draw(host, &d, since, made.linked, " on the frame path"),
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
        build(host, job, d, ask, since);
        return (e, true);
    }
    let made = make::graphics(host, Ask::FrameTry, d.shaders, &d.layout, &d.key);
    if made.part_missing
        && let Some(f) = host.c.missing
    {
        // SAFETY: the host's function, a draw's shaders and key.
        unsafe { f(d.shaders.as_ptr().cast(), (&raw const d.key).cast()) };
    }
    if made.pipeline != 0 {
        note_draw(host, &d, since, made.linked, " on the frame path");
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
    }
    PENDING.set(if pending { BEING_MADE } else { 0 });
    pipeline
}

/// Makes the pipeline of a new entry.
pub fn build_dispatch(host: &Host, job: Claim, d: &Dispatch, module: u64, ask: Ask) {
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
        note_dispatch(host, d);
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

/// The pipeline of a dispatch, and whether it is new. `frame`: one of the frame's, whose pipeline a background thread may
/// make (`DM_VK_CS_ASYNC`; with retyped images `DM_VK_CS_ASYNC_RETYPE`): Ocarina of Time's effect shaders took 3.5-4.4 s
/// each on Qualcomm's driver the first time an effect appeared. A skipped dispatch leaves its outputs as they were.
fn dispatch(host: &'static Host, d: Dispatch, frame: bool, ahead: Option<u64>) -> (u64, bool) {
    let live = host.live();
    let on = |of: fn(&rt_config::PnLiveControls) -> &std::sync::atomic::AtomicBool| {
        live.is_none_or(|l| of(l).load(Relaxed))
    };
    // SAFETY: the host's function.
    let left = |key| host.c.left.is_some_and(|f| unsafe { f(key) });
    if on(|l| &l.skip_ndve) && left(d.shader.key()) {
        return (0, false);
    }
    let module = d.shader.compute_module(d.retyped);
    if module == 0 {
        return (0, false); // (a retyped one that cannot be made: the caller takes the base pipeline)
    }
    let later = frame
        && ahead.is_none()
        && (!d.is_retyped() || on(|l| &l.cs_async_retype))
        && on(|l| &l.cs_async)
        && workers::threads(host) > 0;
    let maker = || ahead.map_or(0, |_| thread());
    let key = ComputeKey {
        shader: std::ptr::from_ref(d.shader).addr(),
        layout: d.layout.layout,
        retyped: d.retyped,
    };
    let (e, job) = entry(&DISPATCHES, key, || Entry::new(ahead, maker()));
    let Some(job) = job else {
        if ahead.is_some() {
            return (0, false);
        }
        prewarm::used(e.first_use());
        if e.making() {
            if later {
                SKIPPED.fetch_add(1, Relaxed);
                PENDING.set(BEING_MADE);
                return (0, false);
            }
            wait_for(host, e);
        }
        let (state, pipeline) = e.now();
        if state == State::LeftOut && frame {
            PENDING.set(LEFT_OUT);
        }
        return (pipeline, false);
    };
    if !later {
        let ask = if ahead.is_some() {
            Ask::Prewarm
        } else {
            Ask::Frame
        };
        build_dispatch(host, job, &d, module, ask);
        return (e.now().1, true);
    }
    let layout = d.layout.layout;
    let made = make::dispatch(host, Ask::FrameTry, d.shader, layout, module, &d.retyped);
    if made.left_out {
        job.publish(State::LeftOut, 0);
        PENDING.set(LEFT_OUT);
    } else if made.pipeline != 0 {
        publish_dispatch(job, &made);
        note_dispatch(host, &d);
    } else {
        workers::queue_dispatch(host, job, d);
        PENDING.set(BEING_MADE);
        SKIPPED.fetch_add(1, Relaxed);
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
    LAST.with_borrow_mut(|last| {
        if let Some((k, e)) = last
            && k.is(&at, layout.layout, key)
        {
            return used(e);
        }
        let k = GraphicsKey {
            shaders: at,
            layout: layout.layout,
            state: *key,
        };
        let e = match DRAWS.get(&k) {
            Some(e) if !e.making() => {
                prewarm::used(e.first_use());
                e
            }
            _ => {
                let new = || {
                    Box::new(Draw {
                        shaders: sh,
                        layout: *layout,
                        key: *key,
                    })
                };
                let Some(host) = host() else { return 0 };
                let e = catch_unwind(AssertUnwindSafe(|| draw(host, k, new, None).0));
                let Ok(e) = e else { return 0 };
                e
            }
        };
        *last = Some((k, e));
        used(e)
    })
}

/// Whether the frame path's last lookup without a pipeline has one coming: 1 a background thread makes it; 2 a dispatch's
/// that is left out, as the driver crashed on it before (the base pipeline must not stand in for a retyped one); 0 the
/// driver refused it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_pending() -> c_int {
    PENDING.get()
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
    let entry = LAST.with_borrow(|last| last.as_ref().map(|(_, e)| *e));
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
            build(host, job, d, Ask::Frame, missing)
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
    let reason = match why {
        PN_PSO_SYNC_SMALL => 0,
        PN_PSO_SYNC_BUDGET => 2,
        _ => 1,
    };
    let first = workers::kept(reason, ns, cached, waited);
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
/// RGBA16F, raw RG16F), 0: none, as [`pn_vkb_pending`] says. `frame`: a background thread may make it.
///
/// # Safety
/// `cs` is a shader that lives as long as the process, `layout` readable, `retyped` holds five.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_dispatch_pipeline(
    cs: *const PnVkbPipelineShader,
    layout: *const PnVkbLayout,
    retyped: *const u64,
    frame: bool,
) -> u64 {
    if frame {
        PENDING.set(0);
    }
    // SAFETY: per contract.
    let d = unsafe { Dispatch::read(cs, layout, retyped) };
    let Some(host) = host() else { return 0 };
    catch_unwind(AssertUnwindSafe(|| dispatch(host, d, frame, None).0)).unwrap_or(0)
}

/// Makes a draw's pipeline ahead of it, from the prewarm's record of hash `record`; false: it is there, or another thread
/// makes it.
///
/// # Safety
/// As [`pn_vkb_draw_pipeline`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_draw_ahead(
    sh: *const *const PnVkbPipelineShader,
    layout: *const PnVkbLayout,
    key: *const c_void,
    record: u64,
) -> bool {
    // SAFETY: per contract.
    let (shaders, layout, key) = unsafe { (shaders(sh), *layout, *key.cast::<Key>()) };
    let k = GraphicsKey {
        shaders: addresses(&shaders),
        layout: layout.layout,
        state: key,
    };
    let new = || {
        Box::new(Draw {
            shaders,
            layout,
            key,
        })
    };
    let Some(host) = host() else { return false };
    catch_unwind(AssertUnwindSafe(|| draw(host, k, new, Some(record)).1)).unwrap_or(false)
}

/// The same for a dispatch's.
///
/// # Safety
/// As [`pn_vkb_dispatch_pipeline`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_dispatch_ahead(
    cs: *const PnVkbPipelineShader,
    layout: *const PnVkbLayout,
    retyped: *const u64,
    record: u64,
) -> bool {
    // SAFETY: per contract.
    let d = unsafe { Dispatch::read(cs, layout, retyped) };
    let Some(host) = host() else { return false };
    let ask = || dispatch(host, d, false, Some(record)).1;
    catch_unwind(AssertUnwindSafe(ask)).unwrap_or(false)
}
