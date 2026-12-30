// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a pixel shader's module does that the pass planner must know (rt-rendergraph's `PnRgProgramFacts`, ABI 1.3):
//! whether it can discard, writes the sample mask or the depth, and reads memory of no fixed size. Scanned when the
//! replay reads a shader's module, kept by shader key with a hash of the words (the same words are not read again);
//! the planner's C bridge reads it per bind.
//! A shader never scanned is unknown, which the planner takes conservatively.

use crate::fast_hash::{FastMap as HashMap, FastSet as HashSet};
use crate::spv::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// SpecId of the synthetic alpha test's function (`DMSH_VK_SPEC_ALPHA_FUNC`).
const SPEC_ALPHA_FUNC: u32 = 1;

/// Bit of [`PnPsoFsFacts::unbounded_reads`]: a buffer of no fixed size (a storage buffer ending in a runtime array,
/// or memory by device address).
pub const PN_PSO_UNBOUNDED_BUFFER: u8 = 1;
/// Bit of [`PnPsoFsFacts::unbounded_reads`]: images through an array of descriptors (the texture pool, bindless).
pub const PN_PSO_UNBOUNDED_IMAGE: u8 = 2;

/// A pixel shader's facts for the pass planner.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnPsoFsFacts {
    /// `OpKill`, `OpTerminateInvocation` or `OpDemoteToHelperInvocation` reachable when the
    /// synthetic `SPEC_ALPHA_FUNC` (`SpecId 1`) alpha test is off (`0`) or `ALWAYS` (`8`).
    /// Callers check `alpha_func` separately.
    pub discard: bool,
    /// An Output variable decorated `BuiltIn SampleMask`.
    pub sample_mask: bool,
    /// An Output variable decorated `BuiltIn FragDepth`.
    pub depth_write: bool,
    /// [`PN_PSO_UNBOUNDED_BUFFER`] | [`PN_PSO_UNBOUNDED_IMAGE`].
    pub unbounded_reads: u8,
}

