// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The render graph's plan next to the replay (`DM_VK_RG_SHADOW`, live, default 0; `DM_VK_RG_RULES`, the rules it applies).
//!
//! At a submission's first run the render graph (`rt-rendergraph`) lowers its records for B3 and L7; L2 and the comparison
//! need the pass plan. The replay reports each pass end's record and cause (vka_draw.c `vka_rp_end_why`), and at the final
//! commit the two are compared per cause. Only the rules change what the replay records.
//!
//! The render graph reads the replay through five callbacks, all lookups that make and load nothing: a command segment's
//! bytes, a render-target record's attachments (a view format with no Vulkan format is logged once, as the pass would), a
//! program's serial, a program bind's facts, and whether a vertex shader captures. With both switches off the replay makes no
//! call into the render graph: `vka_rg_rec` (vka.h) is one pointer test per record. Only the replay thread calls in here (the
//! render graph refuses others).
use super::replay::vka_rt_live;
use super::tf::vka_tf_noted;
use super::vk::*;
use super::{lock, red, say};
use crate::diag::work::{PN_VKB_WORK_PLAN, pn_vkb_work_begins, pn_vkb_work_ends};
use crate::exec::clears::PnVkbClear;
use crate::exec::cmdhandle::pn_vkb_cmd_bad;
use crate::exec::instance::VKA_BAD_MISSING;
use crate::exec::queries::pn_vkb_proof_free;
use crate::pipeline::shaders::{PnVkbProgramShaders, PnVkbReplayShader};
use crate::texture::formats::pn_vkb_tex_format;
use rt_gpu_hal::{PN_QUIRK_NO_MIDPASS_SPLIT, PnBackendDefaults};
use rt_ir::PSetRt;
use rt_ir::objects::{PnNvnProgram, PnNvnTexture, PnNvnTextureView};
use rt_pso::facts::{PN_PSO_UNBOUNDED_IMAGE, PnPsoFsFacts, pn_pso_facts_get, pn_pso_facts_stamp};
use rt_pso::module::library::Bind;
use rt_rendergraph::replay_graph::{PnRgReplayGraph, pn_rg_replay_graph};
use rt_rendergraph::shadow::*;
use rt_rendergraph::*;
use rt_texture::format::PnFormatPlan;
use rt_texture::views::pn_tex_channel_mask;

use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::{offset_of, zeroed};
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::{
    AtomicBool, AtomicPtr, AtomicU32,
    Ordering::{Acquire, Relaxed, Release},
};

unsafe extern "C" {
    // vka_exec.c, replay_shaders.rs
    fn vka_rg_switches(out: *mut PnRgShadowSwitches) -> c_int;
    safe fn vka_rp_cb() -> Handle;
    fn vka_prog_shaders_peek(p: *const PnNvnProgram, out: *mut PnVkbProgramShaders) -> c_int;
    // vka_tex.c
    fn vka_tex_rt_extent(
        t: *const PnNvnTexture,
        view: *const PnNvnTextureView,
        has_view: c_int,
        w: *mut u32,
        h: *mut u32,
        layers: *mut u32,
    ) -> c_int;
    fn vka_barrier_stages_at(
        cmd: Handle,
        from: u32,
        written: u32,
        to: u32,
        read: u32,
        file: *const c_char,
        line: c_int,
    );
    // vka_hal.c
    fn vka_hal_defaults() -> *const PnBackendDefaults;
    safe fn vka_hal_quirks() -> u32;
    // rt-nvn, hle_svc.c
    fn pn_nvn_twin_len(twins: *const c_void, at: u64) -> usize;
    safe fn dm_guest_unmapped(at: usize, size: usize) -> u64;
}

/// `NVN_TEXTURE_TARGET_3D`
const TARGET_3D: i32 = 2;

/// The record count of the submission being replayed (its `qs_sub.rg_seq`) while it is compared, else null. vka.h and
/// vka_exec.c count in it.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)] // C's name
static vka_rg_n: AtomicPtr<u32> = AtomicPtr::new(null_mut());
/// The index of the record being replayed, the count after the submission's last at its final commit.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
static vka_rg_at: AtomicU32 = AtomicU32::new(0);

