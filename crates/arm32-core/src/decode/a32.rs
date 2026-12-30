// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! The A32 decoder, by the encoding tables of the ARM Architecture Reference Manual (ARMv7-A/R chapter A5, with the
//! ARMv8-A AArch32 load-acquire and store-release forms). VFP goes to [`super::vfp`] and Advanced SIMD to
//! [`super::neon`], which T32 shares. What is not handled yet decodes as [`Op::Unknown`]: `MSR` to the CPSR `x`
//! field, and the coprocessor instructions other than CP15 transfers and VFP (`CDP`, `LDC`, `STC`, CP14).
//!
//! The system-level forms follow the ARMv8-A rules for EL0: `CPS` is a NOP; `SRS`, `RFE`, `ERET`, banked-register
//! `MRS`/`MSR` and the user-bank and exception-return `LDM`/`STM` are UNPREDICTABLE; `SWP`/`SWPB` (gone in ARMv8)
//! are UNDEFINED.
//!
//! Should-be-zero and should-be-one bits (`(0)` and `(1)` in the ARM ARM) are mostly not checked: an encoding that
//! breaks them is CONSTRAINED UNPREDICTABLE, and the decoder takes the instruction its other bits name. Exceptions:
//! [`super::vfp`] checks the `(0)` bits on `VMOV (immediate)` and `VCMP #0`.

use super::{
    Addressing, Barrier, BlockMode, DecodedInsn, DpOp, Hint, MemOffset, MemSize, MsrMask, MsrSrc,
    Op, Operand2, ParKind, ParOp, QOp, neon, vfp,
};
use crate::isa::{Cond, ExecState, Reg, ShiftKind};

#[inline]
const fn bits(w: u32, hi: u32, lo: u32) -> u32 {
    (w >> lo) & ((1u32 << (hi - lo + 1)) - 1)
}

#[inline]
const fn bit(w: u32, n: u32) -> bool {
    (w >> n) & 1 != 0
}

#[inline]
const fn reg(w: u32, lo: u32) -> Reg {
    Reg::from_bits(w >> lo)
}

/// `ARMExpandImm`: `imm8` rotated right by twice the rotation field.
pub const fn arm_expand_imm(imm12: u32) -> u32 {
    (imm12 & 0xFF).rotate_right(2 * ((imm12 >> 8) & 0xF))
}

/// Decodes the A32 instruction `word` at `addr`.
pub fn decode_a32(word: u32, addr: u32) -> DecodedInsn {
    let cond_bits = word >> 28;
    let (cond, op) = if cond_bits == 0xF {
        (Cond::Al, unconditional(word, addr))
    } else {
        (Cond::from_bits(cond_bits), conditional(word, addr))
    };
    DecodedInsn {
        addr,
        raw: word,
        width: 4,
        state: ExecState::A32,
        cond,
        op,
    }
}

fn conditional(w: u32, addr: u32) -> Op {
    match bits(w, 27, 25) {
        0 | 1 => data_processing_and_misc(w),
        2 => load_store_word_byte(w, true),
        3 if bit(w, 4) => media(w),
        3 => load_store_word_byte(w, false),
        4 => block_transfer(w),
        5 => {
            let offset = (((w & 0x00FF_FFFF) << 8) as i32 >> 6) as u32;
            Op::Branch {
                target: addr.wrapping_add(8).wrapping_add(offset),
                link: bit(w, 24),
                to: ExecState::A32,
            }
        }
        _ => coprocessor_and_svc(w),
    }
}

