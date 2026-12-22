// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The `br x18` jump table forms of `patch_nso.py`, one function each, in the Python's own words and order of checks.
//! Every Python `return None` is a `None` here; `insl` is the function's Capstone instruction table, `j` the index of the br.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::jumptab::*;

type G = Vec<Option<String>>;

/// Group i of a match, "" when it did not take part.
fn g(m: &G, i: usize) -> &str {
    m.get(i).and_then(|x| x.as_deref()).unwrap_or("")
}

/// The names p writes (`p.reg_name(r) for r in p.regs_access()[1]`), skipping the ones Capstone cannot name.
fn wnames(p: &Ins) -> impl Iterator<Item = &str> {
    p.writes.iter().filter_map(|w| w.as_deref())
}

/// `int(op_str.split('#')[1], 0)`
fn imm_after_hash(op: &str) -> Option<i64> {
    op.split('#').nth(1).map(int0)
}

/// `p.mnemonic in ('b', 'cbz', 'cbnz', 'tbz', 'tbnz') or p.mnemonic.startswith('b.')`
fn is_branch(p: &Ins) -> bool {
    p.is_branch()
}

/// `p.mnemonic in ('b', 'bl', 'cbz', 'cbnz', 'tbz', 'tbnz') or p.mnemonic.startswith('b.')`
fn is_branch_bl(p: &Ins) -> bool {
    p.is_branch_or_bl()
}

/// `tb + struct.unpack_from('<i', IMG, tb + 4 * i)[0] for i in range(n)`, None if any read falls outside the image.
fn offsets(img: &[u8], tb: i64, n: i64, plus: i64) -> Option<Vec<i64>> {
    (0..n).map(|i| rd_i32(img, tb + 4 * i).map(|e| plus + e)).collect()
}

fn tab_values<'a>(cx: &'a Ctx) -> impl Iterator<Item = &'a Vec<usize>> {
    cx.tabjumps.iter().map(|(_, v)| v)
}

/// `check_before_copy(insl, ctx, ld, idx, rb)`: the index (in insl) of the cmp, or None. ctx is insl[ctx_lo..j].
pub fn check_before_copy(insl: &[Ins], ctx_lo: usize, ld: usize, idx: &BTreeSet<String>, rb: Option<&str>) -> Option<usize> {
    let k = ld - ctx_lo; // ctx.index(ld)
    let mut b_idx = k as i64 - 1;
    let table_base = |p: &Ins| -> bool {
        let Some(rb) = rb else { return false };
        if p.mnemonic == "adrp" {
            return fm(&format!(r"{rb}, #(0x[0-9a-f]+|\d+)"), &p.op_str).is_some();
        }
        p.mnemonic == "add" && fm(&format!(r"{rb}, {rb}, #(0x[0-9a-f]+|\d+)"), &p.op_str).is_some()
    };
    while b_idx >= 1 && rb.is_some() && table_base(&insl[ctx_lo + b_idx as usize]) {
        b_idx -= 1;
    }
    if b_idx < 1 || insl[ctx_lo + b_idx as usize].mnemonic != "b.hi" || insl[ctx_lo + b_idx as usize - 1].mnemonic != "cmp" {
        return None;
    }
    let cmp_at = ctx_lo + b_idx as usize - 1;
    let m = fm(r"(w\d+), #(0x[0-9a-f]+|\d+)", &insl[cmp_at].op_str)?;
    let src = g(&m, 1).to_string();
    let kl = cmp_at;
    let writes = |p: &Ins| -> HashSet<String> {
        if matches!(p.mnemonic.as_str(), "cmp" | "cmn" | "tst") {
            return HashSet::new();
        }
        wnames(p).map(wname).collect()
    };
    let mut all: HashSet<String> = idx.iter().cloned().collect();
    all.insert(src.clone());
    let mut q = kl as i64 - 1;
    let mut broke = false;
    while q >= 0 {
        let p = &insl[q as usize];
        if p.address + 4 != insl[q as usize + 1].address {
            return None;
        }
        if matches!(p.mnemonic.as_str(), "bl" | "blr") && all.iter().any(|r| r[1..].parse::<i64>().map(|v| v <= 18).unwrap_or(false)) {
            return None;
        }
        if p.mnemonic == "mov" {
            if let Some(mm) = fm(r"(w\d+), (w\d+)", &p.op_str) {
                if idx.contains(g(&mm, 1)) && g(&mm, 2) == src {
                    broke = true;
                    break;
                }
            }
        }
        if writes(p).iter().any(|r| all.contains(r)) {
            return None;
        }
        q -= 1;
    }
    if !broke {
        return None;
    }
    Some(cmp_at)
}

/// `jump_offsets(insl, j, copy_first, far_base, forward_base)`
pub fn jump_offsets(cx: &Ctx, insl: &[Ins], j: usize, copy_first: bool, far_base: bool, forward_base: bool) -> Option<Vec<i64>> {
    let lo = j.saturating_sub(16);
    let add = (lo..j).rev().find(|&p| insl[p].mnemonic == "add" && fm(r"x18, x\d+, x\d+", &insl[p].op_str).is_some())?;
    let parts: Vec<&str> = insl[add].op_str.split(", ").collect();
    let (t, rb) = (parts[1].to_string(), parts[2].to_string());
    let ldpat = format!(r"{t}, \[{rb}, x(\d+), lsl #2\]");
    let ld = (lo..j).rev().find(|&p| insl[p].mnemonic == "ldrsw" && fm(&ldpat, &insl[p].op_str).is_some())?;
    let mut idx: BTreeSet<String> = BTreeSet::new();
    idx.insert(format!("w{}", g(&fm(&ldpat, &insl[ld].op_str)?, 1)));
    let mut masked: Option<(String, i64, usize)> = None; // (source, mask, position in ctx)
    let k0 = ld - lo;
    let mut cmp: Option<usize> = None;
    let mut i = k0 as i64 - 1;
    while i >= 0 {
        let ii = i as usize;
        let p = &insl[lo + ii];
        i -= 1;
        if p.mnemonic == "mov" {
            if let Some(m) = fm(r"(w\d+), (w\d+)", &p.op_str) {
                if idx.contains(g(&m, 1)) {
                    idx.insert(g(&m, 2).to_string());
                    continue;
                }
            }
        }
        if p.mnemonic == "and" {
            if let Some(m) = fm(r"([wx]\d+), ([wx]\d+), #(0x[0-9a-f]+|\d+)", &p.op_str) {
                if idx.contains(&wname(g(&m, 1))) && masked.is_none() {
                    masked = Some((wname(g(&m, 2)), int0(g(&m, 3)), ii));
                    continue;
                }
            }
        }
        let pat = if far_base { r"([wx]\d+), #(0x[0-9a-f]+|\d+)" } else { r"(w\d+), #(0x[0-9a-f]+|\d+)" };
        let m = if p.mnemonic == "cmp" { fm(pat, &p.op_str) } else { None };
        let Some(m) = m else { continue };
        let checked = wname(g(&m, 1));
        if idx.contains(&checked) {
            cmp = Some(lo + ii);
            break;
        }
        if let Some((msrc, mmask, mpos)) = &masked {
            let mut q = ii as i64 - 1;
            while q >= 0 {
                let cq = &insl[lo + q as usize];
                let w: Vec<String> = wnames(cq).map(wname).collect();
                if !w.contains(&checked) {
                    q -= 1;
                    continue;
                }
                if cq.mnemonic == "and" {
                    if let Some(mm) = fm(r"([wx]\d+), ([wx]\d+), #(0x[0-9a-f]+|\d+)", &cq.op_str) {
                        let untouched = !((q as usize + 1)..*mpos).any(|z| wnames(&insl[lo + z]).map(wname).any(|n| &n == msrc));
                        if &wname(g(&mm, 2)) == msrc && int0(g(&mm, 3)) == *mmask && untouched {
                            cmp = Some(lo + ii);
                        }
                    }
                }
                break;
            }
            if cmp.is_some() {
                break;
            }
        }
    }
    if cmp.is_none() && copy_first {
        cmp = check_before_copy(insl, lo, ld, &idx, Some(&rb));
    }
    let cmp = cmp?;
    let n = imm_after_hash(&insl[cmp].op_str)? + 1;
    let k = ld;
    let mut lo_v: Option<i64> = None;
    let mut page: Option<i64> = None;
    let mut broke = false;
    for p in (k.saturating_sub(256)..k).rev() {
        let pi = &insl[p];
        if !wnames(pi).any(|w| w == rb) {
            continue;
        }
        if lo_v.is_none() && pi.mnemonic == "add" && fm(&format!(r"{rb}, {rb}, #(0x[0-9a-f]+|\d+)"), &pi.op_str).is_some() {
            lo_v = imm_after_hash(&pi.op_str);
            continue;
        }
        if lo_v.is_some() && pi.mnemonic == "adrp" && pi.op_str.starts_with(&format!("{rb},")) {
            page = Some(pi.ops[1].imm);
        }
        broke = true;
        break;
    }
    let fa = insl[0].address as i64;
    let fb = insl[insl.len() - 1].address as i64 + 4;
    let img_len = cx.img.len() as i64;
    if !broke && lo_v.is_none() && far_base {
        let mut tb = table_base(insl, k, &rb, true);
        if tb.is_none() {
            tb = copied_base(insl, k, &rb);
        }
        if tb.is_none() && forward_base {
            tb = forward_table_base(cx, insl, k, &rb, n);
        }
        let tb = tb?;
        if tb + 4 * n > img_len {
            return None;
        }
        let t = offsets(cx.img, tb, n, tb)?;
        return if t.iter().all(|&x| fa <= x && x < fb && x % 4 == 0) { Some(t) } else { None };
    }
    if page.is_none() && far_base {
        let tb = copied_base(insl, k, &rb)?;
        if tb + 4 * n > img_len {
            return None;
        }
        let t = offsets(cx.img, tb, n, tb)?;
        return if t.iter().all(|&x| fa <= x && x < fb && x % 4 == 0) { Some(t) } else { None };
    }
    let tb = page? + lo_v?;
    offsets(cx.img, tb, n, tb)
}

