// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! One decoded form for A32 and T32 (spec §1.2). The tables are written by hand from the ARM Architecture Reference
//! Manual (ARMv7-A/R, and ARMv8-A for its AArch32 additions); nothing is derived from another decoder (spec §8).
//!
//! The decoder keeps what lowering needs to get flags right: a modified immediate stays an `imm12` with its form, so
//! `ARMExpandImm_C`/`ThumbExpandImm_C` give the carry, and an immediate shift keeps its encoded amount, so `LSR #32`,
//! `ASR #32` and `RRX` stay apart (spec §4.4).
//!
//! Three outcomes are kept apart:
//! - [`Op::Undefined`]: UNDEFINED in the architecture. Lowering ends the block with `Halt Undefined`.
//! - [`Op::Unpredictable`]: UNPREDICTABLE. The test generators never emit one; lowering treats it as undefined.
//! - [`Op::Unknown`]: a valid encoding this decoder does not handle yet. Lowering ends the block with `Halt Fallback`.

pub mod a32;
pub mod t32;

use crate::isa::{Cond, ExecState, ItState, Reg, ShiftKind};

pub use a32::decode_a32;
pub use t32::decode_t32;

/// One decoded instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodedInsn {
    /// Its address.
    pub addr: u32,
    /// The A32 word, or for T32 `hw0 | hw1 << 16` (`hw1` = 0 for a 16-bit instruction).
    pub raw: u32,
    /// 2 or 4 bytes.
    pub width: u8,
    /// Its instruction set.
    pub state: ExecState,
    /// Its condition: from the encoding in A32, from ITSTATE (or the encoding of a conditional branch) in T32.
    pub cond: Cond,
    pub op: Op,
}

impl DecodedInsn {
    /// The width in bytes, 2 or 4.
    pub const fn width(&self) -> u32 {
        self.width as u32
    }

    /// The address of the next instruction in memory.
    pub const fn next_addr(&self) -> u32 {
        self.addr.wrapping_add(self.width as u32)
    }

    /// The value a read of the PC gives (spec §4.3): address + 8 in A32, + 4 in T32.
    pub const fn pc_read(&self) -> u32 {
        match self.state {
            ExecState::A32 => self.addr.wrapping_add(8),
            ExecState::T32 => self.addr.wrapping_add(4),
        }
    }

    /// `Align(PC, 4)`: the base of a literal load and of `ADR`. In A32 it equals [`Self::pc_read`].
    pub const fn literal_base(&self) -> u32 {
        self.pc_read() & !3
    }
}

/// Data-processing operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DpOp {
    And,
    Eor,
    Sub,
    Rsb,
    Add,
    Adc,
    Sbc,
    Rsc,
    Tst,
    Teq,
    Cmp,
    Cmn,
    Orr,
    Mov,
    Bic,
    Mvn,
    /// T32 only.
    Orn,
}

impl DpOp {
    /// Whether the operation only sets flags (no destination register).
    pub const fn is_compare(self) -> bool {
        matches!(self, DpOp::Tst | DpOp::Teq | DpOp::Cmp | DpOp::Cmn)
    }

    /// Whether flag-setting forms are logical (C from the shifter, V unchanged) rather than arithmetic.
    pub const fn is_logical(self) -> bool {
        matches!(
            self,
            DpOp::And
                | DpOp::Eor
                | DpOp::Tst
                | DpOp::Teq
                | DpOp::Orr
                | DpOp::Mov
                | DpOp::Bic
                | DpOp::Mvn
                | DpOp::Orn
        )
    }

    /// Whether the operation reads its first operand (`MOV` and `MVN` do not).
    pub const fn uses_rn(self) -> bool {
        !matches!(self, DpOp::Mov | DpOp::Mvn)
    }
}

