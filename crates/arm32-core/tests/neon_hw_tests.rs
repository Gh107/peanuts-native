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
/// (arm32.md §4.6), so their host sequences are `fmul` then the subtraction; AArch32 makes infinity × 0 a zero product,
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

const SHIFT_IMM_CASES: &[Case] = &[
    // vshr.s8 d0, d4, #1
    (0xF28F_0014, false, host!("sshr v0.8b, v2.8b, #1")),
    // vshr.s8 q0, q2, #1
    (0xF28F_0054, true, host!("sshr v0.16b, v2.16b, #1")),
    // vshr.s8 d0, d4, #4
    (0xF28C_0014, false, host!("sshr v0.8b, v2.8b, #4")),
    // vshr.s8 q0, q2, #4
    (0xF28C_0054, true, host!("sshr v0.16b, v2.16b, #4")),
    // vshr.s8 d0, d4, #8
    (0xF288_0014, false, host!("sshr v0.8b, v2.8b, #8")),
    // vshr.s8 q0, q2, #8
    (0xF288_0054, true, host!("sshr v0.16b, v2.16b, #8")),
    // vshr.s16 d0, d4, #1
    (0xF29F_0014, false, host!("sshr v0.4h, v2.4h, #1")),
    // vshr.s16 q0, q2, #1
    (0xF29F_0054, true, host!("sshr v0.8h, v2.8h, #1")),
    // vshr.s16 d0, d4, #8
    (0xF298_0014, false, host!("sshr v0.4h, v2.4h, #8")),
    // vshr.s16 q0, q2, #8
    (0xF298_0054, true, host!("sshr v0.8h, v2.8h, #8")),
    // vshr.s16 d0, d4, #16
    (0xF290_0014, false, host!("sshr v0.4h, v2.4h, #16")),
    // vshr.s16 q0, q2, #16
    (0xF290_0054, true, host!("sshr v0.8h, v2.8h, #16")),
    // vshr.s32 d0, d4, #1
    (0xF2BF_0014, false, host!("sshr v0.2s, v2.2s, #1")),
    // vshr.s32 q0, q2, #1
    (0xF2BF_0054, true, host!("sshr v0.4s, v2.4s, #1")),
    // vshr.s32 d0, d4, #16
    (0xF2B0_0014, false, host!("sshr v0.2s, v2.2s, #16")),
    // vshr.s32 q0, q2, #16
    (0xF2B0_0054, true, host!("sshr v0.4s, v2.4s, #16")),
    // vshr.s32 d0, d4, #32
    (0xF2A0_0014, false, host!("sshr v0.2s, v2.2s, #32")),
    // vshr.s32 q0, q2, #32
    (0xF2A0_0054, true, host!("sshr v0.4s, v2.4s, #32")),
    // vshr.s64 d0, d4, #1
    (0xF2BF_0094, false, host!("sshr d0, d2, #1")),
    // vshr.s64 q0, q2, #1
    (0xF2BF_00D4, true, host!("sshr v0.2d, v2.2d, #1")),
    // vshr.s64 d0, d4, #32
    (0xF2A0_0094, false, host!("sshr d0, d2, #32")),
    // vshr.s64 q0, q2, #32
    (0xF2A0_00D4, true, host!("sshr v0.2d, v2.2d, #32")),
    // vshr.s64 d0, d4, #64
    (0xF280_0094, false, host!("sshr d0, d2, #64")),
    // vshr.s64 q0, q2, #64
    (0xF280_00D4, true, host!("sshr v0.2d, v2.2d, #64")),
    // vshr.u8 d0, d4, #1
    (0xF38F_0014, false, host!("ushr v0.8b, v2.8b, #1")),
    // vshr.u8 q0, q2, #1
    (0xF38F_0054, true, host!("ushr v0.16b, v2.16b, #1")),
    // vshr.u8 d0, d4, #4
    (0xF38C_0014, false, host!("ushr v0.8b, v2.8b, #4")),
    // vshr.u8 q0, q2, #4
    (0xF38C_0054, true, host!("ushr v0.16b, v2.16b, #4")),
    // vshr.u8 d0, d4, #8
    (0xF388_0014, false, host!("ushr v0.8b, v2.8b, #8")),
    // vshr.u8 q0, q2, #8
    (0xF388_0054, true, host!("ushr v0.16b, v2.16b, #8")),
    // vshr.u16 d0, d4, #1
    (0xF39F_0014, false, host!("ushr v0.4h, v2.4h, #1")),
    // vshr.u16 q0, q2, #1
    (0xF39F_0054, true, host!("ushr v0.8h, v2.8h, #1")),
    // vshr.u16 d0, d4, #8
    (0xF398_0014, false, host!("ushr v0.4h, v2.4h, #8")),
    // vshr.u16 q0, q2, #8
    (0xF398_0054, true, host!("ushr v0.8h, v2.8h, #8")),
    // vshr.u16 d0, d4, #16
    (0xF390_0014, false, host!("ushr v0.4h, v2.4h, #16")),
    // vshr.u16 q0, q2, #16
    (0xF390_0054, true, host!("ushr v0.8h, v2.8h, #16")),
    // vshr.u32 d0, d4, #1
    (0xF3BF_0014, false, host!("ushr v0.2s, v2.2s, #1")),
    // vshr.u32 q0, q2, #1
    (0xF3BF_0054, true, host!("ushr v0.4s, v2.4s, #1")),
    // vshr.u32 d0, d4, #16
    (0xF3B0_0014, false, host!("ushr v0.2s, v2.2s, #16")),
    // vshr.u32 q0, q2, #16
    (0xF3B0_0054, true, host!("ushr v0.4s, v2.4s, #16")),
    // vshr.u32 d0, d4, #32
    (0xF3A0_0014, false, host!("ushr v0.2s, v2.2s, #32")),
    // vshr.u32 q0, q2, #32
    (0xF3A0_0054, true, host!("ushr v0.4s, v2.4s, #32")),
    // vshr.u64 d0, d4, #1
    (0xF3BF_0094, false, host!("ushr d0, d2, #1")),
    // vshr.u64 q0, q2, #1
    (0xF3BF_00D4, true, host!("ushr v0.2d, v2.2d, #1")),
    // vshr.u64 d0, d4, #32
    (0xF3A0_0094, false, host!("ushr d0, d2, #32")),
    // vshr.u64 q0, q2, #32
    (0xF3A0_00D4, true, host!("ushr v0.2d, v2.2d, #32")),
    // vshr.u64 d0, d4, #64
    (0xF380_0094, false, host!("ushr d0, d2, #64")),
    // vshr.u64 q0, q2, #64
    (0xF380_00D4, true, host!("ushr v0.2d, v2.2d, #64")),
    // vsra.s8 d0, d4, #1
    (0xF28F_0114, false, host!("ssra v0.8b, v2.8b, #1")),
    // vsra.s8 q0, q2, #1
    (0xF28F_0154, true, host!("ssra v0.16b, v2.16b, #1")),
    // vsra.s8 d0, d4, #4
    (0xF28C_0114, false, host!("ssra v0.8b, v2.8b, #4")),
    // vsra.s8 q0, q2, #4
    (0xF28C_0154, true, host!("ssra v0.16b, v2.16b, #4")),
    // vsra.s8 d0, d4, #8
    (0xF288_0114, false, host!("ssra v0.8b, v2.8b, #8")),
    // vsra.s8 q0, q2, #8
    (0xF288_0154, true, host!("ssra v0.16b, v2.16b, #8")),
    // vsra.s16 d0, d4, #1
    (0xF29F_0114, false, host!("ssra v0.4h, v2.4h, #1")),
    // vsra.s16 q0, q2, #1
    (0xF29F_0154, true, host!("ssra v0.8h, v2.8h, #1")),
    // vsra.s16 d0, d4, #8
    (0xF298_0114, false, host!("ssra v0.4h, v2.4h, #8")),
    // vsra.s16 q0, q2, #8
    (0xF298_0154, true, host!("ssra v0.8h, v2.8h, #8")),
    // vsra.s16 d0, d4, #16
    (0xF290_0114, false, host!("ssra v0.4h, v2.4h, #16")),
    // vsra.s16 q0, q2, #16
    (0xF290_0154, true, host!("ssra v0.8h, v2.8h, #16")),
    // vsra.s32 d0, d4, #1
    (0xF2BF_0114, false, host!("ssra v0.2s, v2.2s, #1")),
    // vsra.s32 q0, q2, #1
    (0xF2BF_0154, true, host!("ssra v0.4s, v2.4s, #1")),
    // vsra.s32 d0, d4, #16
    (0xF2B0_0114, false, host!("ssra v0.2s, v2.2s, #16")),
    // vsra.s32 q0, q2, #16
    (0xF2B0_0154, true, host!("ssra v0.4s, v2.4s, #16")),
    // vsra.s32 d0, d4, #32
    (0xF2A0_0114, false, host!("ssra v0.2s, v2.2s, #32")),
    // vsra.s32 q0, q2, #32
    (0xF2A0_0154, true, host!("ssra v0.4s, v2.4s, #32")),
    // vsra.s64 d0, d4, #1
    (0xF2BF_0194, false, host!("ssra d0, d2, #1")),
    // vsra.s64 q0, q2, #1
    (0xF2BF_01D4, true, host!("ssra v0.2d, v2.2d, #1")),
    // vsra.s64 d0, d4, #32
    (0xF2A0_0194, false, host!("ssra d0, d2, #32")),
    // vsra.s64 q0, q2, #32
    (0xF2A0_01D4, true, host!("ssra v0.2d, v2.2d, #32")),
    // vsra.s64 d0, d4, #64
    (0xF280_0194, false, host!("ssra d0, d2, #64")),
    // vsra.s64 q0, q2, #64
    (0xF280_01D4, true, host!("ssra v0.2d, v2.2d, #64")),
    // vsra.u8 d0, d4, #1
    (0xF38F_0114, false, host!("usra v0.8b, v2.8b, #1")),
    // vsra.u8 q0, q2, #1
    (0xF38F_0154, true, host!("usra v0.16b, v2.16b, #1")),
    // vsra.u8 d0, d4, #4
    (0xF38C_0114, false, host!("usra v0.8b, v2.8b, #4")),
    // vsra.u8 q0, q2, #4
    (0xF38C_0154, true, host!("usra v0.16b, v2.16b, #4")),
    // vsra.u8 d0, d4, #8
    (0xF388_0114, false, host!("usra v0.8b, v2.8b, #8")),
    // vsra.u8 q0, q2, #8
    (0xF388_0154, true, host!("usra v0.16b, v2.16b, #8")),
    // vsra.u16 d0, d4, #1
    (0xF39F_0114, false, host!("usra v0.4h, v2.4h, #1")),
    // vsra.u16 q0, q2, #1
    (0xF39F_0154, true, host!("usra v0.8h, v2.8h, #1")),
    // vsra.u16 d0, d4, #8
    (0xF398_0114, false, host!("usra v0.4h, v2.4h, #8")),
    // vsra.u16 q0, q2, #8
    (0xF398_0154, true, host!("usra v0.8h, v2.8h, #8")),
    // vsra.u16 d0, d4, #16
    (0xF390_0114, false, host!("usra v0.4h, v2.4h, #16")),
    // vsra.u16 q0, q2, #16
    (0xF390_0154, true, host!("usra v0.8h, v2.8h, #16")),
    // vsra.u32 d0, d4, #1
    (0xF3BF_0114, false, host!("usra v0.2s, v2.2s, #1")),
    // vsra.u32 q0, q2, #1
    (0xF3BF_0154, true, host!("usra v0.4s, v2.4s, #1")),
    // vsra.u32 d0, d4, #16
    (0xF3B0_0114, false, host!("usra v0.2s, v2.2s, #16")),
    // vsra.u32 q0, q2, #16
    (0xF3B0_0154, true, host!("usra v0.4s, v2.4s, #16")),
    // vsra.u32 d0, d4, #32
    (0xF3A0_0114, false, host!("usra v0.2s, v2.2s, #32")),
    // vsra.u32 q0, q2, #32
    (0xF3A0_0154, true, host!("usra v0.4s, v2.4s, #32")),
    // vsra.u64 d0, d4, #1
    (0xF3BF_0194, false, host!("usra d0, d2, #1")),
    // vsra.u64 q0, q2, #1
    (0xF3BF_01D4, true, host!("usra v0.2d, v2.2d, #1")),
    // vsra.u64 d0, d4, #32
    (0xF3A0_0194, false, host!("usra d0, d2, #32")),
    // vsra.u64 q0, q2, #32
    (0xF3A0_01D4, true, host!("usra v0.2d, v2.2d, #32")),
    // vsra.u64 d0, d4, #64
    (0xF380_0194, false, host!("usra d0, d2, #64")),
    // vsra.u64 q0, q2, #64
    (0xF380_01D4, true, host!("usra v0.2d, v2.2d, #64")),
    // vrshr.s8 d0, d4, #1
    (0xF28F_0214, false, host!("srshr v0.8b, v2.8b, #1")),
    // vrshr.s8 q0, q2, #1
    (0xF28F_0254, true, host!("srshr v0.16b, v2.16b, #1")),
    // vrshr.s8 d0, d4, #4
    (0xF28C_0214, false, host!("srshr v0.8b, v2.8b, #4")),
    // vrshr.s8 q0, q2, #4
    (0xF28C_0254, true, host!("srshr v0.16b, v2.16b, #4")),
    // vrshr.s8 d0, d4, #8
    (0xF288_0214, false, host!("srshr v0.8b, v2.8b, #8")),
    // vrshr.s8 q0, q2, #8
    (0xF288_0254, true, host!("srshr v0.16b, v2.16b, #8")),
    // vrshr.s16 d0, d4, #1
    (0xF29F_0214, false, host!("srshr v0.4h, v2.4h, #1")),
    // vrshr.s16 q0, q2, #1
    (0xF29F_0254, true, host!("srshr v0.8h, v2.8h, #1")),
    // vrshr.s16 d0, d4, #8
    (0xF298_0214, false, host!("srshr v0.4h, v2.4h, #8")),
    // vrshr.s16 q0, q2, #8
    (0xF298_0254, true, host!("srshr v0.8h, v2.8h, #8")),
    // vrshr.s16 d0, d4, #16
    (0xF290_0214, false, host!("srshr v0.4h, v2.4h, #16")),
    // vrshr.s16 q0, q2, #16
    (0xF290_0254, true, host!("srshr v0.8h, v2.8h, #16")),
    // vrshr.s32 d0, d4, #1
    (0xF2BF_0214, false, host!("srshr v0.2s, v2.2s, #1")),
    // vrshr.s32 q0, q2, #1
    (0xF2BF_0254, true, host!("srshr v0.4s, v2.4s, #1")),
    // vrshr.s32 d0, d4, #16
    (0xF2B0_0214, false, host!("srshr v0.2s, v2.2s, #16")),
    // vrshr.s32 q0, q2, #16
    (0xF2B0_0254, true, host!("srshr v0.4s, v2.4s, #16")),
    // vrshr.s32 d0, d4, #32
    (0xF2A0_0214, false, host!("srshr v0.2s, v2.2s, #32")),
    // vrshr.s32 q0, q2, #32
    (0xF2A0_0254, true, host!("srshr v0.4s, v2.4s, #32")),
    // vrshr.s64 d0, d4, #1
    (0xF2BF_0294, false, host!("srshr d0, d2, #1")),
    // vrshr.s64 q0, q2, #1
    (0xF2BF_02D4, true, host!("srshr v0.2d, v2.2d, #1")),
    // vrshr.s64 d0, d4, #32
    (0xF2A0_0294, false, host!("srshr d0, d2, #32")),
    // vrshr.s64 q0, q2, #32
    (0xF2A0_02D4, true, host!("srshr v0.2d, v2.2d, #32")),
    // vrshr.s64 d0, d4, #64
    (0xF280_0294, false, host!("srshr d0, d2, #64")),
    // vrshr.s64 q0, q2, #64
    (0xF280_02D4, true, host!("srshr v0.2d, v2.2d, #64")),
    // vrshr.u8 d0, d4, #1
    (0xF38F_0214, false, host!("urshr v0.8b, v2.8b, #1")),
    // vrshr.u8 q0, q2, #1
    (0xF38F_0254, true, host!("urshr v0.16b, v2.16b, #1")),
    // vrshr.u8 d0, d4, #4
    (0xF38C_0214, false, host!("urshr v0.8b, v2.8b, #4")),
    // vrshr.u8 q0, q2, #4
    (0xF38C_0254, true, host!("urshr v0.16b, v2.16b, #4")),
    // vrshr.u8 d0, d4, #8
    (0xF388_0214, false, host!("urshr v0.8b, v2.8b, #8")),
    // vrshr.u8 q0, q2, #8
    (0xF388_0254, true, host!("urshr v0.16b, v2.16b, #8")),
    // vrshr.u16 d0, d4, #1
    (0xF39F_0214, false, host!("urshr v0.4h, v2.4h, #1")),
    // vrshr.u16 q0, q2, #1
    (0xF39F_0254, true, host!("urshr v0.8h, v2.8h, #1")),
    // vrshr.u16 d0, d4, #8
    (0xF398_0214, false, host!("urshr v0.4h, v2.4h, #8")),
    // vrshr.u16 q0, q2, #8
    (0xF398_0254, true, host!("urshr v0.8h, v2.8h, #8")),
    // vrshr.u16 d0, d4, #16
    (0xF390_0214, false, host!("urshr v0.4h, v2.4h, #16")),
    // vrshr.u16 q0, q2, #16
    (0xF390_0254, true, host!("urshr v0.8h, v2.8h, #16")),
    // vrshr.u32 d0, d4, #1
    (0xF3BF_0214, false, host!("urshr v0.2s, v2.2s, #1")),
    // vrshr.u32 q0, q2, #1
    (0xF3BF_0254, true, host!("urshr v0.4s, v2.4s, #1")),
    // vrshr.u32 d0, d4, #16
    (0xF3B0_0214, false, host!("urshr v0.2s, v2.2s, #16")),
    // vrshr.u32 q0, q2, #16
    (0xF3B0_0254, true, host!("urshr v0.4s, v2.4s, #16")),
    // vrshr.u32 d0, d4, #32
    (0xF3A0_0214, false, host!("urshr v0.2s, v2.2s, #32")),
    // vrshr.u32 q0, q2, #32
    (0xF3A0_0254, true, host!("urshr v0.4s, v2.4s, #32")),
    // vrshr.u64 d0, d4, #1
    (0xF3BF_0294, false, host!("urshr d0, d2, #1")),
    // vrshr.u64 q0, q2, #1
    (0xF3BF_02D4, true, host!("urshr v0.2d, v2.2d, #1")),
    // vrshr.u64 d0, d4, #32
    (0xF3A0_0294, false, host!("urshr d0, d2, #32")),
    // vrshr.u64 q0, q2, #32
    (0xF3A0_02D4, true, host!("urshr v0.2d, v2.2d, #32")),
    // vrshr.u64 d0, d4, #64
    (0xF380_0294, false, host!("urshr d0, d2, #64")),
    // vrshr.u64 q0, q2, #64
    (0xF380_02D4, true, host!("urshr v0.2d, v2.2d, #64")),
    // vrsra.s8 d0, d4, #1
    (0xF28F_0314, false, host!("srsra v0.8b, v2.8b, #1")),
    // vrsra.s8 q0, q2, #1
    (0xF28F_0354, true, host!("srsra v0.16b, v2.16b, #1")),
    // vrsra.s8 d0, d4, #4
    (0xF28C_0314, false, host!("srsra v0.8b, v2.8b, #4")),
    // vrsra.s8 q0, q2, #4
    (0xF28C_0354, true, host!("srsra v0.16b, v2.16b, #4")),
    // vrsra.s8 d0, d4, #8
    (0xF288_0314, false, host!("srsra v0.8b, v2.8b, #8")),
    // vrsra.s8 q0, q2, #8
    (0xF288_0354, true, host!("srsra v0.16b, v2.16b, #8")),
    // vrsra.s16 d0, d4, #1
    (0xF29F_0314, false, host!("srsra v0.4h, v2.4h, #1")),
    // vrsra.s16 q0, q2, #1
    (0xF29F_0354, true, host!("srsra v0.8h, v2.8h, #1")),
    // vrsra.s16 d0, d4, #8
    (0xF298_0314, false, host!("srsra v0.4h, v2.4h, #8")),
    // vrsra.s16 q0, q2, #8
    (0xF298_0354, true, host!("srsra v0.8h, v2.8h, #8")),
    // vrsra.s16 d0, d4, #16
    (0xF290_0314, false, host!("srsra v0.4h, v2.4h, #16")),
    // vrsra.s16 q0, q2, #16
    (0xF290_0354, true, host!("srsra v0.8h, v2.8h, #16")),
    // vrsra.s32 d0, d4, #1
    (0xF2BF_0314, false, host!("srsra v0.2s, v2.2s, #1")),
    // vrsra.s32 q0, q2, #1
    (0xF2BF_0354, true, host!("srsra v0.4s, v2.4s, #1")),
    // vrsra.s32 d0, d4, #16
    (0xF2B0_0314, false, host!("srsra v0.2s, v2.2s, #16")),
    // vrsra.s32 q0, q2, #16
    (0xF2B0_0354, true, host!("srsra v0.4s, v2.4s, #16")),
    // vrsra.s32 d0, d4, #32
    (0xF2A0_0314, false, host!("srsra v0.2s, v2.2s, #32")),
    // vrsra.s32 q0, q2, #32
    (0xF2A0_0354, true, host!("srsra v0.4s, v2.4s, #32")),
    // vrsra.s64 d0, d4, #1
    (0xF2BF_0394, false, host!("srsra d0, d2, #1")),
    // vrsra.s64 q0, q2, #1
    (0xF2BF_03D4, true, host!("srsra v0.2d, v2.2d, #1")),
    // vrsra.s64 d0, d4, #32
    (0xF2A0_0394, false, host!("srsra d0, d2, #32")),
    // vrsra.s64 q0, q2, #32
    (0xF2A0_03D4, true, host!("srsra v0.2d, v2.2d, #32")),
    // vrsra.s64 d0, d4, #64
    (0xF280_0394, false, host!("srsra d0, d2, #64")),
    // vrsra.s64 q0, q2, #64
    (0xF280_03D4, true, host!("srsra v0.2d, v2.2d, #64")),
    // vrsra.u8 d0, d4, #1
    (0xF38F_0314, false, host!("ursra v0.8b, v2.8b, #1")),
    // vrsra.u8 q0, q2, #1
    (0xF38F_0354, true, host!("ursra v0.16b, v2.16b, #1")),
    // vrsra.u8 d0, d4, #4
    (0xF38C_0314, false, host!("ursra v0.8b, v2.8b, #4")),
    // vrsra.u8 q0, q2, #4
    (0xF38C_0354, true, host!("ursra v0.16b, v2.16b, #4")),
    // vrsra.u8 d0, d4, #8
    (0xF388_0314, false, host!("ursra v0.8b, v2.8b, #8")),
    // vrsra.u8 q0, q2, #8
    (0xF388_0354, true, host!("ursra v0.16b, v2.16b, #8")),
    // vrsra.u16 d0, d4, #1
    (0xF39F_0314, false, host!("ursra v0.4h, v2.4h, #1")),
    // vrsra.u16 q0, q2, #1
    (0xF39F_0354, true, host!("ursra v0.8h, v2.8h, #1")),
    // vrsra.u16 d0, d4, #8
    (0xF398_0314, false, host!("ursra v0.4h, v2.4h, #8")),
    // vrsra.u16 q0, q2, #8
    (0xF398_0354, true, host!("ursra v0.8h, v2.8h, #8")),
    // vrsra.u16 d0, d4, #16
    (0xF390_0314, false, host!("ursra v0.4h, v2.4h, #16")),
    // vrsra.u16 q0, q2, #16
    (0xF390_0354, true, host!("ursra v0.8h, v2.8h, #16")),
    // vrsra.u32 d0, d4, #1
    (0xF3BF_0314, false, host!("ursra v0.2s, v2.2s, #1")),
    // vrsra.u32 q0, q2, #1
    (0xF3BF_0354, true, host!("ursra v0.4s, v2.4s, #1")),
    // vrsra.u32 d0, d4, #16
    (0xF3B0_0314, false, host!("ursra v0.2s, v2.2s, #16")),
    // vrsra.u32 q0, q2, #16
    (0xF3B0_0354, true, host!("ursra v0.4s, v2.4s, #16")),
    // vrsra.u32 d0, d4, #32
    (0xF3A0_0314, false, host!("ursra v0.2s, v2.2s, #32")),
    // vrsra.u32 q0, q2, #32
    (0xF3A0_0354, true, host!("ursra v0.4s, v2.4s, #32")),
    // vrsra.u64 d0, d4, #1
    (0xF3BF_0394, false, host!("ursra d0, d2, #1")),
    // vrsra.u64 q0, q2, #1
    (0xF3BF_03D4, true, host!("ursra v0.2d, v2.2d, #1")),
    // vrsra.u64 d0, d4, #32
    (0xF3A0_0394, false, host!("ursra d0, d2, #32")),
    // vrsra.u64 q0, q2, #32
    (0xF3A0_03D4, true, host!("ursra v0.2d, v2.2d, #32")),
    // vrsra.u64 d0, d4, #64
    (0xF380_0394, false, host!("ursra d0, d2, #64")),
    // vrsra.u64 q0, q2, #64
    (0xF380_03D4, true, host!("ursra v0.2d, v2.2d, #64")),
    // vsri.8 d0, d4, #1
    (0xF38F_0414, false, host!("sri v0.8b, v2.8b, #1")),
    // vsri.8 q0, q2, #1
    (0xF38F_0454, true, host!("sri v0.16b, v2.16b, #1")),
    // vsri.8 d0, d4, #4
    (0xF38C_0414, false, host!("sri v0.8b, v2.8b, #4")),
    // vsri.8 q0, q2, #4
    (0xF38C_0454, true, host!("sri v0.16b, v2.16b, #4")),
    // vsri.8 d0, d4, #8
    (0xF388_0414, false, host!("sri v0.8b, v2.8b, #8")),
    // vsri.8 q0, q2, #8
    (0xF388_0454, true, host!("sri v0.16b, v2.16b, #8")),
    // vsri.16 d0, d4, #1
    (0xF39F_0414, false, host!("sri v0.4h, v2.4h, #1")),
    // vsri.16 q0, q2, #1
    (0xF39F_0454, true, host!("sri v0.8h, v2.8h, #1")),
    // vsri.16 d0, d4, #8
    (0xF398_0414, false, host!("sri v0.4h, v2.4h, #8")),
    // vsri.16 q0, q2, #8
    (0xF398_0454, true, host!("sri v0.8h, v2.8h, #8")),
    // vsri.16 d0, d4, #16
    (0xF390_0414, false, host!("sri v0.4h, v2.4h, #16")),
    // vsri.16 q0, q2, #16
    (0xF390_0454, true, host!("sri v0.8h, v2.8h, #16")),
    // vsri.32 d0, d4, #1
    (0xF3BF_0414, false, host!("sri v0.2s, v2.2s, #1")),
    // vsri.32 q0, q2, #1
    (0xF3BF_0454, true, host!("sri v0.4s, v2.4s, #1")),
    // vsri.32 d0, d4, #16
    (0xF3B0_0414, false, host!("sri v0.2s, v2.2s, #16")),
    // vsri.32 q0, q2, #16
    (0xF3B0_0454, true, host!("sri v0.4s, v2.4s, #16")),
    // vsri.32 d0, d4, #32
    (0xF3A0_0414, false, host!("sri v0.2s, v2.2s, #32")),
    // vsri.32 q0, q2, #32
    (0xF3A0_0454, true, host!("sri v0.4s, v2.4s, #32")),
    // vsri.64 d0, d4, #1
    (0xF3BF_0494, false, host!("sri d0, d2, #1")),
    // vsri.64 q0, q2, #1
    (0xF3BF_04D4, true, host!("sri v0.2d, v2.2d, #1")),
    // vsri.64 d0, d4, #32
    (0xF3A0_0494, false, host!("sri d0, d2, #32")),
    // vsri.64 q0, q2, #32
    (0xF3A0_04D4, true, host!("sri v0.2d, v2.2d, #32")),
    // vsri.64 d0, d4, #64
    (0xF380_0494, false, host!("sri d0, d2, #64")),
    // vsri.64 q0, q2, #64
    (0xF380_04D4, true, host!("sri v0.2d, v2.2d, #64")),
    // vshl.i8 d0, d4, #0
    (0xF288_0514, false, host!("shl v0.8b, v2.8b, #0")),
    // vshl.i8 q0, q2, #0
    (0xF288_0554, true, host!("shl v0.16b, v2.16b, #0")),
    // vshl.i8 d0, d4, #1
    (0xF289_0514, false, host!("shl v0.8b, v2.8b, #1")),
    // vshl.i8 q0, q2, #1
    (0xF289_0554, true, host!("shl v0.16b, v2.16b, #1")),
    // vshl.i8 d0, d4, #7
    (0xF28F_0514, false, host!("shl v0.8b, v2.8b, #7")),
    // vshl.i8 q0, q2, #7
    (0xF28F_0554, true, host!("shl v0.16b, v2.16b, #7")),
    // vshl.i16 d0, d4, #0
    (0xF290_0514, false, host!("shl v0.4h, v2.4h, #0")),
    // vshl.i16 q0, q2, #0
    (0xF290_0554, true, host!("shl v0.8h, v2.8h, #0")),
    // vshl.i16 d0, d4, #1
    (0xF291_0514, false, host!("shl v0.4h, v2.4h, #1")),
    // vshl.i16 q0, q2, #1
    (0xF291_0554, true, host!("shl v0.8h, v2.8h, #1")),
    // vshl.i16 d0, d4, #15
    (0xF29F_0514, false, host!("shl v0.4h, v2.4h, #15")),
    // vshl.i16 q0, q2, #15
    (0xF29F_0554, true, host!("shl v0.8h, v2.8h, #15")),
    // vshl.i32 d0, d4, #0
    (0xF2A0_0514, false, host!("shl v0.2s, v2.2s, #0")),
    // vshl.i32 q0, q2, #0
    (0xF2A0_0554, true, host!("shl v0.4s, v2.4s, #0")),
    // vshl.i32 d0, d4, #1
    (0xF2A1_0514, false, host!("shl v0.2s, v2.2s, #1")),
    // vshl.i32 q0, q2, #1
    (0xF2A1_0554, true, host!("shl v0.4s, v2.4s, #1")),
    // vshl.i32 d0, d4, #31
    (0xF2BF_0514, false, host!("shl v0.2s, v2.2s, #31")),
    // vshl.i32 q0, q2, #31
    (0xF2BF_0554, true, host!("shl v0.4s, v2.4s, #31")),
    // vshl.i64 d0, d4, #0
    (0xF280_0594, false, host!("shl d0, d2, #0")),
    // vshl.i64 q0, q2, #0
    (0xF280_05D4, true, host!("shl v0.2d, v2.2d, #0")),
    // vshl.i64 d0, d4, #1
    (0xF281_0594, false, host!("shl d0, d2, #1")),
    // vshl.i64 q0, q2, #1
    (0xF281_05D4, true, host!("shl v0.2d, v2.2d, #1")),
    // vshl.i64 d0, d4, #63
    (0xF2BF_0594, false, host!("shl d0, d2, #63")),
    // vshl.i64 q0, q2, #63
    (0xF2BF_05D4, true, host!("shl v0.2d, v2.2d, #63")),
    // vsli.8 d0, d4, #0
    (0xF388_0514, false, host!("sli v0.8b, v2.8b, #0")),
    // vsli.8 q0, q2, #0
    (0xF388_0554, true, host!("sli v0.16b, v2.16b, #0")),
    // vsli.8 d0, d4, #1
    (0xF389_0514, false, host!("sli v0.8b, v2.8b, #1")),
    // vsli.8 q0, q2, #1
    (0xF389_0554, true, host!("sli v0.16b, v2.16b, #1")),
    // vsli.8 d0, d4, #7
    (0xF38F_0514, false, host!("sli v0.8b, v2.8b, #7")),
    // vsli.8 q0, q2, #7
    (0xF38F_0554, true, host!("sli v0.16b, v2.16b, #7")),
    // vsli.16 d0, d4, #0
    (0xF390_0514, false, host!("sli v0.4h, v2.4h, #0")),
    // vsli.16 q0, q2, #0
    (0xF390_0554, true, host!("sli v0.8h, v2.8h, #0")),
    // vsli.16 d0, d4, #1
    (0xF391_0514, false, host!("sli v0.4h, v2.4h, #1")),
    // vsli.16 q0, q2, #1
    (0xF391_0554, true, host!("sli v0.8h, v2.8h, #1")),
    // vsli.16 d0, d4, #15
    (0xF39F_0514, false, host!("sli v0.4h, v2.4h, #15")),
    // vsli.16 q0, q2, #15
    (0xF39F_0554, true, host!("sli v0.8h, v2.8h, #15")),
    // vsli.32 d0, d4, #0
    (0xF3A0_0514, false, host!("sli v0.2s, v2.2s, #0")),
    // vsli.32 q0, q2, #0
    (0xF3A0_0554, true, host!("sli v0.4s, v2.4s, #0")),
    // vsli.32 d0, d4, #1
    (0xF3A1_0514, false, host!("sli v0.2s, v2.2s, #1")),
    // vsli.32 q0, q2, #1
    (0xF3A1_0554, true, host!("sli v0.4s, v2.4s, #1")),
    // vsli.32 d0, d4, #31
    (0xF3BF_0514, false, host!("sli v0.2s, v2.2s, #31")),
    // vsli.32 q0, q2, #31
    (0xF3BF_0554, true, host!("sli v0.4s, v2.4s, #31")),
    // vsli.64 d0, d4, #0
    (0xF380_0594, false, host!("sli d0, d2, #0")),
    // vsli.64 q0, q2, #0
    (0xF380_05D4, true, host!("sli v0.2d, v2.2d, #0")),
    // vsli.64 d0, d4, #1
    (0xF381_0594, false, host!("sli d0, d2, #1")),
    // vsli.64 q0, q2, #1
    (0xF381_05D4, true, host!("sli v0.2d, v2.2d, #1")),
    // vsli.64 d0, d4, #63
    (0xF3BF_0594, false, host!("sli d0, d2, #63")),
    // vsli.64 q0, q2, #63
    (0xF3BF_05D4, true, host!("sli v0.2d, v2.2d, #63")),
    // vqshl.s8 d0, d4, #0
    (0xF288_0714, false, host!("sqshl v0.8b, v2.8b, #0")),
    // vqshl.s8 q0, q2, #0
    (0xF288_0754, true, host!("sqshl v0.16b, v2.16b, #0")),
    // vqshl.s8 d0, d4, #1
    (0xF289_0714, false, host!("sqshl v0.8b, v2.8b, #1")),
    // vqshl.s8 q0, q2, #1
    (0xF289_0754, true, host!("sqshl v0.16b, v2.16b, #1")),
    // vqshl.s8 d0, d4, #7
    (0xF28F_0714, false, host!("sqshl v0.8b, v2.8b, #7")),
    // vqshl.s8 q0, q2, #7
    (0xF28F_0754, true, host!("sqshl v0.16b, v2.16b, #7")),
    // vqshl.s16 d0, d4, #0
    (0xF290_0714, false, host!("sqshl v0.4h, v2.4h, #0")),
    // vqshl.s16 q0, q2, #0
    (0xF290_0754, true, host!("sqshl v0.8h, v2.8h, #0")),
    // vqshl.s16 d0, d4, #1
    (0xF291_0714, false, host!("sqshl v0.4h, v2.4h, #1")),
    // vqshl.s16 q0, q2, #1
    (0xF291_0754, true, host!("sqshl v0.8h, v2.8h, #1")),
    // vqshl.s16 d0, d4, #15
    (0xF29F_0714, false, host!("sqshl v0.4h, v2.4h, #15")),
    // vqshl.s16 q0, q2, #15
    (0xF29F_0754, true, host!("sqshl v0.8h, v2.8h, #15")),
    // vqshl.s32 d0, d4, #0
    (0xF2A0_0714, false, host!("sqshl v0.2s, v2.2s, #0")),
    // vqshl.s32 q0, q2, #0
    (0xF2A0_0754, true, host!("sqshl v0.4s, v2.4s, #0")),
    // vqshl.s32 d0, d4, #1
    (0xF2A1_0714, false, host!("sqshl v0.2s, v2.2s, #1")),
    // vqshl.s32 q0, q2, #1
    (0xF2A1_0754, true, host!("sqshl v0.4s, v2.4s, #1")),
    // vqshl.s32 d0, d4, #31
    (0xF2BF_0714, false, host!("sqshl v0.2s, v2.2s, #31")),
    // vqshl.s32 q0, q2, #31
    (0xF2BF_0754, true, host!("sqshl v0.4s, v2.4s, #31")),
    // vqshl.s64 d0, d4, #0
    (0xF280_0794, false, host!("sqshl d0, d2, #0")),
    // vqshl.s64 q0, q2, #0
    (0xF280_07D4, true, host!("sqshl v0.2d, v2.2d, #0")),
    // vqshl.s64 d0, d4, #1
    (0xF281_0794, false, host!("sqshl d0, d2, #1")),
    // vqshl.s64 q0, q2, #1
    (0xF281_07D4, true, host!("sqshl v0.2d, v2.2d, #1")),
    // vqshl.s64 d0, d4, #63
    (0xF2BF_0794, false, host!("sqshl d0, d2, #63")),
    // vqshl.s64 q0, q2, #63
    (0xF2BF_07D4, true, host!("sqshl v0.2d, v2.2d, #63")),
    // vqshl.u8 d0, d4, #0
    (0xF388_0714, false, host!("uqshl v0.8b, v2.8b, #0")),
    // vqshl.u8 q0, q2, #0
    (0xF388_0754, true, host!("uqshl v0.16b, v2.16b, #0")),
    // vqshl.u8 d0, d4, #1
    (0xF389_0714, false, host!("uqshl v0.8b, v2.8b, #1")),
    // vqshl.u8 q0, q2, #1
    (0xF389_0754, true, host!("uqshl v0.16b, v2.16b, #1")),
    // vqshl.u8 d0, d4, #7
    (0xF38F_0714, false, host!("uqshl v0.8b, v2.8b, #7")),
    // vqshl.u8 q0, q2, #7
    (0xF38F_0754, true, host!("uqshl v0.16b, v2.16b, #7")),
    // vqshl.u16 d0, d4, #0
    (0xF390_0714, false, host!("uqshl v0.4h, v2.4h, #0")),
    // vqshl.u16 q0, q2, #0
    (0xF390_0754, true, host!("uqshl v0.8h, v2.8h, #0")),
    // vqshl.u16 d0, d4, #1
    (0xF391_0714, false, host!("uqshl v0.4h, v2.4h, #1")),
    // vqshl.u16 q0, q2, #1
    (0xF391_0754, true, host!("uqshl v0.8h, v2.8h, #1")),
    // vqshl.u16 d0, d4, #15
    (0xF39F_0714, false, host!("uqshl v0.4h, v2.4h, #15")),
    // vqshl.u16 q0, q2, #15
    (0xF39F_0754, true, host!("uqshl v0.8h, v2.8h, #15")),
    // vqshl.u32 d0, d4, #0
    (0xF3A0_0714, false, host!("uqshl v0.2s, v2.2s, #0")),
    // vqshl.u32 q0, q2, #0
    (0xF3A0_0754, true, host!("uqshl v0.4s, v2.4s, #0")),
    // vqshl.u32 d0, d4, #1
    (0xF3A1_0714, false, host!("uqshl v0.2s, v2.2s, #1")),
    // vqshl.u32 q0, q2, #1
    (0xF3A1_0754, true, host!("uqshl v0.4s, v2.4s, #1")),
    // vqshl.u32 d0, d4, #31
    (0xF3BF_0714, false, host!("uqshl v0.2s, v2.2s, #31")),
    // vqshl.u32 q0, q2, #31
    (0xF3BF_0754, true, host!("uqshl v0.4s, v2.4s, #31")),
    // vqshl.u64 d0, d4, #0
    (0xF380_0794, false, host!("uqshl d0, d2, #0")),
    // vqshl.u64 q0, q2, #0
    (0xF380_07D4, true, host!("uqshl v0.2d, v2.2d, #0")),
    // vqshl.u64 d0, d4, #1
    (0xF381_0794, false, host!("uqshl d0, d2, #1")),
    // vqshl.u64 q0, q2, #1
    (0xF381_07D4, true, host!("uqshl v0.2d, v2.2d, #1")),
    // vqshl.u64 d0, d4, #63
    (0xF3BF_0794, false, host!("uqshl d0, d2, #63")),
    // vqshl.u64 q0, q2, #63
    (0xF3BF_07D4, true, host!("uqshl v0.2d, v2.2d, #63")),
    // vqshlu.s8 d0, d4, #0
    (0xF388_0614, false, host!("sqshlu v0.8b, v2.8b, #0")),
    // vqshlu.s8 q0, q2, #0
    (0xF388_0654, true, host!("sqshlu v0.16b, v2.16b, #0")),
    // vqshlu.s8 d0, d4, #1
    (0xF389_0614, false, host!("sqshlu v0.8b, v2.8b, #1")),
    // vqshlu.s8 q0, q2, #1
    (0xF389_0654, true, host!("sqshlu v0.16b, v2.16b, #1")),
    // vqshlu.s8 d0, d4, #7
    (0xF38F_0614, false, host!("sqshlu v0.8b, v2.8b, #7")),
    // vqshlu.s8 q0, q2, #7
    (0xF38F_0654, true, host!("sqshlu v0.16b, v2.16b, #7")),
    // vqshlu.s16 d0, d4, #0
    (0xF390_0614, false, host!("sqshlu v0.4h, v2.4h, #0")),
    // vqshlu.s16 q0, q2, #0
    (0xF390_0654, true, host!("sqshlu v0.8h, v2.8h, #0")),
    // vqshlu.s16 d0, d4, #1
    (0xF391_0614, false, host!("sqshlu v0.4h, v2.4h, #1")),
    // vqshlu.s16 q0, q2, #1
    (0xF391_0654, true, host!("sqshlu v0.8h, v2.8h, #1")),
    // vqshlu.s16 d0, d4, #15
    (0xF39F_0614, false, host!("sqshlu v0.4h, v2.4h, #15")),
    // vqshlu.s16 q0, q2, #15
    (0xF39F_0654, true, host!("sqshlu v0.8h, v2.8h, #15")),
    // vqshlu.s32 d0, d4, #0
    (0xF3A0_0614, false, host!("sqshlu v0.2s, v2.2s, #0")),
    // vqshlu.s32 q0, q2, #0
    (0xF3A0_0654, true, host!("sqshlu v0.4s, v2.4s, #0")),
    // vqshlu.s32 d0, d4, #1
    (0xF3A1_0614, false, host!("sqshlu v0.2s, v2.2s, #1")),
    // vqshlu.s32 q0, q2, #1
    (0xF3A1_0654, true, host!("sqshlu v0.4s, v2.4s, #1")),
    // vqshlu.s32 d0, d4, #31
    (0xF3BF_0614, false, host!("sqshlu v0.2s, v2.2s, #31")),
    // vqshlu.s32 q0, q2, #31
    (0xF3BF_0654, true, host!("sqshlu v0.4s, v2.4s, #31")),
    // vqshlu.s64 d0, d4, #0
    (0xF380_0694, false, host!("sqshlu d0, d2, #0")),
    // vqshlu.s64 q0, q2, #0
    (0xF380_06D4, true, host!("sqshlu v0.2d, v2.2d, #0")),
    // vqshlu.s64 d0, d4, #1
    (0xF381_0694, false, host!("sqshlu d0, d2, #1")),
    // vqshlu.s64 q0, q2, #1
    (0xF381_06D4, true, host!("sqshlu v0.2d, v2.2d, #1")),
    // vqshlu.s64 d0, d4, #63
    (0xF3BF_0694, false, host!("sqshlu d0, d2, #63")),
    // vqshlu.s64 q0, q2, #63
    (0xF3BF_06D4, true, host!("sqshlu v0.2d, v2.2d, #63")),
    // vshrn.i16 d0, q2, #1
    (0xF28F_0814, false, host!("shrn v0.8b, v2.8h, #1")),
    // vshrn.i16 d0, q2, #4
    (0xF28C_0814, false, host!("shrn v0.8b, v2.8h, #4")),
    // vshrn.i16 d0, q2, #8
    (0xF288_0814, false, host!("shrn v0.8b, v2.8h, #8")),
    // vshrn.i32 d0, q2, #1
    (0xF29F_0814, false, host!("shrn v0.4h, v2.4s, #1")),
    // vshrn.i32 d0, q2, #8
    (0xF298_0814, false, host!("shrn v0.4h, v2.4s, #8")),
    // vshrn.i32 d0, q2, #16
    (0xF290_0814, false, host!("shrn v0.4h, v2.4s, #16")),
    // vshrn.i64 d0, q2, #1
    (0xF2BF_0814, false, host!("shrn v0.2s, v2.2d, #1")),
    // vshrn.i64 d0, q2, #16
    (0xF2B0_0814, false, host!("shrn v0.2s, v2.2d, #16")),
    // vshrn.i64 d0, q2, #32
    (0xF2A0_0814, false, host!("shrn v0.2s, v2.2d, #32")),
    // vrshrn.i16 d0, q2, #1
    (0xF28F_0854, false, host!("rshrn v0.8b, v2.8h, #1")),
    // vrshrn.i16 d0, q2, #4
    (0xF28C_0854, false, host!("rshrn v0.8b, v2.8h, #4")),
    // vrshrn.i16 d0, q2, #8
    (0xF288_0854, false, host!("rshrn v0.8b, v2.8h, #8")),
    // vrshrn.i32 d0, q2, #1
    (0xF29F_0854, false, host!("rshrn v0.4h, v2.4s, #1")),
    // vrshrn.i32 d0, q2, #8
    (0xF298_0854, false, host!("rshrn v0.4h, v2.4s, #8")),
    // vrshrn.i32 d0, q2, #16
    (0xF290_0854, false, host!("rshrn v0.4h, v2.4s, #16")),
    // vrshrn.i64 d0, q2, #1
    (0xF2BF_0854, false, host!("rshrn v0.2s, v2.2d, #1")),
    // vrshrn.i64 d0, q2, #16
    (0xF2B0_0854, false, host!("rshrn v0.2s, v2.2d, #16")),
    // vrshrn.i64 d0, q2, #32
    (0xF2A0_0854, false, host!("rshrn v0.2s, v2.2d, #32")),
    // vqshrn.s16 d0, q2, #1
    (0xF28F_0914, false, host!("sqshrn v0.8b, v2.8h, #1")),
    // vqshrn.s16 d0, q2, #4
    (0xF28C_0914, false, host!("sqshrn v0.8b, v2.8h, #4")),
    // vqshrn.s16 d0, q2, #8
    (0xF288_0914, false, host!("sqshrn v0.8b, v2.8h, #8")),
    // vqshrn.s32 d0, q2, #1
    (0xF29F_0914, false, host!("sqshrn v0.4h, v2.4s, #1")),
    // vqshrn.s32 d0, q2, #8
    (0xF298_0914, false, host!("sqshrn v0.4h, v2.4s, #8")),
    // vqshrn.s32 d0, q2, #16
    (0xF290_0914, false, host!("sqshrn v0.4h, v2.4s, #16")),
    // vqshrn.s64 d0, q2, #1
    (0xF2BF_0914, false, host!("sqshrn v0.2s, v2.2d, #1")),
    // vqshrn.s64 d0, q2, #16
    (0xF2B0_0914, false, host!("sqshrn v0.2s, v2.2d, #16")),
    // vqshrn.s64 d0, q2, #32
    (0xF2A0_0914, false, host!("sqshrn v0.2s, v2.2d, #32")),
    // vqshrn.u16 d0, q2, #1
    (0xF38F_0914, false, host!("uqshrn v0.8b, v2.8h, #1")),
    // vqshrn.u16 d0, q2, #4
    (0xF38C_0914, false, host!("uqshrn v0.8b, v2.8h, #4")),
    // vqshrn.u16 d0, q2, #8
    (0xF388_0914, false, host!("uqshrn v0.8b, v2.8h, #8")),
    // vqshrn.u32 d0, q2, #1
    (0xF39F_0914, false, host!("uqshrn v0.4h, v2.4s, #1")),
    // vqshrn.u32 d0, q2, #8
    (0xF398_0914, false, host!("uqshrn v0.4h, v2.4s, #8")),
    // vqshrn.u32 d0, q2, #16
    (0xF390_0914, false, host!("uqshrn v0.4h, v2.4s, #16")),
    // vqshrn.u64 d0, q2, #1
    (0xF3BF_0914, false, host!("uqshrn v0.2s, v2.2d, #1")),
    // vqshrn.u64 d0, q2, #16
    (0xF3B0_0914, false, host!("uqshrn v0.2s, v2.2d, #16")),
    // vqshrn.u64 d0, q2, #32
    (0xF3A0_0914, false, host!("uqshrn v0.2s, v2.2d, #32")),
    // vqrshrn.s16 d0, q2, #1
    (0xF28F_0954, false, host!("sqrshrn v0.8b, v2.8h, #1")),
    // vqrshrn.s16 d0, q2, #4
    (0xF28C_0954, false, host!("sqrshrn v0.8b, v2.8h, #4")),
    // vqrshrn.s16 d0, q2, #8
    (0xF288_0954, false, host!("sqrshrn v0.8b, v2.8h, #8")),
    // vqrshrn.s32 d0, q2, #1
    (0xF29F_0954, false, host!("sqrshrn v0.4h, v2.4s, #1")),
    // vqrshrn.s32 d0, q2, #8
    (0xF298_0954, false, host!("sqrshrn v0.4h, v2.4s, #8")),
    // vqrshrn.s32 d0, q2, #16
    (0xF290_0954, false, host!("sqrshrn v0.4h, v2.4s, #16")),
    // vqrshrn.s64 d0, q2, #1
    (0xF2BF_0954, false, host!("sqrshrn v0.2s, v2.2d, #1")),
    // vqrshrn.s64 d0, q2, #16
    (0xF2B0_0954, false, host!("sqrshrn v0.2s, v2.2d, #16")),
    // vqrshrn.s64 d0, q2, #32
    (0xF2A0_0954, false, host!("sqrshrn v0.2s, v2.2d, #32")),
    // vqrshrn.u16 d0, q2, #1
    (0xF38F_0954, false, host!("uqrshrn v0.8b, v2.8h, #1")),
    // vqrshrn.u16 d0, q2, #4
    (0xF38C_0954, false, host!("uqrshrn v0.8b, v2.8h, #4")),
    // vqrshrn.u16 d0, q2, #8
    (0xF388_0954, false, host!("uqrshrn v0.8b, v2.8h, #8")),
    // vqrshrn.u32 d0, q2, #1
    (0xF39F_0954, false, host!("uqrshrn v0.4h, v2.4s, #1")),
    // vqrshrn.u32 d0, q2, #8
    (0xF398_0954, false, host!("uqrshrn v0.4h, v2.4s, #8")),
    // vqrshrn.u32 d0, q2, #16
    (0xF390_0954, false, host!("uqrshrn v0.4h, v2.4s, #16")),
    // vqrshrn.u64 d0, q2, #1
    (0xF3BF_0954, false, host!("uqrshrn v0.2s, v2.2d, #1")),
    // vqrshrn.u64 d0, q2, #16
    (0xF3B0_0954, false, host!("uqrshrn v0.2s, v2.2d, #16")),
    // vqrshrn.u64 d0, q2, #32
    (0xF3A0_0954, false, host!("uqrshrn v0.2s, v2.2d, #32")),
    // vqshrun.s16 d0, q2, #1
    (0xF38F_0814, false, host!("sqshrun v0.8b, v2.8h, #1")),
    // vqshrun.s16 d0, q2, #4
    (0xF38C_0814, false, host!("sqshrun v0.8b, v2.8h, #4")),
    // vqshrun.s16 d0, q2, #8
    (0xF388_0814, false, host!("sqshrun v0.8b, v2.8h, #8")),
    // vqshrun.s32 d0, q2, #1
    (0xF39F_0814, false, host!("sqshrun v0.4h, v2.4s, #1")),
    // vqshrun.s32 d0, q2, #8
    (0xF398_0814, false, host!("sqshrun v0.4h, v2.4s, #8")),
    // vqshrun.s32 d0, q2, #16
    (0xF390_0814, false, host!("sqshrun v0.4h, v2.4s, #16")),
    // vqshrun.s64 d0, q2, #1
    (0xF3BF_0814, false, host!("sqshrun v0.2s, v2.2d, #1")),
    // vqshrun.s64 d0, q2, #16
    (0xF3B0_0814, false, host!("sqshrun v0.2s, v2.2d, #16")),
    // vqshrun.s64 d0, q2, #32
    (0xF3A0_0814, false, host!("sqshrun v0.2s, v2.2d, #32")),
    // vqrshrun.s16 d0, q2, #1
    (0xF38F_0854, false, host!("sqrshrun v0.8b, v2.8h, #1")),
    // vqrshrun.s16 d0, q2, #4
    (0xF38C_0854, false, host!("sqrshrun v0.8b, v2.8h, #4")),
    // vqrshrun.s16 d0, q2, #8
    (0xF388_0854, false, host!("sqrshrun v0.8b, v2.8h, #8")),
    // vqrshrun.s32 d0, q2, #1
    (0xF39F_0854, false, host!("sqrshrun v0.4h, v2.4s, #1")),
    // vqrshrun.s32 d0, q2, #8
    (0xF398_0854, false, host!("sqrshrun v0.4h, v2.4s, #8")),
    // vqrshrun.s32 d0, q2, #16
    (0xF390_0854, false, host!("sqrshrun v0.4h, v2.4s, #16")),
    // vqrshrun.s64 d0, q2, #1
    (0xF3BF_0854, false, host!("sqrshrun v0.2s, v2.2d, #1")),
    // vqrshrun.s64 d0, q2, #16
    (0xF3B0_0854, false, host!("sqrshrun v0.2s, v2.2d, #16")),
    // vqrshrun.s64 d0, q2, #32
    (0xF3A0_0854, false, host!("sqrshrun v0.2s, v2.2d, #32")),
    // vmovl.s8 q0, d4
    (0xF288_0A14, true, host!("sxtl v0.8h, v2.8b")),
    // vmovl.s16 q0, d4
    (0xF290_0A14, true, host!("sxtl v0.4s, v2.4h")),
    // vmovl.s32 q0, d4
    (0xF2A0_0A14, true, host!("sxtl v0.2d, v2.2s")),
    // vmovl.u8 q0, d4
    (0xF388_0A14, true, host!("uxtl v0.8h, v2.8b")),
    // vmovl.u16 q0, d4
    (0xF390_0A14, true, host!("uxtl v0.4s, v2.4h")),
    // vmovl.u32 q0, d4
    (0xF3A0_0A14, true, host!("uxtl v0.2d, v2.2s")),
    // vshll.s8 q0, d4, #1
    (0xF289_0A14, true, host!("sshll v0.8h, v2.8b, #1")),
    // vshll.s8 q0, d4, #4
    (0xF28C_0A14, true, host!("sshll v0.8h, v2.8b, #4")),
    // vshll.s8 q0, d4, #7
    (0xF28F_0A14, true, host!("sshll v0.8h, v2.8b, #7")),
    // vshll.s16 q0, d4, #1
    (0xF291_0A14, true, host!("sshll v0.4s, v2.4h, #1")),
    // vshll.s16 q0, d4, #8
    (0xF298_0A14, true, host!("sshll v0.4s, v2.4h, #8")),
    // vshll.s16 q0, d4, #15
    (0xF29F_0A14, true, host!("sshll v0.4s, v2.4h, #15")),
    // vshll.s32 q0, d4, #1
    (0xF2A1_0A14, true, host!("sshll v0.2d, v2.2s, #1")),
    // vshll.s32 q0, d4, #16
    (0xF2B0_0A14, true, host!("sshll v0.2d, v2.2s, #16")),
    // vshll.s32 q0, d4, #31
    (0xF2BF_0A14, true, host!("sshll v0.2d, v2.2s, #31")),
    // vshll.u8 q0, d4, #1
    (0xF389_0A14, true, host!("ushll v0.8h, v2.8b, #1")),
    // vshll.u8 q0, d4, #4
    (0xF38C_0A14, true, host!("ushll v0.8h, v2.8b, #4")),
    // vshll.u8 q0, d4, #7
    (0xF38F_0A14, true, host!("ushll v0.8h, v2.8b, #7")),
    // vshll.u16 q0, d4, #1
    (0xF391_0A14, true, host!("ushll v0.4s, v2.4h, #1")),
    // vshll.u16 q0, d4, #8
    (0xF398_0A14, true, host!("ushll v0.4s, v2.4h, #8")),
    // vshll.u16 q0, d4, #15
    (0xF39F_0A14, true, host!("ushll v0.4s, v2.4h, #15")),
    // vshll.u32 q0, d4, #1
    (0xF3A1_0A14, true, host!("ushll v0.2d, v2.2s, #1")),
    // vshll.u32 q0, d4, #16
    (0xF3B0_0A14, true, host!("ushll v0.2d, v2.2s, #16")),
    // vshll.u32 q0, d4, #31
    (0xF3BF_0A14, true, host!("ushll v0.2d, v2.2s, #31")),
    // vshll.i8 q0, d4, #8
    (0xF3B2_0304, true, host!("shll v0.8h, v2.8b, #8")),
    // vshll.i16 q0, d4, #16
    (0xF3B6_0304, true, host!("shll v0.4s, v2.4h, #16")),
    // vshll.i32 q0, d4, #32
    (0xF3BA_0304, true, host!("shll v0.2d, v2.2s, #32")),
];

