// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The shader modules the replay's texture-pool feedback makes per pipeline, kept here for the
//! module functions of the replay's table (`rt-vk-backend/src/pipeline/driver.rs`) and the pipeline build (`vka_pso.c`).
//!
//! - Twins: a pixel module given EarlyFragmentTests has a late twin without them; pipelines whose tests must stay late
//!   (alpha to coverage, or the alpha test on when the twin's kind is 2) take the twin ([`pn_pso_twin_add`],
//!   [`pn_pso_stages_pick`], [`pn_pso_twin_take`]).
//! - Relay: on a device without vertexPipelineStoresAndAtomics a vertex module that reads the texture pool cannot
//!   report its reads. Its words and those of the pixel modules are kept as they came in ([`pn_pso_relay_note`]);
//!   at pipeline build a vertex and pixel pair gets two relay modules ([`crate::relay_vertex`],
//!   [`crate::relay_pixel`]) that pass the IDs through flat outputs and inputs, made once per pair through the
//!   caller's callback and reused ([`pn_pso_stages_pick`]); they are destroyed with either module
//!   ([`pn_pso_relay_forget`]).
//!
//! - Alpha test: a pixel module with the alpha test's specialization constant (`dm_alpha_func`) keeps its words
//!   ([`pn_pso_relay_note`]); a pipeline with the alpha test on takes, for its function, a module with that constant
//!   folded in ([`crate::spec_fold`]) and no VkSpecializationInfo, made once per module and function
//!   ([`pn_pso_stages_pick`]). Mali's system driver ran Mario vs. Donkey Kong's alpha test as if the function were
//!   unset (never discarding) while the same module with the function as a plain constant discarded as Turnip did.
//!   With `DM_VK_SPEC_FOLD` every stage does so: a module with any SpecId keeps its words, and a stage given a
//!   VkSpecializationInfo takes the module with those values folded in (the vertex stages' GL depth constant too).
//!
//! All state is behind one lock; the rewrites and the callbacks run outside it.

use crate::fast_hash::FastMap as HashMap;
use crate::spv::*;
use core::ffi::{CStr, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use crate::{
    PN_PSO_PFB_EARLY, PN_PSO_PFB_VTX_STORES, PoolFbArgs, relay_pixel, relay_plan, relay_vertex,
};

/// Descriptor set and binding of the texture pool (`DMSH_VK_SET_POOL`, `DMSH_VK_POOL_TEX_BINDING`,
/// `engine/gfx/nvn/dmsh_abi_vk.h`).
const POOL_SET: u32 = 1;
const POOL_TEX_BINDING: u32 = 0;
/// Descriptor set and binding of the feedback bitmap (`VKA_POOL_FB_SET`, `VKA_POOL_FB_BINDING`, `vka.h`).
const POOL_FB_SET: u32 = 2;
const POOL_FB_BINDING: u32 = 0;
/// SpecId of the alpha test's function (`DMSH_VK_SPEC_ALPHA_FUNC`).
const SPEC_ALPHA_FUNC: u32 = 1;

const STAGE_VERTEX: u32 = 0x1;
const STAGE_FRAGMENT: u32 = 0x10;
/// Tessellation control and evaluation, geometry, task and mesh: a pipeline with one of them gets no relay.
const STAGES_NO_RELAY: u32 = 0x2 | 0x4 | 0x8 | 0x40 | 0x80;

/// Modules, and their words, kept for the fold (the alpha test's pixel modules; with [`FOLD_ALL`] twice as many,
/// every module with a SpecId); past either, a module is not kept (its pipelines keep the specialization) and the log
/// says so once.
const ALPHA_MAX_ENTRIES: usize = 8192;
const ALPHA_MAX_WORDS: usize = (64 << 20) / 4;
/// `fold` bits of [`pn_pso_relay_init`]: the alpha test's function (`DM_VK_ALPHA_FREEZE`), every stage's
/// specialization (`DM_VK_SPEC_FOLD`).
const FOLD_ALPHA: i32 = 1;
const FOLD_ALL: i32 = 2;
/// Not a fold: the init's bit 2 (value 4) for `DM_VK_POS_INVARIANT` ([`crate::pos_invariant`] in the pool feedback's
/// call, [`crate::pos_invariant_if_on`] for the modules without it, and the modules the cache makes).
const POS_INVARIANT: i32 = 4;
/// Not a fold: the init's bit 3 (value 8) to lower `ClipDistance[0]` when the device lacks `shaderClipDistance`.
pub const PN_PSO_INIT_CLIP_DIST: i32 = 8;
/// Not a fold: the init's bit 4 (value 16) to lower early `OpKill` to `OpDemoteToHelperInvocation` when the device
/// enables `shaderDemoteToHelperInvocation`.
pub const PN_PSO_INIT_DEMOTE_KILL: i32 = 16;
static POS_INV: AtomicBool = AtomicBool::new(false);
static DEMOTE_KILL: AtomicBool = AtomicBool::new(false);

/// Whether modules take their position output `Invariant` (`DM_VK_POS_INVARIANT`, set by [`pn_pso_relay_init`]).
pub fn pos_invariant_on() -> bool {
    POS_INV.load(Ordering::Relaxed)
}

/// Whether fragment modules lower early `OpKill` to `OpDemoteToHelperInvocation` (set by [`pn_pso_relay_init`]).
pub fn demote_kill_on() -> bool {
    DEMOTE_KILL.load(Ordering::Relaxed)
}

/// `VkSpecializationInfo` and `VkSpecializationMapEntry` (64-bit layout).
#[repr(C)]
struct SpecInfo {
    count: u32,
    entries: *const SpecEntry,
    data_size: usize,
    data: *const u8,
}
#[repr(C)]
struct SpecEntry {
    id: u32,
    offset: u32,
    size: usize,
}

/// The (SpecId, value) pairs of a stage's specialization: None for none, or one this fold does not take (a value
/// that is not 4 bytes, or out of the data).
///
/// # Safety
/// `p` is null or a valid `VkSpecializationInfo` whose entries and data are readable.
unsafe fn spec_values(p: *const c_void) -> Option<Vec<(u32, u32)>> {
    if p.is_null() {
        return None;
    }
    // SAFETY: per contract.
    let info = unsafe { &*p.cast::<SpecInfo>() };
    if info.count == 0 || info.entries.is_null() || info.data.is_null() {
        return None;
    }
    // SAFETY: `count` entries per contract.
    let entries = unsafe { core::slice::from_raw_parts(info.entries, info.count as usize) };
    let mut out = Vec::with_capacity(entries.len());
    for e in entries {
        if e.size != 4 || e.offset as usize + 4 > info.data_size {
            return None;
        }
        // SAFETY: 4 bytes inside the data, checked above; the data need not be aligned.
        let v = unsafe {
            info.data
                .add(e.offset as usize)
                .cast::<u32>()
                .read_unaligned()
        };
        out.push((e.id, v));
    }
    out.sort_unstable();
    Some(out)
}

/// The start of [`crate::pool_fb`]'s refusal of a vertex module on a device without vertex stores.
const VERTEX_REFUSAL: &[u8] =
    b"a vertex-pipeline stage on a device without vertexPipelineStoresAndAtomics";

// shortcut: the kept words are bounded by entry count and size, the oldest pixel entries dropped first (then the
// oldest vertex ones); a pipeline whose words were dropped gets no relay. Raise the limits (or keep words on disk)
// when the summary line counts drops in a real game.
const KEEP_MAX_ENTRIES: usize = 4096;
const KEEP_MAX_WORDS: usize = (64 << 20) / 4;
/// Separate bounded word store for `ClipDistance[0]` lowering (matches `ALPHA_MAX_ENTRIES * 2`).
const CLIP_MAX_ENTRIES: usize = 16384;
const CLIP_MAX_WORDS: usize = (128 << 20) / 4;

/// `VkPipelineShaderStageCreateInfo` as the replay fills it (64-bit layout, 48 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnPsoStageInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    /// One `VkShaderStageFlagBits`.
    pub stage: u32,
    /// The `VkShaderModule`.
    pub module: u64,
    pub p_name: *const c_char,
    pub p_spec: *const c_void,
}

/// `VkShaderModuleCreateInfo` (64-bit layout, 40 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnPsoModuleInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    /// Bytes of SPIR-V.
    pub code_size: usize,
    pub p_code: *const u32,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(core::mem::size_of::<PnPsoStageInfo>() == 48);
    assert!(core::mem::offset_of!(PnPsoStageInfo, module) == 24);
    assert!(core::mem::size_of::<PnPsoModuleInfo>() == 40);
    assert!(core::mem::offset_of!(PnPsoModuleInfo, p_code) == 32);
};

/// Makes a shader module of `nw` words into `*out`; 0 when made (the replay's vkCreateShaderModule below its hooks).
pub type PnPsoMakeModuleFn =
    Option<unsafe extern "C" fn(w: *const u32, nw: usize, out: *mut u64) -> i32>;
/// Destroys a module made by [`PnPsoMakeModuleFn`].
pub type PnPsoDropModuleFn = Option<unsafe extern "C" fn(m: u64)>;

struct Kept {
    words: Arc<[u32]>,
    vertex: bool,
    seq: u64,
}

#[derive(Clone, Copy)]
enum Relay {
    /// The two modules and the pixel module's EarlyFragmentTests kind (0, 1 or 2, as [`crate::PoolFbOut::early`]).
    Made {
        vs: u64,
        fs: u64,
        early: i32,
    },
    Refused,
}

/// (vertex module, early pixel module, tests late).
type RelayKey = (u64, u64, bool);

struct ClipEntry {
    words: Arc<[u32]>,
    seq: u64,
}

