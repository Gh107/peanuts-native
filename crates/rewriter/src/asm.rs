// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors

//! AArch64 encoders (`nso_asm.py`) and self-contained instruction decoder/classifier
//! matching `patch_nso.py` and `rwspin.c`.

use std::fmt;

pub const NOP: u32 = 0xD503_201F;
pub const RET: u32 = 0xD65F_03C0;
pub const DMB_ISH: u32 = 0xD503_3BBF;
pub const DMB_ISHST: u32 = 0xD503_3ABF;
pub const DMB_ISHLD: u32 = 0xD503_39BF;

// ---- Encoders matching packer/nso_asm.py ----

#[inline]
pub fn enc_b(from: i64, to: i64) -> Result<u32, String> {
    let off = to - from;
    if !((-(1 << 27)..(1 << 27)).contains(&off) && (off & 3) == 0) {
        return Err(format!("B out of range: {from:#x} -> {to:#x}"));
    }
    Ok(0x1400_0000 | (((off >> 2) as u32) & 0x03FF_FFFF))
}

#[inline]
pub fn enc_bl(from: i64, to: i64) -> Result<u32, String> {
    Ok(enc_b(from, to)? | 0x8000_0000)
}

#[inline]
pub fn enc_stp(t: u32, t2: u32, n: u32, off: i32) -> u32 {
    0xA900_0000 | ((((off / 8) as u32) & 0x7F) << 15) | (t2 << 10) | (n << 5) | t
}

#[inline]
pub fn enc_ldp(t: u32, t2: u32, n: u32, off: i32) -> u32 {
    0xA940_0000 | ((((off / 8) as u32) & 0x7F) << 15) | (t2 << 10) | (n << 5) | t
}

#[inline]
pub fn enc_stp_pre(t: u32, t2: u32, n: u32, off: i32) -> u32 {
    0xA980_0000 | ((((off / 8) as u32) & 0x7F) << 15) | (t2 << 10) | (n << 5) | t
}

#[inline]
pub fn enc_ldp_post(t: u32, t2: u32, n: u32, off: i32) -> u32 {
    0xA8C0_0000 | ((((off / 8) as u32) & 0x7F) << 15) | (t2 << 10) | (n << 5) | t
}

#[inline]
pub fn enc_stur(t: u32, n: u32, off: i32) -> u32 {
    0xF800_0000 | (((off as u32) & 0x1FF) << 12) | (n << 5) | t
}

#[inline]
pub fn enc_ldur(t: u32, n: u32, off: i32) -> u32 {
    0xF840_0000 | (((off as u32) & 0x1FF) << 12) | (n << 5) | t
}

#[inline]
pub fn enc_ldrx(t: u32, n: u32, imm12: u32) -> u32 {
    0xF940_0000 | (imm12 << 10) | (n << 5) | t
}

#[inline]
pub fn enc_strx(t: u32, n: u32, imm12: u32) -> u32 {
    0xF900_0000 | (imm12 << 10) | (n << 5) | t
}

#[inline]
pub fn enc_mrs_tpidrro(t: u32) -> u32 {
    0xD53B_D060 | t
}

#[inline]
pub fn enc_mrs_tpidr(t: u32) -> u32 {
    0xD53B_D040 | t
}

#[inline]
pub fn enc_adrp(dd: u32, pc: i64, target: i64) -> Result<u32, String> {
    let imm = ((target & !0xFFF) - (pc & !0xFFF)) >> 12;
    if !(-(1 << 20)..(1 << 20)).contains(&imm) {
        return Err(format!("ADRP out of range: {pc:#x} -> {target:#x}"));
    }
    let u = imm as u32;
    Ok(0x9000_0000 | ((u & 3) << 29) | (((u >> 2) & 0x7_FFFF) << 5) | dd)
}

#[inline]
pub fn enc_addi(dd: u32, n: u32, imm12: u32, sh: u32) -> u32 {
    0x9100_0000 | (sh << 22) | ((imm12 & 0xFFF) << 10) | (n << 5) | dd
}

#[inline]
pub fn enc_addr(dd: u32, n: u32, m: u32) -> u32 {
    0x8B00_0000 | (m << 16) | (n << 5) | dd
}

#[inline]
pub fn enc_subi(dd: u32, n: u32, imm12: u32, sh: u32) -> u32 {
    0xD100_0000 | (sh << 22) | ((imm12 & 0xFFF) << 10) | (n << 5) | dd
}

#[inline]
pub fn enc_br(n: u32) -> u32 {
    0xD61F_0000 | (n << 5)
}

#[inline]
pub fn enc_cmpr(n: u32, m: u32) -> u32 {
    0xEB00_001F | (m << 16) | (n << 5)
}

#[inline]
pub fn enc_beq(from: i64, to: i64) -> Result<u32, String> {
    let off = to - from;
    if !((-(1 << 20)..(1 << 20)).contains(&off) && (off & 3) == 0) {
        return Err(format!("BEQ out of range: {from:#x} -> {to:#x}"));
    }
    Ok(0x5400_0000 | ((((off >> 2) as u32) & 0x7_FFFF) << 5))
}

#[inline]
pub fn enc_brk(imm: u32) -> u32 {
    0xD420_0000 | ((imm & 0xFFFF) << 5)
}

#[inline]
pub fn enc_blr(n: u32) -> u32 {
    0xD63F_0000 | (n << 5)
}

#[inline]
pub fn enc_movz_w(rd: u32, imm16: u16, hw: u32) -> u32 {
    0x5280_0000 | ((hw & 1) << 21) | ((imm16 as u32) << 5) | (rd & 31)
}

#[inline]
pub fn enc_movn_w(rd: u32, imm16: u16, hw: u32) -> u32 {
    0x1280_0000 | ((hw & 1) << 21) | ((imm16 as u32) << 5) | (rd & 31)
}

#[inline]
pub fn enc_movk_w(rd: u32, imm16: u16, hw: u32) -> u32 {
    0x7280_0000 | ((hw & 1) << 21) | ((imm16 as u32) << 5) | (rd & 31)
}

#[inline]
pub fn sign_extend(val: u32, bits: u32) -> i64 {
    let shift = 64 - bits;
    ((val as i64) << shift) >> shift
}

/// 128-bit register bitset matching `rwspin.c`:
/// bits 0..=30 = x0..x30, 31 = sp, 32..=63 = v0..v31, 64 = nzcv.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct RegSet {
    pub lo: u64,
    pub hi: u64,
}

impl RegSet {
    pub const EMPTY: Self = Self { lo: 0, hi: 0 };
    pub const NZCV_BIT: u32 = 64;

    #[inline]
    pub const fn bit(b: u32) -> Self {
        if b < 64 {
            Self { lo: 1u64 << b, hi: 0 }
        } else if b < 128 {
            Self { lo: 0, hi: 1u64 << (b - 64) }
        } else {
            Self::EMPTY
        }
    }

    #[inline]
    pub const fn gx(r: u32) -> Self {
        if r >= 31 { Self::EMPTY } else { Self::bit(r) }
    }

