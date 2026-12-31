// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Advanced SIMD decoder tests. `neon_vectors.txt` holds words made by LLVM's assembler, with LLVM's disassembly of
// each. Every word is decoded as A32 and as T32, printed back in LLVM's syntax by `show`, and compared with that text,
// so a wrong field, register, lane, shift, type or alignment shows up as a mismatch.

use arm32_core::decode::neon::adv_simd_expand_imm;
use arm32_core::decode::t32::is_32bit;
use arm32_core::decode::{FpRounding, Op, VDiff, VElem, VImmOp, VKind, VMemShape, VOp, VPost};
use arm32_core::{ItState, Reg, decode_a32, decode_t32};

const VECTORS: &str = include_str!("neon_vectors.txt");

fn dreg(n: u8) -> String {
    format!("d{n}")
}

fn qreg(n: u8) -> String {
    format!("q{}", n / 2)
}

fn reg(q: bool, n: u8) -> String {
    if q { qreg(n) } else { dreg(n) }
}

fn core(r: Reg) -> String {
    match r.index() {
        13 => "sp".into(),
        14 => "lr".into(),
        15 => "pc".into(),
        n => format!("r{n}"),
    }
}

/// The data type suffix, as LLVM prints it.
fn dt(e: VElem) -> String {
    let k = match e.kind {
        VKind::Int => "i",
        VKind::Signed => "s",
        VKind::Unsigned => "u",
        VKind::Float => "f",
        VKind::Poly => "p",
    };
    format!(".{k}{}", e.size)
}

fn rounding_letter(r: FpRounding) -> &'static str {
    match r {
        FpRounding::TiesAway => "a",
        FpRounding::TiesEven => "n",
        FpRounding::PlusInf => "p",
        FpRounding::MinusInf => "m",
        FpRounding::Zero => "z",
        FpRounding::Fpscr => "r",
    }
}

