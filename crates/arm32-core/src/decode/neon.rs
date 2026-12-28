// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! The Advanced SIMD decoder, by the ARM Architecture Reference Manual (ARMv7-A/R A7.4 and A7.7, and ARMv8-A for
//! `VMAXNM`/`VMINNM`, `VRINT*`, `VCVT{A,N,P,M}` and the cryptography extension). It decodes A32 words; T32 converts
//! first ([`from_t32_data`], [`from_t32_load_store`]), since the two encodings differ only in the prefix and in where
//! the U bit sits. The lane moves and `VDUP` from a core register share the VFP transfer space and are decoded there.
//!
//! A register number counts D registers. Where `Q` = 1 the operands are Q registers and their D numbers must be even,
//! or the instruction is UNDEFINED.

use super::{FpRounding, Op, VDiff, VElem, VImmOp, VKind, VMemShape, VOp, VPost};
use crate::isa::Reg;

#[inline]
const fn bits(w: u32, hi: u32, lo: u32) -> u32 {
    (w >> lo) & ((1u32 << (hi - lo + 1)) - 1)
}

#[inline]
const fn bit(w: u32, n: u32) -> bool {
    (w >> n) & 1 != 0
}

/// The A32 word of a T32 Advanced SIMD data-processing instruction (`111U 1111 …` to `1111 001U …`).
pub const fn from_t32_data(w: u32) -> u32 {
    0xF200_0000 | (((w >> 28) & 1) << 24) | (w & 0x00FF_FFFF)
}

/// The A32 word of a T32 Advanced SIMD element or structure load or store (`1111 1001 …` to `1111 0100 …`).
pub const fn from_t32_load_store(w: u32) -> u32 {
    0xF400_0000 | (w & 0x00FF_FFFF)
}

const fn vd(w: u32) -> u8 {
    (((bit(w, 22) as u32) << 4) | bits(w, 15, 12)) as u8
}

const fn vn(w: u32) -> u8 {
    (((bit(w, 7) as u32) << 4) | bits(w, 19, 16)) as u8
}

const fn vm(w: u32) -> u8 {
    (((bit(w, 5) as u32) << 4) | bits(w, 3, 0)) as u8
}

const fn el(kind: VKind, size: u32) -> VElem {
    VElem {
        kind,
        size: size as u8,
    }
}

/// The element kind of an integer operation whose U bit picks the sign.
const fn su(u: bool) -> VKind {
    if u { VKind::Unsigned } else { VKind::Signed }
}

const F32: VElem = VElem {
    kind: VKind::Float,
    size: 32,
};

const BITWISE: VElem = VElem {
    kind: VKind::Int,
    size: 64,
};

/// Whether any of the registers is odd while `q` is set.
const fn odd(q: bool, regs: &[u8]) -> bool {
    let mut i = 0;
    while i < regs.len() {
        if q && regs[i] & 1 != 0 {
            return true;
        }
        i += 1;
    }
    false
}

/// The 64-bit constant of an Advanced SIMD modified immediate (`AdvSIMDExpandImm`). The reserved encodings (`cmode`
/// = 1111 with op = 1, and a zero `imm8` where the manual makes that UNPREDICTABLE) are rejected by the decoder.
pub fn adv_simd_expand_imm(op: bool, cmode: u8, imm8: u8) -> u64 {
    let i = u64::from(imm8);
    let rep32 = |x: u64| (x << 32) | x;
    let rep16 = |x: u64| x * 0x0001_0001_0001_0001;
    match cmode >> 1 {
        0 => rep32(i),
        1 => rep32(i << 8),
        2 => rep32(i << 16),
        3 => rep32(i << 24),
        4 => rep16(i),
        5 => rep16(i << 8),
        6 if cmode & 1 == 0 => rep32((i << 8) | 0xFF),
        6 => rep32((i << 16) | 0xFFFF),
        _ if cmode & 1 == 0 && !op => i * 0x0101_0101_0101_0101,
        _ if cmode & 1 == 0 => (0..8)
            .filter(|b| (i >> b) & 1 != 0)
            .fold(0, |out, b| out | (0xFF << (8 * b))),
        _ => {
            // cmode 1111, op 0: the single-precision constant of VMOV.F32
            let b6 = (i >> 6) & 1;
            let ones = if b6 == 1 { 0x1F } else { 0 };
            let exp = ((b6 ^ 1) << 7) | (ones << 2) | ((i >> 4) & 3);
            rep32(((i >> 7) << 31) | (exp << 23) | ((i & 0xF) << 19))
        }
    }
}