/// `jump_zero_extended(insl, j)`
pub fn jump_zero_extended(cx: &Ctx, insl: &[Ins], j: usize) -> Option<Vec<i64>> {
    let lo = j.saturating_sub(16);
    // ctx = insl[lo..=j]; ctx[:-1] is lo..j
    let ka = (lo..j).rev().find(|&p| insl[p].mnemonic == "add" && fm(r"x18, x\d+, x\d+", &insl[p].op_str).is_some())?;
    let parts: Vec<String> = insl[ka].op_str.split(", ").map(String::from).collect();
    let (ent, base) = (parts[1].clone(), parts[2].clone());
    let kl = (lo..ka).rev().find(|&p| insl[p].mnemonic == "ldrsw" && fm(&format!(r"{ent}, \[{base}, x\d+, lsl #2\]"), &insl[p].op_str).is_some())?;
    let idx = insl[kl].op_str.split(", ").nth(2)?.to_string();
    if base == ent || base == idx {
        return None;
    }
    let km = (lo..kl).rev().find(|&p| insl[p].mnemonic == "and" && fm(&format!(r"{idx}, x\d+, #0xffffffff"), &insl[p].op_str).is_some())?;
    let src = insl[km].op_str.split(", ").nth(1)?.to_string();
    let kc = (lo..km).rev().find(|&p| insl[p].mnemonic == "cmp" && fm(&format!(r"w{}, #(0x[0-9a-f]+|\d+)", &src[1..]), &insl[p].op_str).is_some())?;
    let branch = insl.get(kc + 1)?;
    if branch.mnemonic != "b.hi" {
        return None;
    }
    let head = insl[kc].address as i64;
    let end = insl[j].address as i64;
    if (kc..j).any(|a| insl[a + 1].address != insl[a].address + 4) {
        return None;
    }
    let bt = branch.ops.first().map(|o| o.imm).unwrap_or(0);
    if head <= bt && bt <= end {
        return None;
    }
    let cf = |p: &Ins| {
        matches!(
            p.mnemonic.as_str(),
            "b" | "bl" | "br" | "blr" | "ret" | "cbz" | "cbnz" | "tbz" | "tbnz" | "svc" | "hvc" | "smc" | "brk" | "hlt" | "eret" | "drps"
        ) || p.mnemonic.starts_with("b.")
    };
    if (kc + 2..j).any(|p| cf(&insl[p])) {
        return None;
    }
    let writes = |p: &Ins, reg: &str| -> bool {
        let alt = match reg {
            "x29" => Some("fp"),
            "x30" => Some("lr"),
            _ => None,
        };
        let w = wname(reg);
        !matches!(p.mnemonic.as_str(), "cmp" | "cmn" | "tst")
            && p.writes.iter().any(|n| match n.as_deref() {
                None => true,
                Some(n) => n == reg || n == w || Some(n) == alt,
            })
    };
    if (kc + 2..km).any(|p| writes(&insl[p], &src))
        || (km + 1..kl).any(|p| writes(&insl[p], &idx))
        || (kl + 1..ka).any(|p| writes(&insl[p], &ent) || writes(&insl[p], &base))
        || (ka + 1..j).any(|p| writes(&insl[p], "x18"))
    {
        return None;
    }
    for p in insl {
        if matches!(p.mnemonic.as_str(), "b" | "bl" | "cbz" | "cbnz" | "tbz" | "tbnz") || p.mnemonic.starts_with("b.") {
            let t = p.last_imm();
            if head < t && t <= end {
                return None;
            }
        }
    }
    if tab_values(cx).any(|ts| ts.iter().any(|&t| head < t as i64 && t as i64 <= end)) {
        return None;
    }
    if cx.jumps.iter().any(|&(_, (b, w))| (b as i64) <= end && b as i64 + 4 * w as i64 > head + 4) {
        return None;
    }
    let tb = copied_base(insl, kl, &base);
    let n = imm_after_hash(&insl[kc].op_str)? + 1;
    let tb = tb?;
    if tb < 0 || tb + 4 * n > cx.img.len() as i64 {
        return None;
    }
    let targets = offsets(cx.img, tb, n, tb)?;
    let addresses: HashSet<i64> = insl.iter().map(|p| p.address as i64).collect();
    if targets.iter().all(|t| addresses.contains(t) && !(head < *t && *t <= end)) {
        Some(targets)
    } else {
        None
    }
}

