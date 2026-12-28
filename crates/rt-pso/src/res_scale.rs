// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Resolution scale (`DM_RES_SCALE`): what a translated module does with it. The factor and the arithmetic of the images are
//! `crates/rt-texture/src/res_scale.rs`. Both were `vka_resscale.h`.

use crate::operands::instructions;
use crate::spv::*;
use crate::words::table;
use std::collections::HashMap;

pub const PN_PSO_RS_FETCH_MAX: usize = 24;

/// The set 0 bindings of the plain 2D textures a module fetches from or sizes by pixel, the ones whose scale the helpers
/// read. A texture it only samples by normalized coordinates reads right at any scale (#703: Digimon Story Time
/// Stranger's lighting pass samples a 512x512 asset beside its scaled G-buffer).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnPsoRsFetch {
    pub b: [u16; PN_PSO_RS_FETCH_MAX],
    pub n: u8,
    /// Such a fetch or query whose image comes from no variable with a binding, or more bindings than `b` holds: every 2D
    /// texture of the stage counts.
    pub all: u8,
}

impl PnPsoRsFetch {
    fn has(&self, binding: u32) -> bool {
        self.all != 0
            || self
                .b
                .iter()
                .take(self.n.into())
                .any(|&b| u32::from(b) == binding)
    }

    fn add(&mut self, binding: u32) {
        if self.has(binding) {
            return;
        }
        match self.b.get_mut(usize::from(self.n)) {
            Some(b) => {
                *b = binding as u16;
                self.n += 1;
            }
            None => self.all = 1,
        }
    }
}

/// Whether the module fetches from or sizes by pixel the texture at `binding`.
///
/// # Safety
/// `f` must be valid for reads.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_rs_fetches(f: *const PnPsoRsFetch, binding: u32) -> bool {
    // SAFETY: valid per contract.
    unsafe { &*f }.has(binding)
}

/// The module divides `gl_FragCoord` by `render_scale[0]`.
pub const PN_PSO_RS_FRAG_COORD: u32 = 1;
/// It reads `render_scale[1 + i]` (the helpers of a fetch by integer coordinates from, or a size query of, a plain 2D
/// texture).
pub const PN_PSO_RS_HELPER: u32 = 2;
/// It has a fetch, an image read or a size query of an image that is no buffer or 1D texture (with
/// [`PN_PSO_RS_HELPER`] unset: none of them goes through a helper, which is how the translator leaves texture arrays, pool
/// reads and other shapes).
pub const PN_PSO_RS_PIXEL: u32 = 4;

/// The support buffer's member `render_scale`.
const RENDER_SCALE_MEMBER: u32 = 5;

/// What the scan knows of an ID.
#[derive(Clone, Copy, Default)]
struct Id {
    /// A 32-bit constant's value.
    constant: Option<u32>,
    /// A variable's binding.
    binding: Option<u32>,
    /// The variable a value comes from + 1.
    src: u32,
    /// A variable's descriptor set (0 when it has none).
    set: u32,
    /// An image's `Dim` (types, pointers, values; 0, 1D, when it is no image).
    dim: u32,
}