fn data_processing_and_misc(w: u32) -> Op {
    let op1 = bits(w, 24, 20);
    let op2 = bits(w, 7, 4);
    if !bit(w, 25) {
        if op2 == 0b1001 {
            return if op1 & 0b10000 == 0 {
                multiply(w)
            } else {
                synchronization(w)
            };
        }
        if op2 & 0b1001 == 0b1001 {
            return if op1 & 0b10010 == 0b00010 {
                extra_load_store_unprivileged(w)
            } else {
                extra_load_store(w)
            };
        }
        if op1 & 0b11001 == 0b10000 {
            return if op2 & 0b1000 == 0 {
                miscellaneous(w)
            } else {
                halfword_multiply(w)
            };
        }
        let rm = reg(w, 0);
        let kind = ShiftKind::from_bits(bits(w, 6, 5));
        if op2 & 1 == 0 {
            data_processing(
                w,
                Operand2::ShiftImm {
                    rm,
                    kind,
                    imm5: bits(w, 11, 7) as u8,
                },
            )
        } else {
            let rs = reg(w, 8);
            let dp = data_processing(w, Operand2::ShiftReg { rm, kind, rs });
            match dp {
                Op::DataProc { op, rd, rn, .. }
                    if rm.is_pc()
                        || rs.is_pc()
                        || (rd.is_pc() && !op.is_compare())
                        || (op.uses_rn() && rn.is_pc()) =>
                {
                    Op::Unpredictable
                }
                other => other,
            }
        }
    } else {
        match op1 {
            0b10000 | 0b10100 => {
                let rd = reg(w, 12);
                if rd.is_pc() {
                    return Op::Unpredictable;
                }
                let imm16 = ((bits(w, 19, 16) << 12) | bits(w, 11, 0)) as u16;
                Op::MovImm16 {
                    rd,
                    imm16,
                    top: op1 == 0b10100,
                }
            }
            0b10010 | 0b10110 => msr_immediate_and_hints(w),
            _ => data_processing(
                w,
                Operand2::ImmA32 {
                    imm12: bits(w, 11, 0) as u16,
                },
            ),
        }
    }
}

const fn dp_op(opc: u32) -> DpOp {
    match opc & 0xF {
        0 => DpOp::And,
        1 => DpOp::Eor,
        2 => DpOp::Sub,
        3 => DpOp::Rsb,
        4 => DpOp::Add,
        5 => DpOp::Adc,
        6 => DpOp::Sbc,
        7 => DpOp::Rsc,
        8 => DpOp::Tst,
        9 => DpOp::Teq,
        10 => DpOp::Cmp,
        11 => DpOp::Cmn,
        12 => DpOp::Orr,
        13 => DpOp::Mov,
        14 => DpOp::Bic,
        _ => DpOp::Mvn,
    }
}

fn data_processing(w: u32, op2: Operand2) -> Op {
    let op = dp_op(bits(w, 24, 21));
    let s = bit(w, 20);
    let rd = reg(w, 12);
    // `SUBS PC, LR` and the other flag-setting writes to the PC return from an exception: UNPREDICTABLE at PL0.
    if s && rd.is_pc() && !op.is_compare() {
        return Op::Unpredictable;
    }
    Op::DataProc {
        op,
        s,
        rd,
        rn: reg(w, 16),
        op2,
    }
}

fn msr_immediate_and_hints(w: u32) -> Op {
    let mask = bits(w, 19, 16);
    if bit(w, 22) {
        return Op::Unpredictable; // MSR SPSR at PL0
    }
    if mask == 0 {
        return Op::Hint(match bits(w, 7, 0) {
            0 => Hint::Nop,
            1 => Hint::Yield,
            2 => Hint::Wfe,
            3 => Hint::Wfi,
            4 => Hint::Sev,
            _ => Hint::Other,
        });
    }
    if mask & 0b10 != 0 {
        return Op::Unknown; // the CPSR x field, which holds the E bit
    }
    // a write to the CPSR c field changes nothing at PL0
    Op::Msr {
        mask: MsrMask {
            nzcvq: bit(w, 19),
            g: bit(w, 18),
        },
        src: MsrSrc::Imm(arm_expand_imm(bits(w, 11, 0))),
    }
}