/// `jump_scheduled_offsets(insl, j, IMG, MOD.segments[1], function)`: (targets, head)
pub fn jump_scheduled_offsets(cx: &Ctx, insl: &[Ins], j: usize, function: Option<(usize, usize)>) -> Option<(Vec<i64>, i64)> {
    let (fa, fb) = function?;
    let (fa, fb) = (fa as i64, fb as i64);
    let lo = j.saturating_sub(48);
    let ctx: &[Ins] = &insl[lo..=j];
    let last = ctx.len() - 1;
    if ctx[last].mnemonic != "br" || ctx[last].op_str != "x18" {
        return None;
    }
    let writes = |p: &Ins, reg: &str| -> bool {
        let mut aliases = vec![reg.to_string(), wname(reg)];
        if reg == "x29" {
            aliases.push("fp".into());
        }
        if reg == "x30" {
            aliases.push("lr".into());
        }
        !matches!(p.mnemonic.as_str(), "cmp" | "cmn" | "tst") && wnames(p).any(|n| aliases.iter().any(|a| a == n))
    };
    let writer = |reg: &str, before: i64| -> i64 {
        let mut k = before - 1;
        while k >= 0 {
            if writes(&ctx[k as usize], reg) {
                return k;
            }
            k -= 1;
        }
        -1
    };
    let ka = writer("x18", last as i64);
    if ka < 0 {
        return None;
    }
    let add = if ctx[ka as usize].mnemonic == "add" { fm(r"x18, (x\d+), (x\d+)", &ctx[ka as usize].op_str) } else { None };
    let add = add?;
    let ent = g(&add, 1).to_string();
    let mut base = g(&add, 2).to_string();
    let kl = writer(&ent, ka);
    let mut base_end = ka;
    if kl >= 0 && ctx[kl as usize].mnemonic == "ldrsw" {
        let kbc = writer(&base, ka);
        let mc = if kbc > kl && ctx[kbc as usize].mnemonic == "mov" { fm(&format!(r"{base}, (x\d+)"), &ctx[kbc as usize].op_str) } else { None };
        if let Some(mc) = mc {
            base = g(&mc, 1).to_string();
            base_end = kbc;
        }
    }
    let load = if kl >= 0 && ctx[kl as usize].mnemonic == "ldrsw" {
        fm(&format!(r"{ent}, \[{base}, (x\d+), lsl #2\]"), &ctx[kl as usize].op_str)
    } else {
        None
    };
    let load = load?;
    let idx = g(&load, 1).to_string();
    let kb = writer(&base, base_end);
    if !(0 <= kb && kb < kl) {
        return None;
    }
    let low = if ctx[kb as usize].mnemonic == "add" { fm(&format!(r"{base}, {base}, #(0x[0-9a-f]+|\d+)"), &ctx[kb as usize].op_str) } else { None };
    let kp = writer(&base, kb);
    let low = low?;
    if kp < 0 || ctx[kp as usize].mnemonic != "adrp" {
        return None;
    }
    let mut kg = kl - 1;
    while kg >= 0 && ctx[kg as usize].mnemonic != "b.hi" {
        kg -= 1;
    }
    if kg < 0 {
        return None;
    }
    let writes_flags = |p: &Ins| matches!(p.mnemonic.as_str(), "msr" | "cfinv" | "rmif" | "setf8" | "setf16") || wnames(p).any(|n| n == "nzcv");
    let mut kc = kg - 1;
    while kc >= 0 && !writes_flags(&ctx[kc as usize]) {
        kc -= 1;
    }
    let bound = if kc >= 0 && ctx[kc as usize].mnemonic == "cmp" {
        fm(&format!(r"([wx]){}, #(0x[0-9a-f]+|\d+)", &idx[1..]), &ctx[kc as usize].op_str)
    } else {
        None
    };
    let ki = writer(&idx, kl);
    let bound = bound?;
    if ki >= kc {
        return None;
    }
    let widx = wname(&idx);
    if g(&bound, 1) == "w" && (ki < 0 || !wnames(&ctx[ki as usize]).any(|n| n == widx)) {
        return None;
    }
    let start = if g(&bound, 1) == "w" { kc.min(kp).min(ki) } else { kc.min(kp) };
    let start = start as usize;
    let run = &ctx[start..];
    let head = run[0].address as i64;
    let end = ctx[last].address as i64;
    if !(fa <= head && head <= end && end < fb) {
        return None;
    }
    if run.windows(2).any(|w| w[1].address != w[0].address + 4) {
        return None;
    }
    let control_flow = [GRP_JUMP, GRP_CALL, GRP_RET, GRP_INT, GRP_IRET];
    for (k, p) in run[..run.len() - 1].iter().enumerate() {
        let k = (k + start) as i64;
        if k == kg {
            continue;
        }
        if p.groups.iter().any(|gr| control_flow.contains(gr))
            || p.mnemonic.starts_with("bc.")
            || matches!(p.mnemonic.as_str(), "svc" | "hvc" | "smc" | "brk" | "hlt" | "eret" | "drps" | "udf")
        {
            return None;
        }
    }
    for p in insl {
        if matches!(p.mnemonic.as_str(), "b" | "bl" | "cbz" | "cbnz" | "tbz" | "tbnz") || p.mnemonic.starts_with("b.") || p.mnemonic.starts_with("bc.") {
            let t = p.last_imm();
            if head < t && t <= end {
                return None;
            }
        }
    }
    let table = ctx[kp as usize].ops[1].imm + int0(g(&low, 1));
    let count = int0(g(&bound, 2)) + 1;
    let (ro_start, ro_size) = (cx.ro.0 as i64, cx.ro.1 as i64);
    if !(ro_start <= table && table <= table + 4 * count && table + 4 * count <= (ro_start + ro_size).min(cx.img.len() as i64)) {
        return None;
    }
    let targets = offsets(cx.img, table, count, table)?;
    let addresses: HashSet<i64> = insl.iter().map(|p| p.address as i64).filter(|&a| fa <= a && a < fb).collect();
    if !targets.iter().all(|t| addresses.contains(t) && !(head < *t && *t <= end)) {
        return None;
    }
    Some((targets, head))
}

/// `regs_written(p)` of jump_guarded_paths: general register numbers, -1 for one Capstone cannot name.
fn regs_written(p: &Ins) -> HashSet<i64> {
    let mut out = HashSet::new();
    if matches!(p.mnemonic.as_str(), "cmp" | "cmn" | "tst") {
        return out;
    }
    for n in &p.writes {
        match n.as_deref() {
            None => {
                out.insert(-1);
            }
            Some(n) => {
                let n = canon(n);
                if n.is_empty() {
                    out.insert(-1);
                } else if (n.starts_with('w') || n.starts_with('x')) && n[1..].chars().all(|c| c.is_ascii_digit()) && n.len() > 1 {
                    out.insert(n[1..].parse().unwrap());
                }
            }
        }
    }
    out
}

