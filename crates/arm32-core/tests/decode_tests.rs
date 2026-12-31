// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Decoder tests. Unless a comment says otherwise, every word here was produced by an assembler (LLVM's, armv8-a) from
// the source line next to it and read back with its disassembler, at the address given.

use arm32_core::decode::a32::arm_expand_imm;
use arm32_core::decode::t32::is_32bit;
use arm32_core::decode::vfp::vfp_expand_imm;
use arm32_core::decode::{
    Addressing, Barrier, BlockMode, DpOp, FpOp2, FpOp3, FpRounding, FpSize, Hint, MemOffset,
    MemSize, MsrMask, MsrSrc, Op, Operand2, next_it_state,
};
use arm32_core::{Cond, ExecState, ItState, Reg, ShiftKind, decode_a32, decode_t32};

const fn r(n: u32) -> Reg {
    Reg::from_bits(n)
}

fn a32(addr: u32, word: u32) -> Op {
    let insn = decode_a32(word, addr);
    assert_eq!(insn.width(), 4);
    assert_eq!(insn.state, ExecState::A32);
    assert_eq!(insn.raw, word);
    insn.op
}

fn dp(op: DpOp, s: bool, rd: u32, rn: u32, op2: Operand2) -> Op {
    Op::DataProc {
        op,
        s,
        rd: r(rd),
        rn: r(rn),
        op2,
    }
}

const fn sh(rm: u32, kind: ShiftKind, imm5: u8) -> Operand2 {
    Operand2::ShiftImm {
        rm: Reg::from_bits(rm),
        kind,
        imm5,
    }
}

fn at(rn: u32, offset: MemOffset, add: bool, index: bool, wback: bool) -> Addressing {
    Addressing {
        rn: r(rn),
        offset,
        add,
        index,
        wback,
    }
}

fn mem(load: bool, size: MemSize, signed: bool, rt: u32, addr: Addressing) -> Op {
    Op::Mem {
        load,
        size,
        signed,
        rt: r(rt),
        addr,
    }
}

#[test]
fn a32_data_processing() {
    use DpOp::*;
    use ShiftKind::*;
    assert_eq!(a32(0x00, 0xE091_0002), dp(Add, true, 0, 1, sh(2, Lsl, 0))); // adds r0, r1, r2
    assert_eq!(
        a32(0x04, 0xE284_34FF),
        dp(Add, false, 3, 4, Operand2::ImmA32 { imm12: 0x4FF })
    ); // add r3, r4, #0xFF000000
    assert_eq!(a32(0x08, 0xE056_5187), dp(Sub, true, 5, 6, sh(7, Lsl, 3))); // subs r5, r6, r7, lsl #3
    // LSR #32, ASR #32 and RRX keep their encoded amount of 0 (arm32.md §4.4)
    assert_eq!(a32(0x0C, 0xE1A0_8029), dp(Mov, false, 8, 0, sh(9, Lsr, 0))); // lsr r8, r9, #32
    assert_eq!(a32(0x10, 0xE1A0_8049), dp(Mov, false, 8, 0, sh(9, Asr, 0))); // asr r8, r9, #32
    assert_eq!(a32(0x14, 0xE1A0_0061), dp(Mov, false, 0, 0, sh(1, Ror, 0))); // rrx r0, r1
    let rs = Operand2::ShiftReg {
        rm: r(3),
        kind: Ror,
        rs: r(4),
    };
    assert_eq!(a32(0x18, 0xE192_1473), dp(Orr, true, 1, 2, rs)); // orrs r1, r2, r3, ror r4
    assert_eq!(
        a32(0x1C, 0xE350_0001),
        dp(Cmp, true, 0, 0, Operand2::ImmA32 { imm12: 1 })
    ); // cmp r0, #1
    assert_eq!(a32(0x20, 0xE111_0002), dp(Tst, true, 0, 1, sh(2, Lsl, 0))); // tst r1, r2
    let movw = Op::MovImm16 {
        rd: r(0),
        imm16: 0x1234,
        top: false,
    };
    assert_eq!(a32(0x24, 0xE301_0234), movw); // movw r0, #0x1234
    let movt = Op::MovImm16 {
        rd: r(0),
        imm16: 0xABCD,
        top: true,
    };
    assert_eq!(a32(0x28, 0xE34A_0BCD), movt); // movt r0, #0xabcd
    let moveq = decode_a32(0x03A0_0001, 0x120); // moveq r0, #1
    assert_eq!(moveq.cond, Cond::Eq);
    assert_eq!(
        moveq.op,
        dp(Mov, false, 0, 0, Operand2::ImmA32 { imm12: 1 })
    );
}

#[test]
fn a32_modified_immediate() {
    assert_eq!(arm_expand_imm(0x4FF), 0xFF00_0000);
    assert_eq!(arm_expand_imm(0x0FF), 0xFF);
    assert_eq!(arm_expand_imm(0x80F), 0x000F_0000);
    assert_eq!(arm_expand_imm(0xF01), 0x4);
}

#[test]
fn a32_multiply_divide_and_bits() {
    let mul = Op::Mul {
        rd: r(0),
        rn: r(1),
        rm: r(2),
        ra: None,
        sub: false,
        s: false,
    };
    assert_eq!(a32(0x2C, 0xE000_0291), mul); // mul r0, r1, r2
    let mla = Op::Mul {
        rd: r(3),
        rn: r(4),
        rm: r(5),
        ra: Some(r(6)),
        sub: false,
        s: false,
    };
    assert_eq!(a32(0x30, 0xE023_6594), mla); // mla r3, r4, r5, r6
    let mls = Op::Mul {
        rd: r(3),
        rn: r(4),
        rm: r(5),
        ra: Some(r(6)),
        sub: true,
        s: false,
    };
    assert_eq!(a32(0x34, 0xE063_6594), mls); // mls r3, r4, r5, r6
    let umull = Op::MulLong {
        rdlo: r(0),
        rdhi: r(1),
        rn: r(2),
        rm: r(3),
        signed: false,
        accumulate: false,
        s: false,
    };
    assert_eq!(a32(0x38, 0xE081_0392), umull); // umull r0, r1, r2, r3
    let smlals = Op::MulLong {
        rdlo: r(4),
        rdhi: r(5),
        rn: r(6),
        rm: r(7),
        signed: true,
        accumulate: true,
        s: true,
    };
    assert_eq!(a32(0x3C, 0xE0F5_4796), smlals); // smlals r4, r5, r6, r7
    let sdiv = Op::Div {
        rd: r(0),
        rn: r(1),
        rm: r(2),
        signed: true,
    };
    assert_eq!(a32(0x40, 0xE710_F211), sdiv); // sdiv r0, r1, r2
    let udiv = Op::Div {
        rd: r(3),
        rn: r(4),
        rm: r(5),
        signed: false,
    };
    assert_eq!(a32(0x44, 0xE733_F514), udiv); // udiv r3, r4, r5
    assert_eq!(a32(0x48, 0xE16F_0F11), Op::Clz { rd: r(0), rm: r(1) }); // clz r0, r1
    assert_eq!(a32(0x4C, 0xE6BF_2F33), Op::Rev { rd: r(2), rm: r(3) }); // rev r2, r3
    assert_eq!(a32(0x50, 0xE6FF_4F35), Op::Rbit { rd: r(4), rm: r(5) }); // rbit r4, r5
    let uxtb = Op::Extend {
        rd: r(0),
        rn: None,
        rm: r(1),
        rotate: 8,
        signed: false,
        size: MemSize::B8,
        dual: false,
    };
    assert_eq!(a32(0x54, 0xE6EF_0471), uxtb); // uxtb r0, r1, ror #8
    let sxtah = Op::Extend {
        rd: r(2),
        rn: Some(r(3)),
        rm: r(4),
        rotate: 0,
        signed: true,
        size: MemSize::B16,
        dual: false,
    };
    assert_eq!(a32(0x58, 0xE6B3_2074), sxtah); // sxtah r2, r3, r4
    let ubfx = Op::Bfx {
        rd: r(0),
        rn: r(1),
        lsb: 4,
        width: 8,
        signed: false,
    };
    assert_eq!(a32(0x5C, 0xE7E7_0251), ubfx); // ubfx r0, r1, #4, #8
    let sbfx = Op::Bfx {
        rd: r(2),
        rn: r(3),
        lsb: 0,
        width: 32,
        signed: true,
    };
    assert_eq!(a32(0x60, 0xE7BF_2053), sbfx); // sbfx r2, r3, #0, #32
    let bfi = Op::Bfi {
        rd: r(0),
        rn: Some(r(1)),
        lsb: 8,
        msb: 11,
    };
    assert_eq!(a32(0x64, 0xE7CB_0411), bfi); // bfi r0, r1, #8, #4
    let bfc = Op::Bfi {
        rd: r(2),
        rn: None,
        lsb: 0,
        msb: 15,
    };
    assert_eq!(a32(0x68, 0xE7CF_201F), bfc); // bfc r2, #0, #16
}

#[test]
fn a32_branches() {
    let b = Op::Branch {
        target: 0x16C,
        link: false,
        to: ExecState::A32,
    };
    assert_eq!(a32(0x6C, 0xEA00_003E), b); // b 0x16c
    let bl = Op::Branch {
        target: 0x68,
        link: true,
        to: ExecState::A32,
    };
    assert_eq!(a32(0x70, 0xEBFF_FFFC), bl); // bl 0x68
    let blx = Op::Branch {
        target: 0x84,
        link: true,
        to: ExecState::T32,
    };
    assert_eq!(a32(0x74, 0xFA00_0002), blx); // blx 0x84
    assert_eq!(
        a32(0x78, 0xE12F_FF1E),
        Op::BranchReg {
            rm: Reg::LR,
            link: false
        }
    ); // bx lr
    assert_eq!(
        a32(0x7C, 0xE12F_FF33),
        Op::BranchReg {
            rm: r(3),
            link: true
        }
    ); // blx r3
}

