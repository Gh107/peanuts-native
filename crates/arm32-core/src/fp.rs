// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! ARM floating point in software, on bit patterns: the ARM ARM's `FPUnpack`, `FPRound`, NaN processing and the
//! arithmetic, comparison, conversion and rounding functions the VFP instructions use (arm32.md §4.6). The interpreter
//! runs FP ops through this, so its results do not depend on the host's FP unit or its mode.
//!
//! - **Mode** comes from the FPSCR: RMode (23:22), FZ (24), DN (25) and AHP (26). FZ does not apply to half
//!   precision (ARMv8.0 has no FZ16).
//! - **Flags** are FPSCR's cumulative bits: IOC, DZC, OFC, UFC, IXC and IDC; [`Fp::flags`] collects them. Underflow
//!   is tiny before rounding and raised only when inexact, or when FZ flushes a result.
//! - **Exact values** are `m × 2^e` with a 128-bit `m` and a sticky bit for anything below it; every operation
//!   computes its exact result (or enough of it) and rounds once.

use core::cmp::Ordering;

/// Invalid operation.
pub const IOC: u32 = 1 << 0;
/// Division by zero.
pub const DZC: u32 = 1 << 1;
/// Overflow.
pub const OFC: u32 = 1 << 2;
/// Underflow.
pub const UFC: u32 = 1 << 3;
/// Inexact.
pub const IXC: u32 = 1 << 4;
/// Input denormal flushed to zero.
pub const IDC: u32 = 1 << 7;

/// An FP format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    F16,
    F32,
    F64,
}

impl Format {
    const fn exp_bits(self) -> u32 {
        match self {
            Format::F16 => 5,
            Format::F32 => 8,
            Format::F64 => 11,
        }
    }

    const fn frac_bits(self) -> u32 {
        match self {
            Format::F16 => 10,
            Format::F32 => 23,
            Format::F64 => 52,
        }
    }

    const fn width(self) -> u32 {
        1 + self.exp_bits() + self.frac_bits()
    }

    const fn bias(self) -> i32 {
        (1 << (self.exp_bits() - 1)) - 1
    }

    const fn exp_max(self) -> u64 {
        (1 << self.exp_bits()) - 1
    }

    const fn frac_mask(self) -> u64 {
        (1 << self.frac_bits()) - 1
    }

    const fn sign_bit(self) -> u64 {
        1 << (self.width() - 1)
    }

    /// The default NaN: positive, quiet, the rest of the fraction 0.
    pub const fn default_nan(self) -> u64 {
        (self.exp_max() << self.frac_bits()) | (1 << (self.frac_bits() - 1))
    }

    pub const fn zero(self, sign: bool) -> u64 {
        if sign { self.sign_bit() } else { 0 }
    }

    pub const fn inf(self, sign: bool) -> u64 {
        self.zero(sign) | (self.exp_max() << self.frac_bits())
    }

    const fn max_normal(self, sign: bool) -> u64 {
        self.zero(sign) | ((self.exp_max() - 1) << self.frac_bits()) | self.frac_mask()
    }
}

/// How a result is rounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Rounding {
    TiesEven,
    PlusInf,
    MinusInf,
    Zero,
    /// To nearest, ties away from zero (`VRINTA`, `VCVTA`).
    TiesAway,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Zero,
    /// Normal or denormal: `m × 2^e`.
    Finite,
    Inf,
    QNaN,
    SNaN,
}

#[derive(Clone, Copy, Debug)]
struct Unpacked {
    class: Class,
    sign: bool,
    m: u64,
    e: i32,
}

impl Unpacked {
    const fn is_nan(&self) -> bool {
        matches!(self.class, Class::QNaN | Class::SNaN)
    }

    const fn is(&self, c: Class) -> bool {
        self.class as u8 == c as u8
    }

    fn exact(&self) -> Exact {
        Exact {
            sign: self.sign,
            m: u128::from(self.m),
            e: self.e,
            sticky: false,
        }
    }
}

/// `|value| = (m + sticky × ε) × 2^e`, with `m > 0`.
#[derive(Clone, Copy, Debug)]
struct Exact {
    sign: bool,
    m: u128,
    e: i32,
    sticky: bool,
}

/// The bit `m`'s top bit is moved to before rounding or adding: room for 2 bits of carry above it.
const TOP: u32 = 125;

