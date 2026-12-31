// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Lowering tests. Every word of the decoder's vector files, and a sweep of pseudo-random A32 and T32 words, must lower
// to a block that `ir::verify` accepts. Then the shapes arm32.md §4 fixes: flag masks, guards, PC reads and writes,
// block ends and halts. What the lowered ops compute is checked against the interpreter in `interp_tests.rs`.

use arm32_core::decode::t32::is_32bit;
use arm32_core::decode::{MemSize, Op as DecodeOp};
use arm32_core::ir::{Block, Builder, FlagMask, JumpKind, Op, Stmt, Terminator};
use arm32_core::lower::{Step, fallback, key, lower_insn};
use arm32_core::{Cond, DecodedInsn, ExecState, HaltReason, ItState, Reg, decode_a32, decode_t32};

const INT_VECTORS: &str = include_str!("int_vectors.txt");
const NEON_VECTORS: &str = include_str!("neon_vectors.txt");

/// Lowers one instruction into a block of its own, ended by a jump to the next instruction if it does not end it.
fn lower(insn: &DecodedInsn, it: ItState) -> Block {
    let mut b = Builder::new(key(insn.addr, insn.state), it);
    let term = match lower_insn(&mut b, insn, it) {
        Step::End(t) => t,
        Step::Next => Terminator::Jump(key(insn.next_addr(), insn.state)),
    };
    b.finish(term)
        .unwrap_or_else(|e| panic!("{:#010x} {:?}: {e}", insn.raw, insn.op))
}

fn a32(word: u32) -> Block {
    lower(&decode_a32(word, 0x1000), ItState::NONE)
}

fn t32(hw0: u16, hw1: u16, addr: u32, it: ItState) -> Block {
    lower(&decode_t32(hw0, hw1, addr, it), it)
}

/// Every op of a block, guarded or not.
fn ops(block: &Block) -> Vec<Op> {
    let mut v = Vec::new();
    for s in &block.body {
        match s {
            Stmt::Inst(i) => v.push(i.op),
            Stmt::Guarded { body, .. } => v.extend(body.iter().map(|i| i.op)),
        }
    }
    v
}

fn masks(block: &Block) -> Vec<FlagMask> {
    ops(block)
        .into_iter()
        .filter_map(|op| match op {
            Op::SetNzcv { mask, .. } => Some(mask),
            _ => None,
        })
        .collect()
}

fn writes(block: &Block) -> Vec<Reg> {
    ops(block)
        .into_iter()
        .filter_map(|op| match op {
            Op::SetReg(r, _) => Some(r),
            _ => None,
        })
        .collect()
}

#[test]
fn vector_words_lower_and_verify() {
    let mut n = 0;
    for line in INT_VECTORS.lines().filter(|l| !l.starts_with('#')) {
        let words: Vec<&str> = line.split('|').next().unwrap().split_whitespace().collect();
        let hex = |s: &str| u32::from_str_radix(s, 16).unwrap();
        match words[0] {
            "a32" => drop(a32(hex(words[1]))),
            _ => {
                let hw1 = words.get(2).map_or(0, |w| hex(w) as u16);
                drop(t32(hex(words[1]) as u16, hw1, 0x2000, ItState::NONE));
            }
        }
        n += 1;
    }
    for line in NEON_VECTORS.lines().filter(|l| !l.starts_with('#')) {
        let word = line.split_whitespace().next().unwrap();
        drop(a32(u32::from_str_radix(word, 16).unwrap()));
        n += 1;
    }
    assert_eq!(n, 245 + 226);
}

/// A deterministic sweep: whatever a word decodes to, lowering gives a verified block.
#[test]
fn random_words_lower_and_verify() {
    let mut x: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x as u32
    };
    // first slot of a 4-slot EQ block, a middle slot, the last slot
    let its = [ItState::NONE, ItState(0x01), ItState(0x04), ItState(0x08)];
    for i in 0..200_000u32 {
        let w = next();
        drop(a32(w));
        let (hw0, hw1) = (w as u16, (w >> 16) as u16);
        let it = its[(i % 4) as usize];
        let addr = 0x4000 + 2 * (i % 7);
        drop(t32(hw0, hw1, addr, it));
        if !is_32bit(hw0) {
            drop(t32(hw1, 0, addr, it));
        }
    }
}

