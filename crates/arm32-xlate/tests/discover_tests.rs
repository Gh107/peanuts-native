// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Discovery tests (arm32.md §4.8). The A32 words are hand-encoded from the ARM ARM encodings, with each branch's offset
// worked out in its comment; the random-code test checks the two invariants on any input: every direct successor of
// a block is an entry, and no block runs through another entry outside an IT block.

use arm32_core::ir::Terminator;
use arm32_core::lower::key;
use arm32_xlate::discover::{Diagnostic, DiscoverOptions, Image, Reason, Seed, discover};

const BASE: u32 = 0x1000;
const NOP: u32 = 0xE320_F000;
const SVC0: u32 = 0xEF00_0000;
const BX_LR: u32 = 0xE12F_FF1E;

fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn image(b: &[u8]) -> Image<'_> {
    Image {
        base: BASE,
        bytes: b,
        text: 0..b.len() as u32,
    }
}

fn entry(k: u32) -> Seed {
    Seed {
        key: k,
        reason: Reason::Entry,
    }
}

#[test]
fn traversal_follows_direct_flow() {
    let b = bytes(&[
        0xEB00_0004, // 0x00: bl 0x18 (offset 0x18 - 0x08 = 0x10, imm24 = 4)
        0xE350_0000, // 0x04: cmp r0, #0
        0x0A00_0000, // 0x08: beq 0x10 (offset 0x10 - 0x10 = 0)
        0xE3A0_1001, // 0x0C: mov r1, #1
        SVC0,        // 0x10: svc #0
        BX_LR,       // 0x14
        0xE3A0_0000, // 0x18: f: mov r0, #0
        BX_LR,       // 0x1C
    ]);
    let d = discover(&[image(&b)], &[entry(BASE)], &DiscoverOptions::default());
    let want = [
        (0x1000, Reason::Entry),
        (0x1004, Reason::Return),
        (0x100C, Reason::Fallthrough),
        (0x1010, Reason::Branch),
        (0x1014, Reason::Fallthrough),
        (0x1018, Reason::Call),
    ];
    assert_eq!(
        d.entries.iter().map(|(&k, &r)| (k, r)).collect::<Vec<_>>(),
        want
    );
    assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
    // mov r1, #1 stops before the entry at 0x1010
    let b0c = &d.build(&[image(&b)], 0x100C).unwrap();
    assert_eq!(
        (b0c.insns.len(), &b0c.block.term),
        (1, &Terminator::Jump(0x1010))
    );
}

/// A branch back into the middle of a block makes that block stop there: it is built again.
#[test]
fn later_entries_split_earlier_blocks() {
    let b = bytes(&[
        NOP,
        NOP,
        NOP,
        0xEAFF_FFFC, // 0x0C: b 0x04 (offset 0x04 - 0x14 = -0x10, imm24 = -4)
    ]);
    let d = discover(&[image(&b)], &[entry(BASE)], &DiscoverOptions::default());
    assert_eq!(
        d.entries.keys().copied().collect::<Vec<_>>(),
        [0x1000, 0x1004]
    );
    let blocks = d.build_all(&[image(&b)]);
    assert_eq!(blocks[&0x1000].insns.len(), 1);
    assert_eq!(blocks[&0x1000].block.term, Terminator::Jump(0x1004));
    assert_eq!(blocks[&0x1004].insns.len(), 3);
    assert_eq!(d.blocks[&0x1000].end, 0x1004);
}

fn literal_program() -> Vec<u8> {
    bytes(&[
        0xE59F_0008, // 0x00: ldr r0, [pc, #8] (0x00 + 8 + 8 = 0x10)
        0xE301_1021, // 0x04: movw r1, #0x1021
        0xE340_1000, // 0x08: movt r1, #0
        0xE12F_FF10, // 0x0C: bx r0
        0x0000_1018, // 0x10: .word 0x1018 (A32)
        NOP,         // 0x14
        SVC0,        // 0x18
        NOP,         // 0x1C
        0xBF00_DF01, // 0x20: T32 svc #1; nop
    ])
}

