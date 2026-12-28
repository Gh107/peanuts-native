// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Advanced SIMD lowering against the host's NEON unit. AArch64 ASIMD integer operations have the same lane
//! semantics as their AArch32 counterparts, saturation (FPSR.QC) included, so each guest instruction, lowered and run
//! by the interpreter, must match its host counterpart bit for bit on random and edge-case lanes. The guest words were
//! checked against LLVM's disassembly. AArch64 hosts only.

#![cfg(target_arch = "aarch64")]

use arm32_core::block::build_block;
use arm32_core::interp::{FlatMemory, Flow, exec_block};
use arm32_core::{GuestState, ItState};
use core::arch::asm;

/// A host function that runs `$insn` with `v0`, `v1`, `v2` loaded from its argument and gives `v0` and FPSR.
macro_rules! host {
    ($insn:literal) => {{
        fn f(regs: [u128; 3]) -> (u128, u64) {
            let mut buf = regs;
            let fpsr: u64;
            // SAFETY: the asm reads and writes only `buf` and the registers it names; FPSR holds only status bits
            unsafe {
                asm!(
                    "msr fpsr, xzr",
                    "ldr q0, [{p}]",
                    "ldr q1, [{p}, #16]",
                    "ldr q2, [{p}, #32]",
                    $insn,
                    "str q0, [{p}]",
                    "mrs {f}, fpsr",
                    p = in(reg) buf.as_mut_ptr(),
                    f = out(reg) fpsr,
                    out("v0") _,
                    out("v1") _,
                    out("v2") _,
                    options(nostack),
                );
            }
            (buf[0], fpsr)
        }
        f as fn([u128; 3]) -> (u128, u64)
    }};
}

/// As [`host!`], under the AArch32 standard FPSCR mode: FPCR = DN | FZ, round to nearest. Restores FPCR.
macro_rules! host_fp {
    ($($insn:literal),+) => {{
        fn f(regs: [u128; 3]) -> (u128, u64) {
            let mut buf = regs;
            let fpsr: u64;
            // SAFETY: as in `host!`; FPCR is saved in a register and restored
            unsafe {
                asm!(
                    "mrs {old}, fpcr",
                    "mov {t}, #0x03000000",
                    "msr fpcr, {t}",
                    "msr fpsr, xzr",
                    "ldr q0, [{p}]",
                    "ldr q1, [{p}, #16]",
                    "ldr q2, [{p}, #32]",
                    $($insn,)+
                    "str q0, [{p}]",
                    "mrs {f}, fpsr",
                    "msr fpcr, {old}",
                    p = in(reg) buf.as_mut_ptr(),
                    f = out(reg) fpsr,
                    old = out(reg) _,
                    t = out(reg) _,
                    out("v0") _,
                    out("v1") _,
                    out("v2") _,
                    out("v3") _,
                    out("v4") _,
                    options(nostack),
                );
            }
            (buf[0], fpsr)
        }
        f as fn([u128; 3]) -> (u128, u64)
    }};
}

/// The guest word (`d`, `n`, `m` = d0, d2, d4, or q0, q1, q2 with Q), whether it is a Q form, and its host
/// counterpart (`v0`, `v1`, `v2` = the guest's q0, q1, q2).
type Case = (u32, bool, fn([u128; 3]) -> (u128, u64));

