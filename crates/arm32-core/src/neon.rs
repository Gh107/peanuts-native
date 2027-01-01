// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Advanced SIMD semantics on whole registers, by the ARM pseudocode (ARMv7-A/R A8, ARMv8-A AArch32): what the
//! interpreter runs for [`Op::Neon`](crate::ir::Op::Neon) and the other vector ops, and the reference that codegen
//! is compared against.
//!
//! Lanes are little-endian: lane `i` of `size` bits is bits `i × size` up. A saturating operation that saturates sets
//! FPSCR.QC. Floating point runs in the ARM standard FPSCR mode (default NaN, flush to zero, round to nearest; AHP
//! kept) and raises the FPSCR's cumulative flags (arm32.md §4.6).
//!
//! This module holds the non-crypto Advanced SIMD forms: three-register same-length (integer, bitwise and f32),
//! three-register different-length (long, wide and narrow, except `VMULL.P64`), by-scalar (via duplicated operand in
//! `lower.rs`), immediate shifts (same-length, narrowing and lengthening, plus `VMOVL` and max-shift `VSHLL`),
//! two-register misc (integer and f32), narrowing moves, pair permutes (`VTRN`, `VUZP`, `VZIP`), fixed-point `VCVT`,
//! and `VCVT` between f32 and f16. [`supported`] says which operations and shapes [`eval`] holds; lowering sends the
//! crypto forms and `VMULL.P64` to the fallback.

use crate::decode::{FpRounding, VDiff, VElem, VKind, VOp};
use crate::fp::{self, Format, Fp, Rounding};
use crate::ir::VForm;

/// FPSCR.QC.
const QC: u32 = 1 << 27;

/// The ARM `StandardFPSCRValue` for Advanced SIMD: DN, FZ and round to nearest, with FPSCR.AHP kept.
pub const fn standard_fpscr(fpscr: u32) -> u32 {
    (fpscr & (1 << 26)) | (1 << 25) | (1 << 24)
}

/// Returns `(needs_b, needs_acc)` for a supported [`Op::Neon`](crate::ir::Op::Neon) operation.
pub const fn operand_shape(op: VOp, form: VForm) -> (bool, bool) {
    use VOp::*;
    match form {
        VForm::Same { .. } => {
            let unary = matches!(
                op,
                Abs | Neg
                    | CeqZ
                    | CgeZ
                    | CgtZ
                    | CleZ
                    | CltZ
                    | Recpe
                    | Rsqrte
                    | FloatToInt { .. }
                    | IntToFloat { .. }
                    | Rint { .. }
                    | Rev64
                    | Rev32
                    | Rev16
                    | Cls
                    | Clz
                    | Cnt
                    | Mvn
                    | Paddl
                    | Padal
                    | Qabs
                    | Qneg
            );
            let acc = matches!(op, Aba | Mla | Mls | Bsl | Bit | Bif | Fma | Fms | Padal);
            (!unary, acc)
        }
        VForm::Imm { .. } => (false, matches!(op, Sra | Rsra | Sri | Sli)),
        VForm::ImmNarrow { .. } | VForm::ImmLong { .. } | VForm::Narrow | VForm::Long => {
            (false, false)
        }
        VForm::Pair { .. } => (true, false),
        VForm::Diff(_) => (true, matches!(op, Abal | Mlal | Mlsl | Qdmlal | Qdmlsl)),
    }
}

