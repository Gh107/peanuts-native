// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The cheat VM: Atmosphère's cheat codes decoded and run (`host_os/cheats.rs` keeps the files, the list of cheats, the regions and
//! every access to the game's memory). What each opcode does on a Switch, and where this host differs on purpose:
//! `peanuts-docs/reference/cheats.md`.
//!
//! - A pass ([`pn_hz_cheat_pass_begin`]) resets the registers and the saved values once; all cheats of the pass share them.
//!   Each cheat is a program of its own: the conditional depth and the loop tops start again for it, so an open block does not
//!   swallow the next cheat, and a loop end without its start jumps to word 0 of its own cheat.
//! - One decoder gives the verdict at load ([`pn_hz_cheat_check`]) and the instructions of the run, so both see the same words.
//! - A read that fails leaves its register as it was and compares as 0, a write that fails is lost: the host counts them, and
//!   the cheat goes on, as on a Switch.
//! - Float results are the FPU's own, under the FPCR of the thread that runs the pass.

use std::ffi::{c_char, c_void};
use std::fmt::Write;

/// The instructions one cheat may run in a pass (the reference has no limit; a runaway loop must not stall a frame).
pub const PN_CHEAT_STEP_CAP: u32 = 4_000_000;

/// The state the cheats of a game share. Zeroes are a new one.
#[repr(C)]
pub struct PnCheatVm {
    /// The registers and the saved values (C1, C2): reset once per pass.
    pub reg: [u64; 16],
    pub saved: [u64; 16],
    /// The static registers (C3): kept across passes, cleared by the host when it loads a file.
    pub statics: [u64; 256],
    /// The loop tops, word indexes into the cheat that runs.
    pub loop_top: [u64; 16],
    /// The keys held in this pass, and at the end of the last pass that ran a cheat (C4 without auto-repeat).
    pub held: u64,
    pub held_before: u64,
}

/// The game's memory as the host gives it to one cheat. The calls come from inside [`pn_hz_cheat_run`] and must leave its
/// [`PnCheatVm`] and the cheat's words alone.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnCheatHost {
    /// Passed to every call.
    pub cheat: *mut c_void,
    /// The base of memory region `m` (0 main, 1 heap, 2 alias, 3 aslr, 4 absolute, 5..15 main), or false: it has none yet, and
    /// the cheat waits for the next pass.
    pub region: unsafe extern "C" fn(cheat: *mut c_void, m: u32, base: *mut u64) -> bool,
    /// The `len` bytes (1, 2, 4 or 8) at `addr`, zero-extended, or false.
    pub read: unsafe extern "C" fn(cheat: *mut c_void, addr: u64, len: u32, out: *mut u64) -> bool,
    /// The low `len` bytes of `val` to `addr`.
    pub write: unsafe extern "C" fn(cheat: *mut c_void, addr: u64, len: u32, val: u64),
}

/// The instruction that cannot run here: its word, and why ("unsupported opcode FFF", "truncated", ...).
#[repr(C)]
#[derive(Default)]
pub struct PnCheatFault {
    pub word: u32,
    pub why: [c_char; 32],
}

/// How a cheat's run ended.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnCheatEnd {
    Done,
    /// It names a region that has no base yet.
    Waits,
    /// Over [`PN_CHEAT_STEP_CAP`] instructions.
    Runaway,
    /// An else outside any conditional (the reference aborts there).
    LoneElse,
    /// The fault is an instruction it reached.
    BadWord,
    /// The fault lies in a block it skipped.
    BadSkip,
}

// ---------- decode ----------

/// 1, 2, 4 or 8 bytes.
#[derive(Clone, Copy)]
struct Width(u32);

impl Width {
    fn new(nibble: u32) -> Result<Self, Bad> {
        match nibble {
            1 | 2 | 4 | 8 => Ok(Self(nibble)),
            _ => Err(Bad::Width),
        }
    }

    fn mask(self) -> u64 {
        u64::MAX >> (64 - 8 * self.0)
    }
}

/// The sum of a region's base, up to two registers and an offset.
#[derive(Clone, Copy, Default)]
struct Address {
    region: Option<u32>,
    regs: [Option<usize>; 2],
    rel: u64,
}

#[derive(Clone, Copy)]
enum Operand {
    Memory(Address),
    Value(u64),
    Reg(usize),
}

/// The operation of C1 and C2 between a register and a saved value.
#[derive(Clone, Copy)]
enum Keep {
    Restore,
    Save,
    ClearSaved,
    ClearReg,
}

impl Keep {
    fn new(nibble: u32) -> Self {
        match nibble {
            1 => Self::Save,
            2 => Self::ClearSaved,
            3 => Self::ClearReg,
            _ => Self::Restore, // 0, and the reference's default
        }
    }
}

/// `r`, `s` and `x` are register numbers.
#[derive(Clone, Copy)]
enum Ins {
    /// 0, 6 and A: the value to the address, then the width is added to register `step`.
    Store {
        width: Width,
        to: Address,
        val: Operand,
        step: Option<usize>,
    },
    /// 1 and C0: `got` compared with `want`.
    If {
        width: Width,
        cond: u32,
        got: Operand,
        want: Operand,
    },
    /// 8 and C4: every key of the mask held; without `repeat`, only on the pass where they became held.
    IfKeys {
        mask: u64,
        repeat: bool,
    },
    /// 2.
    Else,
    End,
    /// 3.
    LoopStart {
        r: usize,
        count: u64,
    },
    LoopEnd {
        r: usize,
    },
    /// 4.
    Set {
        r: usize,
        val: u64,
    },
    /// 5.
    Load {
        width: Width,
        r: usize,
        from: Address,
    },
    /// 7 and 9: register `r` = register `s` `op` the operand.
    Math {
        width: Width,
        op: u32,
        r: usize,
        s: usize,
        by: Operand,
    },
    /// C1: `to` and `from` are a register and a saved value, or the other way round.
    KeepOne {
        op: Keep,
        to: usize,
        from: usize,
    },
    /// C2: every register of the mask with its own saved value.
    KeepMask {
        op: Keep,
        mask: u32,
    },
    /// C3.
    Static {
        r: usize,
        at: usize,
    },
}