const CASES: &[Case] = &[
    (0xF202_0004, false, host!("shadd v0.8b, v1.8b, v2.8b")),
    (0xF202_0044, true, host!("shadd v0.16b, v1.16b, v2.16b")),
    (0xF212_0004, false, host!("shadd v0.4h, v1.4h, v2.4h")),
    (0xF212_0044, true, host!("shadd v0.8h, v1.8h, v2.8h")),
    (0xF222_0004, false, host!("shadd v0.2s, v1.2s, v2.2s")),
    (0xF222_0044, true, host!("shadd v0.4s, v1.4s, v2.4s")),
    (0xF302_0004, false, host!("uhadd v0.8b, v1.8b, v2.8b")),
    (0xF302_0044, true, host!("uhadd v0.16b, v1.16b, v2.16b")),
    (0xF312_0004, false, host!("uhadd v0.4h, v1.4h, v2.4h")),
    (0xF312_0044, true, host!("uhadd v0.8h, v1.8h, v2.8h")),
    (0xF322_0004, false, host!("uhadd v0.2s, v1.2s, v2.2s")),
    (0xF322_0044, true, host!("uhadd v0.4s, v1.4s, v2.4s")),
    (0xF202_0014, false, host!("sqadd v0.8b, v1.8b, v2.8b")),
    (0xF202_0054, true, host!("sqadd v0.16b, v1.16b, v2.16b")),
    (0xF212_0014, false, host!("sqadd v0.4h, v1.4h, v2.4h")),
    (0xF212_0054, true, host!("sqadd v0.8h, v1.8h, v2.8h")),
    (0xF222_0014, false, host!("sqadd v0.2s, v1.2s, v2.2s")),
    (0xF222_0054, true, host!("sqadd v0.4s, v1.4s, v2.4s")),
    (0xF232_0014, false, host!("sqadd d0, d1, d2")),
    (0xF232_0054, true, host!("sqadd v0.2d, v1.2d, v2.2d")),
    (0xF302_0014, false, host!("uqadd v0.8b, v1.8b, v2.8b")),
    (0xF302_0054, true, host!("uqadd v0.16b, v1.16b, v2.16b")),
    (0xF312_0014, false, host!("uqadd v0.4h, v1.4h, v2.4h")),
    (0xF312_0054, true, host!("uqadd v0.8h, v1.8h, v2.8h")),
    (0xF322_0014, false, host!("uqadd v0.2s, v1.2s, v2.2s")),
    (0xF322_0054, true, host!("uqadd v0.4s, v1.4s, v2.4s")),
    (0xF332_0014, false, host!("uqadd d0, d1, d2")),
    (0xF332_0054, true, host!("uqadd v0.2d, v1.2d, v2.2d")),
    (0xF202_0104, false, host!("srhadd v0.8b, v1.8b, v2.8b")),
    (0xF202_0144, true, host!("srhadd v0.16b, v1.16b, v2.16b")),
    (0xF212_0104, false, host!("srhadd v0.4h, v1.4h, v2.4h")),
    (0xF212_0144, true, host!("srhadd v0.8h, v1.8h, v2.8h")),
    (0xF222_0104, false, host!("srhadd v0.2s, v1.2s, v2.2s")),
    (0xF222_0144, true, host!("srhadd v0.4s, v1.4s, v2.4s")),
    (0xF302_0104, false, host!("urhadd v0.8b, v1.8b, v2.8b")),
    (0xF302_0144, true, host!("urhadd v0.16b, v1.16b, v2.16b")),
    (0xF312_0104, false, host!("urhadd v0.4h, v1.4h, v2.4h")),
    (0xF312_0144, true, host!("urhadd v0.8h, v1.8h, v2.8h")),
    (0xF322_0104, false, host!("urhadd v0.2s, v1.2s, v2.2s")),
    (0xF322_0144, true, host!("urhadd v0.4s, v1.4s, v2.4s")),
    (0xF202_0204, false, host!("shsub v0.8b, v1.8b, v2.8b")),
    (0xF202_0244, true, host!("shsub v0.16b, v1.16b, v2.16b")),
    (0xF212_0204, false, host!("shsub v0.4h, v1.4h, v2.4h")),
    (0xF212_0244, true, host!("shsub v0.8h, v1.8h, v2.8h")),
    (0xF222_0204, false, host!("shsub v0.2s, v1.2s, v2.2s")),
    (0xF222_0244, true, host!("shsub v0.4s, v1.4s, v2.4s")),
    (0xF302_0204, false, host!("uhsub v0.8b, v1.8b, v2.8b")),
    (0xF302_0244, true, host!("uhsub v0.16b, v1.16b, v2.16b")),
    (0xF312_0204, false, host!("uhsub v0.4h, v1.4h, v2.4h")),
    (0xF312_0244, true, host!("uhsub v0.8h, v1.8h, v2.8h")),
    (0xF322_0204, false, host!("uhsub v0.2s, v1.2s, v2.2s")),
    (0xF322_0244, true, host!("uhsub v0.4s, v1.4s, v2.4s")),
    (0xF202_0214, false, host!("sqsub v0.8b, v1.8b, v2.8b")),
    (0xF202_0254, true, host!("sqsub v0.16b, v1.16b, v2.16b")),
    (0xF212_0214, false, host!("sqsub v0.4h, v1.4h, v2.4h")),
    (0xF212_0254, true, host!("sqsub v0.8h, v1.8h, v2.8h")),
    (0xF222_0214, false, host!("sqsub v0.2s, v1.2s, v2.2s")),
    (0xF222_0254, true, host!("sqsub v0.4s, v1.4s, v2.4s")),
    (0xF232_0214, false, host!("sqsub d0, d1, d2")),
    (0xF232_0254, true, host!("sqsub v0.2d, v1.2d, v2.2d")),
    (0xF302_0214, false, host!("uqsub v0.8b, v1.8b, v2.8b")),
    (0xF302_0254, true, host!("uqsub v0.16b, v1.16b, v2.16b")),
    (0xF312_0214, false, host!("uqsub v0.4h, v1.4h, v2.4h")),
    (0xF312_0254, true, host!("uqsub v0.8h, v1.8h, v2.8h")),
    (0xF322_0214, false, host!("uqsub v0.2s, v1.2s, v2.2s")),
    (0xF322_0254, true, host!("uqsub v0.4s, v1.4s, v2.4s")),
    (0xF332_0214, false, host!("uqsub d0, d1, d2")),
    (0xF332_0254, true, host!("uqsub v0.2d, v1.2d, v2.2d")),
    (0xF202_0304, false, host!("cmgt v0.8b, v1.8b, v2.8b")),
    (0xF202_0344, true, host!("cmgt v0.16b, v1.16b, v2.16b")),
    (0xF212_0304, false, host!("cmgt v0.4h, v1.4h, v2.4h")),
    (0xF212_0344, true, host!("cmgt v0.8h, v1.8h, v2.8h")),
    (0xF222_0304, false, host!("cmgt v0.2s, v1.2s, v2.2s")),
    (0xF222_0344, true, host!("cmgt v0.4s, v1.4s, v2.4s")),
    (0xF302_0304, false, host!("cmhi v0.8b, v1.8b, v2.8b")),
    (0xF302_0344, true, host!("cmhi v0.16b, v1.16b, v2.16b")),
    (0xF312_0304, false, host!("cmhi v0.4h, v1.4h, v2.4h")),
    (0xF312_0344, true, host!("cmhi v0.8h, v1.8h, v2.8h")),
    (0xF322_0304, false, host!("cmhi v0.2s, v1.2s, v2.2s")),
    (0xF322_0344, true, host!("cmhi v0.4s, v1.4s, v2.4s")),
    (0xF202_0314, false, host!("cmge v0.8b, v1.8b, v2.8b")),
    (0xF202_0354, true, host!("cmge v0.16b, v1.16b, v2.16b")),
    (0xF212_0314, false, host!("cmge v0.4h, v1.4h, v2.4h")),
    (0xF212_0354, true, host!("cmge v0.8h, v1.8h, v2.8h")),
    (0xF222_0314, false, host!("cmge v0.2s, v1.2s, v2.2s")),
    (0xF222_0354, true, host!("cmge v0.4s, v1.4s, v2.4s")),
    (0xF302_0314, false, host!("cmhs v0.8b, v1.8b, v2.8b")),
    (0xF302_0354, true, host!("cmhs v0.16b, v1.16b, v2.16b")),
    (0xF312_0314, false, host!("cmhs v0.4h, v1.4h, v2.4h")),
    (0xF312_0354, true, host!("cmhs v0.8h, v1.8h, v2.8h")),
    (0xF322_0314, false, host!("cmhs v0.2s, v1.2s, v2.2s")),
    (0xF322_0354, true, host!("cmhs v0.4s, v1.4s, v2.4s")),
    (0xF202_0604, false, host!("smax v0.8b, v1.8b, v2.8b")),
    (0xF202_0644, true, host!("smax v0.16b, v1.16b, v2.16b")),
    (0xF212_0604, false, host!("smax v0.4h, v1.4h, v2.4h")),
    (0xF212_0644, true, host!("smax v0.8h, v1.8h, v2.8h")),
    (0xF222_0604, false, host!("smax v0.2s, v1.2s, v2.2s")),
    (0xF222_0644, true, host!("smax v0.4s, v1.4s, v2.4s")),
    (0xF302_0604, false, host!("umax v0.8b, v1.8b, v2.8b")),
    (0xF302_0644, true, host!("umax v0.16b, v1.16b, v2.16b")),
    (0xF312_0604, false, host!("umax v0.4h, v1.4h, v2.4h")),
    (0xF312_0644, true, host!("umax v0.8h, v1.8h, v2.8h")),
    (0xF322_0604, false, host!("umax v0.2s, v1.2s, v2.2s")),
    (0xF322_0644, true, host!("umax v0.4s, v1.4s, v2.4s")),
    (0xF202_0614, false, host!("smin v0.8b, v1.8b, v2.8b")),
    (0xF202_0654, true, host!("smin v0.16b, v1.16b, v2.16b")),
    (0xF212_0614, false, host!("smin v0.4h, v1.4h, v2.4h")),
    (0xF212_0654, true, host!("smin v0.8h, v1.8h, v2.8h")),
    (0xF222_0614, false, host!("smin v0.2s, v1.2s, v2.2s")),
    (0xF222_0654, true, host!("smin v0.4s, v1.4s, v2.4s")),
    (0xF302_0614, false, host!("umin v0.8b, v1.8b, v2.8b")),
    (0xF302_0654, true, host!("umin v0.16b, v1.16b, v2.16b")),
    (0xF312_0614, false, host!("umin v0.4h, v1.4h, v2.4h")),
    (0xF312_0654, true, host!("umin v0.8h, v1.8h, v2.8h")),
    (0xF322_0614, false, host!("umin v0.2s, v1.2s, v2.2s")),
    (0xF322_0654, true, host!("umin v0.4s, v1.4s, v2.4s")),
    (0xF202_0704, false, host!("sabd v0.8b, v1.8b, v2.8b")),
    (0xF202_0744, true, host!("sabd v0.16b, v1.16b, v2.16b")),
    (0xF212_0704, false, host!("sabd v0.4h, v1.4h, v2.4h")),
    (0xF212_0744, true, host!("sabd v0.8h, v1.8h, v2.8h")),
    (0xF222_0704, false, host!("sabd v0.2s, v1.2s, v2.2s")),
    (0xF222_0744, true, host!("sabd v0.4s, v1.4s, v2.4s")),
    (0xF302_0704, false, host!("uabd v0.8b, v1.8b, v2.8b")),
    (0xF302_0744, true, host!("uabd v0.16b, v1.16b, v2.16b")),
    (0xF312_0704, false, host!("uabd v0.4h, v1.4h, v2.4h")),
    (0xF312_0744, true, host!("uabd v0.8h, v1.8h, v2.8h")),
    (0xF322_0704, false, host!("uabd v0.2s, v1.2s, v2.2s")),
    (0xF322_0744, true, host!("uabd v0.4s, v1.4s, v2.4s")),
    (0xF202_0714, false, host!("saba v0.8b, v1.8b, v2.8b")),
    (0xF202_0754, true, host!("saba v0.16b, v1.16b, v2.16b")),
    (0xF212_0714, false, host!("saba v0.4h, v1.4h, v2.4h")),
    (0xF212_0754, true, host!("saba v0.8h, v1.8h, v2.8h")),
    (0xF222_0714, false, host!("saba v0.2s, v1.2s, v2.2s")),
    (0xF222_0754, true, host!("saba v0.4s, v1.4s, v2.4s")),
    (0xF302_0714, false, host!("uaba v0.8b, v1.8b, v2.8b")),
    (0xF302_0754, true, host!("uaba v0.16b, v1.16b, v2.16b")),
    (0xF312_0714, false, host!("uaba v0.4h, v1.4h, v2.4h")),
    (0xF312_0754, true, host!("uaba v0.8h, v1.8h, v2.8h")),
    (0xF322_0714, false, host!("uaba v0.2s, v1.2s, v2.2s")),
    (0xF322_0754, true, host!("uaba v0.4s, v1.4s, v2.4s")),
    (0xF202_0404, false, host!("sshl v0.8b, v2.8b, v1.8b")),
    (0xF202_0444, true, host!("sshl v0.16b, v2.16b, v1.16b")),
    (0xF212_0404, false, host!("sshl v0.4h, v2.4h, v1.4h")),
    (0xF212_0444, true, host!("sshl v0.8h, v2.8h, v1.8h")),
    (0xF222_0404, false, host!("sshl v0.2s, v2.2s, v1.2s")),
    (0xF222_0444, true, host!("sshl v0.4s, v2.4s, v1.4s")),
    (0xF232_0404, false, host!("sshl d0, d2, d1")),
    (0xF232_0444, true, host!("sshl v0.2d, v2.2d, v1.2d")),
    (0xF302_0404, false, host!("ushl v0.8b, v2.8b, v1.8b")),
    (0xF302_0444, true, host!("ushl v0.16b, v2.16b, v1.16b")),
    (0xF312_0404, false, host!("ushl v0.4h, v2.4h, v1.4h")),
    (0xF312_0444, true, host!("ushl v0.8h, v2.8h, v1.8h")),
    (0xF322_0404, false, host!("ushl v0.2s, v2.2s, v1.2s")),
    (0xF322_0444, true, host!("ushl v0.4s, v2.4s, v1.4s")),
    (0xF332_0404, false, host!("ushl d0, d2, d1")),
    (0xF332_0444, true, host!("ushl v0.2d, v2.2d, v1.2d")),
    (0xF202_0414, false, host!("sqshl v0.8b, v2.8b, v1.8b")),
    (0xF202_0454, true, host!("sqshl v0.16b, v2.16b, v1.16b")),
    (0xF212_0414, false, host!("sqshl v0.4h, v2.4h, v1.4h")),
    (0xF212_0454, true, host!("sqshl v0.8h, v2.8h, v1.8h")),
    (0xF222_0414, false, host!("sqshl v0.2s, v2.2s, v1.2s")),
    (0xF222_0454, true, host!("sqshl v0.4s, v2.4s, v1.4s")),
    (0xF232_0414, false, host!("sqshl d0, d2, d1")),
    (0xF232_0454, true, host!("sqshl v0.2d, v2.2d, v1.2d")),
    (0xF302_0414, false, host!("uqshl v0.8b, v2.8b, v1.8b")),
    (0xF302_0454, true, host!("uqshl v0.16b, v2.16b, v1.16b")),
    (0xF312_0414, false, host!("uqshl v0.4h, v2.4h, v1.4h")),
    (0xF312_0454, true, host!("uqshl v0.8h, v2.8h, v1.8h")),
    (0xF322_0414, false, host!("uqshl v0.2s, v2.2s, v1.2s")),
    (0xF322_0454, true, host!("uqshl v0.4s, v2.4s, v1.4s")),
    (0xF332_0414, false, host!("uqshl d0, d2, d1")),
    (0xF332_0454, true, host!("uqshl v0.2d, v2.2d, v1.2d")),
    (0xF202_0504, false, host!("srshl v0.8b, v2.8b, v1.8b")),
    (0xF202_0544, true, host!("srshl v0.16b, v2.16b, v1.16b")),
    (0xF212_0504, false, host!("srshl v0.4h, v2.4h, v1.4h")),
    (0xF212_0544, true, host!("srshl v0.8h, v2.8h, v1.8h")),
    (0xF222_0504, false, host!("srshl v0.2s, v2.2s, v1.2s")),
    (0xF222_0544, true, host!("srshl v0.4s, v2.4s, v1.4s")),
    (0xF232_0504, false, host!("srshl d0, d2, d1")),
    (0xF232_0544, true, host!("srshl v0.2d, v2.2d, v1.2d")),
    (0xF302_0504, false, host!("urshl v0.8b, v2.8b, v1.8b")),
    (0xF302_0544, true, host!("urshl v0.16b, v2.16b, v1.16b")),
    (0xF312_0504, false, host!("urshl v0.4h, v2.4h, v1.4h")),
    (0xF312_0544, true, host!("urshl v0.8h, v2.8h, v1.8h")),
    (0xF322_0504, false, host!("urshl v0.2s, v2.2s, v1.2s")),
    (0xF322_0544, true, host!("urshl v0.4s, v2.4s, v1.4s")),
    (0xF332_0504, false, host!("urshl d0, d2, d1")),
    (0xF332_0544, true, host!("urshl v0.2d, v2.2d, v1.2d")),
    (0xF202_0514, false, host!("sqrshl v0.8b, v2.8b, v1.8b")),
    (0xF202_0554, true, host!("sqrshl v0.16b, v2.16b, v1.16b")),
    (0xF212_0514, false, host!("sqrshl v0.4h, v2.4h, v1.4h")),
    (0xF212_0554, true, host!("sqrshl v0.8h, v2.8h, v1.8h")),
    (0xF222_0514, false, host!("sqrshl v0.2s, v2.2s, v1.2s")),
    (0xF222_0554, true, host!("sqrshl v0.4s, v2.4s, v1.4s")),
    (0xF232_0514, false, host!("sqrshl d0, d2, d1")),
    (0xF232_0554, true, host!("sqrshl v0.2d, v2.2d, v1.2d")),
    (0xF302_0514, false, host!("uqrshl v0.8b, v2.8b, v1.8b")),
    (0xF302_0554, true, host!("uqrshl v0.16b, v2.16b, v1.16b")),
    (0xF312_0514, false, host!("uqrshl v0.4h, v2.4h, v1.4h")),
    (0xF312_0554, true, host!("uqrshl v0.8h, v2.8h, v1.8h")),
    (0xF322_0514, false, host!("uqrshl v0.2s, v2.2s, v1.2s")),
    (0xF322_0554, true, host!("uqrshl v0.4s, v2.4s, v1.4s")),
    (0xF332_0514, false, host!("uqrshl d0, d2, d1")),
    (0xF332_0554, true, host!("uqrshl v0.2d, v2.2d, v1.2d")),
    (0xF202_0804, false, host!("add v0.8b, v1.8b, v2.8b")),
    (0xF202_0844, true, host!("add v0.16b, v1.16b, v2.16b")),
    (0xF212_0804, false, host!("add v0.4h, v1.4h, v2.4h")),
    (0xF212_0844, true, host!("add v0.8h, v1.8h, v2.8h")),
    (0xF222_0804, false, host!("add v0.2s, v1.2s, v2.2s")),
    (0xF222_0844, true, host!("add v0.4s, v1.4s, v2.4s")),
    (0xF232_0804, false, host!("add d0, d1, d2")),
    (0xF232_0844, true, host!("add v0.2d, v1.2d, v2.2d")),
    (0xF302_0804, false, host!("sub v0.8b, v1.8b, v2.8b")),
    (0xF302_0844, true, host!("sub v0.16b, v1.16b, v2.16b")),
    (0xF312_0804, false, host!("sub v0.4h, v1.4h, v2.4h")),
    (0xF312_0844, true, host!("sub v0.8h, v1.8h, v2.8h")),
    (0xF322_0804, false, host!("sub v0.2s, v1.2s, v2.2s")),
    (0xF322_0844, true, host!("sub v0.4s, v1.4s, v2.4s")),
    (0xF332_0804, false, host!("sub d0, d1, d2")),
    (0xF332_0844, true, host!("sub v0.2d, v1.2d, v2.2d")),
    (0xF202_0814, false, host!("cmtst v0.8b, v1.8b, v2.8b")),
    (0xF202_0854, true, host!("cmtst v0.16b, v1.16b, v2.16b")),
    (0xF212_0814, false, host!("cmtst v0.4h, v1.4h, v2.4h")),
    (0xF212_0854, true, host!("cmtst v0.8h, v1.8h, v2.8h")),
    (0xF222_0814, false, host!("cmtst v0.2s, v1.2s, v2.2s")),
    (0xF222_0854, true, host!("cmtst v0.4s, v1.4s, v2.4s")),
    (0xF302_0814, false, host!("cmeq v0.8b, v1.8b, v2.8b")),
    (0xF302_0854, true, host!("cmeq v0.16b, v1.16b, v2.16b")),
    (0xF312_0814, false, host!("cmeq v0.4h, v1.4h, v2.4h")),
    (0xF312_0854, true, host!("cmeq v0.8h, v1.8h, v2.8h")),
    (0xF322_0814, false, host!("cmeq v0.2s, v1.2s, v2.2s")),
    (0xF322_0854, true, host!("cmeq v0.4s, v1.4s, v2.4s")),
    (0xF202_0904, false, host!("mla v0.8b, v1.8b, v2.8b")),
    (0xF202_0944, true, host!("mla v0.16b, v1.16b, v2.16b")),
    (0xF212_0904, false, host!("mla v0.4h, v1.4h, v2.4h")),
    (0xF212_0944, true, host!("mla v0.8h, v1.8h, v2.8h")),
    (0xF222_0904, false, host!("mla v0.2s, v1.2s, v2.2s")),
    (0xF222_0944, true, host!("mla v0.4s, v1.4s, v2.4s")),
    (0xF302_0904, false, host!("mls v0.8b, v1.8b, v2.8b")),
    (0xF302_0944, true, host!("mls v0.16b, v1.16b, v2.16b")),
    (0xF312_0904, false, host!("mls v0.4h, v1.4h, v2.4h")),
    (0xF312_0944, true, host!("mls v0.8h, v1.8h, v2.8h")),
    (0xF322_0904, false, host!("mls v0.2s, v1.2s, v2.2s")),
    (0xF322_0944, true, host!("mls v0.4s, v1.4s, v2.4s")),
    (0xF202_0914, false, host!("mul v0.8b, v1.8b, v2.8b")),
    (0xF202_0954, true, host!("mul v0.16b, v1.16b, v2.16b")),
    (0xF212_0914, false, host!("mul v0.4h, v1.4h, v2.4h")),
    (0xF212_0954, true, host!("mul v0.8h, v1.8h, v2.8h")),
    (0xF222_0914, false, host!("mul v0.2s, v1.2s, v2.2s")),
    (0xF222_0954, true, host!("mul v0.4s, v1.4s, v2.4s")),
    (0xF302_0914, false, host!("pmul v0.8b, v1.8b, v2.8b")),
    (0xF302_0954, true, host!("pmul v0.16b, v1.16b, v2.16b")),
    (0xF202_0A04, false, host!("smaxp v0.8b, v1.8b, v2.8b")),
    (0xF212_0A04, false, host!("smaxp v0.4h, v1.4h, v2.4h")),
    (0xF222_0A04, false, host!("smaxp v0.2s, v1.2s, v2.2s")),
    (0xF302_0A04, false, host!("umaxp v0.8b, v1.8b, v2.8b")),
    (0xF312_0A04, false, host!("umaxp v0.4h, v1.4h, v2.4h")),
    (0xF322_0A04, false, host!("umaxp v0.2s, v1.2s, v2.2s")),
    (0xF202_0A14, false, host!("sminp v0.8b, v1.8b, v2.8b")),
    (0xF212_0A14, false, host!("sminp v0.4h, v1.4h, v2.4h")),
    (0xF222_0A14, false, host!("sminp v0.2s, v1.2s, v2.2s")),
    (0xF302_0A14, false, host!("uminp v0.8b, v1.8b, v2.8b")),
    (0xF312_0A14, false, host!("uminp v0.4h, v1.4h, v2.4h")),
    (0xF322_0A14, false, host!("uminp v0.2s, v1.2s, v2.2s")),
    (0xF212_0B04, false, host!("sqdmulh v0.4h, v1.4h, v2.4h")),
    (0xF212_0B44, true, host!("sqdmulh v0.8h, v1.8h, v2.8h")),
    (0xF222_0B04, false, host!("sqdmulh v0.2s, v1.2s, v2.2s")),
    (0xF222_0B44, true, host!("sqdmulh v0.4s, v1.4s, v2.4s")),
    (0xF312_0B04, false, host!("sqrdmulh v0.4h, v1.4h, v2.4h")),
    (0xF312_0B44, true, host!("sqrdmulh v0.8h, v1.8h, v2.8h")),
    (0xF322_0B04, false, host!("sqrdmulh v0.2s, v1.2s, v2.2s")),
    (0xF322_0B44, true, host!("sqrdmulh v0.4s, v1.4s, v2.4s")),
    (0xF202_0B14, false, host!("addp v0.8b, v1.8b, v2.8b")),
    (0xF212_0B14, false, host!("addp v0.4h, v1.4h, v2.4h")),
    (0xF222_0B14, false, host!("addp v0.2s, v1.2s, v2.2s")),
    (0xF202_0114, false, host!("and v0.8b, v1.8b, v2.8b")),
    (0xF202_0154, true, host!("and v0.16b, v1.16b, v2.16b")),
    (0xF212_0114, false, host!("bic v0.8b, v1.8b, v2.8b")),
    (0xF212_0154, true, host!("bic v0.16b, v1.16b, v2.16b")),
    (0xF222_0114, false, host!("orr v0.8b, v1.8b, v2.8b")),
    (0xF222_0154, true, host!("orr v0.16b, v1.16b, v2.16b")),
    (0xF232_0114, false, host!("orn v0.8b, v1.8b, v2.8b")),
    (0xF232_0154, true, host!("orn v0.16b, v1.16b, v2.16b")),
    (0xF302_0114, false, host!("eor v0.8b, v1.8b, v2.8b")),
    (0xF302_0154, true, host!("eor v0.16b, v1.16b, v2.16b")),
    (0xF312_0114, false, host!("bsl v0.8b, v1.8b, v2.8b")),
    (0xF312_0154, true, host!("bsl v0.16b, v1.16b, v2.16b")),
    (0xF322_0114, false, host!("bit v0.8b, v1.8b, v2.8b")),
    (0xF322_0154, true, host!("bit v0.16b, v1.16b, v2.16b")),
    (0xF332_0114, false, host!("bif v0.8b, v1.8b, v2.8b")),
    (0xF332_0154, true, host!("bif v0.16b, v1.16b, v2.16b")),
];

