// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! One decoded form for A32 and T32 (arm32.md §1.2). The tables are written by hand from the ARM Architecture Reference
//! Manual (ARMv7-A/R, and ARMv8-A for its AArch32 additions); nothing is derived from another decoder (arm32.md §8).
//!
//! The decoder keeps what lowering needs to get flags right: a modified immediate stays an `imm12` with its form, so
//! `ARMExpandImm_C`/`ThumbExpandImm_C` give the carry, and an immediate shift keeps its encoded amount, so `LSR #32`,
//! `ASR #32` and `RRX` stay apart (arm32.md §4.4).
//!
//! Three outcomes are kept apart:
//! - [`Op::Undefined`]: UNDEFINED in the architecture. Lowering ends the block with `Halt Undefined`.
//! - [`Op::Unpredictable`]: UNPREDICTABLE. The test generators never emit one; lowering treats it as undefined.
//! - [`Op::Unknown`]: a valid encoding this decoder does not handle yet. Lowering ends the block with `Halt Fallback`.

pub mod a32;
pub mod neon;
pub mod t32;
pub mod vfp;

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

    /// The value a read of the PC gives (arm32.md §4.3): address + 8 in A32, + 4 in T32.
    pub const fn pc_read(&self) -> u32 {
        match self.state {
            ExecState::A32 => self.addr.wrapping_add(8),
            ExecState::T32 => self.addr.wrapping_add(4),
        }
    }

    /// `Align(PC, 4)`: the base of a literal load (`LDR`, `LDRD`, `VLDR`) and of `ADR`. In A32 it equals
    /// [`Self::pc_read`].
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
    /// Any other hint encoding, which executes as a NOP; also `CPS`, which changes nothing at PL0.
    Other,
}

/// Which `CPSR` fields an `MSR` writes at PL0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MsrMask {
    /// N, Z, C, V and Q.
    pub nzcvq: bool,
    /// GE\[3:0\].
    pub g: bool,
    /// The `x` field: at PL0 only its E bit (bit 9) is writable. The engine runs little-endian only, so writing 1
    /// halts `Undefined` and writing 0 changes nothing (arm32.md §4.3).
    pub e: bool,
}

/// The saturating additions and subtractions; `D` doubles `rn`, with saturation, first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum QOp {
    Add,
    Sub,
    DAdd,
    DSub,
}

/// The element operation of a parallel addition or subtraction. `Asx` adds the high halves and subtracts the low
/// halves after exchanging `rm`'s halves; `Sax` the reverse.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ParOp {
    Add16,
    Asx,
    Sax,
    Sub16,
    Add8,
    Sub8,
}

/// The kind of a parallel addition or subtraction: the prefix of its mnemonic. Only `S` and `U` set GE.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ParKind {
    /// Signed, modulo, sets GE.
    S,
    /// Signed saturating.
    Q,
    /// Signed halving.
    Sh,
    /// Unsigned, modulo, sets GE.
    U,
    /// Unsigned saturating.
    Uq,
    /// Unsigned halving.
    Uh,
}

/// The source of an `MSR`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MsrSrc {
    Reg(Reg),
    /// An A32 modified immediate, already expanded (its carry is unused).
    Imm(u32),
}

/// The precision of a VFP operation. A VFP register number counts S registers for `F32` and D registers for `F64`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FpSize {
    F32,
    F64,
}

/// The two- and three-operand VFP operations, by mnemonic. `VMLA`, `VMLS`, `VNMLA` and `VNMLS` round twice; the `VF*`
/// forms are fused (arm32.md §4.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FpOp3 {
    /// `d = d + n * m`
    Mla,
    /// `d = d - n * m`
    Mls,
    /// `d = -d - n * m`
    Nmla,
    /// `d = -d + n * m`
    Nmls,
    Mul,
    /// `d = -(n * m)`
    Nmul,
    Add,
    Sub,
    Div,
    /// `d = d + n * m`, fused
    Fma,
    /// `d = d - n * m`, fused
    Fms,
    /// `d = -d - n * m`, fused
    Fnma,
    /// `d = -d + n * m`, fused
    Fnms,
    MaxNm,
    MinNm,
}

