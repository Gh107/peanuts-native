// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The pipelines of earlier runs ([`rt_pso::prewarm`]) made again as soon as a run opens its caches, by `vk-prewarm` threads
//! (`DM_VK_PREWARM`, at most 4) under the game's: with the driver's pipeline cache warm each costs 1-4 ms, with it cold (a
//! new driver) a compile of 60-100 ms, some vertex and mesh ones 2-9 s on Qualcomm's compiler. Ocarina of Time's title
//! scene alone needs about 130, so only several threads are done before the game's first 3D frame.
//!
//! Qualcomm's driver before 512.800 does not make the list (the HAL's default): 512.676 appears to keep about 6 MB outside
//! the process per pipeline, and the ~650 of Fire Emblem Fortune's Weave took MemAvailable from 3.3 GB to 1.1-1.6 GB, until
//! the low-memory killer ended the game. With Smoother next start it makes what the runs before used, and stops when memory
//! is short.
//!
//! Smoother next start: what the runs before used comes first, their transform feedback capture pipelines before that, and
//! the game's start waits for those alone; the rest goes on in the background. Until a run has written down what it used, the
//! start waits for the whole list: a first start with the profile's to its end, another at most `DM_VK_PREWARM_WAIT_S`.

use super::cache;
use super::compile;
use super::compute_warm;
use super::describe::*;
use super::driver::log;
use super::gate::pn_vkb_long_load;
use super::layouts::PnVkbLayout;
use super::make::{self, Host, host};
use super::programs::programs;
use super::slow_parts;
use super::startup::{self, BUILDS};
use super::table::{dispatch_ahead, draw_ahead};
use super::threads::{start, stay_back};
use super::workers::{Dispatch, Draw, Pass, WAITED_NS, one, waiting_draws};
use crate::texture::{key_ahead, vertex_format};
use rt_gpu_hal::adaptive::{PnBackoffSample, latest_backoff_sample};
use rt_gpu_hal::guard::{self, PN_GUARD_PREWARM};
use rt_pso::heavy::pn_heavy_has;
use rt_pso::module::host::Few;
use rt_pso::prewarm::record::*;
use rt_pso::prewarm::{self, Listed};
use rt_pso::pso_cache::{PrewarmOrder, prewarm_cap_for_ram, prewarm_should_stop};
use rt_pso::{PnTfLayout, prewarm::used::Capture};
use std::ffi::{CStr, c_int};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::thread::sleep;
use std::time::Duration;

/// What the replay knows of this start.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnVkbAheadNow {
    /// The player set `DM_VK_PREWARM`, `DM_VK_PREWARM_MAX`.
    pub set: bool,
    pub most_set: bool,
    /// The phone's memory in MiB.
    pub total_mb: u64,
}

/// What making pipelines ahead of their draws takes of the replay. Shaders live as long as the process.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbAheadHost {
    pub look: Option<unsafe extern "C" fn(now: *mut PnVkbAheadNow)>,
    /// The library's shader of a key, null: not there, or refused.
    pub shader: Option<unsafe extern "C" fn(key: u64) -> *const PnVkbPipelineShader>,
    /// A vertex shader's transform feedback variant for a layout an earlier run captured with, null: none.
    pub variant: Option<
        unsafe extern "C" fn(
            shader: *const PnVkbPipelineShader,
            layout: *const PnTfLayout,
        ) -> *const PnVkbPipelineShader,
    >,
    /// The layout of `VKA_NSTAGE` shaders; false: there is none.
    pub layout: Option<
        unsafe extern "C" fn(
            shaders: *const *const PnVkbPipelineShader,
            compute: bool,
            out: *mut PnVkbLayout,
        ) -> bool,
    >,
    /// The key is a compute form's or vertex shader's of a mesh draw that goes through compute (`diag/host/memu.rs`).
    pub mesh_form: Option<unsafe extern "C" fn(key: u64) -> bool>,
    /// Whether a mesh shader's vertex shader writes what this pixel shader reads; true for every other one.
    pub feeds: Option<
        unsafe extern "C" fn(
            vertex: *const PnVkbPipelineShader,
            pixel: *const PnVkbPipelineShader,
        ) -> bool,
    >,
    /// The keys of the library's compute shaders, at most `most` of them; how many it has, -1 without one.
    pub compute_shaders: Option<unsafe extern "C" fn(keys: *mut u64, most: c_int) -> c_int>,
    /// The device captures transform feedback; mesh draws go through compute; it has no vertex input dynamic state.
    pub captures: bool,
    pub mesh_compute: bool,
    pub static_input: bool,
    /// It steps an instanced stream every so many instances (`vertexAttributeInstanceRateDivisor`).
    pub divisor: bool,
    /// How many vertex bindings a pipeline can have (`maxVertexInputBindings`).
    pub bindings: u32,
}

impl PnVkbAheadHost {
    /// Whether this device can have the vertex input of a listed key, which another device may have written: one the driver
    /// does not know must not reach it. `format`: the device reads attributes of it.
    fn reads(&self, input: &PnVkbKeyVertex, format: impl Fn(u32) -> bool) -> bool {
        input_fits(input, self.divisor, self.bindings, format)
    }

    fn now(&self) -> PnVkbAheadNow {
        let mut now = PnVkbAheadNow::default();
        if let Some(f) = self.look {
            // SAFETY: the host's function, here and below.
            unsafe { f(&mut now) };
        }
        now
    }

    pub fn shader(&self, key: u64) -> Option<&'static PnVkbPipelineShader> {
        // SAFETY: null, or a shader that lives as long as the process.
        unsafe { self.shader?(key).as_ref() }
    }

    fn variant(
        &self,
        of: &PnVkbPipelineShader,
        c: &Capture,
    ) -> Option<&'static PnVkbPipelineShader> {
        // SAFETY: as above.
        unsafe { self.variant?(of, &c.layout).as_ref() }
    }

    pub fn layout(&self, shaders: &Shaders, compute: bool) -> Option<PnVkbLayout> {
        let mut out = PnVkbLayout::default();
        let shaders = shaders.map(|s| s.map_or(std::ptr::null(), std::ptr::from_ref));
        // SAFETY: as many shaders as the function reads.
        unsafe { self.layout?(shaders.as_ptr(), compute, &mut out) }.then_some(out)
    }

    fn mesh_form(&self, key: u64) -> bool {
        // SAFETY: as above.
        key != 0 && self.mesh_form.is_some_and(|f| unsafe { f(key) })
    }

    fn feeds(&self, vertex: &PnVkbPipelineShader, pixel: Option<&PnVkbPipelineShader>) -> bool {
        let pixel = pixel.map_or(std::ptr::null(), std::ptr::from_ref);
        // SAFETY: as above.
        self.feeds.is_none_or(|f| unsafe { f(vertex, pixel) })
    }
}

