// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The words of a module, from the library's to the driver's: one chain for every module a shader has, whoever asks.
//!
//! 1. [`Maker::load`]: the library's words, with what the entry's binding records call for;
//! 2. [`Maker::prepare`]: made ready for this device and driver;
//! 3. the recipe's own rewrite ([`Maker::words`]).

use super::centroid::centroid_input;
use super::fadd::fadd_reduce;
use super::host::{Few, s};
use super::library::*;
use super::rawload::{
    cache_wide_raw_loads, direct_raw_load_runs, direct_raw_loads_windowed, strip_two_body_vertex,
};
use super::rawload_base::{rawload_base_cached, rawload_base_windowed};
use super::subgroups::{STAGE_BIT, Stages, shuffles};
use super::ubo_rows::hoist_ubo_rows;
use super::{Maker, PnModuleRecipe, hex, step};
use crate::msaa_to_1x::meaning;
use crate::shader_library::pn_shlib_gmem_bindings;
use crate::*;
use std::sync::PoisonError;

/// Specialization constant of the GL depth convention (DMSH_VK_SPEC_GL_DEPTH).
const SPEC_GL_DEPTH: u32 = 0;
/// That of a pixel shader's alpha test (DMSH_VK_SPEC_ALPHA_FUNC).
const SPEC_ALPHA_FUNC: u32 = 1;
/// The claim words of a geometry shader that writes memory: the stage's last binding (VKA_GS_CLAIM_BINDING).
const CLAIM_BINDING: u32 = GS as u32 * STAGE_BINDINGS + STAGE_BINDINGS - 1;

/// The words of a library module, and the bindings whose texel atomics were moved out of them.
type Loaded = Result<(Vec<u32>, u64), String>;

/// What a recipe came to.
pub struct Made {
    /// The module; `Ok(None)`: there is nothing to make.
    pub words: Result<Option<Vec<u32>>, String>,
    pub atomics: u64,
    /// The colour components a pixel shader's outputs write.
    pub outputs: Option<[u8; 8]>,
    /// A geometry shader's memory writes, -1 when they cannot be claimed.
    pub writes: i32,
    /// Locations moved or copied, and those made constant or null.
    pub moved: u32,
    pub constant: u32,
}

impl Made {
    pub fn new(words: Result<Option<Vec<u32>>, String>) -> Self {
        Self {
            words,
            atomics: 0,
            outputs: None,
            writes: 0,
            moved: 0,
            constant: 0,
        }
    }
}

/// How often each line was said.
#[derive(Default)]
pub(super) struct Said {
    rows: Few,
    workgroup: Few,
    refused_lanes: Few,
    quad_lanes: Few,
    lanes: Few,
    fill_refused: Few,
    fill: Few,
    quads_refused: Few,
    quads: Few,
    half_bcasts_refused: Few,
    half_bcasts: Few,
    fadd: Few,
    rawload: Few,
    rawload_base: Few,
    ubo_rows: Few,
    memu_sinks_refused: Few,
    memu_sinks: Few,
    log2: Few,
    nan_zero: Few,
    precise: Few,
    bypassed: Few,
    bypass_refused: Few,
    flat: Few,
}

/// A stage's binding range (vka_shader_tex_range): task shaders take the tess control range, mesh and compute the vertex one.
fn range(stage: u8) -> u32 {
    match stage {
        TS => 1,
        MS | CS => 0,
        _ => stage.into(),
    }
}

/// The bindings from `base` on that a pipeline's masks name, declared as they say (`PnClassMasks`).
pub(super) fn bindings_retyped(
    mut w: Vec<u32>,
    base: u32,
    u: u64,
    s: u64,
) -> Result<Option<Vec<u32>>, String> {
    let (one, ints, uint, sint) = meaning(u, s);
    if one | ints != 0 {
        w = step(|| msaa_to_1x(&w, base, one, ints).map(Some))?.ok_or_else(String::new)?;
        if uint | sint == 0 {
            return Ok(Some(w));
        }
    }
    step(|| img_retype(&w, base, uint, sint))
}

/// The words of a rewrite that changed something.
fn some(words: Vec<u32>) -> Option<Vec<u32>> {
    (!words.is_empty()).then_some(words)
}

impl Maker {
    pub(super) fn stages(&self) -> Stages {
        self.plan.lock().unwrap_or_else(PoisonError::into_inner).0
    }

    /// The library played was built for `lanes`: how its subgroup operations run here.
    pub fn library(&self, lanes: u32) {
        let plan = (Stages::of(&self.host, lanes), Some(shuffles(&self.host)));
        *self.plan.lock().unwrap_or_else(PoisonError::into_inner) = plan;
    }

    /// Profile `subgroup_one_lane` (a workaround for Qualcomm's own driver): these shaders take the one-lane rewrite even
    /// where the device has the operations at the library's size, by default on VK_DRIVER_ID_QUALCOMM_PROPRIETARY only,
    /// the driver the failure was seen on. Fire Emblem Fortune's Weave's light grid (compute 35d12d6f98fa05e2, 30x17x16
    /// workgroups of 256: Maxwell warp OR-reductions as constant-lane shuffles, some in a branch only the reducing lane
    /// takes) lost the device at its first dispatch on the Adreno 830's stock 512.800.77 driver (vkQueueSubmit -4); as one
    /// invocation each lane ORs its share into the shared words atomically, the same union. That holds for its base module
    /// (native shuffles); its shuffle-through-memory module addresses whole subgroups, so it takes the base one
    /// ([`Self::compute_variant`]). Other drivers (Turnip) run it as built.
    ///
    /// `DM_VK_ONE_LANE` (restart): 0 = the profile's keys off; 1 = the profile's keys on any driver; `<key>[,<key>...]` =
    /// those keys too, on any driver (where the profile's keys are off, those keys only); `1,<key>[,<key>...]` = both.
    fn one_lane_forced_quiet(&self, key: u64) -> bool {
        let (h, mode) = (&self.host, self.host.cfg.one_lane_mode);
        let mine = &h.cfg.one_lane_keys[..h.cfg.one_lane_nkeys.min(16) as usize];
        let on = mode > 0 || mode == 0 && h.defaults.one_lane_profile;
        mine.contains(&key) || on && h.one_lane.contains(&key)
    }

