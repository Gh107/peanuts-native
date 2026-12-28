// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! The VFP decoder, by the ARM Architecture Reference Manual (ARMv7-A/R A7.5–A7.9, and ARMv8-A for `VSEL`, `VMAXNM`,
//! `VMINNM`, `VRINT*` and `VCVT{A,N,P,M}`). It serves both instruction sets: the T32 word `hw0 << 16 | hw1` of a VFP
//! instruction is the A32 word with condition AL, or with condition 1111 for the ARMv8 forms.
//!
//! The Advanced SIMD instructions that share the transfer space (`VDUP` from a core register, and the lane moves of
//! every size) are decoded here too. `FLDMX`/`FSTMX` decode as [`Op::Unknown`]. `VMRS`/`VMSR` carry the 4-bit FP
//! system register index so the EL0 check (`reg != 1`, i.e. not FPSCR) runs only when the predicate passes.

use super::{Addressing, BlockMode, FpOp2, FpOp3, FpRounding, FpSize, MemOffset, Op};
use crate::isa::{Cond, Reg};

#[inline]
const fn bits(w: u32, hi: u32, lo: u32) -> u32 {
    (w >> lo) & ((1u32 << (hi - lo + 1)) - 1)
}

#[inline]
const fn bit(w: u32, n: u32) -> bool {
    (w >> n) & 1 != 0
}

const fn reg(w: u32, lo: u32) -> Reg {
    Reg::from_bits(w >> lo)
}

/// A register number from a 4-bit field and its extra bit: `Vx:X` for an S register, `X:Vx` for a D register.
const fn vreg(size: FpSize, field: u32, extra: bool) -> u8 {
    let x = extra as u32;
    match size {
        FpSize::F32 => ((field << 1) | x) as u8,
        FpSize::F64 => ((x << 4) | field) as u8,
    }
}

/// The destination: bits 15:12 and bit 22 (D).
const fn vd(w: u32, size: FpSize) -> u8 {
    vreg(size, bits(w, 15, 12), bit(w, 22))
}

/// The first operand: bits 19:16 and bit 7 (N).
const fn vn(w: u32, size: FpSize) -> u8 {
    vreg(size, bits(w, 19, 16), bit(w, 7))
}

/// The second operand: bits 3:0 and bit 5 (M).
const fn vm(w: u32, size: FpSize) -> u8 {
    vreg(size, bits(w, 3, 0), bit(w, 5))
}

const fn size_of(w: u32) -> FpSize {
    if bit(w, 8) { FpSize::F64 } else { FpSize::F32 }
}

const fn other(size: FpSize) -> FpSize {
    match size {
        FpSize::F32 => FpSize::F64,
        FpSize::F64 => FpSize::F32,
    }
}

/// The constant of `VMOV` (immediate) (`VFPExpandImm`), in the low 32 bits for `F32`.
pub const fn vfp_expand_imm(imm8: u8, size: FpSize) -> u64 {
    let imm8 = imm8 as u64;
    let sign = imm8 >> 7;
    let b6 = (imm8 >> 6) & 1;
    let low_exp = (imm8 >> 4) & 3;
    let frac = imm8 & 0xF;
    let ones = if b6 == 1 { u64::MAX } else { 0 };
    match size {
        FpSize::F32 => {
            let exp = ((b6 ^ 1) << 7) | ((ones & 0x1F) << 2) | low_exp;
            (sign << 31) | (exp << 23) | (frac << 19)
        }
        FpSize::F64 => {
            let exp = ((b6 ^ 1) << 10) | ((ones & 0xFF) << 2) | low_exp;
            (sign << 63) | (exp << 52) | (frac << 48)
        }
    }
}

/// Decodes a word of the conditional VFP space: coprocessor 10 or 11, bits 27:24 = 110x or 1110. `t32` applies the
/// T32 rules (`VSTR` and `VLDM` may not use PC as the base; ARMv8-A allows SP as a core register).
pub(super) fn decode(w: u32, t32: bool) -> Op {
    if bits(w, 27, 24) == 0b1110 {
        if bit(w, 4) {
            transfer_32(w, t32)
        } else {
            data_processing(w)
        }
    } else if bits(w, 27, 21) == 0b110_0010 {
        transfer_64(w, t32)
    } else {
        load_store(w, t32)
    }
}