/// `jump_guarded_paths(insl, j)`
pub fn jump_guarded_paths(cx: &Ctx, insl: &[Ins], j: usize) -> Option<Vec<i64>> {
    if j < 3 {
        return None;
    }
    let (ld, add) = (&insl[j - 2], &insl[j - 1]);
    if ld.address + 4 != add.address || add.address + 4 != insl[j].address {
        return None;
    }
    let m = if add.mnemonic == "add" { fm(r"x18, (x\d+), (x\d+)", &add.op_str) } else { None };
    let m = m?;
    let (ent, rb) = (g(&m, 1).to_string(), g(&m, 2).to_string());
    let mm = if ld.mnemonic == "ldrsw" { fm(&format!(r"{ent}, \[{rb}, x(\d+), lsl #2\]"), &ld.op_str) } else { None };
    let mm = mm?;
    if rb == ent {
        return None;
    }
    let ix: i64 = g(&mm, 1).parse().ok()?;
    let k = j - 2;
    let l_addr = ld.address as i64;
    let mut preds: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for (i, p) in insl.iter().enumerate() {
        if is_branch(p) {
            preds.entry(p.last_imm()).or_default().push(i as i64);
        }
    }
    let img_len = cx.img.len() as i64;
    let plain_table = |i: usize| -> Option<HashSet<i64>> {
        if insl[i].op_str == "x18" {
            if let Some((_, t)) = cx.tabjumps.iter().find(|(a, _)| *a == insl[i].address) {
                return Some(t.iter().map(|&x| x as i64).collect());
            }
            if let Some(&(_, (base, width))) = cx.jumps.iter().find(|(a, _)| *a == insl[i].address) {
                return Some((0..width).map(|z| (base + 4 * z) as i64).collect());
            }
        }
        if i < 4 || (i - 4..i).any(|a| insl[a + 1].address != insl[a].address + 4) {
            return None;
        }
        let (cm, bh, l2, a2) = (&insl[i - 4], &insl[i - 3], &insl[i - 2], &insl[i - 1]);
        let ma = if a2.mnemonic == "add" { fm(r"(x\d+), (x\d+), (x\d+)", &a2.op_str) } else { None };
        let ma = ma?;
        if g(&ma, 1) != insl[i].op_str || g(&ma, 2) == g(&ma, 3) {
            return None;
        }
        let ml = if l2.mnemonic == "ldrsw" { fm(&format!(r"{}, \[{}, x(\d+), lsl #2\]", g(&ma, 2), g(&ma, 3)), &l2.op_str) } else { None };
        let mc = if cm.mnemonic == "cmp" { fm(r"w(\d+), #(0x[0-9a-f]+|\d+)", &cm.op_str) } else { None };
        let (ml, mc) = (ml?, mc?);
        if bh.mnemonic != "b.hi" {
            return None;
        }
        let mut first = cm.address as i64;
        if g(&ml, 1).parse::<i64>().ok() != g(&mc, 1).parse::<i64>().ok() {
            let mv = if i >= 5 && insl[i - 5].address + 4 == cm.address { Some(&insl[i - 5]) } else { None };
            let mv = mv?;
            if mv.mnemonic != "mov" || mv.op_str != format!("w{}, w{}", g(&ml, 1), g(&mc, 1)) {
                return None;
            }
            first = mv.address as i64;
        }
        let ia = insl[i].address as i64;
        if preds.keys().any(|&t| first < t && t <= ia) {
            return None;
        }
        let mut tb = table_base(insl, i - 2, g(&ma, 3), true);
        if tb.is_none() {
            tb = copied_base(insl, i - 2, g(&ma, 3));
        }
        let n2 = int0(g(&mc, 2)) + 1;
        let tb = tb?;
        if tb < 0 || tb + 4 * n2 > img_len {
            return None;
        }
        Some(offsets(cx.img, tb, n2, tb)?.into_iter().collect())
    };
    let mut tables = Vec::new();
    for (i, p) in insl.iter().enumerate() {
        if p.mnemonic == "br" && i != j {
            let t = plain_table(i)?;
            tables.push((i, t));
        }
    }
    for (i, t) in &tables {
        for &x in t {
            preds.entry(x).or_default().push(*i as i64);
        }
    }
    let (aa, ja) = (add.address as i64, insl[j].address as i64);
    if preds.keys().any(|&t| t == aa || t == ja) {
        return None;
    }
    let mut guards: Vec<usize> = Vec::new();
    for &i in preds.get(&l_addr).map(|v| v.as_slice()).unwrap_or(&[]) {
        let i = i as usize;
        if insl[i].mnemonic != "b.ls" || i == 0 || insl[i - 1].mnemonic != "cmp" || insl[i - 1].address + 4 != insl[i].address {
            return None;
        }
        guards.push(i - 1);
    }
    let prev = if k > 0 && insl[k - 1].address as i64 + 4 == l_addr { Some(&insl[k - 1]) } else { None };
    if let Some(prev) = prev {
        if !matches!(prev.mnemonic.as_str(), "b" | "br" | "ret") {
            if prev.mnemonic != "b.hi" || k < 2 || insl[k - 2].mnemonic != "cmp" || insl[k - 2].address + 4 != prev.address {
                return None;
            }
            guards.push(k - 2);
        }
    }
    let ops: HashSet<&str> = guards.iter().map(|&gi| insl[gi].op_str.as_str()).collect();
    if guards.len() < 2 || ops.len() != 1 {
        return None;
    }
    let gm = fm(r"w(\d+), #(0x[0-9a-f]+|\d+)", &insl[guards[0]].op_str)?;
    let src: i64 = g(&gm, 1).parse().ok()?;
    let n = int0(g(&gm, 2)) + 1;
    if tab_values(cx).any(|t| t.contains(&(l_addr as usize))) {
        return None;
    }
    if src != ix {
        let copy = format!("w{ix}, w{src}");
        let mut seen: HashSet<i64> = HashSet::new();
        let mut work: Vec<i64> = guards.iter().map(|&x| x as i64).collect();
        while let Some(i) = work.pop() {
            if i < 0 {
                return None;
            }
            if !seen.insert(i) {
                continue;
            }
            let p = &insl[i as usize];
            if p.mnemonic == "mov" && p.op_str == copy {
                continue;
            }
            if matches!(p.mnemonic.as_str(), "bl" | "blr" | "svc" | "hvc" | "smc") {
                return None;
            }
            let w = regs_written(p);
            if w.contains(&ix) || w.contains(&src) || w.contains(&-1) {
                return None;
            }
            let mut back: Vec<i64> = preds.get(&(p.address as i64)).cloned().unwrap_or_default();
            if i > 0 && insl[i as usize - 1].address + 4 == p.address && !matches!(insl[i as usize - 1].mnemonic.as_str(), "b" | "br" | "ret" | "brk") {
                back.push(i - 1);
            }
            if back.is_empty() {
                return None;
            }
            work.extend(back);
        }
    }
    let mut tb = table_base(insl, k, &rb, true);
    if tb.is_none() {
        tb = copied_base(insl, k, &rb);
    }
    let tb = tb?;
    if tb < 0 || tb + 4 * n > img_len {
        return None;
    }
    let targets = offsets(cx.img, tb, n, tb)?;
    let addresses: HashSet<i64> = insl.iter().map(|p| p.address as i64).collect();
    if targets.iter().all(|t| addresses.contains(t) && *t != aa && *t != ja) {
        Some(targets)
    } else {
        None
    }
}

/// `forward_table_base(insl, k, rb, n)`
pub fn forward_table_base(cx: &Ctx, insl: &[Ins], k: usize, rb: &str, n: i64) -> Option<i64> {
    if k < 2 || k + 2 >= insl.len() {
        return None;
    }
    let (guard, branch, load, add, jump) = (&insl[k - 2], &insl[k - 1], &insl[k], &insl[k + 1], &insl[k + 2]);
    let m = fm(&format!(r"(x\d+), \[{rb}, x(\d+), lsl #2\]"), &load.op_str);
    if load.mnemonic != "ldrsw" || m.is_none() || guard.mnemonic != "cmp" {
        return None;
    }
    let m = m.unwrap();
    let bound = fm(&format!(r"w{}, #(0x[0-9a-f]+|\d+)", g(&m, 2)), &guard.op_str)?;
    if int0(g(&bound, 1)) != n - 1 {
        return None;
    }
    if branch.mnemonic != "b.hi" || add.mnemonic != "add" || add.op_str != format!("x18, {}, {rb}", g(&m, 1)) || jump.mnemonic != "br" || jump.op_str != "x18" {
        return None;
    }
    if (k - 2..k + 2).any(|a| insl[a + 1].address != insl[a].address + 4) {
        return None;
    }
    let mut protected: HashSet<i64> = (k - 1..k + 3).map(|p| insl[p].address as i64).collect();
    if insl.iter().any(|p| matches!(p.mnemonic.as_str(), "bl" | "blr")) && rb[1..].parse::<i64>().map(|v| v <= 18).unwrap_or(false) {
        return None;
    }
    let mut base_names: Vec<String> = vec![rb.to_string(), wname(rb)];
    if rb == "x30" {
        base_names.push("lr".into());
    }
    if rb == "x29" {
        base_names.push("fp".into());
    }
    let writers: Vec<usize> = (0..insl.len())
        .filter(|&i| !matches!(insl[i].mnemonic.as_str(), "cmp" | "cmn" | "tst") && wnames(&insl[i]).any(|n| base_names.iter().any(|b| b == n)))
        .collect();
    if writers.len() != 2 {
        return None;
    }
    let (i, p, q) = (writers[0], &insl[writers[0]], &insl[writers[1]]);
    if i <= k || q.address != p.address + 4 || p.mnemonic != "adrp" || !p.op_str.starts_with(&format!("{rb},")) {
        return None;
    }
    let m = if q.mnemonic == "add" { fm(&format!(r"{rb}, {rb}, #(0x[0-9a-f]+|\d+)"), &q.op_str) } else { None };
    let m = m?;
    protected.insert(q.address as i64);
    for x in insl {
        if is_branch_bl(x) && protected.contains(&x.last_imm()) {
            return None;
        }
    }
    if tab_values(cx).any(|ts| ts.iter().any(|&t| protected.contains(&(t as i64)))) {
        return None;
    }
    if cx.jumps.iter().any(|&(_, (b, w))| protected.iter().any(|&x| b as i64 <= x && x < b as i64 + 4 * w as i64)) {
        return None;
    }
    let tb = p.ops[1].imm + int0(g(&m, 1));
    if !(0 <= tb && tb <= cx.img.len() as i64 - 4 * n) {
        return None;
    }
    let targets: HashSet<i64> = offsets(cx.img, tb, n, tb)?.into_iter().collect();
    let addrs: HashSet<i64> = insl.iter().map(|x| x.address as i64).collect();
    if protected.is_disjoint(&targets) && targets.is_subset(&addrs) {
        Some(tb)
    } else {
        None
    }
}

