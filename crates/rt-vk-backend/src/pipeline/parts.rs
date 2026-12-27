// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Pipelines linked from parts (`VK_EXT_graphics_pipeline_library`). Making one the cache lacks took 60-160 ms on the
//! Adreno 840's own driver, on the replay thread in the middle of a frame. Linked without optimization from four parts,
//! each kept by its own key ([`PartKey`]), a miss usually compiles one shader or none: parts recur far more than whole
//! pipelines. The optimized whole pipeline is made in the background and takes the linked one's place.
//!
//! **One maker per part:** several threads link and often miss the same part at once. The first claims the key and makes
//! it, the others wait for it. A thread holds at most one claim and gives it up before it asks for its next part, so the
//! waits cannot form a cycle.
//!
//! **A driver that refuses pre-rasterization parts** (the Adreno 840's build 718a07726a: every one, -13, so each miss paid
//! two parts and then the whole pipeline): after `DM_VK_GPL_GIVEUP` refusals with none made, parts are off for the run.
//! `DM_VK_GPL_PROBE=1` first makes the refused part again with one thing changed at a time and goes on with a change that
//! helps; that is a hitch of seconds, a diagnostic and nothing every run should pay for.
//!
//! With classic render passes (`DM_VK_CLASSIC_RP`) the shader parts are made against the pipeline's render pass. Without
//! parts there the asynchronous threads made whole pipelines: 0.2-3.8 s each on Turnip, a backlog of 431 for minutes.

use super::cache;
use super::compile::in_driver;
use super::describe::{Description, PIXEL, first, key_of};
use super::driver::{log, red};
use super::make::{Host, STATS, With};
use super::modmap;
use super::slow_parts;
use super::startup::{self, BUILDS};
use super::vk::*;
use rt_pso::builds;
use rt_pso::description::*;
use rt_pso::module::host::Few;
use rt_pso::prep_guard::pn_prep_gone_any;
use std::collections::HashMap;
use std::collections::hash_map::Entry::*;
use std::ffi::CStr;
use std::ptr::{from_ref, null};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How the compiled parts of a link are got; the others are always made.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum How {
    Make,
    /// Made while a frame waits for it.
    MakeNow,
    /// Only one that is there or in the driver's cache: never a compile, never a wait for another thread's.
    Fetch,
    /// Into the driver's cache and destroyed again, no link: a game has tens of thousands of shader parts and draws with a
    /// few hundred.
    Prepare,
}

enum Slot {
    /// A fetch found nothing: the next one that may make it does.
    Free,
    Busy,
    /// The driver refused it: its pipelines are made whole.
    Refused,
    Made(u64),
}

/// What the probe changed for good.
const NO_CACHE: u32 = 1;
const RETAIN: u32 = 2;
const NO_RENDERING: u32 = 4;
const COMBINED: u32 = 8;

/// Non-zero sentinel returned by `How::Prepare` when a `PartKey` was already prepared during startup.
/// Never dereferenced or passed to `vkDestroyPipeline`.
const PREPARED_DEDUP: u64 = 1;

#[derive(Default)]
pub struct Parts {
    kept: Mutex<HashMap<PartKey, Slot>>,
    /// Shader parts prepared during the current startup prewarm (Phase 1 + Phase 2): `false` = in flight, `true` = done.
    startup_prepared: Mutex<HashMap<PartKey, bool>>,
    startup_done: Condvar,
    done: Condvar,
    adapted: AtomicU32,
    refusals: AtomicU32,
    /// A pre-rasterization part was made, kept or not.
    vertex_made: AtomicBool,
    pub off: AtomicBool,
    /// Compiled parts made: something for the parts' cache to save.
    pub compiled: AtomicU64,
}

pub static PARTS: LazyLock<Parts> = LazyLock::new(Parts::default);

/// Clears the startup `PartKey` dedup set and wakes any waiters.
pub fn clear_startup_prepared() {
    PARTS.clear_startup_prepared_inner();
}

/// Wakes threads waiting on an in-flight startup `PartKey` (e.g. when Play anyway is tapped).
pub fn wake_startup() {
    PARTS.startup_done.notify_all();
}

