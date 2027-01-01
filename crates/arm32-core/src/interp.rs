// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! The shared IR interpreter (arm32.md §4.9). It runs what [`crate::lower`] produces, so translated code and the
//! interpreter have one semantic definition of every instruction.
//!
//! - [`exec_block`] runs one block on a [`GuestState`] and says where control goes. The optimiser's tests compare
//!   blocks through it.
//! - [`run`] decodes, lowers and runs one instruction at a time, from `state.r[15]`, until a halt, a translated entry
//!   with `it_state == 0`, or `budget` instructions. At every instruction boundary the state is exactly as arm32.md §2
//!   defines it.
//! - [`run_raw`] is [`run`] through a raw pointer, so that another thread can store to `halt_req` while it runs.
//!
//! The ops follow the ARM pseudocode of the ARM ARM; the comments name the function where the name helps.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::decode::t32::thumb_expand_imm;
use crate::decode::{FpRounding, FpSize, ParKind, ParOp, QOp, a32::arm_expand_imm, next_it_state};
use crate::fp::{Format, Fp, Rounding};
use crate::ir::{
    BinOp, Block, Builder, FBinOp, FUnOp, Inst, Key, Op, Stmt, Terminator, UnOp, Value,
};
use crate::isa::{ItState, ShiftKind};
use crate::lower::{Step, fallback, key, lower_insn};
use crate::neon;
use crate::state::{FPSCR_MASK, GuestState, HaltReason, OFF_GUEST_BASE};

/// A guest access that the memory refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemFault {
    /// The guest address that faulted.
    pub addr: u32,
}

/// Guest memory as the interpreter sees it. Accesses are little-endian; addresses wrap at 2^32.
///
/// In a memory that other threads share, every access of 1, 2, 4 or 8 bytes at an address aligned to its size is
/// single-copy atomic, as on the guest and in translated code (arm32.md §4.5). The ordered methods have no default:
/// each memory says how it keeps their ordering, and one that no other thread can see uses [`compare_exchange_unshared`].
pub trait GuestMemory {
    fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), MemFault>;
    fn write(&mut self, addr: u32, data: &[u8]) -> Result<(), MemFault>;

    /// Acquire read (`LDA*`, `LDAEX*`), as strong as `ldar`: no later access passes it, and it does not pass an
    /// earlier [`write_release`](GuestMemory::write_release). An acquire fence after a plain read is not enough.
    fn read_acquire(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), MemFault>;

    /// Release write (`STL*`), as strong as `stlr`: it does not pass an earlier access, and a later
    /// [`read_acquire`](GuestMemory::read_acquire) does not pass it.
    fn write_release(&mut self, addr: u32, data: &[u8]) -> Result<(), MemFault>;

    /// Stores the low `size` bytes of `new` at `addr` if the `size` bytes there equal `expected`, as one atomic step;
    /// says whether it stored. `release` requests release ordering when storing (`STLEX*`).
    fn compare_exchange(
        &mut self,
        addr: u32,
        size: u32,
        expected: u64,
        new: u64,
        release: bool,
    ) -> Result<bool, MemFault>;

    /// The host counter that `ReadCounter` scales (arm32.md §4.7). 0 where there is none.
    fn host_ticks(&mut self) -> u64 {
        0
    }
}

/// [`GuestMemory::compare_exchange`] for a memory that no other thread can see: a plain read, then a plain write if
/// the bytes there equal `expected`. It is not atomic, so a memory that other threads share must not use it.
pub fn compare_exchange_unshared<M: GuestMemory + ?Sized>(
    mem: &mut M,
    addr: u32,
    size: u32,
    expected: u64,
    new: u64,
) -> Result<bool, MemFault> {
    let mut buf = [0u8; 8];
    let n = size as usize;
    mem.read(addr, &mut buf[..n])?;
    if u64::from_le_bytes(buf) != expected {
        return Ok(false);
    }
    mem.write(addr, &new.to_le_bytes()[..n])?;
    Ok(true)
}

/// Where the interpreter reads instructions, and which keys translated code has.
pub trait CodeSource {
    fn fetch16(&self, addr: u32) -> Option<u16>;

    fn fetch32(&self, addr: u32) -> Option<u32> {
        let lo = self.fetch16(addr)?;
        let hi = self.fetch16(addr.wrapping_add(2))?;
        Some(u32::from(lo) | (u32::from(hi) << 16))
    }

    /// Whether `key` is an entry of the runtime's table, where [`run`] hands back to translated code.
    fn is_entry(&self, _key: Key) -> bool {
        false
    }
}

/// A flat memory of `bytes` from guest address `base`, for tests and tools. It is also a [`CodeSource`] with no
/// entries.
#[derive(Clone, Debug, Default)]
pub struct FlatMemory {
    pub base: u32,
    pub bytes: Vec<u8>,
    /// What [`GuestMemory::host_ticks`] returns.
    pub ticks: u64,
}

impl FlatMemory {
    pub fn new(base: u32, size: usize) -> FlatMemory {
        FlatMemory {
            base,
            bytes: vec![0; size],
            ticks: 0,
        }
    }

    fn index(&self, addr: u32) -> Option<usize> {
        let off = addr.wrapping_sub(self.base) as usize;
        (off < self.bytes.len()).then_some(off)
    }

    /// Writes `words` (A32 words, or T32 halfwords in pairs) from `addr`, little-endian.
    pub fn put_words(&mut self, addr: u32, words: &[u32]) {
        for (i, w) in words.iter().enumerate() {
            self.write(addr.wrapping_add(4 * i as u32), &w.to_le_bytes())
                .expect("put_words outside the memory");
        }
    }

    pub fn put_halfwords(&mut self, addr: u32, hws: &[u16]) {
        for (i, h) in hws.iter().enumerate() {
            self.write(addr.wrapping_add(2 * i as u32), &h.to_le_bytes())
                .expect("put_halfwords outside the memory");
        }
    }

    pub fn word(&self, addr: u32) -> u32 {
        let i = self.index(addr).expect("word outside the memory");
        u32::from_le_bytes(self.bytes[i..i + 4].try_into().unwrap())
    }
}

