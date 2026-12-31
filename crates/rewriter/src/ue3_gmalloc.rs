// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Unreal Engine 3's GMalloc setup in main (`patch_nso.py` `ue3_gmalloc_sites`, `ue3_gmalloc_red`; rule `ue3_gmalloc`).
//!
//! Unreal Engine 3 with a backported binned allocator makes its allocator once, under a static guard, in the function behind GMalloc.
//! The inlined constructor reserves 37 GB for its pools, which a phone cannot give. The setup is found by its own code, without a
//! build ID, each link proven or nothing is cut:
//!   the guard's fast check, its acquire, the construction S (its first store is the vtable), the 37 GB, the guard's release R, and
//!   the code F behind it, which stores the object in GMalloc and asks slot 14 of the vtable.
//! The cut is S to `b R`; the host puts its own allocator in the object (`rt-horizon` `ue_malloc/heap.rs`, from the fixups
//! `UE3_GMALLOC_*`). The comment above the function in `patch_nso.py` has every link word by word.

use std::collections::{BTreeMap, HashSet};

use crate::jumptab::{with_dis, GRP_CALL, GRP_INT, GRP_JUMP, GRP_RET};
use crate::loader_census::got_values;
use crate::ue_malloc::{adrp_page, is_adrp};

/// `movz xN, #0x4000, lsl #16; movk xN, #9, lsl #32` (| N): 0x940000000, the 37 GB of the pools.
const POOLS: (u32, u32) = (0xD2A8_0000, 0xF2C0_0120);
/// The slots of UE3's FMalloc vtable.
const NSLOT: i64 = 25;
/// QuantizeSize, Malloc, Realloc, Free, GetAllocationSize: the slots the host fills with its own functions.
const HOST_SLOTS: [usize; 5] = [3, 4, 5, 6, 20];
const RET: u32 = 0xD65F_03C0;

/// One proven setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setup {
    /// The construction's first word, where the cut goes.
    pub cut: usize,
    /// The cut: `b release`.
    pub word: u32,
    pub object: usize,
    pub vtable: usize,
    pub release: usize,
}

/// The target of the pc-relative branch `w` at `a`, its offset `bits` wide from bit `shift`.
fn to(a: i64, w: u32, bits: u32, shift: u32) -> i64 {
    a + 4 * crate::asm::sign_extend(w >> shift & ((1 << bits) - 1), bits)
}

struct Finder<'a> {
    img: &'a [u8],
    text_end: i64,
    ro_off: i64,
    data_off: i64,
    relocated: BTreeMap<usize, u64>,
}

