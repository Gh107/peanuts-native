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

/// Private internal block flag: a non-null geometry shader is bound (never part of the C ABI).
const INST_GEOM_SHADER: u32 = 1 << 9;
/// Private internal block flag: a bound shader references `DMSH_VK_KIND_GMEM_LOG` (never part of the C ABI).
const INST_GMEM_LOG: u32 = 1 << 10;
/// `VKA_BAD_MISSING` (`vka.h`: `1u << VKA_NSTAGE`, where `VKA_NSTAGE == 8`).
pub(crate) const VKA_BAD_MISSING: u32 = 1 << 8;

/// Any flag that blocks instancing coalescing.
const BLOCK_MASK: u32 = PN_VKB_INST_SHADER_RW
    | PN_VKB_INST_DRAW_ID
    | PN_VKB_INST_BASE_INSTANCE
    | PN_VKB_INST_TF_ON
    | PN_VKB_INST_MESH
    | PN_VKB_INST_DIVISOR_GT1
    | PN_VKB_INST_COND_ACTIVE
    | INST_GEOM_SHADER
    | INST_GMEM_LOG;

/// `NVN_PRIM_MESH` (`nvn_obj.h`).
const NVN_PRIM_MESH: i32 = 0x100;
/// `NVN_INDEX_TYPE_UNSIGNED_INT` (`nvn.h`).
const NVN_INDEX_TYPE_UNSIGNED_INT: i32 = 2;
/// Shortest valid direct `OP_DRAW` record (`op_hdr` + up to `ind`).
const MIN_DRAW_REC: u32 = 32;
/// Shortest valid direct `OP_DRAW_IDX` record (`op_hdr` + up to `ind`).
const MIN_DRAW_IDX_REC: u32 = 40;

/// `dmsh_abi_vk.h` binding constants.
const DMSH_VK_KIND_SBUF: u8 = 5;
const DMSH_VK_KIND_SBUF_UBO: u8 = 6;
const DMSH_VK_KIND_UBO_PTR: u8 = 7;
const DMSH_VK_KIND_IMG: u8 = 10;
const DMSH_VK_KIND_GMEM_MAP: u8 = 20;
const DMSH_VK_KIND_GMEM_LOG: u8 = 21;
const DMSH_VK_KIND_IMG_UBO: u8 = 25;
const DMSH_VK_KIND_UNKNOWN: u8 = 255;
const DMSH_VK_BF_RW: u8 = 1;
const DMSH_VK_BF_ATOMIC: u8 = 2;

static COALESCED_BATCHES: AtomicU64 = AtomicU64::new(0);
static COALESCED_DRAWS: AtomicU64 = AtomicU64::new(0);
static LAST_BATCHES: AtomicU64 = AtomicU64::new(0);
static LAST_DRAWS: AtomicU64 = AtomicU64::new(0);
static RO_EXEMPTED: AtomicU64 = AtomicU64::new(0);

/// Concrete reason why a draw pair or draw run was rejected by the instancing coalescer.
#[repr(usize)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RejectReason {
    NextOpMismatch = 0,
    NonDirectOrMesh = 1,
    DivisorGt1 = 2,
    TfOn = 3,
    CondActive = 4,
    ShaderRw = 5,
    BaseInstance = 6,
    DrawId = 7,
    StateUnknown = 8,
    BadDrawFields = 9,
    NonContiguousBase = 10,
    FirstOrCountMismatch = 11,
    IndexMismatch = 12,
    MaxBatch = 13,
    GeomShader = 14,
    GmemLog = 15,
}

impl RejectReason {
    const COUNT: usize = 16;
    const ALL: [Self; Self::COUNT] = [
        Self::NextOpMismatch,
        Self::NonDirectOrMesh,
        Self::DivisorGt1,
        Self::TfOn,
        Self::CondActive,
        Self::ShaderRw,
        Self::BaseInstance,
        Self::DrawId,
        Self::StateUnknown,
        Self::BadDrawFields,
        Self::NonContiguousBase,
        Self::FirstOrCountMismatch,
        Self::IndexMismatch,
        Self::MaxBatch,
        Self::GeomShader,
        Self::GmemLog,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::NextOpMismatch => "next_op_mismatch",
            Self::NonDirectOrMesh => "non_direct_or_mesh",
            Self::DivisorGt1 => "divisor_gt1",
            Self::TfOn => "tf_on",
            Self::CondActive => "cond_active",
            Self::ShaderRw => "shader_rw",
            Self::BaseInstance => "base_instance",
            Self::DrawId => "draw_id",
            Self::StateUnknown => "state_unknown",
            Self::BadDrawFields => "bad_draw_fields",
            Self::NonContiguousBase => "non_contiguous_base",
            Self::FirstOrCountMismatch => "first_or_count_mismatch",
            Self::IndexMismatch => "index_mismatch",
            Self::MaxBatch => "max_batch",
            Self::GeomShader => "geom_shader",
            Self::GmemLog => "gmem_log",
        }
    }
}

static REJECT_REASONS: [AtomicU64; RejectReason::COUNT] =
    [const { AtomicU64::new(0) }; RejectReason::COUNT];
static LAST_REJECT_REASONS: [AtomicU64; RejectReason::COUNT] =
    [const { AtomicU64::new(0) }; RejectReason::COUNT];

#[inline]
fn record_reject(reason: RejectReason) {
    REJECT_REASONS[reason as usize].fetch_add(1, Relaxed);
}

#[inline]
fn format_rejects_list(counts: &[u64; RejectReason::COUNT]) -> String {
    let mut parts = Vec::new();
    for r in RejectReason::ALL {
        let n = counts[r as usize];
        if n != 0 {
            parts.push(format!("{}={n}", r.label()));
        }
    }
    parts.join(",")
}

/// Formats cumulative instancing coalescer totals and rejection counts for `ctl: stats`.
/// Returns `None` if no merges or rejections have occurred.
pub(crate) fn format_stats_line() -> Option<String> {
    let runs = COALESCED_BATCHES.load(Relaxed);
    let draws = COALESCED_DRAWS.load(Relaxed);
    let saved = draws.saturating_sub(runs);
    let mut rejects = [0u64; RejectReason::COUNT];
    let mut total_rejects = 0u64;
    for r in RejectReason::ALL {
        let n = REJECT_REASONS[r as usize].load(Relaxed);
        rejects[r as usize] = n;
        total_rejects = total_rejects.saturating_add(n);
    }
    if runs == 0 && total_rejects == 0 {
        return None;
    }
    let detail = format_rejects_list(&rejects);
    let ro = RO_EXEMPTED.load(Relaxed);
    let ro_suffix = if ro != 0 {
        format!(" ro_exempted={ro}")
    } else {
        String::new()
    };
    if detail.is_empty() {
        Some(format!(
            "ctl: instance coalesce: runs={runs} saved={saved} rejects=0{ro_suffix}"
        ))
    } else {
        Some(format!(
            "ctl: instance coalesce: runs={runs} saved={saved} rejects={total_rejects} ({detail}){ro_suffix}"
        ))
    }
}

/// Classification result from scanning a shader's SPIR-V for instancing safety.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShaderInstVerdict {
    Safe = 0,
    BaseInstance = 1,
    DrawIndex = 2,
}

/// Full SPIR-V instancing analysis cached per shader key.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ShaderInstInfo {
    verdict: ShaderInstVerdict,
    /// `Some(written)` lists every `(set, binding)` that the SPIR-V module may write through a
    /// store, atomic, copy-memory, image-write, texel-pointer, or escaping pointer/call.
    /// `None` fails closed (every `DMSH_VK_BF_RW` binding is treated as writable).
    written_binds: Option<Vec<(u32, u32)>>,
    /// True if any store/atomic/copy-memory writes through a `PhysicalStorageBuffer` pointer.
    has_phys_write: bool,
}

impl ShaderInstInfo {
    const fn fail_closed(verdict: ShaderInstVerdict) -> Self {
        Self {
            verdict,
            written_binds: None,
            has_phys_write: true,
        }
    }

    /// Returns `true` only when a `DMSH_VK_BF_RW`-flagged binding is provably read-only in SPIR-V.
    #[inline]
    fn binding_is_provably_ro(&self, kind: u8, set: u32, binding: u32) -> bool {
        let Some(written) = &self.written_binds else {
            return false;
        };
        let allowed_kind = match kind {
            DMSH_VK_KIND_SBUF
            | DMSH_VK_KIND_SBUF_UBO
            | DMSH_VK_KIND_UBO_PTR
            | DMSH_VK_KIND_IMG
            | DMSH_VK_KIND_IMG_UBO => true,
            DMSH_VK_KIND_GMEM_MAP => !self.has_phys_write,
            _ => false,
        };
        allowed_kind && !written.contains(&(set, binding))
    }
}

/// Per-shader instancing safety cache populated from decoded SPIR-V in `pipeline::shaders`.
/// Missing entries fail closed.
static SHADER_INST_SAFE: LazyLock<RwLock<HashMap<u64, ShaderInstInfo>>> =
    LazyLock::new(RwLock::default);