#[test]
fn arithmetic_flags_set_all_four() {
    let b = a32(0xE091_0002); // adds r0, r1, r2
    assert!(matches!(
        ops(&b)[..],
        [_, _, Op::ConstBit(false), Op::AddWithCarry(..), _, _]
    ));
    assert_eq!(masks(&b), [FlagMask::ALL]);
    assert_eq!(writes(&b), [Reg::from_bits(0)]);
    let cmp = a32(0xE150_0001); // cmp r0, r1
    assert_eq!(masks(&cmp), [FlagMask::ALL]);
    assert!(writes(&cmp).is_empty());
    assert!(
        ops(&cmp).iter().any(|op| matches!(op, Op::Unary(..))),
        "SUB is x + NOT y + 1"
    );
}

/// Logical `S` forms set C from the shifter, or keep it when the shifter keeps it; V never changes (arm32.md §4.4).
#[test]
fn logical_flags_keep_v() {
    assert_eq!(masks(&a32(0xE1B0_0081)), [FlagMask::NZC]); // movs r0, r1, lsl #1
    assert_eq!(masks(&a32(0xE3B0_0001)), [FlagMask::NZ]); // movs r0, #1: no rotation, C unchanged
    assert_eq!(masks(&a32(0xE3B0_02FF)), [FlagMask::NZC]); // movs r0, #0xF000000F: C = bit 31
    assert_eq!(masks(&a32(0xE1B0_0001)), [FlagMask::NZ]); // movs r0, r1
    assert_eq!(masks(&a32(0xE011_0392)), [FlagMask::NZ]); // muls r1, r2, r3
    assert!(masks(&a32(0xE001_0392)).is_empty()); // mul
}

#[test]
fn conditional_work_is_guarded() {
    let b = a32(0x0280_0001); // addeq r0, r0, #1
    assert!(matches!(
        &b.body[..],
        [Stmt::Guarded { cond: Cond::Eq, .. }]
    ));
    assert_eq!(b.term, Terminator::Jump(0x1004));
}

#[test]
fn branches_end_blocks() {
    let bne = a32(0x1A00_0000);
    assert_eq!(
        bne.term,
        Terminator::CondJump {
            cond: Cond::Ne,
            taken: 0x1008,
            fallthrough: 0x1004
        }
    );
    let blne = a32(0x1B00_0000);
    assert!(matches!(
        &blne.body[..],
        [Stmt::Guarded { cond: Cond::Ne, .. }]
    ));
    assert_eq!(writes(&blne), [Reg::LR]);
    let Terminator::If {
        cond: Cond::Ne,
        then,
        otherwise,
    } = &blne.term
    else {
        panic!("{:?}", blne.term)
    };
    assert_eq!(
        **then,
        Terminator::Call {
            target: 0x1008,
            ret: 0x1004
        }
    );
    assert_eq!(**otherwise, Terminator::Jump(0x1004));
    // blx #imm from A32 lands in T32
    let blx = a32(0xFA00_0000);
    assert_eq!(
        blx.term,
        Terminator::Call {
            target: 0x1009,
            ret: 0x1004
        }
    );
}

#[test]
fn returns_are_marked() {
    let bx = a32(0xE12F_FF1E); // bx lr
    assert!(matches!(
        bx.term,
        Terminator::IndirectJump {
            kind: JumpKind::Return,
            ..
        }
    ));
    let pop = a32(0xE8BD_8010); // pop {r4, pc}
    assert_eq!(writes(&pop), [Reg::from_bits(4), Reg::SP]);
    let loads = ops(&pop)
        .iter()
        .filter(|op| matches!(op, Op::Load { .. }))
        .count();
    assert_eq!(loads, 2);
    assert!(matches!(
        pop.term,
        Terminator::IndirectJump {
            kind: JumpKind::Return,
            ..
        }
    ));
    let ldr = a32(0xE49D_F004); // ldr pc, [sp], #4
    assert_eq!(writes(&ldr), [Reg::SP]);
    assert!(matches!(
        ldr.term,
        Terminator::IndirectJump {
            kind: JumpKind::Return,
            ..
        }
    ));
    let other = a32(0xE12F_FF10); // bx r0
    assert!(matches!(
        other.term,
        Terminator::IndirectJump {
            kind: JumpKind::Other,
            ..
        }
    ));
}

