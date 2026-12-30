// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A dual-source fragment module made from a base module when the library has no dual-source one
//! (formerly `vka_spv_dual_src` in `engine/gfx/vk_android/vka_spvpatch.c`): the outputs at Location 1
//! move together to Location 0, Index 1, preserving any Component offsets and replacing explicit Index 0.

use crate::spv::*;

/// The rewritten module (4 words longer per new Index), or why it was refused.
pub fn dual_src(w: &[u32]) -> Result<Vec<u32>, String> {
    let nw = w.len();
    if nw < 5 || w[0] != 0x0723_0203 {
        return Err("not SPIR-V".into());
    }
    let bound = w[3] as usize;
    if bound == 0 {
        return Err("empty id bound".into());
    }
    let mut loc = crate::words::table(bound).ok_or("out of memory")?;
    loc.fill(u32::MAX);
    let mut has_idx = crate::words::table(bound).ok_or("out of memory")?;
    let mut idx_one = crate::words::table(bound).ok_or("out of memory")?;
    let mut component = crate::words::table::<u8>(bound).ok_or("out of memory")?;
    let mut first_fn = nw;
    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if len == 0 || i + len > nw {
            return Err(format!("bad instruction at word {i}"));
        }
        if op == OP_DECORATE && len == 4 && (w[i + 1] as usize) < bound {
            let id = w[i + 1] as usize;
            if w[i + 2] == DEC_LOCATION {
                loc[id] = w[i + 3];
            } else if w[i + 2] == DEC_COMPONENT {
                if w[i + 3] > 3 {
                    return Err("bad output component".into());
                }
                component[id] = w[i + 3] as u8;
            } else if w[i + 2] == DEC_INDEX {
                has_idx[id] = true;
                idx_one[id] = w[i + 3] != 0;
            }
        } else if op == OP_FUNCTION && first_fn == nw {
            first_fn = i;
        }
        i += len;
    }
    // A valid split location has at most one variable starting at each
    // component. Keep each secondary's decoration state independent.
    let mut secondary = [None; 4];
    let (mut out0, mut n_out1, mut any_idx1) = (0usize, 0, false);
    let mut i = 5;
    while i < first_fn {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if op == OP_VARIABLE && len >= 4 && w[i + 3] == SC_OUTPUT && (w[i + 2] as usize) < bound {
            let id = w[i + 2] as usize;
            any_idx1 |= has_idx[id] && idx_one[id];
            // An explicit Index 0 names the primary source too. Only the
            // secondary output needs its Index decoration changed or added.
            if loc[id] == 0 && !idx_one[id] {
                out0 = id;
            } else if loc[id] == 1 {
                secondary[component[id] as usize] = Some(id);
                n_out1 += 1;
            }
        }
        i += len;
    }
    if any_idx1 {
        return Err("already has Index 1 output".into());
    }
    if out0 == 0 {
        return Err("no Location 0 output".into());
    }
    if n_out1 == 0 || secondary.iter().flatten().count() != n_out1 {
        return Err(format!(
            "requires unique Location 1 output (found {n_out1})"
        ));
    }
    let additions = secondary
        .iter()
        .flatten()
        .filter(|&&id| !has_idx[id])
        .count();
    let mut o = Vec::new();
    o.try_reserve_exact(nw + 4 * additions)
        .map_err(|_| "out of memory")?;
    o.extend_from_slice(&w[..5]);
    let mut rewritten = [false; 4];
    let mut indexed = [false; 4];
    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        let x = &w[i..i + len];
        let slot = if i < first_fn && op == OP_DECORATE && len == 4 {
            secondary.iter().position(|&id| id == Some(x[1] as usize))
        } else {
            None
        };
        if let Some(c) = slot {
            match x[2] {
                DEC_LOCATION if !rewritten[c] && x[3] == 1 => {
                    o.extend_from_slice(&[x[0], x[1], DEC_LOCATION, 0]);
                    rewritten[c] = true;
                    if !has_idx[x[1] as usize] {
                        o.extend_from_slice(&[x[0], x[1], DEC_INDEX, 1]);
                        indexed[c] = true;
                    }
                }
                DEC_INDEX if !indexed[c] && x[3] == 0 => {
                    o.extend_from_slice(&[x[0], x[1], DEC_INDEX, 1]);
                    indexed[c] = true;
                }
                DEC_LOCATION | DEC_INDEX => return Err("conflicting output decorations".into()),
                _ => o.extend_from_slice(x),
            }
        } else {
            o.extend_from_slice(x);
        }
        i += len;
    }
    if (0..4).any(|c| secondary[c].is_some() && !(rewritten[c] && indexed[c])) {
        return Err("Location 1 decoration not rewritten".into());
    }
    Ok(o)
}
