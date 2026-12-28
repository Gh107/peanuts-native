// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! The T32 decoder, by the encoding tables of the ARM Architecture Reference Manual (ARMv7-A/R chapter A6). It lowers
//! into the same [`Op`] as A32. What is not handled yet decodes as [`Op::Unknown`]: `MSR` to the CPSR `x` field,
//! and the coprocessor instructions other than CP15 transfers and VFP. The system-level forms follow the A32 rules
//! for EL0 (see [`super::a32`]); `SMC` and `HVC` are UNDEFINED there.
//!
//! Two T32 forms read the PC word-aligned ([`DecodedInsn::literal_base`]): a [`Op::Mem`], [`Op::MemDual`] or
//! [`Op::FpMem`] with `rn` = PC (the literal loads), and a [`Op::DataProc`] with `rn` = PC and an [`Operand2::Imm`]
//! (`ADR`).
//!
//! IT rules (spec §4.3): an instruction inside an IT block takes its condition from ITSTATE; `IT`, `CBZ`/`CBNZ` and the
//! conditional `B` are UNPREDICTABLE inside one, and a branch there must be its last instruction.

use super::{
    Addressing, Barrier, BlockMode, DecodedInsn, DpOp, Hint, MemOffset, MemSize, MsrMask, MsrSrc,
    Op, Operand2, ParKind, ParOp, QOp, a32, neon, vfp,
};
use crate::isa::{Cond, ExecState, ItState, Reg, ShiftKind};

#[inline]
const fn bits(w: u32, hi: u32, lo: u32) -> u32 {
    (w >> lo) & ((1u32 << (hi - lo + 1)) - 1)
}

#[inline]
const fn bit(w: u32, n: u32) -> bool {
    (w >> n) & 1 != 0
}

/// Sign-extends the low `width` bits of `value`.
#[inline]
const fn sext(value: u32, width: u32) -> u32 {
    let shift = 32 - width;
    ((value << shift) as i32 >> shift) as u32
}

/// The value of a T32 modified immediate (`ThumbExpandImm`). A replicated pattern with `imm8` = 0 is UNPREDICTABLE;
/// it gives 0 here.
pub const fn thumb_expand_imm(imm12: u32) -> u32 {
    let imm8 = imm12 & 0xFF;
    if imm12 >> 10 & 3 == 0 {
        match imm12 >> 8 & 3 {
            0 => imm8,
            1 => imm8 << 16 | imm8,
            2 => imm8 << 24 | imm8 << 8,
            _ => imm8 * 0x0101_0101,
        }
    } else {
        (0x80 | imm12 & 0x7F).rotate_right(imm12 >> 7 & 0x1F)
    }
}

/// Whether `hw0` is the first halfword of a 32-bit instruction.
pub const fn is_32bit(hw0: u16) -> bool {
    matches!(hw0 >> 11, 0b11101..=0b11111)
}

/// Decodes the T32 instruction at `addr` whose first halfword is `hw0`; `hw1` is the halfword after it, used only when
/// [`is_32bit`] holds. `it` is ITSTATE for this instruction.
pub fn decode_t32(hw0: u16, hw1: u16, addr: u32, it: ItState) -> DecodedInsn {
    let wide = is_32bit(hw0);
    let (raw, width) = if wide {
        (u32::from(hw0) | (u32::from(hw1) << 16), 4)
    } else {
        (u32::from(hw0), 2)
    };
    let (op, encoded_cond) = if wide {
        decode_32(u32::from(hw0), u32::from(hw1), addr, it)
    } else {
        decode_16(u32::from(hw0), addr, it)
    };
    let cond = encoded_cond.unwrap_or(it.cond());
    DecodedInsn {
        addr,
        raw,
        width,
        state: ExecState::T32,
        cond,
        op,
    }
}

/// A branch inside an IT block must be its last instruction.
fn branch_in_it(it: ItState, op: Op) -> Op {
    if it.in_it() && !it.is_last() {
        Op::Unpredictable
    } else {
        op
    }
}

const fn low(hw: u32, lo: u32) -> Reg {
    Reg::from_bits((hw >> lo) & 7)
}

const R0: Reg = Reg::from_bits(0);

fn dp(op: DpOp, s: bool, rd: Reg, rn: Reg, op2: Operand2) -> Op {
    Op::DataProc { op, s, rd, rn, op2 }
}

const fn plain(rm: Reg) -> Operand2 {
    Operand2::ShiftImm {
        rm,
        kind: ShiftKind::Lsl,
        imm5: 0,
    }
}

fn mem16(load: bool, size: MemSize, signed: bool, rt: Reg, rn: Reg, offset: MemOffset) -> Op {
    let addr = Addressing {
        rn,
        offset,
        add: true,
        index: true,
        wback: false,
    };
    Op::Mem {
        load,
        size,
        signed,
        rt,
        addr,
    }
}

fn decode_16(hw: u32, addr: u32, it: ItState) -> (Op, Option<Cond>) {
    // 16-bit data-processing instructions set flags only outside an IT block (spec §4.3).
    let s = !it.in_it();
    let op = match bits(hw, 15, 10) {
        0b00_0000..=0b00_1111 => shift_add_sub_move_compare(hw, s, it),
        0b01_0000 => data_processing_16(hw, s),
        0b01_0001 => special_data_and_branch(hw, it),
        0b01_0010 | 0b01_0011 => {
            let offset = MemOffset::Imm(bits(hw, 7, 0) << 2);
            mem16(true, MemSize::B32, false, low(hw, 8), Reg::PC, offset) // LDR (literal)
        }
        0b01_0100..=0b10_0111 => load_store_16(hw),
        0b10_1000 | 0b10_1001 => dp(
            DpOp::Add,
            false,
            low(hw, 8),
            Reg::PC,
            Operand2::Imm(bits(hw, 7, 0) << 2),
        ), // ADR
        0b10_1010 | 0b10_1011 => dp(
            DpOp::Add,
            false,
            low(hw, 8),
            Reg::SP,
            Operand2::Imm(bits(hw, 7, 0) << 2),
        ),
        0b10_1100..=0b10_1111 => misc_16(hw, addr, it),
        0b11_0000..=0b11_0011 => load_store_multiple_16(hw),
        0b11_0100..=0b11_0111 => return conditional_branch_svc_udf(hw, addr, it),
        0b11_1000 | 0b11_1001 => {
            let target = addr
                .wrapping_add(4)
                .wrapping_add(sext(bits(hw, 10, 0) << 1, 12));
            branch_in_it(
                it,
                Op::Branch {
                    target,
                    link: false,
                    to: ExecState::T32,
                },
            )
        }
        _ => Op::Unknown, // a 32-bit first halfword; never reached through decode_t32
    };
    (op, None)
}