#[derive(Default)]
struct State {
    /// early -> (late, kind)
    twins: HashMap<u64, (u64, i32)>,
    /// late -> early
    early_of: HashMap<u64, u64>,
    on: bool,
    pfb_flags: u32,
    max_locations: u32,
    make: PnPsoMakeModuleFn,
    drop: PnPsoDropModuleFn,
    kept: HashMap<u64, Kept>,
    kept_words: usize,
    seq: u64,
    kept_vertex: u64,
    kept_pixel: u64,
    dropped: u64,
    relays: HashMap<RelayKey, Relay>,
    relayed: u64,
    refused: u64,
    first_reason: String,
    /// [`FOLD_ALPHA`] and [`FOLD_ALL`] (with both callbacks)
    fold: i32,
    /// module -> its words as they came in, for one the fold may take
    alpha_words: HashMap<u64, Arc<[u32]>>,
    alpha_words_total: usize,
    alpha_not_kept: u64,
    /// (module, its specialization's values) -> the module with them folded in
    alpha_made: HashMap<(u64, Vec<(u32, u32)>), u64>,
    /// Independent `ClipDistance[0]` lowering switch (enabled by [`PN_PSO_INIT_CLIP_DIST`] with both callbacks).
    clip_lower: bool,
    max_clip_locs: u32,
    clip_vs: HashMap<u64, ClipEntry>,
    clip_fs: HashMap<u64, ClipEntry>,
    clip_words_total: usize,
    clip_seq: u64,
    clip_dropped: u64,
    clip_oversized: u64,
    /// Original handle -> derived handles (folded modules, resolved late twins) forgotten with it.
    clip_alias: HashMap<u64, Vec<u64>>,
    /// (vs, fs) -> Some((new_vs, new_fs)) when rewritten, None when refused once.
    clip_pairs: HashMap<(u64, u64), Option<(u64, u64)>>,
    clip_tess_warned: bool,
    clip_refuse_warned: bool,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Default::default);

/// The state; a panic under the lock leaves it as it was written so far, which every reader takes as it is.
fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

impl State {
    fn twin_pick(&self, m: u64, a2c: i32, alpha_func: i32) -> u64 {
        match self.twins.get(&m) {
            Some(&(late, kind)) if a2c != 0 || (kind == 2 && alpha_func != 0) => late,
            _ => m,
        }
    }

    fn keep(&mut self, m: u64, words: Arc<[u32]>, vertex: bool) {
        if let Some(old) = self.kept.remove(&m) {
            self.kept_words -= old.words.len();
        }
        self.seq += 1;
        self.kept_words += words.len();
        let seq = self.seq;
        self.kept.insert(m, Kept { words, vertex, seq });
        if vertex {
            self.kept_vertex += 1;
        } else {
            self.kept_pixel += 1;
        }
        while self.kept.len() > KEEP_MAX_ENTRIES || self.kept_words > KEEP_MAX_WORDS {
            let oldest = |pixel_only: bool| {
                self.kept
                    .iter()
                    .filter(|(_, e)| !(pixel_only && e.vertex))
                    .min_by_key(|(_, e)| e.seq)
                    .map(|(&k, _)| k)
            };
            let Some(k) = oldest(true).or_else(|| oldest(false)) else {
                break;
            };
            if let Some(e) = self.kept.remove(&k) {
                self.kept_words -= e.words.len();
                self.dropped += 1;
            }
        }
    }

    fn clip_note_oversized(&mut self) -> bool {
        self.clip_oversized += 1;
        self.clip_oversized == 1
    }

    fn clip_keep(&mut self, m: u64, words: Arc<[u32]>, vertex: bool) -> bool {
        if words.len() > CLIP_MAX_WORDS {
            return self.clip_note_oversized();
        }
        let target = if vertex {
            &mut self.clip_vs
        } else {
            &mut self.clip_fs
        };
        if let Some(old) = target.remove(&m) {
            self.clip_words_total = self.clip_words_total.saturating_sub(old.words.len());
        }
        self.clip_seq += 1;
        self.clip_words_total += words.len();
        let seq = self.clip_seq;
        target.insert(m, ClipEntry { words, seq });

        let mut logged_drop = false;
        while self.clip_vs.len() + self.clip_fs.len() > CLIP_MAX_ENTRIES
            || self.clip_words_total > CLIP_MAX_WORDS
        {
            let oldest_fs = self
                .clip_fs
                .iter()
                .min_by_key(|(_, e)| e.seq)
                .map(|(&k, _)| k);
            if let Some(k) = oldest_fs {
                if let Some(e) = self.clip_fs.remove(&k) {
                    self.clip_words_total = self.clip_words_total.saturating_sub(e.words.len());
                    self.clip_dropped += 1;
                    logged_drop |= self.clip_dropped == 1;
                }
                continue;
            }
            let oldest_vs = self
                .clip_vs
                .iter()
                .min_by_key(|(_, e)| e.seq)
                .map(|(&k, _)| k);
            let Some(k) = oldest_vs else {
                break;
            };
            if let Some(e) = self.clip_vs.remove(&k) {
                self.clip_words_total = self.clip_words_total.saturating_sub(e.words.len());
                self.clip_dropped += 1;
                logged_drop |= self.clip_dropped == 1;
            }
        }
        logged_drop
    }
}

/// Whether the module has an entry point of execution model `model`.
fn has_model(w: &[u32], model: u32) -> bool {
    let mut i = 5;
    while i < w.len() {
        let (op, l) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if l == 0 || l > w.len() - i || op == OP_FUNCTION {
            return false;
        }
        if op == OP_ENTRY_POINT && l >= 2 && w[i + 1] == model {
            return true;
        }
        i += l;
    }
    false
}

/// Whether the module decorates a value with SpecId `spec_id`.
fn has_spec(w: &[u32], spec_id: u32) -> bool {
    let mut i = 5;
    while i < w.len() {
        let (op, l) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if l == 0 || l > w.len() - i || op == OP_FUNCTION {
            return false;
        }
        if op == OP_DECORATE && l >= 4 && w[i + 2] == DEC_SPEC_ID && w[i + 3] == spec_id {
            return true;
        }
        i += l;
    }
    false
}

/// Whether the module decorates any value with a SpecId.
fn has_any_spec(w: &[u32]) -> bool {
    let mut i = 5;
    while i < w.len() {
        let (op, l) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if l == 0 || l > w.len() - i || op == OP_FUNCTION {
            return false;
        }
        if op == OP_DECORATE && l >= 4 && w[i + 2] == DEC_SPEC_ID {
            return true;
        }
        i += l;
    }
    false
}

/// The module a stage with specialization `values` takes for module `m`: made from `m`'s words with the values
/// folded in, then given the pool feedback as the hook gives it (a pixel module with late depth tests, as the pool
/// feedback gives one with the alpha test: late tests are right for every pipeline); from the cache once made. None
/// when the words are not kept, the fold or the module failed.
fn fold_for(m: u64, values: Vec<(u32, u32)>, pixel: bool) -> Option<u64> {
    let key = (m, values);
    let (w, flags, clip_lower, make, drop) = {
        let s = state();
        if let Some(&fm) = s.alpha_made.get(&key) {
            return Some(fm);
        }
        // (with the relay on, the relay modules carry the pool reads: the specialization stays)
        let (true, false, Some(make), Some(drop)) = (s.fold != 0, s.on, s.make, s.drop) else {
            return None;
        };
        (
            s.alpha_words.get(&m)?.clone(),
            s.pfb_flags,
            s.clip_lower,
            make,
            drop,
        )
    };
    let folded = crate::spec_fold(&w, &key.1, false)?;
    // Keep pre-pool-feedback words only for modules `clip_lower` retains so `clip_for` applies `pool_fb` once.
    let want_clip = clip_lower
        && if pixel {
            has_model(&folded, MODEL_FRAGMENT)
        } else {
            has_model(&folded, MODEL_VERTEX)
                && crate::clip_dist::clip_dist_needs_lowering(&folded)
        };
    let clip_src = if want_clip && flags != 0 {
        Some(folded.clone())
    } else {
        None
    };
    let words = if flags != 0 {
        let a = PoolFbArgs {
            set: POOL_SET,
            tex_binding: POOL_TEX_BINDING,
            fb_set: POOL_FB_SET,
            fb_binding: POOL_FB_BINDING,
            flags: if pixel {
                flags & !PN_PSO_PFB_EARLY
            } else {
                flags
            },
            alpha_spec: SPEC_ALPHA_FUNC,
        };
        match crate::pool_fb(&folded, &a) {
            Ok(Some(o)) => o.words,
            _ => folded,
        }
    } else {
        folded
    };
    let fm = make_module(make, &words).ok()?;
    let (n, clip_drop_warn, clip_over_warn) = {
        let mut s = state();
        if let Some(&had) = s.alpha_made.get(&key) {
            core::mem::drop(s);
            // SAFETY: made by `make` above and used nowhere.
            unsafe { drop(fm) };
            return Some(had);
        }
        if !s.alpha_words.contains_key(&m) {
            // `m` was destroyed while this module was being made: nothing would forget it
            core::mem::drop(s);
            // SAFETY: made by `make` above and used nowhere.
            unsafe { drop(fm) };
            return None;
        }
        s.alpha_made.insert(key, fm);
        let mut drop_warn = false;
        let mut over_warn = false;
        if s.clip_lower {
            let base = clip_src.as_deref().unwrap_or(&words);
            let keep_vs = !pixel
                && has_model(base, MODEL_VERTEX)
                && crate::clip_dist::clip_dist_needs_lowering(base);
            let keep_fs = pixel && has_model(base, MODEL_FRAGMENT);
            if keep_vs || keep_fs {
                let to_keep = clip_src.unwrap_or(words);
                if to_keep.len() > CLIP_MAX_WORDS {
                    over_warn = s.clip_note_oversized();
                } else {
                    let arc: Arc<[u32]> = Arc::from(to_keep);
                    drop_warn = s.clip_keep(fm, arc, keep_vs);
                    s.clip_alias.entry(m).or_default().push(fm);
                }
            }
        }
        (s.alpha_made.len() as u64, drop_warn, over_warn)
    };
    if clip_over_warn {
        use std::io::Write as _;
        let _ = writeln!(
            std::io::stderr(),
            "[dm] [RED] shader: oversized ClipDistance module skipped (>{} MB)",
            CLIP_MAX_WORDS * 4 / (1 << 20)
        );
    }
    if clip_drop_warn {
        use std::io::Write as _;
        let _ = writeln!(
            std::io::stderr(),
            "[dm] [RED] shader: ClipDistance cache exceeded {CLIP_MAX_ENTRIES} entries or {} MB; evicting oldest entries",
            CLIP_MAX_WORDS * 4 / (1 << 20)
        );
    }
    if n.is_power_of_two() {
        use std::io::Write as _;
        let _ = std::io::stderr().write_all(
            format!("[dm] shader: {n} modules made with their specialization folded in (DM_VK_ALPHA_FREEZE, DM_VK_SPEC_FOLD)\n").as_bytes(),
        );
    }
    Some(fm)
}