/// The mnemonic, and whether LLVM prints only the element size (`vtst.16`) or no type at all (`vand`).
fn mnemonic(op: VOp) -> (String, Suffix) {
    use Suffix::*;
    use VOp::*;
    let (name, suffix) = match op {
        Add => ("vadd", Typed),
        Sub => ("vsub", Typed),
        Hadd => ("vhadd", Typed),
        Rhadd => ("vrhadd", Typed),
        Hsub => ("vhsub", Typed),
        Qadd => ("vqadd", Typed),
        Qsub => ("vqsub", Typed),
        Abd => ("vabd", Typed),
        Aba => ("vaba", Typed),
        Abs => ("vabs", Typed),
        Neg => ("vneg", Typed),
        Qabs => ("vqabs", Typed),
        Qneg => ("vqneg", Typed),
        Max => ("vmax", Typed),
        Min => ("vmin", Typed),
        MaxNm => ("vmaxnm", Typed),
        MinNm => ("vminnm", Typed),
        Pmax => ("vpmax", Typed),
        Pmin => ("vpmin", Typed),
        Padd => ("vpadd", Typed),
        Paddl => ("vpaddl", Typed),
        Padal => ("vpadal", Typed),
        Mul => ("vmul", Typed),
        Mla => ("vmla", Typed),
        Mls => ("vmls", Typed),
        Fma => ("vfma", Typed),
        Fms => ("vfms", Typed),
        Qdmulh => ("vqdmulh", Typed),
        Qrdmulh => ("vqrdmulh", Typed),
        Recpe => ("vrecpe", Typed),
        Rsqrte => ("vrsqrte", Typed),
        Recps => ("vrecps", Typed),
        Rsqrts => ("vrsqrts", Typed),
        Ceq | CeqZ => ("vceq", Typed),
        Cge | CgeZ => ("vcge", Typed),
        Cgt | CgtZ => ("vcgt", Typed),
        CleZ => ("vcle", Typed),
        CltZ => ("vclt", Typed),
        Acge => ("vacge", Typed),
        Acgt => ("vacgt", Typed),
        Tst => ("vtst", Size),
        And => ("vand", Untyped),
        Bic => ("vbic", Untyped),
        Orr => ("vorr", Untyped),
        Orn => ("vorn", Untyped),
        Eor => ("veor", Untyped),
        Bsl => ("vbsl", Untyped),
        Bit => ("vbit", Untyped),
        Bif => ("vbif", Untyped),
        Mvn => ("vmvn", Untyped),
        Cls => ("vcls", Typed),
        Clz => ("vclz", Typed),
        Cnt => ("vcnt", Size),
        Shl => ("vshl", Typed),
        Rshl => ("vrshl", Typed),
        Qshl => ("vqshl", Typed),
        Qrshl => ("vqrshl", Typed),
        Shr => ("vshr", Typed),
        Rshr => ("vrshr", Typed),
        Sra => ("vsra", Typed),
        Rsra => ("vrsra", Typed),
        Sri => ("vsri", Size),
        Sli => ("vsli", Size),
        Qshlu => ("vqshlu", Typed),
        Shrn => ("vshrn", Typed),
        Rshrn => ("vrshrn", Typed),
        Qshrn => ("vqshrn", Typed),
        Qrshrn => ("vqrshrn", Typed),
        Qshrun => ("vqshrun", Typed),
        Qrshrun => ("vqrshrun", Typed),
        Shll => ("vshll", Typed),
        Movl => ("vmovl", Typed),
        Addl => ("vaddl", Typed),
        Addw => ("vaddw", Typed),
        Subl => ("vsubl", Typed),
        Subw => ("vsubw", Typed),
        Addhn => ("vaddhn", Typed),
        Raddhn => ("vraddhn", Typed),
        Subhn => ("vsubhn", Typed),
        Rsubhn => ("vrsubhn", Typed),
        Abal => ("vabal", Typed),
        Abdl => ("vabdl", Typed),
        Mlal => ("vmlal", Typed),
        Mlsl => ("vmlsl", Typed),
        Mull => ("vmull", Typed),
        Qdmlal => ("vqdmlal", Typed),
        Qdmlsl => ("vqdmlsl", Typed),
        Qdmull => ("vqdmull", Typed),
        Movn => ("vmovn", Typed),
        Qmovn => ("vqmovn", Typed),
        Qmovun => ("vqmovun", Typed),
        Rev16 => ("vrev16", Size),
        Rev32 => ("vrev32", Size),
        Rev64 => ("vrev64", Size),
        Swp => ("vswp", Untyped),
        Trn => ("vtrn", Size),
        Uzp => ("vuzp", Size),
        Zip => ("vzip", Size),
        Aese => ("aese", Size),
        Aesd => ("aesd", Size),
        Aesmc => ("aesmc", Size),
        Aesimc => ("aesimc", Size),
        Sha1c => ("sha1c", Size),
        Sha1p => ("sha1p", Size),
        Sha1m => ("sha1m", Size),
        Sha1su0 => ("sha1su0", Size),
        Sha1h => ("sha1h", Size),
        Sha1su1 => ("sha1su1", Size),
        Sha256h => ("sha256h", Size),
        Sha256h2 => ("sha256h2", Size),
        Sha256su0 => ("sha256su0", Size),
        Sha256su1 => ("sha256su1", Size),
        Rint { exact: true, .. } => ("vrintx", Typed),
        Rint { rounding, .. } => return (format!("vrint{}", rounding_letter(rounding)), Typed),
        FloatToInt { signed, rounding } => {
            let name = match rounding {
                FpRounding::Zero => "vcvt".to_string(),
                r => format!("vcvt{}", rounding_letter(r)),
            };
            let s = if signed { "s32" } else { "u32" };
            return (name, Fixed(format!(".{s}.f32")));
        }
        IntToFloat { signed } | FixedToFloat { signed } => {
            let s = if signed { "s32" } else { "u32" };
            return ("vcvt".into(), Fixed(format!(".f32.{s}")));
        }
        FloatToFixed { signed } => {
            let s = if signed { "s32" } else { "u32" };
            return ("vcvt".into(), Fixed(format!(".{s}.f32")));
        }
        F32ToF16 => return ("vcvt".into(), Fixed(".f16.f32".into())),
        F16ToF32 => return ("vcvt".into(), Fixed(".f32.f16".into())),
    };
    (name.into(), suffix)
}

enum Suffix {
    Typed,
    Size,
    Untyped,
    Fixed(String),
}