#[test]
fn a32_loads_and_stores() {
    use MemOffset::Imm;
    use MemSize::*;
    let reg = |rm, imm5| MemOffset::Reg {
        rm: r(rm),
        kind: ShiftKind::Lsl,
        imm5,
    };
    let cases = [
        (
            0x80,
            0xE591_0004,
            mem(true, B32, false, 0, at(1, Imm(4), true, true, false)),
        ), // ldr r0, [r1, #4]
        (
            0x84,
            0xE531_0004,
            mem(true, B32, false, 0, at(1, Imm(4), false, true, true)),
        ), // ldr r0, [r1, #-4]!
        (
            0x88,
            0xE4D3_2001,
            mem(true, B8, false, 2, at(3, Imm(1), true, false, true)),
        ), // ldrb r2, [r3], #1
        (
            0x8C,
            0xE785_4106,
            mem(false, B32, false, 4, at(5, reg(6, 2), true, true, false)),
        ), // str r4, [r5, r6, lsl #2]
        (
            0x90,
            0xE1D1_00B6,
            mem(true, B16, false, 0, at(1, Imm(6), true, true, false)),
        ), // ldrh r0, [r1, #6]
        (
            0x94,
            0xE113_20D4,
            mem(true, B8, true, 2, at(3, reg(4, 0), false, true, false)),
        ), // ldrsb r2, [r3, -r4]
        (
            0x98,
            0xE0D6_50F2,
            mem(true, B16, true, 5, at(6, Imm(2), true, false, true)),
        ), // ldrsh r5, [r6], #2
        (
            0x9C,
            0xE168_70B2,
            mem(false, B16, false, 7, at(8, Imm(2), false, true, true)),
        ), // strh r7, [r8, #-2]!
    ];
    for (addr, word, op) in cases {
        assert_eq!(a32(addr, word), op, "{word:#010x}");
    }
    let ldrd = Op::MemDual {
        load: true,
        rt: r(0),
        rt2: r(1),
        addr: at(2, Imm(8), true, true, false),
    };
    assert_eq!(a32(0xA0, 0xE1C2_00D8), ldrd); // ldrd r0, r1, [r2, #8]
    let strd = Op::MemDual {
        load: false,
        rt: r(4),
        rt2: r(5),
        addr: at(13, Imm(8), false, true, true),
    };
    assert_eq!(a32(0xA4, 0xE16D_40F8), strd); // strd r4, r5, [sp, #-8]!
}

#[test]
fn a32_block_transfers() {
    let multi = |load, rn, regs, mode, wback| Op::MemMulti {
        load,
        rn: r(rn),
        regs,
        mode,
        wback,
    };
    assert_eq!(
        a32(0xA8, 0xE8BD_8030),
        multi(true, 13, 0x8030, BlockMode::Ia, true)
    ); // pop {r4, r5, pc}
    assert_eq!(
        a32(0xAC, 0xE92D_4FF0),
        multi(false, 13, 0x4FF0, BlockMode::Db, true)
    ); // push {r4-r11, lr}
    assert_eq!(
        a32(0xB0, 0xE9B0_0006),
        multi(true, 0, 0x0006, BlockMode::Ib, true)
    ); // ldmib r0!, {r1, r2}
    assert_eq!(
        a32(0xB4, 0xE803_0010),
        multi(false, 3, 0x0010, BlockMode::Da, false)
    ); // stmda r3, {r4}
    // STM with writeback and Rn listed runs; when Rn is not the lowest register, the word stored for it is UNKNOWN
    assert_eq!(
        a32(0xB8, 0xE8A1_0003),
        multi(false, 1, 0b11, BlockMode::Ia, true)
    ); // stm r1!, {r0, r1}
    assert_eq!(
        a32(0xBC, 0xE92D_2001),
        multi(false, 13, 0x2001, BlockMode::Db, true)
    ); // push {r0, sp}
    assert_eq!(
        a32(0xC0, 0xE822_0006),
        multi(false, 2, 0b110, BlockMode::Da, true)
    ); // stmda r2!, {r1, r2}
    assert_eq!(
        a32(0xC4, 0xE8A1_0006),
        multi(false, 1, 0b110, BlockMode::Ia, true)
    ); // stm r1!, {r1, r2}
}

#[test]
fn a32_exclusives_and_acquire_release() {
    use MemSize::*;
    let ldrex = |size, rt, rt2: Option<u32>, rn, acquire| Op::LoadExcl {
        size,
        rt: r(rt),
        rt2: rt2.map(r),
        rn: r(rn),
        offset: 0,
        acquire,
    };
    let strex = |size, rd, rt, rn, release| Op::StoreExcl {
        size,
        rd: r(rd),
        rt: r(rt),
        rt2: None,
        rn: r(rn),
        offset: 0,
        release,
    };
    assert_eq!(a32(0xB8, 0xE191_0F9F), ldrex(B32, 0, None, 1, false)); // ldrex r0, [r1]
    assert_eq!(a32(0xBC, 0xE184_2F93), strex(B32, 2, 3, 4, false)); // strex r2, r3, [r4]
    assert_eq!(a32(0xC0, 0xE1B2_0F9F), ldrex(B64, 0, Some(1), 2, false)); // ldrexd r0, r1, [r2]
    assert_eq!(a32(0xC4, 0xE1C5_3F94), strex(B8, 3, 4, 5, false)); // strexb r3, r4, [r5]
    assert_eq!(a32(0xC8, 0xE191_0E9F), ldrex(B32, 0, None, 1, true)); // ldaex r0, [r1]
    assert_eq!(a32(0xCC, 0xE1E4_2E93), strex(B16, 2, 3, 4, true)); // stlexh r2, r3, [r4]
    let lda = Op::LoadAcq {
        size: B32,
        rt: r(0),
        rn: r(1),
    };
    assert_eq!(a32(0xD0, 0xE191_0C9F), lda); // lda r0, [r1]
    let stl = Op::StoreRel {
        size: B32,
        rt: r(2),
        rn: r(3),
    };
    assert_eq!(a32(0xD4, 0xE183_FC92), stl); // stl r2, [r3]
    assert_eq!(a32(0xD8, 0xF57F_F01F), Op::ClearExcl); // clrex
}

#[test]
fn a32_system() {
    let barrier = |kind, option| Op::Barrier { kind, option };
    assert_eq!(a32(0xDC, 0xF57F_F05B), barrier(Barrier::Dmb, 0xB)); // dmb ish
    assert_eq!(a32(0xE0, 0xF57F_F04F), barrier(Barrier::Dsb, 0xF)); // dsb sy
    assert_eq!(a32(0xE4, 0xF57F_F06F), barrier(Barrier::Isb, 0xF)); // isb sy
    assert_eq!(a32(0xE8, 0xE320_F000), Op::Hint(Hint::Nop)); // nop
    assert_eq!(a32(0xEC, 0xE320_F001), Op::Hint(Hint::Yield)); // yield
    assert_eq!(a32(0xF0, 0xE320_F002), Op::Hint(Hint::Wfe)); // wfe
    assert_eq!(a32(0xF4, 0xF5D0_F040), Op::Hint(Hint::Preload)); // pld [r0, #64]
    assert_eq!(a32(0xF8, 0xE10F_0000), Op::Mrs { rd: r(0) }); // mrs r0, apsr
    let msr_reg = Op::Msr {
        mask: MsrMask {
            nzcvq: true,
            g: false,
            e: false,
        },
        src: MsrSrc::Reg(r(1)),
    };
    assert_eq!(a32(0xFC, 0xE128_F001), msr_reg); // msr APSR_nzcvq, r1
    let msr_imm = Op::Msr {
        mask: MsrMask {
            nzcvq: false,
            g: true,
            e: false,
        },
        src: MsrSrc::Imm(0x000F_0000),
    };
    assert_eq!(a32(0x100, 0xE324_F80F), msr_imm); // msr APSR_g, #0xF0000
    let tpidruro = Op::Cp15 {
        load: true,
        opc1: 0,
        crn: 13,
        crm: 0,
        opc2: 3,
        rt: r(0),
    };
    assert_eq!(a32(0x104, 0xEE1D_0F70), tpidruro); // mrc p15, 0, r0, c13, c0, 3
    let tpidrurw = Op::Cp15 {
        load: false,
        opc1: 0,
        crn: 13,
        crm: 0,
        opc2: 2,
        rt: r(1),
    };
    assert_eq!(a32(0x108, 0xEE0D_1F50), tpidrurw); // mcr p15, 0, r1, c13, c0, 2
    let cntvct = Op::Cp15Pair {
        load: true,
        opc1: 1,
        crm: 14,
        rt: r(0),
        rt2: r(1),
    };
    assert_eq!(a32(0x10C, 0xEC51_0F1E), cntvct); // mrrc p15, 1, r0, r1, c14
    assert_eq!(a32(0x110, 0xEF12_3456), Op::Svc { imm: 0x12_3456 }); // svc #0x123456
    assert_eq!(a32(0x114, 0xE12A_BC7D), Op::Bkpt { imm: 0xABCD }); // bkpt #0xabcd
    assert_eq!(a32(0x118, 0xE7F1_23F4), Op::Udf { imm: 0x1234 }); // udf #0x1234
    assert_eq!(a32(0x11C, 0xF101_0200), Op::Undefined); // setend be (arm32.md §4.3)
}

#[test]
fn a32_unpredictable_undefined_and_unknown() {
    // These words are the assembled ones above with one field changed by hand.
    assert_eq!(a32(0, 0xE5B1_1004), Op::Unpredictable); // ldr r1, [r1, #4]! : writeback to Rt
    assert_eq!(a32(0, 0xE1C2_10D8), Op::Unpredictable); // ldrd r1, r2, [r2, #8] : odd Rt
    assert_eq!(a32(0, 0xE8BD_0000), Op::Unpredictable); // pop {} : empty list
    assert_eq!(a32(0, 0xE8B0_0003), Op::Unpredictable); // ldm r0!, {r0, r1} : writeback with Rn listed
    assert_eq!(a32(0, 0xE091_F002), Op::Unpredictable); // adds pc, r1, r2 : exception return at PL0
    assert_eq!(a32(0, 0xEE1D_0770), Op::Undefined); // mrc p7, 0, r0, c13, c0, 3 : no such coprocessor
}

