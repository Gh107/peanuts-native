// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A pixel shader's output variables that it reads back, made private: each such variable gets a Private twin that
//! every load, store and access chain of the entry function takes instead, and the twin is copied to the output once,
//! before each return. The shader computes the same values; no output is read any more. The alpha test the packer
//! adds (`spv-passes` `alpha_test`) reads colour 0 back, and Mali's system driver drew Mario vs. Donkey Kong's
//! alpha-tested pixels black with that read in place.
//!
//! A module is left alone (`None`) unless it has one Fragment entry point, reads an Output variable, and uses every
//! such variable only through loads, stores and access chains in the entry function.

use std::collections::{HashMap, HashSet};

const MAGIC: u32 = 0x0723_0203;
const OP_ENTRY_POINT: u32 = 15;
const OP_TYPE_POINTER: u32 = 32;
const OP_FUNCTION: u32 = 54;
const OP_FUNCTION_END: u32 = 56;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_STORE: u32 = 62;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
const OP_RETURN: u32 = 253;
const OP_RETURN_VALUE: u32 = 254;
const SC_OUTPUT: u32 = 3;
const SC_PRIVATE: u32 = 6;
const EXEC_FRAGMENT: u32 = 4;
/// SPIR-V 1.4 and later list every global variable an entry point uses in its interface.
const V1_4: u32 = 0x0001_0400;

fn instructions(w: &[u32]) -> Option<Vec<(usize, usize)>> {
    let mut out = Vec::new();
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if len == 0 || i + len > w.len() {
            return None;
        }
        out.push((i, len));
        i += len;
    }
    Some(out)
}

fn take(bound: &mut u32) -> u32 {
    *bound += 1;
    *bound - 1
}

/// The Private pointer to `pointee`: the module's own, or a new one declared after instruction `decl_k`.
fn private_ptr(
    ptr_of: &mut HashMap<(u32, u32), u32>,
    after: &mut HashMap<usize, Vec<Vec<u32>>>,
    bound: &mut u32,
    pointee: u32,
    decl_k: usize,
) -> u32 {
    if let Some(&id) = ptr_of.get(&(SC_PRIVATE, pointee)) {
        return id;
    }
    let id = take(bound);
    ptr_of.insert((SC_PRIVATE, pointee), id);
    after
        .entry(decl_k)
        .or_default()
        .push(vec![4 << 16 | OP_TYPE_POINTER, id, SC_PRIVATE, pointee]);
    id
}

