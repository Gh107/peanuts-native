// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! AArch64 emitter encoding checks against LLVM (`clang --target=aarch64-linux-gnu` + `llvm-objdump`), plus
//! label fixups, immediate helpers and range checks.

use arm32_xlate::emit_a64::*;

#[test]
fn encodings_match_llvm() {
    let cases: &[(u32, u32)] = &[
        // movz w1, #0x1234, lsl #16
        (0x52A2_4681, {
            let mut e = Emitter::new();
            e.movz(false, W1, 0x1234, 16);
            e.words()[0]
        }),
        // movz x2, #0xABCD, lsl #48
        (0xD2F5_79A2, {
            let mut e = Emitter::new();
            e.movz(true, X2, 0xABCD, 48);
            e.words()[0]
        }),
        // movn w3, #0x5678
        (0x128A_CF03, {
            let mut e = Emitter::new();
            e.movn(false, W3, 0x5678, 0);
            e.words()[0]
        }),
        // movk x4, #0x9ABC, lsl #32
        (0xF2D3_5784, {
            let mut e = Emitter::new();
            e.movk(true, X4, 0x9ABC, 32);
            e.words()[0]
        }),
        // add w0, w1, #0x123
        (0x1104_8C20, {
            let mut e = Emitter::new();
            e.add_imm(false, W0, W1, 0x123);
            e.words()[0]
        }),
        // add x0, x1, #0x123, lsl #12
        (0x9144_8C20, {
            let mut e = Emitter::new();
            e.add_imm_lsl12(true, X0, X1, 0x123);
            e.words()[0]
        }),
        // adds x2, x3, #1
        (0xB100_0462, {
            let mut e = Emitter::new();
            e.adds_imm(true, X2, X3, 1);
            e.words()[0]
        }),
        // sub w4, w5, #0x40
        (0x5101_00A4, {
            let mut e = Emitter::new();
            e.sub_imm(false, W4, W5, 0x40);
            e.words()[0]
        }),
        // subs w6, w7, #8
        (0x7100_20E6, {
            let mut e = Emitter::new();
            e.subs_imm(false, W6, W7, 8);
            e.words()[0]
        }),
        // add w0, w1, w2, lsl #5
        (0x0B02_1420, {
            let mut e = Emitter::new();
            e.add_shifted(false, W0, W1, W2, Shift::Lsl, 5);
            e.words()[0]
        }),
        // adds x0, x1, x2, asr #12
        (0xAB82_3020, {
            let mut e = Emitter::new();
            e.adds_shifted(true, X0, X1, X2, Shift::Asr, 12);
            e.words()[0]
        }),
        // sub w3, w4, w5, lsr #3
        (0x4B45_0C83, {
            let mut e = Emitter::new();
            e.sub_shifted(false, W3, W4, W5, Shift::Lsr, 3);
            e.words()[0]
        }),
        // subs w3, w4, w5
        (0x6B05_0083, {
            let mut e = Emitter::new();
            e.subs_shifted(false, W3, W4, W5, Shift::Lsl, 0);
            e.words()[0]
        }),
        // add x16, x28, w1, uxtw
        (0x8B21_4390, {
            let mut e = Emitter::new();
            e.add_uxtw(X16, X28, W1, 0);
            e.words()[0]
        }),
        // add x16, x28, w1, uxtw #2
        (0x8B21_4B90, {
            let mut e = Emitter::new();
            e.add_uxtw(X16, X28, W1, 2);
            e.words()[0]
        }),
        // adc w0, w1, w2
        (0x1A02_0020, {
            let mut e = Emitter::new();
            e.adc(false, W0, W1, W2);
            e.words()[0]
        }),
        // adcs w0, w1, w2
        (0x3A02_0020, {
            let mut e = Emitter::new();
            e.adcs(false, W0, W1, W2);
            e.words()[0]
        }),
        // sbc w0, w1, w2
        (0x5A02_0020, {
            let mut e = Emitter::new();
            e.sbc(false, W0, W1, W2);
            e.words()[0]
        }),
        // sbcs x0, x1, x2
        (0xFA02_0020, {
            let mut e = Emitter::new();
            e.sbcs(true, X0, X1, X2);
            e.words()[0]
        }),
        // and w0, w1, w2, lsl #4
        (0x0A02_1020, {
            let mut e = Emitter::new();
            e.and_shifted(false, W0, W1, W2, Shift::Lsl, 4);
            e.words()[0]
        }),
        // bic w0, w1, w2
        (0x0A22_0020, {
            let mut e = Emitter::new();
            e.bic_shifted(false, W0, W1, W2, Shift::Lsl, 0);
            e.words()[0]
        }),
        // orr x0, x1, x2
        (0xAA02_0020, {
            let mut e = Emitter::new();
            e.orr_shifted(true, X0, X1, X2, Shift::Lsl, 0);
            e.words()[0]
        }),
        // orn w0, w1, w2
        (0x2A22_0020, {
            let mut e = Emitter::new();
            e.orn_shifted(false, W0, W1, W2, Shift::Lsl, 0);
            e.words()[0]
        }),
        // eor x26, x26, x16
        (0xCA10_035A, {
            let mut e = Emitter::new();
            e.eor_shifted(true, X26, X26, X16, Shift::Lsl, 0);
            e.words()[0]
        }),
        // eon w0, w1, w2
        (0x4A22_0020, {
            let mut e = Emitter::new();
            e.eon_shifted(false, W0, W1, W2, Shift::Lsl, 0);
            e.words()[0]
        }),
        // ands w0, w1, w2
        (0x6A02_0020, {
            let mut e = Emitter::new();
            e.ands_shifted(false, W0, W1, W2, Shift::Lsl, 0);
            e.words()[0]
        }),
        // bics w0, w1, w2
        (0x6A22_0020, {
            let mut e = Emitter::new();
            e.bics_shifted(false, W0, W1, W2, Shift::Lsl, 0);
            e.words()[0]
        }),
        // and w17, w16, #0x07C00000
        (0x120A_1211, {
            let mut e = Emitter::new();
            e.and_imm(false, W17, W16, 0x07C0_0000).unwrap();
            e.words()[0]
        }),
        // and w16, w16, #~1
        (0x121F_7A10, {
            let mut e = Emitter::new();
            e.and_imm(false, W16, W16, 0xFFFF_FFFE).unwrap();
            e.words()[0]
        }),
        // orr x0, x1, #0x5555555555555555
        (0xB200_F020, {
            let mut e = Emitter::new();
            e.orr_imm(true, X0, X1, 0x5555_5555_5555_5555).unwrap();
            e.words()[0]
        }),
        // eor w0, w1, #0x00FF00FF
        (0x5200_9C20, {
            let mut e = Emitter::new();
            e.eor_imm(false, W0, W1, 0x00FF_00FF).unwrap();
            e.words()[0]
        }),
        // ands w0, w1, #0xFF
        (0x7200_1C20, {
            let mut e = Emitter::new();
            e.ands_imm(false, W0, W1, 0xFF).unwrap();
            e.words()[0]
        }),
        // sbfm w0, w1, #0, #7
        (0x1300_1C20, {
            let mut e = Emitter::new();
            e.sbfm(false, W0, W1, 0, 7);
            e.words()[0]
        }),
        // bfm w0, w1, #24, #7
        (0x3318_1C20, {
            let mut e = Emitter::new();
            e.bfm(false, W0, W1, 24, 7);
            e.words()[0]
        }),
        // ubfm w0, w1, #8, #15
        (0x5308_3C20, {
            let mut e = Emitter::new();
            e.ubfm(false, W0, W1, 8, 15);
            e.words()[0]
        }),
        // lsl w0, w1, #5
        (0x531B_6820, {
            let mut e = Emitter::new();
            e.lsl_imm(false, W0, W1, 5);
            e.words()[0]
        }),
        // lsr x0, x1, #12
        (0xD34C_FC20, {
            let mut e = Emitter::new();
            e.lsr_imm(true, X0, X1, 12);
            e.words()[0]
        }),
        // asr w0, w1, #31
        (0x131F_7C20, {
            let mut e = Emitter::new();
            e.asr_imm(false, W0, W1, 31);
            e.words()[0]
        }),
        // extr x16, x26, x25, #32
        (0x93D9_8350, {
            let mut e = Emitter::new();
            e.extr(true, X16, X26, X25, 32);
            e.words()[0]
        }),
        // ror w0, w1, #7
        (0x1381_1C20, {
            let mut e = Emitter::new();
            e.ror_imm(false, W0, W1, 7);
            e.words()[0]
        }),
        // udiv w0, w1, w2
        (0x1AC2_0820, {
            let mut e = Emitter::new();
            e.udiv(false, W0, W1, W2);
            e.words()[0]
        }),
        // sdiv w0, w1, w2
        (0x1AC2_0C20, {
            let mut e = Emitter::new();
            e.sdiv(false, W0, W1, W2);
            e.words()[0]
        }),
        // lslv w0, w1, w2
        (0x1AC2_2020, {
            let mut e = Emitter::new();
            e.lslv(false, W0, W1, W2);
            e.words()[0]
        }),
        // lsrv w0, w1, w2
        (0x1AC2_2420, {
            let mut e = Emitter::new();
            e.lsrv(false, W0, W1, W2);
            e.words()[0]
        }),
        // asrv w0, w1, w2
        (0x1AC2_2820, {
            let mut e = Emitter::new();
            e.asrv(false, W0, W1, W2);
            e.words()[0]
        }),
        // rorv w0, w1, w2
        (0x1AC2_2C20, {
            let mut e = Emitter::new();
            e.rorv(false, W0, W1, W2);
            e.words()[0]
        }),
        // rbit w0, w1
        (0x5AC0_0020, {
            let mut e = Emitter::new();
            e.rbit(false, W0, W1);
            e.words()[0]
        }),
        // rev16 w0, w1
        (0x5AC0_0420, {
            let mut e = Emitter::new();
            e.rev16(false, W0, W1);
            e.words()[0]
        }),
        // rev w0, w1
        (0x5AC0_0820, {
            let mut e = Emitter::new();
            e.rev(false, W0, W1);
            e.words()[0]
        }),
        // rev x0, x1
        (0xDAC0_0C20, {
            let mut e = Emitter::new();
            e.rev(true, X0, X1);
            e.words()[0]
        }),
        // rev32 x0, x1
        (0xDAC0_0820, {
            let mut e = Emitter::new();
            e.rev32(X0, X1);
            e.words()[0]
        }),
        // clz w0, w1
        (0x5AC0_1020, {
            let mut e = Emitter::new();
            e.clz(false, W0, W1);
            e.words()[0]
        }),
        // madd w0, w1, w2, w3
        (0x1B02_0C20, {
            let mut e = Emitter::new();
            e.madd(false, W0, W1, W2, W3);
            e.words()[0]
        }),
        // msub w0, w1, w2, w3
        (0x1B02_8C20, {
            let mut e = Emitter::new();
            e.msub(false, W0, W1, W2, W3);
            e.words()[0]
        }),
        // smaddl x0, w1, w2, x3
        (0x9B22_0C20, {
            let mut e = Emitter::new();
            e.smaddl(X0, W1, W2, X3);
            e.words()[0]
        }),
        // umaddl x0, w1, w2, x3
        (0x9BA2_0C20, {
            let mut e = Emitter::new();
            e.umaddl(X0, W1, W2, X3);
            e.words()[0]
        }),
        // smulh x0, x1, x2
        (0x9B42_7C20, {
            let mut e = Emitter::new();
            e.smulh(X0, X1, X2);
            e.words()[0]
        }),
        // umulh x26, x16, x17
        (0x9BD1_7E1A, {
            let mut e = Emitter::new();
            e.umulh(X26, X16, X17);
            e.words()[0]
        }),
        // csel w0, w1, w2, eq
        (0x1A82_0020, {
            let mut e = Emitter::new();
            e.csel(false, W0, W1, W2, Cond::Eq);
            e.words()[0]
        }),
        // csinc w0, w1, w2, ne
        (0x1A82_1420, {
            let mut e = Emitter::new();
            e.csinc(false, W0, W1, W2, Cond::Ne);
            e.words()[0]
        }),
        // csinv w0, w1, w2, cs
        (0x5A82_2020, {
            let mut e = Emitter::new();
            e.csinv(false, W0, W1, W2, Cond::Cs);
            e.words()[0]
        }),
        // csneg w0, w1, w2, lt
        (0x5A82_B420, {
            let mut e = Emitter::new();
            e.csneg(false, W0, W1, W2, Cond::Lt);
            e.words()[0]
        }),
        // cset w0, gt
        (0x1A9F_D7E0, {
            let mut e = Emitter::new();
            e.cset(false, W0, Cond::Gt);
            e.words()[0]
        }),
        // br x27
        (0xD61F_0360, {
            let mut e = Emitter::new();
            e.br(X27);
            e.words()[0]
        }),
        // blr x17
        (0xD63F_0220, {
            let mut e = Emitter::new();
            e.blr(X17);
            e.words()[0]
        }),
        // ret
        (0xD65F_03C0, {
            let mut e = Emitter::new();
            e.ret(X30);
            e.words()[0]
        }),
        // ldr w0, [x19, #0x40]
        (0xB940_4260, {
            let mut e = Emitter::new();
            e.ldr(false, W0, X19, 0x40);
            e.words()[0]
        }),
        // ldr x20, [x19, #0x188]
        (0xF940_C674, {
            let mut e = Emitter::new();
            e.ldr(true, X20, X19, 0x188);
            e.words()[0]
        }),
        // str w17, [x19, #0x1B0]
        (0xB901_B271, {
            let mut e = Emitter::new();
            e.str(false, W17, X19, 0x1B0);
            e.words()[0]
        }),
        // str x16, [x19, #0x1C8]
        (0xF900_E670, {
            let mut e = Emitter::new();
            e.str(true, X16, X19, 0x1C8);
            e.words()[0]
        }),
        // ldrb w0, [x19, #0x58]
        (0x3941_6260, {
            let mut e = Emitter::new();
            e.ldrb(W0, X19, 0x58);
            e.words()[0]
        }),
        // strb w0, [x19, #0x59]
        (0x3901_6660, {
            let mut e = Emitter::new();
            e.strb(W0, X19, 0x59);
            e.words()[0]
        }),
        // ldrsb w0, [x19, #4]
        (0x39C0_1260, {
            let mut e = Emitter::new();
            e.ldrsb(false, W0, X19, 4);
            e.words()[0]
        }),
        // ldrh w0, [x19, #6]
        (0x7940_0E60, {
            let mut e = Emitter::new();
            e.ldrh(W0, X19, 6);
            e.words()[0]
        }),
        // strh w0, [x19, #8]
        (0x7900_1260, {
            let mut e = Emitter::new();
            e.strh(W0, X19, 8);
            e.words()[0]
        }),
        // ldrsh w0, [x19, #10]
        (0x79C0_1660, {
            let mut e = Emitter::new();
            e.ldrsh(false, W0, X19, 10);
            e.words()[0]
        }),
        // ldrsw x0, [x19, #12]
        (0xB980_0E60, {
            let mut e = Emitter::new();
            e.ldrsw(X0, X19, 12);
            e.words()[0]
        }),
        // ldr w0, [x28, w1, uxtw]
        (0xB861_4B80, {
            let mut e = Emitter::new();
            e.ldr_uxtw(false, W0, X28, W1);
            e.words()[0]
        }),
        // str w0, [x28, w1, uxtw]
        (0xB821_4B80, {
            let mut e = Emitter::new();
            e.str_uxtw(false, W0, X28, W1);
            e.words()[0]
        }),
        // ldrb w0, [x28, w1, uxtw]
        (0x3861_4B80, {
            let mut e = Emitter::new();
            e.ldrb_uxtw(W0, X28, W1);
            e.words()[0]
        }),
        // strb w0, [x28, w1, uxtw]
        (0x3821_4B80, {
            let mut e = Emitter::new();
            e.strb_uxtw(W0, X28, W1);
            e.words()[0]
        }),
        // ldrsb w0, [x28, w1, uxtw]
        (0x38E1_4B80, {
            let mut e = Emitter::new();
            e.ldrsb_uxtw(false, W0, X28, W1);
            e.words()[0]
        }),
        // ldrh w0, [x28, w1, uxtw]
        (0x7861_4B80, {
            let mut e = Emitter::new();
            e.ldrh_uxtw(W0, X28, W1);
            e.words()[0]
        }),
        // strh w0, [x28, w1, uxtw]
        (0x7821_4B80, {
            let mut e = Emitter::new();
            e.strh_uxtw(W0, X28, W1);
            e.words()[0]
        }),
        // ldrsh w0, [x28, w1, uxtw]
        (0x78E1_4B80, {
            let mut e = Emitter::new();
            e.ldrsh_uxtw(false, W0, X28, W1);
            e.words()[0]
        }),
        // ldp x19, x20, [sp, #16]
        (0xA941_53F3, {
            let mut e = Emitter::new();
            e.ldp(true, X19, X20, SP, 16);
            e.words()[0]
        }),
        // stp w0, w1, [x19, #0]
        (0x2900_0660, {
            let mut e = Emitter::new();
            e.stp(false, W0, W1, X19, 0);
            e.words()[0]
        }),
        // ldarb w0, [x16]
        (0x08DF_FE00, {
            let mut e = Emitter::new();
            e.ldar(0, W0, X16);
            e.words()[0]
        }),
        // ldarh w0, [x16]
        (0x48DF_FE00, {
            let mut e = Emitter::new();
            e.ldar(1, W0, X16);
            e.words()[0]
        }),
        // ldar w0, [x16]
        (0x88DF_FE00, {
            let mut e = Emitter::new();
            e.ldar(2, W0, X16);
            e.words()[0]
        }),
        // stlrb w0, [x16]
        (0x089F_FE00, {
            let mut e = Emitter::new();
            e.stlr(0, W0, X16);
            e.words()[0]
        }),
        // stlrh w0, [x16]
        (0x489F_FE00, {
            let mut e = Emitter::new();
            e.stlr(1, W0, X16);
            e.words()[0]
        }),
        // stlr w0, [x16]
        (0x889F_FE00, {
            let mut e = Emitter::new();
            e.stlr(2, W0, X16);
            e.words()[0]
        }),
        // ldaxrb w0, [x16]
        (0x085F_FE00, {
            let mut e = Emitter::new();
            e.ldaxr(0, W0, X16);
            e.words()[0]
        }),
        // ldaxrh w0, [x16]
        (0x485F_FE00, {
            let mut e = Emitter::new();
            e.ldaxr(1, W0, X16);
            e.words()[0]
        }),
        // ldaxr w0, [x16]
        (0x885F_FE00, {
            let mut e = Emitter::new();
            e.ldaxr(2, W0, X16);
            e.words()[0]
        }),
        // stlxrb w17, w0, [x16]
        (0x0811_FE00, {
            let mut e = Emitter::new();
            e.stlxr(0, W17, W0, X16);
            e.words()[0]
        }),
        // stlxrh w17, w0, [x16]
        (0x4811_FE00, {
            let mut e = Emitter::new();
            e.stlxr(1, W17, W0, X16);
            e.words()[0]
        }),
        // stlxr w17, w0, [x16]
        (0x8811_FE00, {
            let mut e = Emitter::new();
            e.stlxr(2, W17, W0, X16);
            e.words()[0]
        }),
        // ldaxp w0, w1, [x16]
        (0x887F_8600, {
            let mut e = Emitter::new();
            e.ldaxp32(W0, W1, X16);
            e.words()[0]
        }),
        // stlxp w17, w0, w1, [x16]
        (0x8831_8600, {
            let mut e = Emitter::new();
            e.stlxp32(W17, W0, W1, X16);
            e.words()[0]
        }),
        // clrex
        (0xD503_3F5F, {
            let mut e = Emitter::new();
            e.clrex();
            e.words()[0]
        }),
        // dmb ish
        (0xD503_3BBF, {
            let mut e = Emitter::new();
            e.dmb(11);
            e.words()[0]
        }),
        // dsb sy
        (0xD503_3F9F, {
            let mut e = Emitter::new();
            e.dsb(15);
            e.words()[0]
        }),
        // isb
        (0xD503_3FDF, {
            let mut e = Emitter::new();
            e.isb(15);
            e.words()[0]
        }),
        // mrs x26, nzcv
        (0xD53B_421A, {
            let mut e = Emitter::new();
            e.mrs(X26, SysReg::Nzcv);
            e.words()[0]
        }),
        // msr nzcv, x26
        (0xD51B_421A, {
            let mut e = Emitter::new();
            e.msr(SysReg::Nzcv, X26);
            e.words()[0]
        }),
        // mrs x16, fpcr
        (0xD53B_4410, {
            let mut e = Emitter::new();
            e.mrs(X16, SysReg::Fpcr);
            e.words()[0]
        }),
        // msr fpcr, x16
        (0xD51B_4410, {
            let mut e = Emitter::new();
            e.msr(SysReg::Fpcr, X16);
            e.words()[0]
        }),
        // mrs x16, fpsr
        (0xD53B_4430, {
            let mut e = Emitter::new();
            e.mrs(X16, SysReg::Fpsr);
            e.words()[0]
        }),
        // msr fpsr, x16
        (0xD51B_4430, {
            let mut e = Emitter::new();
            e.msr(SysReg::Fpsr, X16);
            e.words()[0]
        }),
        // mrs x16, cntvct_el0
        (0xD53B_E050, {
            let mut e = Emitter::new();
            e.mrs(X16, SysReg::CntvctEl0);
            e.words()[0]
        }),
        // nop
        (0xD503_201F, {
            let mut e = Emitter::new();
            e.nop();
            e.words()[0]
        }),
        // brk #0x123
        (0xD420_2460, {
            let mut e = Emitter::new();
            e.brk(0x123);
            e.words()[0]
        }),
        // ldr s0, [x19, #0x80]
        (0xBD40_8260, {
            let mut e = Emitter::new();
            e.ldr_v(32, VReg(0), X19, 0x80);
            e.words()[0]
        }),
        // ldr d1, [x19, #0x88]
        (0xFD40_4661, {
            let mut e = Emitter::new();
            e.ldr_v(64, VReg(1), X19, 0x88);
            e.words()[0]
        }),
        // ldr q2, [x19, #0xA0]
        (0x3DC0_2A62, {
            let mut e = Emitter::new();
            e.ldr_v(128, VReg(2), X19, 0xA0);
            e.words()[0]
        }),
        // str s0, [x19, #0x80]
        (0xBD00_8260, {
            let mut e = Emitter::new();
            e.str_v(32, VReg(0), X19, 0x80);
            e.words()[0]
        }),
        // str d1, [x19, #0x88]
        (0xFD00_4661, {
            let mut e = Emitter::new();
            e.str_v(64, VReg(1), X19, 0x88);
            e.words()[0]
        }),
        // str q2, [x19, #0xA0]
        (0x3D80_2A62, {
            let mut e = Emitter::new();
            e.str_v(128, VReg(2), X19, 0xA0);
            e.words()[0]
        }),
        // ldr s0, [x28, w1, uxtw]
        (0xBC61_4B80, {
            let mut e = Emitter::new();
            e.ldr_v_uxtw(32, VReg(0), X28, W1);
            e.words()[0]
        }),
        // ldr d1, [x28, w1, uxtw]
        (0xFC61_4B81, {
            let mut e = Emitter::new();
            e.ldr_v_uxtw(64, VReg(1), X28, W1);
            e.words()[0]
        }),
        // str d1, [x28, w1, uxtw]
        (0xFC21_4B81, {
            let mut e = Emitter::new();
            e.str_v_uxtw(64, VReg(1), X28, W1);
            e.words()[0]
        }),
        // fmov s0, w1
        (0x1E27_0020, {
            let mut e = Emitter::new();
            e.fmov_to_v(false, VReg(0), W1);
            e.words()[0]
        }),
        // fmov d0, x1
        (0x9E67_0020, {
            let mut e = Emitter::new();
            e.fmov_to_v(true, VReg(0), X1);
            e.words()[0]
        }),
        // fmov w0, s1
        (0x1E26_0020, {
            let mut e = Emitter::new();
            e.fmov_from_v(false, W0, VReg(1));
            e.words()[0]
        }),
        // fmov x0, d1
        (0x9E66_0020, {
            let mut e = Emitter::new();
            e.fmov_from_v(true, X0, VReg(1));
            e.words()[0]
        }),
        // fmov s0, s1
        (0x1E20_4020, {
            let mut e = Emitter::new();
            e.fmov_v(false, VReg(0), VReg(1));
            e.words()[0]
        }),
        // fmul s0, s1, s2
        (0x1E22_0820, {
            let mut e = Emitter::new();
            e.fmul(false, VReg(0), VReg(1), VReg(2));
            e.words()[0]
        }),
        // fdiv d0, d1, d2
        (0x1E62_1820, {
            let mut e = Emitter::new();
            e.fdiv(true, VReg(0), VReg(1), VReg(2));
            e.words()[0]
        }),
        // fadd s0, s1, s2
        (0x1E22_2820, {
            let mut e = Emitter::new();
            e.fadd(false, VReg(0), VReg(1), VReg(2));
            e.words()[0]
        }),
        // fsub d0, d1, d2
        (0x1E62_3820, {
            let mut e = Emitter::new();
            e.fsub(true, VReg(0), VReg(1), VReg(2));
            e.words()[0]
        }),
        // fmaxnm s0, s1, s2
        (0x1E22_6820, {
            let mut e = Emitter::new();
            e.fmaxnm(false, VReg(0), VReg(1), VReg(2));
            e.words()[0]
        }),
        // fminnm d0, d1, d2
        (0x1E62_7820, {
            let mut e = Emitter::new();
            e.fminnm(true, VReg(0), VReg(1), VReg(2));
            e.words()[0]
        }),
        // fabs s0, s1
        (0x1E20_C020, {
            let mut e = Emitter::new();
            e.fabs(false, VReg(0), VReg(1));
            e.words()[0]
        }),
        // fneg d0, d1
        (0x1E61_4020, {
            let mut e = Emitter::new();
            e.fneg(true, VReg(0), VReg(1));
            e.words()[0]
        }),
        // fsqrt s0, s1
        (0x1E21_C020, {
            let mut e = Emitter::new();
            e.fsqrt(false, VReg(0), VReg(1));
            e.words()[0]
        }),
        // frintn s0, s1
        (0x1E24_4020, {
            let mut e = Emitter::new();
            e.frintn(false, VReg(0), VReg(1));
            e.words()[0]
        }),
        // frintp s0, s1
        (0x1E24_C020, {
            let mut e = Emitter::new();
            e.frintp(false, VReg(0), VReg(1));
            e.words()[0]
        }),
        // frintm s0, s1
        (0x1E25_4020, {
            let mut e = Emitter::new();
            e.frintm(false, VReg(0), VReg(1));
            e.words()[0]
        }),
        // frintz s0, s1
        (0x1E25_C020, {
            let mut e = Emitter::new();
            e.frintz(false, VReg(0), VReg(1));
            e.words()[0]
        }),
        // frinta s0, s1
        (0x1E26_4020, {
            let mut e = Emitter::new();
            e.frinta(false, VReg(0), VReg(1));
            e.words()[0]
        }),
        // frintx s0, s1
        (0x1E27_4020, {
            let mut e = Emitter::new();
            e.frintx(false, VReg(0), VReg(1));
            e.words()[0]
        }),
        // frinti s0, s1
        (0x1E27_C020, {
            let mut e = Emitter::new();
            e.frinti(false, VReg(0), VReg(1));
            e.words()[0]
        }),
        // fcvt d0, s1
        (0x1E22_C020, {
            let mut e = Emitter::new();
            e.fcvt(0, 1, VReg(0), VReg(1));
            e.words()[0]
        }),
        // fcvt s0, d1
        (0x1E62_4020, {
            let mut e = Emitter::new();
            e.fcvt(1, 0, VReg(0), VReg(1));
            e.words()[0]
        }),
        // fcvt h0, s1
        (0x1E23_C020, {
            let mut e = Emitter::new();
            e.fcvt(0, 3, VReg(0), VReg(1));
            e.words()[0]
        }),
        // fcvt s0, h1
        (0x1EE2_4020, {
            let mut e = Emitter::new();
            e.fcvt(3, 0, VReg(0), VReg(1));
            e.words()[0]
        }),
        // fmadd s0, s1, s2, s3
        (0x1F02_0C20, {
            let mut e = Emitter::new();
            e.fmadd(false, VReg(0), VReg(1), VReg(2), VReg(3));
            e.words()[0]
        }),
        // fmsub d0, d1, d2, d3
        (0x1F42_8C20, {
            let mut e = Emitter::new();
            e.fmsub(true, VReg(0), VReg(1), VReg(2), VReg(3));
            e.words()[0]
        }),
        // fcmp s0, s1
        (0x1E21_2000, {
            let mut e = Emitter::new();
            e.fcmp(false, VReg(0), VReg(1), false);
            e.words()[0]
        }),
        // fcmpe d0, d1
        (0x1E61_2010, {
            let mut e = Emitter::new();
            e.fcmp(true, VReg(0), VReg(1), true);
            e.words()[0]
        }),
        // fcmp s0, #0.0
        (0x1E20_2008, {
            let mut e = Emitter::new();
            e.fcmp_zero(false, VReg(0), false);
            e.words()[0]
        }),
        // fcmpe d0, #0.0
        (0x1E60_2018, {
            let mut e = Emitter::new();
            e.fcmp_zero(true, VReg(0), true);
            e.words()[0]
        }),
        // fcvtzs w0, s1
        (0x1E38_0020, {
            let mut e = Emitter::new();
            e.fcvtzs(false, false, W0, VReg(1));
            e.words()[0]
        }),
        // fcvtzu w0, d1
        (0x1E79_0020, {
            let mut e = Emitter::new();
            e.fcvtzu(false, true, W0, VReg(1));
            e.words()[0]
        }),
        // scvtf s0, w1
        (0x1E22_0020, {
            let mut e = Emitter::new();
            e.scvtf(false, false, VReg(0), W1);
            e.words()[0]
        }),
        // ucvtf d0, w1
        (0x1E63_0020, {
            let mut e = Emitter::new();
            e.ucvtf(false, true, VReg(0), W1);
            e.words()[0]
        }),
        // dup v0.4s, w1
        (0x4E04_0C20, {
            let mut e = Emitter::new();
            e.dup_gp(Arr::S4, VReg(0), W1);
            e.words()[0]
        }),
        // dup v0.8b, w1
        (0x0E01_0C20, {
            let mut e = Emitter::new();
            e.dup_gp(Arr::B8, VReg(0), W1);
            e.words()[0]
        }),
        // umov w0, v1.h[2]
        (0x0E0A_3C20, {
            let mut e = Emitter::new();
            e.umov(2, W0, VReg(1), 2);
            e.words()[0]
        }),
        // umov x0, v1.d[1]
        (0x4E18_3C20, {
            let mut e = Emitter::new();
            e.umov(8, X0, VReg(1), 1);
            e.words()[0]
        }),
        // ins v0.s[3], w1
        (0x4E1C_1C20, {
            let mut e = Emitter::new();
            e.ins_gp(4, VReg(0), 3, W1);
            e.words()[0]
        }),
        // ext v0.16b, v1.16b, v2.16b, #5
        (0x6E02_2820, {
            let mut e = Emitter::new();
            e.ext_v(true, VReg(0), VReg(1), VReg(2), 5);
            e.words()[0]
        }),
        // tbl v0.8b, {v1.16b, v2.16b}, v3.8b
        (0x0E03_2020, {
            let mut e = Emitter::new();
            e.tbl(false, false, 2, VReg(0), VReg(1), VReg(3));
            e.words()[0]
        }),
        // tbx v0.8b, {v1.16b, v2.16b, v3.16b, v4.16b}, v5.8b
        (0x0E05_7020, {
            let mut e = Emitter::new();
            e.tbl(false, true, 4, VReg(0), VReg(1), VReg(5));
            e.words()[0]
        }),
        // movi v0.2d, #0
        (0x6F00_E400, {
            let mut e = Emitter::new();
            e.movi_zero(VReg(0));
            e.words()[0]
        }),
        // orr v0.16b, v1.16b, v2.16b
        (0x4EA2_1C20, {
            let mut e = Emitter::new();
            e.orr_v(true, VReg(0), VReg(1), VReg(2));
            e.words()[0]
        }),
        // fcvtns w0, s1
        (0x1E20_0020, {
            let mut e = Emitter::new();
            e.fcvtns(false, false, W0, VReg(1));
            e.words()[0]
        }),
        // fcvtnu w0, d1
        (0x1E61_0020, {
            let mut e = Emitter::new();
            e.fcvtnu(false, true, W0, VReg(1));
            e.words()[0]
        }),
        // fcvtns x0, s1
        (0x9E20_0020, {
            let mut e = Emitter::new();
            e.fcvtns(true, false, X0, VReg(1));
            e.words()[0]
        }),
        // fcvtnu x0, d1
        (0x9E61_0020, {
            let mut e = Emitter::new();
            e.fcvtnu(true, true, X0, VReg(1));
            e.words()[0]
        }),
        // fcvtas w0, s1
        (0x1E24_0020, {
            let mut e = Emitter::new();
            e.fcvtas(false, false, W0, VReg(1));
            e.words()[0]
        }),
        // fcvtau w0, d1
        (0x1E65_0020, {
            let mut e = Emitter::new();
            e.fcvtau(false, true, W0, VReg(1));
            e.words()[0]
        }),
        // fcvtas x0, s1
        (0x9E24_0020, {
            let mut e = Emitter::new();
            e.fcvtas(true, false, X0, VReg(1));
            e.words()[0]
        }),
        // fcvtau x0, d1
        (0x9E65_0020, {
            let mut e = Emitter::new();
            e.fcvtau(true, true, X0, VReg(1));
            e.words()[0]
        }),
        // fcvtps w0, s1
        (0x1E28_0020, {
            let mut e = Emitter::new();
            e.fcvtps(false, false, W0, VReg(1));
            e.words()[0]
        }),
        // fcvtpu w0, d1
        (0x1E69_0020, {
            let mut e = Emitter::new();
            e.fcvtpu(false, true, W0, VReg(1));
            e.words()[0]
        }),
        // fcvtps x0, s1
        (0x9E28_0020, {
            let mut e = Emitter::new();
            e.fcvtps(true, false, X0, VReg(1));
            e.words()[0]
        }),
        // fcvtpu x0, d1
        (0x9E69_0020, {
            let mut e = Emitter::new();
            e.fcvtpu(true, true, X0, VReg(1));
            e.words()[0]
        }),
        // fcvtms w0, s1
        (0x1E30_0020, {
            let mut e = Emitter::new();
            e.fcvtms(false, false, W0, VReg(1));
            e.words()[0]
        }),
        // fcvtmu w0, d1
        (0x1E71_0020, {
            let mut e = Emitter::new();
            e.fcvtmu(false, true, W0, VReg(1));
            e.words()[0]
        }),
        // fcvtms x0, s1
        (0x9E30_0020, {
            let mut e = Emitter::new();
            e.fcvtms(true, false, X0, VReg(1));
            e.words()[0]
        }),
        // fcvtmu x0, d1
        (0x9E71_0020, {
            let mut e = Emitter::new();
            e.fcvtmu(true, true, X0, VReg(1));
            e.words()[0]
        }),
        // fcvtzs w0, s1, #1
        (0x1E18_FC20, {
            let mut e = Emitter::new();
            e.fcvtzs_fixed(false, false, W0, VReg(1), 1);
            e.words()[0]
        }),
        // fcvtzs w0, d1, #16
        (0x1E58_C020, {
            let mut e = Emitter::new();
            e.fcvtzs_fixed(false, true, W0, VReg(1), 16);
            e.words()[0]
        }),
        // fcvtzs x0, s1, #1
        (0x9E18_FC20, {
            let mut e = Emitter::new();
            e.fcvtzs_fixed(true, false, X0, VReg(1), 1);
            e.words()[0]
        }),
        // fcvtzs x0, d1, #16
        (0x9E58_C020, {
            let mut e = Emitter::new();
            e.fcvtzs_fixed(true, true, X0, VReg(1), 16);
            e.words()[0]
        }),
        // fcvtzu w0, s1, #32
        (0x1E19_8020, {
            let mut e = Emitter::new();
            e.fcvtzu_fixed(false, false, W0, VReg(1), 32);
            e.words()[0]
        }),
        // fcvtzu w0, d1, #5
        (0x1E59_EC20, {
            let mut e = Emitter::new();
            e.fcvtzu_fixed(false, true, W0, VReg(1), 5);
            e.words()[0]
        }),
        // fcvtzu x0, s1, #32
        (0x9E19_8020, {
            let mut e = Emitter::new();
            e.fcvtzu_fixed(true, false, X0, VReg(1), 32);
            e.words()[0]
        }),
        // fcvtzu x0, d1, #5
        (0x9E59_EC20, {
            let mut e = Emitter::new();
            e.fcvtzu_fixed(true, true, X0, VReg(1), 5);
            e.words()[0]
        }),
        // scvtf s0, w1, #1
        (0x1E02_FC20, {
            let mut e = Emitter::new();
            e.scvtf_fixed(false, false, VReg(0), W1, 1);
            e.words()[0]
        }),
        // scvtf d0, w1, #16
        (0x1E42_C020, {
            let mut e = Emitter::new();
            e.scvtf_fixed(false, true, VReg(0), W1, 16);
            e.words()[0]
        }),
        // scvtf s0, x1, #1
        (0x9E02_FC20, {
            let mut e = Emitter::new();
            e.scvtf_fixed(true, false, VReg(0), X1, 1);
            e.words()[0]
        }),
        // scvtf d0, x1, #16
        (0x9E42_C020, {
            let mut e = Emitter::new();
            e.scvtf_fixed(true, true, VReg(0), X1, 16);
            e.words()[0]
        }),
        // ucvtf s0, w1, #32
        (0x1E03_8020, {
            let mut e = Emitter::new();
            e.ucvtf_fixed(false, false, VReg(0), W1, 32);
            e.words()[0]
        }),
        // ucvtf d0, w1, #5
        (0x1E43_EC20, {
            let mut e = Emitter::new();
            e.ucvtf_fixed(false, true, VReg(0), W1, 5);
            e.words()[0]
        }),
        // ucvtf s0, x1, #32
        (0x9E03_8020, {
            let mut e = Emitter::new();
            e.ucvtf_fixed(true, false, VReg(0), X1, 32);
            e.words()[0]
        }),
        // ucvtf d0, x1, #5
        (0x9E43_EC20, {
            let mut e = Emitter::new();
            e.ucvtf_fixed(true, true, VReg(0), X1, 5);
            e.words()[0]
        }),
        // fcvt h0, d1
        (0x1E63_C020, {
            let mut e = Emitter::new();
            e.fcvt(1, 3, VReg(0), VReg(1));
            e.words()[0]
        }),
        // fcvt d0, h1
        (0x1EE2_C020, {
            let mut e = Emitter::new();
            e.fcvt(3, 1, VReg(0), VReg(1));
            e.words()[0]
        }),
        // umov w0, v1.h[0]
        (0x0E02_3C20, {
            let mut e = Emitter::new();
            e.umov(2, W0, VReg(1), 0);
            e.words()[0]
        }),
        // ins v0.h[0], w1
        (0x4E02_1C20, {
            let mut e = Emitter::new();
            e.ins_gp(2, VReg(0), 0, W1);
            e.words()[0]
        }),
        // cmhs v0.8b, v1.8b, v2.8b
        (0x2E22_3C20, {
            let mut e = Emitter::new();
            e.vec_three_same(false, true, 0, 0x07, VReg(0), VReg(1), VReg(2));
            e.words()[0]
        }),
        // fadd v0.4s, v1.4s, v2.4s
        (0x4E22_D420, {
            let mut e = Emitter::new();
            e.vec_three_same(true, false, 0, 0x1A, VReg(0), VReg(1), VReg(2));
            e.words()[0]
        }),
        // fmla v0.4s, v1.4s, v2.4s
        (0x4E22_CC20, {
            let mut e = Emitter::new();
            e.vec_three_same(true, false, 0, 0x19, VReg(0), VReg(1), VReg(2));
            e.words()[0]
        }),
        // add d0, d1, d2
        (0x5EE2_8420, {
            let mut e = Emitter::new();
            e.scalar_three_same(false, 3, 0x10, VReg(0), VReg(1), VReg(2));
            e.words()[0]
        }),
        // sqshl d0, d1, d2
        (0x5EE2_4C20, {
            let mut e = Emitter::new();
            e.scalar_three_same(false, 3, 0x09, VReg(0), VReg(1), VReg(2));
            e.words()[0]
        }),
        // rev64 v0.8b, v1.8b
        (0x0E20_0820, {
            let mut e = Emitter::new();
            e.vec_two_misc(false, false, 0, 0x00, VReg(0), VReg(1));
            e.words()[0]
        }),
        // sadalp v0.4h, v1.8b
        (0x0E20_6820, {
            let mut e = Emitter::new();
            e.vec_two_misc(false, false, 0, 0x06, VReg(0), VReg(1));
            e.words()[0]
        }),
        // sqxtun v0.8b, v1.8h
        (0x2E21_2820, {
            let mut e = Emitter::new();
            e.vec_two_misc(false, true, 0, 0x12, VReg(0), VReg(1));
            e.words()[0]
        }),
        // shll v0.8h, v1.8b, #8
        (0x2E21_3820, {
            let mut e = Emitter::new();
            e.vec_two_misc(false, true, 0, 0x13, VReg(0), VReg(1));
            e.words()[0]
        }),
        // fcvtn v0.4h, v1.4s
        (0x0E21_6820, {
            let mut e = Emitter::new();
            e.vec_two_misc(false, false, 0, 0x16, VReg(0), VReg(1));
            e.words()[0]
        }),
        // fcvtl v0.4s, v1.4h
        (0x0E21_7820, {
            let mut e = Emitter::new();
            e.vec_two_misc(false, false, 0, 0x17, VReg(0), VReg(1));
            e.words()[0]
        }),
        // frintn v0.4s, v1.4s
        (0x4E21_8820, {
            let mut e = Emitter::new();
            e.vec_two_misc(true, false, 0, 0x18, VReg(0), VReg(1));
            e.words()[0]
        }),
        // fcvtzs v0.4s, v1.4s
        (0x4EA1_B820, {
            let mut e = Emitter::new();
            e.vec_two_misc(true, false, 2, 0x1B, VReg(0), VReg(1));
            e.words()[0]
        }),
        // sqdmlal v0.4s, v1.4h, v2.4h
        (0x0E62_9020, {
            let mut e = Emitter::new();
            e.vec_three_diff(false, false, 1, 0x9, VReg(0), VReg(1), VReg(2));
            e.words()[0]
        }),
        // pmull v0.8h, v1.8b, v2.8b
        (0x0E22_E020, {
            let mut e = Emitter::new();
            e.vec_three_diff(false, false, 0, 0xE, VReg(0), VReg(1), VReg(2));
            e.words()[0]
        }),
        // sshr v0.8b, v1.8b, #1
        (0x0F0F_0420, {
            let mut e = Emitter::new();
            e.vec_shift_imm(false, false, 1, 7, 0x00, VReg(0), VReg(1));
            e.words()[0]
        }),
        // sqrshrun v0.8b, v1.8h, #1
        (0x2F0F_8C20, {
            let mut e = Emitter::new();
            e.vec_shift_imm(false, true, 1, 7, 0x11, VReg(0), VReg(1));
            e.words()[0]
        }),
        // sshll v0.8h, v1.8b, #1
        (0x0F09_A420, {
            let mut e = Emitter::new();
            e.vec_shift_imm(false, false, 1, 1, 0x14, VReg(0), VReg(1));
            e.words()[0]
        }),
        // fcvtzs v0.4s, v1.4s, #1
        (0x4F3F_FC20, {
            let mut e = Emitter::new();
            e.vec_shift_imm(true, false, 7, 7, 0x1F, VReg(0), VReg(1));
            e.words()[0]
        }),
        // sshr d0, d1, #1
        (0x5F7F_0420, {
            let mut e = Emitter::new();
            e.scalar_shift_imm(false, 15, 7, 0x00, VReg(0), VReg(1));
            e.words()[0]
        }),
        // sli d0, d1, #1
        (0x7F41_5420, {
            let mut e = Emitter::new();
            e.scalar_shift_imm(true, 8, 1, 0x0A, VReg(0), VReg(1));
            e.words()[0]
        }),
        // uzp1 v0.8b, v1.8b, v2.8b
        (0x0E02_1820, {
            let mut e = Emitter::new();
            e.vec_permute(false, 0, 1, VReg(0), VReg(1), VReg(2));
            e.words()[0]
        }),
        // trn2 v0.8b, v1.8b, v2.8b
        (0x0E02_6820, {
            let mut e = Emitter::new();
            e.vec_permute(false, 0, 6, VReg(0), VReg(1), VReg(2));
            e.words()[0]
        }),
        // zip1 v0.8b, v1.8b, v2.8b
        (0x0E02_3820, {
            let mut e = Emitter::new();
            e.vec_permute(false, 0, 3, VReg(0), VReg(1), VReg(2));
            e.words()[0]
        }),
    ];
    for (i, &(want, got)) in cases.iter().enumerate() {
        assert_eq!(got, want, "case {i}: got {got:#010x}, want {want:#010x}");
    }
}