fn miscellaneous(w: u32) -> Op {
    let op = bits(w, 22, 21);
    match bits(w, 6, 4) {
        0b000 if bit(w, 9) => Op::Unpredictable, // banked-register MRS and MSR at PL0
        0b000 => match op {
            0b00 | 0b10 => {
                let rd = reg(w, 12);
                if op == 0b10 || rd.is_pc() {
                    Op::Unpredictable // MRS SPSR at PL0, or Rd = PC
                } else {
                    Op::Mrs { rd }
                }
            }
            0b01 => {
                let mask = bits(w, 19, 16);
                let rn = reg(w, 0);
                if mask & 0b10 != 0 {
                    Op::Unknown // the CPSR x field, which holds the E bit
                } else if mask == 0 || rn.is_pc() {
                    Op::Unpredictable
                } else {
                    Op::Msr {
                        mask: MsrMask {
                            nzcvq: bit(w, 19),
                            g: bit(w, 18),
                        },
                        src: MsrSrc::Reg(rn),
                    }
                }
            }
            _ => Op::Unpredictable, // MSR SPSR at PL0
        },
        0b001 => match op {
            0b01 => Op::BranchReg {
                rm: reg(w, 0),
                link: false,
            },
            0b11 => {
                let (rd, rm) = (reg(w, 12), reg(w, 0));
                if rd.is_pc() || rm.is_pc() {
                    Op::Unpredictable
                } else {
                    Op::Clz { rd, rm }
                }
            }
            _ => Op::Undefined,
        },
        // BXJ: ARMv8 has the trivial Jazelle implementation, in which BXJ is BX
        0b010 | 0b011 if op == 0b01 => {
            let rm = reg(w, 0);
            if rm.is_pc() {
                Op::Unpredictable
            } else {
                Op::BranchReg {
                    rm,
                    link: bit(w, 4),
                }
            }
        }
        0b101 => {
            let (rd, rn, rm) = (reg(w, 12), reg(w, 16), reg(w, 0));
            if rd.is_pc() || rn.is_pc() || rm.is_pc() {
                return Op::Unpredictable;
            }
            let op = match op {
                0b00 => QOp::Add,
                0b01 => QOp::Sub,
                0b10 => QOp::DAdd,
                _ => QOp::DSub,
            };
            Op::QArith { op, rd, rm, rn }
        }
        0b100 => {
            // CRC32 and CRC32C (ARMv8): `cond 0001 0 sz 0 Rn Rd (0)(0) C (0) 0100 Rm`
            let (rd, rn, rm) = (reg(w, 12), reg(w, 16), reg(w, 0));
            if w >> 28 != Cond::Al.bits() || op == 0b11 || rd.is_pc() || rn.is_pc() || rm.is_pc() {
                return Op::Unpredictable;
            }
            Op::Crc32 {
                size: [MemSize::B8, MemSize::B16, MemSize::B32][op as usize],
                castagnoli: bit(w, 9),
                rd,
                rn,
                rm,
            }
        }
        0b110 if op == 0b11 => Op::Unpredictable, // ERET at PL0
        0b111 => match op {
            0b01 if w >> 28 == Cond::Al.bits() => Op::Bkpt {
                imm: ((bits(w, 19, 8) << 4) | bits(w, 3, 0)) as u16,
            },
            0b01 => Op::Unpredictable,
            _ => Op::Undefined, // HVC and SMC are UNDEFINED at PL0
        },
        _ => Op::Undefined,
    }
}

fn multiply(w: u32) -> Op {
    let s = bit(w, 20);
    let (r16, r12, r8, r0) = (reg(w, 16), reg(w, 12), reg(w, 8), reg(w, 0));
    let short = |ra: Option<Reg>, sub: bool, s: bool| {
        if r16.is_pc() || r8.is_pc() || r0.is_pc() || ra.is_some_and(Reg::is_pc) {
            Op::Unpredictable
        } else {
            Op::Mul {
                rd: r16,
                rn: r0,
                rm: r8,
                ra,
                sub,
                s,
            }
        }
    };
    match bits(w, 23, 21) {
        0b000 => short(None, false, s),
        0b001 => short(Some(r12), false, s),
        0b010 if !s => {
            let (rdhi, rdlo) = (r16, r12);
            if rdhi.is_pc() || rdlo.is_pc() || r8.is_pc() || r0.is_pc() || rdhi == rdlo {
                return Op::Unpredictable;
            }
            Op::Umaal {
                rdlo,
                rdhi,
                rn: r0,
                rm: r8,
            }
        }
        0b011 if !s => short(Some(r12), true, false),
        0b010 | 0b011 => Op::Undefined,
        long => {
            let (rdhi, rdlo) = (r16, r12);
            if rdhi.is_pc() || rdlo.is_pc() || r8.is_pc() || r0.is_pc() || rdhi == rdlo {
                return Op::Unpredictable;
            }
            Op::MulLong {
                rdlo,
                rdhi,
                rn: r0,
                rm: r8,
                signed: long & 0b010 != 0,
                accumulate: long & 1 != 0,
                s,
            }
        }
    }
}

const fn excl_size(sz: u32) -> MemSize {
    match sz & 3 {
        0 => MemSize::B32,
        1 => MemSize::B64,
        2 => MemSize::B8,
        _ => MemSize::B16,
    }
}