/// `table_base(insl, k, rb, far)`
pub fn table_base(insl: &[Ins], k: usize, rb: &str, far: bool) -> Option<i64> {
    let mut lo: Option<i64> = None;
    let from = if far { 0 } else { k.saturating_sub(256) };
    for p in (from..k).rev() {
        let p = &insl[p];
        if far && matches!(p.mnemonic.as_str(), "bl" | "blr") && num(rb).map(|v| v <= 18).unwrap_or(false) {
            return None;
        }
        if !wnames(p).any(|n| n == rb) {
            continue;
        }
        if lo.is_none() && p.mnemonic == "add" && fm(&format!(r"{rb}, {rb}, #(0x[0-9a-f]+|\d+)"), &p.op_str).is_some() {
            lo = imm_after_hash(&p.op_str);
            continue;
        }
        if let Some(l) = lo {
            if p.mnemonic == "adrp" && p.op_str.starts_with(&format!("{rb},")) {
                return Some(p.ops[1].imm + l);
            }
        }
        return None;
    }
    None
}

/// `copied_base(insl, k, rb)`
pub fn copied_base(insl: &[Ins], k: usize, rb: &str) -> Option<i64> {
    let mut lo: Option<i64> = None;
    let mut r = canon(rb).to_string();
    for p in (0..k).rev() {
        let p = &insl[p];
        if matches!(p.mnemonic.as_str(), "bl" | "blr") && num(&r).map(|v| v <= 18).unwrap_or(false) {
            return None;
        }
        if !wnames(p).any(|x| canon(x).replacen('w', "x", 1) == r) {
            continue;
        }
        let ops: Vec<String> = p.op_str.split(", ").map(|o| canon(o).to_string()).collect();
        if lo.is_none() && p.mnemonic == "mov" && ops.len() == 2 && ops[0] == r && fm(r"x\d+", &ops[1]).is_some() {
            r = ops[1].clone();
            continue;
        }
        if lo.is_none() && p.mnemonic == "add" && ops.len() == 3 && ops[0] == r && ops[1] == r && fm(r"#(0x[0-9a-f]+|\d+)", &ops[2]).is_some() {
            lo = Some(int0(&ops[2][1..]));
            continue;
        }
        if let Some(l) = lo {
            if p.mnemonic == "adrp" && ops[0] == r {
                return Some(p.ops[1].imm + l);
            }
        }
        return None;
    }
    None
}

/// `jump_masked_not(insl, j)`
pub fn jump_masked_not(cx: &Ctx, insl: &[Ins], j: usize) -> Option<Vec<i64>> {
    let lo = j.saturating_sub(16);
    let ka = (lo..j).rev().find(|&p| insl[p].mnemonic == "add" && fm(r"x18, x\d+, x\d+", &insl[p].op_str).is_some())?;
    let parts: Vec<String> = insl[ka].op_str.split(", ").map(String::from).collect();
    let (ent, base) = (parts[1].clone(), parts[2].clone());
    let kl = (lo..ka).rev().find(|&p| insl[p].mnemonic == "ldrsw" && fm(&format!(r"{ent}, \[{base}, x\d+, lsl #2\]"), &insl[p].op_str).is_some())?;
    let idx = insl[kl].op_str.split(", ").nth(2)?.to_string();
    if base == ent || base == idx {
        return None;
    }
    let km = (lo..kl).rev().find(|&p| insl[p].mnemonic == "and" && fm(&format!(r"{idx}, x\d+, #(0x[0-9a-f]+|\d+)"), &insl[p].op_str).is_some())?;
    if km - lo < 3 {
        return None;
    }
    let mparts: Vec<String> = insl[km].op_str.split(", ").map(String::from).collect();
    let (src, imm) = (mparts[1].clone(), mparts[2].clone());
    let n = int0(&imm[1..]);
    if n == 0 || n & (n + 1) != 0 || n > 0xffffffff {
        return None;
    }
    let (test, branch, invert) = (&insl[km - 3], &insl[km - 2], &insl[km - 1]);
    let ws = format!("w{}", &src[1..]);
    if test.mnemonic != "tst" || test.op_str != format!("{ws}, {imm}") || branch.mnemonic != "b.eq" || invert.mnemonic != "mvn" || invert.op_str != format!("{ws}, {ws}") {
        return None;
    }
    if (km - 3..j).any(|a| insl[a + 1].address != insl[a].address + 4) {
        return None;
    }
    let head = test.address as i64;
    let end = insl[j].address as i64;
    let bt = branch.ops.first().map(|o| o.imm).unwrap_or(0);
    if head <= bt && bt <= end {
        return None;
    }
    let writes = |p: &Ins, reg: &str| -> bool {
        if matches!(p.mnemonic.as_str(), "cmp" | "cmn" | "tst") {
            return false;
        }
        if matches!(p.mnemonic.as_str(), "bl" | "blr") && reg[1..].parse::<i64>().map(|v| v <= 18).unwrap_or(false) {
            return true;
        }
        wnames(p).any(|n| n.replacen('w', "x", 1) == reg)
    };
    if (km + 1..kl).any(|p| writes(&insl[p], &idx))
        || (kl + 1..ka).any(|p| writes(&insl[p], &ent))
        || (kl + 1..ka + 1).any(|p| writes(&insl[p], &base))
        || (ka + 1..j).any(|p| writes(&insl[p], "x18"))
    {
        return None;
    }
    if (km + 1..j).any(|p| {
        let m = insl[p].mnemonic.as_str();
        matches!(m, "b" | "bl" | "br" | "blr" | "ret" | "cbz" | "cbnz" | "tbz" | "tbnz") || m.starts_with("b.")
    }) {
        return None;
    }
    for p in insl {
        if matches!(p.mnemonic.as_str(), "b" | "bl" | "cbz" | "cbnz" | "tbz" | "tbnz") || p.mnemonic.starts_with("b.") {
            let t = p.last_imm();
            if head < t && t <= end {
                return None;
            }
        }
    }
    if tab_values(cx).any(|ts| ts.iter().any(|&t| head < t as i64 && t as i64 <= end)) {
        return None;
    }
    if cx.jumps.iter().any(|&(_, (b, w))| (b as i64) <= end && b as i64 + 4 * w as i64 > head + 4) {
        return None;
    }
    let tb = copied_base(insl, kl, &base)?;
    if tb < 0 || tb + 4 * n > cx.img.len() as i64 {
        return None;
    }
    let targets = offsets(cx.img, tb, n, tb)?;
    let addresses: HashSet<i64> = insl.iter().map(|p| p.address as i64).collect();
    if targets.iter().all(|t| addresses.contains(t) && !(head < *t && *t <= end)) {
        Some(targets)
    } else {
        None
    }
}