const DIFF_CASES: &[Case] = &[
    // vaddl.s8 q0, d2, d4
    (0xF282_0004, true, host!("saddl v0.8h, v1.8b, v2.8b")),
    // vaddl.s16 q0, d2, d4
    (0xF292_0004, true, host!("saddl v0.4s, v1.4h, v2.4h")),
    // vaddl.s32 q0, d2, d4
    (0xF2A2_0004, true, host!("saddl v0.2d, v1.2s, v2.2s")),
    // vaddl.u8 q0, d2, d4
    (0xF382_0004, true, host!("uaddl v0.8h, v1.8b, v2.8b")),
    // vaddl.u16 q0, d2, d4
    (0xF392_0004, true, host!("uaddl v0.4s, v1.4h, v2.4h")),
    // vaddl.u32 q0, d2, d4
    (0xF3A2_0004, true, host!("uaddl v0.2d, v1.2s, v2.2s")),
    // vsubl.s8 q0, d2, d4
    (0xF282_0204, true, host!("ssubl v0.8h, v1.8b, v2.8b")),
    // vsubl.s16 q0, d2, d4
    (0xF292_0204, true, host!("ssubl v0.4s, v1.4h, v2.4h")),
    // vsubl.s32 q0, d2, d4
    (0xF2A2_0204, true, host!("ssubl v0.2d, v1.2s, v2.2s")),
    // vsubl.u8 q0, d2, d4
    (0xF382_0204, true, host!("usubl v0.8h, v1.8b, v2.8b")),
    // vsubl.u16 q0, d2, d4
    (0xF392_0204, true, host!("usubl v0.4s, v1.4h, v2.4h")),
    // vsubl.u32 q0, d2, d4
    (0xF3A2_0204, true, host!("usubl v0.2d, v1.2s, v2.2s")),
    // vabdl.s8 q0, d2, d4
    (0xF282_0704, true, host!("sabdl v0.8h, v1.8b, v2.8b")),
    // vabdl.s16 q0, d2, d4
    (0xF292_0704, true, host!("sabdl v0.4s, v1.4h, v2.4h")),
    // vabdl.s32 q0, d2, d4
    (0xF2A2_0704, true, host!("sabdl v0.2d, v1.2s, v2.2s")),
    // vabdl.u8 q0, d2, d4
    (0xF382_0704, true, host!("uabdl v0.8h, v1.8b, v2.8b")),
    // vabdl.u16 q0, d2, d4
    (0xF392_0704, true, host!("uabdl v0.4s, v1.4h, v2.4h")),
    // vabdl.u32 q0, d2, d4
    (0xF3A2_0704, true, host!("uabdl v0.2d, v1.2s, v2.2s")),
    // vabal.s8 q0, d2, d4
    (0xF282_0504, true, host!("sabal v0.8h, v1.8b, v2.8b")),
    // vabal.s16 q0, d2, d4
    (0xF292_0504, true, host!("sabal v0.4s, v1.4h, v2.4h")),
    // vabal.s32 q0, d2, d4
    (0xF2A2_0504, true, host!("sabal v0.2d, v1.2s, v2.2s")),
    // vabal.u8 q0, d2, d4
    (0xF382_0504, true, host!("uabal v0.8h, v1.8b, v2.8b")),
    // vabal.u16 q0, d2, d4
    (0xF392_0504, true, host!("uabal v0.4s, v1.4h, v2.4h")),
    // vabal.u32 q0, d2, d4
    (0xF3A2_0504, true, host!("uabal v0.2d, v1.2s, v2.2s")),
    // vmull.s8 q0, d2, d4
    (0xF282_0C04, true, host!("smull v0.8h, v1.8b, v2.8b")),
    // vmull.s16 q0, d2, d4
    (0xF292_0C04, true, host!("smull v0.4s, v1.4h, v2.4h")),
    // vmull.s32 q0, d2, d4
    (0xF2A2_0C04, true, host!("smull v0.2d, v1.2s, v2.2s")),
    // vmull.u8 q0, d2, d4
    (0xF382_0C04, true, host!("umull v0.8h, v1.8b, v2.8b")),
    // vmull.u16 q0, d2, d4
    (0xF392_0C04, true, host!("umull v0.4s, v1.4h, v2.4h")),
    // vmull.u32 q0, d2, d4
    (0xF3A2_0C04, true, host!("umull v0.2d, v1.2s, v2.2s")),
    // vmlal.s8 q0, d2, d4
    (0xF282_0804, true, host!("smlal v0.8h, v1.8b, v2.8b")),
    // vmlal.s16 q0, d2, d4
    (0xF292_0804, true, host!("smlal v0.4s, v1.4h, v2.4h")),
    // vmlal.s32 q0, d2, d4
    (0xF2A2_0804, true, host!("smlal v0.2d, v1.2s, v2.2s")),
    // vmlal.u8 q0, d2, d4
    (0xF382_0804, true, host!("umlal v0.8h, v1.8b, v2.8b")),
    // vmlal.u16 q0, d2, d4
    (0xF392_0804, true, host!("umlal v0.4s, v1.4h, v2.4h")),
    // vmlal.u32 q0, d2, d4
    (0xF3A2_0804, true, host!("umlal v0.2d, v1.2s, v2.2s")),
    // vmlsl.s8 q0, d2, d4
    (0xF282_0A04, true, host!("smlsl v0.8h, v1.8b, v2.8b")),
    // vmlsl.s16 q0, d2, d4
    (0xF292_0A04, true, host!("smlsl v0.4s, v1.4h, v2.4h")),
    // vmlsl.s32 q0, d2, d4
    (0xF2A2_0A04, true, host!("smlsl v0.2d, v1.2s, v2.2s")),
    // vmlsl.u8 q0, d2, d4
    (0xF382_0A04, true, host!("umlsl v0.8h, v1.8b, v2.8b")),
    // vmlsl.u16 q0, d2, d4
    (0xF392_0A04, true, host!("umlsl v0.4s, v1.4h, v2.4h")),
    // vmlsl.u32 q0, d2, d4
    (0xF3A2_0A04, true, host!("umlsl v0.2d, v1.2s, v2.2s")),
    // vmull.p8 q0, d2, d4
    (0xF282_0E04, true, host!("pmull v0.8h, v1.8b, v2.8b")),
    // vqdmull.s16 q0, d2, d4
    (0xF292_0D04, true, host!("sqdmull v0.4s, v1.4h, v2.4h")),
    // vqdmull.s32 q0, d2, d4
    (0xF2A2_0D04, true, host!("sqdmull v0.2d, v1.2s, v2.2s")),
    // vqdmlal.s16 q0, d2, d4
    (0xF292_0904, true, host!("sqdmlal v0.4s, v1.4h, v2.4h")),
    // vqdmlal.s32 q0, d2, d4
    (0xF2A2_0904, true, host!("sqdmlal v0.2d, v1.2s, v2.2s")),
    // vqdmlsl.s16 q0, d2, d4
    (0xF292_0B04, true, host!("sqdmlsl v0.4s, v1.4h, v2.4h")),
    // vqdmlsl.s32 q0, d2, d4
    (0xF2A2_0B04, true, host!("sqdmlsl v0.2d, v1.2s, v2.2s")),
    // vaddw.s8 q0, q1, d4
    (0xF282_0104, true, host!("saddw v0.8h, v1.8h, v2.8b")),
    // vaddw.s16 q0, q1, d4
    (0xF292_0104, true, host!("saddw v0.4s, v1.4s, v2.4h")),
    // vaddw.s32 q0, q1, d4
    (0xF2A2_0104, true, host!("saddw v0.2d, v1.2d, v2.2s")),
    // vaddw.u8 q0, q1, d4
    (0xF382_0104, true, host!("uaddw v0.8h, v1.8h, v2.8b")),
    // vaddw.u16 q0, q1, d4
    (0xF392_0104, true, host!("uaddw v0.4s, v1.4s, v2.4h")),
    // vaddw.u32 q0, q1, d4
    (0xF3A2_0104, true, host!("uaddw v0.2d, v1.2d, v2.2s")),
    // vsubw.s8 q0, q1, d4
    (0xF282_0304, true, host!("ssubw v0.8h, v1.8h, v2.8b")),
    // vsubw.s16 q0, q1, d4
    (0xF292_0304, true, host!("ssubw v0.4s, v1.4s, v2.4h")),
    // vsubw.s32 q0, q1, d4
    (0xF2A2_0304, true, host!("ssubw v0.2d, v1.2d, v2.2s")),
    // vsubw.u8 q0, q1, d4
    (0xF382_0304, true, host!("usubw v0.8h, v1.8h, v2.8b")),
    // vsubw.u16 q0, q1, d4
    (0xF392_0304, true, host!("usubw v0.4s, v1.4s, v2.4h")),
    // vsubw.u32 q0, q1, d4
    (0xF3A2_0304, true, host!("usubw v0.2d, v1.2d, v2.2s")),
    // vaddhn.i16 d0, q1, q2
    (0xF282_0404, false, host!("addhn v0.8b, v1.8h, v2.8h")),
    // vaddhn.i32 d0, q1, q2
    (0xF292_0404, false, host!("addhn v0.4h, v1.4s, v2.4s")),
    // vaddhn.i64 d0, q1, q2
    (0xF2A2_0404, false, host!("addhn v0.2s, v1.2d, v2.2d")),
    // vraddhn.i16 d0, q1, q2
    (0xF382_0404, false, host!("raddhn v0.8b, v1.8h, v2.8h")),
    // vraddhn.i32 d0, q1, q2
    (0xF392_0404, false, host!("raddhn v0.4h, v1.4s, v2.4s")),
    // vraddhn.i64 d0, q1, q2
    (0xF3A2_0404, false, host!("raddhn v0.2s, v1.2d, v2.2d")),
    // vsubhn.i16 d0, q1, q2
    (0xF282_0604, false, host!("subhn v0.8b, v1.8h, v2.8h")),
    // vsubhn.i32 d0, q1, q2
    (0xF292_0604, false, host!("subhn v0.4h, v1.4s, v2.4s")),
    // vsubhn.i64 d0, q1, q2
    (0xF2A2_0604, false, host!("subhn v0.2s, v1.2d, v2.2d")),
    // vrsubhn.i16 d0, q1, q2
    (0xF382_0604, false, host!("rsubhn v0.8b, v1.8h, v2.8h")),
    // vrsubhn.i32 d0, q1, q2
    (0xF392_0604, false, host!("rsubhn v0.4h, v1.4s, v2.4s")),
    // vrsubhn.i64 d0, q1, q2
    (0xF3A2_0604, false, host!("rsubhn v0.2s, v1.2d, v2.2d")),
];