impl Finder<'_> {
    fn word(&self, a: i64) -> Option<u32> {
        (0 <= a && a + 4 <= self.text_end).then(|| u32::from_le_bytes(self.img[a as usize..a as usize + 4].try_into().unwrap()))
    }

    /// The 64-bit value at `a`, its relative relocation applied.
    fn q(&self, a: i64) -> Option<u64> {
        let b = self.img.get(usize::try_from(a).ok()?..)?.get(..8)?;
        Some(self.relocated.get(&(a as usize)).copied().unwrap_or_else(|| u64::from_le_bytes(b.try_into().unwrap())))
    }

    /// `adrp xd` at `a` and `add xd, xd, #lo` after it: the address they make.
    fn addr(&self, a: i64, d: u32) -> Option<i64> {
        let (w0, w1) = (self.word(a)?, self.word(a + 4)?);
        (is_adrp(w0, Some(d)) && w1 & 0xFFC0_03FF == 0x9100_0000 | d << 5 | d).then(|| adrp_page(w0, a as usize) + i64::from(w1 >> 10 & 0xFFF))
    }

    fn bl_to(&self, a: i64) -> Option<i64> {
        self.word(a).filter(|w| w >> 26 == 0x25).map(|w| to(a, w, 26, 0))
    }

    fn b_to(&self, a: i64) -> Option<i64> {
        self.word(a).filter(|w| w >> 26 == 0x05).map(|w| to(a, w, 26, 0))
    }

    /// Whether a direct branch or call of the text jumps to `t` (data in the text read as a branch can only refuse a site).
    fn targeted(&self, t: i64) -> bool {
        self.img[..self.text_end as usize].chunks_exact(4).enumerate().any(|(i, b)| {
            let (a, w) = (4 * i as i64, u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            match b[3] {
                0x14..=0x17 | 0x94..=0x97 => to(a, w, 26, 0) == t,
                0x36 | 0x37 | 0xB6 | 0xB7 => to(a, w, 14, 5) == t,
                0x54 | 0x34 | 0x35 | 0xB4 | 0xB5 => to(a, w, 19, 5) == t,
                _ => false,
            }
        })
    }

    /// The word at `a` neither jumps, calls, returns, loads nor stores, and writes none of the registers `keep`.
    fn plain(&self, a: i64, keep: [u32; 2]) -> bool {
        let Some(i) = self.word(a).and_then(|w| with_dis(|d| d.one(w, a as usize))) else { return false };
        !flows(&i.groups)
            && !["st", "cas", "swp", "ld", "dc", "b", "msr", "sys"].iter().any(|p| i.mnemonic.starts_with(p))
            && !keep.iter().any(|k| i.writes_name(&format!("x{k}")) || i.writes_name(&format!("w{k}")))
    }

    /// The function at `f` starts as a function of its own: not a stub that returns a constant, not a jump elsewhere.
    fn real(&self, f: i64) -> bool {
        let Some(w0) = self.word(f) else { return false };
        // ret; movz or mov, then ret
        if w0 == RET || self.word(f + 4) == Some(RET) && (w0 & 0x7F80_0000 == 0x5280_0000 || w0 & 0x7FE0_FFE0 == 0x2A00_03E0) {
            return false;
        }
        with_dis(|d| d.one(w0, f as usize)).is_some_and(|i| !matches!(i.mnemonic.as_str(), "udf" | "brk" | "hlt") && !flows(&i.groups))
    }

    /// The setup whose reservation of the 37 GB is at `p`.
    fn site(&self, p: i64) -> Option<Setup> {
        // the guard's release after the reservation: adrp x0, G; add x0, x0, #g; bl REL; b F (the first such words after it)
        let r = (p + 8..(p + 0x1_0000).min(self.text_end - 16))
            .step_by(4)
            .find(|&a| self.addr(a, 0).is_some() && self.bl_to(a + 8).is_some() && self.b_to(a + 12).is_some())?;
        let (g, rel, f) = (self.addr(r, 0)?, self.bl_to(r + 8)?, self.b_to(r + 12)?);
        // tbz wK, #0, P: the guard's fast check falls through to F
        let w = self.word(f - 4).filter(|w| w & 0xFFF8_0000 == 0x3600_0000)?;
        let (k, pa) = (w & 31, to(f - 4, w, 14, 5));
        // adrp xG; add; ldarb wK, [xG]; adrp xO; add; tbz, or the object's adrp and add first
        let (xg, xo, o) = [(f - 24, f - 16, f - 12), (f - 16, f - 8, f - 24)].into_iter().find_map(|(ga, la, oa)| {
            let (xg, xo) = (self.word(ga)? & 31, self.word(oa)? & 31);
            let o = self.addr(oa, xo)?;
            (self.addr(ga, xg) == Some(g) && self.word(la)? == 0x08DF_FC00 | xg << 5 | k).then_some((xg, xo, o))
        })?;
        if !(19..=28).contains(&xo) || xo == xg || xo == k {
            return None;
        }
        // the acquire: adrp x0, G; add x0, x0, #g; bl ACQ; adrp xO, O; add xO, xO, #o; cbz w0, F; the construction from S on
        let (acq, s, cbz) = (self.bl_to(pa + 8)?, pa + 24, self.word(pa + 20)?);
        if self.addr(pa, 0) != Some(g)
            || acq == rel
            || self.addr(pa + 12, xo) != Some(o)
            || cbz & 0xFF00_001F != 0x3400_0000
            || to(pa + 20, cbz, 19, 5) != f
            || !(s < p && p < r)
            || self.targeted(s)
        {
            return None;
        }
        // the construction's first store: the vtable V into [xO] (adrp xV; add; at most four words that only compute; str xV, [xO])
        let xv = self.word(s)? & 31;
        let v = self.addr(s, xv)?;
        if xv == xo || xv == 31 {
            return None;
        }
        let at = (s + 8..s + 28).step_by(4).find(|&a| self.word(a) == Some(0xF900_0000 | xo << 5 | xv))?;
        if !(s + 8..at).step_by(4).all(|a| self.plain(a, [xv, xo])) {
            return None;
        }
        // V: an address point with offset to top 0 and exactly NSLOT slots of code, slot 0 the destructor that stores V into [x0],
        // slot 14 IsInternallyThreadSafe (mov w0, #1; ret)
        if v % 8 != 0 || o % 8 != 0 || v - 16 < self.ro_off || o < self.data_off || self.q(v - 16) != Some(0) || self.q(v + 8 * NSLOT) != Some(0) {
            return None;
        }
        let slots: Vec<i64> = (0..NSLOT)
            .map(|n| self.q(v + 8 * n).filter(|&x| x != 0 && x % 4 == 0 && x < self.text_end as u64).map(|x| x as i64))
            .collect::<Option<_>>()?;
        if (self.word(slots[14]), self.word(slots[14] + 4)) != (Some(0x5280_0020), Some(RET))
            || !(0..31).any(|d| self.addr(slots[0], d) == Some(v) && self.word(slots[0] + 8) == Some(0xF900_0000 | d))
        {
            return None;
        }
        // the slots the host replaces are the allocator's own functions: each its own, and none a stub, a branch or an undecodable word
        let own = HOST_SLOTS.map(|n| slots[n]);
        if own.iter().collect::<HashSet<_>>().len() != own.len() || !own.iter().all(|&x| self.real(x)) {
            return None;
        }
        // F: ldr xT, [xO]; adrp xA; str xO, [xA, #gm] (GMalloc); ldr xT, [xT, #0x70] (slot 14); mov x0, xO; blr xT
        let f_words = [0, 4, 8, 12, 16, 20].map(|d| self.word(f + d).unwrap_or(0));
        let (t, a) = (f_words[0] & 31, f_words[1] & 31);
        if f_words[0] != 0xF940_0000 | xo << 5 | t
            || !is_adrp(f_words[1], Some(a))
            || f_words[2] & 0xFFC0_03FF != 0xF900_0000 | a << 5 | xo
            || t == a
            || t == xo
            || a == xo
            || f_words[3] != 0xF940_0000 | 14 << 10 | t << 5 | t
            || f_words[4] != 0xAA00_03E0 | xo << 16
            || f_words[5] != 0xD63F_0000 | t << 5
        {
            return None;
        }
        let word = 0x1400_0000 | ((r - s) >> 2) as u32 & 0x3FF_FFFF;
        Some(Setup { cut: s as usize, word, object: o as usize, vtable: v as usize, release: r as usize })
    }
}

