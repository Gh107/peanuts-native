// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The replay's side of its pipelines (`pipeline/`): what they ask the replay for, the layouts of its shaders, the cache and
//! the prewarm list opened at the first pipeline, what is made before the game starts, and the counts for the log. What
//! they are told of the device and the game's profile, `vka_pso.c` hands over.

use super::replay::*;
use super::{put, say, written};
use crate::pipeline::cache::{pn_vkb_cache_save, pn_vkb_cache_save_ns};
use crate::pipeline::describe::PnVkbPipelineShader;
use crate::pipeline::gate::{PnVkbGateHost, PnVkbGateNow};
use crate::pipeline::layouts::{
    PnVkbLayout, PnVkbLayoutDevice, pn_vkb_layout_known, pn_vkb_layout_make, pn_vkb_layouts,
};
use crate::pipeline::make::{
    PnVkbPipelineCounts, PnVkbPipelineHost, pn_vkb_pipeline_counts, pn_vkb_pipelines_note,
    pn_vkb_pipelines_open,
};
use crate::pipeline::prepare::pn_vkb_programs_prepare;
use crate::pipeline::prewarm::{
    PnVkbAheadHost, PnVkbAheadNow, pn_vkb_ahead_awaited, pn_vkb_ahead_running, pn_vkb_ahead_wait,
};
use crate::pipeline::programs::{
    PnVkbProgramsHost, pn_vkb_program_set, pn_vkb_programs_line, pn_vkb_programs_open,
};
use crate::pipeline::shaders::PnVkbReplayShader;
use crate::pipeline::startup::{
    pn_vkb_start_preparing, pn_vkb_start_progress, pn_vkb_start_skip, pn_vkb_start_status_i32,
};
use crate::pipeline::table::{
    pn_vkb_dispatch_pipeline, pn_vkb_draw_pipeline, pn_vkb_draw_pipeline_now, pn_vkb_pending,
};
use crate::pipeline::workers::{pn_vkb_async_line, pn_vkb_missing, pn_vkb_parts_line};
use rt_config::env_store::pn_rt_env_get;
use rt_config::{PnConfigStrId, PnEngineConfig, PnLiveControls};
use rt_gpu_hal::PnBackendDefaults;
use rt_gpu_hal::guard::pn_guard_hold;
use rt_gpu_hal::live::pn_hal_live_cache_trim;
use rt_memory::{pn_mem_bg_hold, pn_mem_bg_pause, pn_mem_total_mb_cached};
use rt_pso::PnTfLayout;
use rt_pso::compile_guard::pn_compile_hold;
use rt_pso::module::library::CS;
use rt_pso::prewarm::pn_prewarm_learning;
use rt_pso::relay_cache::pn_pso_relay_line;
use rt_pso::set_layout::PnLayoutShader;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::mem::zeroed;
use std::sync::atomic::Ordering::{Acquire, Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

unsafe extern "C" {
    // vka_pso.c: the device and the profile
    fn vka_pso_device(host: *mut PnVkbPipelineHost);
    fn vka_pso_layout_device(device: *mut PnVkbLayoutDevice);
    fn vka_pso_profile(host: *mut PnVkbProgramsHost);
    safe fn vka_pso_open() -> u64;
    safe fn vka_pso_astc_prewarm();
    // runtime_config.rs
    safe fn vka_rt_config_init(baseline: u32, holds: u64);
    fn vka_rt_auto_key_set(key: *const c_char) -> c_int;
    // vka_hal.c
    fn vka_hal_defaults() -> *const PnBackendDefaults;
    safe fn vka_hal_backend() -> c_int;
    safe fn vka_hal_mem_avail_mb() -> u32;
    safe fn vka_hal_live_thermal() -> u8;
    // vka_draw.c
    safe fn vka_classic_rp() -> c_int;
    safe fn vka_is_ndve_key(key: u64) -> c_int;
    fn vka_rp_compat(colors: *const u32, n: u32, depth: u32, stencil: u32, samples: u32) -> u64;
    // replay_shaders.rs, memu.rs, tf.rs
    safe fn vka_shader_lib_id() -> u64;
    fn vka_shader_lib_stage_keys(stage: c_int, keys: *mut u64, most: c_int) -> c_int;
    safe fn vka_shader_by_key(key: u64) -> *mut PnVkbReplayShader;
    safe fn vka_shader_memu_key(key: u64) -> c_int;
    fn vka_shaders_by_keys(keys: *const [u8; 8], n: u32, out: *mut *mut PnVkbReplayShader)
    -> c_int;
    fn vka_memu_vs_feeds(vs: *mut PnVkbReplayShader, fs: *mut PnVkbReplayShader) -> c_int;
    fn vka_tf_is_variant(s: *const PnVkbReplayShader) -> c_int;
    fn vka_tf_layout_of(s: *const PnVkbReplayShader, layout: *mut PnTfLayout) -> c_int;
    fn vka_tf_learned(
        s: *mut PnVkbReplayShader,
        layout: *const PnTfLayout,
    ) -> *mut PnVkbReplayShader;
    // the host's plat
    fn plat_maps_count(most: *mut c_int) -> c_int;
}

/// `VKA_BACKEND_MALI_PANVK`, `VKA_THERMAL_HOT` (`vka_hal.h`; `vka_pso.c` asserts them).
const MALI_PANVK: c_int = 3;
const HOT: u8 = 2;

fn cfg() -> Option<&'static PnEngineConfig> {
    // SAFETY: null or the configuration, which stays.
    unsafe { vka_rt_cfg().as_ref() }
}