struct State {
    rep: PnRgReplayGraph,
    /// The submission being replayed, while `vka_rg_n` is set.
    sub: u64,
    /// Compared submissions, for the summary line.
    done: u64,
}

// SAFETY: the graph refuses the calls of any thread but its own.
unsafe impl Send for State {}

/// Not held during a call into the render graph's plan or the replay.
static STATE: Mutex<State> = Mutex::new(State {
    // SAFETY: a null pointer, integers and booleans; as pn_rg_replay_graph asks for its first call.
    rep: unsafe { zeroed() },
    sub: 0,
    done: 0,
});

/// The record being replayed, of a submission that has a graph.
struct Now {
    graph: *mut PnRenderGraph,
    rules: u32,
    compares: bool,
    sub: u64,
    at: u32,
}

fn now() -> Option<Now> {
    if vka_rg_n.load(Relaxed).is_null() {
        return None;
    }
    let s = lock(&STATE);
    Some(Now {
        graph: s.rep.graph,
        rules: s.rep.rules,
        compares: s.rep.compares,
        sub: s.sub,
        at: vka_rg_at.load(Relaxed),
    })
}

/// `DM_VK_RG_SHADOW`
fn compares() -> bool {
    // SAFETY: null or the process's controls.
    unsafe { vka_rt_live().as_ref() }.is_some_and(|l| l.rg_shadow.load(Relaxed))
}

/// `DM_VK_RG_RULES`: the rules applied, of those with an apply side in the plan.
fn rules() -> u32 {
    // SAFETY: as above.
    let set = unsafe { vka_rt_live().as_ref() }.map_or(-1, |l| l.rg_rules.load(Relaxed));
    pn_rg_rules(set) & PN_RG_RULES_APPLIED
}

// ---------- The callbacks, inside pn_rg_shadow_submit only ----------

struct Context {
    /// The submission's copies of its segments (rt-nvn record_twin.rs), or null.
    twins: *const c_void,
    rules: u32,
}

/// True once at least one submission has passed through `pn_rg_replay_graph`, so `rep.ran` is set.
static RG_SAW_SUB: AtomicBool = AtomicBool::new(false);
/// True while the replay graph is active (so a live switch off still enters `pn_rg_replay_graph` once).
static RG_GRAPH_ACTIVE: AtomicBool = AtomicBool::new(false);

fn rg_begin_fast_skip(rules: u32, compares: bool, saw_sub: bool, active: bool) -> bool {
    rules == 0 && !compares && saw_sub && !active
}

/// Returns `(segment_ptr, len)`, checking `is_bad` unconditionally while preserving `twin_len`
/// to match the original C contract checked by `test_rg_facts_old_c`.
fn segment_with(
    at: u64,
    twin_len: usize,
    is_bad: impl FnOnce(*const u8) -> bool,
) -> (*const u8, usize) {
    let p = at as *const u8;
    if is_bad(p) {
        return (std::ptr::null(), twin_len);
    }
    (p, twin_len)
}

/// A command segment, null for a record the replay would not read (the render graph then plans nothing for the submission).
/// `len` is that of a copy; at 0 the render graph walks the segment itself, with the replay's bounds.
unsafe extern "C" fn segment(ctx: *mut c_void, at: u64, len: *mut usize) -> *const u8 {
    // SAFETY: vka_rg_begin's context, and the render graph's room for the length.
    let twin_len = unsafe { pn_nvn_twin_len((*ctx.cast::<Context>()).twins, at) };
    let (p, out_len) = segment_with(at, twin_len, |ptr| {
        pn_vkb_cmd_bad(ptr.cast(), dm_guest_unmapped) != 0
    });
    // SAFETY: the render graph's room for the length.
    unsafe { *len = out_len };
    p
}

