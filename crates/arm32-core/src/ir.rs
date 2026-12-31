// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! The block IR (arm32.md §4.1, §4.2): what lowering produces, the interpreter runs and codegen translates.
//!
//! - A [`Block`] has one entry key, its entry ITSTATE, a list of statements and one terminator.
//! - A statement is one instruction ([`Inst`]) or a [`Stmt::Guarded`] list, which runs only if its condition holds on
//!   the NZCV value current at that point. Guarded lists do not nest.
//! - Values are SSA: each [`Value`] is defined once, by one instruction of its block, before any use. A value defined
//!   inside a guarded list is used only inside that list. Guest state crosses blocks only through the state ops.
//! - [`verify`] checks all of that and every operand's type.
//!
//! This stage holds the integer, flag, saturating, multiply, memory, system, VFP and Advanced SIMD ops. FP values are
//! `f32`/`f64` in S and D registers; every FP op names its size, rounds by the FPSCR unless it says otherwise, and
//! raises the FPSCR's cumulative flags, so it counts as an effect. Advanced SIMD values are whole D (`V64`) or Q
//! (`V128`) registers; [`Op::Neon`] carries the decoded operation, and those that saturate (FPSCR.QC) or compute in
//! floating point are effects.
//!
//! Two terminators beyond a plain branch (arm32.md §4.2):
//! - [`Terminator::If`], for a conditional instruction that ends the block other than a direct branch: `BL`, `BX`,
//!   `BLX`, a load or ALU write to the PC, `SVC`, a fallback. Its `then` may use the values of a guarded list just
//!   before it under the same condition, which hold the instruction's own work. `CondJump` stays the form of a
//!   conditional direct branch.
//! - [`Terminator::TestJump`], for `CBZ`/`CBNZ`, whose condition is a value rather than the flags.
//!
//! A block that ends inside an IT block continues with `Halt Poll` and the next instruction's ITSTATE in place of a
//! `Jump`, because entry keys carry no ITSTATE (arm32.md §4.3): the runtime resumes such a thread in the interpreter.

use core::fmt;

use crate::decode::{
    Barrier, FpRounding, FpSize, MemSize, ParKind, ParOp, QOp, VDiff, VElem, VKind, VOp,
};
use crate::isa::{Cond, ItState, Reg, ShiftKind};
use crate::state::HaltReason;

/// An entry key: the instruction's address with bit 0 set for T32 (arm32.md §5.1).
pub type Key = u32;

/// An SSA value, `%n`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Value(pub u32);

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "%{}", self.0)
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "%{}", self.0)
    }
}

/// The type of a value (arm32.md §4.1). `Nzcv` is a flags value in bits 31:28, all other bits 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    I1,
    I8,
    I16,
    I32,
    I64,
    F32,
    F64,
    V64,
    V128,
    Nzcv,
}

/// One of the four condition flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Flag {
    N,
    Z,
    C,
    V,
}

impl Flag {
    /// Its bit in host (and `GuestState::nzcv`) layout.
    pub const fn bit(self) -> u32 {
        match self {
            Flag::N => 31,
            Flag::Z => 30,
            Flag::C => 29,
            Flag::V => 28,
        }
    }
}

/// `SetNzcv`'s mask: which flags the write changes. Bits 3:0 = N, Z, C, V.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FlagMask(pub u8);

impl FlagMask {
    pub const ALL: FlagMask = FlagMask(0b1111);
    /// N and Z: `MULS`, `MLAS` and the long `S` multiplies.
    pub const NZ: FlagMask = FlagMask(0b1100);
    /// N, Z and C: the logical `S` instructions, which leave V unchanged.
    pub const NZC: FlagMask = FlagMask(0b1110);

    pub const fn has(self, flag: Flag) -> bool {
        let bit = match flag {
            Flag::N => 3,
            Flag::Z => 2,
            Flag::C => 1,
            Flag::V => 0,
        };
        self.0 & (1 << bit) != 0
    }

    /// The bits of `GuestState::nzcv` the write changes.
    pub const fn nzcv_bits(self) -> u32 {
        ((self.0 as u32) & 0xF) << 28
    }
}

/// Two-operand `i32` operations. Division by 0 gives 0, and `SDiv` of `INT_MIN` by -1 gives `INT_MIN` (arm32.md §4.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinOp {
    Add,
    Sub,
    And,
    Orr,
    Eor,
    Bic,
    Orn,
    Mul,
    UDiv,
    SDiv,
}

/// One-operand `i32` operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnOp {
    Not,
    Clz,
    Rbit,
    Rev,
    Rev16,
    Revsh,
}

/// Why an indirect jump leaves the block; `Return` lets codegen use the return ring (arm32.md §5.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JumpKind {
    /// The source is `lr`, or a load of the PC from `sp`.
    Return,
    Other,
}

