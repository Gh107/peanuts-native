// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors

//! Loader census and dynamic relocation GOT reader (`packer/loader_census.py`).
//!
//! Reads relative and symbol relocations (`DT_RELA` / `DT_RELR`) to recover relocated GOT/data
//! pointer values, tracks known loaded addresses across straight-line AArch64 code, and
//! identifies dynamic proc-loader tables (`eglGetProcAddress`, `nvnDeviceGetProcAddress`, etc.).

use std::collections::{BTreeMap, BTreeSet, HashMap};

#[inline]
fn u16_at(img: &[u8], at: usize) -> Option<u16> {
    img.get(at..at + 2).map(|b| u16::from_le_bytes(b.try_into().unwrap()))
}

#[inline]
fn u32_at(img: &[u8], at: usize) -> Option<u32> {
    img.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

#[inline]
fn i32_at(img: &[u8], at: usize) -> Option<i32> {
    img.get(at..at + 4).map(|b| i32::from_le_bytes(b.try_into().unwrap()))
}

#[inline]
fn u64_at(img: &[u8], at: usize) -> Option<u64> {
    img.get(at..at + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()))
}

#[inline]
fn i64_at(img: &[u8], at: usize) -> Option<i64> {
    img.get(at..at + 8).map(|b| i64::from_le_bytes(b.try_into().unwrap()))
}

/// `{offset: relocated value}` for the image's relative relocations (`DT_RELA` `R_AARCH64_RELATIVE`,
/// exported `ABS64` / `GLOB_DAT`, and `DT_RELR`), matching `loader_census.got_values(img)`.
pub fn got_values(img: &[u8]) -> BTreeMap<usize, u64> {
    let mut out = BTreeMap::new();
    let Some(mod0_u32) = u32_at(img, 4) else { return out };
    let mod0 = mod0_u32 as usize;
    if img.get(mod0..mod0 + 4) != Some(b"MOD0") {
        return out;
    }
    let Some(dyn_rel) = i32_at(img, mod0 + 4) else { return out };
    let dyn_off = match (mod0 as isize).checked_add(dyn_rel as isize) {
        Some(v) if v >= 0 => v as usize,
        _ => return out,
    };
    let mut tags: BTreeMap<i64, u64> = BTreeMap::new();
    for k in 0..4096usize {
        let pos = dyn_off + k * 16;
        let (Some(t), Some(v)) = (i64_at(img, pos), u64_at(img, pos + 8)) else { break };
        if t == 0 {
            break;
        }
        tags.entry(t).or_insert(v);
    }

    if let (Some(&rela), Some(&relasz)) = (tags.get(&7), tags.get(&8)) {
        let count = relasz / 24;
        for k in 0..count {
            let pos = (rela as usize).saturating_add((k as usize) * 24);
            let (Some(off), Some(info), Some(add)) = (u64_at(img, pos), u64_at(img, pos + 8), i64_at(img, pos + 16)) else {
                break;
            };
            let rtype = info & 0xffff_ffff;
            if rtype == 1027 {
                if let Ok(off_u) = usize::try_from(off) {
                    out.insert(off_u, add as u64);
                }
            } else if (rtype == 257 || rtype == 1025)
                && let Some(&symtab) = tags.get(&6)
            {
                let sym_off = (symtab as usize).saturating_add(((info >> 32) as usize) * 24 + 6);
                if let (Some(shndx), Some(value)) = (u16_at(img, sym_off), u64_at(img, sym_off + 2))
                    && shndx != 0
                    && let Ok(off_u) = usize::try_from(off)
                {
                    out.insert(off_u, (value as i64).wrapping_add(add) as u64);
                }
            }
        }
    }

    if let (Some(&relr), Some(&relrsz)) = (tags.get(&36), tags.get(&35)) {
        let mut where_: u64 = 0;
        let count = relrsz / 8;
        for k in 0..count {
            let pos = (relr as usize).saturating_add((k as usize) * 8);
            let Some(e) = u64_at(img, pos) else { break };
            if (e & 1) == 0 {
                where_ = e;
                if let Ok(w_u) = usize::try_from(where_)
                    && let Some(val) = u64_at(img, w_u)
                {
                    out.insert(w_u, val);
                }
                where_ = where_.wrapping_add(8);
            } else {
                for b in 0..63u32 {
                    if ((e >> (b + 1)) & 1) != 0 {
                        let a = where_.wrapping_add((b as u64) * 8);
                        if let Ok(a_u) = usize::try_from(a)
                            && let Some(val) = u64_at(img, a_u)
                        {
                            out.insert(a_u, val);
                        }
                    }
                }
                where_ = where_.wrapping_add(63 * 8);
            }
        }
    }
    out
}