impl GuestMemory for FlatMemory {
    fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), MemFault> {
        for (i, b) in buf.iter_mut().enumerate() {
            let a = addr.wrapping_add(i as u32);
            *b = self.bytes[self.index(a).ok_or(MemFault { addr: a })?];
        }
        Ok(())
    }

    fn write(&mut self, addr: u32, data: &[u8]) -> Result<(), MemFault> {
        // check every byte first, so a refused write changes nothing
        for i in 0..data.len() {
            let a = addr.wrapping_add(i as u32);
            self.index(a).ok_or(MemFault { addr: a })?;
        }
        for (i, &b) in data.iter().enumerate() {
            let k = self.index(addr.wrapping_add(i as u32)).unwrap();
            self.bytes[k] = b;
        }
        Ok(())
    }

    // No other thread sees a `FlatMemory`, so plain accesses keep every order.
    fn read_acquire(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), MemFault> {
        self.read(addr, buf)
    }

    fn write_release(&mut self, addr: u32, data: &[u8]) -> Result<(), MemFault> {
        self.write(addr, data)
    }

    fn compare_exchange(
        &mut self,
        addr: u32,
        size: u32,
        expected: u64,
        new: u64,
        _release: bool,
    ) -> Result<bool, MemFault> {
        compare_exchange_unshared(self, addr, size, expected, new)
    }

    fn host_ticks(&mut self) -> u64 {
        self.ticks
    }
}

impl CodeSource for FlatMemory {
    fn fetch16(&self, addr: u32) -> Option<u16> {
        let i = self.index(addr)?;
        self.index(addr.wrapping_add(1))?;
        Some(u16::from_le_bytes([self.bytes[i], self.bytes[i + 1]]))
    }
}

/// Where a block sends control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// To `key` (bit 0 selects T32), with ITSTATE `it`.
    Goto { key: Key, it: ItState },
    /// A `Halt` terminator. `Poll` inside an IT block means "go on at `resume`" to the interpreter.
    Halt {
        reason: HaltReason,
        info: u32,
        resume: Key,
        resume_it: ItState,
    },
    /// A memory access faulted. What the block wrote to `state` before it is still there.
    Fault(MemFault),
}

/// Runs one block on `state` and `mem`.
pub fn exec_block(state: &mut GuestState, mem: &mut dyn GuestMemory, block: &Block) -> Flow {
    // a V128 value needs all 128 bits; every other type sits in the low bits
    let mut vals = vec![0u128; block.values as usize];
    for stmt in &block.body {
        let run = match stmt {
            Stmt::Inst(i) => exec(state, mem, &mut vals, i),
            Stmt::Guarded { cond, body } => {
                if cond.holds(state.nzcv) {
                    body.iter().try_for_each(|i| exec(state, mem, &mut vals, i))
                } else {
                    Ok(())
                }
            }
        };
        match run {
            Ok(()) => {}
            Err(Stop::Fault(f)) => return Flow::Fault(f),
            Err(Stop::Halt {
                reason,
                info,
                resume,
                resume_it,
            }) => {
                return Flow::Halt {
                    reason,
                    info,
                    resume,
                    resume_it,
                };
            }
        }
    }
    term(state, &vals, &block.term)
}

/// Why an op stopped its block: a memory fault, or a halt an op raises itself ([`Op::CheckEndian`]).
enum Stop {
    Fault(MemFault),
    Halt {
        reason: HaltReason,
        info: u32,
        resume: Key,
        resume_it: ItState,
    },
}

impl From<MemFault> for Stop {
    fn from(f: MemFault) -> Stop {
        Stop::Fault(f)
    }
}

fn term(state: &GuestState, vals: &[u128], t: &Terminator) -> Flow {
    let goto = |key: Key| Flow::Goto {
        key,
        it: ItState::NONE,
    };
    let v = |x: Value| vals[x.0 as usize] as u32;
    match *t {
        Terminator::Jump(k) | Terminator::Call { target: k, .. } => goto(k),
        Terminator::CondJump {
            cond,
            taken,
            fallthrough,
        } => goto(if cond.holds(state.nzcv) {
            taken
        } else {
            fallthrough
        }),
        Terminator::CallIndirect { key, .. } | Terminator::IndirectJump { key, .. } => goto(v(key)),
        Terminator::TestJump {
            test,
            taken,
            fallthrough,
        } => goto(if v(test) != 0 { taken } else { fallthrough }),
        Terminator::Halt {
            reason,
            info,
            resume,
            resume_it,
        } => Flow::Halt {
            reason,
            info,
            resume,
            resume_it,
        },
        Terminator::If {
            cond,
            ref then,
            ref otherwise,
        } => term(
            state,
            vals,
            if cond.holds(state.nzcv) {
                then
            } else {
                otherwise
            },
        ),
    }
}

/// Runs from `state.r[15]` (arm32.md §4.9) and returns why it stopped: a halt (as `state.halt_reason`), `Poll` when
/// `budget` instructions have run or `halt_req` is set, or `None` when it reached an entry of `code` outside an IT
/// block after at least one instruction, where translated code takes over.
///
/// The `&mut` borrow means no other thread touches `state` during the call; [`run_raw`] is the entry for a state
/// whose `halt_req` another thread may store to.
pub fn run(
    state: &mut GuestState,
    mem: &mut dyn GuestMemory,
    code: &dyn CodeSource,
    budget: u32,
) -> HaltReason {
    run_on(state, mem, code, budget, &|s| s.halt_req != 0)
}