    #[inline]
    pub const fn gs(r: u32) -> Self {
        if r > 31 { Self::EMPTY } else { Self::bit(r) }
    }

    #[inline]
    pub const fn vr(r: u32) -> Self {
        if r >= 32 { Self::EMPTY } else { Self::bit(32 + r) }
    }

    #[inline]
    pub const fn or(self, other: Self) -> Self {
        Self { lo: self.lo | other.lo, hi: self.hi | other.hi }
    }

    #[inline]
    pub const fn and(self, other: Self) -> Self {
        Self { lo: self.lo & other.lo, hi: self.hi & other.hi }
    }

    #[inline]
    pub const fn and_not(self, other: Self) -> Self {
        Self { lo: self.lo & !other.lo, hi: self.hi & !other.hi }
    }

    #[inline]
    pub const fn any(self) -> bool {
        (self.lo | self.hi) != 0
    }

    #[inline]
    pub const fn contains(self, b: u32) -> bool {
        self.and(Self::bit(b)).any()
    }

    #[inline]
    pub const fn gp_mask(self) -> u32 {
        (self.lo & 0x7FFF_FFFF) as u32
    }
}

impl fmt::Debug for RegSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RegSet({:#x}, {:#x})", self.lo, self.hi)
    }
}

/// High-level instruction classification for rewriter & spin-wait analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsnKind {
    Invalid,
    AluOrOther,
    BranchUncond, // b
    BranchCall,   // bl
    BranchCond,   // b.cond
    BranchCbz,    // cbz / cbnz
    BranchTbz,    // tbz / tbnz
    BranchReg,    // br
    BranchLinkReg,// blr
    Ret,          // ret
    Adr,
    Adrp,
    LoadMem,
    LoadLiteral,
    LoadExcl,
    LoadAcq,
    StoreMem,
    StoreExcl,
    StoreRel,
    AtomicRmw,
    SysTrap,      // svc / hvc / smc / brk / hlt / udf / eret / drps
    SysReg,       // mrs / msr / sys
    Barrier,      // dmb / dsb / isb
    Clrex,
    HintNop,      // nop / yield
    HintWait,     // wfe / wfi / sev / sevl
}

/// Which bit positions in an instruction word encode GP registers (for `x18` detection and `subst`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpFields {
    pub mask: u8, // bit 0 -> bit0, bit 1 -> bit5, bit 2 -> bit10, bit 3 -> bit16
}

impl GpFields {
    pub const NONE: Self = Self { mask: 0 };
    pub const RD: Self = Self { mask: 1 };
    pub const RN: Self = Self { mask: 2 };
    pub const RA: Self = Self { mask: 4 };
    pub const RM: Self = Self { mask: 8 };

    #[inline]
    pub const fn or(self, other: Self) -> Self {
        Self { mask: self.mask | other.mask }
    }

    pub fn uses_x18(self, w: u32) -> bool {
        (self.mask & 1 != 0 && (w & 31) == 18)
            || (self.mask & 2 != 0 && ((w >> 5) & 31) == 18)
            || (self.mask & 4 != 0 && ((w >> 10) & 31) == 18)
            || (self.mask & 8 != 0 && ((w >> 16) & 31) == 18)
    }

    pub fn subst_x18(self, mut w: u32, s: u32) -> u32 {
        for (bit_idx, shift) in [(0, 0), (1, 5), (2, 10), (3, 16)] {
            if (self.mask & (1 << bit_idx)) != 0 && ((w >> shift) & 31) == 18 {
                w = (w & !(31 << shift)) | (s << shift);
            }
        }
        w
    }
}

/// Decoded AArch64 instruction properties needed across `rewriter`.
#[derive(Debug, Clone, Copy)]
pub struct DecodedInsn {
    pub word: u32,
    pub kind: InsnKind,
    pub gp_fields: GpFields,
    pub reads: RegSet,
    pub writes: RegSet,
    pub writes_sp: bool,
    pub sp_writeback_delta: i32,
    pub branch_rel_bytes: i64,
    pub pc_rel_target_off: i64,
    pub mem_writeback: bool,
    pub mem_has_index: bool,
    pub lock0: u8,         // 1 = ldxr/ldaxr/stlr, 2 = ldr/ldrb/ldrh (unsigned imm)
    pub is_spin_store: bool,
    pub spin_store_val: i8,  // -1 for wzr/xzr, 0..30 for wN
    pub spin_store_base: i8, // 0..31
    pub is_ld_mnemonic: bool,
}

impl Default for DecodedInsn {
    fn default() -> Self {
        Self {
            word: 0,
            kind: InsnKind::Invalid,
            gp_fields: GpFields::NONE,
            reads: RegSet::EMPTY,
            writes: RegSet::EMPTY,
            writes_sp: false,
            sp_writeback_delta: 0,
            branch_rel_bytes: 0,
            pc_rel_target_off: 0,
            mem_writeback: false,
            mem_has_index: false,
            lock0: 0,
            is_spin_store: false,
            spin_store_val: -1,
            spin_store_base: -1,
            is_ld_mnemonic: false,
        }
    }
}

impl DecodedInsn {
    #[inline]
    pub fn is_valid(&self) -> bool {
        self.kind != InsnKind::Invalid
    }

    #[inline]
    pub fn is_direct_branch(&self) -> bool {
        matches!(
            self.kind,
            InsnKind::BranchUncond | InsnKind::BranchCond | InsnKind::BranchCbz | InsnKind::BranchTbz
        )
    }

    #[inline]
    pub fn is_control_flow(&self) -> bool {
        matches!(
            self.kind,
            InsnKind::BranchUncond
                | InsnKind::BranchCall
                | InsnKind::BranchCond
                | InsnKind::BranchCbz
                | InsnKind::BranchTbz
                | InsnKind::BranchReg
                | InsnKind::BranchLinkReg
                | InsnKind::Ret
                | InsnKind::SysTrap
        )
    }

    #[inline]
    pub fn target(&self, addr: i64) -> i64 {
        addr + self.branch_rel_bytes
    }

    /// General registers 0..30 referenced (matching `patch_nso.py` `regs_in`).
    #[inline]
    pub fn gp_regs_in(&self) -> u32 {
        let mut mask = self.reads.or(self.writes).gp_mask();
        for (bit_idx, shift) in [(0, 0), (1, 5), (2, 10), (3, 16)] {
            if (self.gp_fields.mask & (1 << bit_idx)) != 0 {
                let r = (self.word >> shift) & 31;
                if r < 31 {
                    mask |= 1u32 << r;
                }
            }
        }
        mask
    }
}

/// Picks `n` lowest registers from `0..16` not in `avoid_mask` (matching `patch_nso.py` `pick`).
pub fn pick_scratch(avoid_mask: u32, n: usize) -> Option<Vec<u32>> {
    let mut out = Vec::with_capacity(n);
    for r in 0..16u32 {
        if (avoid_mask & (1 << r)) == 0 {
            out.push(r);
            if out.len() == n {
                return Some(out);
            }
        }
    }
    None
}