    fn one_lane_forced(&self, key: u64) -> bool {
        let (h, mode) = (&self.host, self.host.cfg.one_lane_mode);
        let mine = &h.cfg.one_lane_keys[..h.cfg.one_lane_nkeys.min(16) as usize];
        let on = mode > 0 || mode == 0 && h.defaults.one_lane_profile;
        self.one_lane_said.call_once(|| {
            if !h.one_lane.is_empty() {
                h.log(&format!(
                    "profile subgroup_one_lane ({} shader key{}): {}{}",
                    h.one_lane.len(),
                    s(h.one_lane.len()),
                    if mode < 0 {
                        "off (DM_VK_ONE_LANE=0)"
                    } else if mode > 0 {
                        "on (DM_VK_ONE_LANE=1)"
                    } else if on {
                        "on (Qualcomm's driver; DM_VK_ONE_LANE=0: off)"
                    } else {
                        "off (this driver; DM_VK_ONE_LANE=1: on)"
                    },
                    if mine.is_empty() {
                        ""
                    } else {
                        ", plus DM_VK_ONE_LANE's keys"
                    }
                ));
            } else if !mine.is_empty() {
                h.log(&format!(
                    "subgroup_one_lane: {} shader key{} from DM_VK_ONE_LANE",
                    mine.len(),
                    s(mine.len())
                ));
            }
        });
        self.one_lane_forced_quiet(key)
    }

    /// Whether the subgroup operations of `key` are rewritten in `stage`, without triggering the one-time log.
    fn runs_one_lane_quiet(&self, key: u64, stage: u8) -> bool {
        stage < 8 && (self.stages().one[usize::from(stage)] || self.one_lane_forced_quiet(key))
    }

    /// Whether the subgroup operations of `key` are rewritten in `stage`.
    fn runs_one_lane(&self, key: u64, stage: u8) -> bool {
        stage < 8 && (self.stages().one[usize::from(stage)] || self.one_lane_forced(key))
    }

    /// `DM_VK_ONE_LANE_BASE` (restart; default 1): a one-lane compute shader takes the base module, and a module that
    /// addresses whole subgroups stays as built; 0 = neither (the shuffle module is rewritten like any other).
    pub fn one_lane_base(&self, sh: &Shader) -> bool {
        sh.entry.flags & F_SUBGROUP != 0
            && self.host.cfg.one_lane_base
            && self.runs_one_lane(sh.key, sh.entry.stage)
    }

    /// The library module a compute pipeline of `sh` is made from: the one that shuffles through workgroup memory where
    /// the device takes it and the shader does not run as one lane, else the base. Those modules index workgroup memory
    /// by SubgroupId * SubgroupSize + lane: the one-lane rewrite makes SubgroupSize 1 and the lane 0 but leaves
    /// SubgroupId, so every invocation of a subgroup would share one slot.
    pub fn compute_variant(&self, sh: &Shader) -> i32 {
        let on = {
            let mut plan = self.plan.lock().unwrap_or_else(PoisonError::into_inner);
            *plan.1.get_or_insert_with(|| shuffles(&self.host))
        };
        if sh.entry.stage != CS || !on || !sh.has(SHUFFLE_LDS) {
            return BASE;
        }
        if !self.one_lane_base(sh) {
            return SHUFFLE_LDS;
        }
        let mut told = self
            .base_told
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if told.len() < 32 && !told.contains(&sh.key) {
            told.push(sh.key);
            self.host.log(&format!(
                "shader {:016x}: the base module (one-invocation subgroups; DM_VK_ONE_LANE_BASE)",
                sh.key
            ));
        }
        BASE
    }

    /// The profile's `centroid_input` location of a pixel shader.
    pub fn centroid(&self, key: u64) -> Option<u32> {
        let mut rows = self.host.centroid.chunks_exact(2);
        rows.find(|r| r[0] == key).map(|r| r[1] as u32)
    }

    // ---------- The library's words ----------

    /// The words of `variant` with what the entry's records call for; `None`: the library has no such module.
    fn load(&self, sh: &Shader, variant: i32) -> Option<Loaded> {
        let m = Shader::module(sh.lib, sh.entry, variant)?;
        let one_lane = self.runs_one_lane_quiet(sh.key, sh.entry.stage);
        Some(
            decode_for(
                sh.lib,
                m,
                self.decoder,
                self.host.c.subgroup_ops,
                one_lane,
                sh.key,
            )
            .and_then(|w| self.adapted(sh, w)),
        )
    }

    /// The base module's words.
    pub(super) fn base(&self, sh: &Shader) -> Result<Vec<u32>, String> {
        self.load(sh, BASE)
            .unwrap_or_else(|| Err(String::new()))
            .map(|w| w.0)
    }

    /// The base module's words, ready for this device.
    fn prepared(&self, sh: &Shader) -> Result<Vec<u32>, String> {
        self.base(sh).map(|w| self.prepare(sh, w))
    }

