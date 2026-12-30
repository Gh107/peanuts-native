// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A vertex shader that selects the layer or the viewport it draws into, on a device without
//! `VK_EXT_shader_viewport_index_layer` (rt-gpu-hal `vertex_layer.rs` has the why).
//!
//! [`core`] asks for it as Vulkan 1.2 does. Where the vertex stage cannot do it at all, [`handed_on`] makes the two outputs
//! plain ones and [`geometry`] makes the geometry shader that takes them: it hands each primitive on as it is.

use crate::spv::*;
use rt_gpu_hal::VertexLayer;
use std::collections::{HashMap, HashSet};

const CAP_GEOMETRY: u32 = 2;
const CAP_GEOMETRY_POINT_SIZE: u32 = 24;
const CAP_CULL_DISTANCE: u32 = 33;
const CAP_MULTI_VIEWPORT: u32 = 57;
const CAP_SHADER_LAYER: u32 = 69;
const CAP_SHADER_VIEWPORT_INDEX: u32 = 70;
const CAP_VIEWPORT_INDEX_LAYER: u32 = 5254;
const EXTENSION: &[u8] = b"SPV_EXT_shader_viewport_index_layer\0";
const SPV_VERSION_1_4: u32 = 0x0001_0400;
const SPV_VERSION_1_5: u32 = 0x0001_0500;
const BI_CULL_DISTANCE: u32 = 4;
const BI_LAYER: u32 = 9;
const BI_VIEWPORT_INDEX: u32 = 10;

type Instruction<'a> = (u32, &'a [u32]);

/// Every instruction with its operands; `None`: these are no module's words.
fn instructions(w: &[u32]) -> Option<Vec<Instruction<'_>>> {
    let (head, mut rest) = w.split_at_checked(5)?;
    if head[0] != SPV_MAGIC {
        return None;
    }
    let mut all = Vec::new();
    while let Some(first) = rest.first() {
        let (this, next) = rest.split_at_checked((first >> 16) as usize)?;
        all.push((first & 0xffff, this.get(1..)?));
        rest = next;
    }
    Some(all)
}

pub(crate) fn put(o: &mut Vec<u32>, op: u32, a: &[u32]) {
    o.push((a.len() as u32 + 1) << 16 | op);
    o.extend_from_slice(a);
}

fn is_extension(op: u32, a: &[u32]) -> bool {
    let bytes = a.iter().flat_map(|x| x.to_le_bytes());
    op == OP_EXTENSION && bytes.take(EXTENSION.len()).eq(EXTENSION.iter().copied())
}

/// What a module asks the extension for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selects {
    pub layer: bool,
    pub viewport: bool,
    /// [`core`] can say it another way: a module with a storage buffer as SPIR-V 1.3 still has it (`BufferBlock`) cannot
    /// become one of 1.5. It gets the geometry shader.
    pub core: bool,
}

/// `None`: the module does not use the extension.
pub fn selects(w: &[u32]) -> Option<Selects> {
    let all = instructions(w)?;
    let has = |op, a: &[u32]| all.iter().any(|i| i.0 == op && i.1 == a);
    let decorated = |d: &[u32]| {
        all.iter().any(|(op, a)| {
            *op == OP_DECORATE && a[1..] == *d || *op == OP_MEMBER_DECORATE && a[2..] == *d
        })
    };
    has(OP_CAPABILITY, &[CAP_VIEWPORT_INDEX_LAYER]).then(|| Selects {
        layer: decorated(&[DEC_BUILTIN, BI_LAYER]),
        viewport: decorated(&[DEC_BUILTIN, BI_VIEWPORT_INDEX]),
        core: w[1] >= SPV_VERSION_1_4 || !decorated(&[DEC_BUFFER_BLOCK]),
    })
}

/// The module without the extension, which asks for `capabilities` instead.
pub fn without_extension(w: &[u32], capabilities: &[u32]) -> Option<Vec<u32>> {
    let mut o = w[..5].to_vec();
    for (op, a) in instructions(w)? {
        if op == OP_CAPABILITY && a == [CAP_VIEWPORT_INDEX_LAYER] {
            for c in capabilities {
                put(&mut o, op, &[*c]);
            }
        } else if !is_extension(op, a) {
            put(&mut o, op, a);
        }
    }
    Some(o)
}

