// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Warp shuffles inside a quad through fine derivatives, for a fragment stage without subgroup operations.
//!
//! The Adreno 650 reports subgroup operations in the compute stage only, on Qualcomm's driver and Turnip alike. The
//! translator reads a neighbour pixel's value with a shuffle wherever the Maxwell code did: the game's own derivatives
//! (SHFL under the mask 0x1c03) and FSWZADD's quad-corner weights (`SubgroupLocalInvocationId & 3`).
//! [`crate::subgroup_single()`] gives every pixel its own value and lane 0, so those derivatives are 0 and every pixel takes
//! the top-left corner's weights: BALL x PIT's distance-field effects drew dark squares on the Retroid Pocket Flip 2.
//!
//! [`quad_deriv()`] runs before it and rewrites, inside the quad:
//! - a load of `SubgroupLocalInvocationId` to the pixel's quad corner, `(x & 1) | (y & 1) << 1` of `FragCoord` (Maxwell's
//!   lanes 0-3 are top-left, top-right, bottom-left, bottom-right, as Vulkan's quad);
//! - `OpGroupNonUniformShuffle` / `ShuffleXor` of a 32-bit scalar to the value at the source's quad corner: its two
//!   16-bit halves as floats, moved across the row by `OpDPdxFine` and then down the column by `OpDPdyFine`, and put
//!   back together (sums and differences of integers below 2^17: exact).
//!
//! A source outside the quad reads its corner in this quad. Fine derivatives are undefined where the quad diverges.
//! The other subgroup operations are left to [`crate::subgroup_single()`].

use core::ffi::{c_char, c_int};

use crate::replay::{c_words, put_text, to_c};

const OP_ENTRY_POINT: u32 = 15;
const OP_CAPABILITY: u32 = 17;
const OP_TYPE_BOOL: u32 = 20;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_FLOAT: u32 = 22;
const OP_TYPE_VECTOR: u32 = 23;
const OP_TYPE_POINTER: u32 = 32;
const OP_CONSTANT: u32 = 43;
const OP_FUNCTION: u32 = 54;
const OP_FUNCTION_PARAMETER: u32 = 55;
const OP_FUNCTION_CALL: u32 = 57;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_DECORATE: u32 = 71;
const OP_COMPOSITE_EXTRACT: u32 = 81;
const OP_COPY_OBJECT: u32 = 83;
const OP_CONVERT_F_TO_U: u32 = 109;
const OP_CONVERT_U_TO_F: u32 = 112;
const OP_BITCAST: u32 = 124;
const OP_F_ADD: u32 = 129;
const OP_F_MUL: u32 = 133;
const OP_SELECT: u32 = 169;
const OP_I_EQUAL: u32 = 170;
const OP_I_NOT_EQUAL: u32 = 171;
const OP_SHIFT_RIGHT_LOGICAL: u32 = 194;
const OP_SHIFT_LEFT_LOGICAL: u32 = 196;
const OP_BITWISE_OR: u32 = 197;
const OP_BITWISE_XOR: u32 = 198;
const OP_BITWISE_AND: u32 = 199;
const OP_NOT: u32 = 200;
const OP_DPDX_FINE: u32 = 210;
const OP_DPDY_FINE: u32 = 211;
const OP_GNU_SHUFFLE: u32 = 345;
const OP_GNU_SHUFFLE_XOR: u32 = 346;

const CAP_DERIVATIVE_CONTROL: u32 = 51;
const DEC_BUILTIN: u32 = 11;
const BI_FRAG_COORD: u32 = 15;
const BI_SUBGROUP_LOCAL_INVOCATION_ID: u32 = 41;
const SC_INPUT: u32 = 1;

/// A 32-bit scalar type (`None`: any other type).
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Scalar {
    #[default]
    None,
    U32,
    I32,
    F32,
}

/// The module being written: its words and the next free id.
struct Out {
    words: Vec<u32>,
    next: u32,
}

impl Out {
    fn id(&mut self) -> u32 {
        // The bound is at most 0x3fffff and an instruction takes under 60 new ids, so this cannot overflow.
        self.next += 1;
        self.next - 1
    }

    fn ins(&mut self, op: u32, operands: &[u32]) {
        self.words.push(((operands.len() as u32 + 1) << 16) | op);
        self.words.extend_from_slice(operands);
    }