/// The one-operand VFP operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FpOp2 {
    Mov,
    Abs,
    Neg,
    Sqrt,
}

/// How a VFP conversion or `VRINT` rounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FpRounding {
    /// FPSCR.RMode (`VCVTR`, `VRINTR`, `VRINTX`)
    Fpscr,
    /// Toward zero (`VCVT` to integer, `VRINTZ`)
    Zero,
    /// To nearest, ties away from zero (`*A`)
    TiesAway,
    /// To nearest, ties to even (`*N`)
    TiesEven,
    /// Toward +infinity (`*P`)
    PlusInf,
    /// Toward -infinity (`*M`)
    MinusInf,
}

/// The element type of an Advanced SIMD operation, as its mnemonic names it (`.S8`, `.I16`, `.F32`, `.P8`). In a
/// long, wide or narrow form it is the type of the last source register `m`. Bitwise operations, which name no type,
/// use `Int` with size 64.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VElem {
    pub kind: VKind,
    /// 8, 16, 32 or 64
    pub size: u8,
}

/// The kind of an Advanced SIMD element.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VKind {
    /// Sign does not matter (`.I`)
    Int,
    Signed,
    Unsigned,
    Float,
    Poly,
}

/// The Advanced SIMD data-processing operations, one per instruction (arm32.md §4.2). Which operand form uses an
/// operation is given by the [`Op`] variant that carries it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VOp {
    // integer and float arithmetic
    Add,
    Sub,
    Hadd,
    Rhadd,
    Hsub,
    Qadd,
    Qsub,
    Abd,
    Aba,
    Abs,
    Neg,
    Qabs,
    Qneg,
    Max,
    Min,
    MaxNm,
    MinNm,
    Pmax,
    Pmin,
    Padd,
    Paddl,
    Padal,
    Mul,
    Mla,
    Mls,
    /// Fused
    Fma,
    /// Fused
    Fms,
    Qdmulh,
    Qrdmulh,
    Recpe,
    Rsqrte,
    /// Rounds the product before subtracting (arm32.md §4.6)
    Recps,
    /// Rounds the product before subtracting (arm32.md §4.6)
    Rsqrts,
    // comparisons; the `*Z` forms compare with zero
    Ceq,
    Cge,
    Cgt,
    Acge,
    Acgt,
    Tst,
    CeqZ,
    CgeZ,
    CgtZ,
    CleZ,
    CltZ,
    // bitwise
    And,
    Bic,
    Orr,
    Orn,
    Eor,
    Bsl,
    Bit,
    Bif,
    Mvn,
    Cls,
    Clz,
    Cnt,
    // shifts by register: as in `VSHL Dd, Dm, Dn`, the value is `m` and the signed shift amounts are in `n`
    Shl,
    Rshl,
    Qshl,
    Qrshl,
    // shifts by immediate
    Shr,
    Rshr,
    Sra,
    Rsra,
    Sri,
    Sli,
    Qshlu,
    Shrn,
    Rshrn,
    Qshrn,
    Qrshrn,
    Qshrun,
    Qrshrun,
    /// `VSHLL`; in the two-register form the shift is the element size
    Shll,
    Movl,
    // long, wide and narrow
    Addl,
    Addw,
    Subl,
    Subw,
    Addhn,
    Raddhn,
    Subhn,
    Rsubhn,
    Abal,
    Abdl,
    Mlal,
    Mlsl,
    Mull,
    Qdmlal,
    Qdmlsl,
    Qdmull,
    Movn,
    Qmovn,
    Qmovun,
    // permutes
    Rev16,
    Rev32,
    Rev64,
    Swp,
    Trn,
    Uzp,
    Zip,
    // conversions
    FloatToInt {
        signed: bool,
        rounding: FpRounding,
    },
    IntToFloat {
        signed: bool,
    },
    /// Fixed point with `shift` fraction bits; float to fixed rounds toward zero
    FloatToFixed {
        signed: bool,
    },
    FixedToFloat {
        signed: bool,
    },
    F32ToF16,
    F16ToF32,
    Rint {
        rounding: FpRounding,
        exact: bool,
    },
    // the cryptography extension: decoded, lowered by the fallback in v1 (arm32.md §4.7)
    Aese,
    Aesd,
    Aesmc,
    Aesimc,
    Sha1c,
    Sha1p,
    Sha1m,
    Sha1su0,
    Sha1h,
    Sha1su1,
    Sha256h,
    Sha256h2,
    Sha256su0,
    Sha256su1,
}

