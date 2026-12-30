// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Control sections in main that no container holds: shaders compiled offline whose control section and code area the
//! game's code hands to NVN itself. The Rust side of `raw_shaders` in `packer/shader_split.py`, whose comments say which
//! game showed each rule.

use std::collections::{HashMap, HashSet};

use super::{find_all, glslc_layout, ExtractedShader};
use crate::dedup::ShaderCollector;
use crate::error::SplitError;
use crate::types::{
    check_shader, glslc_stage, sph_stage, u32_le, u64_le, ShaderStage, BNSH_MAGIC, CS_MAGIC,
    CTL_MAGIC, GFX_MAGIC, GLSLC_MAGIC,
};

fn w(d: &[u8], o: usize) -> Option<usize> {
    u32_le(d, o).map(|v| v as usize)
}

/// A module image's relative relocations, (slot, target) in the order of its tables: RELA and the packed RELR.
fn rel_targets(d: &[u8]) -> Vec<(usize, usize)> {
    let q = |o: usize| {
        o.checked_add(8)
            .filter(|end| *end <= d.len())
            .and_then(|_| u64_le(d, o))
            .and_then(|v| usize::try_from(v).ok())
    };
    let (mut out, mut tags) = (Vec::new(), HashMap::new());
    let Some(mut o) = w(d, 4).and_then(|m| {
        let dynamic = u32_le(d, m.checked_add(4)?)? as i32;
        m.checked_add_signed(dynamic as isize)
    }) else {
        return out;
    };
    while let (Some(tag), Some(v)) = (q(o), q(o.saturating_add(8))) {
        if tag == 0 {
            break;
        }
        tags.entry(tag).or_insert(v);
        o += 16;
    }
    // a table's range, ended at the image's end
    let table = |at: usize, size: usize| {
        let start = *tags.get(&at)?;
        let len = tags.get(&size).copied().unwrap_or(0);
        Some(start..start.saturating_add(len).min(d.len()))
    };
    for e in table(7, 8).into_iter().flat_map(|r| r.step_by(24)) {
        if let (Some(off), Some(info), Some(add)) = (q(e), q(e + 8), q(e + 16)) {
            if info & 0xffff_ffff == 0x403 && off < d.len() {
                out.push((off, add));
            }
        }
    }
    let mut next = 0usize;
    for e in table(36, 35).into_iter().flat_map(|r| r.step_by(8)).map_while(q) {
        if e & 1 == 0 {
            out.extend(q(e).map(|v| (e, v)));
            next = e.saturating_add(8);
            continue;
        }
        for b in (0..63usize).filter(|b| e >> (b + 1) & 1 != 0) {
            let s = next.saturating_add(8 * b);
            out.extend(q(s).map(|v| (s, v)));
        }
        next = next.saturating_add(8 * 63);
    }
    out
}

/// Addresses in [lo, hi) the code builds with adrp + add on one register, the add within the next 8 instructions: the
/// offsets of those adds by address.
fn adrp_targets(d: &[u8], lo: i64, hi: i64) -> HashMap<usize, Vec<usize>> {
    let mut out: HashMap<usize, Vec<usize>> = HashMap::new();
    let end = d.len() & !3;
    for i in (0..end).step_by(4) {
        let Some(x) = u32_le(d, i).filter(|x| x & 0x9f00_0000 == 0x9000_0000) else {
            continue;
        };
        let imm = (((x >> 5 & 0x7_ffff) << 2 | (x >> 29 & 3)) << 11) as i32 >> 11;
        let page = (i as i64 & !0xfff) + (i64::from(imm) << 12);
        if page < lo - 0x1000 || page >= hi {
            continue;
        }
        for j in (i + 4..end.min(i + 36)).step_by(4) {
            let y = u32_le(d, j).unwrap_or(0);
            if y & 0xffc0_0000 == 0x9100_0000 && y >> 5 & 31 == x & 31 {
                let t = page + i64::from(y >> 10 & 0xfff);
                if t >= 0 && (lo..hi).contains(&t) {
                    out.entry(t as usize).or_default().push(j);
                }
                break;
            }
        }
    }
    out
}