/// Checks if a logical immediate encoding `(N, imms, sf)` is valid per ARMv8 ISA.
#[inline]
pub fn bitmask_ok(n: u32, imms: u32, sf: u32) -> bool {
    if sf == 0 && n != 0 {
        return false;
    }
    let v = (n << 6) | (!imms & 0x3F);
    if v == 0 {
        return false;
    }
    let len = 31 - v.leading_zeros();
    if len < 1 {
        return false;
    }
    let levels = (1u32 << len) - 1;
    (imms & levels) != levels
}

/// Decodes a 32-bit AArch64 instruction word at relative offset `addr` (needed only for `adrp` page alignment).
pub fn decode_insn(w: u32, addr: u64) -> DecodedInsn {
    let mut d = DecodedInsn { word: w, ..Default::default() };
    let op0 = (w >> 25) & 0xF;

    if (op0 & 0xE) == 0x8 {
        decode_dp_imm(w, addr, &mut d);
    } else if (op0 & 0x7) == 0x5 {
        decode_dp_reg(w, &mut d);
    } else if (op0 & 0x5) == 0x4 {
        decode_ldst(w, addr, &mut d);
    } else if (op0 & 0xE) == 0xA {
        decode_branch_sys(w, &mut d);
    } else if (op0 & 0x7) == 0x7 {
        decode_simd_fp(w, &mut d);
    }
    d
}

fn decode_dp_imm(w: u32, addr: u64, d: &mut DecodedInsn) {
    let rd = w & 31;
    let rn = (w >> 5) & 31;
    let sf = w >> 31;
    match (w >> 23) & 7 {
        0 | 1 => {
            // ADR / ADRP
            let is_adrp = (w >> 31) != 0;
            let immlo = (w >> 29) & 3;
            let immhi = (w >> 5) & 0x7_FFFF;
            let imm = sign_extend((immhi << 2) | immlo, 21);
            d.kind = if is_adrp { InsnKind::Adrp } else { InsnKind::Adr };
            d.pc_rel_target_off = if is_adrp {
                ((addr as i64) & !0xFFF) + (imm << 12)
            } else {
                (addr as i64) + imm
            };
            d.gp_fields = GpFields::RD;
            d.writes = RegSet::gx(rd);
        }
        2 => {
            // ADD / SUB (immediate)
            let s = (w >> 29) & 1;
            let shift = (w >> 22) & 3;
            if shift >= 2 {
                return;
            }
            d.kind = InsnKind::AluOrOther;
            if s != 0 && rd == 31 {
                // cmp / cmn
                d.gp_fields = GpFields::RN;
                d.reads = RegSet::gs(rn);
                d.writes = RegSet::bit(RegSet::NZCV_BIT);
            } else if s != 0 {
                d.gp_fields = GpFields::RD.or(GpFields::RN);
                // Match Capstone 5: 32-bit ADDS reads its destination in spin_rw
                let extra_rd = if sf == 0 && (w & 0x4000_0000) == 0 {
                    RegSet::gx(rd)
                } else {
                    RegSet::EMPTY
                };
                d.reads = RegSet::gs(rn).or(extra_rd);
                d.writes = RegSet::gx(rd).or(RegSet::bit(RegSet::NZCV_BIT));
            } else {
                d.gp_fields = GpFields::RD.or(GpFields::RN);
                d.reads = RegSet::gs(rn);
                d.writes = RegSet::gs(rd);
                d.writes_sp = rd == 31;
            }
        }
        4 => {
            // Logical (immediate)
            let opc = (w >> 29) & 3;
            let n = (w >> 22) & 1;
            let imms = (w >> 10) & 0x3F;
            if !bitmask_ok(n, imms, sf) {
                return;
            }
            d.kind = InsnKind::AluOrOther;
            if opc == 3 && rd == 31 {
                d.gp_fields = GpFields::RN;
                d.reads = RegSet::gx(rn);
                d.writes = RegSet::bit(RegSet::NZCV_BIT);
            } else if opc == 3 {
                d.gp_fields = GpFields::RD.or(GpFields::RN);
                d.reads = RegSet::gx(rn);
                d.writes = RegSet::gx(rd).or(RegSet::bit(RegSet::NZCV_BIT));
            } else {
                d.gp_fields = GpFields::RD.or(GpFields::RN);
                d.reads = RegSet::gx(rn);
                d.writes = RegSet::gs(rd);
                d.writes_sp = rd == 31;
            }
        }
        5 => {
            // Move wide: movn, movz, movk
            let opc = (w >> 29) & 3;
            let hw = (w >> 21) & 3;
            if opc == 1 || (sf == 0 && hw >= 2) {
                return;
            }
            d.kind = InsnKind::AluOrOther;
            d.gp_fields = GpFields::RD;
            d.reads = if opc == 3 { RegSet::gx(rd) } else { RegSet::EMPTY };
            d.writes = RegSet::gx(rd);
        }
        6 => {
            // Bitfield: sbfm, bfm, ubfm
            let opc = (w >> 29) & 3;
            let n = (w >> 22) & 1;
            let immr = (w >> 16) & 0x3F;
            let imms = (w >> 10) & 0x3F;
            if opc == 3 || n != sf || (sf == 0 && ((immr | imms) & 32) != 0) {
                return;
            }
            d.kind = InsnKind::AluOrOther;
            d.gp_fields = GpFields::RD.or(GpFields::RN);
            d.reads = if opc == 1 { RegSet::gx(rd).or(RegSet::gx(rn)) } else { RegSet::gx(rn) };
            d.writes = RegSet::gx(rd);
        }
        7 => {
            // Extract: extr / ror
            let op21 = (w >> 29) & 3;
            let n = (w >> 22) & 1;
            let o0 = (w >> 21) & 1;
            let imms = (w >> 10) & 0x3F;
            let rm = (w >> 16) & 31;
            if op21 != 0 || o0 != 0 || n != sf || (sf == 0 && (imms & 32) != 0) {
                return;
            }
            d.kind = InsnKind::AluOrOther;
            d.gp_fields = GpFields::RD.or(GpFields::RN).or(GpFields::RM);
            d.reads = RegSet::gx(rn).or(RegSet::gx(rm));
            d.writes = RegSet::gx(rd);
        }
        _ => {}
    }
}

