// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The one place that has the driver make a game's pipelines, for whoever asks ([`Ask`]): from the cache alone,
//! linked from parts, or whole and optimized. Around every way the crash guard and the one-at-a-time lock
//! ([`super::compile`]), the list of builds ([`rt_pso::builds`]) and the counts. Who gets the result and whether a draw
//! waits is the caller's.

use super::cache;
use super::compile::{
    self, Entered, PN_COMPILE_AGAIN, PN_COMPILE_BUSY, PN_COMPILE_LEFT_OUT, PN_COMPILE_NOWAIT,
};
use super::describe::*;
use super::driver::{log, red};
use super::gate::PnVkbGateHost;
use super::layouts::PnVkbLayout;
use super::parts::{How, PARTS, stage_name};
use super::parts_cache;
use super::prewarm::PnVkbAheadHost;
use super::programs::programs;
use super::slow_parts;
use super::vk::{self, *};
use super::workers;
use crate::facts::PN_VKB_DRAW_FIXED_TOPOLOGY;
use rt_config::{PnEngineConfig, PnLiveControls};
use rt_gpu_hal::PnBackendDefaults;
use rt_pso::PnTfLayout;
use rt_pso::builds;
use rt_pso::compile_guard::{
    self, Compile, PN_COMPILE_CAREFUL, PN_COMPILE_CAREFUL_COMPUTE, PN_COMPILE_COMPUTE,
    PN_COMPILE_OPTIMIZED, PN_COMPILE_PARTS, PN_COMPILE_PIPELINE, PN_COMPILE_TRIMMED,
};
use rt_pso::contain;
use rt_pso::description::Part;
use rt_pso::module::host::Few;
use rt_pso::pipeline_table::GraphicsKey;
use rt_pso::prewarm::record::Key;
use std::ffi::{CStr, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{from_ref, null};
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

/// The device, its functions and the replay's own part. What is a pointer to a pointer is the entry of the replay's
/// function table, read at each call: a wrapper may go over it while the game runs.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbPipelineHost {
    /// `VkDevice`, `VkPhysicalDevice`
    pub device: *mut c_void,
    pub physical: *mut c_void,
    pub create_graphics: *const *mut c_void,
    pub create_compute: *const *mut c_void,
    pub destroy: *const *mut c_void,
    pub create_layout: *const *mut c_void,
    pub destroy_layout: *const *mut c_void,
    pub format_properties: *const *mut c_void,
    /// `VK_EXT_graphics_pipeline_library`; a cache-only try can be asked for.
    pub parts: bool,
    pub cache_control: bool,
    pub depth_clamp: bool,
    pub feedback_loop: bool,
    /// `maxComputeSharedMemorySize`
    pub shared_memory: u32,
    /// How often a line is said that is said once (`DM_VK_RED_REPEAT`).
    pub repeat: u32,
    /// The switches, null before they are read, and the driver's defaults.
    pub cfg: Option<unsafe extern "C" fn() -> *const PnEngineConfig>,
    pub live: Option<unsafe extern "C" fn() -> *const PnLiveControls>,
    pub defaults: Option<unsafe extern "C" fn() -> *const PnBackendDefaults>,
    pub now: Option<unsafe extern "C" fn() -> u64>,
    pub gate: PnVkbGateHost,
    pub ahead: PnVkbAheadHost,
    /// `MemAvailable` in MiB.
    pub available_mb: Option<unsafe extern "C" fn() -> u32>,
    /// A new thread of this name begins.
    pub thread: Option<unsafe extern "C" fn(name: *const c_char)>,
    /// Whether the dispatches of this compute shader are left out (`DM_VK_SKIP_NDVE`).
    pub left: Option<unsafe extern "C" fn(key: u64) -> bool>,
    /// The layout of a vertex shader's transform feedback variant: 1; 0: it is none, -1: its layout is not known.
    pub capture: Option<
        unsafe extern "C" fn(shader: *const PnVkbPipelineShader, layout: *mut PnTfLayout) -> i32,
    >,
    /// The render pass of these formats with classic render passes (`DM_VK_CLASSIC_RP`); false: dynamic rendering.
    pub classic_pass: Option<
        unsafe extern "C" fn(
            colors: *const u32,
            count: u32,
            depth: u32,
            stencil: u32,
            samples: u32,
            pass: *mut u64,
        ) -> bool,
    >,
    /// The texture pool's set layouts (0: none), after a pipeline's own.
    pub pool_layouts: Option<unsafe extern "C" fn(pool: *mut u64, report: *mut u64)>,
}

// SAFETY: addresses of the replay's function table and of functions, both for the process and any thread.
unsafe impl Send for PnVkbPipelineHost {}
// SAFETY: as above.
unsafe impl Sync for PnVkbPipelineHost {}

#[cfg(test)]
pub type MakePart = fn(&Graphics) -> Result<u64, i32>;

pub struct Host {
    pub c: PnVkbPipelineHost,
    /// A test's driver of parts.
    #[cfg(test)]
    pub make_part: Option<MakePart>,
}

/// The cache a part is made with.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum With {
    Nothing,
    /// The pipelines' own.
    Pipelines,
    /// The parts' ([`parts_cache`]).
    Parts,
}

static HOST: OnceLock<Host> = OnceLock::new();

/// The device, once there is one.
pub fn host() -> Option<&'static Host> {
    HOST.get()
}

#[cfg(test)]
pub(crate) fn test_lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn fixes_topology(cfg: Option<&PnEngineConfig>, defaults: Option<&PnBackendDefaults>) -> bool {
    match cfg.map_or(-1, |c| c.pso.gs_fixed_topology) {
        set @ 0.. => set != 0,
        _ => defaults.is_some_and(|d| d.fixed_topology_gs),
    }
}

/// [`PN_VKB_DRAW_FIXED_TOPOLOGY`] for the draws of a submission, where pipelines with a geometry shader have their topology
/// fixed, or 0. (The switches and the defaults are given: the first submission begins before there is a [`Host`].)
///
/// # Safety
/// `cfg` and `defaults` are null or readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_fixed_topology(
    cfg: *const PnEngineConfig,
    defaults: *const PnBackendDefaults,
) -> u32 {
    // SAFETY: as documented.
    let on = unsafe { fixes_topology(cfg.as_ref(), defaults.as_ref()) };
    if on { PN_VKB_DRAW_FIXED_TOPOLOGY } else { 0 }
}

/// How often a line is said that is said once.
pub fn repeat() -> u32 {
    host().map_or(1, |h| h.c.repeat)
}