/// The flexible second operand.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Operand2 {
    /// An A32 modified immediate, value and carry by `ARMExpandImm_C`.
    ImmA32 { imm12: u16 },
    /// A T32 modified immediate, value and carry by `ThumbExpandImm_C`.
    ImmT32 { imm12: u16 },
    /// A plain constant. Its shifter carry-out is the current C, so a flag-setting logical op keeps C (16-bit
    /// `MOVS Rd, #imm8`); arithmetic ops ignore it (`ADDW`, `ADR`, the 16-bit immediates).
    Imm(u32),
    /// A register shifted by an encoded immediate (`DecodeImmShift`: `LSR #0` means 32, `ROR #0` means `RRX`).
    ShiftImm { rm: Reg, kind: ShiftKind, imm5: u8 },
    /// A register shifted by the bottom byte of another (A32 only).
    ShiftReg { rm: Reg, kind: ShiftKind, rs: Reg },
}

/// Access size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MemSize {
    B8,
    B16,
    B32,
    B64,
}

impl MemSize {
    pub const fn bytes(self) -> u32 {
        match self {
            MemSize::B8 => 1,
            MemSize::B16 => 2,
            MemSize::B32 => 4,
            MemSize::B64 => 8,
        }
    }
}

/// The offset of a single load or store.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MemOffset {
    Imm(u32),
    /// `Rm` shifted by an encoded immediate (`DecodeImmShift`).
    Reg {
        rm: Reg,
        kind: ShiftKind,
        imm5: u8,
    },
}

/// Addressing of a single or dual load or store.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Addressing {
    pub rn: Reg,
    pub offset: MemOffset,
    /// Add (true) or subtract the offset.
    pub add: bool,
    /// Pre-indexed (true) or post-indexed.
    pub index: bool,
    /// Write the address back to `rn`.
    pub wback: bool,
}

/// The four block-transfer modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlockMode {
    /// Increment after (`LDM`, `POP`).
    Ia,
    /// Increment before.
    Ib,
    /// Decrement after.
    Da,
    /// Decrement before (`STMDB`, `PUSH`).
    Db,
}

/// Barrier kind; the 4-bit option is kept beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Barrier {
    Dmb,
    Dsb,
    Isb,
}

/// Hints, which change no architectural state at PL0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hint {
    Nop,
    Yield,
    Wfe,
    Wfi,
    Sev,
    /// `PLD`, `PLDW`, `PLI`.
    Preload,
    /// Any other hint encoding, which executes as a NOP.
    Other,
}

/// Which `APSR` fields an `MSR` writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MsrMask {
    /// N, Z, C, V and Q.
    pub nzcvq: bool,
    /// GE\[3:0\].
    pub g: bool,
}

/// The source of an `MSR`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MsrSrc {
    Reg(Reg),
    /// An A32 modified immediate, already expanded (its carry is unused).
    Imm(u32),
}