/// `ldrne pc, [r0]`: the load is guarded, and the `If` uses its value.
#[test]
fn conditional_pc_load() {
    let b = a32(0x1590_F000);
    assert!(matches!(
        &b.body[..],
        [Stmt::Guarded { cond: Cond::Ne, .. }]
    ));
    assert!(matches!(b.term, Terminator::If { cond: Cond::Ne, .. }));
}

#[test]
fn pc_reads_are_constants() {
    let ldr = a32(0xE59F_0008); // ldr r0, [pc, #8] at 0x1000
    assert!(ops(&ldr).contains(&Op::Const32(0x1010)));
    assert!(
        !ops(&ldr)
            .iter()
            .any(|op| matches!(op, Op::GetReg(r) if r.is_pc()))
    );
    let str_pc = a32(0xE58D_F000); // str pc, [sp]
    assert!(ops(&str_pc).contains(&Op::Const32(0x1008)));
    // T32 adr r0, #4 at 0x2002: Align(0x2006, 4) + 4
    let adr = t32(0xA001, 0, 0x2002, ItState::NONE);
    assert!(ops(&adr).contains(&Op::Const32(0x2008)));
    // T32 add r0, pc (register form) reads 0x2006 unaligned
    let add = t32(0x4478, 0, 0x2002, ItState::NONE);
    assert!(ops(&add).contains(&Op::Const32(0x2006)));
}

#[test]
fn t32_alu_pc_writes_stay_in_t32() {
    let b = t32(0x4687, 0, 0x2000, ItState::NONE); // mov pc, r0
    assert!(ops(&b).contains(&Op::Const32(1)));
    assert!(matches!(b.term, Terminator::IndirectJump { .. }));
    let a = a32(0xE1A0_F000); // mov pc, r0: interworking in A32
    assert!(!ops(&a).contains(&Op::Const32(1)));
}

#[test]
fn cbz_tests_a_value() {
    let b = t32(0xB100, 0, 0x2000, ItState::NONE); // cbz r0, 0x2004
    assert!(matches!(
        b.term,
        Terminator::TestJump {
            taken: 0x2005,
            fallthrough: 0x2003,
            ..
        }
    ));
    let cbnz = t32(0xB900, 0, 0x2000, ItState::NONE);
    assert!(matches!(
        cbnz.term,
        Terminator::TestJump {
            taken: 0x2003,
            fallthrough: 0x2005,
            ..
        }
    ));
}

#[test]
fn halts() {
    assert_eq!(
        a32(0xEF00_0027).term,
        Terminator::Halt {
            reason: HaltReason::Svc,
            info: 0x27,
            resume: 0x1004,
            resume_it: ItState::NONE
        }
    );
    let udf = a32(0xE7F0_00F0);
    assert!(udf.body.is_empty());
    assert!(matches!(
        udf.term,
        Terminator::Halt {
            reason: HaltReason::Undefined,
            info: 0xE7F0_00F0,
            resume: 0x1000,
            ..
        }
    ));
    let bkpt = a32(0xE120_0070);
    assert!(matches!(
        bkpt.term,
        Terminator::Halt {
            reason: HaltReason::Breakpoint,
            resume: 0x1000,
            ..
        }
    ));
    // a conditional Op::Unknown falls back only when its condition holds (arm32.md §4.8), and otherwise goes on to the
    // next instruction (CO-05). No word decodes as Op::Unknown any more, so the test puts it in place of the op of
    // ldc2 p15, c5, [r0] (eq) in the last IT slot (llvm-objdump --triple=thumbv7a).
    let it = ItState(0x08);
    let mut insn = decode_t32(0xFD90, 0x5F00, 0x2000, it);
    assert_eq!((insn.op, insn.cond), (DecodeOp::Undefined, Cond::Eq));
    insn.op = DecodeOp::Unknown;
    let unk = lower(&insn, it);
    let Terminator::If {
        cond: Cond::Eq,
        then,
        otherwise,
    } = &unk.term
    else {
        panic!("{:?}", unk.term)
    };
    assert_eq!(**otherwise, Terminator::Jump(0x2005));
    assert!(matches!(
        **then,
        Terminator::Halt {
            reason: HaltReason::Fallback,
            info: fallback::NO_LOWERING,
            ..
        }
    ));
}