fn named(op: VOp, e: VElem) -> String {
    let (name, suffix) = mnemonic(op);
    match suffix {
        Suffix::Typed => format!("{name}{}", dt(e)),
        Suffix::Size => format!("{name}.{}", e.size),
        Suffix::Untyped => name,
        Suffix::Fixed(s) => format!("{name}{s}"),
    }
}

/// The text LLVM prints for a modified immediate.
fn show_imm(op: VImmOp, q: bool, d: u8, cmode: u8, value: u64) -> String {
    let name = match op {
        VImmOp::Mov => "vmov",
        VImmOp::Mvn => "vmvn",
        VImmOp::Orr => "vorr",
        VImmOp::Bic => "vbic",
    };
    // `VMOV.I8 #0` and `VMOV.I64 #0` expand to the same pattern; this prints such a pattern as I8 or I64 by its bytes
    let byte = value & 0xFF;
    let (ty, shown) = match cmode {
        0..=7 | 12 | 13 => ("i32", format!("#{:#x}", value & 0xFFFF_FFFF)),
        8..=11 => ("i16", format!("#{:#x}", value & 0xFFFF)),
        14 if value == byte * 0x0101_0101_0101_0101 && byte != 0 && byte != 0xFF => {
            ("i8", format!("#{byte:#x}"))
        }
        14 => ("i64", format!("#{value:#x}")),
        _ => {
            // LLVM prints the float as C's %e does: six digits, a sign and two exponent digits
            let f = f32::from_bits(value as u32);
            let text = format!("{f:.6e}");
            let (mantissa, exp) = text.split_once('e').unwrap();
            let exp: i32 = exp.parse().unwrap();
            (
                "f32",
                format!(
                    "#{mantissa}e{}{:02}",
                    if exp < 0 { '-' } else { '+' },
                    exp.abs()
                ),
            )
        }
    };
    format!("{name}.{ty} {}, {shown}", reg(q, d))
}

fn list(regs: &[String]) -> String {
    format!("{{{}}}", regs.join(", "))
}