/// The extent and layers of a render target that has no image yet, as the first pass will make it (no sparse base level,
/// scaling or 1D rows). None: the image leaves the view's level out.
fn shape(t: &PnNvnTexture, view: Option<&PnNvnTextureView>) -> Option<[u32; 3]> {
    let set = |what| view.filter(|v| v.set & what != 0);
    let level = set(PnNvnTextureView::LEVELS).map_or(0, |v| v.base_level.into());
    if level >= t.d.levels.max(1) {
        return None;
    }
    let at_level = |n: u32| n.checked_shr(level).unwrap_or(0).max(1);
    let all = match t.d.target {
        TARGET_3D => at_level(t.d.depth),
        _ => t.L.layers.max(1),
    };
    let layers = set(PnNvnTextureView::LAYERS);
    let first = layers.map_or(0, |v| v.min_layer.into());
    let rest = all.saturating_sub(first);
    let n = match layers.map_or(0, |v| v.layers.into()) {
        0 => rest,
        n => rest.min(n),
    };
    Some([at_level(t.d.width), at_level(t.d.height), n])
}

/// One attachment as the pass's begin attaches it (vka_draw.c), and its format's kind: a colour target through its view's
/// format when that is a colour format, the depth target in its texture's own when that is a depth or stencil format. None:
/// it is left out.
///
/// # Safety
/// `t` is null or a texture.
unsafe fn attachment(
    t: *const PnNvnTexture,
    view: Option<&PnNvnTextureView>,
    depth: bool,
) -> Option<(PnRgAttachment, u8)> {
    // SAFETY: the caller's.
    let tex = unsafe { t.as_ref() }?;
    let viewed = view.filter(|v| !depth && v.set & PnNvnTextureView::FORMAT != 0);
    let format = viewed.map_or(tex.d.format, |v| v.format.into());
    // SAFETY: integers; written before they are read.
    let mut f: PnFormatPlan = unsafe { zeroed() };
    // SAFETY: there is room for the answer.
    if unsafe { pn_vkb_tex_format(format, &mut f) } == 0 || (f.kind >= 3) != depth {
        return None;
    }
    let [mut w, mut h, mut layers] = [0; 3];
    let v = view.map_or(std::ptr::null(), std::ptr::from_ref);
    // SAFETY: a texture, its view, which is not read without `has_view`, and room for the answers.
    match unsafe { vka_tex_rt_extent(t, v, view.is_some().into(), &mut w, &mut h, &mut layers) } {
        ..0 => return None,
        0 => [w, h, layers] = shape(tex, view)?,
        _ => {}
    }
    if layers == 0 {
        return None;
    }
    let a = PnRgAttachment {
        serial: tex.serial,
        width: w,
        height: h,
        layers,
        channels: pn_tex_channel_mask(f.view),
        present: true,
        ..Default::default()
    };
    Some((a, f.kind))
}

/// The pass's extent, the smallest attachment's, is left to the render graph.
unsafe extern "C" fn targets(_: *mut c_void, rec: *const c_void, out: *mut PnRgTargets) {
    // SAFETY: an OP_SET_RT record's payload, its textures the record's own copies, and the render graph's room.
    let (rt, out) = unsafe { (&*rec.cast::<PSetRt>(), &mut *out) };
    // SAFETY: a view is these 16 bytes.
    let view = |has: u8, v: &[u16; 8]| {
        (has != 0).then(|| unsafe { std::mem::transmute::<[u16; 8], PnNvnTextureView>(*v) })
    };
    let n = rt.n.clamp(0, 8) as usize;
    out.n_colors = n as u8;
    for i in 0..n {
        let v = view(rt.has_cview[i], &rt.cview[i]);
        // SAFETY: as above.
        if let Some((a, _)) = unsafe { attachment(rt.color[i] as *const _, v.as_ref(), false) } {
            out.colors[i] = a;
        }
    }
    let v = view(rt.has_dview, &rt.dview);
    // SAFETY: as above.
    if let Some((a, kind)) = unsafe { attachment(rt.depth as *const _, v.as_ref(), true) } {
        out.depth = a;
        out.depth_aspect = matches!(kind, 3 | 5);
        out.stencil_aspect = matches!(kind, 4 | 5);
    }
}

/// Whether a library vertex shader captures when feedback is on, as far as it is known now.
unsafe extern "C" fn captures(_: *mut c_void, vertex: u64) -> bool {
    vka_tf_noted(vertex as *const PnVkbReplayShader) != 0
}