/// One operation. Operands are values; the comment on each variant gives its operands and results.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    // ---- constants ----
    /// → i32
    Const32(u32),
    /// → i64
    Const64(u64),
    /// → i1
    ConstBit(bool),

    // ---- guest registers (arm32.md §2.1) ----
    /// → i32. r0-r14 only: lowering turns PC reads into constants (arm32.md §4.3).
    GetReg(Reg),
    /// (i32). r0-r14 only: PC writes are terminators.
    SetReg(Reg, Value),
    /// → i32, in `qge` layout (bit 27 = Q, bits 19:16 = GE).
    GetQge,
    /// (i32). Writes `qge` masked to Q and GE.
    SetQge(Value),
    /// (i1). Sets Q if the bit is 1; never clears it.
    SetQ(Value),

    // ---- flags ----
    /// → nzcv
    GetNzcv,
    /// (nzcv). Writes the flags the mask names and keeps the others.
    SetNzcv { mask: FlagMask, value: Value },
    /// (i1 n, i1 z, i1 c, i1 v) → nzcv
    MakeNzcv(Value, Value, Value, Value),
    /// (nzcv) → i1
    FlagOf(Flag, Value),
    /// → i1: ARM `ConditionHolds` on the current flags.
    CondHolds(Cond),
    /// (nzcv) → i32, the flags in bits 31:28 (`MRS`).
    NzcvToI32(Value),
    /// (i32) → nzcv, bits 31:28 of the value (`MSR`).
    I32ToNzcv(Value),

    // ---- integer ----
    /// (i32) → i32
    Unary(UnOp, Value),
    /// (i32, i32) → i32
    Binary(BinOp, Value, Value),
    /// (i1, T, T) → T: the second operand if the bit is 1, else the third.
    Select(Value, Value, Value),
    /// (i32 or i64) → i1
    IsZero(Value),
    /// (i32 or i64) → i1, the given bit.
    TestBit(u8, Value),
    /// (i1) → i32, 0 or 1.
    BitToI32(Value),
    /// (i32) → i32: sign- or zero-extends the low `bits` (8 or 16).
    Ext {
        signed: bool,
        bits: u8,
        value: Value,
    },
    /// (i32) → i32: `UBFX`/`SBFX`.
    Bfx {
        lsb: u8,
        width: u8,
        signed: bool,
        value: Value,
    },
    /// (i32 dst, i32 src) → i32: `dst` with bits lsb..lsb+width replaced by the low bits of `src` (`BFI`, `BFC`).
    Bfi {
        lsb: u8,
        width: u8,
        dst: Value,
        src: Value,
    },
    /// (i32, i32) → i64, unsigned product.
    UMull(Value, Value),
    /// (i32, i32) → i64, signed product.
    SMull(Value, Value),
    /// (i64, i64) → i64, modulo 2^64.
    Add64(Value, Value),
    /// (i64) → i32, the low word.
    Lo32(Value),
    /// (i64) → i32, the high word.
    Hi32(Value),
    /// (i32 lo, i32 hi) → i64
    Pair64(Value, Value),

    // ---- flag-producing ALU (arm32.md §4.2) ----
    /// (i32 x, i32 y, i1 carry) → (i32, nzcv): ARM `AddWithCarry`. `SUB`/`CMP` = (x, NOT y, 1); `SBC` = (x, NOT y,
    /// C); `RSB` = (NOT x, y, 1); `RSC` = (NOT x, y, C).
    AddWithCarry(Value, Value, Value),

    /// (i32) → i32: a shift by a constant 1-31, with no carry (packing, extension rotates).
    ShiftConst {
        kind: ShiftKind,
        amount: u8,
        value: Value,
    },

    // ---- shifter (arm32.md §4.4) ----
    /// (i32 x, i1 carry) → (i32, i1 carry out): `DecodeImmShift` then `Shift_C`, from the encoded amount, so
    /// `LSR #0` is LSR #32, `ASR #0` is ASR #32 and `ROR #0` is RRX.
    ShiftImm {
        kind: ShiftKind,
        imm5: u8,
        value: Value,
        carry: Value,
    },
    /// (i32 x, i32 amount, i1 carry) → (i32, i1): `Shift_C` by the amount's low byte.
    ShiftReg {
        kind: ShiftKind,
        value: Value,
        amount: Value,
        carry: Value,
    },
    /// (i1 carry) → (i32, i1): `ARMExpandImm_C`.
    ExpandImmA32 { imm12: u16, carry: Value },
    /// (i1 carry) → (i32, i1): `ThumbExpandImm_C`.
    ExpandImmT32 { imm12: u16, carry: Value },

    // ---- saturating and DSP ----
    /// (i32) → (i32, i1 saturated): `SSAT` to `bits` (1-32).
    SSat { bits: u8, value: Value },
    /// (i32) → (i32, i1): `USAT` to `bits` (0-31).
    USat { bits: u8, value: Value },
    /// (i32) → (i32, i1): `SSAT16` to `bits` (1-16).
    SSat16 { bits: u8, value: Value },
    /// (i32) → (i32, i1): `USAT16` to `bits` (0-15).
    USat16 { bits: u8, value: Value },
    /// (i32 rm, i32 rn) → (i32, i1 q): `QADD Rd, Rm, Rn` and the rest; the `D` forms double `rn`.
    QArith { op: QOp, rm: Value, rn: Value },
    /// (i32 rn, i32 rm) → (i32, i32 ge): the parallel additions and subtractions; `ge` in `qge` bits 19:16, 0 for the
    /// kinds that do not set GE.
    Par {
        op: ParOp,
        kind: ParKind,
        rn: Value,
        rm: Value,
    },
    /// (i32 rn, i32 rm, i32 qge) → i32: `SEL` by the GE bits of `qge`.
    Sel { rn: Value, rm: Value, ge: Value },
    /// (i32, i32) → i32: the sum of absolute byte differences.
    Usad8(Value, Value),
    /// (i32 rn, i32 rm, optional i32 ra) → (i32, i1 q): `SMUL<x><y>` / `SMLA<x><y>`. Q is 0 without `ra`.
    MulHalf {
        n_top: bool,
        m_top: bool,
        rn: Value,
        rm: Value,
        ra: Option<Value>,
    },
    /// (i32 rn, i32 rm, optional i32 ra) → (i32, i1 q): `SMULW<y>` / `SMLAW<y>`.
    MulWord {
        m_top: bool,
        rn: Value,
        rm: Value,
        ra: Option<Value>,
    },
    /// (i32 rn, i32 rm, i64 acc) → i64: `SMLAL<x><y>`.
    MulHalfLong {
        n_top: bool,
        m_top: bool,
        rn: Value,
        rm: Value,
        acc: Value,
    },
    /// (i32 rn, i32 rm, optional i32 ra) → (i32, i1 q): `SMUAD`/`SMLAD` (`sub` false), `SMUSD`/`SMLSD` (true); `swap`
    /// exchanges `rm`'s halves first.
    MulDual {
        sub: bool,
        swap: bool,
        rn: Value,
        rm: Value,
        ra: Option<Value>,
    },
    /// (i32 rn, i32 rm, i64 acc) → i64: `SMLALD`/`SMLSLD`.
    MulDualLong {
        sub: bool,
        swap: bool,
        rn: Value,
        rm: Value,
        acc: Value,
    },
    /// (i32 rn, i32 rm, optional i32 ra) → i32: `SMMUL`, `SMMLA` (`sub` false), `SMMLS` (true); `round` adds
    /// 0x8000_0000 before taking the high word.
    MulHigh {
        sub: bool,
        round: bool,
        rn: Value,
        rm: Value,
        ra: Option<Value>,
    },
    /// (i32 rn, i32 rm, i32 lo, i32 hi) → i64: `UMAAL`.
    Umaal {
        rn: Value,
        rm: Value,
        lo: Value,
        hi: Value,
    },
    /// (i32 acc, i32 value) → i32: `CRC32*`, over the low `size` bytes of `value`. Only the interpreter runs it;
    /// code generation leaves a block that holds it to the interpreter (arm32.md §6.3).
    Crc32 {
        size: MemSize,
        castagnoli: bool,
        acc: Value,
        value: Value,
    },

    // ---- memory (arm32.md §4.5) ----
    /// (i32 addr) → i32, zero- or sign-extended; `size` is 8, 16 or 32 bits.
    Load {
        size: MemSize,
        signed: bool,
        addr: Value,
    },
    /// (i32 addr, i32 value); `size` is 8, 16 or 32 bits.
    Store {
        size: MemSize,
        addr: Value,
        value: Value,
    },
    /// (i32 addr) → i64: one 64-bit access (`LDRD`).
    LoadPair64(Value),
    /// (i32 addr, i64 value): `STRD`.
    StorePair64 { addr: Value, value: Value },
    /// (i32 addr) → i32: `LDA*`.
    LoadAcq { size: MemSize, addr: Value },
    /// (i32 addr, i32 value): `STL*`.
    StoreRel {
        size: MemSize,
        addr: Value,
        value: Value,
    },
    /// (i32 addr) → i32, or i64 for `B64`: `LDREX*`/`LDAEX*`.
    LoadExcl {
        size: MemSize,
        acquire: bool,
        addr: Value,
    },
    /// (i32 addr, i32 or i64 value) → i32 status (0 = stored): `STREX*`/`STLEX*`.
    StoreExcl {
        size: MemSize,
        release: bool,
        addr: Value,
        value: Value,
    },
    /// `CLREX`
    ClearExcl,
    /// `DMB`/`DSB`/`ISB` with its 4-bit option.
    Barrier { kind: Barrier, option: u8 },

    // ---- system (arm32.md §4.7) ----
    /// → i32: `TPIDRURO` if `ro`, else `TPIDRURW`.
    GetTpidr { ro: bool },
    /// (i32)
    SetTpidrurw(Value),
    /// → i64: the virtual or physical counter, scaled (arm32.md §4.7).
    ReadCounter { virt: bool },

    // ---- VFP (arm32.md §4.6) ----
    /// → f32: S register n (0-31).
    GetS(u8),
    /// (f32)
    SetS(u8, Value),
    /// → f64: D register n (0-31).
    GetD(u8),
    /// (f64)
    SetD(u8, Value),
    /// (i32) → f32, (f32) → i32, (i64) → f64, (f64) → i64: the same bits.
    Bitcast(Value),
    /// (F, F) → F, F the type of `size`: `FPAdd`, `FPSub`, `FPMul`, `FPDiv`, `FPMaxNum`, `FPMinNum`.
    FBin {
        op: FBinOp,
        size: FpSize,
        a: Value,
        b: Value,
    },
    /// (F) → F: `FPAbs` and `FPNeg` (sign bit only, no flags), `FPSqrt`.
    FUn {
        op: FUnOp,
        size: FpSize,
        value: Value,
    },
    /// (F addend, F a, F b) → F: `FPMulAdd`, `addend + a × b` rounded once.
    FMulAdd {
        size: FpSize,
        addend: Value,
        a: Value,
        b: Value,
    },
    /// (F, F) → nzcv: `FPCompare`; `signalling` (`VCMPE`) raises Invalid for a quiet NaN too.
    FCmp {
        size: FpSize,
        signalling: bool,
        a: Value,
        b: Value,
    },
    /// (f32) → f64 or (f64) → f32: `FPConvert` to `to`.
    FCvt { to: FpSize, value: Value },
    /// (F) → F: `FPRoundInt`; `exact` raises Inexact.
    FRint {
        size: FpSize,
        rounding: FpRounding,
        exact: bool,
        value: Value,
    },
    /// (F) → i32: `FPToFixed` to a `bits`-wide (16 or 32) integer with `frac` fraction bits, saturating, then sign-
    /// or zero-extended to 32 bits. Only the 32-bit integer form (`frac` 0) takes a `rounding` other than `Zero`;
    /// `verify` refuses the rest, as no guest instruction needs them (`VCVT` to fixed point rounds toward zero).
    FToFixed {
        from: FpSize,
        signed: bool,
        bits: u8,
        frac: u8,
        rounding: FpRounding,
        value: Value,
    },
    /// (i32) → F: `FixedToFP` of the low `bits` (16 or 32) with `frac` fraction bits. `rounding` is `Fpscr` for
    /// `VCVT` from an integer (32 bits, `frac` 0) and `TiesEven` for `VCVT` from fixed point, which rounds to
    /// nearest whatever the FPSCR says (`FixedToFP(..., FPRounding_TIEEVEN)` in the AArch32 pseudocode).
    FixedToF {
        to: FpSize,
        signed: bool,
        bits: u8,
        frac: u8,
        rounding: FpRounding,
        value: Value,
    },
    /// (F) → i32, a half-precision value in bits 15:0 (FPSCR.AHP picks the format): `FPConvert`.
    FToHalf { from: FpSize, value: Value },
    /// (i32) → F, from the half-precision value in bits 15:0: `FPConvert`.
    HalfToF { to: FpSize, value: Value },
    /// → i32: the FPSCR.
    GetFpscr,
    /// (i32): writes the FPSCR, masked by `FPSCR_MASK` (`VMSR`).
    SetFpscr(Value),
    /// (nzcv): writes FPSCR\[31:28\] (`VCMP`).
    SetFpscrNzcv(Value),
    /// (i32 addr): an alignment fault unless `addr` is a multiple of `bytes` (a power of two): the word-aligned
    /// `MemA` of `LDRD`, `LDM`, `VLDR`, `VLDM` and their stores, or the alignment a `VLDn`/`VSTn` names.
    CheckAlign { bytes: u8, addr: Value },
    /// (i32 value): `Halt Undefined` with `info` (the raw word) at `resume` (with `resume_it`) when bit 9 of `value`,
    /// the E bit an `MSR` with the `x` field writes, is 1: the engine runs little-endian only (arm32.md §4.3).
    /// Nothing when it is 0. Only the interpreter runs it; code generation leaves a block that holds it to the
    /// interpreter (arm32.md §6.3).
    CheckEndian {
        value: Value,
        info: u32,
        resume: Key,
        resume_it: ItState,
    },

    // ---- Advanced SIMD (arm32.md §4.6) ----
    /// → V64 (D register `n`) or, with `q`, V128 (Q register `n / 2`, `n` even).
    GetV { q: bool, n: u8 },
    /// (V64 or V128): as [`Op::GetV`].
    SetV { q: bool, n: u8, value: Value },
    /// → V64 (the low 64 bits) or, with `q`, V128.
    ConstV { q: bool, bits: u128 },
    /// (V) → i32, the `size`-bit (8, 16, 32) lane `index` zero-extended, or i64 for size 64.
    VGetLane { size: u8, index: u8, vec: Value },
    /// (V, i32 or i64) → V: `vec` with lane `index` replaced by the low `size` bits of `value`.
    VSetLane {
        size: u8,
        index: u8,
        vec: Value,
        value: Value,
    },
    /// (i32) → V64 or V128: the low `size` bits of `value` in every lane (`VDUP`).
    VDup { q: bool, size: u8, value: Value },
    /// (V, V, optional V) → V: an Advanced SIMD data-processing instruction on whole registers (arm32.md §4.2), its
    /// shape given by `form`. `a` and `b` are the decoder's `n` and `m` (for the two-register forms, `a` is `m`), and
    /// `acc` is the destination's old value for the operations that read it.
    Neon {
        op: VOp,
        elem: VElem,
        form: VForm,
        a: Value,
        b: Option<Value>,
        acc: Option<Value>,
    },
    /// (V n, V m) → V: `VEXT`, the bytes from `imm4` of `m:n`.
    VExt {
        q: bool,
        imm4: u8,
        n: Value,
        m: Value,
    },
    /// (V64 × `len`, V64 index, optional V64 dst) → V64: `VTBL`, or `VTBX` with `dst`. An index of 8 × `len` or more
    /// gives 0, or `dst`'s byte (arm32.md §4.6). Unused `table` entries repeat the last.
    VTbl {
        len: u8,
        table: [Value; 4],
        index: Value,
        dst: Option<Value>,
    },
}

