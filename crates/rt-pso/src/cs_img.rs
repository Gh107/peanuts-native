// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Resolve bindless compute images whose handles are at constant UBO byte offsets.
use crate::{
    operands::instructions,
    replay::{put_text, to_c},
    words::table,
};
use std::{ffi::c_char, ptr};

#[derive(Default, Clone, Copy, PartialEq, Debug)]
#[repr(C)]
pub struct PnCsImgSite {
    pub binding: u32,
    pub orig_bind: u32,
    pub ubo_reg: i16,
    pub ubo_off: u16,
    pub writes: u8,
    // vka_shader.c compares the whole record across module variants.
    pub reserved: [u8; 3],
}

#[derive(Default, Clone)]
struct Id {
    def: usize,
    set_zero: bool,
    binding: Option<u32>,
    int32: bool,
    constant: Option<u32>,
    reg: Option<i16>,
    array: bool,
    bad: bool,
    dead: bool,
    chain: Option<u8>,
    load: Option<u8>,
}
struct Trace<'a> {
    ids: Vec<Id>,
    words: &'a [u32],
    c0: u32,
}
impl Trace<'_> {
    fn def(&self, id: u32) -> Option<&[u32]> {
        let d = self.ids.get(id as usize)?.def;
        if d == 0 {
            return None;
        }
        instructions(&self.words[d..]).next()
    }
    fn constant(&self, id: u32) -> Option<u32> {
        self.ids.get(id as usize)?.constant
    }
    fn slot(&self, d: &[u32]) -> Option<u32> {
        if d.len() == 7
            && d[3] == self.c0
            && self.constant(d[4]) == Some(0)
            && self.constant(d[6]) == Some(0)
        {
            self.constant(d[5])
        } else {
            None
        }
    }
    // A subtracted base may be aligned down but must come from the same c0 slot.
    fn base(&self, mut id: u32) -> Option<u32> {
        for _ in 0..8 {
            let d = self.def(id)?;
            match (d[0] as u16, d.len()) {
                (124, 4) | (61, 4..) => id = d[3],
                (199, 5)
                    if self
                        .constant(d[4])
                        .is_some_and(|m| m != 0 && m | (m - 1) == u32::MAX) =>
                {
                    id = d[3]
                }
                (65 | 66, 7) => return self.slot(d),
                _ => return None,
            }
        }
        None
    }
    fn offset(&self, mut id: u32, reg: i16) -> Option<u16> {
        let (mut shifted, mut off, mut sub) = (false, 0u32, 0);
        for _ in 0..12 {
            let d = self.def(id)?;
            match (d[0] as u16, d.len()) {
                (124, 4) | (61, 4..) => id = d[3],
                (194, 5) if self.constant(d[4]) == Some(2) => {
                    shifted = true;
                    id = d[3]
                }
                (130, 5) if sub == 0 => {
                    sub = d[4];
                    id = d[3]
                }
                (128, 5) => {
                    let (c, next) = if let Some(c) = self.constant(d[4]) {
                        (c, d[3])
                    } else {
                        (self.constant(d[3])?, d[4])
                    };
                    off = off.wrapping_add(c);
                    id = next
                }
                (65 | 66, 7) if shifted => {
                    let slot = self.slot(d)?;
                    return (slot == 33 + reg as u32 && (sub == 0 || self.base(sub) == Some(slot)))
                        .then(|| u16::try_from(off).ok())
                        .flatten();
                }
                _ => return None,
            }
        }
        None
    }
    fn handle(&self, mut id: u32) -> Option<(i16, u16)> {
        for _ in 0..16 {
            let d = self.def(id)?;
            match (d[0] as u16, d.len()) {
                (124, 4) | (61, 4..) => id = d[3],
                (12, 7) if matches!(d[4], 38 | 39) => {
                    id = if self.constant(d[5]).is_some() {
                        d[6]
                    } else {
                        d[5]
                    }
                }
                (199, 5) if self.constant(d[4]).is_some() => id = d[3],
                (199, 5) if self.constant(d[3]).is_some() => id = d[4],
                (65 | 66, 6) => {
                    let reg = self.ids.get(d[3] as usize)?.reg?;
                    return Some((reg, self.offset(d[5], reg)?));
                }
                _ => return None,
            }
        }
        None
    }
}
/// Where a compute module's image handles come from: its UBO_PTR buffers, c0, the bindless arrays, and the bindings taken.
#[derive(Clone, Copy)]
pub(crate) struct Bindings<'a> {
    pub binds: &'a [u32],
    pub regs: &'a [i16],
    pub c0: u32,
    pub arrays: &'a [u32],
    pub used: u64,
}
struct Site {
    var: u32,
    ty: u32,
    info: PnCsImgSite,
}
// The entry point interface lists all global variables starting with SPIR-V 1.4.
fn interface(a: &[u32], ids: &[Id], added: usize) -> Result<usize, &'static str> {
    let k = 4 + a
        .get(3..)
        .and_then(|s| s.iter().position(|v| v >> 24 == 0))
        .ok_or("entry point name not terminated")?;
    if a.len() + added > 65535
        && a.len() + added
            - a[k..]
                .iter()
                .filter(|&&v| ids.get(v as usize).is_some_and(|x| x.dead))
                .count()
            > 65535
    {
        return Err("entry point too long");
    }
    Ok(k)
}