#[test]
fn literals_and_movw_movt_are_seeds() {
    let b = literal_program();
    let d = discover(&[image(&b)], &[entry(BASE)], &DiscoverOptions::default());
    assert_eq!(d.entries.get(&0x1018), Some(&Reason::Literal));
    assert_eq!(d.entries.get(&0x1021), Some(&Reason::MovwMovt));
    assert!(matches!(
        d.build(&[image(&b)], 0x1021).unwrap().block.term,
        Terminator::Halt { info: 1, .. }
    ));
}

/// `MOVW`/`MOVT` pairs survive block splits (`max_block_insns = 1`, mid-pair seed) and matching
/// predicates.
#[test]
fn movw_movt_survives_splits_and_matching_conds() {
    let b = literal_program();
    let d_split = discover(
        &[image(&b)],
        &[entry(BASE)],
        &DiscoverOptions { max_block_insns: 1 },
    );
    assert_eq!(d_split.entries.get(&0x1018), Some(&Reason::Literal));
    assert_eq!(d_split.entries.get(&0x1021), Some(&Reason::MovwMovt));

    let d_seed = discover(
        &[image(&b)],
        &[entry(BASE), entry(BASE + 8)],
        &DiscoverOptions::default(),
    );
    assert_eq!(d_seed.entries.get(&0x1021), Some(&Reason::MovwMovt));

    // movweq r1, #0x1021 (0x0301_1021); movteq r1, #0 (0x0340_1000); bx r0
    let cond_b = bytes(&[
        NOP,
        0x0301_1021,
        0x0340_1000,
        0xE12F_FF10,
        NOP,
        NOP,
        NOP,
        NOP,
        0xBF00_DF01,
    ]);
    let d_cond = discover(
        &[image(&cond_b)],
        &[entry(BASE)],
        &DiscoverOptions::default(),
    );
    assert_eq!(d_cond.entries.get(&0x1021), Some(&Reason::MovwMovt));
}

/// Truncated trailing A32 return addresses and truncated Thumb-32 instructions do not leave dangling
/// entries without blocks.
#[test]
fn truncated_entries_are_not_kept() {
    // 6-byte image: `bl self` at 0x1000, trailing 0x0000 halfword at 0x1004 (too short for A32)
    let b = [0xFE, 0xFF, 0xFF, 0xEB, 0x00, 0x00];
    let d = discover(&[image(&b)], &[entry(BASE)], &DiscoverOptions::default());
    assert!(
        !d.entries.contains_key(&0x1004),
        "dangling A32 return key: {:?}",
        d.entries
    );
    // Truncated 32-bit Thumb MOVW first halfword alone
    let t = [0x40, 0xF2];
    let dt = discover(
        &[image(&t)],
        &[entry(BASE | 1)],
        &DiscoverOptions::default(),
    );
    assert!(
        dt.entries.is_empty(),
        "dangling Thumb-32 key: {:?}",
        dt.entries
    );
}

#[test]
fn a_write_between_movw_and_movt_is_not_a_pair() {
    // movw r1, #0x1021; mov r1, #0; bx r0: no movt follows its movw
    let b = bytes(&[
        0xE301_1021,
        0xE3A0_1000,
        0xE340_1000,
        0xE12F_FF10,
        NOP,
        NOP,
        NOP,
        NOP,
        0xBF00_DF01,
    ]);
    let d = discover(&[image(&b)], &[entry(BASE)], &DiscoverOptions::default());
    assert!(!d.entries.contains_key(&0x1021));
}

#[test]
fn hle_keys_are_stubs() {
    let b = bytes(&[0xEB00_0000, SVC0, BX_LR]); // bl 0x08 (offset 0x08 - 0x08 = 0)
    let seeds = [
        entry(BASE),
        Seed {
            key: 0x1008,
            reason: Reason::Hle,
        },
    ];
    let d = discover(&[image(&b)], &seeds, &DiscoverOptions::default());
    assert_eq!(d.entries.get(&0x1008), Some(&Reason::Hle));
    assert!(!d.blocks.contains_key(&0x1008));
    assert!(
        d.blocks.contains_key(&0x1004),
        "the call's return address is still an entry"
    );
}

