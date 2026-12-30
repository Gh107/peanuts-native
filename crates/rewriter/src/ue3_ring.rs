// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The task ring of Batman: Arkham Knight's Unreal Engine 3 (`patch_nso.py` `ue3_ring_sites`, `ue3_ring_red`; rule `ue3_task_ring`).
//!
//! Items in 8-byte slots at `[q]`, the tail at `q+0x18`, the head at `q+0x1c`, 16-bit indices. The push stores the item, then the new
//! tail, and the pop reads the tail, then the item, with no barrier between: a phone's core shows a worker the new tail with the
//! slot's old null, and the task never runs. Each half gets its barrier in the place of a reload whose value a register still holds:
//!   push  and xT, xT, #0xffff; str xI, [xR, xT, lsl #3]; ldr wC, [xQ, #0x18]; add wC, wC, #1; str wC, [xQ, #0x18]
//!      to and xS, xT, #0xffff; str xI, [xR, xS, lsl #3]; dmb ishst;           add wC, wT, #1; (the same)
//!   pop   ldr xB, [xQ]; X; ldr wH, [xQ, #0x1c]; and xH, xH, #0xffff; ldr xD, [xB, xH, lsl #3]
//!      to dmb ishld;    X; and xH, xB, #0xffff; ldr xB, [xQ];        (the same)
//! A site is taken only where the module itself proves that the new words compute what the old ones did, and only in a module where
//! both a push and a pop are proven. The comment above the function in `patch_nso.py` has the proofs.

use std::cell::OnceCell;
use std::collections::HashSet;

use rayon::prelude::*;

use crate::asm::{sign_extend, DMB_ISHLD, DMB_ISHST};
use crate::jumptab::{with_dis, Ins, Op, OpKind, GRP_CALL, GRP_INT, GRP_JUMP, GRP_RET};

const TAIL: u32 = 0x18;
const HEAD: u32 = 0x1C;

fn and16(d: u32, n: u32) -> u32 {
    0x9240_3C00 | n << 5 | d
}
fn ldr_w(t: u32, n: u32, off: u32) -> u32 {
    0xB940_0000 | (off / 4) << 10 | n << 5 | t
}
fn str_w(t: u32, n: u32, off: u32) -> u32 {
    0xB900_0000 | (off / 4) << 10 | n << 5 | t
}
fn add1(d: u32, n: u32) -> u32 {
    0x1100_0400 | n << 5 | d
}
fn str_x(t: u32, n: u32, m: u32) -> u32 {
    0xF820_7800 | m << 16 | n << 5 | t
}
fn ldr_x(t: u32, n: u32, m: u32) -> u32 {
    0xF860_7800 | m << 16 | n << 5 | t
}
fn ldr_q(t: u32, n: u32) -> u32 {
    0xF940_0000 | n << 5 | t
}

/// One proven site: "push" or "pop", the offset of its first word, the new words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    pub kind: &'static str,
    pub at: usize,
    pub words: Vec<(usize, u32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Flow,
    Cond,
    Call,
    Ret,
    Jump,
    Store,
    Other,
}

/// A word's kind and the general registers it reads and writes, as masks.
struct Look {
    kind: Kind,
    reads: u32,
    writes: u32,
}

/// The bit of an x or w register by Capstone's name; 0 for any other (fp, lr and sp too, as in the Python).
fn bit(name: Option<&String>) -> u32 {
    name.and_then(|n| n.strip_prefix(['x', 'w'])).and_then(|n| n.parse::<u32>().ok()).filter(|&n| n < 32).map_or(0, |n| 1 << n)
}

fn op_regs(o: &Op) -> u32 {
    match o.kind {
        OpKind::Reg => bit(o.reg.as_ref()),
        OpKind::Mem => bit(o.base.as_ref()) | bit(o.index.as_ref()),
        _ => 0,
    }
}