/// `SMLA<x><y>`, `SMLAW<y>`, `SMULW<y>`, `SMLAL<x><y>`, `SMUL<x><y>`.
fn halfword_multiply(w: u32) -> Op {
    let (r16, r12, r8, r0) = (reg(w, 16), reg(w, 12), reg(w, 8), reg(w, 0));
    let (n_top, m_top) = (bit(w, 5), bit(w, 6));
    if r16.is_pc() || r8.is_pc() || r0.is_pc() {
        return Op::Unpredictable;
    }
    let ra = Some(r12);
    match bits(w, 22, 21) {
        0b00 | 0b01 if r12.is_pc() && !(bits(w, 22, 21) == 0b01 && n_top) => Op::Unpredictable,
        0b00 => Op::MulHalf {
            rd: r16,
            rn: r0,
            rm: r8,
            ra,
            n_top,
            m_top,
        },
        0b01 => Op::MulWord {
            rd: r16,
            rn: r0,
            rm: r8,
            ra: if n_top { None } else { ra }, // bit 5 set is SMULW
            m_top,
        },
        0b10 => {
            if r12.is_pc() || r12 == r16 {
                return Op::Unpredictable;
            }
            Op::MulHalfLong {
                rdlo: r12,
                rdhi: r16,
                rn: r0,
                rm: r8,
                n_top,
                m_top,
            }
        }
        _ => Op::MulHalf {
            rd: r16,
            rn: r0,
            rm: r8,
            ra: None,
            n_top,
            m_top,
        },
    }
}

fn synchronization(w: u32) -> Op {
    if !bit(w, 23) {
        return Op::Undefined; // SWP and SWPB are not in ARMv8
    }
    let size = excl_size(bits(w, 22, 21));
    let rn = reg(w, 16);
    let kind = bits(w, 9, 8); // 0b11 exclusive, 0b10 acquire/release exclusive, 0b00 acquire/release
    if kind == 0b01 || (kind == 0b00 && size == MemSize::B64) {
        return Op::Undefined;
    }
    if rn.is_pc() {
        return Op::Unpredictable;
    }
    let dword = size == MemSize::B64;
    if bit(w, 20) {
        let rt = reg(w, 12);
        if rt.is_pc() || (dword && (rt.index() % 2 == 1 || rt == Reg::LR)) {
            return Op::Unpredictable;
        }
        if kind == 0b00 {
            return Op::LoadAcq { size, rt, rn };
        }
        let rt2 = dword.then(|| Reg::from_bits(rt.index() as u32 + 1));
        Op::LoadExcl {
            size,
            rt,
            rt2,
            rn,
            offset: 0,
            acquire: kind == 0b10,
        }
    } else {
        let rt = reg(w, 0);
        if kind == 0b00 {
            return if rt.is_pc() {
                Op::Unpredictable
            } else {
                Op::StoreRel { size, rt, rn }
            };
        }
        let rd = reg(w, 12);
        let rt2 = dword.then(|| Reg::from_bits(rt.index() as u32 + 1));
        if rd.is_pc()
            || rt.is_pc()
            || rd == rn
            || rd == rt
            || (dword && (rt.index() % 2 == 1 || rt == Reg::LR || rt2 == Some(rd)))
        {
            return Op::Unpredictable;
        }
        Op::StoreExcl {
            size,
            rd,
            rt,
            rt2,
            rn,
            offset: 0,
            release: kind == 0b10,
        }
    }
}

fn addressing(w: u32, offset: MemOffset) -> Addressing {
    let index = bit(w, 24);
    Addressing {
        rn: reg(w, 16),
        offset,
        add: bit(w, 23),
        index,
        wback: !index || bit(w, 21),
    }
}

fn extra_load_store(w: u32) -> Op {
    let load = bit(w, 20);
    let rt = reg(w, 12);
    let offset = if bit(w, 22) {
        MemOffset::Imm((bits(w, 11, 8) << 4) | bits(w, 3, 0))
    } else {
        let rm = reg(w, 0);
        if rm.is_pc() {
            return Op::Unpredictable;
        }
        MemOffset::Reg {
            rm,
            kind: ShiftKind::Lsl,
            imm5: 0,
        }
    };
    let addr = addressing(w, offset);
    let wback_bad = |t: Reg| addr.wback && (addr.rn.is_pc() || addr.rn == t);
    let op2 = bits(w, 6, 5);
    if !load && op2 != 0b01 {
        // LDRD (op2 = 10) and STRD (op2 = 11), both with L = 0
        let dual_load = op2 == 0b10;
        let rt2 = Reg::from_bits(rt.index() as u32 + 1);
        if rt.index() % 2 == 1 || rt == Reg::LR || wback_bad(rt) || wback_bad(rt2) {
            return Op::Unpredictable;
        }
        if let MemOffset::Reg { rm, .. } = offset {
            if dual_load && (rm == rt || rm == rt2) {
                return Op::Unpredictable;
            }
        }
        return Op::MemDual {
            load: dual_load,
            rt,
            rt2,
            addr,
        };
    }
    let (size, signed) = match op2 {
        0b01 => (MemSize::B16, false),
        0b10 => (MemSize::B8, true),
        _ => (MemSize::B16, true),
    };
    if rt.is_pc() || wback_bad(rt) {
        return Op::Unpredictable;
    }
    Op::Mem {
        load,
        size,
        signed,
        rt,
        addr,
    }
}

