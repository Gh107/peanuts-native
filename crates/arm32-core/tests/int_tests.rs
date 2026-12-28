// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Decoder tests for the saturating, parallel, packing, multiply, unprivileged and system-level integer forms.
// `int_vectors.txt` holds words made by LLVM's assembler, with LLVM's disassembly of each. Every word is decoded,
// printed back in LLVM's syntax by `show`, and compared with that text. The forms that print as nothing (`CPS`,
// `MSR CPSR`) are checked against an expected `Op` instead.

use arm32_core::decode::t32::is_32bit;
use arm32_core::decode::{
    Addressing, Hint, MemOffset, MemSize, MsrMask, MsrSrc, Op, ParKind, ParOp, QOp,
};
use arm32_core::{ItState, Reg, ShiftKind, decode_a32, decode_t32};

const VECTORS: &str = include_str!("int_vectors.txt");

fn r(n: u32) -> Reg {
    Reg::from_bits(n)
}

fn reg(r: Reg) -> String {
    match r.index() {
        13 => "sp".into(),
        14 => "lr".into(),
        15 => "pc".into(),
        n => format!("r{n}"),
    }
}

fn regs(list: &[Reg]) -> String {
    list.iter().map(|&r| reg(r)).collect::<Vec<_>>().join(", ")
}

fn half(top: bool) -> char {
    if top { 't' } else { 'b' }
}

fn shift_name(kind: ShiftKind) -> &'static str {
    match kind {
        ShiftKind::Lsl => "lsl",
        ShiftKind::Lsr => "lsr",
        ShiftKind::Asr => "asr",
        ShiftKind::Ror => "ror",
    }
}

/// The amount `DecodeImmShift` gives: `LSR #0` and `ASR #0` mean 32.
fn amount(kind: ShiftKind, imm5: u8) -> u32 {
    match (kind, imm5) {
        (ShiftKind::Lsr | ShiftKind::Asr, 0) => 32,
        (_, n) => u32::from(n),
    }
}

/// LLVM's text for a single load or store, written without the `T` of the unprivileged forms.
fn show_mem(load: bool, size: MemSize, signed: bool, rt: Reg, addr: Addressing) -> String {
    let suffix = match (size, signed) {
        (MemSize::B8, false) => "b",
        (MemSize::B8, true) => "sb",
        (MemSize::B16, false) => "h",
        (MemSize::B16, true) => "sh",
        _ => "",
    };
    let name = format!("{}{suffix}", if load { "ldr" } else { "str" });
    let sign = if addr.add { "" } else { "-" };
    let offset = match addr.offset {
        MemOffset::Imm(0) if addr.index && addr.add && !addr.wback => String::new(),
        MemOffset::Imm(n) => format!(", #{sign}{n}"),
        MemOffset::Reg { rm, kind, imm5 } => {
            if kind == ShiftKind::Lsl && imm5 == 0 {
                format!(", {sign}{}", reg(rm))
            } else if kind == ShiftKind::Ror && imm5 == 0 {
                format!(", {sign}{}, rrx", reg(rm))
            } else {
                format!(
                    ", {sign}{}, {} #{}",
                    reg(rm),
                    shift_name(kind),
                    amount(kind, imm5)
                )
            }
        }
    };
    let base = reg(addr.rn);
    match (addr.index, addr.wback) {
        (true, false) => format!("{name} {}, [{base}{offset}]", reg(rt)),
        (true, true) => format!("{name} {}, [{base}{offset}]!", reg(rt)),
        _ => format!("{name} {}, [{base}]{offset}", reg(rt)),
    }
}