fn shift_add_sub_move_compare(hw: u32, s: bool, it: ItState) -> Op {
    let (rd, r3, r6) = (low(hw, 0), low(hw, 3), low(hw, 6));
    let rdn = low(hw, 8);
    let imm8 = bits(hw, 7, 0);
    match bits(hw, 13, 11) {
        kind @ 0b000..=0b010 => {
            let imm5 = bits(hw, 10, 6) as u8;
            if kind == 0 && imm5 == 0 && it.in_it() {
                return Op::Unpredictable; // MOVS Rd, Rm (T2) inside an IT block
            }
            dp(
                DpOp::Mov,
                s,
                rd,
                R0,
                Operand2::ShiftImm {
                    rm: r3,
                    kind: ShiftKind::from_bits(kind),
                    imm5,
                },
            )
        }
        0b011 => match bits(hw, 10, 9) {
            0b00 => dp(DpOp::Add, s, rd, r3, plain(r6)),
            0b01 => dp(DpOp::Sub, s, rd, r3, plain(r6)),
            0b10 => dp(DpOp::Add, s, rd, r3, Operand2::Imm(bits(hw, 8, 6))),
            _ => dp(DpOp::Sub, s, rd, r3, Operand2::Imm(bits(hw, 8, 6))),
        },
        0b100 => dp(DpOp::Mov, s, rdn, R0, Operand2::Imm(imm8)),
        0b101 => dp(DpOp::Cmp, true, R0, rdn, Operand2::Imm(imm8)),
        0b110 => dp(DpOp::Add, s, rdn, rdn, Operand2::Imm(imm8)),
        _ => dp(DpOp::Sub, s, rdn, rdn, Operand2::Imm(imm8)),
    }
}

fn data_processing_16(hw: u32, s: bool) -> Op {
    use DpOp::*;
    let (rdn, rm) = (low(hw, 0), low(hw, 3));
    let shift = |kind| {
        dp(
            Mov,
            s,
            rdn,
            R0,
            Operand2::ShiftReg {
                rm: rdn,
                kind,
                rs: rm,
            },
        )
    };
    match bits(hw, 9, 6) {
        0 => dp(And, s, rdn, rdn, plain(rm)),
        1 => dp(Eor, s, rdn, rdn, plain(rm)),
        2 => shift(ShiftKind::Lsl),
        3 => shift(ShiftKind::Lsr),
        4 => shift(ShiftKind::Asr),
        5 => dp(Adc, s, rdn, rdn, plain(rm)),
        6 => dp(Sbc, s, rdn, rdn, plain(rm)),
        7 => shift(ShiftKind::Ror),
        8 => dp(Tst, true, R0, rdn, plain(rm)),
        9 => dp(Rsb, s, rdn, rm, Operand2::Imm(0)), // RSBS Rd, Rn, #0 (NEGS)
        10 => dp(Cmp, true, R0, rdn, plain(rm)),
        11 => dp(Cmn, true, R0, rdn, plain(rm)),
        12 => dp(Orr, s, rdn, rdn, plain(rm)),
        13 => Op::Mul {
            rd: rdn,
            rn: rm,
            rm: rdn,
            ra: None,
            sub: false,
            s,
        },
        14 => dp(Bic, s, rdn, rdn, plain(rm)),
        _ => dp(Mvn, s, rdn, R0, plain(rm)),
    }
}

fn special_data_and_branch(hw: u32, it: ItState) -> Op {
    let rm = Reg::from_bits(bits(hw, 6, 3));
    let rdn = Reg::from_bits((u32::from(bit(hw, 7)) << 3) | bits(hw, 2, 0));
    match bits(hw, 9, 8) {
        0b00 => {
            if rdn.is_pc() && rm.is_pc() {
                return Op::Unpredictable;
            }
            let op = dp(DpOp::Add, false, rdn, rdn, plain(rm));
            if rdn.is_pc() {
                branch_in_it(it, op)
            } else {
                op
            }
        }
        0b01 => {
            if (rdn.index() < 8 && rm.index() < 8) || rdn.is_pc() || rm.is_pc() {
                return Op::Unpredictable;
            }
            dp(DpOp::Cmp, true, R0, rdn, plain(rm))
        }
        0b10 => {
            let op = dp(DpOp::Mov, false, rdn, R0, plain(rm));
            if rdn.is_pc() {
                branch_in_it(it, op)
            } else {
                op
            }
        }
        _ => {
            let link = bit(hw, 7);
            if bits(hw, 2, 0) != 0 || (link && rm.is_pc()) {
                return Op::Unpredictable;
            }
            branch_in_it(it, Op::BranchReg { rm, link })
        }
    }
}

fn load_store_16(hw: u32) -> Op {
    use MemSize::*;
    let (rt, rn) = (low(hw, 0), low(hw, 3));
    let imm5 = bits(hw, 10, 6);
    let load = bit(hw, 11);
    match bits(hw, 15, 12) {
        0b0101 => {
            let (load, size, signed) = match bits(hw, 11, 9) {
                0b000 => (false, B32, false),
                0b001 => (false, B16, false),
                0b010 => (false, B8, false),
                0b011 => (true, B8, true),
                0b100 => (true, B32, false),
                0b101 => (true, B16, false),
                0b110 => (true, B8, false),
                _ => (true, B16, true),
            };
            let offset = MemOffset::Reg {
                rm: low(hw, 6),
                kind: ShiftKind::Lsl,
                imm5: 0,
            };
            mem16(load, size, signed, rt, rn, offset)
        }
        0b0110 => mem16(load, B32, false, rt, rn, MemOffset::Imm(imm5 << 2)),
        0b0111 => mem16(load, B8, false, rt, rn, MemOffset::Imm(imm5)),
        0b1000 => mem16(load, B16, false, rt, rn, MemOffset::Imm(imm5 << 1)),
        _ => mem16(
            load,
            B32,
            false,
            low(hw, 8),
            Reg::SP,
            MemOffset::Imm(bits(hw, 7, 0) << 2),
        ),
    }
}