#[test]
fn targets_and_values_outside_text() {
    let b = bytes(&[0xEA00_0100, NOP]); // b 0x408: outside the 8-byte text
    let seeds = [
        entry(BASE),
        Seed {
            key: 0x5000,
            reason: Reason::Relocation,
        },
        Seed {
            key: 0x1002,
            reason: Reason::Symbol,
        }, // A32 but not 4-aligned
    ];
    let d = discover(&[image(&b)], &seeds, &DiscoverOptions::default());
    assert_eq!(
        d.diagnostics,
        [Diagnostic::BadTarget {
            from: 0x1000,
            target: 0x1408
        }]
    );
    assert_eq!(d.ignored_values, 2);
}

#[test]
fn fallbacks_are_listed() {
    let b = bytes(&[NOP, 0xF3B0_0302, SVC0]); // aese.8 q0, q1 (crypto, not lowered)
    let d = discover(&[image(&b)], &[entry(BASE)], &DiscoverOptions::default());
    assert_eq!(d.fallbacks(), [(0x1004, 3)]);
}

fn random_code(seed: u64, words: usize) -> Vec<u8> {
    let mut x = seed;
    let common = [
        NOP,
        0xE091_0002, // adds r0, r1, r2
        0x1A00_0003, // bne +0x14
        0xEB00_0006, // bl +0x20
        0xEAFF_FFF8, // b -0x18
        BX_LR,
        0xE59F_0004, // ldr r0, [pc, #4]
        SVC0,
    ];
    (0..words)
        .flat_map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let w = x as u32;
            let w = if w % 4 == 0 {
                w
            } else {
                common[(w >> 8) as usize % common.len()]
            };
            w.to_le_bytes()
        })
        .collect()
}

/// On any code: every direct successor inside the text is an entry, every entry but HLE has a block, and no block
/// runs through another entry outside an IT block. Both instruction sets, several block limits, and the same result
/// whatever the seed order.
#[test]
fn invariants_on_random_code() {
    let mut checked = 0;
    for i in 0..200u64 {
        let b = random_code(0x5DEE_CE66_D000 + i, 512);
        let img = image(&b);
        let seeds: Vec<Seed> = (0..8)
            .map(|k| Seed {
                key: (BASE + 64 * k * (1 + i as u32 % 3)) | (k & 1),
                reason: Reason::Symbol,
            })
            .collect();
        let opts = DiscoverOptions {
            max_block_insns: [256, 7, 1][i as usize % 3],
        };
        let d = discover(std::slice::from_ref(&img), &seeds, &opts);
        for (&k, r) in &d.entries {
            assert!(
                *r == Reason::Hle || d.blocks.contains_key(&k),
                "entry {k:#x} ({r:?}) has no block"
            );
        }
        checked += d.blocks.len();
        for (&k, built) in &d.build_all(std::slice::from_ref(&img)) {
            let mut found = Vec::new();
            direct(&built.block.term, &mut found);
            for t in found {
                let inside =
                    (t & !1).wrapping_sub(BASE) < b.len() as u32 && (t & 1 == 1 || t & 3 == 0);
                assert!(
                    !inside || d.entries.contains_key(&t),
                    "block {k:#x}: successor {t:#x} is not an entry"
                );
            }
            for (j, insn) in built.insns.iter().enumerate().skip(1) {
                let ik = key(insn.addr, insn.state);
                let in_it = built.block.entry_it.0 != 0 || insn_in_it(built, j);
                assert!(
                    in_it || !d.entries.contains_key(&ik),
                    "block {k:#x} runs through entry {ik:#x}"
                );
            }
        }
        // the seed order does not change the blocks
        let mut rev = seeds.clone();
        rev.reverse();
        let d2 = discover(std::slice::from_ref(&img), &rev, &opts);
        assert_eq!(d.blocks, d2.blocks);
    }
    println!("checked {checked} blocks");
    assert!(checked > 5_000, "only {checked} blocks");
}