/// RAII claim for compiling a `PartKey` during startup `How::Prepare`.
struct StartupClaim<'a> {
    parts: &'a Parts,
    key: PartKey,
    /// True when this claim inserted the in-flight entry; false for a `pn_prep_gone_any()` bypass compile
    /// so dropping it never mutates or deletes the healthy owner's map entry.
    owns: bool,
    ok: bool,
}

impl Drop for StartupClaim<'_> {
    fn drop(&mut self) {
        if !self.owns {
            return;
        }
        let mut map = self
            .parts
            .startup_prepared
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(done) = map.get_mut(&self.key) {
            if self.ok {
                *done = true;
            } else {
                map.remove(&self.key);
            }
        }
        drop(map);
        self.parts.startup_done.notify_all();
    }
}

/// The pipeline whose parts are made, for the list of builds and the caches' index.
#[derive(Clone, Copy)]
struct Of {
    vertex: u64,
    pixel: u64,
}

fn bits(part: Part) -> u32 {
    match part {
        Part::Input => PART_INPUT,
        Part::Vertex => PART_VERTEX,
        Part::Pixel => PART_PIXEL,
        Part::Output => PART_OUTPUT,
        Part::Shaders => PART_VERTEX | PART_PIXEL,
    }
}

fn build_name(part: Part) -> &'static CStr {
    match part {
        Part::Input => c"vertex input",
        Part::Vertex => c"pre-rasterization",
        Part::Pixel => c"fragment shader",
        Part::Output => c"fragment output",
        Part::Shaders => c"pre-rasterization + fragment shader",
    }
}

/// The job of making a part the map has as busy. Lost before its end, as when its thread panics, the next one that asks
/// makes the part.
struct Claim<'a> {
    parts: &'a Parts,
    key: &'a PartKey,
    end: Slot,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let end = std::mem::replace(&mut self.end, Slot::Free);
        // (gone if an adaptation emptied the map while it was made: then not kept, as it was made without it)
        if let Some(slot) = self.parts.lock().get_mut(self.key) {
            *slot = end;
        }
        self.parts.done.notify_all();
    }
}

