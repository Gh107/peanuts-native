// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors

//! Unreal Engine 4 / 5 `FMallocBinned3` discovery (`packer/ue_malloc.py`).
//!
//! Locates the `FMallocBinned3` vtable, slot layout, constructor, and constructor call sites
//! without a build ID; also recovers the UE 5.8.1 thread-local allocator pair (`tls_pair`) and
//! `GMalloc` / `GFixedMallocLocationPtr` GOT slot (`self_stores`).

use std::collections::{BTreeSet, HashMap};

use crate::loader_census::got_values;
use crate::ue_region::plt_stubs;

pub const OBS_UE_MALLOC: u32 = 21;
const TLS_SETTER: &str = "_ZN2nn2os32SetMemoryAllocatorForThreadLocalEPFPvmmEPFvS1_mE";
const NAME_UTF16: &[u8] = &[
    b'B', 0, b'i', 0, b'n', 0, b'n', 0, b'e', 0, b'd', 0, b'3', 0, 0, 0,
];
const RET: u32 = 0xD65F_03C0;

fn layout_name(slot: usize) -> Option<&'static str> {
    match slot {
        17 => Some("Unreal Engine 4.20"),
        19 => Some("Unreal Engine 4.26 / 4.27"),
        22 => Some("Unreal Engine 5"),
        26 => Some("Unreal Engine 5.6"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UeMallocFound {
    pub calls: Vec<usize>,
    pub vt: usize,
    pub slot: usize,
}

#[inline]
fn word_at(img: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(img[off..off + 4].try_into().unwrap())
}

#[inline]
fn u64_at(img: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(img[off..off + 8].try_into().unwrap())
}

#[inline]
fn adrp_page(w: u32, pc: usize) -> i64 {
    let mut imm = (((((w >> 5) & 0x7FFFF) << 2) | ((w >> 29) & 3)) as i64) << 12;
    if (imm & (1 << 32)) != 0 {
        imm -= 1 << 33;
    }
    ((pc as i64) & !0xFFF) + imm
}

#[inline]
fn is_adrp(w: u32, rd: Option<u32>) -> bool {
    (w & 0x9F00_0000) == 0x9000_0000 && rd.is_none_or(|r| (w & 31) == r)
}

#[inline]
fn add_imm(w: u32) -> Option<(u32, u32, u32)> {
    if (w & 0xFF80_0000) != 0x9100_0000 {
        return None;
    }
    Some((w & 31, (w >> 5) & 31, ((w >> 10) & 0xFFF) << (12 * ((w >> 22) & 1))))
}

#[inline]
fn adr_insn(w: u32, pc: usize) -> Option<(u32, i64)> {
    if (w & 0x9F00_0000) != 0x1000_0000 {
        return None;
    }
    let mut imm = ((((w >> 5) & 0x7FFFF) << 2) | ((w >> 29) & 3)) as i64;
    if (imm & (1 << 20)) != 0 {
        imm -= 1 << 21;
    }
    Some((w & 31, (pc as i64) + imm))
}

#[inline]
fn str64(w: u32) -> Option<(u32, u32, u32)> {
    if (w & 0xFFC0_0000) != 0xF900_0000 {
        return None;
    }
    Some((w & 31, (w >> 5) & 31, ((w >> 10) & 0xFFF) * 8))
}

#[inline]
fn ldr64(w: u32) -> Option<(u32, u32, u32)> {
    if (w & 0xFFC0_0000) != 0xF940_0000 {
        return None;
    }
    Some((w & 31, (w >> 5) & 31, ((w >> 10) & 0xFFF) * 8))
}

/// Discovers `FMallocBinned3` (`ue_malloc.find`).
pub fn find(img: &[u8], text_end: usize, ro_off: usize, data_off: usize) -> (Option<UeMallocFound>, String) {
    let text_lim = text_end.min(img.len());
    let ro_start = ro_off.min(img.len());
    let ro_end = data_off.min(img.len());

    let mut names = Vec::new();
    let mut search_from = ro_start;
    while search_from + NAME_UTF16.len() <= ro_end {
        let Some(rel) = img[search_from..ro_end].windows(NAME_UTF16.len()).position(|w| w == NAME_UTF16) else {
            break;
        };
        let s = search_from + rel;
        if s >= ro_off && s % 2 == 0 && (s == ro_off || img[s - 2..s] == [0, 0]) {
            names.push(s);
        }
        search_from = s + 1;
    }
    if names.is_empty() {
        return (None, "no FMallocBinned3 name".to_string());
    }
    if names.len() > 1 {
        let xs: Vec<String> = names.iter().map(|x| format!("{x:#x}")).collect();
        return (None, format!("[RED] {} FMallocBinned3 names: {}", names.len(), xs.join(", ")));
    }
    let s = names[0];
    let tail0 = 0x9100_0000 | (((s as u32) & 0xFFF) << 10);
    let s_page = (s as i64) & !0xFFF;

    let mut getters = Vec::new();
    let mut a = 4usize;
    while a + 8 <= text_lim {
        if word_at(img, a) == tail0
            && word_at(img, a + 4) == RET
            && is_adrp(word_at(img, a - 4), Some(0))
            && adrp_page(word_at(img, a - 4), a - 4) == s_page
        {
            getters.push(a - 4);
        }
        a += 4;
    }
    if getters.len() != 1 {
        return (None, format!("[RED] FMallocBinned3 name at {s:#x}: {} getters", getters.len()));
    }
    let g = getters[0] as u64;

    let rel = got_values(img);
    let value = |off: usize| -> u64 { rel.get(&off).copied().unwrap_or_else(|| u64_at(img, off)) };

    let mut slots: Vec<usize> = rel
        .iter()
        .filter(|&(&o, &v)| v == g && o >= data_off)
        .map(|(&o, _)| o)
        .collect();
    let mut off_scan = data_off;
    while off_scan + 8 <= img.len() {
        if off_scan % 8 == 0 && u64_at(img, off_scan) == g && !slots.contains(&off_scan) {
            slots.push(off_scan);
        }
        off_scan += 8;
    }
    if slots.len() != 1 {
        return (None, format!("[RED] FMallocBinned3 getter at {g:#x}: {} vtable slots", slots.len()));
    }

    let is_code = |v: u64| -> bool { v > 0 && v < text_end as u64 && v % 4 == 0 };
    let mut vt = slots[0];
    while vt >= data_off + 8 && is_code(value(vt - 8)) {
        vt -= 8;
    }
    let slot = (slots[0] - vt) / 8;

    if vt < 16 || value(vt - 16) != 0 {
        return (None, format!("[RED] FMallocBinned3 vtable at {vt:#x}: no zero offset to top before it"));
    }
    let rtti = value(vt - 8);
    if rtti != 0 {
        let type_name = if rel.contains_key(&(vt - 8))
            && (data_off as u64) <= rtti
            && rtti + 16 <= img.len() as u64
            && rtti % 8 == 0
        {
            rel.get(&(rtti as usize + 8)).copied()
        } else {
            None
        };
        let valid_rtti = type_name.is_some_and(|tn| {
            tn >= ro_off as u64
                && (tn as usize) <= data_off
                && img[tn as usize..data_off.min(img.len())].starts_with(b"14FMallocBinned3\0")
        });
        if !valid_rtti {
            return (None, format!("[RED] FMallocBinned3 vtable at {vt:#x}: RTTI does not name FMallocBinned3"));
        }
    }

    let Some(lay_name) = layout_name(slot) else {
        return (
            None,
            format!("[RED] FMallocBinned3 vtable at {vt:#x}: the name getter is slot {slot}, a slot layout the host does not know"),
        );
    };

    let dtor0 = value(vt) as i64;
    let dtor1 = value(vt + 8) as i64;
    let mut dtors = BTreeSet::new();
    dtors.insert(dtor0);
    dtors.insert(dtor1);

    let mut bl: HashMap<i64, Vec<usize>> = HashMap::new();
    let mut b_map: HashMap<i64, Vec<usize>> = HashMap::new();
    let mut target_set = BTreeSet::new();
    target_set.insert(dtor0);
    target_set.insert(dtor1);

    let mut pos = 0usize;
    while pos + 4 <= text_lim {
        let w = word_at(img, pos);
        let op = w >> 26;
        if op == 0x25 || op == 0x05 {
            let disp = ((((w & 0x3FF_FFFF) as i64) ^ 0x200_0000) - 0x200_0000) * 4;
            let t = (pos as i64) + disp;
            target_set.insert(t);
            if op == 0x25 {
                bl.entry(t).or_default().push(pos);
            } else {
                b_map.entry(t).or_default().push(pos);
            }
        }
        pos += 4;
    }
    let all_targets: Vec<i64> = target_set.into_iter().collect();

    let lo = (vt & 0xFFF) as u32;
    let vt_page = (vt as i64) & !0xFFF;
    let mut ctors = BTreeSet::new();
    let mut cur = 0usize;
    while cur + 4 <= text_lim {
        let w = word_at(img, cur);
        if (w & 0xFFC0_0000) == 0x9100_0000 && ((w >> 10) & 0xFFF) == lo {
            let n = (w >> 5) & 31;
            let d = w & 31;
            let p_start = cur.saturating_sub(32);
            let has_adrp = (p_start..cur)
                .step_by(4)
                .any(|p| is_adrp(word_at(img, p), Some(n)) && adrp_page(word_at(img, p), p) == vt_page);
            let q_end = text_lim.min(cur + 48);
            let has_str = (cur + 4..q_end)
                .step_by(4)
                .any(|q| q + 4 <= text_lim && (word_at(img, q) & 0xFFFF_FC1F) == (0xF900_0000 | d));
            if has_adrp && has_str {
                let idx = all_targets.partition_point(|&t| t <= cur as i64);
                let start = if idx > 0 { Some(all_targets[idx - 1]) } else { None };
                let Some(start) = start else {
                    return (None, format!("[RED] FMallocBinned3 vtable at {vt:#x}: no function start for its store at {cur:#x}"));
                };
                let has_ret = if start >= 0 {
                    ((start as usize)..cur).step_by(4).any(|q| word_at(img, q) == RET)
                } else {
                    false
                };
                if has_ret {
                    return (None, format!("[RED] FMallocBinned3 vtable at {vt:#x}: no function start for its store at {cur:#x}"));
                }
                if !dtors.contains(&start) {
                    ctors.insert(start);
                }
            }
        }
        cur += 4;
    }

    if ctors.len() != 1 {
        let xs: Vec<String> = ctors.iter().map(|x| format!("{x:#x}")).collect();
        return (None, format!("[RED] FMallocBinned3 vtable at {vt:#x}: {} constructors ({})", ctors.len(), xs.join(", ")));
    }
    let c = *ctors.iter().next().unwrap();
    let calls = bl.get(&c).cloned().unwrap_or_default();
    let jumps = b_map.get(&c).map(|v| v.len()).unwrap_or(0);
    if calls.is_empty() || jumps > 0 {
        return (
            None,
            format!("[RED] FMallocBinned3 constructor at {c:#x}: {} calls and {jumps} jumps", calls.len()),
        );
    }

    let called: Vec<String> = calls.iter().map(|a| format!("{a:#x}")).collect();
    let why = format!(
        "FMallocBinned3 ({lay_name}): its constructor at {c:#x}, called at {}; its vtable {vt:#x}, the name getter slot {slot}",
        called.join(", ")
    );
    (Some(UeMallocFound { calls, vt, slot }), why)
}

fn made(img: &[u8], reg: u32, lo: isize, hi: usize) -> Option<i64> {
    let mut val: HashMap<u32, i64> = HashMap::new();
    let mut t = lo.max(0) as usize;
    while t + 4 <= hi {
        let w = word_at(img, t);
        if let Some((d, addr)) = adr_insn(w, t) {
            val.insert(d, addr);
        } else if is_adrp(w, None) {
            val.insert(w & 31, adrp_page(w, t));
        } else if let Some((d, n, imm)) = add_imm(w)
            && let Some(&base) = val.get(&n)
        {
            val.insert(d, base + imm as i64);
        } else {
            let rd = w & 31;
            if val.contains_key(&rd) && (w & 0x1F00_0000) != 0x1400_0000 {
                val.remove(&rd);
            }
        }
        t += 4;
    }
    val.get(&reg).copied()
}

/// `(alloc, free)` callbacks of `nn::os::SetMemoryAllocatorForThreadLocal` (`ue_malloc.tls_pair`).
pub fn tls_pair(img: &[u8], text_end: usize, calls: &[usize]) -> Option<(usize, usize)> {
    let stubs = plt_stubs(img, text_end, TLS_SETTER);
    if stubs.is_empty() {
        return None;
    }
    let text_lim = text_end.min(img.len());
    let first_branch = |cb: usize| -> Option<usize> {
        let mut t = cb;
        let lim = text_lim.min(cb + 48);
        while t + 4 <= lim {
            let w = word_at(img, t);
            if (w & 0x7C00_0000) == 0x1400_0000 || w == RET {
                return Some(t);
            }
            t += 4;
        }
        None
    };

    let mut found: BTreeSet<(usize, usize)> = BTreeSet::new();
    for &c in calls {
        let Some(obj) = made(img, 0, c as isize - 16, c) else { continue };
        let mut t = c + 4;
        let lim = text_lim.min(c + 0x100);
        while t + 4 <= lim {
            let w = word_at(img, t);
            if (w & 0x7C00_0000) != 0x1400_0000 {
                t += 4;
                continue;
            }
            let off_raw = (w & 0x3FF_FFFF) as i64;
            let off = if (off_raw & 0x200_0000) != 0 { off_raw - 0x400_0000 } else { off_raw };
            let target = (t as i64) + 4 * off;
            if target < 0 || !stubs.contains(&(target as usize)) {
                t += 4;
                continue;
            }
            if let (Some(a0), Some(a1)) = (made(img, 0, t as isize - 64, t), made(img, 1, t as isize - 64, t))
                && let (Ok(cb0), Ok(cb1)) = (usize::try_from(a0), usize::try_from(a1))
            {
                let ok0 = first_branch(cb0).is_some_and(|b| made(img, 0, cb0 as isize, b) == Some(obj));
                let ok1 = first_branch(cb1).is_some_and(|b| made(img, 0, cb1 as isize, b) == Some(obj));
                if ok0 && ok1 {
                    found.insert((cb0, cb1));
                }
            }
            break;
        }
    }
    if found.len() == 1 {
        found.into_iter().next()
    } else {
        None
    }
}

/// `(GMalloc, GOT slot)` published by the cut constructor (`ue_malloc.self_stores`).
pub fn self_stores(img: &[u8], text_end: usize, calls: &[usize]) -> (usize, usize) {
    if calls.is_empty() {
        return (0, 0);
    }
    let text_lim = text_end.min(img.len());
    let w = word_at(img, calls[0]);
    let off_raw = (w & 0x3FF_FFFF) as i64;
    let off = if (off_raw & 0x200_0000) != 0 { off_raw - 0x400_0000 } else { off_raw };
    let Ok(ctor) = usize::try_from((calls[0] as i64) + 4 * off) else {
        return (0, 0);
    };

    let mut this: BTreeSet<u32> = [0].into_iter().collect();
    let mut page: HashMap<u32, i64> = HashMap::new();
    let mut addr: HashMap<u32, i64> = HashMap::new();
    let mut got: HashMap<u32, i64> = HashMap::new();
    let mut glob: BTreeSet<i64> = BTreeSet::new();
    let mut slot: BTreeSet<(i64, i64)> = BTreeSet::new();

    let mut t = ctor;
    let lim = text_lim.min(ctor.saturating_add(0x2000));
    while t + 4 <= lim {
        let u = word_at(img, t);
        if u == RET {
            break;
        }
        if (u & 0xFC00_0000) == 0x9400_0000 || (u & 0xFFFF_FC1F) == 0xD63F_0000 {
            for r in 0..19 {
                this.remove(&r);
                page.remove(&r);
                addr.remove(&r);
                got.remove(&r);
            }
            t += 4;
            continue;
        }
        if (u & 0xFFE0_FFE0) == 0xAA00_03E0 {
            let d = u & 31;
            let src = (u >> 16) & 31;
            if this.contains(&src) {
                this.insert(d);
            } else {
                this.remove(&d);
            }
            t += 4;
            continue;
        }
        if is_adrp(u, None) {
            let d = u & 31;
            page.insert(d, adrp_page(u, t));
            this.remove(&d);
            t += 4;
            continue;
        }
        if let Some((d, n, imm)) = add_imm(u) {
            if let Some(&pg) = page.get(&n) {
                addr.insert(d, pg + imm as i64);
            }
            if d != n || !addr.contains_key(&d) {
                this.remove(&d);
            }
            t += 4;
            continue;
        }
        if let Some((lt, ln, loff)) = ldr64(u) {
            if let Some(&pg) = page.get(&ln) {
                got.insert(lt, pg + loff as i64);
            }
            this.remove(&lt);
            t += 4;
            continue;
        }
        if let Some((st, sn, soff)) = str64(u) {
            if this.contains(&st) && page.contains_key(&sn) {
                glob.insert(page[&sn] + soff as i64);
            } else if soff == 0 && got.contains_key(&sn) && addr.contains_key(&st) {
                slot.insert((got[&sn], addr[&st]));
            }
        }
        t += 4;
    }

    if glob.len() == 1 {
        let g = *glob.iter().next().unwrap();
        let s: Vec<i64> = slot.iter().filter(|&&(_, v)| v == g).map(|&(k, _)| k).collect();
        if s.len() == 1
            && let (Ok(gu), Ok(su)) = (usize::try_from(g), usize::try_from(s[0]))
        {
            return (gu, su);
        }
    }
    (0, 0)
}