fn misc_16(hw: u32, addr: u32, it: ItState) -> Op {
    let (rd, rm) = (low(hw, 0), low(hw, 3));
    let pc = addr.wrapping_add(4);
    if hw & 0xF500 == 0xB100 {
        let offset = (u32::from(bit(hw, 9)) << 6) | (bits(hw, 7, 3) << 1);
        let op = Op::CompareBranch {
            rn: low(hw, 0),
            target: pc.wrapping_add(offset),
            nonzero: bit(hw, 11),
        };
        return if it.in_it() { Op::Unpredictable } else { op };
    }
    match bits(hw, 11, 8) {
        0b0000 => {
            let op = if bit(hw, 7) { DpOp::Sub } else { DpOp::Add };
            dp(
                op,
                false,
                Reg::SP,
                Reg::SP,
                Operand2::Imm(bits(hw, 6, 0) << 2),
            )
        }
        0b0010 => {
            let (signed, size) = match bits(hw, 7, 6) {
                0b00 => (true, MemSize::B16),
                0b01 => (true, MemSize::B8),
                0b10 => (false, MemSize::B16),
                _ => (false, MemSize::B8),
            };
            Op::Extend {
                rd,
                rn: None,
                rm,
                rotate: 0,
                signed,
                size,
                dual: false,
            }
        }
        0b0100 | 0b0101 => {
            let regs = (bits(hw, 7, 0) | (u32::from(bit(hw, 8)) << 14)) as u16;
            if regs == 0 {
                return Op::Unpredictable;
            }
            Op::MemMulti {
                load: false,
                rn: Reg::SP,
                regs,
                mode: BlockMode::Db,
                wback: true,
            }
        }
        0b0110 if hw & 0xFFF7 == 0xB650 => Op::Undefined, // SETEND (spec §4.3)
        0b0110 if hw & 0xFFE8 == 0xB660 => {
            // CPS: im (bit 4) = 1 disables
            if it.in_it() {
                return Op::Unpredictable;
            }
            a32::cps(0b10 | bits(hw, 4, 4), false, bits(hw, 2, 0), 0)
        }
        0b1010 => match bits(hw, 7, 6) {
            0b00 => Op::Rev { rd, rm },
            0b01 => Op::Rev16 { rd, rm },
            0b11 => Op::Revsh { rd, rm },
            _ => Op::Undefined, // HLT, UNDEFINED while halting debug is off, as at PL0
        },
        0b1100 | 0b1101 => {
            let regs = (bits(hw, 7, 0) | (u32::from(bit(hw, 8)) << 15)) as u16;
            if regs == 0 {
                return Op::Unpredictable;
            }
            let op = Op::MemMulti {
                load: true,
                rn: Reg::SP,
                regs,
                mode: BlockMode::Ia,
                wback: true,
            };
            if regs & 0x8000 != 0 {
                branch_in_it(it, op)
            } else {
                op
            }
        }
        0b1110 => Op::Bkpt {
            imm: bits(hw, 7, 0) as u16,
        },
        0b1111 => if_then_or_hint(hw, it),
        _ => Op::Undefined,
    }
}

fn load_store_multiple_16(hw: u32) -> Op {
    let rn = low(hw, 8);
    let regs = bits(hw, 7, 0) as u16;
    let rn_bit = 1u16 << rn.index();
    if regs == 0 {
        return Op::Unpredictable;
    }
    if bit(hw, 11) {
        // LDM: writeback unless Rn is in the list
        Op::MemMulti {
            load: true,
            rn,
            regs,
            mode: BlockMode::Ia,
            wback: regs & rn_bit == 0,
        }
    } else {
        // STM always writes back; storing Rn when it is not the lowest register stores an UNKNOWN value
        if regs & rn_bit != 0 && regs & (rn_bit - 1) != 0 {
            return Op::Unpredictable;
        }
        Op::MemMulti {
            load: false,
            rn,
            regs,
            mode: BlockMode::Ia,
            wback: true,
        }
    }
}

fn conditional_branch_svc_udf(hw: u32, addr: u32, it: ItState) -> (Op, Option<Cond>) {
    match bits(hw, 11, 8) {
        0b1110 => (
            Op::Udf {
                imm: bits(hw, 7, 0) as u16,
            },
            None,
        ),
        0b1111 => (
            Op::Svc {
                imm: bits(hw, 7, 0),
            },
            None,
        ),
        cond => {
            let target = addr
                .wrapping_add(4)
                .wrapping_add(sext(bits(hw, 7, 0) << 1, 9));
            let op = Op::Branch {
                target,
                link: false,
                to: ExecState::T32,
            };
            (
                if it.in_it() { Op::Unpredictable } else { op },
                Some(Cond::from_bits(cond)),
            )
        }
    }
}

fn if_then_or_hint(hw: u32, it: ItState) -> Op {
    let firstcond = bits(hw, 7, 4);
    let mask = bits(hw, 3, 0);
    if mask == 0 {
        return Op::Hint(match firstcond {
            0 => Hint::Nop,
            1 => Hint::Yield,
            2 => Hint::Wfe,
            3 => Hint::Wfi,
            4 => Hint::Sev,
            _ => Hint::Other,
        });
    }
    if it.in_it() || firstcond == 0b1111 || (firstcond == 0b1110 && mask.count_ones() != 1) {
        return Op::Unpredictable;
    }
    Op::It {
        firstcond: Cond::from_bits(firstcond),
        mask: mask as u8,
    }
}