    fn adapted(&self, sh: &Shader, mut w: Vec<u32>) -> Loaded {
        let h = &self.host;
        let images = self.images_of(sh.lib, sh.entry);
        // SAFETY: a plan's `own` is an entry of the library `sh` is in, which stays mapped while it is played.
        let entry = images.map_or(sh.entry, |p| unsafe { &*(p.own as *const Entry) });
        if images.is_none_or(|p| p.tables)
            && let Some(t) = self.tables_of(sh.lib, entry)
            && let Ok(Some((o, _))) = t.rewrite(&w)
        {
            w = o;
        }
        if let Some(p) = images {
            w = cs_img::scalar_images(&w, p.bindings(), super::images::SITES)?.unwrap_or_default();
            if w.is_empty() {
                return Err(String::new());
            }
        }
        // Bogus size checks of uniform buffers other than c0 in the multi-target global memory helpers are passed over,
        // so they reach their GMEM_MAP fallback
        if h.cfg.gmem_bypass {
            let base = if entry.stage == CS {
                0
            } else {
                u32::from(entry.stage) * STAGE_BINDINGS
            };
            let records = Shader::records(sh.lib, entry);
            // SAFETY: the entry's checked records.
            let m =
                unsafe { pn_shlib_gmem_bindings(records.as_ptr().cast(), entry.bind_count, base) };
            if m.map != u32::MAX && m.cbuf != 0 && m.sbuf != 0 {
                match step(|| gmem_bypass(&w, base, m.cbuf, m.sbuf, m.map)) {
                    Ok(Some((o, n))) => {
                        w = o;
                        if self.said.bypassed.within(16) {
                            h.log(&format!(
                                "shader {:016x}: bypassed {n} non-c0 UBO bounds check{} in GMEM_MAP multi-target helper{} (DM_VK_GMEM_BYPASS=0 off)",
                                entry.key,
                                s(n),
                                s(n)
                            ));
                        }
                    }
                    Err(why) if self.said.bypass_refused.within(8) => {
                        h.red(&format!(
                            "shader {:016x}: gmem_bypass failed: {why}",
                            entry.key
                        ));
                    }
                    _ => {}
                }
            }
        }
        let mut atomics = 0;
        if h.c.texel_atomics
            && let Ok(Some(o)) = step(|| {
                Ok(rewrite_tbuf_atomics_base(
                    &w,
                    stage_binding_base(entry.stage),
                ))
            })
        {
            w = o.words;
            atomics = o.rewritten_bindings;
        }
        // With the mesh draws drawn through compute, a pixel shader of per-primitive inputs is only ever drawn behind the
        // generated vertex shader: every module of it is made from its words with those inputs flat
        if h.c.mesh_compute && entry.stage == FS && entry.flags & F_MESH_PRIM != 0 {
            match h.flat_inputs(&w) {
                Ok(Some(o)) => w = o,
                Err(why) if self.said.flat.within(8) => h.red(&format!(
                    "pixel shader {:016x}: per-primitive inputs not made flat ({why}): its pipelines are refused",
                    entry.key
                )),
                _ => {}
            }
        }
        Ok((w, atomics))
    }

    // ---------- Ready for this device ----------