/// `LDRHT`, `LDRSBT`, `LDRSHT`, `STRHT`: post-indexed, always writing back.
fn extra_load_store_unprivileged(w: u32) -> Op {
    let load = bit(w, 20);
    let op2 = bits(w, 6, 5);
    if !load && op2 != 0b01 {
        return Op::Unpredictable; // LDRD and STRD, post-indexed with W = 1
    }
    let (rt, rn) = (reg(w, 12), reg(w, 16));
    let offset = if bit(w, 22) {
        MemOffset::Imm((bits(w, 11, 8) << 4) | bits(w, 3, 0))
    } else {
        let rm = reg(w, 0);
        if rm.is_pc() {
            return Op::Unpredictable;
        }
        MemOffset::Reg {
            rm,
            kind: ShiftKind::Lsl,
            imm5: 0,
        }
    };
    if rt.is_pc() || rn.is_pc() || rn == rt {
        return Op::Unpredictable;
    }
    let (size, signed) = match op2 {
        0b01 => (MemSize::B16, false),
        0b10 => (MemSize::B8, true),
        _ => (MemSize::B16, true),
    };
    Op::Mem {
        load,
        size,
        signed,
        rt,
        addr: addressing(w, offset),
    }
}

/// `LDR`, `STR`, `LDRB`, `STRB`, and their unprivileged forms (`LDRT`, … : post-indexed with W = 1).
fn load_store_word_byte(w: u32, immediate: bool) -> Op {
    let unprivileged = !bit(w, 24) && bit(w, 21);
    let offset = if immediate {
        MemOffset::Imm(bits(w, 11, 0))
    } else {
        let rm = reg(w, 0);
        if rm.is_pc() {
            return Op::Unpredictable;
        }
        MemOffset::Reg {
            rm,
            kind: ShiftKind::from_bits(bits(w, 6, 5)),
            imm5: bits(w, 11, 7) as u8,
        }
    };
    let addr = addressing(w, offset);
    let rt = reg(w, 12);
    let byte = bit(w, 22);
    let load = bit(w, 20);
    if (addr.wback && (addr.rn.is_pc() || addr.rn == rt))
        || (byte && rt.is_pc())
        || (unprivileged && load && rt.is_pc())
    {
        return Op::Unpredictable;
    }
    Op::Mem {
        load,
        size: if byte { MemSize::B8 } else { MemSize::B32 },
        signed: false,
        rt,
        addr,
    }
}

