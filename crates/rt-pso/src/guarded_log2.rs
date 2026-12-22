// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A `log2` that only a condition's `exp2` reads takes no negative operand, for Arm's driver.
//!
//! Guest shaders calculate `pow(x, p)` as `exp2(log2(x) * p)`, and the guest's compiler moves the `log2` in front of the
//! branch that decides whether the power is wanted. Where it isn't, `x` may be negative and the `log2` NaN, which the
//! guest drops. Arm's driver (Mali-G615, r44p1) lets that NaN through: Trails in the Sky 1st Chapter's depth of field
//! (`df4a5e5fa248c0bd`) gave NaN for each pixel in focus, and characters drew black. SignedZeroInfNanPreserve and moving
//! the `log2` into the branch change nothing there; `log2(max(x, 0))` does.
//!
//! Only a `log2` whose value, through multiplies, reaches nothing but conditional blocks and an `exp2` in one of them is
//! rewritten. Any other keeps its NaN: a guest may use it (`min(NaN, 1)` is 1, `min(0, 1)` is 0).

use crate::replay::{c_words, to_c};
use std::collections::{HashMap, HashSet};

const OP_EXT_INST_IMPORT: u32 = 11;
const OP_EXT_INST: u32 = 12;
const OP_TYPE_FLOAT: u32 = 22;
const OP_CONSTANT: u32 = 43;
const OP_FUNCTION: u32 = 54;
const OP_FMUL: u32 = 133;
const OP_LOOP_MERGE: u32 = 246;
const OP_SELECTION_MERGE: u32 = 247;
const OP_LABEL: u32 = 248;
const OP_BRANCH: u32 = 249;
const OP_BRANCH_CONDITIONAL: u32 = 250;
const OP_SWITCH: u32 = 251;
const GLSL_EXP2: u32 = 29;
const GLSL_LOG2: u32 = 30;
const GLSL_NMAX: u32 = 80;
/// The Vulkan limit on a module's id bound.
const MAX_BOUND: u32 = 0x3f_ffff;

fn is_glsl(name: &[u32]) -> bool {
    let bytes: Vec<u8> = name.iter().flat_map(|x| x.to_le_bytes()).collect();
    bytes.starts_with(b"GLSL.std.450\0")
}

/// One read of an id: the block, and the result it goes into when that is a multiply or an `exp2`.
#[derive(Clone, Copy)]
struct Use {
    block: u32,
    mul: Option<u32>,
    exp2: bool,
}

#[derive(Default)]
struct Scan {
    glsl: u32,
    f32_type: u32,
    zero: Option<u32>,
    /// Where the first function starts: types and constants go before it.
    functions: usize,
    /// (offset, result, operand, block) of each 32-bit `log2`.
    logs: Vec<(usize, u32, u32, u32)>,
    /// A block and the one that runs after it whatever its branch does.
    next: HashMap<u32, u32>,
    /// `max(x, 0)` results.
    clamped: HashSet<u32>,
}

fn scan(w: &[u32]) -> Option<Scan> {
    let mut s = Scan::default();
    let (mut i, mut block, mut merge) = (5, 0, None);
    while i < w.len() {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if len == 0 || len > w.len() - i {
            return None;
        }
        let a = &w[i + 1..i + len];
        match op {
            OP_EXT_INST_IMPORT if len >= 3 && is_glsl(&a[1..]) => s.glsl = a[0],
            OP_TYPE_FLOAT if len >= 3 && a[1] == 32 => s.f32_type = a[0],
            OP_CONSTANT if len == 4 && a[0] == s.f32_type && a[2] == 0 => s.zero = Some(a[1]),
            OP_FUNCTION if s.functions == 0 => s.functions = i,
            OP_LABEL if len == 2 => (block, merge) = (a[0], None),
            OP_LOOP_MERGE | OP_SELECTION_MERGE if len >= 3 => merge = Some(a[0]),
            OP_BRANCH if len == 2 => {
                s.next.insert(block, merge.unwrap_or(a[0]));
            }
            OP_BRANCH_CONDITIONAL | OP_SWITCH => {
                if let Some(m) = merge {
                    s.next.insert(block, m);
                }
            }
            OP_EXT_INST if len >= 6 && a[2] == s.glsl && a[0] == s.f32_type => match a[3] {
                GLSL_LOG2 if len == 6 => s.logs.push((i, a[1], a[4], block)),
                GLSL_NMAX if len == 7 && s.zero.is_some_and(|z| a[4] == z || a[5] == z) => {
                    s.clamped.insert(a[1]);
                }
                _ => {}
            },
            _ => {}
        }
        i += len;
    }
    (s.glsl != 0 && s.f32_type != 0 && s.functions != 0).then_some(s)
}

