// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! The guest ISA's small types: registers, conditions, shift kinds, instruction sets and ITSTATE.

use core::fmt;

/// A core register, r0 to r15.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Reg(u8);

impl Reg {
    pub const SP: Reg = Reg(13);
    pub const LR: Reg = Reg(14);
    pub const PC: Reg = Reg(15);

    /// The register numbered by the low four bits of `n`, as an encoding field gives it.
    pub const fn from_bits(n: u32) -> Reg {
        Reg((n & 0xF) as u8)
    }

    /// The register number, 0 to 15.
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    pub const fn is_pc(self) -> bool {
        self.0 == 15
    }
}

impl fmt::Display for Reg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            13 => f.write_str("sp"),
            14 => f.write_str("lr"),
            15 => f.write_str("pc"),
            n => write!(f, "r{n}"),
        }
    }
}

/// A condition code. `Nv` (0b1111) is never "never": in A32 it selects the unconditional instruction space, and the
/// decoder never puts it on an instruction (arm32.md §4.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Cond {
    Eq = 0,
    Ne = 1,
    Cs = 2,
    Cc = 3,
    Mi = 4,
    Pl = 5,
    Vs = 6,
    Vc = 7,
    Hi = 8,
    Ls = 9,
    Ge = 10,
    Lt = 11,
    Gt = 12,
    Le = 13,
    Al = 14,
    Nv = 15,
}

impl Cond {
    /// The condition the low four bits of `bits` encode.
    pub const fn from_bits(bits: u32) -> Cond {
        match bits & 0xF {
            0 => Cond::Eq,
            1 => Cond::Ne,
            2 => Cond::Cs,
            3 => Cond::Cc,
            4 => Cond::Mi,
            5 => Cond::Pl,
            6 => Cond::Vs,
            7 => Cond::Vc,
            8 => Cond::Hi,
            9 => Cond::Ls,
            10 => Cond::Ge,
            11 => Cond::Lt,
            12 => Cond::Gt,
            13 => Cond::Le,
            14 => Cond::Al,
            _ => Cond::Nv,
        }
    }

    pub const fn bits(self) -> u32 {
        self as u32
    }

    /// ARM `ConditionHolds` on flags in host layout (N, Z, C, V in bits 31:28). `Nv` holds, as `Al` does.
    pub const fn holds(self, nzcv: u32) -> bool {
        let n = nzcv & (1 << 31) != 0;
        let z = nzcv & (1 << 30) != 0;
        let c = nzcv & (1 << 29) != 0;
        let v = nzcv & (1 << 28) != 0;
        let base = match self.bits() >> 1 {
            0 => z,
            1 => c,
            2 => n,
            3 => v,
            4 => c && !z,
            5 => n == v,
            6 => n == v && !z,
            _ => true,
        };
        if self.bits() & 1 == 1 && self.bits() != 0xF {
            !base
        } else {
            base
        }
    }
}

/// The shift of a shifted register operand. `RRX` is `Ror` with an immediate amount of 0 (arm32.md §4.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShiftKind {
    Lsl,
    Lsr,
    Asr,
    Ror,
}

impl ShiftKind {
    /// The kind a two-bit `type` field encodes.
    pub const fn from_bits(bits: u32) -> ShiftKind {
        match bits & 3 {
            0 => ShiftKind::Lsl,
            1 => ShiftKind::Lsr,
            2 => ShiftKind::Asr,
            _ => ShiftKind::Ror,
        }
    }
}

/// The instruction set the guest runs in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExecState {
    A32,
    T32,
}

/// ITSTATE\[7:0\] (ARM ARM `ITSTATE`): bits 7:5 hold the base condition, bits 4:0 the mask. 0 outside an IT block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ItState(pub u8);

impl ItState {
    pub const NONE: ItState = ItState(0);

    /// Whether the instruction this state belongs to is inside an IT block.
    pub const fn in_it(self) -> bool {
        self.0 & 0xF != 0
    }

    /// Whether it is the last instruction of its IT block.
    pub const fn is_last(self) -> bool {
        self.0 & 0xF == 0b1000
    }

    /// The condition of the instruction this state belongs to (`Al` outside an IT block).
    pub const fn cond(self) -> Cond {
        if self.in_it() {
            Cond::from_bits((self.0 >> 4) as u32)
        } else {
            Cond::Al
        }
    }

    /// ARM `ITAdvance`: the state of the next instruction.
    pub const fn advance(self) -> ItState {
        if self.0 & 0x7 == 0 {
            ItState(0)
        } else {
            ItState((self.0 & 0xE0) | ((self.0 << 1) & 0x1F))
        }
    }
}