/// The module with the capabilities of Vulkan 1.2 (SPIR-V 1.5) for what it selects.
pub fn core(w: &[u32]) -> Option<Vec<u32>> {
    let s = selects(w).filter(|s| s.core)?;
    let mut ask = Vec::new();
    if s.layer {
        ask.push(CAP_SHADER_LAYER);
    }
    if s.viewport {
        ask.push(CAP_SHADER_VIEWPORT_INDEX);
    }
    let w = without_extension(w, &ask)?;
    if w[1] >= SPV_VERSION_1_5 {
        return Some(w);
    }
    // from 1.4 on an entry point names every variable of the module it uses, not only its inputs and outputs
    let all = instructions(&w)?;
    let global = all.iter().take_while(|i| i.0 != OP_FUNCTION);
    let variables: Vec<u32> = global
        .filter(|i| i.0 == OP_VARIABLE)
        .map(|(_, a)| a[1])
        .collect();
    let mut o = w[..5].to_vec();
    o[1] = SPV_VERSION_1_5;
    for (op, a) in all {
        if op != OP_ENTRY_POINT {
            put(&mut o, op, a);
            continue;
        }
        let named: HashSet<u32> = a[interface(a)..].iter().copied().collect();
        let mut a = a.to_vec();
        a.extend(variables.iter().filter(|v| !named.contains(v)));
        put(&mut o, op, &a);
    }
    Some(o)
}

/// Where the variables of an `OpEntryPoint` begin: behind its name.
pub(crate) fn interface(a: &[u32]) -> usize {
    let ends = |x: &u32| x.to_le_bytes().contains(&0);
    a.iter().skip(2).position(ends).map_or(a.len(), |i| i + 3)
}

/// A module's declarations, by id.
pub(crate) struct Module<'a> {
    pub all: Vec<Instruction<'a>>,
    made: HashMap<u32, Instruction<'a>>,
}

impl<'a> Module<'a> {
    pub fn new(w: &'a [u32]) -> Option<Self> {
        let all = instructions(w)?;
        let global = all.iter().take_while(|i| i.0 != OP_FUNCTION);
        let made = global.filter_map(|(op, a)| {
            let id = match *op {
                OP_TYPE_VOID..=OP_TYPE_POINTER => a.first(),
                OP_CONSTANT_TRUE..=OP_SPEC_CONSTANT_OP | OP_VARIABLE => a.get(1),
                _ => None,
            };
            Some((*id?, (*op, *a)))
        });
        let made = made.collect();
        Some(Self { all, made })
    }

    /// The decorations of `id`, without it.
    pub fn of(&self, id: u32) -> impl Iterator<Item = &'a [u32]> + '_ {
        let mine = move |i: &&Instruction| i.0 == OP_DECORATE && i.1[0] == id;
        self.all.iter().filter(mine).map(|i| &i.1[1..])
    }

    pub fn members(&self, id: u32) -> impl Iterator<Item = &'a [u32]> + '_ {
        let mine = move |i: &&Instruction| i.0 == OP_MEMBER_DECORATE && i.1[0] == id;
        self.all.iter().filter(mine).map(|i| &i.1[1..])
    }

    pub fn decoration(&self, id: u32, d: u32) -> Option<u32> {
        self.of(id)
            .find(|a| a[0] == d)
            .map(|a| a.get(1).copied().unwrap_or(0))
    }

    fn outputs(&self) -> Vec<(u32, u32)> {
        self.variables(SC_OUTPUT)
    }

    /// The variables of a storage class: each and the type it holds.
    pub fn variables(&self, class: u32) -> Vec<(u32, u32)> {
        let global = self.all.iter().take_while(|i| i.0 != OP_FUNCTION);
        global
            .filter(|i| i.0 == OP_VARIABLE && i.1[2] == class)
            .filter_map(|(_, a)| Some((a[1], self.made.get(&a[0])?.1[2])))
            .collect()
    }

    /// The members of the block `v` that something is written to.
    pub fn written(&self, v: u32) -> HashSet<u32> {
        let into = self.all.iter().filter(|i| i.0 == OP_ACCESS_CHAIN);
        let into = into.filter(|(_, a)| a.get(2) == Some(&v));
        into.filter_map(|(_, a)| self.number(*a.get(3)?)).collect()
    }