/// `jump_adr_offsets(insl, j)`
pub fn jump_adr_offsets(cx: &Ctx, insl: &[Ins], j: usize) -> Option<Vec<i64>> {
    let lo = j.saturating_sub(16);
    let ka = (lo..j).rev().find(|&p| insl[p].mnemonic == "add" && fm(r"x18, x\d+, x\d+", &insl[p].op_str).is_some())?;
    let ops: Vec<String> = insl[ka].op_str.split(", ").skip(1).map(String::from).collect();
    let pairs = [(ops[0].clone(), ops[1].clone()), (ops[1].clone(), ops[0].clone())];
    for (e, a) in pairs {
        let ld = (lo..ka).rev().find(|&p| insl[p].mnemonic == "ldrsw" && fm(&format!(r"{e}, \[x\d+, x\d+, lsl #2\]"), &insl[p].op_str).is_some());
        let wa = (lo..ka).rev().find(|&p| wnames(&insl[p]).any(|n| n == a));
        let (Some(ld), Some(wa)) = (ld, wa) else { continue };
        if insl[wa].mnemonic != "adr" {
            continue;
        }
        let gm = fm(&format!(r"{e}, \[(x\d+), x(\d+), lsl #2\]"), &insl[ld].op_str)?;
        let (tb_reg, ix) = (g(&gm, 1).to_string(), g(&gm, 2).to_string());
        let mut idx: HashSet<String> = HashSet::from([format!("w{ix}")]);
        let mut cmp: Option<usize> = None;
        let mut bail = false;
        for p in (lo..ld).rev() {
            let pi = &insl[p];
            if pi.mnemonic == "mov" {
                if let Some(m) = fm(r"(w\d+), (w\d+)", &pi.op_str) {
                    if idx.contains(g(&m, 1)) {
                        idx.remove(g(&m, 1));
                        idx.insert(g(&m, 2).to_string());
                        continue;
                    }
                }
            }
            if pi.mnemonic == "cmp" {
                if let Some(m) = fm(r"([wx]\d+), #(0x[0-9a-f]+|\d+)", &pi.op_str) {
                    if idx.contains(&format!("w{}", &g(&m, 1)[1..])) {
                        cmp = Some(p);
                        break;
                    }
                }
            }
            if wnames(pi).any(|n| (n.starts_with('w') || n.starts_with('x')) && idx.contains(&format!("w{}", &n[1..]))) {
                bail = true;
                break;
            }
        }
        if bail {
            return None;
        }
        let cmp = cmp?;
        let n = imm_after_hash(&insl[cmp].op_str)? + 1;
        let at = insl[wa].ops[1].imm;
        let img = cx.img;
        let targets = |tb: i64| -> Option<Vec<i64>> {
            if 0 <= tb && tb + 4 * n <= img.len() as i64 {
                offsets(img, tb, n, at)
            } else {
                None
            }
        };
        if let Some(tb) = table_base(insl, ld, &tb_reg, false) {
            return targets(tb);
        }
        let fa = insl[0].address as i64;
        let fb = insl[insl.len() - 1].address as i64 + 4;
        let ok: Vec<i64> = table_cands(insl, &tb_reg)
            .into_iter()
            .filter(|&tb| targets(tb).map(|t| !t.is_empty() && t.iter().all(|&x| fa <= x && x < fb && x % 4 == 0)).unwrap_or(false))
            .collect();
        return if ok.len() == 1 { targets(ok[0]) } else { None };
    }
    None
}

/// `table_cands(insl, rb)`: every address an adrp rb + add rb,rb,#lo pair in the function builds, sorted.
pub fn table_cands(insl: &[Ins], rb: &str) -> Vec<i64> {
    let mut cands: BTreeSet<i64> = BTreeSet::new();
    for (k, p) in insl.iter().enumerate() {
        if p.mnemonic != "adrp" || !p.op_str.starts_with(&format!("{rb},")) {
            continue;
        }
        let q = insl[(k + 1).min(insl.len())..(k + 9).min(insl.len())].iter().find(|x| wnames(x).any(|n| n == rb));
        if let Some(q) = q {
            if q.mnemonic == "add" {
                if let Some(m) = fm(&format!(r"{rb}, {rb}, #(0x[0-9a-f]+|\d+)"), &q.op_str) {
                    cands.insert(p.ops[1].imm + int0(g(&m, 1)));
                }
            }
        }
    }
    cands.into_iter().collect()
}

/// `masked_table(insl, j, fa, fb)`
pub fn masked_table(cx: &Ctx, insl: &[Ins], j: usize, fa: i64, fb: i64) -> Option<Vec<i64>> {
    let lo = j.saturating_sub(16);
    if j - lo < 4 {
        return None;
    }
    let (ld, ad) = (&insl[j - 2], &insl[j - 1]);
    let m = if ld.mnemonic == "ldrsw" { fm(r"x18, \[(x\d+), x18, lsl #2\]", &ld.op_str) } else { None };
    let m = m?;
    if ad.mnemonic != "add" || ad.op_str != format!("x18, x18, {}", g(&m, 1)) {
        return None;
    }
    let tb_reg = g(&m, 1).to_string();
    let mk = (lo..j - 2).rev().find(|&p| insl[p].mnemonic == "and" && insl[p].op_str.starts_with("x18, x"));
    let mm = mk.and_then(|p| fm(r"x18, x(\d+), #(0x[0-9a-f]+|\d+)", &insl[p].op_str))?;
    let mk = mk.unwrap();
    let (src, mask) = (g(&mm, 1).to_string(), int0(g(&mm, 2)));
    let k = mk;
    let mut n: Option<i64> = None;
    // zip(ctx[:k], ctx[1:k], ctx[2:k])
    let mut a = lo;
    while a + 2 < k {
        let (x, y, z) = (&insl[a], &insl[a + 1], &insl[a + 2]);
        a += 1;
        let ma = if x.mnemonic == "and" { fm(r"(w\d+), w(\d+), #(0x[0-9a-f]+|\d+)", &x.op_str) } else { None };
        let Some(ma) = ma else { continue };
        if g(&ma, 2) != src || int0(g(&ma, 3)) != mask {
            continue;
        }
        let mc = if y.mnemonic == "cmp" { fm(&format!(r"{}, #(0x[0-9a-f]+|\d+)", g(&ma, 1)), &y.op_str) } else { None };
        if let Some(mc) = mc {
            if z.mnemonic == "b.hi" {
                n = Some(int0(g(&mc, 1)) + 1);
            }
        }
    }
    let n = n.filter(|&v| v != 0)?;
    if n > 4096 {
        return None;
    }
    let mut page: Option<i64> = None;
    let mut low: Option<i64> = None;
    for p in (lo..j - 2).rev() {
        let pi = &insl[p];
        if low.is_none() && pi.mnemonic == "add" && pi.op_str.starts_with(&format!("{tb_reg}, {tb_reg}, #")) {
            low = Some(pi.ops[2].imm);
        } else if low.is_some() && pi.mnemonic == "adrp" && pi.op_str.starts_with(&format!("{tb_reg}, ")) {
            page = Some(pi.ops[1].imm);
            break;
        }
    }
    let tb = page? + low?;
    if tb < 0 || tb + 4 * n > cx.img.len() as i64 {
        return None;
    }
    let tgt = offsets(cx.img, tb, n, tb)?;
    let at: HashSet<i64> = insl.iter().map(|p| p.address as i64).collect();
    if !tgt.iter().all(|t| fa <= *t && *t < fb && at.contains(t)) {
        return None;
    }
    Some(tgt)
}