fn live() -> Option<&'static PnLiveControls> {
    // SAFETY: null or the live controls, which stay and are atomics.
    unsafe { vka_rt_live().as_ref() }
}

fn defaults() -> &'static PnBackendDefaults {
    // SAFETY: the driver's defaults, which stay.
    unsafe { &*vka_hal_defaults() }
}

/// A string of the configuration, `None`: not set.
fn string(id: PnConfigStrId) -> Option<&'static CStr> {
    // SAFETY: null or a string that stays.
    unsafe {
        let s = vka_rt_str(id as u32);
        (!s.is_null()).then(|| CStr::from_ptr(s))
    }
}

fn path(id: PnConfigStrId) -> *const c_char {
    // SAFETY: asked for the string only.
    unsafe { vka_rt_str(id as u32) }
}

/// A switch of the environment, `None`: not set.
fn env(key: &CStr) -> Option<&'static CStr> {
    // SAFETY: a string; null or the environment's, which stays.
    unsafe {
        let s = pn_rt_env_get(key.as_ptr());
        (!s.is_null()).then(|| CStr::from_ptr(s))
    }
}

/// Whether the player or an `[auto]` rule set this switch.
fn auto_set(key: &CStr) -> bool {
    // SAFETY: a string.
    unsafe { vka_rt_auto_key_set(key.as_ptr()) != 0 }
}

/// `DM_VK_PREWARM` is set.
fn prewarm_set() -> bool {
    string(PnConfigStrId::Prewarm).is_some() || auto_set(c"DM_VK_PREWARM")
}

/// Smoother next start: on by the environment or the quick menu.
fn learning() -> bool {
    pn_prewarm_learning(cfg().is_some_and(|c| c.pso.shaderwatch))
}

/// The profile's seed of the prewarm list and its depth mode, and the phone's memory.
fn profile() -> PnVkbProgramsHost {
    // SAFETY: null pointers, numbers and no callbacks; written to alone.
    unsafe {
        let mut h = zeroed();
        vka_pso_profile(&mut h);
        h
    }
}

/// The device, and the callbacks that are the C's.
fn device() -> PnVkbPipelineHost {
    // SAFETY: null pointers, numbers and no callbacks; written to alone.
    unsafe {
        let mut h = zeroed();
        vka_pso_device(&mut h);
        h
    }
}