/// [`run`] through a raw pointer, so that another thread can ask for a stop while the interpreter runs: it may write
/// `halt_req` during the call, and only with an atomic store (`AtomicU32::from_ptr` on `&raw mut (*ctx).halt_req`).
///
/// It runs on a copy of the architectural part (up to 0x180, arm32.md §2), `cnt_scale` and `cnt_offset`, loads
/// `halt_req` through `ctx` with an atomic load at every poll point, and writes the architectural part back when it
/// returns. It never writes the runtime part, so a stop request stored during the call is still there afterwards.
///
/// # Safety
///
/// `ctx` is valid for reads and writes and aligned, and no Rust reference except the atomic view of `halt_req`
/// described above is used to access the context until the call returns. Apart from `halt_req`, nothing else
/// accesses `*ctx` during the call.
///
/// ```compile_fail,E0133
/// use arm32_core::{GuestState, interp::{FlatMemory, run_raw}};
/// let mut m = FlatMemory::new(0, 4);
/// run_raw(&mut GuestState::new(), &mut m.clone(), &m, 1);
/// ```
pub unsafe fn run_raw(
    ctx: *mut GuestState,
    mem: &mut dyn GuestMemory,
    code: &dyn CodeSource,
    budget: u32,
) -> HaltReason {
    let mut local = GuestState::new();
    // SAFETY: the caller makes `ctx` valid and aligned, and no thread writes these bytes during the call. The
    // architectural part is the first `OFF_GUEST_BASE` bytes of both, with no padding (the asserts of `state.rs`),
    // and every bit pattern is a valid value of its integer fields. `halt_req` is not read here.
    unsafe {
        core::ptr::copy_nonoverlapping(
            ctx.cast::<u8>(),
            (&raw mut local).cast::<u8>(),
            OFF_GUEST_BASE,
        );
        local.cnt_scale = (*ctx).cnt_scale;
        local.cnt_offset = (*ctx).cnt_offset;
    }
    let stop = |_: &GuestState| {
        // SAFETY: the field is a valid, aligned `u32` (the size and alignment of `AtomicU32`) for the call, and the
        // caller stores to it only atomically; the atomic view lives only for this load.
        unsafe { AtomicU32::from_ptr(&raw mut (*ctx).halt_req) }.load(Ordering::Relaxed) != 0
    };
    let reason = run_on(&mut local, mem, code, budget, &stop);
    // SAFETY: as above; only the architectural part is written, so `halt_req` and the rest of the runtime part stay.
    unsafe {
        core::ptr::copy_nonoverlapping(
            (&raw const local).cast::<u8>(),
            ctx.cast::<u8>(),
            OFF_GUEST_BASE,
        );
    }
    reason
}

/// The loop of [`run`] and [`run_raw`]: `stop` says whether `halt_req` is set.
fn run_on(
    state: &mut GuestState,
    mem: &mut dyn GuestMemory,
    code: &dyn CodeSource,
    budget: u32,
    stop: &dyn Fn(&GuestState) -> bool,
) -> HaltReason {
    let mut done = 0;
    loop {
        let it = ItState(state.it_state);
        let thumb = state.thumb != 0;
        let pc = state.r[15];
        let here = pc | u32::from(thumb);
        if done > 0 && !it.in_it() && code.is_entry(here) {
            state.halt_reason = HaltReason::None as u32;
            state.halt_info = 0;
            return HaltReason::None;
        }
        // a poll point at every instruction (arm32.md §3.5)
        if done >= budget || stop(state) {
            return halt(state, HaltReason::Poll, 0, here, it);
        }
        if !thumb && pc & 3 != 0 {
            return halt(state, HaltReason::Fault, pc, here, it);
        }
        let insn = match crate::block::fetch(code, pc, thumb, it) {
            Ok(i) => i,
            Err(fault_addr) => return halt(state, HaltReason::Fault, fault_addr, here, it),
        };
        let mut b = Builder::new(here, it);
        let term = match lower_insn(&mut b, &insn, it) {
            Step::End(t) => t,
            Step::Next => {
                let next = key(insn.next_addr(), insn.state);
                let nit = next_it_state(&insn, it);
                if nit.in_it() {
                    Terminator::Halt {
                        reason: HaltReason::Poll,
                        info: 0,
                        resume: next,
                        resume_it: nit,
                    }
                } else {
                    Terminator::Jump(next)
                }
            }
        };
        let Ok(block) = b.finish(term) else {
            // a lowering bug: the verifier refused the block
            return halt(state, HaltReason::Fallback, fallback::NO_LOWERING, here, it);
        };
        let before = state.clone();
        match exec_block(state, mem, &block) {
            Flow::Goto { key, it } => {
                if key & 3 == 2 {
                    // not a valid A32 entry: the runtime reports a PC alignment fault (arm32.md §4.3)
                    return halt(state, HaltReason::Fault, key, key, ItState::NONE);
                }
                set_pc(state, key, it);
            }
            Flow::Halt {
                reason: HaltReason::Poll,
                resume,
                resume_it,
                ..
            } => set_pc(state, resume, resume_it),
            Flow::Halt {
                reason,
                info,
                resume,
                resume_it,
            } => return halt(state, reason, info, resume, resume_it),
            Flow::Fault(f) => {
                // the state before the faulting instruction (arm32.md §3.6)
                restore_arch(state, &before);
                return halt(state, HaltReason::Fault, f.addr, here, it);
            }
        }
        done += 1;
    }
}

/// Puts back the architectural part of `state` (up to 0x180, arm32.md §2) from `before`. The runtime part stays as it
/// is, so a stop request that another thread stored into `halt_req` during the instruction is kept.
fn restore_arch(state: &mut GuestState, before: &GuestState) {
    // Every field is named, so a new one does not compile until it is placed on one side.
    let GuestState {
        r,
        nzcv,
        qge,
        fpscr,
        fpexc,
        tpidrurw,
        tpidruro,
        thumb,
        it_state,
        excl_valid,
        excl_size,
        excl_addr,
        excl_val,
        halt_reason,
        halt_info,
        _arch_rsvd,
        v,
        guest_base: _,
        hash_table: _,
        ring: _,
        dispatcher: _,
        exit_stub: _,
        hash_shift: _,
        ring_index: _,
        halt_req: _,
        _rt_pad: _,
        cnt_scale: _,
        cnt_offset: _,
        host_sp: _,
        host_fpcr: _,
        _rt_rsvd: _,
    } = *before;
    state.r = r;
    state.nzcv = nzcv;
    state.qge = qge;
    state.fpscr = fpscr;
    state.fpexc = fpexc;
    state.tpidrurw = tpidrurw;
    state.tpidruro = tpidruro;
    state.thumb = thumb;
    state.it_state = it_state;
    state.excl_valid = excl_valid;
    state.excl_size = excl_size;
    state.excl_addr = excl_addr;
    state.excl_val = excl_val;
    state.halt_reason = halt_reason;
    state.halt_info = halt_info;
    state._arch_rsvd = _arch_rsvd;
    state.v = v;
}