/// LLVM's text for a decoded instruction, or `None` for an [`Op`] this test does not print.
fn show(op: Op) -> Option<String> {
    Some(match op {
        Op::QArith { op, rd, rm, rn } => {
            let name = match op {
                QOp::Add => "qadd",
                QOp::Sub => "qsub",
                QOp::DAdd => "qdadd",
                QOp::DSub => "qdsub",
            };
            format!("{name} {}", regs(&[rd, rm, rn]))
        }
        Op::Parallel {
            op,
            kind,
            rd,
            rn,
            rm,
        } => {
            let prefix = match kind {
                ParKind::S => "s",
                ParKind::Q => "q",
                ParKind::Sh => "sh",
                ParKind::U => "u",
                ParKind::Uq => "uq",
                ParKind::Uh => "uh",
            };
            let name = match op {
                ParOp::Add16 => "add16",
                ParOp::Asx => "asx",
                ParOp::Sax => "sax",
                ParOp::Sub16 => "sub16",
                ParOp::Add8 => "add8",
                ParOp::Sub8 => "sub8",
            };
            format!("{prefix}{name} {}", regs(&[rd, rn, rm]))
        }
        Op::Sel { rd, rn, rm } => format!("sel {}", regs(&[rd, rn, rm])),
        Op::Usad8 {
            rd,
            rn,
            rm,
            ra: None,
        } => format!("usad8 {}", regs(&[rd, rn, rm])),
        Op::Usad8 {
            rd,
            rn,
            rm,
            ra: Some(ra),
        } => format!("usada8 {}", regs(&[rd, rn, rm, ra])),
        Op::Pkh {
            rd,
            rn,
            rm,
            top: false,
            imm5,
        } => match imm5 {
            0 => format!("pkhbt {}", regs(&[rd, rn, rm])),
            n => format!("pkhbt {}, lsl #{n}", regs(&[rd, rn, rm])),
        },
        Op::Pkh {
            rd,
            rn,
            rm,
            top: true,
            imm5,
        } => format!(
            "pkhtb {}, asr #{}",
            regs(&[rd, rn, rm]),
            amount(ShiftKind::Asr, imm5)
        ),
        Op::Sat {
            rd,
            rn,
            signed,
            bits,
            kind,
            imm5,
        } => {
            let name = if signed { "ssat" } else { "usat" };
            let shift = match (kind, imm5) {
                (ShiftKind::Lsl, 0) => String::new(),
                (kind, n) => format!(", {} #{}", shift_name(kind), amount(kind, n)),
            };
            format!("{name} {}, #{bits:#x}, {}{shift}", reg(rd), reg(rn))
        }
        Op::Sat16 {
            rd,
            rn,
            signed,
            bits,
        } => {
            let name = if signed { "ssat16" } else { "usat16" };
            format!("{name} {}, #{bits:#x}, {}", reg(rd), reg(rn))
        }
        Op::MulHalf {
            rd,
            rn,
            rm,
            ra,
            n_top,
            m_top,
        } => match ra {
            None => format!("smul{}{} {}", half(n_top), half(m_top), regs(&[rd, rn, rm])),
            Some(ra) => format!(
                "smla{}{} {}",
                half(n_top),
                half(m_top),
                regs(&[rd, rn, rm, ra])
            ),
        },
        Op::MulWord {
            rd,
            rn,
            rm,
            ra,
            m_top,
        } => match ra {
            None => format!("smulw{} {}", half(m_top), regs(&[rd, rn, rm])),
            Some(ra) => format!("smlaw{} {}", half(m_top), regs(&[rd, rn, rm, ra])),
        },
        Op::MulHalfLong {
            rdlo,
            rdhi,
            rn,
            rm,
            n_top,
            m_top,
        } => format!(
            "smlal{}{} {}",
            half(n_top),
            half(m_top),
            regs(&[rdlo, rdhi, rn, rm])
        ),
        Op::MulDual {
            rd,
            rn,
            rm,
            ra,
            sub,
            swap,
        } => {
            let x = if swap { "x" } else { "" };
            match (ra, sub) {
                (None, false) => format!("smuad{x} {}", regs(&[rd, rn, rm])),
                (None, true) => format!("smusd{x} {}", regs(&[rd, rn, rm])),
                (Some(ra), false) => format!("smlad{x} {}", regs(&[rd, rn, rm, ra])),
                (Some(ra), true) => format!("smlsd{x} {}", regs(&[rd, rn, rm, ra])),
            }
        }
        Op::MulDualLong {
            rdlo,
            rdhi,
            rn,
            rm,
            sub,
            swap,
        } => {
            let name = if sub { "smlsld" } else { "smlald" };
            let x = if swap { "x" } else { "" };
            format!("{name}{x} {}", regs(&[rdlo, rdhi, rn, rm]))
        }
        Op::MulHigh {
            rd,
            rn,
            rm,
            ra,
            sub,
            round,
        } => {
            let r = if round { "r" } else { "" };
            match (ra, sub) {
                (None, _) => format!("smmul{r} {}", regs(&[rd, rn, rm])),
                (Some(ra), false) => format!("smmla{r} {}", regs(&[rd, rn, rm, ra])),
                (Some(ra), true) => format!("smmls{r} {}", regs(&[rd, rn, rm, ra])),
            }
        }
        Op::Umaal { rdlo, rdhi, rn, rm } => format!("umaal {}", regs(&[rdlo, rdhi, rn, rm])),
        Op::Mem {
            load,
            size,
            signed,
            rt,
            addr,
        } => show_mem(load, size, signed, rt, addr),
        Op::LoadExcl {
            size: MemSize::B32,
            rt,
            rn,
            offset,
            acquire: false,
            ..
        } => match offset {
            0 => format!("ldrex {}, [{}]", reg(rt), reg(rn)),
            n => format!("ldrex {}, [{}, #{n:#x}]", reg(rt), reg(rn)),
        },
        Op::StoreExcl {
            size: MemSize::B32,
            rd,
            rt,
            rn,
            offset,
            release: false,
            ..
        } => match offset {
            0 => format!("strex {}, {}, [{}]", reg(rd), reg(rt), reg(rn)),
            n => format!("strex {}, {}, [{}, #{n:#x}]", reg(rd), reg(rt), reg(rn)),
        },
        Op::Crc32 {
            size,
            castagnoli,
            rd,
            rn,
            rm,
        } => {
            let c = if castagnoli { "c" } else { "" };
            let sz = match size {
                MemSize::B8 => "b",
                MemSize::B16 => "h",
                _ => "w",
            };
            format!("crc32{c}{sz} {}", regs(&[rd, rn, rm]))
        }
        Op::BranchReg { rm, link: false } => format!("bx {}", reg(rm)),
        _ => return None,
    })
}

