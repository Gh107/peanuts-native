// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What passes from the last stage before the pixel shader to that one, for a compiler that crashes while it puts the two
//! together (Arm's r49p1: it asks for `gfx.is_used` of a symbol that is not there): told for the log ([`facts`]), without
//! what the pixel shader never reads ([`without`]), and each side by itself ([`feeding`]).

use crate::operands::{self, Ids};
use crate::spv::*;
use crate::vertex_layer::{Build, Module, interface, put};
use std::collections::HashSet;

const EM_XFB: u32 = 11;

/// A module without its outputs at these user locations (a bit each) and what is written to them. Refused where that is
/// not all that happens to one, or transform feedback records it.
pub fn without(w: &[u32], unread: u32) -> Result<Vec<u32>, String> {
    let m = Module::new(w).ok_or("not SPIR-V")?;
    let mode = |(op, a): &(u32, &[u32])| *op == OP_EXECUTION_MODE && a.get(1) == Some(&EM_XFB);
    if m.all.iter().any(mode) {
        return Err("transform feedback records its outputs".into());
    }
    let at = |v| m.decoration(v, DEC_LOCATION).filter(|l| *l < 32);
    let out = m.variables(SC_OUTPUT).into_iter().map(|(v, _)| v);
    let mut gone: HashSet<u32> = out
        .filter(|v| at(*v).is_some_and(|l| unread >> l & 1 != 0))
        .collect();
    let chain = |op| matches!(op, OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN);
    for (_, a) in m.all.iter().filter(|i| chain(i.0)) {
        if a.get(2).is_some_and(|v| gone.contains(v)) {
            gone.insert(a[1]);
        }
    }
    let mut o = w[..5].to_vec();
    let mut ids = Ids::default();
    for i in operands::instructions(&w[5..]) {
        let (op, a) = (i[0] & 0xffff, &i[1..]);
        let is = |k: usize| a.get(k).is_some_and(|id| gone.contains(id));
        match op {
            OP_NAME | OP_DECORATE | OP_STORE if is(0) => {}
            _ if (op == OP_VARIABLE || chain(op)) && is(1) => {}
            OP_ENTRY_POINT => {
                let (head, named) = a.split_at(interface(a));
                let stay = named.iter().filter(|v| !gone.contains(v));
                put(
                    &mut o,
                    op,
                    &[head, &stay.copied().collect::<Vec<_>>()].concat(),
                );
            }
            _ if ids.uses(i, false, |_, id| gone.contains(&id)).is_some() => {
                return Err(format!("one is used by an instruction {op}"));
            }
            _ => o.extend_from_slice(i),
        }
    }
    Ok(o)
}

/// A vertex shader that does nothing but write what the pixel module `w` reads, all of it zero.
pub fn feeding(w: &[u32]) -> Option<Vec<u32>> {
    let m = Module::new(w)?;
    let mut b = Build::default();
    let (main, void) = (b.id(), b.declare(OP_TYPE_VOID, &[]));
    let body = b.declare(OP_TYPE_FUNCTION, &[void]);
    let float = b.declare(OP_TYPE_FLOAT, &[32]);
    let vec4 = b.declare(OP_TYPE_VECTOR, &[float, 4]);
    let position = b.variable(SC_OUTPUT, vec4);
    b.mark(position, &[DEC_BUILTIN, BI_POSITION]);
    let mut outputs = vec![(position, vec4)];
    for (v, t) in m.variables(SC_INPUT) {
        if m.decoration(v, DEC_LOCATION).is_none() {
            continue; // (a built-in)
        }
        let holds = b.copy(&m, t)?;
        let to = b.variable(SC_OUTPUT, holds);
        for d in m.of(v) {
            if matches!(d[0], DEC_LOCATION | DEC_COMPONENT) {
                b.mark(to, d);
            }
        }
        outputs.push((to, holds));
    }
    for (to, holds) in &outputs {
        let zero = b.id();
        put(&mut b.types, OP_CONSTANT_NULL, &[*holds, zero]);
        put(&mut b.code, OP_STORE, &[*to, zero]);
    }
    let label = b.id();
    let mut o = vec![SPV_MAGIC, w[1], 0, b.bound + 1, 0];
    put(&mut o, OP_CAPABILITY, &[1]);
    put(&mut o, OP_MEMORY_MODEL, &[0, 1]);
    let named: Vec<u32> = outputs.iter().map(|(v, _)| *v).collect();
    let name = [u32::from_le_bytes(*b"main"), 0];
    let entry = [&[MODEL_VERTEX, main], &name[..], &named].concat();
    put(&mut o, OP_ENTRY_POINT, &entry);
    o.extend(b.marks);
    o.extend(b.types);
    put(&mut o, OP_FUNCTION, &[void, main, 0, body]);
    put(&mut o, OP_LABEL, &[label]);
    o.extend(b.code);
    put(&mut o, OP_RETURN, &[]);
    put(&mut o, OP_FUNCTION_END, &[]);
    Some(o)
}

fn name(built_in: u32) -> String {
    let known = match built_in {
        BI_POSITION => "Position",
        BI_POINT_SIZE => "PointSize",
        BI_CLIP_DISTANCE => "ClipDistance",
        4 => "CullDistance",
        BI_PRIMITIVE_ID => "PrimitiveId",
        9 => "Layer",
        10 => "ViewportIndex",
        BI_FRAG_COORD => "FragCoord",
        17 => "FrontFacing",
        18 => "SampleId",
        BI_SAMPLE_MASK => "SampleMask",
        _ => return format!("built-in {built_in}"),
    };
    known.into()
}

/// A module's built-ins of the class, and its user locations that no instruction touches.
fn told(m: &Module, class: u32) -> (String, u32) {
    let touched = |v: u32| {
        let code = m.all.iter().skip_while(|i| i.0 != OP_FUNCTION);
        let ways = [
            OP_LOAD,
            OP_STORE,
            OP_ACCESS_CHAIN,
            OP_IN_BOUNDS_ACCESS_CHAIN,
        ];
        let mut code = code.filter(|i| ways.contains(&i.0));
        code.any(|(_, a)| a.iter().take(3).any(|x| *x == v))
    };
    let (mut all, mut idle) = (Vec::new(), 0);
    let mut add = |built_in, used| {
        let not = if used { "" } else { " (declared only)" };
        all.push(format!("{}{not}", name(built_in)));
    };
    for (v, t) in m.variables(class) {
        if let Some(b) = m.decoration(v, DEC_BUILTIN) {
            add(b, touched(v));
        } else if let Some(l) = m.decoration(v, DEC_LOCATION).filter(|l| *l < 32) {
            idle |= u32::from(!touched(v)) << l;
        }
        let used = m.written(v);
        for d in m.members(t).filter(|d| d[1] == DEC_BUILTIN) {
            add(d[2], used.contains(&d[0]));
        }
    }
    let all = if all.is_empty() {
        "none".into()
    } else {
        all.join(", ")
    };
    (all, idle)
}

/// The built-ins that the module `before` writes and the pixel module reads, and the locations each declares and never
/// touches.
pub fn facts(before: &[u32], pixel: &[u32]) -> Option<String> {
    let (written, unwritten) = told(&Module::new(before)?, SC_OUTPUT);
    let (read, unread) = told(&Module::new(pixel)?, SC_INPUT);
    Some(format!(
        "built-ins written: {written}; read: {read}; locations declared and never touched: {unwritten:#x} before, {unread:#x} in the pixel shader"
    ))
}