fn set_pc(state: &mut GuestState, key: Key, it: ItState) {
    state.thumb = (key & 1) as u8;
    state.r[15] = key & !1;
    state.it_state = it.0;
}

fn halt(
    state: &mut GuestState,
    reason: HaltReason,
    info: u32,
    resume: Key,
    it: ItState,
) -> HaltReason {
    set_pc(state, resume, it);
    state.halt_reason = reason as u32;
    state.halt_info = info;
    reason
}

// ---- the ops ----

fn exec(
    state: &mut GuestState,
    mem: &mut dyn GuestMemory,
    vals: &mut [u128],
    inst: &Inst,
) -> Result<(), Stop> {
    let v = |x: Value| vals[x.0 as usize] as u64;
    let vq = |x: Value| vals[x.0 as usize];
    let w = |x: Value| vals[x.0 as usize] as u32;
    let b = |x: Value| vals[x.0 as usize] != 0;
    let one = |r: u64| (u128::from(r), 0);
    let (r0, r1): (u128, u128) = match inst.op {
        Op::Const32(c) => one(u64::from(c)),
        Op::Const64(c) => one(c),
        Op::ConstBit(c) => one(u64::from(c)),
        Op::GetReg(r) => one(u64::from(state.r[r.index()])),
        Op::SetReg(r, x) => {
            state.r[r.index()] = w(x);
            (0, 0)
        }
        Op::GetQge => one(u64::from(state.qge)),
        Op::SetQge(x) => {
            state.qge = w(x) & 0x080F_0000;
            (0, 0)
        }
        Op::SetQ(x) => {
            if b(x) {
                state.qge |= 1 << 27;
            }
            (0, 0)
        }
        Op::GetNzcv => one(u64::from(state.nzcv)),
        Op::SetNzcv { mask, value } => {
            let m = mask.nzcv_bits();
            state.nzcv = (state.nzcv & !m) | (w(value) & m);
            (0, 0)
        }
        Op::MakeNzcv(n, z, c, vv) => one(u64::from(
            (u32::from(b(n)) << 31)
                | (u32::from(b(z)) << 30)
                | (u32::from(b(c)) << 29)
                | (u32::from(b(vv)) << 28),
        )),
        Op::FlagOf(f, x) => one(u64::from((w(x) >> f.bit()) & 1)),
        Op::CondHolds(c) => one(u64::from(c.holds(state.nzcv))),
        Op::NzcvToI32(x) => one(v(x)),
        Op::I32ToNzcv(x) => one(u64::from(w(x) & 0xF000_0000)),
        Op::Unary(op, x) => one(u64::from(unary(op, w(x)))),
        Op::Binary(op, x, y) => one(u64::from(binary(op, w(x), w(y)))),
        Op::Select(c, x, y) => (if b(c) { vq(x) } else { vq(y) }, 0),
        Op::IsZero(x) => one(u64::from(v(x) == 0)),
        Op::TestBit(n, x) => one((v(x) >> n) & 1),
        Op::BitToI32(x) => one(v(x) & 1),
        Op::Ext {
            signed,
            bits,
            value,
        } => {
            let x = w(value);
            one(u64::from(match (bits, signed) {
                (8, true) => x as u8 as i8 as i32 as u32,
                (8, false) => u32::from(x as u8),
                (_, true) => x as u16 as i16 as i32 as u32,
                (_, false) => u32::from(x as u16),
            }))
        }
        Op::ShiftConst {
            kind,
            amount,
            value,
        } => {
            let (x, a) = (w(value), u32::from(amount));
            one(u64::from(match kind {
                ShiftKind::Lsl => x << a,
                ShiftKind::Lsr => x >> a,
                ShiftKind::Asr => ((x as i32) >> a) as u32,
                ShiftKind::Ror => x.rotate_right(a),
            }))
        }
        Op::Bfx {
            lsb,
            width,
            signed,
            value,
        } => {
            let x = w(value);
            let (lsb, width) = (u32::from(lsb), u32::from(width));
            one(u64::from(if signed {
                (((x << (32 - lsb - width)) as i32) >> (32 - width)) as u32
            } else {
                (x >> lsb) & mask(width)
            }))
        }
        Op::Bfi {
            lsb,
            width,
            dst,
            src,
        } => {
            let m = mask(u32::from(width)) << lsb;
            one(u64::from((w(dst) & !m) | ((w(src) << lsb) & m)))
        }
        Op::UMull(x, y) => one(u64::from(w(x)) * u64::from(w(y))),
        Op::SMull(x, y) => one((i64::from(w(x) as i32) * i64::from(w(y) as i32)) as u64),
        Op::Add64(x, y) => one(v(x).wrapping_add(v(y))),
        Op::Lo32(x) => one(v(x) & 0xFFFF_FFFF),
        Op::Hi32(x) => one(v(x) >> 32),
        Op::Pair64(lo, hi) => one(u64::from(w(lo)) | (u64::from(w(hi)) << 32)),
        Op::AddWithCarry(x, y, c) => {
            let (r, nzcv) = add_with_carry(w(x), w(y), b(c));
            (u128::from(r), u128::from(nzcv))
        }
        Op::ShiftImm {
            kind,
            imm5,
            value,
            carry,
        } => {
            let (r, c) = shift_imm(kind, imm5, w(value), b(carry));
            (u128::from(r), u128::from(c))
        }
        Op::ShiftReg {
            kind,
            value,
            amount,
            carry,
        } => {
            let (r, c) = shift_c(kind, w(amount) & 0xFF, w(value), b(carry));
            (u128::from(r), u128::from(c))
        }
        Op::ExpandImmA32 { imm12, carry } => {
            let x = arm_expand_imm(u32::from(imm12));
            let c = if imm12 >> 8 == 0 {
                b(carry)
            } else {
                x >> 31 != 0
            };
            (u128::from(x), u128::from(c))
        }
        Op::ExpandImmT32 { imm12, carry } => {
            let x = thumb_expand_imm(u32::from(imm12));
            let c = if imm12 >> 10 == 0 {
                b(carry)
            } else {
                x >> 31 != 0
            };
            (u128::from(x), u128::from(c))
        }
        Op::SSat { bits, value } => {
            let (r, s) = sat_s(i64::from(w(value) as i32), bits);
            (u128::from(r as u32), u128::from(s))
        }
        Op::USat { bits, value } => {
            let (r, s) = sat_u(i64::from(w(value) as i32), bits);
            (u128::from(r as u32), u128::from(s))
        }
        Op::SSat16 { bits, value } | Op::USat16 { bits, value } => {
            let signed = matches!(inst.op, Op::SSat16 { .. });
            let x = w(value);
            let mut out = 0u32;
            let mut any = false;
            for lane in 0..2 {
                let h = i64::from((x >> (16 * lane)) as u16 as i16);
                let (r, s) = if signed {
                    sat_s(h, bits)
                } else {
                    sat_u(h, bits)
                };
                out |= u32::from(r as u16) << (16 * lane);
                any |= s;
            }
            (u128::from(out), u128::from(any))
        }
        Op::QArith { op, rm, rn } => {
            let (m, n) = (i64::from(w(rm) as i32), i64::from(w(rn) as i32));
            let (r, s) = match op {
                QOp::Add => sat_s(m + n, 32),
                QOp::Sub => sat_s(m - n, 32),
                QOp::DAdd | QOp::DSub => {
                    let (d, s1) = sat_s(2 * n, 32);
                    let (r, s2) = sat_s(if op == QOp::DAdd { m + d } else { m - d }, 32);
                    (r, s1 | s2)
                }
            };
            (u128::from(r as u32), u128::from(s))
        }
        Op::Par { op, kind, rn, rm } => {
            let (r, ge) = parallel(op, kind, w(rn), w(rm));
            (u128::from(r), u128::from(ge))
        }
        Op::Sel { rn, rm, ge } => {
            let (n, m, ge) = (w(rn), w(rm), w(ge));
            let mut out = 0u32;
            for i in 0..4 {
                let src = if ge & (1 << (16 + i)) != 0 { n } else { m };
                out |= src & (0xFF << (8 * i));
            }
            one(u64::from(out))
        }
        Op::Usad8(x, y) => {
            let (x, y) = (w(x), w(y));
            let sum: u32 = (0..4)
                .map(|i| ((x >> (8 * i)) as u8).abs_diff((y >> (8 * i)) as u8) as u32)
                .sum();
            one(u64::from(sum))
        }
        Op::MulHalf {
            n_top,
            m_top,
            rn,
            rm,
            ra,
        } => {
            let p = half(w(rn), n_top) * half(w(rm), m_top);
            match ra {
                None => (u128::from(p as u32), 0),
                Some(a) => {
                    let r = p + i64::from(w(a) as i32);
                    (u128::from(r as u32), u128::from(r != i64::from(r as i32)))
                }
            }
        }
        Op::MulWord { m_top, rn, rm, ra } => {
            // SMULW/SMLAW: bits 47:16 of the 48-bit product (plus Ra << 16)
            let mut r = i64::from(w(rn) as i32) * half(w(rm), m_top);
            if let Some(a) = ra {
                r += i64::from(w(a) as i32) << 16;
            }
            let val = (r >> 16) as u32;
            let q = ra.is_some() && (r >> 16) != i64::from(val as i32);
            (u128::from(val), u128::from(q))
        }
        Op::MulHalfLong {
            n_top,
            m_top,
            rn,
            rm,
            acc,
        } => one(v(acc).wrapping_add((half(w(rn), n_top) * half(w(rm), m_top)) as u64)),
        Op::MulDual {
            sub,
            swap,
            rn,
            rm,
            ra,
        } => {
            let s = dual(sub, swap, w(rn), w(rm)) + ra.map_or(0, |a| i64::from(w(a) as i32));
            (u128::from(s as u32), u128::from(s != i64::from(s as i32)))
        }
        Op::MulDualLong {
            sub,
            swap,
            rn,
            rm,
            acc,
        } => one(v(acc).wrapping_add(dual(sub, swap, w(rn), w(rm)) as u64)),
        Op::MulHigh {
            sub,
            round,
            rn,
            rm,
            ra,
        } => {
            let p = i128::from(w(rn) as i32) * i128::from(w(rm) as i32);
            let a = ra.map_or(0, |a| i128::from(w(a) as i32) << 32);
            let mut r = if sub { a - p } else { a + p };
            if round {
                r += 0x8000_0000;
            }
            one(u64::from((r >> 32) as u32))
        }
        Op::Umaal { rn, rm, lo, hi } => {
            one(u64::from(w(rn)) * u64::from(w(rm)) + u64::from(w(lo)) + u64::from(w(hi)))
        }
        Op::Crc32 {
            size,
            castagnoli,
            acc,
            value,
        } => one(u64::from(crc32(w(acc), w(value), size.bytes(), castagnoli))),
        Op::Load { size, signed, addr } => {
            let x = load(mem, w(addr), size.bytes())?;
            one(if signed { sign(x, size.bytes()) } else { x })
        }
        Op::LoadAcq { size, addr } => {
            let (a, n) = (w(addr), size.bytes());
            aligned(a, n)?;
            let mut buf = [0u8; 8];
            mem.read_acquire(a, &mut buf[..n as usize])?;
            one(u64::from_le_bytes(buf))
        }
        Op::Store { size, addr, value } => {
            mem.write(w(addr), &v(value).to_le_bytes()[..size.bytes() as usize])?;
            (0, 0)
        }
        Op::StoreRel { size, addr, value } => {
            let (a, n) = (w(addr), size.bytes());
            aligned(a, n)?;
            mem.write_release(a, &v(value).to_le_bytes()[..n as usize])?;
            (0, 0)
        }
        Op::LoadPair64(addr) => one(load(mem, w(addr), 8)?),
        Op::StorePair64 { addr, value } => {
            mem.write(w(addr), &v(value).to_le_bytes())?;
            (0, 0)
        }
        Op::LoadExcl {
            size,
            addr,
            acquire,
        } => {
            let (a, n) = (w(addr), size.bytes());
            aligned(a, n)?;
            let x = if acquire {
                let mut buf = [0u8; 8];
                mem.read_acquire(a, &mut buf[..n as usize])?;
                u64::from_le_bytes(buf)
            } else {
                load(mem, a, n)?
            };
            state.excl_valid = 1;
            state.excl_size = n as u8;
            state.excl_addr = a;
            state.excl_val = x;
            one(x)
        }
        Op::StoreExcl {
            size,
            addr,
            value,
            release,
        } => {
            let (a, n) = (w(addr), size.bytes());
            aligned(a, n)?;
            let open =
                state.excl_valid != 0 && state.excl_addr == a && u32::from(state.excl_size) == n;
            state.excl_valid = 0;
            let stored = open && mem.compare_exchange(a, n, state.excl_val, v(value), release)?;
            one(u64::from(!stored))
        }
        Op::ClearExcl => {
            state.excl_valid = 0;
            (0, 0)
        }
        Op::Barrier { .. } => {
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            (0, 0)
        }
        Op::GetTpidr { ro } => one(u64::from(if ro { state.tpidruro } else { state.tpidrurw })),
        Op::SetTpidrurw(x) => {
            state.tpidrurw = w(x);
            (0, 0)
        }
        Op::GetS(n) => one(u64::from(state.s(usize::from(n)))),
        Op::SetS(n, x) => {
            state.set_s(usize::from(n), w(x));
            (0, 0)
        }
        Op::GetD(n) => one(state.d(usize::from(n))),
        Op::SetD(n, x) => {
            state.set_d(usize::from(n), v(x));
            (0, 0)
        }
        // an f32 is held in the low 32 bits, as an i32 is
        Op::Bitcast(x) => one(v(x)),
        Op::GetFpscr => one(u64::from(state.fpscr)),
        Op::SetFpscr(x) => {
            state.fpscr = w(x) & FPSCR_MASK;
            (0, 0)
        }
        Op::SetFpscrNzcv(x) => {
            state.fpscr = (state.fpscr & 0x0FFF_FFFF) | (w(x) & 0xF000_0000);
            (0, 0)
        }
        Op::GetV { q, n } => {
            let n = usize::from(n);
            (
                if q {
                    state.q(n / 2)
                } else {
                    u128::from(state.d(n))
                },
                0,
            )
        }
        Op::SetV { q, n, value } => {
            let n = usize::from(n);
            if q {
                state.set_q(n / 2, vq(value));
            } else {
                state.set_d(n, v(value));
            }
            (0, 0)
        }
        Op::ConstV { bits, .. } => (bits, 0),
        Op::VGetLane { size, index, vec } => {
            one(neon::get(vq(vec), u32::from(size), u32::from(index)))
        }
        Op::VSetLane {
            size,
            index,
            vec,
            value,
        } => (
            neon::put(vq(vec), u32::from(size), u32::from(index), vq(value)),
            0,
        ),
        Op::VDup { q, size, value } => {
            let r = neon::dup(v(value), u32::from(size));
            (if q { r } else { r & u128::from(u64::MAX) }, 0)
        }
        Op::Neon {
            op,
            elem,
            form,
            a,
            b,
            acc,
        } => {
            let get = |x: Option<Value>| x.map_or(0, vq);
            // `verify` refuses an operation `eval` does not hold
            let r = neon::eval(op, elem, form, vq(a), get(b), get(acc), &mut state.fpscr);
            (r.unwrap_or_default(), 0)
        }
        Op::VExt { q, imm4, n, m } => (neon::ext_bytes(vq(n), vq(m), u32::from(imm4), q), 0),
        Op::VTbl {
            len,
            table,
            index,
            dst,
        } => {
            let t: Vec<u64> = table[..usize::from(len)].iter().map(|&x| v(x)).collect();
            one(neon::table_lookup(&t, v(index), dst.map(v)))
        }
        Op::CheckAlign { bytes, addr } => {
            aligned(w(addr), u32::from(bytes))?;
            (0, 0)
        }
        Op::CheckEndian {
            value,
            info,
            resume,
            resume_it,
        } => {
            if w(value) & 1 << 9 != 0 {
                return Err(Stop::Halt {
                    reason: HaltReason::Undefined,
                    info,
                    resume,
                    resume_it,
                });
            }
            (0, 0)
        }
        Op::FUn {
            op: op @ (FUnOp::Abs | FUnOp::Neg),
            size,
            value,
        } => {
            let sign = match size {
                FpSize::F32 => 1u64 << 31,
                FpSize::F64 => 1 << 63,
            };
            one(if op == FUnOp::Abs {
                v(value) & !sign
            } else {
                v(value) ^ sign
            })
        }
        Op::FBin { .. }
        | Op::FUn { .. }
        | Op::FMulAdd { .. }
        | Op::FCmp { .. }
        | Op::FCvt { .. }
        | Op::FRint { .. }
        | Op::FToFixed { .. }
        | Op::FixedToF { .. }
        | Op::FToHalf { .. }
        | Op::HalfToF { .. } => {
            let mut fp = Fp::new(state.fpscr);
            let r = fp_op(&mut fp, inst.op, &v);
            state.fpscr |= fp.flags;
            one(r)
        }
        Op::ReadCounter { .. } => {
            // (host × scale) >> 32, then minus the offset (arm32.md §4.7)
            let host = mem.host_ticks();
            let scaled = ((u128::from(host) * u128::from(state.cnt_scale)) >> 32) as u64;
            one(scaled.wrapping_sub(state.cnt_offset))
        }
    };
    if let Some(&x) = inst.results.first() {
        vals[x.0 as usize] = r0;
    }
    if let Some(&x) = inst.results.get(1) {
        vals[x.0 as usize] = r1;
    }
    Ok(())
}

