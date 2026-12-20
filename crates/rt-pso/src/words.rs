// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Shared SPIR-V ID tables and switch selector widths.

/// A zeroed table of `n` entries, or `None` when it cannot be had (C: a failed `calloc`).
pub(crate) fn table<T: Clone + Default>(n: usize) -> Option<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).ok()?;
    v.resize(n, T::default());
    Some(v)
}

const OP_UNDEF: u32 = 1;
const OP_CONSTANT: u32 = 43;
const OP_CONSTANT_NULL: u32 = 46;
const OP_SPEC_CONSTANT: u32 = 50;
const OP_SPEC_CONSTANT_OP: u32 = 52;
const OP_FUNCTION: u32 = 54;
const OP_VARIABLE: u32 = 59;
pub(crate) const OP_SWITCH: u32 = 251;

/// Words per case literal of an OpSwitch on selector `sel`: 2 when it is a 64-bit integer (`t_u64` / `t_i64`, 0
/// when the module has none), 1 otherwise. Looked up among the function bodies (from `first_fn`) and the global
/// undefs and constants.
pub(crate) fn switch_words(w: &[u32], first_fn: usize, sel: u32, t_u64: u32, t_i64: u32) -> u32 {
    if t_u64 == 0 && t_i64 == 0 {
        return 1;
    }
    let mut j = 5;
    while j < w.len() {
        let (op, len) = (w[j] & 0xffff, (w[j] >> 16) as usize);
        if len == 0 || j + len > w.len() {
            break;
        }
        if (j >= first_fn
            || matches!(
                op,
                OP_UNDEF | OP_CONSTANT | OP_CONSTANT_NULL | OP_SPEC_CONSTANT | OP_SPEC_CONSTANT_OP
            ))
            && op != OP_FUNCTION
            && op != OP_VARIABLE
            && len >= 3
            && w[j + 2] == sel
            && (w[j + 1] == t_u64 || w[j + 1] == t_i64)
        {
            return 2;
        }
        j += len;
    }
    1
}