/// Decodes an A32 Advanced SIMD data-processing word (`1111 001U …`).
pub(super) fn data_processing(w: u32) -> Op {
    let u = bit(w, 24);
    let a = bits(w, 23, 19);
    let c = bits(w, 7, 4);
    if a & 0b10000 == 0 {
        return three_same(w);
    }
    if c & 1 == 1 {
        if a & 0b10111 == 0b10000 && c & 0b1000 == 0 {
            return modified_immediate(w);
        }
        return shift(w);
    }
    if a & 0b00110 != 0b00110 {
        // bits 21:20 != 11
        return if c & 0b0100 == 0 {
            three_diff(w)
        } else {
            scalar(w)
        };
    }
    if !u {
        return ext(w);
    }
    let b = bits(w, 11, 8);
    if b & 0b1000 == 0 {
        misc(w)
    } else if b & 0b1100 == 0b1000 {
        tbl(w)
    } else if b == 0b1100 && c & 0b1000 == 0 {
        dup_lane(w)
    } else {
        Op::Undefined
    }
}

fn three_same(w: u32) -> Op {
    use VOp::*;
    let (u, q, b) = (bit(w, 24), bit(w, 6), bit(w, 4));
    let size = bits(w, 21, 20);
    let (d, n, m) = (vd(w), vn(w), vm(w));
    let esize = 8 << size;
    let int = el(VKind::Int, esize);
    let sign = el(su(u), esize);
    let float_size = bit(w, 20); // 0 = F32; 1 is half precision (ARMv8.2), UNDEFINED here
    let hi = bit(w, 21);
    let (op, elem) = match (bits(w, 11, 8), b) {
        (0b0000, false) => (Hadd, sign),
        (0b0000, true) => (Qadd, sign),
        (0b0001, false) => (Rhadd, sign),
        (0b0001, true) => {
            let op = match (u, size) {
                (false, 0) => And,
                (false, 1) => Bic,
                (false, 2) => Orr,
                (false, _) => Orn,
                (true, 0) => Eor,
                (true, 1) => Bsl,
                (true, 2) => Bit,
                (true, _) => Bif,
            };
            (op, BITWISE)
        }
        (0b0010, false) => (Hsub, sign),
        (0b0010, true) => (Qsub, sign),
        (0b0011, false) => (Cgt, sign),
        (0b0011, true) => (Cge, sign),
        (0b0100, false) => (Shl, sign),
        (0b0100, true) => (Qshl, sign),
        (0b0101, false) => (Rshl, sign),
        (0b0101, true) => (Qrshl, sign),
        (0b0110, false) => (Max, sign),
        (0b0110, true) => (Min, sign),
        (0b0111, false) => (Abd, sign),
        (0b0111, true) => (Aba, sign),
        (0b1000, false) => (if u { Sub } else { Add }, int),
        (0b1000, true) => (if u { Ceq } else { Tst }, int),
        (0b1001, false) => (if u { Mls } else { Mla }, int),
        (0b1001, true) if u && size != 0 => return Op::Undefined, // polynomial multiply is 8-bit only
        (0b1001, true) => (Mul, if u { el(VKind::Poly, 8) } else { int }),
        (0b1010, false) => (Pmax, sign),
        (0b1010, true) => (Pmin, sign),
        (0b1011, false) if size == 0 || size == 3 => return Op::Undefined,
        (0b1011, false) => (if u { Qrdmulh } else { Qdmulh }, el(VKind::Signed, esize)),
        (0b1011, true) if u => return Op::Undefined, // VQRDMLAH (ARMv8.1)
        (0b1011, true) => (Padd, int),
        (0b1100, false) => {
            // SHA1C, SHA1P, SHA1M, SHA1SU0, SHA256H, SHA256H2, SHA256SU1: 128-bit, Q = 1
            let op = match (u, size) {
                (false, 0) => Sha1c,
                (false, 1) => Sha1p,
                (false, 2) => Sha1m,
                (false, _) => Sha1su0,
                (true, 0) => Sha256h,
                (true, 1) => Sha256h2,
                (true, 2) => Sha256su1,
                (true, _) => return Op::Undefined,
            };
            if !q {
                return Op::Undefined;
            }
            (op, el(VKind::Int, 32))
        }
        (0b1100, true) if u || float_size => return Op::Undefined,
        (0b1100, true) => (if hi { Fms } else { Fma }, F32),
        (op_bits, b) if op_bits >= 0b1101 => {
            if float_size {
                return Op::Undefined;
            }
            let op = match (op_bits, b, u, hi) {
                (0b1101, false, false, false) => Add,
                (0b1101, false, false, true) => Sub,
                (0b1101, false, true, false) => Padd,
                (0b1101, false, true, true) => Abd,
                (0b1101, true, false, false) => Mla,
                (0b1101, true, false, true) => Mls,
                (0b1101, true, true, false) => Mul,
                (0b1110, false, false, false) => Ceq,
                (0b1110, false, true, false) => Cge,
                (0b1110, false, true, true) => Cgt,
                (0b1110, true, true, false) => Acge,
                (0b1110, true, true, true) => Acgt,
                (0b1111, false, false, false) => Max,
                (0b1111, false, false, true) => Min,
                (0b1111, false, true, false) => Pmax,
                (0b1111, false, true, true) => Pmin,
                (0b1111, true, false, false) => Recps,
                (0b1111, true, false, true) => Rsqrts,
                (0b1111, true, true, false) => MaxNm,
                (0b1111, true, true, true) => MinNm,
                _ => return Op::Undefined,
            };
            (op, F32)
        }
        _ => return Op::Undefined,
    };
    // 64-bit elements exist only for the add, subtract, saturating and shift operations
    let allows_64 = matches!(
        op,
        Qadd | Qsub
            | Shl
            | Qshl
            | Rshl
            | Qrshl
            | Add
            | Sub
            | And
            | Bic
            | Orr
            | Orn
            | Eor
            | Bsl
            | Bit
            | Bif
    ) || matches!(op, Sha1su0 | Sha256h | Sha256h2 | Sha256su1);
    if elem.kind != VKind::Float && size == 3 && !allows_64 {
        return Op::Undefined;
    }
    let pairwise = matches!(op, Pmax | Pmin | Padd);
    if (pairwise && q) || odd(q, &[d, n, m]) {
        return Op::Undefined;
    }
    Op::VThree {
        op,
        elem,
        q,
        d,
        n,
        m,
    }
}