/// SPIR-V constants for [`scan_inst_unsafe`] and write-set analysis.
const SPV_MAGIC: u32 = 0x0723_0203;
const SPV_OP_EXT_INST: u32 = 12;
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
const SPV_OP_STORE: u32 = 62;
const SPV_OP_COPY_MEMORY: u32 = 63;
const SPV_OP_COPY_MEMORY_SIZED: u32 = 64;
const SPV_OP_ACCESS_CHAIN: u32 = 65;
const SPV_OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
const SPV_OP_PTR_ACCESS_CHAIN: u32 = 67;
const SPV_OP_IN_BOUNDS_PTR_ACCESS_CHAIN: u32 = 70;
const SPV_OP_DECORATE: u32 = 71;
const SPV_OP_MEMBER_DECORATE: u32 = 72;
const SPV_OP_COPY_OBJECT: u32 = 83;
const SPV_OP_IMAGE_WRITE: u32 = 99;
const SPV_OP_IMAGE_TEXEL_POINTER: u32 = 100;
const SPV_OP_CONVERT_U_TO_PTR: u32 = 120;
const SPV_OP_BITCAST: u32 = 124;
const SPV_OP_SELECT: u32 = 169;
const SPV_OP_ATOMIC_STORE: u32 = 228;
const SPV_OP_ATOMIC_FIRST_RMW: u32 = 229;
const SPV_OP_ATOMIC_LAST_RMW: u32 = 244;
const SPV_OP_PHI: u32 = 245;
const SPV_OP_ATOMIC_F_MIN_EXT: u32 = 5614;
const SPV_OP_ATOMIC_F_MAX_EXT: u32 = 5615;
const SPV_OP_ATOMIC_F_ADD_EXT: u32 = 6035;
const SPV_DEC_BUILTIN: u32 = 11;
const SPV_DEC_BINDING: u32 = 33;
const SPV_DEC_DESCRIPTOR_SET: u32 = 34;
const SPV_BI_BASE_INSTANCE: u32 = 4425;
const SPV_BI_DRAW_INDEX: u32 = 4426;
const SPV_SC_UNIFORM_CONSTANT: u32 = 0;
const SPV_SC_INPUT: u32 = 1;
const SPV_SC_UNIFORM: u32 = 2;
const SPV_SC_OUTPUT: u32 = 3;
const SPV_SC_WORKGROUP: u32 = 4;
const SPV_SC_PRIVATE: u32 = 6;
const SPV_SC_FUNCTION: u32 = 7;
const SPV_SC_STORAGE_BUFFER: u32 = 12;
const SPV_SC_PHYSICAL_STORAGE_BUFFER: u32 = 5349;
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
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn scan_inst_unsafe(words: &[u32], c0_bindings: &[u32]) -> bool {
    scan_inst_info(words, c0_bindings).verdict != ShaderInstVerdict::Safe
}

/// Merges sorted source variable IDs into `map[dst]`; returns `true` when `map[dst]` changed.
fn merge_var_set(map: &mut HashMap<u32, Vec<u32>>, dst: u32, srcs: &[u32]) -> bool {
    if srcs.is_empty() {
        return false;
    }
    let entry = map.entry(dst).or_default();
    let mut changed = false;
    for &v in srcs {
        if let Err(pos) = entry.binary_search(&v) {
            entry.insert(pos, v);
            changed = true;
        }
    }
    changed
}

/// Checks whether a SPIR-V opcode mutates memory via a pointer operand.
#[inline]
fn is_rmw_atomic_op(op: u32) -> bool {
    (SPV_OP_ATOMIC_FIRST_RMW..=SPV_OP_ATOMIC_LAST_RMW).contains(&op)
        || matches!(
            op,
            SPV_OP_ATOMIC_F_MIN_EXT | SPV_OP_ATOMIC_F_MAX_EXT | SPV_OP_ATOMIC_F_ADD_EXT
        )
}

#[inline]
fn is_local_storage_class(sc: u32) -> bool {
    matches!(
        sc,
        SPV_SC_INPUT | SPV_SC_OUTPUT | SPV_SC_WORKGROUP | SPV_SC_PRIVATE | SPV_SC_FUNCTION
    )
}

/// Scans decoded SPIR-V words to compute the conservative set of descriptor `(set, binding)` pairs
/// that may be written. Fails closed on malformed input, pointer escapes, unknown memory targets,
/// or alias-propagation overflow.
fn scan_inst_write_info(
    words: &[u32],
    dec_set: &HashMap<u32, u32>,
    dec_bind: &HashMap<u32, u32>,
    ptr_sc: &HashMap<u32, u32>,
    vars: &[(u32, u32)],
) -> (Option<Vec<(u32, u32)>>, bool) {
    let mut desc_alias: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut desc_loc: HashMap<u32, (u32, u32)> = HashMap::new();
    let mut local_ptrs: HashSet<u32> = HashSet::new();
    let mut phys_ptrs: HashSet<u32> = HashSet::new();
    let mut has_phys_ptr_ty = false;

    for &(vid, pty) in vars {
        let Some(&sc) = ptr_sc.get(&pty) else {
            return (None, true);
        };
        match sc {
            SPV_SC_UNIFORM_CONSTANT | SPV_SC_UNIFORM | SPV_SC_STORAGE_BUFFER => {
                let (Some(&set), Some(&bind)) = (dec_set.get(&vid), dec_bind.get(&vid)) else {
                    return (None, true);
                };
                desc_loc.insert(vid, (set, bind));
                desc_alias.insert(vid, vec![vid]);
            }
            SPV_SC_PHYSICAL_STORAGE_BUFFER => {
                phys_ptrs.insert(vid);
                has_phys_ptr_ty = true;
            }
            _ if is_local_storage_class(sc) => {
                local_ptrs.insert(vid);
            }
            _ => {
                return (None, true);
            }
        }
    }
    if ptr_sc
        .values()
        .any(|&sc| sc == SPV_SC_PHYSICAL_STORAGE_BUFFER)
    {
        has_phys_ptr_ty = true;
    }

    let mut img_loads: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut changed = true;
    let mut iters = 0usize;
    while changed {
        changed = false;
        iters += 1;
        if iters > 32 || desc_alias.len() > 4096 || img_loads.len() > 4096 {
            return (None, true);
        }
        let mut i = 5usize;
        while i < words.len() {
            let len = (words[i] >> 16) as usize;
            let op = words[i] & 0xffff;
            let x = &words[i..i + len];
            match op {
                SPV_OP_CONVERT_U_TO_PTR if len >= 4 => {
                    if ptr_sc.get(&x[1]) == Some(&SPV_SC_PHYSICAL_STORAGE_BUFFER) {
                        changed |= phys_ptrs.insert(x[2]);
                    }
                }
                SPV_OP_ACCESS_CHAIN
                | SPV_OP_IN_BOUNDS_ACCESS_CHAIN
                | SPV_OP_PTR_ACCESS_CHAIN
                | SPV_OP_IN_BOUNDS_PTR_ACCESS_CHAIN
                    if len >= 4 =>
                {
                    let (res_ty, res, base) = (x[1], x[2], x[3]);
                    if let Some(srcs) = desc_alias.get(&base).cloned() {
                        changed |= merge_var_set(&mut desc_alias, res, &srcs);
                    }
                    if phys_ptrs.contains(&base)
                        || ptr_sc.get(&res_ty) == Some(&SPV_SC_PHYSICAL_STORAGE_BUFFER)
                    {
                        changed |= phys_ptrs.insert(res);
                    } else if local_ptrs.contains(&base) {
                        changed |= local_ptrs.insert(res);
                    }
                }
                SPV_OP_COPY_OBJECT | SPV_OP_BITCAST if len >= 4 => {
                    let (res_ty, res, src) = (x[1], x[2], x[3]);
                    if let Some(srcs) = desc_alias.get(&src).cloned() {
                        changed |= merge_var_set(&mut desc_alias, res, &srcs);
                    }
                    if let Some(srcs) = img_loads.get(&src).cloned() {
                        changed |= merge_var_set(&mut img_loads, res, &srcs);
                    }
                    if phys_ptrs.contains(&src)
                        || ptr_sc.get(&res_ty) == Some(&SPV_SC_PHYSICAL_STORAGE_BUFFER)
                    {
                        changed |= phys_ptrs.insert(res);
                    } else if local_ptrs.contains(&src) {
                        changed |= local_ptrs.insert(res);
                    }
                }
                SPV_OP_SELECT if len >= 6 => {
                    let (res_ty, res, a, b) = (x[1], x[2], x[4], x[5]);
                    for src in [a, b] {
                        if let Some(srcs) = desc_alias.get(&src).cloned() {
                            changed |= merge_var_set(&mut desc_alias, res, &srcs);
                        }
                        if let Some(srcs) = img_loads.get(&src).cloned() {
                            changed |= merge_var_set(&mut img_loads, res, &srcs);
                        }
                    }
                    if phys_ptrs.contains(&a)
                        || phys_ptrs.contains(&b)
                        || ptr_sc.get(&res_ty) == Some(&SPV_SC_PHYSICAL_STORAGE_BUFFER)
                    {
                        changed |= phys_ptrs.insert(res);
                    } else if local_ptrs.contains(&a) && local_ptrs.contains(&b) {
                        changed |= local_ptrs.insert(res);
                    }
                }
                SPV_OP_PHI if len >= 5 => {
                    let (res_ty, res) = (x[1], x[2]);
                    let mut all_local = true;
                    let mut any_phys = ptr_sc.get(&res_ty) == Some(&SPV_SC_PHYSICAL_STORAGE_BUFFER);
                    let mut k = 3usize;
                    while k + 1 < len {
                        let src = x[k];
                        if let Some(srcs) = desc_alias.get(&src).cloned() {
                            changed |= merge_var_set(&mut desc_alias, res, &srcs);
                        }
                        if let Some(srcs) = img_loads.get(&src).cloned() {
                            changed |= merge_var_set(&mut img_loads, res, &srcs);
                        }
                        if phys_ptrs.contains(&src) {
                            any_phys = true;
                        }
                        if !local_ptrs.contains(&src) {
                            all_local = false;
                        }
                        k += 2;
                    }
                    if any_phys {
                        changed |= phys_ptrs.insert(res);
                    } else if all_local {
                        changed |= local_ptrs.insert(res);
                    }
                }
                SPV_OP_LOAD if len >= 4 => {
                    let (res_ty, res, ptr) = (x[1], x[2], x[3]);
                    if let Some(srcs) = desc_alias.get(&ptr).cloned() {
                        changed |= merge_var_set(&mut img_loads, res, &srcs);
                    }
                    if ptr_sc.get(&res_ty) == Some(&SPV_SC_PHYSICAL_STORAGE_BUFFER) {
                        changed |= phys_ptrs.insert(res);
                    }
                }
                _ => {}
            }
            i += len;
        }
    }

    let mut written_vars: HashSet<u32> = HashSet::new();
    let mut has_phys_write = false;
    let classify_write_ptr =
        |ptr: u32, written: &mut HashSet<u32>, phys_write: &mut bool| -> bool {
            let mut matched = false;
            if let Some(srcs) = desc_alias.get(&ptr) {
                for &v in srcs {
                    written.insert(v);
                }
                matched = true;
            }
            if phys_ptrs.contains(&ptr) {
                *phys_write = true;
                matched = true;
            }
            if matched {
                return true;
            }
            local_ptrs.contains(&ptr)
        };

    let mut i = 5usize;
    while i < words.len() {
        let len = (words[i] >> 16) as usize;
        let op = words[i] & 0xffff;
        let x = &words[i..i + len];
        match op {
            SPV_OP_STORE if len >= 3 => {
                if desc_alias.contains_key(&x[2]) {
                    return (None, true);
                }
                if !classify_write_ptr(x[1], &mut written_vars, &mut has_phys_write) {
                    return (None, has_phys_ptr_ty);
                }
            }
            SPV_OP_COPY_MEMORY | SPV_OP_COPY_MEMORY_SIZED if len >= 3 => {
                if !classify_write_ptr(x[1], &mut written_vars, &mut has_phys_write) {
                    return (None, has_phys_ptr_ty);
                }
            }
            SPV_OP_ATOMIC_STORE if len >= 2 => {
                if !classify_write_ptr(x[1], &mut written_vars, &mut has_phys_write) {
                    return (None, has_phys_ptr_ty);
                }
            }
            _ if is_rmw_atomic_op(op) && len >= 4 => {
                if !classify_write_ptr(x[3], &mut written_vars, &mut has_phys_write) {
                    return (None, has_phys_ptr_ty);
                }
            }
            SPV_OP_IMAGE_WRITE if len >= 4 => {
                if let Some(srcs) = img_loads.get(&x[1]) {
                    for &v in srcs {
                        written_vars.insert(v);
                    }
                } else {
                    return (None, has_phys_ptr_ty);
                }
            }
            SPV_OP_IMAGE_TEXEL_POINTER if len >= 4 => {
                if let Some(srcs) = desc_alias.get(&x[3]) {
                    for &v in srcs {
                        written_vars.insert(v);
                    }
                } else {
                    return (None, has_phys_ptr_ty);
                }
            }
            SPV_OP_FUNCTION_CALL if len >= 4 => {
                for arg in &x[4..] {
                    if let Some(srcs) = desc_alias.get(arg) {
                        for &v in srcs {
                            written_vars.insert(v);
                        }
                    }
                    if phys_ptrs.contains(arg) {
                        has_phys_write = true;
                    }
                }
            }
            SPV_OP_EXT_INST if len >= 5 => {
                for arg in &x[5..] {
                    if let Some(srcs) = desc_alias.get(arg) {
                        for &v in srcs {
                            written_vars.insert(v);
                        }
                    }
                }
            }
            _ => {}
        }
        i += len;
    }

    let mut written_binds: Vec<(u32, u32)> = written_vars
        .into_iter()
        .filter_map(|vid| desc_loc.get(&vid).copied())
        .collect();
    written_binds.sort_unstable();
    written_binds.dedup();
    (Some(written_binds), has_phys_write)
}