/// Every CP14 access, the debug and trace registers, is UNDEFINED at PL0 (arm32.md §4.7), in A32 and T32.
#[test]
fn cp14_accesses_are_undefined() {
    let words: [(u32, &str); 7] = [
        (0xEE10_0E11, "mrc p14, 0, r0, c0, c1, 0"),
        (0xEE00_0E15, "mcr p14, 0, r0, c0, c5, 0"),
        (0xEC51_0E00, "mrrc p14, 0, r0, r1, c0"),
        (0xEC41_0E00, "mcrr p14, 0, r0, r1, c0"),
        (0xED90_5E00, "ldc p14, c5, [r0]"),
        (0xED80_5E00, "stc p14, c5, [r0]"),
        (0xEEF0_0E10, "mrc p14, 7, r0, c0, c0, 0"),
    ];
    for (w, text) in words {
        assert_eq!(a32(0, w), Op::Undefined, "A32 {text}");
        let (op, _, width) = t32(0, (w >> 16) as u16, w as u16, ItState::NONE);
        assert_eq!((op, width), (Op::Undefined, 4), "T32 {text}");
    }
    let ne = decode_a32(0x1E10_0E11, 0); // mrcne p14, 0, r0, c0, c1, 0
    assert_eq!((ne.op, ne.cond), (Op::Undefined, Cond::Ne));
}

#[test]
fn cp15_cdp_ldc_stc_and_the_2_forms_are_undefined() {
    // checked with llvm-objdump --triple=armv7a and thumbv7a; ARMv8 has no CP15 LDC, STC or CDP
    let words: [(u32, &str); 4] = [
        (0xED90_5F00, "ldc p15, c5, [r0]"),
        (0xED80_5F00, "stc p15, c5, [r0]"),
        (0xEE00_0F00, "cdp p15, #0, c0, c0, c0, #0"),
        (0xEE30_0F60, "cdp p15, #3, c0, c0, c0, #3"),
    ];
    for (w, text) in words {
        assert_eq!(a32(0, w), Op::Undefined, "A32 {text}");
        let (op, _, width) = t32(0, (w >> 16) as u16, w as u16, ItState::NONE);
        assert_eq!((op, width), (Op::Undefined, 4), "T32 {text}");
    }
    let ne = decode_a32(0x1D90_5F00, 0); // ldcne p15, c5, [r0]
    assert_eq!((ne.op, ne.cond), (Op::Undefined, Cond::Ne));
    // the coprocessor forms with condition 1111 in A32 and a first halfword of 0xFC to 0xFE in T32
    let two: [(u32, &str); 5] = [
        (0xFD90_5F00, "ldc2 p15, c5, [r0]"),
        (0xFD80_5F00, "stc2 p15, c5, [r0]"),
        (0xFE00_0F00, "cdp2 p15, #0, c0, c0, c0, #0"),
        (0xFE10_0F10, "mrc2 p15, #0, r0, c0, c0, #0"),
        (0xFC41_0F00, "mcrr2 p15, #0, r0, r1, c0"),
    ];
    for (w, text) in two {
        assert_eq!(a32(0, w), Op::Undefined, "A32 {text}");
        let (op, _, width) = t32(0, (w >> 16) as u16, w as u16, ItState::NONE);
        assert_eq!((op, width), (Op::Undefined, 4), "T32 {text}");
    }
}

fn t32(addr: u32, hw0: u16, hw1: u16, it: ItState) -> (Op, Cond, u32) {
    let insn = decode_t32(hw0, hw1, addr, it);
    assert_eq!(insn.state, ExecState::T32);
    assert_eq!(insn.width(), if is_32bit(hw0) { 4 } else { 2 });
    (insn.op, insn.cond, insn.width())
}

#[test]
fn t32_branches() {
    let none = ItState::NONE;
    let br = |target, link, to| Op::Branch { target, link, to };
    assert_eq!(
        t32(0x00, 0x4770, 0, none).0,
        Op::BranchReg {
            rm: Reg::LR,
            link: false
        }
    ); // bx lr
    assert_eq!(
        t32(0x02, 0x4790, 0, none).0,
        Op::BranchReg {
            rm: r(2),
            link: true
        }
    ); // blx r2
    let cbz = Op::CompareBranch {
        rn: r(0),
        target: 0x46,
        nonzero: false,
    };
    assert_eq!(t32(0x04, 0xB1F8, 0, none).0, cbz); // cbz r0, 0x46
    let cbnz = Op::CompareBranch {
        rn: r(7),
        target: 0x46,
        nonzero: true,
    };
    assert_eq!(t32(0x06, 0xB9F7, 0, none).0, cbnz); // cbnz r7, 0x46
    let beq = t32(0x1A, 0xD0F1, 0, none); // beq 0x0
    assert_eq!(
        (beq.0, beq.1, beq.2),
        (br(0x0, false, ExecState::T32), Cond::Eq, 2)
    );
    assert_eq!(
        t32(0x1C, 0xE394, 0, none).0,
        br(0x748, false, ExecState::T32)
    ); // b 0x748
    let bw = t32(0x1E, 0xF010, 0xBB94, none); // b.w 0x1074a
    assert_eq!(
        (bw.0, bw.1, bw.2),
        (br(0x1_074A, false, ExecState::T32), Cond::Al, 4)
    );
    let bne = t32(0x22, 0xF47F, 0xAFED, none); // bne.w 0x0
    assert_eq!((bne.0, bne.1), (br(0x0, false, ExecState::T32), Cond::Ne));
    assert_eq!(
        t32(0x26, 0xF010, 0xFB90, none).0,
        br(0x1_074A, true, ExecState::T32)
    ); // bl 0x1074a
    assert_eq!(
        t32(0x2A, 0xF7FF, 0xEFFE, none).0,
        br(0x28, true, ExecState::A32)
    ); // blx 0x28
}

#[test]
fn t32_system() {
    let none = ItState::NONE;
    assert_eq!(t32(0x08, 0xBE12, 0, none).0, Op::Bkpt { imm: 0x12 }); // bkpt #0x12
    // inside `it eq` (ITSTATE 0x08) BKPT stays unconditional, and so does HLT, which decodes as UNDEFINED
    let it_eq = ItState(0x08);
    assert_eq!(
        t32(0x08, 0xBE12, 0, it_eq),
        (Op::Bkpt { imm: 0x12 }, Cond::Al, 2)
    ); // bkpt #0x12
    assert_eq!(t32(0x0A, 0xBA80, 0, it_eq), (Op::Undefined, Cond::Al, 2)); // hlt #0
    assert_eq!(t32(0x0A, 0xBA80, 0, none), (Op::Undefined, Cond::Al, 2)); // hlt #0
    assert_eq!(t32(0x14, 0xBF10, 0, none).0, Op::Hint(Hint::Yield)); // yield
    assert_eq!(t32(0x16, 0xDF55, 0, none).0, Op::Svc { imm: 0x55 }); // svc #0x55
    assert_eq!(t32(0x18, 0xDE07, 0, none).0, Op::Udf { imm: 0x7 }); // udf #7
    let barrier = |kind, option| Op::Barrier { kind, option };
    assert_eq!(
        t32(0x2E, 0xF3BF, 0x8F5B, none).0,
        barrier(Barrier::Dmb, 0xB)
    ); // dmb ish
    assert_eq!(
        t32(0x32, 0xF3BF, 0x8F4F, none).0,
        barrier(Barrier::Dsb, 0xF)
    ); // dsb sy
    assert_eq!(
        t32(0x36, 0xF3BF, 0x8F6F, none).0,
        barrier(Barrier::Isb, 0xF)
    ); // isb sy
    assert_eq!(t32(0x3A, 0xF3BF, 0x8F2F, none).0, Op::ClearExcl); // clrex
    assert_eq!(t32(0x3E, 0xF3AF, 0x8000, none).0, Op::Hint(Hint::Nop)); // nop.w
    assert_eq!(t32(0x42, 0xF7FA, 0xABCD, none).0, Op::Udf { imm: 0xABCD }); // udf.w #0xabcd
    assert_eq!(t32(0x12C, 0xF3EF, 0x8000, none).0, Op::Mrs { rd: r(0) }); // mrs r0, apsr
    let msr = |nzcvq, g, e, rn| Op::Msr {
        mask: MsrMask { nzcvq, g, e },
        src: MsrSrc::Reg(r(rn)),
    };
    assert_eq!(
        t32(0x130, 0xF381, 0x8800, none).0,
        msr(true, false, false, 1)
    ); // msr apsr_nzcvq, r1
    assert_eq!(
        t32(0x134, 0xF382, 0x8400, none).0,
        msr(false, true, false, 2)
    ); // msr apsr_g, r2
    // the x field holds E; the c field changes nothing at PL0
    assert_eq!(
        t32(0x13C, 0xF381, 0x8300, none).0,
        msr(false, false, true, 1)
    ); // msr CPSR_xc, r1
    assert_eq!(t32(0x140, 0xF381, 0x8F00, none).0, msr(true, true, true, 1)); // msr CPSR_fsxc, r1
    assert_eq!(a32(0x144, 0xE12F_F001), msr(true, true, true, 1)); // msr CPSR_fsxc, r1
    assert_eq!(a32(0x148, 0xE122_F001), msr(false, false, true, 1)); // msr CPSR_x, r1
    // A coprocessor instruction is the A32 word with condition AL
    assert_eq!(t32(0x138, 0xEE1D, 0x0F70, none).0, a32(0, 0xEE1D_0F70)); // mrc p15, 0, r0, c13, c0, 3
}

#[test]
fn t32_it_blocks() {
    // it eq ; nopeq
    let it = t32(0x0A, 0xBF08, 0, ItState::NONE).0;
    assert_eq!(
        it,
        Op::It {
            firstcond: Cond::Eq,
            mask: 0b1000
        }
    );
    let after_it = next_it_state(&decode_t32(0xBF08, 0, 0x0A, ItState::NONE), ItState::NONE);
    assert_eq!(after_it, ItState(0x08));
    assert!(after_it.is_last());
    assert_eq!(
        t32(0x0C, 0xBF00, 0, after_it),
        (Op::Hint(Hint::Nop), Cond::Eq, 2)
    );
    assert_eq!(after_it.advance(), ItState::NONE);

    // ite ne ; addne r0, r0, r0 ; addeq r1, r1, r1
    let ite = decode_t32(0xBF14, 0, 0x0E, ItState::NONE);
    assert_eq!(
        ite.op,
        Op::It {
            firstcond: Cond::Ne,
            mask: 0b0100
        }
    );
    let first = next_it_state(&ite, ItState::NONE);
    assert_eq!((first.cond(), first.is_last()), (Cond::Ne, false));
    assert_eq!(decode_t32(0x1800, 0, 0x10, first).cond, Cond::Ne);
    let second = first.advance();
    assert_eq!((second.cond(), second.is_last()), (Cond::Eq, true));
    assert_eq!(decode_t32(0x1849, 0, 0x12, second).cond, Cond::Eq);
    assert_eq!(second.advance(), ItState::NONE);

    // Inside an IT block: IT, CBZ and the conditional B are UNPREDICTABLE, and a branch must come last.
    assert_eq!(t32(0, 0xBF08, 0, first).0, Op::Unpredictable); // it eq
    assert_eq!(t32(0, 0xB1F8, 0, first).0, Op::Unpredictable); // cbz r0, …
    assert_eq!(t32(0, 0xD0F1, 0, first).0, Op::Unpredictable); // beq …
    assert_eq!(t32(0, 0x4770, 0, first).0, Op::Unpredictable); // bx lr, not last
    assert_eq!(
        t32(0, 0x4770, 0, second).0,
        Op::BranchReg {
            rm: Reg::LR,
            link: false
        }
    ); // bx lr, last
}

