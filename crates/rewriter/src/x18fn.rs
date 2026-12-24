// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The x18 functions (`patch_nso.py` "Take the instruction table per function, find the windows and jump tables" and `analyse_fn`):
//! exclusive windows, out-of-line retry blocks, `br x18` jump tables and tail calls, on Capstone's instruction table of each
//! function, with the checks across functions done in the functions' order as the Python does them.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rayon::prelude::*;

use crate::jtforms::*;
use crate::jumptab::*;

pub const EXCL_LD: [&str; 8] = ["ldxr", "ldaxr", "ldxp", "ldaxp", "ldxrb", "ldaxrb", "ldxrh", "ldaxrh"];
pub const EXCL_ST: [&str; 8] = ["stxr", "stlxr", "stxp", "stlxp", "stxrb", "stlxrb", "stxrh", "stlxrh"];
pub const BIG_FN: usize = 0x40000;
pub const PIECE: usize = 0x40000;
pub const PIECE_B: i64 = 0x10000;

fn excl_ld(m: &str) -> bool {
    EXCL_LD.contains(&m)
}
fn excl_st(m: &str) -> bool {
    EXCL_ST.contains(&m)
}

/// `excl_kind(m)`: the size of an exclusive access (`xr`, `xp`, `xrb`, `xrh`).
fn excl_kind(m: &str) -> String {
    m.replace("ldax", "ldx").replace("stlx", "stx")[2..].to_owned()
}
/// Nothing falls through these.
fn no_way_on(m: &str) -> bool {
    matches!(m, "b" | "ret" | "br" | "udf" | "brk" | "hlt")
}
fn window_ends(m: &str) -> bool {
    excl_ld(m) || matches!(m, "clrex" | "ret" | "bl" | "br" | "blr" | "udf" | "brk" | "hlt" | "svc")
}

/// A split window: the load's part, where it goes on when it does not branch (None: it always branches), the store's part, as indices.
pub type Split = (Vec<usize>, Option<usize>, Vec<usize>);

/// `insl[k]` follows the one before it in memory.
fn adjacent(insl: &[Ins], k: usize) -> bool {
    insl[k].address == insl[k - 1].address + 4
}

/// `store_first(insl, i, k, by_addr)`: the store of a compare-exchange laid out before its load `insl[i]`, where `insl[k]` is the `b.eq` to it:
/// (the store's index, whether nothing falls into it).
fn store_first(insl: &[Ins], i: usize, k: usize, by_addr: &HashMap<usize, usize>) -> Option<(usize, bool)> {
    let at = |x: &Ins| by_addr.get(&usize::try_from(x.last_imm()).ok()?).copied();
    let pos = at(&insl[k])?;
    if pos + 1 >= i || k + 1 >= insl.len() {
        return None;
    }
    let (load, st, status, mut end) = (&insl[i], &insl[pos], &insl[pos + 1], &insl[k + 1]);
    if !excl_st(&st.mnemonic) || status.mnemonic != "cbnz" || !adjacent(insl, pos + 1) || !adjacent(insl, k + 1) {
        return None;
    }
    if status.ops[0].reg != st.ops[0].reg || status.last_imm() != load.address as i64 {
        return None;
    }
    if excl_kind(&load.mnemonic) != excl_kind(&st.mnemonic) || load.ops.last()?.base != st.ops.last()?.base {
        return None;
    }
    let width = |x: &Ins, op: usize| x.ops.get(op).and_then(|o| o.reg.as_deref()).and_then(|r| r.chars().next());
    if width(load, 0) != width(st, 1) {
        return None;
    }
    if end.mnemonic == "b" {
        end = &insl[at(end)?];
    }
    (end.mnemonic == "clrex").then(|| (pos, pos > 0 && adjacent(insl, pos) && no_way_on(&insl[pos - 1].mnemonic)))
}

enum Found {
    Split(Split),
    /// A retry of a window already found: `retry_block` takes it.
    Retry,
    Neither,
}

