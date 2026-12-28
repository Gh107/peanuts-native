// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The software FP (`arm32_core::fp`) against the host's own FP unit. AArch64 scalar FP implements the same ARM
// pseudocode as AArch32 VFP, and FPCR holds AHP, DN, FZ and RMode at FPSCR's positions (arm32.md §4.6), so on an
// AArch64 host every result's bits and cumulative flags must match, in every mode. Other hosts skip these tests.
#![cfg(target_arch = "aarch64")]

use arm32_core::block::build_block;
use arm32_core::fp::{Format, Fp, Rounding};
use arm32_core::interp::{FlatMemory, Flow, exec_block};
use arm32_core::{GuestState, ItState};
use core::arch::asm;

/// Runs one instruction with FPCR = `fpcr`: `d0`, `d1`, `d3` (and `x9`) hold the inputs, `d2` (or `x9`) the result.
/// Gives the result's 64 bits, FPSR and NZCV.
macro_rules! hw {
    ($fpcr:expr, $a:expr, $b:expr, $c:expr, $($ins:literal),+) => {{
        let (r, fpsr, nzcv): (u64, u64, u64);
        // SAFETY: the asm touches only the registers it names; it saves and restores FPCR
        unsafe {
            asm!(
                "mrs {save}, fpcr",
                "msr fpcr, {fpcr}",
                "msr fpsr, xzr",
                "fmov d0, {a}",
                "fmov d1, {b}",
                "fmov d3, {c}",
                "fmov x9, d0",
                "movi d2, #0",
                $($ins,)+
                "fmov {r}, d2",
                "mrs {fpsr}, fpsr",
                "mrs {nzcv}, nzcv",
                "msr fpcr, {save}",
                fpcr = in(reg) $fpcr,
                a = in(reg) $a,
                b = in(reg) $b,
                c = in(reg) $c,
                r = out(reg) r,
                fpsr = out(reg) fpsr,
                nzcv = out(reg) nzcv,
                save = out(reg) _,
                out("x9") _,
                out("x10") _,
                out("x11") _,
                out("v0") _,
                out("v1") _,
                out("v2") _,
                out("v3") _,
                out("v4") _,
                out("v5") _,
            );
        }
        (r, fpsr as u32 & 0x9F, nzcv as u32)
    }};
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A bit pattern of `fmt`, mostly the interesting ones: zeros, infinities, NaNs, denormals, the ends of the
    /// normal range, values near 1, and values close to each other.
    fn value(&mut self, fmt: Format) -> u64 {
        let (e, f) = match fmt {
            Format::F16 => (5, 10),
            Format::F32 => (8, 23),
            Format::F64 => (11, 52),
        };
        let emax = (1u64 << e) - 1;
        let sign = (self.next() & 1) << (e + f);
        let r = self.next();
        let frac = r & ((1 << f) - 1);
        let exp = match self.next() % 12 {
            0 => 0,
            1 => emax,
            2 => 1,
            3 => emax - 1,
            4 => emax >> 1,
            5 => (emax >> 1) + 1,
            6 => (emax >> 1) - 1,
            7 => (self.next() % 3) + 1,
            8 => emax - 1 - (self.next() % 3),
            _ => self.next() % (emax + 1),
        };
        let frac = match self.next() % 6 {
            0 => 0,
            1 => 1,
            2 => (1 << f) - 1,
            3 => 1 << (f - 1),
            _ => frac,
        };
        sign | (exp << f) | frac
    }

    /// FPCR/FPSCR mode bits: RMode, FZ, DN, AHP.
    fn mode(&mut self) -> u32 {
        (self.next() as u32 & 0x1F) << 22
    }
}

const N: usize = 200_000;

fn check(what: &str, i: usize, inputs: &[u64], fpscr: u32, sw: (u64, u32), hw: (u64, u32)) {
    assert_eq!(
        sw, hw,
        "{what} #{i}: inputs {inputs:x?}, fpscr {fpscr:#010x}: software (result, flags) vs hardware"
    );
}