#[test]
fn t32_widths() {
    for hw0 in 0..=0xFFFFu16 {
        let wide = hw0 >= 0xE800; // first halfword 0b11101…, 0b11110… or 0b11111…
        assert_eq!(is_32bit(hw0), wide, "{hw0:#06x}");
        assert_eq!(
            decode_t32(hw0, 0, 0, ItState::NONE).width(),
            if wide { 4 } else { 2 }
        );
    }
}

#[test]
fn pc_reads() {
    assert_eq!(decode_a32(0xE320_F000, 0x1000).pc_read(), 0x1008);
    assert_eq!(
        decode_t32(0xBF00, 0, 0x1002, ItState::NONE).pc_read(),
        0x1006
    );
    assert_eq!(
        decode_t32(0xF3AF, 0x8000, 0x1002, ItState::NONE).next_addr(),
        0x1006
    );
}

fn t16(addr: u32, hw: u16) -> Op {
    t32(addr, hw, 0, ItState::NONE).0
}

fn t32w(addr: u32, hw0: u16, hw1: u16) -> Op {
    t32(addr, hw0, hw1, ItState::NONE).0
}

fn lsl(rm: u32) -> Operand2 {
    sh(rm, ShiftKind::Lsl, 0)
}

fn reg_off(rm: u32, imm5: u8) -> MemOffset {
    MemOffset::Reg {
        rm: r(rm),
        kind: ShiftKind::Lsl,
        imm5,
    }
}

fn multi(load: bool, rn: u32, regs: u16, mode: BlockMode, wback: bool) -> Op {
    Op::MemMulti {
        load,
        rn: r(rn),
        regs,
        mode,
        wback,
    }
}

#[test]
fn t32_16bit_data_processing() {
    use DpOp::*;
    use Operand2::Imm;
    use ShiftKind::*;
    // outside an IT block the 16-bit forms set flags
    assert_eq!(t16(0x00, 0x00D1), dp(Mov, true, 1, 0, sh(2, Lsl, 3))); // lsls r1, r2, #3
    assert_eq!(t16(0x02, 0x0811), dp(Mov, true, 1, 0, sh(2, Lsr, 0))); // lsrs r1, r2, #32
    assert_eq!(t16(0x04, 0x1078), dp(Mov, true, 0, 0, sh(7, Asr, 1))); // asrs r0, r7, #1
    assert_eq!(t16(0x06, 0x1888), dp(Add, true, 0, 1, lsl(2))); // adds r0, r1, r2
    assert_eq!(t16(0x08, 0x1F63), dp(Sub, true, 3, 4, Imm(5))); // subs r3, r4, #5
    assert_eq!(t16(0x0A, 0x25C8), dp(Mov, true, 5, 0, Imm(200))); // movs r5, #200
    assert_eq!(t16(0x0C, 0x2E11), dp(Cmp, true, 0, 6, Imm(17))); // cmp r6, #17
    assert_eq!(t16(0x0E, 0x37FF), dp(Add, true, 7, 7, Imm(255))); // adds r7, #255
    assert_eq!(t16(0x10, 0x3A01), dp(Sub, true, 2, 2, Imm(1))); // subs r2, #1
    assert_eq!(t16(0x12, 0x4008), dp(And, true, 0, 0, lsl(1))); // ands r0, r1
    let by_reg = Operand2::ShiftReg {
        rm: r(2),
        kind: Lsl,
        rs: r(3),
    };
    assert_eq!(t16(0x14, 0x409A), dp(Mov, true, 2, 0, by_reg)); // lsls r2, r3
    assert_eq!(t16(0x16, 0x426C), dp(Rsb, true, 4, 5, Imm(0))); // rsbs r4, r5, #0
    let muls = Op::Mul {
        rd: r(1),
        rn: r(2),
        rm: r(1),
        ra: None,
        sub: false,
        s: true,
    };
    assert_eq!(t16(0x18, 0x4351), muls); // muls r1, r2, r1
    assert_eq!(t16(0x1A, 0x43FE), dp(Mvn, true, 6, 0, lsl(7))); // mvns r6, r7
    assert_eq!(t16(0x1C, 0x4208), dp(Tst, true, 0, 0, lsl(1))); // tst r0, r1
    // high registers: no flags
    assert_eq!(t16(0x1E, 0x44E8), dp(Add, false, 8, 8, lsl(13))); // add r8, sp
    assert_eq!(t16(0x20, 0x4589), dp(Cmp, true, 0, 9, lsl(1))); // cmp r9, r1
    assert_eq!(t16(0x22, 0x46F4), dp(Mov, false, 12, 0, lsl(14))); // mov r12, lr
    assert_eq!(t16(0x24, 0x46F7), dp(Mov, false, 15, 0, lsl(14))); // mov pc, lr
    assert_eq!(t16(0x34, 0xA006), dp(Add, false, 0, 15, Imm(24))); // adr r0, lit
    assert_eq!(t16(0x36, 0xA902), dp(Add, false, 1, 13, Imm(8))); // add r1, sp, #8
    assert_eq!(t16(0x38, 0xB004), dp(Add, false, 13, 13, Imm(16))); // add sp, #16
    assert_eq!(t16(0x3A, 0xB082), dp(Sub, false, 13, 13, Imm(8))); // sub sp, #8
    let ext = |rd, rm, signed, size| Op::Extend {
        rd: r(rd),
        rn: None,
        rm: r(rm),
        rotate: 0,
        signed,
        size,
        dual: false,
    };
    assert_eq!(t16(0x3C, 0xB208), ext(0, 1, true, MemSize::B16)); // sxth r0, r1
    assert_eq!(t16(0x3E, 0xB2DA), ext(2, 3, false, MemSize::B8)); // uxtb r2, r3
    assert_eq!(t16(0x44, 0xBA08), Op::Rev { rd: r(0), rm: r(1) }); // rev r0, r1
    assert_eq!(t16(0x46, 0xBADA), Op::Revsh { rd: r(2), rm: r(3) }); // revsh r2, r3
}

#[test]
fn t32_16bit_loads_and_stores() {
    use MemSize::*;
    let imm = |rn, off| at(rn, MemOffset::Imm(off), true, true, false);
    let regs = |rn, rm| at(rn, reg_off(rm, 0), true, true, false);
    assert_eq!(t16(0x26, 0x4803), mem(true, B32, false, 0, imm(15, 12))); // ldr r0, [pc, #12]
    assert_eq!(t16(0x28, 0x50D1), mem(false, B32, false, 1, regs(2, 3))); // str r1, [r2, r3]
    assert_eq!(t16(0x2A, 0x5FAC), mem(true, B16, true, 4, regs(5, 6))); // ldrsh r4, [r5, r6]
    assert_eq!(t16(0x2C, 0x6FD1), mem(true, B32, false, 1, imm(2, 124))); // ldr r1, [r2, #124]
    assert_eq!(t16(0x2E, 0x77E3), mem(false, B8, false, 3, imm(4, 31))); // strb r3, [r4, #31]
    assert_eq!(t16(0x30, 0x8FF5), mem(true, B16, false, 5, imm(6, 62))); // ldrh r5, [r6, #62]
    assert_eq!(t16(0x32, 0x97FF), mem(false, B32, false, 7, imm(13, 1020))); // str r7, [sp, #1020]
    use BlockMode::*;
    assert_eq!(t16(0x40, 0xB530), multi(false, 13, 0x4030, Db, true)); // push {r4, r5, lr}
    assert_eq!(t16(0x42, 0xBD30), multi(true, 13, 0x8030, Ia, true)); // pop {r4, r5, pc}
    assert_eq!(t16(0x48, 0xC006), multi(false, 0, 0b110, Ia, true)); // stmia r0!, {r1, r2}
    // STM with Rn listed runs; when Rn is not the lowest register, the word stored for it is UNKNOWN
    assert_eq!(t16(0x4E, 0xC103), multi(false, 1, 0b11, Ia, true)); // stm r1!, {r0, r1}
    assert_eq!(t16(0x50, 0xC106), multi(false, 1, 0b110, Ia, true)); // stm r1!, {r1, r2}
    // LDM writes back only when Rn is not in the list
    assert_eq!(t16(0x4A, 0xC903), multi(true, 1, 0b11, Ia, false)); // ldmia r1, {r0, r1}
    assert_eq!(t16(0x4C, 0xCA03), multi(true, 2, 0b11, Ia, true)); // ldmia r2!, {r0, r1}
}

#[test]
fn t32_16bit_in_it_and_edge_cases() {
    use DpOp::*;
    // ITSTATE 0x08 is `it eq` before its only instruction, 0x04 is `itt eq` before its first
    let (last, first) = (ItState(0x08), ItState(0x04));
    // inside an IT block a 16-bit data-processing instruction does not set flags
    assert_eq!(
        t32(0x06, 0x1888, 0, last),
        (dp(Add, false, 0, 1, lsl(2)), Cond::Eq, 2)
    ); // addeq r0, r1, r2
    // edited rows, each from the word above it
    assert_eq!(t32(0x00, 0x0011, 0, last).0, Op::Unpredictable); // lsls r1, r2, #0 (MOVS T2) in IT
    assert_eq!(t16(0x20, 0x4509), Op::Unpredictable); // cmp r1, r1 in the high-register form
    assert_eq!(t16(0x40, 0xB400), Op::Unpredictable); // push {} (empty list)
    assert_eq!(t32(0x24, 0x46F7, 0, first).0, Op::Unpredictable); // mov pc, lr, not last in IT
    assert_eq!(t32(0x24, 0x46F7, 0, last).0, dp(Mov, false, 15, 0, lsl(14))); // mov pc, lr, last in IT
    assert_eq!(t16(0x50, 0xB650), Op::Undefined); // setend le (arm32.md §4.3)
}