fn decode_dp_reg(w: u32, d: &mut DecodedInsn) {
    let rd = w & 31;
    let rn = (w >> 5) & 31;
    let rm = (w >> 16) & 31;
    let ra = (w >> 10) & 31;
    let sf = w >> 31;
    let s = (w >> 29) & 1;

    if (w & 0x1F00_0000) == 0x0A00_0000 {
        // Logical (shifted register)
        let opc = (w >> 29) & 3;
        let n = (w >> 21) & 1;
        if sf == 0 && (w & 0x8000) != 0 {
            return;
        }
        d.kind = InsnKind::AluOrOther;
        if opc == 3 && n == 0 && rd == 31 {
            d.gp_fields = GpFields::RN.or(GpFields::RM);
            d.reads = RegSet::gx(rn).or(RegSet::gx(rm));
            d.writes = RegSet::bit(RegSet::NZCV_BIT);
        } else if opc == 3 {
            d.gp_fields = GpFields::RD.or(GpFields::RN).or(GpFields::RM);
            d.reads = RegSet::gx(rn).or(RegSet::gx(rm));
            d.writes = RegSet::gx(rd).or(RegSet::bit(RegSet::NZCV_BIT));
        } else {
            d.gp_fields = GpFields::RD.or(GpFields::RN).or(GpFields::RM);
            d.reads = RegSet::gx(rn).or(RegSet::gx(rm));
            d.writes = RegSet::gx(rd);
        }
        return;
    }

    if (w & 0x1F20_0000) == 0x0B00_0000 {
        // Add / sub (shifted register)
        let shift = (w >> 22) & 3;
        if shift == 3 || (sf == 0 && (w & 0x8000) != 0) {
            return;
        }
        d.kind = InsnKind::AluOrOther;
        if s != 0 && rd == 31 {
            d.gp_fields = GpFields::RN.or(GpFields::RM);
            d.reads = RegSet::gx(rn).or(RegSet::gx(rm));
            d.writes = RegSet::bit(RegSet::NZCV_BIT);
        } else {
            d.gp_fields = GpFields::RD.or(GpFields::RN).or(GpFields::RM);
            d.reads = RegSet::gx(rn).or(RegSet::gx(rm));
            d.writes = if s != 0 {
                RegSet::gx(rd).or(RegSet::bit(RegSet::NZCV_BIT))
            } else {
                RegSet::gx(rd)
            };
        }
        return;
    }

    if (w & 0x1F20_0000) == 0x0B20_0000 {
        // Add / sub (extended register)
        let opt = (w >> 22) & 3;
        let imm3 = (w >> 10) & 7;
        if opt != 0 || imm3 > 4 {
            return;
        }
        d.kind = InsnKind::AluOrOther;
        if s != 0 && rd == 31 {
            d.gp_fields = GpFields::RN.or(GpFields::RM);
            d.reads = RegSet::gs(rn).or(RegSet::gx(rm));
            d.writes = RegSet::bit(RegSet::NZCV_BIT);
        } else {
            d.gp_fields = GpFields::RD.or(GpFields::RN).or(GpFields::RM);
            d.reads = RegSet::gs(rn).or(RegSet::gx(rm));
            d.writes = if s != 0 {
                RegSet::gx(rd).or(RegSet::bit(RegSet::NZCV_BIT))
            } else {
                d.writes_sp = rd == 31;
                RegSet::gs(rd)
            };
        }
        return;
    }

    match (w >> 21) & 0xFF {
        0xD0 => {
            if (w >> 10) & 0x3F != 0 {
                return;
            }
            d.kind = InsnKind::AluOrOther;
            d.gp_fields = GpFields::RD.or(GpFields::RN).or(GpFields::RM);
            d.reads = RegSet::bit(RegSet::NZCV_BIT).or(RegSet::gx(rn)).or(RegSet::gx(rm));
            d.writes = if s != 0 {
                RegSet::gx(rd).or(RegSet::bit(RegSet::NZCV_BIT))
            } else {
                RegSet::gx(rd)
            };
        }
        0xD2 => {
            if s == 0 || (w & 0x400) != 0 || (w & 0x10) != 0 {
                return;
            }
            let is_imm = (w & 0x800) != 0;
            d.kind = InsnKind::AluOrOther;
            d.gp_fields = if is_imm { GpFields::RN } else { GpFields::RN.or(GpFields::RM) };
            d.reads = RegSet::bit(RegSet::NZCV_BIT)
                .or(RegSet::gx(rn))
                .or(if is_imm { RegSet::EMPTY } else { RegSet::gx(rm) });
            d.writes = RegSet::bit(RegSet::NZCV_BIT);
        }
        0xD4 => {
            if s != 0 || (w & 0x800) != 0 {
                return;
            }
            d.kind = InsnKind::AluOrOther;
            d.gp_fields = GpFields::RD.or(GpFields::RN).or(GpFields::RM);
            d.reads = RegSet::bit(RegSet::NZCV_BIT).or(RegSet::gx(rn)).or(RegSet::gx(rm));
            d.writes = RegSet::gx(rd);
        }
        0xD6 => {
            if s != 0 {
                return;
            }
            let op = (w >> 10) & 0x3F;
            if (w & 0x4000_0000) == 0 {
                // udiv / sdiv, lslv / lsrv / asrv / rorv, crc32b/h/w/x and crc32cb/ch/cw/cx (the x forms with sf = 1, the others sf = 0)
                let crc = (16..=23).contains(&op) && ((op & 3) == 3) == (sf != 0);
                if op != 2 && op != 3 && !(8..=11).contains(&op) && !crc {
                    return;
                }
                d.kind = InsnKind::AluOrOther;
                d.gp_fields = GpFields::RD.or(GpFields::RN).or(GpFields::RM);
                d.reads = RegSet::gx(rn).or(RegSet::gx(rm));
                d.writes = RegSet::gx(rd);
            } else {
                if rm != 0 || op > 5 || (op == 3 && sf == 0) {
                    return;
                }
                d.kind = InsnKind::AluOrOther;
                d.gp_fields = GpFields::RD.or(GpFields::RN);
                d.reads = RegSet::gx(rn);
                d.writes = RegSet::gx(rd);
            }
        }
        _ => {
            if (w & 0x1F00_0000) == 0x1B00_0000 {
                let op54 = (w >> 29) & 3;
                let op31 = (w >> 21) & 7;
                let o0 = (w >> 15) & 1;
                if op54 != 0 {
                    return;
                }
                if op31 == 0 || (sf != 0 && (op31 == 1 || op31 == 5)) {
                    d.kind = InsnKind::AluOrOther;
                    d.gp_fields = GpFields::RD.or(GpFields::RN).or(GpFields::RM).or(GpFields::RA);
                    d.reads = RegSet::gx(rn).or(RegSet::gx(rm)).or(RegSet::gx(ra));
                    d.writes = RegSet::gx(rd);
                } else if sf != 0 && (op31 == 2 || op31 == 6) && o0 == 0 && ra == 31 {
                    d.kind = InsnKind::AluOrOther;
                    d.gp_fields = GpFields::RD.or(GpFields::RN).or(GpFields::RM);
                    d.reads = RegSet::gx(rn).or(RegSet::gx(rm));
                    d.writes = RegSet::gx(rd);
                }
            }
        }
    }
}