fn media(w: u32) -> Op {
    let op1 = bits(w, 24, 20);
    let op2 = bits(w, 7, 5);
    if op1 == 0b11111 && op2 == 0b111 {
        return Op::Udf {
            imm: ((bits(w, 19, 8) << 4) | bits(w, 3, 0)) as u16,
        };
    }
    let (rd, rm) = (reg(w, 12), reg(w, 0));
    match op1 >> 3 {
        0b01 => {
            let pc_bad = rd.is_pc() || rm.is_pc();
            match (op1 & 0b111, op2) {
                (sub, 0b011) if sub != 0b001 && sub != 0b101 => {
                    let rn = reg(w, 16);
                    if pc_bad {
                        return Op::Unpredictable;
                    }
                    let (signed, size, dual) = match sub {
                        0b000 => (true, MemSize::B8, true),
                        0b010 => (true, MemSize::B8, false),
                        0b011 => (true, MemSize::B16, false),
                        0b100 => (false, MemSize::B8, true),
                        0b110 => (false, MemSize::B8, false),
                        _ => (false, MemSize::B16, false),
                    };
                    let rn = if rn.is_pc() { None } else { Some(rn) };
                    Op::Extend {
                        rd,
                        rn,
                        rm,
                        rotate: (bits(w, 11, 10) * 8) as u8,
                        signed,
                        size,
                        dual,
                    }
                }
                (0b011, 0b001) if !pc_bad => Op::Rev { rd, rm },
                (0b011, 0b101) if !pc_bad => Op::Rev16 { rd, rm },
                (0b111, 0b001) if !pc_bad => Op::Rbit { rd, rm },
                (0b111, 0b101) if !pc_bad => Op::Revsh { rd, rm },
                (0b011 | 0b111, 0b001 | 0b101) => Op::Unpredictable,
                _ => saturate_pack_select(w),
            }
        }
        0b10 => match (op1, op2) {
            (0b10001 | 0b10011, 0b000) if bits(w, 15, 12) == 0b1111 => {
                let (rd, rm, rn) = (reg(w, 16), reg(w, 8), reg(w, 0));
                if rd.is_pc() || rm.is_pc() || rn.is_pc() {
                    Op::Unpredictable
                } else {
                    Op::Div {
                        rd,
                        rn,
                        rm,
                        signed: op1 == 0b10001,
                    }
                }
            }
            _ => signed_multiply(w),
        },
        0b11 => {
            let lsb = bits(w, 11, 7);
            let hi = bits(w, 20, 16);
            let rn = reg(w, 0);
            match op1 & 0b11110 {
                0b11010 | 0b11110 if op2 & 0b011 == 0b010 => {
                    if rd.is_pc() || rn.is_pc() || lsb + hi > 31 {
                        Op::Unpredictable
                    } else {
                        Op::Bfx {
                            rd,
                            rn,
                            lsb: lsb as u8,
                            width: (hi + 1) as u8,
                            signed: op1 & 0b11110 == 0b11010,
                        }
                    }
                }
                0b11100 if op2 & 0b011 == 0b000 => {
                    if rd.is_pc() || hi < lsb {
                        Op::Unpredictable
                    } else {
                        Op::Bfi {
                            rd,
                            rn: if rn.is_pc() { None } else { Some(rn) },
                            lsb: lsb as u8,
                            msb: hi as u8,
                        }
                    }
                }
                _ if op1 == 0b11000 && op2 == 0b000 => {
                    let (rd, ra, rm, rn) = (reg(w, 16), reg(w, 12), reg(w, 8), reg(w, 0));
                    if rd.is_pc() || rm.is_pc() || rn.is_pc() {
                        return Op::Unpredictable;
                    }
                    Op::Usad8 {
                        rd,
                        rn,
                        rm,
                        ra: if ra.is_pc() { None } else { Some(ra) },
                    }
                }
                _ => Op::Undefined,
            }
        }
        _ => parallel(w),
    }
}

/// The parallel additions and subtractions (`cond 0110 0 op1 Rn Rd 1111 op2 1 Rm`).
fn parallel(w: u32) -> Op {
    let kind = match bits(w, 22, 20) {
        0b001 => ParKind::S,
        0b010 => ParKind::Q,
        0b011 => ParKind::Sh,
        0b101 => ParKind::U,
        0b110 => ParKind::Uq,
        0b111 => ParKind::Uh,
        _ => return Op::Undefined,
    };
    let op = match bits(w, 7, 5) {
        0b000 => ParOp::Add16,
        0b001 => ParOp::Asx,
        0b010 => ParOp::Sax,
        0b011 => ParOp::Sub16,
        0b100 => ParOp::Add8,
        0b111 => ParOp::Sub8,
        _ => return Op::Undefined,
    };
    let (rd, rn, rm) = (reg(w, 12), reg(w, 16), reg(w, 0));
    if rd.is_pc() || rn.is_pc() || rm.is_pc() {
        return Op::Unpredictable;
    }
    Op::Parallel {
        op,
        kind,
        rd,
        rn,
        rm,
    }
}