impl Exact {
    fn normalized(mut self) -> Exact {
        let msb = 127 - self.m.leading_zeros();
        if msb < TOP {
            self.m <<= TOP - msb;
            self.e -= (TOP - msb) as i32;
        }
        self
    }
}

/// The FP environment of one operation: the FPSCR it runs under and the flags it raises.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp {
    pub fpscr: u32,
    /// The cumulative bits raised, to be ORed into the FPSCR.
    pub flags: u32,
}

impl Fp {
    pub const fn new(fpscr: u32) -> Fp {
        Fp { fpscr, flags: 0 }
    }

    const fn fz(&self) -> bool {
        self.fpscr & (1 << 24) != 0
    }

    const fn dn(&self) -> bool {
        self.fpscr & (1 << 25) != 0
    }

    const fn ahp(&self) -> bool {
        self.fpscr & (1 << 26) != 0
    }

    /// FPSCR.RMode.
    pub const fn mode(&self) -> Rounding {
        match (self.fpscr >> 22) & 3 {
            0 => Rounding::TiesEven,
            1 => Rounding::PlusInf,
            2 => Rounding::MinusInf,
            _ => Rounding::Zero,
        }
    }

    // ---- unpacking and NaNs ----

    fn unpack(&mut self, fmt: Format, bits: u64) -> Unpacked {
        let f = fmt.frac_bits();
        let sign = bits & fmt.sign_bit() != 0;
        let exp = (bits >> f) & fmt.exp_max();
        let frac = bits & fmt.frac_mask();
        let bias = fmt.bias();
        let finite = |m: u64, e: i32| Unpacked {
            class: Class::Finite,
            sign,
            m,
            e,
        };
        let class = |class| Unpacked {
            class,
            sign,
            m: 0,
            e: 0,
        };
        if exp == 0 {
            if frac == 0 {
                class(Class::Zero)
            } else if self.fz() && fmt != Format::F16 {
                self.flags |= IDC;
                class(Class::Zero)
            } else {
                finite(frac, 1 - bias - f as i32)
            }
        } else if exp == fmt.exp_max() && !(fmt == Format::F16 && self.ahp()) {
            if frac == 0 {
                class(Class::Inf)
            } else if frac >> (f - 1) != 0 {
                class(Class::QNaN)
            } else {
                class(Class::SNaN)
            }
        } else {
            finite(frac | (1 << f), exp as i32 - bias - f as i32)
        }
    }

    /// `FPProcessNaN`.
    fn process_nan(&mut self, fmt: Format, u: &Unpacked, bits: u64) -> u64 {
        if u.is(Class::SNaN) {
            self.flags |= IOC;
        }
        if self.dn() {
            fmt.default_nan()
        } else {
            bits | (1 << (fmt.frac_bits() - 1))
        }
    }

    /// `FPProcessNaNs`, `FPProcessNaNs3`: the first signalling NaN, else the first quiet one.
    fn process_nans(&mut self, fmt: Format, ops: &[(Unpacked, u64)]) -> Option<u64> {
        let pick = ops
            .iter()
            .find(|(u, _)| u.is(Class::SNaN))
            .or_else(|| ops.iter().find(|(u, _)| u.is(Class::QNaN)))?;
        Some(self.process_nan(fmt, &pick.0, pick.1))
    }

    fn invalid(&mut self, fmt: Format) -> u64 {
        self.flags |= IOC;
        fmt.default_nan()
    }

    // ---- rounding ----

    /// `FPRound` of a nonzero exact value.
    fn round(&mut self, fmt: Format, x: Exact, mode: Rounding) -> u64 {
        let x = x.normalized();
        let f = fmt.frac_bits();
        // a sum can carry one bit above TOP
        let exponent = x.e + (127 - x.m.leading_zeros()) as i32;
        let minimum_exp = 1 - fmt.bias();
        if self.fz() && fmt != Format::F16 && exponent < minimum_exp {
            self.flags |= UFC;
            return fmt.zero(x.sign);
        }
        let mut biased_exp = (exponent - minimum_exp + 1).max(0);
        let scale = if biased_exp > 0 {
            exponent
        } else {
            minimum_exp
        } - f as i32;
        let (mut int_mant, cmp, inexact) = split(x.m, x.sticky, scale - x.e);
        if biased_exp == 0 && inexact {
            self.flags |= UFC;
        }
        let up = round_up(mode, cmp, inexact, int_mant & 1 != 0, x.sign);
        if up {
            int_mant += 1;
            if int_mant == 1 << f {
                biased_exp = 1;
            }
            if int_mant == 1 << (f + 1) {
                biased_exp += 1;
                int_mant >>= 1;
            }
        }
        let biased_exp = biased_exp as u64;
        if fmt == Format::F16 && self.ahp() {
            if biased_exp > fmt.exp_max() {
                self.flags |= IOC;
                return fmt.zero(x.sign) | (fmt.sign_bit() - 1);
            }
        } else if biased_exp >= fmt.exp_max() {
            let to_inf = match mode {
                Rounding::TiesEven | Rounding::TiesAway => true,
                Rounding::PlusInf => !x.sign,
                Rounding::MinusInf => x.sign,
                Rounding::Zero => false,
            };
            self.flags |= OFC | IXC;
            return if to_inf {
                fmt.inf(x.sign)
            } else {
                fmt.max_normal(x.sign)
            };
        }
        if inexact {
            self.flags |= IXC;
        }
        fmt.zero(x.sign) | (biased_exp << f) | (int_mant as u64 & fmt.frac_mask())
    }