/// Whether the words of module `m` are kept, and as a vertex module (`Some(true)`) or a pixel module.
pub fn relay_kept(m: u64) -> Option<bool> {
    state().kept.get(&m).map(|k| k.vertex)
}

fn make_module(
    make: unsafe extern "C" fn(*const u32, usize, *mut u64) -> i32,
    w: &[u32],
) -> Result<u64, String> {
    let mut out = 0u64;
    // (the callback passes by the module hook: its position invariance and early-kill lowering are given here)
    let inv = if pos_invariant_on() {
        crate::pos_invariant::pos_invariant_made(w)
    } else {
        None
    };
    let w = inv.as_deref().unwrap_or(w);
    let dem = if demote_kill_on() {
        crate::demote_kill::demote_early_kill_made(w)
    } else {
        None
    };
    let w = dem.as_deref().unwrap_or(w);
    // SAFETY: `w` is live for the call and `out` a writable u64, as the callback's contract.
    let r = unsafe { make(w.as_ptr(), w.len(), &mut out) };
    if r != 0 || out == 0 {
        return Err(format!("a relay module was not made ({r})"));
    }
    Ok(out)
}

/// The relay modules for `key`: from the cache, else made now (outside the lock) and cached; None when relay is
/// off, the words are not kept, or the pair is refused (remembered, counted once).
fn relay_for(key: RelayKey) -> Option<(u64, u64, i32)> {
    let (vw, fw, flags, max_locations, clip_lower, max_clip_locs, make, drop) = {
        let s = state();
        match s.relays.get(&key) {
            Some(&Relay::Made { vs, fs, early }) => return Some((vs, fs, early)),
            Some(Relay::Refused) => return None,
            None => {}
        }
        let (true, Some(make), Some(drop)) = (s.on, s.make, s.drop) else {
            return None;
        };
        let v = s.kept.get(&key.0).filter(|k| k.vertex)?;
        let f = s.kept.get(&key.1).filter(|k| !k.vertex)?;
        let flags = if key.2 {
            s.pfb_flags & !PN_PSO_PFB_EARLY
        } else {
            s.pfb_flags
        };
        (
            v.words.clone(),
            f.words.clone(),
            flags,
            s.max_locations,
            s.clip_lower,
            s.max_clip_locs,
            make,
            drop,
        )
    };
    let built = (|| {
        let plan = relay_plan(&vw, &fw, POOL_SET, POOL_TEX_BINDING, max_locations)
            .ok_or("no plan (no pool read in the vertex module, or no free Location)")?;
        let v = relay_vertex(&vw, POOL_SET, POOL_TEX_BINDING, &plan)?;
        // `lower_clip_dist_fragment` injects `OpKill`, so never emit `EarlyFragmentTests` on a clipped relay pair.
        let clip_active = clip_lower && crate::clip_dist::clip_dist_needs_lowering(&v);
        let a = PoolFbArgs {
            set: POOL_SET,
            tex_binding: POOL_TEX_BINDING,
            fb_set: POOL_FB_SET,
            fb_binding: POOL_FB_BINDING,
            flags: if clip_active {
                flags & !PN_PSO_PFB_EARLY
            } else {
                flags
            },
            alpha_spec: SPEC_ALPHA_FUNC,
        };
        let p = relay_pixel(&fw, &a, &plan)?;
        let (v_final, p_final) = if clip_active {
            let loc = crate::clip_dist::clip_dist_joint_free_loc(&v, &p.words, max_clip_locs)
                .ok_or("no free Location for ClipDistance lowering in relay pair")?;
            let nv = crate::clip_dist::lower_clip_dist_vertex(&v, loc)?
                .ok_or("ClipDistance vertex lowering produced no module")?;
            let np = crate::clip_dist::lower_clip_dist_fragment(&p.words, loc)?
                .ok_or("ClipDistance fragment lowering produced no module")?;
            (nv, np)
        } else {
            (v, p.words)
        };
        let vm = make_module(make, &v_final)?;
        match make_module(make, &p_final) {
            Ok(fm) => Ok((vm, fm, p.early)),
            Err(e) => {
                // SAFETY: `vm` was made by `make` and is used nowhere.
                unsafe { drop(vm) };
                Err(e)
            }
        }
    })();
    let mut s = state();
    match (built, s.relays.get(&key).copied()) {
        (Ok((vm, fm, _)), Some(Relay::Made { vs, fs, early })) => {
            // another thread made the pair meanwhile: its modules stand
            core::mem::drop(s);
            // SAFETY: made by `make` above and used nowhere.
            unsafe {
                drop(vm);
                drop(fm);
            }
            Some((vs, fs, early))
        }
        (Ok((vs, fs, early)), _)
            if !s.kept.contains_key(&key.0) || !s.kept.contains_key(&key.1) =>
        {
            // one of the two modules was destroyed while its relay was being made: nothing would forget the pair
            core::mem::drop(s);
            // SAFETY: made by `make` above and used nowhere.
            unsafe {
                drop(vs);
                drop(fs);
            }
            let _ = early;
            None
        }
        (Ok((vs, fs, early)), _) => {
            s.relays.insert(key, Relay::Made { vs, fs, early });
            Some((vs, fs, early))
        }
        (Err(_), Some(Relay::Made { vs, fs, early })) => Some((vs, fs, early)),
        (Err(_), Some(Relay::Refused)) => None,
        (Err(why), None) => {
            s.relays.insert(key, Relay::Refused);
            s.refused += 1;
            if s.first_reason.is_empty() {
                s.first_reason = why;
            }
            None
        }
    }
}

fn clip_for(vs: u64, fs: u64) -> Option<(u64, u64)> {
    let (vw, fw, fs_late_pfb, fs_origin, max_locs, pfb_flags, make, drop) = {
        let s = state();
        if let Some(&pair) = s.clip_pairs.get(&(vs, fs)) {
            return pair;
        }
        let (true, Some(make), Some(drop)) = (s.clip_lower, s.make, s.drop) else {
            return None;
        };
        let vw = s.clip_vs.get(&vs)?.words.clone();
        let (fw, fs_late_pfb, fs_origin) = if let Some(entry) = s.clip_fs.get(&fs) {
            (entry.words.clone(), false, fs)
        } else if let Some(&early) = s.early_of.get(&fs)
            && let Some(entry) = s.clip_fs.get(&early)
        {
            (entry.words.clone(), true, early)
        } else {
            return None;
        };
        (
            vw,
            fw,
            fs_late_pfb,
            fs_origin,
            s.max_clip_locs,
            s.pfb_flags,
            make,
            drop,
        )
    };
    let built = (|| -> Result<Option<(u64, u64)>, String> {
        let loc = crate::clip_dist::clip_dist_joint_free_loc(&vw, &fw, max_locs)
            .ok_or_else(|| "no free Location".to_string())?;
        let Some(lowered_vs) = crate::clip_dist::lower_clip_dist_vertex(&vw, loc)
            .map_err(|e| format!("vertex: {e}"))?
        else {
            return Ok(None);
        };
        let lowered_fs = crate::clip_dist::lower_clip_dist_fragment(&fw, loc)
            .map_err(|e| format!("fragment: {e}"))?
            .ok_or_else(|| "fragment: produced no module".to_string())?;
        let new_vs = if (pfb_flags & PN_PSO_PFB_VTX_STORES) != 0 {
            let a = PoolFbArgs {
                set: POOL_SET,
                tex_binding: POOL_TEX_BINDING,
                fb_set: POOL_FB_SET,
                fb_binding: POOL_FB_BINDING,
                flags: pfb_flags,
                alpha_spec: SPEC_ALPHA_FUNC,
            };
            match crate::pool_fb(&lowered_vs, &a) {
                Ok(Some(o)) => o.words,
                Ok(None) => lowered_vs,
                Err(_) => return Err("vertex pool_fb failed".to_string()),
            }
        } else {
            lowered_vs
        };
        let new_fs = if pfb_flags != 0 {
            // `lower_clip_dist_fragment` unconditionally injects `OpKill`, so never emit `EarlyFragmentTests`.
            let a = PoolFbArgs {
                set: POOL_SET,
                tex_binding: POOL_TEX_BINDING,
                fb_set: POOL_FB_SET,
                fb_binding: POOL_FB_BINDING,
                flags: pfb_flags & !PN_PSO_PFB_EARLY,
                alpha_spec: SPEC_ALPHA_FUNC,
            };
            match crate::pool_fb(&lowered_fs, &a) {
                Ok(Some(o)) => o.words,
                Ok(None) => lowered_fs,
                Err(_) => return Err("fragment pool_fb failed".to_string()),
            }
        } else {
            lowered_fs
        };
        let vm = make_module(make, &new_vs).map_err(|e| format!("vertex module: {e}"))?;
        match make_module(make, &new_fs) {
            Ok(fm) => Ok(Some((vm, fm))),
            Err(e) => {
                // SAFETY: `vm` was made by `make` and is used nowhere.
                unsafe { drop(vm) };
                Err(format!("fragment module: {e}"))
            }
        }
    })();
    let mut s = state();
    match (built, s.clip_pairs.get(&(vs, fs)).copied()) {
        (Ok(Some((vm, fm))), Some(Some((v2, f2)))) => {
            core::mem::drop(s);
            // SAFETY: made by `make` above and used nowhere.
            unsafe {
                drop(vm);
                drop(fm);
            }
            Some((v2, f2))
        }
        (Ok(Some((vm, fm))), _)
            if !s.clip_vs.contains_key(&vs) || !s.clip_fs.contains_key(&fs_origin) =>
        {
            core::mem::drop(s);
            // SAFETY: made by `make` above and used nowhere.
            unsafe {
                drop(vm);
                drop(fm);
            }
            None
        }
        (Ok(Some((vm, fm))), _) => {
            if fs_late_pfb {
                let aliases = s.clip_alias.entry(fs_origin).or_default();
                if !aliases.contains(&fs) {
                    aliases.push(fs);
                }
            }
            s.clip_pairs.insert((vs, fs), Some((vm, fm)));
            Some((vm, fm))
        }
        (Ok(None), Some(existing)) => existing,
        (Ok(None), None) => {
            if !s.clip_vs.contains_key(&vs) || !s.clip_fs.contains_key(&fs_origin) {
                return None;
            }
            s.clip_pairs.insert((vs, fs), None);
            None
        }
        (Err(_), Some(existing)) => existing,
        (Err(why), None) => {
            if !s.clip_vs.contains_key(&vs) || !s.clip_fs.contains_key(&fs_origin) {
                return None;
            }
            s.clip_pairs.insert((vs, fs), None);
            if !s.clip_refuse_warned {
                s.clip_refuse_warned = true;
                core::mem::drop(s);
                use std::io::Write as _;
                let _ = writeln!(
                    std::io::stderr(),
                    "[dm] shader: ClipDistance lowering refused (first: {why})"
                );
            }
            None
        }
    }
}

