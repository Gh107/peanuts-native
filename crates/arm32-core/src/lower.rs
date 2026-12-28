// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! `DecodedInsn` → IR (spec §4). One instruction at a time into a [`Builder`]; block building (`block.rs`) calls
//! [`lower_insn`] until it returns [`Step::End`].
//!
//! - **Conditions.** A conditional instruction's work goes into one guarded list. If it ends the block, the
//!   terminator is a `CondJump` (direct branch) or an `If` whose other arm continues at the next instruction.
//! - **PC reads** become constants (spec §4.3): address + 8 in A32, + 4 in T32, and `Align(PC, 4)` for the T32 literal
//!   forms and `ADR` (the rule `decode::t32` documents).
//! - **PC writes** end the block: interworking for loads, `BX` and A32 ALU writes; T32 ALU writes stay in T32.
//! - **Faults** (spec §3.6): a single access comes before any register write, and a multiple load writes its registers
//!   and then its base after every access.
//! - **Always halts**, whatever the condition: UNDEFINED, UNPREDICTABLE, `UDF`, `BKPT`.
//!
//! This stage lowers the integer instructions, the exclusives and barriers, CP15 and the counter. VFP, Advanced SIMD,
//! CRC32 and crypto end the block with `Halt Fallback` (spec §6.5 reasons 1 and 3) until their lowering lands.

use crate::decode::{
    Addressing, BlockMode, DecodedInsn, DpOp, MemOffset, MemSize, MsrSrc, Op as D, Operand2,
    ParKind, VOp, a32::arm_expand_imm, t32::thumb_expand_imm,
};
use crate::ir::{BinOp, Builder, Flag, FlagMask, JumpKind, Key, Op, Terminator, UnOp, Value};
use crate::isa::{Cond, ExecState, ItState, Reg, ShiftKind};
use crate::state::HaltReason;

/// `halt_info` of a `Halt Fallback` (spec §6.5).
pub mod fallback {
    /// An instruction with no lowering.
    pub const NO_LOWERING: u32 = 1;
    /// An UNPREDICTABLE encoding.
    pub const UNPREDICTABLE: u32 = 2;
    /// A crypto or CRC32 instruction, not lowered in v1.
    pub const CRYPTO_CRC: u32 = 3;
}

/// The `CNTFRQ` value (spec §4.7).
pub const CNTFRQ: u32 = 19_200_000;

/// What [`lower_insn`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// The instruction is lowered; the block continues with the next one.
    Next,
    /// The instruction ends the block with this terminator.
    End(Terminator),
}

/// The entry key of an instruction at `addr` in `state` (spec §5.1).
pub const fn key(addr: u32, state: ExecState) -> Key {
    match state {
        ExecState::A32 => addr,
        ExecState::T32 => addr | 1,
    }
}

/// Lowers `insn`, whose ITSTATE is `it` (0 outside an IT block and in A32), into `b`.
pub fn lower_insn(b: &mut Builder, insn: &DecodedInsn, it: ItState) -> Step {
    let mut l = Lower {
        b,
        insn,
        it,
        carry: None,
    };
    l.run()
}

struct Lower<'a> {
    b: &'a mut Builder,
    insn: &'a DecodedInsn,
    it: ItState,
    /// The current C flag, read once per instruction.
    carry: Option<Value>,
}

/// What the work of an instruction leaves to do.
enum End {
    None,
    /// A terminator, conditional on the instruction's condition.
    Term(Terminator),
    /// A halt whatever the condition; the ops the instruction added are dropped.
    Halt(HaltReason, u32),
}