impl Parts {
    fn lock(&self) -> MutexGuard<'_, HashMap<PartKey, Slot>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn clear_startup_prepared_inner(&self) {
        self.startup_prepared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.startup_done.notify_all();
    }

    /// Whether compiled parts are kept: their modules may not go.
    pub fn any_compiled(&self) -> bool {
        self.lock().keys().any(|k| k.part().compiled())
    }

    /// Attempts to claim `key` for startup `How::Prepare`.
    /// Returns `Ok(Some(claim))` to compile, `Ok(None)` if already prepared (dedup hit), or `Err(())` if skipped.
    fn claim_startup(&self, key: &PartKey) -> Result<Option<StartupClaim<'_>>, ()> {
        let mut map = self
            .startup_prepared
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loop {
            match map.get(key) {
                Some(&true) => return Ok(None),
                Some(&false) => {
                    if BUILDS.skipped() {
                        return Err(());
                    }
                    if pn_prep_gone_any() {
                        // A stuck thread may own this key; compile independently without mutating its entry.
                        return Ok(Some(StartupClaim {
                            parts: self,
                            key: key.clone(),
                            owns: false,
                            ok: false,
                        }));
                    }
                    let (guard, _) = self
                        .startup_done
                        .wait_timeout(map, Duration::from_millis(200))
                        .unwrap_or_else(PoisonError::into_inner);
                    map = guard;
                }
                None => {
                    map.insert(key.clone(), false);
                    return Ok(Some(StartupClaim {
                        parts: self,
                        key: key.clone(),
                        owns: true,
                        ok: false,
                    }));
                }
            }
        }
    }

    /// The part of `key`, made by `info` if it is not there. The driver's answer when it refuses it now.
    fn part(
        &self,
        host: &Host,
        key: PartKey,
        info: &Graphics,
        how: How,
        of: Of,
    ) -> Result<Option<u64>, i32> {
        static REFUSED: Few = Few::new();
        static SLOW: Few = Few::new();
        let part = key.part();
        let vertex = matches!(part, Part::Vertex | Part::Shaders);
        let adapted = self.adapted.load(Acquire);
        let library = PartInfo {
            next: if vertex && adapted & NO_RENDERING != 0 {
                null()
            } else {
                info.next
            },
            flags: bits(part),
            ..Default::default()
        };
        let mut info = *info;
        info.next = from_ref(&library).cast();
        info.flags |= IS_PART;
        if adapted & RETAIN != 0 {
            info.flags |= RETAIN_LINK_INFO;
        }
        let with = if part.compiled() {
            With::Parts
        } else {
            With::Pipelines
        };
        if how == How::Prepare {
            let mut claim = if startup::preparing() && startup::prewarm_v2() {
                match self.claim_startup(&key) {
                    Ok(Some(c)) => Some(c),
                    Ok(None) => {
                        startup::note_dedup();
                        return Ok(Some(PREPARED_DEDUP));
                    }
                    Err(()) => return Ok(None),
                }
            } else {
                None
            };
            let p = host.make_part(with, part, (of.vertex, of.pixel), false, None, &info)?;
            if p == 0 {
                return Ok(None);
            }
            if part == Part::Vertex {
                self.vertex_made.store(true, Relaxed);
            }
            host.destroy(p);
            self.compiled.fetch_add(1, SeqCst);
            if let Some(c) = claim.as_mut() {
                c.ok = true;
            }
            return Ok(Some(p));
        }
        let mut kept = self.lock();
        loop {
            // (looked up again after a wait: an adaptation may have emptied the map meanwhile)
            match kept.entry(key.clone()) {
                Vacant(v) => {
                    v.insert(Slot::Busy);
                    break;
                }
                Occupied(mut o) => match o.get() {
                    Slot::Made(p) => return Ok(Some(*p)),
                    Slot::Refused => return Ok(None),
                    Slot::Free => {
                        o.insert(Slot::Busy);
                        break;
                    }
                    Slot::Busy if how == How::Fetch => return Ok(None),
                    Slot::Busy => {}
                },
            }
            kept = self.done.wait(kept).unwrap_or_else(PoisonError::into_inner);
        }
        drop(kept);
        let mut claim = Claim {
            parts: self,
            key: &key,
            end: Slot::Free,
        };
        let fetch = how == How::Fetch;
        if fetch {
            info.flags |= CACHE_ONLY;
        }
        let since = host.now();
        let with = if vertex && adapted & NO_CACHE != 0 {
            With::Nothing
        } else {
            with
        };
        let what = (!fetch).then(|| build_name(part));
        let shaders = (of.vertex, of.pixel);
        let before = in_driver();
        let made = host.make_part(with, part, shaders, how == How::MakeNow, what, &info);
        let ns = host.now() - since;
        let p = made.unwrap_or(0);
        if part == Part::Vertex && made.is_ok() {
            self.vertex_made.store(true, Relaxed);
        }
        claim.end = match p {
            0 if fetch => Slot::Free,
            0 => Slot::Refused,
            p => Slot::Made(p),
        };
        drop(claim);
        let mut s = STATS.lock();
        s.parts[part as usize] += u64::from(made.is_ok());
        if fetch {
            s.fetched_ns += ns;
            s.fetched_max_ns = s.fetched_max_ns.max(ns);
            if p != 0 {
                s.fetched += 1;
            } else {
                s.missed += 1;
                if part == Part::Pixel {
                    s.missed_pixel += 1;
                } else {
                    s.missed_vertex += 1;
                }
            }
            return Ok((p != 0).then_some(p));
        }
        s.parts_ns += ns;
        drop(s);
        if part == Part::Vertex && p != 0 {
            slow_parts::part_took(host, of.vertex, in_driver() - before);
        }
        let name = part.name();
        match made {
            Ok(p) => {
                if part.compiled() {
                    self.compiled.fetch_add(1, SeqCst);
                }
                let ms = ns as f64 / 1e6;
                if ms > 50.0 && SLOW.within(100) {
                    log(&format!(
                        "graphics pipeline library ({name}) took {ms:.0} ms"
                    ));
                }
                Ok((p != 0).then_some(p))
            }
            Err(r) => {
                if REFUSED.within(8) {
                    red(&format!(
                        "graphics pipeline library ({name}): {r}; the whole pipeline is made instead"
                    ));
                }
                Err(r)
            }
        }
    }

    /// The parts of `d`, each made once, then the link; 0: one failed or, fetched, would have to be compiled. With
    /// [`How::Prepare`] only the compiled ones: not 0 when they were made.
    pub fn link(&self, host: &Host, d: &Description, how: How) -> u64 {
        self.linked(host, d, how).unwrap_or(0)
    }

    fn linked(&self, host: &Host, d: &Description, how: How) -> Option<u64> {
        static REFUSED: Few = Few::new();
        let of = Of {
            vertex: key_of(first(&d.shaders)),
            pixel: key_of(d.shaders[PIXEL]),
        };
        let states = Part::ALL.map(|p| {
            let own = d.states.iter().copied().filter(|s| p.names(*s));
            own.collect::<Vec<u32>>()
        });
        let dynamic = [0, 1, 2, 3, 4].map(|i: usize| Dynamic {
            count: states[i].len() as u32,
            states: states[i].as_ptr(),
            ..Default::default()
        });
        let own_states = |p: Part| from_ref(&dynamic[p as usize]);
        let mut parts = Vec::with_capacity(4);
        let make = |key, info: &Graphics| {
            self.part(
                host,
                key,
                info,
                How::Make,
                Of {
                    vertex: 0,
                    pixel: 0,
                },
            )
        };
        if how != How::Prepare {
            let info = Graphics {
                input: &raw const d.input,
                assembly: &raw const d.assembly,
                dynamic: own_states(Part::Input),
                ..Default::default()
            };
            parts.push(
                make(
                    PartKey::input(d.key, !d.states.iter().any(|s| is_topology(*s))),
                    &info,
                )
                .ok()??,
            );
        }
        let is_pixel = |s: &&Stage| s.stage == STAGE_PIXEL;
        let pixel: Option<&Stage> = d.stages().iter().rfind(is_pixel);
        let mut stages: Vec<Stage> = d
            .stages()
            .iter()
            .filter(|s| !is_pixel(s))
            .copied()
            .collect();
        stages.truncate(4);
        // the shader parts take only the view mask (0); the formats are the output's
        let rendering = Rendering::default();
        let (vertex_key, pixel_key) = keys(d, &stages, pixel);
        let shaders = Graphics {
            next: from_ref(&rendering).cast(),
            stage_count: stages.len() as u32,
            stages: stages.as_ptr(),
            tessellation: d.info.tessellation,
            viewport: &raw const d.viewport,
            rasterization: &raw const d.rasterization,
            dynamic: own_states(Part::Vertex),
            layout: d.info.layout,
            pass: d.info.pass,
            ..Default::default()
        };
        if self.adapted.load(Acquire) & COMBINED != 0 {
            let both: Vec<Stage> = stages.iter().chain(pixel).copied().collect();
            let info = Graphics {
                stage_count: both.len() as u32,
                stages: both.as_ptr(),
                multisample: &raw const d.multisample,
                depth_stencil: &raw const d.depth_stencil,
                dynamic: own_states(Part::Shaders),
                ..shaders
            };
            let key = PartKey::Shaders(vertex_key, pixel_key);
            parts.push(self.part(host, key, &info, how, of).ok()??);
        } else {
            let key = PartKey::Vertex(vertex_key);
            let alone = Of { pixel: 0, ..of };
            match self.part(host, key, &shaders, how, alone) {
                Ok(p) => parts.push(p?),
                Err(r) => {
                    self.refused(host, d, &shaders, &stages, pixel, r);
                    return None;
                }
            }
            let info = Graphics {
                next: from_ref(&rendering).cast(),
                stage_count: pixel.is_some().into(),
                stages: pixel.map_or(null(), from_ref),
                multisample: &raw const d.multisample,
                depth_stencil: &raw const d.depth_stencil,
                dynamic: own_states(Part::Pixel),
                layout: d.info.layout,
                pass: d.info.pass,
                ..Default::default()
            };
            let alone = Of { vertex: 0, ..of };
            parts.push(
                self.part(host, PartKey::Pixel(pixel_key), &info, how, alone)
                    .ok()??,
            );
        }
        if how == How::Prepare {
            return parts.pop();
        }
        // (with a render pass the formats come from it, and the rendering structure is ignored)
        let info = Graphics {
            next: from_ref(&d.rendering).cast(),
            multisample: &raw const d.multisample,
            blend: &raw const d.blend,
            dynamic: own_states(Part::Output),
            pass: d.info.pass,
            ..Default::default()
        };
        parts.push(make(output_key(d), &info).ok()??);
        let list = PartList {
            count: parts.len() as u32,
            parts: parts.as_ptr(),
            ..Default::default()
        };
        // without LINK_TIME_OPTIMIZATION: the fast link
        let info = Graphics {
            next: from_ref(&list).cast(),
            layout: d.info.layout,
            pass: d.info.pass,
            ..Default::default()
        };
        let since = host.now();
        let build = builds::begin(c"linked graphics pipeline", [of.vertex, of.pixel]);
        let made = host.graphics(0, &info);
        super::gate::built(build);
        let mut s = STATS.lock();
        s.link_ns += host.now() - since;
        s.linked += u64::from(made.is_ok());
        drop(s);
        match made {
            Ok(p) => Some(p),
            Err(r) => {
                if REFUSED.within(8) {
                    red(&format!(
                        "graphics pipeline link: {r}; the whole pipeline is made instead"
                    ));
                }
                None
            }
        }
    }

    /// The driver refused a pre-rasterization part, and has made none so far.
    fn refused(
        &self,
        host: &Host,
        d: &Description,
        info: &Graphics,
        stages: &[Stage],
        pixel: Option<&Stage>,
        r: i32,
    ) {
        if self.vertex_made.load(Relaxed) {
            return;
        }
        let n = self.refusals.fetch_add(1, SeqCst) + 1;
        if n == 1 && host.live().is_some_and(|l| l.gpl_probe.load(Relaxed)) {
            let adapt = probe(host, d, info, stages, pixel, r);
            if adapt != 0 {
                let mut kept = self.lock();
                self.adapted.store(adapt, Release);
                // (the refused ones: tried again with the adaptation)
                kept.retain(|k, _| !matches!(k.part(), Part::Vertex | Part::Shaders));
            }
        }
        let most = host.live().map_or(3, |l| l.gpl_giveup.load(Relaxed));
        if self.adapted.load(Acquire) == 0
            && most > 0
            && i64::from(n) >= i64::from(most)
            && !self.off.swap(true, SeqCst)
        {
            log(&format!(
                "graphics pipeline libraries: off for this run: {n} pre-rasterization libraries refused and none made (the probe found nothing to adopt); a pipeline the cache lacks is made whole (DM_VK_GPL_GIVEUP=0 keeps trying)"
            ));
        }
    }
}

