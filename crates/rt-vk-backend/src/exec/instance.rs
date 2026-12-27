// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Generic draw-call instancing coalescer (`DM_VK_INSTANCE`).
//!
//! When enabled, merges consecutive identical direct `OP_DRAW` or `OP_DRAW_IDX` records
//! with contiguous `firstInstance` (`cur.base_instance + cur.instances == next.base_instance`)
//! and no intervening state mutations into a single instanced draw call.
//!
//! Disabled (`false`) by default so replay behavior is unchanged unless opted in.
//!
//! When shaders are loaded in `pipeline::shaders`, [`note_shader_spv`] scans their SPIR-V for
//! `OpBuiltIn BaseInstance` (4425), `OpBuiltIn DrawIndex` (4426), and reads of driver CB `c0`
//! offset `0x644` (`DMSH_C0_BASE_INSTANCE`) or dynamic/ambiguous indexing of `c0`.
//! Unscanned shaders fail closed and are not coalesced.

use crate::pipeline::shaders::{PnVkbProgramShaders, pn_vkb_program_find};
use crate::state::PnVkbState;
use rt_ir::{OP_DRAW, OP_DRAW_IDX, PDraw, PDrawIdx};
use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_void};
use std::mem::{MaybeUninit, size_of};
use std::ptr::copy_nonoverlapping;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, RwLock};

/// `op_hdr` (`nvn_obj.h`).
#[repr(C)]
#[derive(Clone, Copy)]
struct OpHdr {
    op: u32,
    size: u32,
}

/// Maximum number of consecutive draw records merged into a single instanced draw.
pub const PN_VKB_INSTANCE_MAX_BATCH: u32 = 256;

/// `DM_VK_INSTANCE` is enabled.
pub const PN_VKB_INST_ENABLED: u32 = 1 << 0;
/// Caller verified bound shaders and state (fail closed when unset).
pub const PN_VKB_INST_STATE_KNOWN: u32 = 1 << 1;
/// Bound shader writes storage buffer, storage image, atomic, or global write log.
pub const PN_VKB_INST_SHADER_RW: u32 = 1 << 2;
/// Bound shader reads `gl_DrawID` / `DrawIndex`.
pub const PN_VKB_INST_DRAW_ID: u32 = 1 << 3;
/// Bound shader reads `c0 + DMSH_C0_BASE_INSTANCE` (`gl_BaseInstance` / zero-based `gl_InstanceID`).
pub const PN_VKB_INST_BASE_INSTANCE: u32 = 1 << 4;
/// Transform feedback is active.
pub const PN_VKB_INST_TF_ON: u32 = 1 << 5;
/// Mesh draw or mesh stage bound.
pub const PN_VKB_INST_MESH: u32 = 1 << 6;
/// At least one active vertex stream uses `divisor > 1`.
pub const PN_VKB_INST_DIVISOR_GT1: u32 = 1 << 7;
/// GPU conditional rendering is active.
pub const PN_VKB_INST_COND_ACTIVE: u32 = 1 << 8;

/// Any flag that blocks instancing coalescing.
const BLOCK_MASK: u32 = PN_VKB_INST_SHADER_RW
    | PN_VKB_INST_DRAW_ID
    | PN_VKB_INST_BASE_INSTANCE
    | PN_VKB_INST_TF_ON
    | PN_VKB_INST_MESH
    | PN_VKB_INST_DIVISOR_GT1
    | PN_VKB_INST_COND_ACTIVE;

/// `NVN_PRIM_MESH` (`nvn_obj.h`).
const NVN_PRIM_MESH: i32 = 0x100;
/// `NVN_INDEX_TYPE_UNSIGNED_INT` (`nvn.h`).
const NVN_INDEX_TYPE_UNSIGNED_INT: i32 = 2;
/// Shortest valid direct `OP_DRAW` record (`op_hdr` + up to `ind`).
const MIN_DRAW_REC: u32 = 32;
/// Shortest valid direct `OP_DRAW_IDX` record (`op_hdr` + up to `ind`).
const MIN_DRAW_IDX_REC: u32 = 40;

/// `dmsh_abi_vk.h` binding constants.
const DMSH_VK_KIND_GMEM_LOG: u8 = 21;
const DMSH_VK_KIND_UNKNOWN: u8 = 255;
const DMSH_VK_BF_RW: u8 = 1;
const DMSH_VK_BF_ATOMIC: u8 = 2;

static COALESCED_BATCHES: AtomicU64 = AtomicU64::new(0);
static COALESCED_DRAWS: AtomicU64 = AtomicU64::new(0);
static LAST_BATCHES: AtomicU64 = AtomicU64::new(0);
static LAST_DRAWS: AtomicU64 = AtomicU64::new(0);

/// Per-shader instancing safety cache populated from decoded SPIR-V in `pipeline::shaders`.
/// `true` = safe (no `BaseInstance`, `DrawIndex`, or `c0[0x644]` / dynamic `c0` read).
/// Missing entries fail closed.
static SHADER_INST_SAFE: LazyLock<RwLock<HashMap<u64, bool>>> = LazyLock::new(RwLock::default);

/// SPIR-V constants for [`scan_inst_unsafe`].
const SPV_MAGIC: u32 = 0x0723_0203;
const SPV_OP_TYPE_INT: u32 = 21;
const SPV_OP_TYPE_FLOAT: u32 = 22;
const SPV_OP_TYPE_VECTOR: u32 = 23;
const SPV_OP_TYPE_ARRAY: u32 = 28;
const SPV_OP_TYPE_RUNTIME_ARRAY: u32 = 29;
const SPV_OP_TYPE_STRUCT: u32 = 30;
const SPV_OP_TYPE_POINTER: u32 = 32;
const SPV_OP_CONSTANT: u32 = 43;
const SPV_OP_FUNCTION_CALL: u32 = 57;
const SPV_OP_VARIABLE: u32 = 59;
const SPV_OP_LOAD: u32 = 61;
const SPV_OP_ACCESS_CHAIN: u32 = 65;
const SPV_OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
const SPV_OP_PTR_ACCESS_CHAIN: u32 = 67;
const SPV_OP_IN_BOUNDS_PTR_ACCESS_CHAIN: u32 = 70;
const SPV_OP_DECORATE: u32 = 71;
const SPV_OP_MEMBER_DECORATE: u32 = 72;
const SPV_OP_COPY_OBJECT: u32 = 83;
const SPV_DEC_BUILTIN: u32 = 11;
const SPV_DEC_BINDING: u32 = 33;
const SPV_DEC_DESCRIPTOR_SET: u32 = 34;
const SPV_BI_BASE_INSTANCE: u32 = 4425;
const SPV_BI_DRAW_INDEX: u32 = 4426;
/// `DMSH_C0_BASE_INSTANCE` (`0x644`): vec4 row 100 (`0x640..0x64f`), component 1; scalar word 401.
const C0_BASE_INSTANCE_VEC4_ROW: u32 = 100;
const C0_BASE_INSTANCE_VEC4_COMP: u32 = 1;
const C0_BASE_INSTANCE_SCALAR_WORD: u32 = 401;