impl Ins {
    fn opens_block(&self) -> bool {
        matches!(self, Self::If { .. } | Self::IfKeys { .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bad {
    Truncated,
    Width,
    Condition,
    Operand,
    Arithmetic,
    Opcode(u32),
}

/// The opcode: one nibble, two from C on, three from F0 on.
fn opcode(w: u32) -> u32 {
    match w >> 28 {
        op @ 0..0xc => op,
        0xf => w >> 20,
        _ => w >> 24,
    }
}

/// Nibble `i` of the word, from its left end.
fn nibble(w: u32, i: u32) -> u32 {
    w >> (28 - 4 * i) & 0xf
}

fn reg(w: u32, i: u32) -> usize {
    nibble(w, i) as usize
}

/// The instruction at the start of `p`, and its length in words. The fields are the reference's (`DecodeNextOpcode`); the letters
/// are those of `cheats.md`.
fn decode(p: &[u32]) -> Result<(Ins, usize), Bad> {
    let word = |i: usize| p.get(i).copied().ok_or(Bad::Truncated);
    let pair = |i: usize| Ok((u64::from(word(i)?) << 32) | u64::from(word(i + 1)?));
    // an immediate at word `i`: one word, or two for 8 bytes, the high one first; with the instruction's length
    let value = |i: usize, width: Width| {
        if width.0 == 8 {
            Ok((pair(i)?, i + 2))
        } else {
            Ok((u64::from(word(i)?), i + 1))
        }
    };
    let w = word(0)?;
    // the offset in word 1, with its high bits at the end of word 0
    let rel = |high: u32| Ok((u64::from(w & high) << 32) | u64::from(word(1)?));
    let op = opcode(w);
    Ok(match op {
        // 0TMR00AA AAAAAAAA V..: register R is always added
        0 => {
            let width = Width::new(nibble(w, 1))?;
            let to = Address {
                region: Some(nibble(w, 2)),
                regs: [Some(reg(w, 3)), None],
                rel: rel(0xff)?,
            };
            let (val, len) = value(2, width)?;
            let ins = Ins::Store {
                width,
                to,
                val: Operand::Value(val),
                step: None,
            };
            (ins, len)
        }
        // 1TMCXrAA AAAAAAAA V..: X adds register r
        1 => {
            let width = Width::new(nibble(w, 1))?;
            let cond = condition(nibble(w, 3))?;
            let got = Operand::Memory(Address {
                region: Some(nibble(w, 2)),
                regs: [(nibble(w, 4) != 0).then_some(reg(w, 5)), None],
                rel: rel(0xff)?,
            });
            let (val, len) = value(2, width)?;
            let ins = Ins::If {
                width,
                cond,
                got,
                want: Operand::Value(val),
            };
            (ins, len)
        }
        // 2X000000: an else for X = 1
        2 if nibble(w, 1) == 1 => (Ins::Else, 1),
        2 => (Ins::End, 1),
        // 300R0000 V, 310R0000: any X but 0 ends the loop
        3 if nibble(w, 1) != 0 => (Ins::LoopEnd { r: reg(w, 3) }, 1),
        3 => {
            let count = word(1)?.into();
            (
                Ins::LoopStart {
                    r: reg(w, 3),
                    count,
                },
                2,
            )
        }
        // 400R0000 V V
        4 => {
            let val = pair(1)?;
            (Ins::Set { r: reg(w, 3), val }, 3)
        }
        // 5TMRISAA AAAAAAAA: I = 0 region M, 1 register R, 2 register S, 3 region M + register S
        5 => {
            let width = Width::new(nibble(w, 1))?;
            let (m, r, s) = (nibble(w, 2), reg(w, 3), reg(w, 5));
            let (region, base) = match nibble(w, 4) {
                0 => (Some(m), None),
                1 => (None, Some(r)),
                2 => (None, Some(s)),
                3 => (Some(m), Some(s)),
                _ => return Err(Bad::Operand),
            };
            let from = Address {
                region,
                regs: [base, None],
                rel: rel(0xff)?,
            };
            (Ins::Load { width, r, from }, 2)
        }
        // 6T0RIor0 V V: I steps register R, o adds register r
        6 => {
            let width = Width::new(nibble(w, 1))?;
            let r = reg(w, 3);
            let ins = Ins::Store {
                width,
                to: Address {
                    regs: [Some(r), (nibble(w, 5) != 0).then_some(reg(w, 6))],
                    ..Address::default()
                },
                val: Operand::Value(pair(1)?),
                step: (nibble(w, 4) != 0).then_some(r),
            };
            (ins, 3)
        }
        // 7T0RC000 V: the whole word goes into the operation, only the result is cut to T bytes
        7 => {
            let width = Width::new(nibble(w, 1))?;
            let op = nibble(w, 4);
            if op > 4 {
                return Err(Bad::Arithmetic);
            }
            let r = reg(w, 3);
            let by = Operand::Value(word(1)?.into());
            let ins = Ins::Math {
                width,
                op,
                r,
                s: r,
                by,
            };
            (ins, 2)
        }
        // 8kkkkkkk
        8 => {
            let mask = u64::from(w & 0x0fff_ffff);
            (Ins::IfKeys { mask, repeat: true }, 1)
        }
        // 9TCRSIs0 (V..): I = 0 register s, else a value of T bytes
        9 => {
            let width = Width::new(nibble(w, 1))?;
            let (by, len) = if nibble(w, 5) == 0 {
                (Operand::Reg(reg(w, 6)), 1)
            } else {
                let (val, len) = value(1, width)?;
                (Operand::Value(val & width.mask()), len)
            };
            let ins = Ins::Math {
                width,
                op: nibble(w, 2),
                r: reg(w, 3),
                s: reg(w, 4),
                by,
            };
            (ins, len)
        }
        // ATSRIOxa (aaaaaaaa): O = 0 R, 1 R + x, 2 R + a, 3 region x + R, 4 region x + a, 5 region x + R + a
        0xa => {
            let width = Width::new(nibble(w, 1))?;
            let (r, x, m) = (reg(w, 3), reg(w, 6), Some(nibble(w, 6)));
            let (region, regs, far) = match nibble(w, 5) {
                0 => (None, [Some(r), None], false),
                1 => (None, [Some(r), Some(x)], false),
                2 => (None, [Some(r), None], true),
                3 => (m, [Some(r), None], false),
                4 => (m, [None, None], true),
                5 => (m, [Some(r), None], true),
                _ => return Err(Bad::Operand),
            };
            let to = Address {
                region,
                regs,
                rel: if far { rel(0xf)? } else { 0 },
            };
            let ins = Ins::Store {
                width,
                to,
                val: Operand::Reg(reg(w, 2)),
                step: (nibble(w, 4) != 0).then_some(r),
            };
            (ins, 1 + usize::from(far))
        }
        // C0TcSXMa ..: X = 0 region M + a, 1 region M + r, 2 R + a, 3 R + r, 4 a value, 5 another register
        0xc0 => {
            let width = Width::new(nibble(w, 2))?;
            let cond = condition(nibble(w, 3))?;
            let (m, r, x) = (Some(nibble(w, 6)), Some(reg(w, 6)), Some(reg(w, 7)));
            let memory = |region, regs, rel| Operand::Memory(Address { region, regs, rel });
            let (want, len) = match nibble(w, 5) {
                0 => (memory(m, [None, None], rel(0xf)?), 2),
                1 => (memory(m, [x, None], 0), 1),
                2 => (memory(None, [r, None], rel(0xf)?), 2),
                3 => (memory(None, [r, x], 0), 1),
                4 => {
                    let (val, len) = value(1, width)?;
                    (Operand::Value(val), len)
                }
                5 => (Operand::Reg(reg(w, 6)), 1),
                _ => return Err(Bad::Operand),
            };
            let ins = Ins::If {
                width,
                cond,
                got: Operand::Reg(reg(w, 4)),
                want,
            };
            (ins, len)
        }
        // C10D0Sx0
        0xc1 => {
            let ins = Ins::KeepOne {
                op: Keep::new(nibble(w, 6)),
                to: reg(w, 3),
                from: reg(w, 5),
            };
            (ins, 1)
        }
        // C2x0XXXX
        0xc2 => {
            let op = Keep::new(nibble(w, 2));
            let mask = w & 0xffff;
            (Ins::KeepMask { op, mask }, 1)
        }
        // C3000XXx
        0xc3 => {
            let at = (w >> 4 & 0xff) as usize;
            (Ins::Static { r: reg(w, 7), at }, 1)
        }
        // C4r00000 k k
        0xc4 => {
            let mask = pair(1)?;
            let repeat = nibble(w, 2) != 0;
            (Ins::IfKeys { mask, repeat }, 3)
        }
        // B, C5 to EF, pause, resume and the debug log
        _ => return Err(Bad::Opcode(op)),
    })
}

/// Only the six comparisons run.
fn condition(c: u32) -> Result<u32, Bad> {
    if (1..=6).contains(&c) {
        Ok(c)
    } else {
        Err(Bad::Condition)
    }
}

struct Text<'a>(&'a mut [c_char], usize);

impl Write for Text<'_> {
    /// Leaves room for the NUL.
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        for b in s.bytes() {
            if self.1 + 1 < self.0.len() {
                self.0[self.1] = b as c_char;
                self.1 += 1;
            }
        }
        Ok(())
    }
}

impl PnCheatFault {
    fn set(&mut self, word: usize, bad: Bad) {
        self.word = word as u32;
        self.why = [0; 32];
        let mut t = Text(&mut self.why, 0);
        let _ = match bad {
            Bad::Truncated => t.write_str("truncated"),
            Bad::Width => t.write_str("width"),
            Bad::Condition => t.write_str("condition"),
            Bad::Operand => t.write_str("operand"),
            Bad::Arithmetic => t.write_str("arithmetic"),
            Bad::Opcode(op) => write!(t, "unsupported opcode {op:X}"),
        };
    }
}

// ---------- the run ----------

pub(crate) trait Memory {
    fn region(&mut self, m: u32) -> Option<u64>;
    fn read(&mut self, addr: u64, len: u32) -> Option<u64>;
    fn write(&mut self, addr: u64, len: u32, val: u64);
}

impl Memory for PnCheatHost {
    fn region(&mut self, m: u32) -> Option<u64> {
        let mut base = 0;
        // SAFETY: the host's calls take its own `cheat` (`pn_hz_cheat_run`'s contract).
        unsafe { (self.region)(self.cheat, m, &mut base) }.then_some(base)
    }

