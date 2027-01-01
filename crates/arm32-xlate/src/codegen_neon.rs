// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Advanced SIMD (NEON) IR → AArch64 lowering for [`BlockCx`].
//!
//! Covers all non-crypto Advanced SIMD ops supported by [`arm32_core::neon`], plus `GetV`/`SetV`/`ConstV`,
//! `VGetLane`/`VSetLane`, `VDup`, `VExt`, and `VTbl`/`VTBX`. All floating-point NEON ops switch host `FPCR` to
//! [`FpMode::NeonStd`] (DN=1, FZ=1, RMode=0, AHP kept; arm32.md §4.6).

use arm32_core::decode::{FpRounding, VDiff, VElem, VKind, VOp};
use arm32_core::ir::{VForm, Value};

use crate::codegen::{BlockCx, CodegenError, FpMode, Slot, V27, V28, V29, V30, V31};
use crate::emit_a64::{Arr, VReg, W15, X15};

impl BlockCx<'_> {
    pub(crate) fn emit_get_v(&mut self, q: bool, n: u8, out: Slot) {
        let vr = VReg(n / 2);
        if q {
            self.store_v128(out, vr);
        } else {
            self.e.umov(8, X15, vr, u32::from(n % 2));
            self.store_u64(out, X15);
        }
    }

    pub(crate) fn emit_set_v(&mut self, q: bool, n: u8, val: Value) {
        let vr = VReg(n / 2);
        if q {
            self.load_v128(vr, val);
        } else {
            self.load_u64(X15, val);
            self.e.ins_gp(8, vr, u32::from(n % 2), X15);
        }
    }

    pub(crate) fn emit_const_v(&mut self, q: bool, bits: u128, out: Slot) {
        if !q {
            self.e.mov_imm64(X15, bits as u64);
            self.store_u64(out, X15);
        } else if bits == 0 {
            self.e.movi_zero(out.vreg());
        } else {
            self.e.mov_imm64(X15, bits as u64);
            self.e.ins_gp(8, out.vreg(), 0, X15);
            self.e.mov_imm64(X15, (bits >> 64) as u64);
            self.e.ins_gp(8, out.vreg(), 1, X15);
        }
    }

    pub(crate) fn emit_v_get_lane(&mut self, size: u8, index: u8, vec: Value, out: Slot) {
        let elem_bytes = u32::from(size / 8);
        let s = self.alloc.get(vec);
        let elem_idx = (s.lane * 4) / elem_bytes + u32::from(index);
        if elem_bytes == 8 {
            self.e.umov(8, X15, s.vreg(), elem_idx);
            self.store_u64(out, X15);
        } else {
            self.e.umov(elem_bytes, W15, s.vreg(), elem_idx);
            self.store_u32(out, W15);
        }
    }

    pub(crate) fn emit_v_set_lane(
        &mut self,
        size: u8,
        index: u8,
        vec: Value,
        value: Value,
        out: Slot,
    ) {
        if out.lanes == 2 {
            self.load_u64(X15, vec);
            self.store_u64(out, X15);
        } else {
            self.load_v128(V30, vec);
            self.store_v128(out, V30);
        }
        let elem_bytes = u32::from(size / 8);
        let elem_idx = (out.lane * 4) / elem_bytes + u32::from(index);
        if elem_bytes == 8 {
            self.load_u64(X15, value);
            self.e.ins_gp(8, out.vreg(), elem_idx, X15);
        } else {
            self.load_u32(W15, value);
            self.e.ins_gp(elem_bytes, out.vreg(), elem_idx, W15);
        }
    }

    pub(crate) fn emit_v_dup(&mut self, q: bool, size: u8, value: Value, out: Slot) {
        let arr = match (q, size) {
            (false, 8) => Arr::B8,
            (true, 8) => Arr::B16,
            (false, 16) => Arr::H4,
            (true, 16) => Arr::H8,
            (false, 32) => Arr::S2,
            _ => Arr::S4,
        };
        self.load_u32(W15, value);
        self.e.dup_gp(arr, V30, W15);
        self.store_vec(q, out, V30);
    }

    pub(crate) fn emit_v_ext(&mut self, q: bool, imm4: u8, n: Value, m: Value, out: Slot) {
        self.load_vec(q, V30, n);
        self.load_vec(q, V31, m);
        self.e.ext_v(q, V30, V30, V31, u32::from(imm4));
        self.store_vec(q, out, V30);
    }

    pub(crate) fn emit_v_tbl(
        &mut self,
        len: u8,
        table: [Value; 4],
        index: Value,
        dst: Option<Value>,
        out: Slot,
    ) {
        // Pack 1..=4 D table registers into V27 (d0..d1) and V28 (d2..d3).
        let n = usize::from(len);
        self.load_u64(X15, table[0]);
        self.e.ins_gp(8, V27, 0, X15);
        if n >= 2 {
            self.load_u64(X15, table[1]);
            self.e.ins_gp(8, V27, 1, X15);
        }
        if n >= 3 {
            self.load_u64(X15, table[2]);
            self.e.ins_gp(8, V28, 0, X15);
        }
        if n >= 4 {
            self.load_u64(X15, table[3]);
            self.e.ins_gp(8, V28, 1, X15);
        }
        self.load_vec(false, V29, index);
        // For odd table lengths (1 or 3), mask indices >= 8*len to 0xFF so unused upper half of Q reg is never read
        // (CO-04, #3271 emit_neon.py:117-140).
        if n == 1 || n == 3 {
            self.e.mov_imm32(W15, (n as u32) * 8);
            self.e.dup_gp(Arr::B8, V31, W15);
            // cmhs v31.8b, v29.8b, v31.8b
            self.e.vec_three_same(false, true, 0, 0x07, V31, V29, V31);
            self.e.orr_v(false, V29, V29, V31);
        }
        let q_len = if n <= 2 { 1 } else { 2 };
        if let Some(d) = dst {
            self.load_vec(false, V30, d);
            self.e.tbl(false, true, q_len, V30, V27, V29);
        } else {
            self.e.tbl(false, false, q_len, V30, V27, V29);
        }
        self.store_vec(false, out, V30);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_neon(
        &mut self,
        op: VOp,
        elem: VElem,
        form: VForm,
        a: Value,
        b: Option<Value>,
        acc: Option<Value>,
        out: Slot,
    ) -> Result<(), CodegenError> {
        match form {
            VForm::Same { q } => {
                if matches!(
                    op,
                    VOp::And
                        | VOp::Bic
                        | VOp::Orr
                        | VOp::Orn
                        | VOp::Eor
                        | VOp::Bsl
                        | VOp::Bit
                        | VOp::Bif
                        | VOp::Mvn
                ) {
                    self.emit_neon_bitwise(q, op, a, b, acc, out);
                } else if elem.kind == VKind::Float {
                    self.emit_neon_float(q, op, a, b, acc, out)?;
                } else {
                    self.emit_neon_int_same(q, op, elem, a, b, acc, out)?;
                }
            }
            VForm::Diff(shape) => {
                self.emit_neon_diff(op, elem, shape, a, b.expect("diff b"), acc, out)?;
            }
            VForm::Imm { q, amount } => {
                self.emit_neon_imm(q, op, elem, amount, a, acc, out)?;
            }
            VForm::ImmNarrow { amount } => {
                self.emit_neon_imm_narrow(op, elem, amount, a, out)?;
            }
            VForm::ImmLong { amount } => {
                self.emit_neon_imm_long(op, elem, amount, a, out)?;
            }
            VForm::Narrow => {
                self.emit_neon_narrow(op, elem, a, out)?;
            }
            VForm::Long => {
                if op == VOp::F16ToF32 {
                    self.ensure_fp_mode(FpMode::NeonStd);
                    self.load_vec(false, V28, a);
                    // fcvtl v30.4s, v28.4h
                    self.e.vec_two_misc(false, false, 0, 0x17, V30, V28);
                    self.store_vec(true, out, V30);
                } else {
                    return Err(self.unsupported_neon(op, elem, form));
                }
            }
            VForm::Pair { q, high } => {
                let sz = size_code(elem.size);
                let opc = match (op, high) {
                    (VOp::Uzp, false) => 1,
                    (VOp::Uzp, true) => 5,
                    (VOp::Trn, false) => 2,
                    (VOp::Trn, true) => 6,
                    (VOp::Zip, false) => 3,
                    (VOp::Zip, true) => 7,
                    _ => return Err(self.unsupported_neon(op, elem, form)),
                };
                self.load_vec(q, V28, a);
                self.load_vec(q, V29, b.expect("pair b"));
                self.e.vec_permute(q, sz, opc, V30, V28, V29);
                self.store_vec(q, out, V30);
            }
        }
        Ok(())
    }

    fn unsupported_neon(&self, op: VOp, elem: VElem, form: VForm) -> CodegenError {
        CodegenError::UnsupportedOp {
            key: self.key,
            op: format!("Neon({op:?}, {elem:?}, {form:?})"),
        }
    }

    fn emit_neon_bitwise(
        &mut self,
        q: bool,
        op: VOp,
        a: Value,
        b: Option<Value>,
        acc: Option<Value>,
        out: Slot,
    ) {
        if op == VOp::Mvn {
            self.load_vec(q, V28, a);
            self.e.vec_two_misc(q, true, 0, 0x05, V30, V28);
            self.store_vec(q, out, V30);
            return;
        }
        self.load_vec(q, V28, a);
        self.load_vec(q, V29, b.expect("bitwise b"));
        match op {
            VOp::And => self.e.vec_three_same(q, false, 0, 0x03, V30, V28, V29),
            VOp::Bic => self.e.vec_three_same(q, false, 1, 0x03, V30, V28, V29),
            VOp::Orr => self.e.vec_three_same(q, false, 2, 0x03, V30, V28, V29),
            VOp::Orn => self.e.vec_three_same(q, false, 3, 0x03, V30, V28, V29),
            VOp::Eor => self.e.vec_three_same(q, true, 0, 0x03, V30, V28, V29),
            VOp::Bsl => {
                self.load_vec(q, V30, acc.expect("bsl acc"));
                self.e.vec_three_same(q, true, 1, 0x03, V30, V28, V29);
            }
            VOp::Bit => {
                self.load_vec(q, V30, acc.expect("bit acc"));
                self.e.vec_three_same(q, true, 2, 0x03, V30, V28, V29);
            }
            VOp::Bif => {
                self.load_vec(q, V30, acc.expect("bif acc"));
                self.e.vec_three_same(q, true, 3, 0x03, V30, V28, V29);
            }
            _ => unreachable!("non-bitwise op"),
        }
        self.store_vec(q, out, V30);
    }

    fn emit_neon_float(
        &mut self,
        q: bool,
        op: VOp,
        a: Value,
        b: Option<Value>,
        acc: Option<Value>,
        out: Slot,
    ) -> Result<(), CodegenError> {
        self.ensure_fp_mode(FpMode::NeonStd);
        match op {
            VOp::Add => self.emit_f3(q, false, 0, 0x1A, a, b, out),
            VOp::Sub => self.emit_f3(q, false, 2, 0x1A, a, b, out),
            VOp::Abd => self.emit_f3(q, true, 2, 0x1A, a, b, out),
            VOp::Mul => self.emit_f3(q, true, 0, 0x1B, a, b, out),
            VOp::Max => self.emit_f3(q, false, 0, 0x1E, a, b, out),
            VOp::Min => self.emit_f3(q, false, 2, 0x1E, a, b, out),
            VOp::MaxNm => self.emit_f3(q, false, 0, 0x18, a, b, out),
            VOp::MinNm => self.emit_f3(q, false, 2, 0x18, a, b, out),
            VOp::Ceq => self.emit_f3(q, false, 0, 0x1C, a, b, out),
            VOp::Cge => self.emit_f3(q, true, 0, 0x1C, a, b, out),
            VOp::Cgt => self.emit_f3(q, true, 2, 0x1C, a, b, out),
            VOp::Acge => self.emit_f3(q, true, 0, 0x1D, a, b, out),
            VOp::Acgt => self.emit_f3(q, true, 2, 0x1D, a, b, out),
            VOp::Padd => self.emit_f3(false, true, 0, 0x1A, a, b, out),
            VOp::Pmax => self.emit_f3(false, true, 0, 0x1E, a, b, out),
            VOp::Pmin => self.emit_f3(false, true, 2, 0x1E, a, b, out),
            VOp::Mla | VOp::Mls => {
                // Non-fused `VMLA`/`VMLS.F32`: round product first, then add/sub (arm32.md §4.6).
                self.load_vec(q, V30, acc.expect("mla acc"));
                self.load_vec(q, V28, a);
                self.load_vec(q, V29, b.expect("mla b"));
                self.e.vec_three_same(q, true, 0, 0x1B, V31, V28, V29);
                let sz = if op == VOp::Mla { 0 } else { 2 };
                self.e.vec_three_same(q, false, sz, 0x1A, V30, V30, V31);
                self.store_vec(q, out, V30);
            }
            VOp::Fma | VOp::Fms => {
                self.load_vec(q, V30, acc.expect("fma acc"));
                self.load_vec(q, V28, a);
                self.load_vec(q, V29, b.expect("fma b"));
                let sz = if op == VOp::Fma { 0 } else { 2 };
                self.e.vec_three_same(q, false, sz, 0x19, V30, V28, V29);
                self.store_vec(q, out, V30);
            }
            VOp::Recps | VOp::Rsqrts => {
                self.emit_neon_recip_step(q, op == VOp::Rsqrts, a, b.expect("step b"), out);
            }
            VOp::Abs => self.emit_f2(q, false, 2, 0x0F, a, out),
            VOp::Neg => self.emit_f2(q, true, 2, 0x0F, a, out),
            VOp::CgtZ => self.emit_f2(q, false, 2, 0x0C, a, out),
            VOp::CgeZ => self.emit_f2(q, true, 2, 0x0C, a, out),
            VOp::CeqZ => self.emit_f2(q, false, 2, 0x0D, a, out),
            VOp::CleZ => self.emit_f2(q, true, 2, 0x0D, a, out),
            VOp::CltZ => self.emit_f2(q, false, 2, 0x0E, a, out),
            VOp::Recpe => self.emit_f2(q, false, 2, 0x1D, a, out),
            VOp::Rsqrte => self.emit_f2(q, true, 2, 0x1D, a, out),
            VOp::FloatToInt { signed, rounding } => {
                let u = !signed;
                let (sz, opc) = match rounding {
                    FpRounding::TiesAway => (0, 0x1C),
                    FpRounding::Fpscr | FpRounding::TiesEven => (0, 0x1A),
                    FpRounding::PlusInf => (2, 0x1A),
                    FpRounding::MinusInf => (0, 0x1B),
                    FpRounding::Zero => (2, 0x1B),
                };
                self.emit_f2(q, u, sz, opc, a, out);
            }
            VOp::IntToFloat { signed } => self.emit_f2(q, !signed, 0, 0x1D, a, out),
            VOp::Rint { rounding, exact } => {
                let (u, sz, opc) = match (rounding, exact) {
                    (FpRounding::Fpscr, true) => (true, 0, 0x19), // frintx
                    (FpRounding::Fpscr, false) | (FpRounding::TiesEven, _) => (false, 0, 0x18), // frintn
                    (FpRounding::TiesAway, _) => (true, 0, 0x18), // frinta
                    (FpRounding::Zero, _) => (false, 2, 0x19),    // frintz
                    (FpRounding::MinusInf, _) => (false, 0, 0x19), // frintm
                    (FpRounding::PlusInf, _) => (false, 2, 0x18), // frintp
                };
                self.emit_f2(q, u, sz, opc, a, out);
            }
            _ => {
                return Err(self.unsupported_neon(
                    op,
                    VElem {
                        kind: VKind::Float,
                        size: 32,
                    },
                    VForm::Same { q },
                ));
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_f3(
        &mut self,
        q: bool,
        u: bool,
        sz: u32,
        opc: u32,
        a: Value,
        b: Option<Value>,
        out: Slot,
    ) {
        self.load_vec(q, V28, a);
        self.load_vec(q, V29, b.expect("f3 b"));
        self.e.vec_three_same(q, u, sz, opc, V30, V28, V29);
        self.store_vec(q, out, V30);
    }

    fn emit_f2(&mut self, q: bool, u: bool, sz: u32, opc: u32, a: Value, out: Slot) {
        self.load_vec(q, V28, a);
        self.e.vec_two_misc(q, u, sz, opc, V30, V28);
        self.store_vec(q, out, V30);
    }

    /// `VRECPS`/`VRSQRTS`: round product first, and turn `Inf * (0 or denorm)` into a zero product while preserving
    /// `IDC` on denormals (CO-03, arm32.md §4.6).
    fn emit_neon_recip_step(&mut self, q: bool, sqrt: bool, a: Value, b: Value, out: Slot) {
        let arr_s = if q { Arr::S4 } else { Arr::S2 };
        self.load_vec(q, V29, a);
        self.load_vec(q, V30, b);
        self.e.mov_imm32(W15, 0x7F80_0000);
        self.e.dup_gp(arr_s, V31, W15);

        // Zero `a` where |a| == Inf and exp(b) == 0 (preserves `b` so denormal flush still sets IDC).
        self.e.vec_two_misc(q, false, 2, 0x0F, V27, V29); // fabs v27, v29
        self.e.vec_three_same(q, true, 2, 0x11, V27, V27, V31); // cmeq v27, v27, v31
        self.e.vec_three_same(q, false, 2, 0x11, V28, V30, V31); // cmtst v28, v30, v31
        self.e.vec_three_same(q, false, 1, 0x03, V27, V27, V28); // bic v27, v27, v28
        self.e.vec_three_same(q, false, 1, 0x03, V29, V29, V27); // bic v29, v29, v27

        // Zero `b` where |b| == Inf and exp(a) == 0.
        self.e.vec_two_misc(q, false, 2, 0x0F, V28, V30); // fabs v28, v30
        self.e.vec_three_same(q, true, 2, 0x11, V28, V28, V31); // cmeq v28, v28, v31
        self.e.vec_three_same(q, false, 2, 0x11, V27, V29, V31); // cmtst v27, v29, v31
        self.e.vec_three_same(q, false, 1, 0x03, V28, V28, V27); // bic v28, v28, v27
        self.e.vec_three_same(q, false, 1, 0x03, V30, V30, V28); // bic v30, v30, v28

        // Rounded product: v30 = fmul(v29, v30)
        self.e.vec_three_same(q, true, 0, 0x1B, V30, V29, V30);
        if sqrt {
            self.e.mov_imm32(W15, 3.0f32.to_bits());
            self.e.dup_gp(arr_s, V29, W15);
            self.e.vec_three_same(q, false, 2, 0x1A, V30, V29, V30); // fsub 3.0 - p
            self.e.mov_imm32(W15, 0.5f32.to_bits());
            self.e.dup_gp(arr_s, V29, W15);
            self.e.vec_three_same(q, true, 0, 0x1B, V30, V30, V29); // fmul * 0.5
        } else {
            self.e.mov_imm32(W15, 2.0f32.to_bits());
            self.e.dup_gp(arr_s, V29, W15);
            self.e.vec_three_same(q, false, 2, 0x1A, V30, V29, V30); // fsub 2.0 - p
        }
        self.store_vec(q, out, V30);
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_neon_int_same(
        &mut self,
        q: bool,
        op: VOp,
        elem: VElem,
        a: Value,
        b: Option<Value>,
        acc: Option<Value>,
        out: Slot,
    ) -> Result<(), CodegenError> {
        let sz = size_code(elem.size);
        let unsigned = elem.kind != VKind::Signed;
        // Two-register integer misc ops.
        let misc: Option<(bool, u32, bool)> = match op {
            VOp::Rev64 => Some((false, 0x00, false)),
            VOp::Rev32 => Some((true, 0x00, false)),
            VOp::Rev16 => Some((false, 0x01, false)),
            VOp::Paddl => Some((unsigned, 0x02, false)),
            VOp::Cls => Some((false, 0x04, false)),
            VOp::Clz => Some((true, 0x04, false)),
            VOp::Cnt => Some((false, 0x05, false)),
            VOp::Padal => Some((unsigned, 0x06, true)),
            VOp::Qabs => Some((false, 0x07, false)),
            VOp::Qneg => Some((true, 0x07, false)),
            VOp::CgtZ => Some((false, 0x08, false)),
            VOp::CgeZ => Some((true, 0x08, false)),
            VOp::CeqZ => Some((false, 0x09, false)),
            VOp::CleZ => Some((true, 0x09, false)),
            VOp::CltZ => Some((false, 0x0A, false)),
            VOp::Abs => Some((false, 0x0B, false)),
            VOp::Neg => Some((true, 0x0B, false)),
            VOp::Recpe => Some((false, 0x1C, false)),
            VOp::Rsqrte => Some((true, 0x1C, false)),
            _ => None,
        };
        if let Some((u, opc, needs_acc)) = misc {
            if needs_acc {
                self.load_vec(q, V30, acc.expect("padal acc"));
            }
            self.load_vec(q, V28, a);
            self.e.vec_two_misc(q, u, sz, opc, V30, V28);
            self.store_vec(q, out, V30);
            return Ok(());
        }
        // Three-register integer ops.
        let (u, opc, swap_ab, needs_acc) = match op {
            VOp::Hadd => (unsigned, 0x00, false, false),
            VOp::Qadd => (unsigned, 0x01, false, false),
            VOp::Rhadd => (unsigned, 0x02, false, false),
            VOp::Hsub => (unsigned, 0x04, false, false),
            VOp::Qsub => (unsigned, 0x05, false, false),
            VOp::Cgt => (unsigned, 0x06, false, false),
            VOp::Cge => (unsigned, 0x07, false, false),
            // `VSHL Dd, Dm, Dn`: IR `a` is shift count (`n` -> `vm`), `b` is value (`m` -> `vn`).
            VOp::Shl => (unsigned, 0x08, true, false),
            VOp::Qshl => (unsigned, 0x09, true, false),
            VOp::Rshl => (unsigned, 0x0A, true, false),
            VOp::Qrshl => (unsigned, 0x0B, true, false),
            VOp::Max => (unsigned, 0x0C, false, false),
            VOp::Min => (unsigned, 0x0D, false, false),
            VOp::Abd => (unsigned, 0x0E, false, false),
            VOp::Aba => (unsigned, 0x0F, false, true),
            VOp::Add => (false, 0x10, false, false),
            VOp::Sub => (true, 0x10, false, false),
            VOp::Tst => (false, 0x11, false, false),
            VOp::Ceq => (true, 0x11, false, false),
            VOp::Mla => (false, 0x12, false, true),
            VOp::Mls => (true, 0x12, false, true),
            VOp::Mul => (elem.kind == VKind::Poly, 0x13, false, false),
            VOp::Pmax => (unsigned, 0x14, false, false),
            VOp::Pmin => (unsigned, 0x15, false, false),
            VOp::Qdmulh => (false, 0x16, false, false),
            VOp::Qrdmulh => (true, 0x16, false, false),
            VOp::Padd => (false, 0x17, false, false),
            _ => return Err(self.unsupported_neon(op, elem, VForm::Same { q })),
        };
        if needs_acc {
            self.load_vec(q, V30, acc.expect("int acc"));
        }
        let b = b.expect("int b");
        if swap_ab {
            self.load_vec(q, V28, b);
            self.load_vec(q, V29, a);
        } else {
            self.load_vec(q, V28, a);
            self.load_vec(q, V29, b);
        }
        if !q && elem.size == 64 {
            self.e.scalar_three_same(u, sz, opc, V30, V28, V29);
        } else {
            self.e.vec_three_same(q, u, sz, opc, V30, V28, V29);
        }
        self.store_vec(q, out, V30);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_neon_diff(
        &mut self,
        op: VOp,
        elem: VElem,
        shape: VDiff,
        a: Value,
        b: Value,
        acc: Option<Value>,
        out: Slot,
    ) -> Result<(), CodegenError> {
        let unsigned = elem.kind != VKind::Signed;
        let sz = match shape {
            VDiff::Narrow => size_code(elem.size / 2),
            VDiff::Long | VDiff::Wide => size_code(elem.size),
        };
        let (u, opc, needs_acc) = match op {
            VOp::Addl => (unsigned, 0x0, false),
            VOp::Addw => (unsigned, 0x1, false),
            VOp::Subl => (unsigned, 0x2, false),
            VOp::Subw => (unsigned, 0x3, false),
            VOp::Addhn => (false, 0x4, false),
            VOp::Raddhn => (true, 0x4, false),
            VOp::Abal => (unsigned, 0x5, true),
            VOp::Subhn => (false, 0x6, false),
            VOp::Rsubhn => (true, 0x6, false),
            VOp::Abdl => (unsigned, 0x7, false),
            VOp::Mlal => (unsigned, 0x8, true),
            VOp::Qdmlal => (false, 0x9, true),
            VOp::Mlsl => (unsigned, 0xA, true),
            VOp::Qdmlsl => (false, 0xB, true),
            VOp::Mull if elem.kind == VKind::Poly => (false, 0xE, false),
            VOp::Mull => (unsigned, 0xC, false),
            VOp::Qdmull => (false, 0xD, false),
            _ => return Err(self.unsupported_neon(op, elem, VForm::Diff(shape))),
        };
        let (a_q, b_q, out_q) = match shape {
            VDiff::Long => (false, false, true),
            VDiff::Wide => (true, false, true),
            VDiff::Narrow => (true, true, false),
        };
        if needs_acc {
            self.load_vec(out_q, V30, acc.expect("diff acc"));
        }
        self.load_vec(a_q, V28, a);
        self.load_vec(b_q, V29, b);
        self.e.vec_three_diff(false, u, sz, opc, V30, V28, V29);
        self.store_vec(out_q, out, V30);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_neon_imm(
        &mut self,
        q: bool,
        op: VOp,
        elem: VElem,
        amount: u8,
        a: Value,
        acc: Option<Value>,
        out: Slot,
    ) -> Result<(), CodegenError> {
        let amt = u32::from(amount);
        if elem.kind == VKind::Float {
            self.ensure_fp_mode(FpMode::NeonStd);
            let imm = 64 - amt;
            let (u, opc) = match op {
                VOp::FloatToFixed { signed } => (!signed, 0x1F),
                VOp::FixedToFloat { signed } => (!signed, 0x1C),
                _ => return Err(self.unsupported_neon(op, elem, VForm::Imm { q, amount })),
            };
            self.load_vec(q, V28, a);
            self.e.vec_shift_imm(q, u, imm >> 3, imm & 7, opc, V30, V28);
            self.store_vec(q, out, V30);
            return Ok(());
        }
        let s = u32::from(elem.size);
        let unsigned = elem.kind != VKind::Signed;
        let (u, imm, opc, needs_acc) = match op {
            VOp::Shr => (unsigned, 2 * s - amt, 0x00, false),
            VOp::Sra => (unsigned, 2 * s - amt, 0x02, true),
            VOp::Rshr => (unsigned, 2 * s - amt, 0x04, false),
            VOp::Rsra => (unsigned, 2 * s - amt, 0x06, true),
            VOp::Sri => (true, 2 * s - amt, 0x08, true),
            VOp::Sli => (true, s + amt, 0x0A, true),
            VOp::Shl => (false, s + amt, 0x0A, false),
            VOp::Qshlu => (true, s + amt, 0x0C, false),
            VOp::Qshl => (unsigned, s + amt, 0x0E, false),
            _ => return Err(self.unsupported_neon(op, elem, VForm::Imm { q, amount })),
        };
        if needs_acc {
            self.load_vec(q, V30, acc.expect("shift acc"));
        }
        self.load_vec(q, V28, a);
        if !q && elem.size == 64 {
            self.e.scalar_shift_imm(u, imm >> 3, imm & 7, opc, V30, V28);
        } else {
            self.e.vec_shift_imm(q, u, imm >> 3, imm & 7, opc, V30, V28);
        }
        self.store_vec(q, out, V30);
        Ok(())
    }

    fn emit_neon_imm_narrow(
        &mut self,
        op: VOp,
        elem: VElem,
        amount: u8,
        a: Value,
        out: Slot,
    ) -> Result<(), CodegenError> {
        let s = u32::from(elem.size);
        let imm = s - u32::from(amount);
        let unsigned = elem.kind != VKind::Signed;
        let (u, opc) = match op {
            VOp::Shrn => (false, 0x10),
            VOp::Rshrn => (false, 0x11),
            VOp::Qshrn => (unsigned, 0x12),
            VOp::Qrshrn => (unsigned, 0x13),
            VOp::Qshrun => (true, 0x10),
            VOp::Qrshrun => (true, 0x11),
            _ => return Err(self.unsupported_neon(op, elem, VForm::ImmNarrow { amount })),
        };
        self.load_vec(true, V28, a);
        self.e
            .vec_shift_imm(false, u, imm >> 3, imm & 7, opc, V30, V28);
        self.store_vec(false, out, V30);
        Ok(())
    }

    fn emit_neon_imm_long(
        &mut self,
        op: VOp,
        elem: VElem,
        amount: u8,
        a: Value,
        out: Slot,
    ) -> Result<(), CodegenError> {
        self.load_vec(false, V28, a);
        if op == VOp::Shll && amount == elem.size {
            let sz = size_code(elem.size);
            // shll v30.<t>, v28.<tb>, #<size>
            self.e.vec_two_misc(false, true, sz, 0x13, V30, V28);
        } else if matches!(op, VOp::Movl | VOp::Shll) {
            let imm = u32::from(elem.size) + u32::from(amount);
            let u = elem.kind != VKind::Signed;
            self.e
                .vec_shift_imm(false, u, imm >> 3, imm & 7, 0x14, V30, V28);
        } else {
            return Err(self.unsupported_neon(op, elem, VForm::ImmLong { amount }));
        }
        self.store_vec(true, out, V30);
        Ok(())
    }

    fn emit_neon_narrow(
        &mut self,
        op: VOp,
        elem: VElem,
        a: Value,
        out: Slot,
    ) -> Result<(), CodegenError> {
        if op == VOp::F32ToF16 {
            self.ensure_fp_mode(FpMode::NeonStd);
            self.load_vec(true, V28, a);
            // fcvtn v30.4h, v28.4s
            self.e.vec_two_misc(false, false, 0, 0x16, V30, V28);
            self.store_vec(false, out, V30);
            return Ok(());
        }
        let sz = size_code(elem.size / 2);
        let unsigned = elem.kind != VKind::Signed;
        let (u, opc) = match op {
            VOp::Movn => (false, 0x12),
            VOp::Qmovn => (unsigned, 0x14),
            VOp::Qmovun => (true, 0x12),
            _ => return Err(self.unsupported_neon(op, elem, VForm::Narrow)),
        };
        self.load_vec(true, V28, a);
        self.e.vec_two_misc(false, u, sz, opc, V30, V28);
        self.store_vec(false, out, V30);
        Ok(())
    }
}

const fn size_code(size_bits: u8) -> u32 {
    match size_bits {
        8 => 0,
        16 => 1,
        32 => 2,
        _ => 3,
    }
}