fn result(r: i32, h: u64) -> Result<u64, i32> {
    if r == 0 { Ok(h) } else { Err(r) }
}

impl Host {
    /// # Safety
    /// `F` is the type of the function at `entry`.
    unsafe fn call<F: Copy>(entry: *const *mut c_void) -> F {
        const { assert!(size_of::<F>() == size_of::<*mut c_void>()) };
        // SAFETY: an entry of the function table, per contract.
        unsafe { std::mem::transmute_copy(&*entry) }
    }

    pub fn now(&self) -> u64 {
        // SAFETY: the host's function.
        self.c.now.map_or(0, |f| unsafe { f() })
    }

    /// Returns when background work may go on; `ahead`: of work done ahead of the frames.
    pub fn pause(&self, ahead: bool) {
        if let Some(f) = self.c.gate.pause {
            // SAFETY: the host's function.
            unsafe { f(ahead) };
        }
    }

    pub fn available_mb(&self) -> u64 {
        // SAFETY: as above.
        self.c.available_mb.map_or(0, |f| unsafe { f() }).into()
    }

    pub fn cfg(&self) -> Option<&PnEngineConfig> {
        // SAFETY: the host's function; null or for the process.
        unsafe { self.c.cfg?().as_ref() }
    }

    /// Whether pipelines with a geometry shader have their topology fixed (`DM_VK_GS_FIXED_TOPOLOGY`).
    pub fn fixed_topology(&self) -> bool {
        fixes_topology(self.cfg(), self.defaults())
    }

    pub fn live(&self) -> Option<&PnLiveControls> {
        // SAFETY: as above.
        unsafe { self.c.live?().as_ref() }
    }

    pub fn defaults(&self) -> Option<&PnBackendDefaults> {
        // SAFETY: as above.
        unsafe { self.c.defaults?().as_ref() }
    }

    pub fn classic_pass(&self, key: &Key) -> Option<u64> {
        let (k, mut pass) = (&key.state, 0);
        let (n, samples) = (k.ncolor.into(), k.samples.into());
        // SAFETY: the host's function, eight formats, a writable handle.
        let classic = self
            .c
            .classic_pass
            .is_some_and(|f| unsafe { f(k.cfmt.as_ptr(), n, k.dfmt, k.sfmt, samples, &mut pass) });
        classic.then_some(pass)
    }

    /// Whether an image of `format` can be blended into.
    pub fn blends(&self, format: u32) -> bool {
        let mut features = FormatFeatures::default();
        // SAFETY: the device's function.
        unsafe {
            Self::call::<FormatProperties>(self.c.format_properties)(
                self.c.physical,
                format,
                &mut features,
            )
        };
        features.optimal & CAN_BLEND != 0
    }

    pub fn graphics(&self, cache: u64, info: &Graphics) -> Result<u64, i32> {
        let _main = cache::read_main_if(cache);
        let mut p = 0;
        // SAFETY: the device's function, a create info whose pointers live through the call.
        let r = unsafe {
            Self::call::<CreateGraphics>(self.c.create_graphics)(
                self.c.device,
                cache,
                1,
                info,
                null(),
                &mut p,
            )
        };
        result(r, p)
    }

    fn compute(&self, cache: u64, info: &Compute) -> Result<u64, i32> {
        let _main = cache::read_main_if(cache);
        let mut p = 0;
        // SAFETY: as above.
        let r = unsafe {
            Self::call::<CreateCompute>(self.c.create_compute)(
                self.c.device,
                cache,
                1,
                info,
                null(),
                &mut p,
            )
        };
        result(r, p)
    }

    pub fn destroy(&self, p: u64) {
        // SAFETY: the device's function, a pipeline nothing uses.
        unsafe { Self::call::<vk::Destroy>(self.c.destroy)(self.c.device, p, null()) };
    }

    /// `VkPipelineLayout` of `set0` and the texture pool's sets, each of which may come from another part.
    pub fn independent_layout(&self, set0: u64) -> Option<u64> {
        let mut sets = [set0, 0, 0];
        let [_, pool, report] = &mut sets;
        // SAFETY: the host's function, two writable handles.
        unsafe { self.c.pool_layouts?(pool, report) };
        let info = LayoutInfo {
            flags: INDEPENDENT_SETS,
            set_count: match sets {
                [_, 0, _] => 1,
                [_, _, 0] => 2,
                _ => 3,
            },
            sets: sets.as_ptr(),
            ..Default::default()
        };
        if set0 == 0 {
            return None;
        }
        let mut layout = 0;
        // SAFETY: the device's function.
        let r = unsafe {
            Self::call::<CreateLayout>(self.c.create_layout)(
                self.c.device,
                &info,
                null(),
                &mut layout,
            )
        };
        (r == 0).then_some(layout)
    }

    pub fn destroy_layout(&self, layout: u64) {
        // SAFETY: the device's function, a layout nothing uses.
        unsafe { Self::call::<vk::Destroy>(self.c.destroy_layout)(self.c.device, layout, null()) };
    }

    /// Makes a part with that cache, none with [`With::Nothing`]. `what`: what the list of builds calls it, None: not listed.
    /// `frame`: a frame waits for it.
    pub fn make_part(
        &self,
        with: With,
        part: Part,
        shaders: (u64, u64),
        frame: bool,
        what: Option<&'static CStr>,
        info: &Graphics,
    ) -> Result<u64, i32> {
        #[cfg(test)]
        if let Some(f) = self.make_part {
            return f(info);
        }
        let cache = match with {
            With::Nothing => 0,
            With::Pipelines => cache::handle(),
            With::Parts => {
                if let Some(p) = programs() {
                    return p.cache.make(self, part, shaders, frame, what, info);
                }
                cache::handle()
            }
        };
        parts_cache::compile(self, cache, what, [shaders.0, shaders.1], info)
    }

    /// Whether pipelines are linked from parts.
    pub fn links(&self) -> bool {
        self.c.parts && !PARTS.off.load(SeqCst)
    }

    /// Added to the kind of a pipeline that is made in a `careful` version when it is left out (`DM_VK_PSO_CAREFUL`).
    fn again(&self, careful: u32) -> u32 {
        let worth = compile_guard::careful(careful)
            || careful == PN_COMPILE_CAREFUL
                && contain::on()
                && compile_guard::careful(PN_COMPILE_TRIMMED);
        if worth && self.cfg().is_none_or(|c| c.pso.pso_careful) {
            PN_COMPILE_AGAIN
        } else {
            0
        }
    }

    fn links_now(&self) -> bool {
        static NOW: OnceLock<bool> = OnceLock::new();
        *NOW.get_or_init(|| self.cfg().is_none_or(|c| c.pso.pso_link_now))
    }
}

