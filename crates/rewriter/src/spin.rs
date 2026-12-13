//! Parallel ARM64 spin-wait detector and emitter (`patch_nso.py` + `rwspin.c`).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rayon::prelude::*;

use crate::asm::{
    decode_insn, enc_addi, enc_adrp, enc_b, enc_blr, enc_ldp_post, enc_stp_pre, sign_extend, InsnKind, RegSet,
};

pub const SPIN_WIN: usize = 512;
pub const SPIN_PATHS: usize = 256;
pub const SPIN_STEPS: usize = 4096;
pub const SPIN_STORES: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpinNodeKind {
    Br,
    Pc,
    Ok,
    Stc,
    Rmw,
    Acq,
    Rel,
    Tst,
}

#[derive(Debug, Clone)]
pub struct SpinNode {
    pub kind: SpinNodeKind,
    pub base: i8,
    pub k: i64,
    pub insns: Vec<(usize, u32)>, // (offset, word)
    pub pre: usize,
    pub uses: RegSet,
    pub defs: RegSet,
    pub succ: Vec<usize>,
    pub ld: bool,
}

#[derive(Debug, Clone)]
pub struct SpinRegion {
    pub head: usize,
    pub r_addrs: Vec<usize>,
    pub nodes: BTreeMap<usize, SpinNode>,
    pub valid_back_edges: BTreeSet<usize>,
}

#[inline]
fn word_at(img: &[u8], a: usize) -> u32 {
    if a + 4 <= img.len() {
        u32::from_le_bytes([img[a], img[a + 1], img[a + 2], img[a + 3]])
    } else {
        0
    }
}

#[inline]
fn is_spin_stop_word(w: u32) -> bool {
    const SPIN_STOP: [(u32, u32); 12] = [
        (0xFC00_0000, 0x9400_0000),
        (0xFE00_0000, 0xD600_0000),
        (0xFF00_0000, 0xD400_0000),
        (0x3FC0_0000, 0x3900_0000),
        (0x3FC0_0000, 0x3D00_0000),
        (0x3FC0_0000, 0x3D80_0000),
        (0x3FE0_0000, 0x3800_0000),
        (0x3FE0_0C00, 0x3820_0800),
        (0x3FE0_0000, 0x3C00_0000),
        (0x3FE0_0000, 0x3C80_0000),
        (0x3A40_0000, 0x2800_0000),
        (0x3F20_0C00, 0x3820_0000),
    ];
    let any_stop = SPIN_STOP.iter().any(|&(m, v)| (w & m) == v);
    if !any_stop {
        return false;
    }
    let is_str_uimm = matches!(w & 0xBFC0_0000, 0xB900_0000 | 0x3900_0000 | 0x7900_0000);
    let is_stur = matches!(w & 0xBFE0_0C00, 0xB800_0000 | 0x3800_0000 | 0x7800_0000);
    !(is_str_uimm || is_stur)
}

#[inline]
fn spin_quick(img: &[u8], head: usize, hi: usize) -> bool {
    let nw = (hi - head) / 4 + 1;
    let mut seen = vec![false; nw];
    let mut todo = vec![head];
    while let Some(a) = todo.pop() {
        if a < head || a > hi || ((a - head) & 3) != 0 {
            continue;
        }
        let idx = (a - head) >> 2;
        if seen[idx] {
            continue;
        }
        seen[idx] = true;
        let w = word_at(img, a);
        let t = w >> 24;
        if (0x14..=0x17).contains(&t) {
            let tgt = ((a as i64) + sign_extend(w & 0x03FF_FFFF, 26) * 4) as usize;
            if tgt == head {
                return true;
            }
            todo.push(tgt);
        } else if t == 0x54 || (t & 0x7E) == 0x34 {
            let tgt = ((a as i64) + sign_extend((w >> 5) & 0x7_FFFF, 19) * 4) as usize;
            let s1 = a + 4;
            if tgt == head || s1 == head {
                return true;
            }
            todo.push(tgt);
            todo.push(s1);
        } else if (t & 0x7E) == 0x36 {
            let tgt = ((a as i64) + sign_extend((w >> 5) & 0x3FFF, 14) * 4) as usize;
            let s1 = a + 4;
            if tgt == head || s1 == head {
                return true;
            }
            todo.push(tgt);
            todo.push(s1);
        } else if is_spin_stop_word(w) {
            continue;
        } else {
            let s1 = a + 4;
            if s1 == head {
                return true;
            }
            todo.push(s1);
        }
    }
    false
}