/// Decodes the ARMv8 VFP forms with condition 1111: `VSEL`, `VMAXNM`, `VMINNM`, `VRINT{A,N,P,M}` and
/// `VCVT{A,N,P,M}`. The caller has checked bits 27:24 = 1110, bits 11:9 = 101 and bit 4 = 0.
pub(super) fn decode_unconditional(w: u32) -> Op {
    let size = size_of(w);
    let (d, n, m) = (vd(w, size), vn(w, size), vm(w, size));
    let directed = |rm| match rm {
        0b00 => FpRounding::TiesAway,
        0b01 => FpRounding::TiesEven,
        0b10 => FpRounding::PlusInf,
        _ => FpRounding::MinusInf,
    };
    if !bit(w, 23) {
        if bit(w, 6) {
            return Op::Undefined;
        }
        let cond = match bits(w, 21, 20) {
            0b00 => Cond::Eq,
            0b01 => Cond::Vs,
            0b10 => Cond::Ge,
            _ => Cond::Gt,
        };
        return Op::FpSel {
            cond,
            size,
            d,
            n,
            m,
        };
    }
    match (bits(w, 21, 20), bits(w, 19, 18), bits(w, 7, 6)) {
        (0b00, _, _) => Op::FpArith {
            op: if bit(w, 6) {
                FpOp3::MinNm
            } else {
                FpOp3::MaxNm
            },
            size,
            d,
            n,
            m,
        },
        (0b11, 0b10, 0b01) => Op::FpRound {
            size,
            d,
            m,
            rounding: directed(bits(w, 17, 16)),
            exact: false,
        },
        (0b11, 0b11, 0b01 | 0b11) => Op::FpToInt {
            from: size,
            signed: bit(w, 7),
            rounding: directed(bits(w, 17, 16)),
            d: vd(w, FpSize::F32),
            m,
        },
        _ => Op::Undefined,
    }
}

fn data_processing(w: u32) -> Op {
    use FpOp3::*;
    let size = size_of(w);
    let (d, n, m) = (vd(w, size), vn(w, size), vm(w, size));
    let op = bit(w, 6);
    let pick = |if_clear, if_set| if op { if_set } else { if_clear };
    // opc1 is bits 23, 21 and 20 (bit 22 is D)
    let arith = match (bits(w, 23, 23) << 2) | bits(w, 21, 20) {
        0b000 => pick(Mla, Mls),
        0b001 => pick(Nmls, Nmla),
        0b010 => pick(Mul, Nmul),
        0b011 => pick(Add, Sub),
        0b100 if !op => Div,
        0b101 => pick(Fnms, Fnma),
        0b110 => pick(Fma, Fms),
        0b111 => return other_data_processing(w, size),
        _ => return Op::Undefined,
    };
    Op::FpArith {
        op: arith,
        size,
        d,
        n,
        m,
    }
}