fn three_diff(w: u32) -> Op {
    use VOp::*;
    let u = bit(w, 24);
    let size = bits(w, 21, 20);
    let esize = 8 << size;
    let (d, n, m) = (vd(w), vn(w), vm(w));
    let sign = el(su(u), esize);
    let (op, shape, elem) = match bits(w, 11, 8) {
        0b0000 => (Addl, VDiff::Long, sign),
        0b0001 => (Addw, VDiff::Wide, sign),
        0b0010 => (Subl, VDiff::Long, sign),
        0b0011 => (Subw, VDiff::Wide, sign),
        0b0100 => (
            if u { Raddhn } else { Addhn },
            VDiff::Narrow,
            el(VKind::Int, esize * 2),
        ),
        0b0101 => (Abal, VDiff::Long, sign),
        0b0110 => (
            if u { Rsubhn } else { Subhn },
            VDiff::Narrow,
            el(VKind::Int, esize * 2),
        ),
        0b0111 => (Abdl, VDiff::Long, sign),
        0b1000 => (Mlal, VDiff::Long, sign),
        0b1010 => (Mlsl, VDiff::Long, sign),
        0b1001 | 0b1011 | 0b1101 if u || size == 0 => return Op::Undefined,
        0b1001 => (Qdmlal, VDiff::Long, el(VKind::Signed, esize)),
        0b1011 => (Qdmlsl, VDiff::Long, el(VKind::Signed, esize)),
        0b1100 => (Mull, VDiff::Long, sign),
        0b1101 => (Qdmull, VDiff::Long, el(VKind::Signed, esize)),
        // VMULL.P8, and VMULL.P64 of the cryptography extension
        0b1110 if !u && (size == 0 || size == 2) => (
            Mull,
            VDiff::Long,
            el(VKind::Poly, if size == 0 { 8 } else { 64 }),
        ),
        _ => return Op::Undefined,
    };
    let bad = match shape {
        VDiff::Long => d & 1 != 0,
        VDiff::Wide => d & 1 != 0 || n & 1 != 0,
        VDiff::Narrow => n & 1 != 0 || m & 1 != 0,
    };
    if bad {
        return Op::Undefined;
    }
    Op::VThreeDiff {
        op,
        elem,
        shape,
        d,
        n,
        m,
    }
}