/// Every NX?S container whose header holds (`nxsh_in`); each one's span goes to `skip`.
fn nxsh(d: &[u8], label: &str, skip: &mut Vec<(usize, usize)>) -> Vec<ExtractedShader> {
    let mut out = Vec::new();
    for a in find_all(d, b"NX") {
        if a & 3 != 0 || a + 0x1c > d.len() || !b"VFCGHD".contains(&d[a + 2]) || d[a + 3] != b'S' {
            continue;
        }
        let [n, co, cn, ko, kn] = [4, 12, 16, 20, 24].map(|o| w(d, a + o).unwrap_or(0));
        if co != 0x40 || ko < 0x40 || ko + kn > n || a + n > d.len() || co + cn > ko {
            continue;
        }
        let (ctl, code) = (&d[a + co..a + co + cn], &d[a + ko..a + ko + kn]);
        let st = if code.starts_with(&CS_MAGIC) {
            Some(ShaderStage::Cs)
        } else {
            sph_stage(code).filter(|_| code.starts_with(&GFX_MAGIC))
        };
        if let Some(stage) = st.filter(|st| check_shader(*st, ctl, code).is_none()) {
            let source = format!("{label}#NXSH@{a:#x}");
            out.push(ExtractedShader { source, stage, ctl: ctl.to_vec(), code: code.to_vec() });
            skip.push((a, a + n));
        }
    }
    out
}

/// Whether the code area at `k` opens a CryEngine record: `Shader` padded to 8 bytes, then u32 {stage, code length, control
/// length, length of the rest}, the code area and its control section (`cry_record`). A compute code area has no header, so
/// both neighbours of its control section can pass the length check; the record names the one before.
fn cry_record(d: &[u8], k: usize, n: usize, nctl: usize) -> bool {
    k >= 24
        && d.get(k - 24..k - 16) == Some(b"Shader\0\0")
        && w(d, k - 12) == Some(n)
        && w(d, k - 8) == Some(nctl)
}