/// What was made and how long it took, for the replay's log lines. Times in ns.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbPipelineCounts {
    pub graphics: u64,
    pub compute: u64,
    pub failed: u64,
    /// Compute programs that take more shared memory than the device has: not made.
    pub too_large: u64,
    /// Made on the frame path, and the time spent there; `create_ns`: on any thread.
    pub frame: u64,
    pub frame_ns: u64,
    pub create_ns: u64,
    /// The tries that ask the driver's cache alone.
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub cache_miss_ns: u64,
    /// Parts made, by `Part`.
    pub parts: [u64; 5],
    pub parts_ns: u64,
    pub linked: u64,
    pub link_ns: u64,
    /// Parts fetched for the frame path, and those the cache lacked.
    pub fetched: u64,
    pub missed: u64,
    pub missed_vertex: u64,
    pub missed_pixel: u64,
    pub fetched_ns: u64,
    pub fetched_max_ns: u64,
    /// The frame path's own links.
    pub frame_links: u64,
    pub frame_link_ns: u64,
    pub frame_link_max_ns: u64,
    /// Descriptions made for a cache-only try.
    pub described: u64,
    pub described_ns: u64,
    pub described_max_ns: u64,
    /// Draws recorded with a linked pipeline; draws and dispatches skipped for one that is still being made.
    pub linked_draws: u64,
    pub skipped: u64,
    /// The frame path's time for the draws that are not skipped, and its waits for a thread that makes the same one.
    pub kept_ns: u64,
    pub waited_ns: u64,
}

pub struct Stats(Mutex<PnVkbPipelineCounts>);

pub static STATS: Stats = Stats(Mutex::new(PnVkbPipelineCounts {
    graphics: 0,
    compute: 0,
    failed: 0,
    too_large: 0,
    frame: 0,
    frame_ns: 0,
    create_ns: 0,
    cache_hits: 0,
    cache_misses: 0,
    cache_miss_ns: 0,
    parts: [0; 5],
    parts_ns: 0,
    linked: 0,
    link_ns: 0,
    fetched: 0,
    missed: 0,
    missed_vertex: 0,
    missed_pixel: 0,
    fetched_ns: 0,
    fetched_max_ns: 0,
    frame_links: 0,
    frame_link_ns: 0,
    frame_link_max_ns: 0,
    described: 0,
    described_ns: 0,
    described_max_ns: 0,
    linked_draws: 0,
    skipped: 0,
    kept_ns: 0,
    waited_ns: 0,
}));
/// Pipelines the driver's cache may have grown by: something to save.
static MADE: AtomicU64 = AtomicU64::new(0);

impl Stats {
    pub fn lock(&self) -> MutexGuard<'_, PnVkbPipelineCounts> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A cache-only try on the frame path.
    fn tried(&self, hit: bool, ns: u64, graphics: bool) {
        let mut s = self.lock();
        s.frame_ns += ns;
        if hit {
            if graphics {
                s.graphics += 1;
            } else {
                s.compute += 1;
            }
            MADE.fetch_add(1, Relaxed);
            s.frame += 1;
            s.cache_hits += 1;
            s.create_ns += ns;
        } else {
            s.cache_misses += 1;
            s.cache_miss_ns += ns;
        }
    }
}

/// Who asks for a pipeline.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// The frame path, which waits for it.
    Frame,
    /// The frame path, which goes on without it: only if the cache has it or it can be linked without a compile.
    FrameTry,
    /// A background thread for a draw that is skipped until then.
    Background,
    /// The same before it has a slot: only linked without a compile.
    BackgroundTry,
    /// A prewarm thread.
    Prewarm,
    /// The optimizer: the optimized twin of a linked one.
    Twin,
}

/// What came of it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Made {
    /// Time spent building the pipeline, in nanoseconds.
    pub ns: u64,
    /// 0: none.
    pub pipeline: u64,
    /// Linked from parts: its optimized twin is still to be made.
    pub linked: bool,
    /// Not asked of the driver: it crashed on it before.
    pub left_out: bool,
    /// A compute program too large for the device.
    pub too_large: bool,
    /// It took so long that the cache is to be saved soon.
    pub slow: bool,
    /// A part the caches lack kept it from being linked now.
    pub part_missing: bool,
}

/// A frame waited over a second for it.
const SLOW_NS: u64 = 1_000_000_000;

impl Ask {
    fn place(self) -> &'static str {
        match self {
            Self::Prewarm => " (prewarm)",
            Self::Background => " in the background (asynchronous)",
            Self::Twin => " in the background",
            _ => "",
        }
    }
}

/// `sh` by [`Entered::new`]'s order, and the part of the key a pipeline is told apart by.
fn enter(kind: u32, sh: &Shaders, key: &Key) -> Entered {
    Entered::new(kind, &sh.map(key_of), GraphicsKey::state_bytes(key))
}

/// The whole, optimized pipeline, with creation feedback for the line of a slow one: whether the cache had it and each
/// stage's share. False: the driver is not asked, it crashed on it before, or it just did ([`compile::crashed`]).
fn whole(host: &Host, d: &mut Description, ask: Ask, out: &mut Made) -> bool {
    whole_with_cache(host, d, ask, cache::handle(), out)
}