#[derive(Clone, Copy)]
enum C0Elem {
    Vec4,
    Scalar32,
}

/// Scans decoded SPIR-V words for constructs that break draw-call instancing coalescing:
/// - `OpDecorate` / `OpMemberDecorate` with `BuiltIn BaseInstance` (4425) or `BuiltIn DrawIndex` (4426).
/// - Reads of driver constant buffer `c0` (set 0, binding in `c0_bindings`) at byte offset `0x644`,
///   whole-block/whole-row reads covering `0x644`, dynamic/non-constant indices, or aliasing/calls.
///
/// Returns `true` when unsafe or malformed (fail closed).
pub(crate) fn scan_inst_unsafe(words: &[u32], c0_bindings: &[u32]) -> bool {
    if words.len() < 5 || words[0] != SPV_MAGIC {
        return true;
    }
    let mut int32_types = HashSet::<u32>::new();
    let mut float32_types = HashSet::<u32>::new();
    let mut vec4_raw = HashMap::<u32, u32>::new();
    let mut array_elem = HashMap::<u32, u32>::new();
    let mut struct_members = HashMap::<u32, Vec<u32>>::new();
    let mut ptr_pointee = HashMap::<u32, u32>::new();
    let mut const_i32 = HashMap::<u32, u32>::new();
    let mut dec_set = HashMap::<u32, u32>::new();
    let mut dec_bind = HashMap::<u32, u32>::new();
    let mut vars: Vec<(u32, u32)> = Vec::new(); // (var_id, ptr_type_id)

    // Pass 1: validate framing, reject BuiltIn BaseInstance / DrawIndex, gather types/constants/decorations.
    let mut i = 5usize;
    while i < words.len() {
        let len = (words[i] >> 16) as usize;
        let op = words[i] & 0xffff;
        if len == 0 || i + len > words.len() {
            return true;
        }
        let x = &words[i..i + len];
        match op {
            SPV_OP_DECORATE if len >= 4 => match x[2] {
                SPV_DEC_BUILTIN if x[3] == SPV_BI_BASE_INSTANCE || x[3] == SPV_BI_DRAW_INDEX => {
                    return true;
                }
                SPV_DEC_DESCRIPTOR_SET => {
                    dec_set.insert(x[1], x[3]);
                }
                SPV_DEC_BINDING => {
                    dec_bind.insert(x[1], x[3]);
                }
                _ => {}
            },
            SPV_OP_MEMBER_DECORATE if len >= 5 => {
                if x[3] == SPV_DEC_BUILTIN
                    && (x[4] == SPV_BI_BASE_INSTANCE || x[4] == SPV_BI_DRAW_INDEX)
                {
                    return true;
                }
            }
            SPV_OP_TYPE_INT if len >= 4 && x[2] == 32 => {
                int32_types.insert(x[1]);
            }
            SPV_OP_TYPE_FLOAT if len >= 3 && x[2] == 32 => {
                float32_types.insert(x[1]);
            }
            SPV_OP_TYPE_VECTOR if len >= 4 && x[3] == 4 => {
                vec4_raw.insert(x[1], x[2]);
            }
            SPV_OP_TYPE_ARRAY if len >= 4 => {
                array_elem.insert(x[1], x[2]);
            }
            SPV_OP_TYPE_RUNTIME_ARRAY if len >= 3 => {
                array_elem.insert(x[1], x[2]);
            }
            SPV_OP_TYPE_STRUCT if len >= 2 => {
                struct_members.insert(x[1], x[2..].to_vec());
            }
            SPV_OP_TYPE_POINTER if len >= 4 => {
                ptr_pointee.insert(x[1], x[3]);
            }
            SPV_OP_CONSTANT if len >= 4 && int32_types.contains(&x[1]) => {
                const_i32.insert(x[2], x[3]);
            }
            SPV_OP_VARIABLE if len >= 4 => {
                vars.push((x[2], x[1]));
            }
            _ => {}
        }
        i += len;
    }

    if c0_bindings.is_empty() {
        return false;
    }
    let vec4_types: HashSet<u32> = vec4_raw
        .into_iter()
        .filter(|(_, et)| int32_types.contains(et) || float32_types.contains(et))
        .map(|(vt, _)| vt)
        .collect();
    let c0_vars: HashMap<u32, C0Elem> = {
        let mut m = HashMap::new();
        for (vid, pty) in vars {
            if dec_set.get(&vid) != Some(&0) {
                continue;
            }
            let Some(&bind) = dec_bind.get(&vid) else {
                continue;
            };
            if !c0_bindings.contains(&bind) {
                continue;
            }
            let Some(&sty) = ptr_pointee.get(&pty) else {
                return true;
            };
            let Some(members) = struct_members.get(&sty) else {
                return true;
            };
            if members.len() != 1 {
                return true;
            }
            let Some(&elem_ty) = array_elem.get(&members[0]) else {
                return true;
            };
            let elem_kind = if vec4_types.contains(&elem_ty) {
                C0Elem::Vec4
            } else if int32_types.contains(&elem_ty) {
                C0Elem::Scalar32
            } else {
                return true;
            };
            m.insert(vid, elem_kind);
        }
        m
    };
    if c0_vars.is_empty() {
        return false;
    }

    // Pass 2: check every reference to a c0 variable.
    i = 5;
    while i < words.len() {
        let len = (words[i] >> 16) as usize;
        let op = words[i] & 0xffff;
        let x = &words[i..i + len];
        match op {
            SPV_OP_LOAD if len >= 4 && c0_vars.contains_key(&x[3]) => return true,
            SPV_OP_COPY_OBJECT if len >= 4 && c0_vars.contains_key(&x[3]) => return true,
            SPV_OP_PTR_ACCESS_CHAIN | SPV_OP_IN_BOUNDS_PTR_ACCESS_CHAIN
                if len >= 4 && c0_vars.contains_key(&x[3]) =>
            {
                return true;
            }
            SPV_OP_FUNCTION_CALL if len >= 4 => {
                if x[4..].iter().any(|arg| c0_vars.contains_key(arg)) {
                    return true;
                }
            }
            SPV_OP_ACCESS_CHAIN | SPV_OP_IN_BOUNDS_ACCESS_CHAIN if len >= 4 => {
                if let Some(&kind) = c0_vars.get(&x[3]) {
                    if len < 6 {
                        return true;
                    }
                    if const_i32.get(&x[4]) != Some(&0) {
                        return true;
                    }
                    let Some(&idx) = const_i32.get(&x[5]) else {
                        return true;
                    };
                    match kind {
                        C0Elem::Vec4 => {
                            if idx == C0_BASE_INSTANCE_VEC4_ROW {
                                if len < 7 {
                                    return true;
                                }
                                match const_i32.get(&x[6]) {
                                    Some(&c) if c != C0_BASE_INSTANCE_VEC4_COMP => {}
                                    _ => return true,
                                }
                            }
                        }
                        C0Elem::Scalar32 => {
                            if idx == C0_BASE_INSTANCE_SCALAR_WORD {
                                return true;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        i += len;
    }
    false
}

/// Records a shader's SPIR-V instancing safety scan result in [`SHADER_INST_SAFE`].
pub(crate) fn note_shader_spv(key: u64, words: &[u32], c0_bindings: &[u32]) {
    let safe = !scan_inst_unsafe(words, c0_bindings);
    if let Ok(mut map) = SHADER_INST_SAFE.write() {
        map.insert(key, safe);
    }
}

#[inline]
fn shader_inst_safe(key: u64) -> Option<bool> {
    SHADER_INST_SAFE.read().ok()?.get(&key).copied()
}

/// Snapshot of cumulative coalescer counters.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbInstStats {
    pub batches: u64,
    pub draws: u64,
}

#[inline]
fn flags_allow_coalesce(flags: u32) -> bool {
    (flags & PN_VKB_INST_ENABLED) != 0
        && (flags & PN_VKB_INST_STATE_KNOWN) != 0
        && (flags & BLOCK_MASK) == 0
}

#[inline]
fn checked_next_base(cur_base: i32, cur_inst: i32, next_base: i32, next_inst: i32) -> Option<i32> {
    if cur_base < 0 || cur_inst < 1 || next_base < 0 || next_inst < 1 {
        return None;
    }
    let cb = cur_base as u32;
    let ci = cur_inst as u32;
    let nb = next_base as u32;
    let ni = next_inst as u32;
    let expected = cb.checked_add(ci)?;
    if nb != expected {
        return None;
    }
    let _end = expected.checked_add(ni)?;
    let total = ci.checked_add(ni)?;
    i32::try_from(total).ok()
}

/// Checks whether two direct non-indexed `PDraw` records can be merged into one instanced draw.
#[inline]
pub fn can_merge_draw(cur: &PDraw, next: &PDraw, flags: u32) -> Option<i32> {
    if !flags_allow_coalesce(flags) {
        return None;
    }
    if cur.ind != 0 || next.ind != 0 || cur.mdi_cnt != 0 || next.mdi_cnt != 0 {
        return None;
    }
    if cur.prim == NVN_PRIM_MESH || next.prim == NVN_PRIM_MESH {
        return None;
    }
    if cur.prim != next.prim || cur.first != next.first || cur.count != next.count || cur.count <= 0
    {
        return None;
    }
    checked_next_base(
        cur.base_instance,
        cur.instances,
        next.base_instance,
        next.instances,
    )
}

/// Checks whether two direct indexed `PDrawIdx` records can be merged into one instanced draw.
#[inline]
pub fn can_merge_draw_idx(cur: &PDrawIdx, next: &PDrawIdx, flags: u32) -> Option<i32> {
    if !flags_allow_coalesce(flags) {
        return None;
    }
    if cur.ind != 0 || next.ind != 0 || cur.mdi_cnt != 0 || next.mdi_cnt != 0 {
        return None;
    }
    if cur.prim == NVN_PRIM_MESH || next.prim == NVN_PRIM_MESH {
        return None;
    }
    if cur.itype < 0 || cur.itype > NVN_INDEX_TYPE_UNSIGNED_INT {
        return None;
    }
    if cur.prim != next.prim
        || cur.itype != next.itype
        || cur.count != next.count
        || cur.count <= 0
        || cur.base_vertex != next.base_vertex
        || cur.ibuf != next.ibuf
    {
        return None;
    }
    checked_next_base(
        cur.base_instance,
        cur.instances,
        next.base_instance,
        next.instances,
    )
}

/// Checks whether two `p_draw` records can be merged into one instanced draw (C ABI).
///
/// # Safety
/// `cur` and `next` must point to readable `p_draw` structs when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_instance_can_merge_draw(
    cur: *const c_void,
    next: *const c_void,
    flags: u32,
) -> bool {
    if cur.is_null() || next.is_null() {
        return false;
    }
    // SAFETY: caller passes readable p_draw pointers.
    let (c, n) = unsafe { (&*cur.cast::<PDraw>(), &*next.cast::<PDraw>()) };
    can_merge_draw(c, n, flags).is_some()
}

/// Checks whether two `p_draw_idx` records can be merged into one instanced draw (C ABI).
///
/// # Safety
/// `cur` and `next` must point to readable `p_draw_idx` structs when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_instance_can_merge_draw_idx(
    cur: *const c_void,
    next: *const c_void,
    flags: u32,
) -> bool {
    if cur.is_null() || next.is_null() {
        return false;
    }
    // SAFETY: caller passes readable p_draw_idx pointers.
    let (c, n) = unsafe { (&*cur.cast::<PDrawIdx>(), &*next.cast::<PDrawIdx>()) };
    can_merge_draw_idx(c, n, flags).is_some()
}

/// Returns cumulative coalescer counters.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_instance_stats_get() -> PnVkbInstStats {
    PnVkbInstStats {
        batches: COALESCED_BATCHES.load(Relaxed),
        draws: COALESCED_DRAWS.load(Relaxed),
    }
}

/// Formats delta coalescer stats since the last call into `out`; empty string when zero batches.
///
/// # Safety
/// `out` points to `cap` writable bytes (or null / `cap == 0`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_instance_stats(out: *mut c_char, cap: usize, frames: f64) {
    if out.is_null() || cap == 0 {
        return;
    }
    let batches = COALESCED_BATCHES.load(Relaxed);
    let draws = COALESCED_DRAWS.load(Relaxed);
    let db = batches.saturating_sub(LAST_BATCHES.swap(batches, Relaxed));
    let dd = draws.saturating_sub(LAST_DRAWS.swap(draws, Relaxed));
    if db == 0 || frames <= 0.0 {
        // SAFETY: cap > 0 and out is writable.
        unsafe { *out = 0 };
        return;
    }
    let saved = dd.saturating_sub(db);
    let line = format!(
        "instance coalesce: {:.1} batches/frame, {:.1} draws merged/frame ({:.1} saved/frame, avg {:.1}/batch)\0",
        db as f64 / frames,
        dd as f64 / frames,
        saved as f64 / frames,
        dd as f64 / db as f64,
    );
    let n = line.len().min(cap);
    // SAFETY: out has at least cap bytes; n <= cap and last byte is NUL-terminated.
    unsafe {
        copy_nonoverlapping(line.as_ptr().cast::<c_char>(), out, n);
        *out.add(n - 1) = 0;
    }
}

#[inline]
unsafe fn read_hdr(ptr: *const u8) -> OpHdr {
    let mut h = MaybeUninit::<OpHdr>::uninit();
    // SAFETY: caller guarantees ptr addresses an OpHdr in the command stream.
    unsafe {
        copy_nonoverlapping(ptr, h.as_mut_ptr().cast::<u8>(), size_of::<OpHdr>());
        h.assume_init()
    }
}

#[inline]
unsafe fn read_draw(ptr: *const u8, size: u32) -> PDraw {
    let bytes = (size.saturating_sub(8) as usize).min(size_of::<PDraw>());
    let mut d = MaybeUninit::<PDraw>::zeroed();
    // SAFETY: ptr + 8 has at least bytes readable bytes; all fields are plain integers.
    unsafe {
        copy_nonoverlapping(ptr.add(8), d.as_mut_ptr().cast::<u8>(), bytes);
        d.assume_init()
    }
}

#[inline]
unsafe fn read_draw_idx(ptr: *const u8, size: u32) -> PDrawIdx {
    let bytes = (size.saturating_sub(8) as usize).min(size_of::<PDrawIdx>());
    let mut d = MaybeUninit::<PDrawIdx>::zeroed();
    // SAFETY: ptr + 8 has at least bytes readable bytes; all fields are plain integers.
    unsafe {
        copy_nonoverlapping(ptr.add(8), d.as_mut_ptr().cast::<u8>(), bytes);
        d.assume_init()
    }
}

#[inline]
fn record_batch(merged: u32) {
    if merged > 1 {
        COALESCED_BATCHES.fetch_add(1, Relaxed);
        COALESCED_DRAWS.fetch_add(u64::from(merged), Relaxed);
    }
}

/// Walks consecutive identical direct `OP_DRAW` / `OP_DRAW_IDX` records starting at `record`.
///
/// Returns the number of merged draw records (`1` when disabled, unsafe, or non-mergeable).
/// When the return value is `> 1`:
/// - Writes the merged `PDraw` or `PDrawIdx` to `out_draw`.
/// - Writes the extra byte offset to skip (sum of sizes of records `1..merged`) to `out_advance`.
///
/// # Safety
/// - `record` points to a valid command record followed by valid command records through `OP_END`.
/// - `out_draw` points to writable `PDraw` (for `OP_DRAW`) or `PDrawIdx` (for `OP_DRAW_IDX`).
/// - `out_advance` is writable (may be null).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_instance_coalesce_step(
    record: *const u8,
    flags: u32,
    max_batch: u32,
    out_draw: *mut c_void,
    out_advance: *mut usize,
) -> u32 {
    if !out_advance.is_null() {
        // SAFETY: caller guarantees out_advance is writable.
        unsafe { *out_advance = 0 };
    }
    if record.is_null() || out_draw.is_null() || !flags_allow_coalesce(flags) {
        return 1;
    }
    let cap = if max_batch == 0 {
        PN_VKB_INSTANCE_MAX_BATCH
    } else {
        max_batch.min(PN_VKB_INSTANCE_MAX_BATCH)
    };
    if cap <= 1 {
        return 1;
    }
    // SAFETY: record addresses a valid command header.
    let first = unsafe { read_hdr(record) };
    match first.op {
        OP_DRAW => {
            if first.size < MIN_DRAW_REC {
                return 1;
            }
            // SAFETY: first.size >= MIN_DRAW_REC.
            let mut cur = unsafe { read_draw(record, first.size) };
            let mut merged = 1u32;
            let mut adv = 0usize;
            let mut next_ptr = record.wrapping_add(first.size as usize);
            while merged < cap {
                // SAFETY: command stream continues past first record to OP_END or next record.
                let nh = unsafe { read_hdr(next_ptr) };
                if nh.op != OP_DRAW || nh.size < MIN_DRAW_REC {
                    break;
                }
                // SAFETY: nh.size >= MIN_DRAW_REC.
                let next = unsafe { read_draw(next_ptr, nh.size) };
                let Some(total_inst) = can_merge_draw(&cur, &next, flags) else {
                    break;
                };
                cur.instances = total_inst;
                merged += 1;
                adv += nh.size as usize;
                next_ptr = next_ptr.wrapping_add(nh.size as usize);
            }
            if merged > 1 {
                // SAFETY: caller provides writable PDraw buffer in out_draw.
                unsafe { *out_draw.cast::<PDraw>() = cur };
                if !out_advance.is_null() {
                    // SAFETY: caller guarantees out_advance is writable.
                    unsafe { *out_advance = adv };
                }
                record_batch(merged);
            }
            merged
        }
        OP_DRAW_IDX => {
            if first.size < MIN_DRAW_IDX_REC {
                return 1;
            }
            // SAFETY: first.size >= MIN_DRAW_IDX_REC.
            let mut cur = unsafe { read_draw_idx(record, first.size) };
            let mut merged = 1u32;
            let mut adv = 0usize;
            let mut next_ptr = record.wrapping_add(first.size as usize);
            while merged < cap {
                // SAFETY: command stream continues past first record to OP_END or next record.
                let nh = unsafe { read_hdr(next_ptr) };
                if nh.op != OP_DRAW_IDX || nh.size < MIN_DRAW_IDX_REC {
                    break;
                }
                // SAFETY: nh.size >= MIN_DRAW_IDX_REC.
                let next = unsafe { read_draw_idx(next_ptr, nh.size) };
                let Some(total_inst) = can_merge_draw_idx(&cur, &next, flags) else {
                    break;
                };
                cur.instances = total_inst;
                merged += 1;
                adv += nh.size as usize;
                next_ptr = next_ptr.wrapping_add(nh.size as usize);
            }
            if merged > 1 {
                // SAFETY: caller provides writable PDrawIdx buffer in out_draw.
                unsafe { *out_draw.cast::<PDrawIdx>() = cur };
                if !out_advance.is_null() {
                    // SAFETY: caller guarantees out_advance is writable.
                    unsafe { *out_advance = adv };
                }
                record_batch(merged);
            }
            merged
        }
        _ => 1,
    }
}