    /// A sum that may be exactly zero: then `+0`, or `-0` when rounding toward minus infinity.
    fn round_sum(&mut self, fmt: Format, x: Option<Exact>) -> u64 {
        match x {
            Some(x) => self.round(fmt, x, self.mode()),
            None => fmt.zero(self.mode() == Rounding::MinusInf),
        }
    }

    // ---- arithmetic ----

    /// `FPAdd`, or `FPSub` with `negate`.
    pub fn add(&mut self, fmt: Format, a: u64, b: u64, negate: bool) -> u64 {
        let (ua, ub) = (self.unpack(fmt, a), self.unpack(fmt, b));
        if let Some(r) = self.process_nans(fmt, &[(ua, a), (ub, b)]) {
            return r;
        }
        let sb = ub.sign ^ negate;
        let (ia, ib) = (ua.is(Class::Inf), ub.is(Class::Inf));
        if ia && ib && ua.sign != sb {
            return self.invalid(fmt);
        }
        if (ia && !ua.sign) || (ib && !sb) {
            return fmt.inf(false);
        }
        if ia || ib {
            return fmt.inf(true);
        }
        let (za, zb) = (ua.is(Class::Zero), ub.is(Class::Zero));
        if za && zb && ua.sign == sb {
            return fmt.zero(ua.sign);
        }
        let mut eb = ub.exact();
        eb.sign = sb;
        let sum = match (za, zb) {
            (true, true) => None,
            (true, false) => Some(eb),
            (false, true) => Some(ua.exact()),
            (false, false) => add_exact(ua.exact(), eb),
        };
        self.round_sum(fmt, sum)
    }

    /// `FPMul`.
    pub fn mul(&mut self, fmt: Format, a: u64, b: u64) -> u64 {
        let (ua, ub) = (self.unpack(fmt, a), self.unpack(fmt, b));
        if let Some(r) = self.process_nans(fmt, &[(ua, a), (ub, b)]) {
            return r;
        }
        let sign = ua.sign ^ ub.sign;
        let (ia, ib, za, zb) = (
            ua.is(Class::Inf),
            ub.is(Class::Inf),
            ua.is(Class::Zero),
            ub.is(Class::Zero),
        );
        if (ia && zb) || (za && ib) {
            self.invalid(fmt)
        } else if ia || ib {
            fmt.inf(sign)
        } else if za || zb {
            fmt.zero(sign)
        } else {
            self.round(fmt, mul_exact(&ua, &ub), self.mode())
        }
    }

    /// `FPDiv`.
    pub fn div(&mut self, fmt: Format, a: u64, b: u64) -> u64 {
        let (ua, ub) = (self.unpack(fmt, a), self.unpack(fmt, b));
        if let Some(r) = self.process_nans(fmt, &[(ua, a), (ub, b)]) {
            return r;
        }
        let sign = ua.sign ^ ub.sign;
        let (ia, ib, za, zb) = (
            ua.is(Class::Inf),
            ub.is(Class::Inf),
            ua.is(Class::Zero),
            ub.is(Class::Zero),
        );
        if (ia && ib) || (za && zb) {
            self.invalid(fmt)
        } else if ia || zb {
            if !ia {
                self.flags |= DZC;
            }
            fmt.inf(sign)
        } else if za || ib {
            fmt.zero(sign)
        } else {
            // both normalized to 53 bits, the quotient has at least 73
            let (na, nb) = (norm53(ua.m, ua.e), norm53(ub.m, ub.e));
            let num = na.0 << 74;
            let x = Exact {
                sign,
                m: num / nb.0,
                e: na.1 - nb.1 - 74,
                sticky: num % nb.0 != 0,
            };
            self.round(fmt, x, self.mode())
        }
    }

