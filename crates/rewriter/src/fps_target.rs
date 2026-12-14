// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors

//! Target frame rate discovery (`packer/fps_target.py`).
//!
//! Finds the `(global_pointer_off, field_off)` pair in `main` used to compute `60.0 / target`
//! across at least `MIN_READERS` readers and written with immediate `30` (and optionally `60`).

use std::collections::BTreeMap;

use crate::loader_census::got_values;

pub const MIN_READERS: usize = 8;
const SIXTY: u32 = 0x4270_0000;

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
fn movz_w(w: u32) -> Option<(u32, u32)> {
    if (w & 0xFF80_0000) != 0x5280_0000 {
        return None;
    }
    Some((w & 31, ((w >> 5) & 0xFFFF) << (16 * ((w >> 21) & 1))))
}

#[inline]
fn writes(u: u32) -> Option<u32> {
    if (u & 0x0A00_0000) == 0x0800_0000 {
        if ((u >> 22) & 1) == 0 || ((u >> 26) & 1) != 0 {
            return None;
        }
        return Some(u & 31);
    }
    if (u & 0x1C00_0000) == 0x1400_0000 {
        return None;
    }
    if (u & 0x1F00_0000) == 0x1E00_0000
        && ((u >> 29) & 1) == 0
        && (u & 0xFFFF_FC00) != 0x1E26_0000
        && (u & 0xFFFF_FC00) != 0x9E66_0000
    {
        return None;
    }
    Some(u & 31)
}

fn page_of(img: &[u8], i: usize, a: u32) -> Option<i64> {
    let stop = i.saturating_sub(24) as isize;
    let mut k = i as isize - 4;
    while k > stop {
        let ku = k as usize;
        let u = word_at(img, ku);
        if is_adrp(u) && (u & 31) == a {
            return Some(adrp_page(u, ku));
        }
        if writes(u) == Some(a) {
            return None;
        }
        k -= 4;
    }
    None
}

fn global_of(img: &[u8], rel_cache: &mut Option<BTreeMap<usize, u64>>, i: usize, b: u32) -> Option<i64> {
    let stop = i.saturating_sub(40) as isize;
    let mut k = i as isize - 4;
    while k > stop {
        let ku = k as usize;
        let u = word_at(img, ku);
        if (u & 31) == b && (u & 0xFFC0_0000) == 0xF940_0000 {
            if ((u >> 10) & 0xFFF) != 0 {
                return None;
            }
            let a = (u >> 5) & 31;
            let stop2 = ku.saturating_sub(32) as isize;
            let mut k2 = ku as isize - 4;
            while k2 > stop2 {
                let k2u = k2 as usize;
                let v = word_at(img, k2u);
                if (v & 31) != a {
                    k2 -= 4;
                    continue;
                }
                if (v & 0xFFC0_0000) == 0x9100_0000 && ((v >> 5) & 31) == a {
                    let page = page_of(img, k2u, a)?;
                    return Some(page + ((v >> 10) & 0xFFF) as i64);
                }
                if (v & 0xFFC0_0000) == 0xF940_0000 && ((v >> 5) & 31) == a {
                    let page = page_of(img, k2u, a)?;
                    if rel_cache.is_none() {
                        *rel_cache = Some(got_values(img));
                    }
                    let slot = page + (((v >> 10) & 0xFFF) * 8) as i64;
                    return usize::try_from(slot)
                        .ok()
                        .and_then(|su| rel_cache.as_ref().unwrap().get(&su).copied())
                        .map(|val| val as i64);
                }
                return None;
            }
            return None;
        }
        if writes(u) == Some(b) {
            return None;
        }
        k -= 4;
    }
    None
}