fn whole_with_cache(
    host: &Host,
    d: &mut Description,
    ask: Ask,
    cache_handle: u64,
    out: &mut Made,
) -> bool {
    static REFUSED: Few = Few::new();
    static MESH_SAID: Few = Few::new();
    static SLOW: Few = Few::new();
    let sh = d.shaders;
    // the same compile as a linked one's twin, whoever asks (a link that failed too)
    let mut token = if host.c.parts && !d.mesh && !d.careful {
        enter(PN_COMPILE_OPTIMIZED, &sh, d.key)
    } else {
        Entered::none()
    };
    if token.answer() == PN_COMPILE_LEFT_OUT {
        return false; // (a linked pipeline stays)
    }
    let (mut all, mut each) = (Fed::default(), [Fed::default(); 5]);
    let feedback = Feedback {
        next: d.info.next,
        all: &mut all,
        count: d.info.stage_count,
        stages: each.as_mut_ptr(),
        ..Default::default()
    };
    let info = Graphics {
        next: from_ref(&feedback).cast(),
        ..d.info
    };
    let (pre, fs) = (key_of(first(&sh)), key_of(sh[PIXEL]));
    let since = host.now();
    let build = builds::begin(c"whole graphics pipeline", [pre, fs]);
    let before = compile::in_driver();
    let made = host.graphics(cache_handle, &info);
    super::gate::built(build);
    token.leave(true);
    let ns = host.now() - since;
    let frame = ask.place().is_empty();
    // (one the cache had says nothing of the driver's compiler)
    let compiled = made.is_ok() && all.flags & FED_CACHE_HIT == 0;
    if compiled && matches!(ask, Ask::Background | Ask::Frame) && !d.mesh && !d.careful {
        slow_parts::whole_took(compile::in_driver() - before);
    }
    {
        let mut s = STATS.lock();
        if made.is_err() {
            s.failed += 1;
        } else {
            s.graphics += 1;
            MADE.fetch_add(1, Relaxed);
            s.frame += u64::from(frame);
        }
        s.create_ns += ns;
        if frame {
            s.frame_ns += ns; // made in the background or ahead: not the frame's time
        }
    }
    if compile::crashed() {
        return false;
    }
    let ms = ns as f64 / 1e6;
    let (kind, place) = (if d.mesh { "mesh" } else { "vertex" }, ask.place());
    let p = match made {
        Ok(p) => p,
        Err(r) => {
            // every stage named: a geometry or tessellation shader in it is as likely to be the one the driver's compiler
            // refused
            if REFUSED.within(16) {
                let between = [
                    (CONTROL, "tess control"),
                    (EVALUATION, "tess evaluation"),
                    (GEOMETRY, "geometry"),
                ];
                let between: String = between
                    .iter()
                    .filter_map(|(at, name)| sh[*at].filter(|_| !d.mesh).map(|s| (name, s.key())))
                    .map(|(name, key)| format!(" {name} {key:016x}"))
                    .collect();
                red(&format!(
                    "graphics pipeline ({kind} {pre:016x}{between} fragment {fs:016x}, {} colour targets, topology {}): {r}; its draws are skipped",
                    d.rendering.color_count,
                    if d.mesh { 0 } else { d.assembly.topology }
                ));
            }
            return true;
        }
    };
    out.pipeline = p;
    out.slow = frame && ns > SLOW_NS;
    if d.mesh {
        if MESH_SAID.within(32) {
            log(&format!(
                "mesh pipeline: task {:016x} mesh {pre:016x} fragment {fs:016x}, {ms:.1} ms{place}",
                key_of(sh[TASK])
            ));
        }
    } else if ms > 50.0 && SLOW.within(200) {
        let had = |f: &Fed| f.flags & FED_CACHE_HIT != 0;
        let valid = |f: &Fed| f.flags & FED_VALID != 0;
        let stages: Vec<String> = d
            .stages()
            .iter()
            .zip(&each)
            .map(|(s, f)| {
                let ms = if valid(f) { f.ns as f64 / 1e6 } else { -1.0 };
                let cached = if had(f) { " (cached)" } else { "" };
                format!("{} {ms:.0} ms{cached}", stage_name(s.stage))
            })
            .collect();
        log(&format!(
            "graphics pipeline ({kind} {pre:016x} fragment {fs:016x}) took {ms:.0} ms{place} (pipeline cache {}; {})",
            match (valid(&all), had(&all)) {
                (false, _) => "?",
                (_, true) => "hit",
                _ => "miss",
            },
            stages.join(", ")
        ));
    }
    true
}

/// The whole pipeline from the driver's cache alone, 0: it is not there (a miss that took long: the driver compiled before
/// it answered).
fn cached(host: &Host, d: &Description) -> u64 {
    let info = Graphics {
        flags: d.info.flags | CACHE_ONLY,
        ..d.info
    };
    let since = host.now();
    let build = builds::begin(c"graphics pipeline (cache probe)", [0, 0]);
    let p = host.graphics(cache::handle(), &info).unwrap_or(0);
    super::gate::built(build);
    STATS.tried(p != 0, host.now() - since, true);
    p
}

/// Linked without a compile, or not at all.
fn fetched(host: &Host, d: &Description) -> u64 {
    PARTS.link(host, d, How::Fetch)
}

/// The frame path, which skips the draw if this finds nothing: the whole pipeline from the driver's cache, else linked
/// from parts that are there or in the cache (compiled by the preparing step, the prefetch or an earlier run). The link
/// itself takes 0.02 ms.
fn frame_try(host: &Host, sh: Shaders, layout: &PnVkbLayout, key: &Key) -> Made {
    let mut out = Made::default();
    if !host.links() {
        return out;
    }
    // (a driver may compile before it answers a cache-only try)
    let mut token = enter(
        PN_COMPILE_PIPELINE | PN_COMPILE_NOWAIT | host.again(PN_COMPILE_CAREFUL),
        &sh,
        key,
    );
    let since = host.now();
    let d = match token.answer() {
        PN_COMPILE_LEFT_OUT | PN_COMPILE_BUSY => None, // (queued as any miss)
        _ => {
            let d = Description::new(host, sh, layout, key, false);
            let ns = host.now() - since;
            let mut s = STATS.lock();
            s.described += 1;
            s.described_ns += ns;
            s.described_max_ns = s.described_max_ns.max(ns);
            d
        }
    };
    if let Some(d) = d {
        out.pipeline = cached(host, &d);
        if out.pipeline == 0 && host.links() && !d.mesh && host.links_now() {
            let since = host.now();
            let p = fetched(host, &d);
            token.leave(p != 0);
            let ns = host.now() - since;
            let mut s = STATS.lock();
            s.frame_ns += ns;
            s.frame_link_ns += ns;
            s.frame_link_max_ns = s.frame_link_max_ns.max(ns);
            if p != 0 {
                s.graphics += 1;
                s.frame += 1;
                s.create_ns += ns;
                s.frame_links += 1;
            }
            out.part_missing = p == 0;
            (out.pipeline, out.linked) = (p, p != 0);
        }
    }
    // (a miss compiled nothing: a suspect stays one)
    token.leave(out.pipeline != 0);
    out
}

/// A background job before it waits for its slot: its parts may have come while it was queued.
fn background_try(host: &Host, sh: Shaders, layout: &PnVkbLayout, key: &Key) -> Made {
    let mut out = Made::default();
    if !host.links() || sh[MESH].is_some() || !host.links_now() {
        return out;
    }
    let mut token = enter(
        PN_COMPILE_PIPELINE | host.again(PN_COMPILE_CAREFUL),
        &sh,
        key,
    );
    if token.answer() == PN_COMPILE_LEFT_OUT {
        return out;
    }
    let d = Description::new(host, sh, layout, key, false);
    out.pipeline = d.map_or(0, |d| fetched(host, &d));
    out.linked = out.pipeline != 0;
    token.leave(out.linked);
    STATS.lock().graphics += u64::from(out.linked);
    out
}