    /// `op` with the result type `ty` and a new result id.
    fn val(&mut self, op: u32, ty: u32, operands: &[u32]) -> u32 {
        let r = self.id();
        self.ins(op, &[&[ty, r], operands].concat());
        r
    }
}

/// The types, variables and constants the rewritten code uses.
struct Ids {
    u32_: u32,
    f32_: u32,
    bool_: u32,
    v4f: u32,
    frag_coord: u32,
    c0: u32,
    c1: u32,
    c16: u32,
    cffff: u32,
    one: u32,
    minus_one: u32,
}

/// The pixel's quad corner into `res`: `FragCoord` is the window position plus 0.5 or the sample position, so it is
/// not negative and truncates to the pixel.
fn corner(o: &mut Out, k: &Ids, res: u32) {
    let (u, f) = (k.u32_, k.f32_);
    let v = o.val(OP_LOAD, k.v4f, &[k.frag_coord]);
    let fx = o.val(OP_COMPOSITE_EXTRACT, f, &[v, 0]);
    let fy = o.val(OP_COMPOSITE_EXTRACT, f, &[v, 1]);
    let ux = o.val(OP_CONVERT_F_TO_U, u, &[fx]);
    let uy = o.val(OP_CONVERT_F_TO_U, u, &[fy]);
    let ax = o.val(OP_BITWISE_AND, u, &[ux, k.c1]);
    let ay = o.val(OP_BITWISE_AND, u, &[uy, k.c1]);
    let sy = o.val(OP_SHIFT_LEFT_LOGICAL, u, &[ay, k.c1]);
    o.ins(OP_BITWISE_OR, &[u, res, ax, sy]);
}

/// The uint `bits` of the pixel whose corner differs from ours (`me`) by the XOR of `diff`: its low half and its high
/// half in place, to be ORed.
fn moved(o: &mut Out, k: &Ids, me: u32, diff: [u32; 2], bits: u32) -> [u32; 2] {
    let (u, f, b) = (k.u32_, k.f32_, k.bool_);
    // Whether the corner differs in x and in y, and the sign of each move: +1 from the left column / top row, else -1.
    let d = o.val(OP_BITWISE_XOR, u, &diff);
    let dx = o.val(OP_BITWISE_AND, u, &[d, k.c1]);
    let dys = o.val(OP_SHIFT_RIGHT_LOGICAL, u, &[d, k.c1]);
    let dy = o.val(OP_BITWISE_AND, u, &[dys, k.c1]);
    let in_x = o.val(OP_I_NOT_EQUAL, b, &[dx, k.c0]);
    let in_y = o.val(OP_I_NOT_EQUAL, b, &[dy, k.c0]);
    let mx = o.val(OP_BITWISE_AND, u, &[me, k.c1]);
    let mys = o.val(OP_SHIFT_RIGHT_LOGICAL, u, &[me, k.c1]);
    let my = o.val(OP_BITWISE_AND, u, &[mys, k.c1]);
    let left = o.val(OP_I_EQUAL, b, &[mx, k.c0]);
    let top = o.val(OP_I_EQUAL, b, &[my, k.c0]);
    let sx = o.val(OP_SELECT, f, &[left, k.one, k.minus_one]);
    let sy = o.val(OP_SELECT, f, &[top, k.one, k.minus_one]);

    let lo = o.val(OP_BITWISE_AND, u, &[bits, k.cffff]);
    let hi = o.val(OP_SHIFT_RIGHT_LOGICAL, u, &[bits, k.c16]);
    let halves = [
        o.val(OP_CONVERT_U_TO_F, f, &[lo]),
        o.val(OP_CONVERT_U_TO_F, f, &[hi]),
    ];
    let [lo, hi] = halves.map(|h| {
        let ddx = o.val(OP_DPDX_FINE, f, &[h]);
        let step = o.val(OP_F_MUL, f, &[ddx, sx]);
        let there = o.val(OP_F_ADD, f, &[h, step]);
        let row = o.val(OP_SELECT, f, &[in_x, there, h]);
        let ddy = o.val(OP_DPDY_FINE, f, &[row]);
        let step = o.val(OP_F_MUL, f, &[ddy, sy]);
        let there = o.val(OP_F_ADD, f, &[row, step]);
        let v = o.val(OP_SELECT, f, &[in_y, there, row]);
        o.val(OP_CONVERT_F_TO_U, u, &[v])
    });
    [lo, o.val(OP_SHIFT_LEFT_LOGICAL, u, &[hi, k.c16])]
}