// ---------- The background's work ----------

/// Suspend (`gpb_drain`, the app going to the background): the prewarm and optimizer threads stop between pipelines until the
/// game submits again (`vka_pso_pause(0)` at the next submission), so a backgrounded app does not keep compiling on the CPU for
/// minutes; the work done ahead also stops while the HAL's memory advice is critical (rt-memory `trim.rs`).
#[unsafe(no_mangle)]
extern "C" fn vka_pso_pause(on: c_int) {
    pn_mem_bg_pause(on != 0);
    pn_guard_hold(on != 0);
    pn_compile_hold(on != 0);
}

/// `ahead`: work done ahead (prewarm not counted at the start, optimizer, compute warm, prefetch).
unsafe extern "C" fn gate_pause(ahead: bool) {
    while pn_mem_bg_hold(ahead, pn_hal_live_cache_trim().into()) {
        std::thread::sleep(Duration::from_millis(100));
    }
}

unsafe extern "C" fn gate_look(now: *mut PnVkbGateNow) {
    // SAFETY: the gate's own.
    let o = unsafe { &mut *now };
    // SAFETY: room for the number.
    o.maps = unsafe { plat_maps_count(&mut o.maps_most) };
    o.available_mb = vka_hal_mem_avail_mb().into();
    o.slots = live().map_or(-1, |l| l.pso_slots.load(Relaxed));
    o.set = o.slots >= 0 || auto_set(c"DM_VK_PSO_SLOTS");
    o.single = defaults().pso_single_slot;
}

// ---------- Layouts ----------

/// The layout of a set of shaders (`pipeline/layouts.rs`), 0 and `out.layout` 0 where there is none.
///
/// # Safety
///
/// Each of the `VKA_NSTAGE` shaders is null or a shader; `out` is writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_layout_of(
    shaders: &[*mut PnVkbReplayShader; 8],
    compute: c_int,
    out: *mut PnVkbLayout,
) -> c_int {
    let set: *const *const c_void = shaders.as_ptr().cast();
    let compute = compute != 0;
    // SAFETY: the caller's.
    unsafe {
        if !pn_vkb_layout_known(set, compute, out) {
            let mut d: PnVkbLayoutDevice = zeroed();
            vka_pso_layout_device(&mut d); // (makes the pool first: the layout holds its sets)
            let of_stage = |&(stage, s): &(usize, &*mut PnVkbReplayShader)| {
                !s.is_null() && (stage == usize::from(CS)) == compute
            };
            let all: Vec<_> = shaders
                .iter()
                .enumerate()
                .filter(of_stage)
                .map(|(_, &s)| layout_shader(s))
                .collect();
            pn_vkb_layout_make(set, compute, all.as_ptr(), all.len() as u32, &d, out);
        }
        ((*out).layout != 0).into()
    }
}

/// # Safety
///
/// `s` is a shader.
unsafe fn layout_shader(s: *const PnVkbReplayShader) -> PnLayoutShader {
    // SAFETY: a shader, which stays; not its `mesh`, which `memu.rs` may be writing.
    let (drawn, atomics_stage, mesh_form) =
        unsafe { (&(*s).drawn, (*s).atomics_stage, (*s).mesh_form) };
    let e = drawn.entry();
    PnLayoutShader {
        binds: drawn.shader.binds.cast(),
        bind_count: e.bind_count.into(),
        stage_bit: 1u32
            .checked_shl(e.stage.into())
            .filter(|&b| b < 1 << 8)
            .unwrap_or(0),
        atomics: drawn.atomics.load(Acquire),
        atomics_stage: if atomics_stage != 0 {
            atomics_stage
        } else {
            e.stage
        },
        mesh_form,
        claims: drawn.claims > 0,
    }
}

// ---------- The cache and the prewarm list ----------