/// Takes main's loose control sections with their code areas. Runs after every other reader of this main: a control section
/// one of them took (`ShaderCollector::main_took`) is left out.
pub fn scan_loose(d: &[u8], label: &str, out: &mut ShaderCollector) -> Result<(), SplitError> {
    let mut skip: Vec<(usize, usize)> = Vec::new();
    for h in find_all(d, &GLSLC_MAGIC) {
        let (size, _, first, _) = glslc_layout(d, h);
        if size > (if first == 0xa8 { 0 } else { 0x760 }) && size <= d.len() - h {
            skip.push((h, h + size));
        }
    }
    for h in find_all(d, &BNSH_MAGIC) {
        skip.push((h, h + w(d, h + 0x1c).unwrap_or(0)));
    }
    // Needle's containers (Persona 5 Strikers) say in their headers which code area is whose, and no reader here reads them
    // yet (`needle_shaders` in the Python file): a neighbour can be the wrong one, so none is taken
    for h in find_all(d, b"HNSHV002") {
        let size = d.get(h + 8..h + 12).map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
        let size = size as usize;
        if size >= 0x7f0 && size <= d.len() - h {
            eprintln!("[RED] {label}: Needle shader container @{h:#x} has no reader; its shaders are left out");
            skip.push((h, h + size));
        }
    }
    let nx = nxsh(d, label, &mut skip);
    let magics: Vec<_> = find_all(d, &CTL_MAGIC).collect();
    let own = |c: usize| &d[c..c.saturating_add(w(d, c + 0x20).unwrap_or(0)).min(d.len())];
    let (ctls, raws): (Vec<usize>, Vec<usize>) = magics
        .iter()
        .copied()
        .filter(|c| c + 0x708 <= d.len() && !skip.iter().any(|(a, b)| a <= c && c < b))
        .filter(|c| !out.main_took(own(*c)))
        .partition(|c| c & 3 == 0);
    out.extend(nx)?;
    if ctls.is_empty() && raws.is_empty() {
        return Ok(());
    }

    let order = rel_targets(d);
    let rel: HashMap<usize, usize> = order.iter().copied().collect();
    let aligned: HashSet<usize> = ctls.iter().copied().collect();
    let mut code_of: HashMap<usize, usize> = HashMap::new();
    for (s, _) in &order {
        let (s, c) = (*s, rel[s]);
        if !aligned.contains(&c) || code_of.contains_key(&c) {
            continue;
        }
        let (nctl, n) = (w(d, c + 0x20).unwrap_or(0), w(d, c + 0x704).unwrap_or(0));
        let before = s.checked_sub(8).and_then(|p| rel.get(&p));
        if let Some(k) = before.filter(|_| w(d, s + 8) == Some(n)) {
            code_of.insert(c, *k);   // {code area, control section, u32 code length, u32 control length}
        } else if let Some(k) = rel.get(&(s + 8)) {
            // {control section, code area, 0, u64 control length, u64 code length}, compute only
            let rest = [16, 24, 32].map(|o| u64_le(d, s + o));
            let code = k.checked_add(n).and_then(|end| d.get(*k..end));
            if rest == [Some(0), Some(nctl as u64), Some(n as u64)]
                && code.is_some_and(|code| code.starts_with(&CS_MAGIC))
            {
                code_of.insert(c, *k);
            }
        }
    }
    let built = match (ctls.first(), ctls.last()) {
        (Some(a), Some(b)) if ctls.iter().any(|c| !code_of.contains_key(c)) => {
            adrp_targets(d, *a as i64 - 0x10_0000, *b as i64 + 0x10_0000)
        }
        _ => HashMap::new(),
    };

    // the shader that `ctl` and the `n` bytes at `k` make, if they pass the checks and no control section lies in the code
    let shader = |ctl: &[u8], k: usize, n: usize| {
        let code = d.get(k..k.checked_add(n)?)?;
        let next = magics.get(magics.partition_point(|m| *m < k));
        if next.is_some_and(|m| m + 4 <= k + n) {
            return None;
        }
        let st = glslc_stage(ctl, code)?;
        check_shader(st, ctl, code).is_none().then_some((st, k))
    };
    // the neighbour that passes as a control section's code area, only when one alone does; when none does, the area that
    // starts right at the control section's end (`flush_code`)
    let beside = |c: usize, nctl: usize, n: usize, ctl: &[u8]| {
        let end = c + nctl;
        let mut v: Vec<(ShaderStage, usize)> = [Some((end + 15) & !15), c.checked_sub(n)]
            .into_iter()
            .flatten()
            .filter_map(|k| shader(ctl, k, n))
            .collect();
        if v.is_empty() && end & 15 != 0 {
            v.extend(shader(ctl, end, n));
        }
        if v.len() > 1 && v.iter().any(|(_, k)| cry_record(d, *k, n, nctl)) {
            v.retain(|(_, k)| cry_record(d, *k, n, nctl));
        }
        v.pop().filter(|_| v.is_empty())
    };

    let mut taken: Vec<(usize, usize)> = Vec::new();
    for c in ctls {
        let (nctl, n) = (w(d, c + 0x20).unwrap_or(0), w(d, c + 0x704).unwrap_or(0));
        let ctl = own(c);
        // how close the code builds this code area's address to the control section's
        let near = |k: usize| {
            let (code_at, ctl_at) = (built.get(&k)?, built.get(&c)?);
            code_at.iter().flat_map(|a| ctl_at.iter().map(move |b| a.abs_diff(*b))).min()
        };
        let mut cand: Vec<(usize, usize)> = match code_of.get(&c) {
            Some(k) => vec![(0, *k)],
            None => [Some((c + nctl + 15) & !15), c.checked_sub(n)]
                .into_iter()
                .flatten()
                .filter_map(|k| near(k).filter(|m| *m < 0x400).map(|m| (m, k)))
                .collect(),
        };
        cand.sort_by_key(|(m, _)| *m);
        // an address the code builds says which area it is, not which neighbour looks right
        let found = if cand.is_empty() {
            beside(c, nctl, n, ctl)
        } else {
            cand.iter().find_map(|(_, k)| shader(ctl, *k, n))
        };
        let Some((stage, k)) = found else {
            eprintln!("[RED] {label} control section @{c:#x}: no code area: no data record points at one, and the code builds the address of none right after or right before it; left out");
            continue;
        };
        let source = format!("{label}#RAW@{c:#x}");
        out.push(ExtractedShader { source, stage, ctl: ctl.to_vec(), code: d[k..k + n].to_vec() })?;
        taken.extend([(c, c + nctl), (k, k + n)]);
    }
    // a control magic at an odd offset is very often just bytes: taken by its neighbour alone, else left out in silence
    for c in raws {
        let (nctl, n) = (w(d, c + 0x20).unwrap_or(0), w(d, c + 0x704).unwrap_or(0));
        let room = d.len() - c;
        if taken.iter().any(|(a, b)| *a <= c && c < *b)
            || !(0x760..=room).contains(&nctl)
            || !(0x80..=room).contains(&n)
        {
            continue;
        }
        let ctl = own(c);
        if let Some((stage, k)) = beside(c, nctl, n, ctl) {
            let source = format!("{label}#RAW@{c:#x}");
            out.push(ExtractedShader { source, stage, ctl: ctl.to_vec(), code: d[k..k + n].to_vec() })?;
            taken.extend([(c, c + nctl), (k, k + n)]);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dedup::SplitConfig;
    use crate::synth::{build_nvn_cs_code, build_nvn_ctl, build_nvn_gfx_code};

    fn shader(tag: u32) -> (Vec<u8>, Vec<u8>) {
        let code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[tag, tag]);
        (build_nvn_ctl(code.len() as u32, None, 0, tag), code)
    }

    fn put(d: &mut [u8], o: usize, b: &[u8]) {
        d[o..o + b.len()].copy_from_slice(b);
    }

    fn quads(v: &[usize]) -> Vec<u8> {
        v.iter().flat_map(|v| (*v as u64).to_le_bytes()).collect()
    }

    /// The sources taken, each with its code area.
    fn scan(d: &[u8], out: &mut ShaderCollector) -> Vec<(String, Vec<u8>)> {
        scan_loose(d, "main", out).unwrap();
        let mut got: Vec<_> =
            out.unique_shaders().values().map(|s| (s.source.clone(), s.code.clone())).collect();
        got.sort();
        got
    }

    /// An image whose dynamic section, at 0x80, holds `dynamic`.
    fn module(dynamic: &[usize]) -> Vec<u8> {
        let mut d = vec![0u8; 0x8000];
        put(&mut d, 4, &0x40u32.to_le_bytes());
        put(&mut d, 0x44, &0x40u32.to_le_bytes());
        put(&mut d, 0x80, &quads(dynamic));
        d
    }

    #[test]
    fn data_records_name_the_code_area() {
        // {code area, control section, u32 code length} through RELA, {control section, code area, 0, lengths} through RELR
        let (ctl, code) = shader(1);
        let cs = build_nvn_cs_code(&[2, 2]);
        let cs_ctl = build_nvn_ctl(cs.len() as u32, Some([1, 1, 1]), 0, 2);
        let mut d = module(&[7, 0x100, 8, 48, 36, 0x180, 35, 16, 0, 0]);
        put(&mut d, 0x100, &quads(&[0x200, 0x403, 0x3000, 0x208, 0x403, 0x1000]));
        put(&mut d, 0x210, &(code.len() as u32).to_le_bytes());
        put(&mut d, 0x180, &quads(&[0x300, 0b11]));
        put(&mut d, 0x300, &quads(&[0x4000, 0x6000, 0, cs_ctl.len(), cs.len()]));
        for (o, b) in [(0x1000, &ctl), (0x3000, &code), (0x4000, &cs_ctl), (0x6000, &cs)] {
            put(&mut d, o, b);
        }
        let got = scan(&d, &mut ShaderCollector::new(SplitConfig::default()));
        assert_eq!(got, [("main#RAW@0x1000".into(), code), ("main#RAW@0x4000".into(), cs)]);
    }

    #[test]
    fn a_built_address_decides_between_two_neighbours() {
        let ((ctl, code), (_, other)) = (shader(1), shader(2));
        let c = 0x3000;
        let mut d = vec![0u8; 0x8000];
        put(&mut d, c - code.len(), &code);
        put(&mut d, c, &ctl);
        put(&mut d, c + ctl.len(), &other);
        // both neighbours pass and nothing says which: left out
        assert!(scan(&d, &mut ShaderCollector::new(SplitConfig::default())).is_empty());
        // adrp x0, page + add x0, x0, low: the control section, then the area after it
        for (at, t) in [(0x100, c), (0x108, c + ctl.len())] {
            let page = (t >> 12) as u32;
            let adrp = 0x9000_0000 | (page & 3) << 29 | (page >> 2) << 5;
            put(&mut d, at, &adrp.to_le_bytes());
            put(&mut d, at + 4, &(0x9100_0000 | (t as u32 & 0xfff) << 10).to_le_bytes());
        }
        let got = scan(&d, &mut ShaderCollector::new(SplitConfig::default()));
        assert_eq!(got, [("main#RAW@0x3000".into(), other)]);
    }

    #[test]
    fn a_cryengine_record_names_the_code_area_before() {
        let ((ctl, code), (_, other)) = (shader(1), shader(2));
        let c = 0x1400;
        let k = c - code.len();
        for (tag, want) in [(b"Shader\0\0", 1), (b"Shadow\0\0", 0)] {
            let mut d = vec![0u8; 0x3000];
            put(&mut d, k, &code);
            put(&mut d, c, &ctl);
            put(&mut d, c + ctl.len(), &other);
            put(&mut d, k - 24, tag);
            put(&mut d, k - 12, &(code.len() as u32).to_le_bytes());
            put(&mut d, k - 8, &(ctl.len() as u32).to_le_bytes());
            let got = scan(&d, &mut ShaderCollector::new(SplitConfig::default()));
            assert_eq!(got.len(), want);
            assert!(got.iter().all(|(_, taken)| *taken == code));
        }
    }

    #[test]
    fn what_another_reader_took_from_this_main_is_left_out() {
        let (ctl, code) = shader(1);
        let mut d = vec![0u8; 0x3000];
        put(&mut d, 0x1000, &ctl);
        put(&mut d, 0x1000 + ctl.len(), &code);
        let taken = |source: &str| ExtractedShader {
            source: source.into(),
            stage: ShaderStage::Vs,
            ctl: ctl.clone(),
            code: code.clone(),
        };
        for (source, seen) in [("main#GLSLC@0x9", 1), ("/a.dksh#GLSLC@0x0", 2)] {
            let mut out = ShaderCollector::new(SplitConfig::default());
            out.push(taken(source)).unwrap();
            scan(&d, &mut out);
            assert_eq!(out.seen_count(), seen, "{source}");
        }
        let mut out = ShaderCollector::new(SplitConfig::default());
        out.push(taken("main#GLSLC@0x9")).unwrap();
        out.start_main();   // an update's main
        scan(&d, &mut out);
        assert_eq!(out.seen_count(), 2);
    }

    #[test]
    fn a_needle_container_is_not_guessed_at() {
        let (ctl, code) = shader(1);
        let mut d = vec![0u8; 0x3000];
        put(&mut d, 0x1000, &ctl);
        put(&mut d, 0x1000 + ctl.len(), &code);
        assert_eq!(scan(&d, &mut ShaderCollector::new(SplitConfig::default())).len(), 1);
        put(&mut d, 0x800, b"HNSHV002");
        put(&mut d, 0x808, &0x2000u32.to_be_bytes());
        assert!(scan(&d, &mut ShaderCollector::new(SplitConfig::default())).is_empty());
    }

    #[test]
    fn damaged_tables_and_lengths_end_the_search() {
        let (mut ctl, _) = shader(1);
        for huge in [usize::MAX, usize::MAX - 7, 0x7ff8] {
            let mut d = module(&[7, 0x100, 8, huge, 36, 0x180, 35, huge, 0, 0]);
            put(&mut d, 0x100, &quads(&[huge, 0x403, 0x1000, huge - 8, 0x403, 0x1000]));
            put(&mut d, 0x180, &quads(&[huge & !1, usize::MAX, usize::MAX]));
            put(&mut d, 0x1000, &ctl);
            assert!(scan(&d, &mut ShaderCollector::new(SplitConfig::default())).is_empty());
        }
        for at in [0x20, 0x704] {
            put(&mut ctl, at, &u32::MAX.to_le_bytes());
        }
        for at in [0x1000, 0x1001, 0x3000 - ctl.len()] {
            let mut d = vec![0u8; 0x3000];
            put(&mut d, at, &ctl);
            assert!(scan(&d, &mut ShaderCollector::new(SplitConfig::default())).is_empty());
        }
    }
}