fn other_data_processing(w: u32, size: FpSize) -> Op {
    let (d, m) = (vd(w, size), vm(w, size));
    if !bit(w, 6) {
        // VMOV (immediate): bits 7 and 5 are (0)
        if bit(w, 7) || bit(w, 5) {
            return Op::Unpredictable;
        }
        let imm8 = ((bits(w, 19, 16) << 4) | bits(w, 3, 0)) as u8;
        return Op::FpMovImm { size, d, imm8 };
    }
    let opc2 = bits(w, 19, 16);
    let b7 = bit(w, 7);
    let unary = |op| Op::FpUnary { op, size, d, m };
    let round = |rounding, exact| Op::FpRound {
        size,
        d,
        m,
        rounding,
        exact,
    };
    match (opc2, b7) {
        (0b0000, false) => unary(FpOp2::Mov),
        (0b0000, true) => unary(FpOp2::Abs),
        (0b0001, false) => unary(FpOp2::Neg),
        (0b0001, true) => unary(FpOp2::Sqrt),
        (0b0010 | 0b0011, top) => {
            let to_half = opc2 & 1 != 0;
            let (d, m) = if to_half {
                (vd(w, FpSize::F32), m)
            } else {
                (d, vm(w, FpSize::F32))
            };
            Op::FpHalf {
                to_half,
                top,
                other: size,
                d,
                m,
            }
        }
        (0b0100, signalling) => Op::FpCmp {
            size,
            d,
            m: Some(m),
            signalling,
        },
        (0b0101, signalling) => {
            if bit(w, 5) || bits(w, 3, 0) != 0 {
                return Op::Unpredictable;
            }
            Op::FpCmp {
                size,
                d,
                m: None,
                signalling,
            }
        }
        (0b0110, false) => round(FpRounding::Fpscr, false), // VRINTR
        (0b0110, true) => round(FpRounding::Zero, false),   // VRINTZ
        (0b0111, false) => round(FpRounding::Fpscr, true),  // VRINTX
        (0b0111, true) => {
            let to = other(size);
            Op::FpCvt {
                to,
                d: vd(w, to),
                m,
            }
        }
        (0b1000, signed) => Op::IntToFp {
            to: size,
            signed,
            d,
            m: vm(w, FpSize::F32),
        },
        (0b1010 | 0b1011 | 0b1110 | 0b1111, wide) => {
            let width: u32 = if wide { 32 } else { 16 };
            let imm = (bits(w, 3, 0) << 1) | u32::from(bit(w, 5));
            if imm > width {
                return Op::Unpredictable;
            }
            Op::FpFixed {
                size,
                to_fixed: opc2 & 0b100 != 0,
                signed: opc2 & 1 == 0,
                bits: width as u8,
                frac: (width - imm) as u8,
                d,
            }
        }
        (0b1100 | 0b1101, toward_zero) => Op::FpToInt {
            from: size,
            signed: opc2 & 1 != 0,
            rounding: if toward_zero {
                FpRounding::Zero
            } else {
                FpRounding::Fpscr
            },
            d: vd(w, FpSize::F32),
            m,
        },
        _ => Op::Undefined, // includes VJCVT (ARMv8.3)
    }
}

/// A core register that a VFP transfer may not use: PC (ARMv8-A allows SP in T32).
const fn bad_core(rt: Reg, _t32: bool) -> bool {
    rt.is_pc()
}