    /// `FPSqrt`.
    pub fn sqrt(&mut self, fmt: Format, a: u64) -> u64 {
        let u = self.unpack(fmt, a);
        match u.class {
            Class::QNaN | Class::SNaN => self.process_nan(fmt, &u, a),
            Class::Zero => fmt.zero(u.sign),
            Class::Inf if !u.sign => fmt.inf(false),
            _ if u.sign => self.invalid(fmt),
            _ => {
                let (mut m, mut e) = norm53(u.m, u.e);
                if e % 2 != 0 {
                    m <<= 1;
                    e -= 1;
                }
                m <<= 72;
                e -= 72;
                let (s, rem) = isqrt(m);
                let x = Exact {
                    sign: false,
                    m: s,
                    e: e / 2,
                    sticky: rem != 0,
                };
                self.round(fmt, x, self.mode())
            }
        }
    }

    /// `FPMulAdd`: `addend + a × b`, rounded once.
    pub fn mul_add(&mut self, fmt: Format, addend: u64, a: u64, b: u64) -> u64 {
        let (uc, ua, ub) = (
            self.unpack(fmt, addend),
            self.unpack(fmt, a),
            self.unpack(fmt, b),
        );
        let (ia, ib, za, zb) = (
            ua.is(Class::Inf),
            ub.is(Class::Inf),
            ua.is(Class::Zero),
            ub.is(Class::Zero),
        );
        let nan = self.process_nans(fmt, &[(uc, addend), (ua, a), (ub, b)]);
        if uc.is(Class::QNaN) && ((ia && zb) || (za && ib)) {
            return self.invalid(fmt);
        }
        if let Some(r) = nan {
            return r;
        }
        let (ic, zc) = (uc.is(Class::Inf), uc.is(Class::Zero));
        let (sp, ip, zp) = (ua.sign ^ ub.sign, ia || ib, za || zb);
        if (ia && zb) || (za && ib) || (ic && ip && uc.sign != sp) {
            return self.invalid(fmt);
        }
        if (ic && !uc.sign) || (ip && !sp) {
            return fmt.inf(false);
        }
        if ic || ip {
            return fmt.inf(true);
        }
        if zc && zp && uc.sign == sp {
            return fmt.zero(uc.sign);
        }
        let sum = match (zc, zp) {
            (true, true) => None,
            (true, false) => Some(mul_exact(&ua, &ub)),
            (false, true) => Some(uc.exact()),
            (false, false) => add_exact(uc.exact(), mul_exact(&ua, &ub)),
        };
        self.round_sum(fmt, sum)
    }

    /// `FPMaxNum` (`max`) or `FPMinNum`.
    pub fn max_min_num(&mut self, fmt: Format, a: u64, b: u64, max: bool) -> u64 {
        let (mut ua, mut ub) = (self.unpack(fmt, a), self.unpack(fmt, b));
        // a quiet NaN loses to a number: it becomes the infinity that does
        let lose = Unpacked {
            class: Class::Inf,
            sign: max,
            m: 0,
            e: 0,
        };
        if ua.is(Class::QNaN) && !ub.is(Class::QNaN) {
            ua = lose;
        } else if ub.is(Class::QNaN) && !ua.is(Class::QNaN) {
            ub = lose;
        }
        if let Some(r) = self.process_nans(fmt, &[(ua, a), (ub, b)]) {
            return r;
        }
        self.pick_max_min(fmt, ua, ub, max)
    }

    /// `FPMax` (`max`) or `FPMin`: a NaN operand gives a NaN.
    pub fn max_min(&mut self, fmt: Format, a: u64, b: u64, max: bool) -> u64 {
        let (ua, ub) = (self.unpack(fmt, a), self.unpack(fmt, b));
        if let Some(r) = self.process_nans(fmt, &[(ua, a), (ub, b)]) {
            return r;
        }
        self.pick_max_min(fmt, ua, ub, max)
    }