/// Rewrites `w` as the module's documentation says. `Ok(None)` when it has no shuffle and no lane read,
/// `Ok(Some((words, sites)))` with the count of both rewritten, `Err` with the reason when it cannot be rewritten.
pub fn quad_deriv(w: &[u32]) -> Result<Option<(Vec<u32>, usize)>, String> {
    let nw = w.len();
    if nw < 5 || w[0] != 0x0723_0203 || w[3] == 0 || w[3] > 0x3f_ffff {
        return Err("not SPIR-V".into());
    }
    let bound = w[3] as usize;
    let mut type_of = crate::words::table::<u32>(bound).ok_or("out of memory")?;
    let mut pointee = crate::words::table::<u32>(bound).ok_or("out of memory")?;
    let mut scalar = crate::words::table::<Scalar>(bound).ok_or("out of memory")?;

    let (mut sg_id, mut frag_coord) = (0u32, 0u32);
    let (mut t_u32, mut t_f32, mut t_bool, mut t_v4f, mut p_in_v4f) =
        (0u32, 0u32, 0u32, 0u32, 0u32);
    let (mut first_fn, mut cap_end, mut entry_points) = (0usize, 0usize, 0usize);
    let (mut has_control, mut any) = (false, false);

    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if len == 0 || len > nw - i {
            return Err("malformed module".into());
        }
        let ins = &w[i..i + len];
        if op == OP_FUNCTION && first_fn == 0 {
            first_fn = i;
        }
        // Whether the instruction's id operand `n` exists and is under the bound.
        let has = |n: usize| len > n && (ins[n] as usize) < bound;
        if first_fn == 0 {
            match op {
                OP_CAPABILITY if len == 2 => {
                    cap_end = i + 2;
                    has_control |= ins[1] == CAP_DERIVATIVE_CONTROL;
                }
                OP_ENTRY_POINT => entry_points += 1,
                OP_DECORATE if len >= 4 && ins[2] == DEC_BUILTIN && has(1) => match ins[3] {
                    BI_SUBGROUP_LOCAL_INVOCATION_ID => sg_id = ins[1],
                    BI_FRAG_COORD => frag_coord = ins[1],
                    _ => {}
                },
                OP_TYPE_INT if len == 4 && ins[2] == 32 && has(1) => {
                    let signed = ins[3] != 0;
                    scalar[ins[1] as usize] = if signed { Scalar::I32 } else { Scalar::U32 };
                    if !signed && t_u32 == 0 {
                        t_u32 = ins[1];
                    }
                }
                OP_TYPE_FLOAT if len >= 3 && ins[2] == 32 && has(1) => {
                    scalar[ins[1] as usize] = Scalar::F32;
                    if t_f32 == 0 {
                        t_f32 = ins[1];
                    }
                }
                OP_TYPE_BOOL if len == 2 && t_bool == 0 => t_bool = ins[1],
                OP_TYPE_VECTOR
                    if len == 4 && ins[3] == 4 && ins[2] == t_f32 && t_f32 != 0 && t_v4f == 0 =>
                {
                    t_v4f = ins[1];
                }
                OP_TYPE_POINTER if len == 4 && has(1) => {
                    pointee[ins[1] as usize] = ins[3];
                    if ins[2] == SC_INPUT && ins[3] == t_v4f && t_v4f != 0 && p_in_v4f == 0 {
                        p_in_v4f = ins[1];
                    }
                }
                OP_VARIABLE | OP_CONSTANT if len >= 4 && has(2) => {
                    type_of[ins[2] as usize] = ins[1]
                }
                _ => {}
            }
        } else {
            any |= matches!(op, OP_GNU_SHUFFLE | OP_GNU_SHUFFLE_XOR)
                || (op == OP_LOAD && len >= 4 && sg_id != 0 && ins[3] == sg_id);
            // The instructions a shuffle's index comes from in the translator's modules.
            if has(2)
                && matches!(
                    op,
                    OP_FUNCTION_PARAMETER
                        | OP_FUNCTION_CALL
                        | OP_LOAD
                        | OP_COMPOSITE_EXTRACT
                        | OP_COPY_OBJECT
                        | OP_CONVERT_F_TO_U..=OP_NOT
                )
            {
                type_of[ins[2] as usize] = ins[1];
            }
        }
        i += len;
    }
    if !any {
        return Ok(None);
    }
    if entry_points == 0 || cap_end == 0 {
        return Err("no entry point or capability".into());
    }
    if entry_points != 1 {
        return Err(format!("{entry_points} entry points"));
    }
    if frag_coord != 0 {
        let p = type_of[frag_coord as usize] as usize;
        if t_v4f == 0 || p == 0 || p >= bound || pointee[p] != t_v4f {
            return Err("a FragCoord that is not a vec4 of 32-bit floats".into());
        }
    }
    if t_u32 == 0 || t_f32 == 0 {
        return Err("no 32-bit uint or float type".into());
    }

    let mut o = Out {
        words: Vec::new(),
        next: w[3],
    };
    o.words
        .try_reserve(nw.saturating_add(256))
        .map_err(|_| "out of memory")?;
    // The types and the FragCoord input the module lacks (0: it has them), then the constants.
    let mut missing = |have: &mut u32| {
        if *have != 0 {
            return 0;
        }
        *have = o.id();
        *have
    };
    let new_bool = missing(&mut t_bool);
    let new_v4f = missing(&mut t_v4f);
    let new_ptr = missing(&mut p_in_v4f);
    let new_coord = missing(&mut frag_coord);
    let (c0, c1, c16, cffff) = (o.id(), o.id(), o.id(), o.id());
    let k = Ids {
        u32_: t_u32,
        f32_: t_f32,
        bool_: t_bool,
        v4f: t_v4f,
        frag_coord,
        c0,
        c1,
        c16,
        cffff,
        one: o.id(),
        minus_one: o.id(),
    };
    let scalar_of = |ty: u32| scalar.get(ty as usize).copied().unwrap_or_default();

    o.words.extend_from_slice(&w[..5]);
    let mut decorated = new_coord == 0;
    let mut sites = 0usize;
    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        let ins = &w[i..i + len];
        if i < first_fn {
            if op == OP_DECORATE && !decorated {
                o.ins(OP_DECORATE, &[new_coord, DEC_BUILTIN, BI_FRAG_COORD]);
                decorated = true;
            }
            o.words.extend_from_slice(ins);
            if op == OP_ENTRY_POINT && new_coord != 0 {
                let at = o.words.len() - len;
                o.words[at] += 1 << 16;
                o.words.push(new_coord);
            }
            i += len;
            if i == cap_end && !has_control {
                o.ins(OP_CAPABILITY, &[CAP_DERIVATIVE_CONTROL]);
            }
            continue;
        }
        if i == first_fn {
            if !decorated {
                return Err("no place for FragCoord's decoration".into());
            }
            if new_bool != 0 {
                o.ins(OP_TYPE_BOOL, &[new_bool]);
            }
            if new_v4f != 0 {
                o.ins(OP_TYPE_VECTOR, &[new_v4f, t_f32, 4]);
            }
            if new_ptr != 0 {
                o.ins(OP_TYPE_POINTER, &[new_ptr, SC_INPUT, t_v4f]);
            }
            if new_coord != 0 {
                o.ins(OP_VARIABLE, &[p_in_v4f, new_coord, SC_INPUT]);
            }
            for (ty, id, v) in [
                (t_u32, k.c0, 0),
                (t_u32, k.c1, 1),
                (t_u32, k.c16, 16),
                (t_u32, k.cffff, 0xffff),
                (t_f32, k.one, 1f32.to_bits()),
                (t_f32, k.minus_one, (-1f32).to_bits()),
            ] {
                o.ins(OP_CONSTANT, &[ty, id, v]);
            }
        }
        if op == OP_LOAD && len >= 4 && sg_id != 0 && ins[3] == sg_id {
            match scalar_of(ins[1]) {
                Scalar::U32 => corner(&mut o, &k, ins[2]),
                Scalar::I32 => {
                    let c = o.id();
                    corner(&mut o, &k, c);
                    o.ins(OP_BITCAST, &[ins[1], ins[2], c]);
                }
                _ => {
                    return Err(
                        "a SubgroupLocalInvocationId load that is not a 32-bit integer".into(),
                    );
                }
            }
            sites += 1;
        } else if matches!(op, OP_GNU_SHUFFLE | OP_GNU_SHUFFLE_XOR) {
            if len != 6 {
                return Err(format!("a shuffle of {len} words"));
            }
            let (ty, res, value, index) = (ins[1], ins[2], ins[4], ins[5]);
            let kind = scalar_of(ty);
            if kind == Scalar::None {
                return Err("a shuffle of a type that is not a 32-bit scalar".into());
            }
            let me = o.id();
            corner(&mut o, &k, me);
            let index = match scalar_of(type_of.get(index as usize).copied().unwrap_or(0)) {
                Scalar::U32 => index,
                Scalar::I32 => o.val(OP_BITCAST, t_u32, &[index]),
                _ => return Err("a shuffle index of an unknown type".into()),
            };
            // A bit-cast to the same type is invalid, so a uint is taken as it is.
            let uint = kind == Scalar::U32;
            let bits = if uint {
                value
            } else {
                o.val(OP_BITCAST, t_u32, &[value])
            };
            // A Shuffle's source corner is `index`, so it differs from ours by ours ^ index. A ShuffleXor's is ours ^ mask,
            // so it differs by the mask itself.
            let ours = if op == OP_GNU_SHUFFLE { me } else { k.c0 };
            let halves = moved(&mut o, &k, me, [ours, index], bits);
            if uint {
                o.ins(OP_BITWISE_OR, &[ty, res, halves[0], halves[1]]);
            } else {
                let there = o.val(OP_BITWISE_OR, t_u32, &halves);
                o.ins(OP_BITCAST, &[ty, res, there]);
            }
            sites += 1;
        } else {
            o.words.extend_from_slice(ins);
        }
        i += len;
    }
    o.words[3] = o.next;
    Ok(Some((o.words, sites)))
}