#[test]
fn logical_imm_rejects_unrepresentable_values() {
    assert!(encode_logical_imm(0, false).is_none());
    assert!(encode_logical_imm(u32::MAX as u64, false).is_none());
    assert!(encode_logical_imm(0, true).is_none());
    assert!(encode_logical_imm(u64::MAX, true).is_none());
    assert!(encode_logical_imm(0x1234, false).is_none());
    assert!(encode_logical_imm(0x07C0_0000, false).is_some());
    assert!(encode_logical_imm(0xAAAA_5555_AAAA_5555, true).is_none());
    assert!(encode_logical_imm(0x5555_5555_5555_5555, true).is_some());
}

#[test]
fn labels_patch_forward_and_backward() {
    let mut e = Emitter::new();
    let fwd = e.new_label();
    let back = e.new_label();
    e.bind(back);
    e.nop();
    e.b(fwd);
    e.b_cond(Cond::Eq, back);
    e.cbz(false, W0, fwd);
    e.cbnz(true, X1, back);
    e.tbz(X2, 33, fwd);
    e.tbnz(W3, 5, back);
    e.adr(X16, fwd);
    e.bind(fwd);
    e.ret(X30);
    let bytes = e.finish().unwrap();
    assert_eq!(bytes.len(), 9 * 4);

    // Check b fwd (+7 words), b.eq back (-2 words), adr fwd (+2 words = +8 bytes).
    let w = |i: usize| u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
    assert_eq!(w(1), 0x1400_0007);
    assert_eq!(w(2), 0x54FF_FFC0);
    assert_eq!(w(7), 0x1000_0030);
}