fn ls_class(size: u32, vv: u32, opc: u32, unscaled: bool) -> (char, u8, bool, bool) {
    if vv == 0 {
        if size == 3 && opc == 2 {
            return ('P', 0, false, false);
        }
        if opc == 3 && size >= 2 {
            return ('X', 0, false, false);
        }
        if opc == 0 {
            return ('S', 0, size <= 2, size == 3);
        }
        let lock0 = if opc == 1 && !unscaled { 2 } else { 0 };
        return ('L', lock0, false, false);
    }
    if size == 0 {
        if (opc & 1) != 0 {
            return ('L', if !unscaled { 2 } else { 0 }, false, false);
        }
        return ('S', 0, false, false);
    }
    if opc >= 2 {
        return ('X', 0, false, false);
    }
    if opc == 1 {
        return ('L', if !unscaled { 2 } else { 0 }, false, false);
    }
    ('S', 0, false, false)
}

fn decode_ldst(w: u32, addr: u64, d: &mut DecodedInsn) {
    let rt = w & 31;
    let rn = (w >> 5) & 31;
    let rm = (w >> 16) & 31;
    let rt2 = (w >> 10) & 31;
    let size = w >> 30;
    let vv = (w >> 26) & 1;
    let opc = (w >> 22) & 3;

    if (w >> 31) == 0 && matches!((w >> 23) & 0x7F, 0x18..=0x1B) {
        // AdvSIMD load/store multiple structures (ld1-ld4 / st1-st4) and single structure (ld1-ld4 lane, ld1r-ld4r / st1-st4 lane),
        // with no offset or post-indexed: [Xn|SP] and, post-indexed, Xm (Rm = 31 is the immediate form). Capstone names Xn and Xm.
        let post = ((w >> 23) & 1) != 0;
        let single = ((w >> 24) & 1) != 0;
        if !post && (w >> 16) & if single { 0x1F } else { 0x3F } != 0 {
            return;
        }
        let l = (w >> 22) & 1;
        let sz = (w >> 10) & 3;
        let q = (w >> 30) & 1;
        if !single {
            // opcode: ld4/st4 0, ld1/st1 x4 2, ld3/st3 4, ld1/st1 x3 6, ld1/st1 x1 7, ld2/st2 8, ld1/st1 x2 10; .1d needs ld1/st1
            let op = (w >> 12) & 0xF;
            if (w >> 21) & 1 != 0 || !matches!(op, 0 | 2 | 4 | 6 | 7 | 8 | 10) || (sz == 3 && q == 0 && matches!(op, 0 | 4 | 8)) {
                return;
            }
        } else {
            let op = (w >> 13) & 7;
            let s_bit = (w >> 12) & 1;
            let ok = match op {
                0 | 1 => true,
                2 | 3 => sz & 1 == 0,
                4 | 5 => sz == 0 || (sz == 1 && s_bit == 0),
                _ => l == 1 && s_bit == 0,
            };
            if !ok {
                return;
            }
        }
        d.kind = InsnKind::AluOrOther;
        let use_rm = post && rm != 31;
        d.gp_fields = if use_rm { GpFields::RN.or(GpFields::RM) } else { GpFields::RN };
        d.reads = RegSet::gs(rn).or(if use_rm { RegSet::gx(rm) } else { RegSet::EMPTY });
        d.writes = if post { RegSet::gs(rn) } else { RegSet::EMPTY };
        return;
    }

    if (w & 0x3B00_0000) == 0x3900_0000 {
        // Unsigned immediate
        let (c, lock0, wreg, xzr_store) = ls_class(size, vv, opc, false);
        if c == 'X' {
            return;
        }
        if c == 'S' {
            d.kind = InsnKind::StoreMem;
            d.gp_fields = if vv == 0 { GpFields::RD.or(GpFields::RN) } else { GpFields::RN };
            d.reads = RegSet::gs(rn).or(if vv == 0 { RegSet::gx(rt) } else { RegSet::vr(rt) });
            if vv == 0 && (wreg || (xzr_store && rt == 31)) {
                d.is_spin_store = true;
                d.spin_store_val = if rt == 31 { -1 } else { rt as i8 };
                d.spin_store_base = rn as i8;
            }
            return;
        }
        d.lock0 = lock0;
        if c == 'P' {
            d.kind = InsnKind::LoadMem;
            d.gp_fields = GpFields::RN;
            d.reads = RegSet::gs(rn);
        } else {
            d.kind = InsnKind::LoadMem;
            d.is_ld_mnemonic = true;
            d.gp_fields = if vv == 0 { GpFields::RD.or(GpFields::RN) } else { GpFields::RN };
            d.reads = RegSet::gs(rn);
            d.writes = if vv != 0 { RegSet::vr(rt) } else { RegSet::gx(rt) };
        }
        return;
    }

    if (w & 0x3B20_0000) == 0x3800_0000 {
        // Unscaled (00), post-index (01), unprivileged (10), pre-index (11)
        let k = (w >> 10) & 3;
        let (c, lock0, wreg, xzr_store) = ls_class(size, vv, opc, k == 0 || k == 2);
        if c == 'X' || (k == 2 && (vv != 0 || c == 'P')) || (c == 'P' && k != 0) {
            return;
        }
        let wb = k == 1 || k == 3;
        d.mem_writeback = wb;
        if wb && rn == 31 {
            let imm9 = sign_extend((w >> 12) & 0x1FF, 9) as i32;
            d.sp_writeback_delta = imm9;
        }
        if c == 'S' {
            d.kind = InsnKind::StoreMem;
            d.gp_fields = if vv == 0 { GpFields::RD.or(GpFields::RN) } else { GpFields::RN };
            d.reads = RegSet::gs(rn).or(if vv == 0 { RegSet::gx(rt) } else { RegSet::vr(rt) });
            if wb {
                d.writes = RegSet::gs(rn);
            }
            if k == 0 && vv == 0 && (wreg || (xzr_store && rt == 31)) {
                d.is_spin_store = true;
                d.spin_store_val = if rt == 31 { -1 } else { rt as i8 };
                d.spin_store_base = rn as i8;
            }
            return;
        }
        d.lock0 = lock0;
        if c == 'P' {
            d.kind = InsnKind::LoadMem;
            d.gp_fields = GpFields::RN;
            d.reads = RegSet::gs(rn);
        } else {
            d.kind = InsnKind::LoadMem;
            d.is_ld_mnemonic = true;
            d.gp_fields = if vv == 0 { GpFields::RD.or(GpFields::RN) } else { GpFields::RN };
            d.reads = RegSet::gs(rn);
            d.writes = if vv != 0 { RegSet::vr(rt) } else { RegSet::gx(rt) };
            if wb {
                d.writes = d.writes.or(RegSet::gs(rn));
            }
        }
        return;
    }

    if (w & 0x3B20_0C00) == 0x3820_0800 {
        // Register offset
        let option = (w >> 13) & 7;
        if (option & 2) == 0 {
            return;
        }
        let (c, lock0, _, _) = ls_class(size, vv, opc, false);
        if c == 'X' {
            return;
        }
        d.mem_has_index = true;
        if c == 'S' {
            d.kind = InsnKind::StoreMem;
            d.gp_fields = if vv == 0 {
                GpFields::RD.or(GpFields::RN).or(GpFields::RM)
            } else {
                GpFields::RN.or(GpFields::RM)
            };
            d.reads = RegSet::gs(rn)
                .or(RegSet::gx(rm))
                .or(if vv == 0 { RegSet::gx(rt) } else { RegSet::vr(rt) });
            return;
        }
        d.lock0 = lock0;
        d.kind = InsnKind::LoadMem;
        if c == 'P' {
            d.gp_fields = GpFields::RN.or(GpFields::RM);
            d.reads = RegSet::gs(rn).or(RegSet::gx(rm));
        } else {
            d.is_ld_mnemonic = true;
            d.gp_fields = if vv == 0 {
                GpFields::RD.or(GpFields::RN).or(GpFields::RM)
            } else {
                GpFields::RN.or(GpFields::RM)
            };
            d.reads = RegSet::gs(rn).or(RegSet::gx(rm));
            d.writes = if vv != 0 { RegSet::vr(rt) } else { RegSet::gx(rt) };
        }
        return;
    }

    if (w & 0x3A00_0000) == 0x2800_0000 {
        // Load / store pair
        let l = (w >> 22) & 1;
        let k = (w >> 23) & 3;
        let o = w >> 30;
        if o == 3 || (vv == 0 && o == 1 && k == 0 && l != 0) {
            return;
        }
        let wb = k == 1 || k == 3;
        d.mem_writeback = wb;
        if wb && rn == 31 {
            let imm7 = sign_extend((w >> 15) & 0x7F, 7) as i32;
            let scale = if vv != 0 { 4 << o } else { 4 << (o >> 1) };
            d.sp_writeback_delta = imm7 * scale;
        }
        let gpf = if vv == 0 {
            GpFields::RD.or(GpFields::RN).or(GpFields::RA)
        } else {
            GpFields::RN
        };
        if l == 0 {
            d.kind = InsnKind::StoreMem;
            d.gp_fields = gpf;
            let pair = if vv == 0 {
                RegSet::gx(rt).or(RegSet::gx(rt2))
            } else {
                RegSet::vr(rt).or(RegSet::vr(rt2))
            };
            d.reads = RegSet::gs(rn).or(pair);
            if wb {
                d.writes = RegSet::gs(rn);
            }
        } else {
            d.kind = InsnKind::LoadMem;
            d.is_ld_mnemonic = true;
            d.gp_fields = gpf;
            d.reads = RegSet::gs(rn);
            let pair = if vv == 0 {
                RegSet::gx(rt).or(RegSet::gx(rt2))
            } else {
                RegSet::vr(rt).or(RegSet::vr(rt2))
            };
            d.writes = pair.or(if (k & 1) != 0 { RegSet::gs(rn) } else { RegSet::EMPTY });
        }
        return;
    }

    if (w & 0x3F00_0000) == 0x0800_0000 {
        // Exclusive & ordered load/store
        let o2 = (w >> 23) & 1;
        let l = (w >> 22) & 1;
        let o1 = (w >> 21) & 1;
        let o0 = (w >> 15) & 1;
        if o1 != 0 {
            // CAS / CASP
            d.kind = InsnKind::AtomicRmw;
            d.gp_fields = GpFields::RD.or(GpFields::RN).or(GpFields::RM);
            d.reads = RegSet::gs(rn).or(RegSet::gx(rt)).or(RegSet::gx(rm));
            d.writes = RegSet::gx(rm);
            return;
        }
        if l == 0 {
            if o2 == 0 {
                // stxr / stlxr / stxp / stlxp
                d.kind = InsnKind::StoreExcl;
                d.gp_fields = if (w >> 21) & 1 != 0 {
                    GpFields::RD.or(GpFields::RN).or(GpFields::RA).or(GpFields::RM)
                } else {
                    GpFields::RD.or(GpFields::RN).or(GpFields::RM)
                };
                d.reads = RegSet::gs(rn).or(RegSet::gx(rt));
                d.writes = RegSet::gx(rm);
            } else {
                // stlr* / stllr*
                d.kind = InsnKind::StoreRel;
                d.gp_fields = GpFields::RD.or(GpFields::RN);
                d.reads = RegSet::gs(rn).or(RegSet::gx(rt));
                if o0 != 0 && size >= 2 {
                    d.lock0 = 1;
                }
            }
            return;
        }
        if o2 == 0 {
            d.kind = InsnKind::LoadExcl;
            if size >= 2 {
                d.lock0 = 1;
            }
        } else {
            d.kind = InsnKind::LoadAcq;
        }
        d.is_ld_mnemonic = true;
        d.gp_fields = GpFields::RD.or(GpFields::RN);
        d.reads = RegSet::gs(rn);
        d.writes = RegSet::gx(rt);
        return;
    }

    if (w & 0x3B00_0000) == 0x1800_0000 {
        // Load register (literal)
        let o = w >> 30;
        let imm19 = sign_extend((w >> 5) & 0x7_FFFF, 19);
        d.kind = InsnKind::LoadLiteral;
        d.pc_rel_target_off = (addr as i64) + imm19 * 4;
        if o != 2 || vv != 0 {
            d.lock0 = 2;
        }
        if vv == 0 && o != 3 {
            d.gp_fields = GpFields::RD;
            d.writes = RegSet::gx(rt);
        } else if vv != 0 && o < 3 {
            d.writes = RegSet::vr(rt);
        }
        return;
    }

    if (w & 0x3F20_0C00) == 0x3820_0000 && ((w >> 21) & 1) == 1 && ((w >> 10) & 3) == 0 {
        // LSE atomics (ldadd / ldclr / ldeor / ldset / ldsmax / ldsmin / ldumax / ldumin / swp)
        d.kind = InsnKind::AtomicRmw;
        d.gp_fields = GpFields::RD.or(GpFields::RN).or(GpFields::RM);
        d.reads = RegSet::gs(rn).or(RegSet::gx(rm));
        d.writes = RegSet::gx(rt);
    }
}