type Rewrite = Result<Option<(Vec<u32>, Vec<Site>)>, &'static str>;
fn rewrite(w: &[u32], b: Bindings<'_>, limit: usize, emit: bool) -> Rewrite {
    if w.len() < 5 || w[0] != 0x07230203 || !(1..=0x3fffff).contains(&w[3]) {
        return Ok(None);
    }
    let bound = w[3];
    let oom = "out of memory";
    let mut t = Trace {
        words: w,
        ids: table::<Id>(bound as usize).ok_or(oom)?,
        c0: 0,
    };
    let mut first_fn = None;
    let mut annot = None;
    let mut entries = 0usize;
    let mut at = 5;
    for a in instructions(&w[5..]) {
        if a.is_empty() {
            return Err("malformed module");
        }
        let op = a[0] as u16;
        if op == 15 && w[1] >= 0x10400 {
            entries += 1;
        }
        if matches!(op, 71 | 72 | 332 | 5632 | 5633) {
            annot.get_or_insert(at);
        }
        if op == 54 {
            first_fn.get_or_insert(at);
        }
        match (op, a) {
            (71, [_, id, k, v, ..]) if *id < bound => {
                let x = &mut t.ids[*id as usize];
                match k {
                    34 => x.set_zero = *v == 0,
                    33 => x.binding = Some(*v),
                    _ => (),
                }
            }
            (21, [_, id, 32, _, ..]) if *id < bound => t.ids[*id as usize].int32 = true,
            (43, [_, ty, id, v]) if *id < bound && *ty < bound && t.ids[*ty as usize].int32 => {
                t.ids[*id as usize].constant = Some(*v)
            }
            (59, [_, _, id, sc, ..]) if *id < bound => {
                let x = &mut t.ids[*id as usize];
                if x.set_zero
                    && let Some(bind) = x.binding
                {
                    if bind == b.c0 {
                        t.c0 = *id
                    }
                    x.reg = b
                        .binds
                        .iter()
                        .rposition(|&k| k == bind)
                        .map(|i| b.regs[i])
                        .filter(|&v| v >= 0);
                    x.array = *sc == 0 && b.arrays.contains(&bind);
                }
            }
            (61 | 65 | 66 | 124 | 128 | 130 | 194 | 199 | 12, [_, _, id, ..])
                if first_fn.is_some() && *id < bound =>
            {
                t.ids[*id as usize].def = at
            }
            _ => (),
        }
        at += a.len();
    }
    let (Some(start), Some(annot)) = (first_fn, annot) else {
        return Ok(None);
    };
    if t.c0 == 0 {
        return Ok(None);
    }
    let body = || instructions(&w[start..]);
    let chain = |a: &[u32]| matches!(a[0] as u16, 65 | 66) && a.len() == 5 && a[3] < bound;
    // Leave the entire array alone if any use cannot become a scalar.
    for a in body() {
        if chain(a) && t.ids[a[3] as usize].array {
            continue;
        }
        for (k, &id) in a.iter().enumerate().skip(1) {
            if a[0] as u16 == 12 && k == 4 {
                continue;
            }
            if let Some(x) = t.ids.get_mut(id as usize)
                && x.array
            {
                x.bad = true
            }
        }
    }
    let mut sites = Vec::<Site>::new();
    sites.try_reserve(limit).map_err(|_| oom)?;
    let mut used = b.used;
    for a in body().filter(|a| chain(a) && a[2] < bound) {
        let var = a[3];
        let x = &t.ids[var as usize];
        if !x.array || x.bad {
            continue;
        }
        let Some((reg, off)) = t.handle(a[4]) else {
            t.ids[var as usize].bad = true;
            continue;
        };
        let index = if let Some(i) = sites
            .iter()
            .position(|s| s.var == var && s.info.ubo_reg == reg && s.info.ubo_off == off)
        {
            i
        } else {
            if sites.len() == limit {
                t.ids[var as usize].bad = true;
                continue;
            }
            let orig = x.binding.unwrap();
            let binding = if sites.iter().any(|s| s.info.orig_bind == orig) {
                let k = used.trailing_ones();
                if k == 64 {
                    t.ids[var as usize].bad = true;
                    continue;
                }
                used |= 1 << k;
                k
            } else {
                orig
            };
            sites.push(Site {
                var,
                ty: a[1],
                info: PnCsImgSite {
                    binding,
                    orig_bind: orig,
                    ubo_reg: reg,
                    ubo_off: off,
                    writes: 0,
                    reserved: [0; 3],
                },
            });
            sites.len() - 1
        };
        t.ids[a[2] as usize].chain = Some(index as u8);
    }
    let mut map = [None; 32];
    let mut count = 0;
    for (i, s) in sites.iter().enumerate() {
        let x = &mut t.ids[s.var as usize];
        if !x.bad {
            x.dead = true;
            map[i] = Some(count);
            count += 1
        }
    }
    sites.retain(|s| t.ids[s.var as usize].dead);
    if sites.is_empty() {
        return Ok(None);
    }
    for x in &mut t.ids {
        x.chain = x.chain.and_then(|i| map[i as usize]);
    }
    for a in body() {
        if a.len() < 4 {
            continue;
        }
        match a[0] as u16 {
            61 if a[2] < bound => {
                t.ids[a[2] as usize].load = t.ids.get(a[3] as usize).and_then(|x| x.chain)
            }
            60 | 99 => {
                let site = if a[0] as u16 == 60 {
                    t.ids.get(a[3] as usize).and_then(|x| x.chain)
                } else {
                    t.ids.get(a[1] as usize).and_then(|x| x.load)
                };
                if let Some(i) = site {
                    sites[i as usize].info.writes = 1
                }
            }
            _ => (),
        }
    }
    // Probe every variant without allocating or writing a replacement module.
    if !emit {
        if entries != 0 {
            for a in instructions(&w[5..]).filter(|a| a[0] as u16 == 15) {
                interface(a, &t.ids, sites.len())?;
            }
        }
        return Ok(Some((Vec::new(), sites)));
    }
    let mut out = Vec::new();
    out.try_reserve(w.len() + (12 + entries) * sites.len())
        .map_err(|_| oom)?;
    out.extend(&w[..5]);
    out[3] += sites.len() as u32;
    let mut at = 5;
    for a in instructions(&w[5..]) {
        if at == annot {
            for (i, s) in sites.iter().enumerate() {
                let id = bound + i as u32;
                out.extend([
                    4 << 16 | 71,
                    id,
                    34,
                    0,
                    4 << 16 | 71,
                    id,
                    33,
                    s.info.binding,
                ])
            }
        }
        if at == start {
            for (i, s) in sites.iter().enumerate() {
                out.extend([4 << 16 | 59, s.ty, bound + i as u32, 0])
            }
        }
        at += a.len();
        let id = |v: u32| t.ids.get(v as usize);
        match (a[0] as u16, a) {
            (15, _) if w[1] >= 0x10400 => {
                let k = interface(a, &t.ids, sites.len())?;
                let head = out.len();

                out.extend(&a[..k]);
                out.extend(a[k..].iter().filter(|&&v| !id(v).is_some_and(|x| x.dead)));
                out.extend(bound..bound + sites.len() as u32);
                let n = out.len() - head;
                out[head] = (n as u32) << 16 | 15;
            }
            (5 | 71, [_, v, ..])
                if id(*v).is_some_and(|x| {
                    x.dead
                        || x.chain.is_some()
                        || (a[0] as u16 == 71 && a.get(2) == Some(&5300) && x.load.is_some())
                }) => {}
            (59, [_, _, v, _, ..]) if id(*v).is_some_and(|x| x.dead) => (),
            (65 | 66, [_, _, v, _, _]) if id(*v).is_some_and(|x| x.chain.is_some()) => (),
            (61 | 60, [_, _, _, p, ..]) => {
                let k = out.len();
                out.extend(a);
                if let Some(index) = id(*p).and_then(|x| x.chain) {
                    out[k + 3] = bound + index as u32;
                }
            }
            _ => out.extend(a),
        }
    }
    Ok(Some((out, sites)))
}