fn flows(groups: &[u8]) -> bool {
    groups.iter().any(|g| [GRP_JUMP, GRP_CALL, GRP_RET, GRP_INT].contains(g))
}

/// Every UE3 GMalloc setup that is proven, by offset; the caller cuts only when there is exactly one.
pub fn sites(img: &[u8], text_end: usize, ro_off: usize, data_off: usize) -> Vec<Setup> {
    let word = |a: usize| u32::from_le_bytes(img[a..a + 4].try_into().unwrap());
    let mut pools: Vec<(u32, usize)> = (0..text_end.saturating_sub(7))
        .step_by(4)
        .filter(|&a| word(a) & !31 == POOLS.0 && word(a) & 31 != 31 && word(a + 4) == POOLS.1 | word(a) & 31)
        .map(|a| (word(a) & 31, a))
        .collect();
    if pools.is_empty() {
        return Vec::new();
    }
    pools.sort_unstable(); // by register, then by offset, as the Python asks for them
    let f = Finder { img, text_end: text_end as i64, ro_off: ro_off as i64, data_off: data_off as i64, relocated: got_values(img) };
    let mut found = BTreeMap::new();
    for (_, p) in pools {
        // the reservation: the size in xN, a call within eight words
        if (0..8).any(|j| f.bl_to(p as i64 + 8 + 4 * j).is_some())
            && let Some(c) = f.site(p as i64)
        {
            found.insert(c.cut, c);
        }
    }
    found.into_values().collect()
}

/// What a `[RED]` line says for `found` setups proven and `changed` cut, when the profile names the rule (`named`) with its row's
/// count (`want`); None when nothing is wrong.
pub fn red(changed: usize, found: usize, named: bool, want: Option<usize>) -> Option<String> {
    let least = want.filter(|&w| w != 0).unwrap_or(1);
    if found > 1 {
        Some(format!("{found} GMalloc setups have the shape: none cut"))
    } else if named && changed < least {
        Some(if changed != 0 || found != 0 {
            format!("the profile asks for {least} GMalloc setup cut, {changed} cut")
        } else {
            "no GMalloc setup has the shape it knows: none cut".into()
        })
    } else {
        None
    }
}