/// The start's wait, as the replay asked for it: whether there is one, and whether the profile has a list of its own.
static STARTS: AtomicBool = AtomicBool::new(false);
static SEEDED: AtomicBool = AtomicBool::new(false);
/// The threads that make the list and are not done.
static RUNNING: AtomicU32 = AtomicU32::new(0);
/// The start waits for what the runs before used, not for the whole list.
static WAITS_FOR_USED: AtomicBool = AtomicBool::new(false);
static RUN: OnceLock<Run> = OnceLock::new();

/// What the game's start waits for.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Wait {
    Nothing,
    /// What the runs before used.
    Used,
    /// The whole list, for at most so many ns.
    All(u64),
}

impl Wait {
    /// `starts`: a start may wait; `used`: how many the runs before used; `first`: the profile's list over a cold cache.
    /// With `learning` and none known as used, the runs before did not learn: an update turned it on. It may have changed
    /// the shaders too, and then the cache has little of the list. If it has all of it, that takes a second or so, once.
    /// `own_s`: the most seconds then.
    fn of(starts: bool, used: u32, first: bool, learning: bool, own_s: u32) -> Self {
        match (starts, used) {
            (false, _) => Self::Nothing,
            (_, 1..) => Self::Used,
            _ if first => Self::All(u64::MAX),
            _ if learning && own_s > 0 => Self::All(u64::from(own_s) * 1_000_000_000),
            _ => Self::Nothing,
        }
    }
}

const CHECKPOINT_EVERY_PIPELINES: u32 = 256;
const CHECKPOINT_EVERY_NS: u64 = 20_000_000_000;
const PARTS_CHECKPOINT_EVERY_PIPELINES: u32 = 1000;
const PARTS_CHECKPOINT_EVERY_NS: u64 = 60_000_000_000;
const SCRATCH_MERGE_EVERY: u32 = 64;
const CACHE_ONLY_MIN_LIST: u32 = 256;

/// Whether a cold non-hot seed record should compile cache-only and immediately release its temporary handle.
fn should_release_handle(cold_seed: bool, learned: bool, count: u32) -> bool {
    cold_seed && !learned && count > CACHE_ONLY_MIN_LIST
}

/// Whether a cold startup prewarm checkpoint is due by pipeline count or elapsed time.
fn checkpoint_due(since_checkpoint: u32, elapsed_ns: u64) -> bool {
    since_checkpoint >= CHECKPOINT_EVERY_PIPELINES || elapsed_ns >= CHECKPOINT_EVERY_NS
}

/// Whether flushing the `.parts` shader parts cache is due by pipeline count or elapsed time.
fn parts_checkpoint_due(since_parts: u32, elapsed_ns: u64) -> bool {
    since_parts >= PARTS_CHECKPOINT_EVERY_PIPELINES || elapsed_ns >= PARTS_CHECKPOINT_EVERY_NS
}

/// Worker-local scratch `VkPipelineCache` merged into the main cache in batches when `!compile::is_locked()`.
struct ScratchCache {
    cache: Option<cache::Owned>,
    pending: u32,
    failed: bool,
}

impl ScratchCache {
    fn new(enabled: bool) -> Self {
        let cache = if enabled {
            cache::Owned::new(&[])
        } else {
            None
        };
        let failed = enabled && cache.is_none();
        Self {
            cache,
            pending: 0,
            failed,
        }
    }

    fn handle(&self) -> Option<u64> {
        (!self.failed)
            .then(|| self.cache.as_ref().map(cache::Owned::handle))
            .flatten()
    }

    fn record_one(&mut self) {
        if self.cache.is_none() || self.failed {
            return;
        }
        self.pending += 1;
        if self.pending >= SCRATCH_MERGE_EVERY {
            self.flush(true);
        }
    }

    fn flush(&mut self, recreate: bool) {
        let Some(old) = self.cache.take() else {
            return;
        };
        let was_dirty = self.pending > 0;
        if was_dirty {
            if !cache::merge_into_main(&old) {
                log("prewarm: scratch pipeline cache merge failed; falling back to main cache");
                self.failed = true;
                self.pending = 0;
                drop(old);
                return;
            }
            self.pending = 0;
        }
        drop(old);
        if recreate && !self.failed {
            self.cache = cache::Owned::new(&[]);
            if self.cache.is_none() {
                self.failed = true;
            }
        }
    }
}

impl Drop for ScratchCache {
    fn drop(&mut self) {
        self.flush(false);
    }
}

/// Clears `Run::checkpointing` even if checkpointing panics.
struct CheckpointGuard<'a>(&'a AtomicBool);

impl Drop for CheckpointGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, SeqCst);
    }
}

/// This start's list and how far it is.
#[derive(Default)]
struct Run {
    order: PrewarmOrder,
    /// The capture pipelines, made before the list's.
    captures: u32,
    /// What the runs before used, those among them.
    used: u32,
    /// Nothing else is made: the driver holds memory for each pipeline.
    only: bool,
    /// Cold pipeline cache with a profile seed list.
    cold_seed: bool,
    listed: u32,
    least_mb: u32,
    /// Even one thread is too many: all end.
    low_memory: AtomicBool,
    /// Gameplay thermal/memory pause hysteresis latch (`>= 80 C` until `<= 72 C`, or thermal/memory pressure).
    thermal_paused: AtomicBool,
    /// Last logged gameplay backoff mode (0..=1) so transitions log once.
    last_backoff: AtomicU8,
    total_mb: u64,
    since: u64,
    /// The longest the start waits for the whole list.
    most_ns: u64,
    /// The threads there are; held until all are started.
    threads: Mutex<u32>,
    tickets: AtomicU32,
    ended: AtomicU32,
    next_capture: AtomicU32,
    next_mesh: AtomicU32,
    next: AtomicU32,
    used_done: AtomicU32,
    spared: AtomicU32,
    made: AtomicU32,
    there: AtomicU32,
    dropped: AtomicU32,
    handles_released: AtomicU32,
    checkpoints: AtomicU32,
    since_checkpoint: AtomicU32,
    last_checkpoint_ns: AtomicU64,
    since_parts_checkpoint: AtomicU32,
    last_parts_checkpoint_ns: AtomicU64,
    checkpointing: AtomicBool,
    memory_ns: AtomicU64,
    held_ns: AtomicU64,
}

/// One of the threads, until it is dropped.
struct Running;

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, SeqCst);
    }
}