macro_rules! binary {
    ($test:ident, $fmt:expr, $mask:expr, $($($ins:literal),+ => $sw:expr),+ $(,)?) => {
        #[test]
        fn $test() {
            let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ $mask);
            for i in 0..N {
                let (a, b, c) = (rng.value($fmt), rng.value($fmt), rng.value($fmt));
                let fpscr = rng.mode();
                $(
                    let mut fp = Fp::new(fpscr);
                    let sw: fn(&mut Fp, u64, u64, u64) -> u64 = $sw;
                    let r = sw(&mut fp, a, b, c);
                    let (hr, hf, _) = hw!(u64::from(fpscr), a, b, c, $($ins),+);
                    check(concat!($($ins, "; "),+), i, &[a, b, c], fpscr, (r, fp.flags), (hr & $mask, hf));
                )+
            }
        }
    };
}

const S: Format = Format::F32;
const D: Format = Format::F64;
const H: Format = Format::F16;

binary!(arith_f32, S, 0xFFFF_FFFF,
    "fadd s2, s0, s1" => |fp, a, b, _| fp.add(S, a, b, false),
    "fsub s2, s0, s1" => |fp, a, b, _| fp.add(S, a, b, true),
    "fmul s2, s0, s1" => |fp, a, b, _| fp.mul(S, a, b),
    "fdiv s2, s0, s1" => |fp, a, b, _| fp.div(S, a, b),
    "fsqrt s2, s0" => |fp, a, _, _| fp.sqrt(S, a),
    "fmadd s2, s0, s1, s3" => |fp, a, b, c| fp.mul_add(S, c, a, b),
    "fmaxnm s2, s0, s1" => |fp, a, b, _| fp.max_min_num(S, a, b, true),
    "fminnm s2, s0, s1" => |fp, a, b, _| fp.max_min_num(S, a, b, false),
);

binary!(arith_f64, D, u64::MAX,
    "fadd d2, d0, d1" => |fp, a, b, _| fp.add(D, a, b, false),
    "fsub d2, d0, d1" => |fp, a, b, _| fp.add(D, a, b, true),
    "fmul d2, d0, d1" => |fp, a, b, _| fp.mul(D, a, b),
    "fdiv d2, d0, d1" => |fp, a, b, _| fp.div(D, a, b),
    "fsqrt d2, d0" => |fp, a, _, _| fp.sqrt(D, a),
    "fmadd d2, d0, d1, d3" => |fp, a, b, c| fp.mul_add(D, c, a, b),
    "fmaxnm d2, d0, d1" => |fp, a, b, _| fp.max_min_num(D, a, b, true),
    "fminnm d2, d0, d1" => |fp, a, b, _| fp.max_min_num(D, a, b, false),
);

binary!(round_int_f32, S, 0xFFFF_FFFF,
    "frintn s2, s0" => |fp, a, _, _| fp.round_int(S, a, Rounding::TiesEven, false),
    "frinta s2, s0" => |fp, a, _, _| fp.round_int(S, a, Rounding::TiesAway, false),
    "frintp s2, s0" => |fp, a, _, _| fp.round_int(S, a, Rounding::PlusInf, false),
    "frintm s2, s0" => |fp, a, _, _| fp.round_int(S, a, Rounding::MinusInf, false),
    "frintz s2, s0" => |fp, a, _, _| fp.round_int(S, a, Rounding::Zero, false),
    "frinti s2, s0" => |fp, a, _, _| { let m = fp.mode(); fp.round_int(S, a, m, false) },
    "frintx s2, s0" => |fp, a, _, _| { let m = fp.mode(); fp.round_int(S, a, m, true) },
);