/// `jump_masked_pred(insl, j)`
pub fn jump_masked_pred(cx: &Ctx, insl: &[Ins], j: usize) -> Option<Vec<i64>> {
    let is_cf = |p: &Ins| is_branch(p) || matches!(p.mnemonic.as_str(), "br" | "blr" | "bl" | "ret");
    let writes = |p: &Ins| -> HashSet<Option<i64>> {
        if matches!(p.mnemonic.as_str(), "cmp" | "cmn" | "tst") {
            return HashSet::new();
        }
        wnames(p).map(|n| num(canon(n))).collect()
    };
    let lowq = j.saturating_sub(32);
    let mut kh: Option<usize> = None;
    let mut q = j;
    while q > lowq {
        q -= 1;
        if is_cf(&insl[q]) {
            kh = Some(q);
            break;
        }
    }
    let kh = kh?;
    if kh < 3 || insl[kh].mnemonic != "b.hi" {
        return None;
    }
    let (k, a_, c_) = (kh - 2, &insl[kh - 2], &insl[kh - 1]);
    let ma = if a_.mnemonic == "and" { fm(r"(w\d+), (w\d+), #(0x[0-9a-f]+|\d+)", &a_.op_str) } else { None };
    let mc = if c_.mnemonic == "cmp" { fm(r"(w\d+), #(0x[0-9a-f]+|\d+)", &c_.op_str) } else { None };
    let (ma, mc) = match (ma, mc) {
        (Some(ma), Some(mc)) if g(&ma, 1) == g(&mc, 1) => (ma, mc),
        _ => return None,
    };
    if (k - 1..j).any(|q| insl[q + 1].address != insl[q].address + 4) {
        return None;
    }
    let kl = (kh + 1..j).find(|&q| insl[q].mnemonic == "ldrsw" && insl[q].op_str.starts_with("x18, "))?;
    let ml = fm(r"x18, \[(x\d+), x(\d+), lsl #2\]", &insl[kl].op_str)?;
    let rb = g(&ml, 1).to_string();
    let ix: i64 = g(&ml, 2).parse().ok()?;
    let src = num(g(&ma, 2));
    let mask = int0(g(&ma, 3));
    let n = int0(g(&mc, 2)) + 1;
    if Some(ix) == src || Some(ix) == num(g(&ma, 1)) || ix == 18 || num(&rb) == Some(ix) || num(&rb) == Some(18) || mask >> 32 != 0 {
        return None;
    }
    if (kh + 1..kl).any(|p| writes(&insl[p]).contains(&Some(ix))) {
        return None;
    }
    let ka = (kl + 1..j).find(|&q| writes(&insl[q]).contains(&Some(18)))?;
    if insl[ka].mnemonic != "add" || insl[ka].op_str != format!("x18, x18, {rb}") {
        return None;
    }
    if (kl + 1..ka).any(|p| writes(&insl[p]).contains(&num(&rb))) || (ka + 1..j).any(|p| writes(&insl[p]).contains(&Some(18))) {
        return None;
    }
    if !matches!(insl[k - 1].mnemonic.as_str(), "b" | "br" | "ret") {
        return None;
    }
    let brs: Vec<usize> = (0..insl.len())
        .filter(|&q| (is_branch(&insl[q]) || insl[q].mnemonic == "bl") && insl[q].ops.last().map(|o| o.kind == OpKind::Imm).unwrap_or(false))
        .collect();
    let into: HashSet<i64> = brs.iter().map(|&q| insl[q].last_imm()).collect();
    if (k + 1..=j).any(|p| into.contains(&(insl[p].address as i64))) {
        return None;
    }
    let tabs: HashSet<usize> = tab_values(cx).flatten().copied().collect();
    let table_target = |a: usize| tabs.contains(&a) || cx.jumps.iter().any(|&(_, (b, w))| b <= a && a < b + 4 * w);
    if (k..=j).any(|p| table_target(insl[p].address)) {
        return None;
    }
    let preds: Vec<usize> = brs.iter().copied().filter(|&q| insl[q].last_imm() == a_.address as i64).collect();
    if preds.is_empty() || preds.iter().any(|&q| insl[q].mnemonic == "bl") {
        return None;
    }
    for &q in &preds {
        let stop = q.saturating_sub(16);
        let mut i = q;
        let mut found = false;
        while i > stop {
            i -= 1;
            let p = &insl[i];
            let m = if p.mnemonic == "and" { fm(r"([xw]\d+), ([xw]\d+), #(0x[0-9a-f]+|\d+)", &p.op_str) } else { None };
            if let Some(m) = m {
                if num(g(&m, 1)) == Some(ix) {
                    if num(g(&m, 2)) != src || int0(g(&m, 3)) != mask {
                        return None;
                    }
                    if (i + 1..=q).any(|x| into.contains(&(insl[x].address as i64)) || table_target(insl[x].address)) {
                        return None;
                    }
                    if (i..q).any(|z| insl[z + 1].address != insl[z].address + 4) {
                        return None;
                    }
                    found = true;
                    break;
                }
            }
            let w = writes(p);
            if is_cf(p) || w.contains(&Some(ix)) || w.contains(&src) {
                return None;
            }
        }
        if !found {
            return None;
        }
    }
    let tb = copied_base(insl, kl, &rb)?;
    if tb < 0 || tb + 4 * n > cx.img.len() as i64 {
        return None;
    }
    let t = offsets(cx.img, tb, n, tb)?;
    let addresses: HashSet<i64> = insl.iter().map(|p| p.address as i64).collect();
    if t.iter().all(|x| addresses.contains(x)) {
        Some(t)
    } else {
        None
    }
}

/// `tail_call_at_end(insl, j)`
pub fn tail_call_at_end(insl: &[Ins], j: usize) -> bool {
    if j + 1 != insl.len() {
        return false;
    }
    for p in insl[..j].iter().rev() {
        if !wnames(p).any(|n| n == "x18") {
            continue;
        }
        return p.mnemonic == "ldr" && fm(r"x18, \[(x\d+|sp)(, #(0x[0-9a-f]+|\d+))?\]", &p.op_str).is_some();
    }
    false
}