/// Discovers `(global_ptr_off, field_off)` (`fps_target.find`).
pub fn find(img: &[u8], text_end: usize, _ro_off: usize, data_off: usize) -> (Option<(usize, usize)>, String) {
    let text_lim = text_end.min(img.len());
    let mut rel_cache: Option<BTreeMap<usize, u64>> = None;
    let mut readers: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
    let mut stores: BTreeMap<(usize, usize), Vec<(usize, u32)>> = BTreeMap::new();

    let mut i = 0usize;
    while i + 4 <= text_lim {
        let u = word_at(img, i);
        if (u & 0xFFC0_0000) == 0xBD40_0000 {
            let t = u & 31;
            let b = (u >> 5) & 31;
            let f = (((u >> 10) & 0xFFF) * 4) as usize;
            let conv = (i + 4..text_lim.min(i + 24))
                .step_by(4)
                .find(|&k| k + 4 <= text_lim && (word_at(img, k) & 0xFFFF_FFE0) == (0x5E21_D800 | (t << 5)));
            if let Some(conv_k) = conv {
                let c = word_at(img, conv_k) & 31;
                let div = (conv_k + 4..text_lim.min(conv_k + 20)).step_by(4).find(|&k| {
                    k + 4 <= text_lim && (word_at(img, k) & 0xFFE0_FC00) == 0x1E20_1800 && ((word_at(img, k) >> 16) & 31) == c
                });
                if let Some(div_k) = div {
                    let m = (word_at(img, div_k) >> 5) & 31;
                    let stop_fm = div_k.saturating_sub(48) as isize;
                    let mut fm = None;
                    let mut k = div_k as isize - 4;
                    while k > stop_fm {
                        let ku = k as usize;
                        if (word_at(img, ku) & 0xFFFF_FC1F) == (0x1E27_0000 | m) {
                            fm = Some(ku);
                            break;
                        }
                        k -= 4;
                    }
                    if let Some(fm_k) = fm {
                        let target_reg = (word_at(img, fm_k) >> 5) & 31;
                        let stop_z = fm_k.saturating_sub(32) as isize;
                        let mut has_sixty = false;
                        let mut kz = fm_k as isize - 4;
                        while kz > stop_z {
                            if movz_w(word_at(img, kz as usize)) == Some((target_reg, SIXTY)) {
                                has_sixty = true;
                                break;
                            }
                            kz -= 4;
                        }
                        if has_sixty
                            && let Some(g) = global_of(img, &mut rel_cache, i, b)
                            && g >= data_off as i64
                        {
                            readers.entry((g as usize, f)).or_default().push(i);
                        }
                    }
                }
            }
        } else if (u & 0xFFC0_0000) == 0xB900_0000 {
            let k_ = u & 31;
            let b = (u >> 5) & 31;
            let f = (((u >> 10) & 0xFFF) * 4) as usize;
            let stop_v = i.saturating_sub(32) as isize;
            let mut val = None;
            let mut kv = i as isize - 4;
            while kv > stop_v {
                if let Some((reg, imm)) = movz_w(word_at(img, kv as usize))
                    && reg == k_
                {
                    val = Some(imm);
                    break;
                }
                kv -= 4;
            }
            if let Some(v) = val
                && (v == 30 || v == 60)
                && let Some(g) = global_of(img, &mut rel_cache, i, b)
                && g >= data_off as i64
            {
                stores.entry((g as usize, f)).or_default().push((i, v));
            }
        }
        i += 4;
    }

    let found: Vec<(usize, usize)> = readers
        .iter()
        .filter(|&(gf, r)| r.len() >= MIN_READERS && stores.get(gf).is_some_and(|st| st.iter().any(|&(_, v)| v == 30)))
        .map(|(&gf, _)| gf)
        .collect();

    if found.is_empty() {
        let best = readers.iter().max_by_key(|(_, r)| r.len());
        let suffix = match best {
            Some((&(g, f), r)) => {
                let st_vals: Vec<u32> = stores.get(&(g, f)).map(|v| v.iter().map(|&(_, val)| val).collect()).unwrap_or_default();
                format!(" (most readers: {} of [{g:#x}]+{f:#x}, stores {st_vals:?})", r.len())
            }
            None => String::new(),
        };
        return (None, format!("no target frame rate{suffix}"));
    }
    if found.len() > 1 {
        let xs: Vec<String> = found.iter().map(|&(g, f)| format!("[{g:#x}]+{f:#x}")).collect();
        return (None, format!("[RED] target frame rate: {} qualify", xs.join(", ")));
    }
    let (g, f) = found[0];
    let st_desc: Vec<String> = stores[&(g, f)].iter().map(|&(a, v)| format!("{v} at {a:#x}")).collect();
    let why = format!(
        "target frame rate at [{g:#x}]+{f:#x}: {} readers of 60 / target, set to {}",
        readers[&(g, f)].len(),
        st_desc.join(", ")
    );
    (Some((g, f)), why)
}