/// Whether [`eval`] holds `op` on `elem` in `form`.
pub fn supported(op: VOp, elem: VElem, form: VForm) -> bool {
    use VOp::*;
    let int_8_64 = matches!(elem.size, 8 | 16 | 32 | 64);
    let int_8_32 = matches!(elem.size, 8 | 16 | 32);
    let int_16_64 = matches!(elem.size, 16 | 32 | 64);
    let signed_or_unsigned = matches!(elem.kind, VKind::Signed | VKind::Unsigned);
    match form {
        VForm::Imm { amount, .. } => {
            if elem.kind == VKind::Float {
                return matches!(op, FloatToFixed { .. } | FixedToFloat { .. })
                    && elem.size == 32
                    && (1..=32).contains(&amount);
            }
            if !int_8_64 {
                return false;
            }
            match op {
                Shr | Sra | Rshr | Rsra => signed_or_unsigned && (1..=elem.size).contains(&amount),
                Sri => elem.kind == VKind::Int && (1..=elem.size).contains(&amount),
                Shl | Sli => elem.kind == VKind::Int && amount < elem.size,
                Qshl => signed_or_unsigned && amount < elem.size,
                Qshlu => elem.kind == VKind::Signed && amount < elem.size,
                _ => false,
            }
        }
        VForm::ImmNarrow { amount } => {
            if !int_16_64 || !(1..=(elem.size / 2)).contains(&amount) {
                return false;
            }
            match op {
                Shrn | Rshrn => elem.kind == VKind::Int,
                Qshrn | Qrshrn => signed_or_unsigned,
                Qshrun | Qrshrun => elem.kind == VKind::Signed,
                _ => false,
            }
        }
        VForm::ImmLong { amount } => {
            if !int_8_32 {
                return false;
            }
            match op {
                Movl => signed_or_unsigned && amount == 0,
                Shll => {
                    (signed_or_unsigned && (1..elem.size).contains(&amount))
                        || (elem.kind == VKind::Int && amount == elem.size)
                }
                _ => false,
            }
        }
        VForm::Diff(VDiff::Long) => match op {
            Addl | Subl | Abdl | Abal | Mlal | Mlsl => signed_or_unsigned && int_8_32,
            // VMULL.P64 belongs to the crypto extension and stays on the fallback.
            Mull => {
                (signed_or_unsigned && int_8_32) || (elem.kind == VKind::Poly && elem.size == 8)
            }
            Qdmull | Qdmlal | Qdmlsl => elem.kind == VKind::Signed && matches!(elem.size, 16 | 32),
            _ => false,
        },
        VForm::Diff(VDiff::Wide) => matches!(op, Addw | Subw) && signed_or_unsigned && int_8_32,
        VForm::Diff(VDiff::Narrow) => {
            matches!(op, Addhn | Raddhn | Subhn | Rsubhn) && elem.kind == VKind::Int && int_16_64
        }
        VForm::Narrow => match op {
            Movn => elem.kind == VKind::Int && int_16_64,
            Qmovn => signed_or_unsigned && int_16_64,
            Qmovun => elem.kind == VKind::Signed && int_16_64,
            F32ToF16 => elem.kind == VKind::Float && elem.size == 16,
            _ => false,
        },
        VForm::Long => matches!(op, F16ToF32) && elem.kind == VKind::Float && elem.size == 16,
        VForm::Pair { q, .. } => match op {
            Trn => elem.kind == VKind::Int && int_8_32,
            Uzp | Zip => elem.kind == VKind::Int && int_8_32 && (q || elem.size != 32),
            _ => false,
        },
        VForm::Same { q } => {
            if matches!(op, And | Bic | Orr | Orn | Eor | Bsl | Bit | Bif | Mvn) {
                return elem.kind != VKind::Float && int_8_64;
            }
            if elem.kind == VKind::Float || matches!(op, Recpe | Rsqrte) {
                return elem.size == 32
                    && (elem.kind == VKind::Float
                        || (matches!(op, Recpe | Rsqrte) && elem.kind == VKind::Unsigned))
                    && match op {
                        Pmax | Pmin | Padd => !q,
                        Add
                        | Sub
                        | Abd
                        | Mul
                        | Mla
                        | Mls
                        | Fma
                        | Fms
                        | Max
                        | Min
                        | MaxNm
                        | MinNm
                        | Ceq
                        | Cge
                        | Cgt
                        | Acge
                        | Acgt
                        | Recps
                        | Rsqrts
                        | Abs
                        | Neg
                        | CeqZ
                        | CgeZ
                        | CgtZ
                        | CleZ
                        | CltZ
                        | Recpe
                        | Rsqrte
                        | FloatToInt { .. }
                        | IntToFloat { .. }
                        | Rint { .. } => true,
                        _ => false,
                    };
            }
            match op {
                Add | Sub | Qadd | Qsub | Shl | Rshl | Qshl | Qrshl => {
                    elem.kind != VKind::Poly && int_8_64
                }
                Qdmulh | Qrdmulh => elem.kind == VKind::Signed && matches!(elem.size, 16 | 32),
                Mul => {
                    (elem.kind == VKind::Poly && elem.size == 8)
                        || (matches!(elem.kind, VKind::Int | VKind::Signed | VKind::Unsigned)
                            && int_8_32)
                }
                Pmax | Pmin | Padd => !q && elem.kind != VKind::Poly && int_8_32,
                Hadd | Rhadd | Hsub | Abd | Aba | Max | Min | Mla | Mls | Ceq | Cge | Cgt | Tst => {
                    elem.kind != VKind::Poly && int_8_32
                }
                Rev64 | Clz | CeqZ => elem.kind == VKind::Int && int_8_32,
                Rev32 => elem.kind == VKind::Int && matches!(elem.size, 8 | 16),
                Rev16 | Cnt => elem.kind == VKind::Int && elem.size == 8,
                Paddl | Padal => signed_or_unsigned && int_8_32,
                Cls | Abs | Neg | Qabs | Qneg | CgtZ | CgeZ | CleZ | CltZ => {
                    elem.kind == VKind::Signed && int_8_32
                }
                _ => false,
            }
        }
    }
}