/// What a pixel module becomes on a device whose fragment stage has no subgroup operations: [`quad_deriv()`], when
/// `quad`, then [`crate::subgroup_single()`].
pub struct OneLane {
    /// The rewritten module; `None` when neither changed it.
    pub words: Option<Vec<u32>>,
    /// The shuffles and lane reads [`quad_deriv()`] rewrote.
    pub sites: usize,
    /// Why a rewrite was refused (empty: none was). The other one's result is still in `words`.
    pub refused: String,
}

/// Runs both rewrites of [`OneLane`].
pub fn one_lane(w: &[u32], quad: bool) -> OneLane {
    let (mut words, mut sites, mut refused) = (None, 0, String::new());
    if quad {
        match quad_deriv(w) {
            Ok(Some((o, n))) => (words, sites) = (Some(o), n),
            Ok(None) => {}
            Err(why) => refused = format!("quad shuffles through derivatives: {why}"),
        }
    }
    match crate::subgroup_single(words.as_deref().unwrap_or(w)) {
        Ok((o, _)) if !o.is_empty() => words = Some(o),
        Ok(_) => {}
        Err(why) => refused = why,
    }
    OneLane {
        words,
        sites,
        refused,
    }
}

/// C ABI of [`one_lane()`]. Returns a `malloc`'d module (release with `free`), or null when nothing changed. `err` says
/// why a rewrite was refused and may be filled with a module returned: the other rewrite's.
///
/// # Safety
/// `w` must be null or point to `nw` readable words. Non-null outputs must be writable for their stated sizes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_one_lane_alloc(
    w: *const u32,
    nw: usize,
    quad: bool,
    out_nw: *mut usize,
    sites: *mut c_int,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: per contract.
    unsafe {
        let words = c_words(w, nw);
        let r = std::panic::catch_unwind(|| one_lane(words, quad)).unwrap_or_else(|_| OneLane {
            words: None,
            sites: 0,
            refused: "rt-pso panicked".into(),
        });
        let p = r
            .words
            .as_ref()
            .map_or(core::ptr::null_mut(), |o| to_c(o, out_nw));
        let lost = r.words.is_some() && p.is_null();
        if !sites.is_null() {
            *sites = if lost {
                0
            } else {
                c_int::try_from(r.sites).unwrap_or(c_int::MAX)
            };
        }
        put_text(err, errn, if lost { "out of memory" } else { &r.refused });
        p
    }
}
