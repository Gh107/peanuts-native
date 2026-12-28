// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! The T32 decoder, by the encoding tables of the ARM Architecture Reference Manual (ARMv7-A/R chapter A6). It lowers
//! into the same [`Op`] as A32. Instruction families not yet handled decode as [`Op::Unknown`].
//!
//! IT rules (spec §4.3): an instruction inside an IT block takes its condition from ITSTATE; `IT`, `CBZ`/`CBNZ` and the
//! conditional `B` are UNPREDICTABLE inside one, and a branch there must be its last instruction.

use super::{Barrier, DecodedInsn, Hint, Op};
use crate::isa::{Cond, ExecState, ItState, Reg};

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

fn decode_16(hw: u32, addr: u32, it: ItState) -> (Op, Option<Cond>) {
    let pc = addr.wrapping_add(4);
    if hw & 0xFF07 == 0x4700 {
        let rm = Reg::from_bits(bits(hw, 6, 3));
        let link = bit(hw, 7);
        if link && rm.is_pc() {
            return (Op::Unpredictable, None);
        }
        return (branch_in_it(it, Op::BranchReg { rm, link }), None);
    }
    match bits(hw, 15, 12) {
        0b1011 => {
            if hw & 0xF500 == 0xB100 {
                let offset = (u32::from(bit(hw, 9)) << 6) | (bits(hw, 7, 3) << 1);
                let op = Op::CompareBranch {
                    rn: Reg::from_bits(bits(hw, 2, 0)),
                    target: pc.wrapping_add(offset),
                    nonzero: bit(hw, 11),
                };
                return (if it.in_it() { Op::Unpredictable } else { op }, None);
            }
            match bits(hw, 11, 8) {
                0b1110 => (
                    Op::Bkpt {
                        imm: bits(hw, 7, 0) as u16,
                    },
                    None,
                ),
                0b1111 => (if_then_or_hint(hw, it), None),
                _ => (Op::Unknown, None),
            }
        }
        0b1101 => match bits(hw, 11, 8) {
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
                let target = pc.wrapping_add(sext(bits(hw, 7, 0) << 1, 9));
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
        },
        0b1110 if !bit(hw, 11) => {
            let target = pc.wrapping_add(sext(bits(hw, 10, 0) << 1, 12));
            (
                branch_in_it(
                    it,
                    Op::Branch {
                        target,
                        link: false,
                        to: ExecState::T32,
                    },
                ),
                None,
            )
        }
        _ => (Op::Unknown, None),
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
    if hw0 & 0xF800 == 0xF000 && hw1 & 0x8000 != 0 {
        return branches_and_misc(hw0, hw1, pc, it);
    }
    (Op::Unknown, None)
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
            (misc_control(hw0, hw1), None)
        }
    }
}

fn misc_control(hw0: u32, hw1: u32) -> Op {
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
            _ => Op::Unknown,
        };
    }
    Op::Unknown // MRS, MSR and the rest
}