fn decode_32(hw0: u32, hw1: u32, addr: u32, it: ItState) -> (Op, Option<Cond>) {
    let pc = addr.wrapping_add(4);
    // UDF (T2) sits inside the branch and miscellaneous-control space, so it is matched first.
    if hw0 & 0xFFF0 == 0xF7F0 && hw1 & 0xF000 == 0xA000 {
        return (
            Op::Udf {
                imm: ((bits(hw0, 3, 0) << 12) | bits(hw1, 11, 0)) as u16,
            },
            None,
        );
    }
    let op2 = bits(hw0, 10, 4);
    // Advanced SIMD data processing (`111U 1111 …`)
    if hw0 & 0xEF00 == 0xEF00 {
        return (
            neon::data_processing(neon::from_t32_data((hw0 << 16) | hw1)),
            None,
        );
    }
    let op = match bits(hw0, 12, 11) {
        0b01 if op2 & 0b110_0100 == 0b000_0000 => load_store_multiple_32(hw0, hw1, it),
        0b01 if op2 & 0b110_0100 == 0b000_0100 => dual_exclusive_table(hw0, hw1, it),
        0b01 if op2 & 0b110_0000 == 0b010_0000 => data_processing_shifted(hw0, hw1),
        0b10 if bit(hw1, 15) => return branches_and_misc(hw0, hw1, pc, it),
        0b10 if op2 & 0b010_0000 == 0 => data_processing_modified_imm(hw0, hw1),
        0b10 => plain_binary_imm(hw0, hw1),
        0b11 if op2 & 0b111_0001 == 0b001_0000 => {
            neon::load_store(neon::from_t32_load_store((hw0 << 16) | hw1))
        }
        0b11 if op2 & 0b110_0000 == 0 => load_store_single(hw0, hw1, it),
        0b11 if op2 & 0b111_0000 == 0b010_0000 => data_processing_register(hw0, hw1, it),
        0b11 if op2 & 0b111_1000 == 0b011_0000 => multiply_32(hw0, hw1),
        0b11 if op2 & 0b111_1000 == 0b011_1000 => long_multiply_divide(hw0, hw1),
        // MRC, MCR, MRRC, MCRR and VFP: the A32 word with condition AL. hw0 = 0b1110_1111… is Advanced SIMD in T32,
        // matched above (it is SVC in A32).
        _ if matches!(bits(hw0, 15, 8), 0xEC..=0xEE) => a32::coprocessor((hw0 << 16) | hw1, true),
        // The ARMv8 VFP forms with condition 1111; they are UNPREDICTABLE inside an IT block
        _ if bits(hw0, 15, 8) == 0b1111_1110 && bits(hw1, 11, 9) == 0b101 && !bit(hw1, 4) => {
            if it.in_it() {
                Op::Unpredictable
            } else {
                vfp::decode_unconditional((hw0 << 16) | hw1)
            }
        }
        _ => Op::Unknown,
    };
    (op, None)
}

const fn r(w: u32, lo: u32) -> Reg {
    Reg::from_bits(w >> lo)
}

const fn sp_or_pc(reg: Reg) -> bool {
    reg.index() == 13 || reg.is_pc()
}

/// The data-processing operations of the shifted-register and modified-immediate forms, with their aliases and the
/// ARM ARM's UNPREDICTABLE register rules. `rm` is the register of the shifted-register form.
fn data_processing_t32(opc: u32, s: bool, rd: Reg, rn: Reg, op2: Operand2, rm: Option<Reg>) -> Op {
    use DpOp::*;
    let (op, compare) = match opc {
        0b0000 => (And, Some(Tst)),
        0b0001 => (Bic, None),
        0b0010 if rn.is_pc() => (Mov, None),
        0b0010 => (Orr, None),
        0b0011 if rn.is_pc() => (Mvn, None),
        0b0011 => (Orn, None),
        0b0100 => (Eor, Some(Teq)),
        0b1000 => (Add, Some(Cmn)),
        0b1010 => (Adc, None),
        0b1011 => (Sbc, None),
        0b1101 => (Sub, Some(Cmp)),
        0b1110 => (Rsb, None),
        _ => return Op::Undefined,
    };
    let op = match compare {
        Some(c) if rd.is_pc() && s => c,
        _ if rd.is_pc() => return Op::Unpredictable,
        _ => op,
    };
    let sp_arith = matches!(op, Add | Sub | Cmp | Cmn) && rn.index() == 13;
    let plain_move = op == Mov && !s && op2 == plain(rm.unwrap_or(Reg::PC));
    if (rd.index() == 13 && !(sp_arith && op != Cmp && op != Cmn) && !plain_move)
        || (op.uses_rn() && (rn.is_pc() || (rn.index() == 13 && !sp_arith)))
        || rm.is_some_and(|m| m.is_pc() || (m.index() == 13 && !plain_move))
    {
        return Op::Unpredictable;
    }
    dp(op, s, rd, rn, op2)
}

fn data_processing_shifted(hw0: u32, hw1: u32) -> Op {
    if bit(hw1, 15) {
        return Op::Unpredictable; // a should-be-zero bit
    }
    if bits(hw0, 8, 5) == 0b0110 {
        return pkh(hw0, hw1);
    }
    let rm = r(hw1, 0);
    let imm5 = ((bits(hw1, 14, 12) << 2) | bits(hw1, 7, 6)) as u8;
    let op2 = Operand2::ShiftImm {
        rm,
        kind: ShiftKind::from_bits(bits(hw1, 5, 4)),
        imm5,
    };
    data_processing_t32(
        bits(hw0, 8, 5),
        bit(hw0, 4),
        r(hw1, 8),
        r(hw0, 0),
        op2,
        Some(rm),
    )
}

/// `PKHBT`, `PKHTB`: the shifted-register opcode 0110.
fn pkh(hw0: u32, hw1: u32) -> Op {
    if bit(hw0, 4) || bit(hw1, 4) {
        return Op::Undefined; // S = 1 or T = 1
    }
    let (rd, rn, rm) = (r(hw1, 8), r(hw0, 0), r(hw1, 0));
    if sp_or_pc(rd) || sp_or_pc(rn) || sp_or_pc(rm) {
        return Op::Unpredictable;
    }
    Op::Pkh {
        rd,
        rn,
        rm,
        top: bit(hw1, 5),
        imm5: ((bits(hw1, 14, 12) << 2) | bits(hw1, 7, 6)) as u8,
    }
}

fn data_processing_modified_imm(hw0: u32, hw1: u32) -> Op {
    let imm12 =
        ((u32::from(bit(hw0, 10)) << 11) | (bits(hw1, 14, 12) << 8) | bits(hw1, 7, 0)) as u16;
    data_processing_t32(
        bits(hw0, 8, 5),
        bit(hw0, 4),
        r(hw1, 8),
        r(hw0, 0),
        Operand2::ImmT32 { imm12 },
        None,
    )
}