const fn format(size: FpSize) -> Format {
    match size {
        FpSize::F32 => Format::F32,
        FpSize::F64 => Format::F64,
    }
}

const fn rounding(fp: &Fp, r: FpRounding) -> Rounding {
    match r {
        FpRounding::Fpscr => fp.mode(),
        FpRounding::Zero => Rounding::Zero,
        FpRounding::TiesAway => Rounding::TiesAway,
        FpRounding::TiesEven => Rounding::TiesEven,
        FpRounding::PlusInf => Rounding::PlusInf,
        FpRounding::MinusInf => Rounding::MinusInf,
    }
}

/// The FP ops that round or raise flags, through [`crate::fp`].
fn fp_op(fp: &mut Fp, op: Op, v: &dyn Fn(Value) -> u64) -> u64 {
    let other = |s| match s {
        FpSize::F32 => FpSize::F64,
        FpSize::F64 => FpSize::F32,
    };
    match op {
        Op::FBin { op, size, a, b } => {
            let (f, a, b) = (format(size), v(a), v(b));
            match op {
                FBinOp::Add => fp.add(f, a, b, false),
                FBinOp::Sub => fp.add(f, a, b, true),
                FBinOp::Mul => fp.mul(f, a, b),
                FBinOp::Div => fp.div(f, a, b),
                FBinOp::MaxNm => fp.max_min_num(f, a, b, true),
                FBinOp::MinNm => fp.max_min_num(f, a, b, false),
            }
        }
        Op::FUn { size, value, .. } => fp.sqrt(format(size), v(value)),
        Op::FMulAdd { size, addend, a, b } => fp.mul_add(format(size), v(addend), v(a), v(b)),
        Op::FCmp {
            size,
            signalling,
            a,
            b,
        } => u64::from(fp.compare(format(size), v(a), v(b), signalling)),
        Op::FCvt { to, value } => fp.convert(format(other(to)), format(to), v(value)),
        Op::FRint {
            size,
            rounding: r,
            exact,
            value,
        } => {
            let r = rounding(fp, r);
            fp.round_int(format(size), v(value), r, exact)
        }
        Op::FToFixed {
            from,
            signed,
            bits,
            frac,
            rounding: r,
            value,
        } => {
            let r = rounding(fp, r);
            u64::from(fp.to_fixed(
                format(from),
                v(value),
                signed,
                u32::from(bits),
                u32::from(frac),
                r,
            ))
        }
        Op::FixedToF {
            to,
            signed,
            bits,
            frac,
            rounding: mode,
            value,
        } => {
            let r = rounding(fp, mode);
            fp.from_fixed(
                format(to),
                v(value) as u32,
                signed,
                u32::from(bits),
                u32::from(frac),
                r,
            )
        }
        Op::FToHalf { from, value } => fp.convert(format(from), Format::F16, v(value)),
        Op::HalfToF { to, value } => fp.convert(Format::F16, format(to), v(value) & 0xFFFF),
        _ => unreachable!("not an FP op: {op:?}"),
    }
}