    /// Subgroups of one lane where the stage has none, a geometry shader's empty runs filled, a capture variant's capture.
    fn prepare(&self, sh: &Shader, mut w: Vec<u32>) -> Vec<u32> {
        let (h, stage) = (&self.host, sh.entry.stage);
        if stage == FS
            && let Ok(Some(o)) = step(|| Ok(precise_depth(&w)))
        {
            w = o; // depth precision for existing packs and every derived pixel module
        }
        if sh.entry.flags & F_SUBGROUP != 0 {
            w = self.single_lane(sh.key, stage, w);
            w = self.quad_shuffles(sh.key, stage, w);
            w = self.half_bcasts(sh.key, stage, stage, w);
        }
        // DM_VK_FADD_REDUCE (fadd.rs): opt-in (default off) subgroup reduction for uniform-address
        // float atomic add CAS loops in compute shaders when compute subgroups are active and
        // native float atomic add is absent. Placed outside F_SUBGROUP because original CAS loops
        // have no subgroup ops. Remains default off until PnModuleHost carries subgroup_vote,
        // subgroup_arith, and shaderBufferFloat32AtomicAdd bits.
        if stage == CS
            && h.fadd_reduce
            && (h.c.subgroup_stages & STAGE_BIT[usize::from(CS)] != 0)
            && !self.stages().one[usize::from(CS)]
            && let Ok(Some(o)) = step(|| Ok(fadd_reduce(&w)))
            && !self.one_lane_forced(sh.key)
        {
            w = o;
            if self.said.fadd.within(8) {
                h.log(&format!(
                    "compute shader {:016x}: reduced uniform-address float atomic add CAS loop(s) across subgroup (DM_VK_FADD_REDUCE=0: off)",
                    sh.key
                ));
            }
        }
        if h.ubo_rows
            && let Ok(Some((o, rows, loads))) = step(|| Ok(hoist_ubo_rows(&w)))
        {
            w = o;
            if self.said.ubo_rows.within(8) {
                h.log(&format!(
                    "shader {:016x}: hoisted {rows} UBO row load{} covering {loads} scalar load{} (DM_VK_UBO_ROWS=0: off)",
                    sh.key,
                    s(rows),
                    s(loads)
                ));
            }
        }
        let rawload_win = (h.rawload == 2 && h.gident_active() && h.gident_all_identity())
            .then(|| h.rawload_window())
            .flatten();
        if let Some(win) = rawload_win {
            if let Ok(Some((mut o, calls, dropped))) = step(|| Ok(direct_raw_loads_windowed(&w, win))) {
                let mut stripped = false;
                if stage == VS
                    && h.rawload_one
                    && let Ok(Some(o1)) =
                        step(|| strip_two_body_vertex(&o).map_err(|why| format!("{why}")))
                {
                    o = o1;
                    stripped = true;
                }
                w = o;
                if self.said.rawload.within(8) {
                    h.log(&format!(
                        "shader {:016x}: direct windowed raw global load across {calls} call(s){}{} (DM_VK_RAWLOAD=2, verified identity)",
                        sh.key,
                        if dropped { ", helper dropped" } else { "" },
                        if stripped { ", two-body VS stripped" } else { "" }
                    ));
                }
            } else if h.rawload_runs
                && let Ok(Some((o, nfn))) = step(|| Ok(direct_raw_load_runs(&w, win)))
            {
                w = o;
                if self.said.rawload.within(8) {
                    h.log(&format!(
                        "shader {:016x}: direct windowed raw load runs across {nfn} helper(s) (DM_VK_RAWLOAD_RUNS)",
                        sh.key
                    ));
                }
            } else if let Ok(Some((o, calls))) = step(|| Ok(cache_wide_raw_loads(&w))) {
                w = o;
                if self.said.rawload.within(8) {
                    h.log(&format!(
                        "shader {:016x}: cached wide raw global load helper across {calls} call(s) (DM_VK_RAWLOAD=2 fallback to 1)",
                        sh.key
                    ));
                }
            }
        } else if h.rawload >= 1
            && let Ok(Some((o, calls))) = step(|| Ok(cache_wide_raw_loads(&w)))
        {
            w = o;
            if self.said.rawload.within(8) {
                h.log(&format!(
                    "shader {:016x}: cached wide raw global load helper across {calls} call(s) (DM_VK_RAWLOAD={})",
                    sh.key, h.rawload
                ));
            }
        }
        // DM_VK_RAWLOAD_BASE (rawload_base.rs): opt-in (default off) hoisted 64-bit range check
        // for same-block constant-offset gmem_map raw-load groups. Runs after DM_VK_RAWLOAD so
        // cached mode reuses cache_wide_raw_loads' K0..K5 when present (and allocates its own when
        // DM_VK_RAWLOAD=0), while verified-identity mode uses rawload_window() with zero cache.
        if h.rawload_base {
            let res = if let Some(win) = rawload_win {
                step(|| Ok(rawload_base_windowed(&w, win)))
            } else {
                step(|| Ok(rawload_base_cached(&w)))
            };
            if let Ok(Some((o, groups, calls))) = res {
                w = o;
                if self.said.rawload_base.within(8) {
                    h.log(&format!(
                        "shader {:016x}: hoisted {groups} raw-load base range check{} covering {calls} call{} ({}, DM_VK_RAWLOAD_BASE=0: off)",
                        sh.key,
                        s(groups),
                        s(calls),
                        if rawload_win.is_some() {
                            "verified identity"
                        } else {
                            "cached"
                        }
                    ));
                }
            }
        }
        // DM_VK_GUARDED_LOG2 (guarded_log2.rs has the why): Arm's driver drew Trails in the Sky 1st Chapter's characters black
        if stage == FS
            && on(h.cfg.guarded_log2, h.defaults.guarded_log2)
            && let Ok(Some((o, n))) = step(|| Ok(guarded_log2(&w)))
        {
            w = o;
            if self.said.log2.within(8) {
                h.log(&format!(
                    "pixel shader {:016x}: {n} log2 that only a condition uses kept from a negative operand (DM_VK_GUARDED_LOG2)",
                    sh.key
                ));
            }
        }
        // DM_VK_FS_NAN_ZERO (fout_finite.rs): sanitize NaN -> 0.0 and clamp +-Inf / |v|>65024 -> +-65024 via integer bitops
        if stage == FS && h.fs_nan_zero_wanted(sh.key) {
            match step(|| fout_finite(&w)) {
                Ok(Some(o)) => {
                    w = o;
                    if self.said.nan_zero.within(8) {
                        h.log(&format!(
                            "pixel shader {:016x}: NaN colour outputs zeroed and +-Inf / >65024 clamped to +-65024 via integer bitops (DM_VK_FS_NAN_ZERO)",
                            sh.key
                        ));
                    }
                }
                Err(why) if self.said.nan_zero.within(8) => h.red(&format!(
                    "pixel shader {:016x}: colour output finite check failed: {why}",
                    sh.key
                )),
                _ => {}
            }
        }
        // DM_VK_PRECISE_POS (precise_pos.rs has the why): Arm's driver left parts of Super Mario Odyssey's ground undrawn
        if matches!(stage, VS | TCS | TES | GS)
            && on(h.cfg.precise_pos, h.defaults.precise_pos)
            && let Ok(Some((o, n))) = step(|| Ok(precise_pos(&w)))
        {
            w = o;
            if self.said.precise.within(8) {
                h.log(&format!(
                    "{} shader {:016x}: {n} floating-point operations kept from being fused (DM_VK_PRECISE_POS)",
                    STAGES[usize::from(stage)],
                    sh.key
                ));
            }
        }
        // A geometry shader that may emit nothing for a primitive emits a degenerate one instead: Qualcomm's driver stops
        // the GPU when the binning and rendering passes of Adreno's tiled rendering disagree on what such a shader
        // emitted. DM_VK_GS_FILL: 1 on Qualcomm's driver, 0 elsewhere (Turnip untested)
        if stage == GS && on(h.cfg.gs_fill, h.defaults.gs_fill) {
            match step(|| gs_fill(&w)) {
                Ok(Some(o)) => {
                    w = o;
                    if self.said.fill.within(8) {
                        h.log(&format!(
                            "geometry shader {:016x}: emits a degenerate primitive where it would emit none (DM_VK_GS_FILL)",
                            sh.key
                        ));
                    }
                }
                Err(why) if self.said.fill_refused.within(8) => h.red(&format!(
                    "geometry shader {:016x}: not made to emit a primitive when it emits none: {why}",
                    sh.key
                )),
                _ => {}
            }
        }
        w = self.layered(sh, w);
        h.capture(sh.key, &w).unwrap_or(w)
    }