    fn pick_max_min(&mut self, fmt: Format, ua: Unpacked, ub: Unpacked, max: bool) -> u64 {
        let first = match compare(&ua, &ub) {
            Ordering::Greater => max,
            Ordering::Less => !max,
            Ordering::Equal => true,
        };
        let pick = if first { ua } else { ub };
        match pick.class {
            Class::Inf => fmt.inf(pick.sign),
            Class::Zero => {
                let (za, zb) = (ua.is(Class::Zero), ub.is(Class::Zero));
                let sign = if za && zb {
                    if max {
                        ua.sign && ub.sign
                    } else {
                        ua.sign || ub.sign
                    }
                } else {
                    pick.sign
                };
                fmt.zero(sign)
            }
            _ => self.round(fmt, pick.exact(), self.mode()),
        }
    }

    /// `FPRecipStep` (`VRECPS`: `2 - a × b`) or, with `sqrt`, `FPRSqrtStep` (`VRSQRTS`: `(3 - a × b) / 2`), the
    /// AArch32 forms: the product is rounded first, and infinity times zero is a zero product (arm32.md §4.6).
    pub fn recip_step(&mut self, fmt: Format, a: u64, b: u64, sqrt: bool) -> u64 {
        let (ua, ub) = (self.unpack(fmt, a), self.unpack(fmt, b));
        if let Some(r) = self.process_nans(fmt, &[(ua, a), (ub, b)]) {
            return r;
        }
        let inf_zero =
            (ua.is(Class::Inf) && ub.is(Class::Zero)) || (ua.is(Class::Zero) && ub.is(Class::Inf));
        let product = if inf_zero {
            fmt.zero(false)
        } else {
            self.mul(fmt, a, b)
        };
        let f = fmt.frac_bits();
        let bias = fmt.bias() as u64;
        if !sqrt {
            let two = (bias + 1) << f;
            return self.add(fmt, two, product, true);
        }
        // FPHalvedSub(3, product): (3 - product) / 2, rounded once
        let up = self.unpack(fmt, product);
        match up.class {
            Class::Inf => fmt.inf(!up.sign),
            Class::Zero => (bias << f) | (1 << (f - 1)),
            _ => {
                let three = Exact {
                    sign: false,
                    m: 3,
                    e: 0,
                    sticky: false,
                };
                let neg = Exact {
                    sign: !up.sign,
                    ..up.exact()
                };
                let half = add_exact(three, neg).map(|x| Exact { e: x.e - 1, ..x });
                self.round_sum(fmt, half)
            }
        }
    }

    /// `FPRecipEstimate` of an f32 (`VRECPE.F32`), the ARMv8.0 table estimate.
    pub fn recip_estimate_f32(&mut self, a: u64) -> u64 {
        let fmt = Format::F32;
        let u = self.unpack(fmt, a);
        match u.class {
            Class::QNaN | Class::SNaN => return self.process_nan(fmt, &u, a),
            Class::Inf => return fmt.zero(u.sign),
            Class::Zero => {
                self.flags |= DZC;
                return fmt.inf(u.sign);
            }
            Class::Finite => {}
        }
        let msb_exp = u.e + (63 - u.m.leading_zeros() as i32);
        if msb_exp < -128 {
            let to_inf = match self.mode() {
                Rounding::TiesEven | Rounding::TiesAway => true,
                Rounding::PlusInf => !u.sign,
                Rounding::MinusInf => u.sign,
                Rounding::Zero => false,
            };
            self.flags |= OFC | IXC;
            return if to_inf {
                fmt.inf(u.sign)
            } else {
                fmt.max_normal(u.sign)
            };
        }
        if self.fz() && msb_exp >= 126 {
            self.flags |= UFC;
            return fmt.zero(u.sign);
        }
        let mask52 = (1u64 << 52) - 1;
        let mut exp = ((a >> 23) & 0xFF) as i32;
        let mut fraction = (a & 0x7F_FFFF) << 29;
        if exp == 0 {
            if fraction >> 51 == 0 {
                exp = -1;
                fraction = (fraction << 2) & mask52;
            } else {
                fraction = (fraction << 1) & mask52;
            }
        }
        let scaled = 0x100 | (fraction >> 44) as u32;
        let mut result_exp = 253 - exp;
        let estimate = u64::from(recip_estimate(scaled));
        let mut fraction = (estimate & 0xFF) << 44;
        if result_exp == 0 {
            fraction = (1 << 51) | (fraction >> 1);
        } else if result_exp == -1 {
            fraction = (1 << 50) | (fraction >> 2);
            result_exp = 0;
        }
        fmt.zero(u.sign) | ((result_exp as u64 & 0xFF) << 23) | (fraction >> 29)
    }