/// A program's serial (0: it has none), and the count its facts hold for: `bind` is asked again when that moved.
unsafe extern "C" fn program(_: *mut c_void, prog: u64, stamp: *mut u64) -> u64 {
    // SAFETY: the render graph's room, and null or the program a record names.
    unsafe {
        *stamp = pn_pso_facts_stamp();
        (prog as *const PnNvnProgram)
            .as_ref()
            .map_or(0, |p| p.serial)
    }
}

/// A BindProgram for NVN `stages`: those it binds, as vka_draw.c `vka_state_op` does, and the program's facts when its shaders
/// were resolved before.
unsafe extern "C" fn bind(
    ctx: *mut c_void,
    prog: u64,
    stages: u32,
    out: *mut PnRgProgramFacts,
) -> u32 {
    // SAFETY: vka_rg_begin's context, null or the program a record names, and the render graph's room.
    let (rules, p, out) = unsafe {
        let ctx = &*ctx.cast::<Context>();
        (ctx.rules, (prog as *const PnNvnProgram).as_ref(), &mut *out)
    };
    let Some(p) = p else {
        return stages & !PN_RG_BINDPROG_COMPUTE;
    };
    let mut ps = PnVkbProgramShaders {
        shaders: [null_mut(); 8],
        bad: 0,
    };
    // SAFETY: a program, and room for the answer.
    let known = unsafe { vka_prog_shaders_peek(p, &mut ps) } != 0 && ps.bad & VKA_BAD_MISSING == 0;
    // SAFETY: null or a shader, which lives as long as the process.
    let sh = ps.shaders.map(|s| unsafe { s.as_ref() });
    let has = |stage: usize| known && (sh[stage].is_some() || ps.bad >> stage & 1 != 0);
    let mut bound = stages & !PN_RG_BINDPROG_COMPUTE;
    if stages & 1 != 0 {
        bound = pn_rg_bindprog_mask(stages, true, known, has(0), has(6) || has(7));
    }
    *out = PnRgProgramFacts {
        key: p.serial,
        bound: true,
        known,
        ..Default::default()
    };
    if !known {
        return bound;
    }
    // The pixel shader's facts (rt-pso, scanned when its base module was made) and its colour output locations.
    let mut ff = PnPsoFsFacts::default();
    if let Some(fs) = sh[1].map(|s| &s.drawn)
        // SAFETY: there is room for the answer.
        && unsafe { pn_pso_facts_get(fs.key(), &mut ff) }
    {
        // SAFETY: the shader's eight component counts.
        unsafe {
            pn_rg_fs_facts(
                out,
                ff.discard,
                ff.sample_mask,
                ff.depth_write,
                ff.unbounded_reads,
                fs.entry().fout_mask,
                fs.shader.fcomp.as_ptr(),
            );
        }
    }
    out.pre_frag_quiet = true; // B3: no shader before the pixel shader reads an image or memory (with B3_BUFFERS: an image) or writes memory
    out.img_read_free = true; // L8: no stage reads images or writes memory
    for (stage, s) in sh.iter().enumerate() {
        let Some(s) = s.map(|s| &s.drawn) else {
            continue;
        };
        // SAFETY: the shader's bindings, as many as its entry says.
        let uses = unsafe {
            pn_rg_shader_use(
                s.shader.binds.cast(),
                offset_of!(Bind, kind),
                offset_of!(Bind, flags),
                size_of::<Bind>(),
                s.entry().bind_count.into(),
            )
        };
        let writes = stage == 2 && s.claims > 0 || uses & PN_RG_USE_WRITES != 0;
        out.writing_stages |= u32::from(writes) << stage;
        if stage != 1 && (writes || pn_rg_use_loud(uses, rules)) {
            out.pre_frag_quiet = false;
        }
        if uses & (PN_RG_USE_READS | PN_RG_USE_WRITES) != 0 {
            out.img_read_free = false;
        }
    }
    if sh[1].is_some() && (!out.facts_known || out.unbounded_reads & PN_PSO_UNBOUNDED_IMAGE != 0) {
        out.img_read_free = false;
    }
    out.tf_capture = sh[0].is_some() && sh[2..5].iter().all(Option::is_none);
    out.vertex = ps.shaders[0] as u64;
    bound
}