/// `split_window(insl, i, by_addr, stores)`: the exclusive load `insl[i]` whose store is not after it in one piece.
fn split_window(insl: &[Ins], i: usize, by_addr: &HashMap<usize, usize>, stores: &HashSet<usize>) -> Found {
    let mut branched = false;
    for k in i + 1..(i + 16).min(insl.len()) {
        let m = insl[k].mnemonic.as_str();
        if !adjacent(insl, k) {
            return Found::Neither;
        }
        if m == "b.eq"
            && !branched
            && k - i <= 8
            && let Some((pos, alone)) = store_first(insl, i, k, by_addr)
        {
            return if stores.contains(&insl[pos].address) {
                Found::Retry
            } else if alone {
                Found::Split(((i..=k).collect(), Some(insl[k].address + 4), vec![pos, pos + 1]))
            } else {
                Found::Neither
            };
        }
        if m == "b" {
            let to = usize::try_from(insl[k].last_imm()).ok().and_then(|t| by_addr.get(&t).copied());
            return match to.and_then(|pos| store_part(insl, i, k, pos)) {
                Some(tail) => Found::Split(((i..=k).collect(), None, tail)),
                None => Found::Neither,
            };
        }
        if excl_st(m) || window_ends(m) {
            return Found::Neither;
        }
        branched |= insl[k].is_branch();
    }
    Found::Neither
}

/// The part from `insl[pos]` to its store, where `insl[k]` branches to it from the load `insl[i]`, over a block that does not fall into it.
fn store_part(insl: &[Ins], i: usize, k: usize, pos: usize) -> Option<Vec<usize>> {
    if pos == 0 || pos == k + 1 || (i..=k).contains(&pos) || !adjacent(insl, pos) || !no_way_on(&insl[pos - 1].mnemonic) {
        return None;
    }
    for j in pos..(pos + 15 - (k - i)).min(insl.len()) {
        if j > pos && !adjacent(insl, j) {
            return None;
        }
        let m = insl[j].mnemonic.as_str();
        if excl_st(m) {
            let retry = j + 1 < insl.len() && adjacent(insl, j + 1) && matches!(insl[j + 1].mnemonic.as_str(), "cbz" | "cbnz");
            let j = j + usize::from(retry);
            return (i > j || pos > k).then(|| (pos..=j).collect());
        }
        if m == "b" || window_ends(m) {
            return None;
        }
    }
    None
}

/// `find_windows(insl)`: indices of the instructions of each window that uses x18, those of one piece and the split ones.
pub fn find_windows(insl: &[Ins]) -> (Vec<Vec<usize>>, Vec<Split>) {
    let (mut out, mut splits) = (Vec::new(), Vec::new());
    let mut stores: HashSet<usize> = HashSet::new();
    let mut by_addr: Option<HashMap<usize, usize>> = None;
    for i in 0..insl.len() {
        if !excl_ld(&insl[i].mnemonic) {
            continue;
        }
        let by_addr = by_addr.get_or_insert_with(|| insl.iter().enumerate().map(|(n, x)| (x.address, n)).collect());
        match split_window(insl, i, by_addr, &stores) {
            Found::Split(sp) => {
                if sp.0.iter().chain(&sp.2).any(|&k| has18(&insl[k])) {
                    splits.push(sp);
                }
                continue;
            }
            Found::Retry => continue,
            Found::Neither => {}
        }
        let mut j = i;
        while j < insl.len() && !excl_st(&insl[j].mnemonic) {
            j += 1;
        }
        if j >= insl.len() || j - i >= 16 {
            continue;
        }
        if (i + 1..j).any(|k| excl_ld(&insl[k].mnemonic)) {
            continue;
        }
        let store = insl[j].address;
        if j + 1 < insl.len() && matches!(insl[j + 1].mnemonic.as_str(), "cbz" | "cbnz") {
            j += 1;
        }
        if (i..=j).any(|k| has18(&insl[k])) {
            out.push((i..=j).collect());
            stores.insert(store);
        }
    }
    (out, splits)
}