/// LLVM's text with the forms that decode to the same [`Op`] as another written the other way: the unprivileged
/// loads and stores without their `T` (at PL0 the access is the same), and `BXJ` as `BX` (ARMv8's trivial Jazelle).
fn normalize(text: &str) -> String {
    let (name, rest) = text.split_once(' ').unwrap_or((text, ""));
    let name = match name {
        "ldrt" | "strt" | "ldrbt" | "strbt" | "ldrht" | "strht" | "ldrsbt" | "ldrsht" => {
            &name[..name.len() - 1]
        }
        "bxj" => "bx",
        n => n,
    };
    format!("{name} {rest}")
}

fn decode(set: &str, word: &str) -> Op {
    let halves: Vec<u32> = word
        .split(' ')
        .map(|h| u32::from_str_radix(h, 16).unwrap())
        .collect();
    match (set, halves.as_slice()) {
        ("a32", [w]) => decode_a32(*w, 0x1000).op,
        ("t32", [hw0]) => {
            assert!(!is_32bit(*hw0 as u16));
            decode_t32(*hw0 as u16, 0, 0x1000, ItState::NONE).op
        }
        ("t32", [hw0, hw1]) => {
            assert!(is_32bit(*hw0 as u16));
            decode_t32(*hw0 as u16, *hw1 as u16, 0x1000, ItState::NONE).op
        }
        _ => panic!("bad vector line: {set} {word}"),
    }
}