// ---------- The replay's side ----------

/// A submission's first run; 1: it has a graph.
///
/// # Safety
/// `handles` has `n` command handles, `twins` is null or the submission's copies.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_rg_begin(
    queue: u64,
    sub: u64,
    handles: *const u64,
    n: u32,
    twins: *mut c_void,
) -> c_int {
    let r = rules();
    let c = compares();
    if rg_begin_fast_skip(
        r,
        c,
        RG_SAW_SUB.load(Relaxed),
        RG_GRAPH_ACTIVE.load(Acquire),
    ) {
        return 0;
    }
    // SAFETY: the process's defaults.
    let split = vka_hal_quirks() & PN_QUIRK_NO_MIDPASS_SPLIT == 0
        && unsafe { (*vka_hal_defaults()).chunk_pass_default } != 0;
    let version = PN_RG_ABI_MAJOR << 16 | PN_RG_ABI_MINOR;
    let (made, graph, rules) = {
        let rep = &mut lock(&STATE).rep;
        // SAFETY: from zeroes, and changed by this call alone.
        let made = unsafe { pn_rg_replay_graph(rep, version, r, c, split) };
        (made, rep.graph, rep.rules)
    };
    RG_SAW_SUB.store(true, Release);
    RG_GRAPH_ACTIVE.store(made > 0, Release);
    if made < 0 {
        red!(
            "render graph comparison: the render graph refused this build's header (ABI {PN_RG_ABI_MAJOR}.{PN_RG_ABI_MINOR}): off"
        );
    }
    let mut switches = PnRgShadowSwitches::default();
    // SAFETY: there is room for them.
    if made <= 0 || unsafe { vka_rg_switches(&mut switches) } == 0 {
        return 0; // (no command buffer: the replay opens no pass in this submission)
    }
    let mut ctx = Context { twins, rules };
    let hooks = PnRgShadowHooks {
        ctx: (&raw mut ctx).cast(),
        segment: Some(segment),
        targets: Some(targets),
        bind: Some(bind),
        program: Some(program),
        captures: Some(captures),
    };
    let began = pn_vkb_work_begins();
    // SAFETY: the graph on its own thread, the caller's handles, and hooks whose context outlives the call. A submission it
    // could not plan is counted failed there; its ends and done are absorbed.
    unsafe { pn_rg_shadow_submit(graph, queue, sub, handles, n, &hooks, &switches) };
    pn_vkb_work_ends(PN_VKB_WORK_PLAN, began);
    1
}

/// Each run of a compared submission, the first and each resume, with its record count.
#[unsafe(no_mangle)]
extern "C" fn vka_rg_enter(sub: u64, count: *mut u32) {
    lock(&STATE).sub = sub;
    vka_rg_n.store(count, Relaxed);
}

/// Before the commit's pass end: the final one is after the last record.
#[unsafe(no_mangle)]
extern "C" fn vka_rg_commit(parked: c_int) {
    // SAFETY: null or the count of the submission being replayed.
    if let Some(n) = unsafe { vka_rg_n.load(Relaxed).as_ref() }
        && parked == 0
    {
        vka_rg_at.store(*n, Relaxed);
    }
}

/// After its commit: the final one compares.
#[unsafe(no_mangle)]
extern "C" fn vka_rg_leave(parked: c_int) {
    let Some(now) = now() else {
        return;
    };
    vka_rg_n.store(null_mut(), Relaxed);
    if parked != 0 {
        return;
    }
    // SAFETY: the graph on its own thread.
    unsafe { pn_rg_shadow_done(now.graph, now.sub) };
    let done = {
        let mut s = lock(&STATE);
        s.done += 1;
        s.done
    };
    if done == 500 || done % 2000 == 0 {
        vka_rg_log_summary();
    }
}