/// In place of a pipeline the driver crashes in, where that is worth a try: one with less for the compiler to do, and where
/// it crashes in that too and such a crash is contained, the same without the outputs its pixel shader never reads.
/// `crashed`: the driver did just now, in the pipeline itself.
fn careful(
    host: &Host,
    sh: Shaders,
    layout: &PnVkbLayout,
    key: &Key,
    ask: Ask,
    crashed: bool,
    out: &mut Made,
) {
    static SAID: Few = Few::new();
    out.left_out = true;
    if host.again(PN_COMPILE_CAREFUL) == 0 {
        return;
    }
    let mut tried = Vec::new();
    if crashed {
        tried.push("as the game has it: crashed".to_owned());
    }
    let mut any = crashed;
    let mut made: Option<Box<Description>> = None;
    for kind in [PN_COMPILE_CAREFUL, PN_COMPILE_TRIMMED] {
        let trim = kind == PN_COMPILE_TRIMMED;
        if !compile_guard::careful(kind) || trim && !contain::on() {
            continue;
        }
        let mut token = enter(kind, &sh, key);
        if token.answer() == PN_COMPILE_LEFT_OUT {
            continue;
        }
        let new = || Description::new(host, sh, layout, key, true);
        let Some(mut d) = made.take().or_else(new) else {
            out.left_out = false;
            return;
        };
        let mut name = "careful".to_owned();
        let mut had = None;
        if !trim {
            if SAID.within(16) {
                log(&format!(
                    "careful pipeline, without optimization and with its constants set: {}",
                    d.told()
                ));
            }
        } else {
            name += " without the outputs never read";
            match d.trim() {
                Ok((module, unread)) => {
                    had = Some(module);
                    name += &format!(" ({unread:#x})");
                }
                Err(why) => {
                    tried.push(format!("{name}: not tried ({why})"));
                    made = Some(d);
                    break;
                }
            }
        }
        whole(host, &mut d, ask, out);
        let crash = compile::crashed();
        if let Some(module) = had {
            d.untrim(module);
        }
        token.leave(true);
        tried.push(format!(
            "{name}: {}",
            match out.pipeline {
                _ if crash => "crashed",
                0 => "refused",
                _ => "taken, drawn with",
            }
        ));
        made = Some(d);
        if !crash {
            out.left_out = false;
            if out.pipeline != 0 {
                compile_guard::careful_made(kind);
            }
            break;
        }
        any = true;
    }
    if any {
        let new = || Description::new(host, sh, layout, key, true);
        if let Some(d) = made.or_else(new) {
            tell_crashed(host, &sh, key, &d, tried);
        }
    }
}

/// The line about a pipeline the driver's compiler crashed in just now: what of it the compiler takes, and what it is made
/// of. For the first ones of a run that is asked of each half too.
fn tell_crashed(host: &Host, sh: &Shaders, key: &Key, d: &Description, mut tried: Vec<String>) {
    static HALVES: Few = Few::new();
    if HALVES.within(24) {
        // (without the cache: they are for nobody)
        tried.extend(d.halves(|info| match host.graphics(0, info) {
            Ok(p) => {
                host.destroy(p);
                "taken".into()
            }
            Err(_) if compile::crashed() => "crashed".into(),
            Err(r) => format!("refused ({r})"),
        }));
    }
    let state = GraphicsKey::state_bytes(key);
    red(&format!(
        "the driver's compiler crashed in {}: {}; {}",
        Compile::of(PN_COMPILE_PIPELINE, &sh.map(key_of), state),
        tried.join("; "),
        d.told()
    ));
}

/// How parts that are not there are got: not at all with a driver that is quicker with the whole pipeline.
fn made_or_fetched(how: How) -> How {
    if slow_parts::whole() { How::Fetch } else { how }
}

/// The pipeline by any means.
fn made(host: &Host, sh: Shaders, layout: &PnVkbLayout, key: &Key, ask: Ask) -> Made {
    let mut out = Made::default();
    let prewarm = ask == Ask::Prewarm;
    let mesh = sh[MESH].is_some();
    let kind = compile::kind(prewarm, host.links(), mesh);
    let again = host.again(PN_COMPILE_CAREFUL);
    // (only the whole one has a careful version in its place)
    let or = if kind == PN_COMPILE_PIPELINE {
        again
    } else {
        0
    };
    let mut token = enter(kind | or, &sh, key);
    let mut linked_only = ask == Ask::Background;
    if token.answer() == PN_COMPILE_LEFT_OUT && kind != PN_COMPILE_PIPELINE {
        // only the whole one crashes the driver: linked from parts, as in the background
        linked_only = true;
        token = enter(PN_COMPILE_PIPELINE | again, &sh, key);
    }
    if token.answer() == PN_COMPILE_LEFT_OUT {
        careful(host, sh, layout, key, ask, false, &mut out);
        return out;
    }
    if let Some(mut d) = Description::new(host, sh, layout, key, false) {
        // (a mesh pipeline is made whole: the parts here are cut for vertex input pipelines)
        let links = host.links() && !mesh;
        if linked_only && links {
            let since = host.now();
            out.pipeline = PARTS.link(host, &d, made_or_fetched(How::Make));
            if out.pipeline != 0 {
                let mut s = STATS.lock();
                s.graphics += 1;
                s.create_ns += host.now() - since;
            }
            out.linked = out.pipeline != 0;
        } else if !prewarm && !linked_only && links {
            // The cache may hold the optimized one of an earlier run: then it is made at once, else linked from parts
            out.pipeline = cached(host, &d);
            if out.pipeline == 0 {
                let since = host.now();
                out.pipeline = PARTS.link(host, &d, made_or_fetched(How::MakeNow));
                out.linked = out.pipeline != 0;
                let ns = host.now() - since;
                let mut s = STATS.lock();
                s.frame_ns += ns; // the refused parts' time is the frame's too
                if out.linked {
                    s.graphics += 1;
                    s.frame += 1;
                    s.create_ns += ns;
                }
            }
        }
        let mut back = out.pipeline != 0 || whole(host, &mut d, ask, &mut out);
        let crashed = !back && compile::crashed();
        if out.pipeline == 0 && links && !prewarm && slow_parts::whole() {
            // the driver refused the whole one, or crashed in it before: from its parts, slow as they are
            out.pipeline = PARTS.link(host, &d, How::Make);
            out.linked = out.pipeline != 0;
            back |= out.linked;
            STATS.lock().graphics += u64::from(out.linked);
        }
        if !back && again != 0 {
            careful(host, sh, layout, key, ask, crashed, &mut out);
        }
        // (without a pipeline or a refusal of the whole one the driver may not have been asked: a suspect stays one)
        token.leave(back);
    }
    out
}