fn pin(s: &Stage) -> u32 {
    // SAFETY: null, or the pinned size of the description.
    unsafe { s.p_next.cast::<PinnedSize>().as_ref() }.map_or(0, |p| p.size)
}

fn keys(d: &Description, stages: &[Stage], pixel: Option<&Stage>) -> (VertexPart, PixelPart) {
    let (layout, pass) = (d.info.layout, d.info.pass);
    let static_input = d.key.vertex.vin_static != 0;
    let mut vertex = VertexPart {
        layout,
        pass,
        depth_clamp: d.rasterization.depth_clamp != 0,
        polygon: d.rasterization.polygon as u8,
        tessellated: d.tessellated,
        static_input,
        patch: if d.tessellated {
            d.tessellation.points as u8
        } else {
            0
        },
        ..Default::default()
    };
    for (to, s) in vertex.stages.iter_mut().zip(stages) {
        *to = StageKey {
            module: modmap::key_for(s.module),
            stage: s.stage,
            pin: pin(s),
            constants: !s.p_spec.is_null(),
        };
    }
    let mut part = PixelPart {
        layout,
        pass,
        samples: d.multisample.samples as u8,
        alpha_to_coverage: d.multisample.alpha_to_coverage != 0,
        static_input,
        ..Default::default()
    };
    if let Some(s) = pixel {
        part.module = modmap::key_for(s.module);
        part.pin = pin(s);
        part.alpha_func = if s.p_spec.is_null() { 0 } else { d.alpha };
    }
    (vertex, part)
}