#[inline]
fn adrp(w: u32, pc: usize) -> Option<(u32, i64)> {
    if (w & 0x9f00_0000) != 0x9000_0000 {
        return None;
    }
    let mut imm = (((((w >> 5) & 0x7ffff) << 2) | ((w >> 29) & 3)) as i64) << 12;
    if (imm & (1 << 32)) != 0 {
        imm -= 1 << 33;
    }
    Some((w & 31, ((pc as i64) & !0xfff) + imm))
}

#[inline]
fn addimm(w: u32) -> Option<(u32, u32, u32)> {
    if (w & 0xffc0_0000) == 0x9100_0000 {
        Some((w & 31, (w >> 5) & 31, (w >> 10) & 0xfff))
    } else {
        None
    }
}

#[inline]
fn ldr64(w: u32) -> Option<(u32, u32, u32)> {
    if (w & 0xffc0_0000) == 0xf940_0000 {
        Some((w & 31, (w >> 5) & 31, ((w >> 10) & 0xfff) * 8))
    } else {
        None
    }
}

#[inline]
fn is_call(w: u32) -> bool {
    (w & 0xfc00_0000) == 0x9400_0000 || (w & 0xffff_fc1f) == 0xd63f_0000
}

#[inline]
fn is_str_x0(w: u32, base: u32) -> bool {
    (w & 0xffc0_03ff) == (0xf900_0000 | (base << 5)) && ((w >> 10) & 0xfff) == 0
}

#[inline]
fn str_x0(w: u32) -> Option<(u32, u32)> {
    if (w & 0xffc0_001f) == 0xf900_0000 {
        Some(((w >> 5) & 31, ((w >> 10) & 0xfff) * 8))
    } else {
        None
    }
}

/// `(word_index, address)` of every 64-bit load whose base register holds a known address
/// (`loader_census.known_loads`).
pub fn known_loads(words: &[u32], got: &BTreeMap<usize, u64>) -> Vec<(usize, i64)> {
    let mut out = Vec::new();
    let mut val: HashMap<u32, Vec<i64>> = HashMap::new();

    for (i, &w) in words.iter().enumerate() {
        if let Some((rd, page)) = adrp(w, i * 4) {
            val.insert(rd, vec![page]);
            continue;
        }
        if let Some((d, n, imm)) = addimm(w) {
            if let Some(src) = val.get(&n) {
                let next: Vec<i64> = src.iter().map(|&x| x.wrapping_add(imm as i64)).collect();
                val.insert(d, next);
            } else {
                val.remove(&d);
            }
            continue;
        }
        if let Some((d, n, off)) = ldr64(w) {
            let ats: Vec<i64> = val
                .get(&n)
                .map(|v| v.iter().map(|&x| x.wrapping_add(off as i64)).collect())
                .unwrap_or_default();
            for &at in &ats {
                out.push((i, at));
            }
            let held: Vec<i64> = ats
                .iter()
                .filter_map(|&at| usize::try_from(at).ok().and_then(|u| got.get(&u)).map(|&v| v as i64))
                .collect();
            if !held.is_empty() {
                val.insert(d, held);
            } else {
                val.remove(&d);
            }
            continue;
        }
        let mov = (w & 0xffe0_ffe0) == 0xaa00_03e0;
        let csel = (w & 0xffe0_0c00) == 0x9a80_0000;
        if mov || csel {
            let rm = (w >> 16) & 31;
            let rn = (w >> 5) & 31;
            let ok = val.contains_key(&rm) && (!csel || val.contains_key(&rn));
            if ok {
                let mut combined = val[&rm].clone();
                if csel {
                    combined.extend_from_slice(&val[&rn]);
                }
                val.insert(w & 31, combined);
            } else {
                val.remove(&(w & 31));
            }
            continue;
        }
        if (w & 0xfc00_0000) == 0x9400_0000 || (w & 0xffff_fc1f) == 0xd63f_0000 {
            for k in 0..19 {
                val.remove(&k);
            }
            val.remove(&30);
            continue;
        }
        if (w & 0xfc00_0000) == 0x1400_0000 {
            for k in 0..19 {
                val.remove(&k);
            }
            val.remove(&29);
            val.remove(&30);
            continue;
        }
        if w == 0xd65f_03c0 || (w & 0xffff_fc1f) == 0xd61f_0000 {
            val.clear();
            continue;
        }
        if (w & 0x0a00_0000) == 0x0800_0000 {
            if (w & 0x3a00_0000) == 0x2800_0000 {
                if ((w >> 22) & 1) != 0 {
                    val.remove(&(w & 31));
                    val.remove(&((w >> 10) & 31));
                }
                if ((w >> 23) & 1) != 0 || ((w >> 24) & 1) == 0 {
                    val.remove(&((w >> 5) & 31));
                }
            } else {
                let load = if (w & 0x3b00_0000) == 0x3900_0000 {
                    ((w >> 22) & 3) != 0
                } else {
                    if (w & 0x3b20_0000) == 0x3800_0000 && ((w >> 10) & 1) != 0 {
                        val.remove(&((w >> 5) & 31));
                    }
                    ((w >> 22) & 3) != 0
                        || matches!(w & 0x3f00_0000, 0x0800_0000 | 0x1800_0000 | 0x5800_0000 | 0x9800_0000)
                };
                if load {
                    val.remove(&(w & 31));
                }
            }
            continue;
        }
        if (w & 0x1c00_0000) == 0x1400_0000 && (w & 0xfff0_0000) != 0xd530_0000 {
            continue;
        }
        val.remove(&(w & 31));
    }
    out
}