/// LLVM's text for a decoded Advanced SIMD instruction, or `None` for an [`Op`] this test does not print.
fn show(op: Op) -> Option<String> {
    Some(match op {
        Op::VThree {
            op,
            elem,
            q,
            d,
            n,
            m,
        } => {
            if matches!(op, VOp::Shl | VOp::Rshl | VOp::Qshl | VOp::Qrshl) {
                // VSHL Dd, Dm, Dn: the shift amounts are in n
                format!(
                    "{} {}, {}, {}",
                    named(op, elem),
                    reg(q, d),
                    reg(q, m),
                    reg(q, n)
                )
            } else {
                format!(
                    "{} {}, {}, {}",
                    named(op, elem),
                    reg(q, d),
                    reg(q, n),
                    reg(q, m)
                )
            }
        }
        Op::VThreeDiff {
            op,
            elem,
            shape,
            d,
            n,
            m,
        } => {
            let (rd, rn, rm) = match shape {
                VDiff::Long => (qreg(d), dreg(n), dreg(m)),
                VDiff::Wide => (qreg(d), qreg(n), dreg(m)),
                VDiff::Narrow => (dreg(d), qreg(n), qreg(m)),
            };
            format!("{} {rd}, {rn}, {rm}", named(op, elem))
        }
        Op::VScalar {
            op,
            elem,
            q,
            long,
            d,
            n,
            m,
            index,
        } => {
            let (rd, rn) = if long {
                (qreg(d), dreg(n))
            } else {
                (reg(q, d), reg(q, n))
            };
            format!("{} {rd}, {rn}, d{m}[{index}]", named(op, elem))
        }
        Op::VShift {
            op,
            elem,
            q,
            d,
            m,
            shift,
        } => {
            let (rd, rm) = match op {
                VOp::Shrn | VOp::Rshrn | VOp::Qshrn | VOp::Qrshrn | VOp::Qshrun | VOp::Qrshrun => {
                    (dreg(d), qreg(m))
                }
                VOp::Shll | VOp::Movl => (qreg(d), dreg(m)),
                _ => (reg(q, d), reg(q, m)),
            };
            if op == VOp::Movl {
                format!("{} {rd}, {rm}", named(op, elem))
            } else {
                format!("{} {rd}, {rm}, #{shift:#x}", named(op, elem))
            }
        }
        Op::VMisc { op, elem, q, d, m } => {
            let (rd, rm) = match op {
                VOp::Movn | VOp::Qmovn | VOp::Qmovun | VOp::F32ToF16 => (dreg(d), qreg(m)),
                VOp::Shll | VOp::F16ToF32 => (qreg(d), dreg(m)),
                _ => (reg(q, d), reg(q, m)),
            };
            let name = named(op, elem);
            match op {
                VOp::CeqZ | VOp::CgeZ | VOp::CgtZ | VOp::CleZ | VOp::CltZ => {
                    format!("{name} {rd}, {rm}, #0")
                }
                VOp::Shll => format!("{name} {rd}, {rm}, #{:#x}", elem.size),
                _ => format!("{name} {rd}, {rm}"),
            }
        }
        Op::VImm {
            op,
            q,
            d,
            cmode,
            imm,
        } => show_imm(op, q, d, cmode, imm),
        Op::VExt { q, d, n, m, imm4 } => {
            format!(
                "vext.8 {}, {}, {}, #{imm4:#x}",
                reg(q, d),
                reg(q, n),
                reg(q, m)
            )
        }
        Op::VTbl {
            extend,
            d,
            n,
            len,
            m,
        } => {
            let table: Vec<String> = (n..n + len).map(dreg).collect();
            let name = if extend { "vtbx" } else { "vtbl" };
            format!("{name}.8 d{d}, {}, d{m}", list(&table))
        }
        Op::VDupLane {
            q,
            d,
            m,
            size,
            index,
        } => format!("vdup.{size} {}, d{m}[{index}]", reg(q, d)),
        Op::VDupCore { q, d, rt, size } => format!("vdup.{size} {}, {}", reg(q, d), core(rt)),
        Op::MovLane {
            to_core,
            rt,
            dn,
            size,
            lane,
            signed,
        } => {
            if to_core {
                let ty = match size {
                    32 => "32".to_string(),
                    s if signed => format!("s{s}"),
                    s => format!("u{s}"),
                };
                format!("vmov.{ty} {}, d{dn}[{lane}]", core(rt))
            } else {
                format!("vmov.{size} d{dn}[{lane}], {}", core(rt))
            }
        }
        Op::VLdSt {
            load,
            n,
            shape,
            size,
            d,
            inc,
            rn,
            post,
            align,
        } => {
            let mut regs: Vec<(u8, String)> = Vec::new();
            for k in 0..n {
                let base = d + k * inc;
                match shape {
                    VMemShape::Multi { regs: per } => {
                        for r in 0..per {
                            regs.push((base + r, dreg(base + r)));
                        }
                    }
                    VMemShape::Lane { index } => regs.push((base, format!("d{base}[{index}]"))),
                    VMemShape::All { regs: per } => {
                        for r in 0..per {
                            regs.push((base + r, format!("d{}[]", base + r)));
                        }
                    }
                }
            }
            regs.sort();
            let regs: Vec<String> = regs.into_iter().map(|(_, s)| s).collect();
            let name = if load { "vld" } else { "vst" };
            let align = if align == 0 {
                String::new()
            } else {
                format!(":{}", u32::from(align) * 8)
            };
            let post = match post {
                VPost::None => String::new(),
                VPost::Size => "!".into(),
                VPost::Reg(rm) => format!(", {}", core(rm)),
            };
            format!(
                "{name}{n}.{size} {}, [{}{align}]{post}",
                list(&regs),
                core(rn)
            )
        }
        _ => return None,
    })
}

fn vectors() -> Vec<(u32, u32, &'static str)> {
    VECTORS
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(|l| {
            let mut parts = l.splitn(3, ' ');
            let a = u32::from_str_radix(parts.next().unwrap(), 16).unwrap();
            let t = u32::from_str_radix(parts.next().unwrap(), 16).unwrap();
            (a, t, parts.next().unwrap())
        })
        .collect()
}

