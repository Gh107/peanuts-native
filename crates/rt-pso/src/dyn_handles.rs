// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Where the handles of a shader's dynamic texture arrays come from, read from its translated module.
//!
//! Ryujinx's fallback for a buffer-texture handle it cannot trace to one slot is a 32-entry array of buffer textures and
//! one of samplers (`<stage>_tb_cb0_40000000`, `<stage>_s_cb0_40000000`: DMSH_VK_KIND_TEX_DYN / SAMP_DYN), indexed by the
//! handle's texture ID (low 20 bits) and sampler ID (high 12), capped at 31. The replay binds slot k at element k and
//! fills that shader's c2 handle tables with slot indices (vka_bind.c), so the shader's own arithmetic lands on the slot
//! it read, which is right only when every handle that reaches those indices was read from c2's texture or sampler
//! tables. A handle from the game's own uniform or storage buffers would index the array by its real texture ID instead.
//! The profile key `tex_dyn_slots` used to say so per game; this proves it per shader.
//!
//! The proof follows each index of the arrays back through the module: integer moves and bit operations, selects, phis,
//! GLSL min / max / clamp, and the translator's function-local registers (the stores that can reach each load, path by
//! path). A path whose branch contradicts a condition the use itself is under is left out, for conditions computed
//! outside every loop (Unreal's particle vertex factories keep the handle register live on paths where the read does not
//! run, holding other values). Each source must be a constant or a load of a c2 word at a constant offset inside the
//! texture (0x20-0x11f), separate texture or separate sampler table (0x168-0x967), at a handle word (offset a multiple of
//! 8). Anything else is not proven: the shader stays refused.

use std::collections::{HashMap, HashSet};

/// Conditions kept per path (more are dropped: fewer paths left out, never a wrong one).
const FACTS: usize = 8;
/// Steps per module before it is given up as not proven.
const BUDGET: u64 = 4_000_000;
/// Nesting of the value walk.
const DEPTH: u32 = 400;

const OP_FUNCTION_END: u32 = 56;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_STORE: u32 = 62;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
const OP_DECORATE: u32 = 71;
const OP_LOGICAL_NOT: u32 = 168;
const OP_LABEL: u32 = 248;
/// Storage classes of a register.
const PRIVATE: u32 = 6;
const FUNCTION: u32 = 7;

/// Conditions known on a path: `id << 1 | polarity`, sorted.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Facts {
    n: u8,
    f: [u32; FACTS],
}

impl Facts {
    fn list(&self) -> &[u32] {
        &self.f[..usize::from(self.n)]
    }

    fn has(&self, x: u32) -> bool {
        self.list().contains(&x)
    }

    fn with(mut self, x: u32) -> Self {
        if !self.has(x) && usize::from(self.n) < FACTS {
            self.f[usize::from(self.n)] = x;
            self.n += 1;
            self.f[..usize::from(self.n)].sort_unstable();
        }
        self
    }

    fn meet(&self, other: &Self) -> Self {
        let both = self.list().iter().filter(|x| other.has(**x));
        both.fold(Self::default(), |f, x| f.with(*x))
    }

    fn hash(&self) -> u64 {
        self.list().iter().fold(1_469_598_103_934_665_603, |h, x| {
            (h ^ u64::from(*x)).wrapping_mul(1_099_511_628_211)
        })
    }
}

/// A branch from block `from` (its label) to `to`; `cond` 0: taken always.
#[derive(Clone, Copy)]
struct Edge {
    to: u32,
    from: u32,
    cond: u32,
    pol: bool,
}

struct Walk<'a> {
    /// Every instruction, its head word first.
    ins: Vec<&'a [u32]>,
    /// By ID: the instruction defining it, the storage class of a variable, whether an access chain takes it apart (not
    /// a plain register then), and whether a loop defines it (its value can differ between iterations: no condition is
    /// taken from it).
    def: Vec<Option<u32>>,
    storage: Vec<Option<u32>>,
    apart: Vec<bool>,
    varies: Vec<bool>,
    /// By instruction: its block. By block: its first and last instruction, the edges in, and the conditions true on
    /// every path into it (`None`: not reached yet).
    block_of: Vec<Option<u32>>,
    blocks: Vec<(u32, u32)>,
    before: Vec<Vec<Edge>>,
    must: Vec<Option<Facts>>,
    block: HashMap<u32, u32>,
    /// Values already walked under their conditions; one in progress counts as proven: the cycle adds no source.
    seen: HashMap<u64, bool>,
    c2: Option<u32>,
    steps: u64,
    refused: Option<String>,
    /// The c2 bytes the indices read, the first 16.
    offsets: Vec<u32>,
}