/// The facts of a module, or `None` when the words are not a module.
pub fn fs_facts(w: &[u32]) -> Option<PnPsoFsFacts> {
    if w.len() < 5 || w[0] != 0x0723_0203 {
        return None;
    }
    let mut f = PnPsoFsFacts::default();
    let mut builtin: HashMap<u32, u32> = HashMap::default(); // id -> BuiltIn
    let mut runtime_arrays: Vec<u32> = Vec::new(); // OpTypeRuntimeArray ids
    let mut image_types: Vec<u32> = Vec::new(); // images and sampled images
    let mut image_arrays: Vec<u32> = Vec::new(); // (runtime) arrays of them
    let mut elem_of: HashMap<u32, (u32, bool)> = HashMap::default(); // array type -> (element type, runtime)
    let mut structs_with_rt: Vec<u32> = Vec::new();
    let mut pointee: HashMap<u32, (u32, u32)> = HashMap::default(); // pointer type -> (storage class, pointee)
    let mut alpha_spec_decorated: HashSet<u32> = HashSet::default();
    let mut u32_types: HashSet<u32> = HashSet::default();
    let mut alpha_spec_ids: HashSet<u32> = HashSet::default();
    let mut alpha_fn_consts: HashSet<u32> = HashSet::default();
    let mut always_true: HashSet<u32> = HashSet::default();
    let mut always_false: HashSet<u32> = HashSet::default();
    let mut cur_label: u32 = 0;
    let mut next_is_entry = false;
    let mut live_targets: HashSet<u32> = HashSet::default();
    let mut kill_labels: Vec<u32> = Vec::new();
    let mut i = 5;
    while i < w.len() {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if len == 0 || i + len > w.len() {
            return None;
        }
        let x = &w[i..i + len];
        match op {
            OP_TYPE_INT if len >= 4 && x[2] == 32 && x[3] == 0 => {
                u32_types.insert(x[1]);
            }
            OP_SPEC_CONSTANT
                if len >= 4
                    && u32_types.contains(&x[1])
                    && alpha_spec_decorated.contains(&x[2])
                    && x[3] == 0 =>
            {
                alpha_spec_ids.insert(x[2]);
            }
            OP_CONSTANT if len >= 4 && u32_types.contains(&x[1]) && (1..=7).contains(&x[3]) => {
                alpha_fn_consts.insert(x[2]);
            }
            OP_CONSTANT_TRUE if len >= 3 => {
                always_true.insert(x[2]);
            }
            OP_I_EQUAL if len >= 5 => {
                if (alpha_spec_ids.contains(&x[3]) && alpha_fn_consts.contains(&x[4]))
                    || (alpha_spec_ids.contains(&x[4]) && alpha_fn_consts.contains(&x[3]))
                {
                    always_false.insert(x[2]);
                }
            }
            OP_SELECT if len >= 6 => {
                if always_false.contains(&x[3]) && always_true.contains(&x[5]) {
                    always_true.insert(x[2]);
                }
            }
            OP_FUNCTION => {
                next_is_entry = true;
                cur_label = 0;
            }
            OP_FUNCTION_END => {
                next_is_entry = false;
                cur_label = 0;
            }
            OP_LABEL if len >= 2 => {
                cur_label = x[1];
                if next_is_entry {
                    live_targets.insert(cur_label);
                    next_is_entry = false;
                }
            }
            OP_BRANCH if len >= 2 => {
                live_targets.insert(x[1]);
            }
            OP_BRANCH_CONDITIONAL if len >= 4 => {
                live_targets.insert(x[2]);
                if !always_true.contains(&x[1]) {
                    live_targets.insert(x[3]);
                }
            }
            OP_SWITCH if len >= 3 => {
                live_targets.extend(x[2..].iter().copied());
            }
            OP_KILL | OP_TERMINATE_INVOCATION | OP_DEMOTE_TO_HELPER_INVOCATION => {
                if cur_label == 0 {
                    f.discard = true;
                } else {
                    kill_labels.push(cur_label);
                }
            }
            OP_DECORATE if len >= 4 && x[2] == DEC_BUILTIN => {
                builtin.insert(x[1], x[3]);
            }
            OP_DECORATE if len >= 4 && x[2] == DEC_SPEC_ID && x[3] == SPEC_ALPHA_FUNC => {
                alpha_spec_decorated.insert(x[1]);
            }
            OP_GROUP_DECORATE if len >= 3 => {
                // Group decorations precede their applications. Resolve the
                // targets here, then check storage class at OpVariable as usual.
                let group = x[1];
                if let Some(&bi) = builtin.get(&group) {
                    for &target in &x[2..] {
                        builtin.insert(target, bi);
                    }
                }
                if alpha_spec_decorated.contains(&group) {
                    alpha_spec_decorated.extend(x[2..].iter().copied());
                }
            }
            OP_TYPE_IMAGE | OP_TYPE_SAMPLED_IMAGE if len >= 2 => image_types.push(x[1]),
            OP_TYPE_RUNTIME_ARRAY if len >= 3 => {
                runtime_arrays.push(x[1]);
                elem_of.insert(x[1], (x[2], true));
                if image_types.contains(&x[2]) {
                    image_arrays.push(x[1]);
                }
            }
            OP_TYPE_ARRAY if len >= 4 => {
                elem_of.insert(x[1], (x[2], false));
                if image_types.contains(&x[2]) {
                    image_arrays.push(x[1]);
                }
            }
            OP_TYPE_STRUCT if len >= 2 && x[2..].iter().any(|m| runtime_arrays.contains(m)) => {
                structs_with_rt.push(x[1])
            }
            OP_TYPE_POINTER if len >= 4 => {
                if x[2] == SC_PHYSICAL_STORAGE_BUFFER {
                    f.unbounded_reads |= PN_PSO_UNBOUNDED_BUFFER;
                }
                pointee.insert(x[1], (x[2], x[3]));
            }
            OP_VARIABLE if len >= 4 => {
                let (var, sc) = (x[2], x[3]);
                match (sc, builtin.get(&var)) {
                    (SC_OUTPUT, Some(&BI_SAMPLE_MASK)) => f.sample_mask = true,
                    (SC_OUTPUT, Some(&BI_FRAG_DEPTH)) => f.depth_write = true,
                    _ => {}
                }
                if let Some(&(_, t)) = pointee.get(&x[1]) {
                    // A buffer: StorageBuffer, or Uniform with a BufferBlock struct (the translator's SPIR-V 1.3 storage
                    // buffers; a Block uniform buffer cannot end in a runtime array). A descriptor array of blocks is
                    // unwrapped to its block; a runtime array of them is of no fixed size itself.
                    if sc == SC_STORAGE_BUFFER || sc == SC_UNIFORM {
                        let (mut b, mut runtime) = (t, false);
                        for _ in 0..8 {
                            // (bounded: a malformed module may name an array as its own element)
                            let Some(&(e, rt)) = elem_of.get(&b) else {
                                break;
                            };
                            runtime |= rt;
                            b = e;
                        }
                        if runtime || structs_with_rt.contains(&b) {
                            f.unbounded_reads |= PN_PSO_UNBOUNDED_BUFFER;
                        }
                    }
                    if sc == SC_UNIFORM_CONSTANT && image_arrays.contains(&t) {
                        f.unbounded_reads |= PN_PSO_UNBOUNDED_IMAGE;
                    }
                }
            }
            _ => {}
        }
        i += len;
    }
    if kill_labels.iter().any(|lbl| live_targets.contains(lbl)) {
        f.discard = true;
    }
    Some(f)
}