const fn mask(width: u32) -> u32 {
    if width >= 32 {
        u32::MAX
    } else {
        (1 << width) - 1
    }
}

fn load(mem: &mut dyn GuestMemory, addr: u32, n: u32) -> Result<u64, MemFault> {
    let mut buf = [0u8; 8];
    mem.read(addr, &mut buf[..n as usize])?;
    Ok(u64::from_le_bytes(buf))
}

fn sign(x: u64, n: u32) -> u64 {
    u64::from(match n {
        1 => x as u8 as i8 as i32 as u32,
        2 => x as u16 as i16 as i32 as u32,
        _ => x as u32,
    })
}

/// Exclusives keep their alignment faults (arm32.md §4.5).
fn aligned(addr: u32, n: u32) -> Result<(), MemFault> {
    if addr % n == 0 {
        Ok(())
    } else {
        Err(MemFault { addr })
    }
}

fn unary(op: UnOp, x: u32) -> u32 {
    match op {
        UnOp::Not => !x,
        UnOp::Clz => x.leading_zeros(),
        UnOp::Rbit => x.reverse_bits(),
        UnOp::Rev => x.swap_bytes(),
        UnOp::Rev16 => ((x & 0x00FF_00FF) << 8) | ((x >> 8) & 0x00FF_00FF),
        UnOp::Revsh => (x as u16).swap_bytes() as i16 as i32 as u32,
    }
}