    fn read(&mut self, addr: u64, len: u32) -> Option<u64> {
        let mut v = 0;
        // SAFETY: as above.
        unsafe { (self.read)(self.cheat, addr, len, &mut v) }.then_some(v)
    }

    fn write(&mut self, addr: u64, len: u32, val: u64) {
        // SAFETY: as above.
        unsafe { (self.write)(self.cheat, addr, len, val) }
    }
}

/// The comparisons are unsigned.
fn met(cond: u32, got: u64, want: u64) -> bool {
    match cond {
        1 => got > want,
        2 => got >= want,
        3 => got < want,
        4 => got <= want,
        5 => got == want,
        _ => got != want,
    }
}

/// Opcode 7's operations are the first five of opcode 9. Shift counts are taken modulo 64, as the Switch's LSLV and LSRV do.
fn math(op: u32, width: Width, a: u64, b: u64) -> u64 {
    match op {
        0 => a.wrapping_add(b),
        1 => a.wrapping_sub(b),
        2 => a.wrapping_mul(b),
        3 => a.wrapping_shl(b as u32),
        4 => a.wrapping_shr(b as u32),
        5 => a & b,
        6 => a | b,
        7 => !a,
        8 => a ^ b,
        9 => a,
        10..=13 => float_math(op, width, a, b),
        _ => 0, // the reference defines none and stores 0
    }
}

/// Single precision on the low 4 bytes, double on 8; no other width has a float.
fn float_math(op: u32, width: Width, a: u64, b: u64) -> u64 {
    macro_rules! on {
        ($a:expr, $b:expr) => {{
            let (a, b) = ($a, $b);
            match op {
                10 => a + b,
                11 => a - b,
                12 => a * b,
                _ => a / b,
            }
            .to_bits()
        }};
    }
    match width.0 {
        4 => on!(f32::from_bits(a as u32), f32::from_bits(b as u32)).into(),
        8 => on!(f64::from_bits(a), f64::from_bits(b)),
        _ => 0,
    }
}

/// From word `at`, inside `depth` conditionals, to behind the end of the innermost; `to_else`: or to behind its else. The words may
/// run out first. Returns the word and the depth there, or the word that does not decode.
fn skip(
    ins: &[u32],
    mut at: usize,
    depth: usize,
    to_else: bool,
) -> Result<(usize, usize), (usize, Bad)> {
    let mut open = 1;
    while open > 0 && at < ins.len() {
        let (i, len) = decode(&ins[at..]).map_err(|bad| (at, bad))?;
        at += len;
        match i {
            Ins::End => open -= 1,
            Ins::Else if to_else && open == 1 => break,
            _ if i.opens_block() => open += 1,
            _ => {}
        }
    }
    Ok((at, depth - 1 + open))
}

impl Default for PnCheatVm {
    fn default() -> Self {
        Self {
            reg: [0; 16],
            saved: [0; 16],
            statics: [0; 256],
            loop_top: [0; 16],
            held: 0,
            held_before: 0,
        }
    }
}

impl PnCheatVm {
    /// `None`: the region has no base yet.
    fn address(&self, mem: &mut impl Memory, a: Address) -> Option<u64> {
        let base = match a.region {
            Some(m) => mem.region(m)?,
            None => 0,
        };
        let sum = a.regs.iter().flatten();
        let sum = sum.fold(base, |sum, &r| sum.wrapping_add(self.reg[r]));
        Some(sum.wrapping_add(a.rel))
    }