/// The prewarm list (the pipeline keys of earlier runs, whatever the driver: a key names shaders and state, not driver code)
/// for `vka_pso.c`. `DM_VK_PREWARM_FILE` overrides; "" when nothing is kept.
#[unsafe(no_mangle)]
extern "C" fn vka_pso_list() -> *const c_char {
    static LIST: OnceLock<CString> = OnceLock::new();
    let made = || {
        let set = |id| string(id).map(CStr::to_bytes).filter(|s| !s.is_empty());
        let (at, end) = if let Some(file) = set(PnConfigStrId::PrewarmFile) {
            (file, &b""[..])
        } else if let Some(cache) = set(PnConfigStrId::Pcache).filter(|&c| c != b"0") {
            (cache, &b".keys"[..])
        } else if let Some(folder) = set(PnConfigStrId::Temp).or_else(|| set(PnConfigStrId::Home)) {
            (folder, &b"/vk_pipelines.keys"[..])
        } else {
            return CString::default();
        };
        CString::new([at, end].concat()).unwrap_or_default()
    };
    LIST.get_or_init(made).as_ptr()
}

/// The pipeline cache, opened with all that is beside it at the first call. The prewarm threads it starts call it too: they
/// wait for it.
fn open() -> u64 {
    static CACHE: OnceLock<u64> = OnceLock::new();
    if let Some(&cache) = CACHE.get() {
        return cache;
    }
    // loaded before, not within: DM_VK_SHLIB_CHECK=1 makes pipelines as it loads, which come back here
    vka_shader_lib_id();
    *CACHE.get_or_init(|| {
        pipelines_open();
        vka_pso_open()
    })
}

/// Saves the cache and the prewarm list after `DM_VK_PCACHE_SAVE_S` (default 20 s; a large cache with few new pipelines after
/// `DM_VK_PCACHE_SAVE_BIG_S`, default 150 s) on the saver thread; `force` 1 saves now (at suspend and at the end of the run),
/// 2 after a slow pipeline (> 1 s): 3 s after the last save, or after the gap a long write leaves.
#[unsafe(no_mangle)]
extern "C" fn vka_pso_save(force: c_int) {
    let every = live().map_or((20, 150), |l| {
        (
            l.pcache_save_s.load(Relaxed) as i32,
            l.pcache_save_big_s.load(Relaxed) as i32,
        )
    });
    pn_vkb_cache_save(force, every.0, every.1);
}

/// The Android front end calls this after the profile and the pack are loaded, before it enters guest code.
#[unsafe(no_mangle)]
extern "C" fn vka_pso_prepare_launch() {
    pn_vkb_start_preparing(true);
    vka_rt_config_init(vka_replay_device().baseline, 0);
    let set = prewarm_set();
    let asked = cfg().map_or(-1, |c| c.pso.prewarm);
    let seeded = profile().seed_len != 0 && cfg().is_none_or(|c| c.pso.prewarm_seed);
    // Smoother next start: a start without the profile's seed, and one on a driver that does not prewarm, waits too
    let learns = learning();
    let captures = cfg().is_some_and(|c| c.pso.glslc_capture);
    if (seeded || learns)
        && (!set || asked > 0)
        && !captures
        && vka_init() != 0
        && (defaults().prewarm_startup || set || learns)
    {
        pn_vkb_ahead_awaited(seeded);
        open();
        let keys = pn_vkb_ahead_wait();
        if keys >= 0 {
            vka_pso_save(1);
            say!(
                "startup prewarm complete: {} keys processed before guest entry",
                keys as u32
            );
        }
    }
    if !captures && vka_init() != 0 {
        open();
        pn_vkb_programs_prepare();
    }
    pn_vkb_start_preparing(false);
    vka_pso_astc_prewarm();
}

#[unsafe(no_mangle)]
extern "C" fn vka_pso_cache() -> u64 {
    open()
}

#[unsafe(no_mangle)]
extern "C" fn vka_pso_cache_note_made(build_ns: u64) {
    pn_vkb_pipelines_note();
    if build_ns > 1_000_000_000 {
        vka_pso_save(2);
    }
}

