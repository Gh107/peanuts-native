// SPDX-License-Identifier: GPL-3.0-or-later
//! A task or mesh module as a compute module.

use super::abi;
use super::build::{Builder, put, put_text_op};
use super::layout::{Interface, Kind, Output};
use super::module::{Module, Scalar, is_constant, is_text, is_type, text_of};
use crate::spv::*;
use crate::words::table;

/// Floating-point arithmetic whose result NoContraction may decorate: OpFNegate, OpFAdd, OpFSub, OpFMul, OpFDiv, OpFRem,
/// OpFMod, the vector and matrix products, OpDot.
fn is_float_arithmetic(op: u32) -> bool {
    matches!(op, 127 | 129 | 131 | 133 | 136 | 140..=148)
}

/// What an id of the module stands for in the conversion.
#[derive(Clone, Copy, Default)]
struct Use {
    /// 1 + the output it is or leads into (0: none), and the chain's indices so far.
    output: usize,
    at: [u32; 6],
    n: usize,
    /// A chain into the workgroup ID variable (retyped as Private).
    workgroup: bool,
    payload: bool,
}

/// The variables the conversion adds.
struct Added {
    arena: u32,
    records: u32,
    push: u32,
    workgroup: u32,
    workgroups: u32,
    /// Mesh: the vertex base, the primitive base, the index bias. Task: the last one is its slot.
    vertex_base: u32,
    primitive_base: u32,
    bias: u32,
    payload_base: u32,
    payload_words: u32,
    /// Pointers to uint, by storage class.
    p_word: u32,
    p_push: u32,
    p_workgroup: u32,
    /// The constants 0 and 1.
    c0: u32,
    c1: u32,
}

struct Compute<'a> {
    m: &'a Module<'a>,
    b: Builder<'a>,
    s: Interface,
    direct: bool,
    clips: std::cell::Cell<u32>,
    ids: Vec<Use>,
    /// Pointer types into the workgroup ID variable, as Input and as Private.
    retyped: Vec<(u32, u32)>,
}

/// The task or mesh module `w` as a GLCompute module ([`super::pn_pso_memu_cs`]).
pub fn compute(w: &[u32]) -> Result<Vec<u32>, String> {
    convert(w, false).map(|(module, _)| module)
}

pub(super) fn convert(w: &[u32], request: bool) -> Result<(Vec<u32>, u32), String> {
    let m = Module::read(w)?;
    let s = Interface::read(&m)?;
    let eligible = request && s.layout.task == 0 && s.payload != 0;
    let direct = eligible && crate::memu_payload_direct_ok(w, s.payload);
    let mut c = Compute {
        direct,
        clips: std::cell::Cell::new(0),
        b: Builder::new(Some(&m), m.bound),
        m: &m,
        s,
        ids: table(m.bound as usize).ok_or("out of memory")?,
        retyped: Vec::new(),
    };
    for (i, o) in c.s.outputs.iter().enumerate() {
        if let Some(u) = c.ids.get_mut(o.id as usize) {
            u.output = i + 1;
        }
    }
    c.no_contraction()?;
    Ok((
        c.make()?,
        if direct {
            1
        } else if eligible {
            2
        } else {
            0
        },
    ))
}