impl Lower<'_> {
    fn run(&mut self) -> Step {
        let insn = self.insn;
        let cond = insn.cond;
        // UNDEFINED and friends halt before anything, whatever the condition
        if let Some((reason, info)) = self.unconditional_halt() {
            return Step::End(self.halt_here(reason, info));
        }
        // a branch inside an IT block but not in its last slot is UNPREDICTABLE (spec §4.3)
        if self.it.in_it() && !self.it.is_last() && writes_pc(&insn.op) {
            return Step::End(self.halt_here(HaltReason::Undefined, insn.raw));
        }
        let guarded = cond != Cond::Al;
        let cp = self.b.checkpoint();
        if guarded {
            self.b.begin_guard(cond);
        }
        let end = self.body();
        if guarded {
            self.b.end_guard();
        }
        match end {
            End::None => Step::Next,
            End::Halt(reason, info) => {
                // nothing of the instruction runs
                self.b.rollback(cp);
                Step::End(self.halt_here(reason, info))
            }
            End::Term(term) if !guarded => Step::End(term),
            End::Term(Terminator::Jump(taken)) => Step::End(Terminator::CondJump {
                cond,
                taken,
                fallthrough: self.next_key(),
            }),
            End::Term(term) => Step::End(Terminator::If {
                cond,
                then: Box::new(term),
                otherwise: Box::new(self.continue_next()),
            }),
        }
    }

    fn unconditional_halt(&self) -> Option<(HaltReason, u32)> {
        let raw = self.insn.raw;
        Some(match self.insn.op {
            D::Undefined | D::Unpredictable | D::Udf { .. } => (HaltReason::Undefined, raw),
            D::Bkpt { imm } => (HaltReason::Breakpoint, u32::from(imm)),
            _ => return None,
        })
    }

    // ---- keys and halts ----

    fn this_key(&self) -> Key {
        key(self.insn.addr, self.insn.state)
    }

    fn next_key(&self) -> Key {
        key(self.insn.next_addr(), self.insn.state)
    }

    fn next_it(&self) -> ItState {
        self.it.advance()
    }

    /// A halt at this instruction: nothing of it has run.
    fn halt_here(&self, reason: HaltReason, info: u32) -> Terminator {
        Terminator::Halt {
            reason,
            info,
            resume: self.this_key(),
            resume_it: self.it,
        }
    }

    /// Going on to the next instruction from the end of the block.
    fn continue_next(&self) -> Terminator {
        let it = self.next_it();
        if it.in_it() {
            Terminator::Halt {
                reason: HaltReason::Poll,
                info: 0,
                resume: self.next_key(),
                resume_it: it,
            }
        } else {
            Terminator::Jump(self.next_key())
        }
    }

    // ---- values ----

    fn c32(&mut self, v: u32) -> Value {
        self.b.value(Op::Const32(v))
    }

    fn bit(&mut self, v: bool) -> Value {
        self.b.value(Op::ConstBit(v))
    }

    /// A register read; the PC reads as a constant (spec §4.3).
    fn reg(&mut self, r: Reg) -> Value {
        if r.is_pc() {
            let pc = self.insn.pc_read();
            self.c32(pc)
        } else {
            self.b.value(Op::GetReg(r))
        }
    }

    /// The base of a literal form: `Align(PC, 4)` for the PC, which equals the A32 PC read.
    fn base(&mut self, r: Reg) -> Value {
        if r.is_pc() {
            let pc = self.insn.literal_base();
            self.c32(pc)
        } else {
            self.b.value(Op::GetReg(r))
        }
    }

    fn set(&mut self, r: Reg, v: Value) {
        self.b.effect(Op::SetReg(r, v));
    }

    fn bin(&mut self, op: BinOp, a: Value, b: Value) -> Value {
        self.b.value(Op::Binary(op, a, b))
    }

    fn and_c(&mut self, a: Value, mask: u32) -> Value {
        let m = self.c32(mask);
        self.bin(BinOp::And, a, m)
    }

    fn not(&mut self, a: Value) -> Value {
        self.b.value(Op::Unary(UnOp::Not, a))
    }

    fn carry_in(&mut self) -> Value {
        if let Some(c) = self.carry {
            return c;
        }
        let nzcv = self.b.value(Op::GetNzcv);
        let c = self.b.value(Op::FlagOf(Flag::C, nzcv));
        self.carry = Some(c);
        c
    }

    /// `DecodeImmShift` then `Shift` without the carry: `LSR #0` and `ASR #0` mean 32. Not for `RRX`.
    fn shift_const(&mut self, kind: ShiftKind, imm5: u8, v: Value) -> Value {
        match (kind, imm5) {
            (ShiftKind::Lsl, 0) | (ShiftKind::Ror, 0) => v,
            (ShiftKind::Lsr, 0) => self.c32(0),
            (ShiftKind::Asr, 0) => self.b.value(Op::ShiftConst {
                kind: ShiftKind::Asr,
                amount: 31,
                value: v,
            }),
            (kind, amount) => self.b.value(Op::ShiftConst {
                kind,
                amount,
                value: v,
            }),
        }
    }

    /// The second operand and its shifter carry-out; `None` means C is unchanged. The carry is computed only when
    /// `want_carry`, except that `RRX` always reads C.
    fn operand2(&mut self, op2: Operand2, want_carry: bool) -> (Value, Option<Value>) {
        match op2 {
            Operand2::ImmA32 { imm12 } => {
                let v = arm_expand_imm(u32::from(imm12));
                let c = (imm12 >> 8 != 0).then_some(v >> 31 != 0);
                (self.c32(v), c.map(|c| self.bit(c)))
            }
            Operand2::ImmT32 { imm12 } => {
                let v = thumb_expand_imm(u32::from(imm12));
                let c = (imm12 >> 10 != 0).then_some(v >> 31 != 0);
                (self.c32(v), c.map(|c| self.bit(c)))
            }
            Operand2::Imm(v) => (self.c32(v), None),
            Operand2::ShiftImm { rm, kind, imm5 } => {
                let x = self.reg(rm);
                let rrx = kind == ShiftKind::Ror && imm5 == 0;
                if kind == ShiftKind::Lsl && imm5 == 0 {
                    (x, None)
                } else if want_carry || rrx {
                    let carry = self.carry_in();
                    let (v, c) = self.b.pair(Op::ShiftImm {
                        kind,
                        imm5,
                        value: x,
                        carry,
                    });
                    (v, Some(c))
                } else {
                    (self.shift_const(kind, imm5, x), None)
                }
            }
            Operand2::ShiftReg { rm, kind, rs } => {
                let x = self.reg(rm);
                let amount = self.reg(rs);
                let carry = self.carry_in();
                let (v, c) = self.b.pair(Op::ShiftReg {
                    kind,
                    value: x,
                    amount,
                    carry,
                });
                (v, Some(c))
            }
        }
    }

    // ---- flags ----

    /// N and Z from a 32- or 64-bit result, with C from `carry` (or unchanged); V unchanged.
    fn set_nz(&mut self, res: Value, carry: Option<Value>, wide: bool) {
        let n = self.b.value(Op::TestBit(if wide { 63 } else { 31 }, res));
        let z = self.b.value(Op::IsZero(res));
        let zero = self.bit(false);
        let (c, mask) = match carry {
            Some(c) => (c, FlagMask::NZC),
            None => (zero, FlagMask::NZ),
        };
        let flags = self.b.value(Op::MakeNzcv(n, z, c, zero));
        self.b.effect(Op::SetNzcv { mask, value: flags });
    }

    fn set_all(&mut self, flags: Value) {
        self.b.effect(Op::SetNzcv {
            mask: FlagMask::ALL,
            value: flags,
        });
    }

    // ---- the instructions ----

    fn body(&mut self) -> End {
        let insn = self.insn;
        match insn.op {
            D::DataProc { op, s, rd, rn, op2 } => self.data_proc(op, s, rd, rn, op2),
            D::MovImm16 { rd, imm16, top } => {
                let v = if top {
                    let old = self.reg(rd);
                    let lo = self.and_c(old, 0xFFFF);
                    let hi = self.c32(u32::from(imm16) << 16);
                    self.bin(BinOp::Orr, lo, hi)
                } else {
                    self.c32(u32::from(imm16))
                };
                self.write(rd, v)
            }
            D::Mul {
                rd,
                rn,
                rm,
                ra,
                sub,
                s,
            } => {
                let (a, b) = (self.reg(rn), self.reg(rm));
                let mut p = self.bin(BinOp::Mul, a, b);
                if let Some(ra) = ra {
                    let acc = self.reg(ra);
                    p = if sub {
                        self.bin(BinOp::Sub, acc, p)
                    } else {
                        self.bin(BinOp::Add, acc, p)
                    };
                }
                if s {
                    self.set_nz(p, None, false);
                }
                self.write(rd, p)
            }
            D::MulLong {
                rdlo,
                rdhi,
                rn,
                rm,
                signed,
                accumulate,
                s,
            } => {
                let (a, b) = (self.reg(rn), self.reg(rm));
                let mut p = self.b.value(if signed {
                    Op::SMull(a, b)
                } else {
                    Op::UMull(a, b)
                });
                if accumulate {
                    let acc = self.pair_of(rdlo, rdhi);
                    p = self.b.value(Op::Add64(p, acc));
                }
                if s {
                    self.set_nz(p, None, true);
                }
                self.write64(rdlo, rdhi, p)
            }
            D::Umaal { rdlo, rdhi, rn, rm } => {
                let (a, b) = (self.reg(rn), self.reg(rm));
                let (lo, hi) = (self.reg(rdlo), self.reg(rdhi));
                let p = self.b.value(Op::Umaal {
                    rn: a,
                    rm: b,
                    lo,
                    hi,
                });
                self.write64(rdlo, rdhi, p)
            }
            D::MulHalf {
                rd,
                rn,
                rm,
                ra,
                n_top,
                m_top,
            } => {
                let (a, b) = (self.reg(rn), self.reg(rm));
                let ra_v = ra.map(|r| self.reg(r));
                let (v, q) = self.b.pair(Op::MulHalf {
                    n_top,
                    m_top,
                    rn: a,
                    rm: b,
                    ra: ra_v,
                });
                self.write_q(rd, v, ra.is_some().then_some(q))
            }
            D::MulWord {
                rd,
                rn,
                rm,
                ra,
                m_top,
            } => {
                let (a, b) = (self.reg(rn), self.reg(rm));
                let ra_v = ra.map(|r| self.reg(r));
                let (v, q) = self.b.pair(Op::MulWord {
                    m_top,
                    rn: a,
                    rm: b,
                    ra: ra_v,
                });
                self.write_q(rd, v, ra.is_some().then_some(q))
            }
            D::MulHalfLong {
                rdlo,
                rdhi,
                rn,
                rm,
                n_top,
                m_top,
            } => {
                let (a, b) = (self.reg(rn), self.reg(rm));
                let acc = self.pair_of(rdlo, rdhi);
                let p = self.b.value(Op::MulHalfLong {
                    n_top,
                    m_top,
                    rn: a,
                    rm: b,
                    acc,
                });
                self.write64(rdlo, rdhi, p)
            }
            D::MulDual {
                rd,
                rn,
                rm,
                ra,
                sub,
                swap,
            } => {
                let (a, b) = (self.reg(rn), self.reg(rm));
                let ra_v = ra.map(|r| self.reg(r));
                let (v, q) = self.b.pair(Op::MulDual {
                    sub,
                    swap,
                    rn: a,
                    rm: b,
                    ra: ra_v,
                });
                // SMUAD can overflow too (0x8000 * 0x8000 twice); SMUSD cannot
                self.write_q(rd, v, (ra.is_some() || !sub).then_some(q))
            }
            D::MulDualLong {
                rdlo,
                rdhi,
                rn,
                rm,
                sub,
                swap,
            } => {
                let (a, b) = (self.reg(rn), self.reg(rm));
                let acc = self.pair_of(rdlo, rdhi);
                let p = self.b.value(Op::MulDualLong {
                    sub,
                    swap,
                    rn: a,
                    rm: b,
                    acc,
                });
                self.write64(rdlo, rdhi, p)
            }
            D::MulHigh {
                rd,
                rn,
                rm,
                ra,
                sub,
                round,
            } => {
                let (a, b) = (self.reg(rn), self.reg(rm));
                let ra = ra.map(|r| self.reg(r));
                let v = self.b.value(Op::MulHigh {
                    sub,
                    round,
                    rn: a,
                    rm: b,
                    ra,
                });
                self.write(rd, v)
            }
            D::QArith { op, rd, rm, rn } => {
                let (m, n) = (self.reg(rm), self.reg(rn));
                let (v, q) = self.b.pair(Op::QArith { op, rm: m, rn: n });
                self.write_q(rd, v, Some(q))
            }
            D::Sat {
                rd,
                rn,
                signed,
                bits,
                kind,
                imm5,
            } => {
                let x = self.reg(rn);
                let x = self.shift_const(kind, imm5, x);
                let (v, q) = self.b.pair(if signed {
                    Op::SSat { bits, value: x }
                } else {
                    Op::USat { bits, value: x }
                });
                self.write_q(rd, v, Some(q))
            }
            D::Sat16 {
                rd,
                rn,
                signed,
                bits,
            } => {
                let x = self.reg(rn);
                let (v, q) = self.b.pair(if signed {
                    Op::SSat16 { bits, value: x }
                } else {
                    Op::USat16 { bits, value: x }
                });
                self.write_q(rd, v, Some(q))
            }
            D::Parallel {
                op,
                kind,
                rd,
                rn,
                rm,
            } => {
                let (n, m) = (self.reg(rn), self.reg(rm));
                let (v, ge) = self.b.pair(Op::Par {
                    op,
                    kind,
                    rn: n,
                    rm: m,
                });
                if matches!(kind, ParKind::S | ParKind::U) {
                    let qge = self.b.value(Op::GetQge);
                    let q = self.and_c(qge, 1 << 27);
                    let new = self.bin(BinOp::Orr, q, ge);
                    self.b.effect(Op::SetQge(new));
                }
                self.write(rd, v)
            }
            D::Sel { rd, rn, rm } => {
                let (n, m) = (self.reg(rn), self.reg(rm));
                let ge = self.b.value(Op::GetQge);
                let v = self.b.value(Op::Sel { rn: n, rm: m, ge });
                self.write(rd, v)
            }
            D::Usad8 { rd, rn, rm, ra } => {
                let (n, m) = (self.reg(rn), self.reg(rm));
                let mut v = self.b.value(Op::Usad8(n, m));
                if let Some(ra) = ra {
                    let a = self.reg(ra);
                    v = self.bin(BinOp::Add, a, v);
                }
                self.write(rd, v)
            }
            D::Pkh {
                rd,
                rn,
                rm,
                top,
                imm5,
            } => {
                let (n, m) = (self.reg(rn), self.reg(rm));
                let v = if top {
                    let m = self.shift_const(ShiftKind::Asr, imm5, m);
                    let lo = self.and_c(m, 0xFFFF);
                    let hi = self.and_c(n, 0xFFFF_0000);
                    self.bin(BinOp::Orr, lo, hi)
                } else {
                    let m = self.shift_const(ShiftKind::Lsl, imm5, m);
                    let lo = self.and_c(n, 0xFFFF);
                    let hi = self.and_c(m, 0xFFFF_0000);
                    self.bin(BinOp::Orr, lo, hi)
                };
                self.write(rd, v)
            }
            D::Div { rd, rn, rm, signed } => {
                let (n, m) = (self.reg(rn), self.reg(rm));
                let v = self.bin(if signed { BinOp::SDiv } else { BinOp::UDiv }, n, m);
                self.write(rd, v)
            }
            D::Clz { rd, rm } => self.unary(UnOp::Clz, rd, rm),
            D::Rbit { rd, rm } => self.unary(UnOp::Rbit, rd, rm),
            D::Rev { rd, rm } => self.unary(UnOp::Rev, rd, rm),
            D::Rev16 { rd, rm } => self.unary(UnOp::Rev16, rd, rm),
            D::Revsh { rd, rm } => self.unary(UnOp::Revsh, rd, rm),
            D::Extend {
                rd,
                rn,
                rm,
                rotate,
                signed,
                size,
                dual,
            } => self.extend(rd, rn, rm, rotate, signed, size, dual),
            D::Bfx {
                rd,
                rn,
                lsb,
                width,
                signed,
            } => {
                let x = self.reg(rn);
                let v = self.b.value(Op::Bfx {
                    lsb,
                    width,
                    signed,
                    value: x,
                });
                self.write(rd, v)
            }
            D::Bfi { rd, rn, lsb, msb } => {
                if msb < lsb {
                    return End::Halt(HaltReason::Undefined, self.insn.raw);
                }
                let dst = self.reg(rd);
                let src = match rn {
                    Some(rn) => self.reg(rn),
                    None => self.c32(0),
                };
                let v = self.b.value(Op::Bfi {
                    lsb,
                    width: msb - lsb + 1,
                    dst,
                    src,
                });
                self.write(rd, v)
            }
            D::Branch { target, link, to } => {
                let target = key(target, to);
                if link {
                    let ret = self.next_key();
                    let r = self.c32(ret);
                    self.set(Reg::LR, r);
                    End::Term(Terminator::Call { target, ret })
                } else {
                    End::Term(Terminator::Jump(target))
                }
            }
            D::BranchReg { rm, link } => {
                let k = self.reg(rm);
                if link {
                    let ret = self.next_key();
                    let r = self.c32(ret);
                    self.set(Reg::LR, r);
                    End::Term(Terminator::CallIndirect { key: k, ret })
                } else {
                    let kind = if rm == Reg::LR {
                        JumpKind::Return
                    } else {
                        JumpKind::Other
                    };
                    End::Term(Terminator::IndirectJump { key: k, kind })
                }
            }
            D::TableBranch { rn, rm, half } => {
                let (n, m) = (self.reg(rn), self.reg(rm));
                let off = if half {
                    self.b.value(Op::ShiftConst {
                        kind: ShiftKind::Lsl,
                        amount: 1,
                        value: m,
                    })
                } else {
                    m
                };
                let addr = self.bin(BinOp::Add, n, off);
                let size = if half { MemSize::B16 } else { MemSize::B8 };
                let entry = self.b.value(Op::Load {
                    size,
                    signed: false,
                    addr,
                });
                let twice = self.b.value(Op::ShiftConst {
                    kind: ShiftKind::Lsl,
                    amount: 1,
                    value: entry,
                });
                // the PC read plus the T bit
                let pc = self.c32(self.insn.pc_read() | 1);
                let k = self.bin(BinOp::Add, pc, twice);
                End::Term(Terminator::IndirectJump {
                    key: k,
                    kind: JumpKind::Other,
                })
            }
            D::CompareBranch {
                rn,
                target,
                nonzero,
            } => {
                let x = self.reg(rn);
                let zero = self.b.value(Op::IsZero(x));
                let (target, next) = (key(target, ExecState::T32), self.next_key());
                let (taken, fallthrough) = if nonzero {
                    (next, target)
                } else {
                    (target, next)
                };
                End::Term(Terminator::TestJump {
                    test: zero,
                    taken,
                    fallthrough,
                })
            }
            D::Mem {
                load,
                size,
                signed,
                rt,
                addr,
            } => self.mem(load, size, signed, rt, addr),
            D::MemDual {
                load,
                rt,
                rt2,
                addr,
            } => {
                if rt.is_pc() || rt2.is_pc() {
                    return End::Halt(HaltReason::Undefined, self.insn.raw);
                }
                let (address, wback) = self.address(&addr);
                if load {
                    let v = self.b.value(Op::LoadPair64(address));
                    let lo = self.b.value(Op::Lo32(v));
                    let hi = self.b.value(Op::Hi32(v));
                    self.set(rt, lo);
                    self.set(rt2, hi);
                } else {
                    let (lo, hi) = (self.reg(rt), self.reg(rt2));
                    let v = self.b.value(Op::Pair64(lo, hi));
                    self.b.effect(Op::StorePair64 {
                        addr: address,
                        value: v,
                    });
                }
                if let Some(w) = wback {
                    self.set(addr.rn, w);
                }
                End::None
            }
            D::MemMulti {
                load,
                rn,
                regs,
                mode,
                wback,
            } => self.mem_multi(load, rn, regs, mode, wback),
            D::LoadExcl {
                size,
                rt,
                rt2,
                rn,
                offset,
                acquire,
            } => {
                let addr = self.excl_addr(rn, offset);
                let v = self.b.value(Op::LoadExcl {
                    size,
                    acquire,
                    addr,
                });
                match (size, rt2) {
                    (MemSize::B64, Some(rt2)) => {
                        let lo = self.b.value(Op::Lo32(v));
                        let hi = self.b.value(Op::Hi32(v));
                        self.set(rt, lo);
                        self.set(rt2, hi);
                        End::None
                    }
                    (MemSize::B64, None) => End::Halt(HaltReason::Undefined, self.insn.raw),
                    _ => self.write(rt, v),
                }
            }
            D::StoreExcl {
                size,
                rd,
                rt,
                rt2,
                rn,
                offset,
                release,
            } => {
                let addr = self.excl_addr(rn, offset);
                let mut value = self.reg(rt);
                if size == MemSize::B64 {
                    let Some(rt2) = rt2 else {
                        return End::Halt(HaltReason::Undefined, self.insn.raw);
                    };
                    let hi = self.reg(rt2);
                    value = self.b.value(Op::Pair64(value, hi));
                }
                let status = self.b.value(Op::StoreExcl {
                    size,
                    release,
                    addr,
                    value,
                });
                self.write(rd, status)
            }
            D::LoadAcq { size, rt, rn } => {
                let addr = self.reg(rn);
                let v = self.b.value(Op::LoadAcq { size, addr });
                self.write(rt, v)
            }
            D::StoreRel { size, rt, rn } => {
                let (addr, value) = (self.reg(rn), self.reg(rt));
                self.b.effect(Op::StoreRel { size, addr, value });
                End::None
            }
            D::ClearExcl => {
                self.b.effect(Op::ClearExcl);
                End::None
            }
            D::Barrier { kind, option } => {
                self.b.effect(Op::Barrier { kind, option });
                End::None
            }
            D::Hint(_) | D::It { .. } => End::None,
            D::Mrs { rd } => {
                // the bits other than NZCV, Q and GE report USR mode, as spec §2.1 says
                let nzcv = self.b.value(Op::GetNzcv);
                let flags = self.b.value(Op::NzcvToI32(nzcv));
                let qge = self.b.value(Op::GetQge);
                let v = self.bin(BinOp::Orr, flags, qge);
                let mode = self.c32(0x10);
                let v = self.bin(BinOp::Orr, v, mode);
                self.write(rd, v)
            }
            D::Msr { mask, src } => {
                let v = match src {
                    MsrSrc::Reg(r) => self.reg(r),
                    MsrSrc::Imm(i) => self.c32(i),
                };
                if mask.nzcvq {
                    let flags = self.b.value(Op::I32ToNzcv(v));
                    self.set_all(flags);
                }
                let keep = match (mask.nzcvq, mask.g) {
                    (true, true) => Some(0),
                    (true, false) => Some(0x000F_0000),
                    (false, true) => Some(0x0800_0000),
                    (false, false) => None,
                };
                if let Some(keep) = keep {
                    let new = self.and_c(v, !keep & 0x080F_0000);
                    let new = if keep != 0 {
                        let old = self.b.value(Op::GetQge);
                        let old = self.and_c(old, keep);
                        self.bin(BinOp::Orr, old, new)
                    } else {
                        new
                    };
                    self.b.effect(Op::SetQge(new));
                }
                End::None
            }
            D::Cp15 {
                load,
                opc1,
                crn,
                crm,
                opc2,
                rt,
            } => {
                if rt.is_pc() {
                    return End::Halt(HaltReason::Undefined, self.insn.raw);
                }
                match (load, opc1, crn, crm, opc2) {
                    (true, 0, 13, 0, 2 | 3) => {
                        let v = self.b.value(Op::GetTpidr { ro: opc2 == 3 });
                        self.write(rt, v)
                    }
                    (false, 0, 13, 0, 2) => {
                        let v = self.reg(rt);
                        self.b.effect(Op::SetTpidrurw(v));
                        End::None
                    }
                    (true, 0, 14, 0, 0) => {
                        let v = self.c32(CNTFRQ);
                        self.write(rt, v)
                    }
                    _ => End::Term(self.halt_here(HaltReason::Undefined, self.insn.raw)),
                }
            }
            D::Cp15Pair {
                load,
                opc1,
                crm,
                rt,
                rt2,
            } => {
                if !load || crm != 14 || opc1 > 1 || rt.is_pc() || rt2.is_pc() {
                    return End::Term(self.halt_here(HaltReason::Undefined, self.insn.raw));
                }
                let t = self.b.value(Op::ReadCounter { virt: opc1 == 1 });
                let lo = self.b.value(Op::Lo32(t));
                let hi = self.b.value(Op::Hi32(t));
                self.set(rt, lo);
                self.set(rt2, hi);
                End::None
            }
            D::Svc { imm } => End::Term(Terminator::Halt {
                reason: HaltReason::Svc,
                info: imm,
                resume: self.next_key(),
                resume_it: self.next_it(),
            }),
            D::Crc32 { .. } => self.fallback(fallback::CRYPTO_CRC),
            D::VThree { op, .. } | D::VMisc { op, .. } if is_crypto(op) => {
                self.fallback(fallback::CRYPTO_CRC)
            }
            // VFP and Advanced SIMD, until their lowering; and what the decoder does not handle
            _ => self.fallback(fallback::NO_LOWERING),
        }
    }

    /// A conditional `Halt Fallback`: a false condition still falls through (spec §4.8).
    fn fallback(&self, reason: u32) -> End {
        End::Term(self.halt_here(HaltReason::Fallback, reason))
    }

    /// A register write; a write to the PC is an interworking branch (`LoadWritePC`, A32 `ALUWritePC`).
    fn write(&mut self, rd: Reg, v: Value) -> End {
        if rd.is_pc() {
            End::Term(Terminator::IndirectJump {
                key: v,
                kind: JumpKind::Other,
            })
        } else {
            self.set(rd, v);
            End::None
        }
    }

    /// A write of a result and, when given, of its Q bit.
    fn write_q(&mut self, rd: Reg, v: Value, q: Option<Value>) -> End {
        if rd.is_pc() {
            return End::Halt(HaltReason::Undefined, self.insn.raw);
        }
        if let Some(q) = q {
            self.b.effect(Op::SetQ(q));
        }
        self.write(rd, v)
    }

    fn pair_of(&mut self, lo: Reg, hi: Reg) -> Value {
        let (l, h) = (self.reg(lo), self.reg(hi));
        self.b.value(Op::Pair64(l, h))
    }

    fn write64(&mut self, lo: Reg, hi: Reg, v: Value) -> End {
        if lo.is_pc() || hi.is_pc() {
            return End::Halt(HaltReason::Undefined, self.insn.raw);
        }
        let l = self.b.value(Op::Lo32(v));
        let h = self.b.value(Op::Hi32(v));
        self.set(lo, l);
        self.set(hi, h);
        End::None
    }

    fn unary(&mut self, op: UnOp, rd: Reg, rm: Reg) -> End {
        let x = self.reg(rm);
        let v = self.b.value(Op::Unary(op, x));
        self.write(rd, v)
    }

    fn data_proc(&mut self, op: DpOp, s: bool, rd: Reg, rn: Reg, op2: Operand2) -> End {
        let writes_pc = rd.is_pc() && !op.is_compare();
        if s && writes_pc {
            // SUBS PC, LR and the like: an exception return, UNPREDICTABLE at PL0
            return End::Halt(HaltReason::Undefined, self.insn.raw);
        }
        let flags = s || op.is_compare();
        let logical = op.is_logical();
        // ADR and the other PC-relative constants fold to one value
        if rn.is_pc() && !flags && matches!(op, DpOp::Add | DpOp::Sub) {
            let base = match (self.insn.state, op2) {
                (ExecState::T32, Operand2::Imm(_)) => Some(self.insn.literal_base()),
                (_, Operand2::Imm(_) | Operand2::ImmA32 { .. } | Operand2::ImmT32 { .. }) => {
                    Some(self.insn.pc_read())
                }
                _ => None,
            };
            let imm = match op2 {
                Operand2::Imm(v) => Some(v),
                Operand2::ImmA32 { imm12 } => Some(arm_expand_imm(u32::from(imm12))),
                Operand2::ImmT32 { imm12 } => Some(thumb_expand_imm(u32::from(imm12))),
                _ => None,
            };
            if let (Some(base), Some(imm)) = (base, imm) {
                let v = if op == DpOp::Add {
                    base.wrapping_add(imm)
                } else {
                    base.wrapping_sub(imm)
                };
                let v = self.c32(v);
                return self.write(rd, v);
            }
        }
        let a = if !op.uses_rn() {
            None
        } else if rn.is_pc() && self.insn.state == ExecState::T32 && matches!(op2, Operand2::Imm(_))
        {
            Some(self.base(rn)) // ADR
        } else {
            Some(self.reg(rn))
        };
        let (b, shifter_c) = self.operand2(op2, flags && logical);
        let a = a.unwrap_or(b);
        let result = if logical {
            let v = match op {
                DpOp::And | DpOp::Tst => self.bin(BinOp::And, a, b),
                DpOp::Eor | DpOp::Teq => self.bin(BinOp::Eor, a, b),
                DpOp::Orr => self.bin(BinOp::Orr, a, b),
                DpOp::Orn => self.bin(BinOp::Orn, a, b),
                DpOp::Bic => self.bin(BinOp::Bic, a, b),
                DpOp::Mov => b,
                _ => self.not(b), // Mvn
            };
            if flags {
                self.set_nz(v, shifter_c, false);
            }
            v
        } else if !flags && matches!(op, DpOp::Add | DpOp::Sub | DpOp::Rsb) {
            match op {
                DpOp::Add => self.bin(BinOp::Add, a, b),
                DpOp::Sub => self.bin(BinOp::Sub, a, b),
                _ => self.bin(BinOp::Sub, b, a),
            }
        } else {
            // AddWithCarry, with C = NOT borrow (spec §4.2)
            let (x, y, c) = match op {
                DpOp::Add | DpOp::Cmn => (a, b, self.bit(false)),
                DpOp::Adc => (a, b, self.carry_in()),
                DpOp::Sub | DpOp::Cmp => (a, self.not(b), self.bit(true)),
                DpOp::Sbc => (a, self.not(b), self.carry_in()),
                DpOp::Rsb => (self.not(a), b, self.bit(true)),
                _ => (self.not(a), b, self.carry_in()), // Rsc
            };
            let (v, nzcv) = self.b.pair(Op::AddWithCarry(x, y, c));
            if flags {
                self.set_all(nzcv);
            }
            v
        };
        if op.is_compare() {
            return End::None;
        }
        if writes_pc {
            let k = match self.insn.state {
                ExecState::A32 => result,
                // BranchWritePC: stays in T32
                ExecState::T32 => {
                    let one = self.c32(1);
                    self.bin(BinOp::Orr, result, one)
                }
            };
            let ret = op == DpOp::Mov
                && op2
                    == (Operand2::ShiftImm {
                        rm: Reg::LR,
                        kind: ShiftKind::Lsl,
                        imm5: 0,
                    });
            let kind = if ret {
                JumpKind::Return
            } else {
                JumpKind::Other
            };
            return End::Term(Terminator::IndirectJump { key: k, kind });
        }
        self.set(rd, result);
        End::None
    }

    #[allow(clippy::too_many_arguments)]
    fn extend(
        &mut self,
        rd: Reg,
        rn: Option<Reg>,
        rm: Reg,
        rotate: u8,
        signed: bool,
        size: MemSize,
        dual: bool,
    ) -> End {
        let bits = match size {
            MemSize::B8 => 8,
            MemSize::B16 if !dual => 16,
            _ => return self.fallback(fallback::NO_LOWERING),
        };
        let x = self.reg(rm);
        let x = if rotate == 0 {
            x
        } else {
            self.b.value(Op::ShiftConst {
                kind: ShiftKind::Ror,
                amount: rotate,
                value: x,
            })
        };
        let acc = rn.map(|r| self.reg(r));
        let v = if dual {
            // SXTB16, UXTB16, and the accumulating forms add each halfword on its own
            let lo = self.b.value(Op::Ext {
                signed,
                bits,
                value: x,
            });
            let lo = self.and_c(lo, 0xFFFF);
            let up = self.b.value(Op::ShiftConst {
                kind: ShiftKind::Lsr,
                amount: 16,
                value: x,
            });
            let hi = self.b.value(Op::Ext {
                signed,
                bits,
                value: up,
            });
            let hi = self.b.value(Op::ShiftConst {
                kind: ShiftKind::Lsl,
                amount: 16,
                value: hi,
            });
            let (lo, hi) = match acc {
                Some(a) => {
                    let lo = self.bin(BinOp::Add, a, lo);
                    let lo = self.and_c(lo, 0xFFFF);
                    let ahi = self.and_c(a, 0xFFFF_0000);
                    (lo, self.bin(BinOp::Add, ahi, hi))
                }
                None => (lo, hi),
            };
            self.bin(BinOp::Orr, lo, hi)
        } else {
            let v = self.b.value(Op::Ext {
                signed,
                bits,
                value: x,
            });
            match acc {
                Some(a) => self.bin(BinOp::Add, a, v),
                None => v,
            }
        };
        self.write(rd, v)
    }

    /// The address of a single or dual access, and the writeback value if it has one.
    fn address(&mut self, a: &Addressing) -> (Value, Option<Value>) {
        let offset_addr = match a.offset {
            MemOffset::Imm(i) if a.rn.is_pc() => {
                let base = self.insn.literal_base();
                let v = if a.add {
                    base.wrapping_add(i)
                } else {
                    base.wrapping_sub(i)
                };
                let base = self.c32(base);
                let v = self.c32(v);
                return (if a.index { v } else { base }, a.wback.then_some(v));
            }
            MemOffset::Imm(0) => None,
            MemOffset::Imm(i) => Some(self.c32(i)),
            MemOffset::Reg { rm, kind, imm5 } => Some(
                self.operand2(Operand2::ShiftImm { rm, kind, imm5 }, false)
                    .0,
            ),
        };
        let base = self.base(a.rn);
        let offset_addr = match offset_addr {
            None => base,
            Some(o) => self.bin(if a.add { BinOp::Add } else { BinOp::Sub }, base, o),
        };
        (
            if a.index { offset_addr } else { base },
            a.wback.then_some(offset_addr),
        )
    }

    fn mem(&mut self, load: bool, size: MemSize, signed: bool, rt: Reg, addr: Addressing) -> End {
        if size == MemSize::B64 || (load && rt.is_pc() && size != MemSize::B32) {
            return End::Halt(HaltReason::Undefined, self.insn.raw);
        }
        let (address, wback) = self.address(&addr);
        if load {
            let v = self.b.value(Op::Load {
                size,
                signed,
                addr: address,
            });
            if let Some(w) = wback {
                self.set(addr.rn, w);
            }
            if rt.is_pc() {
                let kind = if addr.rn == Reg::SP {
                    JumpKind::Return
                } else {
                    JumpKind::Other
                };
                return End::Term(Terminator::IndirectJump { key: v, kind });
            }
            self.set(rt, v);
        } else {
            let v = self.reg(rt);
            self.b.effect(Op::Store {
                size,
                addr: address,
                value: v,
            });
            if let Some(w) = wback {
                self.set(addr.rn, w);
            }
        }
        End::None
    }

    fn mem_multi(&mut self, load: bool, rn: Reg, regs: u16, mode: BlockMode, wback: bool) -> End {
        let n = regs.count_ones();
        if n == 0 || rn.is_pc() {
            return End::Halt(HaltReason::Undefined, self.insn.raw);
        }
        let base = self.reg(rn);
        let start = match mode {
            BlockMode::Ia => 0,
            BlockMode::Ib => 4,
            BlockMode::Da => 4u32.wrapping_sub(4 * n),
            BlockMode::Db => 0u32.wrapping_sub(4 * n),
        };
        let delta = match mode {
            BlockMode::Ia | BlockMode::Ib => 4 * n,
            BlockMode::Da | BlockMode::Db => 0u32.wrapping_sub(4 * n),
        };
        let list: Vec<Reg> = (0..16)
            .filter(|i| regs & (1 << i) != 0)
            .map(Reg::from_bits)
            .collect();
        let mut loaded = Vec::with_capacity(list.len());
        for (i, &r) in list.iter().enumerate() {
            let off = start.wrapping_add(4 * i as u32);
            let addr = if off == 0 {
                base
            } else {
                let o = self.c32(off);
                self.bin(BinOp::Add, base, o)
            };
            if load {
                loaded.push(self.b.value(Op::Load {
                    size: MemSize::B32,
                    signed: false,
                    addr,
                }));
            } else {
                let v = if r == rn { base } else { self.reg(r) };
                self.b.effect(Op::Store {
                    size: MemSize::B32,
                    addr,
                    value: v,
                });
            }
        }
        // registers after every access, the base last (spec §3.6); a loaded base wins over writeback
        let mut pc = None;
        for (&r, &v) in list.iter().zip(&loaded) {
            if r.is_pc() {
                pc = Some(v);
            } else {
                self.set(r, v);
            }
        }
        if wback && !(load && regs & (1 << rn.index()) != 0) {
            let d = self.c32(delta);
            let w = self.bin(BinOp::Add, base, d);
            self.set(rn, w);
        }
        match pc {
            Some(k) => {
                let kind = if rn == Reg::SP {
                    JumpKind::Return
                } else {
                    JumpKind::Other
                };
                End::Term(Terminator::IndirectJump { key: k, kind })
            }
            None => End::None,
        }
    }

    fn excl_addr(&mut self, rn: Reg, offset: u16) -> Value {
        let base = self.reg(rn);
        if offset == 0 {
            base
        } else {
            let o = self.c32(u32::from(offset));
            self.bin(BinOp::Add, base, o)
        }
    }
}

/// Whether the instruction can write the PC.
fn writes_pc(op: &D) -> bool {
    match *op {
        D::Branch { .. }
        | D::BranchReg { .. }
        | D::TableBranch { .. }
        | D::CompareBranch { .. } => true,
        D::DataProc { op, rd, .. } => rd.is_pc() && !op.is_compare(),
        D::Mem { load, rt, .. } => load && rt.is_pc(),
        D::MemMulti { load, regs, .. } => load && regs & 0x8000 != 0,
        _ => false,
    }
}

fn is_crypto(op: VOp) -> bool {
    use VOp::*;
    matches!(
        op,
        Aese | Aesd
            | Aesmc
            | Aesimc
            | Sha1c
            | Sha1p
            | Sha1m
            | Sha1su0
            | Sha1h
            | Sha1su1
            | Sha256h
            | Sha256h2
            | Sha256su0
            | Sha256su1
    )
}