/// `retry_block(insl, k, wseg)`: (the retry block, the window from its store on), as indices.
fn retry_block(insl: &[Ins], k: usize, wseg: &[usize]) -> Option<(Vec<usize>, Vec<usize>)> {
    let t = insl[k].last_imm();
    let tail = wseg[wseg.iter().position(|&y| insl[y].address as i64 == t)?..].to_vec();
    if !excl_st(&insl[tail[0]].mnemonic) {
        return None;
    }
    let stop = k.saturating_sub(7);
    let mut p = k;
    while p > stop {
        p -= 1;
        let q = &insl[p];
        if excl_ld(&q.mnemonic) {
            return Some(((p..=k).collect(), tail));
        }
        if matches!(q.mnemonic.as_str(), "b" | "bl" | "br" | "blr" | "ret" | "cbz" | "cbnz" | "tbz" | "tbnz")
            || q.mnemonic.starts_with("b.")
            || excl_st(&q.mnemonic)
        {
            return None;
        }
    }
    None
}

/// One function's (or piece's) result: windows and retry blocks as addresses, retry interiors, tail calls, its jump tables in order,
/// scheduled dispatches, and whether a recognizer that reads the module's tables ran (the Python's `Tracked` read).
#[derive(Debug, Default)]
pub struct FnResult {
    pub windows: Vec<Vec<usize>>,
    pub retries: Vec<(Vec<usize>, usize, Vec<usize>, usize)>,
    pub rmid: BTreeSet<usize>,
    pub tails: Vec<usize>,
    pub jumps: Vec<(usize, (usize, usize))>,
    pub tabjumps: Vec<(usize, Vec<usize>)>,
    pub scheduled: Vec<(usize, usize)>,
    pub reads: bool,
    /// Split windows as addresses: the load's part, its fall-through, the store's part.
    pub splits: Vec<Split>,
}