#[inline]
fn spin_bt(w: u32, a: usize) -> usize {
    let t = w >> 24;
    let d = if (t & 0x7C) == 0x14 {
        sign_extend(w & 0x03FF_FFFF, 26)
    } else if (t & 0x7E) == 0x36 {
        sign_extend((w >> 5) & 0x3FFF, 14)
    } else {
        sign_extend((w >> 5) & 0x7_FFFF, 19)
    };
    ((a as i64) + 4 * d) as usize
}

type SpinRmwMatch = (i8, i64, RegSet, Vec<(usize, u32)>);
type EmitWordFn<'a> = dyn FnMut(u32, Option<&'static str>) + 'a;

/// Checks `ld(a)xr wA,[xN]; add|sub wB,wA,#k; st(l)xr wS,wB,[xN]; cbnz wS, a`.
fn spin_rmw(img: &[u8], a: usize) -> Option<SpinRmwMatch> {
    if a + 16 > img.len() {
        return None;
    }
    let w0 = word_at(img, a);
    let w1 = word_at(img, a + 4);
    let w2 = word_at(img, a + 8);
    let w3 = word_at(img, a + 12);
    // ldxr / ldaxr (32 or 64 bit): mask 0xBFFF7C00 == 0x885F7C00
    if (w0 & 0xBFFF_7C00) != 0x885F_7C00 {
        return None;
    }
    let op = w1 & 0x7FC0_0000;
    if op != 0x1100_0000 && op != 0x5100_0000 {
        return None;
    }
    let d1 = w1 & 31;
    let n1 = (w1 >> 5) & 31;
    let imm = ((w1 >> 10) & 0xFFF) as i64;
    let x1 = (w1 >> 31) != 0;
    if op == 0x1100_0000 && imm == 0 && (d1 == 31 || n1 == 31) {
        return None;
    }
    if (w2 & 0xBFE0_7C00) != 0x8800_7C00 || (w3 & 0x7F00_0000) != 0x3500_0000 {
        return None;
    }
    let t0 = w0 & 31;
    let rn = (w0 >> 5) & 31;
    let x0 = ((w0 >> 30) & 1) != 0;
    let t2 = w2 & 31;
    let s2 = (w2 >> 16) & 31;
    let n2 = (w2 >> 5) & 31;
    let x2 = ((w2 >> 30) & 1) != 0;
    if n2 != rn || x1 != x0 || x2 != x0 {
        return None;
    }
    if n1 != t0 || t2 != d1 || (w3 & 31) != s2 || (w3 >> 31) != 0 || spin_bt(w3, a + 12) != a {
        return None;
    }
    let k = if op == 0x1100_0000 { imm } else { -imm };
    let defs = RegSet::gx(t0).or(RegSet::gx(d1)).or(RegSet::gx(s2));
    Some((
        rn as i8,
        k,
        defs,
        vec![(a, w0), (a + 4, w1), (a + 8, w2), (a + 12, w3)],
    ))
}

struct SpinLockSeq {
    kind: SpinNodeKind, // Acq, Rel, Tst
    base: i8,
    insns: Vec<(usize, u32)>,
    pre: usize,
    count: usize,
    uses: RegSet,
    defs: RegSet,
}