/// What [`prove`] found in a module it could read.
#[derive(Debug, PartialEq, Eq)]
pub struct Proof {
    /// Why not every handle comes from c2's tables; `None`: proven.
    pub refused: Option<String>,
    /// The accesses of the arrays checked.
    pub sites: usize,
    /// The c2 bytes they read, the first 16.
    pub offsets: Vec<u32>,
}

/// The instructions whose result ID is their second operand, as far as the walk can meet them.
fn has_result(op: u32) -> bool {
    matches!(op,
        1 | 12 | 41..=44 | 46 | 55 | 57 | 59 | 61 | 65 | 66 | 77..=83 | 86 | 87 | 95 | 96 | 100 | 101 | 109..=124
        | 126..=157 | 164..=191 | 194..=205 | 227..=242 | 245)
}

impl Walk<'_> {
    fn op(&self, i: u32) -> u32 {
        self.ins[i as usize][0] & 0xffff
    }

    /// Operand `k` of instruction `i`, 0 (no ID) past its end.
    fn arg(&self, i: u32, k: usize) -> u32 {
        self.ins[i as usize].get(k + 1).copied().unwrap_or(0)
    }

    fn args(&self, i: u32) -> usize {
        self.ins[i as usize].len() - 1
    }

    fn defined(&self, id: u32) -> Option<u32> {
        *self.def.get(id as usize)?
    }

    fn no(&mut self, why: String) -> bool {
        self.refused.get_or_insert(why);
        false
    }

    fn step(&mut self) -> bool {
        self.steps += 1;
        self.steps <= BUDGET || self.no(format!("more than {BUDGET} steps"))
    }

    /// A condition as a fact, through OpLogicalNot; `None` when it is taken from a loop (not usable).
    fn fact(&self, mut cond: u32, mut pol: bool) -> Option<u32> {
        for _ in 0..64 {
            let Some(i) = self.defined(cond).filter(|i| self.op(*i) == OP_LOGICAL_NOT) else {
                break;
            };
            cond = self.arg(i, 2);
            pol = !pol;
        }
        let usable = cond != 0 && !*self.varies.get(cond as usize)?;
        usable.then_some(cond << 1 | u32::from(pol))
    }

    fn edge_fact(&self, e: &Edge) -> Option<u32> {
        if e.cond == 0 {
            None
        } else {
            self.fact(e.cond, e.pol)
        }
    }

    /// The blocks before `b` a path under `facts` can come from, with what it then knows.
    fn paths_into(&self, b: u32, facts: Facts, paths: &mut Vec<(u32, Facts)>) {
        for e in &self.before[b as usize] {
            let fact = self.edge_fact(e);
            if fact.is_some_and(|f| facts.has(f ^ 1)) {
                continue;
            }
            paths.push((self.block[&e.from], fact.map_or(facts, |f| facts.with(f))));
        }
    }

    /// The last store to register `var` among `from..to`.
    fn stored(&self, var: u32, from: u32, to: u32) -> Option<u32> {
        let store = |i: &u32| self.op(*i) == OP_STORE && self.arg(*i, 0) == var;
        (from..to).rev().find(store).map(|i| self.arg(i, 1))
    }

    /// The values the stores to register `var` can leave for a load at instruction `at` (in block `b`), on the paths
    /// `facts` allows: each checked with [`Self::source`].
    fn reaching(&mut self, var: u32, b: u32, at: u32, facts: Facts, depth: u32) -> bool {
        if let Some(v) = self.stored(var, self.blocks[b as usize].0, at) {
            return self.source(v, facts, depth + 1);
        }
        let mut paths = Vec::new();
        let mut seen = HashSet::new();
        let mut ok = true;
        self.paths_into(b, facts, &mut paths);
        while ok && self.refused.is_none() {
            let Some((b, mut f)) = paths.pop() else { break };
            if !self.step() {
                return false;
            }
            if let Some(must) = self.must[b as usize] {
                // a block every path into which contradicts the use's conditions is never on its way; its own conditions
                // hold from there up
                if must.list().iter().any(|x| f.has(x ^ 1)) {
                    continue;
                }
                f = must.list().iter().fold(f, |f, x| f.with(*x));
            }
            if !seen.insert((u64::from(b) << 40 ^ f.hash()) | 1) {
                continue;
            }
            let (first, last) = self.blocks[b as usize];
            if let Some(v) = self.stored(var, first, last + 1) {
                ok = self.source(v, f, depth + 1);
            } else {
                self.paths_into(b, f, &mut paths); // (at the function's entry: the register's initial value, no source)
            }
        }
        ok && self.refused.is_none()
    }

    fn constant(&self, id: u32) -> Option<u32> {
        let i = self.defined(id)?;
        (self.op(i) == 43 && self.args(i) >= 3).then(|| self.arg(i, 2))
    }

    /// Whether value `id` comes only from constants and c2's handle tables, where `facts` hold.
    fn source(&mut self, id: u32, facts: Facts, depth: u32) -> bool {
        if self.refused.is_some() {
            return false;
        }
        if depth > DEPTH {
            return self.no(format!("a value nested deeper than {DEPTH}"));
        }
        if !self.step() {
            return false;
        }
        let Some(i) = self.defined(id) else {
            return self.no(format!("id {id} has no definition"));
        };
        let op = self.op(i);
        if matches!(op, 1 | 41..=44 | 46) {
            return true; // undefined, or a constant: no source
        }
        let key = (u64::from(id) << 32 ^ facts.hash()) | 1;
        if let Some(known) = self.seen.get(&key) {
            return *known;
        }
        self.seen.insert(key, true);
        let ok = self.source_of(i, op, id, facts, depth);
        self.seen.insert(key, ok);
        ok
    }

    fn source_of(&mut self, i: u32, op: u32, id: u32, facts: Facts, depth: u32) -> bool {
        let all = |w: &mut Self, k: std::ops::Range<usize>| {
            k.into_iter()
                .all(|k| w.source(w.arg(i, k), facts, depth + 1))
        };
        match op {
            // OpCopyObject, OpUConvert, OpSConvert, OpBitcast
            83 | 113 | 114 | 124 => all(self, 2..3),
            // OpIAdd, the shifts, OpBitwiseOr / Xor / And
            128 | 194..=199 => all(self, 2..4),
            // OpBitFieldSExtract / UExtract
            201 | 202 => all(self, 2..5),
            // OpSelect: each side on the condition that picks it
            169 => {
                let c = self.fact(self.arg(i, 2), true);
                [(3, 0), (4, 1)].into_iter().all(|(k, other)| {
                    let taken = c.map(|c| c ^ other);
                    taken.is_some_and(|t| facts.has(t ^ 1)) || {
                        let f = taken.map_or(facts, |t| facts.with(t));
                        self.source(self.arg(i, k), f, depth + 1)
                    }
                })
            }
            // OpPhi: each input on the edge it comes by
            245 => {
                let end = self.args(i);
                (2..end).step_by(2).filter(|k| k + 1 < end).all(|k| {
                    let from = self.arg(i, k + 1);
                    let fact = self.block_of[i as usize]
                        .and_then(|b| self.before[b as usize].iter().find(|e| e.from == from))
                        .and_then(|e| self.edge_fact(e));
                    fact.is_some_and(|f| facts.has(f ^ 1)) || {
                        let f = fact.map_or(facts, |f| facts.with(f));
                        self.source(self.arg(i, k), f, depth + 1)
                    }
                })
            }
            // GLSL.std.450 UMin, SMin, UMax, SMax, UClamp, SClamp: each operand's source
            12 => match self.arg(i, 3) {
                38 | 39 | 41 | 42 | 44 | 45 => {
                    let end = self.args(i);
                    all(self, 4..end)
                }
                x => self.no(format!("GLSL.std.450 instruction {x}")),
            },
            OP_LOAD => self.loaded(i, id, facts, depth),
            _ => self.no(format!("SPIR-V instruction {op} on the way to the index")),
        }
    }

    fn loaded(&mut self, i: u32, id: u32, facts: Facts, depth: u32) -> bool {
        let p = self.arg(i, 2);
        let class = self.storage.get(p as usize).copied().flatten();
        if matches!(class, Some(FUNCTION | PRIVATE)) {
            if self.apart[p as usize] {
                return self.no(format!("a register {p} taken apart by an access chain"));
            }
            return match self.block_of[i as usize] {
                Some(b) => self.reaching(p, b, i, facts, depth),
                None => self.no(format!("load {id} outside a block")),
            };
        }
        let chain = self.defined(p).filter(|c| {
            matches!(self.op(*c), OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN)
                && self.c2.is_some_and(|v| v == self.arg(*c, 2))
        });
        let Some(c) = chain else {
            return self.no(format!("a load of id {p}, not a c2 word"));
        };
        let word = |k| self.constant(self.arg(c, k));
        let (3, Some(0), Some(row), Some(part @ 0..=3)) =
            (self.args(c) - 3, word(3), word(4), word(5))
        else {
            return self.no(format!("a c2 word at a computed offset (load {id})"));
        };
        let at = row.wrapping_mul(16).wrapping_add(part * 4);
        if self.offsets.len() < 16 && !self.offsets.contains(&at) {
            self.offsets.push(at);
        }
        if at % 8 != 0 || !matches!(at, 0x20..0x120 | 0x168..0x968) {
            return self.no(format!(
                "c2 byte {}, outside its handle tables",
                crate::module::hex(at.into())
            ));
        }
        true
    }

    /// The blocks inside a loop: those between a back edge's source and its header (SPIR-V lists a block before the
    /// blocks it dominates). What they define can change per iteration.
    fn mark_loops(&mut self) {
        let mut inside = vec![false; self.blocks.len()];
        for (head, edges) in self.before.iter().enumerate() {
            for e in edges {
                let from = self.block[&e.from] as usize;
                if head > from {
                    continue; // a forward edge
                }
                let mut mark = vec![false; self.blocks.len()];
                (mark[head], inside[head]) = (true, true);
                let mut open = vec![from];
                while let Some(b) = open.pop() {
                    if std::mem::replace(&mut mark[b], true) {
                        continue;
                    }
                    inside[b] = true;
                    open.extend(self.before[b].iter().map(|e| self.block[&e.from] as usize));
                }
            }
        }
        for (i, b) in self.block_of.iter().enumerate() {
            let id = self.ins[i].get(2).copied().unwrap_or(0) as usize;
            if b.is_some_and(|b| inside[b as usize])
                && self.def.get(id).is_some_and(|d| *d == Some(i as u32))
            {
                self.varies[id] = true;
            }
        }
    }

    /// The conditions true on every path into each block: forward, what the edges in agree on.
    fn spread(&mut self) {
        for (must, before) in self.must.iter_mut().zip(&self.before) {
            if before.is_empty() {
                *must = Some(Facts::default());
            }
        }
        for _ in 0..64 {
            let mut changed = false;
            for b in 0..self.blocks.len() {
                let mut all: Option<Facts> = None;
                for e in &self.before[b] {
                    let Some(f) = self.must[self.block[&e.from] as usize] else {
                        continue;
                    };
                    let f = self.edge_fact(e).map_or(f, |x| f.with(x));
                    all = Some(all.map_or(f, |a| a.meet(&f)));
                }
                if all.is_some() && self.must[b] != all {
                    self.must[b] = all;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }
}

/// Whether every index of the arrays at set 0 bindings `arrays` comes only from c2's handle tables. `c2`: the c2 uniform
/// block's set 0 binding, if the shader has one. `Err`: the words are no module this can read.
pub fn prove(w: &[u32], c2: Option<u32>, arrays: &[u32]) -> Result<Proof, String> {
    if w.len() < 5 || w[0] != 0x0723_0203 || w[3] == 0 || w[3] > 1 << 22 {
        return Err("not a SPIR-V module".into());
    }
    let bound = w[3] as usize;
    let ins: Vec<&[u32]> = crate::operands::instructions(&w[5..]).collect();
    if ins.iter().any(|i| i.is_empty()) {
        return Err("a truncated instruction".into());
    }
    let mut binding: HashMap<u32, u32> = HashMap::new();
    let mut other_set: HashSet<u32> = HashSet::new();
    let mut edges: Vec<Edge> = Vec::new();
    let mut d = Walk {
        def: vec![None; bound],
        storage: vec![None; bound],
        apart: vec![false; bound],
        varies: vec![false; bound],
        block_of: Vec::with_capacity(ins.len()),
        blocks: Vec::new(),
        before: Vec::new(),
        must: Vec::new(),
        block: HashMap::new(),
        seen: HashMap::new(),
        c2: None,
        steps: 0,
        refused: None,
        offsets: Vec::new(),
        ins,
    };
    let (mut current, mut label) = (None, 0);
    for i in 0..d.ins.len() as u32 {
        let (op, a) = (d.op(i), &d.ins[i as usize][1..]);
        let known = |id: u32| (id as usize) < bound;
        match (op, a) {
            (OP_DECORATE, [id, 33, b, ..]) if known(*id) => _ = binding.insert(*id, *b),
            (OP_DECORATE, [id, 34, s, ..]) if known(*id) => {
                if *s as i32 > 0 {
                    other_set.insert(*id)
                } else {
                    other_set.remove(id)
                };
            }
            (OP_LABEL, [id, ..]) if known(*id) => {
                current = Some(d.blocks.len() as u32);
                d.block.insert(*id, d.blocks.len() as u32);
                d.blocks.push((i, i));
                label = *id;
            }
            (OP_FUNCTION_END, _) => current = None,
            (OP_VARIABLE, [_, id, class, ..]) if known(*id) => {
                d.storage[*id as usize] = Some(*class)
            }
            (OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN, [_, _, base, ..]) if known(*base) => {
                d.apart[*base as usize] = true; // only a register's matters (the class is checked at the load)
            }
            _ => {}
        }
        d.block_of.push(current);
        if let Some(b) = current {
            d.blocks[b as usize].1 = i;
            let mut edge = |to, cond, pol| {
                edges.push(Edge {
                    to,
                    from: label,
                    cond,
                    pol,
                });
            };
            match (op, a) {
                (249, [to, ..]) => edge(*to, 0, false),
                (250, [_, yes, no, ..]) if yes == no => edge(*yes, 0, false),
                (250, [cond, yes, no, ..]) => {
                    edge(*yes, *cond, true);
                    edge(*no, *cond, false);
                }
                // OpSwitch: no condition kept
                (251, [_, default, cases @ ..]) => {
                    edge(*default, 0, false);
                    cases.chunks_exact(2).for_each(|c| edge(c[1], 0, false));
                }
                _ => {}
            }
        }
        if has_result(op)
            && let Some(def) = a.get(1).and_then(|id| d.def.get_mut(*id as usize))
        {
            def.get_or_insert(i);
        }
    }
    d.before = vec![Vec::new(); d.blocks.len()];
    d.must = vec![None; d.blocks.len()];
    for e in edges.iter().filter(|e| d.block.contains_key(&e.from)) {
        if let Some(to) = d.block.get(&e.to) {
            d.before[*to as usize].push(*e);
        }
    }
    d.mark_loops();
    d.spread();
    // the variables: c2 and the arrays
    let bound_at = |id: u32| binding.get(&id).filter(|_| !other_set.contains(&id));
    let variable = |d: &Walk, id: u32| d.storage.get(id as usize).is_some_and(|s| s.is_some());
    d.c2 = (0..bound as u32)
        .rev()
        .find(|id| c2.is_some() && variable(&d, *id) && bound_at(*id) == c2.as_ref());
    let mut sites = 0;
    for i in 0..d.ins.len() as u32 {
        if d.refused.is_some() {
            break;
        }
        let base = d.arg(i, 2);
        if !matches!(d.op(i), OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN)
            || !variable(&d, base)
            || !bound_at(base).is_some_and(|b| arrays.contains(b))
        {
            continue;
        }
        sites += 1;
        let facts = d.block_of[i as usize]
            .and_then(|b| d.must[b as usize])
            .unwrap_or_default();
        let proven = (3..d.args(i)).all(|k| d.source(d.arg(i, k), facts, 0));
        if !proven {
            d.no("not proven".into());
        }
    }
    Ok(Proof {
        refused: d.refused,
        sites,
        offsets: d.offsets,
    })
}