fn scalar(w: u32) -> Op {
    use VOp::*;
    let u = bit(w, 24);
    let size = bits(w, 21, 20);
    if size == 0 {
        return Op::Undefined;
    }
    let esize = 8 << size;
    let (d, n) = (vd(w), vn(w));
    let (m, index) = if size == 1 {
        (
            bits(w, 2, 0) as u8,
            ((u32::from(bit(w, 5)) << 1) | u32::from(bit(w, 3))) as u8,
        )
    } else {
        (bits(w, 3, 0) as u8, u8::from(bit(w, 5)))
    };
    let opc = bits(w, 11, 8);
    let float = matches!(opc, 0b0001 | 0b0101 | 0b1001);
    let int = el(VKind::Int, esize);
    let sign = el(su(u), esize);
    let signed = el(VKind::Signed, esize);
    // (op, long, elem); for the non-long forms U is Q
    let (op, long, elem) = match opc {
        0b0000 | 0b0001 => (Mla, false, if float { F32 } else { int }),
        0b0100 | 0b0101 => (Mls, false, if float { F32 } else { int }),
        0b1000 | 0b1001 => (Mul, false, if float { F32 } else { int }),
        0b0010 => (Mlal, true, sign),
        0b0110 => (Mlsl, true, sign),
        0b1010 => (Mull, true, sign),
        0b0011 | 0b0111 | 0b1011 if u => return Op::Undefined,
        0b0011 => (Qdmlal, true, signed),
        0b0111 => (Qdmlsl, true, signed),
        0b1011 => (Qdmull, true, signed),
        0b1100 => (Qdmulh, false, signed),
        0b1101 => (Qrdmulh, false, signed),
        _ => return Op::Undefined, // VQRDMLAH, VQRDMLSH (ARMv8.1)
    };
    if float && size != 2 {
        return Op::Undefined;
    }
    let q = !long && u;
    if (long && d & 1 != 0) || odd(q, &[d, n]) {
        return Op::Undefined;
    }
    Op::VScalar {
        op,
        elem,
        q,
        long,
        d,
        n,
        m,
        index,
    }
}

fn shift(w: u32) -> Op {
    use VOp::*;
    let (u, q, l) = (bit(w, 24), bit(w, 6), bit(w, 7));
    let imm6 = bits(w, 21, 16);
    let (d, m) = (vd(w), vm(w));
    let esize: u32 = if l {
        64
    } else if imm6 >= 0b100000 {
        32
    } else if imm6 >= 0b010000 {
        16
    } else {
        8
    };
    let field = if l { 64 + imm6 } else { imm6 };
    let right = (2 * esize - field) as u8; // the amount of a right shift
    let left = (field - esize) as u8; // the amount of a left shift
    let sign = el(su(u), esize);
    let int = el(VKind::Int, esize);
    let same = |op, elem, shift| {
        if odd(q, &[d, m]) {
            Op::Undefined
        } else {
            Op::VShift {
                op,
                elem,
                q,
                d,
                m,
                shift,
            }
        }
    };
    let narrow = |op, elem: VElem| {
        // the element size of the encoding is the result's; the mnemonic names the source's
        if l || m & 1 != 0 {
            Op::Undefined
        } else {
            Op::VShift {
                op,
                elem: VElem {
                    size: elem.size * 2,
                    ..elem
                },
                q: false,
                d,
                m,
                shift: right,
            }
        }
    };
    match bits(w, 11, 8) {
        0b0000 => same(Shr, sign, right),
        0b0001 => same(Sra, sign, right),
        0b0010 => same(Rshr, sign, right),
        0b0011 => same(Rsra, sign, right),
        0b0100 if u => same(Sri, int, right),
        0b0101 => same(if u { Sli } else { Shl }, int, left),
        0b0110 | 0b0111 => {
            let op_bit = bit(w, 8);
            match (u, op_bit) {
                (false, false) => Op::Undefined,
                (true, false) => same(Qshlu, el(VKind::Signed, esize), left),
                (_, true) => same(Qshl, sign, left),
            }
        }
        0b1000 => match (u, q) {
            (false, false) => narrow(Shrn, int),
            (false, true) => narrow(Rshrn, int),
            (true, false) => narrow(Qshrun, el(VKind::Signed, esize)),
            (true, true) => narrow(Qrshrun, el(VKind::Signed, esize)),
        },
        0b1001 => narrow(if q { Qrshrn } else { Qshrn }, sign),
        0b1010 if !l && !q => {
            if d & 1 != 0 {
                return Op::Undefined;
            }
            let op = if left == 0 { Movl } else { Shll };
            Op::VShift {
                op,
                elem: sign,
                q: false,
                d,
                m,
                shift: left,
            }
        }
        0b1110 | 0b1111 if !l => {
            if imm6 < 0b100000 {
                return Op::Undefined; // fixed point to and from F16 is ARMv8.2
            }
            let frac = (64 - imm6) as u8;
            let op = if bit(w, 8) {
                FloatToFixed { signed: !u }
            } else {
                FixedToFloat { signed: !u }
            };
            same(op, F32, frac)
        }
        _ => Op::Undefined,
    }
}