    /// The subgroup operations of a stage that runs as one lane rewritten as subgroups of one invocation (Qualcomm's
    /// Adreno 840 driver has them in fragment, compute, task and mesh shaders, not in the vertex pipeline's). A module
    /// that cannot be rewritten is used as it is, with a red line.
    fn single_lane(&self, key: u64, stage: u8, w: Vec<u32>) -> Vec<u32> {
        let (h, said) = (&self.host, &self.said);
        if !self.runs_one_lane(key, stage) {
            return w;
        }
        let forced = self.one_lane_forced(key);
        if forced {
            h.log(&format!(
                "shader {key:016x}: subgroup operations as one-invocation subgroups (profile subgroup_one_lane / DM_VK_ONE_LANE)"
            ));
        }
        // The shuffle-through-memory modules' rows need SubgroupId and NumSubgroups, which one-invocation subgroups leave
        // as the device has them
        if h.cfg.one_lane_base && step(|| Ok(Some(subgroup_rows(&w)))) == Ok(Some(true)) {
            if said.rows.within(8) {
                h.red(&format!(
                    "shader {key:016x}: subgroup operations not rewritten as one-invocation subgroups: it addresses whole subgroups (SubgroupId / NumSubgroups); used as built"
                ));
            }
            return w;
        }
        // A task or mesh workgroup uses its subgroup operations across the workgroup (output counts, compaction): one-lane
        // subgroups give it wrong results. The Adreno 840's driver has them in both stages at its fixed 64
        // (subgroupSupportedStages 0xf0), so this is a device the library was not made for
        if stage >= TS && said.workgroup.within(8) {
            h.red(&format!(
                "{} shader {key:016x}: its subgroup operations run as one lane (the device's subgroups in this stage do not fit the library): its output is likely wrong",
                if stage == TS { "task" } else { "mesh" }
            ));
        }
        // DM_VK_QUAD_DERIV (quad_deriv.rs has the why): with no fragment subgroups (the Adreno 650) or none of the library's
        // size (Mali's 16), a pixel shader's shuffles and lane reads inside the quad first
        let bit = STAGE_BIT[usize::from(stage)];
        let quad = stage == FS && !forced && h.cfg.quad_deriv;
        let r = std::panic::catch_unwind(|| one_lane(&w, quad)).unwrap_or_else(|_| OneLane {
            words: None,
            sites: 0,
            refused: "rt-pso panicked".into(),
        });
        if !r.refused.is_empty() && said.refused_lanes.within(8) {
            h.red(&format!(
                "shader {key:016x}: subgroup operations in a stage without them not rewritten: {}",
                r.refused
            ));
        }
        let Some(o) = r.words.and_then(some) else {
            return w;
        };
        if r.sites > 0 && said.quad_lanes.within(8) {
            h.log(&format!(
                "pixel shader {key:016x}: {} warp shuffles and lane reads inside the quad through fine derivatives (DM_VK_QUAD_DERIV)",
                r.sites
            ));
        }
        if said.lanes.within(8) {
            h.log(&format!(
                "shader {key:016x}: subgroup operations rewritten as one-invocation subgroups ({})",
                if forced {
                    "profile subgroup_one_lane / DM_VK_ONE_LANE"
                } else if stage == GS && !h.defaults.subgroup_gs {
                    "Turnip's geometry stage (DM_VK_SUBGROUP_GS)"
                } else if h.c.subgroup_stages & bit != 0 {
                    "the device's subgroup size in this stage is not the library's and cannot be pinned"
                } else {
                    "the device has none in this stage"
                }
            ));
        }
        o
    }

    /// A pixel shader's warp shuffles inside a quad as quad operations, which keep their helper lanes (quad_shfl.rs has
    /// the why: Luigi's Mansion 3's flashlight drew coloured lines along triangle edges on Turnip, #283).
    /// `DM_VK_QUAD_SHFL` (restart): 1 on VK_DRIVER_ID_MESA_TURNIP, 0 on other drivers (Qualcomm's untested). Only where
    /// the fragment stage runs the library's subgroup operations and the device has quad operations.
    fn quad_shuffles(&self, key: u64, stage: u8, w: Vec<u32>) -> Vec<u32> {
        let h = &self.host;
        if stage != FS
            || (h.c.subgroup_ops & 0x80) == 0
            || self.runs_one_lane(key, stage)
            || !on(h.cfg.quad_shfl, h.defaults.quad_shfl)
        {
            return w;
        }
        match step(|| quad_shfl(&w)) {
            Ok(Some((o, n))) => {
                if self.said.quads.within(8) {
                    h.log(&format!(
                        "pixel shader {key:016x}: {n} warp shuffle{} inside a quad made quad operations (DM_VK_QUAD_SHFL)",
                        s(n)
                    ));
                }
                return o;
            }
            Err(why) if self.said.quads_refused.within(8) => h.red(&format!(
                "pixel shader {key:016x}: warp shuffles inside a quad not made quad operations: {why}"
            )),
            _ => {}
        }
        w
    }

    /// Rewrites scalar 32-lane half-subgroup shuffles to pairs of broadcasts at subgroup size 64.
    /// `DM_VK_HALF_BCAST` (restart): `-1` = HAL default (`1` on Turnip, `0` elsewhere), `0` = off,
    /// `1` = task/mesh shaders, `2` = all stages.
    fn half_bcasts(&self, key: u64, src_stage: u8, run_stage: u8, w: Vec<u32>) -> Vec<u32> {
        let h = &self.host;
        let mode = if h.cfg.half_bcast >= 0 {
            h.cfg.half_bcast
        } else {
            i32::from(h.defaults.half_bcast)
        };
        let stage_ok = mode == 2 || (mode == 1 && matches!(src_stage, TS | MS));
        let st = self.stages();
        let pin = st.pin[usize::from(run_stage)];
        let runs_64 = pin == 64 || (pin == 0 && h.c.subgroup_min == 64 && h.c.subgroup_max == 64);
        if !stage_ok
            || (h.c.subgroup_ops & 0x08) == 0
            || st.lib_lanes != 64
            || !runs_64
            || self.runs_one_lane(key, run_stage)
        {
            return w;
        }
        match step(|| half_bcast(&w)) {
            Ok(Some((o, n))) => {
                if self.said.half_bcasts.within(8) {
                    h.log(&format!(
                        "{} shader {key:016x}: {n} half-subgroup shuffle{} made pairs of broadcasts (DM_VK_HALF_BCAST)",
                        STAGES[usize::from(src_stage)],
                        s(n)
                    ));
                }
                return o;
            }
            Err(why) if self.said.half_bcasts_refused.within(8) => h.red(&format!(
                "{} shader {key:016x}: half-subgroup shuffles not made broadcasts: {why}",
                STAGES[usize::from(src_stage)]
            )),
            _ => {}
        }
        w
    }