/// `analyse_fn(fa, fb)` with the module's tables found so far in `cx` (the new ones are appended to them).
pub fn analyse_fn(dis: &Dis, cx: &mut Ctx, fa: usize, fb: usize) -> Result<FnResult, String> {
    let own_j = cx.jumps.len();
    let own_t = cx.tabjumps.len();
    let insl = dis.function(cx.img, fa, fb);
    let (ws, splits) = find_windows(&insl);
    let mut done: HashSet<usize> = ws.iter().flatten().map(|&i| insl[i].address).collect();
    // the windows, a split one as its two parts
    let mut spans = ws.clone();
    for (head, _, tail) in &splits {
        let both: Vec<usize> = head.iter().chain(tail).copied().collect();
        if both.iter().any(|&i| done.contains(&insl[i].address)) {
            return Err(format!("split window overlaps a window {:x}", insl[head[0]].address));
        }
        done.extend(both.iter().map(|&i| insl[i].address));
        spans.push(both);
    }
    let mut tails = Vec::new();
    let mut rets = Vec::new();
    let mut scheduled = Vec::new();
    let mut reads = false;
    for j in 0..insl.len() {
        let ins = &insl[j];
        if !(ins.mnemonic == "br" && ins.op_str == "x18") {
            continue;
        }
        let addr = ins.address;
        let mut base: Option<i64> = None;
        let mut width: Option<i64> = None;
        let lo = j.saturating_sub(16);
        for p in (lo..j).rev() {
            if insl[p].mnemonic == "adr" && insl[p].op_str.starts_with("x18,") {
                base = Some(insl[p].ops[1].imm);
                break;
            }
        }
        for p in (lo..j).rev() {
            let pi = &insl[p];
            if pi.mnemonic == "add" && pi.op_str.starts_with("x18, x18,") && pi.op_str.contains("lsl #2") {
                let rn = pi.ops.get(2).and_then(|o| o.reg.clone()).unwrap_or_default();
                let idx = match rn.as_str() {
                    "lr" => Some(30),
                    "fp" => Some(29),
                    r => num(r),
                };
                for q in (lo..j).rev() {
                    let qi = &insl[q];
                    let r0 = qi.ops.first().and_then(|o| o.reg.as_deref()).and_then(num);
                    if matches!(qi.mnemonic.as_str(), "ldrb" | "ldrsb") && r0 == idx {
                        width = Some(256);
                    }
                    if matches!(qi.mnemonic.as_str(), "ldrh" | "ldrsh") && r0 == idx {
                        width = Some(match base {
                            Some(b) if b != 0 => half_count(cx, &insl, q, b).filter(|&c| c != 0).unwrap_or(65536),
                            _ => 65536,
                        });
                    }
                    if width.is_some_and(|w| w != 0) {
                        break;
                    }
                }
                break;
            }
        }
        let have = base.is_some_and(|b| b != 0) && width.is_some_and(|w| w != 0);
        if !have {
            let mut tgt = jump_offsets(cx, &insl, j, false, false, false).or_else(|| jump_adr_offsets(cx, &insl, j));
            if tgt.is_none() && tail_call(&insl, j) {
                tails.push(addr);
                continue;
            }
            if tgt.is_none() {
                if let Some((b, w)) = jump_bytes_far(cx, &insl, j) {
                    cx.jumps.push((addr, (b as usize, w as usize)));
                    continue;
                }
            }
            if tgt.is_none() {
                tgt = jump_offsets(cx, &insl, j, true, true, false);
            }
            if tgt.is_none() {
                reads = true;
                tgt = jump_masked_pred(cx, &insl, j);
            }
            if tgt.is_none() {
                tgt = jump_masked_not(cx, &insl, j);
            }
            if tgt.is_none() {
                tgt = jump_offsets(cx, &insl, j, true, true, true);
            }
            if tgt.is_none() {
                tgt = jump_zero_extended(cx, &insl, j);
            }
            if tgt.is_none() {
                let (fn_start, _) = (cx.func_of)(addr);
                let bounds = cx.fde.get(&fn_start).map(|&e| (fn_start, e));
                if let Some((t, head)) = jump_scheduled_offsets(cx, &insl, j, bounds) {
                    tgt = Some(t);
                    scheduled.push((addr, head as usize));
                }
            }
            if tgt.is_none() {
                tgt = jump_guarded_paths(cx, &insl, j);
            }
            if tgt.is_none() {
                tgt = masked_table(cx, &insl, j, 0, cx.img.len() as i64);
            }
            let Some(t) = tgt else { return Err(format!("jump table {addr:x}")) };
            cx.tabjumps.push((addr, t.into_iter().map(|x| x as usize).collect()));
            continue;
        }
        cx.jumps.push((addr, (base.unwrap() as usize, width.unwrap() as usize)));
    }
    // No branch from outside may enter the middle of a window, except an out-of-line retry onto its store-exclusive (retry_block)
    let inwin: HashSet<usize> = spans.iter().flatten().map(|&i| insl[i].address).collect();
    let heads: HashSet<usize> = spans.iter().map(|w| insl[w[0]].address).collect();
    let mut rmid = BTreeSet::new();
    for k in 0..insl.len() {
        let x = &insl[k];
        if !x.is_branch_or_bl() {
            continue;
        }
        let t = x.last_imm();
        if t < 0 {
            continue;
        }
        let t = t as usize;
        if inwin.contains(&t) && !heads.contains(&t) {
            let wseg = spans.iter().find(|w| w.iter().any(|&y| insl[y].address == t)).unwrap();
            if x.mnemonic != "bl" && wseg.contains(&k) {
                continue;
            }
            let rb = if x.mnemonic != "b" && x.mnemonic != "bl" { retry_block(&insl, k, wseg) } else { None };
            let Some((rb0, rb1)) = rb else { return Err(format!("branch into window {:x}", x.address)) };
            if rb0.iter().any(|&y| done.contains(&insl[y].address)) {
                return Err(format!("retry block overlaps a window {:x}", insl[rb0[0]].address));
            }
            rets.push((
                rb0.iter().map(|&y| insl[y].address).collect::<Vec<_>>(),
                x.address + 4,
                rb1.iter().map(|&y| insl[y].address).collect::<Vec<_>>(),
                insl[*wseg.last().unwrap()].address + 4,
            ));
            done.extend(rb0.iter().map(|&y| insl[y].address));
            rmid.extend(rb0[1..].iter().map(|&y| insl[y].address));
        }
    }
    for x in &insl {
        if x.is_branch_or_bl() && x.last_imm() >= 0 && rmid.contains(&(x.last_imm() as usize)) {
            return Err(format!("branch into retry block {:x}", x.address));
        }
    }
    Ok(FnResult {
        windows: ws.iter().map(|w| w.iter().map(|&i| insl[i].address).collect()).collect(),
        retries: rets,
        rmid,
        tails,
        jumps: cx.jumps[own_j..].to_vec(),
        tabjumps: cx.tabjumps[own_t..].to_vec(),
        scheduled,
        reads,
        splits: splits
            .into_iter()
            .map(|(head, ft, tail)| {
                let at = |part: Vec<usize>| part.into_iter().map(|i| insl[i].address).collect();
                (at(head), ft, at(tail))
            })
            .collect(),
    })
}