fn decode_branch_sys(w: u32, d: &mut DecodedInsn) {
    let t = w >> 24;
    if (w & 0x7C00_0000) == 0x1400_0000 {
        let imm26 = sign_extend(w & 0x03FF_FFFF, 26);
        d.branch_rel_bytes = imm26 * 4;
        if (w >> 31) != 0 {
            d.kind = InsnKind::BranchCall;
            d.writes = RegSet::bit(30);
        } else {
            d.kind = InsnKind::BranchUncond;
        }
        return;
    }
    if (w & 0xFF00_0010) == 0x5400_0000 {
        let imm19 = sign_extend((w >> 5) & 0x7_FFFF, 19);
        d.kind = InsnKind::BranchCond;
        d.branch_rel_bytes = imm19 * 4;
        d.reads = RegSet::bit(RegSet::NZCV_BIT);
        return;
    }
    if (w & 0x7E00_0000) == 0x3400_0000 {
        let rt = w & 31;
        let imm19 = sign_extend((w >> 5) & 0x7_FFFF, 19);
        d.kind = InsnKind::BranchCbz;
        d.branch_rel_bytes = imm19 * 4;
        d.gp_fields = GpFields::RD;
        d.reads = RegSet::gx(rt);
        return;
    }
    if (w & 0x7E00_0000) == 0x3600_0000 {
        let rt = w & 31;
        let imm14 = sign_extend((w >> 5) & 0x3FFF, 14);
        d.kind = InsnKind::BranchTbz;
        d.branch_rel_bytes = imm14 * 4;
        d.gp_fields = GpFields::RD;
        d.reads = RegSet::gx(rt);
        return;
    }
    if t == 0xD6 || t == 0xD7 {
        let rn = (w >> 5) & 31;
        let opc = (w >> 21) & 0xF;
        if opc == 0 && (w & 0x001F_FC1F) == 0x001F_0000 {
            d.kind = InsnKind::BranchReg;
            d.gp_fields = GpFields::RN;
            d.reads = RegSet::gx(rn);
        } else if opc == 1 && (w & 0x001F_FC1F) == 0x001F_0000 {
            d.kind = InsnKind::BranchLinkReg;
            d.gp_fields = GpFields::RN;
            d.reads = RegSet::gx(rn);
            d.writes = RegSet::bit(30);
        } else if opc == 2 && (w & 0x001F_FC1F) == 0x001F_0000 {
            d.kind = InsnKind::Ret;
            d.reads = RegSet::gx(rn);
        } else if opc == 4 || opc == 5 {
            d.kind = InsnKind::SysTrap;
        }
        return;
    }
    if t == 0xD4 {
        d.kind = InsnKind::SysTrap;
        return;
    }
    if (w & 0xFFF0_0000) == 0xD530_0000 {
        let rt = w & 31;
        d.kind = InsnKind::SysReg;
        d.gp_fields = GpFields::RD;
        d.writes = RegSet::gx(rt);
        return;
    }
    if (w & 0xFFF0_0000) == 0xD510_0000 {
        let rt = w & 31;
        d.kind = InsnKind::SysReg;
        d.gp_fields = GpFields::RD;
        d.reads = RegSet::gx(rt);
        return;
    }
    if (w & 0xFFFF_F01F) == 0xD503_201F {
        let h = (w >> 5) & 0x7F;
        if h == 0 || h == 1 {
            d.kind = InsnKind::HintNop;
        } else if (2..=5).contains(&h) {
            d.kind = InsnKind::HintWait;
        }
        return;
    }
    if (w & 0xFFFF_F01F) == 0xD503_301F {
        let op2 = (w >> 5) & 7;
        let crm = (w >> 8) & 0xF;
        if op2 == 2 {
            d.kind = InsnKind::Clrex;
        } else if op2 == 5 || op2 == 6 || (op2 == 4 && crm != 0 && crm != 4) {
            d.kind = InsnKind::Barrier;
        }
    }
}