/// The result of `op` on `elem` in `form`, from `a` (the decoder's `n`, or `m` in a two-register form), `b` (`m`) and
/// `acc` (the destination's old value), or `None` where [`supported`] is false. A V64 operand or result is the low
/// 64 bits. `fpscr` gives AHP and takes QC and the cumulative flags.
pub fn eval(
    op: VOp,
    elem: VElem,
    form: VForm,
    a: u128,
    b: u128,
    acc: u128,
    fpscr: &mut u32,
) -> Option<u128> {
    use VOp::*;
    if !supported(op, elem, form) {
        return None;
    }
    let mut qc = false;
    let r = match form {
        VForm::Same { q } => {
            if elem.kind == VKind::Float || matches!(op, Recpe | Rsqrte) {
                let mut fp = Fp::new(standard_fpscr(*fpscr));
                let r = float(&mut fp, op, elem, q, 0, a, b, acc);
                *fpscr |= fp.flags;
                return r;
            }
            integer(op, elem, q, a, b, acc, &mut qc)
        }
        VForm::Imm { q, amount } => {
            if elem.kind == VKind::Float {
                let mut fp = Fp::new(standard_fpscr(*fpscr));
                let r = float(&mut fp, op, elem, q, u32::from(amount), a, b, acc);
                *fpscr |= fp.flags;
                return r;
            }
            shift_imm(op, elem, q, u32::from(amount), a, acc, &mut qc)
        }
        VForm::ImmNarrow { amount } => shift_narrow(op, elem, u32::from(amount), a, &mut qc),
        VForm::ImmLong { amount } => shift_long(op, elem, u32::from(amount), a),
        VForm::Narrow => {
            if op == F32ToF16 {
                let mut fp = Fp::new(standard_fpscr(*fpscr));
                let mut r = 0;
                for i in 0..4 {
                    let v = fp.convert(Format::F32, Format::F16, get(a, 32, i));
                    r = put(r, 16, i, u128::from(v));
                }
                *fpscr |= fp.flags;
                return Some(r);
            }
            narrow_move(op, elem, a, &mut qc)
        }
        VForm::Long => {
            let mut fp = Fp::new(standard_fpscr(*fpscr));
            let mut r = 0;
            for i in 0..4 {
                let v = fp.convert(Format::F16, Format::F32, get(a, 16, i));
                r = put(r, 32, i, u128::from(v));
            }
            *fpscr |= fp.flags;
            return Some(r);
        }
        VForm::Pair { q, high } => pair_permute(op, elem, q, high, a, b),
        VForm::Diff(shape) => diff(op, elem, shape, a, b, acc, &mut qc),
    };
    if qc {
        *fpscr |= QC;
    }
    r
}