fn scan_inst_info(words: &[u32], c0_bindings: &[u32]) -> ShaderInstInfo {
    if words.len() < 5 || words[0] != SPV_MAGIC {
        return ShaderInstInfo::fail_closed(ShaderInstVerdict::BaseInstance);
    }
    let mut int32_types = HashSet::<u32>::new();
    let mut float32_types = HashSet::<u32>::new();
    let mut vec4_raw = HashMap::<u32, u32>::new();
    let mut array_elem = HashMap::<u32, u32>::new();
    let mut struct_members = HashMap::<u32, Vec<u32>>::new();
    let mut ptr_sc = HashMap::<u32, u32>::new();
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
            return ShaderInstInfo::fail_closed(ShaderInstVerdict::BaseInstance);
        }
        let x = &words[i..i + len];
        match op {
            SPV_OP_DECORATE if len >= 4 => match x[2] {
                SPV_DEC_BUILTIN if x[3] == SPV_BI_BASE_INSTANCE => {
                    return ShaderInstInfo::fail_closed(ShaderInstVerdict::BaseInstance);
                }
                SPV_DEC_BUILTIN if x[3] == SPV_BI_DRAW_INDEX => {
                    return ShaderInstInfo::fail_closed(ShaderInstVerdict::DrawIndex);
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
                if x[3] == SPV_DEC_BUILTIN {
                    if x[4] == SPV_BI_BASE_INSTANCE {
                        return ShaderInstInfo::fail_closed(ShaderInstVerdict::BaseInstance);
                    }
                    if x[4] == SPV_BI_DRAW_INDEX {
                        return ShaderInstInfo::fail_closed(ShaderInstVerdict::DrawIndex);
                    }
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
                ptr_sc.insert(x[1], x[2]);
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

    let mut verdict = ShaderInstVerdict::Safe;
    if !c0_bindings.is_empty() {
        let vec4_types: HashSet<u32> = vec4_raw
            .into_iter()
            .filter(|(_, et)| int32_types.contains(et) || float32_types.contains(et))
            .map(|(vt, _)| vt)
            .collect();
        let mut c0_vars: HashMap<u32, C0Elem> = HashMap::new();
        for &(vid, pty) in &vars {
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
                verdict = ShaderInstVerdict::BaseInstance;
                break;
            };
            let Some(members) = struct_members.get(&sty) else {
                verdict = ShaderInstVerdict::BaseInstance;
                break;
            };
            if members.len() != 1 {
                verdict = ShaderInstVerdict::BaseInstance;
                break;
            }
            let Some(&elem_ty) = array_elem.get(&members[0]) else {
                verdict = ShaderInstVerdict::BaseInstance;
                break;
            };
            let elem_kind = if vec4_types.contains(&elem_ty) {
                C0Elem::Vec4
            } else if int32_types.contains(&elem_ty) {
                C0Elem::Scalar32
            } else {
                verdict = ShaderInstVerdict::BaseInstance;
                break;
            };
            c0_vars.insert(vid, elem_kind);
        }
        if verdict == ShaderInstVerdict::Safe && !c0_vars.is_empty() {
            // Pass 2: check every reference to a c0 variable.
            i = 5;
            while i < words.len() {
                let len = (words[i] >> 16) as usize;
                let op = words[i] & 0xffff;
                let x = &words[i..i + len];
                match op {
                    SPV_OP_LOAD | SPV_OP_COPY_OBJECT if len >= 4 && c0_vars.contains_key(&x[3]) => {
                        verdict = ShaderInstVerdict::BaseInstance;
                        break;
                    }
                    SPV_OP_PTR_ACCESS_CHAIN | SPV_OP_IN_BOUNDS_PTR_ACCESS_CHAIN
                        if len >= 4 && c0_vars.contains_key(&x[3]) =>
                    {
                        verdict = ShaderInstVerdict::BaseInstance;
                        break;
                    }
                    SPV_OP_FUNCTION_CALL if len >= 4 => {
                        if x[4..].iter().any(|arg| c0_vars.contains_key(arg)) {
                            verdict = ShaderInstVerdict::BaseInstance;
                            break;
                        }
                    }
                    SPV_OP_ACCESS_CHAIN | SPV_OP_IN_BOUNDS_ACCESS_CHAIN if len >= 4 => {
                        if let Some(&kind) = c0_vars.get(&x[3]) {
                            if len < 6 || const_i32.get(&x[4]) != Some(&0) {
                                verdict = ShaderInstVerdict::BaseInstance;
                                break;
                            }
                            let Some(&idx) = const_i32.get(&x[5]) else {
                                verdict = ShaderInstVerdict::BaseInstance;
                                break;
                            };
                            match kind {
                                C0Elem::Vec4 if idx == C0_BASE_INSTANCE_VEC4_ROW => {
                                    if len < 7 {
                                        verdict = ShaderInstVerdict::BaseInstance;
                                        break;
                                    }
                                    match const_i32.get(&x[6]) {
                                        Some(&c) if c != C0_BASE_INSTANCE_VEC4_COMP => {}
                                        _ => {
                                            verdict = ShaderInstVerdict::BaseInstance;
                                            break;
                                        }
                                    }
                                }
                                C0Elem::Scalar32 if idx == C0_BASE_INSTANCE_SCALAR_WORD => {
                                    verdict = ShaderInstVerdict::BaseInstance;
                                    break;
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
                i += len;
            }
        }
    }

    if verdict != ShaderInstVerdict::Safe {
        return ShaderInstInfo::fail_closed(verdict);
    }
    let (written_binds, has_phys_write) =
        scan_inst_write_info(words, &dec_set, &dec_bind, &ptr_sc, &vars);
    ShaderInstInfo {
        verdict,
        written_binds,
        has_phys_write,
    }
}

#[cfg(test)]
fn scan_inst_verdict(words: &[u32], c0_bindings: &[u32]) -> ShaderInstVerdict {
    scan_inst_info(words, c0_bindings).verdict
}

/// Records a shader's SPIR-V instancing safety scan result in [`SHADER_INST_SAFE`].
pub(crate) fn note_shader_spv(key: u64, words: &[u32], c0_bindings: &[u32]) {
    let info = scan_inst_info(words, c0_bindings);
    if let Ok(mut map) = SHADER_INST_SAFE.write() {
        map.insert(key, info);
    }
}

#[cfg(test)]
#[inline]
fn shader_inst_safe(key: u64) -> Option<bool> {
    SHADER_INST_SAFE
        .read()
        .ok()?
        .get(&key)
        .map(|info| info.verdict == ShaderInstVerdict::Safe)
}

/// Snapshot of cumulative coalescer counters.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbInstStats {
    pub batches: u64,
    pub draws: u64,
}

#[inline]
fn flags_reject_reason(flags: u32) -> Option<RejectReason> {
    if (flags & PN_VKB_INST_ENABLED) == 0 {
        return Some(RejectReason::StateUnknown);
    }
    if (flags & PN_VKB_INST_COND_ACTIVE) != 0 {
        return Some(RejectReason::CondActive);
    }
    if (flags & PN_VKB_INST_TF_ON) != 0 {
        return Some(RejectReason::TfOn);
    }
    if (flags & PN_VKB_INST_MESH) != 0 {
        return Some(RejectReason::NonDirectOrMesh);
    }
    if (flags & PN_VKB_INST_DIVISOR_GT1) != 0 {
        return Some(RejectReason::DivisorGt1);
    }
    if (flags & INST_GEOM_SHADER) != 0 {
        return Some(RejectReason::GeomShader);
    }
    if (flags & INST_GMEM_LOG) != 0 {
        return Some(RejectReason::GmemLog);
    }
    if (flags & PN_VKB_INST_SHADER_RW) != 0 {
        return Some(RejectReason::ShaderRw);
    }
    if (flags & PN_VKB_INST_DRAW_ID) != 0 {
        return Some(RejectReason::DrawId);
    }
    if (flags & PN_VKB_INST_BASE_INSTANCE) != 0 {
        return Some(RejectReason::BaseInstance);
    }
    if (flags & PN_VKB_INST_STATE_KNOWN) == 0 {
        return Some(RejectReason::StateUnknown);
    }
    None
}

#[inline]
fn flags_allow_coalesce(flags: u32) -> bool {
    (flags & PN_VKB_INST_ENABLED) != 0
        && (flags & PN_VKB_INST_STATE_KNOWN) != 0
        && (flags & BLOCK_MASK) == 0
}

#[inline]
fn check_next_base(
    cur_base: i32,
    cur_inst: i32,
    next_base: i32,
    next_inst: i32,
) -> Result<i32, RejectReason> {
    if cur_base < 0 || cur_inst < 1 || next_base < 0 || next_inst < 1 {
        return Err(RejectReason::BadDrawFields);
    }
    let cb = cur_base as u32;
    let ci = cur_inst as u32;
    let nb = next_base as u32;
    let ni = next_inst as u32;
    let expected = cb.checked_add(ci).ok_or(RejectReason::NonContiguousBase)?;
    if nb != expected {
        return Err(RejectReason::NonContiguousBase);
    }
    let _end = expected
        .checked_add(ni)
        .ok_or(RejectReason::BadDrawFields)?;
    let total = ci.checked_add(ni).ok_or(RejectReason::BadDrawFields)?;
    i32::try_from(total).map_err(|_| RejectReason::BadDrawFields)
}

#[cfg(test)]
#[inline]
fn checked_next_base(cur_base: i32, cur_inst: i32, next_base: i32, next_inst: i32) -> Option<i32> {
    check_next_base(cur_base, cur_inst, next_base, next_inst).ok()
}

#[inline]
fn check_merge_draw(cur: &PDraw, next: &PDraw, flags: u32) -> Result<i32, RejectReason> {
    if let Some(reason) = flags_reject_reason(flags) {
        return Err(reason);
    }
    if cur.ind != 0 || next.ind != 0 || cur.mdi_cnt != 0 || next.mdi_cnt != 0 {
        return Err(RejectReason::NonDirectOrMesh);
    }
    if cur.prim == NVN_PRIM_MESH || next.prim == NVN_PRIM_MESH {
        return Err(RejectReason::NonDirectOrMesh);
    }
    if cur.count <= 0 || next.count <= 0 {
        return Err(RejectReason::BadDrawFields);
    }
    if cur.prim != next.prim || cur.first != next.first || cur.count != next.count {
        return Err(RejectReason::FirstOrCountMismatch);
    }
    check_next_base(
        cur.base_instance,
        cur.instances,
        next.base_instance,
        next.instances,
    )
}

/// Checks whether two direct non-indexed `PDraw` records can be merged into one instanced draw.
#[inline]
pub fn can_merge_draw(cur: &PDraw, next: &PDraw, flags: u32) -> Option<i32> {
    check_merge_draw(cur, next, flags).ok()
}

#[inline]
fn check_merge_draw_idx(cur: &PDrawIdx, next: &PDrawIdx, flags: u32) -> Result<i32, RejectReason> {
    if let Some(reason) = flags_reject_reason(flags) {
        return Err(reason);
    }
    if cur.ind != 0 || next.ind != 0 || cur.mdi_cnt != 0 || next.mdi_cnt != 0 {
        return Err(RejectReason::NonDirectOrMesh);
    }
    if cur.prim == NVN_PRIM_MESH || next.prim == NVN_PRIM_MESH {
        return Err(RejectReason::NonDirectOrMesh);
    }
    if cur.itype < 0 || cur.itype > NVN_INDEX_TYPE_UNSIGNED_INT || cur.count <= 0 || next.count <= 0
    {
        return Err(RejectReason::BadDrawFields);
    }
    if cur.prim != next.prim || cur.count != next.count {
        return Err(RejectReason::FirstOrCountMismatch);
    }
    if cur.itype != next.itype || cur.base_vertex != next.base_vertex || cur.ibuf != next.ibuf {
        return Err(RejectReason::IndexMismatch);
    }
    check_next_base(
        cur.base_instance,
        cur.instances,
        next.base_instance,
        next.instances,
    )
}

/// Checks whether two direct indexed `PDrawIdx` records can be merged into one instanced draw.
#[inline]
pub fn can_merge_draw_idx(cur: &PDrawIdx, next: &PDrawIdx, flags: u32) -> Option<i32> {
    check_merge_draw_idx(cur, next, flags).ok()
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
    let mut drejects = [0u64; RejectReason::COUNT];
    let mut total_dr = 0u64;
    for r in RejectReason::ALL {
        let idx = r as usize;
        let cur = REJECT_REASONS[idx].load(Relaxed);
        let prev = LAST_REJECT_REASONS[idx].swap(cur, Relaxed);
        let d = cur.saturating_sub(prev);
        drejects[idx] = d;
        total_dr = total_dr.saturating_add(d);
    }
    if (db == 0 && total_dr == 0) || frames <= 0.0 {
        // SAFETY: cap > 0 and out is writable.
        unsafe { *out = 0 };
        return;
    }
    let saved = dd.saturating_sub(db);
    let avg = if db > 0 { dd as f64 / db as f64 } else { 0.0 };
    let rej_str = format_rejects_list(&drejects);
    let line = if total_dr == 0 {
        format!(
            "instance coalesce: {:.1} batches/frame, {:.1} draws merged/frame ({:.1} saved/frame, avg {:.1}/batch)\0",
            db as f64 / frames,
            dd as f64 / frames,
            saved as f64 / frames,
            avg,
        )
    } else {
        format!(
            "instance coalesce: {:.1} batches/frame, {:.1} draws merged/frame ({:.1} saved/frame, avg {:.1}/batch); rejects: {total_dr} ({rej_str})\0",
            db as f64 / frames,
            dd as f64 / frames,
            saved as f64 / frames,
            avg,
        )
    };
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
    if record.is_null() || out_draw.is_null() {
        return 1;
    }
    if !flags_allow_coalesce(flags) {
        if (flags & PN_VKB_INST_ENABLED) != 0 {
            if let Some(reason) = flags_reject_reason(flags) {
                record_reject(reason);
            }
        }
        return 1;
    }
    let cap = if max_batch == 0 {
        PN_VKB_INSTANCE_MAX_BATCH
    } else {
        max_batch.min(PN_VKB_INSTANCE_MAX_BATCH)
    };
    if cap <= 1 {
        record_reject(RejectReason::MaxBatch);
        return 1;
    }
    // SAFETY: record addresses a valid command header.
    let first = unsafe { read_hdr(record) };
    match first.op {
        OP_DRAW => {
            if first.size < MIN_DRAW_REC {
                record_reject(RejectReason::BadDrawFields);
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
                if nh.op != OP_DRAW {
                    record_reject(RejectReason::NextOpMismatch);
                    break;
                }
                if nh.size < MIN_DRAW_REC {
                    record_reject(RejectReason::BadDrawFields);
                    break;
                }
                // SAFETY: nh.size >= MIN_DRAW_REC.
                let next = unsafe { read_draw(next_ptr, nh.size) };
                let total_inst = match check_merge_draw(&cur, &next, flags) {
                    Ok(n) => n,
                    Err(reason) => {
                        record_reject(reason);
                        break;
                    }
                };
                cur.instances = total_inst;
                merged += 1;
                adv += nh.size as usize;
                next_ptr = next_ptr.wrapping_add(nh.size as usize);
            }
            if merged == cap {
                record_reject(RejectReason::MaxBatch);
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
                record_reject(RejectReason::BadDrawFields);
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
                if nh.op != OP_DRAW_IDX {
                    record_reject(RejectReason::NextOpMismatch);
                    break;
                }
                if nh.size < MIN_DRAW_IDX_REC {
                    record_reject(RejectReason::BadDrawFields);
                    break;
                }
                // SAFETY: nh.size >= MIN_DRAW_IDX_REC.
                let next = unsafe { read_draw_idx(next_ptr, nh.size) };
                let total_inst = match check_merge_draw_idx(&cur, &next, flags) {
                    Ok(n) => n,
                    Err(reason) => {
                        record_reject(reason);
                        break;
                    }
                };
                cur.instances = total_inst;
                merged += 1;
                adv += nh.size as usize;
                next_ptr = next_ptr.wrapping_add(nh.size as usize);
            }
            if merged == cap {
                record_reject(RejectReason::MaxBatch);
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
        _ => {
            record_reject(RejectReason::NextOpMismatch);
            1
        }
    }
}

/// Returns a bitmask of vertex stream indices (0..=15) actually fed to active attributes of the
/// bound vertex shader (`vertex.rs` binds only these streams; stale/unused streams with
/// `divisor > 1` are never bound and cannot affect the draw).
#[inline]
fn active_vertex_streams(state: &PnVkbState, vs_vin_mask: u32) -> u16 {
    let nattr = usize::try_from(state.nattr).unwrap_or(0).min(16);
    let mut used = 0u16;
    for (loc, &attr) in state.attr.iter().enumerate().take(nattr) {
        if (vs_vin_mask & (1u32 << loc)) == 0 {
            continue;
        }
        // Format 0 disables the attribute (matches `vertex.rs::attribute`).
        if (attr as u8) != 0 {
            let stream = ((attr >> 27) & 15) as usize;
            used |= 1u16 << stream;
        }
    }
    used
}

#[inline]
fn any_stream_divisor_gt1(state: &PnVkbState, stream_mask: u16) -> bool {
    for (idx, &[stride, divisor]) in state.stream.iter().enumerate() {
        if (stream_mask & (1u16 << idx)) != 0 && stride != 0 && divisor > 1 {
            return true;
        }
    }
    false
}

/// Inspects `PnVkbState` and resolved program bindings for `stages 0..5` to derive conservative
/// [`PN_VKB_INST_*`] flags. Fails closed (omits [`PN_VKB_INST_STATE_KNOWN`]) if any active program
/// is not yet resolved or has refused shaders.
fn derive_state_flags(state: &PnVkbState, prog_serials: &[u64; 5], extra_flags: u32) -> u32 {
    let mut flags = PN_VKB_INST_ENABLED | extra_flags;
    if state.tf_on != 0 {
        flags |= PN_VKB_INST_TF_ON;
    }
    let any_divisor_gt1 = any_stream_divisor_gt1(state, u16::MAX);
    // Avoid program/shader locks when already blocked by non-shader state.
    if (flags & (PN_VKB_INST_COND_ACTIVE | PN_VKB_INST_TF_ON | PN_VKB_INST_MESH)) != 0 {
        if any_divisor_gt1 {
            flags |= PN_VKB_INST_DIVISOR_GT1;
        }
        return flags;
    }
    // Vertex shader must be bound and resolved.
    if prog_serials[0] == 0 {
        if any_divisor_gt1 {
            flags |= PN_VKB_INST_DIVISOR_GT1;
        }
        return flags;
    }
    let mut known = true;
    let mut divisor_checked = !any_divisor_gt1;
    // `nn::gfx` binds graphics programs with `0x1f` (`ALL_GRAPHICS_BITS`), so all 5 stage slots
    // commonly hold the same serial. Cache the last resolved program to lock `PROGRAMS` once.
    let mut last_prog: Option<(u64, PnVkbProgramShaders)> = None;
    let mut active_shaders: [*const crate::pipeline::shaders::PnVkbReplayShader; 5] =
        [std::ptr::null(); 5];
    let mut n_active = 0usize;
    for (st, &serial) in prog_serials.iter().enumerate() {
        if serial == 0 || (st == 1 && state.rast_discard != 0) {
            continue;
        }
        let ps = match last_prog {
            Some((cached_serial, cached_ps)) if cached_serial == serial => cached_ps,
            _ => {
                let mut found = MaybeUninit::<PnVkbProgramShaders>::uninit();
                // SAFETY: `found` is writable.
                if !unsafe { pn_vkb_program_find(serial, found.as_mut_ptr()) } {
                    known = false;
                    break;
                }
                // SAFETY: `pn_vkb_program_find` returned true so `found` is initialized.
                let found = unsafe { found.assume_init() };
                last_prog = Some((serial, found));
                found
            }
        };
        // Match `vka_draw.c::resolve()`: reject when this stage or VKA_BAD_MISSING is flagged.
        if (ps.bad & ((1u32 << st) | VKA_BAD_MISSING)) != 0 {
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
        // Only refuse geometry shaders when the program actually has a non-null GS module.
        if st == 2 {
            flags |= INST_GEOM_SHADER;
            break;
        }
        // SAFETY: resolved shaders live for the life of the process.
        let sh = unsafe { &*sh_ptr };
        if sh.refused != 0 || sh.drawn.shader.entry.is_null() {
            known = false;
            break;
        }
        let entry = sh.drawn.entry();
        if st == 0 && !divisor_checked {
            let active = active_vertex_streams(state, entry.vin_mask);
            if any_stream_divisor_gt1(state, active) {
                flags |= PN_VKB_INST_DIVISOR_GT1;
                break;
            }
            divisor_checked = true;
        }
        if entry.bind_count > 0 && sh.drawn.shader.binds.is_null() {
            known = false;
            break;
        }
        active_shaders[n_active] = sh_ptr;
        n_active += 1;
    }
    if known && (flags & BLOCK_MASK) == 0 && n_active > 0 {
        let Ok(inst_map) = SHADER_INST_SAFE.read() else {
            return flags;
        };
        let mut ro_count = 0u64;
        for &sh_ptr in &active_shaders[..n_active] {
            // SAFETY: validated non-null and process-lifetime above.
            let sh = unsafe { &*sh_ptr };
            let Some(info) = inst_map.get(&sh.drawn.shader.key) else {
                known = false;
                break;
            };
            match info.verdict {
                ShaderInstVerdict::Safe => {}
                ShaderInstVerdict::BaseInstance => {
                    flags |= PN_VKB_INST_BASE_INSTANCE;
                    break;
                }
                ShaderInstVerdict::DrawIndex => {
                    flags |= PN_VKB_INST_DRAW_ID;
                    break;
                }
            }
            for b in sh.drawn.binds() {
                if b.kind == DMSH_VK_KIND_UNKNOWN {
                    known = false;
                    break;
                }
                if b.kind == DMSH_VK_KIND_GMEM_LOG {
                    flags |= INST_GMEM_LOG;
                    break;
                }
                if (b.flags & DMSH_VK_BF_ATOMIC) != 0 {
                    flags |= PN_VKB_INST_SHADER_RW;
                    break;
                }
                if (b.flags & DMSH_VK_BF_RW) != 0 {
                    if !info.binding_is_provably_ro(b.kind, u32::from(b.set), u32::from(b.binding))
                    {
                        flags |= PN_VKB_INST_SHADER_RW;
                        break;
                    }
                    ro_count += 1;
                }
            }
            if !known || (flags & (PN_VKB_INST_SHADER_RW | INST_GEOM_SHADER | INST_GMEM_LOG)) != 0 {
                break;
            }
        }
        if ro_count != 0 && known && (flags & BLOCK_MASK) == 0 {
            RO_EXEMPTED.fetch_add(ro_count, Relaxed);
        }
    }
    if !divisor_checked {
        flags |= PN_VKB_INST_DIVISOR_GT1;
        known = false;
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
        _ => {
            record_reject(RejectReason::NextOpMismatch);
            return 1;
        }
    };
    if first.size < min_size {
        record_reject(RejectReason::BadDrawFields);
        return 1;
    }
    // SAFETY: command stream continues past `first` record to `OP_END` or next record.
    let next = unsafe { read_hdr(record.wrapping_add(first.size as usize)) };
    if next.op != first.op {
        record_reject(RejectReason::NextOpMismatch);
        return 1;
    }
    if next.size < min_size {
        record_reject(RejectReason::BadDrawFields);
        return 1;
    }
    // Check cheap draw-record compatibility before acquiring program/shader locks in
    // `derive_state_flags`: rejects mismatches without lock contention.
    let pre_flags = PN_VKB_INST_ENABLED | PN_VKB_INST_STATE_KNOWN | extra_flags;
    let next_ptr = record.wrapping_add(first.size as usize);
    let pre_check = match first.op {
        // SAFETY: both records were validated against `MIN_DRAW_REC`.
        OP_DRAW => unsafe {
            let cur_d = read_draw(record, first.size);
            let next_d = read_draw(next_ptr, next.size);
            check_merge_draw(&cur_d, &next_d, pre_flags)
        },
        // SAFETY: both records were validated against `MIN_DRAW_IDX_REC`.
        _ => unsafe {
            let cur_d = read_draw_idx(record, first.size);
            let next_d = read_draw_idx(next_ptr, next.size);
            check_merge_draw_idx(&cur_d, &next_d, pre_flags)
        },
    };
    if let Err(reason) = pre_check {
        record_reject(reason);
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
        let mut line = [0 as c_char; 256];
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

    #[test]
    fn active_vertex_streams_ignores_stale_or_disabled_divisor_streams() {
        let mut st: PnVkbState = unsafe { MaybeUninit::zeroed().assume_init() };
        // Stream 0: per-vertex (divisor 0), Stream 1: per-instance (divisor 1), Stream 2: divisor 4.
        st.stream[0] = [16, 0];
        st.stream[1] = [32, 1];
        st.stream[2] = [64, 4];
        st.nattr = 2;
        // loc 0 reads stream 0 (format 1), loc 1 reads stream 1 (format 1).
        st.attr[0] = 1; // stream 0, format 1
        st.attr[1] = (1u32 << 27) | 1;
        // loc 2 points at stream 2 (divisor 4) but is past nattr=2.
        st.attr[2] = (2u32 << 27) | 1;

        let active = active_vertex_streams(&st, 0b0111);
        assert_eq!(active, 0b0011);
        assert!(!any_stream_divisor_gt1(&st, active));

        // Including loc 2 in nattr activates stream 2 and flags divisor > 1.
        st.nattr = 3;
        let active_with_div = active_vertex_streams(&st, 0b0111);
        assert_eq!(active_with_div, 0b0111);
        assert!(any_stream_divisor_gt1(&st, active_with_div));

        // If VS does not read loc 2 (vin_mask = 0b0011), stream 2 is still unused.
        let active_unreferenced = active_vertex_streams(&st, 0b0011);
        assert_eq!(active_unreferenced, 0b0011);
        assert!(!any_stream_divisor_gt1(&st, active_unreferenced));

        // If loc 2 format is 0 (disabled), stream 2 is ignored.
        st.attr[2] = 2u32 << 27;
        let active_disabled = active_vertex_streams(&st, 0b0111);
        assert_eq!(active_disabled, 0b0011);
        assert!(!any_stream_divisor_gt1(&st, active_disabled));

        // Fullscreen/vertex-pulling shader (vin_mask == 0) ignores all stale streams.
        assert_eq!(active_vertex_streams(&st, 0), 0);
        assert!(!any_stream_divisor_gt1(&st, 0));

        // Active stream with stride == 0 and divisor > 1 does not advance per instance.
        st.attr[2] = (2u32 << 27) | 1;
        st.stream[2] = [0, 4];
        assert!(!any_stream_divisor_gt1(
            &st,
            active_vertex_streams(&st, 0b0111)
        ));
    }

    #[test]
    fn spv_verdict_distinguishes_draw_index_and_base_instance() {
        let bi = spv_module(&[
            spv_word(SPV_OP_DECORATE, 4),
            7,
            SPV_DEC_BUILTIN,
            SPV_BI_BASE_INSTANCE,
        ]);
        assert_eq!(scan_inst_verdict(&bi, &[]), ShaderInstVerdict::BaseInstance);

        let di = spv_module(&[
            spv_word(SPV_OP_DECORATE, 4),
            7,
            SPV_DEC_BUILTIN,
            SPV_BI_DRAW_INDEX,
        ]);
        assert_eq!(scan_inst_verdict(&di, &[]), ShaderInstVerdict::DrawIndex);

        let mdi = spv_module(&[
            spv_word(SPV_OP_MEMBER_DECORATE, 5),
            7,
            0,
            SPV_DEC_BUILTIN,
            SPV_BI_DRAW_INDEX,
        ]);
        assert_eq!(scan_inst_verdict(&mdi, &[]), ShaderInstVerdict::DrawIndex);

        // InstanceIndex (4423) and BaseVertex (4424) are safe.
        let ii = spv_module(&[spv_word(SPV_OP_DECORATE, 4), 7, SPV_DEC_BUILTIN, 4423]);
        assert_eq!(scan_inst_verdict(&ii, &[]), ShaderInstVerdict::Safe);
    }

    #[test]
    fn telemetry_tracks_all_reject_reasons_and_formats_stats_line() {
        let snap = |r: RejectReason| REJECT_REASONS[r as usize].load(Relaxed);

        let a = base_draw(0, 1);
        let b = base_draw(1, 1);
        assert_eq!(check_merge_draw(&a, &b, 0), Err(RejectReason::StateUnknown));
        assert_eq!(
            check_merge_draw(&a, &b, PN_VKB_INST_ENABLED),
            Err(RejectReason::StateUnknown)
        );
        assert_eq!(
            check_merge_draw(&a, &b, SAFE | PN_VKB_INST_COND_ACTIVE),
            Err(RejectReason::CondActive)
        );
        assert_eq!(
            check_merge_draw(&a, &b, SAFE | PN_VKB_INST_TF_ON),
            Err(RejectReason::TfOn)
        );
        assert_eq!(
            check_merge_draw(&a, &b, SAFE | PN_VKB_INST_MESH),
            Err(RejectReason::NonDirectOrMesh)
        );
        assert_eq!(
            check_merge_draw(&a, &b, SAFE | PN_VKB_INST_DIVISOR_GT1),
            Err(RejectReason::DivisorGt1)
        );
        assert_eq!(
            check_merge_draw(&a, &b, SAFE | PN_VKB_INST_SHADER_RW),
            Err(RejectReason::ShaderRw)
        );
        assert_eq!(
            check_merge_draw(&a, &b, SAFE | PN_VKB_INST_DRAW_ID),
            Err(RejectReason::DrawId)
        );
        assert_eq!(
            check_merge_draw(&a, &b, SAFE | PN_VKB_INST_BASE_INSTANCE),
            Err(RejectReason::BaseInstance)
        );

        let mut bad_base = base_draw(2, 1);
        assert_eq!(
            check_merge_draw(&a, &bad_base, SAFE),
            Err(RejectReason::NonContiguousBase)
        );
        bad_base = base_draw(1, 1);
        bad_base.count = 99;
        assert_eq!(
            check_merge_draw(&a, &bad_base, SAFE),
            Err(RejectReason::FirstOrCountMismatch)
        );
        let mut bad_cnt = base_draw(1, 1);
        bad_cnt.count = 0;
        assert_eq!(
            check_merge_draw(&a, &bad_cnt, SAFE),
            Err(RejectReason::BadDrawFields)
        );
        let ai = base_draw_idx(0, 1);
        let mut bad_idx = base_draw_idx(1, 1);
        bad_idx.ibuf = 0x2000_0000;
        assert_eq!(
            check_merge_draw_idx(&ai, &bad_idx, SAFE),
            Err(RejectReason::IndexMismatch)
        );

        // Trigger live counter increments via coalesce_step.
        let before_div = snap(RejectReason::DivisorGt1);
        let before_cap = snap(RejectReason::MaxBatch);
        let mut buf = Vec::new();
        for i in 0..3 {
            push_rec(&mut buf, OP_DRAW, &base_draw(i, 1));
        }
        push_end(&mut buf);
        let mut out = base_draw(0, 0);
        let mut adv = 0usize;
        let _ = unsafe {
            pn_vkb_instance_coalesce_step(
                buf.as_ptr(),
                SAFE | PN_VKB_INST_DIVISOR_GT1,
                0,
                (&mut out as *mut PDraw).cast(),
                &mut adv,
            )
        };
        assert!(snap(RejectReason::DivisorGt1) > before_div);

        let _ = unsafe {
            pn_vkb_instance_coalesce_step(
                buf.as_ptr(),
                SAFE,
                2,
                (&mut out as *mut PDraw).cast(),
                &mut adv,
            )
        };
        assert!(snap(RejectReason::MaxBatch) > before_cap);

        let line = format_stats_line().expect("stats line should be present");
        assert!(line.starts_with("ctl: instance coalesce:"), "got: {line}");
        assert!(line.contains("runs="), "got: {line}");
        assert!(line.contains("saved="), "got: {line}");
        assert!(line.contains("rejects="), "got: {line}");
        assert!(line.contains("divisor_gt1="), "got: {line}");
        assert!(line.contains("max_batch="), "got: {line}");
    }

    #[test]
    fn derive_state_flags_early_exits_preserve_blocking_flags() {
        let mut st: PnVkbState = unsafe { MaybeUninit::zeroed().assume_init() };
        st.tf_on = 1;
        st.stream[0] = [32, 4];
        let flags = derive_state_flags(&st, &[0x1234, 0, 0, 0, 0], PN_VKB_INST_COND_ACTIVE);
        assert_ne!(flags & PN_VKB_INST_COND_ACTIVE, 0);
        assert_ne!(flags & PN_VKB_INST_TF_ON, 0);
        assert_ne!(flags & PN_VKB_INST_DIVISOR_GT1, 0);
        assert_eq!(flags & PN_VKB_INST_STATE_KNOWN, 0);
    }

    fn make_test_shader(
        key: u64,
        stage: u8,
        binds: Vec<rt_pso::module::library::Bind>,
    ) -> *mut crate::pipeline::shaders::PnVkbReplayShader {
        let entry = Box::leak(Box::new(crate::facts::PnVkbEntry {
            key,
            stage,
            bind_count: u16::try_from(binds.len()).expect("bind_count fits u16"),
            ..Default::default()
        }));
        let binds_ptr = if binds.is_empty() {
            std::ptr::null()
        } else {
            Box::leak(binds.into_boxed_slice()).as_ptr().cast()
        };
        let mut sh: crate::pipeline::shaders::PnVkbReplayShader =
            unsafe { MaybeUninit::zeroed().assume_init() };
        sh.drawn.shader.key = key;
        sh.drawn.shader.entry = entry;
        sh.drawn.shader.binds = binds_ptr;
        Box::into_raw(Box::new(sh))
    }

    fn make_test_bind(kind: u8, flags: u8) -> rt_pso::module::library::Bind {
        let mut b: rt_pso::module::library::Bind = unsafe { MaybeUninit::zeroed().assume_init() };
        b.kind = kind;
        b.flags = flags;
        b
    }

    #[test]
    fn nn_gfx_all_graphics_bits_without_gs_coalesces() {
        let vs_key = 0xdead_cafe_4200_0001u64;
        let fs_key = 0xdead_cafe_4200_0002u64;
        let serial = 0x4200_0000_0000_0001u64;
        let clean = spv_module(&[]);
        note_shader_spv(vs_key, &clean, &[]);
        note_shader_spv(fs_key, &clean, &[]);
        let vs = make_test_shader(vs_key, 0, Vec::new());
        let fs = make_test_shader(fs_key, 4, Vec::new());
        let mut ps = PnVkbProgramShaders {
            shaders: [std::ptr::null_mut(); 8],
            bad: 0,
        };
        ps.shaders[0] = vs;
        ps.shaders[1] = fs;
        // SAFETY: `ps` references leaked shaders valid for the process lifetime.
        unsafe { crate::pipeline::shaders::pn_vkb_program_put(serial, &ps) };

        let st: PnVkbState = unsafe { MaybeUninit::zeroed().assume_init() };
        let serials = [serial; 5];
        let flags = derive_state_flags(&st, &serials, 0);
        assert_ne!(flags & PN_VKB_INST_STATE_KNOWN, 0);
        assert_eq!(flags & BLOCK_MASK, 0);
        assert_eq!(flags_reject_reason(flags), None);

        let mut buf = Vec::new();
        push_rec(&mut buf, OP_DRAW, &base_draw(0, 1));
        push_rec(&mut buf, OP_DRAW, &base_draw(1, 1));
        push_end(&mut buf);
        let mut out = base_draw(0, 0);
        let mut adv = 0usize;
        // SAFETY: `buf` contains two valid OP_DRAW records plus OP_END.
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
        assert_eq!(merged, 2);
        assert_eq!(out.instances, 2);
        assert!(adv > 0);
    }

    #[test]
    fn real_geometry_shader_rejects_as_geom_shader() {
        let vs_key = 0xdead_cafe_4200_0011u64;
        let fs_key = 0xdead_cafe_4200_0012u64;
        let gs_key = 0xdead_cafe_4200_0013u64;
        let serial = 0x4200_0000_0000_0002u64;
        let clean = spv_module(&[]);
        note_shader_spv(vs_key, &clean, &[]);
        note_shader_spv(fs_key, &clean, &[]);
        note_shader_spv(gs_key, &clean, &[]);
        let mut ps = PnVkbProgramShaders {
            shaders: [std::ptr::null_mut(); 8],
            bad: 0,
        };
        ps.shaders[0] = make_test_shader(vs_key, 0, Vec::new());
        ps.shaders[1] = make_test_shader(fs_key, 4, Vec::new());
        ps.shaders[2] = make_test_shader(gs_key, 3, Vec::new());
        unsafe { crate::pipeline::shaders::pn_vkb_program_put(serial, &ps) };

        let st: PnVkbState = unsafe { MaybeUninit::zeroed().assume_init() };
        let flags = derive_state_flags(&st, &[serial; 5], 0);
        assert_ne!(flags & INST_GEOM_SHADER, 0);
        assert_eq!(flags_reject_reason(flags), Some(RejectReason::GeomShader));
    }

    #[test]
    fn gmem_log_binding_rejects_as_gmem_log() {
        let vs_key = 0xdead_cafe_4200_0021u64;
        let fs_key = 0xdead_cafe_4200_0022u64;
        let serial = 0x4200_0000_0000_0003u64;
        let clean = spv_module(&[]);
        note_shader_spv(vs_key, &clean, &[]);
        note_shader_spv(fs_key, &clean, &[]);
        let mut ps = PnVkbProgramShaders {
            shaders: [std::ptr::null_mut(); 8],
            bad: 0,
        };
        ps.shaders[0] = make_test_shader(vs_key, 0, Vec::new());
        ps.shaders[1] = make_test_shader(
            fs_key,
            4,
            vec![make_test_bind(DMSH_VK_KIND_GMEM_LOG, DMSH_VK_BF_RW)],
        );
        unsafe { crate::pipeline::shaders::pn_vkb_program_put(serial, &ps) };

        let st: PnVkbState = unsafe { MaybeUninit::zeroed().assume_init() };
        let flags = derive_state_flags(&st, &[serial; 5], 0);
        assert_ne!(flags & INST_GMEM_LOG, 0);
        assert_eq!(flags & PN_VKB_INST_SHADER_RW, 0);
        assert_eq!(flags_reject_reason(flags), Some(RejectReason::GmemLog));
    }

    #[test]
    fn bad_flag_on_active_stage_fails_closed() {
        let vs_key = 0xdead_cafe_4200_0031u64;
        let serial_stage = 0x4200_0000_0000_0004u64;
        let serial_missing = 0x4200_0000_0000_0005u64;
        let clean = spv_module(&[]);
        note_shader_spv(vs_key, &clean, &[]);
        let vs = make_test_shader(vs_key, 0, Vec::new());

        let mut ps_stage = PnVkbProgramShaders {
            shaders: [std::ptr::null_mut(); 8],
            bad: 1u32 << 0,
        };
        ps_stage.shaders[0] = vs;
        unsafe { crate::pipeline::shaders::pn_vkb_program_put(serial_stage, &ps_stage) };

        let mut ps_missing = PnVkbProgramShaders {
            shaders: [std::ptr::null_mut(); 8],
            bad: VKA_BAD_MISSING,
        };
        ps_missing.shaders[0] = vs;
        unsafe { crate::pipeline::shaders::pn_vkb_program_put(serial_missing, &ps_missing) };

        let st: PnVkbState = unsafe { MaybeUninit::zeroed().assume_init() };
        let f1 = derive_state_flags(&st, &[serial_stage; 5], 0);
        assert_eq!(f1 & PN_VKB_INST_STATE_KNOWN, 0);
        let f2 = derive_state_flags(&st, &[serial_missing; 5], 0);
        assert_eq!(f2 & PN_VKB_INST_STATE_KNOWN, 0);
    }

    #[test]
    fn coalesce_rejects_mismatched_draws_before_program_lookup() {
        let mut buf = Vec::new();
        let d0: PDrawIdx = unsafe { MaybeUninit::zeroed().assume_init() };
        let d0 = PDrawIdx {
            prim: 4,
            itype: 1,
            count: 60,
            ibuf: 0x1000,
            base_vertex: 0,
            instances: 1,
            base_instance: 0,
            ..d0
        };
        let d1 = PDrawIdx {
            count: 90,
            base_instance: 1,
            ..d0
        };
        let end = OpHdr { op: 0, size: 8 };
        push_rec(&mut buf, OP_DRAW_IDX, &d0);
        push_rec(&mut buf, OP_DRAW_IDX, &d1);
        // SAFETY: plain integer header.
        unsafe {
            buf.extend_from_slice(std::slice::from_raw_parts(
                (&end as *const OpHdr).cast::<u8>(),
                size_of::<OpHdr>(),
            ));
        }
        // State is zeroed and program serials are all 0 (would otherwise return StateUnknown).
        // Because the cheap field check runs first, this must reject with FirstOrCountMismatch.
        let before = REJECT_REASONS[RejectReason::FirstOrCountMismatch as usize].load(Relaxed);
        let st: PnVkbState = unsafe { MaybeUninit::zeroed().assume_init() };
        let serials = [0u64; 5];
        let mut out: PDrawIdx = unsafe { MaybeUninit::zeroed().assume_init() };
        let mut adv = 99usize;
        let merged = unsafe {
            pn_vkb_instance_coalesce(
                buf.as_ptr(),
                &st,
                serials.as_ptr(),
                0,
                (&mut out as *mut PDrawIdx).cast::<c_void>(),
                &mut adv,
            )
        };
        assert_eq!(merged, 1);
        assert_eq!(adv, 0);
        assert_eq!(
            REJECT_REASONS[RejectReason::FirstOrCountMismatch as usize].load(Relaxed),
            before + 1
        );
    }

    fn make_test_bind_at(
        kind: u8,
        flags: u8,
        set: u8,
        binding: u16,
    ) -> rt_pso::module::library::Bind {
        let mut b = make_test_bind(kind, flags);
        b.set = set;
        b.binding = binding;
        b
    }

    #[test]
    fn rw_flagged_ro_bindings_coalesce_while_real_writes_reject() {
        const OP_ATOMIC_LOAD: u32 = 227;
        const OP_ATOMIC_I_ADD: u32 = 234;
        const OP_TYPE_IMAGE: u32 = 25;
        const OP_IMAGE_READ: u32 = 98;

        let sbuf_decls = |binding: u32, extra: &[u32]| {
            let mut b = vec![
                spv_word(SPV_OP_DECORATE, 4),
                20,
                SPV_DEC_DESCRIPTOR_SET,
                0,
                spv_word(SPV_OP_DECORATE, 4),
                20,
                SPV_DEC_BINDING,
                binding,
                spv_word(SPV_OP_TYPE_INT, 4),
                1,
                32,
                0,
                spv_word(SPV_OP_TYPE_RUNTIME_ARRAY, 3),
                2,
                1,
                spv_word(SPV_OP_TYPE_STRUCT, 3),
                3,
                2,
                spv_word(SPV_OP_TYPE_POINTER, 4),
                4,
                SPV_SC_STORAGE_BUFFER,
                3,
                spv_word(SPV_OP_TYPE_POINTER, 4),
                5,
                SPV_SC_STORAGE_BUFFER,
                1,
                spv_word(SPV_OP_CONSTANT, 4),
                1,
                10,
                0,
                spv_word(SPV_OP_VARIABLE, 4),
                4,
                20,
                SPV_SC_STORAGE_BUFFER,
                spv_word(SPV_OP_ACCESS_CHAIN, 6),
                5,
                21,
                20,
                10,
                10,
            ];
            b.extend_from_slice(extra);
            spv_module(&b)
        };

        let ro_spv = sbuf_decls(0, &[spv_word(SPV_OP_LOAD, 4), 1, 30, 21]);
        let ro_info = scan_inst_info(&ro_spv, &[]);
        assert_eq!(ro_info.written_binds.as_deref(), Some(&[][..]));
        assert!(ro_info.binding_is_provably_ro(DMSH_VK_KIND_SBUF, 0, 0));
        assert!(ro_info.binding_is_provably_ro(DMSH_VK_KIND_SBUF_UBO, 0, 0));
        assert!(ro_info.binding_is_provably_ro(DMSH_VK_KIND_UBO_PTR, 0, 0));
        assert!(ro_info.binding_is_provably_ro(DMSH_VK_KIND_GMEM_MAP, 0, 0));
        assert!(!ro_info.binding_is_provably_ro(DMSH_VK_KIND_GMEM_LOG, 0, 0));
        assert!(!ro_info.binding_is_provably_ro(22 /* SHARED_SPILL */, 0, 0));

        let aload_spv = sbuf_decls(0, &[spv_word(OP_ATOMIC_LOAD, 6), 1, 30, 21, 10, 10]);
        assert!(scan_inst_info(&aload_spv, &[]).binding_is_provably_ro(DMSH_VK_KIND_SBUF, 0, 0));

        let store_spv = sbuf_decls(
            0,
            &[
                spv_word(SPV_OP_COPY_OBJECT, 4),
                5,
                22,
                21,
                spv_word(SPV_OP_STORE, 3),
                22,
                10,
            ],
        );
        let store_info = scan_inst_info(&store_spv, &[]);
        assert_eq!(store_info.written_binds.as_deref(), Some(&[(0, 0)][..]));
        assert!(!store_info.binding_is_provably_ro(DMSH_VK_KIND_SBUF, 0, 0));
        assert!(store_info.binding_is_provably_ro(DMSH_VK_KIND_SBUF, 0, 1));

        let astore_spv = sbuf_decls(0, &[spv_word(SPV_OP_ATOMIC_STORE, 5), 21, 10, 10, 10]);
        assert!(!scan_inst_info(&astore_spv, &[]).binding_is_provably_ro(DMSH_VK_KIND_SBUF, 0, 0));

        let aadd_spv = sbuf_decls(0, &[spv_word(OP_ATOMIC_I_ADD, 7), 1, 30, 21, 10, 10, 10]);
        assert!(!scan_inst_info(&aadd_spv, &[]).binding_is_provably_ro(DMSH_VK_KIND_SBUF, 0, 0));

        let phys_spv = sbuf_decls(
            0,
            &[
                spv_word(SPV_OP_TYPE_POINTER, 4),
                9,
                SPV_SC_PHYSICAL_STORAGE_BUFFER,
                1,
                spv_word(SPV_OP_CONVERT_U_TO_PTR, 4),
                9,
                40,
                10,
                spv_word(SPV_OP_STORE, 3),
                40,
                10,
            ],
        );
        let phys_info = scan_inst_info(&phys_spv, &[]);
        assert!(phys_info.has_phys_write);
        assert!(!phys_info.binding_is_provably_ro(DMSH_VK_KIND_GMEM_MAP, 0, 0));
        assert!(phys_info.binding_is_provably_ro(DMSH_VK_KIND_SBUF, 0, 0));

        let esc_spv = sbuf_decls(
            0,
            &[
                spv_word(SPV_OP_TYPE_POINTER, 4),
                8,
                SPV_SC_PRIVATE,
                5,
                spv_word(SPV_OP_VARIABLE, 4),
                8,
                41,
                SPV_SC_PRIVATE,
                spv_word(SPV_OP_STORE, 3),
                41,
                21,
            ],
        );
        let esc_info = scan_inst_info(&esc_spv, &[]);
        assert!(esc_info.written_binds.is_none());
        assert!(!esc_info.binding_is_provably_ro(DMSH_VK_KIND_SBUF, 0, 0));

        let img_base = |extra: &[u32]| {
            let mut b = vec![
                spv_word(SPV_OP_DECORATE, 4),
                20,
                SPV_DEC_DESCRIPTOR_SET,
                0,
                spv_word(SPV_OP_DECORATE, 4),
                20,
                SPV_DEC_BINDING,
                5,
                spv_word(SPV_OP_TYPE_FLOAT, 3),
                1,
                32,
                spv_word(OP_TYPE_IMAGE, 9),
                2,
                1,
                1,
                0,
                0,
                0,
                2,
                0,
                spv_word(SPV_OP_TYPE_POINTER, 4),
                3,
                SPV_SC_UNIFORM_CONSTANT,
                2,
                spv_word(SPV_OP_VARIABLE, 4),
                3,
                20,
                SPV_SC_UNIFORM_CONSTANT,
                spv_word(SPV_OP_LOAD, 4),
                2,
                21,
                20,
            ];
            b.extend_from_slice(extra);
            spv_module(&b)
        };
        let img_ro = img_base(&[spv_word(OP_IMAGE_READ, 5), 1, 30, 21, 10]);
        assert!(scan_inst_info(&img_ro, &[]).binding_is_provably_ro(DMSH_VK_KIND_IMG, 0, 5));
        let img_rw = img_base(&[spv_word(SPV_OP_IMAGE_WRITE, 4), 21, 10, 10]);
        assert!(!scan_inst_info(&img_rw, &[]).binding_is_provably_ro(DMSH_VK_KIND_IMG, 0, 5));

        let vs_key = 0xdead_cafe_4200_0041u64;
        let fs_key = 0xdead_cafe_4200_0042u64;
        let ser_ro = 0x4200_0000_0000_0010u64;
        let ser_at = 0x4200_0000_0000_0011u64;
        note_shader_spv(vs_key, &ro_spv, &[]);
        note_shader_spv(fs_key, &spv_module(&[]), &[]);
        let mut ps_ro = PnVkbProgramShaders {
            shaders: [std::ptr::null_mut(); 8],
            bad: 0,
        };
        ps_ro.shaders[0] = make_test_shader(
            vs_key,
            0,
            vec![make_test_bind_at(DMSH_VK_KIND_SBUF, DMSH_VK_BF_RW, 0, 0)],
        );
        ps_ro.shaders[1] = make_test_shader(fs_key, 4, Vec::new());
        unsafe { crate::pipeline::shaders::pn_vkb_program_put(ser_ro, &ps_ro) };

        let mut ps_at = ps_ro;
        ps_at.shaders[0] = make_test_shader(
            vs_key,
            0,
            vec![make_test_bind_at(
                DMSH_VK_KIND_SBUF,
                DMSH_VK_BF_RW | DMSH_VK_BF_ATOMIC,
                0,
                0,
            )],
        );
        unsafe { crate::pipeline::shaders::pn_vkb_program_put(ser_at, &ps_at) };

        let before_ro = RO_EXEMPTED.load(Relaxed);
        let st: PnVkbState = unsafe { MaybeUninit::zeroed().assume_init() };
        let f_ro = derive_state_flags(&st, &[ser_ro; 5], 0);
        assert_eq!(flags_reject_reason(f_ro), None);
        assert!(RO_EXEMPTED.load(Relaxed) > before_ro);

        let f_at = derive_state_flags(&st, &[ser_at; 5], 0);
        assert_eq!(flags_reject_reason(f_at), Some(RejectReason::ShaderRw));
    }
}