/// `PKH`, `SEL`, `SSAT`, `USAT`, `SSAT16`, `USAT16` (media op1 = 01xxx, after the extends and reversals).
fn saturate_pack_select(w: u32) -> Op {
    let (rd, rn, rm) = (reg(w, 12), reg(w, 16), reg(w, 0));
    let op1 = bits(w, 22, 20);
    let op2 = bits(w, 7, 5);
    let pc_bad = |regs: &[Reg]| regs.iter().any(|r| r.is_pc());
    match (op1, op2) {
        (0b000, _) if op2 & 1 == 0 => {
            if pc_bad(&[rd, rn, rm]) {
                return Op::Unpredictable;
            }
            Op::Pkh {
                rd,
                rn,
                rm,
                top: bit(w, 6),
                imm5: bits(w, 11, 7) as u8,
            }
        }
        (0b000, 0b101) => {
            if pc_bad(&[rd, rn, rm]) {
                return Op::Unpredictable;
            }
            Op::Sel { rd, rn, rm }
        }
        (0b010 | 0b011 | 0b110 | 0b111, _) if op2 & 1 == 0 => {
            // SSAT Rd, #sat, Rn{, shift}: Rn is bits 3:0, the saturation width bits 20:16
            if pc_bad(&[rd, rm]) {
                return Op::Unpredictable;
            }
            let signed = op1 & 0b100 == 0;
            let sat = bits(w, 20, 16) as u8;
            Op::Sat {
                rd,
                rn: rm,
                signed,
                bits: if signed { sat + 1 } else { sat },
                kind: if bit(w, 6) {
                    ShiftKind::Asr
                } else {
                    ShiftKind::Lsl
                },
                imm5: bits(w, 11, 7) as u8,
            }
        }
        (0b010 | 0b110, 0b001) => {
            if pc_bad(&[rd, rm]) {
                return Op::Unpredictable;
            }
            let signed = op1 == 0b010;
            let sat = bits(w, 19, 16) as u8;
            Op::Sat16 {
                rd,
                rn: rm,
                signed,
                bits: if signed { sat + 1 } else { sat },
            }
        }
        _ => Op::Undefined,
    }
}

/// `SMLAD`, `SMUAD`, `SMLSD`, `SMUSD`, `SMLALD`, `SMLSLD`, `SMMLA`, `SMMUL`, `SMMLS` (media op1 = 10xxx). The fields
/// are `Rd` (or `RdHi`) 19:16, `Ra` (or `RdLo`) 15:12, `Rm` 11:8 and `Rn` 3:0.
fn signed_multiply(w: u32) -> Op {
    let (rd, ra, rm, rn) = (reg(w, 16), reg(w, 12), reg(w, 8), reg(w, 0));
    let op2 = bits(w, 7, 5);
    let flag = bit(w, 5); // M (swap) or R (round)
    let acc = if ra.is_pc() { None } else { Some(ra) };
    let op = match (bits(w, 24, 20), op2 >> 1) {
        (0b10000, sub @ (0b00 | 0b01)) => Op::MulDual {
            rd,
            rn,
            rm,
            ra: acc,
            sub: sub == 0b01,
            swap: flag,
        },
        (0b10100, sub @ (0b00 | 0b01)) => {
            if ra.is_pc() || ra == rd {
                return Op::Unpredictable;
            }
            Op::MulDualLong {
                rdlo: ra,
                rdhi: rd,
                rn,
                rm,
                sub: sub == 0b01,
                swap: flag,
            }
        }
        (0b10101, 0b00) => Op::MulHigh {
            rd,
            rn,
            rm,
            ra: acc,
            sub: false,
            round: flag,
        },
        (0b10101, 0b11) => {
            if ra.is_pc() {
                return Op::Unpredictable;
            }
            Op::MulHigh {
                rd,
                rn,
                rm,
                ra: acc,
                sub: true,
                round: flag,
            }
        }
        _ => return Op::Undefined,
    };
    if rd.is_pc() || rm.is_pc() || rn.is_pc() {
        return Op::Unpredictable;
    }
    op
}

fn block_transfer(w: u32) -> Op {
    if bit(w, 22) {
        return Op::Unpredictable; // the user-bank and exception-return forms, at PL0
    }
    let rn = reg(w, 16);
    let regs = bits(w, 15, 0) as u16;
    let load = bit(w, 20);
    let wback = bit(w, 21);
    let rn_listed = regs & (1 << rn.index()) != 0;
    if regs == 0 || rn.is_pc() {
        return Op::Unpredictable;
    }
    // LDM with writeback and Rn listed is UNPREDICTABLE. STM stores an UNKNOWN value for Rn when it is not the
    // lowest register, and still runs.
    if wback && rn_listed && load {
        return Op::Unpredictable;
    }
    let mode = match (bit(w, 24), bit(w, 23)) {
        (false, true) => BlockMode::Ia,
        (true, true) => BlockMode::Ib,
        (false, false) => BlockMode::Da,
        (true, false) => BlockMode::Db,
    };
    Op::MemMulti {
        load,
        rn,
        regs,
        mode,
        wback,
    }
}

fn coprocessor_and_svc(w: u32) -> Op {
    if bits(w, 27, 24) == 0b1111 {
        return Op::Svc {
            imm: w & 0x00FF_FFFF,
        };
    }
    coprocessor(w, false)
}

