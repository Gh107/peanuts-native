// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Dead-flag elimination tests (arm32.md §4.4): shape checks on hand-encoded A32 blocks, and random blocks run before
// and after the pass by the interpreter, which must agree.

use arm32_core::GuestState;
use arm32_core::ItState;
use arm32_core::block::{BuiltBlock, build_block};
use arm32_core::interp::{FlatMemory, Flow, exec_block};
use arm32_core::ir::{FlagMask, Op, Stmt, verify};
use arm32_xlate::opt::{OptStats, optimize_built};

const CODE: u32 = 0x1000;
const DATA: u32 = 0x3000;
const SVC0: u32 = 0xEF00_0000;

fn built(words: &[u32]) -> BuiltBlock {
    let mut m = FlatMemory::new(CODE, 4 * words.len());
    m.put_words(CODE, words);
    build_block(&m, CODE, ItState::NONE, 256, &|_| false).unwrap()
}

/// The masks of every `SetNzcv` left in the block, in order.
fn flag_writes(b: &BuiltBlock) -> Vec<u8> {
    let mut out = Vec::new();
    for stmt in &b.block.body {
        let insts = match stmt {
            Stmt::Inst(i) => std::slice::from_ref(i),
            Stmt::Guarded { body, .. } => body.as_slice(),
        };
        for i in insts {
            if let Op::SetNzcv { mask, .. } = i.op {
                out.push(mask.0);
            }
        }
    }
    out
}

fn opt(words: &[u32]) -> (BuiltBlock, OptStats) {
    let mut b = built(words);
    let stats = optimize_built(&mut b);
    verify(&b.block).unwrap();
    (b, stats)
}

#[test]
fn an_overwritten_write_is_removed() {
    // adds r0, r1, r2; subs r3, r4, r5; svc #0
    let (b, stats) = opt(&[0xE091_0002, 0xE054_3005, SVC0]);
    assert_eq!(flag_writes(&b), [FlagMask::ALL.0]);
    assert_eq!(stats.flag_writes_removed, 1);
}

#[test]
fn a_partly_overwritten_write_is_narrowed() {
    // adds r0, r1, r2 (NZCV); movs r3, r4, lsl #1 (NZC); svc #0. The shifter takes the old C as its carry-in even
    // when the shift does not use it, so C stays live: the adds keeps C and V
    let (b, stats) = opt(&[0xE091_0002, 0xE1B0_3084, SVC0]);
    assert_eq!(flag_writes(&b), [0b0011, FlagMask::NZC.0]);
    assert_eq!(stats.flag_writes_narrowed, 1);
    // movs r3, r4 (LSL #0) keeps C (ARM Shift_C), so it writes only N and Z, and the adds keeps C and V
    let (b, _) = opt(&[0xE091_0002, 0xE1B0_3004, SVC0]);
    assert_eq!(flag_writes(&b), [0b0011, FlagMask::NZ.0]);
}

#[test]
fn reads_keep_writes() {
    // adds r0, r1, r2; addeq r3, r3, #1 (reads Z); subs r3, r4, r5
    let (b, _) = opt(&[0xE091_0002, 0x0283_3001, 0xE054_3005, SVC0]);
    assert_eq!(flag_writes(&b), [0b0100, FlagMask::ALL.0]);
    // adds r0, r1, r2; adc r3, r3, r3 (reads C); subs r3, r4, r5
    let (b, _) = opt(&[0xE091_0002, 0xE0A3_3003, 0xE054_3005, SVC0]);
    assert_eq!(flag_writes(&b), [0b0010, FlagMask::ALL.0]);
}

/// A guarded write may not run, so it kills nothing: the write before it stays whole.
#[test]
fn a_guarded_write_kills_nothing() {
    // adds r0, r1, r2; subsne r3, r4, r5 (reads Z, writes NZCV if it runs)
    let (b, _) = opt(&[0xE091_0002, 0x1054_3005, SVC0]);
    assert_eq!(flag_writes(&b), [FlagMask::ALL.0, FlagMask::ALL.0]);
}

#[test]
fn starts_follow_the_removed_statements() {
    let (b, _) = opt(&[0xE091_0002, 0xE054_3005, 0xE091_0002, 0xE054_3005, SVC0]);
    assert_eq!(b.starts.len(), b.insns.len());
    assert!(b.starts.windows(2).all(|w| w[0] <= w[1]));
    assert!(b.starts.iter().all(|&s| s <= b.block.body.len()));
}

fn xorshift(x: &mut u64) -> u32 {
    *x ^= *x << 13;
    *x ^= *x >> 7;
    *x ^= *x << 17;
    *x as u32
}