fn misc(w: u32) -> Op {
    use VOp::*;
    let size = bits(w, 19, 18);
    let esize = 8 << size;
    let q = bit(w, 6);
    let (d, m) = (vd(w), vm(w));
    let b = bits(w, 10, 6);
    let int = el(VKind::Int, esize);
    let signed = el(VKind::Signed, esize);
    let f = bit(w, 10);
    let fp_or = |elem| if f { F32 } else { elem };
    let rint = |rounding, exact| Rint { rounding, exact };
    let directed = |rm| match rm {
        0b00 => FpRounding::TiesAway,
        0b01 => FpRounding::TiesEven,
        0b10 => FpRounding::PlusInf,
        _ => FpRounding::MinusInf,
    };
    let (op, elem) = match bits(w, 17, 16) {
        0b00 => match b >> 1 {
            0b0000 => (Rev64, int),
            0b0001 => (Rev32, int),
            0b0010 => (Rev16, int),
            0b0100 | 0b0101 => (Paddl, el(su(bit(w, 7)), esize)),
            0b0110 | 0b0111 => {
                if size != 0 {
                    return Op::Undefined;
                }
                let op = match bits(w, 7, 6) {
                    0b00 => Aese,
                    0b01 => Aesd,
                    0b10 => Aesmc,
                    _ => Aesimc,
                };
                return crypto(op, el(VKind::Int, 8), d, m);
            }
            0b1000 => (Cls, signed),
            0b1001 => (Clz, int),
            0b1010 => (Cnt, el(VKind::Int, 8)),
            0b1011 => (Mvn, BITWISE),
            0b1100 | 0b1101 => (Padal, el(su(bit(w, 7)), esize)),
            0b1110 => (Qabs, signed),
            0b1111 => (Qneg, signed),
            _ => return Op::Undefined,
        },
        0b01 => match b & 0b01111 {
            0b01011 if !f && size == 2 => return crypto(Sha1h, el(VKind::Int, 32), d, m),
            _ => {
                let op = match (b >> 1) & 0b0111 {
                    0b000 => CgtZ,
                    0b001 => CgeZ,
                    0b010 => CeqZ,
                    0b011 => CleZ,
                    0b100 => CltZ,
                    0b110 => Abs,
                    0b111 => Neg,
                    _ => return Op::Undefined,
                };
                let elem = match op {
                    CeqZ => fp_or(int),
                    _ => fp_or(signed),
                };
                if f && size != 2 {
                    return Op::Undefined;
                }
                (op, elem)
            }
        },
        0b10 => match b {
            0b00000 | 0b00001 => (Swp, BITWISE),
            0b00010 | 0b00011 => (Trn, int),
            0b00100 | 0b00101 => (Uzp, int),
            0b00110 | 0b00111 => (Zip, int),
            0b01000 => return narrow_move(Movn, el(VKind::Int, esize * 2), d, m),
            0b01001 => return narrow_move(Qmovun, el(VKind::Signed, esize * 2), d, m),
            0b01010 => return narrow_move(Qmovn, el(VKind::Signed, esize * 2), d, m),
            0b01011 => return narrow_move(Qmovn, el(VKind::Unsigned, esize * 2), d, m),
            0b01100 => {
                // VSHLL by the element size
                if size == 3 || d & 1 != 0 {
                    return Op::Undefined;
                }
                return Op::VMisc {
                    op: Shll,
                    elem: int,
                    q: false,
                    d,
                    m,
                };
            }
            0b01110 | 0b01111 if size == 2 => {
                let op = if b & 1 == 0 { Sha1su1 } else { Sha256su0 };
                return crypto(op, el(VKind::Int, 32), d, m);
            }
            0b11000 | 0b11100 => {
                // VCVT between F32 (Q) and F16 (D)
                if size != 1 {
                    return Op::Undefined;
                }
                let to_half = b == 0b11000;
                if (to_half && m & 1 != 0) || (!to_half && d & 1 != 0) {
                    return Op::Undefined;
                }
                let op = if to_half { F32ToF16 } else { F16ToF32 };
                return Op::VMisc {
                    op,
                    elem: el(VKind::Float, 16),
                    q: false,
                    d,
                    m,
                };
            }
            // VRINT{N,X,A,Z,M,P}: bits 9:7
            _ if b & 0b10000 != 0 => {
                let op = match bits(w, 9, 7) {
                    0b000 => rint(FpRounding::TiesEven, false),
                    0b001 => rint(FpRounding::Fpscr, true),
                    0b010 => rint(FpRounding::TiesAway, false),
                    0b011 => rint(FpRounding::Zero, false),
                    0b101 => rint(FpRounding::MinusInf, false),
                    0b111 => rint(FpRounding::PlusInf, false),
                    _ => return Op::Undefined,
                };
                if size != 2 {
                    return Op::Undefined;
                }
                (op, F32)
            }
            _ => return Op::Undefined,
        },
        _ => {
            if size != 2 {
                return Op::Undefined;
            }
            match b >> 3 {
                // VCVT{A,N,P,M}: bits 9:8 RM, bit 7 unsigned
                0b00 | 0b01 => (
                    FloatToInt {
                        signed: !bit(w, 7),
                        rounding: directed(bits(w, 9, 8)),
                    },
                    F32,
                ),
                0b10 => {
                    let op = if bit(w, 7) { Rsqrte } else { Recpe };
                    (
                        op,
                        if bit(w, 8) {
                            F32
                        } else {
                            el(VKind::Unsigned, 32)
                        },
                    )
                }
                _ => {
                    let op = match bits(w, 8, 7) {
                        0b00 => IntToFloat { signed: true },
                        0b01 => IntToFloat { signed: false },
                        0b10 => FloatToInt {
                            signed: true,
                            rounding: FpRounding::Zero,
                        },
                        _ => FloatToInt {
                            signed: false,
                            rounding: FpRounding::Zero,
                        },
                    };
                    (op, F32)
                }
            }
        }
    };
    if size == 3 || odd(q, &[d, m]) {
        return Op::Undefined;
    }
    let elem_ok = match op {
        Rev64 | Rev32 | Rev16 => (8u32 << size) < (64 >> bits(w, 8, 7)),
        Swp | Cnt | Mvn => size == 0,
        Zip | Uzp => q || size != 2,
        _ => true,
    };
    if !elem_ok {
        return Op::Undefined;
    }
    // VTRN, VUZP and VZIP with one register for both operands are UNPREDICTABLE. A Cortex-A710 gives a different
    // result from the pseudocode run in order (found on device by the slice 1 Gate).
    if matches!(op, Trn | Uzp | Zip) && d == m {
        return Op::Unpredictable;
    }
    Op::VMisc { op, elem, q, d, m }
}