#[test]
fn neon_vectors_decode_to_llvms_text_in_both_sets() {
    let vectors = vectors();
    assert_eq!(vectors.len(), 226);
    let mut failures = Vec::new();
    for (a, t, text) in vectors {
        let a_op = decode_a32(a, 0x1000).op;
        let (hw0, hw1) = ((t >> 16) as u16, t as u16);
        assert!(is_32bit(hw0));
        let t_op = decode_t32(hw0, hw1, 0x1000, ItState::NONE).op;
        if a_op != t_op {
            failures.push(format!(
                "{a:08X}/{t:08X} {text}: A32 {a_op:?} != T32 {t_op:?}"
            ));
            continue;
        }
        let shown = show(a_op);
        if shown.as_deref() != Some(text) {
            failures.push(format!(
                "{a:08X} {text:<45} decoded as {shown:?} from {a_op:?}"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn neon_unallocated_and_unpredictable() {
    // each word is a vector from neon_vectors.txt with the one field named changed by hand
    let cases = [
        (
            0xF201_0042,
            Op::Undefined,
            "vhadd.s8 d0, d1, d2 with Q set: odd registers",
        ),
        (
            0xF231_0002,
            Op::Undefined,
            "vhadd.s8 d0, d1, d2 with size 11: no 64-bit halving add",
        ),
        (
            0xF291_0E02,
            Op::Undefined,
            "vmull.p8 q0, d1, d2 with size 01: no P16",
        ),
        (
            0xF2B1_0802,
            Op::Undefined,
            "vext.8 d0, d1, d2, #3 with imm4 = 8: past a D register",
        ),
        (
            0xF3B0_0C01,
            Op::Undefined,
            "vdup.8 d0, d1[7] with imm4 = 0000: no element size",
        ),
        (
            0xF42F_070F,
            Op::Unpredictable,
            "vld1.8 {d0}, [r1] with Rn = PC",
        ),
        (
            0xF421_072F,
            Op::Undefined,
            "vld1.8 {d0}, [r1] with align 10: too large for one register",
        ),
        (
            0xF401_042F,
            Op::Undefined,
            "vst3.8 {d0, d1, d2}, [r1] with align 10",
        ),
        (
            0xF461_F2FF,
            Op::Unpredictable,
            "vld1.64 {d0-d3}, [r1:256] with Dd = d31: past d31",
        ),
        (
            0xF481_0C0F,
            Op::Undefined,
            "vld1.8 {d0[]}, [r1] with L clear: all lanes is load-only",
        ),
    ];
    for (word, want, what) in cases {
        assert_eq!(decode_a32(word, 0).op, want, "{word:08X}: {what}");
    }
    // a 64-bit add is allocated: vsub.i8 d0, d1, d2 with U clear and size 11
    assert!(matches!(
        decode_a32(0xF231_0802, 0).op,
        Op::VThree {
            op: VOp::Add,
            elem: VElem { size: 64, .. },
            ..
        }
    ));
    // T32 decodes an Advanced SIMD instruction inside an IT block, with the block's condition
    let insn = decode_t32(0xEF01, 0x0002, 0, ItState(0x08)); // vhadd.s8 d0, d1, d2 after `it eq`
    assert_eq!(insn.cond, arm32_core::Cond::Eq);
    assert!(matches!(insn.op, Op::VThree { op: VOp::Hadd, .. }));
}

#[test]
fn neon_modified_immediate_constants() {
    assert_eq!(
        adv_simd_expand_imm(false, 0b0000, 0x12),
        0x0000_0012_0000_0012
    );
    assert_eq!(
        adv_simd_expand_imm(false, 0b1100, 0x12),
        0x0000_12FF_0000_12FF
    );
    assert_eq!(
        adv_simd_expand_imm(false, 0b1101, 0x12),
        0x0012_FFFF_0012_FFFF
    );
    assert_eq!(
        adv_simd_expand_imm(false, 0b1010, 0x34),
        0x3400_3400_3400_3400
    );
    assert_eq!(
        adv_simd_expand_imm(false, 0b1110, 0xAB),
        0xABAB_ABAB_ABAB_ABAB
    );
    assert_eq!(
        adv_simd_expand_imm(true, 0b1110, 0xA5),
        0xFF00_FF00_00FF_00FF
    );
    assert_eq!(
        adv_simd_expand_imm(false, 0b1111, 0x70),
        0x3F80_0000_3F80_0000
    );
}