/// The images `w` reads at constant offsets, `None` when it was refused or has none.
pub(crate) fn image_sites(w: &[u32], b: Bindings<'_>, limit: usize) -> Option<Vec<PnCsImgSite>> {
    let made = std::panic::catch_unwind(|| rewrite(w, b, limit, false));
    let (_, sites) = made.ok()?.ok()??;
    Some(sites.iter().map(|s| s.info).collect())
}

/// `w` with each of those images a variable of its own.
pub(crate) fn scalar_images(
    w: &[u32],
    b: Bindings<'_>,
    limit: usize,
) -> Result<Option<Vec<u32>>, String> {
    std::panic::catch_unwind(|| rewrite(w, b, limit, true))
        .unwrap_or(Err("compute image rewrite failed"))
        .map(|made| made.map(|m| m.0))
        .map_err(String::from)
}

/// A null out_nw requests only site records and returns null.
/// # Safety
/// All buffers must be disjoint and valid for the supplied counts. Free the result with free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_cs_img_ubo(
    w: *const u32,
    nw: usize,
    binds: *const u32,
    regs: *const i16,
    n: i32,
    c0: u32,
    arrays: *const u32,
    na: i32,
    used: u64,
    sites: *mut PnCsImgSite,
    limit: i32,
    nsites: *mut i32,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: per caller contract.
    unsafe {
        put_text(err, errn, "");
        if !nsites.is_null() {
            *nsites = 0
        }
        if !out_nw.is_null() {
            *out_nw = 0
        }
        if n <= 0
            || na <= 0
            || limit <= 0
            || sites.is_null()
            || nsites.is_null()
            || binds.is_null()
            || regs.is_null()
            || arrays.is_null()
        {
            return ptr::null_mut();
        }
        let b = Bindings {
            binds: std::slice::from_raw_parts(binds, n as usize),
            regs: std::slice::from_raw_parts(regs, n as usize),
            c0,
            arrays: std::slice::from_raw_parts(arrays, na as usize),
            used,
        };
        let res = std::panic::catch_unwind(|| {
            rewrite(
                crate::replay::c_words(w, nw),
                b,
                limit.min(32) as usize,
                !out_nw.is_null(),
            )
        });
        match res {
            Ok(Ok(Some((words, found)))) => {
                let p = if out_nw.is_null() {
                    ptr::null_mut()
                } else {
                    to_c(&words, out_nw)
                };
                if !out_nw.is_null() && p.is_null() {
                    put_text(err, errn, "out of memory");
                    return p;
                }
                for (k, s) in found.iter().enumerate() {
                    *sites.add(k) = s.info
                }
                *nsites = found.len() as i32;
                p
            }
            Ok(Ok(None)) => ptr::null_mut(),
            Ok(Err(e)) => {
                put_text(err, errn, e);
                ptr::null_mut()
            }
            Err(_) => {
                put_text(err, errn, "compute image rewrite failed");
                ptr::null_mut()
            }
        }
    }
}