    /// `FPRSqrtEstimate` of an f32 (`VRSQRTE.F32`), the ARMv8.0 table estimate.
    pub fn rsqrt_estimate_f32(&mut self, a: u64) -> u64 {
        let fmt = Format::F32;
        let u = self.unpack(fmt, a);
        match u.class {
            Class::QNaN | Class::SNaN => return self.process_nan(fmt, &u, a),
            Class::Zero => {
                self.flags |= DZC;
                return fmt.inf(u.sign);
            }
            _ if u.sign => return self.invalid(fmt),
            Class::Inf => return fmt.zero(false),
            Class::Finite => {}
        }
        let mask52 = (1u64 << 52) - 1;
        let mut exp = ((a >> 23) & 0xFF) as i32;
        let mut fraction = (a & 0x7F_FFFF) << 29;
        if exp == 0 {
            while fraction >> 51 == 0 {
                fraction = (fraction << 1) & mask52;
                exp -= 1;
            }
            fraction = (fraction << 1) & mask52;
        }
        let scaled = if exp & 1 == 0 {
            0x100 | (fraction >> 44) as u32
        } else {
            0x80 | (fraction >> 45) as u32
        };
        let result_exp = (380 - exp).div_euclid(2);
        let estimate = u64::from(recip_sqrt_estimate(scaled));
        ((result_exp as u64 & 0xFF) << 23) | ((estimate & 0xFF) << 15)
    }

    /// `FPCompare`: the NZCV flags in bits 31:28. `signalling` (`VCMPE`) raises Invalid for any NaN.
    pub fn compare(&mut self, fmt: Format, a: u64, b: u64, signalling: bool) -> u32 {
        let (ua, ub) = (self.unpack(fmt, a), self.unpack(fmt, b));
        if ua.is_nan() || ub.is_nan() {
            if signalling || ua.is(Class::SNaN) || ub.is(Class::SNaN) {
                self.flags |= IOC;
            }
            return 0b0011 << 28;
        }
        match compare(&ua, &ub) {
            Ordering::Equal => 0b0110 << 28,
            Ordering::Less => 0b1000 << 28,
            Ordering::Greater => 0b0010 << 28,
        }
    }

    // ---- conversions ----

    /// `FPConvert` between formats, rounding by the FPSCR.
    pub fn convert(&mut self, from: Format, to: Format, a: u64) -> u64 {
        let u = self.unpack(from, a);
        let alt = to == Format::F16 && self.ahp();
        match u.class {
            Class::QNaN | Class::SNaN => {
                if alt {
                    self.flags |= IOC;
                    return to.zero(u.sign);
                }
                if u.is(Class::SNaN) {
                    self.flags |= IOC;
                }
                if self.dn() {
                    return to.default_nan();
                }
                let (ff, tf) = (from.frac_bits(), to.frac_bits());
                let frac = a & from.frac_mask();
                let frac = if tf > ff {
                    frac << (tf - ff)
                } else {
                    frac >> (ff - tf)
                };
                to.inf(u.sign) | frac | (1 << (tf - 1))
            }
            Class::Inf if alt => {
                self.flags |= IOC;
                to.zero(u.sign) | (to.sign_bit() - 1)
            }
            Class::Inf => to.inf(u.sign),
            Class::Zero => to.zero(u.sign),
            Class::Finite => self.round(to, u.exact(), self.mode()),
        }
    }

    /// `FPRoundInt`: to an integral value in the same format; `exact` (`VRINTX`) raises Inexact.
    pub fn round_int(&mut self, fmt: Format, a: u64, rounding: Rounding, exact: bool) -> u64 {
        let u = self.unpack(fmt, a);
        match u.class {
            Class::QNaN | Class::SNaN => self.process_nan(fmt, &u, a),
            Class::Inf => a,
            Class::Zero => fmt.zero(u.sign),
            Class::Finite if u.e >= 0 => a,
            Class::Finite => {
                let (int, cmp, inexact) = split(u128::from(u.m), false, -u.e);
                let mag = int + u128::from(round_up(rounding, cmp, inexact, int & 1 != 0, u.sign));
                if inexact && exact {
                    self.flags |= IXC;
                }
                if mag == 0 {
                    return fmt.zero(u.sign);
                }
                // an integer below 2^(F+1): exact
                let x = Exact {
                    sign: u.sign,
                    m: mag,
                    e: 0,
                    sticky: false,
                };
                self.round(fmt, x, Rounding::TiesEven)
            }
        }
    }