/// A record or capture a thread took: it counts as done when this is dropped, with a build that panics too, or the
/// game's start would wait for it until the whole list is made.
struct Taken<'a> {
    run: &'a Run,
    /// The runs before used it.
    used: bool,
}

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        if self.used {
            add(&self.run.used_done);
        }
        if startup::counting() {
            startup::step();
        }
    }
}

/// What becomes of a record.
enum Make {
    It(Box<Shaders<'static>>),
    /// Not on this device: the record is kept.
    Leave,
    /// Nor on any other: it is dropped.
    Drop,
}

fn add(to: &AtomicU32) {
    to.fetch_add(1, SeqCst);
}

fn long(s: Option<&PnVkbPipelineShader>) -> bool {
    s.is_some_and(|s| pn_heavy_has(s.key()))
}

/// Background `vk-prewarm` CPU/thermal backoff mode during active gameplay.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GameplayBackoffMode {
    Full = 0,
    Paused = 1,
}

impl GameplayBackoffMode {
    fn label(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Paused => "paused",
        }
    }
}

fn gameplay_backoff_step(
    was_paused: bool,
    gameplay: bool,
    sample: PnBackoffSample,
) -> GameplayBackoffMode {
    if !gameplay {
        return GameplayBackoffMode::Full;
    }
    let temp = sample.temp_c_tenths;
    if temp >= 800
        || (was_paused && temp > 720)
        || sample.mem_pressure >= 1
        || sample.android_thermal_status > 0
    {
        GameplayBackoffMode::Paused
    } else {
        GameplayBackoffMode::Full
    }
}

impl Run {
    /// True once no more work remains for this worker (`first` also builds mesh records).
    fn work_exhausted(&self, first: bool) -> bool {
        let others = self.order.count.saturating_sub(self.order.mesh);
        self.next_capture.load(SeqCst) >= self.captures
            && self.next.load(SeqCst) >= others
            && (!first || self.next_mesh.load(SeqCst) >= self.order.mesh)
    }

    /// Applies gameplay thermal/memory backoff to background prewarm workers without affecting
    /// startup prewarm or on-demand gameplay pipeline compiles. Returns `false` if aborted or done.
    fn gameplay_backoff(&self, host: &Host, first: bool) -> bool {
        loop {
            if BUILDS.skipped() {
                return false;
            }
            let gameplay = !startup::counting();
            let sample = latest_backoff_sample();
            let was_paused = self.thermal_paused.load(Relaxed);
            let mode = gameplay_backoff_step(was_paused, gameplay, sample);
            let paused_now = mode == GameplayBackoffMode::Paused;
            if paused_now != was_paused {
                self.thermal_paused.store(paused_now, Relaxed);
            }
            if gameplay {
                let prev = self.last_backoff.swap(mode as u8, Relaxed);
                if prev != mode as u8 {
                    let temp_c = sample.temp_c_tenths as f32 / 10.0;
                    log(&format!(
                        "prewarm: gameplay backoff -> {} (temp={temp_c:.1} C, thermal={}, mem_pressure={})",
                        mode.label(),
                        sample.android_thermal_status,
                        sample.mem_pressure
                    ));
                }
            }
            let must_wait = paused_now || (!first && mode != GameplayBackoffMode::Full);
            if !must_wait {
                return true;
            }
            if self.low_memory.load(SeqCst)
                || self.work_exhausted(first)
                || (self.only
                    && prewarm_should_stop(
                        host.available_mb(),
                        self.total_mb,
                        self.least_mb.into(),
                    ))
            {
                return false;
            }
            sleep(Duration::from_millis(250));
            if BUILDS.skipped() {
                return false;
            }
            host.pause(!startup::counting());
        }
    }

    /// Makes the next one; false: this thread is done.
    fn step(&self, host: &'static Host, first: bool, scratch: &mut ScratchCache) -> bool {
        host.pause(!startup::counting());
        BUILDS.park();
        if BUILDS.skipped() || !self.gameplay_backoff(host, first) {
            return false;
        }
        let least = self.least_mb.into();
        let mut available = 0;
        if self.only {
            available = host.available_mb();
            if prewarm_should_stop(available, self.total_mb, least) {
                static ONCE: AtomicBool = AtomicBool::new(false);
                if !ONCE.swap(true, SeqCst) {
                    log(&format!(
                        "Smoother next start: the prewarm stopped at {available} MB available (DM_VK_PREWARM_MEM_MB={least} or <25% of {} MB): this driver holds memory for each pipeline",
                        self.total_mb
                    ));
                }
                return false;
            }
        } else if !self.has_memory(host, first) {
            return false;
        }
        if self.captures > 0 && !BUILDS.skipped() {
            let i = self.next_capture.fetch_add(1, SeqCst);
            if i < self.captures {
                let Some(_building) = BUILDS.enter() else {
                    return false;
                };
                let _taken = self.taken(true);
                self.capture(host, i);
                return true;
            }
        }
        let i = self.place(first);
        if i >= self.order.count || BUILDS.skipped() {
            return false;
        }
        let taken = self.taken(self.order.learned(i));
        // what only older runs used holds memory the game may need: made only with memory to spare
        if self.only && self.order.spares(i, available, least) {
            add(&self.spared);
        } else if !self.record(host, i, scratch) {
            std::mem::forget(taken); // (nothing was)
            return false;
        }
        true
    }