fn decode_simd_fp(w: u32, d: &mut DecodedInsn) {
    // Handle common FP<->GP transfer instructions so x18 moves/conversions are caught accurately
    // fmov wd/xd, sn/dn | fmov sd/dd, wn/xn | scvtf/ucvtf | fcvtzs/fcvtzu | fcmp
    if (w & 0x5F20_0000) == 0x1E00_0000 && (w >> 22) & 3 != 2 {
        // Conversion between floating point and fixed point: scvtf / ucvtf Vd, Rn, #fbits (rmode 0, opcode 2 / 3) and
        // fcvtzs / fcvtzu Rd, Vn, #fbits (rmode 3, opcode 0 / 1)
        let rd = w & 31;
        let rn = (w >> 5) & 31;
        let rmode = (w >> 19) & 3;
        let opcode = (w >> 16) & 7;
        if (w >> 31) == 0 && (w >> 15) & 1 == 0 {
            return; // a 32-bit register takes at most 32 fraction bits: unallocated
        }
        if rmode == 0 && matches!(opcode, 2 | 3) {
            d.kind = InsnKind::AluOrOther;
            d.gp_fields = GpFields::RN;
            d.reads = RegSet::gx(rn);
            d.writes = RegSet::vr(rd);
        } else if rmode == 3 && matches!(opcode, 0 | 1) {
            d.kind = InsnKind::AluOrOther;
            d.gp_fields = GpFields::RD;
            d.reads = RegSet::vr(rn);
            d.writes = RegSet::gx(rd);
        }
        return;
    }
    if (w & 0x5F20_0000) == 0x1E20_0000 {
        let rd = w & 31;
        let rn = (w >> 5) & 31;
        let rmode = (w >> 19) & 3;
        let opcode = (w >> 16) & 7;
        let op2 = (w >> 10) & 0x3F;
        if op2 == 0 && (w & 0x0020_FC00) == 0x0020_0000 {
            // Integer <-> FP conversion / fmov
            d.kind = InsnKind::AluOrOther;
            let to_gp = (rmode == 0 && matches!(opcode, 6)) || matches!(opcode, 0 | 1 | 4 | 6);
            if matches!(opcode, 2 | 3 | 7) && rmode == 0 {
                // GP -> FP (scvtf / ucvtf / fmov s/d, w/x)
                d.gp_fields = GpFields::RN;
                d.reads = RegSet::gx(rn);
                d.writes = RegSet::vr(rd);
            } else if to_gp && (opcode == 6 || rmode != 0 || (opcode & 1) == 0) {
                d.gp_fields = GpFields::RD;
                d.reads = RegSet::vr(rn);
                d.writes = RegSet::gx(rd);
            } else {
                d.reads = RegSet::vr(rn);
                d.writes = RegSet::vr(rd);
            }
            return;
        }
        if (w & 0x7F20_FC00) == 0x1E20_2000 {
            // fcmp / fcmpe
            d.kind = InsnKind::AluOrOther;
            d.reads = RegSet::vr(rn).or(RegSet::vr((w >> 16) & 31));
            d.writes = RegSet::bit(RegSet::NZCV_BIT);
            return;
        }
        // Other scalar FP arithmetic
        d.kind = InsnKind::AluOrOther;
        d.reads = RegSet::vr(rn);
        d.writes = RegSet::vr(rd);
        return;
    }
    // Vector element move / dup: umov / smov / ins / dup GP
    if (w & 0x9F20_0400) == 0x0E00_0400 {
        let rd = w & 31;
        let rn = (w >> 5) & 31;
        let op4 = (w >> 11) & 0xF;
        if op4 == 0b0111 || op4 == 0b0101 {
            // umov / smov Rd, Vn
            d.kind = InsnKind::AluOrOther;
            d.gp_fields = GpFields::RD;
            d.reads = RegSet::vr(rn);
            d.writes = RegSet::gx(rd);
            return;
        }
        if op4 == 0b0011 || op4 == 0b0001 {
            // ins Vd, Rn / dup Vd, Rn
            d.kind = InsnKind::AluOrOther;
            d.gp_fields = GpFields::RN;
            d.reads = RegSet::gx(rn);
            d.writes = RegSet::vr(rd);
            return;
        }
    }
    // General SIMD arithmetic (doesn't touch GP registers)
    if (w & 0x1E00_0000) == 0x0E00_0000 || (w & 0x1E00_0000) == 0x1E00_0000 {
        d.kind = InsnKind::AluOrOther;
        d.reads = RegSet::vr((w >> 5) & 31);
        d.writes = RegSet::vr(w & 31);
    }
}