    /// `FPToFixed`: to a `bits`-wide (16 or 32) integer with `frac` fraction bits, saturating; the result is
    /// sign- or zero-extended to 32 bits.
    pub fn to_fixed(
        &mut self,
        fmt: Format,
        a: u64,
        signed: bool,
        bits: u32,
        frac: u32,
        rounding: Rounding,
    ) -> u32 {
        let u = self.unpack(fmt, a);
        let (min, max): (i128, i128) = if signed {
            (-(1 << (bits - 1)), (1 << (bits - 1)) - 1)
        } else {
            (0, (1 << bits) - 1)
        };
        let (value, inexact) = match u.class {
            Class::QNaN | Class::SNaN => {
                self.flags |= IOC;
                return 0;
            }
            Class::Zero => (0, false),
            Class::Inf => (if u.sign { i128::MIN } else { i128::MAX }, false),
            Class::Finite => {
                let e = u.e + frac as i32;
                let (mag, inexact) = if e >= 0 {
                    let msb = 63 - u.m.leading_zeros() as i32;
                    if msb + e >= 100 {
                        (1u128 << 100, false)
                    } else {
                        (u128::from(u.m) << e, false)
                    }
                } else {
                    let (int, cmp, inexact) = split(u128::from(u.m), false, -e);
                    let up = round_up(rounding, cmp, inexact, int & 1 != 0, u.sign);
                    (int + u128::from(up), inexact)
                };
                let mag = mag as i128;
                (if u.sign { -mag } else { mag }, inexact)
            }
        };
        let clamped = value.clamp(min, max);
        if clamped != value {
            self.flags |= IOC;
        } else if inexact {
            self.flags |= IXC;
        }
        // in range for its width, so this is the sign or zero extension
        clamped as i32 as u32
    }

    /// `FixedToFP`: from a `bits`-wide (16 or 32) integer, the low bits of `x`, with `frac` fraction bits.
    pub fn from_fixed(
        &mut self,
        fmt: Format,
        x: u32,
        signed: bool,
        bits: u32,
        frac: u32,
        rounding: Rounding,
    ) -> u64 {
        let int: i64 = match (bits, signed) {
            (16, true) => i64::from(x as u16 as i16),
            (16, false) => i64::from(x as u16),
            (_, true) => i64::from(x as i32),
            _ => i64::from(x),
        };
        if int == 0 {
            return fmt.zero(false);
        }
        let x = Exact {
            sign: int < 0,
            m: u128::from(int.unsigned_abs()),
            e: -(frac as i32),
            sticky: false,
        };
        self.round(fmt, x, rounding)
    }
}

/// `RecipEstimate`: for `a` in 256..512 (a fraction 0.5 ≤ a / 512 < 1), the 9-bit estimate of its reciprocal.
pub const fn recip_estimate(a: u32) -> u32 {
    let a = a * 2 + 1;
    let b = (1 << 19) / a;
    b.div_ceil(2)
}

/// `RecipSqrtEstimate`: for `a` in 128..512, the 9-bit estimate of its reciprocal square root.
pub const fn recip_sqrt_estimate(a: u32) -> u32 {
    let a = if a < 256 {
        a * 2 + 1
    } else {
        ((a >> 1) << 1) * 2 + 2
    };
    let mut b: u64 = 512;
    while (a as u64) * (b + 1) * (b + 1) < (1 << 28) {
        b += 1;
    }
    b.div_ceil(2) as u32
}

/// `UnsignedRecipEstimate` (`VRECPE.U32`).
pub const fn unsigned_recip_estimate(x: u32) -> u32 {
    if x >> 31 == 0 {
        u32::MAX
    } else {
        (recip_estimate(x >> 23) & 0x1FF) << 23
    }
}

/// `UnsignedRSqrtEstimate` (`VRSQRTE.U32`).
pub const fn unsigned_rsqrt_estimate(x: u32) -> u32 {
    if x >> 30 == 0 {
        u32::MAX
    } else {
        (recip_sqrt_estimate(x >> 23) & 0x1FF) << 23
    }
}