fn output_key(d: &Description) -> PartKey {
    let k = &d.key.state;
    PartKey::Output(OutputPart {
        colors: k.cfmt,
        depth: k.dfmt,
        stencil: k.sfmt,
        ncolor: k.ncolor,
        samples: d.multisample.samples as u8,
        alpha_to_coverage: k.a2c != 0,
        logic: (k.logic_en, k.logic_op),
        static_input: d.key.vertex.vin_static != 0,
        blend: d.targets,
    })
}

/// The refused part made again (and destroyed) with one thing changed at a time, then with all of it. Logged as one line;
/// the change to go on with, 0: none of those that could be kept made it.
fn probe(
    host: &Host,
    d: &Description,
    info: &Graphics,
    stages: &[Stage],
    pixel: Option<&Stage>,
    first: i32,
) -> u32 {
    let mut line = String::new();
    let cache = cache::handle();
    let make = |mut i: Graphics, part: u32, cache: u64, extra: u32| {
        let library = PartInfo {
            next: i.next,
            flags: part,
            ..Default::default()
        };
        i.next = from_ref(&library).cast();
        i.flags |= IS_PART | extra;
        let build = builds::begin(c"graphics pipeline library (probe)", [0, 0]);
        let made = host.graphics(cache, &i);
        super::gate::built(build);
        if let Ok(p) = made
            && p != 0
        {
            host.destroy(p);
        }
        made.err()
    };
    let mut note = |name: &str, r: Option<i32>| {
        if !line.is_empty() {
            line += ", ";
        }
        line += name;
        match r {
            None => line += " made",
            Some(r) => line += &format!(" refused ({r})"),
        }
        r.is_none()
    };
    let same = note("again as made", make(*info, PART_VERTEX, cache, 0));
    let no_cache = note("no pipeline cache", make(*info, PART_VERTEX, 0, 0));
    let retain = note(
        "RETAIN_LINK_TIME_OPTIMIZATION_INFO",
        make(*info, PART_VERTEX, cache, RETAIN_LINK_INFO),
    );
    let bare = Graphics {
        next: null(),
        ..*info
    };
    let no_rendering = note(
        "no VkPipelineRenderingCreateInfo",
        make(bare, PART_VERTEX, cache, 0),
    );
    let area = [0f32, 0.0, 64.0, 64.0, 0.0, 1.0];
    let scissor = [0u32, 0, 64, 64];
    let fixed = Viewport {
        viewports: area.as_ptr().cast(),
        scissors: scissor.as_ptr().cast(),
        ..d.viewport
    };
    let still = Graphics {
        viewport: &raw const fixed,
        dynamic: null(),
        ..*info
    };
    note("no dynamic state", make(still, PART_VERTEX, cache, 0));
    let changed = |change: fn(&mut Stage)| {
        let mut all = stages.to_vec();
        all.iter_mut().for_each(change);
        all
    };
    let plain = changed(|s| s.p_spec = null());
    let of = |stages: &[Stage]| Graphics {
        stage_count: stages.len() as u32,
        stages: stages.as_ptr(),
        ..*info
    };
    note(
        "no specialization constants",
        make(of(&plain), PART_VERTEX, cache, 0),
    );
    if stages.iter().any(|s| !s.p_next.is_null()) {
        let loose = changed(|s| s.p_next = null());
        note(
            "no subgroup size pins",
            make(of(&loose), PART_VERTEX, cache, 0),
        );
    }
    if stages.len() > 1 {
        let one = Graphics {
            tessellation: null(),
            ..of(&stages[..1])
        };
        note("first stage only", make(one, PART_VERTEX, cache, 0));
    }
    // The layout with independent sets: a pipeline of such a layout binds only with it, so it is not adopted
    if let Some(layout) = host.independent_layout(d.set0) {
        let info = Graphics { layout, ..*info };
        note("independent-sets layout", make(info, PART_VERTEX, cache, 0));
        host.destroy_layout(layout);
    }
    let both: Vec<Stage> = stages.iter().chain(pixel).copied().collect();
    let own: Vec<u32> = d
        .states
        .iter()
        .copied()
        .filter(|s| Part::Shaders.names(*s))
        .collect();
    let dynamic = Dynamic {
        count: own.len() as u32,
        states: own.as_ptr(),
        ..Default::default()
    };
    let together = Graphics {
        multisample: &raw const d.multisample,
        depth_stencil: &raw const d.depth_stencil,
        dynamic: &raw const dynamic,
        ..of(&both)
    };
    let combined = note(
        "with the fragment shader",
        make(together, PART_VERTEX | PART_PIXEL, cache, 0),
    );
    let together = Graphics {
        viewport: &raw const fixed,
        dynamic: null(),
        ..together
    };
    note(
        "with the fragment shader, no dynamic state",
        make(together, PART_VERTEX | PART_PIXEL, cache, 0),
    );
    if let Some(s) = stages.first() {
        let one = [Stage {
            p_next: null(),
            p_spec: null(),
            ..*s
        }];
        let least = Graphics {
            next: null(),
            viewport: &raw const fixed,
            dynamic: null(),
            tessellation: null(),
            ..of(&one)
        };
        note(
            "all simplified",
            make(least, PART_VERTEX, 0, RETAIN_LINK_INFO),
        );
    }
    let (adapt, what) = if same {
        (0, "the second try made it (a transient refusal)")
    } else if no_cache {
        (NO_CACHE, "adopted: libraries without the pipeline cache")
    } else if retain {
        (RETAIN, "adopted: RETAIN_LINK_TIME_OPTIMIZATION_INFO")
    } else if no_rendering {
        (NO_RENDERING, "adopted: no VkPipelineRenderingCreateInfo")
    } else if combined {
        (
            COMBINED,
            "adopted: one library for pre-rasterization and the fragment shader",
        )
    } else {
        (0, "nothing adoptable")
    };
    let n = stages.len();
    log(&format!(
        "graphics pipeline library probe (pre-rasterization refused with {first}; vertex {}, {n} stage{}): {line}; {what}",
        stages.first().map_or("-", |s| stage_name(s.stage)),
        if n == 1 { "" } else { "s" },
    ));
    adapt
}

