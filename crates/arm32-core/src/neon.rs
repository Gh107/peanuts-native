// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Advanced SIMD semantics on whole registers, by the ARM pseudocode (ARMv7-A/R A8, ARMv8-A AArch32): what the
//! interpreter runs for [`Op::Neon`](crate::ir::Op::Neon) and the other vector ops, and the reference that codegen
//! is compared against.
//!
//! Lanes are little-endian: lane `i` of `size` bits is bits `i × size` up. A saturating operation that saturates sets
//! `qc` (FPSCR.QC, spec §4.6).
//!
//! This stage holds the integer and bitwise operations of the three-register same-length form. [`supported`] says
//! which operations and shapes [`eval`] holds; lowering sends the rest to the fallback.

use crate::decode::{VElem, VKind, VOp};
use crate::ir::VForm;

/// Whether [`eval`] holds `op` on `elem` in `form`.
pub fn supported(op: VOp, elem: VElem, form: VForm) -> bool {
    use VOp::*;
    let VForm::Same { q } = form else {
        return false;
    };
    if elem.kind == VKind::Float {
        return false;
    }
    match op {
        Pmax | Pmin | Padd => !q,
        Add | Sub | Hadd | Rhadd | Hsub | Qadd | Qsub | Abd | Aba | Max | Min | Mul | Mla | Mls
        | Qdmulh | Qrdmulh | Ceq | Cge | Cgt | Tst | Shl | Rshl | Qshl | Qrshl | And | Bic
        | Orr | Orn | Eor | Bsl | Bit | Bif => true,
        _ => false,
    }
}

/// The result of `op` on `elem` in `form`, from `a` (the decoder's `n`), `b` (`m`) and `acc` (the destination's old
/// value), or `None` where [`supported`] is false. A V64 operand or result is the low 64 bits.
pub fn eval(
    op: VOp,
    elem: VElem,
    form: VForm,
    a: u128,
    b: u128,
    acc: u128,
    qc: &mut bool,
) -> Option<u128> {
    use VOp::*;
    if !supported(op, elem, form) {
        return None;
    }
    let VForm::Same { q } = form else {
        return None;
    };
    let width = if q { 128 } else { 64 };
    let mask = if q { u128::MAX } else { u128::from(u64::MAX) };
    let (a, b, acc) = (a & mask, b & mask, acc & mask);
    // the bitwise operations work on the whole register
    let whole = match op {
        And => Some(a & b),
        Bic => Some(a & !b),
        Orr => Some(a | b),
        Orn => Some(a | !b),
        Eor => Some(a ^ b),
        Bsl => Some((acc & a) | (!acc & b)),
        Bit => Some((a & b) | (acc & !b)),
        Bif => Some((acc & b) | (a & !b)),
        _ => None,
    };
    if let Some(r) = whole {
        return Some(r & mask);
    }
    let size = u32::from(elem.size);
    let n = width / size;
    let signed = elem.kind == VKind::Signed;
    let lane = |x: u128, i: u32| ext(get(x, size, i), size, signed);
    if matches!(op, Pmax | Pmin | Padd) {
        // pairs of `a`, then pairs of `b`
        let mut r = 0;
        for i in 0..n {
            let (src, j) = if i < n / 2 {
                (a, 2 * i)
            } else {
                (b, 2 * (i - n / 2))
            };
            let (x, y) = (lane(src, j), lane(src, j + 1));
            let v = match op {
                Pmax => x.max(y),
                Pmin => x.min(y),
                _ => x + y,
            };
            r = put(r, size, i, v as u128);
        }
        return Some(r);
    }
    let mut r = 0;
    for i in 0..n {
        let (x, y, d) = (lane(a, i), lane(b, i), lane(acc, i));
        let v: i128 = match op {
            Add => x + y,
            Sub => x - y,
            Hadd => (x + y) >> 1,
            Rhadd => (x + y + 1) >> 1,
            Hsub => (x - y) >> 1,
            Qadd => sat(x + y, size, signed, qc),
            Qsub => sat(x - y, size, signed, qc),
            Abd => (x - y).abs(),
            Aba => d + (x - y).abs(),
            Max => x.max(y),
            Min => x.min(y),
            Mul if elem.kind == VKind::Poly => i128::from(poly_mul8(x as u8, y as u8)),
            Mul => x.wrapping_mul(y),
            Mla => d.wrapping_add(x.wrapping_mul(y)),
            Mls => d.wrapping_sub(x.wrapping_mul(y)),
            Qdmulh => sat((2 * x * y) >> size, size, true, qc),
            Qrdmulh => sat((2 * x * y + (1 << (size - 1))) >> size, size, true, qc),
            Ceq => -i128::from(get(a, size, i) == get(b, size, i)),
            Cge => -i128::from(x >= y),
            Cgt => -i128::from(x > y),
            Tst => -i128::from(get(a, size, i) & get(b, size, i) != 0),
            // `VSHL Dd, Dm, Dn`: the value is `m` (`b`), the signed shift amount the low byte of `n` (`a`)
            Shl | Rshl | Qshl | Qrshl => {
                let shift = i32::from(get(a, size, i) as u8 as i8);
                let round = matches!(op, Rshl | Qrshl);
                let saturate = matches!(op, Qshl | Qrshl);
                shift_by(y, shift, size, signed, round, saturate, qc)
            }
            _ => return None,
        };
        r = put(r, size, i, v as u128);
    }
    Some(r)
}