/// `m >> shift` and how the bits shifted out compare with half of the last kept bit; `inexact` if any was set.
fn split(m: u128, sticky: bool, shift: i32) -> (u128, Ordering, bool) {
    if shift <= 0 {
        // only for already integral values; `round` always shifts right
        return (m << (-shift) as u32, Ordering::Less, sticky);
    }
    if shift > 127 {
        // m < 2^126 is below half of 2^shift
        return (0, Ordering::Less, m != 0 || sticky);
    }
    let shift = shift as u32;
    let int = m >> shift;
    let rem = m & ((1u128 << shift) - 1);
    let half = 1u128 << (shift - 1);
    let cmp = match rem.cmp(&half) {
        Ordering::Equal if sticky => Ordering::Greater,
        o => o,
    };
    (int, cmp, rem != 0 || sticky)
}

/// Whether the magnitude rounds up: `cmp` compares the discarded part with half a unit.
const fn round_up(mode: Rounding, cmp: Ordering, inexact: bool, odd: bool, sign: bool) -> bool {
    match mode {
        Rounding::TiesEven => {
            matches!(cmp, Ordering::Greater) || (matches!(cmp, Ordering::Equal) && odd)
        }
        Rounding::TiesAway => !matches!(cmp, Ordering::Less),
        Rounding::PlusInf => inexact && !sign,
        Rounding::MinusInf => inexact && sign,
        Rounding::Zero => false,
    }
}

/// The exact sum of two nonzero exact values, or `None` if it is zero.
fn add_exact(a: Exact, b: Exact) -> Option<Exact> {
    let (a, b) = (a.normalized(), b.normalized());
    let (a, b) = if a.e >= b.e { (a, b) } else { (b, a) };
    let d = (a.e - b.e) as u32;
    let (bm, sticky) = if d == 0 {
        (b.m, false)
    } else if d >= 128 {
        (0, true)
    } else {
        (b.m >> d, b.m & ((1u128 << d) - 1) != 0)
    };
    if a.sign == b.sign {
        return Some(Exact {
            sign: a.sign,
            m: a.m + bm,
            e: a.e,
            sticky,
        });
    }
    // a's exponent is the larger: with d > 0, a.m >= 2^125 > bm, and the sticky part is subtracted as a borrow
    match a.m.cmp(&bm) {
        Ordering::Greater => Some(Exact {
            sign: a.sign,
            m: a.m - bm - u128::from(sticky),
            e: a.e,
            sticky,
        }),
        Ordering::Less => Some(Exact {
            sign: b.sign,
            m: bm - a.m,
            e: a.e,
            sticky: false,
        }),
        Ordering::Equal => None,
    }
}

fn mul_exact(a: &Unpacked, b: &Unpacked) -> Exact {
    Exact {
        sign: a.sign ^ b.sign,
        m: u128::from(a.m) * u128::from(b.m),
        e: a.e + b.e,
        sticky: false,
    }
}

/// `m × 2^e` with `m`'s top bit at 52.
fn norm53(m: u64, e: i32) -> (u128, i32) {
    let msb = 63 - m.leading_zeros() as i32;
    let s = 52 - msb;
    if s >= 0 {
        (u128::from(m) << s, e - s)
    } else {
        (u128::from(m) >> -s, e - s)
    }
}

/// Integer square root and remainder.
fn isqrt(n: u128) -> (u128, u128) {
    let (mut x, mut res) = (n, 0u128);
    let mut bit = 1u128 << 126;
    while bit > n {
        bit >>= 2;
    }
    while bit != 0 {
        if x >= res + bit {
            x -= res + bit;
            res = (res >> 1) + bit;
        } else {
            res >>= 1;
        }
        bit >>= 2;
    }
    (res, x)
}

/// The order of two values that are not NaNs.
fn compare(a: &Unpacked, b: &Unpacked) -> Ordering {
    // -1 for a negative nonzero value, 0 for zero, 1 for a positive nonzero value
    let side = |u: &Unpacked| match (u.class, u.sign) {
        (Class::Zero, _) => 0i8,
        (_, true) => -1,
        _ => 1,
    };
    let (sa, sb) = (side(a), side(b));
    if sa != sb || sa == 0 {
        return sa.cmp(&sb);
    }
    let mag = match (a.class, b.class) {
        (Class::Inf, Class::Inf) => Ordering::Equal,
        (Class::Inf, _) => Ordering::Greater,
        (_, Class::Inf) => Ordering::Less,
        _ => {
            let (x, y) = (a.exact().normalized(), b.exact().normalized());
            x.e.cmp(&y.e).then(x.m.cmp(&y.m))
        }
    };
    if sa < 0 { mag.reverse() } else { mag }
}