#[test]
fn atomic_pointer_uses_the_scalar_image() {
    let text = include_str!("../../../engine/host/tests/t_android_spvpatch.c");
    let body = text
        .split_once("CS_IMG_UBO_OK[")
        .unwrap()
        .1
        .split_once('{')
        .unwrap()
        .1
        .split_once('}')
        .unwrap()
        .0;
    let mut w: Vec<u32> = body
        .split(',')
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(|x| u32::from_str_radix(x.strip_prefix("0x").unwrap(), 16).unwrap())
        .collect();
    let mut at = 5;
    let mut chains = Vec::new();
    for a in instructions(&w[5..]) {
        if a[0] as u16 == 65 && a.len() == 5 {
            chains.push(a[2]);
        }
        if a[0] as u16 == 61 && chains.contains(&a[3]) {
            break;
        }
        at += a.len();
    }
    let chain = w[at + 3];
    let id = w[3];
    let ty = w[at + 1];
    w.splice(at..at, [6 << 16 | 60, ty, id, chain, chain, chain]);
    w[3] += 1;
    let run = |emit| {
        rewrite(
            &w,
            Bindings {
                binds: &[1],
                regs: &[3],
                c0: 0,
                arrays: &[4],
                used: 19,
            },
            8,
            emit,
        )
        .unwrap()
        .unwrap()
    };
    let (out, sites) = run(true);
    let (empty, probe) = run(false);
    assert_eq!(empty.capacity(), 0);
    assert!(
        probe
            .iter()
            .map(|s| s.info)
            .eq(sites.iter().map(|s| s.info))
    );
    let pointers: Vec<_> = instructions(&out[5..])
        .filter(|a| a[0] as u16 == 60)
        .map(|a| a[3])
        .collect();
    assert_eq!(std::mem::size_of::<PnCsImgSite>(), 16);
    assert!(sites.iter().all(|s| s.info.reserved == [0; 3]));
    assert_eq!(pointers, [w[3]]);
    assert_ne!(pointers[0], chain);
    assert_eq!(
        sites.iter().map(|s| s.info.writes).collect::<Vec<_>>(),
        [1, 1]
    );
}