    /// Memory that cannot be read is 0.
    fn operand(&self, mem: &mut impl Memory, o: Operand, width: Width) -> Option<u64> {
        let v = match o {
            Operand::Memory(a) => {
                let at = self.address(mem, a)?;
                mem.read(at, width.0).unwrap_or(0)
            }
            Operand::Value(v) => v,
            Operand::Reg(r) => self.reg[r],
        };
        Some(v)
    }

    fn keep(&mut self, op: Keep, to: usize, from: usize) {
        match op {
            Keep::Restore => self.reg[to] = self.saved[from],
            Keep::Save => self.saved[to] = self.reg[from],
            Keep::ClearSaved => self.saved[to] = 0,
            Keep::ClearReg => self.reg[to] = 0,
        }
    }

    fn keys_met(&self, mask: u64, repeat: bool) -> bool {
        self.held & mask == mask && (repeat || self.held_before & mask != mask)
    }

    pub(crate) fn run(
        &mut self,
        mem: &mut impl Memory,
        ins: &[u32],
        fault: &mut PnCheatFault,
    ) -> PnCheatEnd {
        let (mut at, mut depth, mut steps) = (0, 0usize, 0);
        self.loop_top = [0; 16];
        // unwraps an address or operand, or ends the run: the cheat waits for its region
        macro_rules! ready {
            ($e:expr) => {
                match $e {
                    Some(v) => v,
                    None => return PnCheatEnd::Waits,
                }
            };
        }
        while at < ins.len() {
            steps += 1;
            if steps > PN_CHEAT_STEP_CAP {
                return PnCheatEnd::Runaway;
            }
            let (i, len) = match decode(&ins[at..]) {
                Ok(i) => i,
                Err(bad) => {
                    fault.set(at, bad);
                    return PnCheatEnd::BadWord;
                }
            };
            at += len;
            // a block to skip, and whether its else runs instead
            let mut skipped = None;
            match i {
                Ins::Store {
                    width,
                    to,
                    val,
                    step,
                } => {
                    let addr = ready!(self.address(mem, to));
                    let val = ready!(self.operand(mem, val, width));
                    mem.write(addr, width.0, val & width.mask());
                    if let Some(r) = step {
                        self.reg[r] = self.reg[r].wrapping_add(width.0.into());
                    }
                }
                Ins::If {
                    width,
                    cond,
                    got,
                    want,
                } => {
                    depth += 1;
                    let got = ready!(self.operand(mem, got, width)) & width.mask();
                    let want = ready!(self.operand(mem, want, width)) & width.mask();
                    skipped = (!met(cond, got, want)).then_some(true);
                }
                Ins::IfKeys { mask, repeat } => {
                    depth += 1;
                    skipped = (!self.keys_met(mask, repeat)).then_some(true);
                }
                Ins::Else if depth == 0 => return PnCheatEnd::LoneElse,
                Ins::Else => skipped = Some(false),
                Ins::End => depth = depth.saturating_sub(1),
                Ins::LoopStart { r, count } => {
                    self.reg[r] = count;
                    self.loop_top[r] = at as u64;
                }
                Ins::LoopEnd { r } => {
                    self.reg[r] = self.reg[r].wrapping_sub(1);
                    if self.reg[r] != 0 {
                        at = self.loop_top[r] as usize;
                    }
                }
                Ins::Set { r, val } => self.reg[r] = val,
                Ins::Load { width, r, from } => {
                    let addr = ready!(self.address(mem, from));
                    // the bytes above the width stay
                    if let Some(v) = mem.read(addr, width.0) {
                        self.reg[r] = (self.reg[r] & !width.mask()) | (v & width.mask());
                    }
                }
                Ins::Math {
                    width,
                    op,
                    r,
                    s,
                    by,
                } => {
                    let by = ready!(self.operand(mem, by, width));
                    self.reg[r] = math(op, width, self.reg[s], by) & width.mask();
                }
                Ins::KeepOne { op, to, from } => self.keep(op, to, from),
                Ins::KeepMask { op, mask } => {
                    for r in (0..16).filter(|r| mask >> r & 1 != 0) {
                        self.keep(op, r, r);
                    }
                }
                Ins::Static { r, at } if at < 0x80 => self.reg[r] = self.statics[at],
                Ins::Static { r, at } => self.statics[at] = self.reg[r],
            }
            if let Some(to_else) = skipped {
                match skip(ins, at, depth, to_else) {
                    Ok(there) => (at, depth) = there,
                    Err((word, bad)) => {
                        fault.set(word, bad);
                        return PnCheatEnd::BadSkip;
                    }
                }
            }
        }
        PnCheatEnd::Done
    }
}

// ---------- the C side ----------

/// A pass starts with `keys` held: every key conditional of the pass sees the same ones.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_cheat_pass_begin(vm: &mut PnCheatVm, keys: u64) {
    vm.held = keys;
    vm.reg = [0; 16];
    vm.saved = [0; 16];
}

