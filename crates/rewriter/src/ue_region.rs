// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Unreal Engine 4 / 5's engine address region in main (`packer/ue_region.py`), found by the engine's own code without a build ID: observation
//! gate OBS_UE_REGION goes on the store of the region's size right before nninitStartup reserves it, the size register in the gate number's upper
//! bits; the host gives the region what the alias region has room for. The chain, each link unique or nothing is gated, as the Python documents it.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::jumptab::{with_dis, Ins, OpKind};
use crate::sdkgates::defined;

pub const OBS_UE_REGION: u32 = 26;
const OPTION: &[u8] = b"SwitchVirtualAddressSpaceSize";
const ALLOCATE: &str = "_ZN2nn2os21AllocateAddressRegionEPmm";

fn word(img: &[u8], a: usize) -> u32 {
    u32::from_le_bytes(img[a..a + 4].try_into().unwrap())
}

fn is_branch(ins: &Ins) -> bool {
    matches!(ins.mnemonic.as_str(), "b" | "bl" | "br" | "blr" | "ret" | "cbz" | "cbnz" | "tbz" | "tbnz") || ins.mnemonic.starts_with("b.")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Val {
    C(u64),
    Page,
    Lo(i64),
}

/// `size_store(img, call, start)`: (size store offset, its register S, a later instruction that sets x1 to the same constant) or why not.
fn size_store(img: &[u8], call: usize, start: usize) -> Result<(usize, u32, Option<usize>), String> {
    let mut a = call;
    while a >= start + 4 && (a as i64 - call as i64) > -64 {
        match with_dis(|d| d.one(word(img, a - 4), a - 4)) {
            Some(i) if is_branch(&i) => break,
            _ => {}
        }
        a -= 4;
    }
    let mut vals: HashMap<String, Val> = HashMap::new();
    let mut stores: Vec<(usize, Option<u32>, i64, Option<Val>)> = Vec::new();
    let mut last: HashMap<String, usize> = HashMap::new();
    let mut p = a;
    while p < call {
        let Some(ins) = with_dis(|d| d.one(word(img, p), p)) else { break };
        p += 4;
        let ops = &ins.ops;
        let m = ins.mnemonic.as_str();
        let reg = |i: usize| ops.get(i).and_then(|o| o.reg.clone()).unwrap_or_default();
        if m == "str"
            && reg(0).starts_with('x')
            && ops.get(1).map(|o| o.kind == OpKind::Mem).unwrap_or(false)
            && !ins.writeback
            && ops[1].index.is_none()
        {
            let r0 = reg(0);
            let s = if r0 != "xzr" { r0[1..].parse::<u32>().ok() } else { None };
            stores.push((ins.address, s, ops[1].disp, vals.get(&r0).copied()));
            continue;
        }
        let d = if ops.first().map(|o| o.kind == OpKind::Reg).unwrap_or(false) { reg(0) } else { String::new() };
        let mut v: Option<Val> = None;
        if d.starts_with('x') {
            if m == "mov" && ops.get(1).map(|o| o.kind == OpKind::Imm).unwrap_or(false) {
                v = Some(Val::C(ops[1].imm as u64));
            } else if m == "mov" && ops.get(1).map(|o| o.kind == OpKind::Reg).unwrap_or(false) {
                v = vals.get(&reg(1)).copied();
            } else if m == "adrp" {
                v = Some(Val::Page);
            } else if m == "add" && ops.len() == 3 && ops[2].kind == OpKind::Imm && vals.get(&reg(1)) == Some(&Val::Page) {
                v = Some(Val::Lo(ops[2].imm));
            }
        }
        let written: BTreeSet<String> = ins.writes.iter().flatten().map(|w| w.replacen('w', "x", 1)).collect();
        for x in written {
            vals.remove(&x);
            last.insert(x, ins.address);
        }
        if let Some(v) = v {
            vals.insert(d, v);
        }
    }
    let x0 = match vals.get("x0") {
        Some(Val::Lo(lo)) => *lo,
        _ => return Err("x0 is no base variable".into()),
    };
    let stores: Vec<_> = stores.into_iter().filter(|s| s.2 == x0 + 8).collect();
    let Some(&(off, s, _, val)) = stores.last() else { return Err("no store of the size beside the base variable".into()) };
    let Some(s) = s else { return Err("the size stored is xzr".into()) };
    if let Some(&x1_at) = last.get("x1") {
        if x1_at > off {
            let s_last = last.get(&format!("x{s}")).copied().unwrap_or(off);
            if matches!(val, Some(Val::C(_))) && vals.get("x1").copied() == val && s_last <= off {
                return Ok((off, s, Some(x1_at)));
            }
            return Err(format!("x1 written after the size store at {off:#x}"));
        }
    }
    if s != 1 && (!matches!(val, Some(Val::C(_))) || vals.get("x1").copied() != val) {
        return Err(format!("x1 is not the x{s} stored at {off:#x}"));
    }
    Ok((off, s, None))
}

/// `plt_stubs(img, text_end, name)`: offsets of the PLT stubs of the import name.
pub(crate) fn plt_stubs(img: &[u8], text_end: usize, name: &str) -> BTreeSet<usize> {
    let slots = (|| -> Option<BTreeSet<u64>> {
        let u32_at = |p: usize| img.get(p..p + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        let u64_at = |p: usize| img.get(p..p + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
        let m = u32_at(4)? as usize;
        if img.get(m..m + 4)? != b"MOD0" {
            return Some(BTreeSet::new());
        }
        let dyn_ = (m as i64 + u32_at(m + 4)? as i32 as i64) as usize;
        let mut tags: BTreeMap<i64, u64> = BTreeMap::new();
        for k in 0..4096 {
            let t = u64_at(dyn_ + 16 * k)? as i64;
            let v = u64_at(dyn_ + 16 * k + 8)?;
            if t == 0 {
                break;
            }
            tags.entry(t).or_insert(v);
        }
        if tags.get(&20) != Some(&7) {
            return Some(BTreeSet::new());
        }
        let (jmprel, sz, symtab, strtab) = (*tags.get(&23)?, *tags.get(&2)?, *tags.get(&6)?, *tags.get(&5)?);
        let mut slots = BTreeSet::new();
        let mut r = jmprel;
        while r < jmprel + sz {
            let slot = u64_at(r as usize)?;
            let info = u64_at(r as usize + 8)?;
            u64_at(r as usize + 16)?;
            r += 24;
            if info & 0xffffffff != 1026 {
                continue;
            }
            let n = (strtab + u32_at((symtab + (info >> 32) * 24) as usize)? as u64) as usize;
            let e = img.get(n..)?.iter().position(|&b| b == 0)? + n;
            if &img[n..e] == name.as_bytes() {
                slots.insert(slot);
            }
        }
        Some(slots)
    })()
    .unwrap_or_default();
    let mut out = BTreeSet::new();
    if slots.is_empty() {
        return out;
    }
    let pat = 0xD61F0220u32.to_le_bytes();
    let lim = text_end.min(img.len());
    let mut a = 0usize;
    while a + 4 <= lim {
        if img[a..a + 4] != pat {
            a += 1;
            continue;
        }
        let here = a;
        a += 1;
        if here % 4 != 0 || here < 12 {
            continue;
        }
        let (p, l, d) = (word(img, here - 12), word(img, here - 8), word(img, here - 4));
        if p & 0x9F00001F != 0x90000010 || l & 0xFFC003FF != 0xF9400211 || d & 0xFFC003FF != 0x91000210 {
            continue;
        }
        let mut page: i64 = (((((p >> 5) & 0x7FFFF) << 2) | ((p >> 29) & 3)) as i64) << 12;
        if page & (1 << 32) != 0 {
            page -= 1 << 33;
        }
        let lo = (((l >> 10) & 0xFFF) * 8) as i64;
        if ((d >> 10) & 0xFFF) as i64 == lo && slots.contains(&((((here - 12) & !0xFFF) as i64 + page + lo) as u64)) {
            out.insert(here - 12);
        }
    }
    out
}

fn addi(d: u32, n: u32, imm: u32) -> u32 {
    0x91000000 | (imm << 10) | (n << 5) | d
}
fn ldrx(t: u32, n: u32, imm: u32) -> u32 {
    0xF9400000 | (imm << 10) | (n << 5) | t
}
fn strx(t: u32, n: u32, imm: u32) -> u32 {
    0xF9000000 | (imm << 10) | (n << 5) | t
}
fn adrp_page(w: u32, pc: usize) -> i64 {
    let mut imm: i64 = (((((w >> 5) & 0x7FFFF) << 2) | ((w >> 29) & 3)) as i64) << 12;
    if imm & (1 << 32) != 0 {
        imm -= 1 << 33;
    }
    (pc as i64 & !0xFFF) + imm
}

/// `startup_size_store(img, call, helper)`: UE 5.4.3 stores the size in startup, then calls a shared reservation helper.
fn startup_size_store(img: &[u8], call: usize, helper: usize) -> bool {
    let address = |pc: usize, reg: u32| -> Option<i64> {
        let (page, add) = (word(img, pc), word(img, pc + 4));
        if (page & 0x9F000000) == 0x90000000 && page & 31 == reg && add & !(0xfff << 10) == addi(reg, reg, 0) {
            return Some(adrp_page(page, pc) + ((add >> 10) & 0xfff) as i64);
        }
        None
    };
    if call < 36 || helper + 32 > img.len() {
        return false;
    }
    let want = [ldrx(8, 19, 0), addi(9, 8, 4095), 0xf100011f, 0xb26113e8, 0x9274cd29, 0x9a890108, strx(8, 19, 0)];
    if (0..7).any(|i| word(img, call - 28 + 4 * i) != want[i]) {
        return false;
    }
    if word(img, helper) != 0xa9bf7bfd || word(img, helper + 4) != addi(29, 31, 0) {
        return false;
    }
    let want2 = [ldrx(8, 0, 1), addi(8, 8, 4095), 0x9274cd01, strx(1, 0, 1)];
    if (0..4).any(|i| word(img, helper + 16 + 4 * i) != want2[i]) {
        return false;
    }
    match address(helper + 8, 0) {
        Some(base) => address(call - 36, 19) == Some(base + 8),
        None => false,
    }
}

/// The gate site, the size register, and the instruction to make mov x1, xS.
pub type Site = (usize, u32, Option<usize>);

/// `find(img, text_end, ro_off, data_off)`: the site, or None, and why; the reason starts `[RED] ` when the option is there but the
/// reservation is not found.
pub fn find(img: &[u8], text_end: usize, ro_off: usize, data_off: usize) -> (Option<Site>, String) {
    if !img.get(ro_off..data_off.min(img.len())).is_some_and(|ro| ro.windows(OPTION.len()).any(|w| w == OPTION)) {
        return (None, "no engine region option".into());
    }
    let syms = defined(img);
    let Some(&sym) = syms.get("nninitStartup") else {
        return (None, "[RED] Unreal's engine region option but no nninitStartup symbol".into());
    };
    let stubs = plt_stubs(img, text_end, ALLOCATE);
    if stubs.is_empty() {
        return (None, "[RED] Unreal's engine region option but no nn::os::AllocateAddressRegion import".into());
    }
    let w = |a: usize| word(img, a);
    let target = |a: usize| (a as i64 + ((((w(a) & 0x3FFFFFF) ^ 0x2000000) as i64) - 0x2000000) * 4) as usize;
    let mut starts: BTreeSet<usize> = syms.values().filter(|&&(o, n)| n != 0 && (o as usize) < text_end).map(|&(o, _)| o as usize).collect();
    let lim = text_end.min(img.len());
    for (i, &b) in img[..lim].iter().enumerate() {
        if (0x94..=0x97).contains(&b) && i >= 3 {
            let a = i - 3;
            if a % 4 == 0 && w(a) >> 26 == 0x25 {
                starts.insert(target(a));
            }
        }
    }
    let starts: Vec<usize> = starts.into_iter().collect();
    let end = |a: usize| {
        let k = starts.partition_point(|&s| s <= a);
        if k < starts.len() { starts[k] } else { text_end }
    };
    let entry = sym.0 as usize;
    let fns: Vec<usize> = if w(entry) >> 26 == 0x05 {
        vec![target(entry)]
    } else {
        let mut v = vec![entry];
        let mut a = entry;
        while a < entry + sym.1 as usize {
            if w(a) >> 26 == 0x25 {
                v.push(target(a));
            }
            a += 4;
        }
        v
    };
    // (the call, the function it is in, the site)
    let mut found: Vec<(usize, usize, Site)> = Vec::new();
    let mut why = String::new();
    for &start in &fns {
        let mut p = start;
        while p < end(start) {
            if w(p) >> 26 == 0x25 {
                let callee = target(p);
                if !stubs.contains(&callee) {
                    if p - start >= 36 && callee + 36 <= text_end && w(callee + 32) >> 26 == 0x25 && stubs.contains(&target(callee + 32)) && startup_size_store(img, p, callee) {
                        found.push((callee + 32, start, (p - 4, 8, None)));
                    }
                } else {
                    match size_store(img, p, start) {
                        Ok(got) => found.push((p, start, got)),
                        Err(no) => why.push_str(&format!("; {p:#x}: {no}")),
                    }
                }
            }
            p += 4;
        }
    }
    let [(call, start, site @ (off, s, x1_mov))] = found[..] else {
        let list = fns.iter().map(|f| format!("{f:#x}")).collect::<Vec<_>>().join(", ");
        return (None, format!("[RED] Unreal's engine region: {} reservations in nninitStartup ({list}){why}", found.len()));
    };
    let x1 = x1_mov.map_or(String::new(), |a| format!(", x1 set from it at {a:#x}"));
    (Some(site), format!("Unreal's engine region: reserved at {call:#x} from nninitStartup's {start:#x}, its size stored from x{s} at {off:#x}{x1}"))
}
