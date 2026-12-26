// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Sanitizes fragment shader color output stores so NaN and Inf components become `0.0`.
//!
//! For each `OpStore` targeting a `Location`-decorated `Output` float scalar (`f32`) or vector
//! (`vec2`/`vec3`/`vec4` of `f32`) variable—or an `OpAccessChain` / `OpInBoundsAccessChain` into
//! one—replaces the stored value with:
//! `select(isNan(v) || isInf(v), 0.0, v)`.
//!
//! Non-fragment stages, `BuiltIn` outputs (such as `FragDepth` or `SampleMask`), and integer or
//! non-32-bit float outputs are left untouched. Added types and constants are deduplicated.

use crate::spv::*;
use std::collections::{HashMap, HashSet};

/// Vulkan limit on a module's ID bound.
const MAX_BOUND: u32 = 0x3f_ffff;

/// Float shape for a fragment color output target (`1` = `f32`, `2..=4` = `vecN<f32>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FloatShape {
    ty_id: u32,
    comps: u32,
}

#[derive(Default)]
struct Scan {
    is_fragment: bool,
    f32_ty: u32,
    bool_ty: u32,
    f32_zero: u32,
    /// Map from `f32`/`vecN<f32>` type ID -> component count (`1..=4`).
    float_shapes: HashMap<u32, u32>,
    /// Map from component count (`2..=4`) -> `vecN<f32>` type ID.
    fvec_ty: [u32; 5],
    /// Map from component count (`2..=4`) -> `vecN<bool>` type ID.
    bvec_ty: [u32; 5],
    /// Map from `vecN<f32>` / `f32` type ID -> all-zero constant ID.
    zero_const: HashMap<u32, u32>,
    /// Map from `OpTypePointer` ID -> `(storage_class, pointee_ty)`.
    ptrs: HashMap<u32, (u32, u32)>,
    /// Variables with `Location` decoration.
    located: HashSet<u32>,
    /// Variables with `BuiltIn` decoration.
    builtins: HashSet<u32>,
    /// Eligible color `Output` variable ID -> its pointee type ID.
    color_vars: HashSet<u32>,
    /// Offset of the first `OpFunction` instruction (where added types/constants are inserted).
    first_fn: usize,
}

fn decode_insts(w: &[u32]) -> Result<Vec<(usize, usize)>, String> {
    if w.len() < 5 || w[0] != SPV_MAGIC {
        return Err("not SPIR-V".into());
    }
    if w[3] == 0 || w[3] > MAX_BOUND {
        return Err("invalid id bound".into());
    }
    let mut insts = Vec::new();
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > w.len() - i {
            return Err(format!("bad instruction at word {i}"));
        }
        insts.push((i, len));
        i += len;
    }
    Ok(insts)
}