/// Whether instruction `j` of a block sits inside an IT block, by replaying ITSTATE through the block.
fn insn_in_it(built: &arm32_core::block::BuiltBlock, j: usize) -> bool {
    let mut it = built.block.entry_it;
    for insn in &built.insns[..j] {
        it = arm32_core::decode::next_it_state(insn, it);
    }
    it.in_it()
}

fn direct(t: &Terminator, out: &mut Vec<u32>) {
    match t {
        Terminator::Jump(k) => out.push(*k),
        Terminator::CondJump {
            taken, fallthrough, ..
        }
        | Terminator::TestJump {
            taken, fallthrough, ..
        } => out.extend([*taken, *fallthrough]),
        Terminator::Call { target, ret } => out.extend([*target, *ret]),
        Terminator::CallIndirect { ret, .. } => out.push(*ret),
        Terminator::If {
            then, otherwise, ..
        } => {
            direct(then, out);
            direct(otherwise, out);
        }
        _ => {}
    }
}

/// A `MOVW`/`MOVT` pair is a seed whenever both predicates can pass (arm32.md §4.8). A
/// conditional write between them leaves the `MOVW` value on the path where it is skipped; inverse predicates rule
/// the pair out only while no flag write comes between. Words from clang; the target 0x1021 is the Thumb
/// `svc #1` at 0x1020.
#[test]
fn movw_movt_pairs_with_mixed_predicates() {
    const MOVWEQ: u32 = 0x0301_1021; // movweq r1, #0x1021
    const MOVW: u32 = 0xE301_1021; // movw r1, #0x1021
    const MOVT: u32 = 0xE340_1000; // movt r1, #0
    const MOVTNE: u32 = 0x1340_1000; // movtne r1, #0
    const MOVNE: u32 = 0x13A0_1000; // movne r1, #0
    const CMP: u32 = 0xE350_0000; // cmp r0, #0
    const BX_R0: u32 = 0xE12F_FF10; // bx r0
    let seeded = |code: [u32; 4]| {
        let mut w = code.to_vec();
        w.extend([NOP, NOP, NOP, NOP, 0xBF00_DF01]);
        let b = bytes(&w);
        let d = discover(&[image(&b)], &[entry(BASE)], &DiscoverOptions::default());
        d.entries.get(&0x1021) == Some(&Reason::MovwMovt)
    };
    assert!(
        seeded([NOP, MOVWEQ, MOVT, BX_R0]),
        "conditional MOVW, unconditional MOVT"
    );
    assert!(
        seeded([MOVW, MOVNE, MOVT, BX_R0]),
        "a skipped conditional write"
    );
    assert!(
        !seeded([NOP, MOVWEQ, MOVTNE, BX_R0]),
        "inverse predicates, no flag write"
    );
    assert!(
        seeded([MOVWEQ, CMP, MOVTNE, BX_R0]),
        "inverse predicates across a flag write"
    );
}

/// A branch back to the last instruction of a full block splits it: the block that covers the new entry is found
/// from its start, as far back as `max_block_insns` instructions of the widest kind (four bytes, in both sets).
#[test]
fn a_late_entry_splits_a_full_block() {
    // A32: 255 NOPs, then b 0x3F8 (offset 0x3F8 - 0x404 = -0xC, imm24 = -3)
    let mut ws = vec![NOP; 255];
    ws.push(0xEAFF_FFFD);
    let a32 = bytes(&ws);
    // T32: 255 mov.w r0, #1, then b 0x3F8 (offset 0x3F8 - 0x400 = -8, imm11 = -4)
    let mut hs = Vec::new();
    for _ in 0..255 {
        hs.extend_from_slice(&[0xF04Fu16, 0x0001]);
    }
    hs.push(0xE7FC);
    let t32: Vec<u8> = hs.iter().flat_map(|h| h.to_le_bytes()).collect();
    for (code, thumb) in [(a32, 0), (t32, 1)] {
        let d = discover(
            &[image(&code)],
            &[entry(BASE | thumb)],
            &DiscoverOptions::default(),
        );
        let last = (BASE + 254 * 4) | thumb;
        assert_eq!(
            d.entries.keys().copied().collect::<Vec<_>>(),
            [BASE | thumb, last]
        );
        assert_eq!(d.blocks[&(BASE | thumb)].end, BASE + 254 * 4);
        let first = d.build(&[image(&code)], BASE | thumb).unwrap();
        assert_eq!(
            (first.insns.len(), first.block.term),
            (254, Terminator::Jump(last))
        );
        assert_eq!(d.build(&[image(&code)], last).unwrap().insns.len(), 2);
    }
}