    fn taken(&self, used: bool) -> Taken<'_> {
        Taken { run: self, used }
    }

    /// The first thread makes the mesh pipelines, then what the others make.
    fn place(&self, first: bool) -> u32 {
        let mesh = self.order.mesh;
        if first {
            let i = self.next_mesh.fetch_add(1, SeqCst);
            if i < mesh {
                return i;
            }
        }
        mesh + self.next.fetch_add(1, SeqCst)
    }

    /// Every thread but the first waits while less than `DM_VK_PREWARM_MEM_MB` is available: compiles take the driver
    /// hundreds of MB each. With the game's first 3D scene loaded 1.1-1.9 GB were left, and four threads ran the phone out
    /// (Turnip: mprotect failing with ENOMEM, a crash at 83 s). The first goes on, but not under half of it: false, all end.
    /// The game may never draw with what is on the list, waiting for memory would hold up its start, and what is not made
    /// stays on the list for the next one.
    fn has_memory(&self, host: &Host, first: bool) -> bool {
        let mut since = None;
        loop {
            let available = host.available_mb();
            if self.too_low(available) && !self.low_memory.swap(true, SeqCst) {
                log(&format!(
                    "prewarm: stopped at {available} MiB available, under {} MiB (half of DM_VK_PREWARM_MEM_MB={})",
                    self.least_mb / 2,
                    self.least_mb
                ));
            }
            if self.low_memory.load(SeqCst) || first || !self.waits(available, BUILDS.skipped()) {
                break;
            }
            since.get_or_insert_with(|| host.now());
            sleep(Duration::from_millis(250));
            host.pause(!startup::counting());
        }
        if let Some(t) = since {
            self.memory_ns.fetch_add(host.now() - t, SeqCst);
        }
        !self.low_memory.load(SeqCst)
    }

    /// Too little for even one thread; 0: not known.
    fn too_low(&self, available_mb: u64) -> bool {
        (1..u64::from(self.least_mb / 2)).contains(&available_mb)
    }

    /// Not once the player starts the game anyway: the first thread makes no more then, and the start would wait for the
    /// others for as long as memory is short.
    fn waits(&self, available_mb: u64, skipped: bool) -> bool {
        let others = self.order.count - self.order.mesh;
        !skipped
            && (1..self.least_mb.into()).contains(&available_mb)
            && self.next.load(SeqCst) < others
    }

    /// Through the gate after what draws wait for, then held while another build of this shader runs.
    fn pass(&self, long: bool, key: u64) -> Pass {
        let pass = Pass::wait(false, long, key);
        self.held_ns.fetch_add(pass.held_ns, SeqCst);
        pass
    }

    fn done(&self, made: bool) {
        add(if made { &self.made } else { &self.there });
    }

    /// A transform feedback capture pipeline: its variant is made with the layout it was learned with. One whose shaders the
    /// library no longer has, which this device cannot capture, or of the other vertex input form is left out and ages out.
    fn capture(&self, host: &'static Host, i: u32) {
        let ahead = &host.c.ahead;
        let made_from = || {
            let c = prewarm::capture(i)?;
            if c.key.vertex.vin_static != u32::from(ahead.static_input) {
                return None;
            }
            let mut shaders = vertex_stages(ahead, &c.record.shaders)?;
            shaders[0] = Some(ahead.variant(shaders[0]?, c)?);
            Some((c, shaders, ahead.layout(&shaders, false)?))
        };
        let Some((c, shaders, layout)) = made_from() else {
            return;
        };
        let pass = self.pass(long(shaders[0]) || long(shaders[PIXEL]), key_of(shaders[0]));
        let d = Draw {
            shaders,
            layout,
            key: c.key,
        };
        let made = draw_ahead(host, d, c.hash); // (its first use is this run's too)
        drop(pass);
        self.done(made);
    }

    /// The pipeline of the record at place `i`; false: there is none, or the player starts the game anyway.
    fn record(&self, host: &'static Host, i: u32, scratch: &mut ScratchCache) -> bool {
        let Some(r) = prewarm::record(i) else {
            return false;
        };
        let (ahead, compute) = (&host.c.ahead, r.kind == PN_PREWARM_COMPUTE);
        let shaders = match shaders_of(ahead, &r) {
            Make::It(s) => Some(*s),
            Make::Leave => return true,
            Make::Drop => None,
        };
        let from = shaders.and_then(|s| Some((s, ahead.layout(&s, compute)?)));
        let Some((shaders, layout)) = from else {
            add(&self.dropped);
            prewarm::broken(i);
            return true;
        };
        let pre = shaders[match r.kind {
            PN_PREWARM_COMPUTE => COMPUTE,
            PN_PREWARM_MESH => MESH,
            _ => 0,
        }];
        while waiting_draws() > 0 && !startup::counting() {
            sleep(Duration::from_millis(2));
            host.pause(!startup::counting());
        }
        let _pass = self.pass(long(pre) || long(shaders[PIXEL]), key_of(pre));
        if self.low_memory.load(SeqCst) {
            return false; // (another thread found too little while this one waited for its turn)
        }
        let Some(_building) = BUILDS.enter() else {
            return false;
        };
        let cache_only = startup::prewarm_v2()
            && should_release_handle(self.cold_seed, self.order.learned(i), self.order.count);
        if let Some(shader) = shaders[COMPUTE] {
            let retyped = masks(r.key);
            if cache_only {
                let module = shader.compute_module(retyped);
                if module == 0 {
                    return true;
                }
                let scratch_h = scratch.handle();
                let since = std::time::Instant::now();
                let made = make::compute_cache_only(
                    host,
                    scratch_h,
                    shader,
                    layout.layout,
                    module,
                    &retyped,
                );
                let took = since.elapsed().as_nanos() as u64;
                if scratch_h.is_some() {
                    scratch.record_one();
                }
                if made {
                    prewarm::built(r.hash, took);
                    add(&self.handles_released);
                    add(&self.since_checkpoint);
                    add(&self.since_parts_checkpoint);
                }
                self.done(made);
                return true;
            }
            let d = Dispatch {
                shader,
                layout,
                retyped,
            };
            let made = dispatch_ahead(host, d, r.hash);
            if made {
                add(&self.since_checkpoint);
                add(&self.since_parts_checkpoint);
            }
            self.done(made);
            return true;
        }
        let mut key = Key::of(r.key);
        key.state = key_ahead(key.state);
        if key.vertex.vin_static == u32::from(ahead.static_input)
            && ahead.reads(&key.vertex, vertex_format)
        {
            if cache_only {
                let can_gpl = r.kind == PN_PREWARM_GRAPHICS
                    && host.links()
                    && programs().is_some_and(|p| {
                        p.cache.has_main() && !p.classic() && !slow_parts::whole()
                    });
                let since = std::time::Instant::now();
                if can_gpl && make::prepare(host, true, shaders, &layout, &key) {
                    prewarm::built(r.hash, since.elapsed().as_nanos() as u64);
                    add(&self.handles_released);
                    add(&self.since_checkpoint);
                    add(&self.since_parts_checkpoint);
                    self.done(true);
                    return true;
                }
                if BUILDS.skipped() {
                    return false;
                }
                let scratch_h = scratch.handle();
                let since = std::time::Instant::now();
                let made = make::graphics_cache_only(host, scratch_h, shaders, &layout, &key);
                let took = since.elapsed().as_nanos() as u64;
                if scratch_h.is_some() {
                    scratch.record_one();
                }
                if made {
                    prewarm::built(r.hash, took);
                    add(&self.handles_released);
                    add(&self.since_checkpoint);
                    add(&self.since_parts_checkpoint);
                }
                self.done(made);
                return true;
            }
            let d = Draw {
                shaders,
                layout,
                key,
            };
            let made = draw_ahead(host, d, r.hash);
            if made {
                add(&self.since_checkpoint);
                add(&self.since_parts_checkpoint);
            }
            self.done(made);
        } else {
            // for this driver: one of the other vertex input form, or with an input this device has not, stays in the list
            add(&self.dropped);
        }
        true
    }

    /// Triggers an incremental checkpoint during cold startup prewarm every 256 pipelines or 20 s.
    fn maybe_checkpoint(&self, host: &Host, scratch: &mut ScratchCache) {
        if !startup::prewarm_v2() || !startup::counting() {
            return;
        }
        let now = host.now();
        let last = self.last_checkpoint_ns.load(SeqCst);
        let since = self.since_checkpoint.load(SeqCst);
        if !checkpoint_due(since, now.saturating_sub(last)) {
            return;
        }
        if self
            .checkpointing
            .compare_exchange(false, true, SeqCst, SeqCst)
            .is_err()
        {
            return;
        }
        let _guard = CheckpointGuard(&self.checkpointing);
        scratch.flush(true);
        let save_parts = parts_checkpoint_due(
            self.since_parts_checkpoint.load(SeqCst),
            now.saturating_sub(self.last_parts_checkpoint_ns.load(SeqCst)),
        );
        self.since_checkpoint.store(0, SeqCst);
        self.last_checkpoint_ns.store(now, SeqCst);
        if save_parts {
            self.since_parts_checkpoint.store(0, SeqCst);
            self.last_parts_checkpoint_ns.store(now, SeqCst);
        }
        cache::checkpoint(save_parts);
        add(&self.checkpoints);
    }

    /// The last thread is done.
    fn over(&self, host: &Host, threads: u32) {
        if guard::pn_guard_leave(PN_GUARD_PREWARM) {
            // SAFETY: this thread's last line, terminated.
            log(&unsafe { CStr::from_ptr(guard::pn_guard_line()) }.to_string_lossy());
        }
        let [made, there, dropped, released, checkpoints] = [
            &self.made,
            &self.there,
            &self.dropped,
            &self.handles_released,
            &self.checkpoints,
        ]
        .map(|n| n.load(SeqCst));
        let dedup = startup::dedup_saved();
        let tier1_s = startup::tier1_elapsed_s();
        let s = |ns: u64| ns as f64 / 1e9;
        log(&format!(
            "prewarm: {} of {} pipeline keys in {:.1} s on {threads} threads: {made} made, {there} already there, {dropped} dropped (shaders no longer in the library, another device's keys); the frame path waited {:.0} ms for them; threads waited {:.1} s for memory (DM_VK_PREWARM_MEM_MB), {:.1} s for a long compile (VKPG_HEAVY_MS)",
            made + there + dropped,
            self.listed,
            s(host.now() - self.since),
            WAITED_NS.load(Relaxed) as f64 / 1e6,
            s(self.memory_ns.load(SeqCst)),
            s(self.held_ns.load(SeqCst)),
        ));
        if startup::prewarm_v2() && (released > 0 || checkpoints > 0 || dedup > 0 || tier1_s > 0.0)
        {
            log(&format!(
                "prewarm2: handles_released {released}, checkpoints {checkpoints}, dedup_saved {dedup}, tier1_ready_s {tier1_s:.1}"
            ));
        }
    }
}