    fn number(&self, id: u32) -> Option<u32> {
        let (op, a) = self.made.get(&id)?;
        (*op == OP_CONSTANT && a.len() == 3).then(|| a[2])
    }

    /// The locations a type takes.
    fn locations(&self, t: u32) -> Option<u32> {
        let (op, a) = self.made.get(&t)?;
        match *op {
            OP_TYPE_INT | OP_TYPE_FLOAT => Some(1),
            // a vector of 64-bit numbers may take two
            OP_TYPE_VECTOR => {
                let wide = self.made.get(&a[1])?.1[1] == 64 && a[2] > 2;
                Some(1 + u32::from(wide))
            }
            OP_TYPE_MATRIX => Some(self.locations(a[1])? * a[2]),
            OP_TYPE_ARRAY => self.locations(a[1])?.checked_mul(self.number(a[2])?),
            OP_TYPE_STRUCT => a[1..].iter().map(|m| self.locations(*m)).sum(),
            _ => None,
        }
    }

    /// The variables that are the layer and the viewport, and the first locations free for them.
    fn selected(&self) -> Option<[Option<(u32, u32)>; 2]> {
        let mut taken = HashSet::new();
        let outputs = self.outputs();
        for (v, t) in &outputs {
            if let Some(at) = self.decoration(*v, DEC_LOCATION) {
                taken.extend(at..at + self.locations(*t)?);
            }
            for d in self.members(*t).filter(|d| d[1] == DEC_LOCATION) {
                let holds = *self.made.get(t)?.1.get(d[0] as usize + 1)?;
                taken.extend(d[2]..d[2] + self.locations(holds)?);
            }
        }
        let mut free = (0..).filter(|l| !taken.contains(l));
        let mut find = |built_in| {
            let is = |o: &&(u32, u32)| self.decoration(o.0, DEC_BUILTIN) == Some(built_in);
            let v = outputs.iter().find(is)?.0;
            Some((v, free.next()?))
        };
        Some([find(BI_LAYER), find(BI_VIEWPORT_INDEX)])
    }
}

/// The vertex shader with what it selects in plain outputs, for [`geometry`]'s.
pub fn handed_on(w: &[u32]) -> Option<Vec<u32>> {
    selects(w)?;
    let selected = Module::new(w)?.selected()?;
    let w = without_extension(w, &[])?;
    let mut o = w[..5].to_vec();
    for (op, a) in instructions(&w)? {
        let to = selected
            .iter()
            .flatten()
            .find(|(v, _)| op == OP_DECORATE && a[0] == *v && a[1] == DEC_BUILTIN);
        match to {
            Some((v, at)) => put(&mut o, op, &[*v, DEC_LOCATION, *at]),
            None => put(&mut o, op, a),
        }
    }
    Some(o)
}

/// Builds a module: what it has declared, and the ids of another module's types in it.
#[derive(Default)]
pub(crate) struct Build {
    pub bound: u32,
    pub marks: Vec<u32>,
    pub types: Vec<u32>,
    pub code: Vec<u32>,
    known: HashMap<Vec<u32>, u32>,
    copied: HashMap<u32, u32>,
}

impl Build {
    pub fn id(&mut self) -> u32 {
        self.bound += 1;
        self.bound
    }

    /// The type or constant `op` of `a`, declared once; for a constant `a` begins with its type.
    pub fn declare(&mut self, op: u32, a: &[u32]) -> u32 {
        let key = [&[op], a].concat();
        if let Some(id) = self.known.get(&key) {
            return *id;
        }
        let id = self.id();
        let mut words = a.to_vec();
        words.insert(usize::from(op == OP_CONSTANT), id);
        put(&mut self.types, op, &words);
        self.known.insert(key, id);
        id
    }

    fn int(&mut self) -> u32 {
        self.declare(OP_TYPE_INT, &[32, 1])
    }

    fn number(&mut self, n: u32) -> u32 {
        let int = self.int();
        self.declare(OP_CONSTANT, &[int, n])
    }

    fn pointer(&mut self, class: u32, to: u32) -> u32 {
        self.declare(OP_TYPE_POINTER, &[class, to])
    }