/// The register shape of an [`Op::Neon`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VForm {
    /// Every operand and the result are D registers, or Q registers with `q`.
    Same { q: bool },
    /// The three-register forms of different lengths.
    Diff(VDiff),
    /// One operand and the result of the same length, with an immediate: the fraction bits of a fixed-point
    /// `VCVT`, or a shift amount.
    Imm { q: bool, amount: u8 },
    /// Narrowing shift by immediate: `V128` input to `V64` result.
    ImmNarrow { amount: u8 },
    /// Lengthening shift (or `VMOVL`) by immediate: `V64` input to `V128` result.
    ImmLong { amount: u8 },
    /// Narrowing one-operand form: `V128` input to `V64` result (`VMOVN`, `VQMOVN`, `VQMOVUN`, `VCVT.F16.F32`).
    Narrow,
    /// Lengthening one-operand form: `V64` input to `V128` result (`VCVT.F32.F16`).
    Long,
    /// Two-register permute half (`VTRN`, `VUZP`, `VZIP`): `a` is the old `d`, `b` is the old `m`; `!high` computes
    /// the new `d`, `high` the new `m`.
    Pair { q: bool, high: bool },
}

impl VForm {
    /// The types of the result and of `a`, `b` and `acc`.
    pub const fn types(self) -> [Type; 4] {
        match self {
            VForm::Same { q } | VForm::Imm { q, .. } | VForm::Pair { q, .. } => [vec_type(q); 4],
            VForm::Diff(VDiff::Long) => [Type::V128, Type::V64, Type::V64, Type::V128],
            VForm::Diff(VDiff::Wide) => [Type::V128, Type::V128, Type::V64, Type::V128],
            VForm::Diff(VDiff::Narrow) => [Type::V64, Type::V128, Type::V128, Type::V64],
            VForm::ImmNarrow { .. } | VForm::Narrow => {
                [Type::V64, Type::V128, Type::V64, Type::V64]
            }
            VForm::ImmLong { .. } | VForm::Long => [Type::V128, Type::V64, Type::V64, Type::V128],
        }
    }
}

/// The vector type of a D register, or of a Q register with `q`.
pub const fn vec_type(q: bool) -> Type {
    if q { Type::V128 } else { Type::V64 }
}

/// The two-operand FP ops.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FBinOp {
    Add,
    Sub,
    Mul,
    Div,
    MaxNm,
    MinNm,
}

/// The one-operand FP ops.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FUnOp {
    Abs,
    Neg,
    Sqrt,
}

/// The value type of an FP size.
pub const fn fp_type(size: FpSize) -> Type {
    match size {
        FpSize::F32 => Type::F32,
        FpSize::F64 => Type::F64,
    }
}

impl Op {
    /// The values the op reads, in operand order.
    pub fn operands(&self) -> Vec<Value> {
        use Op::*;
        match *self {
            Const32(_)
            | Const64(_)
            | ConstBit(_)
            | GetReg(_)
            | GetQge
            | GetNzcv
            | CondHolds(_)
            | ClearExcl
            | Barrier { .. }
            | GetTpidr { .. }
            | ReadCounter { .. }
            | GetS(_)
            | GetD(_)
            | GetFpscr
            | GetV { .. }
            | ConstV { .. } => vec![],
            SetReg(_, v)
            | SetQge(v)
            | SetQ(v)
            | SetNzcv { value: v, .. }
            | FlagOf(_, v)
            | NzcvToI32(v)
            | I32ToNzcv(v)
            | Unary(_, v)
            | IsZero(v)
            | TestBit(_, v)
            | BitToI32(v)
            | Ext { value: v, .. }
            | Bfx { value: v, .. }
            | ShiftConst { value: v, .. }
            | Lo32(v)
            | Hi32(v)
            | ExpandImmA32 { carry: v, .. }
            | ExpandImmT32 { carry: v, .. }
            | SSat { value: v, .. }
            | USat { value: v, .. }
            | SSat16 { value: v, .. }
            | USat16 { value: v, .. }
            | Load { addr: v, .. }
            | LoadPair64(v)
            | LoadAcq { addr: v, .. }
            | LoadExcl { addr: v, .. }
            | SetTpidrurw(v)
            | SetS(_, v)
            | SetD(_, v)
            | Bitcast(v)
            | FUn { value: v, .. }
            | FCvt { value: v, .. }
            | FRint { value: v, .. }
            | FToFixed { value: v, .. }
            | FixedToF { value: v, .. }
            | FToHalf { value: v, .. }
            | HalfToF { value: v, .. }
            | SetFpscr(v)
            | SetFpscrNzcv(v)
            | CheckAlign { addr: v, .. }
            | CheckEndian { value: v, .. }
            | SetV { value: v, .. }
            | VGetLane { vec: v, .. }
            | VDup { value: v, .. } => vec![v],
            VSetLane { vec, value, .. } => vec![vec, value],
            VExt { n, m, .. } => vec![n, m],
            Neon { a, b, acc, .. } => {
                let mut v = vec![a];
                v.extend(b);
                v.extend(acc);
                v
            }
            VTbl {
                len,
                table,
                index,
                dst,
            } => {
                let mut v = table[..usize::from(len)].to_vec();
                v.push(index);
                v.extend(dst);
                v
            }
            Binary(_, a, b)
            | UMull(a, b)
            | SMull(a, b)
            | Add64(a, b)
            | Pair64(a, b)
            | Usad8(a, b)
            | Bfi { dst: a, src: b, .. }
            | ShiftImm {
                value: a, carry: b, ..
            }
            | QArith { rm: a, rn: b, .. }
            | Par { rn: a, rm: b, .. }
            | Crc32 {
                acc: a, value: b, ..
            }
            | Store {
                addr: a, value: b, ..
            }
            | StorePair64 { addr: a, value: b }
            | StoreRel {
                addr: a, value: b, ..
            }
            | StoreExcl {
                addr: a, value: b, ..
            }
            | FBin { a, b, .. }
            | FCmp { a, b, .. } => vec![a, b],
            Select(a, b, c)
            | AddWithCarry(a, b, c)
            | ShiftReg {
                value: a,
                amount: b,
                carry: c,
                ..
            }
            | Sel {
                rn: a,
                rm: b,
                ge: c,
            }
            | MulHalfLong {
                rn: a,
                rm: b,
                acc: c,
                ..
            }
            | MulDualLong {
                rn: a,
                rm: b,
                acc: c,
                ..
            }
            | FMulAdd {
                addend: a,
                a: b,
                b: c,
                ..
            } => vec![a, b, c],
            MakeNzcv(a, b, c, d)
            | Umaal {
                rn: a,
                rm: b,
                lo: c,
                hi: d,
            } => vec![a, b, c, d],
            MulHalf { rn, rm, ra, .. }
            | MulWord { rn, rm, ra, .. }
            | MulDual { rn, rm, ra, .. }
            | MulHigh { rn, rm, ra, .. } => {
                let mut v = vec![rn, rm];
                v.extend(ra);
                v
            }
        }
    }

    /// Whether the op changes guest state or memory, or has another effect beyond its results.
    pub const fn has_effect(&self) -> bool {
        use Op::*;
        matches!(
            self,
            SetReg(..)
                | SetQge(_)
                | SetQ(_)
                | SetNzcv { .. }
                | Store { .. }
                | StorePair64 { .. }
                | StoreRel { .. }
                | LoadExcl { .. }
                | StoreExcl { .. }
                | ClearExcl
                | Barrier { .. }
                | SetTpidrurw(_)
                // a load can fault, so it is kept even when its value is unused
                | Load { .. }
                | LoadPair64(_)
                | LoadAcq { .. }
                | SetS(..)
                | SetD(..)
                | SetFpscr(_)
                | SetFpscrNzcv(_)
                | CheckAlign { .. }
                | CheckEndian { .. }
                | SetV { .. }
                // FP ops raise the cumulative flags
                | FBin { .. }
                | FUn { op: FUnOp::Sqrt, .. }
                | FMulAdd { .. }
                | FCmp { .. }
                | FCvt { .. }
                | FRint { .. }
                | FToFixed { .. }
                | FixedToF { .. }
                | FToHalf { .. }
                | HalfToF { .. }
        ) || match self {
            Neon { op, elem, .. } => neon_has_effect(*op, *elem),
            _ => false,
        }
    }