fn scan(w: &[u32], insts: &[(usize, usize)]) -> Scan {
    let mut s = Scan {
        first_fn: w.len(),
        ..Scan::default()
    };
    let mut output_vars: Vec<(u32, u32)> = Vec::new();
    let mut const_f32_zero_ids: HashSet<u32> = HashSet::new();

    for &(off, len) in insts {
        let op = w[off] & 0xffff;
        let a = &w[off + 1..off + len];
        if op == OP_FUNCTION && s.first_fn == w.len() {
            s.first_fn = off;
            break;
        }
        match op {
            OP_ENTRY_POINT if len >= 4 && a[0] == MODEL_FRAGMENT => {
                s.is_fragment = true;
            }
            OP_DECORATE if len >= 4 && a[1] == DEC_LOCATION => {
                s.located.insert(a[0]);
            }
            OP_DECORATE if len >= 4 && a[1] == DEC_BUILTIN => {
                s.builtins.insert(a[0]);
            }
            OP_TYPE_BOOL if len == 2 => {
                s.bool_ty = a[0];
            }
            OP_TYPE_FLOAT if len >= 3 && a[1] == 32 => {
                s.f32_ty = a[0];
                s.float_shapes.insert(a[0], 1);
            }
            OP_TYPE_VECTOR if len == 4 && (2..=4).contains(&a[2]) => {
                let (id, elem, cnt) = (a[0], a[1], a[2]);
                if elem == s.f32_ty && s.f32_ty != 0 {
                    s.float_shapes.insert(id, cnt);
                    s.fvec_ty[cnt as usize] = id;
                } else if elem == s.bool_ty && s.bool_ty != 0 {
                    s.bvec_ty[cnt as usize] = id;
                }
            }
            OP_TYPE_POINTER if len == 4 => {
                s.ptrs.insert(a[0], (a[1], a[2]));
            }
            OP_CONSTANT if len == 4 && s.f32_ty != 0 && a[0] == s.f32_ty && a[2] == 0 => {
                s.f32_zero = a[1];
                s.zero_const.insert(s.f32_ty, a[1]);
                const_f32_zero_ids.insert(a[1]);
            }
            OP_CONSTANT_NULL if len == 3 => {
                s.zero_const.insert(a[0], a[1]);
                if a[0] == s.f32_ty && s.f32_ty != 0 && s.f32_zero == 0 {
                    s.f32_zero = a[1];
                    const_f32_zero_ids.insert(a[1]);
                }
            }
            OP_CONSTANT_COMPOSITE if len >= 4 => {
                let (ty, cid, elems) = (a[0], a[1], &a[2..]);
                if let Some(&cnt) = s.float_shapes.get(&ty)
                    && cnt > 1
                    && elems.len() == cnt as usize
                    && elems.iter().all(|e| const_f32_zero_ids.contains(e))
                {
                    s.zero_const.insert(ty, cid);
                }
            }
            OP_VARIABLE if len >= 4 && a[2] == SC_OUTPUT => {
                output_vars.push((a[1], a[0]));
            }
            _ => {}
        }
    }

    for (var_id, ptr_ty) in output_vars {
        if !s.located.contains(&var_id) || s.builtins.contains(&var_id) {
            continue;
        }
        if let Some(&(SC_OUTPUT, pointee)) = s.ptrs.get(&ptr_ty)
            && s.float_shapes.contains_key(&pointee)
        {
            s.color_vars.insert(var_id);
        }
    }
    s
}