binary!(round_int_f64, D, u64::MAX,
    "frintn d2, d0" => |fp, a, _, _| fp.round_int(D, a, Rounding::TiesEven, false),
    "frinta d2, d0" => |fp, a, _, _| fp.round_int(D, a, Rounding::TiesAway, false),
    "frintp d2, d0" => |fp, a, _, _| fp.round_int(D, a, Rounding::PlusInf, false),
    "frintm d2, d0" => |fp, a, _, _| fp.round_int(D, a, Rounding::MinusInf, false),
    "frintz d2, d0" => |fp, a, _, _| fp.round_int(D, a, Rounding::Zero, false),
    "frinti d2, d0" => |fp, a, _, _| { let m = fp.mode(); fp.round_int(D, a, m, false) },
    "frintx d2, d0" => |fp, a, _, _| { let m = fp.mode(); fp.round_int(D, a, m, true) },
);

binary!(convert_from_f32, S, u64::MAX,
    "fcvt d2, s0" => |fp, a, _, _| fp.convert(S, D, a),
    "fcvt h2, s0" => |fp, a, _, _| fp.convert(S, H, a),
);

binary!(convert_from_f64, D, u64::MAX,
    "fcvt s2, d0" => |fp, a, _, _| fp.convert(D, S, a),
    "fcvt h2, d0" => |fp, a, _, _| fp.convert(D, H, a),
);

binary!(convert_from_f16, H, u64::MAX,
    "fcvt s2, h0" => |fp, a, _, _| fp.convert(H, S, a),
    "fcvt d2, h0" => |fp, a, _, _| fp.convert(H, D, a),
);

binary!(to_int_f32, S, u64::MAX,
    "fcvtzs w9, s0", "fmov d2, x9" => |fp, a, _, _| u64::from(fp.to_fixed(S, a, true, 32, 0, Rounding::Zero)),
    "fcvtzu w9, s0", "fmov d2, x9" => |fp, a, _, _| u64::from(fp.to_fixed(S, a, false, 32, 0, Rounding::Zero)),
    "fcvtns w9, s0", "fmov d2, x9" => |fp, a, _, _| u64::from(fp.to_fixed(S, a, true, 32, 0, Rounding::TiesEven)),
    "fcvtau w9, s0", "fmov d2, x9" => |fp, a, _, _| u64::from(fp.to_fixed(S, a, false, 32, 0, Rounding::TiesAway)),
    "fcvtps w9, s0", "fmov d2, x9" => |fp, a, _, _| u64::from(fp.to_fixed(S, a, true, 32, 0, Rounding::PlusInf)),
    "fcvtmu w9, s0", "fmov d2, x9" => |fp, a, _, _| u64::from(fp.to_fixed(S, a, false, 32, 0, Rounding::MinusInf)),
    "fcvtzs w9, s0, #16", "fmov d2, x9" => |fp, a, _, _| u64::from(fp.to_fixed(S, a, true, 32, 16, Rounding::Zero)),
    "fcvtzu w9, s0, #32", "fmov d2, x9" => |fp, a, _, _| u64::from(fp.to_fixed(S, a, false, 32, 32, Rounding::Zero)),
    "fcvtzs w9, s0, #1", "fmov d2, x9" => |fp, a, _, _| u64::from(fp.to_fixed(S, a, true, 32, 1, Rounding::Zero)),
);

binary!(to_int_f64, D, u64::MAX,
    "fcvtzs w9, d0", "fmov d2, x9" => |fp, a, _, _| u64::from(fp.to_fixed(D, a, true, 32, 0, Rounding::Zero)),
    "fcvtzu w9, d0", "fmov d2, x9" => |fp, a, _, _| u64::from(fp.to_fixed(D, a, false, 32, 0, Rounding::Zero)),
    "fcvtas w9, d0", "fmov d2, x9" => |fp, a, _, _| u64::from(fp.to_fixed(D, a, true, 32, 0, Rounding::TiesAway)),
    "fcvtnu w9, d0", "fmov d2, x9" => |fp, a, _, _| u64::from(fp.to_fixed(D, a, false, 32, 0, Rounding::TiesEven)),
    "fcvtms w9, d0", "fmov d2, x9" => |fp, a, _, _| u64::from(fp.to_fixed(D, a, true, 32, 0, Rounding::MinusInf)),
    "fcvtzs w9, d0, #20", "fmov d2, x9" => |fp, a, _, _| u64::from(fp.to_fixed(D, a, true, 32, 20, Rounding::Zero)),
);