// ---------- The Preparing shaders screen ----------

/// Play anyway: what is prepared so far is kept, the rest is prepared at the next start.
#[unsafe(no_mangle)]
extern "C" fn nxhost_prewarm_skip() {
    pn_vkb_start_skip();
}

#[unsafe(no_mangle)]
extern "C" fn nxhost_prewarm_progress() -> i64 {
    pn_vkb_start_progress()
}

/// # Safety
///
/// `out` is null or has `count` numbers.
#[unsafe(no_mangle)]
unsafe extern "C" fn nxhost_prewarm_status(out: *mut i32, count: c_int) {
    // SAFETY: the caller's.
    unsafe { pn_vkb_start_status_i32(out, count) };
}

// ---------- Counts ----------

fn counts() -> PnVkbPipelineCounts {
    // SAFETY: numbers, and room for them.
    unsafe {
        let mut c = zeroed();
        pn_vkb_pipeline_counts(&mut c);
        c
    }
}

/// # Safety
///
/// `to` is null or writable. (Two of a caller's may be one place, so no references.)
unsafe fn tell(to: *mut u64, n: u64) {
    if !to.is_null() {
        // SAFETY: the caller's.
        unsafe { to.write(n) };
    }
}

/// # Safety
///
/// `out` has `n` bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn gpb_pso_line(out: *mut c_char, n: usize) {
    /// The prefetch and the frame path's links have a line of their own, when they changed: callers cut the other one.
    static LAST: Mutex<String> = Mutex::new(String::new());
    if n == 0 {
        return;
    }
    let c = counts();
    let mut line = format!(
        "{} graphics + {} compute pipelines ({} failed, {} compute (program, layout) pairs not made for shared memory, {} on the frame path), {} set layouts, {:.0} ms creating",
        c.graphics,
        c.compute,
        c.failed,
        c.too_large,
        c.frame,
        pn_vkb_layouts(),
        c.create_ns as f64 / 1e6
    );
    // SAFETY: room for each part, which is a string; the caller's.
    unsafe {
        if device().parts && line.len() + 3 < n {
            line += "; ";
            line += &written(n - line.len(), |to, n| pn_vkb_parts_line(to, n));
        }
        let waits = written(960, |to, n| pn_vkb_async_line(to, n));
        if !waits.is_empty() && line.len() + 2 < n {
            line += "; ";
            line += &waits;
        }
        put(out, n, &line);
        let end = libc::strlen(out);
        pn_pso_relay_line(out.add(end), n - end);
    }
    // SAFETY: as above.
    let programs = written(1024, |to, n| unsafe { pn_vkb_programs_line(to, n) });
    let mut last = super::lock(&LAST);
    if !programs.is_empty() && *last != programs {
        say!("{programs}");
        *last = programs;
    }
}

/// The long-frame log's counters (rt-nvn `host/frame.rs`), cumulative: pipelines made on the frame path and their time, not the
/// background's, the prewarm's or shader modules.
///
/// # Safety
///
/// Each is null or writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn gpb_create_stats(libraries: *mut u64, pipelines: *mut u64) {
    // SAFETY: the caller's.
    unsafe {
        tell(libraries, 0);
        tell(pipelines, counts().frame);
    }
}

/// # Safety
///
/// Each is null or writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn gpb_create_ns(libraries: *mut u64, pipelines: *mut u64) {
    // SAFETY: the caller's.
    unsafe {
        tell(libraries, 0);
        tell(pipelines, counts().frame_ns);
    }
}

/// "draws with a hybrid pipeline" of the `[longframe]` line: draws recorded with a fast-linked pipeline (before its optimized one
/// took its place); `made`: pipelines linked.
///
/// # Safety
///
/// Each is null or writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn gpb_hybrid_stats(draws: *mut u64, made: *mut u64, none: *mut u64) {
    let c = counts();
    // SAFETY: the caller's.
    unsafe {
        tell(draws, c.linked_draws);
        tell(made, c.linked);
        tell(none, 0);
    }
}