/// Inside an IT block: an SVC in a middle slot resumes with ITSTATE advanced, and the else arm stays in the block.
#[test]
fn it_block_halts() {
    let it = ItState(0x04); // EQ, two slots left
    let b = t32(0xDF01, 0, 0x2000, it); // svceq #1
    let Terminator::If {
        then, otherwise, ..
    } = &b.term
    else {
        panic!("{:?}", b.term)
    };
    assert_eq!(
        **then,
        Terminator::Halt {
            reason: HaltReason::Svc,
            info: 1,
            resume: 0x2003,
            resume_it: it.advance()
        }
    );
    assert!(matches!(
        **otherwise,
        Terminator::Halt {
            reason: HaltReason::Poll,
            resume: 0x2003,
            ..
        }
    ));
    // bx lr in a middle slot is UNPREDICTABLE
    let bx = t32(0x4770, 0, 0x2000, it);
    assert!(matches!(
        bx.term,
        Terminator::Halt {
            reason: HaltReason::Undefined,
            ..
        }
    ));
    // in the last slot it is a conditional return
    let last = t32(0x4770, 0, 0x2000, ItState(0x08));
    assert!(matches!(last.term, Terminator::If { cond: Cond::Eq, .. }));
}

#[test]
fn cp15_and_counter() {
    assert!(ops(&a32(0xEE1D_0F70)).contains(&Op::GetTpidr { ro: true })); // mrc p15, 0, r0, c13, c0, 3
    assert!(ops(&a32(0xEE1D_0F50)).contains(&Op::GetTpidr { ro: false }));
    assert!(matches!(
        ops(&a32(0xEE0D_0F50))[..],
        [_, Op::SetTpidrurw(_)]
    )); // mcr ... c13, c0, 2
    assert!(matches!(
        a32(0xEE0D_0F70).term,
        Terminator::Halt {
            reason: HaltReason::Undefined,
            ..
        }
    )); // mcr to TPIDRURO
    assert!(ops(&a32(0xEE1E_0F10)).contains(&Op::Const32(19_200_000))); // mrc p15, 0, r0, c14, c0, 0
    let cnt = a32(0xEC51_0F1E); // mrrc p15, 1, r0, r1, c14
    assert!(ops(&cnt).contains(&Op::ReadCounter { virt: true }));
    assert_eq!(writes(&cnt), [Reg::from_bits(0), Reg::from_bits(1)]);
}

#[test]
fn cp15_barriers_lower_to_barriers() {
    use arm32_core::decode::Barrier::{Dmb, Dsb, Isb};
    let sy = |kind| Op::Barrier { kind, option: 0xF };
    for (word, hw, kind) in [
        (0xEE07_0F9A, [0xEE07, 0x0F9A], Dsb), // mcr p15, 0, r0, c7, c10, 4
        (0xEE07_0FBA, [0xEE07, 0x0FBA], Dmb), // mcr p15, 0, r0, c7, c10, 5
        (0xEE07_0F95, [0xEE07, 0x0F95], Isb), // mcr p15, 0, r0, c7, c5, 4
    ] {
        assert_eq!(ops(&a32(word)), [sy(kind)], "{word:#x}");
        assert_eq!(
            ops(&t32(hw[0], hw[1], 0, ItState::NONE)),
            [sy(kind)],
            "{word:#x}"
        );
        assert_eq!(
            a32(word).term,
            Terminator::Jump(key(0x1004, ExecState::A32)),
            "{word:#x}"
        );
    }
    assert_eq!(ops(&a32(0xEE07_3FBA)), [sy(Dmb)]); // mcr p15, 0, r3, c7, c10, 5: Rt is not read
    // edited rows, each from the DMB word: the MRC form and c7, c5, 5 halt with UNDEFINED
    for word in [0xEE17_0FBA, 0xEE07_0FB5] {
        assert!(
            matches!(
                a32(word).term,
                Terminator::Halt {
                    reason: HaltReason::Undefined,
                    ..
                }
            ),
            "{word:#x}"
        );
    }
}