    /// Checks the operand types (`ty` gives a value's type) and gives the result types.
    pub fn signature(&self, ty: &dyn Fn(Value) -> Option<Type>) -> Result<Vec<Type>, String> {
        use Op::*;
        use Type::*;
        let want = |v: Value, t: Type| -> Result<(), String> {
            match ty(v) {
                Some(got) if got == t => Ok(()),
                Some(got) => Err(format!("{v} is {got:?}, expected {t:?}")),
                None => Err(format!("{v} is not defined here")),
            }
        };
        let int = |v: Value| -> Result<Type, String> {
            match ty(v) {
                Some(t @ (I32 | I64)) => Ok(t),
                Some(got) => Err(format!("{v} is {got:?}, expected I32 or I64")),
                None => Err(format!("{v} is not defined here")),
            }
        };
        let i32s = |vs: &[Value]| vs.iter().try_for_each(|&v| want(v, I32));
        let vreg = |q: bool, n: u8| -> Result<(), String> {
            if n > 31 || (q && n % 2 != 0) {
                Err(format!("no register d{n} (q: {q})"))
            } else {
                Ok(())
            }
        };
        let vector = |v: Value| -> Result<Type, String> {
            match ty(v) {
                Some(t @ (V64 | V128)) => Ok(t),
                Some(got) => Err(format!("{v} is {got:?}, expected V64 or V128")),
                None => Err(format!("{v} is not defined here")),
            }
        };
        let lane = |t: Type, size: u8, index: u8| -> Result<(), String> {
            let bits = if t == V128 { 128 } else { 64 };
            if matches!(size, 8 | 16 | 32 | 64) && u32::from(index) * u32::from(size) < bits {
                Ok(())
            } else {
                Err(format!("no {size}-bit lane {index} in {t:?}"))
            }
        };
        let narrow = |size: MemSize| -> Result<(), String> {
            if size == MemSize::B64 {
                Err("a 64-bit access goes through LoadPair64 or StorePair64".into())
            } else {
                Ok(())
            }
        };
        Ok(match *self {
            Const32(_) => vec![I32],
            Const64(_) => vec![I64],
            ConstBit(_) => vec![I1],
            GetReg(r) => {
                if r.is_pc() {
                    return Err("GetReg pc: PC reads are constants".into());
                }
                vec![I32]
            }
            SetReg(r, v) => {
                if r.is_pc() {
                    return Err("SetReg pc: PC writes are terminators".into());
                }
                want(v, I32)?;
                vec![]
            }
            GetQge => vec![I32],
            SetQge(v) => {
                want(v, I32)?;
                vec![]
            }
            SetQ(v) => {
                want(v, I1)?;
                vec![]
            }
            GetNzcv => vec![Nzcv],
            SetNzcv { mask, value } => {
                if mask.0 == 0 || mask.0 > 0xF {
                    return Err(format!("SetNzcv mask {:#x}", mask.0));
                }
                want(value, Nzcv)?;
                vec![]
            }
            MakeNzcv(n, z, c, v) => {
                for x in [n, z, c, v] {
                    want(x, I1)?;
                }
                vec![Nzcv]
            }
            FlagOf(_, v) => {
                want(v, Nzcv)?;
                vec![I1]
            }
            CondHolds(c) => {
                if c == Cond::Nv {
                    return Err("CondHolds nv".into());
                }
                vec![I1]
            }
            NzcvToI32(v) => {
                want(v, Nzcv)?;
                vec![I32]
            }
            I32ToNzcv(v) => {
                want(v, I32)?;
                vec![Nzcv]
            }
            Unary(_, v) => {
                want(v, I32)?;
                vec![I32]
            }
            Binary(_, a, b) => {
                i32s(&[a, b])?;
                vec![I32]
            }
            Select(c, a, b) => {
                want(c, I1)?;
                let t = ty(a).ok_or_else(|| format!("{a} is not defined here"))?;
                want(b, t)?;
                vec![t]
            }
            IsZero(v) => {
                int(v)?;
                vec![I1]
            }
            TestBit(bit, v) => {
                let t = int(v)?;
                if u32::from(bit) >= if t == I32 { 32 } else { 64 } {
                    return Err(format!("TestBit {bit} of a {t:?}"));
                }
                vec![I1]
            }
            BitToI32(v) => {
                want(v, I1)?;
                vec![I32]
            }
            Ext { bits, value, .. } => {
                if bits != 8 && bits != 16 {
                    return Err(format!("Ext of {bits} bits"));
                }
                want(value, I32)?;
                vec![I32]
            }
            Bfx {
                lsb, width, value, ..
            } => {
                check_field(lsb, width)?;
                want(value, I32)?;
                vec![I32]
            }
            Bfi {
                lsb,
                width,
                dst,
                src,
            } => {
                check_field(lsb, width)?;
                i32s(&[dst, src])?;
                vec![I32]
            }
            UMull(a, b) | SMull(a, b) => {
                i32s(&[a, b])?;
                vec![I64]
            }
            Add64(a, b) => {
                want(a, I64)?;
                want(b, I64)?;
                vec![I64]
            }
            Lo32(v) | Hi32(v) => {
                want(v, I64)?;
                vec![I32]
            }
            Pair64(a, b) => {
                i32s(&[a, b])?;
                vec![I64]
            }
            AddWithCarry(x, y, c) => {
                i32s(&[x, y])?;
                want(c, I1)?;
                vec![I32, Nzcv]
            }
            ShiftConst { amount, value, .. } => {
                if amount == 0 || amount > 31 {
                    return Err(format!("ShiftConst by {amount}"));
                }
                want(value, I32)?;
                vec![I32]
            }
            ShiftImm {
                imm5, value, carry, ..
            } => {
                if imm5 > 31 {
                    return Err(format!("ShiftImm imm5 {imm5}"));
                }
                want(value, I32)?;
                want(carry, I1)?;
                vec![I32, I1]
            }
            ShiftReg {
                value,
                amount,
                carry,
                ..
            } => {
                i32s(&[value, amount])?;
                want(carry, I1)?;
                vec![I32, I1]
            }
            ExpandImmA32 { imm12, carry } | ExpandImmT32 { imm12, carry } => {
                if imm12 > 0xFFF {
                    return Err(format!("imm12 {imm12:#x}"));
                }
                want(carry, I1)?;
                vec![I32, I1]
            }
            SSat { bits, value } => {
                saturate_bits(bits, 1, 32)?;
                want(value, I32)?;
                vec![I32, I1]
            }
            USat { bits, value } => {
                saturate_bits(bits, 0, 31)?;
                want(value, I32)?;
                vec![I32, I1]
            }
            SSat16 { bits, value } => {
                saturate_bits(bits, 1, 16)?;
                want(value, I32)?;
                vec![I32, I1]
            }
            USat16 { bits, value } => {
                saturate_bits(bits, 0, 15)?;
                want(value, I32)?;
                vec![I32, I1]
            }
            QArith { rm, rn, .. } => {
                i32s(&[rm, rn])?;
                vec![I32, I1]
            }
            Par { rn, rm, .. } => {
                i32s(&[rn, rm])?;
                vec![I32, I32]
            }
            Sel { rn, rm, ge } => {
                i32s(&[rn, rm, ge])?;
                vec![I32]
            }
            Usad8(a, b) => {
                i32s(&[a, b])?;
                vec![I32]
            }
            MulHalf { rn, rm, ra, .. }
            | MulWord { rn, rm, ra, .. }
            | MulDual { rn, rm, ra, .. } => {
                i32s(&[rn, rm])?;
                if let Some(ra) = ra {
                    want(ra, I32)?;
                }
                vec![I32, I1]
            }
            MulHalfLong { rn, rm, acc, .. } | MulDualLong { rn, rm, acc, .. } => {
                i32s(&[rn, rm])?;
                want(acc, I64)?;
                vec![I64]
            }
            MulHigh {
                sub, rn, rm, ra, ..
            } => {
                i32s(&[rn, rm])?;
                match ra {
                    Some(ra) => want(ra, I32)?,
                    None if sub => return Err("MulHigh sub without an accumulator".into()),
                    None => {}
                }
                vec![I32]
            }
            Umaal { rn, rm, lo, hi } => {
                i32s(&[rn, rm, lo, hi])?;
                vec![I64]
            }
            Crc32 {
                size, acc, value, ..
            } => {
                if size == MemSize::B64 {
                    return Err("Crc32 of 64 bits".into());
                }
                i32s(&[acc, value])?;
                vec![I32]
            }
            Load { size, addr, .. } => {
                narrow(size)?;
                want(addr, I32)?;
                vec![I32]
            }
            Store { size, addr, value } | StoreRel { size, addr, value } => {
                narrow(size)?;
                i32s(&[addr, value])?;
                vec![]
            }
            LoadPair64(addr) => {
                want(addr, I32)?;
                vec![I64]
            }
            StorePair64 { addr, value } => {
                want(addr, I32)?;
                want(value, I64)?;
                vec![]
            }
            LoadAcq { size, addr } => {
                narrow(size)?;
                want(addr, I32)?;
                vec![I32]
            }
            LoadExcl { size, addr, .. } => {
                want(addr, I32)?;
                vec![if size == MemSize::B64 { I64 } else { I32 }]
            }
            StoreExcl {
                size, addr, value, ..
            } => {
                want(addr, I32)?;
                want(value, if size == MemSize::B64 { I64 } else { I32 })?;
                vec![I32]
            }
            ClearExcl => vec![],
            Barrier { option, .. } => {
                if option > 0xF {
                    return Err(format!("barrier option {option:#x}"));
                }
                vec![]
            }
            GetTpidr { .. } => vec![I32],
            SetTpidrurw(v) => {
                want(v, I32)?;
                vec![]
            }
            ReadCounter { .. } => vec![I64],
            GetS(n) | GetD(n) if n > 31 => return Err(format!("FP register {n}")),
            SetS(n, _) | SetD(n, _) if n > 31 => return Err(format!("FP register {n}")),
            GetS(_) => vec![F32],
            GetD(_) => vec![F64],
            SetS(_, v) => {
                want(v, F32)?;
                vec![]
            }
            SetD(_, v) => {
                want(v, F64)?;
                vec![]
            }
            Bitcast(v) => match ty(v) {
                Some(I32) => vec![F32],
                Some(F32) => vec![I32],
                Some(I64) => vec![F64],
                Some(F64) => vec![I64],
                Some(t) => return Err(format!("{v} is {t:?}: no bitcast")),
                None => return Err(format!("{v} is not defined here")),
            },
            FBin { size, a, b, .. } => {
                want(a, fp_type(size))?;
                want(b, fp_type(size))?;
                vec![fp_type(size)]
            }
            FUn { size, value, .. } | FRint { size, value, .. } => {
                want(value, fp_type(size))?;
                vec![fp_type(size)]
            }
            FMulAdd { size, addend, a, b } => {
                for v in [addend, a, b] {
                    want(v, fp_type(size))?;
                }
                vec![fp_type(size)]
            }
            FCmp { size, a, b, .. } => {
                want(a, fp_type(size))?;
                want(b, fp_type(size))?;
                vec![Nzcv]
            }
            FCvt { to, value } => {
                let from = match to {
                    FpSize::F32 => F64,
                    FpSize::F64 => F32,
                };
                want(value, from)?;
                vec![fp_type(to)]
            }
            FToFixed {
                from,
                bits,
                frac,
                rounding,
                value,
                ..
            } => {
                fixed(bits, frac)?;
                if (bits == 16 || frac > 0) && rounding != FpRounding::Zero {
                    return Err(format!(
                        "fixed point of {bits} bits, {frac} fraction bits rounds toward zero, not {rounding:?}"
                    ));
                }
                want(value, fp_type(from))?;
                vec![I32]
            }
            FixedToF {
                to,
                bits,
                frac,
                rounding,
                value,
                ..
            } => {
                fixed(bits, frac)?;
                let want_rounding = if bits == 32 && frac == 0 {
                    FpRounding::Fpscr
                } else {
                    FpRounding::TiesEven
                };
                if rounding != want_rounding {
                    return Err(format!(
                        "from fixed point of {bits} bits, {frac} fraction bits rounds {want_rounding:?}, not {rounding:?}"
                    ));
                }
                want(value, I32)?;
                vec![fp_type(to)]
            }
            FToHalf { from, value } => {
                want(value, fp_type(from))?;
                vec![I32]
            }
            HalfToF { to, value } => {
                want(value, I32)?;
                vec![fp_type(to)]
            }
            GetFpscr => vec![I32],
            SetFpscr(v) => {
                want(v, I32)?;
                vec![]
            }
            CheckAlign { bytes, addr } => {
                if !bytes.is_power_of_two() || bytes > 32 {
                    return Err(format!("alignment {bytes}"));
                }
                want(addr, I32)?;
                vec![]
            }
            CheckEndian { value, .. } => {
                want(value, I32)?;
                vec![]
            }
            GetV { q, n } => {
                vreg(q, n)?;
                vec![vec_type(q)]
            }
            SetV { q, n, value } => {
                vreg(q, n)?;
                want(value, vec_type(q))?;
                vec![]
            }
            ConstV { q, bits } => {
                if !q && bits >> 64 != 0 {
                    return Err("a V64 constant above 64 bits".into());
                }
                vec![vec_type(q)]
            }
            VGetLane { size, index, vec } => {
                let t = vector(vec)?;
                lane(t, size, index)?;
                vec![if size == 64 { I64 } else { I32 }]
            }
            VSetLane {
                size,
                index,
                vec,
                value,
            } => {
                let t = vector(vec)?;
                lane(t, size, index)?;
                want(value, if size == 64 { I64 } else { I32 })?;
                vec![t]
            }
            VDup { q, size, value } => {
                if !matches!(size, 8 | 16 | 32) {
                    return Err(format!("VDUP of {size}-bit lanes"));
                }
                want(value, I32)?;
                vec![vec_type(q)]
            }
            Neon {
                op,
                elem,
                form,
                a,
                b,
                acc,
            } => {
                if !crate::neon::supported(op, elem, form) {
                    return Err(format!("{op:?} on {elem:?} in {form:?} is not held yet"));
                }
                let (needs_b, needs_acc) = crate::neon::operand_shape(op, form);
                if b.is_some() != needs_b {
                    return Err(format!("{op:?} in {form:?} expects b={needs_b}"));
                }
                if acc.is_some() != needs_acc {
                    return Err(format!("{op:?} in {form:?} expects acc={needs_acc}"));
                }
                let [r, ta, tb, tacc] = form.types();
                want(a, ta)?;
                if let Some(b) = b {
                    want(b, tb)?;
                }
                if let Some(acc) = acc {
                    want(acc, tacc)?;
                }
                vec![r]
            }
            VExt { q, imm4, n, m } => {
                if imm4 >= if q { 16 } else { 8 } {
                    return Err(format!("VEXT #{imm4}"));
                }
                want(n, vec_type(q))?;
                want(m, vec_type(q))?;
                vec![vec_type(q)]
            }
            VTbl {
                len,
                table,
                index,
                dst,
            } => {
                if !(1..=4).contains(&len) {
                    return Err(format!("a table of {len} registers"));
                }
                for &t in &table[..usize::from(len)] {
                    want(t, V64)?;
                }
                want(index, V64)?;
                if let Some(d) = dst {
                    want(d, V64)?;
                }
                vec![V64]
            }
            SetFpscrNzcv(v) => {
                want(v, Nzcv)?;
                vec![]
            }
        })
    }
}