fn plain_binary_imm(hw0: u32, hw1: u32) -> Op {
    let (rd, rn) = (r(hw1, 8), r(hw0, 0));
    let imm12 = (u32::from(bit(hw0, 10)) << 11) | (bits(hw1, 14, 12) << 8) | bits(hw1, 7, 0);
    let lsb = (bits(hw1, 14, 12) << 2) | bits(hw1, 7, 6);
    let hi = bits(hw1, 4, 0);
    match bits(hw0, 8, 4) {
        op @ (0b00000 | 0b01010) => {
            // ADDW and SUBW; Rn = PC is ADR
            if rd.is_pc() || (rd.index() == 13 && rn.index() != 13) {
                return Op::Unpredictable;
            }
            let op = if op == 0 { DpOp::Add } else { DpOp::Sub };
            dp(op, false, rd, rn, Operand2::Imm(imm12))
        }
        op @ (0b00100 | 0b01100) => {
            if sp_or_pc(rd) {
                return Op::Unpredictable;
            }
            let imm16 = ((bits(hw0, 3, 0) << 12) | imm12) as u16;
            Op::MovImm16 {
                rd,
                imm16,
                top: op == 0b01100,
            }
        }
        op @ (0b10100 | 0b11100) => {
            if sp_or_pc(rd) || sp_or_pc(rn) || lsb + hi > 31 || bit(hw1, 5) {
                return Op::Unpredictable;
            }
            Op::Bfx {
                rd,
                rn,
                lsb: lsb as u8,
                width: (hi + 1) as u8,
                signed: op == 0b10100,
            }
        }
        0b10110 => {
            if sp_or_pc(rd) || rn.index() == 13 || hi < lsb || bit(hw1, 5) {
                return Op::Unpredictable;
            }
            let rn = if rn.is_pc() { None } else { Some(rn) };
            Op::Bfi {
                rd,
                rn,
                lsb: lsb as u8,
                msb: hi as u8,
            }
        }
        op @ (0b10000 | 0b10010 | 0b11000 | 0b11010) => {
            // SSAT, USAT; with sh = 1 and a zero shift, SSAT16 and USAT16
            let signed = op & 0b01000 == 0;
            let sh = op & 0b00010 != 0;
            if sp_or_pc(rd) || sp_or_pc(rn) || bit(hw1, 5) {
                return Op::Unpredictable;
            }
            if sh && lsb == 0 {
                if bit(hw1, 4) {
                    return Op::Unpredictable;
                }
                let sat = bits(hw1, 3, 0) as u8;
                return Op::Sat16 {
                    rd,
                    rn,
                    signed,
                    bits: if signed { sat + 1 } else { sat },
                };
            }
            let sat = hi as u8;
            Op::Sat {
                rd,
                rn,
                signed,
                bits: if signed { sat + 1 } else { sat },
                kind: if sh { ShiftKind::Asr } else { ShiftKind::Lsl },
                imm5: lsb as u8,
            }
        }
        _ => Op::Undefined,
    }
}

fn load_store_single(hw0: u32, hw1: u32, it: ItState) -> Op {
    let (load, signed) = (bit(hw0, 4), bit(hw0, 8));
    let size = match bits(hw0, 6, 5) {
        0b00 => MemSize::B8,
        0b01 => MemSize::B16,
        0b10 => MemSize::B32,
        _ => return Op::Undefined,
    };
    if signed && (!load || size == MemSize::B32) {
        return Op::Undefined;
    }
    let (rn, rt) = (r(hw0, 0), r(hw1, 12));
    let addr = if rn.is_pc() {
        if !load {
            return Op::Undefined;
        }
        // literal: Align(PC, 4) ± imm12
        Addressing {
            rn,
            offset: MemOffset::Imm(bits(hw1, 11, 0)),
            add: bit(hw0, 7),
            index: true,
            wback: false,
        }
    } else if bit(hw0, 7) {
        Addressing {
            rn,
            offset: MemOffset::Imm(bits(hw1, 11, 0)),
            add: true,
            index: true,
            wback: false,
        }
    } else if bit(hw1, 11) {
        let (index, add, wback) = (bit(hw1, 10), bit(hw1, 9), bit(hw1, 8));
        if index && add && !wback {
            // LDRT, STRT and the other unprivileged forms: at PL0 the same access as the offset form
            if sp_or_pc(rt) {
                return Op::Unpredictable;
            }
            return Op::Mem {
                load,
                size,
                signed,
                rt,
                addr: Addressing {
                    rn,
                    offset: MemOffset::Imm(bits(hw1, 7, 0)),
                    add: true,
                    index: true,
                    wback: false,
                },
            };
        }
        if !index && !wback {
            return Op::Undefined;
        }
        Addressing {
            rn,
            offset: MemOffset::Imm(bits(hw1, 7, 0)),
            add,
            index,
            wback,
        }
    } else if bits(hw1, 11, 6) == 0 {
        let rm = r(hw1, 0);
        if sp_or_pc(rm) {
            return Op::Unpredictable;
        }
        let offset = MemOffset::Reg {
            rm,
            kind: ShiftKind::Lsl,
            imm5: bits(hw1, 5, 4) as u8,
        };
        Addressing {
            rn,
            offset,
            add: true,
            index: true,
            wback: false,
        }
    } else {
        return Op::Undefined;
    };
    if addr.wback && (rn == rt || rn.is_pc()) {
        return Op::Unpredictable;
    }
    let op = Op::Mem {
        load,
        size,
        signed,
        rt,
        addr,
    };
    match (load, size, rt.is_pc()) {
        // PLD, PLDW, PLI and the unallocated hints (the byte and halfword loads to PC)
        (true, MemSize::B8 | MemSize::B16, true) if !addr.wback => Op::Hint(Hint::Preload),
        (true, MemSize::B32, true) => branch_in_it(it, op), // LDR PC: an interworking branch
        (_, _, true) => Op::Unpredictable,
        (_, MemSize::B8 | MemSize::B16, false) if rt.index() == 13 => Op::Unpredictable,
        _ => op,
    }
}

fn load_store_multiple_32(hw0: u32, hw1: u32, it: ItState) -> Op {
    let mode = match bits(hw0, 8, 7) {
        0b01 => BlockMode::Ia,
        0b10 => BlockMode::Db,
        _ => return Op::Unpredictable, // SRS and RFE at PL0
    };
    let (load, wback, rn) = (bit(hw0, 4), bit(hw0, 5), r(hw0, 0));
    let regs = hw1 as u16;
    let rn_listed = regs & (1 << rn.index()) != 0;
    let pc_lr = regs & 0xC000 == 0xC000;
    if rn.is_pc() || regs.count_ones() < 2 || regs & 0x2000 != 0 || (wback && rn_listed) {
        return Op::Unpredictable;
    }
    if load {
        if pc_lr {
            return Op::Unpredictable;
        }
        let op = Op::MemMulti {
            load,
            rn,
            regs,
            mode,
            wback,
        };
        if regs & 0x8000 != 0 {
            branch_in_it(it, op)
        } else {
            op
        }
    } else if regs & 0x8000 != 0 {
        Op::Unpredictable
    } else {
        Op::MemMulti {
            load,
            rn,
            regs,
            mode,
            wback,
        }
    }
}

fn excl_size(op3: u32) -> MemSize {
    match op3 & 3 {
        0 => MemSize::B8,
        1 => MemSize::B16,
        2 => MemSize::B32,
        _ => MemSize::B64,
    }
}