fn binary(op: BinOp, x: u32, y: u32) -> u32 {
    match op {
        BinOp::Add => x.wrapping_add(y),
        BinOp::Sub => x.wrapping_sub(y),
        BinOp::And => x & y,
        BinOp::Orr => x | y,
        BinOp::Eor => x ^ y,
        BinOp::Bic => x & !y,
        BinOp::Orn => x | !y,
        BinOp::Mul => x.wrapping_mul(y),
        // division by 0 gives 0, INT_MIN / -1 gives INT_MIN (arm32.md §4.2)
        BinOp::UDiv => x.checked_div(y).unwrap_or(0),
        BinOp::SDiv => {
            if y == 0 {
                0
            } else {
                (x as i32).wrapping_div(y as i32) as u32
            }
        }
    }
}

/// ARM `AddWithCarry`: the result and N, Z, C, V in bits 31:28.
pub fn add_with_carry(x: u32, y: u32, c: bool) -> (u32, u32) {
    let wide = u64::from(x) + u64::from(y) + u64::from(c);
    let r = wide as u32;
    let n = r >> 31;
    let z = u32::from(r == 0);
    let carry = (wide >> 32) as u32;
    let v = ((x ^ r) & (y ^ r)) >> 31;
    (r, (n << 31) | (z << 30) | (carry << 29) | (v << 28))
}