    /// Sinks lookup-helper calls within basic blocks of compute-form task/mesh modules (`DM_VK_MEMU_SINK`).
    fn sink_memu(&self, key: u64, stage: u8, w: Vec<u32>) -> Vec<u32> {
        let h = &self.host;
        if !h.cfg.memu_sink || !matches!(stage, TS | MS) {
            return w;
        }
        match step(|| memu_sink(&w).map(|(o, st)| Some((o, st)))) {
            Ok(Some((Some(o), st))) => {
                if self.said.memu_sinks.within(8) {
                    h.log(&format!(
                        "{} shader {key:016x}: sunk {} of {} lookup-helper call{} ({} helper{}) (DM_VK_MEMU_SINK)",
                        STAGES[usize::from(stage)],
                        st.moved,
                        st.units,
                        s(st.units),
                        st.helpers,
                        s(st.helpers)
                    ));
                }
                return o;
            }
            Ok(Some((None, st))) => {
                if let Some(why) = st.refused
                    && self.said.memu_sinks_refused.within(8)
                {
                    h.log(&format!(
                        "{} shader {key:016x}: lookup-helper sinking skipped: {why}",
                        STAGES[usize::from(stage)]
                    ));
                }
            }
            Err(why) if self.said.memu_sinks_refused.within(8) => h.red(&format!(
                "{} shader {key:016x}: lookup-helper sinking failed: {why}",
                STAGES[usize::from(stage)]
            )),
            _ => {}
        }
        w
    }

    // ---------- The recipes ----------

    /// A geometry shader's memory writes, and with `make` its module with each made by one run per primitive: the Adreno
    /// 840 runs a geometry shader several times for each primitive, each run writing memory.
    fn claimed(&self, sh: &Shader, make: bool) -> (i32, Result<Option<Vec<u32>>, String>) {
        let made = self
            .prepared(sh)
            .and_then(|w| step(|| gs_claim::gs_claim_inner(&w, CLAIM_BINDING, make).map(Some)));
        match made {
            Ok(Some((o, n))) => (n as i32, Ok(o)),
            Ok(None) => (-1, Err(String::new())),
            Err(why) => (-1, Err(why)),
        }
    }