fn dual_exclusive_table(hw0: u32, hw1: u32, it: ItState) -> Op {
    let (load, rn) = (bit(hw0, 4), r(hw0, 0));
    let (rt, r8, r0) = (r(hw1, 12), r(hw1, 8), r(hw1, 0));
    let (index, wback) = (bit(hw0, 8), bit(hw0, 5));
    if index || wback {
        // LDRD and STRD (immediate; Rn = PC is LDRD literal)
        let addr = Addressing {
            rn,
            offset: MemOffset::Imm(bits(hw1, 7, 0) << 2),
            add: bit(hw0, 7),
            index,
            wback,
        };
        if sp_or_pc(rt)
            || sp_or_pc(r8)
            || (load && rt == r8)
            || (wback && (rn == rt || rn == r8))
            || (rn.is_pc() && (wback || !load))
        {
            return Op::Unpredictable;
        }
        return Op::MemDual {
            load,
            rt,
            rt2: r8,
            addr,
        };
    }
    let op3 = bits(hw1, 7, 4);
    if load && bit(hw0, 7) && op3 <= 0b0001 {
        // TBB and TBH; Rn = PC is the usual form
        if hw1 & 0xFF00 != 0xF000 || rn.index() == 13 || sp_or_pc(r0) {
            return Op::Unpredictable;
        }
        return branch_in_it(
            it,
            Op::TableBranch {
                rn,
                rm: r0,
                half: op3 == 1,
            },
        );
    }
    if rn.is_pc() {
        return Op::Unpredictable;
    }
    if !bit(hw0, 7) {
        // LDREX and STREX (word), with an 8-bit word offset
        let offset = (bits(hw1, 7, 0) << 2) as u16;
        if load {
            if sp_or_pc(rt) || bits(hw1, 11, 8) != 0b1111 {
                return Op::Unpredictable;
            }
            return Op::LoadExcl {
                size: MemSize::B32,
                rt,
                rt2: None,
                rn,
                offset,
                acquire: false,
            };
        }
        if sp_or_pc(rt) || sp_or_pc(r8) || r8 == rn || r8 == rt {
            return Op::Unpredictable;
        }
        return Op::StoreExcl {
            size: MemSize::B32,
            rd: r8,
            rt,
            rt2: None,
            rn,
            offset,
            release: false,
        };
    }
    let size = excl_size(op3);
    let dword = size == MemSize::B64;
    match (op3 >> 2, load) {
        // LDREXB/H/D (01xx) and LDAEX* (11xx)
        (0b01 | 0b11, true) => {
            let rt2 = dword.then_some(r8);
            if op3 == 0b0110 {
                return Op::Undefined;
            }
            if sp_or_pc(rt) || rt2.is_some_and(|t| sp_or_pc(t) || t == rt) {
                return Op::Unpredictable;
            }
            Op::LoadExcl {
                size,
                rt,
                rt2,
                rn,
                offset: 0,
                acquire: op3 >> 2 == 0b11,
            }
        }
        (0b01 | 0b11, false) => {
            let rt2 = dword.then_some(r8);
            if op3 == 0b0110 {
                return Op::Undefined;
            }
            if sp_or_pc(rt)
                || sp_or_pc(r0)
                || r0 == rn
                || r0 == rt
                || rt2.is_some_and(|t| sp_or_pc(t) || t == r0)
            {
                return Op::Unpredictable;
            }
            Op::StoreExcl {
                size,
                rd: r0,
                rt,
                rt2,
                rn,
                offset: 0,
                release: op3 >> 2 == 0b11,
            }
        }
        // LDA*, STL* (10xx); 1011 is unallocated
        (0b10, _) if op3 == 0b1011 => Op::Undefined,
        (0b10, true) if !sp_or_pc(rt) => Op::LoadAcq { size, rt, rn },
        (0b10, false) if !sp_or_pc(rt) => Op::StoreRel { size, rt, rn },
        (0b10, _) => Op::Unpredictable,
        _ => Op::Undefined,
    }
}

fn data_processing_register(hw0: u32, hw1: u32, it: ItState) -> Op {
    if bits(hw1, 15, 12) != 0b1111 {
        return Op::Undefined;
    }
    let (op1, op2) = (bits(hw0, 7, 4), bits(hw1, 7, 4));
    let (rn, rd, rm) = (r(hw0, 0), r(hw1, 8), r(hw1, 0));
    if op2 == 0 && op1 < 0b1000 {
        // LSL, LSR, ASR, ROR (register)
        if sp_or_pc(rd) || sp_or_pc(rn) || sp_or_pc(rm) {
            return Op::Unpredictable;
        }
        let op2 = Operand2::ShiftReg {
            rm: rn,
            kind: ShiftKind::from_bits(op1 >> 1),
            rs: rm,
        };
        return dp(DpOp::Mov, op1 & 1 != 0, rd, R0, op2);
    }
    if op2 & 0b1000 != 0 && op1 <= 0b0101 {
        if sp_or_pc(rd) || rn.index() == 13 || sp_or_pc(rm) || bit(hw1, 6) {
            return Op::Unpredictable;
        }
        let (signed, size, dual) = match op1 {
            0b0000 => (true, MemSize::B16, false),
            0b0001 => (false, MemSize::B16, false),
            0b0010 => (true, MemSize::B8, true),
            0b0011 => (false, MemSize::B8, true),
            0b0100 => (true, MemSize::B8, false),
            _ => (false, MemSize::B8, false),
        };
        let rn = if rn.is_pc() { None } else { Some(rn) };
        return Op::Extend {
            rd,
            rn,
            rm,
            rotate: (bits(hw1, 5, 4) * 8) as u8,
            signed,
            size,
            dual,
        };
    }
    if op1 & 0b1000 != 0 && op2 & 0b1000 == 0 {
        return parallel(hw0, hw1);
    }
    if op1 & 0b1100 == 0b1000 && op2 & 0b1100 == 0b1000 {
        let pc_bad = sp_or_pc(rd) || sp_or_pc(rm);
        let three_bad = pc_bad || sp_or_pc(rn);
        return match (op1 & 3, op2 & 3) {
            (0b00 | 0b10, _) if three_bad => Op::Unpredictable,
            (0b00, op) => Op::QArith {
                op: match op {
                    0b00 => QOp::Add,
                    0b01 => QOp::DAdd,
                    0b10 => QOp::Sub,
                    _ => QOp::DSub,
                },
                rd,
                rm,
                rn,
            },
            (0b10, 0b00) => Op::Sel { rd, rn, rm },
            (0b01 | 0b11, _) if rn != rm || pc_bad => Op::Unpredictable,
            (0b01, 0b00) => Op::Rev { rd, rm },
            (0b01, 0b01) => Op::Rev16 { rd, rm },
            (0b01, 0b10) => Op::Rbit { rd, rm },
            (0b01, _) => Op::Revsh { rd, rm },
            (0b11, 0b00) => Op::Clz { rd, rm },
            _ => Op::Undefined,
        };
    }
    if op1 & 0b1110 == 0b1100 && op2 & 0b1100 == 0b1000 {
        // CRC32 and CRC32C (ARMv8): op1 = 110C, op2 = 10 sz
        if it.in_it() || op2 & 0b11 == 0b11 || sp_or_pc(rd) || sp_or_pc(rn) || sp_or_pc(rm) {
            return Op::Unpredictable;
        }
        return Op::Crc32 {
            size: [MemSize::B8, MemSize::B16, MemSize::B32][(op2 & 0b11) as usize],
            castagnoli: op1 & 1 != 0,
            rd,
            rn,
            rm,
        };
    }
    Op::Undefined
}