/// A pass that ran a cheat ends (never a dry run): its keys are the last ones for the next.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_cheat_pass_end(vm: &mut PnCheatVm) {
    vm.held_before = vm.held;
}

/// Runs a cheat's `n` words once. `fault` is set for [`PnCheatEnd::BadWord`] and [`PnCheatEnd::BadSkip`] only.
///
/// # Safety
/// `ins` points to `n` words, and the calls of `host` take its `cheat`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_cheat_run(
    vm: &mut PnCheatVm,
    host: &PnCheatHost,
    ins: *const u32,
    n: usize,
    fault: &mut PnCheatFault,
) -> PnCheatEnd {
    // SAFETY: the caller's.
    let ins = unsafe { std::slice::from_raw_parts(ins, n) };
    vm.run(&mut { *host }, ins, fault)
}

/// Whether every one of a cheat's `n` words can run here; `fault` is the first that cannot.
///
/// # Safety
/// `ins` points to `n` words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_cheat_check(
    ins: *const u32,
    n: usize,
    fault: &mut PnCheatFault,
) -> bool {
    // SAFETY: the caller's.
    runnable(unsafe { std::slice::from_raw_parts(ins, n) }, fault)
}

/// Whether every instruction of `ins` can run here; `fault` is the first that cannot.
pub(crate) fn runnable(ins: &[u32], fault: &mut PnCheatFault) -> bool {
    let mut at = 0;
    while at < ins.len() {
        match decode(&ins[at..]) {
            Ok((_, len)) => at += len,
            Err(bad) => {
                fault.set(at, bad);
                return false;
            }
        }
    }
    true
}

/// The instructions up to the first that cannot run, with their words.
fn instructions(ins: &[u32]) -> impl Iterator<Item = (Ins, std::ops::Range<usize>)> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let (i, len) = decode(&ins[at..]).ok()?;
        at += len;
        Some((i, at - len..at))
    })
}

/// Whether a cheat waits on a button (8 or C4).
///
/// # Safety
/// `ins` points to `n` words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_cheat_waits_on_keys(ins: *const u32, n: usize) -> bool {
    // SAFETY: the caller's.
    waits_on_keys(unsafe { std::slice::from_raw_parts(ins, n) })
}

pub(crate) fn waits_on_keys(ins: &[u32]) -> bool {
    instructions(ins).any(|(i, _)| matches!(i, Ins::IfKeys { .. }))
}

/// Whether word `k` holds a value a player may set: of 0, 1, 4, 6, 7, 9 or C0, never an opcode or an address.
///
/// # Safety
/// `ins` points to `n` words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_cheat_value_word(ins: *const u32, n: usize, k: usize) -> bool {
    // SAFETY: the caller's.
    value_word(unsafe { std::slice::from_raw_parts(ins, n) }, k)
}

