// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The shader modules the replay's texture-pool feedback makes per pipeline, kept here for the C hook over
//! vkCreateShaderModule (`csm_pfb`, `engine/gfx/vk_android/vka_shader.c`) and the pipeline build (`vka_pso.c`).
//!
//! - Twins: a pixel module given EarlyFragmentTests has a late twin without them; pipelines whose tests must stay late
//!   (alpha to coverage, or the alpha test on when the twin's kind is 2) take the twin ([`pn_pso_twin_add`],
//!   [`pn_pso_twin_pick`], [`pn_pso_twin_take`]).
//! - Relay: on a device without vertexPipelineStoresAndAtomics a vertex module that reads the texture pool cannot
//!   report its reads. Its words and those of the pixel modules are kept as they came in ([`pn_pso_relay_note`]);
//!   at pipeline build a vertex and pixel pair gets two relay modules ([`crate::relay_vertex`],
//!   [`crate::relay_pixel`]) that pass the IDs through flat outputs and inputs, made once per pair through the
//!   caller's callback and reused ([`pn_pso_stages_pick`]); they are destroyed with either module
//!   ([`pn_pso_relay_forget`]).
//!
//! - Alpha test: a pixel module with the alpha test's specialization constant (`dm_alpha_func`) keeps its words
//!   ([`pn_pso_relay_note`]); a pipeline with the alpha test on takes, for its function, a module with that constant
//!   folded in ([`crate::spec_set`]) and no VkSpecializationInfo, made once per module and function
//!   ([`pn_pso_stages_pick`]). Mali's system driver ran Mario vs. Donkey Kong's alpha test as if the function were
//!   unset (never discarding) while the same module with the function as a plain constant discarded as Turnip did.
//!   With `DM_VK_SPEC_FOLD` every stage does so: a module with any SpecId keeps its words, and a stage given a
//!   VkSpecializationInfo takes the module with those values folded in (the vertex stages' GL depth constant too).
//!
//! All state is behind one lock; the rewrites and the callbacks run outside it.

use core::ffi::{CStr, c_char, c_void};
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use crate::{PN_PSO_PFB_EARLY, PoolFbArgs, relay_pixel, relay_plan, relay_vertex};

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

const MODEL_VERTEX: u32 = 0;
const MODEL_FRAGMENT: u32 = 4;
const OP_ENTRY_POINT: u32 = 15;
const OP_FUNCTION: u32 = 54;
const OP_DECORATE: u32 = 71;
const DEC_SPEC_ID: u32 = 1;
/// Modules, and their words, kept for the fold (the alpha test's pixel modules; with [`FOLD_ALL`] twice as many,
/// every module with a SpecId); past either, a module is not kept (its pipelines keep the specialization) and the log
/// says so once.
const ALPHA_MAX_ENTRIES: usize = 4096;
const ALPHA_MAX_WORDS: usize = (32 << 20) / 4;
const MODEL_COMPUTE: u32 = 5;
/// `fold` bits of [`pn_pso_relay_init`]: the alpha test's function (`DM_VK_ALPHA_FREEZE`), every stage's
/// specialization (`DM_VK_SPEC_FOLD`).
const FOLD_ALPHA: i32 = 1;
const FOLD_ALL: i32 = 2;
/// Not a fold: the init's bit 2 (value 4) for `DM_VK_POS_INVARIANT` ([`crate::pos_invariant`] in the pool feedback's
/// call, [`crate::pn_pso_pos_csm`] for the modules without it, and the modules the cache makes).
pub(crate) const POS_INVARIANT: i32 = 4;
/// Not a fold either: bit 3 (value 8) for `DM_VK_PRECISE_POS` ([`crate::precise_pos`], given as the bit above).
pub(crate) const PRECISE_POS: i32 = 8;
static VERTEX: AtomicI32 = AtomicI32::new(0);