/// [`PnVkbAheadHost::reads`] for a device with these limits. The highest binding is the one of the inputs nothing feeds
/// where the other device had more of them than this one.
fn input_fits(
    input: &PnVkbKeyVertex,
    divisor: bool,
    bindings: u32,
    format: impl Fn(u32) -> bool,
) -> bool {
    let mut slots = (0..).zip(&input.vb).filter(|(_, b)| b.used != 0);
    let mut attributes = input.va.iter().filter(|a| a.used != 0);
    slots.all(|(at, b)| at < bindings && (divisor || b.divisor <= 1))
        && attributes.all(|a| format(a.fmt))
}

/// The shaders of a vertex pipeline's record.
fn vertex_stages(ahead: &PnVkbAheadHost, keys: &[u64; 5]) -> Option<Shaders<'static>> {
    let mut all = [None; 8];
    for (to, key) in all.iter_mut().zip(keys).filter(|(_, k)| **k != 0) {
        *to = Some(ahead.shader(*key)?);
    }
    Some(all)
}

fn shaders_of(ahead: &PnVkbAheadHost, r: &Listed) -> Make {
    let mut all = [None; 8];
    let keys = &r.shaders;
    let through_compute = |n| keys[..n].iter().any(|k| ahead.mesh_form(*k));
    let found = match (r.usable, r.kind) {
        (false, _) => None,
        // mesh draws are native here: nothing asks for a compute form's or its vertex shader's
        (_, PN_PREWARM_COMPUTE) if !ahead.mesh_compute && through_compute(1) => return Make::Leave,
        (_, PN_PREWARM_GRAPHICS) if !ahead.mesh_compute && through_compute(5) => {
            return Make::Leave;
        }
        // they go through compute: those have records of their own
        (_, PN_PREWARM_MESH) if ahead.mesh_compute => return Make::Leave,
        (_, PN_PREWARM_COMPUTE) => ahead.shader(keys[0]).map(|s| all[COMPUTE] = Some(s)),
        (_, PN_PREWARM_MESH) => (|| {
            all[MESH] = Some(ahead.shader(keys[0])?);
            all[PIXEL] = Some(ahead.shader(keys[1])?);
            if keys[2] != 0 {
                all[TASK] = Some(ahead.shader(keys[2])?);
            }
            Some(())
        })(),
        _ => vertex_stages(ahead, keys).map(|s| all = s),
    };
    if found.is_none() {
        return Make::Drop;
    }
    // A mesh shader's vertex shader with a pixel shader whose inputs it does not write: no draw pairs them. An older host
    // recorded such ones, and Qualcomm's driver refuses them at every start (rendering.md "Mesh draws through compute matched
    // to the wrong meeting of a record").
    if let Some(vertex) = all[0].filter(|v| !ahead.feeds(v, all[PIXEL])) {
        static DROPPED: Few = Few::new();
        if DROPPED.within(4) {
            log(&format!(
                "prewarm: record of vertex {:016x} and pixel {:016x} dropped: the mesh shader's vertex shader does not write the pixel shader's inputs (a record of an older host)",
                vertex.key(),
                key_of(all[PIXEL])
            ));
        }
        return Make::Drop;
    }
    Make::It(Box::new(all))
}

/// The bindings a compute pipeline's record has retyped: two masks, five with float images.
fn masks(key: &[u8]) -> [u64; 5] {
    let mut all = [0; 5];
    if matches!(key.len(), 16 | 40) {
        for (to, m) in all.iter_mut().zip(key.chunks_exact(8)) {
            *to = u64::from_ne_bytes(m.try_into().expect("8 bytes"));
        }
    }
    all
}