/// `tail_call(insl, j)`
pub fn tail_call(insl: &[Ins], j: usize) -> bool {
    if j + 1 == insl.len() {
        return tail_call_at_end(insl, j);
    }
    if j < 4 || insl.windows(2).any(|w| w[1].address != w[0].address + 4) {
        return false;
    }
    let writes = |p: &Ins| -> HashSet<String> { wnames(p).map(String::from).collect() };
    let cond = |p: &Ins| matches!(p.mnemonic.as_str(), "cbz" | "cbnz" | "tbz" | "tbnz") || p.mnemonic.starts_with("b.");
    let load = (0..j).rev().find(|&k| {
        let w = writes(&insl[k]);
        w.contains("x18") || w.contains("w18")
    });
    let Some(load) = load else { return false };
    if !matches!(insl[load].mnemonic.as_str(), "ldr" | "ldp") || fm(r"x18, (x\d+, )?\[(x\d+|sp)(, #(0x[0-9a-f]+|\d+))?\]", &insl[load].op_str).is_none() {
        return false;
    }
    let thunk = insl[0].mnemonic == "stp" && insl[0].op_str == "x29, x30, [sp, #-0x10]!";
    let (restore, start, disp, mut saved, mut fp_set);
    if thunk {
        if insl[1].mnemonic != "mov" || insl[1].op_str != "x29, sp" {
            return false;
        }
        if insl[j - 1].mnemonic != "ldp" || insl[j - 1].op_str != "x29, x30, [sp], #0x10" {
            return false;
        }
        restore = j - 1;
        start = 2;
        disp = 0i64;
        saved = true;
        fp_set = true;
    } else {
        let sub = if insl[0].mnemonic == "sub" { fm(r"sp, sp, #(0x[0-9a-f]+|\d+)", &insl[0].op_str) } else { None };
        let add = if insl[j - 1].mnemonic == "add" { fm(r"sp, sp, #(0x[0-9a-f]+|\d+)", &insl[j - 1].op_str) } else { None };
        let (Some(sub), Some(add)) = (sub, add) else { return false };
        if int0(g(&sub, 1)) != int0(g(&add, 1)) {
            return false;
        }
        let r = (1..=j.saturating_sub(2)).rev().find(|&k| insl[k].mnemonic == "ldp" && fm(r"x29, x30, \[sp(, #(0x[0-9a-f]+|\d+))?\]", &insl[k].op_str).is_some());
        let Some(r) = r else { return false };
        restore = r;
        disp = insl[r].ops.last().map(|o| o.disp).unwrap_or(0);
        if disp < 0 || disp + 16 > int0(g(&sub, 1)) {
            return false;
        }
        start = 1;
        saved = false;
        fp_set = false;
    }
    let tail = load.min(restore);
    let after_br = insl[j].address as i64;
    let mut setup_end = insl[start].address as i64;
    let mut targets: Vec<i64> = Vec::new();
    let mut guarded = false;
    for k in start..j.saturating_sub(1) {
        let p = &insl[k];
        if k == restore {
            continue;
        }
        if cond(p) || p.mnemonic == "b" {
            let t = p.last_imm();
            if !saved || k >= restore || (p.mnemonic == "b" && k >= tail) {
                return false;
            }
            if t > after_br {
                guarded = true;
            } else if thunk {
                return false;
            }
            targets.push(t);
            continue;
        }
        if matches!(p.mnemonic.as_str(), "bl" | "blr") {
            if thunk || !saved || k >= tail {
                return false;
            }
            continue;
        }
        if matches!(p.mnemonic.as_str(), "br" | "ret" | "udf" | "brk" | "hlt" | "svc" | "hvc" | "smc" | "msr" | "sys" | "dc" | "ic") {
            return false;
        }
        let w = writes(p);
        if ["sp", "wsp", "lr", "x30", "w30"].iter().any(|r| w.contains(*r)) {
            return false;
        }
        if ["fp", "x29", "w29"].iter().any(|r| w.contains(*r)) {
            let sets_fp = if p.mnemonic == "mov" {
                p.op_str == "x29, sp" && disp == 0
            } else {
                p.mnemonic == "add" && p.op_str.starts_with("x29, sp, #") && p.ops.get(2).map(|o| o.imm) == Some(disp)
            };
            if k > restore || fp_set || !saved || !sets_fp {
                return false;
            }
            fp_set = true;
            setup_end = insl[k + 1].address as i64;
            continue;
        }
        if !saved && p.mnemonic == "stp" && p.op_str == insl[restore].op_str {
            saved = true;
            setup_end = insl[k + 1].address as i64;
            continue;
        }
        let m = p.mnemonic.as_str();
        if !p.op_str.contains('[') || m.starts_with("ldr") || m.starts_with("ldur") || m.starts_with("ldp") || m.starts_with("ldar") || m.starts_with("prfm") {
            continue;
        }
        if k > restore || !matches!(m, "str" | "strb" | "strh" | "stur" | "sturb" | "sturh" | "stp") || p.writeback {
            return false;
        }
        let Some(mem) = p.ops.last() else { return false };
        let base = mem.base.clone().unwrap_or_default();
        if !matches!(base.as_str(), "sp" | "fp" | "x29") {
            if thunk {
                return false;
            }
            continue;
        }
        if mem.index.is_some() || (base != "sp" && !fp_set) {
            return false;
        }
        let at = mem.disp + if base != "sp" { disp } else { 0 };
        let last = m.chars().last().unwrap_or(' ');
        let mut size = match last {
            'b' => 1,
            'h' => 2,
            _ => {
                let r0 = p.ops.first().and_then(|o| o.reg.clone()).unwrap_or_default();
                match r0.chars().next() {
                    Some('x') => 8,
                    Some('w') => 4,
                    Some('q') => 16,
                    Some('d') => 8,
                    Some('s') => 4,
                    Some('h') => 2,
                    Some('b') => 1,
                    _ => 8,
                }
            }
        };
        if m == "stp" {
            size *= 2;
        }
        if at < 0 || (at < disp + 16 && at + size > disp) {
            return false;
        }
    }
    if !saved {
        return false;
    }
    let suffix = &insl[j + 1..];
    let mut leaves = false;
    for p in suffix {
        if p.mnemonic == "bl" {
            let t = p.last_imm();
            if insl[0].address as i64 <= t && t <= insl[insl.len() - 1].address as i64 {
                return false;
            }
            leaves = true;
        } else if (cond(p) || p.mnemonic == "b") && p.last_imm() <= after_br {
            return false;
        }
    }
    if thunk
        && (!guarded
            || !leaves
            || !matches!(suffix.last().map(|p| p.mnemonic.as_str()), Some("bl" | "udf" | "b"))
            || suffix.iter().any(|p| matches!(p.mnemonic.as_str(), "ret" | "br" | "blr")))
    {
        return false;
    }
    let ra = insl[restore].address as i64;
    !targets.iter().any(|&t| t < setup_end || (ra < t && t <= after_br))
}

/// `jump_bytes_far(insl, j)`: (base, width)
pub fn jump_bytes_far(cx: &Ctx, insl: &[Ins], j: usize) -> Option<(i64, i64)> {
    let lo = j.saturating_sub(32);
    let mut k = None;
    for p in (lo..j).rev() {
        let pi = &insl[p];
        if pi.mnemonic == "add" && pi.op_str.starts_with("x18, x18,") && pi.op_str.contains("lsl #2") {
            k = Some(p);
            break;
        }
        if wnames(pi).any(|n| n == "x18") {
            return None;
        }
    }
    let k = k?;
    let rn = insl[k].ops.get(2).and_then(|o| o.reg.clone()).unwrap_or_default();
    let idx = match rn.as_str() {
        "lr" => Some(30),
        "fp" => Some(29),
        r => num(r),
    };
    let base = (lo..k).rev().find(|&q| insl[q].mnemonic == "adr" && insl[q].op_str.starts_with("x18,")).map(|q| insl[q].ops[1].imm);
    let ld = (lo..k)
        .rev()
        .find(|&q| matches!(insl[q].mnemonic.as_str(), "ldrb" | "ldrsb" | "ldrh" | "ldrsh") && insl[q].ops.first().and_then(|o| o.reg.as_deref()).and_then(num) == idx);
    let (base, ld) = (base?, ld?);
    let w = if matches!(insl[ld].mnemonic.as_str(), "ldrb" | "ldrsb") { 256 } else { half_count(cx, insl, ld, base).filter(|&c| c != 0).unwrap_or(65536) };
    Some((base, w))
}

/// `half_count(insl, ld, base)`
pub fn half_count(cx: &Ctx, insl: &[Ins], ld: usize, base: i64) -> Option<i64> {
    let m = if insl[ld].mnemonic == "ldrh" { fm(r"w\d+, \[(x\d+), [wx](\d+), (?:lsl|uxtw) #1\]", &insl[ld].op_str) } else { None };
    let m = m?;
    let tb_reg = g(&m, 1).to_string();
    let k = ld;
    let mut idx: HashSet<String> = HashSet::from([format!("w{}", g(&m, 2))]);
    let mut cmp: Option<usize> = None;
    for p in (k.saturating_sub(32)..k).rev() {
        let pi = &insl[p];
        if pi.mnemonic == "mov" {
            if let Some(mm) = fm(r"(w\d+), (w\d+)", &pi.op_str) {
                if idx.contains(g(&mm, 1)) {
                    idx.insert(g(&mm, 2).to_string());
                    continue;
                }
            }
        }
        if pi.mnemonic == "cmp" {
            if let Some(mm) = fm(r"(w\d+), #(0x[0-9a-f]+|\d+)", &pi.op_str) {
                if idx.contains(g(&mm, 1)) {
                    cmp = Some(p);
                    break;
                }
            }
        }
        if wnames(pi).any(|n| !n.is_empty() && idx.contains(&format!("w{}", &n[1..]))) {
            return None;
        }
    }
    let kc = cmp?;
    if !matches!(insl.get(kc + 1).map(|p| p.mnemonic.as_str()), Some("b.hi" | "b.hs" | "b.cs")) {
        return None;
    }
    let n = imm_after_hash(&insl[kc].op_str)? + 1;
    let fa = insl[0].address as i64;
    let fb = insl[insl.len() - 1].address as i64 + 4;
    let entries = |tb: i64| -> Option<Vec<i64>> {
        if 0 <= tb && tb + 2 * n <= cx.img.len() as i64 {
            (0..n).map(|i| rd_u16(cx.img, tb + 2 * i)).collect()
        } else {
            None
        }
    };
    let fits = |e: &Option<Vec<i64>>| e.as_ref().map(|e| e.iter().all(|&x| fa <= base + 4 * x && base + 4 * x < fb)).unwrap_or(false);
    let mut tb = table_base(insl, k, &tb_reg, false);
    if tb.is_none() {
        let ok: Vec<i64> = table_cands(insl, &tb_reg).into_iter().filter(|&c| fits(&entries(c))).collect();
        tb = if ok.len() == 1 { Some(ok[0]) } else { None };
    }
    let e = tb.and_then(entries);
    if fits(&e) {
        e.map(|e| e.into_iter().max().unwrap_or(0) + 1)
    } else {
        None
    }
}