/// The vertex-pipeline rewrites on ([`POS_INVARIANT`], [`PRECISE_POS`]; set by [`pn_pso_relay_init`]).
pub fn vertex_rewrites() -> i32 {
    VERTEX.load(Ordering::Relaxed)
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
        let v = unsafe { info.data.add(e.offset as usize).cast::<u32>().read_unaligned() };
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
    let (w, flags, make, drop) = {
        let s = state();
        if let Some(&fm) = s.alpha_made.get(&key) {
            return Some(fm);
        }
        // (with the relay on, the relay modules carry the pool reads: the specialization stays)
        let (true, false, Some(make), Some(drop)) = (s.fold != 0, s.on, s.make, s.drop) else {
            return None;
        };
        (s.alpha_words.get(&m)?.clone(), s.pfb_flags, make, drop)
    };
    let folded = crate::spec_fold(&w, &key.1, false)?;
    let words = if flags != 0 {
        let a = PoolFbArgs {
            set: POOL_SET,
            tex_binding: POOL_TEX_BINDING,
            fb_set: POOL_FB_SET,
            fb_binding: POOL_FB_BINDING,
            flags: if pixel { flags & !PN_PSO_PFB_EARLY } else { flags },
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
    let n = s.alpha_made.len() as u64;
    core::mem::drop(s);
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
    // (the callback passes by the module hook: its vertex-pipeline rewrites are given here)
    let inv = crate::pos_invariant::vertex_made(w);
    let w = inv.as_deref().unwrap_or(w);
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
    let (vw, fw, flags, max_locations, make, drop) = {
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
            make,
            drop,
        )
    };
    let built = (|| {
        let plan = relay_plan(&vw, &fw, POOL_SET, POOL_TEX_BINDING, max_locations)
            .ok_or("no plan (no pool read in the vertex module, or no free Location)")?;
        let v = relay_vertex(&vw, POOL_SET, POOL_TEX_BINDING, &plan)?;
        let a = PoolFbArgs {
            set: POOL_SET,
            tex_binding: POOL_TEX_BINDING,
            fb_set: POOL_FB_SET,
            fb_binding: POOL_FB_BINDING,
            flags,
            alpha_spec: SPEC_ALPHA_FUNC,
        };
        let p = relay_pixel(&fw, &a, &plan)?;
        let vm = make_module(make, &v)?;
        match make_module(make, &p.words) {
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

fn stages_pick(st: &mut [PnPsoStageInfo], a2c: i32, alpha_func: i32) -> i32 {
    let fold = state().fold;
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

/// C ABI: pixel module `early` has the twin `late` without EarlyFragmentTests; `kind` as [`crate::PoolFbOut::early`]
/// (1 right for every pipeline without alpha to coverage, 2 only with the alpha test off too). Null handles are
/// ignored; a second twin for the same module replaces the first.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_twin_add(early: u64, late: u64, kind: i32) {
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

/// C ABI: the module a pipeline takes for pixel module `m`: its late twin when it has one and the pipeline has alpha
/// to coverage (`a2c`), or the alpha test on (`alpha_func`) and the twin's kind is 2; else `m`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_twin_pick(m: u64, a2c: i32, alpha_func: i32) -> u64 {
    if m == 0 {
        return 0;
    }
    catch_unwind(|| state().twin_pick(m, a2c, alpha_func)).unwrap_or(m)
}

/// C ABI: module `m` is being destroyed: its late twin (0 when none), forgotten here, for the caller to destroy.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_twin_take(m: u64) -> u64 {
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

/// C ABI, once when the hook is installed: relay `on` (else nothing is kept and no relay is made; twins work either
/// way), the pool feedback flags ([`crate::PN_PSO_PFB_EARLY`]) the relay pixel modules are made with, the Locations
/// the vertex outputs and pixel inputs allow, the callbacks that make and destroy modules, and `fold` (bit 0
/// `DM_VK_ALPHA_FREEZE`: alpha-tested pipelines take pixel modules with the function folded in; bit 1
/// `DM_VK_SPEC_FOLD`: every stage takes its module with its specialization folded in; bit 2 `DM_VK_POS_INVARIANT`:
/// position outputs made `Invariant`, [`crate::pos_invariant`]; bit 3 `DM_VK_PRECISE_POS`: vertex-pipeline float
/// arithmetic NoContraction, [`crate::precise_pos`]). Relay and the fold stay off without both callbacks.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_relay_init(
    relay: i32,
    pfb_flags: u32,
    max_vertex_out_components: u32,
    max_fragment_in_components: u32,
    make: PnPsoMakeModuleFn,
    drop: PnPsoDropModuleFn,
    fold: i32,
) {
    VERTEX.store(fold & (POS_INVARIANT | PRECISE_POS), Ordering::Relaxed);
    let _ = catch_unwind(|| {
        let mut s = state();
        s.fold = if make.is_some() && drop.is_some() { fold & (FOLD_ALPHA | FOLD_ALL) } else { 0 };
        // on only with DM_VK_POOL_RELAY, the pool feedback on, and a device whose vertex stages cannot report themselves
        s.on = relay != 0
            && pfb_flags != 0
            && pfb_flags & crate::PN_PSO_PFB_VTX_STORES == 0
            && make.is_some()
            && drop.is_some();
        s.pfb_flags = pfb_flags;
        s.max_locations = max_vertex_out_components.min(max_fragment_in_components) / 4;
        s.make = make;
        s.drop = drop;
    });
}

/// C ABI around the driver's vkCreateShaderModule: returns its result `r` unchanged and, with `r` 0 and module `*m`
/// made, keeps the words of `ci` (as they came in, before the pool feedback rewrite): with relay on, for a relay, as a
/// vertex module when `err` (the pool feedback's refusal, NUL-terminated, may be null or empty) says it is a
/// vertex-pipeline stage on a device without vertex stores and the module has a Vertex entry point, as a pixel module
/// when it has a Fragment entry point; for the fold, a pixel module with the alpha test's SpecId (`DM_VK_ALPHA_FREEZE`)
/// or, with `DM_VK_SPEC_FOLD`, any module but a compute one with a SpecId. Other modules are not kept.
///
/// # Safety
/// `ci` must be null or point to a readable `PnPsoModuleInfo` (a `VkShaderModuleCreateInfo`) whose `p_code` is null or points to `code_size`
/// readable bytes, `m` be null or point to a readable u64, and `err` be null or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_relay_note(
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
        let (on, fold) = {
            let s = state();
            (s.on, s.fold)
        };
        if !on && fold == 0 {
            return;
        }
        // SAFETY: non-null with `code_size` readable bytes per contract.
        let w = unsafe { core::slice::from_raw_parts(ci.p_code, ci.code_size / 4) };
        // (a compute module is never a pipeline stage here: not kept)
        let keep = if fold & FOLD_ALL != 0 {
            has_any_spec(w) && !has_model(w, MODEL_COMPUTE)
        } else {
            fold & FOLD_ALPHA != 0 && has_model(w, MODEL_FRAGMENT) && has_spec(w, SPEC_ALPHA_FUNC)
        };
        if keep {
            let words: Arc<[u32]> = Arc::from(w); // copied outside the lock
            let mut s = state();
            if let Some(old) = s.alpha_words.remove(&m) {
                s.alpha_words_total -= old.len();
            }
            let scale = if fold & FOLD_ALL != 0 { 2 } else { 1 };
            if s.alpha_words.len() < ALPHA_MAX_ENTRIES * scale && s.alpha_words_total + words.len() <= ALPHA_MAX_WORDS * scale {
                s.alpha_words_total += words.len();
                s.alpha_words.insert(m, words);
            } else {
                s.alpha_not_kept += 1;
                if s.alpha_not_kept == 1 {
                    use std::io::Write as _;
                    let _ = writeln!(
                        std::io::stderr(),
                        "[dm] [RED] shader: more modules with a specialization than kept ({} or {} MB): the later ones keep their specialization",
                        ALPHA_MAX_ENTRIES * scale,
                        32 * scale
                    );
                }
            }
        }
        if !on {
            return;
        }
        let refused_vertex = !err.is_null()
            // SAFETY: non-null and NUL-terminated per contract.
            && unsafe { CStr::from_ptr(err) }.to_bytes().starts_with(VERTEX_REFUSAL);
        let vertex = refused_vertex && has_model(w, MODEL_VERTEX);
        if (vertex || has_model(w, MODEL_FRAGMENT)) && w.len() <= KEEP_MAX_WORDS {
            let words: Arc<[u32]> = Arc::from(w); // copied outside the lock
            state().keep(m, words, vertex);
        }
    }));
    r
}