/// The register shape of an Advanced SIMD three-register form of different lengths.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VDiff {
    /// Qd = op(Dn, Dm)
    Long,
    /// Qd = op(Qn, Dm)
    Wide,
    /// Dd = op(Qn, Qm)
    Narrow,
}

/// The operation of an Advanced SIMD modified immediate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VImmOp {
    Mov,
    Mvn,
    Orr,
    Bic,
}

/// What an Advanced SIMD element or structure load or store transfers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VMemShape {
    /// `VLDn`/`VSTn` (multiple structures): `regs` registers for each of the `n` structure members
    Multi { regs: u8 },
    /// One structure to or from lane `index`
    Lane { index: u8 },
    /// `VLDn` (all lanes): one structure replicated to every lane of `regs` registers per member
    All { regs: u8 },
}

/// The writeback of an Advanced SIMD element or structure load or store.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VPost {
    /// Rm = PC
    None,
    /// Rm = SP: Rn advances by the bytes transferred
    Size,
    /// Rn advances by Rm
    Reg(Reg),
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
    /// `UMAAL`: rdhi:rdlo = rn * rm + rdlo + rdhi, unsigned.
    Umaal {
        rdlo: Reg,
        rdhi: Reg,
        rn: Reg,
        rm: Reg,
    },
    /// `SMUL<x><y>` (`ra` = None) and `SMLA<x><y>`: the signed product of a half of `rn` and a half of `rm` (`n_top`,
    /// `m_top` pick the top halves). `SMLA` sets Q on overflow.
    MulHalf {
        rd: Reg,
        rn: Reg,
        rm: Reg,
        ra: Option<Reg>,
        n_top: bool,
        m_top: bool,
    },
    /// `SMULW<y>` (`ra` = None) and `SMLAW<y>`: the top 32 bits of the 48-bit product of `rn` and a half of `rm`.
    /// `SMLAW` sets Q on overflow.
    MulWord {
        rd: Reg,
        rn: Reg,
        rm: Reg,
        ra: Option<Reg>,
        m_top: bool,
    },
    /// `SMLAL<x><y>`: rdhi:rdlo += the signed product of the chosen halves.
    MulHalfLong {
        rdlo: Reg,
        rdhi: Reg,
        rn: Reg,
        rm: Reg,
        n_top: bool,
        m_top: bool,
    },
    /// `SMUAD`, `SMUSD` (`sub`), and with `ra` `SMLAD`, `SMLSD`: the sum or difference of the two signed halfword
    /// products, low minus high for `sub`. `swap` (the `X` forms) exchanges `rm`'s halves first. Q is set on overflow
    /// of an addition.
    MulDual {
        rd: Reg,
        rn: Reg,
        rm: Reg,
        ra: Option<Reg>,
        sub: bool,
        swap: bool,
    },
    /// `SMLALD`, `SMLSLD` (`sub`): rdhi:rdlo += the sum or difference of the two signed halfword products.
    MulDualLong {
        rdlo: Reg,
        rdhi: Reg,
        rn: Reg,
        rm: Reg,
        sub: bool,
        swap: bool,
    },
    /// `SMMUL` (`ra` = None), `SMMLA`, `SMMLS` (`sub`): the top 32 bits of `ra << 32 ± rn * rm`; `round` (the `R`
    /// forms) adds `0x8000_0000` first.
    MulHigh {
        rd: Reg,
        rn: Reg,
        rm: Reg,
        ra: Option<Reg>,
        sub: bool,
        round: bool,
    },
    /// `QADD`, `QSUB`, `QDADD`, `QDSUB`: rd = sat(rm ± rn), with `rn` doubled and saturated first for the `D`
    /// forms. Q is set when any saturation happens.
    QArith {
        op: QOp,
        rd: Reg,
        rm: Reg,
        rn: Reg,
    },
    /// `SSAT`, `USAT` (`signed` = false): rd = `rn` shifted (`DecodeImmShift` with `kind` `Lsl` or `Asr`, so
    /// `ASR #0` means 32) and saturated to a `bits`-bit signed or unsigned value. Q is set on saturation.
    Sat {
        rd: Reg,
        rn: Reg,
        signed: bool,
        bits: u8,
        kind: ShiftKind,
        imm5: u8,
    },
    /// `SSAT16`, `USAT16`: each halfword of `rn` saturated to `bits` bits.
    Sat16 {
        rd: Reg,
        rn: Reg,
        signed: bool,
        bits: u8,
    },
    /// The parallel additions and subtractions (`SADD16`, `UQSUB8`, `SHASX`, …).
    Parallel {
        op: ParOp,
        kind: ParKind,
        rd: Reg,
        rn: Reg,
        rm: Reg,
    },
    /// `SEL`: each byte from `rn` where its GE bit is set, else from `rm`.
    Sel {
        rd: Reg,
        rn: Reg,
        rm: Reg,
    },
    /// `USAD8` (`ra` = None) and `USADA8`: the sum of the absolute differences of the four byte pairs, plus `ra`.
    Usad8 {
        rd: Reg,
        rn: Reg,
        rm: Reg,
        ra: Option<Reg>,
    },
    /// `PKHBT` (`top` = false: bottom half of `rn`, top half of `rm LSL imm5`) and `PKHTB` (bottom half of
    /// `rm ASR imm5`, where 0 means 32, and top half of `rn`).
    Pkh {
        rd: Reg,
        rn: Reg,
        rm: Reg,
        top: bool,
        imm5: u8,
    },
    /// `CRC32B/H/W` and, with `castagnoli`, `CRC32CB/H/W`: rd = CRC of the low `size` of `rm` into `rn`. It lowers
    /// to `ir::Op::Crc32`, which only the interpreter runs (arm32.md §4.7).
    Crc32 {
        size: MemSize,
        castagnoli: bool,
        rd: Reg,
        rn: Reg,
        rm: Reg,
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
    /// Single loads and stores. `signed` only for loads. The unprivileged forms (`LDRT`, `STRBT`, …) decode here
    /// too: at PL0 they make the same access.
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
    /// `LDREX*` and `LDAEX*` (`acquire`). `rt2` only for the doubleword form. The address is `rn + offset`;
    /// `offset` is nonzero only for T32 `LDREX` (word).
    LoadExcl {
        size: MemSize,
        rt: Reg,
        rt2: Option<Reg>,
        rn: Reg,
        offset: u16,
        acquire: bool,
    },
    /// `STREX*` and `STLEX*` (`release`); `rd` receives the status. `offset` as for [`Op::LoadExcl`].
    StoreExcl {
        size: MemSize,
        rd: Reg,
        rt: Reg,
        rt2: Option<Reg>,
        rn: Reg,
        offset: u16,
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
    /// `MSR APSR_<fields>, …` and `MSR CPSR_<fields>`: at PL0 a write to the `c` field changes nothing, and one to
    /// the `x` field sets `mask.e`.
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
    /// The two- and three-operand VFP arithmetic, `VMAXNM` and `VMINNM`.
    FpArith {
        op: FpOp3,
        size: FpSize,
        d: u8,
        n: u8,
        m: u8,
    },
    /// `VMOV` (register), `VABS`, `VNEG`, `VSQRT`.
    FpUnary {
        op: FpOp2,
        size: FpSize,
        d: u8,
        m: u8,
    },
    /// `VMOV` (immediate). `imm8` is the encoded value; [`vfp::vfp_expand_imm`] gives the constant.
    FpMovImm {
        size: FpSize,
        d: u8,
        imm8: u8,
    },
    /// `VCMP` and `VCMPE` (`signalling`); `m` = `None` compares with +0.0. Writes FPSCR.NZCV, never APSR
    /// (arm32.md §4.6).
    FpCmp {
        size: FpSize,
        d: u8,
        m: Option<u8>,
        signalling: bool,
    },
    /// `VSEL<cond>`: `d = cond ? n : m`, with `cond` one of EQ, VS, GE, GT.
    FpSel {
        cond: Cond,
        size: FpSize,
        d: u8,
        n: u8,
        m: u8,
    },
    /// `VRINT{R,Z,X,A,N,P,M}`; `exact` (only `VRINTX`) raises Inexact.
    FpRound {
        size: FpSize,
        d: u8,
        m: u8,
        rounding: FpRounding,
        exact: bool,
    },
    /// `VCVT` between F32 and F64: `d` counts `to`, `m` the other size.
    FpCvt {
        to: FpSize,
        d: u8,
        m: u8,
    },
    /// `VCVT{,R,A,N,P,M}` from `from` to a 32-bit integer in S register `d`.
    FpToInt {
        from: FpSize,
        signed: bool,
        rounding: FpRounding,
        d: u8,
        m: u8,
    },
    /// `VCVT` from the 32-bit integer in S register `m` to `to`.
    IntToFp {
        to: FpSize,
        signed: bool,
        d: u8,
        m: u8,
    },
    /// `VCVT` between floating point and fixed point in place, in register `d`. The fixed-point value is `bits` (16
    /// or 32) wide with `frac` fraction bits; float to fixed rounds toward zero, fixed to float by FPSCR.
    FpFixed {
        size: FpSize,
        to_fixed: bool,
        signed: bool,
        bits: u8,
        frac: u8,
        d: u8,
    },
    /// `VCVTB` and `VCVTT` (`top`) between half precision, in the bottom or top half of an S register, and `other`.
    /// `to_half`: `d` is that S register and `m` counts `other`; otherwise the reverse.
    FpHalf {
        to_half: bool,
        top: bool,
        other: FpSize,
        d: u8,
        m: u8,
    },
    /// `VMOV` between a core register and S register `sn` (`to_core` = `VMOV Rt, Sn`).
    FpMovCore {
        to_core: bool,
        rt: Reg,
        sn: u8,
    },
    /// `VMOV` between two core registers and D register `m` (`double`), or S registers `m` and `m + 1`.
    FpMovCore2 {
        to_core: bool,
        rt: Reg,
        rt2: Reg,
        m: u8,
        double: bool,
    },
    /// `VMOV` between a core register and lane `lane` of D register `dn`, with elements of `size` bits (32 is VFP, 8
    /// and 16 are Advanced SIMD). `signed` (core register targets only) sign-extends an 8- or 16-bit element.
    MovLane {
        to_core: bool,
        rt: Reg,
        dn: u8,
        size: u8,
        lane: u8,
        signed: bool,
    },
    /// `VMRS Rt, <reg>`; `reg` is the 4-bit FP system register (`1` = FPSCR; other values trap UNDEFINED at EL0 only
    /// when the predicate passes). `rt` = `None` is `VMRS APSR_nzcv, FPSCR`.
    Vmrs {
        reg: u8,
        rt: Option<Reg>,
    },
    /// `VMSR <reg>, Rt`; `reg` is the 4-bit FP system register (`1` = FPSCR; other values trap UNDEFINED at EL0 only
    /// when the predicate passes). For FPSCR, the value is masked by `FPSCR_MASK` (arm32.md §4.6).
    Vmsr {
        reg: u8,
        rt: Reg,
    },
    /// `VLDR` and `VSTR`: an immediate offset, never writeback. `rn` = PC reads [`DecodedInsn::literal_base`].
    FpMem {
        load: bool,
        size: FpSize,
        d: u8,
        addr: Addressing,
    },
    /// `VLDM`, `VSTM`, `VPUSH`, `VPOP`: `count` consecutive registers from `d`. `mode` is `Ia` or `Db`. With
    /// `extra_word`, `FLDMX`/`FSTMX` (odd `imm8`, D registers): the range and the writeback are 4 bytes longer, and
    /// nothing accesses the word at its top.
    FpMemMulti {
        load: bool,
        size: FpSize,
        d: u8,
        count: u8,
        rn: Reg,
        mode: BlockMode,
        wback: bool,
        extra_word: bool,
    },
    // Advanced SIMD. A register number counts D registers; with `q` the operands are the Q registers `d / 2` and so on,
    // and their numbers are even.
    /// Three registers of the same length.
    VThree {
        op: VOp,
        elem: VElem,
        q: bool,
        d: u8,
        n: u8,
        m: u8,
    },
    /// Three registers of different lengths.
    VThreeDiff {
        op: VOp,
        elem: VElem,
        shape: VDiff,
        d: u8,
        n: u8,
        m: u8,
    },
    /// Two registers and the scalar `Dm[index]`; `long` is `Qd = op(Dn, Dm[index])`.
    VScalar {
        op: VOp,
        elem: VElem,
        q: bool,
        long: bool,
        d: u8,
        n: u8,
        m: u8,
        index: u8,
    },
    /// Two registers and a shift amount (or the fraction bits of a fixed-point `VCVT`). Narrowing shifts read a Q
    /// register and write a D register; `VSHLL` and `VMOVL` the reverse.
    VShift {
        op: VOp,
        elem: VElem,
        q: bool,
        d: u8,
        m: u8,
        shift: u8,
    },
    /// Two registers, miscellaneous (`VMOVN` and the other narrowing moves read Q and write D; the `VSHLL` here,
    /// the reverse).
    VMisc {
        op: VOp,
        elem: VElem,
        q: bool,
        d: u8,
        m: u8,
    },
    /// One register and a modified immediate. `imm` is the expanded 64-bit pattern (`AdvSIMDExpandImm`), before
    /// `VMVN` and `VBIC` invert it; `cmode` gives its element type.
    VImm {
        op: VImmOp,
        q: bool,
        d: u8,
        cmode: u8,
        imm: u64,
    },
    /// `VEXT`: bytes from `imm4` of the pair `n:m`.
    VExt {
        q: bool,
        d: u8,
        n: u8,
        m: u8,
        imm4: u8,
    },
    /// `VTBL` and `VTBX` (`extend`) with the `len` table registers from `n` (arm32.md §4.6).
    VTbl {
        extend: bool,
        d: u8,
        n: u8,
        len: u8,
        m: u8,
    },
    /// `VDUP` of the scalar `Dm[index]`.
    VDupLane {
        q: bool,
        d: u8,
        m: u8,
        size: u8,
        index: u8,
    },
    /// `VDUP` of core register `rt`.
    VDupCore {
        q: bool,
        d: u8,
        rt: Reg,
        size: u8,
    },
    /// `VLDn` and `VSTn`. Member `k` of a structure, for register `r` of the `regs` of a member, is D register
    /// `d + k * inc + r`. `align` is the alignment the address must have, in bytes (0: none). Single-lane and
    /// all-lanes loads only read memory (arm32.md §4.5).
    VLdSt {
        load: bool,
        n: u8,
        shape: VMemShape,
        size: u8,
        d: u8,
        inc: u8,
        rn: Reg,
        post: VPost,
        align: u8,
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

/// The decoder's IT bookkeeping (arm32.md §4.3): the state of the instruction just decoded and of the one after it.
pub fn next_it_state(insn: &DecodedInsn, it: ItState) -> ItState {
    match insn.op {
        Op::It { firstcond, mask } => ItState(((firstcond.bits() as u8) << 4) | mask),
        _ => it.advance(),
    }
}