fn classify(i: &Ins) -> Look {
    let m = i.mnemonic.as_str();
    let starts = |ps: &[&str]| ps.iter().any(|p| m.starts_with(p));
    let mask = |v: &[Option<String>]| v.iter().fold(0, |a, n| a | bit(n.as_ref()));
    let (mut reads, mut writes) = (mask(&i.reads), mask(&i.writes));
    // Capstone 5's access lists are not to be trusted alone (cmp w8, w9 gives w8 as written and not read): every register an operand
    // names after the first, and every address register, is read too; the first is read as well by a compare, a test, a conditional
    // branch, a store and the instructions that keep part of it, and a compare writes none
    let first = i.ops.first().map_or(0, op_regs);
    for (n, o) in i.ops.iter().enumerate() {
        if n > 0 || o.kind == OpKind::Mem {
            reads |= op_regs(o);
        }
    }
    let compare = matches!(m, "cmp" | "cmn" | "tst" | "ccmp" | "ccmn");
    if compare || matches!(m, "movk" | "bfi" | "bfxil" | "bfm" | "bfc" | "cbz" | "cbnz" | "tbz" | "tbnz") || starts(&["st", "cas", "swp"]) {
        reads |= first;
    }
    if compare {
        writes &= !first;
    }
    let group = |g| i.groups.contains(&g);
    let kind = if group(GRP_RET) {
        Kind::Ret
    } else if group(GRP_CALL) {
        Kind::Call
    } else if m.starts_with("b.") || matches!(m, "cbz" | "cbnz" | "tbz" | "tbnz") {
        Kind::Cond
    } else if m == "b" {
        Kind::Jump
    } else if group(GRP_JUMP) || group(GRP_INT) || matches!(m, "brk" | "hlt" | "udf" | "eret") {
        Kind::Flow
    } else if starts(&["st", "cas", "swp", "dc", "ldadd", "ldclr", "ldeor", "ldset", "ldsmax", "ldsmin", "ldumax", "ldumin"]) {
        Kind::Store
    } else {
        Kind::Other
    };
    Look { kind, reads, writes }
}

/// The target of a direct branch or call `w` at `a`.
fn target(a: i64, w: u32) -> i64 {
    a + 4 * match w >> 24 {
        0x14..=0x17 | 0x94..=0x97 => sign_extend(w & 0x3FF_FFFF, 26),
        0x36 | 0x37 | 0xB6 | 0xB7 => sign_extend(w >> 5 & 0x3FFF, 14),
        _ => sign_extend(w >> 5 & 0x7_FFFF, 19),
    }
}

/// What a walk back from a site found: the offsets of the path after the load, and the one jump it takes (branch, target).
type Path = (Vec<i64>, Option<(i64, i64)>);

struct Finder<'a> {
    img: &'a [u8],
    ranges: &'a [(usize, usize)],
    /// Every direct branch and call of the ranges to a word of the image, `target << 32 | offset | is a bl` (offsets are multiples of 4), sorted.
    refs: OnceCell<Vec<u64>>,
}