/// Every word of a function's instructions that is one of `ids`, as a use (a literal may count as one: that only keeps a
/// `log2` as it is, or adds a use in a block).
fn uses(w: &[u32], s: &Scan, ids: &HashSet<u32>, out: &mut HashMap<u32, Vec<Use>>) {
    let (mut i, mut block) = (s.functions, 0);
    while i < w.len() {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        let a = &w[i + 1..i + len];
        if op == OP_LABEL && len >= 2 {
            block = a[0];
        }
        let exp2 = op == OP_EXT_INST && len >= 6 && a[2] == s.glsl && a[3] == GLSL_EXP2;
        let mul = (op == OP_FMUL && len == 5).then(|| a[1]);
        // an operation's own type and result are no reads
        let reads = if exp2 {
            &a[4..]
        } else if mul.is_some() {
            &a[2..]
        } else {
            a
        };
        for x in reads.iter().filter(|x| ids.contains(x)) {
            // the instruction that makes the id
            if op == OP_EXT_INST && len >= 3 && a[1] == *x {
                continue;
            }
            out.entry(*x).or_default().push(Use { block, mul, exp2 });
        }
        i += len;
    }
}

/// The multiplies' results, so that a `log2`'s value can be followed through them.
fn multiplies(w: &[u32], s: &Scan) -> HashSet<u32> {
    let (mut ids, mut i) = (HashSet::new(), s.functions);
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if w[i] & 0xffff == OP_FMUL && len == 5 {
            ids.insert(w[i + 2]);
        }
        i += len;
    }
    ids
}

/// Whether the value of the `log2` `id` in `block` is read by an `exp2` in a conditional block, and by nothing that runs
/// whenever `block` does.
fn guarded(id: u32, block: u32, s: &Scan, uses: &HashMap<u32, Vec<Use>>) -> bool {
    let (mut always, mut b) = (HashSet::from([block]), block);
    while let Some(&n) = s.next.get(&b) {
        if !always.insert(n) {
            break;
        }
        b = n;
    }
    let (mut found, mut seen, mut todo) = (false, HashSet::new(), vec![id]);
    while let Some(v) = todo.pop() {
        if !seen.insert(v) {
            continue;
        }
        for u in uses.get(&v).into_iter().flatten() {
            if !always.contains(&u.block) {
                if !u.exp2 {
                    return false;
                }
                found = true;
                continue;
            }
            match u.mul {
                Some(m) => todo.push(m),
                None => return false,
            }
        }
    }
    found
}

/// The module with `log2(max(x, 0))` for each guarded `log2(x)`, and their number, or `None` when there is none (or the
/// words are not a module).
pub fn guarded_log2(w: &[u32]) -> Option<(Vec<u32>, usize)> {
    if w.len() < 5 || w[0] != 0x0723_0203 {
        return None;
    }
    let s = scan(w)?;
    if s.logs.is_empty() {
        return None;
    }
    let mut ids = multiplies(w, &s);
    ids.extend(s.logs.iter().map(|l| l.1));
    let mut reads = HashMap::new();
    uses(w, &s, &ids, &mut reads);
    let sites: Vec<_> = s
        .logs
        .iter()
        .filter(|l| !s.clamped.contains(&l.2) && guarded(l.1, l.3, &s, &reads))
        .collect();
    let mut bound = w[3];
    if sites.is_empty() || bound > MAX_BOUND.saturating_sub(1).saturating_sub(sites.len() as u32) {
        return None;
    }
    let mut id = || {
        bound += 1;
        bound - 1
    };
    let mut out = Vec::new();
    out.try_reserve_exact(w.len() + 4 + 7 * sites.len()).ok()?;
    out.extend_from_slice(&w[..s.functions]);
    let zero = s.zero.unwrap_or_else(|| {
        let z = id();
        out.extend_from_slice(&[(4 << 16) | OP_CONSTANT, s.f32_type, z, 0]);
        z
    });
    let mut from = s.functions;
    for &&(at, _, x, _) in &sites {
        let m = id();
        out.extend_from_slice(&w[from..at]);
        out.extend_from_slice(&[
            (7 << 16) | OP_EXT_INST,
            s.f32_type,
            m,
            s.glsl,
            GLSL_NMAX,
            x,
            zero,
        ]);
        out.extend_from_slice(&w[at..at + 5]);
        out.push(m);
        from = at + 6;
    }
    out.extend_from_slice(&w[from..]);
    out[3] = bound;
    Some((out, sites.len()))
}

/// C ABI of [`guarded_log2()`]. Returns a `malloc`'d module (release with `free`), or null when nothing changed.
///
/// # Safety
/// `w` must be null or point to `nw` readable words. Non-null outputs must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_guarded_log2_alloc(
    w: *const u32,
    nw: usize,
    out_nw: *mut usize,
    out_sites: *mut i32,
) -> *mut u32 {
    // SAFETY: `w` per contract.
    match std::panic::catch_unwind(|| guarded_log2(unsafe { c_words(w, nw) })) {
        Ok(Some((o, sites))) => {
            if !out_sites.is_null() {
                // SAFETY: writable per contract.
                unsafe { *out_sites = i32::try_from(sites).unwrap_or(i32::MAX) };
            }
            // SAFETY: `out_nw` per contract.
            unsafe { to_c(&o, out_nw) }
        }
        _ => core::ptr::null_mut(),
    }
}