/// ARM `Shift_C` by `amount` (any value; 0 keeps the value and the carry).
pub fn shift_c(kind: ShiftKind, amount: u32, x: u32, c: bool) -> (u32, bool) {
    if amount == 0 {
        return (x, c);
    }
    let a = amount;
    match kind {
        ShiftKind::Lsl => match a {
            1..=31 => (x << a, (x >> (32 - a)) & 1 != 0),
            32 => (0, x & 1 != 0),
            _ => (0, false),
        },
        ShiftKind::Lsr => match a {
            1..=31 => (x >> a, (x >> (a - 1)) & 1 != 0),
            32 => (0, x >> 31 != 0),
            _ => (0, false),
        },
        ShiftKind::Asr => {
            if a >= 32 {
                (((x as i32) >> 31) as u32, x >> 31 != 0)
            } else {
                (((x as i32) >> a) as u32, (x >> (a - 1)) & 1 != 0)
            }
        }
        ShiftKind::Ror => {
            let r = x.rotate_right(a % 32);
            (r, r >> 31 != 0)
        }
    }
}

/// `DecodeImmShift` then `Shift_C`: `LSR #0` and `ASR #0` shift by 32, `ROR #0` is `RRX`.
pub fn shift_imm(kind: ShiftKind, imm5: u8, x: u32, c: bool) -> (u32, bool) {
    match (kind, imm5) {
        (ShiftKind::Ror, 0) => ((u32::from(c) << 31) | (x >> 1), x & 1 != 0),
        (ShiftKind::Lsr | ShiftKind::Asr, 0) => shift_c(kind, 32, x, c),
        (kind, n) => shift_c(kind, u32::from(n), x, c),
    }
}

/// ARM `SignedSatQ` to `n` bits (1-32).
fn sat_s(x: i64, n: u8) -> (i64, bool) {
    let max = (1i64 << (n - 1)) - 1;
    let min = -(1i64 << (n - 1));
    if x > max {
        (max, true)
    } else if x < min {
        (min, true)
    } else {
        (x, false)
    }
}

/// ARM `UnsignedSatQ` to `n` bits (0-31).
fn sat_u(x: i64, n: u8) -> (i64, bool) {
    let max = (1i64 << n) - 1;
    if x > max {
        (max, true)
    } else if x < 0 {
        (0, true)
    } else {
        (x, false)
    }
}

/// A signed halfword of `x`.
fn half(x: u32, top: bool) -> i64 {
    i64::from((if top { x >> 16 } else { x }) as u16 as i16)
}

/// `SMUAD`/`SMUSD` before the accumulate: low product ± high product.
fn dual(sub: bool, swap: bool, n: u32, m: u32) -> i64 {
    let m = if swap { m.rotate_right(16) } else { m };
    let (p1, p2) = (
        half(n, false) * half(m, false),
        half(n, true) * half(m, true),
    );
    if sub { p1 - p2 } else { p1 + p2 }
}

/// The parallel additions and subtractions: the result and GE in `qge` bits 19:16 (0 for the kinds without GE).
fn parallel(op: ParOp, kind: ParKind, n: u32, m: u32) -> (u32, u32) {
    let signed = matches!(kind, ParKind::S | ParKind::Q | ParKind::Sh);
    let (bits, lanes) = match op {
        ParOp::Add8 | ParOp::Sub8 => (8u32, 4u32),
        _ => (16, 2),
    };
    let lane = |x: u32, i: u32| -> i64 {
        let raw = (x >> (bits * i)) & mask(bits);
        if signed {
            if bits == 8 {
                i64::from(raw as u8 as i8)
            } else {
                i64::from(raw as u16 as i16)
            }
        } else {
            i64::from(raw)
        }
    };
    let mut out = 0u32;
    let mut ge = 0u32;
    for i in 0..lanes {
        // (operand of m, add?) per lane
        let (j, add) = match op {
            ParOp::Add16 | ParOp::Add8 => (i, true),
            ParOp::Sub16 | ParOp::Sub8 => (i, false),
            ParOp::Asx => (1 - i, i == 1),
            ParOp::Sax => (1 - i, i == 0),
        };
        let (a, b) = (lane(n, i), lane(m, j));
        let r = if add { a + b } else { a - b };
        let value = match kind {
            ParKind::S | ParKind::U => r,
            ParKind::Q => sat_s(r, bits as u8).0,
            ParKind::Uq => sat_u(r, bits as u8).0,
            ParKind::Sh | ParKind::Uh => r >> 1,
        };
        out |= ((value as u32) & mask(bits)) << (bits * i);
        let set = match kind {
            ParKind::S => r >= 0,
            ParKind::U if add => r >= 1 << bits,
            ParKind::U => r >= 0,
            _ => false,
        };
        if set {
            ge |= if bits == 8 { 1 << i } else { 0b11 << (2 * i) };
        }
    }
    (out, ge << 16)
}

/// CRC-32 (`CRC32*`, polynomial 0x04C11DB7) or CRC-32C (0x1EDC6F41), bit-reflected, over the low `n` bytes.
fn crc32(acc: u32, value: u32, n: u32, castagnoli: bool) -> u32 {
    let poly = if castagnoli { 0x82F6_3B78 } else { 0xEDB8_8320 };
    let mut crc = acc;
    for i in 0..n {
        crc ^= (value >> (8 * i)) & 0xFF;
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 != 0 { poly } else { 0 };
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fault puts back the architectural part and keeps the runtime part, `halt_req` included.
    #[test]
    fn a_fault_restores_only_the_architectural_part() {
        let mut before = GuestState::new();
        before.r[3] = 0x33;
        before.v[15][1] = 0x55;
        before.excl_valid = 1;
        let mut state = before.clone();
        state.r[3] = 0x44;
        state.v[15][1] = 0x66;
        state.excl_valid = 0;
        state.halt_req = 1;
        state.ring_index = 0x18;
        state.host_fpcr = 0x7;
        restore_arch(&mut state, &before);
        assert_eq!(
            (state.r[3], state.v[15][1], state.excl_valid),
            (0x33, 0x55, 1)
        );
        assert_eq!(
            (state.halt_req, state.ring_index, state.host_fpcr),
            (1, 0x18, 0x7)
        );
    }
}
