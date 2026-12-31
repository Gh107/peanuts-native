// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Observation gates found by the SDK's own symbols in any build (`patch_nso.py` "Address regions" and StandardAllocator's gates):
//! VammManager::AllocateAddressRegion's entry and its one store of the new region's address, VammManager::FreeAddressRegion's entry, and
//! both StandardAllocator::Initialize overloads' entries. A module that defines none of them gets none.

use std::collections::BTreeMap;

use crate::jumptab::{fm, with_dis};
use crate::patches::ObsEntry;

pub const OBS_REGION_ASK: u32 = 22;
pub const OBS_REGION_GOT: u32 = 23;
pub const OBS_REGION_FREE: u32 = 24;
pub const OBS_STDALLOC_INIT: u32 = 25;

fn u32_at(img: &[u8], at: usize) -> Option<u32> {
    img.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

/// `nso_syms.defined(img)`: {name: (offset, size)} of the module's defined dynamic symbols; empty without a symbol table it can read.
pub fn defined(img: &[u8]) -> BTreeMap<String, (u64, u64)> {
    (|| -> Option<BTreeMap<String, (u64, u64)>> {
        let mod0 = u32_at(img, 4)? as usize;
        if img.get(mod0..mod0 + 4)? != b"MOD0" {
            return Some(BTreeMap::new());
        }
        let dyn_ = (mod0 as i64 + u32_at(img, mod0 + 4)? as i32 as i64) as usize;
        let mut tags: BTreeMap<i64, u64> = BTreeMap::new();
        for i in 0..4096 {
            let p = dyn_ + i * 16;
            let t = i64::from_le_bytes(img.get(p..p + 8)?.try_into().unwrap());
            let v = u64::from_le_bytes(img.get(p + 8..p + 16)?.try_into().unwrap());
            if t == 0 {
                break;
            }
            tags.entry(t).or_insert(v);
        }
        let (symtab, strtab) = (*tags.get(&6)? as usize, *tags.get(&5)? as usize);
        let n = match tags.get(&4) {
            Some(&h) => u32_at(img, h as usize + 4)? as usize,
            None => (strtab - symtab) / 24,
        };
        let mut out = BTreeMap::new();
        for i in 1..n {
            let p = symtab + i * 24;
            let name = u32_at(img, p)? as usize;
            let shndx = u16::from_le_bytes(img.get(p + 6..p + 8)?.try_into().unwrap());
            let value = u64::from_le_bytes(img.get(p + 8..p + 16)?.try_into().unwrap());
            let size = u64::from_le_bytes(img.get(p + 16..p + 24)?.try_into().unwrap());
            if shndx != 0 {
                let s = strtab + name;
                let end = img.get(s..)?.iter().position(|&b| b == 0)? + s;
                out.insert(img[s..end].iter().map(|&b| b as char).collect::<String>(), (value, size));
            }
        }
        Some(out)
    })()
    .unwrap_or_default()
}

/// `nso_code.out_store(img, start, size)`: (offset, register) of the one store through the out pointer (x1, copied once in the prologue).
fn out_store(img: &[u8], start: usize, size: usize) -> Result<(usize, u32), String> {
    let end = (start + size).min(img.len());
    // md.disasm: the function's instructions up to the first word Capstone cannot decode
    let mut ins = Vec::new();
    let mut a = start;
    while a + 4 <= end {
        let w = u32_at(img, a).unwrap();
        match with_dis(|d| d.one(w, a)) {
            Some(i) => ins.push(i),
            None => break,
        }
        a += 4;
    }
    let out: Vec<_> = ins.iter().take(16).filter(|i| i.mnemonic == "mov" && fm(r"x\d+, x1", &i.op_str).is_some()).collect();
    if out.len() != 1 {
        return Err("no single copy of the out pointer in the prologue".into());
    }
    let xb = out[0].op_str.split(',').next().unwrap().to_string();
    let st: Vec<_> = ins.iter().filter(|i| i.mnemonic == "str" && fm(&format!(r"x\d+, \[{xb}\]"), &i.op_str).is_some()).collect();
    if st.len() != 1 {
        return Err(format!("{} stores through the out pointer", st.len()));
    }
    let reg: u32 = st[0].op_str.split(',').next().unwrap()[1..].parse().map_err(|_| "store register".to_string())?;
    Ok((st[0].address, reg))
}

/// `region_gates() + stdalloc_gates()`: the gates to add after the registered ones. `taken(off)` says whether off is a rewrite site
/// or inside a window. The second value says which gates were not made and why.
pub fn sdk_gates(img: &[u8], text_end: usize, taken: &dyn Fn(usize) -> bool) -> (Vec<ObsEntry>, Vec<String>) {
    let sym = defined(img);
    let word = |off: usize| format!("{:08x}", u32_at(img, off).unwrap_or(0));
    let mut out = Vec::new();
    let mut why_not = Vec::new();
    let ask = sym.get("_ZN2nn2os6detail11VammManager21AllocateAddressRegionEPmm");
    let free = sym.get("_ZN2nn2os6detail11VammManager17FreeAddressRegionEm");
    if let (Some(&(ask_off, ask_size)), Some(&(free_off, _))) = (ask, free) {
        match out_store(img, ask_off as usize, ask_size as usize) {
            Err(e) => why_not.push(format!("no address region gates: {e}")),
            Ok((got, reg)) => {
                let sites = [
                    (ask_off as usize, OBS_REGION_ASK, "VammManager::AllocateAddressRegion entry: the size in x2".to_string()),
                    (got, OBS_REGION_GOT | reg << 8, format!("VammManager::AllocateAddressRegion: the new region's address in x{reg}, stored through the out pointer")),
                    (free_off as usize, OBS_REGION_FREE, "VammManager::FreeAddressRegion entry: the address in x1".to_string()),
                ];
                if let Some(&(off, _, _)) = sites.iter().find(|&&(off, _, _)| off >= text_end || taken(off)) {
                    why_not.push(format!("no address region gates: no observation gate possible at {off:#x}"));
                } else {
                    for (off, oid, reason) in sites {
                        out.push(ObsEntry { offset: off, oid, orig_word_hex: word(off), reason });
                    }
                }
            }
        }
    }
    for (name, b) in [("_ZN2nn3mem17StandardAllocator10InitializeEPvm", false), ("_ZN2nn3mem17StandardAllocator10InitializeEPvmb", true)] {
        let Some(&(off, _)) = sym.get(name) else { continue };
        let off = off as usize;
        if off >= text_end || taken(off) {
            why_not.push(format!("no StandardAllocator gate at {off:#x}: a rewrite site"));
            continue;
        }
        out.push(ObsEntry {
            offset: off,
            oid: OBS_STDALLOC_INIT,
            orig_word_hex: word(off),
            reason: format!(
                "StandardAllocator::Initialize(void *, size_t{}) entry: the size in x2, capped when the address in x1 is null",
                if b { ", bool" } else { "" }
            ),
        });
    }
    (out, why_not)
}