/// Whether an Advanced SIMD operation is an effect: it saturates (and may set FPSCR.QC) or computes in floating point
/// (and raises the cumulative flags).
pub const fn neon_has_effect(op: VOp, elem: VElem) -> bool {
    use VOp::*;
    matches!(elem.kind, VKind::Float)
        || matches!(
            op,
            Qadd | Qsub
                | Qabs
                | Qneg
                | Qdmulh
                | Qrdmulh
                | Qshl
                | Qrshl
                | Qshlu
                | Qshrn
                | Qrshrn
                | Qshrun
                | Qrshrun
                | Qdmlal
                | Qdmlsl
                | Qdmull
                | Qmovn
                | Qmovun
                | FloatToInt { .. }
                | IntToFloat { .. }
                | FloatToFixed { .. }
                | FixedToFloat { .. }
                | F32ToF16
                | F16ToF32
                | Rint { .. }
                | Recpe
                | Rsqrte
        )
}

fn fixed(bits: u8, frac: u8) -> Result<(), String> {
    if (bits == 16 || bits == 32) && frac <= bits {
        Ok(())
    } else {
        Err(format!("fixed point of {bits} bits, {frac} fraction bits"))
    }
}

fn check_field(lsb: u8, width: u8) -> Result<(), String> {
    if width == 0 || u32::from(lsb) + u32::from(width) > 32 {
        Err(format!("bit field lsb {lsb}, width {width}"))
    } else {
        Ok(())
    }
}

fn saturate_bits(bits: u8, min: u8, max: u8) -> Result<(), String> {
    if bits < min || bits > max {
        Err(format!("saturation to {bits} bits (allowed {min}-{max})"))
    } else {
        Ok(())
    }
}

/// One instruction: an op and the values it defines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inst {
    pub results: Vec<Value>,
    pub op: Op,
}

/// A statement of a block's body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stmt {
    Inst(Inst),
    /// Runs `body` only if `cond` holds on the flags current at this point. `cond` is neither `Al` nor `Nv`.
    Guarded {
        cond: Cond,
        body: Vec<Inst>,
    },
}

/// How a block ends (arm32.md §4.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Terminator {
    /// A direct branch, or the fallthrough at the block-length limit.
    Jump(Key),
    /// A conditional direct branch.
    CondJump {
        cond: Cond,
        taken: Key,
        fallthrough: Key,
    },
    /// `BL`/`BLX` immediate.
    Call { target: Key, ret: Key },
    /// `BLX` register; `key` is the target with bit 0 selecting T32.
    CallIndirect { key: Value, ret: Key },
    /// `BX`, a load to the PC, an ALU write to the PC.
    IndirectJump { key: Value, kind: JumpKind },
    /// Stop and return to the runtime (arm32.md §2.2), resuming at `resume` with ITSTATE `resume_it`.
    Halt {
        reason: HaltReason,
        info: u32,
        resume: Key,
        resume_it: ItState,
    },
    /// `then` if `cond` holds, else `otherwise`. `then` is a `Call`, `CallIndirect`, `IndirectJump` or `Halt`;
    /// `otherwise` is a `Jump` or a `Halt Poll` (inside an IT block); `cond` is neither `Al` nor `Nv`.
    If {
        cond: Cond,
        then: Box<Terminator>,
        otherwise: Box<Terminator>,
    },
    /// To `taken` if the `i1` value is 1, else to `fallthrough`.
    TestJump {
        test: Value,
        taken: Key,
        fallthrough: Key,
    },
}

impl Terminator {
    /// The values the terminator reads.
    pub fn operands(&self) -> Vec<Value> {
        match self {
            Terminator::CallIndirect { key, .. } | Terminator::IndirectJump { key, .. } => {
                vec![*key]
            }
            Terminator::If {
                then, otherwise, ..
            } => {
                let mut v = then.operands();
                v.extend(otherwise.operands());
                v
            }
            Terminator::TestJump { test, .. } => vec![*test],
            _ => vec![],
        }
    }
}

/// One block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// The entry key.
    pub key: Key,
    /// ITSTATE at entry: 0 for a block translated code enters; nonzero only for the interpreter (arm32.md §4.3).
    pub entry_it: ItState,
    pub body: Vec<Stmt>,
    pub term: Terminator,
    /// The number of values the block defines (`%0` .. `%(values - 1)`).
    pub values: u32,
}

/// A verifier finding: which statement (or the terminator) and what is wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyError {
    /// The statement index, or `None` for the terminator.
    pub stmt: Option<usize>,
    pub message: String,
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.stmt {
            Some(i) => write!(f, "statement {i}: {}", self.message),
            None => write!(f, "terminator: {}", self.message),
        }
    }
}

impl std::error::Error for VerifyError {}

/// Checks a block against the rules of arm32.md §4.1 and every op's operand types.
pub fn verify(block: &Block) -> Result<(), VerifyError> {
    let n = block.values as usize;
    let mut types: Vec<Option<Type>> = vec![None; n];
    // the guarded statement a value was defined in, if any
    let mut owner: Vec<Option<usize>> = vec![None; n];
    let err = |stmt: Option<usize>, message: String| VerifyError { stmt, message };

    for (i, stmt) in block.body.iter().enumerate() {
        let (insts, guard): (&[Inst], Option<usize>) = match stmt {
            Stmt::Inst(inst) => (core::slice::from_ref(inst), None),
            Stmt::Guarded { cond, body } => {
                if matches!(cond, Cond::Al | Cond::Nv) {
                    return Err(err(Some(i), format!("guarded by {cond:?}")));
                }
                (body.as_slice(), Some(i))
            }
        };
        for inst in insts {
            let ty = |v: Value| {
                let k = v.0 as usize;
                match types.get(k).copied().flatten() {
                    Some(t) if owner[k].is_none() || owner[k] == guard => Some(t),
                    _ => None,
                }
            };
            let result_types = inst.op.signature(&ty).map_err(|m| err(Some(i), m))?;
            if result_types.len() != inst.results.len() {
                return Err(err(
                    Some(i),
                    format!(
                        "{:?} defines {} values, not {}",
                        inst.op,
                        result_types.len(),
                        inst.results.len()
                    ),
                ));
            }
            for (&v, t) in inst.results.iter().zip(result_types) {
                let k = v.0 as usize;
                if k >= n {
                    return Err(err(Some(i), format!("{v} is past the block's {n} values")));
                }
                if types[k].is_some() {
                    return Err(err(Some(i), format!("{v} is defined twice")));
                }
                types[k] = Some(t);
                owner[k] = guard;
            }
        }
    }

    let outer = |v: Value| -> Option<Type> {
        let k = v.0 as usize;
        types
            .get(k)
            .copied()
            .flatten()
            .filter(|_| owner[k].is_none())
    };
    // an If's `then` may also use the values of a guarded list just before it, under its condition, that leaves the
    // flags alone: they are defined whenever `then` runs
    let tail = match (&block.term, block.body.last()) {
        (Terminator::If { cond, .. }, Some(Stmt::Guarded { cond: g, body }))
            if g == cond && !body.iter().any(|i| matches!(i.op, Op::SetNzcv { .. })) =>
        {
            Some(block.body.len() - 1)
        }
        _ => None,
    };
    let inner = |v: Value| -> Option<Type> {
        let k = v.0 as usize;
        types
            .get(k)
            .copied()
            .flatten()
            .filter(|_| owner[k].is_none() || owner[k] == tail)
    };
    match &block.term {
        Terminator::If {
            cond,
            then,
            otherwise,
        } => {
            if matches!(cond, Cond::Al | Cond::Nv) {
                return Err(err(None, format!("If on {cond:?}")));
            }
            if !matches!(
                **then,
                Terminator::Call { .. }
                    | Terminator::CallIndirect { .. }
                    | Terminator::IndirectJump { .. }
                    | Terminator::Halt { .. }
            ) {
                return Err(err(None, "If around a direct jump: use CondJump".into()));
            }
            let poll = matches!(
                **otherwise,
                Terminator::Halt {
                    reason: HaltReason::Poll,
                    ..
                }
            );
            if !poll && !matches!(**otherwise, Terminator::Jump(_)) {
                return Err(err(
                    None,
                    "If's otherwise is not a Jump or Halt Poll".into(),
                ));
            }
            verify_term(then, &inner).map_err(|m| err(None, m))?;
            verify_term(otherwise, &outer).map_err(|m| err(None, m))
        }
        term => verify_term(term, &outer).map_err(|m| err(None, m)),
    }
}