    /// A type of `m` here, with the marks of its members.
    pub fn copy(&mut self, m: &Module, t: u32) -> Option<u32> {
        if let Some(id) = self.copied.get(&t) {
            return Some(*id);
        }
        let (op, a) = *m.made.get(&t)?;
        let id = match op {
            OP_TYPE_INT | OP_TYPE_FLOAT => self.declare(op, &a[1..]),
            OP_TYPE_VECTOR | OP_TYPE_MATRIX => {
                let of = self.copy(m, a[1])?;
                self.declare(op, &[of, a[2]])
            }
            OP_TYPE_ARRAY => {
                let of = self.copy(m, a[1])?;
                let n = self.number(m.number(a[2])?);
                self.declare(op, &[of, n])
            }
            OP_TYPE_STRUCT => {
                let of: Option<Vec<u32>> = a[1..].iter().map(|x| self.copy(m, *x)).collect();
                // not `declare`: two of the same members may be marked differently
                let id = self.id();
                put(&mut self.types, op, &[&[id], of?.as_slice()].concat());
                for d in m.of(t) {
                    put(&mut self.marks, OP_DECORATE, &[&[id], d].concat());
                }
                for d in m.members(t) {
                    put(&mut self.marks, OP_MEMBER_DECORATE, &[&[id], d].concat());
                }
                id
            }
            _ => return None,
        };
        self.copied.insert(t, id);
        Some(id)
    }

    pub fn variable(&mut self, class: u32, holds: u32) -> u32 {
        let pointer = self.pointer(class, holds);
        let id = self.id();
        put(&mut self.types, OP_VARIABLE, &[pointer, id, class]);
        id
    }

    pub fn mark(&mut self, id: u32, d: &[u32]) {
        put(&mut self.marks, OP_DECORATE, &[&[id], d].concat());
    }

    /// `to[path] = from[vertex][path]`
    fn hand_on(&mut self, holds: u32, from: u32, vertex: Option<u32>, to: u32, path: &[u32]) {
        let source = self.reach(SC_INPUT, holds, from, &[vertex.as_slice(), path].concat());
        let target = self.reach(SC_OUTPUT, holds, to, path);
        let value = self.id();
        put(&mut self.code, OP_LOAD, &[holds, value, source]);
        put(&mut self.code, OP_STORE, &[target, value]);
    }

    fn reach(&mut self, class: u32, holds: u32, base: u32, path: &[u32]) -> u32 {
        if path.is_empty() {
            return base;
        }
        let (pointer, id) = (self.pointer(class, holds), self.id());
        let a = [&[pointer, id, base], path].concat();
        put(&mut self.code, OP_ACCESS_CHAIN, &a);
        id
    }
}