/// The comparison's line now, nothing without `DM_VK_RG_SHADOW`; also at a replay's end (frame_replay.rs).
pub(super) fn vka_rg_log_summary() {
    let graph = lock(&STATE).rep.graph;
    let mut b = [0u8; 1024];
    // SAFETY: the graph on its own thread, and room for the line.
    if !graph.is_null()
        && compares()
        && unsafe { pn_rg_shadow_summary(graph, b.as_mut_ptr().cast(), b.len()) } != 0
        && let Ok(line) = CStr::from_bytes_until_nul(&b)
    {
        say!("render graph comparison: {}", line.to_string_lossy());
    }
}

/// A pass ended: its `PN_RG_END_*` cause and flags.
#[unsafe(no_mangle)]
extern "C" fn vka_rg_end(bits: u32) {
    if let Some(now) = now().filter(|n| n.compares) {
        // SAFETY: the graph on its own thread.
        unsafe { pn_rg_shadow_end(now.graph, now.sub, now.at, bits) }
    }
}

/// A render condition decided from memory: bit 0 draws run, bit 1 clears run, bit 2 the GPU decides.
#[unsafe(no_mangle)]
extern "C" fn vka_rg_cond(outcome: u32) {
    if let Some(now) = now() {
        // SAFETY: the graph on its own thread.
        unsafe { pn_rg_shadow_cond(now.graph, now.sub, outcome) }
    }
}

/// B3: a pass begun at the record replayed may overlap the passes before it. Not seen: vertex, index or indirect reads of
/// memory a render target also holds.
#[unsafe(no_mangle)]
extern "C" fn vka_rg_quiet() -> c_int {
    let narrow = now().filter(|n| n.rules & PN_RG_RULE_B3_END_NARROW != 0);
    // SAFETY: the graph on its own thread.
    narrow
        .is_some_and(|n| unsafe { pn_rg_plan_quiet(n.graph, n.sub, n.at) })
        .into()
}

/// L2: the queued clears to fold into the pass beginning at the record replayed (bit k: `c[k]`), -1: the replay decides.
///
/// # Safety
/// `c` has `n` clears.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_rg_fold(c: *const PnVkbClear, n: c_int, w: u32, h: u32) -> c_int {
    let mut queued = [const {
        PnRgQueuedClear {
            image: 0,
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        }
    }; 16];
    let Some(now) = now().filter(|now| now.rules != 0) else {
        return -1;
    };
    let Some(to) = usize::try_from(n).ok().and_then(|n| queued.get_mut(..n)) else {
        return -1;
    };
    for (k, q) in to.iter_mut().enumerate() {
        // SAFETY: the caller's.
        let c = unsafe { &*c.add(k) };
        *q = PnRgQueuedClear {
            image: c.image as u64,
            x: c.rect.x,
            y: c.rect.y,
            w: c.rect.width,
            h: c.rect.height,
        };
    }
    // SAFETY: the graph on its own thread, and as many clears.
    unsafe {
        pn_rg_plan_fold(
            now.graph,
            now.sub,
            now.at,
            to.as_ptr(),
            to.len() as u32,
            w,
            h,
        )
    }
}