#[test]
fn t32_32bit_data_processing() {
    use DpOp::*;
    use ShiftKind::*;
    let mi = |imm12| Operand2::ImmT32 { imm12 };
    assert_eq!(t32w(0x54, 0xF001, 0x20FF), dp(And, false, 0, 1, mi(0x2FF))); // and r0, r1, #0xFF00FF00
    assert_eq!(
        arm32_core::decode::t32::thumb_expand_imm(0x2FF),
        0xFF00_FF00
    );
    assert_eq!(
        t32w(0x58, 0xEA53, 0x1204),
        dp(Orr, true, 2, 3, sh(4, Lsl, 4))
    ); // orrs.w r2, r3, r4, lsl #4
    // MOV and MVN are ORR and ORN with Rn = PC; the field is kept
    assert_eq!(t32w(0x5C, 0xF04F, 0x3555), dp(Mov, false, 5, 15, mi(0x355))); // mov.w r5, #0x55555555
    assert_eq!(
        arm32_core::decode::t32::thumb_expand_imm(0x355),
        0x5555_5555
    );
    assert_eq!(t32w(0x60, 0xEA6F, 0x0607), dp(Mvn, false, 6, 15, lsl(7))); // mvn r6, r7
    // a compare is the operation with Rd = PC and S
    assert_eq!(t32w(0x64, 0xF018, 0x0F01), dp(Tst, true, 15, 8, mi(1))); // tst.w r8, #1
    assert_eq!(t32w(0x68, 0xF5B9, 0x7F80), dp(Cmp, true, 15, 9, mi(0xF80))); // cmp.w r9, #0x100
    assert_eq!(arm32_core::decode::t32::thumb_expand_imm(0xF80), 0x100);
    assert_eq!(t32w(0x6C, 0xF10D, 0x0A04), dp(Add, false, 10, 13, mi(4))); // add.w r10, sp, #4
    assert_eq!(t32w(0x70, 0xF1AD, 0x0D08), dp(Sub, false, 13, 13, mi(8))); // sub.w sp, sp, #8
    assert_eq!(
        t32w(0x74, 0xEB11, 0x70E2),
        dp(Add, true, 0, 1, sh(2, Asr, 31))
    ); // adds.w r0, r1, r2, asr #31
    assert_eq!(
        t32w(0x78, 0xEA64, 0x2335),
        dp(Orn, false, 3, 4, sh(5, Ror, 8))
    ); // orn r3, r4, r5, ror #8
    assert_eq!(t32w(0x7C, 0xF1C7, 0x0600), dp(Rsb, false, 6, 7, mi(0))); // rsb r6, r7, #0
    let imm = Operand2::Imm;
    assert_eq!(t32w(0x80, 0xF601, 0x20BC), dp(Add, false, 0, 1, imm(0xABC))); // addw r0, r1, #0xabc
    assert_eq!(t32w(0x84, 0xF2AF, 0x0204), dp(Sub, false, 2, 15, imm(4))); // subw r2, pc, #4 (adr.w)
    let mov16 = |rd, imm16, top| Op::MovImm16 {
        rd: r(rd),
        imm16,
        top,
    };
    assert_eq!(t32w(0x88, 0xF241, 0x2334), mov16(3, 0x1234, false)); // movw r3, #0x1234
    assert_eq!(t32w(0x8C, 0xF6CB, 0x64EF), mov16(4, 0xBEEF, true)); // movt r4, #0xbeef
    let bfx = |rd, rn, lsb, width, signed| Op::Bfx {
        rd: r(rd),
        rn: r(rn),
        lsb,
        width,
        signed,
    };
    assert_eq!(t32w(0x90, 0xF346, 0x05C6), bfx(5, 6, 3, 7, true)); // sbfx r5, r6, #3, #7
    assert_eq!(t32w(0x94, 0xF3C8, 0x071F), bfx(7, 8, 0, 32, false)); // ubfx r7, r8, #0, #32
    let bfi = |rd, rn, lsb, msb| Op::Bfi {
        rd: r(rd),
        rn,
        lsb,
        msb,
    };
    assert_eq!(t32w(0x98, 0xF36A, 0x290B), bfi(9, Some(r(10)), 8, 11)); // bfi r9, r10, #8, #4
    assert_eq!(t32w(0x9C, 0xF36F, 0x1B0B), bfi(11, None, 4, 11)); // bfc r11, #4, #8
    let by_reg = |rm, kind, rs| Operand2::ShiftReg {
        rm: r(rm),
        kind,
        rs: r(rs),
    };
    assert_eq!(
        t32w(0xF4, 0xFA01, 0xF002),
        dp(Mov, false, 0, 0, by_reg(1, Lsl, 2))
    ); // lsl.w r0, r1, r2
    assert_eq!(
        t32w(0xF8, 0xFA74, 0xF305),
        dp(Mov, true, 3, 0, by_reg(4, Ror, 5))
    ); // rors.w r3, r4, r5
    // edited rows
    assert_eq!(t32w(0x54, 0xF0A1, 0x20FF), Op::Undefined); // opcode 0101 is unallocated
    assert_eq!(t32w(0x54, 0xF001, 0x2FFF), Op::Unpredictable); // and pc, r1, #… (Rd = PC without S)
}

#[test]
fn t32_32bit_loads_and_stores() {
    use MemSize::*;
    let imm = |rn, off, add, index, wback| at(rn, MemOffset::Imm(off), add, index, wback);
    assert_eq!(
        t32w(0xA0, 0xF8D1, 0x0FFF),
        mem(true, B32, false, 0, imm(1, 4095, true, true, false))
    ); // ldr.w r0, [r1, #4095]
    assert_eq!(
        t32w(0xA4, 0xF813, 0x2C08),
        mem(true, B8, false, 2, imm(3, 8, false, true, false))
    ); // ldrb r2, [r3, #-8]
    assert_eq!(
        t32w(0xA8, 0xF855, 0x4F04),
        mem(true, B32, false, 4, imm(5, 4, true, true, true))
    ); // ldr r4, [r5, #4]!
    assert_eq!(
        t32w(0xAC, 0xF847, 0x690C),
        mem(false, B32, false, 6, imm(7, 12, false, false, true))
    ); // str r6, [r7], #-12
    assert_eq!(
        t32w(0xB0, 0xF939, 0x802A),
        mem(true, B16, true, 8, at(9, reg_off(10, 2), true, true, false))
    ); // ldrsh.w r8, [r9, r10, lsl #2]
    assert_eq!(
        t32w(0xB4, 0xF85F, 0xB010),
        mem(true, B32, false, 11, imm(15, 16, false, true, false))
    ); // ldr.w r11, [pc, #-16]
    assert_eq!(
        t32w(0xB8, 0xF85D, 0xFB04),
        mem(true, B32, false, 15, imm(13, 4, true, false, true))
    ); // ldr pc, [sp], #4
    assert_eq!(t32w(0xBC, 0xF890, 0xF040), Op::Hint(Hint::Preload)); // pld [r0, #64]
    let dual = |load, rt, rt2, addr| Op::MemDual {
        load,
        rt: r(rt),
        rt2: r(rt2),
        addr,
    };
    assert_eq!(
        t32w(0xC0, 0xE962, 0x0102),
        dual(false, 0, 1, imm(2, 8, false, true, true))
    ); // strd r0, r1, [r2, #-8]!
    assert_eq!(
        t32w(0xC4, 0xE9D4, 0x2300),
        dual(true, 2, 3, imm(4, 0, true, true, false))
    ); // ldrd r2, r3, [r4]
    use BlockMode::*;
    assert_eq!(
        t32w(0xE8, 0xE92D, 0x4FF0),
        multi(false, 13, 0x4FF0, Db, true)
    ); // push.w {r4-r11, lr}
    assert_eq!(
        t32w(0xEC, 0xE8BD, 0x8FF0),
        multi(true, 13, 0x8FF0, Ia, true)
    ); // pop.w {r4-r11, pc}
    assert_eq!(t32w(0xF0, 0xE910, 0x0006), multi(true, 0, 0b110, Db, false)); // ldmdb r0, {r1, r2}
    assert_eq!(t32w(0xF4, 0xE8A1, 0x0005), multi(false, 1, 0b101, Ia, true)); // stm.w r1!, {r0, r2}
    // edited row: LDM may not load both LR and PC
    assert_eq!(t32w(0xEC, 0xE8BD, 0xC000), Op::Unpredictable); // pop.w {lr, pc}
    // edited row, from the one above: the 32-bit STM with writeback and Rn listed is UNPREDICTABLE (LLVM refuses
    // to assemble it)
    assert_eq!(t32w(0xF4, 0xE8A1, 0x0003), Op::Unpredictable); // stm.w r1!, {r0, r1}
}

#[test]
fn t32_exclusives_and_table_branches() {
    use MemSize::*;
    let ldrex = |size, rt, rt2: Option<u32>, rn, acquire| Op::LoadExcl {
        size,
        rt: r(rt),
        rt2: rt2.map(r),
        rn: r(rn),
        offset: 0,
        acquire,
    };
    let strex = |size, rd, rt, rt2: Option<u32>, rn, release| Op::StoreExcl {
        size,
        rd: r(rd),
        rt: r(rt),
        rt2: rt2.map(r),
        rn: r(rn),
        offset: 0,
        release,
    };
    assert_eq!(t32w(0xC8, 0xE851, 0x0F00), ldrex(B32, 0, None, 1, false)); // ldrex r0, [r1]
    assert_eq!(t32w(0xCC, 0xE844, 0x3200), strex(B32, 2, 3, None, 4, false)); // strex r2, r3, [r4]
    assert_eq!(t32w(0xD0, 0xE8D6, 0x5F4F), ldrex(B8, 5, None, 6, false)); // ldrexb r5, [r6]
    assert_eq!(
        t32w(0xD4, 0xE8CA, 0x8977),
        strex(B64, 7, 8, Some(9), 10, false)
    ); // strexd r7, r8, r9, [r10]
    let lda = Op::LoadAcq {
        size: B32,
        rt: r(0),
        rn: r(1),
    };
    assert_eq!(t32w(0xD8, 0xE8D1, 0x0FAF), lda); // lda r0, [r1]
    assert_eq!(t32w(0xDC, 0xE8C4, 0x3FE2), strex(B32, 2, 3, None, 4, true)); // stlex r2, r3, [r4]
    let tb = |rn, rm, half| Op::TableBranch {
        rn: r(rn),
        rm: r(rm),
        half,
    };
    assert_eq!(t32w(0xE0, 0xE8D0, 0xF001), tb(0, 1, false)); // tbb [r0, r1]
    assert_eq!(t32w(0xE4, 0xE8DF, 0xF012), tb(15, 2, true)); // tbh [pc, r2, lsl #1]
    // edited rows
    assert_eq!(
        t32w(0xC8, 0xE851, 0x0F01),
        Op::LoadExcl {
            size: B32,
            rt: r(0),
            rt2: None,
            rn: r(1),
            offset: 4,
            acquire: false,
        }
    ); // ldrex r0, [r1, #4]
    assert_eq!(t32w(0xC8, 0xE85F, 0x0F00), Op::Unpredictable); // ldrex r0, [pc]
}