fn integer(
    op: VOp,
    elem: VElem,
    q: bool,
    a: u128,
    b: u128,
    acc: u128,
    qc: &mut bool,
) -> Option<u128> {
    use VOp::*;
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
        Mvn => Some(!a),
        _ => None,
    };
    if let Some(r) = whole {
        return Some(r & mask);
    }
    let size = u32::from(elem.size);
    let n = width / size;
    let signed = elem.kind == VKind::Signed;
    let lane = |x: u128, i: u32| ext(get(x, size, i), size, signed);
    if matches!(op, Rev64 | Rev32 | Rev16) {
        let chunk = match op {
            Rev64 => 64,
            Rev32 => 32,
            _ => 16,
        };
        let per = chunk / size;
        let mut r = 0;
        for i in 0..n {
            let base = (i / per) * per;
            let j = base + (per - 1 - (i % per));
            r = put(r, size, i, u128::from(get(a, size, j)));
        }
        return Some(r);
    }
    if matches!(op, Paddl | Padal) {
        let out_size = 2 * size;
        let n_out = width / out_size;
        let mut r = 0;
        for i in 0..n_out {
            let sum = lane(a, 2 * i) + lane(a, 2 * i + 1);
            let v = if op == Padal {
                ext(get(acc, out_size, i), out_size, signed).wrapping_add(sum)
            } else {
                sum
            };
            r = put(r, out_size, i, v as u128);
        }
        return Some(r);
    }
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
            Cls => {
                let mut u = get(a, size, i);
                if (u >> (size - 1)) & 1 != 0 {
                    u = (!u) & ((1u64 << size) - 1);
                }
                i128::from((u << (64 - size)).leading_zeros().min(size) - 1)
            }
            Clz => i128::from((get(a, size, i) << (64 - size)).leading_zeros().min(size)),
            Cnt => i128::from(get(a, 8, i).count_ones()),
            Abs => x.abs(),
            Neg => -x,
            Qabs => sat(x.abs(), size, true, qc),
            Qneg => sat(-x, size, true, qc),
            CgtZ => -i128::from(x > 0),
            CgeZ => -i128::from(x >= 0),
            CeqZ => -i128::from(get(a, size, i) == 0),
            CleZ => -i128::from(x <= 0),
            CltZ => -i128::from(x < 0),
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