#[test]
fn integer_vectors_decode_to_llvms_text() {
    let msr = |nzcvq, g, src| Op::Msr {
        mask: MsrMask { nzcvq, g },
        src,
    };
    let nop = Op::Hint(Hint::Other);
    // the forms with no text of their own at PL0
    let special = |text: &str| match text {
        t if t.starts_with("cps") => Some(nop),
        "msr CPSR_fc, r1" => Some(msr(true, false, MsrSrc::Reg(r(1)))),
        "msr CPSR_fsc, r2" => Some(msr(true, true, MsrSrc::Reg(r(2)))),
        "msr CPSR_c, #16" => Some(msr(false, false, MsrSrc::Imm(16))),
        _ => None,
    };
    let mut count = 0;
    let mut failures = Vec::new();
    for line in VECTORS
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
    {
        let (head, text) = line.split_once(" | ").unwrap();
        let (set, word) = head.split_once(' ').unwrap();
        let op = decode(set, word);
        count += 1;
        if let Some(want) = special(text) {
            if op != want {
                failures.push(format!("{set} {word} {text}: {op:?}, want {want:?}"));
            }
            continue;
        }
        let shown = show(op);
        if shown.as_deref() != Some(normalize(text).as_str()) {
            failures.push(format!(
                "{set} {word:<9} {text:<36} decoded as {shown:?} from {op:?}"
            ));
        }
    }
    assert_eq!(count, 245);
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn integer_unallocated_and_unpredictable() {
    use Op::{Undefined, Unknown, Unpredictable};
    // Each word is a vector from int_vectors.txt with one field changed by hand, or (marked "asm") assembled. The
    // comment is LLVM's disassembly of the word, or what the edit was where LLVM prints <unknown>.
    let a32 = [
        (0xE103_F052, Unpredictable, "qadd pc, r2, r3"),
        (0xE612_1F1F, Unpredictable, "sadd16 r1, r2, pc"),
        (0xE602_1F13, Undefined, "sadd16 r1, r2, r3 with op1 = 000"),
        (0xE612_1FB3, Undefined, "sadd16 r1, r2, r3 with op2 = 101"),
        (0xE142_2483, Unpredictable, "smlalbb r2, r2, r3, r4"),
        (0xE042_2493, Unpredictable, "umaal r2, r2, r3, r4"),
        (0xE742_2413, Unpredictable, "smlald r2, r2, r3, r4"),
        (0xE751_F3D2, Unpredictable, "smmls r1, r2, r3, pc"),
        (
            0xE711_F332,
            Undefined,
            "smuadx r1, r2, r3 with op1 = 10001 (SDIV's, with SDIV's op2 = 000 unset)",
        ),
        (0xE4B2_2004, Unpredictable, "ldrt r2, [r2], #4"),
        (0xE4BF_1004, Unpredictable, "ldrt r1, [pc], #4"),
        (0xE4B2_F004, Unpredictable, "ldrt pc, [r2], #4"),
        (0xE0F2_F0B4, Unpredictable, "ldrht pc, [r2], #4"),
        (
            0xE0E6_50D1,
            Unpredictable,
            "ldrsbt r5, [r6], #1 with L = 0: LDRD post-indexed with W = 1",
        ),
        (0xE100_0090, Undefined, "swp r0, r0, [r0] (not in ARMv8)"),
        (0xE140_0090, Undefined, "swpb r0, r0, [r0]"),
        (0xE100_0200, Unpredictable, "asm: mrs r0, r8_usr"),
        (0xE120_F200, Unpredictable, "asm: msr r8_usr, r0"),
        (0xE160_006E, Unpredictable, "eret"),
        (0xE8D0_0003, Unpredictable, "ldm r0, {r0, r1} ^"),
        (0xF8CD_0513, Unpredictable, "srsia sp, #0x13"),
        (0xF891_0A00, Unpredictable, "rfeia r1"),
        (
            0xF100_0000,
            Unpredictable,
            "cps #0x0 with M = 0: imod = 00 and no mode change",
        ),
        (0xF108_0000, Unpredictable, "cpsie none"),
        (0xF101_0200, Undefined, "setend be (arm32.md §4.3)"),
        (0xE12F_FF2F, Unpredictable, "bxj pc"),
        (0xE12A_F001, Unknown, "msr CPSR_fx, r1: the x field holds E"),
    ];
    for (word, want, what) in a32 {
        assert_eq!(decode_a32(word, 0).op, want, "{word:08X}: {what}");
    }
    let t32 = [
        (0xFA83, 0xFF82, Unpredictable, "qadd pc, r2, r3"),
        (0xFA92, 0xF10F, Unpredictable, "sadd16 r1, r2, pc"),
        (0xFAB2, 0xF103, Undefined, "sadd16 r1, r2, r3 with op = 011"),
        (0xEAD2, 0x0103, Undefined, "pkhbt r1, r2, r3 with S = 1"),
        (0xEAC2, 0x0113, Undefined, "pkhbt r1, r2, r3 with T = 1"),
        (
            0xF302,
            0x0120,
            Unpredictable,
            "ssat r1, #0x1, r2 with hw1 bit 5 set",
        ),
        (
            0xFB12,
            0xD103,
            Op::MulHalf {
                rd: r(1),
                rn: r(2),
                rm: r(3),
                ra: Some(Reg::SP),
                n_top: false,
                m_top: false,
            },
            "smlabb r1, r2, r3, sp",
        ),
        (0xFB62, 0xF103, Unpredictable, "smmls r1, r2, r3, pc"),
        (
            0xFB72,
            0xF143,
            Undefined,
            "usad8 r1, r2, r3 with hw1 bits 7:6 = 01",
        ),
        (0xFBE3, 0x2264, Unpredictable, "umaal r2, r2, r3, r4"),
        (0xF852, 0xFE04, Unpredictable, "ldrt pc, [r2, #4]"),
        (
            0xF852,
            0xDE04,
            Op::Mem {
                load: true,
                size: MemSize::B32,
                signed: false,
                rt: Reg::SP,
                addr: Addressing {
                    rn: r(2),
                    offset: MemOffset::Imm(4),
                    add: true,
                    index: true,
                    wback: false,
                },
            },
            "ldrt sp, [r2, #4]",
        ),
        (0xE810, 0xC000, Unpredictable, "rfedb r0"),
        (0xE80D, 0xC013, Unpredictable, "srsdb sp, #0x13"),
        (0xF3DE, 0x8F00, Unpredictable, "eret"),
        (0xF3E0, 0x8020, Unpredictable, "asm: mrs r0, r8_usr"),
        (0xF380, 0x8020, Unpredictable, "asm: msr r8_usr, r0"),
        (0xF7F0, 0x8000, Undefined, "smc #0x0"),
        (0xF7E0, 0x8000, Undefined, "hvc.w #0x0"),
        (0xF3BF, 0x8F1F, Undefined, "enterx (ThumbEE, gone in ARMv8)"),
        (0xF3CF, 0x8F00, Unpredictable, "bxj pc"),
        (0xF3AF, 0x8400, Unpredictable, "cpsie.w none"),
        (
            0xF381,
            0x8300,
            Unknown,
            "msr CPSR_xc, r1: the x field holds E",
        ),
    ];
    for (hw0, hw1, want, what) in t32 {
        assert_eq!(
            decode_t32(hw0, hw1, 0, ItState::NONE).op,
            want,
            "{hw0:04X} {hw1:04X}: {what}"
        );
    }
    // CRC32: UNPREDICTABLE with a condition other than AL (A32), with size 11, or inside an IT block (T32)
    assert_eq!(decode_a32(0x0102_1043, 0).op, Unpredictable); // crc32b r1, r2, r3 with cond EQ
    assert_eq!(decode_a32(0xE162_1043, 0).op, Unpredictable); // crc32b with sz = 11
    assert_eq!(
        decode_t32(0xFAC2, 0xF1B3, 0, ItState::NONE).op,
        Unpredictable
    ); // crc32b with sz = 11
    assert_eq!(
        decode_t32(0xFAC2, 0xF183, 0, ItState(0x08)).op,
        Unpredictable
    ); // crc32b after `it eq`
    // CPS #mode with imod = 00 and M = 1 is allowed, and like every CPS a NOP at PL0
    assert_eq!(
        decode_t32(0xF3AF, 0x8110, 0, ItState::NONE).op,
        Op::Hint(Hint::Other)
    ); // cps #0x10
    // 16-bit: HLT is UNDEFINED at PL0; CPS with no flags, or inside an IT block, is UNPREDICTABLE
    assert_eq!(decode_t32(0xBA80, 0, 0, ItState::NONE).op, Undefined); // hlt #0
    assert_eq!(decode_t32(0xB660, 0, 0, ItState::NONE).op, Unpredictable); // cpsie none
    assert_eq!(decode_t32(0xB662, 0, 0, ItState(0x08)).op, Unpredictable); // cpsie i after `it eq`
    // BXJ inside an IT block must be its last instruction, like BX
    assert_eq!(
        decode_t32(0xF3C3, 0x8F00, 0, ItState(0x04)).op,
        Unpredictable
    ); // `itt eq`, first of two
    // Opcode allocation precedes PC operand checks in signed_multiply / signed_multiply_32
    assert_eq!(decode_a32(0xE720_F010, 0x1000).op, Undefined);
    assert_eq!(decode_a32(0xE72F_F010, 0x1000).op, Undefined);
    assert_eq!(decode_t32(0xFB22, 0xFF23, 0, ItState::NONE).op, Undefined); // op1 = 010, op2 = 10 (unallocated), Rd = PC
}