/// `DMSH_VK_KIND_SHARED_SPILL`: shared memory in a buffer, dispatched in parts with a base workgroup.
const SHARED_SPILL: u8 = 22;

/// The compute pipeline of `cs` made from `module`, which is the one for images retyped by `masks`.
fn compute(
    host: &Host,
    cs: &PnVkbPipelineShader,
    layout: u64,
    module: u64,
    masks: &[u64; 5],
    ask: Ask,
) -> Made {
    compute_with_cache(host, cs, layout, module, masks, ask, cache::handle())
}

fn compute_with_cache(
    host: &Host,
    cs: &PnVkbPipelineShader,
    layout: u64,
    module: u64,
    masks: &[u64; 5],
    ask: Ask,
    cache_handle: u64,
) -> Made {
    static TOO_LARGE: Few = Few::new();
    static REFUSED: Few = Few::new();
    static SLOW: Few = Few::new();
    let mut out = Made::default();
    let (e, key) = (cs.entry(), cs.key());
    let most = host.c.shared_memory;
    let too_large = most != 0 && e.shared > most;
    let only_try = ask == Ask::FrameTry;
    if only_try && (!host.c.cache_control || too_large) {
        return out;
    }
    let spills = cs.binds().iter().any(|b| b.kind == SHARED_SPILL);
    let pin = PinnedSize {
        size: cs.pin(),
        ..Default::default()
    };
    let mut stage = vk::stage(STAGE_COMPUTE, module);
    if pin.size != 0 {
        stage.p_next = from_ref(&pin).cast();
    }
    let info = Compute {
        flags: if spills { DISPATCH_BASE } else { 0 } | if only_try { CACHE_ONLY } else { 0 },
        stage,
        layout,
        ..Compute::default()
    };
    let state: Vec<u8> = masks.iter().flat_map(|m| m.to_ne_bytes()).collect();
    let nowait = if only_try { PN_COMPILE_NOWAIT } else { 0 };
    let mut since = host.now();
    let again = host.again(PN_COMPILE_CAREFUL_COMPUTE);
    let mut token = Entered::new(PN_COMPILE_COMPUTE | nowait | again, &[key], &state);
    let mut info = info;
    if token.answer() == PN_COMPILE_LEFT_OUT && again != 0 {
        token = Entered::new(PN_COMPILE_CAREFUL_COMPUTE, &[key], &state);
        info.flags |= UNOPTIMIZED;
        if only_try && token.answer() != PN_COMPILE_LEFT_OUT {
            return out; // (as any miss: a background thread makes it)
        }
    }
    if token.answer() == PN_COMPILE_LEFT_OUT {
        out.left_out = true;
        return out;
    }
    if only_try {
        let build = builds::begin(c"compute pipeline (cache probe)", [0, 0]);
        out.pipeline = host.compute(cache_handle, &info).unwrap_or(0);
        super::gate::built(build);
        token.leave(out.pipeline != 0);
        STATS.tried(out.pipeline != 0, host.now() - since, false);
        return out;
    }
    since = host.now();
    let made = if too_large {
        if TOO_LARGE.within(16) {
            red(&format!(
                "compute program {key:016x} takes {} bytes of shared memory, the device at most {most}: not made, its dispatches are skipped (the first 16 are logged; the count is in the pipeline line)",
                e.shared
            ));
        }
        Err(ERROR_FEATURE_NOT_PRESENT)
    } else if module == 0 {
        Err(ERROR_INITIALIZATION_FAILED)
    } else {
        let build = builds::begin(c"compute pipeline", [key, 0]);
        let mut made = host.compute(cache_handle, &info);
        if compile::crashed() && again != 0 && info.flags & UNOPTIMIZED == 0 {
            token.leave(false);
            token = Entered::new(PN_COMPILE_CAREFUL_COMPUTE, &[key], &state);
            if token.answer() != PN_COMPILE_LEFT_OUT {
                info.flags |= UNOPTIMIZED;
                made = host.compute(cache_handle, &info);
            }
        }
        out.left_out = compile::crashed() || token.answer() == PN_COMPILE_LEFT_OUT;
        super::gate::built(build);
        made
    };
    token.leave(!too_large && module != 0); // (else the driver was not asked: a suspect stays one)
    let ns = host.now() - since;
    let frame = ask == Ask::Frame;
    {
        let mut s = STATS.lock();
        if too_large {
            s.too_large += 1;
        } else if made.is_err() {
            s.failed += 1;
        } else {
            s.compute += 1;
            MADE.fetch_add(1, Relaxed);
            s.frame += u64::from(frame);
        }
        s.create_ns += ns;
        if frame {
            s.frame_ns += ns;
        }
    }
    out.too_large = too_large;
    match made {
        Ok(p) => {
            out.pipeline = p;
            if info.flags & UNOPTIMIZED != 0 {
                compile_guard::careful_made(PN_COMPILE_CAREFUL_COMPUTE);
            }
            let ms = ns as f64 / 1e6;
            if ms > 50.0 && SLOW.within(200) {
                log(&format!(
                    "compute pipeline {key:016x} took {ms:.0} ms{}",
                    ask.place()
                ));
            }
            out.slow = ask != Ask::Prewarm && ns > SLOW_NS;
        }
        Err(r) if !too_large && REFUSED.within(16) => red(&format!(
            "compute pipeline {key:016x}: {r}; its dispatches are skipped"
        )),
        Err(_) => {}
    }
    out
}

/// Hands over the device, once, before any pipeline is made; later calls change nothing.
///
/// # Safety
/// `host` is readable and as [`PnVkbPipelineHost`] says, its functions callable from any thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_pipelines_open(host: *const PnVkbPipelineHost) {
    // SAFETY: per contract.
    let host = HOST.get_or_init(|| Host {
        c: unsafe { *host },
        #[cfg(test)]
        make_part: None,
    });
    compile_guard::contain_crashes(host.cfg().is_none_or(|c| c.pso.pso_contain));
    super::table::open();
}

/// # Safety
/// `sh` points to `VKA_NSTAGE` pointers, null or to shaders that live as long as the process.
pub unsafe fn shaders<'a>(sh: *const *const PnVkbPipelineShader) -> Shaders<'a> {
    // SAFETY: per contract.
    unsafe { (*sh.cast::<[*const PnVkbPipelineShader; 8]>()).map(|s| s.as_ref()) }
}