#[test]
fn unbound_label_and_out_of_range_error() {
    let mut e = Emitter::new();
    let l = e.new_label();
    e.b(l);
    assert!(matches!(e.finish(), Err(EmitError::UnboundLabel(0))));

    let mut e = Emitter::new();
    assert!(matches!(
        e.adrp_delta(X0, 1 << 20),
        Err(EmitError::OutOfRange { kind: "ADRP", .. })
    ));
}

/// Decodes the branch or address form at word `i` (B, B.cond, CBZ/CBNZ, TBZ/TBNZ, ADR, or ADRP followed by ADD) and returns
/// the byte offset it reaches, assuming the buffer starts on a 4 KiB boundary.
fn reach(w: &[u32], i: usize) -> usize {
    let sx = |v: u32, bits: u32| ((v << (32 - bits)) as i32 >> (32 - bits)) as i64;
    let here = (i * 4) as i64;
    let x = w[i];
    let to = if x & 0xFC00_0000 == 0x1400_0000 {
        here + sx(x & 0x03FF_FFFF, 26) * 4
    } else if x & 0xFF00_0010 == 0x5400_0000 || x & 0x7E00_0000 == 0x3400_0000 {
        here + sx((x >> 5) & 0x7_FFFF, 19) * 4
    } else if x & 0x7E00_0000 == 0x3600_0000 {
        here + sx((x >> 5) & 0x3FFF, 14) * 4
    } else if x & 0x9F00_0000 == 0x1000_0000 {
        here + sx(((x >> 5) & 0x7_FFFF) << 2 | (x >> 29) & 3, 21)
    } else if x & 0x9F00_0000 == 0x9000_0000 {
        let page = sx(((x >> 5) & 0x7_FFFF) << 2 | (x >> 29) & 3, 21) << 12;
        let add = w[i + 1];
        assert_eq!(add & 0xFFC0_0000, 0x9100_0000, "ADD after ADRP");
        (here & !0xFFF) + page + i64::from((add >> 10) & 0xFFF)
    } else {
        panic!("word {i} is {x:#010x}, not a branch or address form");
    };
    to as usize
}