impl Finder<'_> {
    fn word(&self, a: i64) -> u32 {
        let a = a as usize;
        u32::from_le_bytes(self.img[a..a + 4].try_into().unwrap())
    }

    fn within(&self, a: i64) -> bool {
        self.ranges.iter().any(|&(s, e)| s as i64 <= a && a + 4 <= e as i64)
    }

    fn look(&self, a: i64) -> Option<Look> {
        with_dis(|d| d.one(self.word(a), a as usize)).map(|i| classify(&i))
    }

    fn refs(&self) -> &[u64] {
        self.refs.get_or_init(|| {
            let mut out: Vec<u64> = Vec::new();
            for &(s, e) in self.ranges {
                for a in (s..e.saturating_sub(3)).step_by(4) {
                    let b3 = self.img[a + 3];
                    if matches!(b3, 0x14..=0x17 | 0x94..=0x97 | 0x54 | 0x34..=0x37 | 0xB4..=0xB7) {
                        let t = target(a as i64, self.word(a as i64));
                        if (0..self.img.len() as i64).contains(&t) {
                            out.push((t as u64) << 32 | a as u64 | u64::from(matches!(b3, 0x94..=0x97)));
                        }
                    }
                }
            }
            out.par_sort_unstable();
            out
        })
    }

    /// The branches and calls to `t`: (offset, a bl), by offset.
    fn refs_to(&self, t: i64) -> impl Iterator<Item = (i64, bool)> + '_ {
        let r = self.refs();
        let k = if t < 0 { r.len() } else { r.partition_point(|&x| (x >> 32) < t as u64) };
        r[k..].iter().take_while(move |&&x| x >> 32 == t as u64).map(|&x| ((x & 0xFFFF_FFFC) as i64, x & 1 != 0))
    }

    /// (start, end) around `o` between the words some bl calls, at most 64 KB each way.
    fn function_of(&self, o: i64) -> (i64, i64) {
        let r = self.refs();
        let k = r.partition_point(|&x| (x >> 32) as i64 <= o);
        let near = |x: &&u64| (((**x >> 32) as i64) - o).abs() < 0x1_0000;
        let called = |x: &&u64| **x & 1 != 0;
        let at = |x: &u64| (*x >> 32) as i64;
        let start = r[..k].iter().rev().take_while(near).find(called).map_or(o - 0x1_0000, at);
        let end = r[k..].iter().take_while(near).find(called).map_or(o + 0x1_0000, at);
        (start.max(0), end)
    }

    /// The load that put field `q+off` in `w<reg>` on the path before `at`. The path runs back through fall-throughs; where the word
    /// before has none (a b, a ret), it goes on once from the one direct branch that reaches the word, when nothing else jumps or calls
    /// there, the branch is in the same function and that function has no indirect jump (a jump table could reach the word).
    fn loaded(&self, at: i64, reg: u32, q: u32, off: u32) -> Option<Path> {
        let (mut path, mut hop, mut cur, mut a) = (Vec::new(), None, at, at - 4);
        for _ in 0..32 {
            if !self.within(a) {
                return None;
            }
            let w = self.word(a);
            if w == ldr_w(reg, q, off) {
                return Some((path, hop));
            }
            if w & 0xFFC0_0000 == 0x2940_0000 && w >> 5 & 31 == q {
                // ldp wt, wt2, [xq, #imm]
                let imm = 4 * sign_extend(w >> 15 & 0x7F, 7);
                let (t, t2, off) = (w & 31, w >> 10 & 31, i64::from(off));
                if t != t2 && q != t && q != t2 && (t == reg && imm == off || t2 == reg && imm + 4 == off) {
                    return Some((path, hop));
                }
            }
            let i = self.look(a);
            if hop.is_none() && i.as_ref().is_some_and(|i| matches!(i.kind, Kind::Jump | Kind::Ret)) {
                // cur is reached only by a branch
                let from: Vec<_> = self.refs_to(cur).collect();
                let (lo, hi) = self.function_of(cur);
                let [(b, false)] = from[..] else { return None };
                if !(lo..hi).contains(&b) || (lo..hi).step_by(4).any(|o| self.within(o) && self.word(o) & 0xFFFF_FC1F == 0xD61F_0000) {
                    return None;
                }
                hop = Some((b, cur));
                if !matches!(self.look(b)?.kind, Kind::Cond | Kind::Jump) {
                    return None;
                }
                a = b;
            } else {
                let i = i?;
                if !matches!(i.kind, Kind::Other | Kind::Cond) || i.writes & (1 << reg | 1 << q) != 0 {
                    return None;
                }
            }
            path.push(a);
            cur = a;
            a -= 4;
        }
        None
    }

    /// Whether none of `regs` (a mask of x9-x15) is read on any path from `start` before it is written, a call or a return; a b to a
    /// word some bl calls is a tail call.
    fn dead(&self, start: i64, regs: u32) -> bool {
        let (mut todo, mut seen) = (vec![(start, regs)], HashSet::new());
        while let Some((a, live)) = todo.pop() {
            if live == 0 || !seen.insert((a, live)) {
                continue;
            }
            if seen.len() > 256 || !self.within(a) {
                return false;
            }
            let Some(i) = self.look(a) else { return false };
            if live & i.reads != 0 || i.kind == Kind::Flow {
                return false;
            }
            if matches!(i.kind, Kind::Call | Kind::Ret) {
                continue;
            }
            let live = live & !i.writes;
            if matches!(i.kind, Kind::Jump | Kind::Cond) {
                let t = target(a, self.word(a));
                if i.kind == Kind::Jump && self.refs_to(t).any(|(_, call)| call) {
                    continue; // a tail call: a function start, which no call keeps x9-x15 for
                }
                todo.push((t, live));
                if i.kind == Kind::Jump {
                    continue;
                }
            }
            todo.push((a + 4, live));
        }
        true
    }

    /// The push whose `and xT, xT, #0xffff` is at `p`: its new words and the walk back to the tail's load.
    fn push(&self, p: i64, t: u32) -> Option<(Site, Path)> {
        let [st, ld, ad, st2] = [4, 8, 12, 16].map(|d| self.word(p + d));
        let (i, r, q, c) = (st & 31, st >> 5 & 31, ld >> 5 & 31, ld & 31);
        if st != str_x(i, r, t) || ld != ldr_w(c, q, TAIL) || ad != add1(c, c) || st2 != str_w(c, q, TAIL) {
            return None;
        }
        if [i, r, q, c].contains(&31) || t == r || t == q || r == q || t == i || [q, t, r].contains(&c) {
            return None;
        }
        let sx = (9..16).find(|x| ![t, i, r, q, c].contains(x))?;
        let src = self.loaded(p, t, q, TAIL)?;
        if !self.dead(p + 20, 1 << t | 1 << sx) {
            return None;
        }
        let at = p as usize;
        let words = vec![(at, and16(sx, t)), (at + 4, str_x(i, r, sx)), (at + 8, DMB_ISHST), (at + 12, add1(c, t))];
        Some((Site { kind: "push", at, words }, src))
    }

    /// The pop whose first word, `ldr xB, [xQ]`, is at `a`, its `and xH, xH, #0xffff` three words on.
    fn pop(&self, a: i64, h: u32) -> Option<(Site, Path)> {
        let (lq, ld, li) = (self.word(a), self.word(a + 8), self.word(a + 16));
        let (b, q) = (lq & 31, lq >> 5 & 31);
        if lq != ldr_q(b, q) || ld != ldr_w(h, q, HEAD) || li & !31 != ldr_x(0, b, h) || [b, q].contains(&31) || b == q || b == h || q == h {
            return None;
        }
        let x = self.look(a + 4)?;
        if x.kind != Kind::Other || (x.reads | x.writes) >> b & 1 != 0 || x.writes & (1 << h | 1 << q) != 0 {
            return None;
        }
        let src = self.loaded(a, b, q, HEAD)?;
        let at = a as usize;
        Some((Site { kind: "pop", at, words: vec![(at, DMB_ISHLD), (at + 8, and16(h, b)), (at + 12, ldr_q(b, q))] }, src))
    }
}