/// The Advanced SIMD instructions that ARMv8 added: `VMAXNM`, `VMINNM`, `VCVT{A,N,P,M}`, `VRINT*`, `VMULL.P64` and
/// the cryptography extension. In T32 they are UNPREDICTABLE inside an IT block, whatever the condition: on device a
/// Cortex-A710 raises UNDEFINED there and a Cortex-A510 runs them.
pub(super) fn armv8_addition(op: &Op) -> bool {
    use VOp::*;
    match op {
        Op::VThree { op, .. } => matches!(
            op,
            MaxNm | MinNm | Sha1c | Sha1p | Sha1m | Sha1su0 | Sha256h | Sha256h2 | Sha256su1
        ),
        Op::VThreeDiff { op: Mull, elem, .. } => elem.kind == VKind::Poly && elem.size == 64,
        Op::VMisc { op, .. } => match op {
            Rint { .. } | Aese | Aesd | Aesmc | Aesimc | Sha1h | Sha1su1 | Sha256su0 => true,
            FloatToInt { rounding, .. } => *rounding != FpRounding::Zero,
            _ => false,
        },
        _ => false,
    }
}

/// The cryptography extension's two-register forms, which work on Q registers without a Q bit.
fn crypto(op: VOp, elem: VElem, d: u8, m: u8) -> Op {
    if odd(true, &[d, m]) {
        return Op::Undefined;
    }
    Op::VMisc {
        op,
        elem,
        q: true,
        d,
        m,
    }
}