fn make_list(host: &'static Host) {
    let _running = Running;
    let Some(run) = RUN.get() else { return };
    let spawned = *run.threads.lock().unwrap_or_else(PoisonError::into_inner);
    let first = run.tickets.fetch_add(1, SeqCst) == 0;
    let use_scratch = startup::prewarm_v2()
        && run.cold_seed
        && !compile::is_locked()
        && spawned > 1
        && cache::handle() != 0;
    let mut scratch = ScratchCache::new(use_scratch);
    let mut more = true;
    while more {
        // (one that panics is over, and the thread takes the next)
        one(|| more = run.step(host, first, &mut scratch));
        if more {
            run.maybe_checkpoint(host, &mut scratch);
        }
        stay_back();
    }
    // Merge and drop worker-local scratch cache before signaling thread exit.
    drop(scratch);
    let threads = *run.threads.lock().unwrap_or_else(PoisonError::into_inner);
    if run.ended.fetch_add(1, SeqCst) + 1 == threads {
        run.over(host, threads);
    }
}

/// Pass learned=false when querying whether the full list runs.
fn list_plan(host: &Host, set: bool, learned: bool) -> guard::PrewarmPlan {
    let asked = host.cfg().map_or(-1, |c| c.pso.prewarm);
    let own = host.defaults().map_or(0, |d| d.prewarm_threads);
    guard::pn_guard_prewarm_plan(asked, set, own, learned)
}

fn most(host: &Host, now: &PnVkbAheadNow) -> u32 {
    let most = host.cfg().map_or(16384, |c| c.pso.prewarm_max);
    prewarm_cap_for_ram(most, now.most_set, now.total_mb)
}

fn start_workers(threads: u32, guarded: bool, mut start_one: impl FnMut() -> bool) -> u32 {
    if guarded {
        guard::pn_guard_enter(PN_GUARD_PREWARM);
    }
    let started = (0..threads).filter(|_| start_one()).count() as u32;
    if guarded && started == 0 {
        guard::cancel_phase(PN_GUARD_PREWARM);
    }
    started
}

/// Starts the threads. `cold`: there is no pipeline cache yet, and there will be one.
fn begin(host: &'static Host, cold: bool) {
    let now = host.c.ahead.now();
    let (known, learning) = (prewarm::known(), prewarm::learning());
    let learned = learning && known.used > 0 && known.records > 0;
    let guard::PrewarmPlan {
        threads,
        used_only: only,
    } = list_plan(host, now.set, learned);
    let captures = if learning && host.c.ahead.captures {
        known.captures
    } else {
        0
    };
    let most = most(host, &now);
    if threads == 0 || known.records == 0 || most == 0 {
        if known.records > 0 {
            log(&format!(
                "prewarm: off ({}): {} keys not made ahead",
                if now.set {
                    "DM_VK_PREWARM=0"
                } else {
                    "the HAL's default (Qualcomm's driver before 512.800) or the guard (DM_VK_ADAPT); DM_VK_PREWARM=4 on"
                },
                known.records
            ));
        }
        return;
    }
    let (_, percent, ms) = rt_config::env_store::prewarm_policy();
    let order = prewarm::plan(&prewarm::Plan {
        most,
        only,
        pick_percent: percent,
        pick_ms: ms,
    });
    let used = order.hot_mesh + order.hot_other + captures;
    let first = cold && SEEDED.load(SeqCst);
    let own_s = host.cfg().map_or(60, |c| c.pso.prewarm_wait_s);
    let wait = Wait::of(STARTS.load(SeqCst), used, first, learning, own_s);
    if learning {
        log(&format!(
            "Smoother next start: {} of the list's {} pipelines are ones the runs before used, and {captures} transform feedback capture pipelines: made first{}{}",
            used - captures,
            known.records,
            match wait {
                Wait::Used => ", before the game starts",
                Wait::All(_) if first =>
                    ", the start waits for the whole list (a cold pipeline cache)",
                Wait::All(_) =>
                    ", the start waits for the whole list, DM_VK_PREWARM_WAIT_S at most (no run has learned yet)",
                Wait::Nothing => "",
            },
            if only {
                ", and only they (this driver does not prewarm)"
            } else {
                ""
            }
        ));
    }
    WAITS_FOR_USED.store(wait == Wait::Used, SeqCst);
    let run = RUN.get_or_init(|| {
        let now_ns = host.now();
        Run {
            order,
            captures,
            used,
            only,
            cold_seed: first,
            listed: known.records,
            least_mb: host.cfg().map_or(2048, |c| c.pso.prewarm_mem_mb),
            total_mb: now.total_mb,
            since: now_ns,
            last_checkpoint_ns: AtomicU64::new(now_ns),
            last_parts_checkpoint_ns: AtomicU64::new(now_ns),
            most_ns: if let Wait::All(most) = wait {
                most
            } else {
                u64::MAX
            },
            ..Run::default()
        }
    });
    if order.count == 0 && captures == 0 {
        return;
    }
    pn_vkb_long_load();
    let mut up = run.threads.lock().unwrap_or_else(PoisonError::into_inner);
    *up += start_workers(threads, !now.set, || {
        add(&RUNNING);
        if start(host, c"vk-prewarm", make_list) {
            true
        } else {
            drop(Running);
            false
        }
    });
    if wait != Wait::Nothing && *up > 0 {
        let total = if wait == Wait::Used {
            used
        } else {
            order.count
        };
        startup::begin_tier1(total, *up);
        log(&format!(
            "startup prewarm: preparing {total} pipeline keys before guest entry"
        ));
    }
    log(&format!(
        "prewarm: {} pipeline keys made ahead on {} background threads (DM_VK_PREWARM=0 off)",
        known.records, *up
    ));
}

/// The pipelines this start made ahead of those the runs before used: those handled, less the ones left out to spare
/// memory.
fn used_made() -> u32 {
    RUN.get().map_or(0, |r| {
        let spared = r.spared.load(SeqCst);
        r.used_done.load(SeqCst).saturating_sub(spared)
    })
}

/// While the start waits for what the runs before used alone: how much of it is done.
pub fn first_done() -> Option<u32> {
    let run = RUN.get().filter(|_| WAITS_FOR_USED.load(SeqCst))?;
    Some(run.used_done.load(SeqCst))
}

/// The list's threads that are not done.
pub fn running() -> bool {
    RUNNING.load(SeqCst) > 0
}

/// Begins to make ahead what earlier runs made, once the caches are open and the list is read. `cold`: there is no pipeline
/// cache yet, and there will be one.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_ahead_start(cold: bool) {
    let Some(host) = host() else { return };
    one(|| begin(host, cold));
    prewarm::ready();
    one(|| compute_warm::begin(host));
}