/// The geometry shader behind [`handed_on`]'s vertex shader made of the module `w`: it takes primitives of `corners` (1 to
/// 3) and hands each on as it is, into the layer and the viewport the vertex shader chose. What the device `has` not stays
/// behind: without a viewport index all goes into the first one, without a point size points are 1 pixel.
///
/// The library's vertex shaders name a clip distance in every block and never ask for the capability, so it goes by
/// what is written.
pub fn geometry(w: &[u32], corners: u32, has: VertexLayer) -> Option<Vec<u32>> {
    selects(w)?;
    // whether a value of this kind is handed on, and the capability for it
    let needs = |built_in: u32| match built_in {
        BI_POSITION | BI_LAYER => Some(CAP_GEOMETRY),
        BI_VIEWPORT_INDEX => has.viewports.then_some(CAP_MULTI_VIEWPORT),
        BI_POINT_SIZE => (has.point_size && corners == 1).then_some(CAP_GEOMETRY_POINT_SIZE),
        BI_CLIP_DISTANCE => has.clip.then_some(CAP_CLIP_DISTANCE),
        BI_CULL_DISTANCE => has.cull.then_some(CAP_CULL_DISTANCE),
        _ => None,
    };
    let mut ask = vec![1, CAP_GEOMETRY];
    let m = Module::new(w)?;
    let selected = m.selected()?;
    let mut b = Build::default();
    let (main, void) = (b.id(), b.declare(OP_TYPE_VOID, &[]));
    let body = b.declare(OP_TYPE_FUNCTION, &[void]);
    let int = b.int();
    let count = b.number(corners);
    let vertices: Vec<u32> = (0..corners).map(|i| b.number(i)).collect();
    let mut named = Vec::new();
    // (type, input, output, member) of each value that goes from a vertex to the one in its place
    let mut values: Vec<(u32, u32, u32, Vec<u32>)> = Vec::new();
    for (v, t) in m.outputs() {
        let built_in = m.decoration(v, DEC_BUILTIN);
        let chosen = selected.iter().flatten().find(|s| s.0 == v);
        // A block has a type of its own on each side, as GLSL compilers write it: with one for both Arm's r40p0 draws
        // nothing, and no validator says a word
        b.copied.remove(&t);
        let taken = b.copy(&m, t)?;
        b.copied.remove(&t);
        let holds = b.copy(&m, t)?;
        let each = b.declare(OP_TYPE_ARRAY, &[taken, count]);
        if let Some(built_in) = built_in {
            let Some(cap) = needs(built_in) else {
                continue;
            };
            ask.push(cap);
        }
        let (from, to) = (b.variable(SC_INPUT, each), b.variable(SC_OUTPUT, holds));
        named.extend([from, to]);
        for d in m.of(v) {
            // how it is interpolated is the output's
            if chosen.is_none() && matches!(d[0], DEC_LOCATION | DEC_COMPONENT | DEC_BUILTIN) {
                b.mark(from, d);
            }
            b.mark(to, d);
        }
        if let Some((_, at)) = chosen {
            b.mark(from, &[DEC_LOCATION, *at]);
        }
        let (OP_TYPE_STRUCT, members) = *m.made.get(&t)? else {
            values.push((holds, from, to, Vec::new()));
            continue;
        };
        let written = m.written(v);
        for (i, kind) in (0..).zip(&members[1..]) {
            let mut marks = m.members(t).filter(|d| d[0] == i);
            if let Some(d) = marks.find(|d| d[1] == DEC_BUILTIN) {
                let Some(cap) = needs(d[2]).filter(|_| written.contains(&i)) else {
                    continue;
                };
                ask.push(cap);
            }
            let (holds, member) = (b.copy(&m, *kind)?, b.number(i));
            values.push((holds, from, to, vec![member]));
        }
    }
    // a pixel shader's primitive number comes from the geometry shader when there is one
    let (id_in, id_out) = (b.variable(SC_INPUT, int), b.variable(SC_OUTPUT, int));
    named.extend([id_in, id_out]);
    for v in [id_in, id_out] {
        b.mark(v, &[DEC_BUILTIN, BI_PRIMITIVE_ID]);
    }
    for vertex in vertices {
        for (holds, from, to, member) in &values {
            b.hand_on(*holds, *from, Some(vertex), *to, member);
        }
        b.hand_on(int, id_in, None, id_out, &[]);
        put(&mut b.code, OP_EMIT_VERTEX, &[]);
    }
    put(&mut b.code, OP_END_PRIMITIVE, &[]);

    let label = b.id();
    let mut o = vec![SPV_MAGIC, w[1], 0, b.bound + 1, 0];
    ask.sort_unstable();
    ask.dedup();
    for c in ask {
        put(&mut o, OP_CAPABILITY, &[c]);
    }
    put(&mut o, OP_MEMORY_MODEL, &[0, 1]);
    let name = [u32::from_le_bytes(*b"main"), 0];
    let entry = [&[MODEL_GEOMETRY, main], &name[..], &named].concat();
    put(&mut o, OP_ENTRY_POINT, &entry);
    // InputPoints, InputLines, Triangles; OutputPoints, OutputLineStrip, OutputTriangleStrip
    let kind = corners.checked_sub(1).filter(|k| *k < 3)? as usize;
    // and Invocations 1, which Vulkan asks for and spirv-val does not miss
    let (takes, gives) = ([19, 20, 22][kind], [27, 28, 29][kind]);
    let modes: [&[u32]; 4] = [&[takes], &[0, 1], &[gives], &[26, corners]];
    for mode in modes {
        put(&mut o, OP_EXECUTION_MODE, &[&[main], mode].concat());
    }
    o.extend(b.marks);
    o.extend(b.types);
    put(&mut o, OP_FUNCTION, &[void, main, 0, body]);
    put(&mut o, OP_LABEL, &[label]);
    o.extend(b.code);
    put(&mut o, OP_RETURN, &[]);
    put(&mut o, OP_FUNCTION_END, &[]);
    Some(o)
}