/// Inspects `PnVkbState` and resolved program bindings for `stages 0..5` to derive conservative
/// [`PN_VKB_INST_*`] flags. Fails closed (omits [`PN_VKB_INST_STATE_KNOWN`]) if any active program
/// is not yet resolved or has refused shaders.
fn derive_state_flags(state: &PnVkbState, prog_serials: &[u64; 5], extra_flags: u32) -> u32 {
    let mut flags = PN_VKB_INST_ENABLED | extra_flags;
    if state.tf_on != 0 {
        flags |= PN_VKB_INST_TF_ON;
    }
    for [stride, divisor] in state.stream {
        if stride != 0 && divisor > 1 {
            flags |= PN_VKB_INST_DIVISOR_GT1;
            break;
        }
    }
    // Vertex shader must be bound and resolved.
    if prog_serials[0] == 0 {
        return flags;
    }
    let mut known = true;
    for (st, &serial) in prog_serials.iter().enumerate() {
        if serial == 0 || (st == 1 && state.rast_discard != 0) {
            continue;
        }
        // Conservatively refuse geometry shader draws (primitive emission / claim buffer / writes).
        if st == 2 {
            flags |= PN_VKB_INST_SHADER_RW;
            break;
        }
        let mut ps = MaybeUninit::<PnVkbProgramShaders>::uninit();
        // SAFETY: ps is writable.
        if !unsafe { pn_vkb_program_find(serial, ps.as_mut_ptr()) } {
            known = false;
            break;
        }
        // SAFETY: pn_vkb_program_find returned true so ps is initialized.
        let ps = unsafe { ps.assume_init() };
        if ps.bad != 0 {
            known = false;
            break;
        }
        if !ps.shaders[6].is_null() || !ps.shaders[7].is_null() {
            flags |= PN_VKB_INST_MESH;
            break;
        }
        let sh_ptr = ps.shaders[st];
        if sh_ptr.is_null() {
            if st == 0 {
                known = false;
                break;
            }
            continue;
        }
        // SAFETY: resolved shaders live for the life of the process.
        let sh = unsafe { &*sh_ptr };
        if sh.refused != 0 || sh.drawn.shader.entry.is_null() {
            known = false;
            break;
        }
        let entry = sh.drawn.entry();
        if entry.bind_count > 0 && sh.drawn.shader.binds.is_null() {
            known = false;
            break;
        }
        match shader_inst_safe(sh.drawn.shader.key) {
            Some(true) => {}
            Some(false) => {
                flags |= PN_VKB_INST_BASE_INSTANCE;
                break;
            }
            None => {
                known = false;
                break;
            }
        }
        for b in sh.drawn.binds() {
            if b.kind == DMSH_VK_KIND_UNKNOWN {
                known = false;
                break;
            }
            if (b.flags & (DMSH_VK_BF_RW | DMSH_VK_BF_ATOMIC)) != 0
                || b.kind == DMSH_VK_KIND_GMEM_LOG
            {
                flags |= PN_VKB_INST_SHADER_RW;
                break;
            }
        }
        if !known || (flags & PN_VKB_INST_SHADER_RW) != 0 {
            break;
        }
    }
    if known {
        flags |= PN_VKB_INST_STATE_KNOWN;
    }
    flags
}

