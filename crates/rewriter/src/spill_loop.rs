// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A stack store inside an exclusive loop (`patch_nso.py` `spill_loop_sites`, `site_spill_loop`).
//!
//! `ldaxr x9,[x8]; str x9,[sp,#0xa0]; stlxr w9,xzr,[x8]; cbnz w9`: the compiler spilled a register between an exclusive load and its
//! store-exclusive. The architecture promises that such a loop ends only when no memory access stands between the two: the core may
//! drop its reservation at the store. The Switch's Cortex-A57 keeps it, the Snapdragon 8 Elite's cores do not, so the
//! store-exclusive fails every time and the thread spins for good (Pokemon Legends: Arceus). The loop runs from a copy that has its
//! stack stores after it.

use crate::asm::{enc_b, enc_ldur, enc_movz_w, enc_stur};

/// Words between the exclusive load and the store-exclusive.
const MAX: usize = 8;
const SP: u32 = 31;

/// `cbnz w<r>` to the word `back` words before it.
fn cbnz(r: u32, back: u32) -> u32 {
    0x3500_0000 | (0x8_0000 - back) << 5 | r
}

/// The registers a store of general registers at a fixed offset from `sp` or `x29` reads (`stp`, `str`, `stur`, their byte and half forms).
fn stack_store(w: u32) -> Option<u32> {
    let (rd, base) = (w & 31, w >> 5 & 31);
    let pair = w & 0x7FC0_0000 == 0x2900_0000;
    let one = w & 0x3FC0_0000 == 0x3900_0000 || w & 0x3FE0_0C00 == 0x3800_0000;
    let second = if pair { 1 << (w >> 10 & 31) } else { 0 };
    ((pair || one) && matches!(base, 29 | SP)).then_some(1 << rd | 1 << base | second)
}

/// Whether `w` is register arithmetic: "data processing (register)" and "(immediate)", without adr / adrp, the memory tagging forms and
/// what writes `sp`.
fn arithmetic(w: u32) -> bool {
    let register = w & 0x0E00_0000 == 0x0A00_0000;
    let immediate = w & 0x1C00_0000 == 0x1000_0000 && w & 0x1F00_0000 != 0x1000_0000 && w & 0x1F80_0000 != 0x1180_0000;
    let to_sp = w & 31 == SP
        && (w & 0x3F00_0000 == 0x1100_0000 || w & 0x3FE0_0000 == 0x0B20_0000 || (w & 0x1F80_0000 == 0x1200_0000 && w >> 29 & 3 != 3));
    (register || immediate) && !to_sp
}

/// The words of the loop that begins with `words`: up to its `cbnz`. None: it is no such loop. Between its exclusive load and its
/// store-exclusive are only stack stores, at least one, and arithmetic that leaves alone the loop's address and every register an
/// earlier store reads.
fn length(words: impl Iterator<Item = u32>) -> Option<usize> {
    let mut words = words.enumerate();
    let (_, load) = words.next()?;
    if load & 0x3FFF_7C00 != 0x085F_7C00 {
        return None;
    }
    let address = load >> 5 & 31;
    let mut stored = 0u32;
    while let Some((at, w)) = words.next().filter(|&(at, _)| at <= MAX + 1) {
        let rd = w & 31;
        if let Some(read) = stack_store(w) {
            stored |= read;
        } else if w & 0x3FE0_7C00 == 0x0800_7C00 {
            let status = w >> 16 & 31;
            let (_, back) = words.next()?;
            let same = w >> 30 == load >> 30 && w >> 5 & 31 == address && back & !0x8000_0000 == cbnz(status, at as u32 + 1);
            return (stored != 0 && same && ![rd, address, 31].contains(&status)).then_some(at + 2);
        } else if !arithmetic(w) || rd == address || (rd != 31 && stored >> rd & 1 != 0) {
            return None;
        }
    }
    None
}

/// The (start, end) of the loops in `ranges`.
pub fn sites(img: &[u8], ranges: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let mut out = Vec::new();
    for &(s, e) in ranges {
        for o in (s..e).step_by(4) {
            // (the last byte of an exclusive load of any size)
            if img[o + 3] & 0x3F == 0x08
                && let Some(n) = length(img[o..e].chunks_exact(4).map(word))
            {
                out.push((o, o + 4 * n));
            }
        }
    }
    out
}