fn spin_lock(img: &[u8], a: usize) -> Option<SpinLockSeq> {
    let w0 = word_at(img, a);
    // ldxr / ldaxr wA, [xN]
    if (w0 & 0xFFFF_7C00) == 0x885F_7C00 && a + 24 <= img.len() {
        let t0 = w0 & 31;
        let rn = (w0 >> 5) & 31;
        let w1 = word_at(img, a + 4);
        let w2 = word_at(img, a + 8);
        let w3 = word_at(img, a + 12);
        let w4 = word_at(img, a + 16);
        let w5 = word_at(img, a + 20);
        // 'acq': ldxr wA,[xN]; cbz wA,+16; clrex; b a; stxr wS,wK,[xN]; cbnz wS,a
        if (w1 & 0xFF00_0000) == 0x3400_0000
            && (w1 & 31) == t0
            && spin_bt(w1, a + 4) == a + 16
            && (w2 & 0xFFFF_F0FF) == 0xD503_305F
            && (w3 & 0xFC00_0000) == 0x1400_0000
            && spin_bt(w3, a + 12) == a
            && (w4 & 0xFFE0_7C00) == 0x8800_7C00
            && ((w4 >> 5) & 31) == rn
            && (w4 & 31) != 31
            && (w5 & 0xFF00_0000) == 0x3500_0000
            && (w5 & 31) == ((w4 >> 16) & 31)
            && spin_bt(w5, a + 20) == a
        {
            let ws = (w4 >> 16) & 31;
            let wk = w4 & 31;
            return Some(SpinLockSeq {
                kind: SpinNodeKind::Acq,
                base: rn as i8,
                insns: vec![(a, w0), (a + 4, w1), (a + 8, w2), (a + 12, w3), (a + 16, w4), (a + 20, w5)],
                pre: 0,
                count: 6,
                uses: RegSet::gs(rn).or(RegSet::gx(wk)),
                defs: RegSet::gx(t0).or(RegSet::gx(ws)),
            });
        }
        // 'rel': clrex; ldxr wA,[xN]; cmp wA,#k; b.ne a-4; stxr wS,wzr,[xN]; cbnz wS,a
        if a >= 4 {
            let p = word_at(img, a - 4);
            if (p & 0xFFFF_F0FF) == 0xD503_305F
                && (w1 & 0x7F80_001F) == 0x7100_001F
                && (w1 >> 31) == 0
                && ((w1 >> 5) & 31) == t0
                && (w2 & 0xFF00_001F) == 0x5400_0001
                && spin_bt(w2, a + 8) == a - 4
                && (w3 & 0xFFE0_7C00) == 0x8800_7C00
                && (w3 & 31) == 31
                && ((w3 >> 5) & 31) == rn
                && (w4 & 0xFF00_0000) == 0x3500_0000
                && (w4 & 31) == ((w3 >> 16) & 31)
                && spin_bt(w4, a + 16) == a
            {
                let ws = (w3 >> 16) & 31;
                return Some(SpinLockSeq {
                    kind: SpinNodeKind::Rel,
                    base: rn as i8,
                    insns: vec![(a - 4, p), (a, w0), (a + 4, w1), (a + 8, w2), (a + 12, w3), (a + 16, w4)],
                    pre: 1,
                    count: 5,
                    uses: RegSet::gs(rn),
                    defs: RegSet::gx(t0).or(RegSet::gx(ws)).or(RegSet::bit(RegSet::NZCV_BIT)),
                });
            }
        }
    }
    // stlr wzr/xzr, [xN]
    if (w0 & 0xBFFF_FC00) == 0x889F_FC00 && (w0 & 31) == 31 {
        let rn = (w0 >> 5) & 31;
        return Some(SpinLockSeq {
            kind: SpinNodeKind::Rel,
            base: rn as i8,
            insns: vec![(a, w0)],
            pre: 0,
            count: 1,
            uses: RegSet::gs(rn),
            defs: RegSet::EMPTY,
        });
    }
    // 'tst': ldr|ldrb|ldrh wA,[xN{,#imm}]; cmp wA,#k; b.eq|b.ne a
    let c = w0 & 0xFFC0_0000;
    if matches!(c, 0xB940_0000 | 0x3940_0000 | 0x7940_0000) && a + 12 <= img.len() {
        let w1 = word_at(img, a + 4);
        let w2 = word_at(img, a + 8);
        let t0 = w0 & 31;
        let rn = (w0 >> 5) & 31;
        if (w1 & 0xFF80_001F) == 0x7100_001F
            && ((w1 >> 5) & 31) == t0
            && (w2 & 0xFF00_001E) == 0x5400_0000
            && spin_bt(w2, a + 8) == a
        {
            return Some(SpinLockSeq {
                kind: SpinNodeKind::Tst,
                base: rn as i8,
                insns: vec![(a, w0), (a + 4, w1), (a + 8, w2)],
                pre: 0,
                count: 3,
                uses: RegSet::gs(rn),
                defs: RegSet::gx(t0).or(RegSet::bit(RegSet::NZCV_BIT)),
            });
        }
    }
    None
}