#[test]
fn t32_32bit_multiply_divide_and_bits() {
    let ext = Op::Extend {
        rd: r(6),
        rn: Some(r(7)),
        rm: r(8),
        rotate: 8,
        signed: true,
        size: MemSize::B16,
        dual: false,
    };
    assert_eq!(t32w(0xFC, 0xFA07, 0xF698), ext); // sxtah r6, r7, r8, ror #8
    let uxtb = Op::Extend {
        rd: r(9),
        rn: None,
        rm: r(10),
        rotate: 0,
        signed: false,
        size: MemSize::B8,
        dual: false,
    };
    assert_eq!(t32w(0x100, 0xFA5F, 0xF98A), uxtb); // uxtb.w r9, r10
    assert_eq!(t32w(0x104, 0xFA91, 0xF081), Op::Rev { rd: r(0), rm: r(1) }); // rev.w r0, r1
    assert_eq!(t32w(0x108, 0xFA93, 0xF2A3), Op::Rbit { rd: r(2), rm: r(3) }); // rbit r2, r3
    assert_eq!(t32w(0x10C, 0xFAB5, 0xF485), Op::Clz { rd: r(4), rm: r(5) }); // clz r4, r5
    let mul = |rd, rn, rm, ra: Option<u32>, sub| Op::Mul {
        rd: r(rd),
        rn: r(rn),
        rm: r(rm),
        ra: ra.map(r),
        sub,
        s: false,
    };
    assert_eq!(t32w(0x110, 0xFB07, 0xF608), mul(6, 7, 8, None, false)); // mul r6, r7, r8
    assert_eq!(t32w(0x114, 0xFB01, 0x3002), mul(0, 1, 2, Some(3), false)); // mla r0, r1, r2, r3
    assert_eq!(t32w(0x118, 0xFB05, 0x7416), mul(4, 5, 6, Some(7), true)); // mls r4, r5, r6, r7
    let long = |rdlo, rdhi, rn, rm, signed, accumulate| Op::MulLong {
        rdlo: r(rdlo),
        rdhi: r(rdhi),
        rn: r(rn),
        rm: r(rm),
        signed,
        accumulate,
        s: false,
    };
    assert_eq!(t32w(0x11C, 0xFB82, 0x0103), long(0, 1, 2, 3, true, false)); // smull r0, r1, r2, r3
    assert_eq!(t32w(0x120, 0xFBE6, 0x4507), long(4, 5, 6, 7, false, true)); // umlal r4, r5, r6, r7
    let div = |rd, rn, rm, signed| Op::Div {
        rd: r(rd),
        rn: r(rn),
        rm: r(rm),
        signed,
    };
    assert_eq!(t32w(0x124, 0xFB99, 0xF8FA), div(8, 9, 10, true)); // sdiv r8, r9, r10
    assert_eq!(t32w(0x128, 0xFBBC, 0xFBFE), div(11, 12, 14, false)); // udiv r11, r12, lr
    // edited row: REV encodes Rm twice, and the two must agree
    assert_eq!(t32w(0x104, 0xFA92, 0xF081), Op::Unpredictable); // rev.w r0, r1 with the first Rm = r2
}

#[test]
fn literal_base_is_word_aligned_in_t32() {
    let at_0x36 = decode_t32(0xA006, 0, 0x36, ItState::NONE); // adr r0, … at 0x36
    assert_eq!((at_0x36.pc_read(), at_0x36.literal_base()), (0x3A, 0x38));
    let a32 = decode_a32(0xE59F_0000, 0x104); // ldr r0, [pc] (edited from ldr r0, [r0], rn = PC)
    assert_eq!(a32.literal_base(), a32.pc_read());
}

#[test]
fn t32_armv8_sp_and_mls_ra_pc() {
    assert_eq!(
        decode_t32(0xF240, 0x0D04, 0, ItState::NONE).op,
        Op::MovImm16 {
            rd: Reg::SP,
            imm16: 4,
            top: false,
        }
    ); // movw sp, #4
    assert_eq!(
        decode_t32(0xE8D1, 0xDFAF, 0, ItState::NONE).op,
        Op::LoadAcq {
            size: MemSize::B32,
            rt: Reg::SP,
            rn: r(1),
        }
    ); // lda sp, [r1]
    assert_eq!(
        decode_t32(0xFB01, 0xD012, 0, ItState::NONE).op,
        Op::Mul {
            rd: r(0),
            rn: r(1),
            rm: r(2),
            ra: Some(Reg::SP),
            sub: true,
            s: false,
        }
    ); // mls r0, r1, r2, sp
    assert_eq!(
        decode_t32(0xF001, 0x0D0F, 0, ItState::NONE).op,
        dp(DpOp::And, false, 13, 1, Operand2::ImmT32 { imm12: 0x00F })
    ); // and sp, r1, #0xf
    assert_eq!(
        decode_t32(0xF3EF, 0x8D00, 0, ItState::NONE).op,
        Op::Mrs { rd: Reg::SP }
    ); // mrs sp, apsr
    assert_eq!(
        decode_t32(0xE890, 0x2002, 0, ItState::NONE).op,
        Op::Unpredictable
    ); // ldmia.w r0, {r1, sp}: ARMv8-A still forbids SP in register list
    assert_eq!(
        decode_t32(0xFB01, 0xF012, 0, ItState::NONE).op,
        Op::Unpredictable
    ); // mls r0, r1, r2, pc
}

#[test]
fn t32_decodes_every_first_halfword_without_panicking() {
    // every 16-bit encoding, and every 32-bit first halfword against a spread of second halfwords
    let hw1s: Vec<u16> = (0..=0xFFFFu32)
        .step_by(0x0FED)
        .map(|v| v as u16)
        .chain([0, 0xFFFF, 0x8000, 0xF000])
        .collect();
    for it in [ItState::NONE, ItState(0x04), ItState(0x08)] {
        for hw0 in 0..=0xFFFFu16 {
            if is_32bit(hw0) {
                for &hw1 in &hw1s {
                    assert_eq!(decode_t32(hw0, hw1, 0x1000, it).width(), 4);
                }
            } else {
                assert_eq!(decode_t32(hw0, 0, 0x1000, it).width(), 2);
            }
        }
    }
}

// VFP. The A32 and T32 builds of the same source give the same words (the T32 word is `hw0 << 16 | hw1`), except where
// a row says otherwise, so `vfp_both` checks each word in both sets.
fn vfp_both(addr: u32, word: u32, want: Op) {
    assert_eq!(a32(addr, word), want, "A32 {word:#010X}");
    let t = t32(addr, (word >> 16) as u16, word as u16, ItState::NONE).0;
    assert_eq!(t, want, "T32 {word:#010X}");
}

fn fa(op: FpOp3, size: FpSize, d: u8, n: u8, m: u8) -> Op {
    Op::FpArith { op, size, d, n, m }
}