/// What the instruction does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    /// `AND` … `MVN`, `ORN`. `s` = set flags. `rd` and `rn` are the encoding's fields even where the operation does
    /// not use them (a compare's `rd`, `MOV`'s and `MVN`'s `rn`), and r0 where the encoding has no such field.
    DataProc {
        op: DpOp,
        s: bool,
        rd: Reg,
        rn: Reg,
        op2: Operand2,
    },
    /// `MOVW` (`top` = false) and `MOVT` (`top` = true).
    MovImm16 {
        rd: Reg,
        imm16: u16,
        top: bool,
    },
    /// `MUL` (`ra` = None), `MLA`, and `MLS` (`sub`).
    Mul {
        rd: Reg,
        rn: Reg,
        rm: Reg,
        ra: Option<Reg>,
        sub: bool,
        s: bool,
    },
    /// `UMULL`, `UMLAL`, `SMULL`, `SMLAL`.
    MulLong {
        rdlo: Reg,
        rdhi: Reg,
        rn: Reg,
        rm: Reg,
        signed: bool,
        accumulate: bool,
        s: bool,
    },
    /// `SDIV`, `UDIV`: rd = rn / rm.
    Div {
        rd: Reg,
        rn: Reg,
        rm: Reg,
        signed: bool,
    },
    Clz {
        rd: Reg,
        rm: Reg,
    },
    Rbit {
        rd: Reg,
        rm: Reg,
    },
    Rev {
        rd: Reg,
        rm: Reg,
    },
    Rev16 {
        rd: Reg,
        rm: Reg,
    },
    Revsh {
        rd: Reg,
        rm: Reg,
    },
    /// `SXTB`, `UXTH`, …, with `rn` for the accumulating forms (`SXTAB`, …). `dual` = the `*16` forms.
    Extend {
        rd: Reg,
        rn: Option<Reg>,
        rm: Reg,
        rotate: u8,
        signed: bool,
        size: MemSize,
        dual: bool,
    },
    /// `SBFX`, `UBFX`.
    Bfx {
        rd: Reg,
        rn: Reg,
        lsb: u8,
        width: u8,
        signed: bool,
    },
    /// `BFI`, and `BFC` (`rn` = None).
    Bfi {
        rd: Reg,
        rn: Option<Reg>,
        lsb: u8,
        msb: u8,
    },
    /// `B`, `BL`, `BLX` immediate. `to` is the instruction set at `target`.
    Branch {
        target: u32,
        link: bool,
        to: ExecState,
    },
    /// `BX`, `BLX` register.
    BranchReg {
        rm: Reg,
        link: bool,
    },
    /// T32 `TBB` (`half` = false) and `TBH`: branch forward by twice the byte or halfword at `rn + rm` (`rn + 2 * rm`).
    TableBranch {
        rn: Reg,
        rm: Reg,
        half: bool,
    },
    /// `CBZ` (`nonzero` = false) and `CBNZ`.
    CompareBranch {
        rn: Reg,
        target: u32,
        nonzero: bool,
    },
    /// Single loads and stores. `signed` only for loads.
    Mem {
        load: bool,
        size: MemSize,
        signed: bool,
        rt: Reg,
        addr: Addressing,
    },
    /// `LDRD`, `STRD`.
    MemDual {
        load: bool,
        rt: Reg,
        rt2: Reg,
        addr: Addressing,
    },
    /// `LDM`, `STM`, `PUSH`, `POP`.
    MemMulti {
        load: bool,
        rn: Reg,
        regs: u16,
        mode: BlockMode,
        wback: bool,
    },
    /// `LDREX*` and `LDAEX*` (`acquire`). `rt2` only for the doubleword form. T32 `LDREX`/`STREX` with a nonzero
    /// offset decode as [`Op::Unknown`] for now.
    LoadExcl {
        size: MemSize,
        rt: Reg,
        rt2: Option<Reg>,
        rn: Reg,
        acquire: bool,
    },
    /// `STREX*` and `STLEX*` (`release`); `rd` receives the status.
    StoreExcl {
        size: MemSize,
        rd: Reg,
        rt: Reg,
        rt2: Option<Reg>,
        rn: Reg,
        release: bool,
    },
    /// `LDA*`.
    LoadAcq {
        size: MemSize,
        rt: Reg,
        rn: Reg,
    },
    /// `STL*`.
    StoreRel {
        size: MemSize,
        rt: Reg,
        rn: Reg,
    },
    ClearExcl,
    Barrier {
        kind: Barrier,
        option: u8,
    },
    Hint(Hint),
    /// `MRS Rd, APSR`.
    Mrs {
        rd: Reg,
    },
    /// `MSR APSR_<fields>, …`.
    Msr {
        mask: MsrMask,
        src: MsrSrc,
    },
    /// `MRC p15` (`load` = coprocessor to core) and `MCR p15`.
    Cp15 {
        load: bool,
        opc1: u8,
        crn: u8,
        crm: u8,
        opc2: u8,
        rt: Reg,
    },
    /// `MRRC p15` (`load`) and `MCRR p15`.
    Cp15Pair {
        load: bool,
        opc1: u8,
        crm: u8,
        rt: Reg,
        rt2: Reg,
    },
    Svc {
        imm: u32,
    },
    Bkpt {
        imm: u16,
    },
    /// The permanently undefined `UDF`.
    Udf {
        imm: u16,
    },
    /// T32 `IT`; `firstcond` and `mask` as encoded.
    It {
        firstcond: Cond,
        mask: u8,
    },
    Undefined,
    Unpredictable,
    Unknown,
}

/// The decoder's IT bookkeeping (spec §4.3): the state of the instruction just decoded and of the one after it.
pub fn next_it_state(insn: &DecodedInsn, it: ItState) -> ItState {
    match insn.op {
        Op::It { firstcond, mask } => ItState(((firstcond.bits() as u8) << 4) | mask),
        _ => it.advance(),
    }
}