/// Loader census summary matching `loader_census.py`'s discovery pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoaderCensus {
    /// `{slot_addr: "name" | "name1 / name2"}` stored by a dynamic proc loader.
    pub slots: BTreeMap<i64, String>,
    /// `{name: ref_count}` of slots loaded by code outside the loader.
    pub refs: BTreeMap<String, usize>,
    /// `{name: [insn_offset, ...]}` of non-loader call/load sites.
    pub sites: BTreeMap<String, Vec<usize>>,
}

/// Runs the loader census over `img[..text_end]` (`loader_census.py` `main`).
pub fn census(img: &[u8], text_end: usize) -> LoaderCensus {
    let n = text_end.min(img.len()) / 4;
    let words: Vec<u32> = (0..n).map(|i| u32_at(img, i * 4).unwrap()).collect();

    let cstr = |p: i64| -> Option<String> {
        let p_u = usize::try_from(p).ok()?;
        if p_u >= img.len() {
            return None;
        }
        let end = (p_u + 256).min(img.len());
        let nul = img[p_u..end].iter().position(|&b| b == 0)?;
        if nul == 0 {
            return None;
        }
        let slice = &img[p_u..p_u + nul];
        if !slice.iter().all(|&b| b.is_ascii()) {
            return None;
        }
        std::str::from_utf8(slice).ok().map(|s| s.to_string())
    };

    let mut raw_slots: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    let mut loader: BTreeSet<usize> = BTreeSet::new();
    let mut page: HashMap<u32, i64> = HashMap::new();

    if n >= 8 {
        for i in 4..(n - 3) {
            if let Some((rd, pg)) = adrp(words[i], i * 4) {
                page.insert(rd, pg);
            } else if let Some((d, base, imm)) = addimm(words[i])
                && let Some(&pg) = page.get(&base)
            {
                page.insert(d, pg.wrapping_add(imm as i64));
            }
            if !is_call(words[i]) {
                continue;
            }
            let mut name: Option<String> = None;
            for k in (i - 4)..(i - 1) {
                if let (Some((r_reg, r_pg)), Some((s_d, s_n, s_imm))) = (adrp(words[k], k * 4), addimm(words[k + 1]))
                    && (r_reg == 0 || r_reg == 1)
                    && s_n == r_reg
                    && s_d == r_reg
                {
                    name = cstr(r_pg.wrapping_add(s_imm as i64));
                }
            }
            let Some(name) = name else { continue };
            let r = adrp(words[i + 1], (i + 1) * 4);
            let l = ldr64(words[i + 2]);
            let s = str_x0(words[i + 1]);
            let s2 = str_x0(words[i + 2]);
            let at = if let (Some((r_reg, r_pg)), Some((_, l_n, l_off))) = (r, l)
                && l_n == r_reg
                && is_str_x0(words[i + 3], l.unwrap().0)
            {
                r_pg.wrapping_add(l_off as i64)
            } else if let (Some((r_reg, r_pg)), Some((s2_b, s2_off))) = (r, s2)
                && s2_b == r_reg
            {
                r_pg.wrapping_add(s2_off as i64)
            } else if let Some((s_b, s_off)) = s
                && page.contains_key(&s_b)
                && s_b != 0
                && s_b != 1
            {
                page[&s_b].wrapping_add(s_off as i64)
            } else {
                continue;
            };
            let entry = raw_slots.entry(at).or_default();
            if !entry.contains(&name) {
                entry.push(name);
            }
            for o in ((i - 4) * 4..(i + 4) * 4).step_by(4) {
                loader.insert(o);
            }
        }
    }

    let slots: BTreeMap<i64, String> = raw_slots
        .into_iter()
        .map(|(at, mut names)| {
            names.sort_by_key(|s| s.len());
            (at, names.join(" / "))
        })
        .collect();

    let got = got_values(img);
    let mut refs: BTreeMap<String, usize> = BTreeMap::new();
    let mut sites: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, at) in known_loads(&words, &got) {
        if let Some(nm) = slots.get(&at)
            && !loader.contains(&(i * 4))
        {
            *refs.entry(nm.clone()).or_insert(0) += 1;
            sites.entry(nm.clone()).or_default().push(i * 4);
        }
    }

    LoaderCensus { slots, refs, sites }
}