/// A T32 key in the middle of a 32-bit instruction does not split the block that runs through it; the two blocks
/// overlap from the next instruction on, and each is built again the same way.
#[test]
fn overlapping_blocks_share_instructions() {
    // 0x00: mov.w r0, #1 (its second halfword 0x0001 reads as movs r1, r0 from 0x02); 0x04: movs r2, r2; 0x06: bx lr
    let hs: [u16; 4] = [0xF04F, 0x0001, 0x0012, 0x4770];
    let code: Vec<u8> = hs.iter().flat_map(|h| h.to_le_bytes()).collect();
    let modules = [image(&code)];
    let d = discover(
        &modules,
        &[entry(BASE | 1), entry((BASE + 2) | 1)],
        &DiscoverOptions::default(),
    );
    assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
    let blocks = d.build_all(&modules);
    let addrs = |k: u32| blocks[&k].insns.iter().map(|i| i.addr).collect::<Vec<_>>();
    assert_eq!(addrs(BASE | 1), [BASE, BASE + 4, BASE + 6]);
    assert_eq!(addrs((BASE + 2) | 1), [BASE + 2, BASE + 4, BASE + 6]);
    assert_eq!(
        (d.blocks[&(BASE | 1)].end, d.blocks[&((BASE + 2) | 1)].end),
        (BASE + 8, BASE + 8)
    );
}

/// The table entries discovery found, by key.
fn table_entries(d: &arm32_xlate::discover::Discovery) -> Vec<u32> {
    d.entries
        .iter()
        .filter(|&(_, &r)| r == Reason::Table)
        .map(|(&k, _)| k)
        .collect()
}

/// The NDK clang A32 form: `add r2, pc, #4`, `ldr r0, [r2, r0, lsl #2]`, `add pc, r2, r0`, a table of offsets from
/// itself. Its size comes from the `cmp`/`bhi` that ends the block before, or without them from the stop rules.
#[test]
fn a32_offset_tables_are_followed() {
    let program = |cmp: u32, bhi: u32| {
        bytes(&[
            cmp,         // 0x00: cmp r0, #n
            bhi,         // 0x04: bhi 0x30
            0xE28F_2004, // 0x08: add r2, pc, #4 (r2 = 0x14)
            0xE792_0100, // 0x0C: ldr r0, [r2, r0, lsl #2]
            0xE082_F000, // 0x10: add pc, r2, r0
            0x0C,        // 0x14: .word 0x20 - 0x14
            0x10,        // 0x18
            0x14,        // 0x1C
            BX_LR,       // 0x20: case 0
            BX_LR,       // 0x24: case 1
            BX_LR,       // 0x28: case 2
            NOP,         // 0x2C
            BX_LR,       // 0x30: default
        ])
    };
    for (cmp, bhi, want) in [
        (0xE350_0002, 0x8A00_0009, &[0x1020, 0x1024, 0x1028][..]),
        // a smaller bound than the table: only the cases below it
        (0xE350_0001, 0x8A00_0009, &[0x1020, 0x1024][..]),
        // no bound: up to the first case
        (NOP, NOP, &[0x1020, 0x1024, 0x1028][..]),
        // a cmp of another register is no bound
        (0xE351_0001, 0x8A00_0009, &[0x1020, 0x1024, 0x1028][..]),
    ] {
        let b = program(cmp, bhi);
        let d = discover(&[image(&b)], &[entry(BASE)], &DiscoverOptions::default());
        assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
        assert_eq!(table_entries(&d), want, "cmp {cmp:#x}");
    }
}

