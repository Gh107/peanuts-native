// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 davdxpx
//! The pixel shaders drawn behind a generated vertex shader: per-primitive inputs, and which locations they read.

use super::build::put;
use super::module::{Module, instructions, is_text};
use crate::spv::*;
use std::collections::HashSet;

/// A pixel shader of per-primitive inputs (PerPrimitiveEXT, made Flat by the library build) for a vertex pipeline: the
/// decoration, MeshShadingEXT and SPV_EXT_mesh_shader dropped, every such input flat. `None` when the module has none.
pub fn flat_inputs(w: &[u32]) -> Result<Option<Vec<u32>>, String> {
    if w.len() < 5 || w[0] != SPV_MAGIC {
        return Err("not SPIR-V".into());
    }
    let (header, body) = w.split_at(5);
    let read: usize = instructions(body).map(|(_, x)| x.len()).sum();
    if read != body.len() {
        return Err(format!("bad instruction at word {}", 5 + read));
    }
    let (mut flat, mut any, mut other) = (HashSet::new(), false, false);
    for (op, x) in instructions(body) {
        match (op, x) {
            (OP_DECORATE, [_, _, DEC_PER_PRIMITIVE, ..]) => any = true,
            (OP_DECORATE, [_, id, DEC_FLAT, ..]) => {
                flat.insert(*id);
            }
            (OP_MEMBER_DECORATE, [_, _, _, DEC_PER_PRIMITIVE, ..]) => other = true,
            (OP_ENTRY_POINT, [_, model, ..]) if *model != MODEL_FRAGMENT => other = true,
            _ => {}
        }
    }
    if !any {
        return Ok(None);
    }
    if other {
        return Err("per-primitive block members, or not a pixel shader".into());
    }
    let mut out = header.to_vec();
    out.reserve(body.len());
    for (op, x) in instructions(body) {
        match (op, x) {
            (OP_CAPABILITY, [_, CAP_MESH_SHADING, ..]) => {}
            (OP_EXTENSION, [_, name @ ..]) if is_text(name, "SPV_EXT_mesh_shader") => {}
            (OP_DECORATE, [_, id, DEC_PER_PRIMITIVE, ..]) => {
                if flat.insert(*id) {
                    put(&mut out, OP_DECORATE, &[*id, DEC_FLAT]);
                }
            }
            _ => out.extend_from_slice(x),
        }
    }
    Ok(Some(out))
}

/// The user input locations a pixel shader reads ([`super::pn_pso_memu_fs_input_locs`]); `None`: it cannot tell.
pub fn input_locations(w: &[u32]) -> Option<u64> {
    let m = Module::read(w).ok()?;
    let mut mask = 0;
    for (op, x) in m.declarations() {
        if op != OP_VARIABLE || x.len() < 4 || x[3] != SC_INPUT || m.builtin(x[2]).is_some() {
            continue;
        }
        let ty = m.pointee(x[1]);
        let (of, n) = m.array(ty).unwrap_or((ty, 1));
        let scalar = m.vector(of).map_or(of, |v| v.0);
        // (a block, a 64-bit or matrix input, past 63)
        m.scalar(scalar)?;
        let first = m.location(x[2])?;
        if n == 0 || first.checked_add(n)? > 64 {
            return None;
        }
        mask |= (u64::MAX >> (64 - n)) << first;
    }
    Some(mask)
}