/// The task ring's proven sites by offset, or none when the module does not have both halves.
pub fn sites(img: &[u8], ranges: &[(usize, usize)]) -> Vec<Site> {
    let f = Finder { img, ranges, refs: OnceCell::new() };
    let mut found: Vec<(Site, Path)> = Vec::new();
    for &(s, e) in ranges {
        for p in (s..e.saturating_sub(11)).step_by(4) {
            let w = f.word(p as i64);
            let t = w & 31;
            if w != and16(t, t) {
                continue;
            }
            if (9..16).contains(&t) && p + 24 <= e {
                found.extend(f.push(p as i64, t));
            }
            if t < 31 && p >= 12 {
                found.extend(f.pop(p as i64 - 12, t));
            }
        }
    }
    let both = |found: &[(Site, Path)]| ["push", "pop"].iter().all(|k| found.iter().any(|(s, _)| s.kind == *k));
    if !both(&found) {
        return Vec::new();
    }
    // another path that jumps into a window (between the load that gave the register and the last rewritten word, the one jump the path
    // takes aside) did not load it: such a site is left
    found.retain(|(s, (path, hop))| {
        let own = if s.kind == "push" { 5 } else { 4 };
        path.iter().copied().chain((0..own).map(|k| s.at as i64 + 4 * k)).all(|o| {
            let from: Vec<i64> = f.refs_to(o).map(|(x, _)| x).collect();
            from.is_empty() || hop.is_some_and(|(b, t)| o == t && from == [b])
        })
    });
    if !both(&found) {
        return Vec::new();
    }
    let mut out: Vec<Site> = found.into_iter().map(|(s, _)| s).collect();
    out.sort_by_key(|s| s.at);
    out
}

/// What a `[RED]` line says when the profile names the rule (`named`) with the count its row asks for (`want`) and `changed` sites
/// changed; None when nothing is wrong.
pub fn red(changed: usize, named: bool, want: Option<usize>) -> Option<String> {
    match want {
        _ if !named => None,
        Some(want) if changed < want => Some(format!("the profile asks for {want} sites changed, {changed} changed: {} short", want - changed)),
        None if changed == 0 => Some("no push and pop of the task ring have the shape it knows: none changed".into()),
        _ => None,
    }
}