fn transfer_32(w: u32, t32: bool) -> Op {
    let rt = reg(w, 12);
    let to_core = bit(w, 20);
    if !bit(w, 8) {
        return match bits(w, 23, 21) {
            0b000 => {
                if bad_core(rt, t32) {
                    return Op::Unpredictable;
                }
                Op::FpMovCore {
                    to_core,
                    rt,
                    sn: vn(w, FpSize::F32),
                }
            }
            0b111 => {
                let sysreg = bits(w, 19, 16) as u8;
                // Unallocated selectors are UNPREDICTABLE: VMRS 0b0010-0b0100 and VMSR 0b0010-0b0111 (the MVFRs
                // are read-only). The rest name FPSID, FPSCR, MVFR2-0, FPEXC or an IMPLEMENTATION DEFINED
                // register, kept for the EL0 access check at execution.
                let reserved = if to_core {
                    matches!(sysreg, 2..=4)
                } else {
                    matches!(sysreg, 2..=7)
                };
                if reserved {
                    return Op::Unpredictable;
                }
                if to_core {
                    if rt.is_pc() {
                        if sysreg == 1 {
                            Op::Vmrs { reg: 1, rt: None }
                        } else {
                            Op::Unpredictable
                        }
                    } else {
                        Op::Vmrs {
                            reg: sysreg,
                            rt: Some(rt),
                        }
                    }
                } else if rt.is_pc() {
                    Op::Unpredictable
                } else {
                    Op::Vmsr { reg: sysreg, rt }
                }
            }
            _ => Op::Undefined,
        };
    }
    // Lane moves and VDUP (core register). The 32-bit lane move is VFP; the 8- and 16-bit ones and VDUP are
    // Advanced SIMD.
    if !to_core && bit(w, 23) {
        if bit(w, 6) {
            return Op::Undefined; // bit 6 is 0 in VDUP's encoding
        }
        let size = match (bit(w, 22), bit(w, 5)) {
            (true, false) => 8,
            (false, true) => 16,
            (false, false) => 32,
            (true, true) => return Op::Undefined,
        };
        let (q, d) = (bit(w, 21), vn(w, FpSize::F64));
        if q && d & 1 != 0 {
            return Op::Undefined;
        }
        if bad_core(rt, t32) {
            return Op::Unpredictable;
        }
        return Op::VDupCore { q, d, rt, size };
    }
    let (opc1, opc2) = (bits(w, 22, 21), bits(w, 6, 5));
    let (size, lane) = if opc1 & 0b10 != 0 {
        (8, ((opc1 & 1) << 2) | opc2)
    } else if opc2 & 1 != 0 {
        (16, ((opc1 & 1) << 1) | (opc2 >> 1))
    } else if opc2 == 0 {
        (32, opc1 & 1)
    } else {
        return Op::Undefined;
    };
    let unsigned = to_core && bit(w, 23);
    if size == 32 && unsigned {
        return Op::Undefined;
    }
    if bad_core(rt, t32) {
        return Op::Unpredictable;
    }
    Op::MovLane {
        to_core,
        rt,
        dn: vn(w, FpSize::F64),
        size,
        lane: lane as u8,
        signed: to_core && size < 32 && !unsigned,
    }
}

fn transfer_64(w: u32, t32: bool) -> Op {
    if bits(w, 7, 6) != 0 || !bit(w, 4) {
        return Op::Undefined;
    }
    let (rt, rt2) = (reg(w, 12), reg(w, 16));
    let to_core = bit(w, 20);
    let double = bit(w, 8);
    let m = vm(w, if double { FpSize::F64 } else { FpSize::F32 });
    if bad_core(rt, t32) || bad_core(rt2, t32) || (to_core && rt == rt2) || (!double && m == 31) {
        return Op::Unpredictable;
    }
    Op::FpMovCore2 {
        to_core,
        rt,
        rt2,
        m,
        double,
    }
}

fn load_store(w: u32, t32: bool) -> Op {
    let (index, add, wback, load) = (bit(w, 24), bit(w, 23), bit(w, 21), bit(w, 20));
    if (index == add && wback) || (!index && !add) {
        return Op::Undefined;
    }
    let size = size_of(w);
    let d = vd(w, size);
    let rn = reg(w, 16);
    let imm8 = bits(w, 7, 0);
    if index && !wback {
        // VLDR, VSTR
        if !load && rn.is_pc() && t32 {
            return Op::Unpredictable;
        }
        let addr = Addressing {
            rn,
            offset: MemOffset::Imm(imm8 << 2),
            add,
            index: true,
            wback: false,
        };
        return Op::FpMem {
            load,
            size,
            d,
            addr,
        };
    }
    // VLDM, VSTM (VPUSH and VPOP are their SP forms)
    let count = match size {
        FpSize::F64 if imm8 & 1 != 0 => return Op::Unknown, // FLDMX, FSTMX
        FpSize::F64 => imm8 / 2,
        FpSize::F32 => imm8,
    };
    let limit = match size {
        FpSize::F64 => 16,
        FpSize::F32 => 32,
    };
    if count == 0 || count > limit || u32::from(d) + count > 32 || (rn.is_pc() && (wback || t32)) {
        return Op::Unpredictable;
    }
    Op::FpMemMulti {
        load,
        size,
        d,
        count: count as u8,
        rn,
        mode: if index { BlockMode::Db } else { BlockMode::Ia },
        wback,
    }
}