/// For the `[longframe]` line, cumulative: the saver's time, and the frame path's waits for a prewarm thread making the same
/// pipeline.
///
/// # Safety
///
/// Each is null or writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_pso_waits(save_ns: *mut u64, prewarm_ns: *mut u64) {
    // SAFETY: the caller's.
    unsafe {
        tell(save_ns, pn_vkb_cache_save_ns());
        tell(prewarm_ns, counts().waited_ns);
    }
}

/// For the same line: the frame path's waits for the pipelines of draws whose result is kept, the draws and dispatches skipped
/// for a pipeline not made yet, and the time of the pipeline states the frame path filled (with the shader modules made
/// again).
///
/// # Safety
///
/// Each is null or writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_pso_frame_waits(kept_ns: *mut u64, skips: *mut u64, fill_ns: *mut u64) {
    let c = counts();
    // SAFETY: the caller's.
    unsafe {
        tell(kept_ns, c.kept_ns);
        tell(skips, c.skipped);
        tell(fill_ns, c.described_ns);
    }
}

#[unsafe(no_mangle)]
extern "C" fn vka_pso_last_pending() -> c_int {
    pn_vkb_pending()
}

/// A draw may also be skipped for a pipeline a prewarm thread is making, which is in no queue: counted as one while those
/// threads run, so the notice stays up.
#[unsafe(no_mangle)]
extern "C" fn vka_pso_waiting() -> c_int {
    match pn_vkb_missing() {
        0 => pn_vkb_ahead_running().into(),
        n => n,
    }
}

// ---------- What the pipelines ask the replay for ----------

unsafe extern "C" fn live_now() -> *const PnLiveControls {
    // SAFETY: asked for the address only.
    unsafe { vka_rt_live() }
}

unsafe extern "C" fn available_mb() -> u32 {
    vka_hal_mem_avail_mb()
}

unsafe extern "C" fn dispatch_left(key: u64) -> bool {
    vka_is_ndve_key(key) != 0
}

unsafe extern "C" fn capture_layout(s: *const PnVkbPipelineShader, out: *mut PnTfLayout) -> i32 {
    // SAFETY: the first part of a shader of the replay; the caller's.
    unsafe {
        if vka_tf_is_variant(s.cast()) == 0 {
            0
        } else if vka_tf_layout_of(s.cast(), out) != 0 {
            1
        } else {
            -1
        }
    }
}

unsafe extern "C" fn classic_pass(
    colors: *const u32,
    n: u32,
    depth: u32,
    stencil: u32,
    samples: u32,
    pass: *mut u64,
) -> bool {
    if vka_classic_rp() == 0 {
        return false;
    }
    // SAFETY: the caller's.
    unsafe { pass.write(vka_rp_compat(colors, n, depth, stencil, samples)) };
    true
}

unsafe extern "C" fn ahead_look(now: *mut PnVkbAheadNow) {
    let seen = PnVkbAheadNow {
        set: prewarm_set(),
        most_set: env(c"DM_VK_PREWARM_MAX").is_some(),
        total_mb: pn_mem_total_mb_cached(),
    };
    // SAFETY: the caller's.
    unsafe { now.write(seen) };
}

unsafe extern "C" fn ahead_shader(key: u64) -> *const PnVkbPipelineShader {
    vka_shader_by_key(key).cast()
}

unsafe extern "C" fn ahead_variant(
    s: *const PnVkbPipelineShader,
    layout: *const PnTfLayout,
) -> *const PnVkbPipelineShader {
    // SAFETY: the first part of a shader of the replay; the caller's.
    unsafe { vka_tf_learned(s.cast_mut().cast(), layout).cast() }
}

unsafe extern "C" fn ahead_layout(
    shaders: *const *const PnVkbPipelineShader,
    compute: bool,
    out: *mut PnVkbLayout,
) -> bool {
    // SAFETY: the first parts of `VKA_NSTAGE` shaders of the replay, or null; the caller's.
    unsafe { vka_layout_of(&*shaders.cast(), compute.into(), out) != 0 }
}