#[test]
fn vfp_arithmetic() {
    use FpOp3::*;
    use FpSize::*;
    vfp_both(0x000, 0xEE00_0A81, fa(Mla, F32, 0, 1, 2)); // vmla.f32 s0, s1, s2
    vfp_both(0x004, 0xEE01_0B42, fa(Mls, F64, 0, 1, 2)); // vmls.f64 d0, d1, d2
    vfp_both(0x008, 0xEE52_1A22, fa(Nmls, F32, 3, 4, 5)); // vnmls.f32 s3, s4, s5
    vfp_both(0x00C, 0xEE51_0BEF, fa(Nmla, F64, 16, 17, 31)); // vnmla.f64 d16, d17, d31
    vfp_both(0x010, 0xEE23_3A84, fa(Mul, F32, 6, 7, 8)); // vmul.f32 s6, s7, s8
    vfp_both(0x014, 0xEE24_3B45, fa(Nmul, F64, 3, 4, 5)); // vnmul.f64 d3, d4, d5
    vfp_both(0x018, 0xEE7F_FA2E, fa(Add, F32, 31, 30, 29)); // vadd.f32 s31, s30, s29
    vfp_both(0x01C, 0xEE37_6B48, fa(Sub, F64, 6, 7, 8)); // vsub.f64 d6, d7, d8
    vfp_both(0x020, 0xEEC5_4A25, fa(Div, F32, 9, 10, 11)); // vdiv.f32 s9, s10, s11
    vfp_both(0x024, 0xEE90_0A81, fa(Fnms, F32, 0, 1, 2)); // vfnms.f32 s0, s1, s2
    vfp_both(0x028, 0xEE91_0B42, fa(Fnma, F64, 0, 1, 2)); // vfnma.f64 d0, d1, d2
    vfp_both(0x02C, 0xEEE2_1A22, fa(Fma, F32, 3, 4, 5)); // vfma.f32 s3, s4, s5
    vfp_both(0x030, 0xEEA4_3B45, fa(Fms, F64, 3, 4, 5)); // vfms.f64 d3, d4, d5
    vfp_both(0x100, 0xFE80_0A81, fa(MaxNm, F32, 0, 1, 2)); // vmaxnm.f32 s0, s1, s2
    vfp_both(0x104, 0xFE81_0B42, fa(MinNm, F64, 0, 1, 2)); // vminnm.f64 d0, d1, d2
    let imm = |size, d, imm8| Op::FpMovImm { size, d, imm8 };
    vfp_both(0x034, 0xEEB7_0A00, imm(F32, 0, 0x70)); // vmov.f32 s0, #1.0
    vfp_both(0x038, 0xEEBE_1B00, imm(F64, 1, 0xE0)); // vmov.f64 d1, #-0.5
    assert_eq!(vfp_expand_imm(0x70, F32), u64::from(1.0f32.to_bits()));
    assert_eq!(vfp_expand_imm(0xE0, F64), (-0.5f64).to_bits());
    let un = |op, size, d, m| Op::FpUnary { op, size, d, m };
    vfp_both(0x03C, 0xEEF0_0A41, un(FpOp2::Mov, F32, 1, 2)); // vmov.f32 s1, s2
    vfp_both(0x040, 0xEEB0_2BC3, un(FpOp2::Abs, F64, 2, 3)); // vabs.f64 d2, d3
    vfp_both(0x044, 0xEEB1_2A62, un(FpOp2::Neg, F32, 4, 5)); // vneg.f32 s4, s5
    vfp_both(0x048, 0xEEB1_4BC5, un(FpOp2::Sqrt, F64, 4, 5)); // vsqrt.f64 d4, d5
    let cmp = |size, d, m, signalling| Op::FpCmp {
        size,
        d,
        m,
        signalling,
    };
    vfp_both(0x058, 0xEEB4_0A60, cmp(F32, 0, Some(1), false)); // vcmp.f32 s0, s1
    vfp_both(0x05C, 0xEEB4_0BC1, cmp(F64, 0, Some(1), true)); // vcmpe.f64 d0, d1
    vfp_both(0x060, 0xEEB5_1A40, cmp(F32, 2, None, false)); // vcmp.f32 s2, #0
    vfp_both(0x064, 0xEEB5_3BC0, cmp(F64, 3, None, true)); // vcmpe.f64 d3, #0
    let sel = |cond, size, d, n, m| Op::FpSel {
        cond,
        size,
        d,
        n,
        m,
    };
    vfp_both(0x0F0, 0xFE00_0A81, sel(Cond::Eq, F32, 0, 1, 2)); // vseleq.f32 s0, s1, s2
    vfp_both(0x0F4, 0xFE31_0B02, sel(Cond::Gt, F64, 0, 1, 2)); // vselgt.f64 d0, d1, d2
    vfp_both(0x0F8, 0xFE52_1A22, sel(Cond::Vs, F32, 3, 4, 5)); // vselvs.f32 s3, s4, s5
    vfp_both(0x0FC, 0xFE24_3B05, sel(Cond::Ge, F64, 3, 4, 5)); // vselge.f64 d3, d4, d5
}

#[test]
fn vfp_rounding_and_conversions() {
    use FpRounding::*;
    use FpSize::*;
    let rint = |size, d, m, rounding, exact| Op::FpRound {
        size,
        d,
        m,
        rounding,
        exact,
    };
    vfp_both(0x068, 0xEEB6_0A60, rint(F32, 0, 1, Fpscr, false)); // vrintr.f32 s0, s1
    vfp_both(0x06C, 0xEEB6_0BC1, rint(F64, 0, 1, Zero, false)); // vrintz.f64 d0, d1
    vfp_both(0x070, 0xEEB7_1A61, rint(F32, 2, 3, Fpscr, true)); // vrintx.f32 s2, s3
    vfp_both(0x108, 0xFEB8_0A60, rint(F32, 0, 1, TiesAway, false)); // vrinta.f32 s0, s1
    vfp_both(0x10C, 0xFEB9_0B41, rint(F64, 0, 1, TiesEven, false)); // vrintn.f64 d0, d1
    vfp_both(0x110, 0xFEBA_1A61, rint(F32, 2, 3, PlusInf, false)); // vrintp.f32 s2, s3
    vfp_both(0x114, 0xFEBB_2B43, rint(F64, 2, 3, MinusInf, false)); // vrintm.f64 d2, d3
    let half = |to_half, top, other, d, m| Op::FpHalf {
        to_half,
        top,
        other,
        d,
        m,
    };
    vfp_both(0x04C, 0xEEB2_0A60, half(false, false, F32, 0, 1)); // vcvtb.f32.f16 s0, s1
    vfp_both(0x050, 0xEEB3_1AE1, half(true, true, F32, 2, 3)); // vcvtt.f16.f32 s2, s3
    vfp_both(0x054, 0xEEB2_0B60, half(false, false, F64, 0, 1)); // vcvtb.f64.f16 d0, s1
    vfp_both(
        0x074,
        0xEEB7_2AC2,
        Op::FpCvt {
            to: F64,
            d: 2,
            m: 4,
        },
    ); // vcvt.f64.f32 d2, s4
    vfp_both(
        0x078,
        0xEEF7_2BC6,
        Op::FpCvt {
            to: F32,
            d: 5,
            m: 6,
        },
    ); // vcvt.f32.f64 s5, d6
    let from_int = |to, signed, d, m| Op::IntToFp { to, signed, d, m };
    vfp_both(0x07C, 0xEEB8_0AE0, from_int(F32, true, 0, 1)); // vcvt.f32.s32 s0, s1
    vfp_both(0x080, 0xEEB8_1B41, from_int(F64, false, 1, 2)); // vcvt.f64.u32 d1, s2
    let to_int = |from, signed, rounding, d, m| Op::FpToInt {
        from,
        signed,
        rounding,
        d,
        m,
    };
    vfp_both(0x084, 0xEEFD_1AC2, to_int(F32, true, Zero, 3, 4)); // vcvt.s32.f32 s3, s4
    vfp_both(0x088, 0xEEFC_2B46, to_int(F64, false, Fpscr, 5, 6)); // vcvtr.u32.f64 s5, d6
    vfp_both(0x118, 0xFEBC_0AE0, to_int(F32, true, TiesAway, 0, 1)); // vcvta.s32.f32 s0, s1
    vfp_both(0x11C, 0xFEBD_1B43, to_int(F64, false, TiesEven, 2, 3)); // vcvtn.u32.f64 s2, d3
    vfp_both(0x120, 0xFEBE_2BC5, to_int(F64, true, PlusInf, 4, 5)); // vcvtp.s32.f64 s4, d5
    vfp_both(0x124, 0xFEBF_3A63, to_int(F32, false, MinusInf, 6, 7)); // vcvtm.u32.f32 s6, s7
    let fixed = |size, to_fixed, signed, bits, frac, d| Op::FpFixed {
        size,
        to_fixed,
        signed,
        bits,
        frac,
        d,
    };
    vfp_both(0x08C, 0xEEBA_0A46, fixed(F32, false, true, 16, 4, 0)); // vcvt.f32.s16 s0, s0, #4
    vfp_both(0x090, 0xEEBF_1BC6, fixed(F64, true, false, 32, 20, 1)); // vcvt.u32.f64 d1, d1, #20
    vfp_both(0x094, 0xEEBA_2BEF, fixed(F64, false, true, 32, 1, 2)); // vcvt.f64.s32 d2, d2, #1
}

#[test]
fn vfp_transfers() {
    let core = |to_core, rt, sn| Op::FpMovCore {
        to_core,
        rt: r(rt),
        sn,
    };
    vfp_both(0x098, 0xEE00_1A10, core(false, 1, 0)); // vmov s0, r1
    vfp_both(0x09C, 0xEE11_2A90, core(true, 2, 3)); // vmov r2, s3
    let lane = |to_core, rt, dn, lane| Op::MovLane {
        to_core,
        rt: r(rt),
        dn,
        size: 32,
        lane,
        signed: false,
    };
    vfp_both(0x0A0, 0xEE20_4B10, lane(false, 4, 0, 1)); // vmov.32 d0[1], r4
    vfp_both(0x0A4, 0xEE11_5B90, lane(true, 5, 17, 0)); // vmov.32 r5, d17[0]
    let pair = |to_core, rt, rt2, m, double| Op::FpMovCore2 {
        to_core,
        rt: r(rt),
        rt2: r(rt2),
        m,
        double,
    };
    vfp_both(0x0A8, 0xEC51_0B12, pair(true, 0, 1, 2, true)); // vmov r0, r1, d2
    vfp_both(0x0AC, 0xEC43_2B13, pair(false, 2, 3, 3, true)); // vmov d3, r2, r3
    vfp_both(0x0B0, 0xEC47_6A12, pair(false, 6, 7, 4, false)); // vmov s4, s5, r6, r7
    vfp_both(0x0B4, 0xEC59_8A1F, pair(true, 8, 9, 30, false)); // vmov r8, r9, s30, s31
    vfp_both(
        0x0B8,
        0xEEF1_0A10,
        Op::Vmrs {
            reg: 1,
            rt: Some(r(0)),
        },
    ); // vmrs r0, fpscr
    vfp_both(0x0BC, 0xEEF1_FA10, Op::Vmrs { reg: 1, rt: None }); // vmrs APSR_nzcv, fpscr
    vfp_both(0x0C0, 0xEEE1_1A10, Op::Vmsr { reg: 1, rt: r(1) }); // vmsr fpscr, r1
}