/// C ABI at pipeline build, over its `n` stages. With the fold on and relay off, a stage whose module's words are kept
/// takes the module with its specialization folded in and no specialization: with `DM_VK_ALPHA_FREEZE` the pixel stage
/// of a pipeline with the alpha test on (`alpha_func` > 0), with `DM_VK_SPEC_FOLD` every stage given a
/// VkSpecializationInfo (its 4-byte values). When the pixel stage was folded (late depth tests), nothing else changes
/// (returns 0). Otherwise the pixel stage takes
/// [`pn_pso_twin_pick`]'s module; then a pipeline
/// of exactly a vertex and a pixel stage (no tessellation, geometry, task or mesh) whose vertex words and pixel words
/// (of the early module, when the twin was picked) are kept gets the relay modules in both stages, made on its first
/// pipeline and reused (keyed by the vertex module, the early pixel module and whether its tests stay late). Returns
/// 1 when a relay was applied, 0 when not (relay off, words not kept, or the pair refused: no plan, a rewrite
/// refused or a module not made; remembered and counted once), -1 on a null `st` or a panic.
///
/// # Safety
/// `st` must be null or point to `n` writable `PnPsoStageInfo`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_stages_pick(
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

/// C ABI: module `m` is being destroyed: its kept words are forgotten and every relay module and folded module made
/// from it is destroyed through the callback given to [`pn_pso_relay_init`].
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_relay_forget(m: u64) {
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
            let folded: Vec<(u64, Vec<(u32, u32)>)> = s.alpha_made.keys().filter(|k| k.0 == m).cloned().collect();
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

/// The relay's counts for the replay's pipeline summary line (pn_pso_shadow_line): "; texture pool relay: ...",
/// or nothing when nothing was kept.
pub(crate) fn relay_summary() -> String {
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
    let line = catch_unwind(summary_text).unwrap_or_default();
    let k = line.len().min(n - 1);
    // SAFETY: `out` has room for `n` > `k` bytes.
    unsafe {
        core::ptr::copy_nonoverlapping(line.as_ptr(), out.cast::<u8>(), k);
        *out.add(k) = 0;
    }
    k
}