fn verify_term(term: &Terminator, ty: &dyn Fn(Value) -> Option<Type>) -> Result<(), String> {
    match term {
        Terminator::Jump(_) | Terminator::Call { .. } => Ok(()),
        Terminator::CondJump { cond, .. } => {
            if matches!(cond, Cond::Al | Cond::Nv) {
                return Err(format!("CondJump on {cond:?}"));
            }
            Ok(())
        }
        Terminator::CallIndirect { key, .. } | Terminator::IndirectJump { key, .. } => {
            match ty(*key) {
                Some(Type::I32) => Ok(()),
                Some(t) => Err(format!("key {key} is {t:?}, expected I32")),
                None => Err(format!("key {key} is not defined outside a guarded list")),
            }
        }
        Terminator::Halt {
            reason, resume_it, ..
        } => match reason {
            HaltReason::None | HaltReason::IndirectMiss | HaltReason::Fault => {
                Err(format!("Halt {reason:?} is not one lowering emits"))
            }
            HaltReason::Poll if !resume_it.in_it() => {
                Err("Halt Poll outside an IT block: use Jump".into())
            }
            _ => Ok(()),
        },
        Terminator::TestJump { test, .. } => match ty(*test) {
            Some(Type::I1) => Ok(()),
            Some(t) => Err(format!("test {test} is {t:?}, expected I1")),
            None => Err(format!("test {test} is not defined outside a guarded list")),
        },
        Terminator::If { .. } => Err("If inside If".into()),
    }
}

/// A point in a [`Builder`] to roll back to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    body: usize,
    values: usize,
}

/// Builds one block, numbering values as it goes. Lowering uses it; its ops are checked by [`verify`] in
/// [`Builder::finish`].
pub struct Builder {
    key: Key,
    entry_it: ItState,
    body: Vec<Stmt>,
    guard: Option<(Cond, Vec<Inst>)>,
    types: Vec<Type>,
    error: Option<String>,
}

impl Builder {
    pub fn new(key: Key, entry_it: ItState) -> Builder {
        Builder {
            key,
            entry_it,
            body: Vec::new(),
            guard: None,
            types: Vec::new(),
            error: None,
        }
    }

    /// Adds an op and gives the values it defines. A type error is kept and reported by [`Builder::finish`].
    pub fn op(&mut self, op: Op) -> Vec<Value> {
        let types = &self.types;
        let result_types = match op.signature(&|v: Value| types.get(v.0 as usize).copied()) {
            Ok(t) => t,
            Err(m) => {
                self.error.get_or_insert(m);
                vec![]
            }
        };
        let results: Vec<Value> = result_types
            .into_iter()
            .map(|t| {
                self.types.push(t);
                Value(self.types.len() as u32 - 1)
            })
            .collect();
        let inst = Inst {
            results: results.clone(),
            op,
        };
        match &mut self.guard {
            Some((_, body)) => body.push(inst),
            None => self.body.push(Stmt::Inst(inst)),
        }
        results
    }

    /// Adds an op that defines one value.
    pub fn value(&mut self, op: Op) -> Value {
        match self.op(op)[..] {
            [v] => v,
            _ => {
                self.error
                    .get_or_insert(format!("{op:?} does not define exactly one value"));
                Value(u32::MAX)
            }
        }
    }

    /// Adds an op that defines two values.
    pub fn pair(&mut self, op: Op) -> (Value, Value) {
        match self.op(op)[..] {
            [a, b] => (a, b),
            _ => {
                self.error
                    .get_or_insert(format!("{op:?} does not define exactly two values"));
                (Value(u32::MAX), Value(u32::MAX))
            }
        }
    }

    /// Adds an op that defines no value.
    pub fn effect(&mut self, op: Op) {
        if !self.op(op).is_empty() {
            self.error.get_or_insert(format!("{op:?} defines a value"));
        }
    }

    /// Starts a guarded list: the ops added until [`Builder::end_guard`] run only if `cond` holds. `Al` adds them
    /// unguarded.
    pub fn begin_guard(&mut self, cond: Cond) {
        if self.guard.is_some() {
            self.error.get_or_insert("guarded lists do not nest".into());
            return;
        }
        if cond != Cond::Al {
            self.guard = Some((cond, Vec::new()));
        }
    }

    pub fn end_guard(&mut self) {
        match self.guard.take() {
            Some((cond, body)) if !body.is_empty() => {
                self.body.push(Stmt::Guarded { cond, body });
            }
            _ => {}
        }
    }

    /// The point to return to with [`Builder::rollback`]. Taken outside a guarded list.
    pub fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            body: self.body.len(),
            values: self.types.len(),
        }
    }

    /// Drops every statement and value added since `cp`, as when an instruction turns out to halt before it runs.
    /// Called outside a guarded list.
    pub fn rollback(&mut self, cp: Checkpoint) {
        if self.guard.is_some() {
            self.error
                .get_or_insert("rollback inside a guarded list".into());
            return;
        }
        self.body.truncate(cp.body);
        self.types.truncate(cp.values);
    }

    /// The number of top-level statements so far: where the next instruction's ops begin.
    pub fn body_len(&self) -> usize {
        self.body.len()
    }

    /// The type of a value defined so far.
    pub fn type_of(&self, v: Value) -> Option<Type> {
        self.types.get(v.0 as usize).copied()
    }

    /// Ends the block with `term` and verifies it.
    pub fn finish(mut self, term: Terminator) -> Result<Block, VerifyError> {
        if self.guard.is_some() {
            self.error
                .get_or_insert("a guarded list is still open".into());
            self.end_guard();
        }
        if let Some(message) = self.error {
            return Err(VerifyError {
                stmt: Some(self.body.len()),
                message,
            });
        }
        let block = Block {
            key: self.key,
            entry_it: self.entry_it,
            body: self.body,
            term,
            values: self.types.len() as u32,
        };
        verify(&block)?;
        Ok(block)
    }
}

impl fmt::Display for Inst {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.results.is_empty() {
            let names: Vec<String> = self.results.iter().map(Value::to_string).collect();
            write!(f, "{} = ", names.join(", "))?;
        }
        write!(f, "{:?}", self.op)
    }
}