/// `pieces(fa, fb)`: [(start, end)] covering [fa, fb), cut only after an unconditional ret / br / b that no branch within PIECE_B crosses,
/// and the far b / bl in it as [(site, target)].
/// (pieces, far branches)
pub type Pieces = (Vec<(usize, usize)>, Vec<(i64, i64)>);

pub fn pieces(img: &[u8], fa: usize, fb: usize) -> Pieces {
    let n = (fb - fa) / 4;
    let w = |i: usize| u32::from_le_bytes(img[fa + 4 * i..fa + 4 * i + 4].try_into().unwrap());
    let mut cross = vec![0i64; n + 2];
    let mut far = Vec::new();
    for i in 0..n {
        let x = w(i);
        let t = x >> 24;
        let mut d: i64;
        if (t == 0x54 && x & 0x10 == 0) || t & 0x7E == 0x34 {
            d = ((x >> 5) & 0x7FFFF) as i64;
            d -= (d & 0x40000) << 1;
        } else if t & 0x7E == 0x36 {
            d = ((x >> 5) & 0x3FFF) as i64;
            d -= (d & 0x2000) << 1;
        } else if t & 0x7C == 0x14 {
            d = (x & 0x3FFFFFF) as i64;
            d -= (d & 0x2000000) << 1;
            if t & 0x80 != 0 || 4 * d.abs() > PIECE_B {
                far.push(((fa + 4 * i) as i64, fa as i64 + 4 * (i as i64 + d)));
                continue;
            }
        } else {
            continue;
        }
        let ii = i as i64;
        let lo = (ii.min(ii + d)).max(-1);
        let hi = (ii.max(ii + d)).min(n as i64);
        cross[(lo + 1) as usize] += 1;
        cross[(hi + 1) as usize] -= 1;
    }
    let mut cand: Vec<usize> = Vec::new();
    let mut c = 0i64;
    #[allow(clippy::needless_range_loop)]
    for k in 0..n {
        c += cross[k];
        let x = if k > 0 { w(k - 1) } else { 0 };
        if k > 0 && c == 0 && (matches!(x & 0xFFFFFC1F, 0xD65F0000 | 0xD61F0000) || x >> 26 == 0x05) {
            cand.push(k);
        }
    }
    let mut cuts = Vec::new();
    let mut s = 0usize;
    let step = PIECE / 4;
    while s + step < n {
        let br = cand.partition_point(|&x| x <= s + step);
        let mut j = br as i64 - 1;
        if j < 0 || cand[j as usize] <= s {
            j = br as i64;
        }
        if j as usize >= cand.len() {
            break;
        }
        s = cand[j as usize];
        cuts.push(s);
    }
    let mut b = vec![0usize];
    b.extend(cuts);
    b.push(n);
    (b.windows(2).map(|p| (fa + 4 * p[0], fa + 4 * p[1])).collect(), far)
}