/// Convenience entry point for `vka_exec.c`: derives conservative shader/state flags from
/// `state` and `prog_serials` (`vs, fs, gs, tcs, tes`), then calls [`pn_vkb_instance_coalesce_step`].
///
/// # Safety
/// Same requirements as [`pn_vkb_instance_coalesce_step`], plus `state` and `prog_serials` (5 u64s)
/// must be readable when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_instance_coalesce(
    record: *const u8,
    state: *const PnVkbState,
    prog_serials: *const u64,
    extra_flags: u32,
    out_draw: *mut c_void,
    out_advance: *mut usize,
) -> u32 {
    if !out_advance.is_null() {
        // SAFETY: caller guarantees out_advance is writable.
        unsafe { *out_advance = 0 };
    }
    if record.is_null() || state.is_null() || prog_serials.is_null() || out_draw.is_null() {
        return 1;
    }
    // Peek current and next record headers before running expensive state/shader lookups.
    // SAFETY: `record` points to a valid command record followed by valid records through `OP_END`.
    let first = unsafe { read_hdr(record) };
    let min_size = match first.op {
        OP_DRAW => MIN_DRAW_REC,
        OP_DRAW_IDX => MIN_DRAW_IDX_REC,
        _ => return 1,
    };
    if first.size < min_size {
        return 1;
    }
    // SAFETY: command stream continues past `first` record to `OP_END` or next record.
    let next = unsafe { read_hdr(record.wrapping_add(first.size as usize)) };
    if next.op != first.op || next.size < min_size {
        return 1;
    }
    // SAFETY: state and prog_serials are non-null and readable per contract.
    let (st, serials) = unsafe { (&*state, &*prog_serials.cast::<[u64; 5]>()) };
    let flags = derive_state_flags(st, serials, extra_flags);
    // SAFETY: caller satisfies pn_vkb_instance_coalesce_step contract.
    unsafe {
        pn_vkb_instance_coalesce_step(
            record,
            flags,
            PN_VKB_INSTANCE_MAX_BATCH,
            out_draw,
            out_advance,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    const SAFE: u32 = PN_VKB_INST_ENABLED | PN_VKB_INST_STATE_KNOWN;

    fn push_rec<T: Copy>(buf: &mut Vec<u8>, op: u32, payload: &T) {
        let size = (size_of::<OpHdr>() + size_of::<T>()) as u32;
        let hdr = OpHdr { op, size };
        // SAFETY: plain integer repr(C) structs.
        unsafe {
            buf.extend_from_slice(std::slice::from_raw_parts(
                (&hdr as *const OpHdr).cast::<u8>(),
                size_of::<OpHdr>(),
            ));
            buf.extend_from_slice(std::slice::from_raw_parts(
                (payload as *const T).cast::<u8>(),
                size_of::<T>(),
            ));
        }
    }

    fn push_short_draw(buf: &mut Vec<u8>, prim: i32, first: i32, count: i32, inst: i32, base: i32) {
        let hdr = OpHdr {
            op: OP_DRAW,
            size: MIN_DRAW_REC,
        };
        let fields = [prim, first, count, inst, base, 0];
        unsafe {
            buf.extend_from_slice(std::slice::from_raw_parts(
                (&hdr as *const OpHdr).cast::<u8>(),
                size_of::<OpHdr>(),
            ));
            for f in fields {
                buf.extend_from_slice(&f.to_ne_bytes());
            }
        }
    }

    fn push_end(buf: &mut Vec<u8>) {
        let hdr = OpHdr { op: 0, size: 8 };
        unsafe {
            buf.extend_from_slice(std::slice::from_raw_parts(
                (&hdr as *const OpHdr).cast::<u8>(),
                size_of::<OpHdr>(),
            ));
        }
    }

    fn base_draw(base_instance: i32, instances: i32) -> PDraw {
        PDraw {
            prim: 4, // TRIANGLES
            first: 0,
            count: 36,
            instances,
            base_instance,
            ind: 0,
            mdi_cnt: 0,
            mdi_i: 0,
            mdi_n: 0,
            mdi_stride: 0,
        }
    }

    fn base_draw_idx(base_instance: i32, instances: i32) -> PDrawIdx {
        PDrawIdx {
            prim: 4,
            itype: 1, // u16
            count: 48,
            base_vertex: 10,
            base_instance,
            instances,
            ibuf: 0x1000_0000,
            ind: 0,
            mdi_cnt: 0,
            mdi_i: 0,
            mdi_n: 0,
            mdi_stride: 0,
        }
    }

    #[test]
    fn merges_contiguous_single_instance_draws() {
        let mut buf = Vec::new();
        for i in 0..4 {
            push_rec(&mut buf, OP_DRAW, &base_draw(i, 1));
        }
        push_end(&mut buf);

        let before = pn_vkb_instance_stats_get();
        let mut out = base_draw(0, 0);
        let mut adv = 0usize;
        let merged = unsafe {
            pn_vkb_instance_coalesce_step(
                buf.as_ptr(),
                SAFE,
                0,
                (&mut out as *mut PDraw).cast(),
                &mut adv,
            )
        };
        assert_eq!(merged, 4);
        assert_eq!(out.instances, 4);
        assert_eq!(out.base_instance, 0);
        assert_eq!(adv, 3 * (size_of::<OpHdr>() + size_of::<PDraw>()));

        let after = pn_vkb_instance_stats_get();
        assert!(after.batches > before.batches);
        assert!(after.draws >= before.draws + 4);
    }

    #[test]
    fn merges_contiguous_short_draw_records() {
        let mut buf = Vec::new();
        push_short_draw(&mut buf, 4, 0, 12, 2, 10);
        push_short_draw(&mut buf, 4, 0, 12, 3, 12);
        push_end(&mut buf);

        let mut out = base_draw(0, 0);
        let mut adv = 0usize;
        let merged = unsafe {
            pn_vkb_instance_coalesce_step(
                buf.as_ptr(),
                SAFE,
                0,
                (&mut out as *mut PDraw).cast(),
                &mut adv,
            )
        };
        assert_eq!(merged, 2);
        assert_eq!(out.base_instance, 10);
        assert_eq!(out.instances, 5);
        assert_eq!(adv, MIN_DRAW_REC as usize);
    }

    #[test]
    fn merges_contiguous_indexed_draws() {
        let mut buf = Vec::new();
        push_rec(&mut buf, OP_DRAW_IDX, &base_draw_idx(5, 1));
        push_rec(&mut buf, OP_DRAW_IDX, &base_draw_idx(6, 2));
        push_rec(&mut buf, OP_DRAW_IDX, &base_draw_idx(8, 1));
        push_end(&mut buf);

        let mut out = base_draw_idx(0, 0);
        let mut adv = 0usize;
        let merged = unsafe {
            pn_vkb_instance_coalesce_step(
                buf.as_ptr(),
                SAFE,
                0,
                (&mut out as *mut PDrawIdx).cast(),
                &mut adv,
            )
        };
        assert_eq!(merged, 3);
        assert_eq!(out.base_instance, 5);
        assert_eq!(out.instances, 4);
        assert_eq!(adv, 2 * (size_of::<OpHdr>() + size_of::<PDrawIdx>()));
    }

    #[test]
    fn rejects_non_contiguous_base_instance() {
        let a = base_draw(0, 1);
        assert!(can_merge_draw(&a, &base_draw(0, 1), SAFE).is_none());
        assert!(can_merge_draw(&a, &base_draw(2, 1), SAFE).is_none());
        let ai = base_draw_idx(4, 2);
        assert!(can_merge_draw_idx(&ai, &base_draw_idx(5, 1), SAFE).is_none());
        assert!(can_merge_draw_idx(&ai, &base_draw_idx(7, 1), SAFE).is_none());
    }

    #[test]
    fn rejects_mismatched_draw_params() {
        let d = base_draw(0, 1);
        let mut diff_count = base_draw(1, 1);
        diff_count.count = 42;
        assert!(can_merge_draw(&d, &diff_count, SAFE).is_none());

        let mut diff_first = base_draw(1, 1);
        diff_first.first = 3;
        assert!(can_merge_draw(&d, &diff_first, SAFE).is_none());

        let mut diff_prim = base_draw(1, 1);
        diff_prim.prim = 5;
        assert!(can_merge_draw(&d, &diff_prim, SAFE).is_none());

        let mut zero_count = base_draw(0, 1);
        zero_count.count = 0;
        assert!(can_merge_draw(&zero_count, &base_draw(1, 1), SAFE).is_none());

        let di = base_draw_idx(0, 1);
        let mut diff_bv = base_draw_idx(1, 1);
        diff_bv.base_vertex = 11;
        assert!(can_merge_draw_idx(&di, &diff_bv, SAFE).is_none());

        let mut diff_itype = base_draw_idx(1, 1);
        diff_itype.itype = 2;
        assert!(can_merge_draw_idx(&di, &diff_itype, SAFE).is_none());

        let mut diff_ibuf = base_draw_idx(1, 1);
        diff_ibuf.ibuf = 0x2000_0000;
        assert!(can_merge_draw_idx(&di, &diff_ibuf, SAFE).is_none());
    }

    #[test]
    fn rejects_indirect_and_multi_draw_records() {
        let mut ind = base_draw(0, 1);
        ind.ind = 0x8000;
        assert!(can_merge_draw(&ind, &base_draw(1, 1), SAFE).is_none());

        let mut mdi = base_draw(1, 1);
        mdi.mdi_cnt = 0x9000;
        assert!(can_merge_draw(&base_draw(0, 1), &mdi, SAFE).is_none());

        let mut ind_idx = base_draw_idx(0, 1);
        ind_idx.ind = 0x8000;
        assert!(can_merge_draw_idx(&ind_idx, &base_draw_idx(1, 1), SAFE).is_none());
    }

    #[test]
    fn rejects_disabled_unknown_and_blocking_flags() {
        let a = base_draw(0, 1);
        let b = base_draw(1, 1);
        assert!(can_merge_draw(&a, &b, 0).is_none());
        assert!(can_merge_draw(&a, &b, PN_VKB_INST_STATE_KNOWN).is_none());
        assert!(can_merge_draw(&a, &b, PN_VKB_INST_ENABLED).is_none());
        for block in [
            PN_VKB_INST_SHADER_RW,
            PN_VKB_INST_DRAW_ID,
            PN_VKB_INST_BASE_INSTANCE,
            PN_VKB_INST_TF_ON,
            PN_VKB_INST_MESH,
            PN_VKB_INST_DIVISOR_GT1,
            PN_VKB_INST_COND_ACTIVE,
        ] {
            assert!(can_merge_draw(&a, &b, SAFE | block).is_none());
        }
        let mut mesh_a = base_draw(0, 1);
        mesh_a.prim = NVN_PRIM_MESH;
        let mut mesh_b = base_draw(1, 1);
        mesh_b.prim = NVN_PRIM_MESH;
        assert!(can_merge_draw(&mesh_a, &mesh_b, SAFE).is_none());
    }

    #[test]
    fn rejects_u32_overflow_and_negative_fields() {
        let near_max = base_draw(i32::MAX, 1);
        assert!(can_merge_draw(&near_max, &base_draw(i32::MAX, 1), SAFE).is_none());
        assert!(can_merge_draw(&base_draw(-1, 1), &base_draw(0, 1), SAFE).is_none());
        assert!(can_merge_draw(&base_draw(0, 0), &base_draw(1, 1), SAFE).is_none());
        assert!(checked_next_base(i32::MAX, 10, i32::MAX, 1).is_none());
    }

    #[test]
    fn stops_cleanly_at_batch_cap() {
        let mut buf = Vec::new();
        for i in 0..(PN_VKB_INSTANCE_MAX_BATCH + 10) {
            push_rec(&mut buf, OP_DRAW, &base_draw(i as i32, 1));
        }
        push_end(&mut buf);

        let mut out = base_draw(0, 0);
        let mut adv = 0usize;
        let merged = unsafe {
            pn_vkb_instance_coalesce_step(
                buf.as_ptr(),
                SAFE,
                0,
                (&mut out as *mut PDraw).cast(),
                &mut adv,
            )
        };
        assert_eq!(merged, PN_VKB_INSTANCE_MAX_BATCH);
        assert_eq!(out.instances, PN_VKB_INSTANCE_MAX_BATCH as i32);
        assert_eq!(
            adv,
            (PN_VKB_INSTANCE_MAX_BATCH as usize - 1) * (size_of::<OpHdr>() + size_of::<PDraw>())
        );
    }

    #[test]
    fn rejects_intervening_non_draw_record() {
        let mut buf = Vec::new();
        push_rec(&mut buf, OP_DRAW, &base_draw(0, 1));
        // Intervening OP_BARRIER (op 28, size 16)
        let bar = OpHdr { op: 28, size: 16 };
        unsafe {
            buf.extend_from_slice(std::slice::from_raw_parts(
                (&bar as *const OpHdr).cast::<u8>(),
                size_of::<OpHdr>(),
            ));
        }
        buf.extend_from_slice(&[0u8; 8]);
        push_rec(&mut buf, OP_DRAW, &base_draw(1, 1));
        push_end(&mut buf);

        let mut out = base_draw(0, 0);
        let mut adv = 999usize;
        let merged = unsafe {
            pn_vkb_instance_coalesce_step(
                buf.as_ptr(),
                SAFE,
                0,
                (&mut out as *mut PDraw).cast(),
                &mut adv,
            )
        };
        assert_eq!(merged, 1);
        assert_eq!(adv, 0);
    }

    #[test]
    fn rejects_mixed_draw_and_draw_idx() {
        let mut buf = Vec::new();
        push_rec(&mut buf, OP_DRAW, &base_draw(0, 1));
        push_rec(&mut buf, OP_DRAW_IDX, &base_draw_idx(1, 1));
        push_end(&mut buf);

        let mut out = base_draw(0, 0);
        let mut adv = 999usize;
        let merged = unsafe {
            pn_vkb_instance_coalesce_step(
                buf.as_ptr(),
                SAFE,
                0,
                (&mut out as *mut PDraw).cast(),
                &mut adv,
            )
        };
        assert_eq!(merged, 1);
        assert_eq!(adv, 0);
    }

    #[test]
    fn stats_line_formats_when_batches_exist() {
        let mut buf = Vec::new();
        push_rec(&mut buf, OP_DRAW, &base_draw(0, 1));
        push_rec(&mut buf, OP_DRAW, &base_draw(1, 1));
        push_end(&mut buf);
        let mut out = base_draw(0, 0);
        let mut adv = 0usize;
        let _ = unsafe {
            pn_vkb_instance_coalesce_step(
                buf.as_ptr(),
                SAFE,
                0,
                (&mut out as *mut PDraw).cast(),
                &mut adv,
            )
        };
        let mut line = [0i8; 256];
        unsafe { pn_vkb_instance_stats(line.as_mut_ptr(), line.len(), 1.0) };
        let text = unsafe { CStr::from_ptr(line.as_ptr()) }.to_str().unwrap();
        assert!(text.starts_with("instance coalesce:"), "got: {text}");
    }

    fn spv_word(op: u32, len: u32) -> u32 {
        (len << 16) | op
    }

    fn spv_module(body: &[u32]) -> Vec<u32> {
        let mut w = vec![SPV_MAGIC, 0x0001_0000, 0, 100, 0];
        w.extend_from_slice(body);
        w
    }

    fn spv_c0_header(scalar: bool, body: &mut Vec<u32>) {
        // Types: 1 = i32, 2 = u32 (also 1 for simplicity), 3 = vec4, 4 = array, 5 = struct, 6 = ptr_struct
        // Constants: 10 = 0, 11 = 1, 12 = 100, 13 = 401, 14 = 16
        body.extend_from_slice(&[
            spv_word(SPV_OP_DECORATE, 4),
            20,
            SPV_DEC_DESCRIPTOR_SET,
            0,
            spv_word(SPV_OP_DECORATE, 4),
            20,
            SPV_DEC_BINDING,
            0,
            spv_word(SPV_OP_TYPE_INT, 4),
            1,
            32,
            0,
            spv_word(SPV_OP_TYPE_VECTOR, 4),
            3,
            1,
            4,
            spv_word(SPV_OP_CONSTANT, 4),
            1,
            10,
            0,
            spv_word(SPV_OP_CONSTANT, 4),
            1,
            11,
            1,
            spv_word(SPV_OP_CONSTANT, 4),
            1,
            12,
            C0_BASE_INSTANCE_VEC4_ROW,
            spv_word(SPV_OP_CONSTANT, 4),
            1,
            13,
            C0_BASE_INSTANCE_SCALAR_WORD,
            spv_word(SPV_OP_CONSTANT, 4),
            1,
            14,
            16,
            spv_word(SPV_OP_TYPE_ARRAY, 4),
            4,
            if scalar { 1 } else { 3 },
            13,
            spv_word(SPV_OP_TYPE_STRUCT, 3),
            5,
            4,
            spv_word(SPV_OP_TYPE_POINTER, 4),
            6,
            2,
            5,
            spv_word(SPV_OP_VARIABLE, 4),
            6,
            20,
            2,
        ]);
    }

    #[test]
    fn spv_scan_rejects_builtin_base_instance_and_draw_index() {
        let bi = spv_module(&[
            spv_word(SPV_OP_DECORATE, 4),
            7,
            SPV_DEC_BUILTIN,
            SPV_BI_BASE_INSTANCE,
        ]);
        assert!(scan_inst_unsafe(&bi, &[]));
        let di = spv_module(&[
            spv_word(SPV_OP_DECORATE, 4),
            7,
            SPV_DEC_BUILTIN,
            SPV_BI_DRAW_INDEX,
        ]);
        assert!(scan_inst_unsafe(&di, &[]));
        let mbi = spv_module(&[
            spv_word(SPV_OP_MEMBER_DECORATE, 5),
            7,
            0,
            SPV_DEC_BUILTIN,
            SPV_BI_BASE_INSTANCE,
        ]);
        assert!(scan_inst_unsafe(&mbi, &[]));
        // BaseVertex (4424) is safe because base_vertex must match to coalesce.
        let bv = spv_module(&[spv_word(SPV_OP_DECORATE, 4), 7, SPV_DEC_BUILTIN, 4424]);
        assert!(!scan_inst_unsafe(&bv, &[]));
    }

    #[test]
    fn spv_scan_guards_c0_base_instance_and_dynamic_index() {
        // c0[0][100][1] == 0x644 -> unsafe
        let mut b = Vec::new();
        spv_c0_header(false, &mut b);
        b.extend_from_slice(&[spv_word(SPV_OP_ACCESS_CHAIN, 7), 6, 30, 20, 10, 12, 11]);
        assert!(scan_inst_unsafe(&spv_module(&b), &[0]));

        // c0[0][100] (whole vec4 covering 0x644) -> unsafe
        let mut b = Vec::new();
        spv_c0_header(false, &mut b);
        b.extend_from_slice(&[spv_word(SPV_OP_ACCESS_CHAIN, 6), 6, 30, 20, 10, 12]);
        assert!(scan_inst_unsafe(&spv_module(&b), &[0]));

        // c0[0][100][0] == 0x640 (different word in same row) -> safe
        let mut b = Vec::new();
        spv_c0_header(false, &mut b);
        b.extend_from_slice(&[spv_word(SPV_OP_ACCESS_CHAIN, 7), 6, 30, 20, 10, 12, 10]);
        assert!(!scan_inst_unsafe(&spv_module(&b), &[0]));

        // c0[0][1][0] == 0x10 -> safe
        let mut b = Vec::new();
        spv_c0_header(false, &mut b);
        b.extend_from_slice(&[spv_word(SPV_OP_ACCESS_CHAIN, 7), 6, 30, 20, 10, 11, 10]);
        assert!(!scan_inst_unsafe(&spv_module(&b), &[0]));

        // c0[0][dynamic_id] -> unsafe
        let mut b = Vec::new();
        spv_c0_header(false, &mut b);
        b.extend_from_slice(&[spv_word(SPV_OP_ACCESS_CHAIN, 7), 6, 30, 20, 10, 99, 10]);
        assert!(scan_inst_unsafe(&spv_module(&b), &[0]));

        // scalar c0[0][401] == 0x644 -> unsafe
        let mut b = Vec::new();
        spv_c0_header(true, &mut b);
        b.extend_from_slice(&[spv_word(SPV_OP_ACCESS_CHAIN, 6), 6, 30, 20, 10, 13]);
        assert!(scan_inst_unsafe(&spv_module(&b), &[0]));

        // malformed SPIR-V -> fail closed
        assert!(scan_inst_unsafe(&[0xdead_beef], &[0]));
        assert!(scan_inst_unsafe(&[], &[]));

        // OpPtrAccessChain (67) and OpInBoundsPtrAccessChain (70) on c0 -> fail closed
        let mut b = Vec::new();
        spv_c0_header(false, &mut b);
        b.extend_from_slice(&[spv_word(SPV_OP_PTR_ACCESS_CHAIN, 6), 6, 30, 20, 10, 11]);
        assert!(scan_inst_unsafe(&spv_module(&b), &[0]));

        let mut b = Vec::new();
        spv_c0_header(false, &mut b);
        b.extend_from_slice(&[
            spv_word(SPV_OP_IN_BOUNDS_PTR_ACCESS_CHAIN, 6),
            6,
            30,
            20,
            10,
            11,
        ]);
        assert!(scan_inst_unsafe(&spv_module(&b), &[0]));

        // vec4<f32> c0: safe at row 100 comp 0 / row 1 comp 0, unsafe at row 100 comp 1
        let spv_c0_vec4_elem = |elem_op: u32, elem_words: &[u32], access: &[u32]| -> Vec<u32> {
            let mut m = vec![
                spv_word(SPV_OP_DECORATE, 4),
                20,
                SPV_DEC_DESCRIPTOR_SET,
                0,
                spv_word(SPV_OP_DECORATE, 4),
                20,
                SPV_DEC_BINDING,
                0,
                spv_word(SPV_OP_TYPE_INT, 4),
                1,
                32,
                0,
                spv_word(elem_op, (2 + elem_words.len()) as u32),
                2,
            ];
            m.extend_from_slice(elem_words);
            m.extend_from_slice(&[
                spv_word(SPV_OP_TYPE_VECTOR, 4),
                3,
                2,
                4,
                spv_word(SPV_OP_CONSTANT, 4),
                1,
                10,
                0,
                spv_word(SPV_OP_CONSTANT, 4),
                1,
                11,
                1,
                spv_word(SPV_OP_CONSTANT, 4),
                1,
                12,
                C0_BASE_INSTANCE_VEC4_ROW,
                spv_word(SPV_OP_CONSTANT, 4),
                1,
                13,
                16,
                spv_word(SPV_OP_TYPE_ARRAY, 4),
                4,
                3,
                13,
                spv_word(SPV_OP_TYPE_STRUCT, 3),
                5,
                4,
                spv_word(SPV_OP_TYPE_POINTER, 4),
                6,
                2,
                5,
                spv_word(SPV_OP_VARIABLE, 4),
                6,
                20,
                2,
            ]);
            m.extend_from_slice(access);
            spv_module(&m)
        };
        assert!(!scan_inst_unsafe(
            &spv_c0_vec4_elem(
                SPV_OP_TYPE_FLOAT,
                &[32],
                &[spv_word(SPV_OP_ACCESS_CHAIN, 7), 6, 30, 20, 10, 12, 10]
            ),
            &[0]
        ));
        assert!(!scan_inst_unsafe(
            &spv_c0_vec4_elem(
                SPV_OP_TYPE_FLOAT,
                &[32],
                &[spv_word(SPV_OP_ACCESS_CHAIN, 7), 6, 30, 20, 10, 11, 10]
            ),
            &[0]
        ));
        assert!(scan_inst_unsafe(
            &spv_c0_vec4_elem(
                SPV_OP_TYPE_FLOAT,
                &[32],
                &[spv_word(SPV_OP_ACCESS_CHAIN, 7), 6, 30, 20, 10, 12, 11]
            ),
            &[0]
        ));
        // vec4<u64> c0 -> fail closed even at row 1 comp 0
        assert!(scan_inst_unsafe(
            &spv_c0_vec4_elem(
                SPV_OP_TYPE_INT,
                &[64, 0],
                &[spv_word(SPV_OP_ACCESS_CHAIN, 7), 6, 30, 20, 10, 11, 10]
            ),
            &[0]
        ));
    }

    #[test]
    fn unscanned_shader_fails_closed_and_clean_shader_passes() {
        let key_unknown = 0xdead_cafe_0000_0001u64;
        assert_eq!(shader_inst_safe(key_unknown), None);

        let key_clean = 0xdead_cafe_0000_0002u64;
        let mut b = Vec::new();
        spv_c0_header(false, &mut b);
        b.extend_from_slice(&[spv_word(SPV_OP_ACCESS_CHAIN, 7), 6, 30, 20, 10, 11, 10]);
        note_shader_spv(key_clean, &spv_module(&b), &[0]);
        assert_eq!(shader_inst_safe(key_clean), Some(true));

        let key_unsafe = 0xdead_cafe_0000_0003u64;
        let bi = spv_module(&[
            spv_word(SPV_OP_DECORATE, 4),
            7,
            SPV_DEC_BUILTIN,
            SPV_BI_BASE_INSTANCE,
        ]);
        note_shader_spv(key_unsafe, &bi, &[]);
        assert_eq!(shader_inst_safe(key_unsafe), Some(false));

        // Verify derive_state_flags fails closed for unscanned shaders even when state looks clean.
        let mut st: PnVkbState = unsafe { MaybeUninit::zeroed().assume_init() };
        st.tf_on = 0;
        let flags = derive_state_flags(&st, &[0, 0, 0, 0, 0], 0);
        assert_eq!(flags & PN_VKB_INST_STATE_KNOWN, 0);
    }

    #[test]
    fn coalesce_bails_out_early_on_non_matching_next_record() {
        let mut buf = Vec::new();
        let d0 = PDraw {
            prim: 4,
            first: 0,
            count: 6,
            instances: 1,
            base_instance: 0,
            ind: 0,
            mdi_cnt: 0,
            mdi_i: 0,
            mdi_n: 0,
            mdi_stride: 0,
        };
        push_rec(&mut buf, OP_DRAW, &d0);
        push_rec(&mut buf, 12 /* OP_SCISSOR */, &[0u32; 4]);
        let st: PnVkbState = unsafe { MaybeUninit::zeroed().assume_init() };
        let serials = [0u64; 5];
        let mut out = d0;
        let mut adv = 99usize;
        // SAFETY: `buf` contains two valid records; `out` and `adv` are writable.
        let merged = unsafe {
            pn_vkb_instance_coalesce(
                buf.as_ptr(),
                &st,
                serials.as_ptr(),
                0,
                (&raw mut out).cast(),
                &mut adv,
            )
        };
        assert_eq!(merged, 1);
        assert_eq!(adv, 0);
    }
}
