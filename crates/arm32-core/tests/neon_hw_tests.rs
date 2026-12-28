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

impl Rng {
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
