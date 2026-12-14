// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors

//! Unreal Engine console variable (`TAutoConsoleVariable`) discovery (`packer/ue_cvar.py`).
//!
//! Finds registered console variables in `main` by their UTF-16 / UTF-32 names and static
//! registration sequences, emitting `# UE_CVAR:<name>\t<addr>` fixups.

use std::collections::{BTreeSet, HashMap};

const RET: u32 = 0xD65F_03C0;

/// Console variable names the host may write (`ue_cvar.py` `NAMES`, in exact output order).
pub const NAMES: &[&str] = &[
    "t.MaxFPS",
    "rhi.SyncInterval",
    "nvn.SyncInterval",
    "r.Streaming.PoolSize",
    "Project.FrameRateLimit",
];

#[inline]
fn word_at(img: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(img[off..off + 4].try_into().unwrap())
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
fn is_adrp(w: u32) -> bool {
    (w & 0x9F00_0000) == 0x9000_0000
}

#[inline]
fn add_imm(w: u32) -> Option<(u32, u32, u32)> {
    if (w & 0xFF80_0000) != 0x9100_0000 {
        return None;
    }
    Some((w & 31, (w >> 5) & 31, ((w >> 10) & 0xFFF) << (12 * ((w >> 22) & 1))))
}

fn registered_at(img: &[u8], text_end: usize, j: usize) -> Option<usize> {
    let name_add = add_imm(word_at(img, j))?;
    let nreg = name_add.0;
    if nreg != 1 && nreg != 2 {
        return None;
    }
    let mut val: HashMap<u32, i64> = HashMap::new();
    let mut name = false;
    let mut registered = false;
    let lo = j.saturating_sub(64);
    let hi = text_end.min(j + 192);

    let mut t = lo;
    while t + 4 <= hi {
        let u = word_at(img, t);
        let call = (u & 0xFC00_0000) == 0x9400_0000 || (u & 0xFFFF_FC1F) == 0xD63F_0000;
        if t < j && (call || (u & 0xFC00_0000) == 0x1400_0000 || u == RET) {
            val.clear();
            t += 4;
            continue;
        }
        if call {
            if !registered {
                if !name {
                    return None;
                }
                if (u >> 26) == 0x25 {
                    return val.get(&0).and_then(|&v| usize::try_from(v).ok());
                }
                if nreg != 1 {
                    return None;
                }
                registered = true;
            }
            for r in 0..19 {
                val.remove(&r);
            }
            name = false;
            t += 4;
            continue;
        }
        if (u & 0xFC00_0000) == 0x1400_0000 || u == RET {
            break;
        }
        if registered
            && (u & 0xFFC0_001F) == 0xF900_0000
            && ((u >> 10) & 0xFFF) == 2
            && let Some(&obj) = val.get(&((u >> 5) & 31))
        {
            return usize::try_from(obj).ok();
        }
        let a = add_imm(u);
        let d = u & 31;
        let mut v: Option<i64> = None;
        if is_adrp(u) {
            if registered && d == nreg {
                break;
            }
            v = Some(adrp_page(u, t));
        } else if let Some((_, an, aimm)) = a {
            v = val.get(&an).map(|&base| base + aimm as i64);
        } else if (u & 0xFFE0_FFE0) == 0xAA00_03E0 {
            v = val.get(&((u >> 16) & 31)).copied();
        } else if (u & 0x0A00_0000) == 0x0800_0000 {
            if ((u >> 22) & 1) == 0 {
                t += 4;
                continue;
            }
            if (u & 0x3A00_0000) == 0x2800_0000 {
                val.remove(&((u >> 10) & 31));
            }
        } else if (u & 0x1C00_0000) == 0x1400_0000 {
            t += 4;
            continue;
        }
        if d == nreg {
            name = t == j;
        }
        match v {
            None => {
                val.remove(&d);
            }
            Some(val_d) => {
                val.insert(d, val_d);
            }
        }
        t += 4;
    }
    None
}

fn encode_tchar_nul(name: &str, z: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity((name.len() + 1) * z);
    if z == 2 {
        for u in name.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out.extend_from_slice(&[0, 0]);
    } else {
        for c in name.chars() {
            out.extend_from_slice(&(c as u32).to_le_bytes());
        }
        out.extend_from_slice(&[0, 0, 0, 0]);
    }
    out
}

/// `(offset of TAutoConsoleVariable, reason)` for a single `name`, matching `ue_cvar.find`.
pub fn find(img: &[u8], text_end: usize, ro_off: usize, data_off: usize, name: &str) -> (Option<usize>, String) {
    let text_lim = text_end.min(img.len());
    let ro_start = ro_off.min(img.len());
    let ro_end = data_off.min(img.len());
    let mut objs = BTreeSet::new();

    for z in [2usize, 4usize] {
        let pat = encode_tchar_nul(name, z);
        if ro_end < ro_start + pat.len() {
            continue;
        }
        let mut search_from = ro_start;
        while search_from + pat.len() <= ro_end {
            let Some(rel) = img[search_from..ro_end].windows(pat.len()).position(|w| w == pat.as_slice()) else {
                break;
            };
            let s = search_from + rel;
            if s % z == 0 {
                let lo = (s & 0xFFF) as u32;
                let s_page = (s as i64) & !0xFFF;
                let mut j = 0usize;
                while j + 4 <= text_lim {
                    let w = word_at(img, j);
                    if let Some((_, an, aimm)) = add_imm(w)
                        && aimm == lo
                    {
                        let p_start = j.saturating_sub(20);
                        let has_adrp = (p_start..j)
                            .step_by(4)
                            .any(|i| is_adrp(word_at(img, i)) && (word_at(img, i) & 31) == an && adrp_page(word_at(img, i), i) == s_page);
                        if has_adrp && let Some(o) = registered_at(img, text_lim, j) {
                            objs.insert(o);
                        }
                    }
                    j += 4;
                }
            }
            search_from = s + z;
        }
    }

    if objs.is_empty() {
        return (None, format!("{name}: not registered"));
    }
    if objs.len() > 1 {
        let list: Vec<String> = objs.iter().map(|o| format!("{o:#x}")).collect();
        return (None, format!("[RED] {name}: registered at {} objects ({})", objs.len(), list.join(", ")));
    }
    let o = *objs.iter().next().unwrap();
    (Some(o), format!("{name} at {o:#x}"))
}

/// Discovers all `NAMES` registered once, preserving `NAMES` order, plus diagnostic reasons (`[RED]` first).
pub fn find_all(img: &[u8], text_end: usize, ro_off: usize, data_off: usize) -> (Vec<(String, usize)>, Vec<String>) {
    let mut found = Vec::new();
    let mut why = Vec::new();
    for &n in NAMES {
        let (o, r) = find(img, text_end, ro_off, data_off, n);
        if let Some(off) = o {
            found.push((n.to_string(), off));
        } else {
            why.push(r);
        }
    }
    why.sort_by_key(|r| !r.starts_with("[RED] "));
    (found, why)
}
