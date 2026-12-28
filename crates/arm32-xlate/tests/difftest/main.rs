// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Differential tests of the AArch32 translator (spec §7): the qemu-arm oracle and the test programs it
// runs.

mod elf32_builder;
mod qemu_runner;

use elf32_builder::{Code, StateIn, layout};

const N: u32 = 1 << 31;
const Z: u32 = 1 << 30;
const C: u32 = 1 << 29;
const V: u32 = 1 << 28;

/// `adds r0, r1, r2` in A32 and T32 from the same state: 0x7FFFFFFF + 1 overflows (N and V set).
#[test]
fn qemu_oracle_runs_a32_and_t32() {
    let Some(qemu) = qemu_runner::qemu_or_skip("qemu_oracle_runs_a32_and_t32") else {
        return;
    };
    let mut state = StateIn {
        apsr: Z | C,
        ..StateIn::default()
    };
    state.r[1] = 0x7FFF_FFFF;
    state.r[2] = 1;
    state.r[13] = 0x1234_5678;
    state.r[14] = 0x8765_4321;
    state.d[31] = 0x0123_4567_89AB_CDEF;
    state.fpscr = 0x0300_0000; // DN and FZ

    // adds r0, r1, r2 (A32 0xE0910002, T32 0x1888; from LLVM's assembler)
    for (thumb, len) in [(false, 4u32), (true, 2)] {
        let code = if thumb {
            Code::T32(&[0x1888])
        } else {
            Code::A32(&[0xE091_0002])
        };
        let snap = qemu_runner::run(
            &qemu,
            &StateIn {
                thumb,
                ..state.clone()
            },
            code,
            &[],
        )
        .unwrap_or_else(|e| panic!("thumb={thumb}: {e}"));
        assert!(
            snap.ended_normally(len),
            "thumb={thumb}: signal {} at {:#x}",
            snap.signo,
            snap.r[15]
        );
        assert_eq!(snap.r[0], 0x8000_0000, "thumb={thumb}");
        assert_eq!(snap.nzcv(), N | V, "thumb={thumb}");
        assert_eq!(snap.cpsr & (1 << 5) != 0, thumb, "T bit");
        assert_eq!(
            (snap.r[1], snap.r[2], snap.r[13], snap.r[14]),
            (0x7FFF_FFFF, 1, 0x1234_5678, 0x8765_4321)
        );
        assert_eq!(snap.d[31], 0x0123_4567_89AB_CDEF);
        assert_eq!(snap.fpscr & 0x0300_0000, 0x0300_0000);
    }
}

/// A store to the test page is reported back.
#[test]
fn qemu_oracle_reports_the_test_page() {
    let Some(qemu) = qemu_runner::qemu_or_skip("qemu_oracle_reports_the_test_page") else {
        return;
    };
    let mut state = StateIn::default();
    state.r[0] = layout::PAGE + 0x10;
    state.r[1] = 0xDEAD_BEEF;
    // str r1, [r0] (0xE5801000, from LLVM's assembler)
    let snap = qemu_runner::run(&qemu, &state, Code::A32(&[0xE580_1000]), &[7; 16]).unwrap();
    assert!(snap.ended_normally(4));
    assert_eq!(&snap.page[..16], &[7; 16]);
    assert_eq!(&snap.page[0x10..0x14], &0xDEAD_BEEFu32.to_le_bytes());
}