/// Makes a graphics pipeline.
pub fn graphics(host: &Host, ask: Ask, sh: Shaders, layout: &PnVkbLayout, key: &Key) -> Made {
    let make = || match ask {
        Ask::FrameTry => frame_try(host, sh, layout, key),
        Ask::BackgroundTry => background_try(host, sh, layout, key),
        Ask::Twin => {
            let mut out = Made::default();
            if let Some(mut d) = Description::new(host, sh, layout, key, false) {
                whole(host, &mut d, ask, &mut out);
            }
            out
        }
        _ => made(host, sh, layout, key, ask),
    };
    let since = std::time::Instant::now();
    let made = catch_unwind(AssertUnwindSafe(make)).unwrap_or_default();
    Made {
        ns: since.elapsed().as_nanos() as u64,
        ..made
    }
}

/// Makes a compute pipeline from `module`, the shader's own or the one with its images at `retyped` retyped.
pub fn dispatch(
    host: &Host,
    ask: Ask,
    cs: &PnVkbPipelineShader,
    layout: u64,
    module: u64,
    retyped: &[u64; 5],
) -> Made {
    let make = || compute(host, cs, layout, module, retyped, ask);
    let since = std::time::Instant::now();
    let made = catch_unwind(AssertUnwindSafe(make)).unwrap_or_default();
    Made {
        ns: since.elapsed().as_nanos() as u64,
        ..made
    }
}

/// Compiles the shader parts of the pipeline of these shaders with that layout and key into the driver's cache; false: not
/// made. `guarded`: it runs outside the preparing step, whose guard is `pn_prep_slot`.
pub fn prepare(host: &Host, guarded: bool, sh: Shaders, layout: &PnVkbLayout, key: &Key) -> bool {
    let mut token = if guarded {
        enter(PN_COMPILE_PARTS, &sh, key)
    } else {
        Entered::none()
    };
    if token.answer() == PN_COMPILE_LEFT_OUT {
        return false;
    }
    let d = Description::new(host, sh, layout, key, false);
    let made = d.map(|d| PARTS.link(host, &d, How::Prepare) != 0);
    token.leave(made.is_some());
    made == Some(true)
}

/// Compiles a graphics pipeline into `cache_override` (or the main cache) and immediately destroys
/// the temporary `VkPipeline` handle without inserting into `DRAWS`.
pub(super) fn graphics_cache_only(
    host: &Host,
    cache_override: Option<u64>,
    sh: Shaders,
    layout: &PnVkbLayout,
    key: &Key,
) -> bool {
    let cache_handle = cache_override.unwrap_or_else(cache::handle);
    let make = || {
        let mesh = sh[MESH].is_some();
        let kind = compile::kind(true, host.links(), mesh);
        let mut token = enter(kind, &sh, key);
        if token.answer() == PN_COMPILE_LEFT_OUT {
            return false;
        }
        let Some(mut d) = Description::new(host, sh, layout, key, false) else {
            return false;
        };
        let mut out = Made::default();
        let back = whole_with_cache(host, &mut d, Ask::Prewarm, cache_handle, &mut out);
        if out.pipeline != 0 {
            host.destroy(out.pipeline);
        }
        token.leave(back);
        out.pipeline != 0
    };
    catch_unwind(AssertUnwindSafe(make)).unwrap_or(false)
}

/// Compiles a compute pipeline into `cache_override` (or the main cache) and immediately destroys
/// the temporary `VkPipeline` handle without inserting into `DISPATCHES`.
pub(super) fn compute_cache_only(
    host: &Host,
    cache_override: Option<u64>,
    cs: &PnVkbPipelineShader,
    layout: u64,
    module: u64,
    retyped: &[u64; 5],
) -> bool {
    let cache_handle = cache_override.unwrap_or_else(cache::handle);
    let make = || {
        let out = compute_with_cache(
            host,
            cs,
            layout,
            module,
            retyped,
            Ask::Prewarm,
            cache_handle,
        );
        if out.pipeline != 0 {
            host.destroy(out.pipeline);
        }
        out.pipeline != 0
    };
    catch_unwind(AssertUnwindSafe(make)).unwrap_or(false)
}

/// # Safety
/// `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_pipeline_counts(out: *mut PnVkbPipelineCounts) {
    let mut all = *STATS.lock();
    workers::count(&mut all);
    // SAFETY: per contract.
    unsafe { *out = all };
}

/// Pipelines made so far, a counter only ever changed atomically (`PnVkbCacheHost.made`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_pipelines_made() -> *const u64 {
    MADE.as_ptr()
}

/// The replay made one of its own with the driver's cache.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_pipelines_note() {
    MADE.fetch_add(1, Relaxed);
}

/// cbindgen:ignore
#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
#[path = "../../tests/crashing/mod.rs"]
mod crashing;

#[cfg(test)]
mod tests {
    use super::super::describe::{COMPUTE, PIXEL, VERTEX};
    use super::*;
    use crate::facts::PnVkbShader;
    use rt_pso::compile_guard::{Compile, PN_COMPILE_HITS, claim, hung, left_out, open, thread};
    use rt_pso::module::library::Entry;

    /// The driver's compiler crashes in a pipeline: which others are asked of it, in order, and what is drawn with.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn what_is_tried_after_a_contained_crash() {
        use rt_pso::compile_guard::set_driver;
        use rt_pso::contain;
        use rt_pso::module::kept::Kept;
        use rt_pso::module::{PnModuleRecipe, library};

        /// The create infos the driver saw: flags, stages, rasterizer off for good.
        static ASKED: Mutex<Vec<(u32, u32, bool)>> = Mutex::new(Vec::new());
        /// It takes a pipeline without optimization.
        static TAKES: AtomicU64 = AtomicU64::new(0);
        unsafe extern "C" fn create(
            _: *mut c_void,
            _: u64,
            _: u32,
            info: *const Graphics,
            _: *const c_void,
            out: *mut u64,
        ) -> i32 {
            // SAFETY: a whole create info.
            let (i, off) = unsafe {
                let dynamic = &*(*info).dynamic;
                let states = std::slice::from_raw_parts(dynamic.states, dynamic.count as usize);
                let off = (*(*info).rasterization).discard != 0;
                let set = states.iter().any(|s| rt_pso::description::is_discard(*s));
                (*info, off && !set)
            };
            ASKED.lock().unwrap().push((i.flags, i.stage_count, off));
            let whole = i.stage_count == 2;
            if whole && (i.flags & UNOPTIMIZED == 0 || TAKES.load(Relaxed) == 0) {
                // SAFETY: contained. (No value of this frame has to be dropped.)
                unsafe { crashing::t_crash() };
            }
            // SAFETY: one handle.
            unsafe { *out = 5 };
            0
        }
        unsafe extern "C" fn destroy(_: *mut c_void, _: u64, _: *const c_void) {}