fn narrow_move(op: VOp, elem: VElem, d: u8, m: u8) -> Op {
    if elem.size > 64 || m & 1 != 0 {
        return Op::Undefined;
    }
    Op::VMisc {
        op,
        elem,
        q: false,
        d,
        m,
    }
}

fn modified_immediate(w: u32) -> Op {
    let (op, cmode) = (bit(w, 5), bits(w, 11, 8));
    let imm8 = ((u32::from(bit(w, 24)) << 7) | (bits(w, 18, 16) << 4) | bits(w, 3, 0)) as u8;
    let (q, d) = (bit(w, 6), vd(w));
    let kind = match (op, cmode) {
        (false, c) if c < 0b1100 && c & 1 == 1 => VImmOp::Orr,
        (false, _) => VImmOp::Mov,
        (true, 0b1110) => VImmOp::Mov, // 64-bit byte mask
        (true, 0b1111) => return Op::Undefined,
        (true, c) if c < 0b1100 && c & 1 == 1 => VImmOp::Bic,
        (true, _) => VImmOp::Mvn,
    };
    if odd(q, &[d]) {
        return Op::Undefined;
    }
    Op::VImm {
        op: kind,
        q,
        d,
        cmode: cmode as u8,
        imm: adv_simd_expand_imm(op, cmode as u8, imm8),
    }
}

fn ext(w: u32) -> Op {
    let (q, imm4) = (bit(w, 6), bits(w, 11, 8) as u8);
    let (d, n, m) = (vd(w), vn(w), vm(w));
    if (!q && imm4 > 7) || odd(q, &[d, n, m]) {
        return Op::Undefined;
    }
    Op::VExt { q, d, n, m, imm4 }
}

fn tbl(w: u32) -> Op {
    let len = (bits(w, 9, 8) + 1) as u8;
    let n = vn(w);
    if u32::from(n) + u32::from(len) > 32 {
        return Op::Unpredictable;
    }
    Op::VTbl {
        extend: bit(w, 6),
        d: vd(w),
        n,
        len,
        m: vm(w),
    }
}

fn dup_lane(w: u32) -> Op {
    let imm4 = bits(w, 19, 16);
    let (size, index) = if imm4 & 1 != 0 {
        (8, imm4 >> 1)
    } else if imm4 & 2 != 0 {
        (16, imm4 >> 2)
    } else if imm4 & 4 != 0 {
        (32, imm4 >> 3)
    } else {
        return Op::Undefined;
    };
    let (q, d, m) = (bit(w, 6), vd(w), vm(w));
    if odd(q, &[d]) {
        return Op::Undefined;
    }
    Op::VDupLane {
        q,
        d,
        m,
        size,
        index: index as u8,
    }
}