/// Whether word `k` of `ins` is (part of) the value of an instruction.
pub(crate) fn value_word(ins: &[u32], k: usize) -> bool {
    let Some((i, words)) = instructions(ins).find(|(_, words)| words.contains(&k)) else {
        return false;
    };
    let first = match i {
        // 0 and 1 have an address before the value, 6 has none
        Ins::Store {
            val: Operand::Value(_),
            to,
            ..
        } => 1 + usize::from(to.region.is_some()),
        Ins::If {
            want: Operand::Value(_),
            got,
            ..
        } => 1 + usize::from(matches!(got, Operand::Memory(_))),
        Ins::Set { .. }
        | Ins::Math {
            by: Operand::Value(_),
            ..
        } => 1,
        _ => return false,
    };
    k >= words.start + first
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const MAIN: u64 = 0x1000;
    const HEAP: u64 = 0x8000;

    /// Bytes at the addresses a test maps; `heap` is whether region 1 is open.
    #[derive(Default)]
    struct Game {
        bytes: BTreeMap<u64, u8>,
        heap: bool,
        failed: u32,
    }

    impl Game {
        fn with(at: u64, bytes: &[u8]) -> Self {
            let mut g = Self::default();
            g.map(at, bytes);
            g
        }

        fn map(&mut self, at: u64, bytes: &[u8]) {
            self.bytes.extend((at..).zip(bytes.iter().copied()));
        }

        fn at(&self, at: u64, len: u64) -> u64 {
            (0..len).fold(0, |v, i| v | u64::from(self.bytes[&(at + i)]) << (8 * i))
        }
    }

    impl Memory for Game {
        fn region(&mut self, m: u32) -> Option<u64> {
            match m {
                1 => self.heap.then_some(HEAP),
                4 => Some(0),
                _ => Some(MAIN),
            }
        }

        fn read(&mut self, addr: u64, len: u32) -> Option<u64> {
            let len = u64::from(len);
            if (0..len).all(|i| self.bytes.contains_key(&addr.wrapping_add(i))) {
                return Some(self.at(addr, len));
            }
            self.failed += 1;
            None
        }

        fn write(&mut self, addr: u64, len: u32, val: u64) {
            if self.read(addr, len).is_some() {
                self.map(addr, &val.to_le_bytes()[..len as usize]);
            }
        }
    }

    fn vm() -> PnCheatVm {
        PnCheatVm::default()
    }

    fn fault() -> PnCheatFault {
        PnCheatFault::default()
    }

    fn why(f: &PnCheatFault) -> String {
        let text = f.why.iter().take_while(|&&c| c != 0);
        text.map(|&c| c as u8 as char).collect()
    }

    fn run(vm: &mut PnCheatVm, game: &mut Game, ins: &[u32]) -> PnCheatEnd {
        vm.run(game, ins, &mut fault())
    }

    /// The registers after the words ran to their end on no memory.
    fn regs(ins: &[u32]) -> [u64; 16] {
        let mut vm = vm();
        assert_eq!(
            run(&mut vm, &mut Game::default(), ins),
            PnCheatEnd::Done,
            "{ins:x?}"
        );
        vm.reg
    }

    fn check(ins: &[u32]) -> Result<(), (u32, String)> {
        let mut f = fault();
        // SAFETY: a slice's words.
        if unsafe { pn_hz_cheat_check(ins.as_ptr(), ins.len(), &mut f) } {
            Ok(())
        } else {
            Err((f.word, why(&f)))
        }
    }

    #[test]
    fn verdicts_name_the_first_word_that_cannot_run() {
        for (ins, reason) in [
            (&[0x0300_0000, 0, 0][..], "width"),
            (&[0x0400_0000], "truncated"),
            (&[0x0800_0000, 0, 0], "truncated"),
            (&[0x1407_0000, 0, 0], "condition"),
            (&[0x1400_0000, 0, 0], "condition"),
            (&[0x3000_0000], "truncated"),
            (&[0x4000_0000, 0], "truncated"),
            (&[0x5400_4000, 0], "operand"),
            (&[0x6400_0000, 0], "truncated"),
            (&[0x7400_5000, 0], "arithmetic"),
            (&[0x9400_0100], "truncated"),
            (&[0x9800_0100, 0], "truncated"),
            (&[0xa400_0600], "operand"),
            (&[0xa400_0200], "truncated"),
            (&[0xb000_0000], "unsupported opcode B"),
            (&[0xc045_0600], "operand"),
            (&[0xc040_0500], "condition"),
            (&[0xc035_0500], "width"),
            (&[0xc085_0400, 0], "truncated"),
            (&[0xc400_0000, 0], "truncated"),
            (&[0xc500_0000], "unsupported opcode C5"),
            (&[0xd100_0000], "unsupported opcode D1"),
            (&[0xff00_0000], "unsupported opcode FF0"),
            (&[0xfff0_0000], "unsupported opcode FFF"),
        ] {
            assert_eq!(check(ins), Err((0, reason.into())), "{ins:x?}");
            let after = [&[0x2000_0000, 0x4000_0000, 1, 2], ins].concat();
            assert_eq!(check(&after), Err((4, reason.into())), "{after:x?}");
        }
        assert_eq!(check(&[]), Ok(()));
        assert_eq!(check(&[0x0400_0000, 0, 0, 0x2000_0000]), Ok(()));
    }

    #[test]
    fn stores_reach_region_register_and_offset() {
        let mut g = Game::with(MAIN, &[0xff; 0x40]);
        let mut vm = vm();
        // r1 = 4; main + 8 + r1 = 4 bytes, main + 0x10 = 8 bytes (high word first), and one byte of a longer value
        let ins = [
            0x4001_0000,
            0,
            4,
            0x0401_0000,
            8,
            0x1122_3344,
            0x0800_0000,
            0x10,
            0xaabb_ccdd,
            0x0102_0304,
            0x0100_0000,
            0x20,
            0x1ff,
        ];
        assert_eq!(run(&mut vm, &mut g, &ins), PnCheatEnd::Done);
        assert_eq!(g.at(MAIN + 0xc, 4), 0x1122_3344);
        assert_eq!(g.at(MAIN + 0x10, 8), 0xaabb_ccdd_0102_0304);
        assert_eq!(g.at(MAIN + 0x20, 2), 0xffff);
        // 6: to r1 + r2, then r1 += 2
        let ins = [
            0x4001_0000,
            0,
            0x1000,
            0x4002_0000,
            0,
            0x30,
            0x6201_1120,
            0,
            0x5566,
        ];
        assert_eq!(run(&mut vm, &mut g, &ins), PnCheatEnd::Done);
        assert_eq!((g.at(MAIN + 0x30, 4), vm.reg[1]), (0xffff_5566, MAIN + 2));
        // A: register 3 by every offset form
        for (form, base, at) in [
            (0xa430_0000, MAIN, 0),
            (0xa430_0140, MAIN - 8, 0),
            (0xa430_0200, MAIN - 4, 4),
            (0xa430_0300, 0, 0),
            (0xa430_0400, 99, 0),
            (0xa430_0500, 0u64.wrapping_sub(4), 4),
        ] {
            g.map(MAIN, &[0; 4]);
            vm.reg[0] = base;
            vm.reg[3] = 0x7_1234_5678;
            vm.reg[4] = 8;
            let ins = [form, at];
            let n = if at == 0 && form & 0xf00 != 0x400 {
                1
            } else {
                2
            };
            assert_eq!(run(&mut vm, &mut g, &ins[..n]), PnCheatEnd::Done);
            assert_eq!(g.at(MAIN, 4), 0x1234_5678, "{form:x}");
        }
        assert_eq!(g.failed, 0);
    }

    #[test]
    fn loads_keep_the_bytes_above_their_width_and_failed_ones_the_register() {
        let mut g = Game::with(MAIN, &[1, 2, 3, 4]);
        let mut vm = vm();
        for (form, at) in [
            (0x5201_0000, 0),
            (0x5201_1000, 1),
            (0x5201_2200, 0),
            (0x5201_3300, 0),
        ] {
            vm.reg = [0; 16];
            vm.reg[1] = 0xfff;
            vm.reg[2] = MAIN;
            let high = if form == 0x5201_1000 {
                0
            } else {
                vm.reg[1] & !0xffff
            };
            assert_eq!(run(&mut vm, &mut g, &[form, at]), PnCheatEnd::Done);
            assert_eq!(vm.reg[1], high | 0x201, "{form:x}");
        }
        vm.reg[1] = u64::MAX;
        run(&mut vm, &mut g, &[0x5201_0000, 0]);
        assert_eq!(vm.reg[1], 0xffff_ffff_ffff_0201);
        run(&mut vm, &mut g, &[0x5401_0000, 0x100]);
        assert_eq!((vm.reg[1], g.failed), (0xffff_ffff_ffff_0201, 1));
    }

    #[test]
    fn comparisons_are_unsigned_and_unread_memory_is_zero() {
        // r5 = 1 when met, 2 in the else
        let block = |cond: &[u32]| {
            let body = [
                0x4005_0000,
                0,
                1,
                0x2100_0000,
                0x4005_0000,
                0,
                2,
                0x2000_0000,
            ];
            [cond, &body].concat()
        };
        let mut g = Game::with(MAIN, &[0xff, 0, 0, 0, 7, 0, 0, 0]);
        for (cond, results) in [
            (1, [2, 2, 1]),
            (2, [2, 1, 1]),
            (3, [1, 2, 2]),
            (4, [1, 1, 2]),
            (5, [2, 1, 2]),
            (6, [1, 2, 1]),
        ] {
            for (want, result) in [0x100, 0xff, 0xfe].into_iter().zip(results) {
                let mut vm = vm();
                run(
                    &mut vm,
                    &mut g,
                    &block(&[0x1400_0000 | cond << 16, 0, want]),
                );
                assert_eq!(vm.reg[5], result, "0xff {cond} {want:#x}");
                vm.reg[2] = 0xff;
                run(&mut vm, &mut g, &block(&[0xc040_2400 | cond << 16, want]));
                assert_eq!(vm.reg[5], result, "C0: 0xff {cond} {want:#x}");
            }
        }
        // C0 against memory by its four forms, and against a register
        for ins in [
            &[0xc045_2000, 4][..],
            &[0xc045_2103],
            &[0xc045_2240, 3],
            &[0xc045_2343],
            &[0xc045_2520],
        ] {
            let mut vm = vm();
            (vm.reg[2], vm.reg[3], vm.reg[4]) = (7, 4, MAIN + 1);
            if ins[0] == 0xc045_2343 {
                vm.reg[4] = MAIN;
            }
            run(&mut vm, &mut g, &block(ins));
            assert_eq!(vm.reg[5], 1, "{ins:x?}");
        }
        assert_eq!(g.failed, 0);
        let mut vm = vm();
        run(&mut vm, &mut g, &block(&[0x1405_0000, 0x500, 0]));
        assert_eq!((vm.reg[5], g.failed), (1, 1));
    }

    #[test]
    fn skipped_blocks_step_over_nested_ones() {
        let set = |r: u32, v| [0x4000_0000 | r << 16, 0, v];
        let never = 0x8000_0001;
        // the inner else and end belong to the inner block
        let ins = [
            &[never, never][..],
            &set(1, 1),
            &[0x2100_0000],
            &set(2, 1),
            &[0x2000_0000, 0x2100_0000],
            &set(3, 1),
            &[0x2000_0000],
            &set(4, 1),
        ]
        .concat();
        assert_eq!(regs(&ins)[1..5], [0, 0, 1, 1]);
        // an else that is reached skips its block; an end too many is none; an open block runs out of words
        let ins = [
            &[0x8000_0000][..],
            &set(1, 1),
            &[0x2100_0000],
            &set(2, 1),
            &[0x2000_0000, 0x2000_0000],
            &set(3, 1),
            &[never],
            &set(4, 1),
        ]
        .concat();
        assert_eq!(regs(&ins)[1..5], [1, 0, 1, 0]);
        assert_eq!(
            run(&mut vm(), &mut Game::default(), &[0x2100_0000]),
            PnCheatEnd::LoneElse
        );
        // after a skipped if, its else runs inside the block: a second else skips to the end
        let ins = [
            &[never, 0x2100_0000][..],
            &set(1, 1),
            &[0x2100_0000],
            &set(2, 1),
            &[0x2000_0000],
            &set(3, 1),
        ]
        .concat();
        assert_eq!(regs(&ins)[1..4], [1, 0, 1]);
    }

    #[test]
    fn faults_reached_and_skipped_are_told_apart() {
        let mut f = fault();
        let mut run = |ins: &[u32]| {
            let end = vm().run(&mut Game::default(), ins, &mut f);
            (end, f.word, why(&f))
        };
        assert_eq!(
            run(&[0x2000_0000, 0xfff0_0000]),
            (PnCheatEnd::BadWord, 1, "unsupported opcode FFF".into())
        );
        assert_eq!(
            run(&[0x8000_0001, 0x2100_0000, 0x4000_0000]),
            (PnCheatEnd::BadWord, 2, "truncated".into())
        );
        assert_eq!(
            run(&[0x8000_0001, 0x0300_0000]),
            (PnCheatEnd::BadSkip, 1, "width".into())
        );
    }

    #[test]
    fn loops_count_their_register_and_a_runaway_ends() {
        // r1 counts 3, r2 += 5 each time
        let body = [0x3001_0000, 3, 0x7802_0000, 5, 0x3101_0000];
        assert_eq!(regs(&body)[1..3], [0, 15]);
        // a stray end jumps to word 0 of its own cheat until r1 is 0
        let mut vm = vm();
        vm.reg[1] = 3;
        vm.loop_top[1] = 99;
        run(
            &mut vm,
            &mut Game::default(),
            &[0x7802_0000, 1, 0x3101_0000],
        );
        assert_eq!(vm.reg[1..3], [0, 3]);
        // from 0 the count wraps: over the cap, which itself is allowed
        assert_eq!(
            run(&mut vm, &mut Game::default(), &[0x3101_0000]),
            PnCheatEnd::Runaway
        );
        vm.reg[1] = PN_CHEAT_STEP_CAP.into();
        assert_eq!(
            run(&mut vm, &mut Game::default(), &[0x3101_0000]),
            PnCheatEnd::Done
        );
    }

    #[test]
    fn integer_math_cuts_only_the_result() {
        let a = 0xffff_0000_0000_0100u64;
        for (op, b, wide, byte) in [
            (0, 0xff, a + 0xff, 0xff),
            (1, 1, a - 1, 0xff),
            (2, 3, a.wrapping_mul(3), 0),
            (3, 65, a << 1, 0),
            (4, 72, a >> 8, 1),
            (5, 0x1ff, 0x100, 0),
            (6, 0xf, a | 0xf, 0xf),
            (7, 0, !a, 0xff),
            (8, 0x101, a ^ 0x101, 1),
            (9, 0, a, 0),
            (14, 1, 0, 0),
            (15, 1, 0, 0),
        ] {
            for (width, result) in [(8, wide), (1, byte)] {
                let mut vm = vm();
                (vm.reg[1], vm.reg[2]) = (a, b);
                run(
                    &mut vm,
                    &mut Game::default(),
                    &[0x9003_1020 | width << 24 | op << 20],
                );
                assert_eq!(vm.reg[3], result, "{op} on {width} bytes");
                if op < 5 {
                    run(
                        &mut vm,
                        &mut Game::default(),
                        &[0x7001_0000 | width << 24 | op << 12, b as u32],
                    );
                    assert_eq!(vm.reg[1], result, "7: {op} on {width} bytes");
                }
            }
        }
        // an immediate is cut to the width before the operation
        assert_eq!(regs(&[0x9203_1100, 0x5_0001])[3], 1);
        assert_eq!(regs(&[0x9803_1100, 1, 2])[3], 0x1_0000_0002);
    }

    #[test]
    fn float_math_by_width() {
        for (op, r) in [(10, 7.5), (11, 4.5), (12, 9.0), (13, 4.0)] {
            let single = (r as f32).to_bits().into();
            for (width, a, b, result) in [
                (4, 6f32.to_bits().into(), 1.5f32.to_bits().into(), single),
                (8, 6f64.to_bits(), 1.5f64.to_bits(), f64::to_bits(r)),
                (2, 6f64.to_bits(), 1.5f64.to_bits(), 0),
            ] {
                assert_eq!(
                    math(op, Width(width), a, b),
                    result,
                    "{op} on {width} bytes"
                );
            }
        }
        assert_eq!(
            math(13, Width(4), 1f32.to_bits().into(), 0),
            f32::INFINITY.to_bits().into()
        );
    }

    #[test]
    fn saved_values_and_static_registers() {
        let mut vm = vm();
        let mut go = |ins: &[u32]| {
            run(&mut vm, &mut Game::default(), ins);
            (vm.reg[1], vm.reg[2], vm.saved[1], vm.saved[2])
        };
        assert_eq!(go(&[0x4001_0000, 0, 7, 0xc102_0110]), (7, 0, 0, 7));
        assert_eq!(go(&[0xc101_0130]), (0, 0, 0, 7));
        assert_eq!(go(&[0xc101_0200]), (7, 0, 0, 7));
        assert_eq!(go(&[0xc210_0002, 0xc102_0020]), (7, 0, 7, 0));
        assert_eq!(go(&[0xc200_0006]), (7, 0, 7, 0));
        assert_eq!(go(&[0xc230_0006, 0xc220_0006]), (0, 0, 0, 0));
        // 0x80 is written from r1, 0x05 read into r2
        vm.statics[5] = 42;
        run(
            &mut vm,
            &mut Game::default(),
            &[0x4001_0000, 0, 9, 0xc300_0801, 0xc300_0052],
        );
        assert_eq!((vm.statics[0x80], vm.reg[2]), (9, 42));
        pn_hz_cheat_pass_begin(&mut vm, 0);
        assert_eq!((vm.reg, vm.saved, vm.statics[0x80]), ([0; 16], [0; 16], 9));
    }

    #[test]
    fn keys_repeat_or_are_met_once() {
        let mut vm = vm();
        let mut pass = |keys| {
            pn_hz_cheat_pass_begin(&mut vm, keys);
            // 8: r1; C4 once: r2, twice in the pass; C4 repeating: r3
            let once = [0xc400_0000, 0, 3, 0x7802_0000, 1, 0x2000_0000];
            let ins = [
                &[0x8000_0003, 0x7801_0000, 1, 0x2000_0000][..],
                &once,
                &once,
                &[0xc410_0000, 0, 3, 0x7803_0000, 1],
            ]
            .concat();
            run(&mut vm, &mut Game::default(), &ins);
            pn_hz_cheat_pass_end(&mut vm);
            [vm.reg[1], vm.reg[2], vm.reg[3]]
        };
        assert_eq!(pass(1), [0, 0, 0]);
        assert_eq!(pass(3), [1, 2, 1]);
        assert_eq!(pass(7), [1, 0, 1]);
        assert_eq!(pass(2), [0, 0, 0]);
        assert_eq!(pass(3), [1, 2, 1]);
    }

    #[test]
    fn a_cheat_waits_for_its_region() {
        let mut g = Game::with(HEAP, &[0; 8]);
        let ins = [0x4001_0000, 0, 1, 0x0410_0000, 0, 5, 0x4002_0000, 0, 1];
        let mut vm = vm();
        assert_eq!(run(&mut vm, &mut g, &ins), PnCheatEnd::Waits);
        assert_eq!((g.at(HEAP, 4), vm.reg[1], vm.reg[2]), (0, 1, 0));
        g.heap = true;
        assert_eq!(run(&mut vm, &mut g, &ins), PnCheatEnd::Done);
        assert_eq!((g.at(HEAP, 4), vm.reg[2]), (5, 1));
    }

    #[test]
    fn value_words_and_buttons() {
        for (ins, values) in [
            (&[0x0400_0000, 0, 5][..], &[2][..]),
            (&[0x0800_0000, 0, 5, 6], &[2, 3]),
            (&[0x1405_0000, 0, 5], &[2]),
            (&[0x4000_0000, 0, 5], &[1, 2]),
            (&[0x6400_0000, 0, 5], &[1, 2]),
            (&[0x7400_0000, 5], &[1]),
            (&[0x9400_0100, 5], &[1]),
            (&[0xc045_0400, 5], &[1]),
            (&[0xc085_0400, 5, 6], &[1, 2]),
            (&[0x3000_0000, 5], &[]),
            (&[0x5400_0000, 5], &[]),
            (&[0xa400_0200, 5], &[]),
            (&[0xc045_0000, 5], &[]),
            (&[0xc400_0000, 0, 5], &[]),
        ] {
            // behind another instruction, and with a word that does not decode after it
            let all = [&[0x2000_0000], ins, &[0xfff0_0000, 0]].concat();
            // SAFETY: a slice's words.
            let found = (0..=all.len())
                .filter(|&k| unsafe { pn_hz_cheat_value_word(all.as_ptr(), all.len(), k) });
            let expected: Vec<_> = values.iter().map(|v| v + 1).collect();
            assert_eq!(found.collect::<Vec<_>>(), expected, "{ins:x?}");
            // SAFETY: as above.
            let keys = unsafe { pn_hz_cheat_waits_on_keys(all.as_ptr(), all.len()) };
            assert_eq!(keys, ins[0] == 0xc400_0000);
        }
        // SAFETY: as above.
        assert!(!unsafe { pn_hz_cheat_waits_on_keys([0xfff0_0000, 0x8000_0001].as_ptr(), 2) });
    }
}