/// T32 `TBB` and `TBH` with the table after the instruction; the `cmp`/`bhi` before them gives the size.
#[test]
fn t32_table_branches_are_followed() {
    let hw = |hs: &[u16]| hs.iter().flat_map(|h| h.to_le_bytes()).collect::<Vec<u8>>();
    // 0x00: cmp r0, #2; 0x02: bhi 0x12; 0x04: tbb [pc, r0]; 0x08: .byte 2, 3, 4, 0; cases at 0x0C, 0x0E, 0x10
    let tbb = [
        0x2802, 0xD806, 0xE8DF, 0xF000, 0x0302, 0x0004, 0x4770, 0x4770, 0x4770, 0x4770,
    ];
    // 0x04: tbh [pc, r0, lsl #1]; 0x08: .hword 3, 4, 5; cases at 0x0E, 0x10, 0x12; default at 0x14
    let tbh = [
        0x2802, 0xD807, 0xE8DF, 0xF010, 0x0003, 0x0004, 0x0005, 0x4770, 0x4770, 0x4770, 0x4770,
    ];
    for (code, want) in [
        (&tbb[..], [0x100D, 0x100F, 0x1011]),
        (&tbh[..], [0x100F, 0x1011, 0x1013]),
    ] {
        for bounded in [true, false] {
            let mut code = code.to_vec();
            if !bounded {
                code[0] = 0xBF00;
                code[1] = 0xBF00;
            }
            let b = hw(&code);
            let d = discover(
                &[image(&b)],
                &[entry(BASE | 1)],
                &DiscoverOptions::default(),
            );
            assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
            assert_eq!(table_entries(&d), want, "{code:04x?}");
        }
    }
}

/// A32 `addls pc, pc, r0, lsl #2` with a row of branches: a `cmp` of the index in the same block gives the number of
/// slots; without one, the row ends at the first slot that is not a `B` into `.text`.
#[test]
fn a32_rows_of_branches_are_followed() {
    let program = |cmp: u32| {
        bytes(&[
            cmp,         // 0x00: cmp rN, #2
            0x908F_F100, // 0x04: addls pc, pc, r0, lsl #2
            0xEA00_0005, // 0x08: b 0x24
            0xEA00_0001, // 0x0C: b 0x18 (slot 0)
            0xEA00_0001, // 0x10: b 0x1C (slot 1)
            NOP,         // 0x14: slot 2
            BX_LR,       // 0x18
            BX_LR,       // 0x1C
            BX_LR,       // 0x20
            BX_LR,       // 0x24
        ])
    };
    for (cmp, want) in [
        (0xE350_0002, &[0x100C, 0x1010, 0x1014][..]),
        (0xE351_0002, &[0x100C, 0x1010][..]),
    ] {
        let b = program(cmp);
        let d = discover(&[image(&b)], &[entry(BASE)], &DiscoverOptions::default());
        assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
        assert_eq!(table_entries(&d), want, "cmp {cmp:#x}");
        assert_eq!(d.entries.get(&0x1018), Some(&Reason::Branch));
    }
}

/// A key the runtime recorded is a value seed: an entry when it is code, counted and dropped otherwise.
#[test]
fn missed_keys_are_seeds() {
    let b = bytes(&[NOP, BX_LR, NOP, BX_LR]);
    let seeds = [
        Seed {
            key: BASE + 8,
            reason: Reason::Missed,
        },
        Seed {
            key: 0x9000,
            reason: Reason::Missed,
        },
    ];
    let d = discover(&[image(&b)], &seeds, &DiscoverOptions::default());
    assert_eq!(d.entries.get(&(BASE + 8)), Some(&Reason::Missed));
    assert_eq!((d.entries.len(), d.ignored_values), (1, 1));
    assert!(d.diagnostics.is_empty());
}