#[test]
fn vfp_loads_and_stores() {
    use FpSize::*;
    let fm = |load, size, d, rn, off, add| Op::FpMem {
        load,
        size,
        d,
        addr: at(rn, MemOffset::Imm(off), add, true, false),
    };
    vfp_both(0x0C4, 0xED91_0A01, fm(true, F32, 0, 1, 4, true)); // vldr s0, [r1, #4]
    vfp_both(0x0C8, 0xED12_1BFF, fm(true, F64, 1, 2, 1020, false)); // vldr d1, [r2, #-1020]
    vfp_both(0x0CC, 0xED8D_1A00, fm(false, F32, 2, 13, 0, true)); // vstr s2, [sp]
    vfp_both(0x0D0, 0xEDC3_0B02, fm(false, F64, 16, 3, 8, true)); // vstr d16, [r3, #8]
    vfp_both(0x0D4, 0xED9F_4B04, fm(true, F64, 4, 15, 16, true)); // vldr d4, [pc, #16]
    let multi_x = |load, size, d, count, rn, mode, wback, extra_word| Op::FpMemMulti {
        load,
        size,
        d,
        count,
        rn: r(rn),
        mode,
        wback,
        extra_word,
    };
    let multi = |load, size, d, count, rn, mode, wback| {
        multi_x(load, size, d, count, rn, mode, wback, false)
    };
    use BlockMode::*;
    vfp_both(0x0D8, 0xEC90_0A04, multi(true, F32, 0, 4, 0, Ia, false)); // vldmia r0, {s0-s3}
    vfp_both(0x0DC, 0xECB1_0B20, multi(true, F64, 0, 16, 1, Ia, true)); // vldmia r1!, {d0-d15}
    vfp_both(0x0E0, 0xED62_0B04, multi(false, F64, 16, 2, 2, Db, true)); // vstmdb r2!, {d16-d17}
    vfp_both(0x0E4, 0xED2D_8B10, multi(false, F64, 8, 8, 13, Db, true)); // vpush {d8-d15}
    vfp_both(0x0E8, 0xECBD_8A10, multi(true, F32, 16, 16, 13, Ia, true)); // vpop {s16-s31}
    vfp_both(0x0EC, 0xECC4_2A01, multi(false, F32, 5, 1, 4, Ia, false)); // vstmia r4, {s5}
    vfp_both(0x12C, 0xEC90_0B04, multi(true, F64, 0, 2, 0, Ia, false)); // vldmia r0, {d0, d1}
    // FLDMX, FSTMX: an odd imm8 moves imm8 / 2 D registers and the base by imm8 * 4
    vfp_both(
        0x130,
        0xEC90_0B05,
        multi_x(true, F64, 0, 2, 0, Ia, false, true),
    ); // fldmiax r0, {d0-d1}
    vfp_both(
        0x134,
        0xED22_0B05,
        multi_x(false, F64, 0, 2, 2, Db, true, true),
    ); // fstmdbx r2!, {d0-d1}
    vfp_both(
        0x138,
        0xED2D_8B11,
        multi_x(false, F64, 8, 8, 13, Db, true, true),
    ); // fstmdbx sp!, {d8-d15}
}

#[test]
fn vfp_conditions_and_edge_cases() {
    use FpSize::*;
    // A32 `vaddne.f32 s0, s1, s2` is 0x1E300A81; T32 is `it ne` then 0xEE30 0x0A81. Both take NE.
    let add = fa(FpOp3::Add, F32, 0, 1, 2);
    assert_eq!(decode_a32(0x1E30_0A81, 0x128).cond, Cond::Ne);
    assert_eq!(a32(0x128, 0x1E30_0A81), add);
    assert_eq!(
        t32(0x12A, 0xEE30, 0x0A81, ItState(0x18)),
        (add, Cond::Ne, 4)
    );
    // edited rows, each from an assembled word above
    // vmrs r0, fpexc: carries sysreg 8 so the EL0 check runs only when the predicate passes
    vfp_both(
        0,
        0xEEF8_0A10,
        Op::Vmrs {
            reg: 8,
            rt: Some(r(0)),
        },
    );
    let vmrseq_fpexc = decode_a32(0x0EF8_0A10, 0);
    assert_eq!(vmrseq_fpexc.cond, Cond::Eq);
    assert_eq!(
        vmrseq_fpexc.op,
        Op::Vmrs {
            reg: 8,
            rt: Some(r(0)),
        }
    );
    vfp_both(0, 0xEEF8_FA10, Op::Unpredictable); // vmrs pc, fpexc
    let vmsreq_fpexc = decode_a32(0x0EE8_0A10, 0);
    assert_eq!(vmsreq_fpexc.cond, Cond::Eq);
    assert_eq!(vmsreq_fpexc.op, Op::Vmsr { reg: 8, rt: r(0) });
    vfp_both(
        0,
        0xEEF1_DA10,
        Op::Vmrs {
            reg: 1,
            rt: Some(Reg::SP),
        },
    ); // vmrs sp, fpscr (ARMv8-A allows SP)
    vfp_both(0, 0xEEE1_FA10, Op::Unpredictable); // vmsr fpscr, pc
    // Arm DDI 0597, VMRS and VMSR register allocation.
    for sel in 0..16u32 {
        let vmrs = 0xEEF0_0A10 | (sel << 16);
        let vmsr = 0xEEE0_0A10 | (sel << 16);
        if !matches!(sel, 0 | 1 | 5..=8) {
            vfp_both(0, vmrs, Op::Unpredictable);
        } else {
            vfp_both(
                0,
                vmrs,
                Op::Vmrs {
                    reg: sel as u8,
                    rt: Some(r(0)),
                },
            );
        }
        if !matches!(sel, 0 | 1 | 8) {
            vfp_both(0, vmsr, Op::Unpredictable);
        } else {
            vfp_both(
                0,
                vmsr,
                Op::Vmsr {
                    reg: sel as u8,
                    rt: r(0),
                },
            );
        }
    }
    vfp_both(0, 0xEC50_0B12, Op::Unpredictable); // vmov r0, r0, d2: the same register twice
    vfp_both(0, 0xEC90_0B22, Op::Unpredictable); // vldmia r0, {d0-d16}: 17 registers
    vfp_both(0, 0xEE80_0AC1, Op::Undefined); // vdiv with bit 6 set: unallocated
    vfp_both(0, 0xEEBA_0A6F, Op::Unpredictable); // vcvt.f32.s16 with 31 fraction bits
    // T32 allows SP as a core register in ARMv8-A, and still rejects PC as a VSTR base
    let sp_move = Op::FpMovCore {
        to_core: false,
        rt: Reg::SP,
        sn: 0,
    };
    assert_eq!(a32(0, 0xEE00_DA10), sp_move); // vmov s0, sp
    assert_eq!(t32(0, 0xEE00, 0xDA10, ItState::NONE).0, sp_move);
    let pc_store = Op::FpMem {
        load: false,
        size: F32,
        d: 0,
        addr: at(15, MemOffset::Imm(0), true, true, false),
    };
    assert_eq!(a32(0, 0xED8F_0A00), pc_store); // vstr s0, [pc]
    assert_eq!(t32(0, 0xED8F, 0x0A00, ItState::NONE).0, Op::Unpredictable);
    // the ARMv8 forms with condition 1111 are UNPREDICTABLE inside an IT block
    assert_eq!(t32(0, 0xFE00, 0x0A81, ItState(0x08)).0, Op::Unpredictable); // vseleq.f32 s0, s1, s2
}

#[test]
fn a32_decodes_a_spread_of_words_without_panicking() {
    // every value of bits 31:20 and of bits 11:4 (the coprocessor number and the opcode bits), against a spread of
    // register fields
    for top in 0..0x1000u32 {
        for mid in 0..0x100u32 {
            // (bits 19:12, bits 3:0)
            for (regs, rm) in [(0x00u32, 0x0u32), (0xFF, 0xF), (0x5A, 0x5), (0xA5, 0xA)] {
                let word = (top << 20) | (regs << 12) | (mid << 4) | rm;
                assert_eq!(decode_a32(word, 0x1000).raw, word);
            }
        }
    }
}

/// Equal operands leave the destination UNKNOWN but the instruction still retires.
#[test]
fn neon_permutes_of_one_register_retire() {
    let none = ItState::NONE;
    for word in [
        0xF3FA_A16A, // vuzp.32 q13, q13
        0xF3B2_3183, // vzip.8 d3, d3
        0xF3B6_1081, // vtrn.16 d1, d1
    ] {
        assert!(
            matches!(a32(0x1000, word), Op::VMisc { .. }),
            "{word:#010x}"
        );
    }
    // vuzp.32 q13, q13 in T32
    assert!(matches!(
        t32(0x1000, 0xFFFA, 0xA16A, none).0,
        Op::VMisc { .. }
    ));
    for word in [
        0xF3BA_0142, // vuzp.32 q0, q1
        0xF3B6_1082, // vtrn.16 d1, d2
    ] {
        assert!(
            matches!(a32(0x1000, word), Op::VMisc { .. }),
            "{word:#010x}"
        );
    }
}

/// The Advanced SIMD instructions ARMv8 added are UNPREDICTABLE inside a T32 IT block, whatever the condition. On
/// device, inside an IT block, a Cortex-A710 raised UNDEFINED for `VMAXNM` (true and false conditions), `VCVTA`,
/// `VMULL.P64` and `VRINTA` and a Cortex-A510 ran them; both ran `VMAXNM`, `VCVTA` and `VMULL.P64` outside an IT
/// block, and both ran `vadd.f32` inside one.
#[test]
fn t32_armv8_neon_in_an_it_block_is_unpredictable() {
    // after `it eq`
    let in_it = next_it_state(&decode_t32(0xBF08, 0, 0x0A, ItState::NONE), ItState::NONE);
    let added: [(u16, u16); 7] = [
        (0xFF01, 0x0F12), // vmaxnm.f32 d0, d1, d2
        (0xFF22, 0x0F54), // vminnm.f32 q0, q1, q2
        (0xFFBB, 0x70AE), // vcvta.u32.f32 d7, d30
        (0xFFBA, 0x05C2), // vrintz.f32 q0, q1
        (0xEFEA, 0x4E0A), // vmull.p64 q10, d10, d10
        (0xFFB0, 0x0302), // aese.8 q0, q1
        (0xEF02, 0x0C44), // sha1c.32 q0, q1, q2
    ];
    for (hw0, hw1) in added {
        assert_eq!(
            t32(0x0C, hw0, hw1, in_it).0,
            Op::Unpredictable,
            "{hw0:#06x} {hw1:#06x}"
        );
    }
    for (hw0, hw1) in &added {
        assert_ne!(
            t32(0x0C, *hw0, *hw1, ItState::NONE).0,
            Op::Unpredictable,
            "{hw0:#06x} {hw1:#06x}"
        );
    }
    // ARMv7 forms stay conditional inside the block
    for (hw0, hw1) in [
        (0xFFFA, 0xA16A), // vuzp.32 q13, q13
        (0xEF01, 0x0D02), // vadd.f32 d0, d1, d2
        (0xFFBB, 0x0701), // vcvt.s32.f32 d0, d1 (toward zero)
        (0xEFCA, 0x4E0B), // vmull.p8 q10, d10, d11
    ] {
        let (op, cond, _) = t32(0x0C, hw0, hw1, in_it);
        assert_ne!(op, Op::Unpredictable, "{hw0:#06x} {hw1:#06x}");
        assert_eq!(cond, Cond::Eq);
    }
}