fn clip_lower_pick(st: &mut [PnPsoStageInfo]) {
    let count = |bit: u32| st.iter().filter(|x| x.stage == bit).count();
    if count(STAGE_VERTEX) != 1 {
        return;
    }
    let vs = st
        .iter()
        .find(|x| x.stage == STAGE_VERTEX)
        .map_or(0, |x| x.module);
    if vs == 0 {
        return;
    }
    if st.iter().any(|x| x.stage & STAGES_NO_RELAY != 0) {
        let warn = {
            let mut s = state();
            if s.clip_vs.contains_key(&vs) && !s.clip_tess_warned {
                s.clip_tess_warned = true;
                true
            } else {
                false
            }
        };
        if warn {
            use std::io::Write as _;
            let _ = std::io::stderr().write_all(
                b"[dm] shader: ClipDistance lowering skipped for a pipeline with tessellation/geometry/task/mesh stages\n",
            );
        }
        return;
    }
    if count(STAGE_FRAGMENT) != 1 {
        return;
    }
    let fs = st
        .iter()
        .find(|x| x.stage == STAGE_FRAGMENT)
        .map_or(0, |x| x.module);
    if fs == 0 {
        return;
    }
    let Some((vm, fm)) = clip_for(vs, fs) else {
        return;
    };
    for x in st.iter_mut() {
        if x.stage == STAGE_VERTEX {
            x.module = vm;
        } else if x.stage == STAGE_FRAGMENT {
            x.module = fm;
        }
    }
}

fn stages_pick(st: &mut [PnPsoStageInfo], a2c: i32, alpha_func: i32) -> i32 {
    let (fold, clip_lower) = {
        let s = state();
        (s.fold, s.clip_lower)
    };
    let ret = stages_pick_inner(st, a2c, alpha_func, fold);
    // When `relay_for` replaced both stages (`ret == 1`), it already ran `ClipDistance` lowering before `make_module`.
    if clip_lower && ret == 0 {
        clip_lower_pick(st);
    }
    ret
}

fn stages_pick_inner(st: &mut [PnPsoStageInfo], a2c: i32, alpha_func: i32, fold: i32) -> i32 {
    let mut pixel_folded = false;
    for x in st.iter_mut() {
        let pixel = x.stage == STAGE_FRAGMENT;
        // SAFETY: the caller's stage infos, their specialization valid for the call.
        let values = if fold & FOLD_ALL != 0 {
            unsafe { spec_values(x.p_spec) }
        } else if fold & FOLD_ALPHA != 0 && pixel && alpha_func > 0 {
            Some(vec![(SPEC_ALPHA_FUNC, alpha_func as u32)])
        } else {
            None
        };
        if let Some(fm) = values.and_then(|v| fold_for(x.module, v, pixel)) {
            // the values are in the module: no specialization (and for the pixel stage no twin or relay: its late
            // tests are the twin's)
            x.module = fm;
            x.p_spec = core::ptr::null();
            pixel_folded |= pixel;
        }
    }
    if pixel_folded {
        return 0;
    }
    let (vs, fs, late) = {
        let s = state();
        for x in st.iter_mut().filter(|x| x.stage == STAGE_FRAGMENT) {
            x.module = s.twin_pick(x.module, a2c, alpha_func);
        }
        let count = |bit: u32| st.iter().filter(|x| x.stage == bit).count();
        if !s.on
            || count(STAGE_VERTEX) != 1
            || count(STAGE_FRAGMENT) != 1
            || st.iter().any(|x| x.stage & STAGES_NO_RELAY != 0)
        {
            return 0;
        }
        let vs = st
            .iter()
            .find(|x| x.stage == STAGE_VERTEX)
            .map_or(0, |x| x.module);
        let picked = st
            .iter()
            .find(|x| x.stage == STAGE_FRAGMENT)
            .map_or(0, |x| x.module);
        match s.early_of.get(&picked) {
            Some(&early) => (vs, early, true),
            None => (vs, picked, a2c != 0),
        }
    };
    if vs == 0 || fs == 0 {
        return 0;
    }
    // A pixel module without a twin (no pool read of its own) may get the mode from the relay: the twin rule again
    let mut got = relay_for((vs, fs, late));
    if !late && alpha_func != 0 && matches!(got, Some((_, _, 2))) {
        got = relay_for((vs, fs, true));
    }
    let Some((vm, fm, _)) = got else { return 0 };
    for x in st.iter_mut() {
        if x.stage == STAGE_VERTEX {
            x.module = vm;
        } else if x.stage == STAGE_FRAGMENT {
            x.module = fm;
        }
    }
    state().relayed += 1;
    1
}

/// Pixel module `early` has the twin `late` without EarlyFragmentTests; `kind` as [`crate::PoolFbOut::early`]
/// (1 right for every pipeline without alpha to coverage, 2 only with the alpha test off too). Null handles are
/// ignored; a second twin for the same module replaces the first.
pub fn pn_pso_twin_add(early: u64, late: u64, kind: i32) {
    if early == 0 || late == 0 {
        return;
    }
    let _ = catch_unwind(|| {
        let mut s = state();
        if let Some((old, _)) = s.twins.insert(early, (late, kind)) {
            s.early_of.remove(&old);
        }
        s.early_of.insert(late, early);
    });
}

/// Module `m` is being destroyed: its late twin (0 when none), forgotten here, for the caller to destroy.
pub fn pn_pso_twin_take(m: u64) -> u64 {
    if m == 0 {
        return 0;
    }
    catch_unwind(|| {
        let mut s = state();
        let (late, _) = s.twins.remove(&m)?;
        s.early_of.remove(&late);
        Some(late)
    })
    .ok()
    .flatten()
    .unwrap_or(0)
}

/// Once when the hook is installed: relay `on` (else nothing is kept and no relay is made; twins work either
/// way), the pool feedback flags ([`crate::PN_PSO_PFB_EARLY`]) the relay pixel modules are made with, the Locations
/// the vertex outputs and pixel inputs allow, the callbacks that make and destroy modules, and `fold` (bit 0
/// `DM_VK_ALPHA_FREEZE`: alpha-tested pipelines take pixel modules with the function folded in; bit 1
/// `DM_VK_SPEC_FOLD`: every stage takes its module with its specialization folded in; bit 2 `DM_VK_POS_INVARIANT`:
/// position outputs made `Invariant`, [`crate::pos_invariant`]; bit 3 `PN_PSO_INIT_CLIP_DIST`: lower `ClipDistance[0]`
/// when the device lacks `shaderClipDistance`; bit 4 `PN_PSO_INIT_DEMOTE_KILL`: lower early `OpKill` to
/// `OpDemoteToHelperInvocation` when the device enables `shaderDemoteToHelperInvocation`). Relay, the fold, and
/// `ClipDistance` lowering stay off without both callbacks.
pub fn pn_pso_relay_init(
    relay: i32,
    pfb_flags: u32,
    max_vertex_out_components: u32,
    max_fragment_in_components: u32,
    make: PnPsoMakeModuleFn,
    drop: PnPsoDropModuleFn,
    fold: i32,
) {
    POS_INV.store(fold & POS_INVARIANT != 0, Ordering::Relaxed);
    DEMOTE_KILL.store(fold & PN_PSO_INIT_DEMOTE_KILL != 0, Ordering::Relaxed);
    let _ = catch_unwind(|| {
        let mut s = state();
        let has_cb = make.is_some() && drop.is_some();
        s.fold = if has_cb {
            fold & (FOLD_ALPHA | FOLD_ALL)
        } else {
            0
        };
        s.clip_lower = has_cb && (fold & PN_PSO_INIT_CLIP_DIST) != 0;
        // on only with DM_VK_POOL_RELAY, the pool feedback on, and a device whose vertex stages cannot report themselves
        s.on =
            relay != 0 && pfb_flags != 0 && pfb_flags & crate::PN_PSO_PFB_VTX_STORES == 0 && has_cb;
        s.pfb_flags = pfb_flags;
        s.max_locations = max_vertex_out_components.min(max_fragment_in_components) / 4;
        s.max_clip_locs = s.max_locations.min(32);
        s.make = make;
        s.drop = drop;
    });
}