/// The coprocessor space (bits 27:25 = 110 or bits 27:24 = 1110). T32 uses it too (`t32`): there, `hw0 << 16 | hw1`
/// of an instruction whose first halfword starts with 0b1110 is the same word as in A32 with condition AL.
pub(super) fn coprocessor(w: u32, t32: bool) -> Op {
    let coproc = bits(w, 11, 8);
    match coproc {
        10 | 11 => return vfp::decode(w, t32),
        14 | 15 => {}
        _ => return Op::Undefined,
    }
    if bits(w, 27, 21) == 0b110_0010 {
        let (rt, rt2) = (reg(w, 12), reg(w, 16));
        if coproc != 15 {
            return Op::Unknown;
        }
        if rt.is_pc() || rt2.is_pc() || (bit(w, 20) && rt == rt2) {
            return Op::Unpredictable;
        }
        return Op::Cp15Pair {
            load: bit(w, 20),
            opc1: bits(w, 7, 4) as u8,
            crm: bits(w, 3, 0) as u8,
            rt,
            rt2,
        };
    }
    if bits(w, 27, 24) == 0b1110 && bit(w, 4) && coproc == 15 {
        return Op::Cp15 {
            load: bit(w, 20),
            opc1: bits(w, 23, 21) as u8,
            crn: bits(w, 19, 16) as u8,
            crm: bits(w, 3, 0) as u8,
            opc2: bits(w, 7, 5) as u8,
            rt: reg(w, 12),
        };
    }
    Op::Unknown // CDP, LDC, STC, CP14
}

fn unconditional(w: u32, addr: u32) -> Op {
    if bits(w, 27, 25) == 0b101 {
        let offset = ((((w & 0x00FF_FFFF) << 8) as i32 >> 6) as u32) | (u32::from(bit(w, 24)) << 1);
        return Op::Branch {
            target: addr.wrapping_add(8).wrapping_add(offset),
            link: true,
            to: ExecState::T32,
        };
    }
    if w == 0xF57F_F01F {
        return Op::ClearExcl;
    }
    let option = (w & 0xF) as u8;
    match w & 0xFFFF_FFF0 {
        0xF57F_F040 => {
            return Op::Barrier {
                kind: Barrier::Dsb,
                option,
            };
        }
        0xF57F_F050 => {
            return Op::Barrier {
                kind: Barrier::Dmb,
                option,
            };
        }
        0xF57F_F060 => {
            return Op::Barrier {
                kind: Barrier::Isb,
                option,
            };
        }
        _ => {}
    }
    if w & 0xFF30_F000 == 0xF510_F000
        || w & 0xFF70_F000 == 0xF450_F000
        || w & 0xFF30_F010 == 0xF710_F000
        || w & 0xFF70_F010 == 0xF650_F000
    {
        return Op::Hint(Hint::Preload);
    }
    if w & 0xFFFF_FDFF == 0xF101_0000 {
        return Op::Undefined; // SETEND ends the block with Halt Undefined (arm32.md §4.3)
    }
    if w & 0xFFF1_0020 == 0xF100_0000 {
        return cps(bits(w, 19, 18), bit(w, 17), bits(w, 8, 6), bits(w, 4, 0));
    }
    if w & 0xFE50_0000 == 0xF840_0000 || w & 0xFE50_0000 == 0xF810_0000 {
        return Op::Unpredictable; // SRS and RFE at PL0
    }
    if w >> 25 == 0b111_1001 {
        return neon::data_processing(w);
    }
    if w >> 24 == 0xF4 && !bit(w, 20) {
        return neon::load_store(w);
    }
    if bits(w, 27, 24) == 0b1110 && bits(w, 11, 9) == 0b101 && !bit(w, 4) {
        return vfp::decode_unconditional(w); // VSEL, VMAXNM, VMINNM, VRINT{A,N,P,M}, VCVT{A,N,P,M}
    }
    Op::Undefined
}

/// `CPS` from its fields: the ARMv8-A UNPREDICTABLE cases, otherwise a NOP, since it changes nothing at PL0.
/// T32 uses it too.
pub(super) fn cps(imod: u32, m: bool, aif: u32, mode: u32) -> Op {
    let enable_or_disable = imod & 0b10 != 0;
    if (mode != 0 && !m) || (enable_or_disable == (aif == 0)) || imod == 0b01 || (imod == 0 && !m) {
        return Op::Unpredictable;
    }
    Op::Hint(Hint::Other)
}