/// The copy at `start` of the loop `words`, which ends at `end`: the loop without its stack stores, with the store-exclusive's status in
/// `scratch`, a register the loop does not use (a store may be of the register the status overwrites), then the stores in their order,
/// and 0 in the status register, as the last store-exclusive left it.
pub fn copy(words: &[u32], scratch: u32, start: i64, end: i64) -> Result<Vec<u32>, String> {
    let (excl, inner) = (words[words.len() - 2], &words[..words.len() - 2]);
    let mut out = vec![enc_stur(scratch, SP, -16)];
    out.extend(inner.iter().filter(|&&w| stack_store(w).is_none()));
    out.push(excl & !(31 << 16) | scratch << 16);
    out.push(cbnz(scratch, out.len() as u32 - 1));
    out.push(enc_ldur(scratch, SP, -16));
    out.extend(inner.iter().filter(|&&w| stack_store(w).is_some()));
    out.push(enc_movz_w(excl >> 16 & 31, 0, 0));
    out.push(enc_b(start + 4 * out.len() as i64, end)?);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LDAXR: u32 = 0xC85F_FD09; // ldaxr x9,[x8]
    const SPILL: u32 = 0xF900_53E9; // str x9,[sp,#0xa0]
    const STLXR: u32 = 0xC809_FD1F; // stlxr w9,xzr,[x8]

    fn find(words: &[u32]) -> Vec<(usize, usize)> {
        let img: Vec<u8> = [0xD503_201F].iter().chain(words).flat_map(|w| w.to_le_bytes()).collect();
        sites(&img, &[(0, img.len())])
    }

    #[test]
    fn a_loop_with_a_stack_store_is_found() {
        assert_eq!(find(&[LDAXR, SPILL, STLXR, cbnz(9, 3)]), [(4, 20)]);
        // ldxr w9,[x8]; add w10,w9,#1; stp w9,w10,[sp,#0x20]; stur w10,[x29,#-8]; stxr w11,w10,[x8]; cbnz w11
        let count = [0x885F_7D09, 0x1100_052A, 0x2904_2BE9, 0xB81F_83AA, 0x880B_7D0A, 0x35FF_FF6B];
        assert_eq!(find(&count), [(4, 28)]);
        // eight words between the two, and nine
        let long = |n: usize| [vec![LDAXR], vec![SPILL; n], vec![STLXR, cbnz(9, n as u32 + 2)]].concat();
        assert_eq!((find(&long(8)).len(), find(&long(9)).len()), (1, 0));
    }

    #[test]
    fn other_loops_are_left_alone() {
        for (why, words) in [
            ("no store", vec![LDAXR, STLXR, cbnz(9, 2)]),
            ("a load", vec![LDAXR, SPILL, 0xF940_53EA, STLXR, cbnz(9, 4)]),
            ("a store elsewhere", vec![LDAXR, 0xF900_0269, STLXR, cbnz(9, 3)]),
            ("a vector store", vec![LDAXR, 0xFD00_53E9, STLXR, cbnz(9, 3)]),
            ("a branch out", vec![LDAXR, SPILL, 0xB400_0069, STLXR, cbnz(9, 4)]),
            ("a call", vec![LDAXR, SPILL, 0x9400_0002, STLXR, cbnz(9, 4)]),
            ("the stored register changes", vec![LDAXR, SPILL, 0x9100_0529, STLXR, cbnz(9, 4)]),
            ("the address changes", vec![LDAXR, SPILL, 0x9100_0508, STLXR, cbnz(9, 4)]),
            ("sp changes", vec![LDAXR, SPILL, 0x9100_43FF, STLXR, cbnz(9, 4)]),
            ("another address", vec![LDAXR, SPILL, 0xC809_FD5F, cbnz(9, 3)]),
            ("another size", vec![LDAXR, SPILL, 0x8809_FD1F, cbnz(9, 3)]),
            ("no retry", vec![LDAXR, SPILL, STLXR, 0xD503_201F]),
            ("a retry elsewhere", vec![LDAXR, SPILL, STLXR, cbnz(9, 2)]),
            ("a cut one", vec![LDAXR, SPILL, STLXR]),
        ] {
            assert_eq!(find(&words), [], "{why}");
        }
    }

    #[test]
    fn the_copy_stores_after_the_loop() {
        let words = [LDAXR, SPILL, STLXR, cbnz(9, 3)];
        // stur x10,[sp,#-16]; ldaxr x9,[x8]; stlxr w10,xzr,[x8]; cbnz w10,<ldaxr>; ldur x10,[sp,#-16]; str x9,[sp,#0xa0]; mov w9,#0; b <after the loop>
        let want = [0xF81F_03EA, LDAXR, 0xC80A_FD1F, 0x35FF_FFCA, 0xF85F_03EA, SPILL, 0x5280_0009, 0x17FF_FC3D];
        assert_eq!(copy(&words, 10, 0x1000, 0x110).unwrap(), want);
    }
}