impl fmt::Display for Block {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "block {:#010x} it={:#04x}:", self.key, self.entry_it.0)?;
        for stmt in &self.body {
            match stmt {
                Stmt::Inst(inst) => writeln!(f, "  {inst}")?,
                Stmt::Guarded { cond, body } => {
                    writeln!(f, "  if {cond:?} {{")?;
                    for inst in body {
                        writeln!(f, "    {inst}")?;
                    }
                    writeln!(f, "  }}")?;
                }
            }
        }
        writeln!(f, "  {:?}", self.term)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inst(results: &[u32], op: Op) -> Inst {
        Inst {
            results: results.iter().map(|&v| Value(v)).collect(),
            op,
        }
    }

    fn block(body: Vec<Stmt>, term: Terminator, values: u32) -> Block {
        Block {
            key: 0x1000,
            entry_it: ItState::NONE,
            body,
            term,
            values,
        }
    }

    /// `adds r0, r0, r1` then `bx lr`, through the builder.
    #[test]
    fn builder_makes_a_verified_block() {
        let mut b = Builder::new(0x1000, ItState::NONE);
        let x = b.value(Op::GetReg(Reg::from_bits(0)));
        let y = b.value(Op::GetReg(Reg::from_bits(1)));
        let c = b.value(Op::ConstBit(false));
        let (sum, flags) = b.pair(Op::AddWithCarry(x, y, c));
        b.effect(Op::SetReg(Reg::from_bits(0), sum));
        b.effect(Op::SetNzcv {
            mask: FlagMask::ALL,
            value: flags,
        });
        let lr = b.value(Op::GetReg(Reg::LR));
        let block = b
            .finish(Terminator::IndirectJump {
                key: lr,
                kind: JumpKind::Return,
            })
            .unwrap();
        assert_eq!(block.values, 6);
        assert_eq!(block.body.len(), 7);
        assert!(block.to_string().contains("AddWithCarry"));
    }

    #[test]
    fn builder_guards_and_skips_al() {
        let mut b = Builder::new(0x1001, ItState(0x08));
        b.begin_guard(Cond::Eq);
        let v = b.value(Op::Const32(1));
        b.effect(Op::SetReg(Reg::from_bits(2), v));
        b.end_guard();
        b.begin_guard(Cond::Al);
        let w = b.value(Op::Const32(2));
        b.effect(Op::SetReg(Reg::from_bits(3), w));
        b.end_guard();
        let block = b.finish(Terminator::Jump(0x1005)).unwrap();
        assert!(
            matches!(&block.body[0], Stmt::Guarded { cond: Cond::Eq, body } if body.len() == 2)
        );
        assert!(matches!(block.body[1], Stmt::Inst(_)));
    }

    #[test]
    fn builder_reports_type_errors() {
        let mut b = Builder::new(0, ItState::NONE);
        let bit = b.value(Op::ConstBit(true));
        b.effect(Op::SetReg(Reg::from_bits(0), bit));
        assert!(
            b.finish(Terminator::Jump(4))
                .unwrap_err()
                .message
                .contains("expected I32")
        );

        let mut b = Builder::new(0, ItState::NONE);
        b.begin_guard(Cond::Ne);
        assert!(
            b.finish(Terminator::Jump(4))
                .unwrap_err()
                .message
                .contains("still open")
        );
    }

    #[test]
    fn verify_rejects_pc_operands() {
        let get = block(
            vec![Stmt::Inst(inst(&[0], Op::GetReg(Reg::PC)))],
            Terminator::Jump(4),
            1,
        );
        assert!(verify(&get).is_err());
        let set = block(
            vec![
                Stmt::Inst(inst(&[0], Op::Const32(0))),
                Stmt::Inst(inst(&[], Op::SetReg(Reg::PC, Value(0)))),
            ],
            Terminator::Jump(4),
            1,
        );
        assert!(verify(&set).unwrap_err().message.contains("terminators"));
    }

    #[test]
    fn verify_rejects_use_before_def_and_double_def() {
        let early = block(
            vec![
                Stmt::Inst(inst(&[], Op::SetReg(Reg::from_bits(0), Value(0)))),
                Stmt::Inst(inst(&[0], Op::Const32(0))),
            ],
            Terminator::Jump(4),
            1,
        );
        assert!(verify(&early).unwrap_err().message.contains("not defined"));
        let twice = block(
            vec![
                Stmt::Inst(inst(&[0], Op::Const32(0))),
                Stmt::Inst(inst(&[0], Op::Const32(1))),
            ],
            Terminator::Jump(4),
            1,
        );
        assert!(verify(&twice).unwrap_err().message.contains("twice"));
        let past = block(
            vec![Stmt::Inst(inst(&[3], Op::Const32(0)))],
            Terminator::Jump(4),
            1,
        );
        assert!(verify(&past).unwrap_err().message.contains("past"));
        let count = block(
            vec![Stmt::Inst(inst(
                &[0],
                Op::AddWithCarry(Value(0), Value(0), Value(0)),
            ))],
            Terminator::Jump(4),
            2,
        );
        assert!(verify(&count).is_err());
    }

    /// A value defined inside a guarded list is not visible after it, nor in another guarded list (arm32.md §4.1).
    #[test]
    fn verify_scopes_guarded_values() {
        let guarded = Stmt::Guarded {
            cond: Cond::Eq,
            body: vec![inst(&[0], Op::Const32(7))],
        };
        let after = block(
            vec![
                guarded.clone(),
                Stmt::Inst(inst(&[], Op::SetReg(Reg::from_bits(0), Value(0)))),
            ],
            Terminator::Jump(4),
            1,
        );
        assert_eq!(verify(&after).unwrap_err().stmt, Some(1));
        let other = block(
            vec![
                guarded.clone(),
                Stmt::Guarded {
                    cond: Cond::Ne,
                    body: vec![inst(&[], Op::SetReg(Reg::from_bits(0), Value(0)))],
                },
            ],
            Terminator::Jump(4),
            1,
        );
        assert!(verify(&other).is_err());
        let key = block(
            vec![guarded],
            Terminator::IndirectJump {
                key: Value(0),
                kind: JumpKind::Other,
            },
            1,
        );
        assert_eq!(verify(&key).unwrap_err().stmt, None);
        // an outer value is visible inside
        let inside = block(
            vec![
                Stmt::Inst(inst(&[0], Op::Const32(7))),
                Stmt::Guarded {
                    cond: Cond::Eq,
                    body: vec![inst(&[], Op::SetReg(Reg::from_bits(0), Value(0)))],
                },
            ],
            Terminator::Jump(4),
            1,
        );
        verify(&inside).unwrap();
    }

    #[test]
    fn verify_limits_fixed_point_rounding() {
        // A 16-bit or scaled FToFixed rounds toward zero (VCVT to fixed point); only
        // the 32-bit integer form (frac 0) takes another mode. `FPToFixed` with any other mode has no guest
        // instruction, and the code generator does not implement one.
        let to_fixed = |bits: u8, frac: u8, rounding: FpRounding| {
            let x = inst(&[0], Op::Const32(0x3FE0_0000));
            let f = inst(&[1], Op::Bitcast(Value(0)));
            let r = inst(
                &[2],
                Op::FToFixed {
                    from: FpSize::F32,
                    signed: true,
                    bits,
                    frac,
                    rounding,
                    value: Value(1),
                },
            );
            let b = block(
                vec![Stmt::Inst(x), Stmt::Inst(f), Stmt::Inst(r)],
                Terminator::Jump(4),
                3,
            );
            verify(&b).is_ok()
        };
        assert!(to_fixed(32, 0, FpRounding::TiesEven));
        assert!(to_fixed(32, 0, FpRounding::Fpscr));
        assert!(to_fixed(16, 0, FpRounding::Zero));
        assert!(to_fixed(32, 4, FpRounding::Zero));
        assert!(!to_fixed(16, 0, FpRounding::TiesEven));
        assert!(!to_fixed(32, 4, FpRounding::Fpscr));
        assert!(!to_fixed(16, 8, FpRounding::MinusInf));
    }

    #[test]
    fn verify_limits_rounding_from_fixed_point() {
        // Found by the differential fuzzer: VCVT from fixed point rounds to nearest, VCVT from an integer by the
        // FPSCR. No guest instruction takes any other mode.
        let from_fixed = |bits: u8, frac: u8, rounding: FpRounding| {
            let x = inst(&[0], Op::Const32(0x7F7F_FFFF));
            let r = inst(
                &[1],
                Op::FixedToF {
                    to: FpSize::F32,
                    signed: false,
                    bits,
                    frac,
                    rounding,
                    value: Value(0),
                },
            );
            let b = block(vec![Stmt::Inst(x), Stmt::Inst(r)], Terminator::Jump(4), 2);
            verify(&b).is_ok()
        };
        assert!(from_fixed(32, 0, FpRounding::Fpscr));
        assert!(from_fixed(32, 20, FpRounding::TiesEven));
        assert!(from_fixed(16, 0, FpRounding::TiesEven));
        assert!(!from_fixed(32, 0, FpRounding::TiesEven));
        assert!(!from_fixed(32, 20, FpRounding::Fpscr));
        assert!(!from_fixed(16, 8, FpRounding::Zero));
    }

    #[test]
    fn verify_checks_conditions_and_terminators() {
        let al = block(
            vec![Stmt::Guarded {
                cond: Cond::Al,
                body: vec![],
            }],
            Terminator::Jump(4),
            0,
        );
        assert!(verify(&al).is_err());
        let cj = block(
            vec![],
            Terminator::CondJump {
                cond: Cond::Al,
                taken: 8,
                fallthrough: 4,
            },
            0,
        );
        assert!(verify(&cj).is_err());
        let if_jump = block(
            vec![],
            Terminator::If {
                cond: Cond::Eq,
                then: Box::new(Terminator::Jump(8)),
                otherwise: Box::new(Terminator::Jump(4)),
            },
            0,
        );
        assert!(verify(&if_jump).is_err());
        let svc = Terminator::Halt {
            reason: HaltReason::Svc,
            info: 0x27,
            resume: 4,
            resume_it: ItState::NONE,
        };
        let if_svc = block(
            vec![],
            Terminator::If {
                cond: Cond::Ne,
                then: Box::new(svc),
                otherwise: Box::new(Terminator::Jump(4)),
            },
            0,
        );
        verify(&if_svc).unwrap();
        let poll = Terminator::Halt {
            reason: HaltReason::Poll,
            info: 0,
            resume: 4,
            resume_it: ItState::NONE,
        };
        assert!(verify(&block(vec![], poll, 0)).is_err());
        let poll_it = Terminator::Halt {
            reason: HaltReason::Poll,
            info: 0,
            resume: 4,
            resume_it: ItState(0x0C),
        };
        verify(&block(vec![], poll_it, 0)).unwrap();
    }

    /// `ldrne pc, [r0]`: the key is defined in the guarded list before the `If`, under the same condition.
    #[test]
    fn if_sees_its_guarded_list() {
        let body = |cond, extra: Option<Inst>| {
            let mut insts = vec![
                inst(&[0], Op::GetReg(Reg::from_bits(0))),
                inst(
                    &[1],
                    Op::Load {
                        size: MemSize::B32,
                        signed: false,
                        addr: Value(0),
                    },
                ),
            ];
            insts.extend(extra);
            vec![Stmt::Guarded { cond, body: insts }]
        };
        let term = |cond| Terminator::If {
            cond,
            then: Box::new(Terminator::IndirectJump {
                key: Value(1),
                kind: JumpKind::Other,
            }),
            otherwise: Box::new(Terminator::Jump(4)),
        };
        verify(&block(body(Cond::Ne, None), term(Cond::Ne), 2)).unwrap();
        assert!(verify(&block(body(Cond::Eq, None), term(Cond::Ne), 2)).is_err());
        let flags = inst(
            &[],
            Op::SetNzcv {
                mask: FlagMask::ALL,
                value: Value(2),
            },
        );
        let mut with_flags = body(Cond::Ne, None);
        if let Stmt::Guarded { body, .. } = &mut with_flags[0] {
            body.insert(2, inst(&[2], Op::GetNzcv));
            body.push(flags);
        }
        assert!(verify(&block(with_flags, term(Cond::Ne), 3)).is_err());
    }

    #[test]
    fn test_jump_takes_a_bit() {
        let body = vec![
            Stmt::Inst(inst(&[0], Op::GetReg(Reg::from_bits(1)))),
            Stmt::Inst(inst(&[1], Op::IsZero(Value(0)))),
        ];
        let jump = |test| Terminator::TestJump {
            test,
            taken: 0x40,
            fallthrough: 4,
        };
        verify(&block(body.clone(), jump(Value(1)), 2)).unwrap();
        assert!(verify(&block(body, jump(Value(0)), 2)).is_err());
    }

    #[test]
    fn signatures_check_immediates() {
        let ty = |_: Value| Some(Type::I32);
        let bit = |_: Value| Some(Type::I1);
        assert!(
            Op::Bfx {
                lsb: 31,
                width: 2,
                signed: false,
                value: Value(0)
            }
            .signature(&ty)
            .is_err()
        );
        assert!(
            Op::Bfx {
                lsb: 31,
                width: 1,
                signed: false,
                value: Value(0)
            }
            .signature(&ty)
            .is_ok()
        );
        assert!(
            Op::SSat {
                bits: 0,
                value: Value(0)
            }
            .signature(&ty)
            .is_err()
        );
        assert!(
            Op::USat {
                bits: 0,
                value: Value(0)
            }
            .signature(&ty)
            .is_ok()
        );
        assert!(
            Op::Load {
                size: MemSize::B64,
                signed: false,
                addr: Value(0)
            }
            .signature(&ty)
            .is_err()
        );
        assert!(
            Op::ExpandImmA32 {
                imm12: 0x1000,
                carry: Value(0)
            }
            .signature(&bit)
            .is_err()
        );
        assert!(Op::CondHolds(Cond::Nv).signature(&ty).is_err());
        assert_eq!(
            Op::LoadExcl {
                size: MemSize::B64,
                acquire: false,
                addr: Value(0)
            }
            .signature(&ty)
            .unwrap(),
            vec![Type::I64]
        );
    }

    #[test]
    fn flag_masks() {
        assert_eq!(FlagMask::ALL.nzcv_bits(), 0xF000_0000);
        assert_eq!(FlagMask::NZC.nzcv_bits(), 0xE000_0000);
        assert!(FlagMask::NZ.has(Flag::Z) && !FlagMask::NZ.has(Flag::C));
        assert_eq!(Flag::C.bit(), 29);
    }

    #[test]
    fn neon_ir_rejects_invalid_size_and_missing_operands() {
        use crate::decode::{VElem, VKind, VOp};
        let ty = |_: Value| Some(Type::V64);
        // size=0 must fail verification (would otherwise divide by zero in neon::eval)
        assert!(
            Op::Neon {
                op: VOp::Add,
                elem: VElem {
                    kind: VKind::Int,
                    size: 0,
                },
                form: VForm::Same { q: false },
                a: Value(0),
                b: Some(Value(0)),
                acc: None,
            }
            .signature(&ty)
            .is_err()
        );
        // Binary op missing `b` must fail verification
        assert!(
            Op::Neon {
                op: VOp::Add,
                elem: VElem {
                    kind: VKind::Int,
                    size: 8,
                },
                form: VForm::Same { q: false },
                a: Value(0),
                b: None,
                acc: None,
            }
            .signature(&ty)
            .is_err()
        );
        // Unary op with unexpected `b` must also fail verification
        assert!(
            Op::Neon {
                op: VOp::Abs,
                elem: VElem {
                    kind: VKind::Float,
                    size: 32,
                },
                form: VForm::Same { q: false },
                a: Value(0),
                b: Some(Value(0)),
                acc: None,
            }
            .signature(&ty)
            .is_err()
        );
        // Accumulating op missing `acc` must fail verification
        assert!(
            Op::Neon {
                op: VOp::Mla,
                elem: VElem {
                    kind: VKind::Int,
                    size: 32,
                },
                form: VForm::Same { q: false },
                a: Value(0),
                b: Some(Value(0)),
                acc: None,
            }
            .signature(&ty)
            .is_err()
        );
    }

    #[test]
    fn neon_ir_checks_shift_and_diff_forms() {
        use crate::decode::{VElem, VKind, VOp};
        let v64 = |_: Value| Some(Type::V64);
        let mixed = |v: Value| match v.0 {
            0 => Some(Type::V64),
            1 => Some(Type::V128),
            _ => None,
        };

        // ImmNarrow: V128 -> V64, amount in 1..=(size/2)
        let shrn = |amount: u8, a: Value| Op::Neon {
            op: VOp::Shrn,
            elem: VElem {
                kind: VKind::Int,
                size: 16,
            },
            form: VForm::ImmNarrow { amount },
            a,
            b: None,
            acc: None,
        };
        assert_eq!(
            shrn(4, Value(1)).signature(&mixed).unwrap(),
            vec![Type::V64]
        );
        assert!(shrn(4, Value(0)).signature(&mixed).is_err());
        assert!(shrn(0, Value(1)).signature(&mixed).is_err());
        assert!(shrn(9, Value(1)).signature(&mixed).is_err());

        // ImmLong: V64 -> V128, Shll uses 1..size for Signed/Unsigned and size for Int; Movl uses 0
        let shll = |kind: VKind, amount: u8, a: Value| Op::Neon {
            op: VOp::Shll,
            elem: VElem { kind, size: 8 },
            form: VForm::ImmLong { amount },
            a,
            b: None,
            acc: None,
        };
        assert_eq!(
            shll(VKind::Signed, 7, Value(0)).signature(&mixed).unwrap(),
            vec![Type::V128]
        );
        assert_eq!(
            shll(VKind::Int, 8, Value(0)).signature(&mixed).unwrap(),
            vec![Type::V128]
        );
        assert!(shll(VKind::Signed, 0, Value(0)).signature(&mixed).is_err());
        assert!(shll(VKind::Signed, 7, Value(1)).signature(&mixed).is_err());
        let movl = |amount: u8| Op::Neon {
            op: VOp::Movl,
            elem: VElem {
                kind: VKind::Unsigned,
                size: 16,
            },
            form: VForm::ImmLong { amount },
            a: Value(0),
            b: None,
            acc: None,
        };
        assert_eq!(movl(0).signature(&mixed).unwrap(), vec![Type::V128]);
        assert!(movl(1).signature(&mixed).is_err());

        // Accumulating Imm shifts require acc
        for op in [VOp::Sra, VOp::Rsra, VOp::Sri, VOp::Sli] {
            let kind = if matches!(op, VOp::Sri | VOp::Sli) {
                VKind::Int
            } else {
                VKind::Signed
            };
            let imm = |acc| Op::Neon {
                op,
                elem: VElem { kind, size: 16 },
                form: VForm::Imm {
                    q: false,
                    amount: 3,
                },
                a: Value(0),
                b: None,
                acc,
            };
            assert!(imm(None).signature(&v64).is_err(), "{op:?} needs acc");
            assert_eq!(
                imm(Some(Value(0))).signature(&v64).unwrap(),
                vec![Type::V64]
            );
        }

        // Accumulating Diff ops require acc (V128 for Long)
        for op in [VOp::Abal, VOp::Mlal, VOp::Mlsl, VOp::Qdmlal, VOp::Qdmlsl] {
            let diff = |acc| Op::Neon {
                op,
                elem: VElem {
                    kind: VKind::Signed,
                    size: 16,
                },
                form: VForm::Diff(VDiff::Long),
                a: Value(0),
                b: Some(Value(0)),
                acc,
            };
            assert!(diff(None).signature(&mixed).is_err(), "{op:?} needs acc");
            assert!(
                diff(Some(Value(0))).signature(&mixed).is_err(),
                "{op:?} acc must be V128"
            );
            assert_eq!(
                diff(Some(Value(1))).signature(&mixed).unwrap(),
                vec![Type::V128]
            );
        }

        // VMULL.P64 remains unsupported (falls back to CRYPTO_CRC, the crypto reason)
        assert!(
            Op::Neon {
                op: VOp::Mull,
                elem: VElem {
                    kind: VKind::Poly,
                    size: 64,
                },
                form: VForm::Diff(VDiff::Long),
                a: Value(0),
                b: Some(Value(0)),
                acc: None,
            }
            .signature(&mixed)
            .is_err()
        );
    }

    #[test]
    fn neon_ir_checks_misc_and_f16_forms() {
        use crate::decode::{VElem, VKind, VOp};
        let mixed = |v: Value| match v.0 {
            0 => Some(Type::V64),
            1 => Some(Type::V128),
            _ => None,
        };

        // VForm::Narrow: V128 -> V64, no b or acc
        for (op, elem) in [
            (
                VOp::Movn,
                VElem {
                    kind: VKind::Int,
                    size: 16,
                },
            ),
            (
                VOp::Qmovn,
                VElem {
                    kind: VKind::Signed,
                    size: 32,
                },
            ),
            (
                VOp::Qmovun,
                VElem {
                    kind: VKind::Signed,
                    size: 64,
                },
            ),
            (
                VOp::F32ToF16,
                VElem {
                    kind: VKind::Float,
                    size: 16,
                },
            ),
        ] {
            let narrow = |a, b| Op::Neon {
                op,
                elem,
                form: VForm::Narrow,
                a,
                b,
                acc: None,
            };
            assert_eq!(
                narrow(Value(1), None).signature(&mixed).unwrap(),
                vec![Type::V64]
            );
            assert!(narrow(Value(0), None).signature(&mixed).is_err());
            assert!(narrow(Value(1), Some(Value(0))).signature(&mixed).is_err());
        }

        // VForm::Long: V64 -> V128
        let f16_to_f32 = |a| Op::Neon {
            op: VOp::F16ToF32,
            elem: VElem {
                kind: VKind::Float,
                size: 16,
            },
            form: VForm::Long,
            a,
            b: None,
            acc: None,
        };
        assert_eq!(
            f16_to_f32(Value(0)).signature(&mixed).unwrap(),
            vec![Type::V128]
        );
        assert!(f16_to_f32(Value(1)).signature(&mixed).is_err());

        // VForm::Pair: requires b, rejects acc, rejects D-form Uzp/Zip on 32-bit lanes
        for op in [VOp::Trn, VOp::Uzp, VOp::Zip] {
            let pair = |q, size, b, acc| Op::Neon {
                op,
                elem: VElem {
                    kind: VKind::Int,
                    size,
                },
                form: VForm::Pair { q, high: false },
                a: if q { Value(1) } else { Value(0) },
                b,
                acc,
            };
            assert_eq!(
                pair(true, 32, Some(Value(1)), None)
                    .signature(&mixed)
                    .unwrap(),
                vec![Type::V128]
            );
            assert!(pair(true, 32, None, None).signature(&mixed).is_err());
            assert!(
                pair(true, 32, Some(Value(1)), Some(Value(1)))
                    .signature(&mixed)
                    .is_err()
            );
            if matches!(op, VOp::Uzp | VOp::Zip) {
                assert!(
                    pair(false, 32, Some(Value(0)), None)
                        .signature(&mixed)
                        .is_err()
                );
            } else {
                assert_eq!(
                    pair(false, 32, Some(Value(0)), None)
                        .signature(&mixed)
                        .unwrap(),
                    vec![Type::V64]
                );
            }
        }

        // Padal requires b=None and acc=Some(...)
        let padal = |b, acc| Op::Neon {
            op: VOp::Padal,
            elem: VElem {
                kind: VKind::Signed,
                size: 16,
            },
            form: VForm::Same { q: false },
            a: Value(0),
            b,
            acc,
        };
        assert_eq!(
            padal(None, Some(Value(0))).signature(&mixed).unwrap(),
            vec![Type::V64]
        );
        assert!(padal(None, None).signature(&mixed).is_err());
        assert!(
            padal(Some(Value(0)), Some(Value(0)))
                .signature(&mixed)
                .is_err()
        );
    }
}