/// `VkShaderStageFlagBits` in the log.
pub fn stage_name(stage: u32) -> &'static str {
    match stage {
        0x1 => "vertex",
        0x8 => "geometry",
        STAGE_PIXEL => "fragment",
        0x40 => "task",
        0x80 => "mesh",
        _ => "tessellation",
    }
}

#[cfg(test)]
mod tests {
    use super::super::make::{MakePart, PnVkbPipelineHost};
    use super::*;
    use std::sync::mpsc::{Receiver, channel};
    use std::thread;

    static MADE: AtomicU32 = AtomicU32::new(0);
    static GO: Mutex<Option<Receiver<()>>> = Mutex::new(None);

    /// A driver that compiles until the test lets it go on, and has nothing in its cache.
    fn slow(info: &Graphics) -> Result<u64, i32> {
        if info.flags & CACHE_ONLY != 0 {
            return Err(1_000_297_000); // VK_PIPELINE_COMPILE_REQUIRED
        }
        let n = MADE.fetch_add(1, SeqCst) + 1;
        GO.lock().unwrap().as_ref().unwrap().recv().unwrap();
        Ok(n.into())
    }

    #[test]
    fn a_part_many_threads_miss_is_made_once_and_a_fetch_waits_for_nobody() {
        let (go, wait) = channel();
        *GO.lock().unwrap() = Some(wait);
        // SAFETY: null pointers and no functions, none of which a part needs but this one.
        let c: PnVkbPipelineHost = unsafe { std::mem::zeroed() };
        let make_part = Some(slow as MakePart);
        let (host, parts) = (Host { c, make_part }, Parts::default());
        let ask = |how| {
            let (key, info) = (PartKey::Pixel(PixelPart::default()), Graphics::default());
            let of = Of {
                vertex: 0,
                pixel: 5,
            };
            parts.part(&host, key, &info, how, of)
        };
        assert_eq!(ask(How::Fetch), Ok(None), "not in the cache");
        thread::scope(|s| {
            let all: Vec<_> = (0..6).map(|_| s.spawn(|| ask(How::Make))).collect();
            while MADE.load(SeqCst) == 0 {
                thread::yield_now();
            }
            assert_eq!(ask(How::Fetch), Ok(None), "being made");
            go.send(()).unwrap();
            for t in all {
                assert_eq!(t.join().unwrap(), Ok(Some(1)));
            }
        });
        assert_eq!(MADE.load(SeqCst), 1);
        assert_eq!(ask(How::Fetch), Ok(Some(1)));
        assert_eq!(parts.compiled.load(SeqCst), 1);
        assert!(parts.any_compiled());
    }

