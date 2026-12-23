// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The components a pixel shader's colour outputs can write, by location (formerly `vka_spv_fout_comps` in
//! `engine/gfx/vk_android/vka_spvpatch.c`), for the colour write mask. A whole-variable store writes all of the
//! variable's components, a chain with a constant index its component, any other use of the variable (a chain with
//! a variable index, a copy, a call) all of them; a component the variable does not have is never written. A module
//! with a Component decoration is not read (outputs split by Component): the caller then masks nothing more.

const OP_NAME: u32 = 5;
const OP_ENTRY_POINT: u32 = 15;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_FLOAT: u32 = 22;
const OP_TYPE_VECTOR: u32 = 23;
const OP_TYPE_POINTER: u32 = 32;
const OP_CONSTANT: u32 = 43;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
const OP_DECORATE: u32 = 71;
const DEC_LOCATION: u32 = 30;
const DEC_COMPONENT: u32 = 31;
const SC_OUTPUT: u32 = 3;

use crate::words::table;

/// Bit c of `comp[loc]` (loc < 8): component c of the output at that location can be written. `None` when the
/// module is not read: not SPIR-V, a malformed instruction, a Component decoration, or tables that cannot be had.
pub fn fout_comps(w: &[u32]) -> Option<[u8; 8]> {
    let nw = w.len();
    if nw < 5 || w[0] != 0x0723_0203 {
        return None;
    }
    let bound = w[3] as usize;
    let mut loc: Vec<u32> = table(bound)?;
    let mut ty: Vec<u32> = table(bound)?;
    let mut ptee: Vec<u32> = table(bound)?;
    let mut cval: Vec<u32> = table(bound)?;
    let mut isc: Vec<bool> = table(bound)?;
    let mut var: Vec<bool> = table(bound)?;
    loc.fill(u32::MAX);
    let mut comp = [0u8; 8];
    let mut ncomp_of = [0u32; 8];
    let ok = |id: u32| (id as usize) < bound;
    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if len == 0 || i + len > nw {
            return None;
        }
        if op == OP_DECORATE && len >= 4 && ok(w[i + 1]) {
            if w[i + 2] == DEC_LOCATION {
                loc[w[i + 1] as usize] = w[i + 3];
            } else if w[i + 2] == DEC_COMPONENT {
                return None;
            }
        } else if ((op == OP_TYPE_FLOAT && len >= 3) || (op == OP_TYPE_INT && len >= 4))
            && w[i + 2] == 32
            && ok(w[i + 1])
        {
            ty[w[i + 1] as usize] = 1; // an integer output's components count the same
        } else if op == OP_TYPE_VECTOR
            && len >= 4
            && ok(w[i + 2])
            && ty[w[i + 2] as usize] != 0
            && ok(w[i + 1])
        {
            ty[w[i + 1] as usize] = w[i + 3];
        } else if op == OP_TYPE_POINTER && len >= 4 && w[i + 2] == SC_OUTPUT && ok(w[i + 1]) {
            ptee[w[i + 1] as usize] = w[i + 3];
        } else if op == OP_CONSTANT && len >= 4 && ok(w[i + 2]) {
            isc[w[i + 2] as usize] = true;
            cval[w[i + 2] as usize] = w[i + 3];
        } else if op == OP_VARIABLE
            && len >= 4
            && w[i + 3] == SC_OUTPUT
            && ok(w[i + 1])
            && ok(w[i + 2])
        {
            let id = w[i + 2] as usize;
            let (l, pt) = (loc[id], ptee[w[i + 1] as usize]);
            let n = if ok(pt) { ty[pt as usize] } else { 0 };
            if l < 8 && (1..=4).contains(&n) {
                var[id] = true;
                ncomp_of[l as usize] = n;
                if len > 4 {
                    comp[l as usize] = ((1u32 << n) - 1) as u8; // an initializer writes them all
                }
            }
        }
        i += len;
    }
    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        // not the literals of debug, mode and constant instructions
        if !matches!(
            op,
            OP_VARIABLE | OP_DECORATE | OP_NAME | OP_ENTRY_POINT | OP_LOAD | OP_CONSTANT
        ) && op > 17
        {
            let chain = (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN) && len >= 5;
            for k in 1..len {
                let id = w[i + k];
                // a Location decorated after the variable may be 8 or more: not counted
                if !ok(id) || !var[id as usize] || loc[id as usize] >= 8 {
                    continue;
                }
                let l = loc[id as usize] as usize;
                let all = ((1u32 << ncomp_of[l]) - 1) as u8;
                comp[l] |= if chain && k == 3 {
                    let x = w[i + 4];
                    if ok(x) && isc[x as usize] && cval[x as usize] < ncomp_of[l] {
                        1u8 << cval[x as usize]
                    } else {
                        all
                    }
                } else {
                    all
                };
            }
        }
        i += len;
    }
    Some(comp)
}