/// The f32 lanes: three-register, two-register and fixed-point forms.
#[allow(clippy::too_many_arguments)]
fn float(
    fp: &mut Fp,
    op: VOp,
    elem: VElem,
    q: bool,
    frac: u32,
    a: u128,
    b: u128,
    acc: u128,
) -> Option<u128> {
    use VOp::*;
    const F: Format = Format::F32;
    const SIGN: u64 = 1 << 31;
    let n = if q { 4 } else { 2 };
    let lane = |x: u128, i: u32| get(x, 32, i);
    let mask = |t: bool| if t { 0xFFFF_FFFF } else { 0 };
    let rounding = |fp: &Fp, r: FpRounding| match r {
        FpRounding::Fpscr => fp.mode(),
        FpRounding::Zero => Rounding::Zero,
        FpRounding::TiesAway => Rounding::TiesAway,
        FpRounding::TiesEven => Rounding::TiesEven,
        FpRounding::PlusInf => Rounding::PlusInf,
        FpRounding::MinusInf => Rounding::MinusInf,
    };
    // FPCompare's NZCV: equal 0110, less 1000, greater 0010, unordered 0011
    let eq = |c: u32| c >> 28 == 0b0110;
    let ge = |c: u32| matches!(c >> 28, 0b0110 | 0b0010);
    let gt = |c: u32| c >> 28 == 0b0010;
    if matches!(op, Pmax | Pmin | Padd) {
        // the pair of `a`, then the pair of `b`
        let mut r = 0;
        for (i, src) in [a, b].into_iter().enumerate() {
            let (x, y) = (lane(src, 0), lane(src, 1));
            let v = match op {
                Padd => fp.add(F, x, y, false),
                _ => fp.max_min(F, x, y, op == Pmax),
            };
            r = put(r, 32, i as u32, u128::from(v));
        }
        return Some(r);
    }
    let mut r = 0;
    for i in 0..n {
        let (x, y, d) = (lane(a, i), lane(b, i), lane(acc, i));
        let v: u64 = match op {
            Add => fp.add(F, x, y, false),
            Sub => fp.add(F, x, y, true),
            Abd => fp.add(F, x, y, true) & !SIGN,
            Mul => fp.mul(F, x, y),
            // VMLA/VMLS.F32 round the product, then add (arm32.md §4.6)
            Mla => {
                let p = fp.mul(F, x, y);
                fp.add(F, d, p, false)
            }
            Mls => {
                let p = fp.mul(F, x, y);
                fp.add(F, d, p, true)
            }
            Fma => fp.mul_add(F, d, x, y),
            Fms => fp.mul_add(F, d, x ^ SIGN, y),
            Max => fp.max_min(F, x, y, true),
            Min => fp.max_min(F, x, y, false),
            MaxNm => fp.max_min_num(F, x, y, true),
            MinNm => fp.max_min_num(F, x, y, false),
            // VCEQ is quiet; VCGE, VCGT and the absolute forms signal on any NaN
            Ceq => mask(eq(fp.compare(F, x, y, false))),
            Cge => mask(ge(fp.compare(F, x, y, true))),
            Cgt => mask(gt(fp.compare(F, x, y, true))),
            Acge => mask(ge(fp.compare(F, x & !SIGN, y & !SIGN, true))),
            Acgt => mask(gt(fp.compare(F, x & !SIGN, y & !SIGN, true))),
            Recps => fp.recip_step(F, x, y, false),
            Rsqrts => fp.recip_step(F, x, y, true),
            // the two-register forms: the operand is `a`
            Abs => x & !SIGN,
            Neg => x ^ SIGN,
            CeqZ => mask(eq(fp.compare(F, x, 0, false))),
            CgeZ => mask(ge(fp.compare(F, x, 0, true))),
            CgtZ => mask(gt(fp.compare(F, x, 0, true))),
            CleZ => mask(ge(fp.compare(F, 0, x, true))),
            CltZ => mask(gt(fp.compare(F, 0, x, true))),
            Recpe if elem.kind == VKind::Float => fp.recip_estimate_f32(x),
            Recpe => u64::from(fp::unsigned_recip_estimate(x as u32)),
            Rsqrte if elem.kind == VKind::Float => fp.rsqrt_estimate_f32(x),
            Rsqrte => u64::from(fp::unsigned_rsqrt_estimate(x as u32)),
            FloatToInt {
                signed,
                rounding: r,
            } => {
                let mode = rounding(fp, r);
                u64::from(fp.to_fixed(F, x, signed, 32, 0, mode))
            }
            IntToFloat { signed } => fp.from_fixed(F, x as u32, signed, 32, 0, Rounding::TiesEven),
            Rint { rounding: r, exact } => {
                let mode = rounding(fp, r);
                fp.round_int(F, x, mode, exact)
            }
            FloatToFixed { signed } => {
                u64::from(fp.to_fixed(F, x, signed, 32, frac, Rounding::Zero))
            }
            FixedToFloat { signed } => {
                fp.from_fixed(F, x as u32, signed, 32, frac, Rounding::TiesEven)
            }
            _ => return None,
        };
        r = put(r, 32, i, u128::from(v));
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

/// Narrowing moves (`VMOVN`, `VQMOVN`, `VQMOVUN`): `V128 -> V64`.
fn narrow_move(op: VOp, elem: VElem, a: u128, qc: &mut bool) -> Option<u128> {
    use VOp::*;
    let in_size = u32::from(elem.size);
    let out_size = in_size / 2;
    let n = 128 / in_size;
    let signed = elem.kind == VKind::Signed;
    let mut r = 0;
    for i in 0..n {
        let src = get(a, in_size, i);
        let v: u128 = match op {
            Movn => u128::from(src),
            Qmovn => sat(ext(src, in_size, signed), out_size, signed, qc) as u128,
            Qmovun => sat(ext(src, in_size, true), out_size, false, qc) as u128,
            _ => return None,
        };
        r = put(r, out_size, i, v);
    }
    Some(r)
}

/// One half of a two-register permute (`VTRN`, `VUZP`, `VZIP`). `a` is the old `d`, `b` is the old `m`; `!high`
/// produces the new `d` (`trn1`/`uzp1`/`zip1`), `high` produces the new `m` (`trn2`/`uzp2`/`zip2`).
fn pair_permute(op: VOp, elem: VElem, q: bool, high: bool, a: u128, b: u128) -> Option<u128> {
    use VOp::*;
    let width = if q { 128 } else { 64 };
    let size = u32::from(elem.size);
    let n = width / size;
    let half = n / 2;
    let mut r = 0;
    match op {
        Trn => {
            let off = u32::from(high);
            for p in 0..half {
                r = put(r, size, 2 * p, u128::from(get(a, size, 2 * p + off)));
                r = put(r, size, 2 * p + 1, u128::from(get(b, size, 2 * p + off)));
            }
        }
        Uzp => {
            let off = u32::from(high);
            for i in 0..n {
                let idx = 2 * i + off;
                let v = if idx < n {
                    get(a, size, idx)
                } else {
                    get(b, size, idx - n)
                };
                r = put(r, size, i, u128::from(v));
            }
        }
        Zip => {
            let base = if high { half } else { 0 };
            for p in 0..half {
                r = put(r, size, 2 * p, u128::from(get(a, size, base + p)));
                r = put(r, size, 2 * p + 1, u128::from(get(b, size, base + p)));
            }
        }
        _ => return None,
    }
    Some(r)
}

/// Same-length integer shifts by immediate (`VSHR`, `VSRA`, `VRSHR`, `VRSRA`, `VSRI`, `VSLI`, `VSHL`, `VQSHL`,
/// `VQSHLU`).
fn shift_imm(
    op: VOp,
    elem: VElem,
    q: bool,
    amount: u32,
    a: u128,
    acc: u128,
    qc: &mut bool,
) -> Option<u128> {
    use VOp::*;
    let width = if q { 128 } else { 64 };
    let mask = if q { u128::MAX } else { u128::from(u64::MAX) };
    let (a, acc) = (a & mask, acc & mask);
    let size = u32::from(elem.size);
    let n = width / size;
    let signed = elem.kind == VKind::Signed;
    let mut r = 0;
    for i in 0..n {
        let src = get(a, size, i);
        let dst = get(acc, size, i);
        let x = ext(src, size, signed);
        let d = ext(dst, size, signed);
        let v: u128 = match op {
            Shr => (x >> amount) as u128,
            Sra => d.wrapping_add(x >> amount) as u128,
            Rshr => ((x + (1i128 << (amount - 1))) >> amount) as u128,
            Rsra => d.wrapping_add((x + (1i128 << (amount - 1))) >> amount) as u128,
            Sri => {
                if amount == size {
                    u128::from(dst)
                } else {
                    let keep_low = (1u64 << (size - amount)) - 1;
                    u128::from((dst & !keep_low) | ((src >> amount) & keep_low))
                }
            }
            Sli => {
                let keep_low = if amount == 0 { 0 } else { (1u64 << amount) - 1 };
                u128::from((dst & keep_low) | ((src << amount) & !keep_low))
            }
            Shl => u128::from(src << amount),
            Qshl if signed => {
                let lo = -(1i128 << (size - 1));
                let hi = (1i128 << (size - 1)) - 1;
                if x > (hi >> amount) {
                    *qc = true;
                    hi as u128
                } else if x < (lo >> amount) {
                    *qc = true;
                    lo as u128
                } else {
                    (x << amount) as u128
                }
            }
            Qshl => {
                let hi = if size == 64 {
                    u128::from(u64::MAX)
                } else {
                    (1u128 << size) - 1
                };
                let u = u128::from(src);
                if u > (hi >> amount) {
                    *qc = true;
                    hi
                } else {
                    u << amount
                }
            }
            Qshlu => {
                let hi = if size == 64 {
                    u128::from(u64::MAX)
                } else {
                    (1u128 << size) - 1
                };
                if x < 0 {
                    *qc = true;
                    0
                } else {
                    let u = x as u128;
                    if u > (hi >> amount) {
                        *qc = true;
                        hi
                    } else {
                        u << amount
                    }
                }
            }
            _ => return None,
        };
        r = put(r, size, i, v);
    }
    Some(r)
}

/// Narrowing shifts by immediate (`VSHRN`, `VRSHRN`, `VQSHRN`, `VQRSHRN`, `VQSHRUN`, `VQRSHRUN`): `V128 -> V64`.
fn shift_narrow(op: VOp, elem: VElem, amount: u32, a: u128, qc: &mut bool) -> Option<u128> {
    use VOp::*;
    let in_size = u32::from(elem.size);
    let out_size = in_size / 2;
    let n = 128 / in_size;
    let signed = elem.kind == VKind::Signed;
    let mut r = 0;
    for i in 0..n {
        let src = get(a, in_size, i);
        let v: u128 = match op {
            Shrn => u128::from(src) >> amount,
            Rshrn => (u128::from(src) + (1u128 << (amount - 1))) >> amount,
            Qshrn => sat(ext(src, in_size, signed) >> amount, out_size, signed, qc) as u128,
            Qrshrn => {
                let x = ext(src, in_size, signed);
                sat(
                    (x + (1i128 << (amount - 1))) >> amount,
                    out_size,
                    signed,
                    qc,
                ) as u128
            }
            Qshrun => sat(ext(src, in_size, true) >> amount, out_size, false, qc) as u128,
            Qrshrun => {
                let x = ext(src, in_size, true);
                sat((x + (1i128 << (amount - 1))) >> amount, out_size, false, qc) as u128
            }
            _ => return None,
        };
        r = put(r, out_size, i, v);
    }
    Some(r)
}

/// Lengthening shifts by immediate and `VMOVL` (`V64 -> V128`).
fn shift_long(op: VOp, elem: VElem, amount: u32, a: u128) -> Option<u128> {
    use VOp::*;
    let in_size = u32::from(elem.size);
    let out_size = in_size * 2;
    let n = 64 / in_size;
    let signed = elem.kind == VKind::Signed;
    let mut r = 0;
    for i in 0..n {
        let src = get(a, in_size, i);
        let v: u128 = match op {
            Movl => ext(src, in_size, signed) as u128,
            Shll if elem.kind == VKind::Int => u128::from(src) << amount,
            Shll => (ext(src, in_size, signed) << amount) as u128,
            _ => return None,
        };
        r = put(r, out_size, i, v);
    }
    Some(r)
}

/// Three-register different-length forms: long, wide and narrow.
fn diff(
    op: VOp,
    elem: VElem,
    shape: VDiff,
    a: u128,
    b: u128,
    acc: u128,
    qc: &mut bool,
) -> Option<u128> {
    use VOp::*;
    let signed = elem.kind == VKind::Signed;
    let mut r = 0;
    match shape {
        VDiff::Long => {
            let in_size = u32::from(elem.size);
            let out_size = in_size * 2;
            let n = 64 / in_size;
            for i in 0..n {
                let x = ext(get(a, in_size, i), in_size, signed);
                let y = ext(get(b, in_size, i), in_size, signed);
                let d_raw = ext(get(acc, out_size, i), out_size, signed);
                let d_signed = ext(get(acc, out_size, i), out_size, true);
                let v: i128 = match op {
                    Addl => x + y,
                    Subl => x - y,
                    Abdl => (x - y).abs(),
                    Abal => d_raw.wrapping_add((x - y).abs()),
                    Mull if elem.kind == VKind::Poly => {
                        i128::from(poly_mul8_long(get(a, 8, i) as u8, get(b, 8, i) as u8))
                    }
                    Mull => x * y,
                    Mlal => d_raw.wrapping_add(x * y),
                    Mlsl => d_raw.wrapping_sub(x * y),
                    Qdmull => sat(2 * x * y, out_size, true, qc),
                    // Two-stage SignedSatQ per ARMv8-A VQDMLAL/VQDMLSL: saturate 2*x*y first, then d ± prod.
                    Qdmlal => {
                        let prod = sat(2 * x * y, out_size, true, qc);
                        sat(d_signed + prod, out_size, true, qc)
                    }
                    Qdmlsl => {
                        let prod = sat(2 * x * y, out_size, true, qc);
                        sat(d_signed - prod, out_size, true, qc)
                    }
                    _ => return None,
                };
                r = put(r, out_size, i, v as u128);
            }
        }
        VDiff::Wide => {
            let in_size = u32::from(elem.size);
            let out_size = in_size * 2;
            let n = 64 / in_size;
            for i in 0..n {
                let x = ext(get(a, out_size, i), out_size, signed);
                let y = ext(get(b, in_size, i), in_size, signed);
                let v: i128 = match op {
                    Addw => x + y,
                    Subw => x - y,
                    _ => return None,
                };
                r = put(r, out_size, i, v as u128);
            }
        }
        VDiff::Narrow => {
            let in_size = u32::from(elem.size);
            let out_size = in_size / 2;
            let n = 128 / in_size;
            let round = 1i128 << (out_size - 1);
            for i in 0..n {
                let x = i128::from(get(a, in_size, i));
                let y = i128::from(get(b, in_size, i));
                let v: i128 = match op {
                    Addhn => (x + y) >> out_size,
                    Raddhn => (x + y + round) >> out_size,
                    Subhn => (x - y) >> out_size,
                    Rsubhn => (x - y + round) >> out_size,
                    _ => return None,
                };
                r = put(r, out_size, i, v as u128);
            }
        }
    }
    Some(r)
}

/// `PolynomialMult` of two bytes keeping all 15 result bits in a `u16` (`VMULL.P8`).
const fn poly_mul8_long(x: u8, y: u8) -> u16 {
    let mut r = 0u16;
    let mut i = 0;
    while i < 8 {
        if (y >> i) & 1 != 0 {
            r ^= (x as u16) << i;
        }
        i += 1;
    }
    r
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
/// the table gives 0, or with `dst` the byte of `dst` (arm32.md §4.6).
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