struct Rng(u64);

/// Interesting f32 patterns: zeros, ones, infinities, quiet and signalling NaNs, denormals, the normal limits,
/// halves and the edges of the integer conversions.
const F32_EDGES: [u32; 26] = [
    0x0000_0000,
    0x8000_0000,
    0x3F80_0000,
    0xBF80_0000,
    0x7F80_0000,
    0xFF80_0000,
    0x7FC0_0000,
    0xFFC1_2345,
    0x7F80_0001,
    0xFFA0_0000,
    0x0000_0001,
    0x807F_FFFF,
    0x0080_0000,
    0x8080_0000,
    0x7F7F_FFFF,
    0xFF7F_FFFF,
    0x3F00_0000,
    0x3FC0_0000,
    0x4020_0000,
    0xC020_0000,
    0x4F00_0000,
    0xCF00_0000,
    0x4EFF_FFFF,
    0x4F80_0000,
    0x4040_0000,
    0x7E80_0000,
];

impl Rng {
    /// Four f32 lanes, mostly the edges, small values and values near integers; no infinities with `finite`.
    fn floats(&mut self, finite: bool) -> u128 {
        let mut r = 0u128;
        for i in 0..4 {
            let x = self.next();
            let mut lane = match x % 6 {
                0 | 1 => F32_EDGES[((x >> 8) % F32_EDGES.len() as u64) as usize],
                // a normal value of moderate size, with a random sign and fraction
                2 => (((x >> 8) as u32) & 0x807F_FFFF) | ((112 + ((x >> 40) % 40) as u32) << 23),
                // an integer, a half or a quarter
                3 => ((((x >> 8) % 4001) as f32 - 2000.0)
                    / [1.0, 2.0, 4.0][((x >> 30) % 3) as usize])
                    .to_bits(),
                // a random integer bit pattern, for the integer-to-float forms
                4 => (x >> 16) as u32,
                _ => (x >> 24) as u32,
            };
            if finite && lane & 0x7F80_0000 == 0x7F80_0000 && lane & 0x7F_FFFF == 0 {
                lane ^= 0x0080_0000;
            }
            r |= u128::from(lane) << (32 * i);
        }
        r
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// 128 bits, mostly lanes at the edges: zeros, ones, the signed limits, small values and small signed shift
    /// counts in the low byte of each lane.
    fn vector(&mut self) -> u128 {
        let mut r = 0u128;
        let width = [8u32, 16, 32, 64][(self.next() % 4) as usize];
        for i in 0..128 / width {
            let x = self.next();
            let top = 1u64 << (width - 1);
            let mask = if width == 64 {
                u64::MAX
            } else {
                (1 << width) - 1
            };
            let lane = match x % 8 {
                0 => 0,
                1 => mask,
                2 => top,
                3 => top - 1,
                4 => (x >> 8) % 5,
                // a signed shift count in -70..=70
                5 => ((((x >> 8) % 141) as i64 - 70) as u64) & mask,
                _ => x >> 3,
            };
            r |= u128::from(lane & mask) << (i * width);
        }
        r
    }
}

/// The float cases: the guest word (the three-register forms as above; the two-register forms read d4 or q2), Q,
/// whether the inputs must avoid infinities, and the host counterpart. `VRECPS`/`VRSQRTS` round the product first
/// (spec §4.6), so their host sequences are `fmul` then the subtraction; AArch32 makes infinity × 0 a zero product,
/// which no host sequence gives, so those inputs carry no infinities here (`vrecps_and_vrsqrts_special_cases` covers
/// them). `VMLA`/`VMLS.F32` also round the product first.
type FloatCase = (u32, bool, bool, fn([u128; 3]) -> (u128, u64));

const FLOAT_CASES: &[FloatCase] = &[
    // vadd.f32 d0, d2, d4
    (
        0xF202_0D04,
        false,
        false,
        host_fp!("fadd v0.2s, v1.2s, v2.2s"),
    ),
    // vadd.f32 q0, q1, q2
    (
        0xF202_0D44,
        true,
        false,
        host_fp!("fadd v0.4s, v1.4s, v2.4s"),
    ),
    // vsub.f32 d0, d2, d4
    (
        0xF222_0D04,
        false,
        false,
        host_fp!("fsub v0.2s, v1.2s, v2.2s"),
    ),
    // vsub.f32 q0, q1, q2
    (
        0xF222_0D44,
        true,
        false,
        host_fp!("fsub v0.4s, v1.4s, v2.4s"),
    ),
    // vabd.f32 d0, d2, d4
    (
        0xF322_0D04,
        false,
        false,
        host_fp!("fabd v0.2s, v1.2s, v2.2s"),
    ),
    // vabd.f32 q0, q1, q2
    (
        0xF322_0D44,
        true,
        false,
        host_fp!("fabd v0.4s, v1.4s, v2.4s"),
    ),
    // vmul.f32 d0, d2, d4
    (
        0xF302_0D14,
        false,
        false,
        host_fp!("fmul v0.2s, v1.2s, v2.2s"),
    ),
    // vmul.f32 q0, q1, q2
    (
        0xF302_0D54,
        true,
        false,
        host_fp!("fmul v0.4s, v1.4s, v2.4s"),
    ),
    // vmla.f32 d0, d2, d4
    (
        0xF202_0D14,
        false,
        false,
        host_fp!("fmul v3.2s, v1.2s, v2.2s", "fadd v0.2s, v0.2s, v3.2s"),
    ),
    // vmla.f32 q0, q1, q2
    (
        0xF202_0D54,
        true,
        false,
        host_fp!("fmul v3.4s, v1.4s, v2.4s", "fadd v0.4s, v0.4s, v3.4s"),
    ),
    // vmls.f32 d0, d2, d4
    (
        0xF222_0D14,
        false,
        false,
        host_fp!("fmul v3.2s, v1.2s, v2.2s", "fsub v0.2s, v0.2s, v3.2s"),
    ),
    // vmls.f32 q0, q1, q2
    (
        0xF222_0D54,
        true,
        false,
        host_fp!("fmul v3.4s, v1.4s, v2.4s", "fsub v0.4s, v0.4s, v3.4s"),
    ),
    // vfma.f32 d0, d2, d4
    (
        0xF202_0C14,
        false,
        false,
        host_fp!("fmla v0.2s, v1.2s, v2.2s"),
    ),
    // vfma.f32 q0, q1, q2
    (
        0xF202_0C54,
        true,
        false,
        host_fp!("fmla v0.4s, v1.4s, v2.4s"),
    ),
    // vfms.f32 d0, d2, d4
    (
        0xF222_0C14,
        false,
        false,
        host_fp!("fmls v0.2s, v1.2s, v2.2s"),
    ),
    // vfms.f32 q0, q1, q2
    (
        0xF222_0C54,
        true,
        false,
        host_fp!("fmls v0.4s, v1.4s, v2.4s"),
    ),
    // vmax.f32 d0, d2, d4
    (
        0xF202_0F04,
        false,
        false,
        host_fp!("fmax v0.2s, v1.2s, v2.2s"),
    ),
    // vmax.f32 q0, q1, q2
    (
        0xF202_0F44,
        true,
        false,
        host_fp!("fmax v0.4s, v1.4s, v2.4s"),
    ),
    // vmin.f32 d0, d2, d4
    (
        0xF222_0F04,
        false,
        false,
        host_fp!("fmin v0.2s, v1.2s, v2.2s"),
    ),
    // vmin.f32 q0, q1, q2
    (
        0xF222_0F44,
        true,
        false,
        host_fp!("fmin v0.4s, v1.4s, v2.4s"),
    ),
    // vmaxnm.f32 d0, d2, d4
    (
        0xF302_0F14,
        false,
        false,
        host_fp!("fmaxnm v0.2s, v1.2s, v2.2s"),
    ),
    // vmaxnm.f32 q0, q1, q2
    (
        0xF302_0F54,
        true,
        false,
        host_fp!("fmaxnm v0.4s, v1.4s, v2.4s"),
    ),
    // vminnm.f32 d0, d2, d4
    (
        0xF322_0F14,
        false,
        false,
        host_fp!("fminnm v0.2s, v1.2s, v2.2s"),
    ),
    // vminnm.f32 q0, q1, q2
    (
        0xF322_0F54,
        true,
        false,
        host_fp!("fminnm v0.4s, v1.4s, v2.4s"),
    ),
    // vceq.f32 d0, d2, d4
    (
        0xF202_0E04,
        false,
        false,
        host_fp!("fcmeq v0.2s, v1.2s, v2.2s"),
    ),
    // vceq.f32 q0, q1, q2
    (
        0xF202_0E44,
        true,
        false,
        host_fp!("fcmeq v0.4s, v1.4s, v2.4s"),
    ),
    // vcge.f32 d0, d2, d4
    (
        0xF302_0E04,
        false,
        false,
        host_fp!("fcmge v0.2s, v1.2s, v2.2s"),
    ),
    // vcge.f32 q0, q1, q2
    (
        0xF302_0E44,
        true,
        false,
        host_fp!("fcmge v0.4s, v1.4s, v2.4s"),
    ),
    // vcgt.f32 d0, d2, d4
    (
        0xF322_0E04,
        false,
        false,
        host_fp!("fcmgt v0.2s, v1.2s, v2.2s"),
    ),
    // vcgt.f32 q0, q1, q2
    (
        0xF322_0E44,
        true,
        false,
        host_fp!("fcmgt v0.4s, v1.4s, v2.4s"),
    ),
    // vacge.f32 d0, d2, d4
    (
        0xF302_0E14,
        false,
        false,
        host_fp!("facge v0.2s, v1.2s, v2.2s"),
    ),
    // vacge.f32 q0, q1, q2
    (
        0xF302_0E54,
        true,
        false,
        host_fp!("facge v0.4s, v1.4s, v2.4s"),
    ),
    // vacgt.f32 d0, d2, d4
    (
        0xF322_0E14,
        false,
        false,
        host_fp!("facgt v0.2s, v1.2s, v2.2s"),
    ),
    // vacgt.f32 q0, q1, q2
    (
        0xF322_0E54,
        true,
        false,
        host_fp!("facgt v0.4s, v1.4s, v2.4s"),
    ),
    // vrecps.f32 d0, d2, d4
    (
        0xF202_0F14,
        false,
        true,
        host_fp!(
            "fmul v3.2s, v1.2s, v2.2s",
            "fmov v4.2s, #2.0",
            "fsub v0.2s, v4.2s, v3.2s"
        ),
    ),
    // vrecps.f32 q0, q1, q2
    (
        0xF202_0F54,
        true,
        true,
        host_fp!(
            "fmul v3.4s, v1.4s, v2.4s",
            "fmov v4.4s, #2.0",
            "fsub v0.4s, v4.4s, v3.4s"
        ),
    ),
    // vrsqrts.f32 d0, d2, d4
    (
        0xF222_0F14,
        false,
        true,
        host_fp!(
            "fmul v3.2s, v1.2s, v2.2s",
            "fmov v4.2s, #3.0",
            "fsub v3.2s, v4.2s, v3.2s",
            "fmov v4.2s, #0.5",
            "fmul v0.2s, v3.2s, v4.2s"
        ),
    ),
    // vrsqrts.f32 q0, q1, q2
    (
        0xF222_0F54,
        true,
        true,
        host_fp!(
            "fmul v3.4s, v1.4s, v2.4s",
            "fmov v4.4s, #3.0",
            "fsub v3.4s, v4.4s, v3.4s",
            "fmov v4.4s, #0.5",
            "fmul v0.4s, v3.4s, v4.4s"
        ),
    ),
    // vpadd.f32 d0, d2, d4
    (
        0xF302_0D04,
        false,
        false,
        host_fp!("faddp v0.2s, v1.2s, v2.2s"),
    ),
    // vpmax.f32 d0, d2, d4
    (
        0xF302_0F04,
        false,
        false,
        host_fp!("fmaxp v0.2s, v1.2s, v2.2s"),
    ),
    // vpmin.f32 d0, d2, d4
    (
        0xF322_0F04,
        false,
        false,
        host_fp!("fminp v0.2s, v1.2s, v2.2s"),
    ),
    // vabs.f32 d0, d4
    (0xF3B9_0704, false, false, host_fp!("fabs v0.2s, v2.2s")),
    // vabs.f32 q0, q2
    (0xF3B9_0744, true, false, host_fp!("fabs v0.4s, v2.4s")),
    // vneg.f32 d0, d4
    (0xF3B9_0784, false, false, host_fp!("fneg v0.2s, v2.2s")),
    // vneg.f32 q0, q2
    (0xF3B9_07C4, true, false, host_fp!("fneg v0.4s, v2.4s")),
    // vceq.f32 d0, d4, #0
    (
        0xF3B9_0504,
        false,
        false,
        host_fp!("fcmeq v0.2s, v2.2s, #0.0"),
    ),
    // vceq.f32 q0, q2, #0
    (
        0xF3B9_0544,
        true,
        false,
        host_fp!("fcmeq v0.4s, v2.4s, #0.0"),
    ),
    // vcge.f32 d0, d4, #0
    (
        0xF3B9_0484,
        false,
        false,
        host_fp!("fcmge v0.2s, v2.2s, #0.0"),
    ),
    // vcge.f32 q0, q2, #0
    (
        0xF3B9_04C4,
        true,
        false,
        host_fp!("fcmge v0.4s, v2.4s, #0.0"),
    ),
    // vcgt.f32 d0, d4, #0
    (
        0xF3B9_0404,
        false,
        false,
        host_fp!("fcmgt v0.2s, v2.2s, #0.0"),
    ),
    // vcgt.f32 q0, q2, #0
    (
        0xF3B9_0444,
        true,
        false,
        host_fp!("fcmgt v0.4s, v2.4s, #0.0"),
    ),
    // vcle.f32 d0, d4, #0
    (
        0xF3B9_0584,
        false,
        false,
        host_fp!("fcmle v0.2s, v2.2s, #0.0"),
    ),
    // vcle.f32 q0, q2, #0
    (
        0xF3B9_05C4,
        true,
        false,
        host_fp!("fcmle v0.4s, v2.4s, #0.0"),
    ),
    // vclt.f32 d0, d4, #0
    (
        0xF3B9_0604,
        false,
        false,
        host_fp!("fcmlt v0.2s, v2.2s, #0.0"),
    ),
    // vclt.f32 q0, q2, #0
    (
        0xF3B9_0644,
        true,
        false,
        host_fp!("fcmlt v0.4s, v2.4s, #0.0"),
    ),
    // vrecpe.f32 d0, d4
    (0xF3BB_0504, false, false, host_fp!("frecpe v0.2s, v2.2s")),
    // vrecpe.f32 q0, q2
    (0xF3BB_0544, true, false, host_fp!("frecpe v0.4s, v2.4s")),
    // vrecpe.u32 d0, d4
    (0xF3BB_0404, false, false, host_fp!("urecpe v0.2s, v2.2s")),
    // vrecpe.u32 q0, q2
    (0xF3BB_0444, true, false, host_fp!("urecpe v0.4s, v2.4s")),
    // vrsqrte.f32 d0, d4
    (0xF3BB_0584, false, false, host_fp!("frsqrte v0.2s, v2.2s")),
    // vrsqrte.f32 q0, q2
    (0xF3BB_05C4, true, false, host_fp!("frsqrte v0.4s, v2.4s")),
    // vrsqrte.u32 d0, d4
    (0xF3BB_0484, false, false, host_fp!("ursqrte v0.2s, v2.2s")),
    // vrsqrte.u32 q0, q2
    (0xF3BB_04C4, true, false, host_fp!("ursqrte v0.4s, v2.4s")),
    // vcvt.s32.f32 d0, d4
    (0xF3BB_0704, false, false, host_fp!("fcvtzs v0.2s, v2.2s")),
    // vcvt.s32.f32 q0, q2
    (0xF3BB_0744, true, false, host_fp!("fcvtzs v0.4s, v2.4s")),
    // vcvt.u32.f32 d0, d4
    (0xF3BB_0784, false, false, host_fp!("fcvtzu v0.2s, v2.2s")),
    // vcvt.u32.f32 q0, q2
    (0xF3BB_07C4, true, false, host_fp!("fcvtzu v0.4s, v2.4s")),
    // vcvt.f32.s32 d0, d4
    (0xF3BB_0604, false, false, host_fp!("scvtf v0.2s, v2.2s")),
    // vcvt.f32.s32 q0, q2
    (0xF3BB_0644, true, false, host_fp!("scvtf v0.4s, v2.4s")),
    // vcvt.f32.u32 d0, d4
    (0xF3BB_0684, false, false, host_fp!("ucvtf v0.2s, v2.2s")),
    // vcvt.f32.u32 q0, q2
    (0xF3BB_06C4, true, false, host_fp!("ucvtf v0.4s, v2.4s")),
    // vcvta.s32.f32 d0, d4
    (0xF3BB_0004, false, false, host_fp!("fcvtas v0.2s, v2.2s")),
    // vcvta.s32.f32 q0, q2
    (0xF3BB_0044, true, false, host_fp!("fcvtas v0.4s, v2.4s")),
    // vcvta.u32.f32 d0, d4
    (0xF3BB_0084, false, false, host_fp!("fcvtau v0.2s, v2.2s")),
    // vcvta.u32.f32 q0, q2
    (0xF3BB_00C4, true, false, host_fp!("fcvtau v0.4s, v2.4s")),
    // vcvtn.s32.f32 d0, d4
    (0xF3BB_0104, false, false, host_fp!("fcvtns v0.2s, v2.2s")),
    // vcvtn.s32.f32 q0, q2
    (0xF3BB_0144, true, false, host_fp!("fcvtns v0.4s, v2.4s")),
    // vcvtn.u32.f32 d0, d4
    (0xF3BB_0184, false, false, host_fp!("fcvtnu v0.2s, v2.2s")),
    // vcvtn.u32.f32 q0, q2
    (0xF3BB_01C4, true, false, host_fp!("fcvtnu v0.4s, v2.4s")),
    // vcvtp.s32.f32 d0, d4
    (0xF3BB_0204, false, false, host_fp!("fcvtps v0.2s, v2.2s")),
    // vcvtp.s32.f32 q0, q2
    (0xF3BB_0244, true, false, host_fp!("fcvtps v0.4s, v2.4s")),
    // vcvtp.u32.f32 d0, d4
    (0xF3BB_0284, false, false, host_fp!("fcvtpu v0.2s, v2.2s")),
    // vcvtp.u32.f32 q0, q2
    (0xF3BB_02C4, true, false, host_fp!("fcvtpu v0.4s, v2.4s")),
    // vcvtm.s32.f32 d0, d4
    (0xF3BB_0304, false, false, host_fp!("fcvtms v0.2s, v2.2s")),
    // vcvtm.s32.f32 q0, q2
    (0xF3BB_0344, true, false, host_fp!("fcvtms v0.4s, v2.4s")),
    // vcvtm.u32.f32 d0, d4
    (0xF3BB_0384, false, false, host_fp!("fcvtmu v0.2s, v2.2s")),
    // vcvtm.u32.f32 q0, q2
    (0xF3BB_03C4, true, false, host_fp!("fcvtmu v0.4s, v2.4s")),
    // vrintn.f32 d0, d4
    (0xF3BA_0404, false, false, host_fp!("frintn v0.2s, v2.2s")),
    // vrintn.f32 q0, q2
    (0xF3BA_0444, true, false, host_fp!("frintn v0.4s, v2.4s")),
    // vrintx.f32 d0, d4
    (0xF3BA_0484, false, false, host_fp!("frintx v0.2s, v2.2s")),
    // vrintx.f32 q0, q2
    (0xF3BA_04C4, true, false, host_fp!("frintx v0.4s, v2.4s")),
    // vrinta.f32 d0, d4
    (0xF3BA_0504, false, false, host_fp!("frinta v0.2s, v2.2s")),
    // vrinta.f32 q0, q2
    (0xF3BA_0544, true, false, host_fp!("frinta v0.4s, v2.4s")),
    // vrintz.f32 d0, d4
    (0xF3BA_0584, false, false, host_fp!("frintz v0.2s, v2.2s")),
    // vrintz.f32 q0, q2
    (0xF3BA_05C4, true, false, host_fp!("frintz v0.4s, v2.4s")),
    // vrintm.f32 d0, d4
    (0xF3BA_0684, false, false, host_fp!("frintm v0.2s, v2.2s")),
    // vrintm.f32 q0, q2
    (0xF3BA_06C4, true, false, host_fp!("frintm v0.4s, v2.4s")),
    // vrintp.f32 d0, d4
    (0xF3BA_0784, false, false, host_fp!("frintp v0.2s, v2.2s")),
    // vrintp.f32 q0, q2
    (0xF3BA_07C4, true, false, host_fp!("frintp v0.4s, v2.4s")),
    // vcvt.s32.f32 d0, d4, #1
    (
        0xF2BF_0F14,
        false,
        false,
        host_fp!("fcvtzs v0.2s, v2.2s, #1"),
    ),
    // vcvt.s32.f32 q0, q2, #1
    (
        0xF2BF_0F54,
        true,
        false,
        host_fp!("fcvtzs v0.4s, v2.4s, #1"),
    ),
    // vcvt.u32.f32 d0, d4, #16
    (
        0xF3B0_0F14,
        false,
        false,
        host_fp!("fcvtzu v0.2s, v2.2s, #16"),
    ),
    // vcvt.u32.f32 q0, q2, #16
    (
        0xF3B0_0F54,
        true,
        false,
        host_fp!("fcvtzu v0.4s, v2.4s, #16"),
    ),
    // vcvt.s32.f32 d0, d4, #32
    (
        0xF2A0_0F14,
        false,
        false,
        host_fp!("fcvtzs v0.2s, v2.2s, #32"),
    ),
    // vcvt.s32.f32 q0, q2, #32
    (
        0xF2A0_0F54,
        true,
        false,
        host_fp!("fcvtzs v0.4s, v2.4s, #32"),
    ),
    // vcvt.f32.s32 d0, d4, #1
    (
        0xF2BF_0E14,
        false,
        false,
        host_fp!("scvtf v0.2s, v2.2s, #1"),
    ),
    // vcvt.f32.s32 q0, q2, #1
    (0xF2BF_0E54, true, false, host_fp!("scvtf v0.4s, v2.4s, #1")),
    // vcvt.f32.u32 d0, d4, #31
    (
        0xF3A1_0E14,
        false,
        false,
        host_fp!("ucvtf v0.2s, v2.2s, #31"),
    ),
    // vcvt.f32.u32 q0, q2, #31
    (
        0xF3A1_0E54,
        true,
        false,
        host_fp!("ucvtf v0.4s, v2.4s, #31"),
    ),
    // vcvt.f32.s32 d0, d4, #32
    (
        0xF2A0_0E14,
        false,
        false,
        host_fp!("scvtf v0.2s, v2.2s, #32"),
    ),
    // vcvt.f32.s32 q0, q2, #32
    (
        0xF2A0_0E54,
        true,
        false,
        host_fp!("scvtf v0.4s, v2.4s, #32"),
    ),
];

const N: usize = 4_000;

#[test]
fn three_same_integer_and_bitwise_match_the_host() {
    let mut rng = Rng(0x5EED_0FAE_0F12_3456);
    for &(word, q, host) in CASES {
        let mut m = FlatMemory::new(0x1000, 4);
        m.put_words(0x1000, &[word]);
        let built = build_block(&m, 0x1000, ItState::NONE, 1, &|_| false).unwrap();
        for _ in 0..N {
            let regs = [rng.vector(), rng.vector(), rng.vector()];
            let mut s = GuestState::new();
            s.r[15] = 0x1000;
            for (i, &x) in regs.iter().enumerate() {
                s.set_q(i, x);
            }
            let flow = exec_block(&mut s, &mut m, &built.block);
            assert!(
                matches!(flow, Flow::Goto { key: 0x1004, .. }),
                "{word:#010x}: {flow:?}\n{}",
                built.block
            );
            let (want, fpsr) = host(regs);
            let (got, want) = if q {
                (s.q(0), want)
            } else {
                (u128::from(s.d(0)), want & u128::from(u64::MAX))
            };
            let ctx = format!(
                "{word:#010x} on {:#034x} {:#034x} {:#034x}",
                regs[0], regs[1], regs[2]
            );
            assert_eq!(got, want, "{ctx}");
            assert_eq!(
                (s.fpscr >> 27) & 1,
                ((fpsr >> 27) & 1) as u32,
                "QC of {ctx}"
            );
            assert_eq!((s.q(1), s.q(2)), (regs[1], regs[2]), "sources of {ctx}");
            if !q {
                assert_eq!(s.q(0) >> 64, regs[0] >> 64, "the other half of {ctx}");
            }
        }
    }
}

#[test]
fn float_forms_match_the_host_in_standard_mode() {
    let mut rng = Rng(0xF10A_7000_5EED_0001);
    for &(word, q, finite, host) in FLOAT_CASES {
        let mut m = FlatMemory::new(0x1000, 4);
        m.put_words(0x1000, &[word]);
        let built = build_block(&m, 0x1000, ItState::NONE, 1, &|_| false).unwrap();
        for _ in 0..N {
            let regs = [rng.floats(finite), rng.floats(finite), rng.floats(finite)];
            let mut s = GuestState::new();
            s.r[15] = 0x1000;
            // the guest's own FPSCR mode must not matter: random RMode, FZ and DN
            s.fpscr = (rng.next() as u32) & 0x03C0_0000;
            let mode = s.fpscr;
            for (i, &x) in regs.iter().enumerate() {
                s.set_q(i, x);
            }
            let flow = exec_block(&mut s, &mut m, &built.block);
            assert!(
                matches!(flow, Flow::Goto { key: 0x1004, .. }),
                "{word:#010x}: {flow:?}\n{}",
                built.block
            );
            let (want, fpsr) = host(regs);
            let (got, want) = if q {
                (s.q(0), want)
            } else {
                (u128::from(s.d(0)), want & u128::from(u64::MAX))
            };
            let ctx = format!(
                "{word:#010x} on {:#034x} {:#034x} {:#034x}",
                regs[0], regs[1], regs[2]
            );
            assert_eq!(got, want, "{ctx}");
            assert_eq!(s.fpscr & 0x9F, (fpsr & 0x9F) as u32, "flags of {ctx}");
            assert_eq!(s.fpscr & !0x9F, mode, "FPSCR of {ctx}");
        }
    }
}