#[test]
fn ldrd_is_one_access() {
    let b = a32(0xE1C2_00D0); // ldrd r0, r1, [r2]
    let o = ops(&b);
    assert_eq!(
        o.iter()
            .filter(|op| matches!(op, Op::LoadPair64(_)))
            .count(),
        1
    );
    assert!(!o.iter().any(|op| matches!(
        op,
        Op::Load {
            size: MemSize::B32,
            ..
        }
    )));
    assert_eq!(writes(&b), [Reg::from_bits(0), Reg::from_bits(1)]);
}

#[test]
fn halted_instructions_leave_no_ops() {
    // smlabbne pc, ...: UNPREDICTABLE at the write, after its operands were read
    let insn = DecodedInsn {
        addr: 0x1000,
        raw: 0,
        width: 4,
        state: ExecState::A32,
        cond: Cond::Ne,
        op: arm32_core::Op::MulHalf {
            rd: Reg::PC,
            rn: Reg::from_bits(1),
            rm: Reg::from_bits(2),
            ra: Some(Reg::from_bits(3)),
            n_top: false,
            m_top: false,
        },
    };
    let b = lower(&insn, ItState::NONE);
    assert!(b.body.is_empty());
    assert_eq!(b.values, 0);
}

// ---- block building (arm32.md §4.8) ----

use arm32_core::block::{BlockError, build_block};
use arm32_core::interp::FlatMemory;

const NOP: u32 = 0xE320_F000;

fn a32_code(words: &[u32]) -> FlatMemory {
    let mut m = FlatMemory::new(0x1000, 4 * words.len());
    m.put_words(0x1000, words);
    m
}

#[test]
fn block_ends_at_a_branch() {
    // mov r0, #0; add r0, r0, #1; b .
    let m = a32_code(&[0xE3A0_0000, 0xE280_0001, 0xEAFF_FFFE, NOP]);
    let b = build_block(&m, 0x1000, ItState::NONE, 256, &|_| false).unwrap();
    assert_eq!(b.insns.len(), 3);
    assert_eq!(b.starts.len(), 3);
    assert_eq!(b.block.term, Terminator::Jump(0x1008));
}

#[test]
fn block_ends_at_the_limit_and_at_entries() {
    let m = a32_code(&[NOP; 10]);
    let b = build_block(&m, 0x1000, ItState::NONE, 4, &|_| false).unwrap();
    assert_eq!(
        (b.insns.len(), &b.block.term),
        (4, &Terminator::Jump(0x1010))
    );
    let b = build_block(&m, 0x1000, ItState::NONE, 256, &|k| k == 0x1008).unwrap();
    assert_eq!(
        (b.insns.len(), &b.block.term),
        (2, &Terminator::Jump(0x1008))
    );
    // the entry itself is never a reason to stop
    let b = build_block(&m, 0x1000, ItState::NONE, 256, &|k| k == 0x1000).unwrap();
    assert_eq!(b.insns.len(), 10);
    // running off the end of the code ends the block there
    assert_eq!(b.block.term, Terminator::Jump(0x1028));
}

#[test]
fn block_entry_must_be_fetchable() {
    let m = a32_code(&[NOP]);
    assert_eq!(
        build_block(&m, 0x9000, ItState::NONE, 256, &|_| false),
        Err(BlockError::Fetch { addr: 0x9000 })
    );
}