    /// The words of `sh` by `recipe`; `raw`: the library's words of its base module, when they are at hand (the shader is
    /// being made: `atomics` is what it will have). `linked`: the vertex and pixel shader of a linked geometry module.
    pub fn words(
        &self,
        sh: &Shader,
        recipe: &PnModuleRecipe,
        linked: Option<(&Shader, &Shader)>,
        raw: Option<Vec<u32>>,
    ) -> Made {
        let r = recipe;
        let mut out = Made::new(Ok(None));
        let new = raw.is_some();
        // the module of a variant whose texel atomics were moved as the base module's: the layout has them so
        let variant =
            |raw: Option<Vec<u32>>, v: i32, out: &mut Made| -> Option<Result<Vec<u32>, String>> {
                let loaded = match raw {
                    Some(w) => self.adapted(sh, w),
                    None => self.load(sh, v)?,
                };
                out.atomics = loaded.as_ref().map_or(0, |w| w.1);
                Some(loaded.map(|w| w.0))
            };
        out.words = match r.kind {
            PN_MODULE_LIBRARY => {
                let stored = if r.variant == CENTROID_INPUT {
                    UINT_MIXED
                } else {
                    r.variant
                };
                let loaded = variant(raw, stored, &mut out);
                match loaded {
                    None => Ok(None),
                    _ if !new && out.atomics != sh.atomics => Ok(None),
                    Some(Err(why)) => Err(why),
                    Some(Ok(w)) => self.stored(sh, r.variant, w, new, &mut out).map(Some),
                }
            }
            PN_MODULE_DUAL_SOURCE => self.dual_source(sh).map(Some),
            // A task or mesh shader's base module with its specialization constants made plain constants, the GL depth one
            // set, when it reads a subgroup lane built-in: Qualcomm's driver reads the lane as 0 in a compute or mesh
            // module with any specialization constant, and the translated mesh code takes its vertex and primitive slots
            // from the lane. None: the module needs none, its pipelines take the base module and VkSpecializationInfo.
            // Right lanes once made the plane stores of the translator's mesh code (a chain of per-component stores into
            // the output arrays at a lane-derived vertex) run Qualcomm's compiler out of memory; the translator now stores
            // them into a workgroup copy written to the outputs once (peanuts-docs/reference/shaders.md, "Mesh plane
            // stores into outputs exhaust Qualcomm's compiler"), which needs a library of that chain
            PN_MODULE_FOLDED => self
                .prepared(sh)
                .and_then(|w| step(|| Ok(spec_freeze(&w, SPEC_GL_DEPTH, r.gl as u32)))),
            PN_MODULE_INPUTS => self
                .prepared(sh)
                .and_then(|w| step(|| vin_retype(&w, r.u as u32, r.s as u32).map(Some))),
            PN_MODULE_OUTPUTS => self
                .prepared(sh)
                .and_then(|w| step(|| fout_retype(&w, r.u as u32, r.s as u32))),
            PN_MODULE_CLAIMED => {
                let (writes, words) = self.claimed(sh, r.claim);
                out.writes = writes;
                words
            }
            PN_MODULE_LINKED => self.link(sh, r.claim, linked, &mut out),
            PN_MODULE_IMAGES => {
                let loaded = variant(None, self.compute_variant(sh), &mut out);
                match loaded {
                    Some(Ok(_)) if out.atomics != sh.atomics => Ok(None),
                    Some(Ok(w)) => self.images_retyped(sh, r, w),
                    Some(Err(why)) => Err(why),
                    None => Err(String::new()),
                }
            }
            PN_MODULE_TEXTURES => {
                let loaded = variant(None, r.variant, &mut out);
                let w = match loaded {
                    Some(Ok(_)) if out.atomics != sh.atomics => return out,
                    Some(Ok(w)) => Ok(self.prepare(sh, w)),
                    Some(Err(why)) => Err(why),
                    None if r.variant == DUAL => self.dual_source(sh),
                    None => Err(format!("no module of variant {}", r.variant)),
                };
                w.and_then(|w| self.textures_retyped(sh, r, w))
            }
            PN_MODULE_REMAPPED => self.base(sh).and_then(|mut w| {
                if sh.entry.flags & F_SUBGROUP != 0 {
                    w = self.single_lane(sh.key, sh.entry.stage, w);
                }
                let o = step(|| input_remap(&w, r.map))?;
                Ok(o.map(|(o, moved, constant)| {
                    (out.moved, out.constant) = (moved, constant);
                    o
                }))
            }),
            PN_MODULE_LAYER => self.layer_shader(sh, r.u as u32),
            // A task or mesh shader's base words for its compute form: the rewrite of the device's compute stage, not the
            // mesh stage's
            PN_MODULE_COMPUTE_FORM => match variant(None, BASE, &mut out) {
                Some(w) => w.map(|mut w| {
                    w = self.sink_memu(sh.key, sh.entry.stage, w);
                    if sh.entry.flags & F_SUBGROUP != 0 {
                        w = self.single_lane(sh.key, CS, w);
                        w = self.half_bcasts(sh.key, sh.entry.stage, CS, w);
                    }
                    Some(w)
                }),
                None => Err("no base module".into()),
            },
            k => Err(format!("no module recipe {}", hex(k.into()))),
        };
        if r.careful {
            let id = if sh.entry.stage == FS {
                SPEC_ALPHA_FUNC
            } else {
                SPEC_GL_DEPTH
            };
            let words = std::mem::replace(&mut out.words, Ok(None));
            out.words = words.and_then(|w| w.map(|w| plain(w, id, r.constant)).transpose());
        }
        out
    }

    /// The user locations of a shader before the pixel shader and of that one which do not meet ([`unmet`]).
    pub fn unmet(&self, before: &Shader, pixel: &Shader) -> Result<[u32; 3], String> {
        gs_link::unmet(&self.base(before)?, &self.base(pixel)?)
    }

    /// What else is known of the two for the log ([`interface::facts`]).
    pub fn facts(&self, before: &Shader, pixel: &Shader) -> Option<String> {
        interface::facts(&self.base(before).ok()?, &self.base(pixel).ok()?)
    }

    /// The module of `before` by `recipe` without the outputs that the pixel shader never reads, and their locations.
    pub fn trimmed(
        &self,
        before: &Shader,
        recipe: &PnModuleRecipe,
        pixel: &Shader,
    ) -> Result<(Vec<u32>, u32), String> {
        let unread = gs_link::unread(&self.base(before)?, &self.base(pixel)?)?;
        if unread == 0 {
            return Err("none is unread".into());
        }
        let made = self.words(before, recipe, None, None).words?;
        let w = made.ok_or("its module cannot be made again")?;
        interface::without(&w, unread).map(|w| (w, unread))
    }

    /// A vertex shader that only feeds the pixel shader ([`interface::feeding`]).
    pub fn feeding(&self, pixel: &Shader) -> Result<Vec<u32>, String> {
        interface::feeding(&self.base(pixel)?).ok_or_else(|| "its inputs are not understood".into())
    }

    /// A library module, or the uint-mixed one with the profile's centroid input.
    fn stored(
        &self,
        sh: &Shader,
        variant: i32,
        mut w: Vec<u32>,
        new: bool,
        out: &mut Made,
    ) -> Result<Vec<u32>, String> {
        if variant == CENTROID_INPUT {
            w = self
                .centroid(sh.key)
                .and_then(|loc| centroid_input(&w, loc))
                .ok_or(
                    "the centroid_input variant could not be made (no input at that location)",
                )?;
        }
        if sh.entry.stage == FS && variant == BASE {
            // SAFETY: readable words.
            unsafe { pn_pso_facts_note(sh.key, w.as_ptr(), w.len()) };
            if new && self.host.cfg.fout_comps {
                out.outputs = step(|| Ok(fout_comps(&w)))
                    .ok()
                    .flatten()
                    .or(Some([0xf; 8]));
            }
        }
        Ok(self.prepare(sh, w))
    }

    /// The base module with its output at Location 1 made Location 0, Index 1.
    fn dual_source(&self, sh: &Shader) -> Result<Vec<u32>, String> {
        let w = self.prepared(sh)?;
        step(|| dual_src(&w).map(Some)).map(Option::unwrap_or_default)
    }

