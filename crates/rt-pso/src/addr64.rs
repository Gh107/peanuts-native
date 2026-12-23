// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Replace address-only Int64 values by the original pair of 32-bit words.
use crate::{
    operands::{Ids, instructions},
    words::table,
};
use std::ffi::c_char;

#[repr(C)]
pub struct PnAddr64 {
    pub nwords: usize,
    pub lowered: i32,
    pub why: [c_char; 160],
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Kind {
    #[default]
    Other,
    Int32,
    Int64,
    Pair,
    Physical,
}
use Kind::*;

/// `w` with the 64-bit integers that only carry addresses as pairs of 32-bit words, and how many; `None`: it has none.
pub fn lower_addr64(w: &[u32]) -> Result<Option<(Vec<u32>, i32)>, String> {
    std::panic::catch_unwind(|| lower(w))
        .unwrap_or_else(|_| Err("address lowering failed".to_owned()))
}

fn lower(w: &[u32]) -> Result<Option<(Vec<u32>, i32)>, String> {
    if w.len() < 5 || w[0] != 0x07230203 || !(1..=1 << 24).contains(&w[3]) {
        return Err("not SPIR-V".into());
    }
    let mut has = false;
    let stream = || instructions(&w[5..]);
    for a in stream() {
        if a.is_empty() {
            return Err("a malformed instruction".into());
        }
        match (a[0] as u16, a) {
            (17, [_, 11]) => has = true,
            (17, [_, 12 | 5016]) => {
                return Err("the module declares 64-bit atomic or image capabilities".into());
            }
            (54, _) => break,
            _ => (),
        }
    }
    if !has {
        return Ok(None);
    }
    let n = w[3] as usize;
    let oom = "out of memory";
    let mut kind = table::<Kind>(n).ok_or(oom)?;
    let mut types = table::<u32>(n).ok_or(oom)?;
    let mut vectors = table::<u32>(n).ok_or(oom)?;
    let mut ids = Ids::default();
    ids.positions
        .try_reserve(w.len().min(65535))
        .map_err(|_| oom)?;
    for a in stream() {
        if a.is_empty() {
            return Err("a malformed instruction".into());
        }
        if let [_, id, t, k] = *a
            && (id as usize) < n
        {
            let ty = match a[0] as u16 {
                21 => match t {
                    32 => Int32,
                    64 => Int64,
                    _ => Other,
                },
                23 if k == 2 && kind.get(t as usize) == Some(&Int32) => Pair,
                32 if t == 5349 => Physical,
                _ => kind[id as usize],
            };
            kind[id as usize] = ty;
        }
        if ids.read(a)
            && ids.ty != 0
            && ids.result != 0
            && let Some(t) = types.get_mut(a[ids.result] as usize)
        {
            *t = a[ids.ty]
        }
    }
    for a in stream() {
        ids.read(a);
        if ids.ty != 0 && kind.get(a[ids.ty] as usize) == Some(&Int64) {
            if a[0] as u16 != 124
                || a.len() != 4
                || a[2] >= w[3]
                || types.get(a[3] as usize).and_then(|&t| kind.get(t as usize)) != Some(&Pair)
            {
                return Err(format!(
                    "opcode {} produces a 64-bit integer value",
                    a[0] as u16
                ));
            }
            vectors[a[2] as usize] = a[3];
        }
    }
    let mut out = Vec::new();
    out.try_reserve_exact(w.len()).map_err(|_| oom)?;
    out.extend(&w[..5]);
    let mut count = 0;
    for a in stream() {
        let op = a[0] as u16;
        ids.read(a);
        let mut drop = matches!((op, a), (17, [_, 11]))
            || a.len() == 4
                && ((op == 21 && kind.get(a[1] as usize) == Some(&Int64))
                    || (op == 124 && vectors.get(a[2] as usize).is_some_and(|&x| x != 0)));
        let mut pair = 0;
        for &p in &ids.positions {
            let id = a[p as usize] as usize;
            if id >= n {
                return Err("an id past the bound".into());
            }
            if kind[id] != Int64 && vectors[id] == 0 {
                continue;
            }
            match (op, p) {
                (124, 1) if drop => (),
                (120, 3)
                    if a.len() == 4
                        && vectors[id] != 0
                        && kind.get(a[1] as usize) == Some(&Physical) =>
                {
                    pair = vectors[id]
                }
                (5 | 71 | 332 | 5632, 1) => drop = true,
                _ => return Err(format!("opcode {op} takes a 64-bit integer operand")),
            }
        }
        if pair != 0 {
            out.extend([4 << 16 | 124, a[1], a[2], pair]);
            count += 1
        } else if !drop {
            out.extend(a)
        }
    }
    Ok(Some((out, count)))
}

/// # Safety
/// lo is writable and spv holds nspv words. Free the returned module with free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_lower_addr64(
    lo: *mut PnAddr64,
    spv: *const u32,
    nspv: usize,
) -> *mut u32 {
    if lo.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: per caller contract.
    let lo = unsafe { &mut *lo };
    lo.nwords = 0;
    lo.lowered = 0;
    lo.why[0] = 0;
    // SAFETY: `nspv` readable words per contract.
    let error = match lower_addr64(unsafe { crate::replay::c_words(spv, nspv) }) {
        Ok(None) => return std::ptr::null_mut(),
        Ok(Some((words, n))) => {
            let p = unsafe { crate::replay::to_c(&words, &mut lo.nwords) };
            if !p.is_null() {
                lo.lowered = n;
                return p;
            }
            "out of memory".to_owned()
        }
        Err(e) => e,
    };
    unsafe { crate::replay::put_text(lo.why.as_mut_ptr(), lo.why.len(), &error) };
    std::ptr::null_mut()
}

#[test]
fn only_address_pairs_are_lowered() {
    let mut w = vec![
        0x07230203,
        0x10300,
        0,
        10,
        0,
        2 << 16 | 17,
        11,
        4 << 16 | 21,
        1,
        32,
        0,
        4 << 16 | 21,
        2,
        64,
        0,
        4 << 16 | 23,
        3,
        1,
        2,
        4 << 16 | 32,
        4,
        5349,
        1,
        3 << 16 | 1,
        3,
        5,
        4 << 16 | 124,
        2,
        6,
        5,
        4 << 16 | 120,
        4,
        7,
        6,
    ];
    let (out, count) = lower(&w).unwrap().unwrap();
    assert_eq!(count, 1);
    assert!(out.ends_with(&[4 << 16 | 124, 4, 7, 5]));
    assert!(lower(&out).unwrap().is_none());
    w.extend([5 << 16 | 128, 2, 8, 6, 6]);
    assert_eq!(
        lower(&w).unwrap_err(),
        "opcode 128 produces a 64-bit integer value"
    );
}