/// What is copied as two parts under one prologue: the first part, where it goes on when it does not branch (None: it always does), the second and where that goes on.
pub type TwoParts = (Vec<usize>, Option<usize>, Vec<usize>, usize);

/// Everything the x18 functions give the rewrite, merged in the functions' order.
#[derive(Debug, Default)]
pub struct Merged {
    pub windows: Vec<Vec<usize>>,
    /// The retry blocks and the split windows, both copied as two parts; None: nothing falls through the first part.
    pub retries: Vec<TwoParts>,
    pub splits: Vec<(Vec<usize>, Vec<usize>)>,
    pub jumps: Vec<(usize, (usize, usize))>,
    pub tabjumps: Vec<(usize, Vec<usize>)>,
    pub tailcalls: BTreeSet<usize>,
}

/// The x18 functions' analysis of the module: `funcs` are `sorted({func_of(a) for each x18 site})`, `sites18` the x18 sites sorted,
/// `code_ranges` the text outside the data blocks.
#[allow(clippy::too_many_arguments)]
pub fn analyse_all(
    img: &[u8],
    funcs: &[(usize, usize)],
    sites18: &[usize],
    ro: (usize, usize),
    fde: &BTreeMap<usize, usize>,
    func_of: &(dyn Fn(usize) -> (usize, usize) + Sync),
    code_ranges: &[(usize, usize)],
) -> Result<Merged, String> {
    let mut far_into: Vec<(i64, i64)> = Vec::new();
    let mut split: Vec<(usize, usize)> = Vec::new();
    if funcs.iter().any(|&(fa, fb)| fb - fa > BIG_FN) {
        for &(fa, fb) in funcs {
            if fb - fa <= BIG_FN {
                split.push((fa, fb));
                continue;
            }
            let (ps, far) = pieces(img, fa, fb);
            far_into.extend(far);
            for (p, q) in ps {
                if sites18.partition_point(|&x| x < p) < sites18.partition_point(|&x| x < q) {
                    split.push((p, q));
                }
            }
        }
    } else {
        split = funcs.to_vec();
    }
    let new_ctx = || Ctx { img, jumps: Vec::new(), tabjumps: Vec::new(), ro, fde, func_of, scheduled: BTreeMap::new() };
    // Each function on its own (only its own tables), as in the Python's worker processes
    let first: Vec<Result<FnResult, String>> =
        split.par_iter().map(|&(fa, fb)| with_dis(|d| analyse_fn(d, &mut new_ctx(), fa, fb))).collect();
    let mut m = Merged::default();
    let mut done: HashSet<usize> = HashSet::new();
    let mut rmid_all: BTreeSet<usize> = BTreeSet::new();
    let mut scheduled: Vec<(usize, usize)> = Vec::new();
    // each instruction of a split window but its first → the function (or piece) its entries were checked in
    let mut split_mid: HashMap<usize, (usize, usize)> = HashMap::new();
    for (&(fa, fb), r) in split.iter().zip(first) {
        let mut r = r?;
        if r.reads {
            // it may read the tables: again with every earlier function's, as one process would
            let mut cx = new_ctx();
            cx.jumps = m.jumps.clone();
            cx.tabjumps = m.tabjumps.clone();
            r = with_dis(|d| analyse_fn(d, &mut cx, fa, fb))?;
        }
        scheduled.extend(r.scheduled.iter().copied());
        for w in &r.windows {
            done.extend(w.iter().copied());
        }
        m.windows.extend(r.windows.iter().cloned());
        for (head, ft, tail) in r.splits {
            if head.iter().chain(&tail).any(|a| done.contains(a)) {
                return Err(format!("split window overlaps a window {:x}", head[0]));
            }
            done.extend(head.iter().chain(&tail).copied());
            split_mid.extend(head[1..].iter().chain(&tail).map(|&a| (a, (fa, fb))));
            m.splits.push((head.clone(), tail.clone()));
            let wft = tail[tail.len() - 1] + 4;
            m.retries.push((head, ft, tail, wft));
        }
        for (rb, ft, tail, wft) in r.retries {
            if rb.iter().any(|y| done.contains(y)) {
                return Err(format!("retry block overlaps a window {:x}", rb[0]));
            }
            done.extend(rb.iter().copied());
            m.retries.push((rb, Some(ft), tail, wft));
        }
        m.jumps.extend(r.jumps);
        m.tabjumps.extend(r.tabjumps);
        m.tailcalls.extend(r.tails);
        let inwin: HashSet<usize> = r.windows.iter().flatten().copied().collect();
        let heads: HashSet<usize> = r.windows.iter().map(|w| w[0]).collect();
        for (a, tgt) in &m.tabjumps {
            if fa <= *a && *a < fb && tgt.iter().any(|t| inwin.contains(t) && !heads.contains(t)) {
                return Err(format!("jump table target into window {a:x}"));
            }
        }
        rmid_all.extend(r.rmid);
    }
    if !far_into.is_empty() {
        let mut win_mid: HashSet<usize> = m.windows.iter().flat_map(|w| w[1..].iter().copied()).collect();
        win_mid.extend(split_mid.keys());
        for &(at, to) in &far_into {
            if to >= 0 && (win_mid.contains(&(to as usize)) || rmid_all.contains(&(to as usize))) {
                return Err(format!("far branch into a window or retry block {at:x}"));
            }
        }
        for (at, tgt) in &m.tabjumps {
            if tgt.iter().any(|t| win_mid.contains(t) || rmid_all.contains(t)) {
                return Err(format!("jump table target into a window or retry block {at:x}"));
            }
        }
    }
    for &(end, head) in &scheduled {
        if m.tabjumps.iter().any(|(_, ts)| ts.iter().any(|&t| head < t && t <= end)) {
            return Err(format!("jump table enters scheduled dispatch {end:x}"));
        }
        if m.jumps.iter().any(|&(_, (b, w))| b <= end && b + 4 * w > head + 4) {
            return Err(format!("jump table enters scheduled dispatch {end:x}"));
        }
    }
    for (at, tgt) in &m.tabjumps {
        if tgt.iter().any(|t| split_mid.contains_key(t)) {
            return Err(format!("jump table target into split window {at:x}"));
        }
    }
    if !scheduled.is_empty() || !split_mid.is_empty() {
        let protected: HashSet<usize> = scheduled.iter().flat_map(|&(end, head)| (head + 4..end + 4).step_by(4)).collect();
        for &(start, end) in code_ranges {
            let mut at = start;
            while at + 4 <= end {
                let word = u32::from_le_bytes(img[at..at + 4].try_into().unwrap());
                let (disp, sign) = if word & 0x7C000000 == 0x14000000 {
                    (word & 0x3FFFFFF, 1u32 << 25)
                } else if word >> 24 == 0x54 || word & 0x7E000000 == 0x34000000 {
                    ((word >> 5) & 0x7FFFF, 1 << 18)
                } else if word & 0x7E000000 == 0x36000000 {
                    ((word >> 5) & 0x3FFF, 1 << 13)
                } else {
                    at += 4;
                    continue;
                };
                let target = at as i64 + 4 * (((disp ^ sign) as i64) - sign as i64);
                if target >= 0 && protected.contains(&(target as usize)) {
                    return Err(format!("branch {at:x} enters scheduled dispatch at {target:x}"));
                }
                if target >= 0
                    && let Some(&(fa, fb)) = split_mid.get(&(target as usize))
                    && !(fa..fb).contains(&at)
                {
                    return Err(format!("branch into split window from another function {at:x}"));
                }
                at += 4;
            }
        }
    }
    Ok(m)
}