/// itt ne; addne r1, #1; addne r1, #1; svc #0. A limit inside the IT block ends it with `Halt Poll`, and a known
/// entry inside it does not split it (arm32.md §4.3).
#[test]
fn block_inside_an_it_block() {
    let mut m = FlatMemory::new(0x1000, 0x100);
    m.put_halfwords(0x1000, &[0xBF1C, 0x3101, 0x3101, 0xDF00]);
    let b = build_block(&m, 0x1001, ItState::NONE, 2, &|_| false).unwrap();
    assert_eq!(b.insns.len(), 2);
    let Terminator::Halt {
        reason: HaltReason::Poll,
        resume: 0x1005,
        resume_it,
        ..
    } = b.block.term
    else {
        panic!("{:?}", b.block.term)
    };
    assert!(resume_it.is_last());
    // resuming there, inside the IT block, as the interpreter does
    let rest = build_block(&m, 0x1005, resume_it, 256, &|_| false).unwrap();
    assert_eq!(rest.block.entry_it, resume_it);
    assert!(matches!(
        rest.block.term,
        Terminator::Halt {
            reason: HaltReason::Svc,
            ..
        }
    ));
    let whole = build_block(&m, 0x1001, ItState::NONE, 256, &|k| k == 0x1005).unwrap();
    assert_eq!(whole.insns.len(), 4);
}

#[test]
fn vmull_p64_uses_crypto_fallback_reason() {
    // vmull.p64 (0xF2A10E02) gets fallback reason CRYPTO_CRC (3), while vmull.p8 lowers normally.
    let p64 = a32(0xF2A1_0E02);
    assert!(matches!(
        p64.term,
        Terminator::Halt {
            reason: HaltReason::Fallback,
            info: 3,
            ..
        }
    ));
    let p8 = a32(0xF281_0E02);
    assert_eq!(p8.term, Terminator::Jump(0x1004));
}

#[test]
fn crc32_lowers_to_its_op() {
    // crc32cw r4, r4, r1 (A32) and crc32b r0, r0, r3 (T32): one Crc32 op, its result written to rd
    for (block, size, castagnoli, rd) in [
        (a32(0xE144_4241), MemSize::B32, true, Reg::from_bits(4)),
        (
            t32(0xFAC0, 0xF083, 0x2000, ItState::NONE),
            MemSize::B8,
            false,
            Reg::from_bits(0),
        ),
    ] {
        let crc: Vec<Op> = ops(&block)
            .into_iter()
            .filter(|op| matches!(op, Op::Crc32 { .. }))
            .collect();
        assert!(
            matches!(crc[..], [Op::Crc32 { size: s, castagnoli: c, .. }] if s == size && c == castagnoli),
            "{crc:?}"
        );
        assert_eq!(writes(&block), [rd]);
        assert!(matches!(block.term, Terminator::Jump(_)));
    }
}

#[test]
fn msr_checks_the_endianness_only_with_the_x_field() {
    let checks = |block: &Block| -> Vec<(u32, u32, ItState)> {
        ops(block)
            .into_iter()
            .filter_map(|op| match op {
                Op::CheckEndian {
                    info,
                    resume,
                    resume_it,
                    ..
                } => Some((info, resume, resume_it)),
                _ => None,
            })
            .collect()
    };
    // msr CPSR_x, r2 and msr CPSR_fsxc, r1: the check resumes at the MSR with the raw word
    assert_eq!(
        checks(&a32(0xE122_F002)),
        [(0xE122_F002, 0x1000, ItState::NONE)]
    );
    assert_eq!(
        checks(&a32(0xE12F_F001)),
        [(0xE12F_F001, 0x1000, ItState::NONE)]
    );
    let it = ItState(0x18); // the first slot of `it ne`
    assert_eq!(
        checks(&t32(0xF382, 0x8200, 0x2000, it)),
        [(0x8200_F382, 0x2001, it)]
    );
    // the check comes before the flags are written, so a halt leaves them as they were
    let fsxc = ops(&a32(0xE12F_F001));
    let at = |p: fn(&Op) -> bool| fsxc.iter().position(p).unwrap();
    assert!(
        at(|op| matches!(op, Op::CheckEndian { .. })) < at(|op| matches!(op, Op::SetNzcv { .. }))
    );
    // msr CPSR_f, r1 and msr CPSR_c, r1: no check
    assert!(checks(&a32(0xE128_F001)).is_empty());
    assert!(checks(&a32(0xE121_F001)).is_empty());
    // msrne CPSR_x, r2: the check is guarded by the condition
    let ne = a32(0x1122_F002);
    assert!(ne.body.iter().all(|s| !matches!(
        s,
        Stmt::Inst(i) if matches!(i.op, Op::CheckEndian { .. })
    )));
    assert_eq!(checks(&ne).len(), 1);
}