impl Compute<'_> {
    fn used(&self, id: u32) -> Use {
        self.ids.get(id as usize).copied().unwrap_or_default()
    }

    fn removed(&self, id: u32) -> bool {
        self.is_output(id) || (self.direct && id == self.s.payload)
    }

    fn is_output(&self, id: u32) -> bool {
        self.used(id).output != 0
    }

    /// Position invariance (peanuts-docs/reference/rendering.md "Mesh draws through compute: depth that differs between two
    /// programs"): the translator marks the mesh position Invariant, as Maxwell evaluates the same arithmetic the same way in
    /// every program, and Ocarina of Time's foliage relies on it (a depth-only prepass, then an EQUAL colour pass of another
    /// mesh program). The position is not an output here, so that decoration goes, and the driver's compiler may fuse a
    /// multiply and an add into one rounding in one program and not in the other (Turnip's: depending on how often the product
    /// is used). Every floating-point arithmetic result is NoContraction, Maxwell's own rule (its FMUL and FADD round each; a
    /// fused form is the program's own FFMA, a GLSL Fma here).
    fn no_contraction(&self) -> Result<(), String> {
        let mut had = table::<bool>(self.m.bound as usize).ok_or("out of memory")?;
        for (op, x) in self.m.declarations() {
            if op == OP_DECORATE
                && x.len() >= 3
                && x[2] == DEC_NO_CONTRACTION
                && let Some(h) = had.get_mut(x[1] as usize)
            {
                *h = true;
            }
        }
        for (op, x) in self.m.functions() {
            if is_float_arithmetic(op)
                && x.len() >= 3
                && let Some(h) = had.get_mut(x[2] as usize)
                && !std::mem::replace(h, true)
            {
                self.b.decorate(x[2], &[DEC_NO_CONTRACTION]);
            }
        }
        Ok(())
    }

    fn make(mut self) -> Result<Vec<u32>, String> {
        let b = &self.b;
        let t = b.t;
        // New declarations: the arena and the records (storage buffers of words), the push constant, the dispatch's workgroup
        // ID and counts, the private values
        let block = b.words_block(false);
        let p_block = b.pointer(SC_STORAGE_BUFFER, block);
        let p_word = b.pointer(SC_STORAGE_BUFFER, t.u32);
        let arena = b.global(p_block, SC_STORAGE_BUFFER);
        let records = b.global(p_block, SC_STORAGE_BUFFER);
        b.bind(arena, abi::ARENA_BINDING);
        b.bind(records, abi::REC_BINDING);
        let push_block = b.id();
        b.declare(OP_TYPE_STRUCT, &[push_block, t.u32]);
        b.decorate(push_block, &[DEC_BLOCK]);
        b.note(OP_MEMBER_DECORATE, &[push_block, 0, DEC_OFFSET, 0]);
        let push = b.global(b.pointer(SC_PUSH_CONSTANT, push_block), SC_PUSH_CONSTANT);
        let p_push = b.pointer(SC_PUSH_CONSTANT, t.u32);
        let p_input = b.pointer(SC_INPUT, t.v3u);
        let workgroup = b.global(p_input, SC_INPUT);
        let workgroups = b.global(p_input, SC_INPUT);
        b.decorate(workgroup, &[DEC_BUILTIN, BI_WORKGROUP_ID]);
        b.decorate(workgroups, &[DEC_BUILTIN, BI_NUM_WORKGROUPS]);
        if self.s.local_index == 0 {
            self.s.local_index = b.global(b.pointer(SC_INPUT, t.u32), SC_INPUT);
            b.decorate(
                self.s.local_index,
                &[DEC_BUILTIN, BI_LOCAL_INVOCATION_INDEX],
            );
        }
        let p_private = b.pointer(SC_PRIVATE, t.u32);
        let p_private_v3u = b.pointer(SC_PRIVATE, t.v3u);
        let p_workgroup = b.pointer(SC_WORKGROUP, t.u32);
        let vertex_base = b.global(p_private, SC_PRIVATE);
        let primitive_base = b.global(p_private, SC_PRIVATE);
        let bias = b.global(p_private, SC_PRIVATE);
        let (payload_base, payload_words) = if self.direct {
            (
                b.global(p_private, SC_PRIVATE),
                b.global(p_private, SC_PRIVATE),
            )
        } else {
            (0, 0)
        };
        self.retype_workgroup_chains()?;
        let b = &self.b;
        let (c0, c1) = (b.uint(0), b.uint(1));
        let record_words = b.uint(abi::REC_WORDS);
        // Workgroup scope; AcquireRelease | WorkgroupMemory
        let barrier = [b.uint(2), b.uint(0x108)];
        let t_main = b.ty(OP_TYPE_FUNCTION, &[t.void]);
        let t_emit = b.ty(OP_TYPE_FUNCTION, &[t.void, t.u32]);
        let main = b.id();
        let task = self.s.layout.task != 0;
        let emit = if task { b.id() } else { 0 };
        if self.s.workgroup != 0 {
            // the program's WorkgroupId variable (same id), after its pointer type
            b.declare(OP_VARIABLE, &[p_private_v3u, self.s.workgroup, SC_PRIVATE]);
        }
        let a = Added {
            arena,
            records,
            push,
            workgroup,
            workgroups,
            vertex_base,
            primitive_base,
            bias,
            payload_base,
            payload_words,
            p_word,
            p_push,
            p_workgroup,
            c0,
            c1,
        };
        self.declarations(&a, main);
        // (the new declarations now only grow by constants made below: they are placed here, before the functions)
        let split = self.b.code.borrow().len();
        self.program(&a, emit)?;
        if self.clips.get() != (1u32 << self.s.layout.clip_count) - 1 {
            return Err("a clip distance the program does not store".into());
        }
        self.main(&a, main, t_main, record_words, barrier);
        if task {
            self.emit_tasks(&a, emit, t_emit, record_words);
        }
        let bound = self.b.bound();
        let (code, decls) = (self.b.code.into_inner(), self.b.decls.into_inner());
        let mut out = [&code[..split], &decls, &code[split..]].concat();
        out[3] = bound;
        Ok(out)
    }

    /// The chains into the old workgroup ID variable: their pointer types as Private (made before the functions are copied).
    fn retype_workgroup_chains(&mut self) -> Result<(), String> {
        let variable = self.s.workgroup;
        if variable == 0 {
            return Ok(());
        }
        for (op, x) in self.m.functions() {
            if !is_chain(op, x) || (x[3] != variable && !self.used(x[3]).workgroup) {
                continue;
            }
            if let Some(u) = self.ids.get_mut(x[2] as usize) {
                u.workgroup = true;
            }
            if self.retyped.iter().any(|r| r.0 == x[1]) {
                continue;
            }
            if self.retyped.len() == 8 {
                return Err("too many workgroup ID pointer types".into());
            }
            let private = self.b.pointer(SC_PRIVATE, self.m.pointee(x[1]));
            self.retyped.push((x[1], private));
        }
        Ok(())
    }

    /// The header, capabilities, extensions, entry point, modes, debug instructions, decorations and declarations.
    fn declarations(&self, a: &Added, main: u32) {
        let (m, b, workgroup) = (self.m, &self.b, self.s.workgroup);
        let blocks: Vec<u32> = self
            .s
            .outputs
            .iter()
            .filter(|o| matches!(o.kind, Kind::Position(_)))
            .map(|o| o.elem)
            .collect();
        let mut out = b.code.borrow_mut();
        let mut notes = b.notes.borrow_mut();
        out.extend_from_slice(&m.w[..5]);
        for (op, x) in m.declarations() {
            // The annotations made here go before the first type, where the decorations' section ends
            if is_type(op)
                || is_constant(op)
                || matches!(
                    op,
                    OP_VARIABLE | OP_UNDEF | OP_LINE | OP_NO_LINE | OP_EXT_INST
                )
            {
                out.append(&mut notes);
            }
            match op {
                OP_CAPABILITY if matches!(x[1], CAP_MESH_SHADING | CAP_CLIP_DISTANCE) => {}
                OP_EXTENSION if is_text(&x[1..], "SPV_EXT_mesh_shader") => {}
                OP_ENTRY_POINT => {
                    let name = text_of(&x[3..]);
                    let mut interface: Vec<u32> = x[(4 + name.len() / 4).min(x.len())..]
                        .iter()
                        .copied()
                        .filter(|&id| !self.removed(id) && id != workgroup)
                        .take(240)
                        .collect();
                    for id in [
                        a.arena,
                        a.records,
                        a.push,
                        a.workgroup,
                        a.workgroups,
                        a.vertex_base,
                        a.primitive_base,
                        a.bias,
                        a.payload_base,
                        a.payload_words,
                        workgroup,
                        self.s.local_index,
                    ] {
                        if id != 0 && !interface.contains(&id) {
                            interface.push(id);
                        }
                    }
                    put_text_op(&mut out, op, &[MODEL_COMPUTE, main], &name, &interface);
                }
                OP_EXECUTION_MODE | OP_EXECUTION_MODE_ID if x[1] == m.entry => {
                    let of_mesh = matches!(
                        x[2],
                        EM_OUTPUT_VERTICES
                            | EM_OUTPUT_PRIMITIVES
                            | EM_OUTPUT_POINTS
                            | EM_OUTPUT_TRIANGLES
                            | EM_OUTPUT_LINES
                    );
                    if op != OP_EXECUTION_MODE || !of_mesh {
                        out.extend_from_slice(&[x[0], main]);
                        out.extend_from_slice(&x[2..]);
                    }
                }
                OP_NAME | OP_MEMBER_NAME if self.removed(x[1]) => {}
                OP_DECORATE | OP_DECORATE_ID | OP_DECORATE_STRING
                    if self.removed(x[1])
                        || (x[1] == workgroup && x[2] == DEC_BUILTIN)
                        || (x[2] == DEC_BLOCK && blocks.contains(&x[1])) => {}
                OP_MEMBER_DECORATE | OP_MEMBER_DECORATE_STRING if blocks.contains(&x[1]) => {}
                OP_VARIABLE if x[3] == SC_OUTPUT || x[2] == workgroup => {}
                // the task payload in workgroup memory
                OP_TYPE_POINTER if x[2] == SC_TASK_PAYLOAD => {
                    put(&mut out, op, &[x[1], SC_WORKGROUP, x[3]]);
                }
                OP_VARIABLE if x[3] == SC_TASK_PAYLOAD => {
                    if self.direct {
                        continue;
                    }
                    out.extend_from_slice(&[x[0], x[1], x[2], SC_WORKGROUP]);
                    out.extend_from_slice(&x[4..]);
                }
                _ => out.extend_from_slice(x),
            }
        }
        out.append(&mut notes);
    }

    /// The module's functions, with the outputs' stores turned into arena stores.
    fn program(&mut self, a: &Added, emit: u32) -> Result<(), String> {
        let m = self.m;
        let mut false_ = 0;
        for (op, x) in m.functions() {
            let copy = |x: &[u32]| self.b.code.borrow_mut().extend_from_slice(x);
            match op {
                // Eligibility guarantees one word index and plain loads only.
                _ if self.direct
                    && is_chain(op, x)
                    && x[3] == self.s.payload
                    && !self.is_output(x[3]) =>
                {
                    let u = self
                        .ids
                        .get_mut(x[2] as usize)
                        .ok_or("invalid payload chain")?;
                    u.payload = true;
                    u.at[0] = *x.get(4).ok_or("missing payload index")?;
                }
                OP_LOAD if self.direct && x.len() == 4 && self.used(x[3]).payload => {
                    let (b, t) = (&self.b, self.b.t);
                    let mut idx = self.used(x[3]).at[0];
                    if m.scalar(m.type_of(idx)) == Some(Scalar::Int) {
                        idx = b.op(OP_BITCAST, t.u32, &[idx]);
                    }
                    let valid = b.less(idx, b.load(t.u32, a.payload_words));
                    let at = b.select(
                        t.u32,
                        valid,
                        b.add(b.load(t.u32, a.payload_base), idx),
                        a.c0,
                    );
                    let word = b.load(t.u32, self.arena(a, at));
                    b.emit(OP_SELECT, &[x[1], x[2], valid, word, a.c0]);
                }
                _ if is_chain(op, x) && self.is_output(x[3]) => {
                    let mut u = self.used(x[3]);
                    for &i in &x[4..] {
                        *u.at
                            .get_mut(u.n)
                            .ok_or("an output chain of more than 6 indices")? = i;
                        u.n += 1;
                    }
                    if let Some(to) = self.ids.get_mut(x[2] as usize) {
                        *to = u;
                    }
                }
                _ if is_chain(op, x) && self.used(x[2]).workgroup => {
                    let private = self.retyped.iter().find(|r| r.0 == x[1]);
                    copy(&[x[0], private.map_or(x[1], |r| r.1)]);
                    copy(&x[2..]);
                }
                OP_LOAD if x.len() >= 4 && self.is_output(x[3]) => {
                    return Err("a load from an output".into());
                }
                OP_COPY_MEMORY | OP_COPY_MEMORY_SIZED
                    if x[1..].iter().take(2).any(|&p| self.is_output(p)) =>
                {
                    return Err("a copy of an output".into());
                }
                OP_FUNCTION_CALL if x.iter().skip(4).any(|&p| self.is_output(p)) => {
                    return Err("an output passed to a function".into());
                }
                OP_SET_MESH_OUTPUTS_EXT => {}
                // A Function bool without an initializer starts false: the translated code spills predicates to such locals
                // and may read one its branch never wrote (a visibility test passed over), which SPIR-V leaves undefined; a
                // driver that kept the stale value dropped whole mesh workgroups (Forgejo PR #170's finding on Qualcomm's
                // driver: one primitive of 32 in most foliage workgroups). Numeric locals are left as they are
                OP_VARIABLE
                    if x.len() == 4
                        && x[3] == SC_FUNCTION
                        && m.scalar(m.pointee(x[1])) == Some(Scalar::Bool) =>
                {
                    if false_ == 0 {
                        false_ = self.b.id();
                        self.b.declare(OP_CONSTANT_FALSE, &[self.b.t.bool, false_]);
                    }
                    self.b.emit(OP_VARIABLE, &[x[1], x[2], SC_FUNCTION, false_]);
                }
                OP_EMIT_MESH_TASKS_EXT => {
                    self.b.op(OP_FUNCTION_CALL, self.b.t.void, &[emit, x[1]]);
                    self.b.emit(OP_RETURN, &[]);
                }
                OP_STORE if x.len() >= 3 && self.is_output(x[1]) => {
                    self.store(a, self.used(x[1]), x[2])?;
                }
                _ => copy(x),
            }
        }
        Ok(())
    }

    /// A store of `value` into an output: its words into the arena.
    fn store(&self, a: &Added, to: Use, value: u32) -> Result<(), String> {
        let (m, b, t, l) = (self.m, &self.b, self.b.t, &self.s.layout);
        let Output { kind, .. } = self.s.outputs[to.output - 1];
        let at = &to.at[..to.n];
        let Some(&element) = at.first() else {
            return Err("a store into a whole output".into());
        };
        let as_uint = |id: u32| {
            if m.scalar(m.type_of(id)) == Some(Scalar::Int) {
                b.op(OP_BITCAST, t.u32, &[id])
            } else {
                id
            }
        };
        let element = as_uint(element);
        // The word of the element the store starts at, and the indices that lead to it
        let (mut word, used) = match kind {
            Kind::Position(members) => {
                let member = at.get(1).and_then(|&k| m.constant(k)).filter(|&k| k < 8);
                let member =
                    member.ok_or("a per-vertex block store without a constant member")? as usize;
                let word = if members[member] == Some(BI_CLIP_DISTANCE) {
                    let i = at
                        .get(2)
                        .and_then(|&id| m.constant(id))
                        .filter(|&i| at.len() == 3 && i < l.clip_count)
                        .ok_or("a clip distance store without a constant index")?;
                    self.clips.set(self.clips.get() | (1 << i));
                    l.vw - l.clip_count
                } else if members[member] == Some(BI_POSITION) {
                    0
                } else if members[member] == Some(BI_POINT_SIZE) {
                    4
                } else {
                    l.vw - l.clip_count
                };
                (word, 2)
            }
            Kind::Vertex(k) => (l.vertex_word(k), 1),
            Kind::Primitive(k) => (l.primitive_word(k), 1),
            Kind::Indices => (0, 1),
            Kind::PrimitiveId => (l.corners() + l.cull as u32, 1),
            Kind::Cull => (l.corners(), 1),
        };
        let mut dynamic = None;
        match at[used..] {
            [] => {}
            [component] => match m.constant(component) {
                Some(k) => word = word.wrapping_add(k),
                None => dynamic = Some(as_uint(component)),
            },
            _ => return Err("an output chain past a component".into()),
        }
        let of_primitive = !matches!(kind, Kind::Position(_) | Kind::Vertex(_));
        let (base, stride) = match (of_primitive, l.indexed != 0) {
            (false, _) => (a.vertex_base, l.vw),
            (true, false) => (a.primitive_base, l.pw),
            (true, true) => (a.primitive_base, 3),
        };
        let base = b.load(t.u32, base);
        let mut first = b.add(base, b.mul(element, b.uint(stride)));
        if word != 0 {
            first = b.add(first, b.uint(word));
        }
        if let Some(dynamic) = dynamic {
            first = b.add(first, dynamic);
        }
        let bias = (kind == Kind::Indices && l.indexed != 0).then(|| b.load(t.u32, a.bias));
        let ty = m.type_of(value);
        let (of, n) = m.vector(ty).unwrap_or((ty, 1));
        let scalar = m.scalar(of).filter(|_| n <= 4);
        let scalar = scalar.ok_or_else(|| format!("a store of type {ty} into an output"))?;
        for j in 0..n {
            let v = if n > 1 {
                b.extract(of, value, j)
            } else {
                value
            };
            let mut v = match scalar {
                Scalar::Uint => v,
                Scalar::Bool => b.select(t.u32, v, a.c1, a.c0),
                Scalar::Int | Scalar::Float => b.op(OP_BITCAST, t.u32, &[v]),
            };
            if let Some(bias) = bias {
                v = b.add(v, bias);
            }
            let word = if j == 0 {
                first
            } else {
                b.add(first, b.uint(j))
            };
            b.store(self.arena(a, word), v);
        }
        Ok(())
    }

    /// A pointer to word `at` of the arena.
    fn arena(&self, a: &Added, at: u32) -> u32 {
        self.b.chain(a.p_word, a.arena, &[a.c0, at])
    }

    /// Word `k` of the draw's record, which starts at `record`.
    fn record(&self, a: &Added, record: u32, k: u32) -> u32 {
        let b = &self.b;
        let at = b.add(record, b.uint(k));
        b.load(b.t.u32, b.chain(a.p_word, a.records, &[a.c0, at]))
    }

    /// The word the draw's record starts at.
    fn record_start(&self, a: &Added, record_words: u32) -> u32 {
        let b = &self.b;
        let index = b.load(b.t.u32, b.chain(a.p_push, a.push, &[a.c0]));
        b.mul(index, record_words)
    }

    /// `copy` for each payload word this invocation moves: every invocation takes its share.
    fn share_payload(&self, local_index: u32, copy: impl Fn(u32)) {
        let (b, l) = (&self.b, &self.s.layout);
        for first in (0..l.payload_words).step_by(l.threads as usize) {
            let i = if first == 0 {
                local_index
            } else {
                b.add(local_index, b.uint(first))
            };
            let past = l.payload_words - first < l.threads;
            let some = past.then(|| b.begin_if(b.less(i, b.uint(l.payload_words))));
            copy(i);
            if let Some(merge) = some {
                b.end_if(merge);
            }
        }
    }

    /// The entry point: which workgroup of the draw this is, its record; past the draw's count it returns.
    fn main(&self, a: &Added, main: u32, t_main: u32, record_words: u32, barrier: [u32; 2]) {
        let (b, t, task) = (&self.b, self.b.t, self.s.layout.task != 0);
        let ptr = if task {
            0
        } else {
            b.pointer(SC_FUNCTION, t.u32)
        };
        b.emit(OP_FUNCTION, &[t.void, main, 0, t_main]);
        b.label();
        let mut locals = [0; 3];
        if !task {
            for id in &mut locals {
                *id = b.id();
                b.emit(OP_VARIABLE, &[ptr, *id, SC_FUNCTION]);
            }
        }
        let id = b.load(t.v3u, a.workgroup);
        let count = b.load(t.v3u, a.workgroups);
        let flat = b.add(
            b.extract(t.u32, id, 0),
            b.mul(b.extract(t.u32, id, 1), b.extract(t.u32, count, 0)),
        );
        let record = self.record_start(a, record_words);
        let limit = if task { abi::R_NTASK } else { abi::R_TOTAL };
        let limit = self.record(a, record, limit);
        let merge = b.begin_if(b.less(flat, limit));
        let first = self.record(a, record, abi::R_FIRST);
        let own = if task {
            let own = b.add(flat, first);
            b.store(a.bias, flat);
            own
        } else {
            self.mesh_workgroup(a, record, flat, first, barrier, locals)
        };
        if self.s.workgroup != 0 {
            let id = b.op(OP_COMPOSITE_CONSTRUCT, t.v3u, &[own, a.c0, a.c0]);
            b.store(self.s.workgroup, id);
        }
        b.op(OP_FUNCTION_CALL, t.void, &[self.m.entry]);
        b.end_if(merge);
        b.end_function();
    }

    /// A mesh workgroup's index as the program knows it; its payload and its place in the arena are set.
    ///
    /// With a task: the task t whose first mesh workgroup is the last one not past this one (a binary search of the
    /// offsets; a task without mesh workgroups shares the next one's offset and loses to it), and this one's index among t's;
    /// t's payload into the workgroup's own.
    fn mesh_workgroup(
        &self,
        a: &Added,
        record: u32,
        flat: u32,
        first: u32,
        barrier: [u32; 2],
        [owner, remaining, local]: [u32; 3],
    ) -> u32 {
        let (b, t, l) = (&self.b, self.b.t, &self.s.layout);
        b.store(owner, a.c0);
        b.store(local, b.add(flat, first));
        if self.direct {
            b.store(a.payload_base, a.c0);
            b.store(a.payload_words, a.c0);
        }
        let flags = self.record(a, record, abi::R_FLAGS);
        let has_task = b.differ(
            b.op(OP_BITWISE_AND, t.u32, &[flags, b.uint(abi::F_TASK)]),
            a.c0,
        );
        let merge = b.begin_if(has_task);
        let tasks = self.record(a, record, abi::R_NTASK);
        let offsets = self.record(a, record, abi::R_COUNTS);
        let some = b.select(t.u32, b.less(tasks, a.c1), a.c1, tasks);
        let last = b.sub(some, a.c1);
        b.store(remaining, tasks);
        let (head, body, next, end) = (b.id(), b.id(), b.id(), b.id());
        b.emit(OP_BRANCH, &[head]);
        b.emit(OP_LABEL, &[head]);
        let again = b.less(a.c1, b.load(t.u32, remaining));
        b.emit(OP_LOOP_MERGE, &[end, next, 0]);
        b.emit(OP_BRANCH_CONDITIONAL, &[again, body, end]);
        b.emit(OP_LABEL, &[body]);
        let of = b.load(t.u32, owner);
        let rest = b.load(t.u32, remaining);
        let half = b.op(OP_SHIFT_RIGHT_LOGICAL, t.u32, &[rest, a.c1]);
        let mid = b.add(of, half);
        let mid = b.select(t.u32, b.less(mid, last), mid, last);
        let offset = b.load(t.u32, self.arena(a, b.add(offsets, mid)));
        let reached = b.op(OP_U_LESS_THAN_EQUAL, t.bool, &[offset, flat]);
        b.store(owner, b.select(t.u32, reached, mid, of));
        b.store(remaining, b.sub(rest, half));
        b.emit(OP_BRANCH, &[next]);
        b.emit(OP_LABEL, &[next]);
        b.emit(OP_BRANCH, &[head]);
        b.emit(OP_LABEL, &[end]);
        let of = b.load(t.u32, owner);
        let offset = b.load(t.u32, self.arena(a, b.add(offsets, of)));
        b.store(local, b.sub(flat, offset));
        if self.direct {
            let words = self.record(a, record, abi::R_WT);
            let payloads = self.record(a, record, abi::R_PAYLOAD);
            b.store(a.payload_base, b.add(payloads, b.mul(of, words)));
            b.store(a.payload_words, words);
        }
        b.end_if(merge);
        let own = b.load(t.u32, local);
        if self.s.payload != 0 && !self.direct {
            let of = b.load(t.u32, owner);
            // words past the task's own (or every word without a task) read 0
            let words = self.record(a, record, abi::R_WT);
            let payloads = self.record(a, record, abi::R_PAYLOAD);
            let from = b.add(payloads, b.mul(of, words));
            let local_index = b.load(t.u32, self.s.local_index);
            self.share_payload(local_index, |i| {
                let written = b.op(OP_LOGICAL_AND, t.bool, &[has_task, b.less(i, words)]);
                let at = b.select(t.u32, written, b.add(from, i), a.c0);
                let v = b.load(t.u32, self.arena(a, at));
                b.store(
                    b.chain(a.p_workgroup, self.s.payload, &[i]),
                    b.select(t.u32, written, v, a.c0),
                );
            });
            let [scope, semantics] = barrier;
            b.emit(OP_CONTROL_BARRIER, &[scope, scope, semantics]);
        }
        let place = |base: u32, stride: u32| {
            b.add(
                self.record(a, record, base),
                b.mul(flat, self.record(a, record, stride)),
            )
        };
        let vertices = place(abi::R_VBASE, abi::R_VSTRIDE);
        let primitives = place(abi::R_PBASE, abi::R_PSTRIDE);
        b.store(a.vertex_base, vertices);
        b.store(a.primitive_base, primitives);
        b.store(a.bias, b.div(vertices, b.uint(l.vw)));
        own
    }

    /// OpEmitMeshTasksEXT(count, 1, 1): the payload and the count into the arena (after the program's last barrier, in uniform
    /// control flow).
    fn emit_tasks(&self, a: &Added, emit: u32, t_emit: u32, record_words: u32) {
        let (b, t) = (&self.b, self.b.t);
        let count = b.id();
        b.emit(OP_FUNCTION, &[t.void, emit, 0, t_emit]);
        b.emit(OP_FUNCTION_PARAMETER, &[t.u32, count]);
        b.label();
        let record = self.record_start(a, record_words);
        let task = b.load(t.u32, a.bias);
        let local_index = b.load(t.u32, self.s.local_index);
        if self.s.payload != 0 {
            let payloads = self.record(a, record, abi::R_PAYLOAD);
            let to = b.add(payloads, b.mul(task, b.uint(self.s.layout.payload_words)));
            self.share_payload(local_index, |i| {
                b.store(
                    self.arena(a, b.add(to, i)),
                    b.load(t.u32, b.chain(a.p_workgroup, self.s.payload, &[i])),
                );
            });
        }
        let merge = b.begin_if(b.op(OP_I_EQUAL, t.bool, &[local_index, a.c0]));
        let counts = self.record(a, record, abi::R_COUNTS);
        b.store(self.arena(a, b.add(counts, task)), count);
        b.end_if(merge);
        b.end_function();
    }
}

fn is_chain(op: u32, x: &[u32]) -> bool {
    matches!(op, OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN) && x.len() >= 4
}