/// Follows unconditional `B` veneers from byte offset `at` to the first word that is not one.
fn through_veneers(w: &[u32], mut at: usize) -> usize {
    while w[at / 4] & 0xFC00_0000 == 0x1400_0000 {
        at = reach(w, at / 4);
    }
    at
}

fn words_of(bytes: &[u8]) -> Vec<u32> {
    bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect()
}

const MARK: u32 = 0xD280_2460; // movz x0, #0x123: the target's first word

/// Forward B.cond, CBZ, CBNZ and ADR past ±1 MiB reach their target through island
/// veneers; backward ones past ±1 MiB become an inverted skip and a B, or ADRP and ADD. The code between islands
/// falls through each island.
#[test]
fn branches_relax_past_one_mebibyte() {
    let mut e = Emitter::new();
    let fwd = e.new_label();
    let back = e.new_label();
    e.bind(back);
    e.emit(MARK);
    let sites = [
        e.word_len(),
        e.word_len() + 1,
        e.word_len() + 2,
        e.word_len() + 3,
    ];
    e.b_cond(Cond::Ne, fwd);
    e.cbz(false, W15, fwd);
    e.cbnz(true, X15, fwd);
    e.adr(X25, fwd);
    let mut islands = 0;
    // 1.5 MiB of NOPs, with an island point every 64 KiB.
    for chunk in 0..24 {
        for _ in 0..(64 * 1024 / 4) {
            e.nop();
        }
        if !e.island(64 * 1024).is_empty() {
            islands += 1;
        }
        let _ = chunk;
    }
    assert!(islands >= 1, "no island was placed");
    let back_sites = e.word_len();
    e.b_cond(Cond::Eq, back);
    e.cbz(false, W15, back);
    e.cbnz(false, W15, back);
    e.adr(X25, back);
    let fwd_at = e.offset_bytes();
    e.bind(fwd);
    e.emit(MARK);
    let w = words_of(&e.finish().unwrap());

    for &i in &sites {
        assert_eq!(through_veneers(&w, reach(&w, i)), fwd_at, "site {i}");
    }
    // Each island starts with a B over itself, so straight-line code runs past it.
    let mut i = sites[3] + 1;
    while i < back_sites {
        if w[i] == 0xD503_201F {
            i += 1;
            continue;
        }
        let over = reach(&w, i) / 4;
        assert!(
            over > i
                && w[i + 1..over]
                    .iter()
                    .all(|&x| x & 0xFC00_0000 == 0x1400_0000)
        );
        i = over;
    }
    // Backward: B.ne +8; B back / CBNZ +8; B back / CBZ +8; B back / ADRP; ADD.
    let j = back_sites;
    assert_eq!(w[j], 0x5400_0041, "b.ne +8");
    assert_eq!(reach(&w, j + 1), 0);
    assert_eq!(w[j + 2], 0x3500_004F, "cbnz w15, +8");
    assert_eq!(reach(&w, j + 3), 0);
    assert_eq!(w[j + 4], 0x3400_004F, "cbz w15, +8");
    assert_eq!(reach(&w, j + 5), 0);
    assert_eq!(reach(&w, j + 6), 0, "adrp/add back");
    assert_eq!(w[j + 6] & 0x1F, 25);
    assert_eq!(w[j + 8], MARK);
}