unsafe extern "C" fn ahead_mesh_form(key: u64) -> bool {
    vka_shader_memu_key(key) != 0
}

unsafe extern "C" fn ahead_feeds(
    vertex: *const PnVkbPipelineShader,
    pixel: *const PnVkbPipelineShader,
) -> bool {
    let v: *mut PnVkbReplayShader = vertex.cast_mut().cast();
    // SAFETY: the first parts of shaders of the replay.
    unsafe { (*v).mesh_form != 2 || vka_memu_vs_feeds(v, pixel.cast_mut().cast()) != 0 }
}

unsafe extern "C" fn ahead_compute_shaders(keys: *mut u64, most: c_int) -> c_int {
    // SAFETY: the caller's.
    unsafe { vka_shader_lib_stage_keys(CS.into(), keys, most) }
}

fn pipelines_open() {
    let d = device();
    let host = PnVkbPipelineHost {
        cfg: Some(vka_rt_cfg),
        live: Some(live_now),
        defaults: Some(vka_hal_defaults),
        gate: PnVkbGateHost {
            look: Some(gate_look),
            pause: Some(gate_pause),
        },
        available_mb: Some(available_mb),
        left: Some(dispatch_left),
        capture: Some(capture_layout),
        classic_pass: Some(classic_pass),
        ahead: PnVkbAheadHost {
            look: Some(ahead_look),
            shader: Some(ahead_shader),
            variant: Some(ahead_variant),
            layout: Some(ahead_layout),
            mesh_form: Some(ahead_mesh_form),
            feeds: Some(ahead_feeds),
            compute_shaders: Some(ahead_compute_shaders),
            ..d.ahead
        },
        ..d
    };
    // SAFETY: a device that stays, and callbacks that are all there.
    unsafe { pn_vkb_pipelines_open(&host) };
}

// ---------- Shader parts compiled before a draw needs them ----------
// The profile's programs behind "Preparing shaders", those the game sets on a background thread (`pipeline/programs.rs`,
// `prepare.rs`, `parts_cache.rs`)

/// All programs are prepared, not only those whose draws missed.
fn parts_all() -> bool {
    cfg().map_or(1, |c| c.pso.pso_prep) >= 2 || pn_mem_total_mb_cached() >= 10000
}

unsafe extern "C" fn parts_classic() -> bool {
    vka_classic_rp() != 0
}

unsafe extern "C" fn parts_depth_zero() -> bool {
    vka_depth_zero() != 0
}

unsafe extern "C" fn parts_shaders(
    keys: *const [u8; 8],
    n: u32,
    out: *mut *const PnVkbPipelineShader,
) -> bool {
    // SAFETY: the caller's; a shader begins with that part.
    unsafe { vka_shaders_by_keys(keys, n, out.cast()) != 0 }
}

unsafe extern "C" fn parts_hot() -> bool {
    vka_hal_live_thermal() >= HOT
}

/// For `vka_pso.c`: once the cache is read.
#[unsafe(no_mangle)]
extern "C" fn vka_pso_parts_open() {
    let number = |s: &CStr| {
        // SAFETY: a string.
        unsafe { libc::strtoull(s.as_ptr(), std::ptr::null_mut(), 10) }
    };
    let host = PnVkbProgramsHost {
        pairs: path(PnConfigStrId::ProfilePairs),
        programs: path(PnConfigStrId::ProfilePrograms),
        played: path(PnConfigStrId::ProfileManifest),
        list: vka_pso_list(),
        panvk: vka_hal_backend() == MALI_PANVK,
        all: parts_all(),
        keep_set: env(c"DM_VK_PSO_PARTS_KEEP_MB").is_some_and(|s| !s.is_empty()),
        prefetch_set: env(c"DM_VK_PSO_PREFETCH").is_some(),
        threads_set: env(c"DM_VK_PSO_PREP_THREADS").is_some(),
        // SAFETY: a string.
        reclaim: env(c"DM_VK_PSO_PARTS_RECLAIM")
            .is_none_or(|s| unsafe { libc::atoi(s.as_ptr()) != 0 }),
        skip_floor_mb: env(c"DM_VK_PSO_SKIP_MIN_AVAIL_MB")
            .map(number)
            .filter(|&mb| mb != 0)
            .unwrap_or(2560),
        classic: Some(parts_classic),
        depth_zero: Some(parts_depth_zero),
        shaders: Some(parts_shaders),
        hot: Some(parts_hot),
        ..profile()
    };
    // SAFETY: strings that stay, and callbacks that are all there.
    unsafe { pn_vkb_programs_open(&host) };
}