/// Random A32 and T32 blocks, mostly flag-setting, give the same exit, state and memory before and after the pass,
/// from random states. A fault is compared without NZCV: a write the pass removed is dead at the end of the block,
/// but would have been current where an earlier instruction faulted (the runtime re-runs a faulting block from its
/// start, arm32.md §4.9).
#[test]
fn optimized_blocks_run_the_same() {
    let a32 = [
        0xE091_0002u32, // adds r0, r1, r2
        0xE0B1_0002,    // adcs r0, r1, r2
        0xE054_3005,    // subs r3, r4, r5
        0xE1B0_3004,    // movs r3, r4
        0xE1B0_0251,    // asrs r0, r1, r2
        0xE150_0001,    // cmp r0, r1
        0xE110_0001,    // tst r0, r1
        0x0280_0001,    // addeq r0, r0, #1
        0xC0A3_3003,    // adcgt r3, r3, r3
        0x1054_3005,    // subsne r3, r4, r5
        0xE590_1000,    // ldr r1, [r0]
        0xE580_2004,    // str r2, [r0, #4]
        0xE10F_6000,    // mrs r6, apsr
        0xE6A7_0011,    // ssat r0, #8, r1
    ];
    let t32 = [
        0x1888u16, // adds r0, r1, r2
        0x4150,    // adcs r0, r2
        0x4288,    // cmp r0, r1
        0x0040,    // lsls r0, r0, #1
        0xBF08,    // it eq
        0x3001,    // addeq r0, #1
        0x6801,    // ldr r1, [r0]
        0x4208,    // tst r0, r1
    ];
    let mut x: u64 = 0x0DFE_5EED_0F1A_6501;
    let (mut total, mut faults) = (OptStats::default(), 0);
    for i in 0..4_000 {
        let thumb = i % 2 == 1;
        let mut m = FlatMemory::new(CODE, 0x4000);
        if thumb {
            let hws: Vec<u16> = (0..48)
                .map(|_| {
                    let w = xorshift(&mut x);
                    if w % 5 == 0 {
                        w as u16
                    } else {
                        t32[(w >> 8) as usize % t32.len()]
                    }
                })
                .collect();
            m.put_halfwords(CODE, &hws);
        } else {
            let words: Vec<u32> = (0..24)
                .map(|_| {
                    let w = xorshift(&mut x);
                    if w % 5 == 0 {
                        w
                    } else {
                        a32[(w >> 8) as usize % a32.len()]
                    }
                })
                .collect();
            m.put_words(CODE, &words);
        }
        let Ok(mut b) = build_block(&m, CODE | u32::from(thumb), ItState::NONE, 256, &|_| false)
        else {
            continue;
        };
        let original = b.block.clone();
        total.add(optimize_built(&mut b));
        verify(&b.block).unwrap_or_else(|e| panic!("block {i}: {e}\n{}", b.block));

        let mut s = GuestState::new();
        for reg in &mut s.r[..13] {
            *reg = DATA + 4 * (xorshift(&mut x) % 64);
        }
        s.r[15] = CODE;
        s.thumb = u8::from(thumb);
        s.nzcv = xorshift(&mut x) & 0xF000_0000;
        let (mut s1, mut m1) = (s.clone(), m.clone());
        let (mut s2, mut m2) = (s, m);
        let f1 = exec_block(&mut s1, &mut m1, &original);
        let f2 = exec_block(&mut s2, &mut m2, &b.block);
        assert_eq!(f2, f1, "block {i}\n{original}\n{}", b.block);
        if matches!(f1, Flow::Fault(_)) {
            faults += 1;
        }
        assert_eq!(s2, s1, "block {i}\n{original}\n{}", b.block);
        assert_eq!(m2.bytes, m1.bytes, "block {i}");
    }
    println!("{total:?}, {faults} faults");
    assert!(total.flag_writes_removed > 5_000, "{total:?}");
    assert!(total.flag_writes_narrowed > 500, "{total:?}");
    assert!(total.ops_removed > 5_000, "{total:?}");
}

/// Dead-flag elimination keeps flags live across a faulting load so resuming and stopping at Poll sees
/// identical NZCV.
#[test]
fn flags_survive_fault_then_poll() {
    use arm32_core::HaltReason;
    use arm32_core::interp::run;
    // adds r0, r1, r2; ldr r7, [r6]; subs r3, r4, r5; svc #0
    let words = [0xE091_0002u32, 0xE596_7000, 0xE054_3005, SVC0];
    let mut b = built(&words);
    let orig = b.block.clone();
    optimize_built(&mut b);

    let mut s = GuestState::new();
    s.r[4] = 2;
    s.r[5] = 1;
    s.r[6] = 0x1_0000; // unmapped for the initial run
    s.r[15] = CODE;
    let mut m1 = FlatMemory::new(CODE, 0x100);
    m1.put_words(CODE, &words);
    let mut m2 = m1.clone();
    let (mut s1, mut s2) = (s.clone(), s);
    let f1 = exec_block(&mut s1, &mut m1, &orig);
    let f2 = exec_block(&mut s2, &mut m2, &b.block);
    assert_eq!(f1, f2);
    assert!(matches!(f1, Flow::Fault(_)));
    assert_eq!(s1.nzcv, s2.nzcv, "NZCV must match at fault point");

    // Map the target page and resume both saved states at 0x1004 with budget 1 (Poll at 0x1008).
    let mut m = FlatMemory::new(CODE, 0x1_0000 - CODE as usize + 4);
    m.put_words(CODE, &words);
    let code = m.clone();
    s1.r[15] = CODE + 4;
    s2.r[15] = CODE + 4;
    assert_eq!(run(&mut s1, &mut m.clone(), &code, 1), HaltReason::Poll);
    assert_eq!(run(&mut s2, &mut m, &code, 1), HaltReason::Poll);
    assert_eq!(s1.nzcv, s2.nzcv, "NZCV must match at subsequent Poll");
}