/// Around the driver's vkCreateShaderModule: returns its result `r` unchanged and, with `r` 0 and module `*m`
/// made, keeps the words of `ci` (as they came in, before the pool feedback rewrite): with relay on, for a relay, as a
/// vertex module when `err` (the pool feedback's refusal, NUL-terminated, may be null or empty) says it is a
/// vertex-pipeline stage on a device without vertex stores and the module has a Vertex entry point, as a pixel module
/// when it has a Fragment entry point; for the fold, a pixel module with the alpha test's SpecId (`DM_VK_ALPHA_FREEZE`)
/// or, with `DM_VK_SPEC_FOLD`, any module but a compute one with a SpecId. Other modules are not kept.
///
/// # Safety
/// `ci` must be null or point to a readable `PnPsoModuleInfo` (a `VkShaderModuleCreateInfo`) whose `p_code` is null or points to `code_size`
/// readable bytes, `m` be null or point to a readable u64, and `err` be null or a NUL-terminated string.
pub unsafe fn pn_pso_relay_note(
    r: i32,
    ci: *const c_void,
    m: *const c_void,
    err: *const c_char,
) -> i32 {
    if r != 0 || ci.is_null() || m.is_null() {
        return r;
    }
    // SAFETY: non-null and readable per contract (a VkShaderModuleCreateInfo and a VkShaderModule).
    let (ci, m) = unsafe { (*ci.cast::<PnPsoModuleInfo>(), *m.cast::<u64>()) };
    if m == 0 || ci.p_code.is_null() || ci.code_size < 20 {
        return r;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let (on, fold, clip_lower) = {
            let s = state();
            (s.on, s.fold, s.clip_lower)
        };
        if !on && fold == 0 && !clip_lower {
            return;
        }
        // SAFETY: non-null with `code_size` readable bytes per contract.
        let w = unsafe { core::slice::from_raw_parts(ci.p_code, ci.code_size / 4) };
        let mut shared_words: Option<Arc<[u32]>> = None;
        // (a compute module is never a pipeline stage here: not kept)
        let keep = if fold & FOLD_ALL != 0 {
            has_any_spec(w) && !has_model(w, MODEL_COMPUTE)
        } else {
            fold & FOLD_ALPHA != 0 && has_model(w, MODEL_FRAGMENT) && has_spec(w, SPEC_ALPHA_FUNC)
        };
        if keep {
            let words: Arc<[u32]> = Arc::from(w); // copied outside the lock
            if clip_lower {
                shared_words = Some(Arc::clone(&words));
            }
            let mut s = state();
            if let Some(old) = s.alpha_words.remove(&m) {
                s.alpha_words_total -= old.len();
            }
            let scale = if fold & FOLD_ALL != 0 { 2 } else { 1 };
            if s.alpha_words.len() < ALPHA_MAX_ENTRIES * scale
                && s.alpha_words_total + words.len() <= ALPHA_MAX_WORDS * scale
            {
                s.alpha_words_total += words.len();
                s.alpha_words.insert(m, words);
            } else {
                s.alpha_not_kept += 1;
                if s.alpha_not_kept == 1 {
                    use std::io::Write as _;
                    let _ = writeln!(
                        std::io::stderr(),
                        "[dm] shader: more modules with a specialization than kept ({} or {} MB): the later ones keep their specialization",
                        ALPHA_MAX_ENTRIES * scale,
                        (ALPHA_MAX_WORDS * scale * 4) >> 20
                    );
                }
            }
        }
        if on {
            let refused_vertex = !err.is_null()
                // SAFETY: non-null and NUL-terminated per contract.
                && unsafe { CStr::from_ptr(err) }.to_bytes().starts_with(VERTEX_REFUSAL);
            let vertex = refused_vertex && has_model(w, MODEL_VERTEX);
            if (vertex || has_model(w, MODEL_FRAGMENT)) && w.len() <= KEEP_MAX_WORDS {
                let words = match &shared_words {
                    Some(sw) => Arc::clone(sw),
                    None => {
                        let nw: Arc<[u32]> = Arc::from(w); // copied outside the lock
                        if clip_lower {
                            shared_words = Some(Arc::clone(&nw));
                        }
                        nw
                    }
                };
                state().keep(m, words, vertex);
            }
        }
        if clip_lower {
            let is_clip_vs =
                has_model(w, MODEL_VERTEX) && crate::clip_dist::clip_dist_needs_lowering(w);
            let is_clip_fs = has_model(w, MODEL_FRAGMENT);
            if is_clip_vs || is_clip_fs {
                if w.len() > CLIP_MAX_WORDS {
                    let warn = state().clip_note_oversized();
                    if warn {
                        use std::io::Write as _;
                        let _ = writeln!(
                            std::io::stderr(),
                            "[dm] [RED] shader: oversized ClipDistance module skipped (>{} MB)",
                            CLIP_MAX_WORDS * 4 / (1 << 20)
                        );
                    }
                } else {
                    // Always retain in `clip_vs`/`clip_fs` (sharing the `Arc` when already built for fold/kept)
                    // so `s.kept` eviction never drops a needed fragment module out from under `clip_lower`.
                    let mut drop_warn = false;
                    if is_clip_vs {
                        let words = match &shared_words {
                            Some(sw) => Arc::clone(sw),
                            None => {
                                let nw: Arc<[u32]> = Arc::from(w);
                                shared_words = Some(Arc::clone(&nw));
                                nw
                            }
                        };
                        drop_warn |= state().clip_keep(m, words, true);
                    }
                    if is_clip_fs {
                        let words = match shared_words {
                            Some(sw) => sw,
                            None => Arc::from(w),
                        };
                        drop_warn |= state().clip_keep(m, words, false);
                    }
                    if drop_warn {
                        use std::io::Write as _;
                        let _ = writeln!(
                            std::io::stderr(),
                            "[dm] [RED] shader: ClipDistance cache exceeded {CLIP_MAX_ENTRIES} entries or {} MB; evicting oldest entries",
                            CLIP_MAX_WORDS * 4 / (1 << 20)
                        );
                    }
                }
            }
        }
    }));
    r
}

/// C ABI at pipeline build, over its `n` stages. With the fold on and relay off, a stage whose module's words are kept
/// takes the module with its specialization folded in and no specialization: with `DM_VK_ALPHA_FREEZE` the pixel stage
/// of a pipeline with the alpha test on (`alpha_func` > 0), with `DM_VK_SPEC_FOLD` every stage given a
/// VkSpecializationInfo (its 4-byte values). When the pixel stage was folded (late depth tests), nothing else changes
/// (returns 0). Otherwise the pixel stage takes
/// the twin rule's module; then a pipeline
/// of exactly a vertex and a pixel stage (no tessellation, geometry, task or mesh) whose vertex words and pixel words
/// (of the early module, when the twin was picked) are kept gets the relay modules in both stages, made on its first
/// pipeline and reused (keyed by the vertex module, the early pixel module and whether its tests stay late). Returns
/// 1 when a relay was applied, 0 when not (relay off, words not kept, or the pair refused: no plan, a rewrite
/// refused or a module not made; remembered and counted once), -1 on a null `st` or a panic.
///
/// # Safety
/// `st` must be null or point to `n` writable `PnPsoStageInfo`.
pub unsafe fn pn_pso_stages_pick(
    st: *mut PnPsoStageInfo,
    n: u32,
    a2c: i32,
    alpha_func: i32,
) -> i32 {
    if st.is_null() {
        return -1;
    }
    // SAFETY: non-null with `n` writable stages per contract.
    let st = unsafe { core::slice::from_raw_parts_mut(st, n as usize) };
    catch_unwind(AssertUnwindSafe(|| stages_pick(st, a2c, alpha_func))).unwrap_or(-1)
}

/// Module `m` is being destroyed: its kept words are forgotten and every relay module and folded module made
/// from it is destroyed through the callback given to [`pn_pso_relay_init`].
pub fn pn_pso_relay_forget(m: u64) {
    if m == 0 {
        return;
    }
    let _ = catch_unwind(|| {
        let (gone, drop) = {
            let mut s = state();
            if let Some(k) = s.kept.remove(&m) {
                s.kept_words -= k.words.len();
            }
            if let Some(old) = s.alpha_words.remove(&m) {
                s.alpha_words_total -= old.len();
            }
            let folded: Vec<(u64, Vec<(u32, u32)>)> =
                s.alpha_made.keys().filter(|k| k.0 == m).cloned().collect();
            let mut gone_alpha = Vec::new();
            for k in folded {
                gone_alpha.extend(s.alpha_made.remove(&k));
            }
            let keys: Vec<RelayKey> = s
                .relays
                .keys()
                .filter(|k| k.0 == m || k.1 == m)
                .copied()
                .collect();
            let mut gone = Vec::new();
            for k in keys {
                if let Some(Relay::Made { vs, fs, .. }) = s.relays.remove(&k) {
                    gone.extend([vs, fs]);
                }
            }
            gone.extend(gone_alpha);
            let mut clip_forget = vec![m];
            if let Some(aliases) = s.clip_alias.remove(&m) {
                clip_forget.extend(aliases);
            }
            for &id in &clip_forget {
                if let Some(e) = s.clip_vs.remove(&id) {
                    s.clip_words_total = s.clip_words_total.saturating_sub(e.words.len());
                }
                if let Some(e) = s.clip_fs.remove(&id) {
                    s.clip_words_total = s.clip_words_total.saturating_sub(e.words.len());
                }
            }
            let clip_keys: Vec<(u64, u64)> = s
                .clip_pairs
                .keys()
                .filter(|k| clip_forget.contains(&k.0) || clip_forget.contains(&k.1))
                .copied()
                .collect();
            for k in clip_keys {
                if let Some(Some((vs, fs))) = s.clip_pairs.remove(&k) {
                    gone.extend([vs, fs]);
                }
            }
            (gone, s.drop)
        };
        if let Some(drop) = drop {
            for h in gone {
                // SAFETY: made by the init's `make`, now in no cache entry.
                unsafe { drop(h) };
            }
        }
    });
}