/// L6, L7 and L8: what the pass beginning at the record replayed need not load or store of its attachments. `kept`: the
/// aspects its begin wrote; `elig`: the colours whose first draw may cover them; `l6`: what L6 does, `PnRgPassOps::l6_action`.
///
/// # Safety
/// `ca` is null or has `n` attachments, `d` and `s` are null or one of their own; `l6` is null or writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_rg_pass_ops(
    ca: *mut RenderingAttachment,
    n: c_int,
    d: *mut RenderingAttachment,
    s: *mut RenderingAttachment,
    kept: u32,
    w: u32,
    h: u32,
    samples: u32,
    elig: u32,
    l6: *mut c_int,
) {
    let mut o = PnRgPassOps::default();
    // SAFETY: the caller's.
    let (colors, ds, l6) = unsafe {
        let n = if ca.is_null() { 0 } else { n.clamp(0, 8) };
        let ds = [(d.as_mut(), PN_RG_DS_DEPTH), (s.as_mut(), PN_RG_DS_STENCIL)];
        ((0..n as usize).map(|i| &mut *ca.add(i)), ds, l6.as_mut())
    };
    if let Some(now) = now() {
        let present = ds
            .iter()
            .fold(0, |m, (a, bit)| if a.is_some() { m | bit } else { m });
        let ready = now.rules & PN_RG_RULE_L6_OVERWRITE != 0
            && elig != 0
            && pn_vkb_proof_free(null_mut(), false);
        // SAFETY: the graph on its own thread, and room for the answer.
        unsafe {
            pn_rg_pass_ops(
                now.graph,
                now.sub,
                now.at,
                present,
                kept,
                w,
                h,
                samples,
                if ready { elig } else { 0 },
                ready && pn_vkb_proof_free(vka_rp_cb(), true),
                &mut o,
            )
        };
    }
    let unread = |a: &mut RenderingAttachment| {
        if a.view != 0 && a.store_op == STORE_OP_STORE {
            a.store_op = STORE_OP_DONT_CARE;
        }
    };
    for (i, a) in colors.enumerate() {
        if o.l8_col_dc >> i & 1 != 0 {
            unread(a);
        }
        if a.view != 0 && a.load_op == LOAD_OP_LOAD && o.l6_dc >> i & 1 != 0 {
            a.load_op = LOAD_OP_DONT_CARE;
        }
    }
    for (a, bit) in ds {
        let Some(a) = a else {
            continue;
        };
        if o.ds_none & bit != 0 {
            a.store_op = STORE_OP_NONE;
        }
        if o.l8_ds_dc & bit != 0 {
            unread(a);
        }
    }
    if let Some(l6) = l6 {
        *l6 = o.l6_action;
    }
}

/// The tracker is not fed in the comparison: no barrier until passes are planned.
///
/// # Safety
/// `cmd` is null or being recorded.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_rg_flush_wait(cmd: Handle) {
    let Some(now) = now().filter(|n| !n.graph.is_null() && !cmd.is_null()) else {
        return;
    };
    let mut b = PnRgBarrier::default();
    // SAFETY: the graph on its own thread, room for the answer, and the caller's command buffer.
    unsafe {
        if pn_rg_cb_switch(now.graph, PN_RG_CB_FLUSH_WAIT, &mut b) == 0 && b.emit {
            vka_barrier_stages_at(
                cmd,
                b.src_stage,
                b.src_access,
                b.dst_stage,
                b.dst_access,
                c"rg_facts.rs".as_ptr(),
                line!() as c_int,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_checks_cmd_bad_and_preserves_twin_len() {
        let mut called = 0u32;
        let (ptr, len) = segment_with(0x1234, 64, |_| {
            called += 1;
            true
        });
        assert!(ptr.is_null());
        assert_eq!(len, 64);
        assert_eq!(called, 1, "segment must always run cmd_bad");

        let (ptr, len) = segment_with(0x2345, 64, |_| {
            called += 1;
            false
        });
        assert_eq!(ptr as u64, 0x2345);
        assert_eq!(len, 64);
        assert_eq!(called, 2);

        let (ptr, len) = segment_with(0x5678, 0, |_| {
            called += 1;
            true
        });
        assert!(ptr.is_null());
        assert_eq!(len, 0);
        assert_eq!(called, 3);

        let (ptr, len) = segment_with(0x9abc, 0, |_| {
            called += 1;
            false
        });
        assert_eq!(ptr as u64, 0x9abc);
        assert_eq!(len, 0);
        assert_eq!(called, 4);
    }

    #[test]
    fn rg_begin_fast_skip_tracks_first_sub_and_live_toggles() {
        // First submission must enter once so pn_rg_replay_graph sets rep.ran = true.
        assert!(!rg_begin_fast_skip(0, false, false, false));
        // Steady-state off skips lock(&STATE).
        assert!(rg_begin_fast_skip(0, false, true, false));
        // Turning rules or compares on enters immediately.
        assert!(!rg_begin_fast_skip(
            PN_RG_RULE_B3_END_NARROW,
            false,
            true,
            false
        ));
        assert!(!rg_begin_fast_skip(0, true, true, false));
        // Turning off after active still enters once while active == true.
        assert!(!rg_begin_fast_skip(0, false, true, true));
    }
}