/// The parallel additions and subtractions: `hw0` = `1111 1010 1 op Rn`, `hw1` = `1111 Rd 0 U kind Rm`.
fn parallel(hw0: u32, hw1: u32) -> Op {
    let op = match bits(hw0, 6, 4) {
        0b000 => ParOp::Add8,
        0b001 => ParOp::Add16,
        0b010 => ParOp::Asx,
        0b100 => ParOp::Sub8,
        0b101 => ParOp::Sub16,
        0b110 => ParOp::Sax,
        _ => return Op::Undefined,
    };
    let kind = match (bit(hw1, 6), bits(hw1, 5, 4)) {
        (false, 0b00) => ParKind::S,
        (false, 0b01) => ParKind::Q,
        (false, 0b10) => ParKind::Sh,
        (true, 0b00) => ParKind::U,
        (true, 0b01) => ParKind::Uq,
        (true, 0b10) => ParKind::Uh,
        _ => return Op::Undefined,
    };
    let (rd, rn, rm) = (r(hw1, 8), r(hw0, 0), r(hw1, 0));
    if sp_or_pc(rd) || sp_or_pc(rn) || sp_or_pc(rm) {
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

fn multiply_32(hw0: u32, hw1: u32) -> Op {
    let (rn, ra, rd, rm) = (r(hw0, 0), r(hw1, 12), r(hw1, 8), r(hw1, 0));
    if bits(hw1, 7, 6) != 0 {
        return Op::Undefined;
    }
    if bits(hw0, 6, 4) != 0 {
        return signed_multiply_32(bits(hw0, 6, 4), bits(hw1, 5, 4), rd, rn, rm, ra);
    }
    let (ra, sub) = match bits(hw1, 5, 4) {
        0b00 if ra.is_pc() => (None, false),
        0b00 => (Some(ra), false),
        0b01 => (Some(ra), true),
        _ => return Op::Undefined,
    };
    if sp_or_pc(rd) || sp_or_pc(rn) || sp_or_pc(rm) || ra.is_some_and(|a| a.index() == 13) {
        return Op::Unpredictable;
    }
    Op::Mul {
        rd,
        rn,
        rm,
        ra,
        sub,
        s: false,
    }
}

/// The halfword, dual and most-significant-word multiplies and `USAD8`: `multiply_32` with op1 (hw0 6:4) nonzero.
/// `ra` = PC is the form without accumulation.
fn signed_multiply_32(op1: u32, op2: u32, rd: Reg, rn: Reg, rm: Reg, ra: Reg) -> Op {
    if sp_or_pc(rd) || sp_or_pc(rn) || sp_or_pc(rm) || ra.index() == 13 {
        return Op::Unpredictable;
    }
    let acc = if ra.is_pc() { None } else { Some(ra) };
    let flag = op2 & 1 != 0; // M (swap, or the top half of rm) or R (round)
    match (op1, op2) {
        (0b001, _) => Op::MulHalf {
            rd,
            rn,
            rm,
            ra: acc,
            n_top: op2 & 0b10 != 0,
            m_top: flag,
        },
        (0b010 | 0b100, 0b00 | 0b01) => Op::MulDual {
            rd,
            rn,
            rm,
            ra: acc,
            sub: op1 == 0b100,
            swap: flag,
        },
        (0b011, 0b00 | 0b01) => Op::MulWord {
            rd,
            rn,
            rm,
            ra: acc,
            m_top: flag,
        },
        (0b101, 0b00 | 0b01) => Op::MulHigh {
            rd,
            rn,
            rm,
            ra: acc,
            sub: false,
            round: flag,
        },
        (0b110, 0b00 | 0b01) if acc.is_none() => Op::Unpredictable,
        (0b110, 0b00 | 0b01) => Op::MulHigh {
            rd,
            rn,
            rm,
            ra: acc,
            sub: true,
            round: flag,
        },
        (0b111, 0b00) => Op::Usad8 {
            rd,
            rn,
            rm,
            ra: acc,
        },
        _ => Op::Undefined,
    }
}

fn long_multiply_divide(hw0: u32, hw1: u32) -> Op {
    let (rn, rdlo, rdhi, rm) = (r(hw0, 0), r(hw1, 12), r(hw1, 8), r(hw1, 0));
    let (signed, accumulate) = match (bits(hw0, 6, 4), bits(hw1, 7, 4)) {
        (0b000, 0b0000) => (true, false),
        (0b010, 0b0000) => (false, false),
        (0b100, 0b0000) => (true, true),
        (0b110, 0b0000) => (false, true),
        (op @ (0b001 | 0b011), 0b1111) => {
            if bits(hw1, 15, 12) != 0b1111 {
                return Op::Undefined;
            }
            if sp_or_pc(rdhi) || sp_or_pc(rn) || sp_or_pc(rm) {
                return Op::Unpredictable;
            }
            return Op::Div {
                rd: rdhi,
                rn,
                rm,
                signed: op == 0b001,
            };
        }
        (op1 @ 0b100..=0b110, op2) => {
            let op = match (op1, op2) {
                (0b100, 0b1000..=0b1011) => Op::MulHalfLong {
                    rdlo,
                    rdhi,
                    rn,
                    rm,
                    n_top: op2 & 0b10 != 0,
                    m_top: op2 & 1 != 0,
                },
                (0b100 | 0b101, 0b1100 | 0b1101) => Op::MulDualLong {
                    rdlo,
                    rdhi,
                    rn,
                    rm,
                    sub: op1 == 0b101,
                    swap: op2 & 1 != 0,
                },
                (0b110, 0b0110) => Op::Umaal { rdlo, rdhi, rn, rm },
                _ => return Op::Undefined,
            };
            if sp_or_pc(rdlo) || sp_or_pc(rdhi) || sp_or_pc(rn) || sp_or_pc(rm) || rdhi == rdlo {
                return Op::Unpredictable;
            }
            return op;
        }
        _ => return Op::Undefined,
    };
    if sp_or_pc(rdlo) || sp_or_pc(rdhi) || sp_or_pc(rn) || sp_or_pc(rm) || rdhi == rdlo {
        return Op::Unpredictable;
    }
    Op::MulLong {
        rdlo,
        rdhi,
        rn,
        rm,
        signed,
        accumulate,
        s: false,
    }
}

fn branches_and_misc(hw0: u32, hw1: u32, pc: u32, it: ItState) -> (Op, Option<Cond>) {
    let s = bit(hw0, 10);
    let (j1, j2) = (bit(hw1, 13), bit(hw1, 11));
    // I1 = NOT(J1 XOR S), I2 = NOT(J2 XOR S)
    let (i1, i2) = (u32::from(j1 == s), u32::from(j2 == s));
    let wide_offset = |low: u32| {
        sext(
            (u32::from(s) << 24) | (i1 << 23) | (i2 << 22) | (bits(hw0, 9, 0) << 12) | low,
            25,
        )
    };
    // hw1 = 1 op J1 x J2 …: (bit 14, bit 12) = (0, 1) B T4, (1, 1) BL, (1, 0) BLX, (0, 0) B T3 or misc control
    match (bit(hw1, 14), bit(hw1, 12)) {
        (_, true) => {
            let target = pc.wrapping_add(wide_offset(bits(hw1, 10, 0) << 1));
            let link = bit(hw1, 14);
            (
                branch_in_it(
                    it,
                    Op::Branch {
                        target,
                        link,
                        to: ExecState::T32,
                    },
                ),
                None,
            )
        }
        (true, false) => {
            if bit(hw1, 0) {
                return (Op::Undefined, None); // BLX (immediate) with H = 1
            }
            let target = (pc & !3).wrapping_add(wide_offset(bits(hw1, 10, 1) << 2));
            (
                branch_in_it(
                    it,
                    Op::Branch {
                        target,
                        link: true,
                        to: ExecState::A32,
                    },
                ),
                None,
            )
        }
        (false, false) => {
            let cond = bits(hw0, 9, 6);
            if cond >> 1 != 0b111 {
                let offset = sext(
                    (u32::from(s) << 20)
                        | (u32::from(j2) << 19)
                        | (u32::from(j1) << 18)
                        | (bits(hw0, 5, 0) << 12)
                        | (bits(hw1, 10, 0) << 1),
                    21,
                );
                let op = Op::Branch {
                    target: pc.wrapping_add(offset),
                    link: false,
                    to: ExecState::T32,
                };
                return (
                    if it.in_it() { Op::Unpredictable } else { op },
                    Some(Cond::from_bits(cond)),
                );
            }
            (misc_control(hw0, hw1, it), None)
        }
    }
}

fn misc_control(hw0: u32, hw1: u32, it: ItState) -> Op {
    if hw0 == 0xF3AF && hw1 & 0xF800 == 0x8000 && bits(hw1, 10, 8) != 0 {
        // CPS
        if it.in_it() {
            return Op::Unpredictable;
        }
        return a32::cps(
            bits(hw1, 10, 9),
            bit(hw1, 8),
            bits(hw1, 7, 5),
            bits(hw1, 4, 0),
        );
    }
    if hw0 == 0xF3AF && hw1 & 0xFF00 == 0x8000 {
        return Op::Hint(match hw1 & 0xFF {
            0 => Hint::Nop,
            1 => Hint::Yield,
            2 => Hint::Wfe,
            3 => Hint::Wfi,
            4 => Hint::Sev,
            _ => Hint::Other,
        });
    }
    if hw0 == 0xF3BF && hw1 & 0xFF00 == 0x8F00 {
        let option = (hw1 & 0xF) as u8;
        return match bits(hw1, 7, 4) {
            0b0010 if option == 0xF => Op::ClearExcl,
            0b0100 => Op::Barrier {
                kind: Barrier::Dsb,
                option,
            },
            0b0101 => Op::Barrier {
                kind: Barrier::Dmb,
                option,
            },
            0b0110 => Op::Barrier {
                kind: Barrier::Isb,
                option,
            },
            _ => Op::Undefined, // ENTERX, LEAVEX (ThumbEE, gone in ARMv8) and unallocated encodings
        };
    }
    if hw0 & 0xFFF0 == 0xF3C0 && hw1 == 0x8F00 {
        // BXJ: ARMv8 has the trivial Jazelle implementation, in which BXJ is BX
        let rm = r(hw0, 0);
        return if sp_or_pc(rm) {
            Op::Unpredictable
        } else {
            branch_in_it(it, Op::BranchReg { rm, link: false })
        };
    }
    if hw0 == 0xF3DE && hw1 & 0xFF00 == 0x8F00 {
        return Op::Unpredictable; // SUBS PC, LR, #imm8 and ERET at PL0
    }
    if (hw0 & 0xFFE0 == 0xF3E0 || hw0 & 0xFFE0 == 0xF380) && hw1 & 0xF0EF == 0x8020 {
        return Op::Unpredictable; // banked-register MRS and MSR at PL0
    }
    if hw0 & 0xFFE0 == 0xF7E0 && hw1 & 0xF000 == 0x8000 {
        return Op::Undefined; // HVC and SMC at PL0
    }
    if hw0 & 0xFFEF == 0xF3EF && hw1 & 0xF0FF == 0x8000 {
        let rd = r(hw1, 8);
        return if bit(hw0, 4) || sp_or_pc(rd) {
            Op::Unpredictable // MRS SPSR at PL0, or Rd = SP or PC
        } else {
            Op::Mrs { rd }
        };
    }
    if hw0 & 0xFFE0 == 0xF380 && hw1 & 0xF0FF == 0x8000 {
        let (mask, rn) = (bits(hw1, 11, 8), r(hw0, 0));
        return if mask & 0b10 != 0 {
            Op::Unknown // the CPSR x field, which holds the E bit
        } else if bit(hw0, 4) || mask == 0 || sp_or_pc(rn) {
            Op::Unpredictable
        } else {
            Op::Msr {
                mask: MsrMask {
                    nzcvq: bit(hw1, 11),
                    g: bit(hw1, 10),
                },
                src: MsrSrc::Reg(rn),
            }
        };
    }
    Op::Undefined
}