// ---- Moving code: instruction relocator matching packer/nso_asm.py ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelocClass {
    B,
    Bl,
    Adrp,
    Adr,
    BCond,
    Cbz,
    Tbz,
}

/// How `relocate` moves `w`, or `None` if `w` does not read the PC (`nso_asm.py reloc_class`).
pub fn reloc_class(w: u32) -> Result<Option<RelocClass>, String> {
    if (w & 0x7C00_0000) == 0x1400_0000 {
        return Ok(Some(if (w >> 31) != 0 { RelocClass::Bl } else { RelocClass::B }));
    }
    if (w & 0x9F00_0000) == 0x9000_0000 {
        return Ok(Some(RelocClass::Adrp));
    }
    if (w & 0x9F00_0000) == 0x1000_0000 {
        if (w & 31) == 31 {
            return Err(format!("{w:08x}: adr xzr (adrp + add would write sp)"));
        }
        return Ok(Some(RelocClass::Adr));
    }
    if (w & 0xFF00_0000) == 0x5400_0000 {
        if (w & 0x10) != 0 {
            return Err(format!("{w:08x}: bc.cond is not moved"));
        }
        if (w & 0xF) >= 0xE {
            return Err(format!("{w:08x}: b.al / b.nv has no inverse condition"));
        }
        return Ok(Some(RelocClass::BCond));
    }
    if (w & 0x7E00_0000) == 0x3400_0000 {
        return Ok(Some(RelocClass::Cbz));
    }
    if (w & 0x7E00_0000) == 0x3600_0000 {
        return Ok(Some(RelocClass::Tbz));
    }
    if (w & 0x3B00_0000) == 0x1800_0000 {
        return Err(format!("{w:08x}: a load or prefetch from a literal is not moved"));
    }
    if (w & 0x7E00_0000) == 0x7400_0000 {
        return Err(format!("{w:08x}: a compare-and-branch extension instruction is not moved"));
    }
    Ok(None)
}

/// Number of 32-bit words `relocate` emits for `w` (`nso_asm.py reloc_width`).
pub fn reloc_width(w: u32) -> Result<usize, String> {
    Ok(match reloc_class(w)? {
        Some(RelocClass::Adr | RelocClass::BCond | RelocClass::Cbz | RelocClass::Tbz) => 2,
        _ => 1,
    })
}

/// Target address of PC-relative `w` at `old`, or `None` (`nso_asm.py reloc_target`).
pub fn reloc_target(w: u32, old: i64) -> Result<Option<i64>, String> {
    let Some(k) = reloc_class(w)? else { return Ok(None) };
    Ok(Some(match k {
        RelocClass::B | RelocClass::Bl => old + sign_extend(w & 0x3FF_FFFF, 26) * 4,
        RelocClass::Adrp => (old & !0xFFF) + (sign_extend((((w >> 5) & 0x7FFFF) << 2) | ((w >> 29) & 3), 21) << 12),
        RelocClass::Adr => old + sign_extend((((w >> 5) & 0x7FFFF) << 2) | ((w >> 29) & 3), 21),
        RelocClass::BCond | RelocClass::Cbz => old + sign_extend((w >> 5) & 0x7FFFF, 19) * 4,
        RelocClass::Tbz => old + sign_extend((w >> 5) & 0x3FFF, 14) * 4,
    }))
}

/// Re-encodes `w` from `old` to `new` (`nso_asm.py relocate`).
pub fn relocate(
    w: u32,
    old: i64,
    new: i64,
    moved: &std::collections::HashMap<i64, i64>,
) -> Result<Vec<u32>, String> {
    let Some(k) = reloc_class(w)? else {
        return Ok(vec![w]);
    };
    let t = reloc_target(w, old)?.unwrap();
    if k == RelocClass::Adrp {
        if moved.keys().any(|&a| t <= a && a < t + 0x1000) {
            return Err(format!("{old:#x}: adrp of page {t:#x}, which holds moved code"));
        }
        return enc_adrp(w & 31, new, t)
            .map(|ins| vec![ins])
            .map_err(|_| format!("{old:#x}: {w:08x} at {new:#x} cannot reach {t:#x}"));
    }
    let t = moved.get(&t).copied().unwrap_or(t);
    match k {
        RelocClass::B | RelocClass::Bl => enc_b(new, t)
            .map(|ins| vec![ins | (w & 0x8000_0000)])
            .map_err(|_| format!("{old:#x}: {w:08x} at {new:#x} cannot reach {t:#x}")),
        RelocClass::Adr => {
            let p = enc_adrp(w & 31, new, t)
                .map_err(|_| format!("{old:#x}: {w:08x} at {new:#x} cannot reach {t:#x}"))?;
            Ok(vec![p, enc_addi(w & 31, w & 31, (t & 0xFFF) as u32, 0)])
        }
        RelocClass::BCond | RelocClass::Cbz | RelocClass::Tbz => {
            let bits = if k == RelocClass::Tbz { 14 } else { 19 };
            let inverse = w ^ if k == RelocClass::BCond { 1 } else { 0x0100_0000 };
            let mask = ((1u32 << bits) - 1) << 5;
            let br = enc_b(new + 4, t)
                .map_err(|_| format!("{old:#x}: {w:08x} at {new:#x} cannot reach {t:#x}"))?;
            Ok(vec![(inverse & !mask) | (2 << 5), br])
        }
        RelocClass::Adrp => unreachable!(),
    }
}

/// Validates a relocated helper block (`nso_asm.py reloc_check`).
pub fn reloc_check(words: &[(i64, u32)]) -> Result<(), String> {
    let mut seen = std::collections::BTreeSet::new();
    for (i, &(old, w)) in words.iter().enumerate() {
        if (old & 3) != 0 {
            return Err(format!("{old:#x}: not a multiple of 4"));
        }
        if !seen.insert(old) {
            return Err(format!("{old:#x}: repeated"));
        }
        reloc_class(w)?;
        let contiguous = i + 1 < words.len() && words[i + 1].0 == old + 4;
        let ends_flow = (w & 0xFC00_0000) == 0x1400_0000 || matches!(w & 0xFFFF_FC1F, 0xD61F_0000 | 0xD65F_0000);
        if !contiguous && !ends_flow {
            return Err(format!("{old:#x}: {w:08x} can fall through, and the word after it in the block is not the one at {:#x}", old + 4));
        }
    }
    Ok(())
}

/// Computes `{old_addr: new_addr}` for a relocated helper block (`nso_asm.py reloc_layout`).
pub fn reloc_layout(words: &[(i64, u32)], mut start: i64) -> Result<std::collections::HashMap<i64, i64>, String> {
    let mut out = std::collections::HashMap::with_capacity(words.len());
    for &(old, w) in words {
        out.insert(old, start);
        start += 4 * (reloc_width(w)? as i64);
    }
    Ok(out)
}