/// Facts by shader key, with a hash of the module they were read from: other words under the same key are read again
/// (the replay's texture-table rewrite of a module can land after a first, early read of it).
type Cache = HashMap<u64, (u64, PnPsoFsFacts)>;

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::default()))
}

/// The changes of the facts kept here.
static CHANGES: AtomicU64 = AtomicU64::new(0);

/// C ABI: a count that moves with every change of the facts kept, before a reader can see it: facts
/// read after the count hold as long as it stays.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_facts_stamp() -> u64 {
    CHANGES.load(Ordering::Acquire)
}

/// FNV-1a over the module's words.
fn words_hash(w: &[u32]) -> u64 {
    w.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &x| {
        (h ^ u64::from(x)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Scans the pixel shader module `w` for shader `key` and keeps its facts; the same words under a key already
/// kept are not read again, other words replace them (words that are not a module are left alone).
///
/// # Safety
/// `w` must be null or point to `nw` readable words.
pub unsafe fn pn_pso_facts_note(key: u64, w: *const u32, nw: usize) {
    if w.is_null() {
        return;
    }
    // SAFETY: non-null, and `nw` readable words per contract.
    let words = unsafe { core::slice::from_raw_parts(w, nw) };
    let _ = std::panic::catch_unwind(|| {
        // the scan runs outside the lock, so the planner's lookups never wait for it
        let h = words_hash(words);
        let Ok(seen) = cache().lock().map(|c| c.get(&key).map(|e| e.0)) else {
            return;
        };
        if seen == Some(h) {
            return;
        }
        let f = fs_facts(words);
        let Ok(mut c) = cache().lock() else { return };
        if c.get(&key).map(|e| e.0) != seen {
            return; // another thread kept newer words meanwhile: theirs stand
        }
        match f {
            Some(f) => _ = c.insert(key, (h, f)),
            None => _ = c.remove(&key), // the module in use is not one: unknown, not the old one's facts
        }
        CHANGES.fetch_add(1, Ordering::Release); // (the cache is still locked)
    });
}

/// C ABI: the facts kept for shader `key` into `*out`; false (and `*out` untouched) when none are kept: unknown.
///
/// # Safety
/// `out` must be null or point to a writable `PnPsoFsFacts`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_facts_get(key: u64, out: *mut PnPsoFsFacts) -> bool {
    if out.is_null() {
        return false;
    }
    let got =
        std::panic::catch_unwind(|| cache().lock().ok().and_then(|c| c.get(&key).map(|e| e.1)))
            .ok()
            .flatten();
    match got {
        Some(f) => {
            // SAFETY: non-null and writable per contract.
            unsafe { *out = f };
            true
        }
        None => false,
    }
}