    /// A geometry shader's module for one vertex and pixel pair: outputs added for the pixel inputs it does not write (the
    /// passthrough copies a geometry shader translated alone lacks; Qualcomm's driver refuses such a pipeline with -13).
    fn link(
        &self,
        sh: &Shader,
        claim: bool,
        linked: Option<(&Shader, &Shader)>,
        out: &mut Made,
    ) -> Result<Option<Vec<u32>>, String> {
        let Some((vs, fs)) = linked else {
            return Err("no vertex and pixel shader".into());
        };
        let g = if claim {
            let (_, words) = self.claimed(sh, true);
            words?.ok_or_else(String::new)?
        } else {
            self.prepared(sh)?
        };
        let (v, f) = (self.base(vs)?, self.base(fs)?);
        Ok(step(|| gs_link(&g, &v, &f))?.map(|(o, copied, nulled)| {
            (out.moved, out.constant) = (copied, nulled);
            o
        }))
    }

    /// A compute module with integer storage images bound to float textures made float images first (`f`; raw RGBA16F
    /// `h4`, raw RG16F `h2`), then its float images at `u` / `s` retyped as uint / int.
    fn images_retyped(
        &self,
        sh: &Shader,
        r: &PnModuleRecipe,
        w: Vec<u32>,
    ) -> Result<Option<Vec<u32>>, String> {
        let mut w = self.prepare(sh, w);
        if r.f != 0 {
            match step(|| img_floatize(&w, 0, r.f, r.h4, r.h2))? {
                Some(o) => w = o,
                None => return Err(String::new()),
            }
        }
        if r.u | r.s == 0 {
            return Ok(some(w));
        }
        bindings_retyped(w, 0, r.u, r.s)
    }

    /// A graphics stage's module, made as the pipeline would have it (the variant, the vertex input or pixel output
    /// retype, the folded constants), with its float textures and images at `u` / `s` of its binding range retyped as
    /// uint / int: for integer texture views bound there (an R16G16_UINT, R32_UINT or RGBA8_UINT view: the hardware hands
    /// the shader their integer bits, and a float view of the same size converts them).
    fn textures_retyped(
        &self,
        sh: &Shader,
        r: &PnModuleRecipe,
        mut w: Vec<u32>,
    ) -> Result<Option<Vec<u32>>, String> {
        if r.vin_u | r.vin_s != 0 {
            w = step(|| vin_retype(&w, r.vin_u, r.vin_s).map(Some))?.ok_or_else(String::new)?;
        }
        if r.fout_u | r.fout_s != 0 {
            w = step(|| fout_retype(&w, r.fout_u, r.fout_s))?.ok_or_else(String::new)?;
        }
        if r.gl >= 0
            && let Ok(Some(o)) = step(|| Ok(spec_freeze(&w, SPEC_GL_DEPTH, r.gl as u32)))
        {
            w = o;
        }
        let base = range(sh.entry.stage) * STAGE_BINDINGS;
        bindings_retyped(w, base, r.u, r.s)
    }
}

/// The module without its names, and with its specialization constants set: `id` to `value`, unless that is 0.
pub(super) fn plain(mut w: Vec<u32>, id: u32, value: u32) -> Result<Vec<u32>, String> {
    let values = [(id, value)];
    let set = usize::from(value != 0);
    match spec_fold(&w, &values[..set], true) {
        Some(o) => w = o,
        None if value != 0 => return Err("its constants cannot be set".into()),
        None => {}
    }
    // OpSource, OpSourceExtension, OpName, OpMemberName, OpLine, OpNoLine, OpModuleProcessed
    let named = |op| matches!(op, 2..=6 | 8 | 317 | 330);
    let mut o = w.get(..5).ok_or("not SPIR-V")?.to_vec();
    let mut rest = &w[5..];
    while let Some(head) = rest.first() {
        let (op, len) = (head & 0xffff, (head >> 16) as usize);
        let (this, next) = rest.split_at_checked(len.max(1)).ok_or("not SPIR-V")?;
        if !named(op) {
            o.extend_from_slice(this);
        }
        rest = next;
    }
    Ok(o)
}

/// A switch with the driver's default behind it.
fn on(switch: i32, default: bool) -> bool {
    if switch >= 0 { switch != 0 } else { default }
}

pub use kinds::*;
/// [`PnModuleRecipe::kind`]
mod kinds {
    /// The library's module `variant`, or `VKA_MOD_CENTROID_INPUT`.
    pub const PN_MODULE_LIBRARY: u32 = 0;
    /// The dual-source module made from the base one, for a library without it.
    pub const PN_MODULE_DUAL_SOURCE: u32 = 1;
    /// Specialization constants folded, the GL depth one as `gl`.
    pub const PN_MODULE_FOLDED: u32 = 2;
    /// Float vertex inputs at `u` / `s` as uint / int.
    pub const PN_MODULE_INPUTS: u32 = 3;
    /// Float colour outputs at `u` / `s` as uint / int.
    pub const PN_MODULE_OUTPUTS: u32 = 4;
    /// A geometry shader's memory writes made by one run per primitive; without `claim` they are only counted.
    pub const PN_MODULE_CLAIMED: u32 = 5;
    /// A geometry shader's outputs added for a pixel shader's inputs, over the claimed module with `claim`.
    pub const PN_MODULE_LINKED: u32 = 6;
    /// Compute images retyped: `u`, `s` (both: single-sampled), `f`, `h4`, `h2`.
    pub const PN_MODULE_IMAGES: u32 = 7;
    /// Textures retyped (`u`, `s`; both: single-sampled) over `variant`, the vertex inputs, the pixel outputs and `gl`.
    pub const PN_MODULE_TEXTURES: u32 = 8;
    /// Pixel inputs moved or made constant by `map`.
    pub const PN_MODULE_REMAPPED: u32 = 9;
    /// The words a task or mesh shader's compute form is made from.
    pub const PN_MODULE_COMPUTE_FORM: u32 = 10;
    /// The geometry shader behind a vertex shader that selects a layer, for primitives of `u` corners; none: it needs none.
    pub const PN_MODULE_LAYER: u32 = 11;
}
