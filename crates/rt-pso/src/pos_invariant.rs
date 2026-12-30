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

use crate::spv::*;
use std::sync::atomic::{AtomicU64, Ordering};

static MADE: AtomicU64 = AtomicU64::new(0);

/// [`pos_invariant`] for a module about to be made, counted: the log says how many at each power of two.
pub(crate) fn pos_invariant_made(w: &[u32]) -> Option<Vec<u32>> {
    let o = std::panic::catch_unwind(|| pos_invariant(w))
        .ok()
        .flatten()?;
    let n = MADE.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        use std::io::Write as _;
        let line = format!(
            "[dm] shader: {n} vertex modules made position-invariant (DM_VK_POS_INVARIANT)\n"
        );
        let _ = std::io::stderr().write_all(line.as_bytes());
    }
    Some(o)
}

/// [`pos_invariant`] for a module about to be made, while `DM_VK_POS_INVARIANT` is on.
pub fn pos_invariant_if_on(w: &[u32]) -> Option<Vec<u32>> {
    crate::relay_cache::pos_invariant_on()
        .then(|| pos_invariant_made(w))
        .flatten()
}

/// The module with every `BuiltIn Position` also decorated `Invariant`, or `None` when it has none without it or
/// the words are not a module.
pub fn pos_invariant(w: &[u32]) -> Option<Vec<u32>> {
    if w.len() < 5 || w[0] != 0x0723_0203 {
        return None;
    }
    // A target is an ID or a (struct ID, member) pair. Both BuiltIn Position
    // and Invariant can arrive through a group, even through different groups.
    let mut positions = Vec::new();
    let mut group_ids = Vec::new();
    let mut have = Vec::new();
    let mut groups = Vec::new();
    let mut i = 5;
    while i < w.len() {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if len == 0 || i + len > w.len() {
            return None;
        }
        let a = &w[i + 1..i + len];
        match (op, a) {
            (OP_DECORATE, [_, DEC_BUILTIN, BI_POSITION, ..]) => positions.push((i + len, &a[..1])),
            (OP_MEMBER_DECORATE, [_, _, DEC_BUILTIN, BI_POSITION, ..]) => {
                positions.push((i + len, &a[..2]))
            }
            (OP_DECORATION_GROUP, [id]) => group_ids.push(*id),
            (OP_DECORATE, [id, DEC_INVARIANT, ..]) => have.push(std::slice::from_ref(id)),
            (OP_MEMBER_DECORATE, [_, _, DEC_INVARIANT, ..]) => have.push(&a[..2]),
            (OP_GROUP_DECORATE, [group, ids @ ..]) => groups.push((i + len, group, ids, 1)),
            (OP_GROUP_MEMBER_DECORATE, [group, pairs @ ..]) => {
                groups.push((i + len, group, pairs, 2))
            }
            _ => {}
        }
        i += len;
    }
    let mut at = positions;
    for (end, group, targets, width) in groups {
        let key = std::slice::from_ref(group);
        if have.contains(&key) {
            have.extend(targets.chunks_exact(width));
        }
        if at.iter().any(|&(_, target)| target == key) {
            // Decorating the group would duplicate Invariant on targets that
            // already have it. Emit annotations only for the remaining ones.
            if targets.len() % width != 0 {
                return None;
            }
            at.extend(targets.chunks_exact(width).map(|target| (end, target)));
        }
    }
    at.retain(|&(_, target)| {
        if (target.len() == 1 && group_ids.contains(&target[0])) || have.contains(&target) {
            return false;
        }
        have.push(target);
        true
    });
    at.sort_unstable_by_key(|&(end, _)| end);
    if at.is_empty() {
        return None;
    }
    let mut o = Vec::with_capacity(w.len() + 4 * at.len());
    let mut from = 0;
    for (end, target) in at {
        o.extend_from_slice(&w[from..end]);
        o.push(if target.len() == 1 {
            3 << 16 | OP_DECORATE
        } else {
            4 << 16 | OP_MEMBER_DECORATE
        });
        o.extend_from_slice(target);
        o.push(DEC_INVARIANT);
        from = end;
    }
    o.extend_from_slice(&w[from..]);
    Some(o)
}