/// The module with its read-back Output variables made private, or `None` when it has none or is left alone.
pub fn out_local(w: &[u32]) -> Option<Vec<u32>> {
    if w.len() < 5 || w[0] != MAGIC {
        return None;
    }
    let ins = instructions(w)?;
    let op = |k: usize| w[ins[k].0] & 0xffff;
    let word = |k: usize, j: usize| w[ins[k].0 + j];

    // The entry point, the pointer types, the Output variables and the functions
    let mut entry = None;
    let mut entries = 0;
    let mut ptr_decl: HashMap<u32, (u32, u32, usize)> = HashMap::new(); // id -> (class, pointee, index)
    let mut ptr_of: HashMap<(u32, u32), u32> = HashMap::new();
    let mut outs: HashMap<u32, (u32, usize, Option<u32>)> = HashMap::new(); // variable -> (pointer type, index, initializer)
    let mut funcs = Vec::new(); // (function id, first index, end index)
    let mut open = None;
    for (k, &(_, len)) in ins.iter().enumerate() {
        match op(k) {
            OP_ENTRY_POINT if len >= 3 => {
                entries += 1;
                entry = Some((word(k, 1), word(k, 2), k));
            }
            OP_TYPE_POINTER if len == 4 => {
                ptr_decl.insert(word(k, 1), (word(k, 2), word(k, 3), k));
                ptr_of.entry((word(k, 2), word(k, 3))).or_insert(word(k, 1));
            }
            OP_VARIABLE if open.is_none() && len >= 4 && word(k, 3) == SC_OUTPUT => {
                outs.insert(word(k, 2), (word(k, 1), k, (len > 4).then(|| word(k, 4))));
            }
            OP_FUNCTION if len >= 3 => open = Some((word(k, 2), k)),
            OP_FUNCTION_END => {
                let (id, first) = open.take()?;
                funcs.push((id, first, k));
            }
            _ => {}
        }
    }
    let (model, entry_fn, entry_k) = entry?;
    if entries != 1 || model != EXEC_FRAGMENT || outs.is_empty() {
        return None;
    }
    let &(_, ef, ee) = funcs.iter().find(|f| f.0 == entry_fn)?;

    // Pointers into each Output variable (the variable and access chains on it), and how each is used
    let mut root: HashMap<u32, u32> = outs.keys().map(|&v| (v, v)).collect();
    let mut read: HashSet<u32> = HashSet::new();
    let mut chains = Vec::new(); // access chains on an Output variable: (index, root)
    for &(_, first, end) in &funcs {
        for (k, &(s, len)) in ins.iter().enumerate().take(end + 1).skip(first) {
            let o = op(k);
            let in_entry = first == ef;
            let ids = &w[s + 1..s + len];
            let hit = |j: usize| root.get(&w[s + j]).copied();
            match o {
                OP_LOAD if len >= 4 => {
                    if let Some(r) = hit(3) {
                        if !in_entry {
                            return None;
                        }
                        read.insert(r);
                    }
                    if (1..len).any(|j| j != 3 && hit(j).is_some()) {
                        return None;
                    }
                }
                OP_STORE if len >= 3 => {
                    if hit(1).is_some() && !in_entry {
                        return None;
                    }
                    if (2..len).any(|j| hit(j).is_some()) {
                        return None;
                    }
                }
                OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN if len >= 4 => {
                    if (4..len).any(|j| hit(j).is_some()) || hit(1).is_some() {
                        return None;
                    }
                    if let Some(r) = hit(3) {
                        if !in_entry || !ptr_decl.contains_key(&word(k, 1)) {
                            return None;
                        }
                        root.insert(word(k, 2), r);
                        chains.push((k, r));
                    }
                }
                _ => {
                    if ids.iter().any(|x| root.contains_key(x)) {
                        return None;
                    }
                }
            }
        }
    }
    if read.is_empty() {
        return None;
    }
    let mut vars: Vec<u32> = read.into_iter().collect();
    vars.sort_unstable();

    // New ids: a Private pointer for each pointee needed, a twin for each read variable
    let mut bound = w[3];
    let mut after: HashMap<usize, Vec<Vec<u32>>> = HashMap::new();
    let mut twin: HashMap<u32, (u32, u32)> = HashMap::new(); // variable -> (twin, pointee)
    for &v in &vars {
        let (pt, vk, init) = outs[&v];
        let &(_, pointee, pk) = ptr_decl.get(&pt)?;
        // (an existing Private pointer declared after the variable cannot type its twin there)
        if ptr_of
            .get(&(SC_PRIVATE, pointee))
            .and_then(|id| ptr_decl.get(id))
            .is_some_and(|d| d.2 > vk)
        {
            return None;
        }
        let pp = private_ptr(&mut ptr_of, &mut after, &mut bound, pointee, pk);
        let t = take(&mut bound);
        // the output's initializer (a constant declared before it) starts the twin
        let mut var = vec![4 << 16 | OP_VARIABLE, pp, t, SC_PRIVATE];
        if let Some(c) = init {
            var.push(c);
            var[0] = 5 << 16 | OP_VARIABLE;
        }
        after.entry(vk).or_default().push(var);
        twin.insert(v, (t, pointee));
    }
    let mut chain_type: HashMap<usize, u32> = HashMap::new();
    for &(k, r) in &chains {
        if !twin.contains_key(&r) {
            continue;
        }
        let &(_, pointee, pk) = ptr_decl.get(&word(k, 1))?;
        chain_type.insert(
            k,
            private_ptr(&mut ptr_of, &mut after, &mut bound, pointee, pk),
        );
    }

    // The module, rewritten
    let mut out = Vec::with_capacity(w.len() + 16 * vars.len());
    out.extend_from_slice(&w[..5]);
    for (k, &(s, len)) in ins.iter().enumerate() {
        let mut x = w[s..s + len].to_vec();
        let o = op(k);
        if k == entry_k && w[1] >= V1_4 {
            x.extend(vars.iter().map(|v| twin[v].0));
            x[0] = (x.len() as u32) << 16 | OP_ENTRY_POINT;
        }
        if (ef..=ee).contains(&k) {
            match o {
                OP_LOAD => {
                    if let Some(&(t, _)) = twin.get(&x[3]) {
                        x[3] = t;
                    }
                }
                OP_STORE => {
                    if let Some(&(t, _)) = twin.get(&x[1]) {
                        x[1] = t;
                    }
                }
                OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN => {
                    if let Some(&pp) = chain_type.get(&k) {
                        x[1] = pp;
                        if let Some(&(t, _)) = twin.get(&x[3]) {
                            x[3] = t;
                        }
                    }
                }
                OP_RETURN | OP_RETURN_VALUE => {
                    for v in &vars {
                        let (t, pointee) = twin[v];
                        let val = take(&mut bound);
                        out.extend_from_slice(&[4 << 16 | OP_LOAD, pointee, val, t]);
                        out.extend_from_slice(&[3 << 16 | OP_STORE, *v, val]);
                    }
                }
                _ => {}
            }
        }
        out.extend_from_slice(&x);
        for extra in after.get(&k).into_iter().flatten() {
            out.extend_from_slice(extra);
        }
    }
    out[3] = bound;
    Some(out)
}