enum Region1Outcome {
    None,
    Vary(BTreeSet<usize>),
    Region(SpinRegion),
}

fn prune_backwards(ends: &BTreeSet<usize>, pred: &HashMap<usize, Vec<usize>>) -> BTreeSet<usize> {
    let mut keep = ends.clone();
    let mut todo: Vec<usize> = ends.iter().copied().collect();
    while let Some(cur) = todo.pop() {
        if let Some(ps) = pred.get(&cur) {
            for &p in ps {
                if keep.insert(p) {
                    todo.push(p);
                }
            }
        }
    }
    keep
}

fn spin_region1(
    img: &[u8],
    touched: &BTreeSet<usize>,
    head: usize,
    hi: usize,
    ban: &BTreeSet<usize>,
    stores: bool,
) -> Region1Outcome {
    let mut nodes: BTreeMap<usize, SpinNode> = BTreeMap::new();
    let mut back: BTreeSet<usize> = BTreeSet::new();
    let mut bad: BTreeSet<usize> = BTreeSet::new();
    let mut inner: BTreeSet<usize> = BTreeSet::new();
    let mut todo = vec![head];

    while let Some(a) = todo.pop() {
        if nodes.contains_key(&a) || bad.contains(&a) {
            continue;
        }
        if ban.contains(&a) {
            bad.insert(a);
            continue;
        }
        let w = word_at(img, a);
        let rmw = if a + 12 <= hi && (w & 0x3FE0_0000) == 0x0840_0000 && (img.get(a + 15).copied().unwrap_or(0) & 0x7F) == 0x35 {
            spin_rmw(img, a)
        } else {
            None
        };
        let dec = decode_insn(w, a as u64);
        let lk = if rmw.is_none()
            && (dec.lock0 == 1
                || (dec.lock0 == 2
                    && img.get(a + 11).copied() == Some(0x54)
                    && (img.get(a + 4).copied().unwrap_or(0) & 0x1F) == 0x1F))
        {
            let mut l = spin_lock(img, a);
            if let Some(ref seq) = l
                && seq.kind == SpinNodeKind::Tst
                && a == head
            {
                l = None;
            }
            l
        } else {
            None
        };

        let node = if let Some((base, k, defs, insns)) = rmw {
            SpinNode {
                kind: SpinNodeKind::Rmw,
                base,
                k,
                insns,
                pre: 0,
                uses: RegSet::gs(base as u32),
                defs,
                succ: vec![a + 16],
                ld: false,
            }
        } else if let Some(seq) = lk {
            let k = match seq.kind {
                SpinNodeKind::Acq => 1,
                SpinNodeKind::Rel => -1,
                _ => 0,
            };
            SpinNode {
                kind: seq.kind,
                base: seq.base,
                k,
                insns: seq.insns,
                pre: seq.pre,
                uses: seq.uses,
                defs: seq.defs,
                succ: vec![a + 4 * seq.count],
                ld: false,
            }
        } else if stores && dec.is_spin_store {
            let mut uses = RegSet::gs(dec.spin_store_base as u32);
            if dec.spin_store_val >= 0 {
                uses = uses.or(RegSet::gx(dec.spin_store_val as u32));
            }
            SpinNode {
                kind: SpinNodeKind::Stc,
                base: -1,
                k: 0,
                insns: vec![(a, w)],
                pre: 0,
                uses,
                defs: RegSet::EMPTY,
                succ: vec![a + 4],
                ld: false,
            }
        } else {
            let (kind, succ) = if dec.is_direct_branch() {
                let tgt = dec.target(a as i64) as usize;
                let s = if dec.kind == InsnKind::BranchUncond {
                    vec![tgt]
                } else {
                    vec![tgt, a + 4]
                };
                (SpinNodeKind::Br, s)
            } else if matches!(dec.kind, InsnKind::Adr | InsnKind::Adrp) {
                (SpinNodeKind::Pc, vec![a + 4])
            } else if matches!(
                dec.kind,
                InsnKind::AluOrOther
                    | InsnKind::LoadMem
                    | InsnKind::LoadAcq
                    | InsnKind::LoadExcl
                    | InsnKind::Barrier
                    | InsnKind::HintNop
            ) {
                (SpinNodeKind::Ok, vec![a + 4])
            } else {
                bad.insert(a);
                continue;
            };
            SpinNode {
                kind,
                base: -1,
                k: 0,
                insns: vec![(a, w)],
                pre: 0,
                uses: dec.reads,
                defs: dec.writes,
                succ,
                ld: dec.is_ld_mnemonic,
            }
        };

        let touches = (0..node.insns.len()).any(|i| {
            let off = (a as isize + 4 * (i as isize - node.pre as isize)) as usize;
            touched.contains(&off)
        });
        if touches {
            bad.insert(a);
            continue;
        }

        if node.kind == SpinNodeKind::Rmw {
            inner.extend([a + 4, a + 8, a + 12]);
        } else if matches!(node.kind, SpinNodeKind::Acq | SpinNodeKind::Rel | SpinNodeKind::Tst) {
            for i in 0..node.insns.len() {
                let b = (a as isize + 4 * (i as isize - node.pre as isize)) as usize;
                if b != a {
                    inner.insert(b);
                }
            }
        }

        for &s in &node.succ {
            if s == head {
                back.insert(a);
            } else if s > head && s <= hi {
                todo.push(s);
            }
        }
        nodes.insert(a, node);
    }

    if back.is_empty()
        || nodes.keys().any(|k| inner.contains(k))
        || nodes.values().any(|n| n.succ.iter().any(|s| inner.contains(s)))
    {
        return Region1Outcome::None;
    }

    let mut pred: HashMap<usize, Vec<usize>> = HashMap::new();
    for (&a, n) in &nodes {
        for &s in &n.succ {
            if s != head {
                pred.entry(s).or_default().push(a);
            }
        }
    }

    let r_set = prune_backwards(&back, &pred);

    // Path walk for RMW / lock deltas
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    struct DKey {
        is_lock: bool,
        base: i8,
        ver: u32,
    }
    struct WalkState<'a> {
        nodes: &'a BTreeMap<usize, SpinNode>,
        r_set: &'a BTreeSet<usize>,
        head: usize,
        bad_back: BTreeSet<usize>,
        cnt_paths: usize,
        cnt_steps: usize,
    }
    fn walk(
        st: &mut WalkState<'_>,
        a: usize,
        onpath: &mut BTreeSet<usize>,
        ver: &[u32; 128],
        delta: &HashMap<DKey, i64>,
    ) -> Result<(), ()> {
        st.cnt_steps += 1;
        if st.cnt_steps > SPIN_STEPS {
            return Err(());
        }
        let n = &st.nodes[&a];
        let mut next_delta = delta.clone();
        if matches!(n.kind, SpinNodeKind::Rmw | SpinNodeKind::Acq | SpinNodeKind::Rel) {
            let is_lock = n.kind != SpinNodeKind::Rmw;
            let b_idx = (n.base as usize).min(127);
            let key = DKey { is_lock, base: n.base, ver: ver[b_idx] };
            let val = next_delta.entry(key).or_insert(0);
            *val += n.k;
            if is_lock && !(0..=1).contains(val) {
                return Err(());
            }
        }
        let mut next_ver = *ver;
        if n.defs.any() {
            for r in 0..128u32 {
                if n.defs.contains(r) {
                    next_ver[r as usize] += 1;
                }
            }
        }
        for &s in &n.succ {
            if s == st.head {
                st.cnt_paths += 1;
                if st.cnt_paths > SPIN_PATHS {
                    return Err(());
                }
                if next_delta.values().any(|&v| v != 0) {
                    st.bad_back.insert(a);
                }
            } else if st.r_set.contains(&s) {
                if onpath.contains(&s) {
                    return Err(());
                }
                onpath.insert(s);
                walk(st, s, onpath, &next_ver, &next_delta)?;
                onpath.remove(&s);
            }
        }
        Ok(())
    }

    let mut wst = WalkState {
        nodes: &nodes,
        r_set: &r_set,
        head,
        bad_back: BTreeSet::new(),
        cnt_paths: 0,
        cnt_steps: 0,
    };
    let mut onpath = BTreeSet::from([head]);
    if walk(&mut wst, head, &mut onpath, &[0u32; 128], &HashMap::new()).is_err() {
        return Region1Outcome::None;
    }

    let valid: BTreeSet<usize> = back.difference(&wst.bad_back).copied().collect();
    if valid.is_empty() {
        return Region1Outcome::None;
    }
    let r2 = prune_backwards(&valid, &pred);
    let r_addrs: Vec<usize> = r2.into_iter().collect();

    // Liveness fixed-point
    let mut live: BTreeMap<usize, RegSet> = r_addrs.iter().map(|&a| (a, RegSet::EMPTY)).collect();
    loop {
        let mut changed = false;
        for &a in r_addrs.iter().rev() {
            let n = &nodes[&a];
            let mut out = RegSet::EMPTY;
            for &s in &n.succ {
                if s == head {
                    if valid.contains(&a) {
                        out = out.or(live[&head]);
                    }
                } else if let Some(&ls) = live.get(&s) {
                    out = out.or(ls);
                }
            }
            let nw = n.uses.or(out.and_not(n.defs));
            if nw != live[&a] {
                live.insert(a, nw);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let mut defs = RegSet::EMPTY;
    let mut nstc = 0usize;
    let mut polled = false;
    for &a in &r_addrs {
        let n = &nodes[&a];
        defs = defs.or(n.defs);
        if n.kind == SpinNodeKind::Stc {
            nstc += 1;
        }
        if matches!(n.kind, SpinNodeKind::Rmw | SpinNodeKind::Acq | SpinNodeKind::Rel | SpinNodeKind::Tst) || n.ld {
            polled = true;
        }
    }
    if nstc > 0 && !polled {
        return Region1Outcome::None;
    }

    let vary: BTreeSet<usize> = r_addrs
        .iter()
        .copied()
        .filter(|a| nodes[a].kind == SpinNodeKind::Stc && nodes[a].uses.and(defs).any())
        .collect();
    if !vary.is_empty() {
        return Region1Outcome::Vary(vary);
    }
    if nstc > SPIN_STORES {
        return Region1Outcome::None;
    }
    if live[&head].and(defs).any() {
        return Region1Outcome::None;
    }

    let kept_nodes: BTreeMap<usize, SpinNode> = r_addrs
        .iter()
        .map(|&a| (a, nodes[&a].clone()))
        .collect();
    Region1Outcome::Region(SpinRegion {
        head,
        r_addrs,
        nodes: kept_nodes,
        valid_back_edges: valid,
    })
}

/// Evaluates `spin_region(head, bes)` for one candidate head.
pub fn find_spin_region(
    img: &[u8],
    data_blocks: &[(usize, usize)],
    touched: &BTreeSet<usize>,
    head: usize,
    bes: &[usize],
) -> Option<SpinRegion> {
    let hi = *bes.iter().max()?;
    if data_blocks.iter().any(|&(s, e)| s < hi + 4 && head < e) {
        return None;
    }
    if !spin_quick(img, head, hi) {
        return None;
    }
    let old = match spin_region1(img, touched, head, hi, &BTreeSet::new(), false) {
        Region1Outcome::Region(r) => Some(r),
        _ => None,
    };
    let mut ban = BTreeSet::new();
    let mut with_stores = None;
    for _ in 0..8 {
        match spin_region1(img, touched, head, hi, &ban, true) {
            Region1Outcome::Vary(v) => ban.extend(v),
            Region1Outcome::Region(r) => {
                with_stores = Some(r);
                break;
            }
            Region1Outcome::None => break,
        }
    }
    match (with_stores, old) {
        (Some(g), Some(o)) if o.valid_back_edges.is_subset(&g.valid_back_edges) => Some(g),
        (Some(g), None) => Some(g),
        (_, o) => o,
    }
}

/// Searches all candidate spin heads in parallel via `rayon` and returns regions sorted by `head`.
pub fn find_all_spin_regions(
    img: &[u8],
    data_blocks: &[(usize, usize)],
    touched: &BTreeSet<usize>,
    spin_cand: &BTreeMap<usize, Vec<usize>>,
) -> Vec<SpinRegion> {
    let items: Vec<(usize, &Vec<usize>)> = spin_cand.iter().map(|(&t, bes)| (t, bes)).collect();
    let mut regions: Vec<SpinRegion> = items
        .par_iter()
        .filter_map(|&(t, bes)| find_spin_region(img, data_blocks, touched, t, bes))
        .collect();
    regions.sort_by_key(|r| r.head);
    regions
}

#[inline]
pub fn spin_rebranch(w: u32, pc: i64, tgt: i64) -> Result<u32, String> {
    let t = w >> 24;
    if (t & 0x7C) == 0x14 {
        return enc_b(pc, tgt);
    }
    let off = tgt - pc;
    if (t & 0x7E) == 0x36 {
        if !((-(1 << 15)..(1 << 15)).contains(&off) && (off & 3) == 0) {
            return Err(format!("spin wait tbz out of range {pc:#x}"));
        }
        return Ok((w & !(0x3FFF << 5)) | ((((off >> 2) as u32) & 0x3FFF) << 5));
    }
    if !((-(1 << 20)..(1 << 20)).contains(&off) && (off & 3) == 0) {
        return Err(format!("spin wait branch out of range {pc:#x}"));
    }
    Ok((w & !(0x7_FFFF << 5)) | ((((off >> 2) as u32) & 0x7_FFFF) << 5))
}

/// Helper to emit `ADRP/ADDI` or `LDP`/`STP` for `spin_emit` through callbacks in `rewrite.rs`.
pub fn emit_spin_pc(
    w: u32,
    pc: i64,
    orig_addr: u64,
    out_words: &mut Vec<u32>,
) -> Result<(), String> {
    let dec = decode_insn(w, orig_addr);
    let rd = w & 31;
    let tgt = dec.pc_rel_target_off;
    out_words.push(enc_adrp(rd, pc, tgt)?);
    if dec.kind == InsnKind::Adr {
        out_words.push(enc_addi(rd, rd, (tgt & 0xFFF) as u32, 0));
    }
    Ok(())
}

/// Emits the standard pause gate stub (`stp x29,x30,[sp,#-16]!; gate_call; blr x30; ret = here; ldp x29,x30,[sp],#16`).
pub fn emit_pause_gate_words(
    emit_word: &mut EmitWordFn<'_>,
    emit_gate_call: &mut dyn FnMut(&mut EmitWordFn<'_>),
) -> i64 {
    emit_word(enc_stp_pre(29, 30, 31, -16), None);
    emit_gate_call(emit_word);
    emit_word(enc_blr(30), None);
    let mut ret_pc = 0i64;
    // Caller records `ret_pc` right before `ldp`
    let _ = &mut ret_pc;
    emit_word(enc_ldp_post(29, 30, 31, 16), None);
    ret_pc
}
