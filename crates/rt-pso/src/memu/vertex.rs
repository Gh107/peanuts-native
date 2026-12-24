// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 davdxpx
//! The vertex shader that draws what a mesh module's compute form wrote.

use super::abi;
use super::build::{Builder, put, put_text_op};
use super::layout::PnMemuLayout;
use crate::spv::*;

/// The vertex shader of layout `l` ([`super::pn_pso_memu_vs`]).
pub fn vertex(l: &PnMemuLayout) -> Result<Vec<u32>, String> {
    if l.task != 0 || l.max_v == 0 || l.max_p == 0 || l.vw < 4 {
        return Err("not a mesh layout".into());
    }
    let b = Builder::new(None, 1);
    let t = b.t;
    let t_int = b.ty(OP_TYPE_INT, &[32, 1]);
    let block = b.words_block(true);
    let arena = b.global(b.pointer(SC_STORAGE_BUFFER, block), SC_STORAGE_BUFFER);
    let p_word = b.pointer(SC_STORAGE_BUFFER, t.u32);
    b.bind(arena, abi::ARENA_BINDING);
    let index = b.global(b.pointer(SC_INPUT, t_int), SC_INPUT);
    b.decorate(index, &[DEC_BUILTIN, BI_VERTEX_INDEX]);
    let p_vec4 = b.pointer(SC_OUTPUT, t.v4f);
    let p_float = b.pointer(SC_OUTPUT, t.f32);
    let position = b.global(p_vec4, SC_OUTPUT);
    b.decorate(position, &[DEC_BUILTIN, BI_POSITION]);
    b.decorate(position, &[DEC_INVARIANT]);
    let size = (l.points != 0).then(|| {
        let size = b.global(p_float, SC_OUTPUT);
        b.decorate(size, &[DEC_BUILTIN, BI_POINT_SIZE]);
        size
    });
    let locations = |all: &[u8]| -> Vec<u32> {
        let output = |&at: &u8| {
            let id = b.global(p_vec4, SC_OUTPUT);
            b.decorate(id, &[DEC_LOCATION, at.into()]);
            id
        };
        all.iter().map(output).collect()
    };
    let of_vertex = locations(l.vertex_locations());
    let of_primitive = locations(l.primitive_locations());
    let c0 = b.uint(0);
    let t_main = b.ty(OP_TYPE_FUNCTION, &[t.void]);
    let main = b.id();
    let (two, one, half) = (b.float(2.0), b.float(1.0), b.float(0.5));

    b.emit(OP_FUNCTION, &[t.void, main, 0, t_main]);
    b.label();
    let word = |at: u32| b.load(t.u32, b.chain(p_word, arena, &[c0, at]));
    let float = |at: u32| b.op(OP_BITCAST, t.f32, &[word(at)]);
    let n = b.op(OP_BITCAST, t.u32, &[b.load(t_int, index)]);
    let (vertex, primitive, culled) = if l.indexed != 0 {
        (b.mul(n, b.uint(l.vw)), 0, None)
    } else {
        let corners = l.corners();
        let drawn = l.max_p.wrapping_mul(corners);
        let slot = b.div(n, b.uint(drawn));
        let in_slot = b.rem(n, b.uint(drawn));
        let (p, corner) = if corners == 1 {
            (in_slot, c0)
        } else {
            (
                b.div(in_slot, b.uint(corners)),
                b.rem(in_slot, b.uint(corners)),
            )
        };
        let slot = b.mul(slot, b.uint(l.slot()));
        let primitive = b.add(
            b.add(slot, b.uint(l.max_v.wrapping_mul(l.vw))),
            b.mul(p, b.uint(l.pw)),
        );
        let v = word(b.add(primitive, corner));
        let last = b.uint(l.max_v - 1);
        let v = b.select(t.u32, b.less(v, last), v, last);
        let vertex = b.add(slot, b.mul(v, b.uint(l.vw)));
        let culled = (l.cull != 0).then(|| b.differ(word(b.add(primitive, b.uint(corners))), c0));
        (vertex, primitive, culled)
    };
    let mut at = [0; 4];
    for (c, at) in (0..).zip(&mut at) {
        *at = float(if c == 0 {
            vertex
        } else {
            b.add(vertex, b.uint(c))
        });
    }
    if let Some(culled) = culled {
        // a culled point: outside the clip volume (x = y = 2w), which drops it
        for (at, out) in at.iter_mut().zip([two, two, half, one]) {
            *at = b.select(t.f32, culled, out, *at);
        }
    }
    b.store(position, b.op(OP_COMPOSITE_CONSTRUCT, t.v4f, &at));
    if let Some(size) = size {
        let v = if l.point_size != 0 {
            float(b.add(vertex, b.uint(4)))
        } else {
            one
        };
        b.store(size, v);
    }
    let vec4 = |to: u32, base: u32, first: u32| {
        let v = [0, 1, 2, 3].map(|c| float(b.add(base, b.uint(first + c))));
        b.store(to, b.op(OP_COMPOSITE_CONSTRUCT, t.v4f, &v));
    };
    for (k, &id) in (0..).zip(&of_vertex) {
        vec4(id, vertex, l.vertex_word(k));
    }
    for (k, &id) in (0..).zip(&of_primitive) {
        vec4(id, primitive, l.primitive_word(k));
    }
    b.end_function();

    // The module: SPIR-V 1.3 (the interface lists the inputs and outputs only)
    let mut out = vec![SPV_MAGIC, SPV_VERSION_1_3, 0, b.bound(), 0];
    put(&mut out, OP_CAPABILITY, &[CAP_SHADER]);
    put(&mut out, OP_MEMORY_MODEL, &[0, 1]);
    let mut interface = vec![index, position];
    interface.extend(size);
    interface.extend(of_vertex);
    interface.extend(of_primitive);
    let pre = [MODEL_VERTEX, main];
    put_text_op(&mut out, OP_ENTRY_POINT, &pre, b"main", &interface);
    out.extend(b.notes.into_inner());
    out.extend(b.decls.into_inner());
    out.extend(b.code.into_inner());
    Ok(out)
}