/// An image size query awaiting classification against non-scaling uses (layer count, gather bias).
struct SizeQuery {
    res: u32,
    dim: u32,
    src: u32,
    is_lod0: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChainKind {
    Query,
    BiasExtract,
    BiasFloat,
    BiasMul,
    BiasDiv,
    BiasAdd,
    BiasVec,
}

struct ChainNode {
    kind: ChainKind,
    is_lod0: bool,
    dim: u32,
    reads: u32,
    bad: bool,
    parents: Vec<u32>,
}

impl ChainNode {
    fn new(kind: ChainKind, is_lod0: bool, dim: u32) -> Self {
        Self {
            kind,
            is_lod0,
            dim,
            reads: 0,
            bad: false,
            parents: Vec::new(),
        }
    }
}

fn is_gather_bias_scale(bits: Option<u32>) -> bool {
    let Some(b) = bits else { return false };
    // Finite positive power of two >= 32.0 (Ryujinx InsertCoordGatherBias: 1 << (precision + 1)).
    if b & 0x807f_ffff != 0 {
        return false;
    }
    let v = f32::from_bits(b);
    v.is_finite() && v >= 32.0
}

fn is_metadata_op(op: u32) -> bool {
    matches!(
        op,
        OP_NAME
            | OP_MEMBER_NAME
            | OP_LINE
            | OP_NO_LINE
            | OP_EXTENSION
            | OP_EXT_INST_IMPORT
            | OP_MEMORY_MODEL
            | OP_ENTRY_POINT
            | OP_EXECUTION_MODE
            | OP_EXECUTION_MODE_ID
            | OP_CAPABILITY
            | OP_DECORATE
            | OP_MEMBER_DECORATE
            | OP_DECORATE_ID
            | OP_DECORATE_STRING
            | OP_MEMBER_DECORATE_STRING
            | OP_DECORATION_GROUP
            | OP_GROUP_DECORATE
            | OP_GROUP_MEMBER_DECORATE
            | OP_CONSTANT_TRUE
            | OP_CONSTANT_FALSE
            | OP_CONSTANT
            | OP_CONSTANT_COMPOSITE
            | OP_CONSTANT_NULL
            | OP_SPEC_CONSTANT_TRUE
            | OP_SPEC_CONSTANT_FALSE
            | OP_SPEC_CONSTANT
            | OP_SPEC_CONSTANT_COMPOSITE
            | OP_TYPE_VOID
            | OP_TYPE_BOOL
            | OP_TYPE_INT
            | OP_TYPE_FLOAT
            | OP_TYPE_VECTOR
            | OP_TYPE_MATRIX
            | OP_TYPE_IMAGE
            | OP_TYPE_SAMPLER
            | OP_TYPE_SAMPLED_IMAGE
            | OP_TYPE_ARRAY
            | OP_TYPE_RUNTIME_ARRAY
            | OP_TYPE_STRUCT
            | OP_TYPE_POINTER
            | OP_TYPE_FUNCTION
            | OP_TYPE_FORWARD_POINTER
            | OP_LABEL
            | OP_LOOP_MERGE
            | OP_SELECTION_MERGE
            | OP_BRANCH
            | OP_RETURN
            | OP_UNREACHABLE
            | OP_KILL
            | OP_TERMINATE_INVOCATION
            | OP_DEMOTE_TO_HELPER_INVOCATION
            | OP_VARIABLE
            | OP_FUNCTION
            | OP_FUNCTION_PARAMETER
            | OP_FUNCTION_END
    )
}

/// Returns a bool per entry in `queries`: `true` when every use of that size query is strictly
/// an array layer-count extract (index >= 2) or Ryujinx's `InsertCoordGatherBias` chain.
fn non_scaling_queries(w: &[u32], id: &[Id], queries: &[SizeQuery]) -> Vec<bool> {
    let mut nodes: HashMap<u32, ChainNode> = HashMap::new();
    for q in queries {
        nodes.insert(q.res, ChainNode::new(ChainKind::Query, q.is_lod0, q.dim));
    }
    let const_of = |x: u32| id.get(x as usize).and_then(|e| e.constant);
    let mark_bad = |nodes: &mut HashMap<u32, ChainNode>, x: u32| {
        if let Some(n) = nodes.get_mut(&x) {
            n.reads += 1;
            n.bad = true;
        }
    };
    let link = |nodes: &mut HashMap<u32, ChainNode>, parent: u32, child: u32, kind: ChainKind| {
        if let Some(p) = nodes.get_mut(&parent) {
            p.reads += 1;
        }
        nodes
            .entry(child)
            .and_modify(|c| {
                if c.kind == kind {
                    c.parents.push(parent);
                } else {
                    c.bad = true;
                }
            })
            .or_insert_with(|| {
                let mut c = ChainNode::new(kind, false, 0);
                c.parents.push(parent);
                c
            });
    };

    for ins in instructions(&w[5..]) {
        let Some((&head, a)) = ins.split_first() else {
            break;
        };
        let (op, n) = (head & 0xffff, ins.len());
        if is_metadata_op(op) {
            continue;
        }
        if op == OP_IMAGE_QUERY_SIZE_LOD || op == OP_IMAGE_QUERY_SIZE {
            if n >= 4 {
                mark_bad(&mut nodes, a[2]);
            }
            if op == OP_IMAGE_QUERY_SIZE_LOD && n >= 5 {
                mark_bad(&mut nodes, a[3]);
            }
            continue;
        }
        match op {
            OP_COMPOSITE_EXTRACT if n >= 5 => {
                let kind = nodes.get(&a[2]).map(|nd| (nd.kind, nd.is_lod0, nd.dim));
                match kind {
                    Some((ChainKind::Query, _, dim)) if a[3] >= 2 && dim != 0 && dim != 2 => {
                        if let Some(nd) = nodes.get_mut(&a[2]) {
                            nd.reads += 1;
                        }
                    }
                    Some((ChainKind::Query, true, _)) if a[3] <= 1 => {
                        link(&mut nodes, a[2], a[1], ChainKind::BiasExtract);
                    }
                    Some(_) => mark_bad(&mut nodes, a[2]),
                    None => {}
                }
            }
            OP_CONVERT_S_TO_F if n == 4 => {
                let ok_src = matches!(
                    nodes.get(&a[2]).map(|nd| (nd.kind, nd.is_lod0)),
                    Some((ChainKind::BiasExtract, _)) | Some((ChainKind::Query, true))
                );
                if ok_src {
                    link(&mut nodes, a[2], a[1], ChainKind::BiasFloat);
                } else {
                    mark_bad(&mut nodes, a[2]);
                }
            }
            OP_FMUL if n == 5 => {
                let l_f = nodes.get(&a[2]).map(|nd| nd.kind) == Some(ChainKind::BiasFloat);
                let r_f = nodes.get(&a[3]).map(|nd| nd.kind) == Some(ChainKind::BiasFloat);
                if l_f && is_gather_bias_scale(const_of(a[3])) {
                    link(&mut nodes, a[2], a[1], ChainKind::BiasMul);
                } else if r_f && is_gather_bias_scale(const_of(a[2])) {
                    link(&mut nodes, a[3], a[1], ChainKind::BiasMul);
                } else {
                    mark_bad(&mut nodes, a[2]);
                    mark_bad(&mut nodes, a[3]);
                }
            }
            OP_F_DIV if n == 5 => {
                let r_m = nodes.get(&a[3]).map(|nd| nd.kind) == Some(ChainKind::BiasMul);
                if r_m && const_of(a[2]) == Some(0x3f80_0000) {
                    link(&mut nodes, a[3], a[1], ChainKind::BiasDiv);
                } else {
                    mark_bad(&mut nodes, a[2]);
                    mark_bad(&mut nodes, a[3]);
                }
            }
            OP_F_ADD if n == 5 => {
                let l_d = nodes.get(&a[2]).map(|nd| nd.kind) == Some(ChainKind::BiasDiv);
                let r_d = nodes.get(&a[3]).map(|nd| nd.kind) == Some(ChainKind::BiasDiv);
                if l_d && !nodes.contains_key(&a[3]) {
                    link(&mut nodes, a[2], a[1], ChainKind::BiasAdd);
                } else if r_d && !nodes.contains_key(&a[2]) {
                    link(&mut nodes, a[3], a[1], ChainKind::BiasAdd);
                } else {
                    mark_bad(&mut nodes, a[2]);
                    mark_bad(&mut nodes, a[3]);
                }
            }
            OP_COMPOSITE_CONSTRUCT if n >= 4 => {
                let any_add = a[2..]
                    .iter()
                    .any(|&x| nodes.get(&x).map(|nd| nd.kind) == Some(ChainKind::BiasAdd));
                if any_add {
                    for &x in &a[2..] {
                        if nodes.get(&x).map(|nd| nd.kind) == Some(ChainKind::BiasAdd) {
                            link(&mut nodes, x, a[1], ChainKind::BiasVec);
                        } else {
                            mark_bad(&mut nodes, x);
                        }
                    }
                } else {
                    for &x in &a[2..] {
                        mark_bad(&mut nodes, x);
                    }
                }
            }
            OP_VECTOR_SHUFFLE if n >= 5 => {
                for &x in &[a[2], a[3]] {
                    if nodes.get(&x).map(|nd| nd.kind) == Some(ChainKind::BiasAdd) {
                        link(&mut nodes, x, a[1], ChainKind::BiasVec);
                    } else {
                        mark_bad(&mut nodes, x);
                    }
                }
            }
            OP_IMAGE_GATHER | OP_IMAGE_DREF_GATHER if n >= 6 => {
                mark_bad(&mut nodes, a[2]);
                if let Some(nd) = nodes.get_mut(&a[3]) {
                    if matches!(nd.kind, ChainKind::BiasAdd | ChainKind::BiasVec) {
                        nd.reads += 1;
                    } else {
                        nd.reads += 1;
                        nd.bad = true;
                    }
                }
                mark_bad(&mut nodes, a[4]);
                // a[5] (when present) is the ImageOperands bitmask literal; trailing args are IDs.
                if a.len() > 6 {
                    for &x in &a[6..] {
                        mark_bad(&mut nodes, x);
                    }
                }
            }
            OP_IMAGE_GATHER | OP_IMAGE_DREF_GATHER if n >= 4 => {
                for &x in &a[2..] {
                    mark_bad(&mut nodes, x);
                }
            }
            OP_IMAGE_WRITE if n >= 4 => {
                mark_bad(&mut nodes, a[0]);
                mark_bad(&mut nodes, a[1]);
                mark_bad(&mut nodes, a[2]);
                // a[3] (when present) is the ImageOperands bitmask literal; trailing args are IDs.
                if a.len() > 4 {
                    for &x in &a[4..] {
                        mark_bad(&mut nodes, x);
                    }
                }
            }
            OP_SWITCH if n >= 2 => {
                mark_bad(&mut nodes, a[0]);
            }
            OP_COPY_MEMORY if n >= 3 => {
                mark_bad(&mut nodes, a[0]);
                mark_bad(&mut nodes, a[1]);
            }
            OP_COPY_MEMORY_SIZED if n >= 4 => {
                mark_bad(&mut nodes, a[0]);
                mark_bad(&mut nodes, a[1]);
                mark_bad(&mut nodes, a[2]);
            }
            OP_ATOMIC_STORE if n >= 5 => {
                for &x in &a[..4] {
                    mark_bad(&mut nodes, x);
                }
            }
            OP_EMIT_STREAM_VERTEX | OP_END_STREAM_PRIMITIVE if n >= 2 => {
                mark_bad(&mut nodes, a[0]);
            }
            OP_STORE if n >= 3 => {
                mark_bad(&mut nodes, a[0]);
                mark_bad(&mut nodes, a[1]);
            }
            OP_RETURN_VALUE | OP_BRANCH_CONDITIONAL if n >= 2 => {
                mark_bad(&mut nodes, a[0]);
            }
            OP_FUNCTION_CALL if n >= 4 => {
                for &x in &a[3..] {
                    mark_bad(&mut nodes, x);
                }
            }
            OP_EXT_INST if n >= 5 => {
                for &x in &a[4..] {
                    mark_bad(&mut nodes, x);
                }
            }
            _ if n >= 3 => {
                for &x in &a[2..] {
                    mark_bad(&mut nodes, x);
                }
            }
            _ => {}
        }
    }

    // Propagate invalidation from consumers back to producers across the bounded 6-stage chain.
    let ids: Vec<u32> = nodes.keys().copied().collect();
    for _ in 0..8 {
        let bad_parents: Vec<u32> = ids
            .iter()
            .filter_map(|&k| {
                let nd = &nodes[&k];
                if nd.bad || nd.reads == 0 {
                    Some(nd.parents.as_slice())
                } else {
                    None
                }
            })
            .flatten()
            .copied()
            .collect();
        let mut changed = false;
        for p in bad_parents {
            if let Some(pn) = nodes.get_mut(&p) {
                if !pn.bad {
                    pn.bad = true;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    queries
        .iter()
        .map(|q| nodes.get(&q.res).is_some_and(|nd| nd.reads > 0 && !nd.bad))
        .collect()
}

/// What a translated module does with the resolution scale (the Ryujinx translator's own scale code, read from its support
/// buffer: SupportBuffer.cs, member 5 `render_scale`; InstEmitAttribute.cs, TexturePass.cs, HelperFunctionManager.cs):
/// `PN_PSO_RS_*` bits, 0 for words that are no module (`fetch` then stays as it was). `support`: the support buffer's
/// binding in set 0 (`u32::MAX`: the module has none). `fetch`: the 2D textures it fetches from or sizes.   (#734)
pub fn scan(w: &[u32], support: u32, mut fetch: Option<&mut PnPsoRsFetch>) -> u32 {
    if w.len() < 5 || w[0] != 0x0723_0203 {
        return 0;
    }
    let bound = w[3];
    if bound == 0 || bound > 1 << 22 {
        return 0;
    }
    let Some(mut id) = table::<Id>(bound as usize) else {
        return 0;
    };
    let ok = |x: u32| x < bound;
    let mut out = 0;
    let mut queries = Vec::new();
    if let Some(f) = fetch.as_deref_mut() {
        (f.n, f.all) = (0, 0);
    }
    let record_fetch = |fetch: &mut Option<&mut PnPsoRsFetch>, id: &[Id], src: u32| {
        if let Some(f) = fetch.as_deref_mut() {
            // (src 0, no variable, wraps to no ID)
            match id.get(src.wrapping_sub(1) as usize) {
                Some(&Id {
                    binding: Some(b),
                    set: 0,
                    ..
                }) => f.add(b),
                _ => f.all = 1,
            }
        }
    };
    for ins in instructions(&w[5..]) {
        let Some((&head, a)) = ins.split_first() else {
            break;
        };
        let (op, n) = (head & 0xffff, ins.len());
        match op {
            OP_DECORATE if n >= 4 && ok(a[0]) => match a[1] {
                DEC_BINDING => id[a[0] as usize].binding = Some(a[2]),
                DEC_DESCRIPTOR_SET => id[a[0] as usize].set = a[2],
                _ => {}
            },
            OP_CONSTANT if n == 4 && ok(a[1]) => id[a[1] as usize].constant = Some(a[2]),
            OP_TYPE_IMAGE if n >= 4 && ok(a[0]) => id[a[0] as usize].dim = a[2],
            OP_TYPE_SAMPLED_IMAGE | OP_TYPE_ARRAY | OP_TYPE_RUNTIME_ARRAY
                if n >= 3 && ok(a[0]) && ok(a[1]) =>
            {
                id[a[0] as usize].dim = id[a[1] as usize].dim;
            }
            OP_TYPE_POINTER if n >= 4 && ok(a[0]) && ok(a[2]) => {
                id[a[0] as usize].dim = id[a[2] as usize].dim;
            }
            // Their type's Dim; the variable itself, or the operand's
            OP_VARIABLE | OP_LOAD | OP_COPY_OBJECT | OP_SAMPLED_IMAGE | OP_IMAGE
                if n >= 3 && ok(a[1]) =>
            {
                if ok(a[0]) {
                    id[a[1] as usize].dim = id[a[0] as usize].dim;
                }
                id[a[1] as usize].src = if op == OP_VARIABLE {
                    a[1] + 1
                } else if n >= 4 && ok(a[2]) {
                    id[a[2] as usize].src
                } else {
                    0
                };
            }
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN if n >= 4 => {
                if ok(a[0]) && ok(a[1]) {
                    id[a[1] as usize].dim = id[a[0] as usize].dim;
                }
                if !ok(a[2]) {
                    continue;
                }
                let base = id[a[2] as usize];
                if ok(a[1]) {
                    id[a[1] as usize].src = base.src;
                }
                let constant = |k: usize| {
                    a.get(k)
                        .filter(|&&x| ok(x))
                        .and_then(|&x| id[x as usize].constant)
                };
                if base.binding == Some(support)
                    && base.set == 0
                    && constant(3) == Some(RENDER_SCALE_MEMBER)
                {
                    out |= if constant(4) == Some(0) {
                        PN_PSO_RS_FRAG_COORD
                    } else {
                        PN_PSO_RS_HELPER
                    };
                }
            }
            OP_IMAGE_FETCH | OP_IMAGE_READ if n >= 4 && ok(a[2]) => {
                let image = id[a[2] as usize];
                // Dim 2D, 3D, Cube, Rect
                if (1..=4).contains(&image.dim) {
                    out |= PN_PSO_RS_PIXEL;
                }
                if op != OP_IMAGE_READ && image.dim == 1 {
                    record_fetch(&mut fetch, &id, image.src);
                }
            }
            OP_IMAGE_QUERY_SIZE_LOD if n >= 5 && ok(a[1]) && ok(a[2]) && ok(a[3]) => {
                let image = id[a[2] as usize];
                let is_lod0 = id[a[3] as usize].constant == Some(0);
                queries.push(SizeQuery {
                    res: a[1],
                    dim: image.dim,
                    src: image.src,
                    is_lod0,
                });
            }
            OP_IMAGE_QUERY_SIZE if n >= 4 && ok(a[1]) && ok(a[2]) => {
                let image = id[a[2] as usize];
                queries.push(SizeQuery {
                    res: a[1],
                    dim: image.dim,
                    src: image.src,
                    is_lod0: false,
                });
            }
            _ => {}
        }
    }
    if !queries.is_empty() {
        let skip = non_scaling_queries(w, &id, &queries);
        for (q, is_non_scaling) in queries.iter().zip(skip) {
            if is_non_scaling {
                continue;
            }
            if (1..=4).contains(&q.dim) {
                out |= PN_PSO_RS_PIXEL;
            }
            if q.dim == 1 {
                record_fetch(&mut fetch, &id, q.src);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLOAT: u32 = 1;
    const INT: u32 = 2;
    const IMG_2D: u32 = 3;
    const SAMPLED_2D: u32 = 4;
    const PTR_2D: u32 = 5;
    const TEX: u32 = 6; // binding 7
    const C5: u32 = 7;
    const C0: u32 = 8;
    const C1: u32 = 9;
    const PTR_FLOAT: u32 = 10;
    const SUPPORT: u32 = 11;
    const IMG_BUF: u32 = 12;
    const SAMPLED_BUF: u32 = 13;
    const PTR_BUF: u32 = 14;
    const TEX_BUF: u32 = 15;
    const ARR: u32 = 16;
    const PTR_ARR: u32 = 17;
    const TEX_ARR: u32 = 18; // no binding
    const C4: u32 = 19;
    const IMG_3D: u32 = 20;
    const PTR_3D: u32 = 21;
    const TEX_3D: u32 = 22;
    const NEW: u32 = 23;
    const BOUND: usize = 3;

    fn op(m: &mut Vec<u32>, opcode: u32, args: &[u32]) {
        m.push((args.len() as u32 + 1) << 16 | opcode);
        m.extend(args);
    }

    /// A module with a support buffer at binding 130 of `support_set`, a 2D texture, a buffer texture, an array of 2D
    /// textures and a 3D storage image; the caller adds the function's instructions.
    fn module(support_set: u32) -> Vec<u32> {
        let mut m = vec![0x0723_0203, 0x0001_0500, 0, 200, 0];
        let ops: &[(u32, &[u32])] = &[
            (OP_DECORATE, &[SUPPORT, DEC_BINDING, 130]),
            (OP_DECORATE, &[SUPPORT, DEC_DESCRIPTOR_SET, support_set]),
            (OP_DECORATE, &[TEX, DEC_BINDING, 7]),
            (OP_DECORATE, &[TEX, DEC_DESCRIPTOR_SET, 0]),
            (22, &[FLOAT, 32]),
            (21, &[INT, 32, 1]),
            (OP_TYPE_IMAGE, &[IMG_2D, FLOAT, 1, 0, 0, 0, 1, 0]),
            (OP_TYPE_SAMPLED_IMAGE, &[SAMPLED_2D, IMG_2D]),
            (OP_TYPE_POINTER, &[PTR_2D, 0, SAMPLED_2D]),
            (OP_TYPE_IMAGE, &[IMG_BUF, FLOAT, 5, 0, 0, 0, 1, 0]),
            (OP_TYPE_SAMPLED_IMAGE, &[SAMPLED_BUF, IMG_BUF]),
            (OP_TYPE_POINTER, &[PTR_BUF, 0, SAMPLED_BUF]),
            (OP_CONSTANT, &[INT, C5, 5]),
            (OP_CONSTANT, &[INT, C0, 0]),
            (OP_CONSTANT, &[INT, C1, 1]),
            (OP_CONSTANT, &[INT, C4, 4]),
            (OP_TYPE_ARRAY, &[ARR, SAMPLED_2D, C4]),
            (OP_TYPE_POINTER, &[PTR_ARR, 0, ARR]),
            (OP_TYPE_IMAGE, &[IMG_3D, FLOAT, 2, 0, 0, 0, 2, 0]),
            (OP_TYPE_POINTER, &[PTR_3D, 0, IMG_3D]),
            (OP_TYPE_POINTER, &[PTR_FLOAT, 2, FLOAT]),
            (OP_VARIABLE, &[PTR_2D, TEX, 0]),
            (OP_VARIABLE, &[PTR_BUF, TEX_BUF, 0]),
            (OP_VARIABLE, &[PTR_ARR, TEX_ARR, 0]),
            (OP_VARIABLE, &[PTR_3D, TEX_3D, 0]),
            (OP_VARIABLE, &[PTR_FLOAT, SUPPORT, 2]),
        ];
        for (opcode, args) in ops {
            op(&mut m, *opcode, args);
        }
        m
    }

    /// `module(0)` with `ops` after it.
    fn with(ops: &[(u32, &[u32])]) -> Vec<u32> {
        let mut m = module(0);
        for (opcode, args) in ops {
            op(&mut m, *opcode, args);
        }
        m
    }

    /// Load, OpImage, OpImageFetch, to the IDs from `id`.
    fn fetch(m: &mut Vec<u32>, var: u32, sampled: u32, image: u32, id: u32) {
        op(m, OP_LOAD, &[sampled, id, var]);
        op(m, OP_IMAGE, &[image, id + 1, id]);
        op(m, OP_IMAGE_FETCH, &[FLOAT, id + 2, id + 1, C0]);
    }

    fn fetched(m: &[u32]) -> PnPsoRsFetch {
        let mut f = PnPsoRsFetch {
            n: 9,
            all: 1,
            ..Default::default()
        };
        scan(m, 130, Some(&mut f));
        f
    }

    #[test]
    fn the_support_buffers_scale_is_seen() {
        assert_eq!(scan(&[], 0, None), 0);
        assert_eq!(scan(&[1, 2, 3, 4, 5, 6], 0, None), 0, "no module");
        assert_eq!(scan(&module(0), 130, None), 0, "reads nothing");

        let frag: (u32, &[u32]) = (OP_ACCESS_CHAIN, &[PTR_FLOAT, NEW, SUPPORT, C5, C0]);
        assert_eq!(scan(&with(&[frag]), 130, None), PN_PSO_RS_FRAG_COORD);
        assert_eq!(scan(&with(&[frag]), 131, None), 0, "another binding");
        let mut m = module(1);
        op(&mut m, frag.0, frag.1);
        assert_eq!(scan(&m, 130, None), 0, "the pools' set");

        let helper = |args: &[u32]| scan(&with(&[(OP_IN_BOUNDS_ACCESS_CHAIN, args)]), 130, None);
        assert_eq!(helper(&[PTR_FLOAT, NEW, SUPPORT, C5, C1]), PN_PSO_RS_HELPER);
        // A computed index (the helper's 1 + samplerIndex)
        assert_eq!(
            helper(&[PTR_FLOAT, NEW, SUPPORT, C5, NEW + 50]),
            PN_PSO_RS_HELPER
        );
        assert_eq!(helper(&[PTR_FLOAT, NEW, SUPPORT, C5]), PN_PSO_RS_HELPER);
        // Another member (the alpha test's reference)
        assert_eq!(helper(&[PTR_FLOAT, NEW, SUPPORT, C0, C1]), 0);
    }

    #[test]
    fn reads_by_pixel_are_seen() {
        let mut m = module(0);
        fetch(&mut m, TEX, SAMPLED_2D, IMG_2D, NEW);
        assert_eq!(scan(&m, 130, None), PN_PSO_RS_PIXEL, "no helper");
        op(
            &mut m,
            OP_ACCESS_CHAIN,
            &[PTR_FLOAT, NEW + 9, SUPPORT, C5, NEW + 50],
        );
        assert_eq!(scan(&m, 130, None), PN_PSO_RS_PIXEL | PN_PSO_RS_HELPER);

        let mut m = module(0);
        fetch(&mut m, TEX_BUF, SAMPLED_BUF, IMG_BUF, NEW);
        assert_eq!(scan(&m, 130, None), 0, "a buffer texture");

        let mut m = with(&[(OP_ACCESS_CHAIN, &[PTR_2D, NEW, TEX_ARR, C1])]);
        fetch(&mut m, NEW, SAMPLED_2D, IMG_2D, NEW + 1);
        assert_eq!(scan(&m, 130, None), PN_PSO_RS_PIXEL, "an array of textures");

        let m = with(&[
            (OP_LOAD, &[IMG_3D, NEW, TEX_3D]),
            (OP_IMAGE_READ, &[FLOAT, NEW + 1, NEW, C0]),
        ]);
        assert_eq!(scan(&m, 130, None), PN_PSO_RS_PIXEL, "a 3D image read");
    }

    #[test]
    fn a_malformed_module_is_read_as_far_as_it_goes() {
        let mut whole = module(0);
        fetch(&mut whole, TEX, SAMPLED_2D, IMG_2D, NEW);
        op(
            &mut whole,
            OP_ACCESS_CHAIN,
            &[PTR_FLOAT, NEW + 9, SUPPORT, C5, C0],
        );
        let mut m = whole.clone();
        let at = m.len() - 11;
        assert_eq!(m[at], 5 << 16 | OP_IMAGE_FETCH);
        m[at] = 0xffff << 16 | OP_IMAGE_FETCH;
        assert_eq!(scan(&m, 130, None), 0, "a length past the end");
        m[at] = OP_IMAGE_FETCH;
        assert_eq!(scan(&m, 130, None), 0, "a length of 0");

        for bound in [0, (1 << 22) + 1, u32::MAX] {
            m = whole.clone();
            m[BOUND] = bound;
            let mut f = PnPsoRsFetch {
                n: 3,
                ..Default::default()
            };
            assert_eq!((scan(&m, 130, Some(&mut f)), f.n), (0, 3), "bound {bound}");
        }
        m = whole.clone();
        m[BOUND] = 4;
        assert_eq!(scan(&m, 130, None), 0, "IDs past the bound");

        // Every cut, every length and every ID out of range: no panic
        for i in 0..whole.len() {
            scan(&whole[..i], 130, Some(&mut PnPsoRsFetch::default()));
            for v in [0, 1, 199, 200, 254, 255, u32::MAX] {
                m = whole.clone();
                m[i] = v;
                scan(&m, 130, Some(&mut PnPsoRsFetch::default()));
                m[i] = whole[i] & 0xffff | v << 16;
                scan(&m, 130, Some(&mut PnPsoRsFetch::default()));
            }
        }
        assert_eq!(scan(&whole, 130, None), PN_PSO_RS_PIXEL | PN_PSO_RS_FRAG_COORD);
    }

    /// #703: a texture a module only samples is not among them, so its scale does not have to match.
    #[test]
    fn the_textures_read_by_pixel_are_named() {
        let mut m = module(0);
        fetch(&mut m, TEX, SAMPLED_2D, IMG_2D, NEW);
        let f = fetched(&m);
        assert_eq!((f.all, f.n, f.b[0]), (0, 1, 7));
        assert!(unsafe { pn_pso_rs_fetches(&f, 7) && !pn_pso_rs_fetches(&f, 8) });
        fetch(&mut m, TEX, SAMPLED_2D, IMG_2D, NEW + 3);
        assert_eq!(fetched(&m), f, "named once");

        // OpImageSampleImplicitLod: by normalized coordinates
        let m = with(&[
            (OP_LOAD, &[SAMPLED_2D, NEW, TEX]),
            (87, &[FLOAT, NEW + 1, NEW, C0]),
        ]);
        let none = fetched(&m);
        assert!((none.all, none.n) == (0, 0) && !none.has(7));

        let m = with(&[
            (OP_LOAD, &[SAMPLED_2D, NEW, TEX]),
            (OP_IMAGE, &[IMG_2D, NEW + 1, NEW]),
            (OP_IMAGE_QUERY_SIZE_LOD, &[INT, NEW + 2, NEW + 1, C0]),
        ]);
        assert_eq!(scan(&m, 130, None), PN_PSO_RS_PIXEL, "a size query");
        assert_eq!(fetched(&m), f);

        let m = with(&[
            (OP_LOAD, &[SAMPLED_2D, NEW, TEX]),
            (OP_COPY_OBJECT, &[SAMPLED_2D, NEW + 1, NEW]),
            (OP_SAMPLED_IMAGE, &[SAMPLED_2D, NEW + 2, NEW + 1, C0]),
            (OP_IMAGE, &[IMG_2D, NEW + 3, NEW + 2]),
            (OP_IMAGE_FETCH, &[FLOAT, NEW + 4, NEW + 3, C0]),
        ]);
        assert_eq!(fetched(&m), f, "through OpCopyObject and OpSampledImage");

        let mut m = with(&[
            (OP_DECORATE, &[TEX_ARR, DEC_BINDING, 7]),
            (OP_ACCESS_CHAIN, &[PTR_2D, NEW, TEX_ARR, C1]),
        ]);
        fetch(&mut m, NEW, SAMPLED_2D, IMG_2D, NEW + 1);
        assert_eq!(fetched(&m), f, "an array with a binding");

        let second = NEW + 20;
        let mut m = with(&[
            (OP_DECORATE, &[second, DEC_BINDING, 9]),
            (OP_VARIABLE, &[PTR_2D, second, 0]),
        ]);
        fetch(&mut m, TEX, SAMPLED_2D, IMG_2D, NEW);
        fetch(&mut m, second, SAMPLED_2D, IMG_2D, NEW + 3);
        let two = fetched(&m);
        assert!((two.all, two.n) == (0, 2) && two.has(7) && two.has(9));

        let mut m = module(0);
        fetch(&mut m, TEX_BUF, SAMPLED_BUF, IMG_BUF, NEW);
        op(&mut m, OP_LOAD, &[IMG_3D, NEW + 3, TEX_3D]);
        op(&mut m, OP_IMAGE_READ, &[FLOAT, NEW + 4, NEW + 3, C0]);
        let none = fetched(&m);
        assert_eq!(
            (none.all, none.n),
            (0, 0),
            "a buffer texture, a 3D image read"
        );
    }

    #[test]
    fn a_texture_that_cannot_be_named_makes_all_count() {
        let var = NEW + 20;
        let mut m = with(&[
            (OP_DECORATE, &[var, DEC_BINDING, 9]),
            (OP_DECORATE, &[var, DEC_DESCRIPTOR_SET, 1]),
            (OP_VARIABLE, &[PTR_2D, var, 0]),
        ]);
        fetch(&mut m, var, SAMPLED_2D, IMG_2D, NEW);
        assert_eq!(fetched(&m).all, 1, "of another set");

        let mut m = with(&[(OP_ACCESS_CHAIN, &[PTR_2D, NEW, TEX_ARR, C1])]);
        fetch(&mut m, NEW, SAMPLED_2D, IMG_2D, NEW + 1);
        assert_eq!(fetched(&m).all, 1, "a variable with no binding");

        let m = with(&[
            (OP_IMAGE, &[IMG_2D, NEW, NEW + 90]),
            (OP_IMAGE_FETCH, &[FLOAT, NEW + 1, NEW, C0]),
        ]);
        let f = fetched(&m);
        assert!(f.all == 1 && f.has(12345), "a function parameter");

        let mut m = module(0);
        m[BOUND] = 400;
        for k in 0..=PN_PSO_RS_FETCH_MAX as u32 {
            assert_eq!(fetched(&m).all, 0);
            let var = NEW + 100 + k * 4;
            op(&mut m, OP_DECORATE, &[var, DEC_BINDING, 20 + k]);
            op(&mut m, OP_VARIABLE, &[PTR_2D, var, 0]);
            fetch(&mut m, var, SAMPLED_2D, IMG_2D, var + 1);
        }
        let f = fetched(&m);
        assert_eq!((f.all, usize::from(f.n)), (1, PN_PSO_RS_FETCH_MAX));
    }

    fn emit_gather_bias(
        m: &mut Vec<u32>,
        tex_var: u32,
        base_id: u32,
        gather_op: u32,
        extra_arg: u32,
    ) {
        let c_scale = base_id;
        let c_one = base_id + 1;
        let c_uv = base_id + 2;
        let s_img = base_id + 3;
        let img = base_id + 4;
        let sz = base_id + 5;
        let sx = base_id + 6;
        let fx = base_id + 7;
        let mul = base_id + 8;
        let div = base_id + 9;
        let add = base_id + 10;
        let vec_uv = base_id + 11;
        let g_res = base_id + 12;
        op(m, OP_CONSTANT, &[FLOAT, c_scale, 512.0f32.to_bits()]);
        op(m, OP_CONSTANT, &[FLOAT, c_one, 1.0f32.to_bits()]);
        op(m, OP_CONSTANT, &[FLOAT, c_uv, 0.5f32.to_bits()]);
        op(m, OP_LOAD, &[SAMPLED_2D, s_img, tex_var]);
        op(m, OP_IMAGE, &[IMG_2D, img, s_img]);
        op(m, OP_IMAGE_QUERY_SIZE_LOD, &[INT, sz, img, C0]);
        op(m, OP_COMPOSITE_EXTRACT, &[INT, sx, sz, 0]);
        op(m, OP_CONVERT_S_TO_F, &[FLOAT, fx, sx]);
        op(m, OP_FMUL, &[FLOAT, mul, fx, c_scale]);
        op(m, OP_F_DIV, &[FLOAT, div, c_one, mul]);
        op(m, OP_F_ADD, &[FLOAT, add, c_uv, div]);
        op(m, OP_COMPOSITE_CONSTRUCT, &[FLOAT, vec_uv, add, c_uv]);
        op(m, gather_op, &[FLOAT, g_res, s_img, vec_uv, extra_arg]);
    }

    #[test]
    fn gather_bias_size_query_is_not_pixel_or_fetch() {
        for gather_op in [OP_IMAGE_GATHER, OP_IMAGE_DREF_GATHER] {
            let mut m = module(0);
            emit_gather_bias(&mut m, TEX, NEW, gather_op, C0);
            let mut f = PnPsoRsFetch::default();
            let bits = scan(&m, 130, Some(&mut f));
            assert_eq!(bits, 0, "gather_op {gather_op}");
            assert_eq!((f.all, f.n), (0, 0), "gather_op {gather_op}");
        }
    }

    #[test]
    fn gather_bias_beside_scaled_fetch_does_not_poison_fetch_list() {
        let tex2 = NEW;
        let mut m = with(&[
            (OP_DECORATE, &[tex2, DEC_BINDING, 9]),
            (OP_DECORATE, &[tex2, DEC_DESCRIPTOR_SET, 0]),
            (OP_VARIABLE, &[PTR_2D, tex2, 0]),
            (OP_ACCESS_CHAIN, &[PTR_FLOAT, NEW + 1, SUPPORT, C5, C1]),
        ]);
        fetch(&mut m, TEX, SAMPLED_2D, IMG_2D, NEW + 2);
        emit_gather_bias(&mut m, tex2, NEW + 10, OP_IMAGE_GATHER, C0);
        let mut f = PnPsoRsFetch::default();
        let bits = scan(&m, 130, Some(&mut f));
        assert_eq!(bits, PN_PSO_RS_HELPER | PN_PSO_RS_PIXEL);
        assert_eq!((f.all, f.n), (0, 1));
        assert!(f.has(7) && !f.has(9));
    }

    #[test]
    fn layer_count_size_query_is_not_pixel_or_fetch() {
        let mut m = module(0);
        op(&mut m, OP_LOAD, &[SAMPLED_2D, NEW, TEX]);
        op(&mut m, OP_IMAGE, &[IMG_2D, NEW + 1, NEW]);
        op(
            &mut m,
            OP_IMAGE_QUERY_SIZE_LOD,
            &[INT, NEW + 2, NEW + 1, C0],
        );
        op(&mut m, OP_COMPOSITE_EXTRACT, &[INT, NEW + 3, NEW + 2, 2]);
        let mut f = PnPsoRsFetch::default();
        let bits = scan(&m, 130, Some(&mut f));
        assert_eq!(bits, 0);
        assert_eq!((f.all, f.n), (0, 0));
    }

    #[test]
    fn real_size_query_still_sets_pixel_and_fetch() {
        let mut m = module(0);
        op(&mut m, OP_CONSTANT, &[FLOAT, NEW, 0.5f32.to_bits()]);
        op(&mut m, OP_LOAD, &[SAMPLED_2D, NEW + 1, TEX]);
        op(&mut m, OP_IMAGE, &[IMG_2D, NEW + 2, NEW + 1]);
        op(
            &mut m,
            OP_IMAGE_QUERY_SIZE_LOD,
            &[INT, NEW + 3, NEW + 2, C0],
        );
        op(&mut m, OP_COMPOSITE_EXTRACT, &[INT, NEW + 4, NEW + 3, 0]);
        op(&mut m, OP_CONVERT_S_TO_F, &[FLOAT, NEW + 5, NEW + 4]);
        op(&mut m, OP_F_DIV, &[FLOAT, NEW + 6, NEW, NEW + 5]);
        let mut f = PnPsoRsFetch::default();
        let bits = scan(&m, 130, Some(&mut f));
        assert_eq!(bits, PN_PSO_RS_PIXEL);
        assert_eq!((f.all, f.n), (0, 1));
        assert!(f.has(7));
    }

    #[test]
    fn mixed_gather_bias_and_real_use_stays_conservative() {
        let mut m = module(0);
        emit_gather_bias(&mut m, TEX, NEW, OP_IMAGE_GATHER, C0);
        // Reuse the query result (NEW + 5) in a real extract/conversion.
        op(&mut m, OP_COMPOSITE_EXTRACT, &[INT, NEW + 20, NEW + 5, 1]);
        op(&mut m, OP_CONVERT_S_TO_F, &[FLOAT, NEW + 21, NEW + 20]);
        let mut f = PnPsoRsFetch::default();
        let bits = scan(&m, 130, Some(&mut f));
        assert_eq!(bits, PN_PSO_RS_PIXEL);
        assert_eq!((f.all, f.n), (0, 1));
        assert!(f.has(7));
    }

    #[test]
    fn gather_bias_reused_in_image_write_or_switch_stays_conservative() {
        let mut m = module(0);
        emit_gather_bias(&mut m, TEX, NEW, OP_IMAGE_GATHER, C0);
        // Reuse BiasVec (NEW + 11) as OpImageWrite coordinate (a[1]).
        op(&mut m, OP_LOAD, &[IMG_3D, NEW + 20, TEX_3D]);
        op(&mut m, OP_IMAGE_WRITE, &[NEW + 20, NEW + 11, NEW + 2]);
        let mut f = PnPsoRsFetch::default();
        let bits = scan(&m, 130, Some(&mut f));
        assert_eq!(bits, PN_PSO_RS_PIXEL);
        assert!(f.has(7));

        let mut m = module(0);
        emit_gather_bias(&mut m, TEX, NEW, OP_IMAGE_GATHER, C0);
        // Reuse size query (NEW + 5) as OpSwitch selector (a[0]).
        op(&mut m, OP_SWITCH, &[NEW + 5, NEW + 30, 0, NEW + 31]);
        let mut f = PnPsoRsFetch::default();
        let bits = scan(&m, 130, Some(&mut f));
        assert_eq!(bits, PN_PSO_RS_PIXEL);
        assert!(f.has(7));
    }

    #[test]
    fn malformed_short_gather_does_not_panic() {
        let mut m = module(0);
        emit_gather_bias(&mut m, TEX, NEW, OP_IMAGE_GATHER, C0);
        // Append a truncated 5-word OpImageGather (missing component operand a[4]).
        op(&mut m, OP_IMAGE_GATHER, &[FLOAT, NEW + 30, NEW + 3, NEW + 11]);
        let mut f = PnPsoRsFetch::default();
        let bits = scan(&m, 130, Some(&mut f));
        assert_eq!(bits, PN_PSO_RS_PIXEL);
        assert!(f.has(7));
    }

    #[test]
    fn depth_extract_of_3d_image_is_not_layer_count() {
        let mut m = module(0);
        op(&mut m, OP_LOAD, &[IMG_3D, NEW, TEX_3D]);
        op(&mut m, OP_IMAGE_QUERY_SIZE_LOD, &[INT, NEW + 1, NEW, C0]);
        op(&mut m, OP_COMPOSITE_EXTRACT, &[INT, NEW + 2, NEW + 1, 2]);
        let bits = scan(&m, 130, None);
        assert_eq!(bits, PN_PSO_RS_PIXEL);
    }
}