    #[test]
    fn a_part_whose_thread_ends_is_made_by_the_next_one() {
        let (parts, key) = (Parts::default(), PartKey::Pixel(PixelPart::default()));
        parts.lock().insert(key.clone(), Slot::Busy);
        thread::scope(|s| {
            let lost = s.spawn(|| {
                let _job = Claim {
                    parts: &parts,
                    key: &key,
                    end: Slot::Free,
                };
                panic!("its thread ends");
            });
            assert!(lost.join().is_err());
        });
        assert!(matches!(parts.lock()[&key], Slot::Free));
    }

    #[test]
    fn startup_part_dedup_skips_completed_and_releases_on_failure_or_panic() {
        let parts = Parts::default();
        let vs = PartKey::Vertex(VertexPart::default());
        let ps = PartKey::Pixel(PixelPart::default());

        // First claim compiles, marks ok, second claim skips (Ok(None)).
        let mut c1 = parts
            .claim_startup(&vs)
            .unwrap()
            .expect("first must compile");
        c1.ok = true;
        drop(c1);
        assert!(
            parts.claim_startup(&vs).unwrap().is_none(),
            "already prepared"
        );

        // Concurrent claim waits for first claim to finish, then dedups.
        thread::scope(|s| {
            let mut c2 = parts.claim_startup(&ps).unwrap().expect("owner");
            let waiter = s.spawn(|| parts.claim_startup(&ps));
            thread::sleep(Duration::from_millis(20));
            c2.ok = true;
            drop(c2);
            assert!(
                waiter.join().unwrap().unwrap().is_none(),
                "waiter must dedup"
            );
        });

        // Failed/panicked claim removes key so next caller retries.
        let other = PartKey::Pixel(PixelPart {
            module: 0x1234,
            ..Default::default()
        });
        let lost = thread::scope(|s| {
            s.spawn(|| {
                let _c = parts.claim_startup(&other).unwrap().expect("retry owner");
                panic!("boom");
            })
            .join()
        });
        assert!(lost.is_err());
        assert!(
            parts.claim_startup(&other).unwrap().is_some(),
            "must retry after panic"
        );

        // Non-owning bypass claim must never delete or mutate the owner's in-flight entry.
        let bypass_key = PartKey::Pixel(PixelPart {
            module: 0x5678,
            ..Default::default()
        });
        let owner = parts.claim_startup(&bypass_key).unwrap().expect("owner");
        let bypass = StartupClaim {
            parts: &parts,
            key: bypass_key.clone(),
            owns: false,
            ok: false,
        };
        drop(bypass);
        assert_eq!(
            parts
                .startup_prepared
                .lock()
                .unwrap()
                .get(&bypass_key)
                .copied(),
            Some(false),
            "bypass drop must leave owner entry in flight"
        );
        let mut owner = owner;
        owner.ok = true;
        drop(owner);
        assert_eq!(
            parts
                .startup_prepared
                .lock()
                .unwrap()
                .get(&bypass_key)
                .copied(),
            Some(true),
            "owner completion still commits"
        );

        // Clear removes all prepared keys.
        parts.clear_startup_prepared_inner();
        assert!(parts.claim_startup(&vs).unwrap().is_some());
    }
}