/// Forward B past ±128 MiB chains through two or more veneers; nothing at risk means no island at all.
#[test]
fn unconditional_branches_chain_past_128_mebibytes() {
    let mut e = Emitter::new();
    assert!(e.island(1 << 20).is_empty());
    let fwd = e.new_label();
    e.b(fwd);
    let mut veneers = 0;
    for _ in 0..(132 * 1024 * 1024 / (256 * 1024)) {
        for _ in 0..(256 * 1024 / 4) {
            e.nop();
        }
        // Conservatively reserve 64 MiB to force two relays without doubling test memory.
        veneers += e.island(64 * 1024 * 1024).len();
    }
    let fwd_at = e.offset_bytes();
    e.bind(fwd);
    e.emit(MARK);
    let w = words_of(&e.finish().unwrap());
    assert_eq!(through_veneers(&w, reach(&w, 0)), fwd_at);
    assert!(veneers >= 2);
    assert_eq!(e_hops(&w), veneers + 1);
}

/// Counts the B hops from word 0 to the first non-B word.
fn e_hops(w: &[u32]) -> usize {
    let (mut at, mut hops) = (0usize, 0usize);
    while w[at / 4] & 0xFC00_0000 == 0x1400_0000 {
        at = reach(w, at / 4);
        hops += 1;
    }
    hops
}