/// An instruction, the hardware's (result, FPSR, NZCV), the format, signedness and fraction bits.
type Case = (&'static str, (u64, u32, u32), Format, bool, u32);

/// Integers in, `d0`'s low 32 bits: plain random words, so not through `Rng::value`.
#[test]
fn from_int() {
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    for i in 0..N {
        let x = match rng.next() % 4 {
            0 => rng.next() as u32,
            1 => (rng.next() as u32) >> (rng.next() % 32),
            2 => 0x8000_0000 >> (rng.next() % 32),
            _ => ((rng.next() % 5) as u32).wrapping_sub(2),
        };
        let a = u64::from(x);
        let fpscr = rng.mode();
        let mode = Fp::new(fpscr).mode();
        let cases: [Case; 6] = [
            (
                "scvtf s2, w9",
                hw!(u64::from(fpscr), a, 0u64, 0u64, "scvtf s2, w9"),
                S,
                true,
                0,
            ),
            (
                "ucvtf s2, w9",
                hw!(u64::from(fpscr), a, 0u64, 0u64, "ucvtf s2, w9"),
                S,
                false,
                0,
            ),
            (
                "scvtf d2, w9",
                hw!(u64::from(fpscr), a, 0u64, 0u64, "scvtf d2, w9"),
                D,
                true,
                0,
            ),
            (
                "ucvtf d2, w9",
                hw!(u64::from(fpscr), a, 0u64, 0u64, "ucvtf d2, w9"),
                D,
                false,
                0,
            ),
            (
                "scvtf s2, w9, #16",
                hw!(u64::from(fpscr), a, 0u64, 0u64, "scvtf s2, w9, #16"),
                S,
                true,
                16,
            ),
            (
                "ucvtf d2, w9, #32",
                hw!(u64::from(fpscr), a, 0u64, 0u64, "ucvtf d2, w9, #32"),
                D,
                false,
                32,
            ),
        ];
        for (what, (hr, hf, _), fmt, signed, frac) in cases {
            let mut fp = Fp::new(fpscr);
            let r = fp.from_fixed(fmt, x, signed, 32, frac, mode);
            check(what, i, &[a], fpscr, (r, fp.flags), (hr, hf));
        }
    }
}

#[test]
fn compare() {
    for (fmt, seed) in [(S, 1u64), (D, 2)] {
        let mut rng = Rng(0xC0FF_EE00_1234_0000 ^ seed);
        for i in 0..N {
            let (a, b) = (rng.value(fmt), rng.value(fmt));
            let fpscr = rng.mode();
            for signalling in [false, true] {
                let (_, hf, hn) = match (fmt, signalling) {
                    (Format::F32, false) => hw!(u64::from(fpscr), a, b, 0u64, "fcmp s0, s1"),
                    (Format::F32, true) => hw!(u64::from(fpscr), a, b, 0u64, "fcmpe s0, s1"),
                    (_, false) => hw!(u64::from(fpscr), a, b, 0u64, "fcmp d0, d1"),
                    (_, true) => hw!(u64::from(fpscr), a, b, 0u64, "fcmpe d0, d1"),
                };
                let mut fp = Fp::new(fpscr);
                let r = fp.compare(fmt, a, b, signalling);
                check(
                    "fcmp",
                    i,
                    &[a, b],
                    fpscr,
                    (u64::from(r), fp.flags),
                    (u64::from(hn), hf),
                );
            }
        }
    }
}

/// 16-bit fixed point has no AArch64 form: worked cases from `FPToFixed` and `FixedToFP` instead.
#[test]
fn sixteen_bit_fixed() {
    let mut fp = Fp::new(0);
    // 1.5 with 8 fraction bits = 384; -1.0 unsigned saturates to 0 (IOC); 200.0 signed 16 with 8 bits saturates
    assert_eq!(
        fp.to_fixed(S, 0x3FC0_0000, true, 16, 8, Rounding::Zero),
        384
    );
    assert_eq!(fp.flags, 0);
    assert_eq!(fp.to_fixed(S, 0xBF80_0000, false, 16, 0, Rounding::Zero), 0);
    assert_eq!(fp.flags, arm32_core::fp::IOC);
    let mut fp = Fp::new(0);
    assert_eq!(
        fp.to_fixed(S, 0x4348_0000, true, 16, 8, Rounding::Zero),
        0x7FFF
    );
    // -200.0 → -32768, sign-extended
    assert_eq!(
        fp.to_fixed(S, 0xC348_0000, true, 16, 8, Rounding::Zero),
        0xFFFF_8000
    );
    let mut fp = Fp::new(0);
    // 0xFF80 as signed 16 with 8 fraction bits = -0.5; unsigned = 255.5
    assert_eq!(
        fp.from_fixed(S, 0xFF80, true, 16, 8, Rounding::TiesEven),
        0xBF00_0000
    );
    assert_eq!(
        fp.from_fixed(S, 0x1234_FF80, false, 16, 8, Rounding::TiesEven),
        0x437F_8000
    );
    assert_eq!(fp.flags, 0);
}

// ---- lowered VFP instructions against the hardware ----

/// An A32 VFP data-processing word: `base` with S or D registers `d`, `n`, `m` in their fields.
fn vfp(base: u32, dbl: bool, d: u32, n: u32, m: u32) -> u32 {
    let f = |r: u32| {
        if dbl {
            (r & 15, r >> 4)
        } else {
            (r >> 1, r & 1)
        }
    };
    let ((vd, bd), (vn, bn), (vm, bm)) = (f(d), f(n), f(m));
    base | (bd << 22)
        | (vn << 16)
        | (vd << 12)
        | 0xA00
        | ((dbl as u32) << 8)
        | (bn << 7)
        | (bm << 5)
        | vm
}

/// Where a case's result is: S2, D2, or FPSCR.NZCV.
#[derive(Clone, Copy, Debug)]
enum Out {
    S2,
    D2,
    Nzcv,
}

/// Lowers and runs one A32 word with registers 0, 1, 2 (S or D) = `a`, `b`, `c` and the given FPSCR.
fn run_guest(word: u32, dbl: bool, a: u64, b: u64, c: u64, fpscr: u32) -> GuestState {
    let mut s = GuestState::new();
    s.r[15] = 0x1000;
    s.fpscr = fpscr;
    for (i, x) in [a, b, c].into_iter().enumerate() {
        if dbl {
            s.set_d(i, x);
        } else {
            s.set_s(i, x as u32);
        }
    }
    let mut m = FlatMemory::new(0x1000, 4);
    m.put_words(0x1000, &[word]);
    let built = build_block(&m, 0x1000, ItState::NONE, 1, &|_| false).unwrap();
    let code = m.clone();
    let flow = exec_block(&mut s, &mut m, &built.block);
    assert!(
        matches!(flow, Flow::Goto { key: 0x1004, .. }),
        "{word:#010x}: {flow:?}\n{}",
        built.block
    );
    let _ = code;
    s
}

/// `VCVT` from fixed point rounds to nearest in every FPSCR mode; `VCVT` from an integer follows the FPSCR. Found by
/// the differential fuzzer against qemu-arm (fuzz T32 case 521).
#[test]
fn from_fixed_point_rounds_to_nearest() {
    // VCVT.F32.U32 s2, s2, #20: 0x7F7FFFFF / 2^20 = 2039.99999905, between 0x44FEFFFF and 0x44FF0000
    for mode in [0x0000_0000, 0x0040_0000, 0x0080_0000, 0x00C0_0000] {
        let s = run_guest(0xEEBB_1AC6, false, 0, 0, 0x7F7F_FFFF, mode);
        assert_eq!(s.s(2), 0x44FF_0000, "fpscr {mode:#010x}");
        assert_eq!(s.fpscr & 0x9F, 0x10, "IXC only");
    }
    // VCVT.F32.U32 s2, s2 (from an integer): 0xFFFFFFFF rounds by the FPSCR
    let s = run_guest(0xEEB8_1A41, false, 0, 0, 0xFFFF_FFFF, 0x00C0_0000);
    assert_eq!(s.s(2), 0x4F7F_FFFF);
    let s = run_guest(0xEEB8_1A41, false, 0, 0, 0xFFFF_FFFF, 0);
    assert_eq!(s.s(2), 0x4F80_0000);
}

/// Each case: the guest word, where its result is, and the host instructions that compute the same (inputs in
/// `v0`, `v1`, `v3` for the guest's registers 0, 1, 2; result in `d2`).
macro_rules! lowered {
    ($test:ident, $dbl:expr, $($word:expr, $out:expr => [$($ins:literal),+]);+ $(;)?) => {
        #[test]
        fn $test() {
            let fmt = if $dbl { D } else { S };
            let mut rng = Rng(0x5A5A_0F0F_1234_9876 ^ $dbl as u64);
            for i in 0..50_000 {
                let (a, b, c) = (rng.value(fmt), rng.value(fmt), rng.value(fmt));
                let fpscr = rng.mode();
                $(
                    let word: u32 = $word;
                    let s = run_guest(word, $dbl, a, b, c, fpscr);
                    let (hr, hf, hn) = hw!(u64::from(fpscr), a, b, c, $($ins),+);
                    let flags = s.fpscr & 0x9F;
                    let (got, want) = match $out {
                        Out::S2 => ((u64::from(s.s(2)), flags), (hr & 0xFFFF_FFFF, hf)),
                        Out::D2 => ((s.d(2), flags), (hr, hf)),
                        Out::Nzcv => ((u64::from(s.fpscr >> 28), flags), (u64::from(hn >> 28), hf)),
                    };
                    assert_eq!(
                        got, want,
                        "{:#010x} ({}) #{i}: inputs {:x?}, fpscr {fpscr:#010x}: guest vs host",
                        word, concat!($($ins, "; "),+), [a, b, c]
                    );
                    // FPSCR's control bits are kept
                    assert_eq!(s.fpscr & 0x07C0_0000, fpscr);
                )+
            }
        }
    };
}

lowered!(lowered_f32, false,
    vfp(0xEE30_0000, false, 2, 0, 1), Out::S2 => ["fadd s2, s0, s1"];
    vfp(0xEE30_0040, false, 2, 0, 1), Out::S2 => ["fsub s2, s0, s1"];
    vfp(0xEE20_0000, false, 2, 0, 1), Out::S2 => ["fmul s2, s0, s1"];
    vfp(0xEE80_0000, false, 2, 0, 1), Out::S2 => ["fdiv s2, s0, s1"];
    vfp(0xEE20_0040, false, 2, 0, 1), Out::S2 => ["fnmul s2, s0, s1"];
    // VMLA, VMLS, VNMLA, VNMLS: two roundings (arm32.md §4.6)
    vfp(0xEE00_0000, false, 2, 0, 1), Out::S2 => ["fmul s4, s0, s1", "fadd s2, s3, s4"];
    vfp(0xEE00_0040, false, 2, 0, 1), Out::S2 => ["fmul s4, s0, s1", "fneg s4, s4", "fadd s2, s3, s4"];
    vfp(0xEE10_0040, false, 2, 0, 1), Out::S2 => ["fmul s4, s0, s1", "fneg s4, s4", "fneg s5, s3", "fadd s2, s5, s4"];
    vfp(0xEE10_0000, false, 2, 0, 1), Out::S2 => ["fmul s4, s0, s1", "fneg s5, s3", "fadd s2, s5, s4"];
    // VFMA, VFMS, VFNMA, VFNMS: AArch64's fused forms
    vfp(0xEEA0_0000, false, 2, 0, 1), Out::S2 => ["fmadd s2, s0, s1, s3"];
    vfp(0xEEA0_0040, false, 2, 0, 1), Out::S2 => ["fmsub s2, s0, s1, s3"];
    vfp(0xEE90_0040, false, 2, 0, 1), Out::S2 => ["fnmadd s2, s0, s1, s3"];
    vfp(0xEE90_0000, false, 2, 0, 1), Out::S2 => ["fnmsub s2, s0, s1, s3"];
    vfp(0xEEB0_00C0, false, 2, 0, 0), Out::S2 => ["fabs s2, s0"];
    vfp(0xEEB1_0040, false, 2, 0, 0), Out::S2 => ["fneg s2, s0"];
    vfp(0xEEB1_00C0, false, 2, 0, 0), Out::S2 => ["fsqrt s2, s0"];
    vfp(0xEEB4_0040, false, 2, 0, 1), Out::Nzcv => ["fcmp s3, s1"];
    vfp(0xEEB4_00C0, false, 2, 0, 1), Out::Nzcv => ["fcmpe s3, s1"];
    vfp(0xEEB5_0040, false, 2, 0, 0), Out::Nzcv => ["fcmp s3, #0.0"];
    vfp(0xEEB6_0040, false, 2, 0, 0), Out::S2 => ["frinti s2, s0"];
    vfp(0xEEB6_00C0, false, 2, 0, 0), Out::S2 => ["frintz s2, s0"];
    vfp(0xEEB7_0040, false, 2, 0, 0), Out::S2 => ["frintx s2, s0"];
    vfp(0xFEB8_0040, false, 2, 0, 0), Out::S2 => ["frinta s2, s0"];
    vfp(0xFEB9_0040, false, 2, 0, 0), Out::S2 => ["frintn s2, s0"];
    vfp(0xFEBA_0040, false, 2, 0, 0), Out::S2 => ["frintp s2, s0"];
    vfp(0xFEBB_0040, false, 2, 0, 0), Out::S2 => ["frintm s2, s0"];
    vfp(0xFE80_0000, false, 2, 0, 1), Out::S2 => ["fmaxnm s2, s0, s1"];
    vfp(0xFE80_0040, false, 2, 0, 1), Out::S2 => ["fminnm s2, s0, s1"];
    // VCVT.F64.F32 d2, s0 (d counts D registers)
    0xEEB7_2AC0, Out::D2 => ["fcvt d2, s0"];
    // VCVT.S32.F32 s2, s0 and .U32 (toward zero); VCVTA.S32, VCVTM.U32
    vfp(0xEEBD_00C0, false, 2, 0, 0), Out::S2 => ["fcvtzs w10, s0", "fmov s2, w10"];
    vfp(0xEEBC_00C0, false, 2, 0, 0), Out::S2 => ["fcvtzu w10, s0", "fmov s2, w10"];
    vfp(0xFEBC_00C0, false, 2, 0, 0), Out::S2 => ["fcvtas w10, s0", "fmov s2, w10"];
    vfp(0xFEBF_0040, false, 2, 0, 0), Out::S2 => ["fcvtmu w10, s0", "fmov s2, w10"];
    // VCVT.F32.S32 s2, s0 and .U32 (by the FPSCR)
    vfp(0xEEB8_00C0, false, 2, 0, 0), Out::S2 => ["scvtf s2, w9"];
    vfp(0xEEB8_0040, false, 2, 0, 0), Out::S2 => ["ucvtf s2, w9"];
    // VCVT.S32.F32 s2, s2, #16 and back (fixed point in place)
    0xEEBE_1AC8, Out::S2 => ["fcvtzs w10, s3, #16", "fmov s2, w10"];
    // (from fixed point to nearest, whatever the FPSCR's mode: RMode cleared on the host)
    0xEEBA_1AC8, Out::S2 => ["mrs x11, fpcr", "bic x11, x11, #0xC00000", "msr fpcr, x11", "fmov w10, s3", "scvtf s2, w10, #16"];
    // VCVTB/VCVTT.F16.F32 s2, s0: one half of s2 changes
    0xEEB3_1A40, Out::S2 => ["fcvt h4, s0", "fmov w10, s4", "fmov w11, s3", "bfi w11, w10, #0, #16", "fmov s2, w11"];
    0xEEB3_1AC0, Out::S2 => ["fcvt h4, s0", "fmov w10, s4", "fmov w11, s3", "bfi w11, w10, #16, #16", "fmov s2, w11"];
    // VCVTB/VCVTT.F32.F16 s2, s0
    0xEEB2_1A40, Out::S2 => ["fcvt s2, h0"];
    0xEEB2_1AC0, Out::S2 => ["fmov w10, s0", "lsr w10, w10, #16", "fmov s4, w10", "fcvt s2, h4"];
);

lowered!(lowered_f64, true,
    vfp(0xEE30_0000, true, 2, 0, 1), Out::D2 => ["fadd d2, d0, d1"];
    vfp(0xEE30_0040, true, 2, 0, 1), Out::D2 => ["fsub d2, d0, d1"];
    vfp(0xEE20_0000, true, 2, 0, 1), Out::D2 => ["fmul d2, d0, d1"];
    vfp(0xEE80_0000, true, 2, 0, 1), Out::D2 => ["fdiv d2, d0, d1"];
    vfp(0xEE20_0040, true, 2, 0, 1), Out::D2 => ["fnmul d2, d0, d1"];
    vfp(0xEE00_0000, true, 2, 0, 1), Out::D2 => ["fmul d4, d0, d1", "fadd d2, d3, d4"];
    vfp(0xEE00_0040, true, 2, 0, 1), Out::D2 => ["fmul d4, d0, d1", "fneg d4, d4", "fadd d2, d3, d4"];
    vfp(0xEE10_0040, true, 2, 0, 1), Out::D2 => ["fmul d4, d0, d1", "fneg d4, d4", "fneg d5, d3", "fadd d2, d5, d4"];
    vfp(0xEE10_0000, true, 2, 0, 1), Out::D2 => ["fmul d4, d0, d1", "fneg d5, d3", "fadd d2, d5, d4"];
    vfp(0xEEA0_0000, true, 2, 0, 1), Out::D2 => ["fmadd d2, d0, d1, d3"];
    vfp(0xEEA0_0040, true, 2, 0, 1), Out::D2 => ["fmsub d2, d0, d1, d3"];
    vfp(0xEE90_0040, true, 2, 0, 1), Out::D2 => ["fnmadd d2, d0, d1, d3"];
    vfp(0xEE90_0000, true, 2, 0, 1), Out::D2 => ["fnmsub d2, d0, d1, d3"];
    vfp(0xEEB1_00C0, true, 2, 0, 0), Out::D2 => ["fsqrt d2, d0"];
    vfp(0xEEB4_00C0, true, 2, 0, 1), Out::Nzcv => ["fcmpe d3, d1"];
    vfp(0xEEB6_0040, true, 2, 0, 0), Out::D2 => ["frinti d2, d0"];
    vfp(0xFEBB_0040, true, 2, 0, 0), Out::D2 => ["frintm d2, d0"];
    vfp(0xFE80_0040, true, 2, 0, 1), Out::D2 => ["fminnm d2, d0, d1"];
    // VCVT.F32.F64 s2, d0
    0xEEB7_1BC0, Out::S2 => ["fcvt s2, d0"];
    // VCVT.S32.F64 s2, d0; VCVTN.U32.F64 s2, d0
    0xEEBD_1BC0, Out::S2 => ["fcvtzs w10, d0", "fmov s2, w10"];
    0xFEBD_1B40, Out::S2 => ["fcvtnu w10, d0", "fmov s2, w10"];
    // VCVT.F64.S32 d2, s0
    0xEEB8_2BC0, Out::D2 => ["scvtf d2, w9"];
    // VCVTB.F16.F64 s2, d0: s2 is the low half of d1, which holds b, so its top half is b's
    0xEEB3_1B40, Out::S2 => ["fcvt h4, d0", "fmov w10, s4", "fmov w11, s1", "bfi w11, w10, #0, #16", "fmov s2, w11"];
);