fn check_case(word: u32, out_q: bool, host: fn([u128; 3]) -> (u128, u64), regs: [u128; 3]) {
    let mut m = FlatMemory::new(0x1000, 4);
    m.put_words(0x1000, &[word]);
    let built = build_block(&m, 0x1000, ItState::NONE, 1, &|_| false).unwrap();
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
    let (got, want) = if out_q {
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
    if !out_q {
        assert_eq!(s.q(0) >> 64, regs[0] >> 64, "the other half of {ctx}");
    }
}

fn check_cases(cases: &[Case], seed: u64, extras: &[[u128; 3]]) {
    let mut rng = Rng(seed);
    for &(word, out_q, host) in cases {
        let mut m = FlatMemory::new(0x1000, 4);
        m.put_words(0x1000, &[word]);
        let built = build_block(&m, 0x1000, ItState::NONE, 1, &|_| false).unwrap();
        for &regs in extras {
            check_case(word, out_q, host, regs);
        }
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
            let (got, want) = if out_q {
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
            if !out_q {
                assert_eq!(s.q(0) >> 64, regs[0] >> 64, "the other half of {ctx}");
            }
        }
    }
}

#[test]
fn shift_imm_matches_the_host() {
    let min_s64 = u128::from(i64::MIN as u64);
    let max_s64 = u128::from(i64::MAX as u64);
    let max_u64 = u128::from(u64::MAX);
    let extras: [[u128; 3]; 8] = [
        [0, 0, 0],
        [0, 0, 1 | (2u128 << 64)],
        [0, 0, max_u64 | (max_u64 << 64)],
        [0, 0, min_s64 | (max_s64 << 64)],
        [0, 0, (max_u64 - 1) | (min_s64 << 64)],
        [
            max_u64,
            0,
            0x8080_8080_8080_8080 | (0x8000_8000_8000_8000u128 << 64),
        ],
        [
            0x55AA_55AA_55AA_55AA | (0xAA55_AA55_AA55_AA55u128 << 64),
            0,
            0xFFFF_FFFF_FFFF_FFFF | (0x7FFF_FFFF_8000_0000u128 << 64),
        ],
        [
            0,
            0,
            0x0001_FFFF_FFFE_0002 | (0xFFFF_FFFF_FFFF_FFFFu128 << 64),
        ],
    ];
    check_cases(SHIFT_IMM_CASES, 0x541F_7000_1AAA_0001, &extras);
}

#[test]
fn long_wide_narrow_matches_the_host() {
    let min16_4 = 0x8000_8000_8000_8000u128;
    let min32_2 = 0x8000_0000_8000_0000u128;
    let neg1_32 = u128::from(u32::MAX) | (u128::from(u32::MAX) << 32);
    let neg1_64 = u128::from(u64::MAX);
    let neg100_32 = u128::from((-100i32) as u32) | (u128::from((-100i32) as u32) << 32);
    let neg100_64 = u128::from((-100i64) as u64);
    let extras: [[u128; 3]; 8] = [
        // Two-stage saturation checks for VQDMLAL/VQDMLSL: min * min with acc = -1, -100, 0, MAX, MIN
        [neg1_32 | (neg1_32 << 64), min16_4, min16_4],
        [neg100_32 | (neg100_32 << 64), min16_4, min16_4],
        [0, min16_4, min16_4],
        [neg1_64 | (neg1_64 << 64), min32_2, min32_2],
        [neg100_64 | (neg100_64 << 64), min32_2, min32_2],
        [0, min32_2, min32_2],
        [
            u128::from(i64::MAX as u64) | (u128::from(i64::MIN as u64) << 64),
            min32_2,
            min32_2,
        ],
        [
            u128::from(i64::MIN as u64) | (u128::from(i64::MAX as u64) << 64),
            min32_2,
            0x7FFF_FFFF_7FFF_FFFFu128,
        ],
    ];
    check_cases(DIFF_CASES, 0xD1FF_7000_2BBB_0002, &extras);
}

macro_rules! host_multi {
    ($($insn:literal),+) => {{
        fn f(regs: [u128; 3]) -> (u128, u64) {
            let mut buf = regs;
            let fpsr: u64;
            // SAFETY: reads/writes only `buf` and named registers; FPSR holds only status bits
            unsafe {
                asm!(
                    "msr fpsr, xzr",
                    "ldr q0, [{p}]",
                    "ldr q1, [{p}, #16]",
                    "ldr q2, [{p}, #32]",
                    $($insn,)+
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

type PairCase = (u32, bool, fn([u128; 3]) -> (u128, u128));

macro_rules! host_pair {
    ($($insn:literal),+) => {{
        fn f(regs: [u128; 3]) -> (u128, u128) {
            let mut buf = regs;
            // SAFETY: reads/writes only `buf` and named vector registers
            unsafe {
                asm!(
                    "ldr q0, [{p}]",
                    "ldr q1, [{p}, #16]",
                    "ldr q2, [{p}, #32]",
                    $($insn,)+
                    "str q0, [{p}]",
                    "str q2, [{p}, #32]",
                    p = in(reg) buf.as_mut_ptr(),
                    out("v0") _,
                    out("v1") _,
                    out("v2") _,
                    out("v3") _,
                    options(nostack),
                );
            }
            (buf[0], buf[2])
        }
        f as fn([u128; 3]) -> (u128, u128)
    }};
}

type F16Case = (u32, bool, fn([u128; 3], u64) -> (u128, u64));

macro_rules! host_f16 {
    ($($insn:literal),+) => {{
        fn f(regs: [u128; 3], fpcr: u64) -> (u128, u64) {
            let mut buf = regs;
            let fpsr: u64;
            // SAFETY: saves and restores FPCR; reads/writes only `buf` and named registers
            unsafe {
                asm!(
                    "mrs {old}, fpcr",
                    "msr fpcr, {fpcr}",
                    "msr fpsr, xzr",
                    "ldr q0, [{p}]",
                    "ldr q1, [{p}, #16]",
                    "ldr q2, [{p}, #32]",
                    $($insn,)+
                    "str q0, [{p}]",
                    "mrs {f}, fpsr",
                    "msr fpcr, {old}",
                    p = in(reg) buf.as_mut_ptr(),
                    fpcr = in(reg) fpcr,
                    f = out(reg) fpsr,
                    old = out(reg) _,
                    out("v0") _,
                    out("v1") _,
                    out("v2") _,
                    options(nostack),
                );
            }
            (buf[0], fpsr)
        }
        f as fn([u128; 3], u64) -> (u128, u64)
    }};
}

const SCALAR_INT_CASES: &[Case] = &[
    // vmul.i16 d0, d2, d4[0]
    (0xF292_0844, false, host!("mul v0.4h, v1.4h, v2.h[0]")),
    // vmul.i16 d0, d2, d4[1]
    (0xF292_084C, false, host!("mul v0.4h, v1.4h, v2.h[1]")),
    // vmul.i16 d0, d2, d4[2]
    (0xF292_0864, false, host!("mul v0.4h, v1.4h, v2.h[2]")),
    // vmul.i16 d0, d2, d4[3]
    (0xF292_086C, false, host!("mul v0.4h, v1.4h, v2.h[3]")),
    // vmul.i16 q0, q1, d4[0]
    (0xF392_0844, true, host!("mul v0.8h, v1.8h, v2.h[0]")),
    // vmul.i16 q0, q1, d4[1]
    (0xF392_084C, true, host!("mul v0.8h, v1.8h, v2.h[1]")),
    // vmul.i16 q0, q1, d4[2]
    (0xF392_0864, true, host!("mul v0.8h, v1.8h, v2.h[2]")),
    // vmul.i16 q0, q1, d4[3]
    (0xF392_086C, true, host!("mul v0.8h, v1.8h, v2.h[3]")),
    // vmul.i32 d0, d2, d4[0]
    (0xF2A2_0844, false, host!("mul v0.2s, v1.2s, v2.s[0]")),
    // vmul.i32 d0, d2, d4[1]
    (0xF2A2_0864, false, host!("mul v0.2s, v1.2s, v2.s[1]")),
    // vmul.i32 q0, q1, d4[0]
    (0xF3A2_0844, true, host!("mul v0.4s, v1.4s, v2.s[0]")),
    // vmul.i32 q0, q1, d4[1]
    (0xF3A2_0864, true, host!("mul v0.4s, v1.4s, v2.s[1]")),
    // vmla.i16 d0, d2, d4[0]
    (0xF292_0044, false, host!("mla v0.4h, v1.4h, v2.h[0]")),
    // vmla.i16 d0, d2, d4[1]
    (0xF292_004C, false, host!("mla v0.4h, v1.4h, v2.h[1]")),
    // vmla.i16 d0, d2, d4[2]
    (0xF292_0064, false, host!("mla v0.4h, v1.4h, v2.h[2]")),
    // vmla.i16 d0, d2, d4[3]
    (0xF292_006C, false, host!("mla v0.4h, v1.4h, v2.h[3]")),
    // vmla.i16 q0, q1, d4[0]
    (0xF392_0044, true, host!("mla v0.8h, v1.8h, v2.h[0]")),
    // vmla.i16 q0, q1, d4[1]
    (0xF392_004C, true, host!("mla v0.8h, v1.8h, v2.h[1]")),
    // vmla.i16 q0, q1, d4[2]
    (0xF392_0064, true, host!("mla v0.8h, v1.8h, v2.h[2]")),
    // vmla.i16 q0, q1, d4[3]
    (0xF392_006C, true, host!("mla v0.8h, v1.8h, v2.h[3]")),
    // vmla.i32 d0, d2, d4[0]
    (0xF2A2_0044, false, host!("mla v0.2s, v1.2s, v2.s[0]")),
    // vmla.i32 d0, d2, d4[1]
    (0xF2A2_0064, false, host!("mla v0.2s, v1.2s, v2.s[1]")),
    // vmla.i32 q0, q1, d4[0]
    (0xF3A2_0044, true, host!("mla v0.4s, v1.4s, v2.s[0]")),
    // vmla.i32 q0, q1, d4[1]
    (0xF3A2_0064, true, host!("mla v0.4s, v1.4s, v2.s[1]")),
    // vmls.i16 d0, d2, d4[0]
    (0xF292_0444, false, host!("mls v0.4h, v1.4h, v2.h[0]")),
    // vmls.i16 d0, d2, d4[1]
    (0xF292_044C, false, host!("mls v0.4h, v1.4h, v2.h[1]")),
    // vmls.i16 d0, d2, d4[2]
    (0xF292_0464, false, host!("mls v0.4h, v1.4h, v2.h[2]")),
    // vmls.i16 d0, d2, d4[3]
    (0xF292_046C, false, host!("mls v0.4h, v1.4h, v2.h[3]")),
    // vmls.i16 q0, q1, d4[0]
    (0xF392_0444, true, host!("mls v0.8h, v1.8h, v2.h[0]")),
    // vmls.i16 q0, q1, d4[1]
    (0xF392_044C, true, host!("mls v0.8h, v1.8h, v2.h[1]")),
    // vmls.i16 q0, q1, d4[2]
    (0xF392_0464, true, host!("mls v0.8h, v1.8h, v2.h[2]")),
    // vmls.i16 q0, q1, d4[3]
    (0xF392_046C, true, host!("mls v0.8h, v1.8h, v2.h[3]")),
    // vmls.i32 d0, d2, d4[0]
    (0xF2A2_0444, false, host!("mls v0.2s, v1.2s, v2.s[0]")),
    // vmls.i32 d0, d2, d4[1]
    (0xF2A2_0464, false, host!("mls v0.2s, v1.2s, v2.s[1]")),
    // vmls.i32 q0, q1, d4[0]
    (0xF3A2_0444, true, host!("mls v0.4s, v1.4s, v2.s[0]")),
    // vmls.i32 q0, q1, d4[1]
    (0xF3A2_0464, true, host!("mls v0.4s, v1.4s, v2.s[1]")),
    // vqdmulh.s16 d0, d2, d4[0]
    (0xF292_0C44, false, host!("sqdmulh v0.4h, v1.4h, v2.h[0]")),
    // vqdmulh.s16 d0, d2, d4[1]
    (0xF292_0C4C, false, host!("sqdmulh v0.4h, v1.4h, v2.h[1]")),
    // vqdmulh.s16 d0, d2, d4[2]
    (0xF292_0C64, false, host!("sqdmulh v0.4h, v1.4h, v2.h[2]")),
    // vqdmulh.s16 d0, d2, d4[3]
    (0xF292_0C6C, false, host!("sqdmulh v0.4h, v1.4h, v2.h[3]")),
    // vqdmulh.s16 q0, q1, d4[0]
    (0xF392_0C44, true, host!("sqdmulh v0.8h, v1.8h, v2.h[0]")),
    // vqdmulh.s16 q0, q1, d4[1]
    (0xF392_0C4C, true, host!("sqdmulh v0.8h, v1.8h, v2.h[1]")),
    // vqdmulh.s16 q0, q1, d4[2]
    (0xF392_0C64, true, host!("sqdmulh v0.8h, v1.8h, v2.h[2]")),
    // vqdmulh.s16 q0, q1, d4[3]
    (0xF392_0C6C, true, host!("sqdmulh v0.8h, v1.8h, v2.h[3]")),
    // vqdmulh.s32 d0, d2, d4[0]
    (0xF2A2_0C44, false, host!("sqdmulh v0.2s, v1.2s, v2.s[0]")),
    // vqdmulh.s32 d0, d2, d4[1]
    (0xF2A2_0C64, false, host!("sqdmulh v0.2s, v1.2s, v2.s[1]")),
    // vqdmulh.s32 q0, q1, d4[0]
    (0xF3A2_0C44, true, host!("sqdmulh v0.4s, v1.4s, v2.s[0]")),
    // vqdmulh.s32 q0, q1, d4[1]
    (0xF3A2_0C64, true, host!("sqdmulh v0.4s, v1.4s, v2.s[1]")),
    // vqrdmulh.s16 d0, d2, d4[0]
    (0xF292_0D44, false, host!("sqrdmulh v0.4h, v1.4h, v2.h[0]")),
    // vqrdmulh.s16 d0, d2, d4[1]
    (0xF292_0D4C, false, host!("sqrdmulh v0.4h, v1.4h, v2.h[1]")),
    // vqrdmulh.s16 d0, d2, d4[2]
    (0xF292_0D64, false, host!("sqrdmulh v0.4h, v1.4h, v2.h[2]")),
    // vqrdmulh.s16 d0, d2, d4[3]
    (0xF292_0D6C, false, host!("sqrdmulh v0.4h, v1.4h, v2.h[3]")),
    // vqrdmulh.s16 q0, q1, d4[0]
    (0xF392_0D44, true, host!("sqrdmulh v0.8h, v1.8h, v2.h[0]")),
    // vqrdmulh.s16 q0, q1, d4[1]
    (0xF392_0D4C, true, host!("sqrdmulh v0.8h, v1.8h, v2.h[1]")),
    // vqrdmulh.s16 q0, q1, d4[2]
    (0xF392_0D64, true, host!("sqrdmulh v0.8h, v1.8h, v2.h[2]")),
    // vqrdmulh.s16 q0, q1, d4[3]
    (0xF392_0D6C, true, host!("sqrdmulh v0.8h, v1.8h, v2.h[3]")),
    // vqrdmulh.s32 d0, d2, d4[0]
    (0xF2A2_0D44, false, host!("sqrdmulh v0.2s, v1.2s, v2.s[0]")),
    // vqrdmulh.s32 d0, d2, d4[1]
    (0xF2A2_0D64, false, host!("sqrdmulh v0.2s, v1.2s, v2.s[1]")),
    // vqrdmulh.s32 q0, q1, d4[0]
    (0xF3A2_0D44, true, host!("sqrdmulh v0.4s, v1.4s, v2.s[0]")),
    // vqrdmulh.s32 q0, q1, d4[1]
    (0xF3A2_0D64, true, host!("sqrdmulh v0.4s, v1.4s, v2.s[1]")),
    // vmull.s16 q0, d2, d4[0]
    (0xF292_0A44, true, host!("smull v0.4s, v1.4h, v2.h[0]")),
    // vmull.s16 q0, d2, d4[1]
    (0xF292_0A4C, true, host!("smull v0.4s, v1.4h, v2.h[1]")),
    // vmull.s16 q0, d2, d4[2]
    (0xF292_0A64, true, host!("smull v0.4s, v1.4h, v2.h[2]")),
    // vmull.s16 q0, d2, d4[3]
    (0xF292_0A6C, true, host!("smull v0.4s, v1.4h, v2.h[3]")),
    // vmull.s32 q0, d2, d4[0]
    (0xF2A2_0A44, true, host!("smull v0.2d, v1.2s, v2.s[0]")),
    // vmull.s32 q0, d2, d4[1]
    (0xF2A2_0A64, true, host!("smull v0.2d, v1.2s, v2.s[1]")),
    // vmull.u16 q0, d2, d4[0]
    (0xF392_0A44, true, host!("umull v0.4s, v1.4h, v2.h[0]")),
    // vmull.u16 q0, d2, d4[1]
    (0xF392_0A4C, true, host!("umull v0.4s, v1.4h, v2.h[1]")),
    // vmull.u16 q0, d2, d4[2]
    (0xF392_0A64, true, host!("umull v0.4s, v1.4h, v2.h[2]")),
    // vmull.u16 q0, d2, d4[3]
    (0xF392_0A6C, true, host!("umull v0.4s, v1.4h, v2.h[3]")),
    // vmull.u32 q0, d2, d4[0]
    (0xF3A2_0A44, true, host!("umull v0.2d, v1.2s, v2.s[0]")),
    // vmull.u32 q0, d2, d4[1]
    (0xF3A2_0A64, true, host!("umull v0.2d, v1.2s, v2.s[1]")),
    // vmlal.s16 q0, d2, d4[0]
    (0xF292_0244, true, host!("smlal v0.4s, v1.4h, v2.h[0]")),
    // vmlal.s16 q0, d2, d4[1]
    (0xF292_024C, true, host!("smlal v0.4s, v1.4h, v2.h[1]")),
    // vmlal.s16 q0, d2, d4[2]
    (0xF292_0264, true, host!("smlal v0.4s, v1.4h, v2.h[2]")),
    // vmlal.s16 q0, d2, d4[3]
    (0xF292_026C, true, host!("smlal v0.4s, v1.4h, v2.h[3]")),
    // vmlal.s32 q0, d2, d4[0]
    (0xF2A2_0244, true, host!("smlal v0.2d, v1.2s, v2.s[0]")),
    // vmlal.s32 q0, d2, d4[1]
    (0xF2A2_0264, true, host!("smlal v0.2d, v1.2s, v2.s[1]")),
    // vmlal.u16 q0, d2, d4[0]
    (0xF392_0244, true, host!("umlal v0.4s, v1.4h, v2.h[0]")),
    // vmlal.u16 q0, d2, d4[1]
    (0xF392_024C, true, host!("umlal v0.4s, v1.4h, v2.h[1]")),
    // vmlal.u16 q0, d2, d4[2]
    (0xF392_0264, true, host!("umlal v0.4s, v1.4h, v2.h[2]")),
    // vmlal.u16 q0, d2, d4[3]
    (0xF392_026C, true, host!("umlal v0.4s, v1.4h, v2.h[3]")),
    // vmlal.u32 q0, d2, d4[0]
    (0xF3A2_0244, true, host!("umlal v0.2d, v1.2s, v2.s[0]")),
    // vmlal.u32 q0, d2, d4[1]
    (0xF3A2_0264, true, host!("umlal v0.2d, v1.2s, v2.s[1]")),
    // vmlsl.s16 q0, d2, d4[0]
    (0xF292_0644, true, host!("smlsl v0.4s, v1.4h, v2.h[0]")),
    // vmlsl.s16 q0, d2, d4[1]
    (0xF292_064C, true, host!("smlsl v0.4s, v1.4h, v2.h[1]")),
    // vmlsl.s16 q0, d2, d4[2]
    (0xF292_0664, true, host!("smlsl v0.4s, v1.4h, v2.h[2]")),
    // vmlsl.s16 q0, d2, d4[3]
    (0xF292_066C, true, host!("smlsl v0.4s, v1.4h, v2.h[3]")),
    // vmlsl.s32 q0, d2, d4[0]
    (0xF2A2_0644, true, host!("smlsl v0.2d, v1.2s, v2.s[0]")),
    // vmlsl.s32 q0, d2, d4[1]
    (0xF2A2_0664, true, host!("smlsl v0.2d, v1.2s, v2.s[1]")),
    // vmlsl.u16 q0, d2, d4[0]
    (0xF392_0644, true, host!("umlsl v0.4s, v1.4h, v2.h[0]")),
    // vmlsl.u16 q0, d2, d4[1]
    (0xF392_064C, true, host!("umlsl v0.4s, v1.4h, v2.h[1]")),
    // vmlsl.u16 q0, d2, d4[2]
    (0xF392_0664, true, host!("umlsl v0.4s, v1.4h, v2.h[2]")),
    // vmlsl.u16 q0, d2, d4[3]
    (0xF392_066C, true, host!("umlsl v0.4s, v1.4h, v2.h[3]")),
    // vmlsl.u32 q0, d2, d4[0]
    (0xF3A2_0644, true, host!("umlsl v0.2d, v1.2s, v2.s[0]")),
    // vmlsl.u32 q0, d2, d4[1]
    (0xF3A2_0664, true, host!("umlsl v0.2d, v1.2s, v2.s[1]")),
    // vqdmull.s16 q0, d2, d4[0]
    (0xF292_0B44, true, host!("sqdmull v0.4s, v1.4h, v2.h[0]")),
    // vqdmull.s16 q0, d2, d4[1]
    (0xF292_0B4C, true, host!("sqdmull v0.4s, v1.4h, v2.h[1]")),
    // vqdmull.s16 q0, d2, d4[2]
    (0xF292_0B64, true, host!("sqdmull v0.4s, v1.4h, v2.h[2]")),
    // vqdmull.s16 q0, d2, d4[3]
    (0xF292_0B6C, true, host!("sqdmull v0.4s, v1.4h, v2.h[3]")),
    // vqdmull.s32 q0, d2, d4[0]
    (0xF2A2_0B44, true, host!("sqdmull v0.2d, v1.2s, v2.s[0]")),
    // vqdmull.s32 q0, d2, d4[1]
    (0xF2A2_0B64, true, host!("sqdmull v0.2d, v1.2s, v2.s[1]")),
    // vqdmlal.s16 q0, d2, d4[0]
    (0xF292_0344, true, host!("sqdmlal v0.4s, v1.4h, v2.h[0]")),
    // vqdmlal.s16 q0, d2, d4[1]
    (0xF292_034C, true, host!("sqdmlal v0.4s, v1.4h, v2.h[1]")),
    // vqdmlal.s16 q0, d2, d4[2]
    (0xF292_0364, true, host!("sqdmlal v0.4s, v1.4h, v2.h[2]")),
    // vqdmlal.s16 q0, d2, d4[3]
    (0xF292_036C, true, host!("sqdmlal v0.4s, v1.4h, v2.h[3]")),
    // vqdmlal.s32 q0, d2, d4[0]
    (0xF2A2_0344, true, host!("sqdmlal v0.2d, v1.2s, v2.s[0]")),
    // vqdmlal.s32 q0, d2, d4[1]
    (0xF2A2_0364, true, host!("sqdmlal v0.2d, v1.2s, v2.s[1]")),
    // vqdmlsl.s16 q0, d2, d4[0]
    (0xF292_0744, true, host!("sqdmlsl v0.4s, v1.4h, v2.h[0]")),
    // vqdmlsl.s16 q0, d2, d4[1]
    (0xF292_074C, true, host!("sqdmlsl v0.4s, v1.4h, v2.h[1]")),
    // vqdmlsl.s16 q0, d2, d4[2]
    (0xF292_0764, true, host!("sqdmlsl v0.4s, v1.4h, v2.h[2]")),
    // vqdmlsl.s16 q0, d2, d4[3]
    (0xF292_076C, true, host!("sqdmlsl v0.4s, v1.4h, v2.h[3]")),
    // vqdmlsl.s32 q0, d2, d4[0]
    (0xF2A2_0744, true, host!("sqdmlsl v0.2d, v1.2s, v2.s[0]")),
    // vqdmlsl.s32 q0, d2, d4[1]
    (0xF2A2_0764, true, host!("sqdmlsl v0.2d, v1.2s, v2.s[1]")),
];

const SCALAR_FLOAT_CASES: &[FloatCase] = &[
    // vmul.f32 d0, d2, d4[0]
    (
        0xF2A2_0944,
        false,
        false,
        host_fp!("fmul v0.2s, v1.2s, v2.s[0]"),
    ),
    // vmla.f32 d0, d2, d4[0]
    (
        0xF2A2_0144,
        false,
        false,
        host_fp!("fmul v3.2s, v1.2s, v2.s[0]", "fadd v0.2s, v0.2s, v3.2s"),
    ),
    // vmls.f32 d0, d2, d4[0]
    (
        0xF2A2_0544,
        false,
        false,
        host_fp!("fmul v3.2s, v1.2s, v2.s[0]", "fsub v0.2s, v0.2s, v3.2s"),
    ),
    // vmul.f32 d0, d2, d4[1]
    (
        0xF2A2_0964,
        false,
        false,
        host_fp!("fmul v0.2s, v1.2s, v2.s[1]"),
    ),
    // vmla.f32 d0, d2, d4[1]
    (
        0xF2A2_0164,
        false,
        false,
        host_fp!("fmul v3.2s, v1.2s, v2.s[1]", "fadd v0.2s, v0.2s, v3.2s"),
    ),
    // vmls.f32 d0, d2, d4[1]
    (
        0xF2A2_0564,
        false,
        false,
        host_fp!("fmul v3.2s, v1.2s, v2.s[1]", "fsub v0.2s, v0.2s, v3.2s"),
    ),
    // vmul.f32 q0, q1, d4[0]
    (
        0xF3A2_0944,
        true,
        false,
        host_fp!("fmul v0.4s, v1.4s, v2.s[0]"),
    ),
    // vmla.f32 q0, q1, d4[0]
    (
        0xF3A2_0144,
        true,
        false,
        host_fp!("fmul v3.4s, v1.4s, v2.s[0]", "fadd v0.4s, v0.4s, v3.4s"),
    ),
    // vmls.f32 q0, q1, d4[0]
    (
        0xF3A2_0544,
        true,
        false,
        host_fp!("fmul v3.4s, v1.4s, v2.s[0]", "fsub v0.4s, v0.4s, v3.4s"),
    ),
    // vmul.f32 q0, q1, d4[1]
    (
        0xF3A2_0964,
        true,
        false,
        host_fp!("fmul v0.4s, v1.4s, v2.s[1]"),
    ),
    // vmla.f32 q0, q1, d4[1]
    (
        0xF3A2_0164,
        true,
        false,
        host_fp!("fmul v3.4s, v1.4s, v2.s[1]", "fadd v0.4s, v0.4s, v3.4s"),
    ),
    // vmls.f32 q0, q1, d4[1]
    (
        0xF3A2_0564,
        true,
        false,
        host_fp!("fmul v3.4s, v1.4s, v2.s[1]", "fsub v0.4s, v0.4s, v3.4s"),
    ),
];

const MISC_INT_CASES: &[Case] = &[
    // vrev64.8 d0, d4
    (0xF3B0_0004, false, host_multi!("rev64 v0.8b, v2.8b")),
    // vrev64.8 q0, q2
    (0xF3B0_0044, true, host_multi!("rev64 v0.16b, v2.16b")),
    // vrev64.16 d0, d4
    (0xF3B4_0004, false, host_multi!("rev64 v0.4h, v2.4h")),
    // vrev64.16 q0, q2
    (0xF3B4_0044, true, host_multi!("rev64 v0.8h, v2.8h")),
    // vrev64.32 d0, d4
    (0xF3B8_0004, false, host_multi!("rev64 v0.2s, v2.2s")),
    // vrev64.32 q0, q2
    (0xF3B8_0044, true, host_multi!("rev64 v0.4s, v2.4s")),
    // vrev32.8 d0, d4
    (0xF3B0_0084, false, host_multi!("rev32 v0.8b, v2.8b")),
    // vrev32.8 q0, q2
    (0xF3B0_00C4, true, host_multi!("rev32 v0.16b, v2.16b")),
    // vrev32.16 d0, d4
    (0xF3B4_0084, false, host_multi!("rev32 v0.4h, v2.4h")),
    // vrev32.16 q0, q2
    (0xF3B4_00C4, true, host_multi!("rev32 v0.8h, v2.8h")),
    // vrev16.8 d0, d4
    (0xF3B0_0104, false, host_multi!("rev16 v0.8b, v2.8b")),
    // vrev16.8 q0, q2
    (0xF3B0_0144, true, host_multi!("rev16 v0.16b, v2.16b")),
    // vcls.s8 d0, d4
    (0xF3B0_0404, false, host_multi!("cls v0.8b, v2.8b")),
    // vcls.s8 q0, q2
    (0xF3B0_0444, true, host_multi!("cls v0.16b, v2.16b")),
    // vcls.s16 d0, d4
    (0xF3B4_0404, false, host_multi!("cls v0.4h, v2.4h")),
    // vcls.s16 q0, q2
    (0xF3B4_0444, true, host_multi!("cls v0.8h, v2.8h")),
    // vcls.s32 d0, d4
    (0xF3B8_0404, false, host_multi!("cls v0.2s, v2.2s")),
    // vcls.s32 q0, q2
    (0xF3B8_0444, true, host_multi!("cls v0.4s, v2.4s")),
    // vclz.i8 d0, d4
    (0xF3B0_0484, false, host_multi!("clz v0.8b, v2.8b")),
    // vclz.i8 q0, q2
    (0xF3B0_04C4, true, host_multi!("clz v0.16b, v2.16b")),
    // vclz.i16 d0, d4
    (0xF3B4_0484, false, host_multi!("clz v0.4h, v2.4h")),
    // vclz.i16 q0, q2
    (0xF3B4_04C4, true, host_multi!("clz v0.8h, v2.8h")),
    // vclz.i32 d0, d4
    (0xF3B8_0484, false, host_multi!("clz v0.2s, v2.2s")),
    // vclz.i32 q0, q2
    (0xF3B8_04C4, true, host_multi!("clz v0.4s, v2.4s")),
    // vcnt.8 d0, d4
    (0xF3B0_0504, false, host_multi!("cnt v0.8b, v2.8b")),
    // vcnt.8 q0, q2
    (0xF3B0_0544, true, host_multi!("cnt v0.16b, v2.16b")),
    // vpaddl.s8 d0, d4
    (0xF3B0_0204, false, host_multi!("saddlp v0.4h, v2.8b")),
    // vpaddl.s8 q0, q2
    (0xF3B0_0244, true, host_multi!("saddlp v0.8h, v2.16b")),
    // vpaddl.s16 d0, d4
    (0xF3B4_0204, false, host_multi!("saddlp v0.2s, v2.4h")),
    // vpaddl.s16 q0, q2
    (0xF3B4_0244, true, host_multi!("saddlp v0.4s, v2.8h")),
    // vpaddl.s32 d0, d4
    (0xF3B8_0204, false, host_multi!("saddlp v0.1d, v2.2s")),
    // vpaddl.s32 q0, q2
    (0xF3B8_0244, true, host_multi!("saddlp v0.2d, v2.4s")),
    // vpaddl.u8 d0, d4
    (0xF3B0_0284, false, host_multi!("uaddlp v0.4h, v2.8b")),
    // vpaddl.u8 q0, q2
    (0xF3B0_02C4, true, host_multi!("uaddlp v0.8h, v2.16b")),
    // vpaddl.u16 d0, d4
    (0xF3B4_0284, false, host_multi!("uaddlp v0.2s, v2.4h")),
    // vpaddl.u16 q0, q2
    (0xF3B4_02C4, true, host_multi!("uaddlp v0.4s, v2.8h")),
    // vpaddl.u32 d0, d4
    (0xF3B8_0284, false, host_multi!("uaddlp v0.1d, v2.2s")),
    // vpaddl.u32 q0, q2
    (0xF3B8_02C4, true, host_multi!("uaddlp v0.2d, v2.4s")),
    // vpadal.s8 d0, d4
    (0xF3B0_0604, false, host_multi!("sadalp v0.4h, v2.8b")),
    // vpadal.s8 q0, q2
    (0xF3B0_0644, true, host_multi!("sadalp v0.8h, v2.16b")),
    // vpadal.s16 d0, d4
    (0xF3B4_0604, false, host_multi!("sadalp v0.2s, v2.4h")),
    // vpadal.s16 q0, q2
    (0xF3B4_0644, true, host_multi!("sadalp v0.4s, v2.8h")),
    // vpadal.s32 d0, d4
    (0xF3B8_0604, false, host_multi!("sadalp v0.1d, v2.2s")),
    // vpadal.s32 q0, q2
    (0xF3B8_0644, true, host_multi!("sadalp v0.2d, v2.4s")),
    // vpadal.u8 d0, d4
    (0xF3B0_0684, false, host_multi!("uadalp v0.4h, v2.8b")),
    // vpadal.u8 q0, q2
    (0xF3B0_06C4, true, host_multi!("uadalp v0.8h, v2.16b")),
    // vpadal.u16 d0, d4
    (0xF3B4_0684, false, host_multi!("uadalp v0.2s, v2.4h")),
    // vpadal.u16 q0, q2
    (0xF3B4_06C4, true, host_multi!("uadalp v0.4s, v2.8h")),
    // vpadal.u32 d0, d4
    (0xF3B8_0684, false, host_multi!("uadalp v0.1d, v2.2s")),
    // vpadal.u32 q0, q2
    (0xF3B8_06C4, true, host_multi!("uadalp v0.2d, v2.4s")),
    // vabs.s8 d0, d4
    (0xF3B1_0304, false, host_multi!("abs v0.8b, v2.8b")),
    // vabs.s8 q0, q2
    (0xF3B1_0344, true, host_multi!("abs v0.16b, v2.16b")),
    // vabs.s16 d0, d4
    (0xF3B5_0304, false, host_multi!("abs v0.4h, v2.4h")),
    // vabs.s16 q0, q2
    (0xF3B5_0344, true, host_multi!("abs v0.8h, v2.8h")),
    // vabs.s32 d0, d4
    (0xF3B9_0304, false, host_multi!("abs v0.2s, v2.2s")),
    // vabs.s32 q0, q2
    (0xF3B9_0344, true, host_multi!("abs v0.4s, v2.4s")),
    // vneg.s8 d0, d4
    (0xF3B1_0384, false, host_multi!("neg v0.8b, v2.8b")),
    // vneg.s8 q0, q2
    (0xF3B1_03C4, true, host_multi!("neg v0.16b, v2.16b")),
    // vneg.s16 d0, d4
    (0xF3B5_0384, false, host_multi!("neg v0.4h, v2.4h")),
    // vneg.s16 q0, q2
    (0xF3B5_03C4, true, host_multi!("neg v0.8h, v2.8h")),
    // vneg.s32 d0, d4
    (0xF3B9_0384, false, host_multi!("neg v0.2s, v2.2s")),
    // vneg.s32 q0, q2
    (0xF3B9_03C4, true, host_multi!("neg v0.4s, v2.4s")),
    // vqabs.s8 d0, d4
    (0xF3B0_0704, false, host_multi!("sqabs v0.8b, v2.8b")),
    // vqabs.s8 q0, q2
    (0xF3B0_0744, true, host_multi!("sqabs v0.16b, v2.16b")),
    // vqabs.s16 d0, d4
    (0xF3B4_0704, false, host_multi!("sqabs v0.4h, v2.4h")),
    // vqabs.s16 q0, q2
    (0xF3B4_0744, true, host_multi!("sqabs v0.8h, v2.8h")),
    // vqabs.s32 d0, d4
    (0xF3B8_0704, false, host_multi!("sqabs v0.2s, v2.2s")),
    // vqabs.s32 q0, q2
    (0xF3B8_0744, true, host_multi!("sqabs v0.4s, v2.4s")),
    // vqneg.s8 d0, d4
    (0xF3B0_0784, false, host_multi!("sqneg v0.8b, v2.8b")),
    // vqneg.s8 q0, q2
    (0xF3B0_07C4, true, host_multi!("sqneg v0.16b, v2.16b")),
    // vqneg.s16 d0, d4
    (0xF3B4_0784, false, host_multi!("sqneg v0.4h, v2.4h")),
    // vqneg.s16 q0, q2
    (0xF3B4_07C4, true, host_multi!("sqneg v0.8h, v2.8h")),
    // vqneg.s32 d0, d4
    (0xF3B8_0784, false, host_multi!("sqneg v0.2s, v2.2s")),
    // vqneg.s32 q0, q2
    (0xF3B8_07C4, true, host_multi!("sqneg v0.4s, v2.4s")),
    // vcgt.s8 d0, d4, #0
    (0xF3B1_0004, false, host_multi!("cmgt v0.8b, v2.8b, #0")),
    // vcgt.s8 q0, q2, #0
    (0xF3B1_0044, true, host_multi!("cmgt v0.16b, v2.16b, #0")),
    // vcgt.s16 d0, d4, #0
    (0xF3B5_0004, false, host_multi!("cmgt v0.4h, v2.4h, #0")),
    // vcgt.s16 q0, q2, #0
    (0xF3B5_0044, true, host_multi!("cmgt v0.8h, v2.8h, #0")),
    // vcgt.s32 d0, d4, #0
    (0xF3B9_0004, false, host_multi!("cmgt v0.2s, v2.2s, #0")),
    // vcgt.s32 q0, q2, #0
    (0xF3B9_0044, true, host_multi!("cmgt v0.4s, v2.4s, #0")),
    // vcge.s8 d0, d4, #0
    (0xF3B1_0084, false, host_multi!("cmge v0.8b, v2.8b, #0")),
    // vcge.s8 q0, q2, #0
    (0xF3B1_00C4, true, host_multi!("cmge v0.16b, v2.16b, #0")),
    // vcge.s16 d0, d4, #0
    (0xF3B5_0084, false, host_multi!("cmge v0.4h, v2.4h, #0")),
    // vcge.s16 q0, q2, #0
    (0xF3B5_00C4, true, host_multi!("cmge v0.8h, v2.8h, #0")),
    // vcge.s32 d0, d4, #0
    (0xF3B9_0084, false, host_multi!("cmge v0.2s, v2.2s, #0")),
    // vcge.s32 q0, q2, #0
    (0xF3B9_00C4, true, host_multi!("cmge v0.4s, v2.4s, #0")),
    // vceq.i8 d0, d4, #0
    (0xF3B1_0104, false, host_multi!("cmeq v0.8b, v2.8b, #0")),
    // vceq.i8 q0, q2, #0
    (0xF3B1_0144, true, host_multi!("cmeq v0.16b, v2.16b, #0")),
    // vceq.i16 d0, d4, #0
    (0xF3B5_0104, false, host_multi!("cmeq v0.4h, v2.4h, #0")),
    // vceq.i16 q0, q2, #0
    (0xF3B5_0144, true, host_multi!("cmeq v0.8h, v2.8h, #0")),
    // vceq.i32 d0, d4, #0
    (0xF3B9_0104, false, host_multi!("cmeq v0.2s, v2.2s, #0")),
    // vceq.i32 q0, q2, #0
    (0xF3B9_0144, true, host_multi!("cmeq v0.4s, v2.4s, #0")),
    // vcle.s8 d0, d4, #0
    (0xF3B1_0184, false, host_multi!("cmle v0.8b, v2.8b, #0")),
    // vcle.s8 q0, q2, #0
    (0xF3B1_01C4, true, host_multi!("cmle v0.16b, v2.16b, #0")),
    // vcle.s16 d0, d4, #0
    (0xF3B5_0184, false, host_multi!("cmle v0.4h, v2.4h, #0")),
    // vcle.s16 q0, q2, #0
    (0xF3B5_01C4, true, host_multi!("cmle v0.8h, v2.8h, #0")),
    // vcle.s32 d0, d4, #0
    (0xF3B9_0184, false, host_multi!("cmle v0.2s, v2.2s, #0")),
    // vcle.s32 q0, q2, #0
    (0xF3B9_01C4, true, host_multi!("cmle v0.4s, v2.4s, #0")),
    // vclt.s8 d0, d4, #0
    (0xF3B1_0204, false, host_multi!("cmlt v0.8b, v2.8b, #0")),
    // vclt.s8 q0, q2, #0
    (0xF3B1_0244, true, host_multi!("cmlt v0.16b, v2.16b, #0")),
    // vclt.s16 d0, d4, #0
    (0xF3B5_0204, false, host_multi!("cmlt v0.4h, v2.4h, #0")),
    // vclt.s16 q0, q2, #0
    (0xF3B5_0244, true, host_multi!("cmlt v0.8h, v2.8h, #0")),
    // vclt.s32 d0, d4, #0
    (0xF3B9_0204, false, host_multi!("cmlt v0.2s, v2.2s, #0")),
    // vclt.s32 q0, q2, #0
    (0xF3B9_0244, true, host_multi!("cmlt v0.4s, v2.4s, #0")),
    // vmvn d0, d4
    (0xF3B0_0584, false, host_multi!("not v0.8b, v2.8b")),
    // vmvn q0, q2
    (0xF3B0_05C4, true, host_multi!("not v0.16b, v2.16b")),
    // vmovn.i16 d0, q2
    (0xF3B2_0204, false, host_multi!("xtn v0.8b, v2.8h")),
    // vmovn.i32 d0, q2
    (0xF3B6_0204, false, host_multi!("xtn v0.4h, v2.4s")),
    // vmovn.i64 d0, q2
    (0xF3BA_0204, false, host_multi!("xtn v0.2s, v2.2d")),
    // vqmovn.s16 d0, q2
    (0xF3B2_0284, false, host_multi!("sqxtn v0.8b, v2.8h")),
    // vqmovn.s32 d0, q2
    (0xF3B6_0284, false, host_multi!("sqxtn v0.4h, v2.4s")),
    // vqmovn.s64 d0, q2
    (0xF3BA_0284, false, host_multi!("sqxtn v0.2s, v2.2d")),
    // vqmovn.u16 d0, q2
    (0xF3B2_02C4, false, host_multi!("uqxtn v0.8b, v2.8h")),
    // vqmovn.u32 d0, q2
    (0xF3B6_02C4, false, host_multi!("uqxtn v0.4h, v2.4s")),
    // vqmovn.u64 d0, q2
    (0xF3BA_02C4, false, host_multi!("uqxtn v0.2s, v2.2d")),
    // vqmovun.s16 d0, q2
    (0xF3B2_0244, false, host_multi!("sqxtun v0.8b, v2.8h")),
    // vqmovun.s32 d0, q2
    (0xF3B6_0244, false, host_multi!("sqxtun v0.4h, v2.4s")),
    // vqmovun.s64 d0, q2
    (0xF3BA_0244, false, host_multi!("sqxtun v0.2s, v2.2d")),
];

const PAIR_CASES: &[PairCase] = &[
    // vswp d0, d4
    (
        0xF3B2_0004,
        false,
        host_pair!("mov v3.8b, v0.8b", "mov v0.8b, v2.8b", "mov v2.8b, v3.8b"),
    ),
    // vswp q0, q2
    (
        0xF3B2_0044,
        true,
        host_pair!(
            "mov v3.16b, v0.16b",
            "mov v0.16b, v2.16b",
            "mov v2.16b, v3.16b"
        ),
    ),
    // vtrn.8 d0, d4
    (
        0xF3B2_0084,
        false,
        host_pair!(
            "mov v3.16b, v0.16b",
            "trn1 v0.8b, v3.8b, v2.8b",
            "trn2 v2.8b, v3.8b, v2.8b"
        ),
    ),
    // vtrn.8 q0, q2
    (
        0xF3B2_00C4,
        true,
        host_pair!(
            "mov v3.16b, v0.16b",
            "trn1 v0.16b, v3.16b, v2.16b",
            "trn2 v2.16b, v3.16b, v2.16b"
        ),
    ),
    // vtrn.16 d0, d4
    (
        0xF3B6_0084,
        false,
        host_pair!(
            "mov v3.16b, v0.16b",
            "trn1 v0.4h, v3.4h, v2.4h",
            "trn2 v2.4h, v3.4h, v2.4h"
        ),
    ),
    // vtrn.16 q0, q2
    (
        0xF3B6_00C4,
        true,
        host_pair!(
            "mov v3.16b, v0.16b",
            "trn1 v0.8h, v3.8h, v2.8h",
            "trn2 v2.8h, v3.8h, v2.8h"
        ),
    ),
    // vtrn.32 d0, d4
    (
        0xF3BA_0084,
        false,
        host_pair!(
            "mov v3.16b, v0.16b",
            "trn1 v0.2s, v3.2s, v2.2s",
            "trn2 v2.2s, v3.2s, v2.2s"
        ),
    ),
    // vtrn.32 q0, q2
    (
        0xF3BA_00C4,
        true,
        host_pair!(
            "mov v3.16b, v0.16b",
            "trn1 v0.4s, v3.4s, v2.4s",
            "trn2 v2.4s, v3.4s, v2.4s"
        ),
    ),
    // vuzp.8 d0, d4
    (
        0xF3B2_0104,
        false,
        host_pair!(
            "mov v3.16b, v0.16b",
            "uzp1 v0.8b, v3.8b, v2.8b",
            "uzp2 v2.8b, v3.8b, v2.8b"
        ),
    ),
    // vuzp.8 q0, q2
    (
        0xF3B2_0144,
        true,
        host_pair!(
            "mov v3.16b, v0.16b",
            "uzp1 v0.16b, v3.16b, v2.16b",
            "uzp2 v2.16b, v3.16b, v2.16b"
        ),
    ),
    // vuzp.16 d0, d4
    (
        0xF3B6_0104,
        false,
        host_pair!(
            "mov v3.16b, v0.16b",
            "uzp1 v0.4h, v3.4h, v2.4h",
            "uzp2 v2.4h, v3.4h, v2.4h"
        ),
    ),
    // vuzp.16 q0, q2
    (
        0xF3B6_0144,
        true,
        host_pair!(
            "mov v3.16b, v0.16b",
            "uzp1 v0.8h, v3.8h, v2.8h",
            "uzp2 v2.8h, v3.8h, v2.8h"
        ),
    ),
    // vuzp.32 q0, q2
    (
        0xF3BA_0144,
        true,
        host_pair!(
            "mov v3.16b, v0.16b",
            "uzp1 v0.4s, v3.4s, v2.4s",
            "uzp2 v2.4s, v3.4s, v2.4s"
        ),
    ),
    // vzip.8 d0, d4
    (
        0xF3B2_0184,
        false,
        host_pair!(
            "mov v3.16b, v0.16b",
            "zip1 v0.8b, v3.8b, v2.8b",
            "zip2 v2.8b, v3.8b, v2.8b"
        ),
    ),
    // vzip.8 q0, q2
    (
        0xF3B2_01C4,
        true,
        host_pair!(
            "mov v3.16b, v0.16b",
            "zip1 v0.16b, v3.16b, v2.16b",
            "zip2 v2.16b, v3.16b, v2.16b"
        ),
    ),
    // vzip.16 d0, d4
    (
        0xF3B6_0184,
        false,
        host_pair!(
            "mov v3.16b, v0.16b",
            "zip1 v0.4h, v3.4h, v2.4h",
            "zip2 v2.4h, v3.4h, v2.4h"
        ),
    ),
    // vzip.16 q0, q2
    (
        0xF3B6_01C4,
        true,
        host_pair!(
            "mov v3.16b, v0.16b",
            "zip1 v0.8h, v3.8h, v2.8h",
            "zip2 v2.8h, v3.8h, v2.8h"
        ),
    ),
    // vzip.32 q0, q2
    (
        0xF3BA_01C4,
        true,
        host_pair!(
            "mov v3.16b, v0.16b",
            "zip1 v0.4s, v3.4s, v2.4s",
            "zip2 v2.4s, v3.4s, v2.4s"
        ),
    ),
];

const F16_CASES: &[F16Case] = &[
    // vcvt.f16.f32 d0, q2
    (0xF3B6_0604, false, host_f16!("fcvtn v0.4h, v2.4s")),
    // vcvt.f32.f16 q0, d4
    (0xF3B6_0704, true, host_f16!("fcvtl v0.4s, v2.4h")),
];

#[test]
fn scalar_integer_matches_the_host() {
    let min16_4 = 0x8000_8000_8000_8000u128;
    let min32_2 = 0x8000_0000_8000_0000u128;
    let neg1_32 = u128::from(u32::MAX) | (u128::from(u32::MAX) << 32);
    let neg1_64 = u128::from(u64::MAX);
    let extras: [[u128; 3]; 4] = [
        // Two-stage saturation checks for VQDMLAL/VQDMLSL by scalar
        [neg1_32 | (neg1_32 << 64), min16_4, min16_4],
        [0, min16_4, min16_4],
        [neg1_64 | (neg1_64 << 64), min32_2, min32_2],
        [0, min32_2, min32_2],
    ];
    check_cases(SCALAR_INT_CASES, 0x5CA1_A400_1111_0001, &extras);
}

#[test]
fn scalar_float_matches_the_host() {
    let mut rng = Rng(0x5CA1_AF10_2222_0002);
    for &(word, q, finite, host) in SCALAR_FLOAT_CASES {
        let mut m = FlatMemory::new(0x1000, 4);
        m.put_words(0x1000, &[word]);
        let built = build_block(&m, 0x1000, ItState::NONE, 1, &|_| false).unwrap();
        for _ in 0..N {
            let regs = [rng.floats(finite), rng.floats(finite), rng.floats(finite)];
            let mut s = GuestState::new();
            s.r[15] = 0x1000;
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

#[test]
fn misc_integer_matches_the_host() {
    let min8 = 0x8080_8080_8080_8080u128;
    let min16 = 0x8000_8000_8000_8000u128;
    let min32 = 0x8000_0000_8000_0000u128;
    let min64 = 0x8000_0000_0000_0000u128;
    let all1 = u128::MAX;
    let extras: [[u128; 3]; 6] = [
        [0, 0, 0],
        [all1, 0, all1],
        [0, 0, min8 | (min8 << 64)],
        [0, 0, min16 | (min16 << 64)],
        [0, 0, min32 | (min32 << 64)],
        [0, 0, min64 | (min64 << 64)],
    ];
    check_cases(MISC_INT_CASES, 0x0015_C100_3333_0003, &extras);
}

#[test]
fn pair_permutes_match_the_host() {
    let mut rng = Rng(0x9A12_0000_4444_0004);
    for &(word, q, host) in PAIR_CASES {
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
            let (want_d, want_m) = host(regs);
            let (got_d, got_m, wd, wm) = if q {
                (s.q(0), s.q(2), want_d, want_m)
            } else {
                (
                    u128::from(s.d(0)),
                    u128::from(s.d(4)),
                    want_d & u128::from(u64::MAX),
                    want_m & u128::from(u64::MAX),
                )
            };
            let ctx = format!(
                "{word:#010x} on {:#034x} {:#034x} {:#034x}",
                regs[0], regs[1], regs[2]
            );
            assert_eq!(got_d, wd, "d of {ctx}");
            assert_eq!(got_m, wm, "m of {ctx}");
            assert_eq!(s.q(1), regs[1], "q1 preserved in {ctx}");
            if !q {
                assert_eq!(s.q(0) >> 64, regs[0] >> 64, "d high half of {ctx}");
                assert_eq!(s.q(2) >> 64, regs[2] >> 64, "m high half of {ctx}");
            }
        }
    }
}

#[test]
fn f16_conversions_match_the_host() {
    const F16_EDGES: [u16; 16] = [
        0x0000, 0x8000, 0x0001, 0x8001, 0x03FF, 0x0400, 0x3C00, 0xBC00, 0x7BFF, 0xFBFF, 0x7C00,
        0xFC00, 0x7C01, 0x7E00, 0xFE00, 0xFFFF,
    ];
    let mut rng = Rng(0xF160_C000_5555_0005);
    for &(word, out_q, host) in F16_CASES {
        let mut m = FlatMemory::new(0x1000, 4);
        m.put_words(0x1000, &[word]);
        let built = build_block(&m, 0x1000, ItState::NONE, 1, &|_| false).unwrap();
        for ahp in [false, true] {
            let fpcr_std = if ahp { 0x0700_0000u64 } else { 0x0300_0000u64 };
            for _ in 0..N {
                let src = if out_q {
                    // f16 -> f32: 4 half-precision lanes in low 64 bits
                    let mut v = 0u128;
                    for i in 0..4 {
                        let lane = match rng.next() % 4 {
                            0 => F16_EDGES[(rng.next() as usize) % F16_EDGES.len()],
                            _ => rng.next() as u16,
                        };
                        v |= u128::from(lane) << (16 * i);
                    }
                    v
                } else {
                    rng.floats(false)
                };
                let regs = [rng.vector(), rng.vector(), src];
                let mut s = GuestState::new();
                s.r[15] = 0x1000;
                // Random RMode/FZ/DN must be ignored by standard mode; AHP must be preserved.
                s.fpscr = ((rng.next() as u32) & 0x03C0_0000) | if ahp { 1 << 26 } else { 0 };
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
                let (want, fpsr) = host(regs, fpcr_std);
                let (got, want) = if out_q {
                    (s.q(0), want)
                } else {
                    (u128::from(s.d(0)), want & u128::from(u64::MAX))
                };
                let ctx = format!("{word:#010x} ahp={ahp} on {src:#034x}");
                assert_eq!(got, want, "{ctx}");
                assert_eq!(s.fpscr & 0x9F, (fpsr & 0x9F) as u32, "flags of {ctx}");
                assert_eq!(s.fpscr & !0x9F, mode, "FPSCR of {ctx}");
                if !out_q {
                    assert_eq!(s.q(0) >> 64, regs[0] >> 64, "high half of {ctx}");
                }
            }
        }
    }
}

#[test]
fn scalar_and_swp_aliasing() {
    // vmul.i16 q0, q0, d0[1] (d == n == m)
    // Encoding verified via clang/llvm-objdump:
    //   vmul.i16 q0, q0, d0[1] = 0xF390_0848
    //   vswp d0, d0            = 0xF3B2_0000
    let mut m = FlatMemory::new(0x1000, 8);
    m.put_words(0x1000, &[0xF390_0848, 0xF3B2_0000]);
    let built = build_block(&m, 0x1000, ItState::NONE, 2, &|_| false).unwrap();
    let lanes = [3u16, 5, 7, 11, 13, 17, 19, 23];
    let mut q0 = 0u128;
    for (i, &v) in lanes.iter().enumerate() {
        q0 |= u128::from(v) << (16 * i);
    }
    let mut want = 0u128;
    for (i, &v) in lanes.iter().enumerate() {
        want |= u128::from(v.wrapping_mul(5)) << (16 * i);
    }
    let mut s = GuestState::new();
    s.r[15] = 0x1000;
    s.set_q(0, q0);
    let flow = exec_block(&mut s, &mut m, &built.block);
    assert!(matches!(flow, Flow::Goto { key: 0x1008, .. }), "{flow:?}");
    assert_eq!(s.q(0), want);
}