/// The game's start will wait for what is made ahead, once the caches open. `seeded`: the profile has a list of its own.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_ahead_awaited(seeded: bool) {
    SEEDED.store(seeded, SeqCst);
    STARTS.store(true, SeqCst);
}

// Loading can overlap compilation. Count it once against the whole-list budget
// (BananaNative vkpr_remaining_ms). Learned pipelines have their own completion gate.
fn whole_list_expired(start: u64, now: u64, budget: u64) -> bool {
    now.saturating_sub(start) >= budget
}

/// Waits for what the game's start waits for; the rest of the list goes on in the background. How many records were done,
/// -1: there was nothing to wait for.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_ahead_wait() -> i64 {
    let (Some(host), Some(run), true) = (host(), RUN.get(), startup::waits()) else {
        return -1;
    };
    let (since, for_used) = (host.now(), WAITS_FOR_USED.load(SeqCst));
    let done = || run.used_done.load(SeqCst);
    let v2 = startup::prewarm_v2();
    while running() {
        if BUILDS.skipped() {
            if !v2 && for_used {
                break;
            }
            // Wait for every in-flight worker to exit so zero prewarm threads run during gameplay.
            sleep(Duration::from_millis(5));
            continue;
        }
        if for_used && done() >= run.used {
            break;
        }
        if !for_used && whole_list_expired(run.since, host.now(), run.most_ns) {
            log("startup prewarm: the rest of the list follows in the background");
            break;
        }
        sleep(Duration::from_millis(5));
    }
    let keys = startup::counted();
    let skipped = BUILDS.skipped();
    if v2 && skipped {
        cache::checkpoint(true);
        add(&run.checkpoints);
    } else if v2 {
        let tier1_total = if for_used { run.used } else { run.order.count };
        let tier1_done = if for_used {
            done().min(tier1_total)
        } else {
            keys.min(tier1_total)
        };
        if let Some(elapsed_s) = startup::mark_tier1_ready(tier1_done, tier1_total) {
            log(&format!(
                "startup prewarm: Tier 1 ready ({tier1_done}/{tier1_total}) in {elapsed_s:.1} s: ready to play"
            ));
        }
        cache::checkpoint(true);
    }
    let released = run.handles_released.load(SeqCst);
    let checkpoints = run.checkpoints.load(SeqCst);
    let dedup = startup::dedup_saved();
    let tier1_s = startup::tier1_elapsed_s();
    if for_used {
        WAITS_FOR_USED.store(false, SeqCst);
        let made = used_made();
        log(&format!(
            "Smoother next start: {made} of the {} pipelines the runs before used made before the game starts, in {:.2} s{}{}",
            run.used,
            (host.now() - since) as f64 / 1e9,
            if skipped {
                " (Play anyway)"
            } else if made < run.used {
                " (the threads stopped: memory)"
            } else {
                ""
            },
            if run.only {
                "; the rest of the list is not made ahead on this driver"
            } else {
                "; the rest of the list follows in the background"
            }
        ));
    } else if v2 {
        log(&format!(
            "startup prewarm: Phase 1 finished ({keys} keys) in {:.2} s{}",
            (host.now() - since) as f64 / 1e9,
            if skipped { " (Play anyway)" } else { "" }
        ));
    }
    if v2 && (released > 0 || checkpoints > 0 || dedup > 0 || tier1_s > 0.0) {
        log(&format!(
            "prewarm2: handles_released {released}, checkpoints {checkpoints}, dedup_saved {dedup}, tier1_ready_s {tier1_s:.1}"
        ));
    }
    keys.into()
}

/// Whether the threads that make the list are not done.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_ahead_running() -> bool {
    running()
}

