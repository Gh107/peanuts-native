// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The position output made `Invariant` (`DM_VK_POS_INVARIANT`).
//!
//! Vulkan promises the same position from the same vertex shader in two pipelines only when the position is
//! decorated `Invariant`; without it a driver may compile each pipeline's copy its own way. Games draw a depth-only
//! pass and then a colour pass of the same geometry whose depth test (`EQUAL`, or `GREATER` for a silhouette behind
//! walls) needs both to give the same depth to the last bit: Mali's system driver gave them depths a bit apart (Mario
//! vs. Donkey Kong's Mario, door and key drawn black at random). Every `BuiltIn Position`, as a variable or a block
//! member, gets `Invariant` next to that decoration; an input one (a later stage's `gl_in`) gets it too, which
//! changes nothing there (GLSL's rule for invariant inputs).

use core::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::PnPsoModuleInfo;

const OP_DECORATE: u32 = 71;
const OP_MEMBER_DECORATE: u32 = 72;
const DEC_BUILTIN: u32 = 11;
const DEC_INVARIANT: u32 = 18;
const BI_POSITION: u32 = 0;

static INVARIANT_MADE: AtomicU64 = AtomicU64::new(0);
static PRECISE_MADE: AtomicU64 = AtomicU64::new(0);

/// Counts one more module in `made`; the log says how many at each power of two.
fn count(made: &AtomicU64, what: &str) {
    let n = made.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        use std::io::Write as _;
        let line = format!("[dm] shader: {n} vertex modules made {what}\n");
        let _ = std::io::stderr().write_all(line.as_bytes());
    }
}

/// The vertex-pipeline rewrites that are on for a module about to be made: [`pos_invariant`]
/// (`DM_VK_POS_INVARIANT`), then [`crate::precise_pos`] (`DM_VK_PRECISE_POS`), each counted in the log. `None` when
/// none is on or none changes the module.
pub(crate) fn vertex_made(w: &[u32]) -> Option<Vec<u32>> {
    use crate::relay_cache::{POS_INVARIANT, PRECISE_POS, vertex_rewrites};
    let on = vertex_rewrites();
    if on == 0 {
        return None;
    }
    let run = |f: fn(&[u32]) -> Option<Vec<u32>>, w: &[u32]| std::panic::catch_unwind(|| f(w)).ok().flatten();
    let inv = if on & POS_INVARIANT != 0 { run(pos_invariant, w) } else { None };
    let pre = if on & PRECISE_POS != 0 { run(crate::precise_pos, inv.as_deref().unwrap_or(w)) } else { None };
    if inv.is_some() {
        count(&INVARIANT_MADE, "position-invariant (DM_VK_POS_INVARIANT)");
    }
    if pre.is_some() {
        count(&PRECISE_MADE, "with their float arithmetic NoContraction (DM_VK_PRECISE_POS)");
    }
    pre.or(inv)
}

/// The driver's vkCreateShaderModule (or the next hook under it), as the module hook passes it on.
pub type PnPsoCsmFn = unsafe extern "C" fn(*mut c_void, *const c_void, *const c_void, *mut c_void) -> i32;

/// C ABI for the module hook's modules that skip the pool feedback's rewrite: `next(d, ci, a, m)`, with `ci`'s words
/// given the vertex-pipeline rewrites that are on first ([`pos_invariant`], [`crate::precise_pos`]); returns
/// `next`'s result.
///
/// # Safety
/// The arguments are those of vkCreateShaderModule and `next` must be it; `ci` must be null or point to a readable
/// `PnPsoModuleInfo` (a `VkShaderModuleCreateInfo`) whose `p_code` is null or points to `code_size` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_pos_csm(
    next: PnPsoCsmFn,
    d: *mut c_void,
    ci: *const c_void,
    a: *const c_void,
    m: *mut c_void,
) -> i32 {
    if crate::relay_cache::vertex_rewrites() == 0 || ci.is_null() {
        // SAFETY: the caller's own arguments.
        return unsafe { next(d, ci, a, m) };
    }
    // SAFETY: non-null and readable per contract.
    let c = unsafe { *ci.cast::<PnPsoModuleInfo>() };
    let inv = if c.p_code.is_null() || c.code_size < 20 {
        None
    } else {
        // SAFETY: `code_size` readable bytes per contract.
        vertex_made(unsafe { core::slice::from_raw_parts(c.p_code, c.code_size / 4) })
    };
    let Some(w) = inv else {
        // SAFETY: as above.
        return unsafe { next(d, ci, a, m) };
    };
    let c2 = PnPsoModuleInfo { code_size: w.len() * 4, p_code: w.as_ptr(), ..c };
    // SAFETY: `c2` is `ci` with its words replaced, live for the call.
    unsafe { next(d, std::ptr::from_ref(&c2).cast(), a, m) }
}

/// The module with every `BuiltIn Position` also decorated `Invariant`, or `None` when it has none without it or
/// the words are not a module.
pub fn pos_invariant(w: &[u32]) -> Option<Vec<u32>> {
    if w.len() < 5 || w[0] != 0x0723_0203 {
        return None;
    }
    let mut at: Vec<(usize, Vec<u32>)> = Vec::new(); // after the instruction ending at word .0, the instruction .1
    let mut have: Vec<Vec<u32>> = Vec::new(); // the targets already invariant: [id] or [struct, member]
    let mut i = 5;
    while i < w.len() {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if len == 0 || i + len > w.len() {
            return None;
        }
        let a = &w[i + 1..i + len];
        match (op, a) {
            (OP_DECORATE, [id, DEC_BUILTIN, BI_POSITION, ..]) => at.push((i + len, vec![3 << 16 | OP_DECORATE, *id, DEC_INVARIANT])),
            (OP_MEMBER_DECORATE, [st, m, DEC_BUILTIN, BI_POSITION, ..]) => {
                at.push((i + len, vec![4 << 16 | OP_MEMBER_DECORATE, *st, *m, DEC_INVARIANT]))
            }
            (OP_DECORATE, [id, DEC_INVARIANT, ..]) => have.push(vec![*id]),
            (OP_MEMBER_DECORATE, [st, m, DEC_INVARIANT, ..]) => have.push(vec![*st, *m]),
            _ => {}
        }
        i += len;
    }
    at.retain(|(_, ins)| !have.iter().any(|h| ins[1..ins.len() - 1] == h[..]));
    if at.is_empty() {
        return None;
    }
    let mut o = Vec::with_capacity(w.len() + 4 * at.len());
    let mut from = 0;
    for (end, ins) in &at {
        o.extend_from_slice(&w[from..*end]);
        o.extend_from_slice(ins);
        from = *end;
    }
    o.extend_from_slice(&w[from..]);
    Some(o)
}