/// The relay's counts as text (empty when nothing was kept).
fn summary_text() -> String {
    let s = state();
    if s.kept_vertex + s.kept_pixel == 0 {
        return String::new();
    }
    let mut l = format!(
        "texture pool relay: {} pipelines relayed ({} vertex modules kept, {} pixel modules kept",
        s.relayed, s.kept_vertex, s.kept_pixel
    );
    if s.dropped > 0 {
        l.push_str(&format!(", {} dropped over the limit", s.dropped));
    }
    l.push_str(&format!("), {} refused", s.refused));
    if !s.first_reason.is_empty() {
        l.push_str(&format!(" (first reason: {})", s.first_reason));
    }
    l
}

/// The relay's counts for the replay's pipeline summary line (pn_pso_relay_line): "; texture pool relay: ...",
/// or nothing when nothing was kept.
fn relay_summary() -> String {
    let t = catch_unwind(summary_text).unwrap_or_default();
    if t.is_empty() { t } else { format!("; {t}") }
}

/// C ABI: the relay's counts as one line for the log into `out` (`n` bytes, NUL-terminated, cut to fit); empty when
/// nothing was kept. Returns the length written.
///
/// # Safety
/// `out` must be null or point to `n` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_relay_line(out: *mut c_char, n: usize) -> usize {
    if out.is_null() || n == 0 {
        return 0;
    }
    let line = relay_summary();
    let k = line.len().min(n - 1);
    // SAFETY: `out` has room for `n` > `k` bytes.
    unsafe {
        core::ptr::copy_nonoverlapping(line.as_ptr(), out.cast::<u8>(), k);
        *out.add(k) = 0;
    }
    k
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static TEST_LOCK: Mutex<()> = Mutex::new(());
    type TestMadeList = Vec<(u64, Vec<u32>)>;
    static TEST_MADE: LazyLock<Mutex<TestMadeList>> = LazyLock::new(Default::default);
    static TEST_DROPPED: LazyLock<Mutex<Vec<u64>>> = LazyLock::new(Default::default);
    static TEST_NEXT: AtomicU64 = AtomicU64::new(0x9000_0000);
    static TEST_FAIL_AT: AtomicU64 = AtomicU64::new(0);
    static TEST_CALL_SEQ: AtomicU64 = AtomicU64::new(0);

    unsafe extern "C" fn stub_make(w: *const u32, nw: usize, out: *mut u64) -> i32 {
        let seq = TEST_CALL_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        let fail_at = TEST_FAIL_AT.load(Ordering::SeqCst);
        if fail_at != 0 && seq == fail_at {
            return -3;
        }
        let h = TEST_NEXT.fetch_add(1, Ordering::SeqCst);
        // SAFETY: caller provides `nw` readable words and a writable `u64`.
        let words = unsafe { core::slice::from_raw_parts(w, nw) }.to_vec();
        TEST_MADE.lock().unwrap().push((h, words));
        // SAFETY: as above.
        unsafe { *out = h };
        0
    }

    unsafe extern "C" fn stub_drop(m: u64) {
        TEST_DROPPED.lock().unwrap().push(m);
    }

    fn setup(pfb_flags: u32, fold: i32) -> MutexGuard<'static, ()> {
        let g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        pn_pso_relay_init(0, pfb_flags, 64, 64, Some(stub_make), Some(stub_drop), fold);
        TEST_MADE.lock().unwrap().clear();
        TEST_DROPPED.lock().unwrap().clear();
        TEST_FAIL_AT.store(0, Ordering::SeqCst);
        TEST_CALL_SEQ.store(0, Ordering::SeqCst);
        g
    }

    fn ins(op: u32, a: &[u32]) -> Vec<u32> {
        let mut v = Vec::with_capacity(1 + a.len());
        v.push((((1 + a.len()) as u32) << 16) | op);
        v.extend_from_slice(a);
        v
    }

    fn note_mod(m: u64, w: &[u32]) {
        let ci = PnPsoModuleInfo {
            s_type: 16,
            p_next: core::ptr::null(),
            flags: 0,
            code_size: w.len() * 4,
            p_code: w.as_ptr(),
        };
        // SAFETY: `ci` and `m` remain valid for the duration of the call.
        assert_eq!(
            unsafe {
                pn_pso_relay_note(
                    0,
                    core::ptr::from_ref(&ci).cast(),
                    core::ptr::from_ref(&m).cast(),
                    core::ptr::null(),
                )
            },
            0
        );
    }

    fn stage(stage: u32, module: u64) -> PnPsoStageInfo {
        PnPsoStageInfo {
            s_type: 18,
            p_next: core::ptr::null(),
            flags: 0,
            stage,
            module,
            p_name: c"main".as_ptr(),
            p_spec: core::ptr::null(),
        }
    }

    fn count_op(w: &[u32], want: u32) -> usize {
        let mut i = 5;
        let mut n = 0;
        while i < w.len() {
            let op = w[i] & 0xffff;
            let len = (w[i] >> 16) as usize;
            if len == 0 || i + len > w.len() {
                break;
            }
            n += usize::from(op == want);
            i += len;
        }
        n
    }

    fn has_exec_mode(w: &[u32], mode: u32) -> bool {
        let mut i = 5;
        while i < w.len() {
            let op = w[i] & 0xffff;
            let len = (w[i] >> 16) as usize;
            if len == 0 || i + len > w.len() {
                break;
            }
            if op == 16 && len >= 3 && w[i + 2] == mode {
                return true;
            }
            i += len;
        }
        false
    }

    fn has_set_binding(w: &[u32], set: u32, binding: u32) -> bool {
        let mut sets = Vec::new();
        let mut binds = Vec::new();
        let mut i = 5;
        while i < w.len() {
            let op = w[i] & 0xffff;
            let len = (w[i] >> 16) as usize;
            if len == 0 || i + len > w.len() {
                break;
            }
            if op == OP_DECORATE && len >= 4 && w[i + 2] == 34 && w[i + 3] == set {
                sets.push(w[i + 1]);
            } else if op == OP_DECORATE && len >= 4 && w[i + 2] == 33 && w[i + 3] == binding {
                binds.push(w[i + 1]);
            }
            i += len;
        }
        sets.iter().any(|id| binds.contains(id))
    }

    fn has_shared_loc(vs: &[u32], fs: &[u32]) -> bool {
        let locs = |w: &[u32]| {
            let mut out = Vec::new();
            let mut i = 5;
            while i < w.len() {
                let op = w[i] & 0xffff;
                let len = (w[i] >> 16) as usize;
                if len == 0 || i + len > w.len() {
                    break;
                }
                if op == OP_DECORATE && len >= 4 && w[i + 2] == 30 {
                    out.push(w[i + 3]);
                }
                i += len;
            }
            out
        };
        let v = locs(vs);
        let f = locs(fs);
        v.iter().any(|loc| f.contains(loc))
    }

    fn note_mod_err(m: u64, w: &[u32], err: &str) {
        let ci = PnPsoModuleInfo {
            s_type: 16,
            p_next: core::ptr::null(),
            flags: 0,
            code_size: w.len() * 4,
            p_code: w.as_ptr(),
        };
        let c_err = std::ffi::CString::new(err).unwrap();
        // SAFETY: `ci`, `m`, and `c_err` remain valid for the duration of the call.
        assert_eq!(
            unsafe {
                pn_pso_relay_note(
                    0,
                    core::ptr::from_ref(&ci).cast(),
                    core::ptr::from_ref(&m).cast(),
                    c_err.as_ptr(),
                )
            },
            0
        );
    }

    /// Vertex shader with `BuiltIn ClipDistance` output, a texture-pool read, and optional `SpecId 0`.
    fn clip_pool_vs_opt(with_spec: bool, relay_ready: bool) -> Vec<u32> {
        let mut w = vec![0x0723_0203, 0x0001_0300, 0, 40, 0];
        w.extend(ins(17, &[1])); // Shader
        w.extend(ins(17, &[32])); // ClipDistance
        w.extend(ins(14, &[0, 1])); // MemoryModel
        w.extend(ins(15, &[MODEL_VERTEX, 4, 0x6e69_616d, 0, 14]));
        w.extend(ins(OP_DECORATE, &[10, 34, POOL_SET]));
        w.extend(ins(OP_DECORATE, &[10, 33, POOL_TEX_BINDING]));
        w.extend(ins(OP_DECORATE, &[14, 11, 3])); // BuiltIn ClipDistance
        if with_spec {
            w.extend(ins(OP_DECORATE, &[17, DEC_SPEC_ID, 0]));
        }
        w.extend(ins(19, &[2])); // void
        w.extend(ins(33, &[3, 2])); // fn() -> void
        w.extend(ins(21, &[5, 32, 0])); // u32
        w.extend(ins(22, &[6, 32])); // f32
        w.extend(ins(25, &[7, 6, 1, 0, 0, 0, 1, 0])); // image2D
        w.extend(ins(29, &[8, 7])); // RuntimeArray<image2D>
        w.extend(ins(32, &[9, 0, 8])); // ptr UniformConstant RuntimeArray<image2D>
        w.extend(ins(32, &[11, 0, 7])); // ptr UniformConstant image2D
        w.extend(ins(32, &[13, 3, 6])); // ptr Output f32
        w.extend(ins(43, &[5, 15, 7])); // const u32 7
        if with_spec {
            w.extend(ins(20, &[16])); // bool
            w.extend(ins(49, &[16, 17])); // SpecConstantFalse %17
        }
        if relay_ready {
            w.extend(ins(23, &[25, 5, 4])); // uvec4
            w.extend(ins(32, &[26, 3, 5])); // ptr Output u32
        }
        w.extend(ins(59, &[9, 10, 0])); // var pool
        w.extend(ins(59, &[13, 14, 3])); // var clip_out
        w.extend(ins(OP_FUNCTION, &[2, 4, 0, 3]));
        w.extend(ins(248, &[20]));
        w.extend(ins(65, &[11, 21, 10, 15])); // OpAccessChain pool[7]
        w.extend(ins(61, &[7, 22, 21])); // OpLoad
        w.extend(ins(253, &[]));
        w.extend(ins(56, &[]));
        w
    }

    fn clip_pool_vs() -> Vec<u32> {
        clip_pool_vs_opt(false, false)
    }

    /// Fragment shader with one texture-pool read (set 1 binding 0); optionally adds `SpecId 1` (`SPEC_ALPHA_FUNC`),
    /// an `OpDPdx` implicit derivative, and/or an original `OpKill` before `OpDPdx`.
    fn clip_pool_fs_opt(with_alpha_spec: bool, with_dpdx: bool, with_orig_kill: bool) -> Vec<u32> {
        let mut w = vec![0x0723_0203, 0x0001_0300, 0, 40, 0];
        w.extend(ins(17, &[1])); // Shader
        w.extend(ins(14, &[0, 1])); // MemoryModel
        w.extend(ins(15, &[MODEL_FRAGMENT, 4, 0x6e69_616d, 0]));
        w.extend(ins(OP_DECORATE, &[10, 34, POOL_SET]));
        w.extend(ins(OP_DECORATE, &[10, 33, POOL_TEX_BINDING]));
        if with_alpha_spec {
            w.extend(ins(OP_DECORATE, &[16, DEC_SPEC_ID, SPEC_ALPHA_FUNC]));
        }
        w.extend(ins(19, &[2])); // void
        w.extend(ins(33, &[3, 2])); // fn() -> void
        w.extend(ins(21, &[5, 32, 0])); // u32
        w.extend(ins(22, &[6, 32])); // f32
        w.extend(ins(25, &[7, 6, 1, 0, 0, 0, 1, 0])); // image2D
        w.extend(ins(29, &[8, 7])); // RuntimeArray<image2D>
        w.extend(ins(32, &[9, 0, 8])); // ptr UniformConstant RuntimeArray<image2D>
        w.extend(ins(32, &[11, 0, 7])); // ptr UniformConstant image2D
        w.extend(ins(43, &[5, 15, 7])); // const u32 7
        if with_alpha_spec {
            w.extend(ins(50, &[5, 16, 0])); // SpecConstant u32 %16 = 0
        }
        if with_dpdx {
            w.extend(ins(43, &[6, 17, 0x3f80_0000])); // const f32 1.0
        }
        w.extend(ins(59, &[9, 10, 0])); // var pool
        w.extend(ins(OP_FUNCTION, &[2, 4, 0, 3]));
        w.extend(ins(248, &[20]));
        if with_orig_kill {
            w.extend(ins(252, &[])); // OpKill before OpDPdx
        }
        w.extend(ins(65, &[11, 21, 10, 15])); // OpAccessChain pool[7]
        w.extend(ins(61, &[7, 22, 21])); // OpLoad
        if with_dpdx {
            w.extend(ins(207, &[6, 23, 17])); // OpDPdx
        }
        w.extend(ins(253, &[]));
        w.extend(ins(56, &[]));
        w
    }

    fn clip_pool_fs(with_alpha_spec: bool, with_dpdx: bool) -> Vec<u32> {
        clip_pool_fs_opt(with_alpha_spec, with_dpdx, false)
    }

    fn made_words(h: u64) -> Vec<u32> {
        TEST_MADE
            .lock()
            .unwrap()
            .iter()
            .find(|(m, _)| *m == h)
            .map(|(_, w)| w.clone())
            .unwrap()
    }

    #[test]
    fn clip_for_non_late_fs_reapplies_pool_fb_without_early() {
        let _g = setup(PN_PSO_PFB_EARLY, PN_PSO_INIT_CLIP_DIST);
        let (vs, fs) = (0x91_0001, 0x91_0002);
        note_mod(vs, &clip_pool_vs());
        note_mod(fs, &clip_pool_fs(true, false));

        let mut st = [stage(STAGE_VERTEX, vs), stage(STAGE_FRAGMENT, fs)];
        assert_eq!(stages_pick(&mut st, 0, 0), 0);
        assert_ne!(st[0].module, vs);
        assert_ne!(st[1].module, fs);

        let (vm, fm) = (st[0].module, st[1].module);
        let vs_w = made_words(vm);
        let fs_w = made_words(fm);
        assert_eq!(crate::clip_dist::clip_dist_scan(&vs_w), 0);
        assert!(has_shared_loc(&vs_w, &fs_w));
        assert_eq!(count_op(&vs_w, 241), 0, "VS lacks PN_PSO_PFB_VTX_STORES");
        assert!(has_set_binding(&fs_w, POOL_FB_SET, POOL_FB_BINDING));
        assert_eq!(
            count_op(&fs_w, 241),
            1,
            "FS must get pool_fb atomic OR once"
        );
        assert!(
            !has_exec_mode(&fs_w, 9),
            "ClipDistance-lowered FS injects OpKill and must never emit EarlyFragmentTests"
        );

        pn_pso_relay_forget(vs);
        assert_eq!(*TEST_DROPPED.lock().unwrap(), vec![vm, fm]);
        pn_pso_relay_forget(fs);
    }

    #[test]
    fn clip_for_late_twin_fs_reapplies_pool_fb_without_early() {
        let _g = setup(PN_PSO_PFB_EARLY, PN_PSO_INIT_CLIP_DIST);
        let (vs, fs, late) = (0x92_0001, 0x92_0002, 0x92_0102);
        note_mod(vs, &clip_pool_vs());
        note_mod(fs, &clip_pool_fs(true, false));
        pn_pso_twin_add(fs, late, 1);

        let mut st = [stage(STAGE_VERTEX, vs), stage(STAGE_FRAGMENT, fs)];
        assert_eq!(stages_pick(&mut st, 1, 0), 0); // a2c picks late twin
        let (vm, fm) = (st[0].module, st[1].module);
        let vs_w = made_words(vm);
        let fs_w = made_words(fm);
        assert_eq!(crate::clip_dist::clip_dist_scan(&vs_w), 0);
        assert!(has_shared_loc(&vs_w, &fs_w));
        assert!(has_set_binding(&fs_w, POOL_FB_SET, POOL_FB_BINDING));
        assert_eq!(
            count_op(&fs_w, 241),
            1,
            "late-twin FS must get pool_fb once"
        );
        assert!(
            !has_exec_mode(&fs_w, 9),
            "late-twin FS must mask out PN_PSO_PFB_EARLY"
        );

        pn_pso_twin_take(fs);
        pn_pso_relay_forget(fs);
        assert_eq!(*TEST_DROPPED.lock().unwrap(), vec![vm, fm]);
        pn_pso_relay_forget(vs);
    }

    #[test]
    fn clip_for_vs_reapplies_pool_fb_when_vtx_stores_enabled() {
        let _g = setup(
            PN_PSO_PFB_VTX_STORES | PN_PSO_PFB_EARLY,
            PN_PSO_INIT_CLIP_DIST,
        );
        let (vs, fs) = (0x93_0001, 0x93_0002);
        note_mod(vs, &clip_pool_vs());
        note_mod(fs, &clip_pool_fs(false, false));

        let mut st = [stage(STAGE_VERTEX, vs), stage(STAGE_FRAGMENT, fs)];
        assert_eq!(stages_pick(&mut st, 0, 0), 0);
        let (vm, fm) = (st[0].module, st[1].module);
        let vs_w = made_words(vm);
        let fs_w = made_words(fm);
        assert_eq!(crate::clip_dist::clip_dist_scan(&vs_w), 0);
        assert!(has_shared_loc(&vs_w, &fs_w));
        assert!(has_set_binding(&vs_w, POOL_FB_SET, POOL_FB_BINDING));
        assert_eq!(
            count_op(&vs_w, 241),
            1,
            "VS must get pool_fb atomic OR once"
        );
        assert!(has_set_binding(&fs_w, POOL_FB_SET, POOL_FB_BINDING));
        assert_eq!(
            count_op(&fs_w, 241),
            1,
            "FS must get pool_fb atomic OR once"
        );

        pn_pso_relay_forget(vs);
        assert_eq!(*TEST_DROPPED.lock().unwrap(), vec![vm, fm]);
        pn_pso_relay_forget(fs);
    }

    #[test]
    fn clip_for_pfb_flags_zero_leaves_lowered_spirv_uninstrumented() {
        let _g = setup(0, PN_PSO_INIT_CLIP_DIST);
        let (vs, fs) = (0x94_0001, 0x94_0002);
        note_mod(vs, &clip_pool_vs());
        note_mod(fs, &clip_pool_fs(true, false));

        let mut st = [stage(STAGE_VERTEX, vs), stage(STAGE_FRAGMENT, fs)];
        assert_eq!(stages_pick(&mut st, 0, 0), 0);
        let vs_w = made_words(st[0].module);
        let fs_w = made_words(st[1].module);
        assert_eq!(crate::clip_dist::clip_dist_scan(&vs_w), 0);
        assert!(has_shared_loc(&vs_w, &fs_w));
        assert_eq!(count_op(&vs_w, 241), 0);
        assert_eq!(count_op(&fs_w, 241), 0);
        assert!(!has_set_binding(&vs_w, POOL_FB_SET, POOL_FB_BINDING));
        assert!(!has_set_binding(&fs_w, POOL_FB_SET, POOL_FB_BINDING));

        pn_pso_relay_forget(vs);
        pn_pso_relay_forget(fs);
    }

    #[test]
    fn clip_for_folded_fs_does_not_double_apply_pool_fb_and_demote_runs_via_make_module() {
        let _g = setup(
            PN_PSO_PFB_EARLY,
            FOLD_ALPHA | PN_PSO_INIT_CLIP_DIST | PN_PSO_INIT_DEMOTE_KILL,
        );
        let (vs, fs) = (0x95_0001, 0x95_0002);
        note_mod(vs, &clip_pool_vs());
        note_mod(fs, &clip_pool_fs(true, true));

        let mut st = [stage(STAGE_VERTEX, vs), stage(STAGE_FRAGMENT, fs)];
        assert_eq!(stages_pick(&mut st, 0, 5), 0);
        let (vm, fm) = (st[0].module, st[1].module);
        let vs_w = made_words(vm);
        let fs_w = made_words(fm);
        assert_eq!(crate::clip_dist::clip_dist_scan(&vs_w), 0);
        assert!(has_shared_loc(&vs_w, &fs_w));
        assert!(has_set_binding(&fs_w, POOL_FB_SET, POOL_FB_BINDING));
        assert_eq!(
            count_op(&fs_w, 241),
            1,
            "folded FS must have pool_fb applied once, not doubled"
        );
        assert!(
            !has_exec_mode(&fs_w, 9),
            "ClipDistance-lowered folded FS must not emit EarlyFragmentTests"
        );
        assert!(
            count_op(&fs_w, 5380) >= 1,
            "make_module must lower early OpKill from ClipDistance to OpDemoteToHelperInvocation"
        );

        pn_pso_relay_forget(fs);
        let dropped = TEST_DROPPED.lock().unwrap().clone();
        assert!(dropped.contains(&vm) && dropped.contains(&fm));
        pn_pso_relay_forget(vs);
    }

    #[test]
    fn clip_for_make_fm_failure_drops_vm() {
        let _g = setup(PN_PSO_PFB_EARLY, PN_PSO_INIT_CLIP_DIST);
        let (vs, fs) = (0x96_0001, 0x96_0002);
        note_mod(vs, &clip_pool_vs());
        note_mod(fs, &clip_pool_fs(false, false));

        TEST_FAIL_AT.store(2, Ordering::SeqCst); // vm succeeds (1), fm fails (2)
        let mut st = [stage(STAGE_VERTEX, vs), stage(STAGE_FRAGMENT, fs)];
        assert_eq!(stages_pick(&mut st, 0, 0), 0);
        assert_eq!((st[0].module, st[1].module), (vs, fs));
        let made = TEST_MADE.lock().unwrap().clone();
        assert_eq!(made.len(), 1);
        assert_eq!(*TEST_DROPPED.lock().unwrap(), vec![made[0].0]);

        pn_pso_relay_forget(vs);
        pn_pso_relay_forget(fs);
    }

    #[test]
    fn clip_for_folded_vs_with_vtx_stores_does_not_double_apply_pool_fb() {
        let _g = setup(
            PN_PSO_PFB_VTX_STORES | PN_PSO_PFB_EARLY,
            FOLD_ALL | PN_PSO_INIT_CLIP_DIST,
        );
        let (vs, fs) = (0x97_0001, 0x97_0002);
        note_mod(vs, &clip_pool_vs_opt(true, false));
        note_mod(fs, &clip_pool_fs(false, false));

        let on: u32 = 1;
        let entry = SpecEntry {
            id: 0,
            offset: 0,
            size: 4,
        };
        let info = SpecInfo {
            count: 1,
            entries: &entry,
            data_size: 4,
            data: core::ptr::from_ref(&on).cast(),
        };
        let mut st = [stage(STAGE_VERTEX, vs), stage(STAGE_FRAGMENT, fs)];
        st[0].p_spec = core::ptr::from_ref(&info).cast();
        assert_eq!(stages_pick(&mut st, 0, 0), 0);
        let (vm, fm) = (st[0].module, st[1].module);
        let vs_w = made_words(vm);
        let fs_w = made_words(fm);
        assert_eq!(crate::clip_dist::clip_dist_scan(&vs_w), 0);
        assert_eq!(
            count_op(&vs_w, 49),
            0,
            "VS SpecConstantFalse must stay folded"
        );
        assert!(has_shared_loc(&vs_w, &fs_w));
        assert!(has_set_binding(&vs_w, POOL_FB_SET, POOL_FB_BINDING));
        assert_eq!(
            count_op(&vs_w, 241),
            1,
            "folded VS must have pool_fb applied once, not doubled"
        );
        assert_eq!(count_op(&fs_w, 241), 1);

        pn_pso_relay_forget(vs);
        let dropped = TEST_DROPPED.lock().unwrap().clone();
        assert!(dropped.contains(&vm) && dropped.contains(&fm));
        pn_pso_relay_forget(fs);
    }

    #[test]
    fn clip_for_demote_lowers_original_and_injected_kills() {
        let _g = setup(
            PN_PSO_PFB_EARLY,
            PN_PSO_INIT_CLIP_DIST | PN_PSO_INIT_DEMOTE_KILL,
        );
        let (vs, fs) = (0x98_0001, 0x98_0002);
        note_mod(vs, &clip_pool_vs());
        note_mod(fs, &clip_pool_fs_opt(false, true, true));

        let mut st = [stage(STAGE_VERTEX, vs), stage(STAGE_FRAGMENT, fs)];
        assert_eq!(stages_pick(&mut st, 0, 0), 0);
        let vs_w = made_words(st[0].module);
        let fs_w = made_words(st[1].module);
        assert_eq!(crate::clip_dist::clip_dist_scan(&vs_w), 0);
        assert!(has_shared_loc(&vs_w, &fs_w));
        assert_eq!(count_op(&fs_w, 252), 0, "all early OpKill must be demoted");
        assert!(count_op(&fs_w, 5380) >= 2);
        assert_eq!(count_op(&fs_w, 241), 1);

        pn_pso_relay_forget(vs);
        pn_pso_relay_forget(fs);
    }

    #[test]
    fn relay_for_clip_lower_disables_early_fragment_tests() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        pn_pso_relay_init(
            1,
            PN_PSO_PFB_EARLY,
            64,
            64,
            Some(stub_make),
            Some(stub_drop),
            PN_PSO_INIT_CLIP_DIST,
        );
        TEST_MADE.lock().unwrap().clear();
        TEST_DROPPED.lock().unwrap().clear();
        TEST_FAIL_AT.store(0, Ordering::SeqCst);
        TEST_CALL_SEQ.store(0, Ordering::SeqCst);

        let (vs, fs) = (0x99_0001, 0x99_0002);
        note_mod_err(
            vs,
            &clip_pool_vs_opt(false, true),
            "a vertex-pipeline stage on a device without vertexPipelineStoresAndAtomics",
        );
        note_mod_err(fs, &clip_pool_fs(true, false), "");

        let mut st = [stage(STAGE_VERTEX, vs), stage(STAGE_FRAGMENT, fs)];
        assert_eq!(stages_pick(&mut st, 0, 0), 1);
        let vs_w = made_words(st[0].module);
        let fs_w = made_words(st[1].module);
        assert_eq!(crate::clip_dist::clip_dist_scan(&vs_w), 0);
        assert!(has_shared_loc(&vs_w, &fs_w));
        assert!(
            !has_exec_mode(&fs_w, 9),
            "relay pair with ClipDistance lowering must never emit EarlyFragmentTests"
        );
        assert!(count_op(&fs_w, 241) >= 1);

        pn_pso_relay_forget(vs);
        pn_pso_relay_forget(fs);
    }

    #[test]
    fn clip_for_per_vertex_with_unused_cull_distance_rewrites_and_caches() {
        let _g = setup(0, PN_PSO_INIT_CLIP_DIST);
        let vs_w = {
            let mut w = vec![0x0723_0203, 0x0001_0300, 0, 30, 0];
            w.extend(ins(17, &[1]));
            w.extend(ins(17, &[CAP_CLIP_DISTANCE]));
            w.extend(ins(17, &[CAP_CULL_DISTANCE]));
            w.extend(ins(14, &[0, 1]));
            w.extend(ins(15, &[MODEL_VERTEX, 4, 0x6e69_616d, 0, 12]));
            w.extend(ins(OP_MEMBER_DECORATE, &[10, 0, DEC_BUILTIN, BI_POSITION]));
            w.extend(ins(
                OP_MEMBER_DECORATE,
                &[10, 1, DEC_BUILTIN, BI_CLIP_DISTANCE],
            ));
            w.extend(ins(
                OP_MEMBER_DECORATE,
                &[10, 2, DEC_BUILTIN, BI_CULL_DISTANCE],
            ));
            w.extend(ins(19, &[1]));
            w.extend(ins(33, &[2, 1]));
            w.extend(ins(22, &[3, 32]));
            w.extend(ins(21, &[5, 32, 0]));
            w.extend(ins(43, &[5, 6, 1]));
            w.extend(ins(43, &[5, 7, 0]));
            w.extend(ins(43, &[3, 8, 0]));
            w.extend(ins(28, &[9, 3, 6]));
            w.extend(ins(30, &[10, 3, 9, 9]));
            w.extend(ins(32, &[11, 3, 10]));
            w.extend(ins(32, &[13, 3, 3]));
            w.extend(ins(59, &[11, 12, 3]));
            w.extend(ins(OP_FUNCTION, &[1, 4, 0, 2]));
            w.extend(ins(248, &[14]));
            w.extend(ins(65, &[13, 15, 12, 6, 7]));
            w.extend(ins(62, &[15, 8]));
            w.extend(ins(253, &[]));
            w.extend(ins(56, &[]));
            w
        };
        let fs_w = clip_pool_fs(false, false);
        let (vs, fs) = (0x9a_0001, 0x9a_0002);
        note_mod(vs, &vs_w);
        note_mod(fs, &fs_w);

        let mut st = [stage(STAGE_VERTEX, vs), stage(STAGE_FRAGMENT, fs)];
        assert_eq!(stages_pick(&mut st, 0, 0), 0);
        let (vm, fm) = (st[0].module, st[1].module);
        assert_ne!(vm, vs);
        assert_ne!(fm, fs);
        let out_vs = made_words(vm);
        let out_fs = made_words(fm);
        assert_eq!(crate::clip_dist::clip_dist_scan(&out_vs), 0);
        assert!(has_shared_loc(&out_vs, &out_fs));

        // Second pick hits cache and returns identical rewritten handles.
        let mut st2 = [stage(STAGE_VERTEX, vs), stage(STAGE_FRAGMENT, fs)];
        assert_eq!(stages_pick(&mut st2, 0, 0), 0);
        assert_eq!((st2[0].module, st2[1].module), (vm, fm));

        pn_pso_relay_forget(vs);
        pn_pso_relay_forget(fs);
    }
}
