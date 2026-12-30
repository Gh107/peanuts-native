// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The components a pixel shader's colour outputs can write, by location (formerly `vka_spv_fout_comps` in
//! `engine/gfx/vk_android/vka_spvpatch.c`), for the colour write mask. A whole-variable store writes all of the
//! variable's components, a chain with a constant index its component, any other use of the variable (a chain with
//! a variable index, a copy, a call) all of them; a component the variable does not have is never written. A Component
//! decoration shifts the variable's mask within its location. Aggregate outputs require the caller's full mask.

use crate::spv::*;
use crate::words::table;

/// Bit c of `comp[loc]` (loc < 8): component c of the output at that location can be written. `None` when the
/// module is not read: not SPIR-V, a malformed instruction, an unsupported layout, or tables that cannot be had.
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
    // Dual-source outputs share a Location but can have different widths.
    // Track the width of the variable a store actually addresses.
    let mut layout: Vec<(u8, u8)> = table(bound)?; // width, first component
    loc.fill(u32::MAX);
    let mut comp = [0u8; 8];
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
                if w[i + 3] > 3 {
                    return None;
                }
                layout[w[i + 1] as usize].1 = w[i + 3] as u8;
            }
        } else if matches!(op, OP_GROUP_DECORATE | OP_GROUP_MEMBER_DECORATE) && len >= 3 {
            // The table only describes direct decorations. Never interpret
            // grouped component offsets as unshifted stores.
            let group = w[i + 1] as usize;
            if group >= bound || loc[group] != u32::MAX || layout[group].1 != 0 {
                return None;
            }
        } else if op == OP_MEMBER_DECORATE
            && len >= 5
            && ok(w[i + 1])
            && matches!(w[i + 3], DEC_LOCATION | DEC_COMPONENT)
        {
            // An interface block can supply the locations on the members alone.
            // Only an Output block needs the conservative write mask.
            ty[w[i + 1] as usize] = u32::MAX;
        } else if ((op == OP_TYPE_FLOAT && len >= 3) || (op == OP_TYPE_INT && len >= 4))
            && matches!(w[i + 2], 16 | 32)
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
            if n == u32::MAX {
                return None;
            }
            if l < 8 {
                // Arrays and structures can cover multiple locations. A zero
                // mask would suppress all of their stores.
                let first = layout[id].1;
                if !(1..=4).contains(&n) || n + u32::from(first) > 4 {
                    return None;
                }
                layout[id].0 = n as u8;
                if len > 4 {
                    comp[l as usize] |= (((1u32 << n) - 1) as u8) << first; // an initializer writes them all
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
                if !ok(id) || layout[id as usize].0 == 0 || loc[id as usize] >= 8 {
                    continue;
                }
                let l = loc[id as usize] as usize;
                let (width, first) = layout[id as usize];
                let n = u32::from(width);
                let all = ((1u32 << n) - 1) as u8;
                let written = if chain && k == 3 {
                    let x = w[i + 4];
                    if ok(x) && isc[x as usize] && cval[x as usize] < n {
                        1u8 << cval[x as usize]
                    } else {
                        all
                    }
                } else {
                    all
                };
                comp[l] |= written << first;
            }
        }
        i += len;
    }
    Some(comp)
}