/// The `size`-bit lane `i` of `x`.
pub const fn get(x: u128, size: u32, i: u32) -> u64 {
    let v = x >> (i * size);
    if size == 64 {
        v as u64
    } else {
        (v as u64) & ((1 << size) - 1)
    }
}

/// `x` with the `size`-bit lane `i` set to the low bits of `v`.
pub const fn put(x: u128, size: u32, i: u32, v: u128) -> u128 {
    let m = if size == 64 {
        u64::MAX as u128
    } else {
        (1u128 << size) - 1
    };
    (x & !(m << (i * size))) | ((v & m) << (i * size))
}

/// `v` (the low `size` bits) replicated to every `size`-bit lane of 128 bits.
pub const fn dup(v: u64, size: u32) -> u128 {
    let mut r = 0;
    let mut i = 0;
    while i < 128 / size {
        r = put(r, size, i, v as u128);
        i += 1;
    }
    r
}

/// `x`'s low `size` bits as a signed or unsigned integer.
const fn ext(x: u64, size: u32, signed: bool) -> i128 {
    if signed {
        ((x << (64 - size)) as i64 >> (64 - size)) as i128
    } else {
        x as i128
    }
}

/// `SignedSatQ`/`UnsignedSatQ`: `v` saturated to `size` bits, setting `qc` if it saturates.
fn sat(v: i128, size: u32, signed: bool, qc: &mut bool) -> i128 {
    let (lo, hi) = if signed {
        (-(1i128 << (size - 1)), (1i128 << (size - 1)) - 1)
    } else {
        (0, (1i128 << size) - 1)
    };
    if v < lo || v > hi {
        *qc = true;
    }
    v.clamp(lo, hi)
}

/// `VSHL`/`VRSHL`/`VQSHL`/`VQRSHL` (register) of the lane value `v` by the signed `shift`: left if positive, right if
/// negative, rounding the right shifts with `round` and saturating the left ones with `saturate`.
fn shift_by(
    v: i128,
    shift: i32,
    size: u32,
    signed: bool,
    round: bool,
    saturate: bool,
    qc: &mut bool,
) -> i128 {
    if shift >= 0 {
        let s = shift as u32;
        if s >= size {
            // every bit leaves the lane: 0, or saturation unless the value is 0
            return if saturate && v != 0 {
                sat(v.signum() << 64, size, signed, qc)
            } else {
                0
            };
        }
        // |v| < 2^64 and s < 64, so the exact product fits
        let exact = v << s;
        if saturate {
            sat(exact, size, signed, qc)
        } else {
            exact
        }
    } else {
        // |v| < 2^64, so a right shift past 100 gives the same as 100
        let s = (-shift).min(100) as u32;
        let r = if round {
            (v + (1i128 << (s - 1))) >> s
        } else {
            v >> s
        };
        if saturate {
            sat(r, size, signed, qc)
        } else {
            r
        }
    }
}

/// `PolynomialMult` of two bytes, keeping the low 8 bits (`VMUL.P8`).
const fn poly_mul8(x: u8, y: u8) -> u8 {
    let mut r = 0u8;
    let mut i = 0;
    while i < 8 {
        if (y >> i) & 1 != 0 {
            r ^= x << i;
        }
        i += 1;
    }
    r
}

/// `VEXT`: the `width`-bit result from byte `imm4` of `m:n`.
pub const fn ext_bytes(n: u128, m: u128, imm4: u32, q: bool) -> u128 {
    if q {
        if imm4 == 0 {
            n
        } else {
            (n >> (8 * imm4)) | (m << (128 - 8 * imm4))
        }
    } else {
        let pair = (n & u64::MAX as u128) | ((m & u64::MAX as u128) << 64);
        (pair >> (8 * imm4)) & u64::MAX as u128
    }
}

/// `VTBL`/`VTBX`: each byte of `index` picks a byte of the `table` (little-endian, `8 × len` bytes); an index past
/// the table gives 0, or with `dst` the byte of `dst` (spec §4.6).
pub fn table_lookup(table: &[u64], index: u64, dst: Option<u64>) -> u64 {
    let mut r = 0u64;
    for i in 0..8 {
        let idx = ((index >> (8 * i)) & 0xFF) as usize;
        let byte = if idx < 8 * table.len() {
            (table[idx / 8] >> (8 * (idx % 8))) & 0xFF
        } else {
            dst.map_or(0, |d| (d >> (8 * i)) & 0xFF)
        };
        r |= byte << (8 * i);
    }
    r
}