        let _one = test_lock();
        crashing::handle_faults();
        let mut entries = [
            create as CreateGraphics as *mut c_void,
            null::<c_void>() as _,
        ];
        let mut none = [null::<c_void>() as *mut c_void; 3];
        let ([draws, compute], [a, b, c]) = (&mut entries, &mut none);
        // SAFETY: the table's entries, null but for one.
        unsafe { compile::pn_compile_lock_install(false, draws, compute, a, b, c) };
        let gone = destroy as vk::Destroy as *mut c_void;
        // SAFETY: null pointers and no functions but the two.
        let mut c: PnVkbPipelineHost = unsafe { std::mem::zeroed() };
        c.create_graphics = &entries[0];
        c.destroy = &gone;
        let host = Host { c, make_part: None };
        // two shaders whose modules are there
        let shader = |key, stage: u8| {
            let kept = Kept::of(key);
            let careful = PnModuleRecipe {
                careful: true,
                ..Default::default()
            };
            kept.keep(careful, key + 0x100);
            let e = Entry {
                key,
                stage,
                // SAFETY: numbers alone.
                ..unsafe { std::mem::zeroed() }
            };
            let shader = PnVkbShader {
                key,
                // (never read: every module it is asked for is there)
                lib: Box::leak(Box::new([0u64; 64])).as_ptr().cast(),
                entry: Box::leak(Box::new(e)) as *const Entry as *const _,
                // SAFETY: numbers, and null pointers, which stand for none.
                ..unsafe { std::mem::zeroed() }
            };
            &*Box::leak(Box::new(PnVkbPipelineShader {
                shader,
                modules: Box::leak(Box::new(kept)) as *const Kept as *const _,
                atomics: AtomicU64::new(0),
                claims: 0,
            }))
        };
        let dir = std::env::temp_dir().join(format!("pn-ladder-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("pc.bin").to_str().unwrap().to_owned();
        let (key, layout) = (Key::of(&[]), PnVkbLayout::default());
        open(&base, 1, String::new(), |_| true);
        set_driver(&[crashing::code()]);
        contain::set(true);
        let ask = |vertex| {
            let mut sh: Shaders = [None; 8];
            sh[VERTEX] = Some(shader(vertex, library::VS));
            sh[PIXEL] = Some(shader(0x62, library::FS));
            let made = graphics(&host, Ask::Background, sh, &layout, &key);
            let asked = std::mem::take(&mut *ASKED.lock().unwrap());
            (made.pipeline, made.left_out, asked)
        };
        // as the game has it, careful; without the unread outputs is not possible here (no library), nor is the pixel shader
        // alone; the vertex shader alone
        let all = vec![(0, 2, false), (1, 2, false), (1, 1, true)];
        assert_eq!(ask(0x61), (0, true, all.clone()));
        assert_eq!(ask(0x61), (0, true, vec![]), "each once");
        TAKES.store(1, Relaxed);
        assert_eq!(ask(0x63), (5, false, all), "drawn with the careful one");
        assert_eq!(ask(0x63), (5, false, vec![(1, 2, false)]), "at once now");
        contain::set(false);
        set_driver(&[]);
        open(&base, 2, String::new(), |_| true); // (the process's next test finds an empty list)
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A pipeline whose shaders have no module is not asked of the driver, so one that was in flight when a run ended
    /// stays a suspect: the next such end leaves it out.
    #[test]
    fn a_suspect_the_driver_was_not_asked_for_stays_one() {
        const { assert!(PN_COMPILE_HITS == 2) };
        let _one = test_lock();
        let dir = std::env::temp_dir().join(format!("pn-make-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("pc.bin").to_str().unwrap().to_owned();
        open(&base, 1, String::new(), |_| true);

        const SHARED: u32 = 1024;
        // SAFETY: null pointers and no functions: nothing here reaches the driver.
        let mut c: PnVkbPipelineHost = unsafe { std::mem::zeroed() };
        c.shared_memory = SHARED;
        let host = Host { c, make_part: None };
        let (key, layout) = (Key::of(&[]), PnVkbLayout::default());
        let shader = |key, stage: usize, shared| {
            let e = Entry {
                key,
                stage: stage as u8,
                shared,
                // SAFETY: numbers alone.
                ..unsafe { std::mem::zeroed() }
            };
            let shader = PnVkbShader {
                key,
                entry: Box::leak(Box::new(e)) as *const Entry as *const _,
                // SAFETY: numbers, and null pointers, which stand for none.
                ..unsafe { std::mem::zeroed() }
            };
            let of = PnVkbPipelineShader {
                shader,
                modules: null(),
                atomics: AtomicU64::new(0),
                claims: 0,
            };
            &*Box::leak(Box::new(of))
        };
        let (vs, cs) = (shader(0x51, VERTEX, 0), shader(0x52, COMPUTE, 0));
        let large = shader(0x53, COMPUTE, 2 * SHARED);
        let mut sh: Shaders = [None; 8];
        sh[VERTEX] = Some(vs);

        let draw = Compile::of(
            PN_COMPILE_PIPELINE,
            &sh.map(key_of),
            GraphicsKey::state_bytes(&key),
        );
        let dispatch_of = |key| Compile::of(PN_COMPILE_COMPUTE, &[key], &[0; 40]);
        let hit = |what| {
            claim(what).unwrap();
            hung(thread());
        };
        for (what, ask) in [
            (
                &draw,
                &(|| graphics(&host, Ask::Frame, sh, &layout, &key)) as &dyn Fn() -> Made,
            ),
            (&dispatch_of(0x52), &|| {
                dispatch(&host, Ask::Frame, cs, 1, 0, &[0; 5])
            }),
            (&dispatch_of(0x53), &|| {
                dispatch(&host, Ask::Frame, large, 1, 1, &[0; 5])
            }),
        ] {
            hit(what);
            let made = ask();
            assert!(made.pipeline == 0 && !made.left_out);
            assert!(!left_out(what, false), "suspected once");
            hit(what);
            assert!(left_out(what, false), "the first time still counted");
        }
        open(&base, 2, String::new(), |_| true); // (the process's next test finds an empty list)
        let _ = std::fs::remove_dir_all(&dir);
    }
}