type Site = fn(&mut Emitter, Label);

/// Emits `site` aiming at a label `gap` words ahead (bound later) or behind (bound first, `gap < 0`), and finishes.
fn at_gap(site: Site, gap: i64) -> (Result<Vec<u8>, EmitError>, usize) {
    let mut e = Emitter::new();
    let l = e.new_label();
    if gap < 0 {
        e.bind(l);
        for _ in 0..(-gap) {
            e.nop();
        }
        let at = e.word_len();
        site(&mut e, l);
        (e.finish(), at)
    } else {
        site(&mut e, l);
        for _ in 1..gap {
            e.nop();
        }
        e.bind(l);
        e.emit(MARK);
        (e.finish(), 0)
    }
}

/// Each fixup form at both signed endpoints and at the first value past each. Forward past the
/// end is an error at `finish`; backward past the end relaxes (B.cond, CBZ, CBNZ, ADR) or is an error (TBZ, B).
#[test]
fn fixup_endpoints() {
    let cases: [(&str, Site, i64, bool); 6] = [
        ("b.cond", |e, l| e.b_cond(Cond::Ne, l), 1 << 18, true),
        ("cbz", |e, l| e.cbz(false, W15, l), 1 << 18, true),
        ("cbnz", |e, l| e.cbnz(true, X15, l), 1 << 18, true),
        ("adr", |e, l| e.adr(X25, l), 1 << 18, true),
        ("tbz", |e, l| e.tbz(X15, 3, l), 1 << 13, false),
        ("tbnz", |e, l| e.tbnz(W15, 3, l), 1 << 13, false),
    ];
    for (name, site, words_reach, relaxes) in cases {
        // forward: the last word in reach, then the first word out of reach
        let (ok, _) = at_gap(site, words_reach - 1);
        let w = words_of(&ok.unwrap_or_else(|e| panic!("{name} +max: {e:?}")));
        assert_eq!(
            reach(&w, 0),
            ((words_reach - 1) * 4) as usize,
            "{name} +max"
        );
        let (err, _) = at_gap(site, words_reach);
        assert!(
            matches!(err, Err(EmitError::OutOfRange { .. })),
            "{name} +max+4 must fail"
        );
        // backward: exactly the reach, then one word further
        let (ok, at) = at_gap(site, -words_reach);
        let w = words_of(&ok.unwrap());
        if name.starts_with("tb") {
            let imm = ((w[at] >> 5) & 0x3FFF) as i64 - (1 << 14);
            assert_eq!(imm, -words_reach, "{name} -max");
        } else {
            assert_eq!(reach(&w, at), 0, "{name} -max");
            assert_eq!(w.len(), at + 1, "{name} -max is one word");
        }
        let (far, at) = at_gap(site, -words_reach - 1);
        if relaxes {
            let w = words_of(&far.unwrap());
            let last = if name == "adr" { at } else { at + 1 };
            assert_eq!(reach(&w, last), 0, "{name} relaxed");
            assert_eq!(w.len(), at + 2, "{name} relaxed is two words");
        } else {
            assert!(matches!(far, Err(EmitError::OutOfRange { .. })), "{name}");
        }
    }
}

/// B's endpoints: +128 MiB - 4 resolves, +128 MiB fails, -128 MiB resolves, and one word further back fails.
#[test]
fn b26_endpoints() {
    let site: Site = |e, l| e.b(l);
    let r = 1i64 << 25;
    let (ok, _) = at_gap(site, r - 1);
    assert_eq!(reach(&words_of(&ok.unwrap()), 0), ((r - 1) * 4) as usize);
    assert!(matches!(
        at_gap(site, r).0,
        Err(EmitError::OutOfRange { .. })
    ));
    let (ok, at) = at_gap(site, -r);
    assert_eq!(reach(&words_of(&ok.unwrap()), at), 0);
    assert!(matches!(
        at_gap(site, -r - 1).0,
        Err(EmitError::OutOfRange { .. })
    ));
}