/// The numbers of the quick menu's Peanuts tab ([`prewarm::watch`]). Before the list is read no switch is: the quick menu
/// may ask while the game still loads.
///
/// # Safety
/// `out` has room for five.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_ahead_watch(out: *mut c_int) {
    let mut all = [-1, 0, 0, 0, 0];
    if let Some(host) = host().filter(|_| prewarm::is_ready()) {
        one(|| {
            let now = host.c.ahead.now();
            let ahead = list_plan(host, now.set, false).threads > 0;
            all = prewarm::watch(ahead, now.set, most(host, &now), used_made());
        });
    }
    // SAFETY: per contract.
    unsafe { *out.cast() = all };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listed_input_this_device_has_not_is_left_out() {
        let mut input = PnVkbKeyVertex {
            vin_static: 1,
            ..Default::default()
        };
        (input.va[2].fmt, input.va[2].used) = (109, 1);
        input.va[3].fmt = 51; // (unused: its format does not matter)
        (input.vb[1].used, input.vb[1].divisor) = (1, 1);
        let knows = |f| f == 109;
        assert!(input_fits(&input, false, 32, knows));
        assert!(!input_fits(&input, false, 32, |_| false), "the format");
        input.vb[1].divisor = 4;
        assert!(!input_fits(&input, false, 32, knows), "the divisor");
        assert!(input_fits(&input, true, 32, knows));
        input.vb[31].used = 1; // (the inputs nothing feeds, on a device with 32 bindings)
        assert!(input_fits(&input, true, 32, knows));
        assert!(!input_fits(&input, true, 31, knows), "the binding");
        assert!(!input_fits(&input, true, 16, knows), "the binding");
    }

    #[test]
    fn loading_counts_toward_the_whole_list_budget() {
        assert!(!whole_list_expired(100, 159, 60));
        assert!(whole_list_expired(100, 160, 60));
        assert!(whole_list_expired(100, 180, 60));
        assert!(!whole_list_expired(100, 99, 60));
        assert!(!whole_list_expired(100, 180, u64::MAX));
    }

    #[test]
    fn guard_covers_the_first_start_and_cancels_if_none_start() {
        let dir = std::env::temp_dir().join(format!("guard-start-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = std::ffi::CString::new(dir.to_str().unwrap()).unwrap();
        let file = dir.join(guard::file_name(1, 2, 3, None));
        // SAFETY: the directory is terminated and the optional strings are null.
        unsafe {
            guard::pn_guard_open(
                path.as_ptr(),
                std::ptr::null(),
                1,
                2,
                3,
                std::ptr::null(),
                true,
            )
        };
        let before = std::fs::read(&file).unwrap();
        let mut calls = 0;
        assert_eq!(
            start_workers(2, true, || {
                calls += 1;
                assert!(std::fs::read_to_string(&file).unwrap().contains("open 0"));
                false
            }),
            0
        );
        assert_eq!(calls, 2);
        assert_eq!(std::fs::read(&file).unwrap(), before);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn run() -> Run {
        Run {
            order: PrewarmOrder {
                count: 5,
                mesh: 2,
                ..Default::default()
            },
            least_mb: 2048,
            ..Default::default()
        }
    }

    #[test]
    fn the_first_start_that_learns_waits_for_the_list() {
        // (starts, used, the profile's list over a cold cache, learning, the longest)
        assert_eq!(
            Wait::of(true, 0, false, true, 60),
            Wait::All(60_000_000_000)
        );
        assert_eq!(Wait::of(true, 0, false, true, 0), Wait::Nothing);
        assert_eq!(Wait::of(true, 7, false, true, 60), Wait::Used);
        assert_eq!(Wait::of(true, 7, true, true, 60), Wait::Used);
        assert_eq!(Wait::of(true, 0, true, true, 60), Wait::All(u64::MAX));
        assert_eq!(Wait::of(true, 0, true, false, 60), Wait::All(u64::MAX));
        assert_eq!(Wait::of(true, 0, false, false, 60), Wait::Nothing);
        assert_eq!(Wait::of(false, 7, true, true, 60), Wait::Nothing);
    }

    #[test]
    fn the_first_thread_makes_the_mesh_pipelines() {
        let run = run();
        let places = [false, true, false, true, true, true].map(|first| run.place(first));
        assert_eq!(places, [2, 0, 3, 1, 4, 5]);
    }

    #[test]
    fn no_thread_waits_for_memory_without_end() {
        let run = run();
        assert!(run.waits(1500, false));
        assert!(
            !run.waits(2048, false) && !run.waits(0, false),
            "enough, or not known"
        );
        assert!(!run.waits(1500, true), "Play anyway: nobody makes the rest");
        run.next.store(3, SeqCst);
        assert!(!run.waits(1500, false), "nothing is left");
    }

    #[test]
    fn under_half_of_the_memory_no_thread_goes_on() {
        let run = run();
        assert!(run.too_low(1) && run.too_low(1023));
        assert!(
            !run.too_low(1024) && !run.too_low(0),
            "enough, or not known"
        );
    }

    #[test]
    fn a_record_whose_build_panics_is_done() {
        let run = run();
        for used in [true, false, true] {
            let build = || {
                let _taken = run.taken(used);
                panic!("in the driver");
            };
            one(build);
        }
        assert_eq!(run.used_done.load(SeqCst), 2);
        std::mem::forget(run.taken(true));
        assert_eq!(run.used_done.load(SeqCst), 2, "none was left to take");
    }

    #[test]
    fn a_compute_record_holds_two_or_five_masks() {
        let bytes: Vec<u8> = (1..=5u64).flat_map(u64::to_ne_bytes).collect();
        assert_eq!(masks(&bytes), [1, 2, 3, 4, 5]);
        assert_eq!(masks(&bytes[..16]), [1, 2, 0, 0, 0]);
        assert_eq!(masks(&bytes[..24]), [0; 5]);
        assert_eq!(masks(&[]), [0; 5]);
    }

    #[test]
    fn cache_only_handle_release_applies_only_to_large_cold_non_hot_lists() {
        assert!(should_release_handle(true, false, 257));
        assert!(!should_release_handle(true, false, 256));
        assert!(!should_release_handle(true, true, 5000));
        assert!(!should_release_handle(false, false, 5000));
    }

    #[test]
    fn checkpoint_triggers_by_count_or_time() {
        assert!(!checkpoint_due(255, 19_999_999_999));
        assert!(checkpoint_due(256, 0));
        assert!(checkpoint_due(0, 20_000_000_000));
    }

    #[test]
    fn parts_checkpoint_triggers_by_count_or_time() {
        assert!(!parts_checkpoint_due(0, 0));
        assert!(!parts_checkpoint_due(999, 59_999_999_999));
        assert!(parts_checkpoint_due(1000, 0));
        assert!(parts_checkpoint_due(0, 60_000_000_000));
        assert!(parts_checkpoint_due(1000, 60_000_000_000));
    }

    #[test]
    fn scratch_cache_disabled_falls_back_to_none() {
        let mut s = ScratchCache::new(false);
        assert_eq!(s.handle(), None);
        s.record_one();
        s.flush(true);
        assert_eq!(s.handle(), None);
    }

    #[test]
    fn gameplay_backoff_thresholds_and_hysteresis() {
        let s = |temp_c_tenths, android_thermal_status, mem_pressure| PnBackoffSample {
            temp_c_tenths,
            android_thermal_status,
            mem_pressure,
        };
        // Never slows down startup prewarm even at critical temperature/pressure.
        assert_eq!(
            gameplay_backoff_step(true, false, s(950, 4, 2)),
            GameplayBackoffMode::Full
        );
        // Cool gameplay with no thermal/memory pressure stays at full worker count.
        assert_eq!(
            gameplay_backoff_step(false, true, s(750, 0, 0)),
            GameplayBackoffMode::Full
        );
        // Pauses immediately on >=80 C, mem_pressure >= 1, or thermal > 0 to avoid replay preemption.
        assert_eq!(
            gameplay_backoff_step(false, true, s(800, 0, 0)),
            GameplayBackoffMode::Paused
        );
        assert_eq!(
            gameplay_backoff_step(false, true, s(600, 0, 1)),
            GameplayBackoffMode::Paused
        );
        assert_eq!(
            gameplay_backoff_step(false, true, s(600, 1, 0)),
            GameplayBackoffMode::Paused
        );
        // Hysteresis keeps prewarm paused until <=72.0 C (and no thermal/memory pressure).
        assert_eq!(
            gameplay_backoff_step(true, true, s(750, 0, 0)),
            GameplayBackoffMode::Paused
        );
        assert_eq!(
            gameplay_backoff_step(true, true, s(721, 0, 0)),
            GameplayBackoffMode::Paused
        );
        assert_eq!(
            gameplay_backoff_step(true, true, s(720, 0, 0)),
            GameplayBackoffMode::Full
        );
        assert_eq!(
            gameplay_backoff_step(true, true, s(700, 0, 1)),
            GameplayBackoffMode::Paused
        );
    }

    #[test]
    fn work_exhausted_distinguishes_first_and_other_workers() {
        let mut r = run(); // order.count=5, order.mesh=2 (3 others), captures=0
        assert!(!r.work_exhausted(false));
        assert!(!r.work_exhausted(true));
        r.next.store(3, SeqCst);
        assert!(
            r.work_exhausted(false),
            "non-first exits when non-mesh work is done"
        );
        assert!(
            !r.work_exhausted(true),
            "first stays while mesh work remains"
        );
        r.next_mesh.store(2, SeqCst);
        assert!(r.work_exhausted(true));
        r.captures = 1;
        assert!(!r.work_exhausted(false));
        r.next_capture.store(1, SeqCst);
        assert!(r.work_exhausted(false));
    }
}