/// Decodes an A32 Advanced SIMD element or structure load or store (`1111 0100 xxx0 …`).
pub(super) fn load_store(w: u32) -> Op {
    let load = bit(w, 21);
    let rn = Reg::from_bits(w >> 16);
    let d = vd(w);
    let post = match bits(w, 3, 0) {
        15 => VPost::None,
        13 => VPost::Size,
        rm => VPost::Reg(Reg::from_bits(rm)),
    };
    // UNDEFINED encodings are found first; Rn = PC and a list past d31 are UNPREDICTABLE (ARM ARM order)
    let ls = |n: u8, shape, size: u32, inc: u8, align: u32| {
        let per = match shape {
            VMemShape::Multi { regs } | VMemShape::All { regs } => regs,
            VMemShape::Lane { .. } => 1,
        };
        let last = u32::from(d) + u32::from(n - 1) * u32::from(inc) + u32::from(per) - 1;
        if rn.is_pc() || last > 31 {
            return Op::Unpredictable;
        }
        Op::VLdSt {
            load,
            n,
            shape,
            size: size as u8,
            d,
            inc,
            rn,
            post,
            align: align as u8,
        }
    };
    if !bit(w, 23) {
        // multiple structures
        let size = bits(w, 7, 6);
        let align_field = bits(w, 5, 4);
        let align = if align_field == 0 {
            0
        } else {
            4 << align_field
        };
        let (n, regs, inc) = match bits(w, 11, 8) {
            0b0000 => (4, 1, 1),
            0b0001 => (4, 1, 2),
            0b0010 => (1, 4, 1),
            0b0011 => (2, 2, 2),
            0b0100 => (3, 1, 1),
            0b0101 => (3, 1, 2),
            0b0110 => (1, 3, 1),
            0b0111 => (1, 1, 1),
            0b1000 => (2, 1, 1),
            0b1001 => (2, 1, 2),
            0b1010 => (1, 2, 1),
            _ => return Op::Undefined,
        };
        let bad_align = match (n, regs) {
            (1, 1) | (1, 3) | (3, _) => align_field & 0b10 != 0,
            (1, 2) | (2, 1) => align_field == 0b11,
            _ => false,
        };
        if bad_align || (n > 1 && size == 3) {
            return Op::Undefined;
        }
        return ls(n, VMemShape::Multi { regs }, 8 << size, inc, align);
    }
    let size = bits(w, 11, 10);
    let n = (bits(w, 9, 8) + 1) as u8;
    if size == 0b11 {
        // all lanes: loads only
        if !load {
            return Op::Undefined;
        }
        let (size, t, a) = (bits(w, 7, 6), bit(w, 5), bit(w, 4));
        let ebytes = 1u32 << size;
        let (regs, inc) = if n == 1 {
            (u8::from(t) + 1, 1)
        } else {
            (1, u8::from(t) + 1)
        };
        let (esize, align) = match n {
            1 if size == 3 || (size == 0 && a) => return Op::Undefined,
            1 => (8 << size, if a { ebytes } else { 0 }),
            2 if size == 3 => return Op::Undefined,
            2 => (8 << size, if a { 2 * ebytes } else { 0 }),
            3 if size == 3 || a => return Op::Undefined,
            3 => (8 << size, 0),
            _ if size == 3 && !a => return Op::Undefined,
            _ if size == 3 => (32, 16),
            _ if size == 2 => (32, if a { 8 } else { 0 }),
            _ => (8 << size, if a { 4 * ebytes } else { 0 }),
        };
        return ls(n, VMemShape::All { regs }, esize, inc, align);
    }
    // one lane
    let ia = bits(w, 7, 4);
    let (index, inc, align) = match (n, size) {
        (1, 0) if ia & 1 != 0 => return Op::Undefined,
        (1, 0) => (ia >> 1, 1, 0),
        (1, 1) if ia & 2 != 0 => return Op::Undefined,
        (1, 1) => (ia >> 2, 1, if ia & 1 != 0 { 2 } else { 0 }),
        (1, _) if ia & 4 != 0 || matches!(ia & 3, 1 | 2) => return Op::Undefined,
        (1, _) => (ia >> 3, 1, if ia & 3 == 3 { 4 } else { 0 }),
        (2, 0) => (ia >> 1, 1, if ia & 1 != 0 { 2 } else { 0 }),
        (2, 1) => (
            ia >> 2,
            1 + ((ia >> 1) & 1),
            if ia & 1 != 0 { 4 } else { 0 },
        ),
        (2, _) if ia & 2 != 0 => return Op::Undefined,
        (2, _) => (
            ia >> 3,
            1 + ((ia >> 2) & 1),
            if ia & 1 != 0 { 8 } else { 0 },
        ),
        (3, 0) if ia & 1 != 0 => return Op::Undefined,
        (3, 0) => (ia >> 1, 1, 0),
        (3, 1) if ia & 1 != 0 => return Op::Undefined,
        (3, 1) => (ia >> 2, 1 + ((ia >> 1) & 1), 0),
        (3, _) if ia & 3 != 0 => return Op::Undefined,
        (3, _) => (ia >> 3, 1 + ((ia >> 2) & 1), 0),
        (_, 0) => (ia >> 1, 1, if ia & 1 != 0 { 4 } else { 0 }),
        (_, 1) => (
            ia >> 2,
            1 + ((ia >> 1) & 1),
            if ia & 1 != 0 { 8 } else { 0 },
        ),
        (_, _) if ia & 3 == 3 => return Op::Undefined,
        (_, _) => (
            ia >> 3,
            1 + ((ia >> 2) & 1),
            if ia & 3 == 0 { 0 } else { 4 << (ia & 3) },
        ),
    };
    ls(
        n,
        VMemShape::Lane { index: index as u8 },
        8 << size,
        inc as u8,
        align,
    )
}