unsafe extern "C" fn parts_ready() -> bool {
    let up = !vka_replay_device().device.is_null(); // (a program set before the device is there)
    if up {
        open();
    }
    up
}

/// From the game's threads (`nvnProgramSetShaders`): the program's stage keys, as made there.
///
/// # Safety
///
/// There are `n` keys.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_pso_prefetch(keys: *const [u8; 8], n: u32) {
    if (1..=6).contains(&n) && parts_all() {
        // SAFETY: the caller's.
        unsafe { pn_vkb_program_set(keys, n, parts_ready) };
    }
}

// ---------- Draws and dispatches ----------
// Every pipeline is asked for in `pipeline/table.rs`, made in `make.rs` and, in the background, by the threads of `workers.rs`

/// # Safety
///
/// `VKA_NSTAGE` shaders or null, their layout and a `vka_gkey`.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_gfx_pipeline(
    shaders: *const *const PnVkbPipelineShader,
    layout: *const PnVkbLayout,
    key: *const c_void,
) -> u64 {
    open();
    // SAFETY: the caller's; a shader begins with that part.
    unsafe { pn_vkb_draw_pipeline(shaders, layout, key) }
}

/// # Safety
///
/// As for the draw before it.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_gfx_pipeline_now(
    shaders: *const *const PnVkbPipelineShader,
    why: c_int,
    count: i64,
    w: u32,
    h: u32,
) -> u64 {
    // SAFETY: the caller's; a shader begins with that part.
    unsafe { pn_vkb_draw_pipeline_now(shaders, why, count, w, h) }
}

/// # Safety
///
/// A compute shader and its layout.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_cs_pipeline(
    cs: *const PnVkbPipelineShader,
    layout: *const PnVkbLayout,
) -> u64 {
    open();
    // SAFETY: the caller's; a shader begins with that part.
    unsafe { pn_vkb_dispatch_pipeline(cs, layout, [0; 5].as_ptr(), false, false) }
}

/// A dispatch's: 0 while it is made in the background and the dispatch may be skipped.
///
/// # Safety
///
/// A compute shader and its layout.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_cs_pipeline_frame(
    cs: *const PnVkbPipelineShader,
    layout: *const PnVkbLayout,
    may_skip: bool,
) -> u64 {
    // SAFETY: the caller's.
    unsafe { vka_cs_pipeline_img(cs, layout, may_skip, 0, 0, 0, 0, 0) }
}

/// The same with the images of these masks retyped.
///
/// # Safety
///
/// A compute shader and its layout.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)] // `vka.h` has it so
unsafe extern "C" fn vka_cs_pipeline_img(
    cs: *const PnVkbPipelineShader,
    layout: *const PnVkbLayout,
    may_skip: bool,
    uint: u64,
    sint: u64,
    float: u64,
    half4: u64,
    half2: u64,
) -> u64 {
    open();
    let retyped = [uint, sint, float, half4, half2];
    // SAFETY: the caller's; a shader begins with that part.
    unsafe { pn_vkb_dispatch_pipeline(cs, layout, retyped.as_ptr(), true, may_skip) }
}