/// Rewrites `OpStore`s to `Location`-decorated fragment color float scalar/vector outputs so
/// NaN and Inf components become `0.0`.
///
/// Returns `Ok(None)` when the module is not a fragment shader or has no eligible color output
/// stores, `Ok(Some(words))` when rewritten, and `Err(reason)` for malformed SPIR-V or ID overflow.
pub fn fout_finite(w: &[u32]) -> Result<Option<Vec<u32>>, String> {
    let insts = decode_insts(w)?;
    let mut s = scan(w, &insts);
    if !s.is_fragment || s.f32_ty == 0 || s.color_vars.is_empty() || s.first_fn == w.len() {
        return Ok(None);
    }

    // Track `Output` pointers (direct color vars and access chains into them) and whether any
    // eligible `OpStore` exists before allocating or emitting declarations.
    let mut target_ptrs: HashMap<u32, FloatShape> = HashMap::new();
    for &(off, len) in &insts {
        if off >= s.first_fn {
            break;
        }
        let op = w[off] & 0xffff;
        if op == OP_VARIABLE && len >= 4 {
            let (ptr_ty, var_id) = (w[off + 1], w[off + 2]);
            if s.color_vars.contains(&var_id)
                && let Some(&(SC_OUTPUT, pointee)) = s.ptrs.get(&ptr_ty)
                && let Some(&comps) = s.float_shapes.get(&pointee)
            {
                target_ptrs.insert(
                    var_id,
                    FloatShape {
                        ty_id: pointee,
                        comps,
                    },
                );
            }
        }
    }

    let mut has_store = false;
    for &(off, len) in &insts {
        if off < s.first_fn {
            continue;
        }
        let op = w[off] & 0xffff;
        match op {
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN if len >= 5 => {
                let (res_ptr_ty, res_id, base) = (w[off + 1], w[off + 2], w[off + 3]);
                if target_ptrs.contains_key(&base)
                    && let Some(&(SC_OUTPUT, pointee)) = s.ptrs.get(&res_ptr_ty)
                    && let Some(&comps) = s.float_shapes.get(&pointee)
                {
                    target_ptrs.insert(
                        res_id,
                        FloatShape {
                            ty_id: pointee,
                            comps,
                        },
                    );
                }
            }
            OP_STORE if len >= 3 && target_ptrs.contains_key(&w[off + 1]) => {
                has_store = true;
            }
            _ => {}
        }
    }
    if !has_store {
        return Ok(None);
    }

    let mut next_id = w[3];
    let mut alloc_id = || -> Result<u32, String> {
        if next_id >= MAX_BOUND {
            return Err("id bound overflow".into());
        }
        let id = next_id;
        next_id += 1;
        Ok(id)
    };

    let mut added_types: Vec<u32> = Vec::new();
    let mut added_consts: Vec<u32> = Vec::new();
    let mut body: Vec<u32> = Vec::with_capacity(w.len() - s.first_fn + 64);

    let ensure_bool = |s: &mut Scan,
                       added: &mut Vec<u32>,
                       alloc: &mut dyn FnMut() -> Result<u32, String>|
     -> Result<u32, String> {
        if s.bool_ty == 0 {
            let id = alloc()?;
            s.bool_ty = id;
            added.push((2 << 16) | OP_TYPE_BOOL);
            added.push(id);
        }
        Ok(s.bool_ty)
    };

    let ensure_bool_shape = |s: &mut Scan,
                             comps: u32,
                             added: &mut Vec<u32>,
                             alloc: &mut dyn FnMut() -> Result<u32, String>|
     -> Result<u32, String> {
        let bool_ty = ensure_bool(s, added, alloc)?;
        if comps == 1 {
            return Ok(bool_ty);
        }
        let idx = comps as usize;
        if s.bvec_ty[idx] == 0 {
            let id = alloc()?;
            s.bvec_ty[idx] = id;
            added.push((4 << 16) | OP_TYPE_VECTOR);
            added.push(id);
            added.push(bool_ty);
            added.push(comps);
        }
        Ok(s.bvec_ty[idx])
    };

    let ensure_zero = |s: &mut Scan,
                       shape: FloatShape,
                       added: &mut Vec<u32>,
                       alloc: &mut dyn FnMut() -> Result<u32, String>|
     -> Result<u32, String> {
        if let Some(&id) = s.zero_const.get(&shape.ty_id) {
            return Ok(id);
        }
        if s.f32_zero == 0 {
            let z = alloc()?;
            s.f32_zero = z;
            s.zero_const.insert(s.f32_ty, z);
            added.push((4 << 16) | OP_CONSTANT);
            added.push(s.f32_ty);
            added.push(z);
            added.push(0);
        }
        if shape.comps == 1 {
            return Ok(s.f32_zero);
        }
        let zvec = alloc()?;
        s.zero_const.insert(shape.ty_id, zvec);
        let word_count = 3 + shape.comps;
        added.push((word_count << 16) | OP_CONSTANT_COMPOSITE);
        added.push(shape.ty_id);
        added.push(zvec);
        for _ in 0..shape.comps {
            added.push(s.f32_zero);
        }
        Ok(zvec)
    };

    let mut rewrote = false;
    for &(off, len) in &insts {
        if off < s.first_fn {
            continue;
        }
        let op = w[off] & 0xffff;
        if op == OP_STORE
            && len >= 3
            && let Some(&shape) = target_ptrs.get(&w[off + 1])
        {
            let ptr_id = w[off + 1];
            let val_id = w[off + 2];
            let bty = ensure_bool_shape(&mut s, shape.comps, &mut added_types, &mut alloc_id)?;
            let zero_id = ensure_zero(&mut s, shape, &mut added_consts, &mut alloc_id)?;

            let is_nan = alloc_id()?;
            let is_inf = alloc_id()?;
            let bad = alloc_id()?;
            let clean = alloc_id()?;

            body.extend_from_slice(&[(4 << 16) | OP_IS_NAN, bty, is_nan, val_id]);
            body.extend_from_slice(&[(4 << 16) | OP_IS_INF, bty, is_inf, val_id]);
            body.extend_from_slice(&[(5 << 16) | OP_LOGICAL_OR, bty, bad, is_nan, is_inf]);
            body.extend_from_slice(&[
                (6 << 16) | OP_SELECT,
                shape.ty_id,
                clean,
                bad,
                zero_id,
                val_id,
            ]);
            body.push(w[off]);
            body.push(ptr_id);
            body.push(clean);
            if len > 3 {
                body.extend_from_slice(&w[off + 3..off + len]);
            }
            rewrote = true;
        } else {
            body.extend_from_slice(&w[off..off + len]);
        }
    }

    if !rewrote {
        return Ok(None);
    }

    let mut out =
        Vec::with_capacity(s.first_fn + added_types.len() + added_consts.len() + body.len());
    out.extend_from_slice(&w[..s.first_fn]);
    out.extend_from_slice(&added_types);
    out.extend_from_slice(&added_consts);
    out.extend_from_slice(&body);
    out[3] = next_id;
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Builder {
        words: Vec<u32>,
        next: u32,
    }

    impl Builder {
        fn new() -> Self {
            Self {
                words: vec![SPV_MAGIC, SPV_VERSION_1_3, 0, 1, 0],
                next: 1,
            }
        }

        fn id(&mut self) -> u32 {
            let id = self.next;
            self.next += 1;
            id
        }

        fn emit(&mut self, op: u32, operands: &[u32]) {
            let len = (operands.len() + 1) as u32;
            self.words.push((len << 16) | op);
            self.words.extend_from_slice(operands);
        }

        fn finish(mut self) -> Vec<u32> {
            self.words[3] = self.next;
            self.words
        }
    }

    fn count_op(w: &[u32], target: u32) -> usize {
        let mut count = 0;
        let mut i = 5;
        while i < w.len() {
            let op = w[i] & 0xffff;
            let len = (w[i] >> 16) as usize;
            assert!(len > 0 && len <= w.len() - i);
            if op == target {
                count += 1;
            }
            i += len;
        }
        count
    }

    fn verify_bounds(w: &[u32]) {
        assert_eq!(w[0], SPV_MAGIC);
        let bound = w[3];
        let mut i = 5;
        while i < w.len() {
            let op = w[i] & 0xffff;
            let len = (w[i] >> 16) as usize;
            assert!(len > 0 && len <= w.len() - i);
            match op {
                OP_IS_NAN | OP_IS_INF => {
                    assert_eq!(len, 4);
                    assert!(w[i + 1] < bound && w[i + 2] < bound && w[i + 3] < bound);
                }
                OP_LOGICAL_OR => {
                    assert_eq!(len, 5);
                    assert!(
                        w[i + 1] < bound
                            && w[i + 2] < bound
                            && w[i + 3] < bound
                            && w[i + 4] < bound
                    );
                }
                OP_SELECT => {
                    assert_eq!(len, 6);
                    for k in 1..6 {
                        assert!(w[i + k] < bound);
                    }
                }
                OP_TYPE_BOOL => {
                    assert_eq!(len, 2);
                    assert!(w[i + 1] < bound);
                }
                OP_TYPE_VECTOR => {
                    assert_eq!(len, 4);
                    assert!(w[i + 1] < bound && w[i + 2] < bound);
                }
                OP_CONSTANT => {
                    assert!(len >= 4);
                    assert!(w[i + 1] < bound && w[i + 2] < bound);
                }
                OP_CONSTANT_COMPOSITE => {
                    assert!(len >= 4);
                    assert!(w[i + 1] < bound && w[i + 2] < bound);
                    for &c in &w[i + 3..i + len] {
                        assert!(c < bound);
                    }
                }
                OP_STORE => {
                    assert!(len >= 3);
                    assert!(w[i + 1] < bound && w[i + 2] < bound);
                }
                _ => {}
            }
            i += len;
        }
    }

    #[test]
    fn sanitizes_scalar_and_vec4_color_outputs_with_dedup() {
        let mut b = Builder::new();
        let entry = b.id();
        let v_scalar = b.id();
        let v_vec4 = b.id();
        let void_ty = b.id();
        let fn_ty = b.id();
        let f32_ty = b.id();
        let vec4_ty = b.id();
        let i32_ty = b.id();
        let p_out_f32 = b.id();
        let p_out_vec4 = b.id();
        let c_idx0 = b.id();
        let c_val = b.id();
        let c_vec = b.id();
        let lbl = b.id();
        let elem_ptr = b.id();

        b.emit(
            OP_ENTRY_POINT,
            &[MODEL_FRAGMENT, entry, 0x6e69_616d, 0, v_scalar, v_vec4],
        );
        b.emit(OP_DECORATE, &[v_scalar, DEC_LOCATION, 0]);
        b.emit(OP_DECORATE, &[v_vec4, DEC_LOCATION, 1]);
        b.emit(OP_TYPE_VOID, &[void_ty]);
        b.emit(OP_TYPE_FUNCTION, &[fn_ty, void_ty]);
        b.emit(OP_TYPE_FLOAT, &[f32_ty, 32]);
        b.emit(OP_TYPE_VECTOR, &[vec4_ty, f32_ty, 4]);
        b.emit(OP_TYPE_INT, &[i32_ty, 32, 1]);
        b.emit(OP_TYPE_POINTER, &[p_out_f32, SC_OUTPUT, f32_ty]);
        b.emit(OP_TYPE_POINTER, &[p_out_vec4, SC_OUTPUT, vec4_ty]);
        b.emit(OP_CONSTANT, &[i32_ty, c_idx0, 0]);
        b.emit(OP_CONSTANT, &[f32_ty, c_val, 0x3f80_0000]);
        b.emit(
            OP_CONSTANT_COMPOSITE,
            &[vec4_ty, c_vec, c_val, c_val, c_val, c_val],
        );
        b.emit(OP_VARIABLE, &[p_out_f32, v_scalar, SC_OUTPUT]);
        b.emit(OP_VARIABLE, &[p_out_vec4, v_vec4, SC_OUTPUT]);
        b.emit(OP_FUNCTION, &[void_ty, entry, 0, fn_ty]);
        b.emit(OP_LABEL, &[lbl]);
        b.emit(OP_STORE, &[v_scalar, c_val]);
        b.emit(OP_STORE, &[v_vec4, c_vec]);
        b.emit(OP_ACCESS_CHAIN, &[p_out_f32, elem_ptr, v_vec4, c_idx0]);
        b.emit(OP_STORE, &[elem_ptr, c_val]);
        b.emit(OP_RETURN, &[]);
        b.emit(OP_FUNCTION_END, &[]);

        let out = fout_finite(&b.finish()).unwrap().expect("expected rewrite");
        verify_bounds(&out);
        assert_eq!(count_op(&out, OP_IS_NAN), 3);
        assert_eq!(count_op(&out, OP_IS_INF), 3);
        assert_eq!(count_op(&out, OP_LOGICAL_OR), 3);
        assert_eq!(count_op(&out, OP_SELECT), 3);
        // Deduplicated declarations: one bool type, one bvec4 type, one f32 0.0, one vec4(0.0).
        assert_eq!(count_op(&out, OP_TYPE_BOOL), 1);
        assert_eq!(count_op(&out, OP_TYPE_VECTOR), 2);
        assert_eq!(count_op(&out, OP_CONSTANT), 3); // c_idx0, c_val, 0.0
        assert_eq!(count_op(&out, OP_CONSTANT_COMPOSITE), 2); // c_vec, vec4(0.0)
    }

    #[test]
    fn leaves_non_fs_stages_builtins_and_integer_outputs_untouched() {
        // Vertex shader with float Location output.
        let mut vs = Builder::new();
        let entry = vs.id();
        let v_out = vs.id();
        let void_ty = vs.id();
        let fn_ty = vs.id();
        let f32_ty = vs.id();
        let p_out = vs.id();
        let c_val = vs.id();
        let lbl = vs.id();
        vs.emit(
            OP_ENTRY_POINT,
            &[MODEL_VERTEX, entry, 0x6e69_616d, 0, v_out],
        );
        vs.emit(OP_DECORATE, &[v_out, DEC_LOCATION, 0]);
        vs.emit(OP_TYPE_VOID, &[void_ty]);
        vs.emit(OP_TYPE_FUNCTION, &[fn_ty, void_ty]);
        vs.emit(OP_TYPE_FLOAT, &[f32_ty, 32]);
        vs.emit(OP_TYPE_POINTER, &[p_out, SC_OUTPUT, f32_ty]);
        vs.emit(OP_CONSTANT, &[f32_ty, c_val, 0x3f80_0000]);
        vs.emit(OP_VARIABLE, &[p_out, v_out, SC_OUTPUT]);
        vs.emit(OP_FUNCTION, &[void_ty, entry, 0, fn_ty]);
        vs.emit(OP_LABEL, &[lbl]);
        vs.emit(OP_STORE, &[v_out, c_val]);
        vs.emit(OP_RETURN, &[]);
        vs.emit(OP_FUNCTION_END, &[]);
        assert_eq!(fout_finite(&vs.finish()).unwrap(), None);

        // Fragment shader with only BuiltIn FragDepth and integer Location output.
        let mut fs = Builder::new();
        let entry = fs.id();
        let v_depth = fs.id();
        let v_int = fs.id();
        let void_ty = fs.id();
        let fn_ty = fs.id();
        let f32_ty = fs.id();
        let u32_ty = fs.id();
        let p_out_f32 = fs.id();
        let p_out_u32 = fs.id();
        let c_f = fs.id();
        let c_u = fs.id();
        let lbl = fs.id();
        fs.emit(
            OP_ENTRY_POINT,
            &[MODEL_FRAGMENT, entry, 0x6e69_616d, 0, v_depth, v_int],
        );
        fs.emit(OP_DECORATE, &[v_depth, DEC_BUILTIN, BI_FRAG_DEPTH]);
        fs.emit(OP_DECORATE, &[v_int, DEC_LOCATION, 0]);
        fs.emit(OP_TYPE_VOID, &[void_ty]);
        fs.emit(OP_TYPE_FUNCTION, &[fn_ty, void_ty]);
        fs.emit(OP_TYPE_FLOAT, &[f32_ty, 32]);
        fs.emit(OP_TYPE_INT, &[u32_ty, 32, 0]);
        fs.emit(OP_TYPE_POINTER, &[p_out_f32, SC_OUTPUT, f32_ty]);
        fs.emit(OP_TYPE_POINTER, &[p_out_u32, SC_OUTPUT, u32_ty]);
        fs.emit(OP_CONSTANT, &[f32_ty, c_f, 0x3f80_0000]);
        fs.emit(OP_CONSTANT, &[u32_ty, c_u, 1]);
        fs.emit(OP_VARIABLE, &[p_out_f32, v_depth, SC_OUTPUT]);
        fs.emit(OP_VARIABLE, &[p_out_u32, v_int, SC_OUTPUT]);
        fs.emit(OP_FUNCTION, &[void_ty, entry, 0, fn_ty]);
        fs.emit(OP_LABEL, &[lbl]);
        fs.emit(OP_STORE, &[v_depth, c_f]);
        fs.emit(OP_STORE, &[v_int, c_u]);
        fs.emit(OP_RETURN, &[]);
        fs.emit(OP_FUNCTION_END, &[]);
        assert_eq!(fout_finite(&fs.finish()).unwrap(), None);
    }

    #[test]
    fn empty_or_no_output_fs_returns_none() {
        let mut fs = Builder::new();
        let entry = fs.id();
        let void_ty = fs.id();
        let fn_ty = fs.id();
        let lbl = fs.id();
        fs.emit(OP_ENTRY_POINT, &[MODEL_FRAGMENT, entry, 0x6e69_616d, 0]);
        fs.emit(OP_TYPE_VOID, &[void_ty]);
        fs.emit(OP_TYPE_FUNCTION, &[fn_ty, void_ty]);
        fs.emit(OP_FUNCTION, &[void_ty, entry, 0, fn_ty]);
        fs.emit(OP_LABEL, &[lbl]);
        fs.emit(OP_RETURN, &[]);
        fs.emit(OP_FUNCTION_END, &[]);
        assert_eq!(fout_finite(&fs.finish()).unwrap(), None);
    }
}
