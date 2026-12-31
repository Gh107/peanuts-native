// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! `GuestState`, one per guest thread (arm32.md §2). Its layout is ABI: translated code, the trampoline and the runtime
//! address fields by the offsets below, and a change bumps `XLATE_ABI`.

use core::mem::{offset_of, size_of};

/// The FPSCR bits the guest can hold (NZCV, QC, AHP, DN, FZ, RMode and the cumulative flags; arm32.md §4.6).
pub const FPSCR_MASK: u32 = 0xFFC0_009F;
/// The cumulative exception bits (QC and IDC, IXC, UFC, OFC, DZC, IOC).
pub const FPSCR_CUMULATIVE: u32 = 0x0800_009F;

/// Architectural and runtime state of one guest thread: 0x200 bytes, 64-byte aligned.
#[repr(C, align(64))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestState {
    /// r0..r15. `r[15]` is the address of the next instruction to execute (no +8/+4, no T bit).
    pub r: [u32; 16],
    /// Bits 31:28 = N, Z, C, V (host PSTATE layout); all other bits 0.
    pub nzcv: u32,
    /// Bit 27 = Q (sticky), bits 19:16 = GE\[3:0\]; all other bits 0.
    pub qge: u32,
    /// The guest FPSCR, masked by [`FPSCR_MASK`]; complete at every halt.
    pub fpscr: u32,
    /// ThreadContext field only; PL0 cannot access FPEXC.
    pub fpexc: u32,
    /// CP15 c13, c0, 2 (read/write at PL0).
    pub tpidrurw: u32,
    /// CP15 c13, c0, 3 (read-only at PL0; Horizon's TLS pointer).
    pub tpidruro: u32,
    /// 0 = A32, 1 = T32.
    pub thumb: u8,
    /// ITSTATE\[7:0\] for the instruction at `r[15]`; 0 outside an IT block.
    pub it_state: u8,
    /// Interpreter monitor: 1 = open.
    pub excl_valid: u8,
    /// 1, 2, 4 or 8.
    pub excl_size: u8,
    pub excl_addr: u32,
    /// The value LDREX* read (interpreter only, arm32.md §4.5).
    pub excl_val: u64,
    /// A [`HaltReason`] value.
    pub halt_reason: u32,
    /// Depends on `halt_reason` (arm32.md §2.2).
    pub halt_info: u32,
    pub _arch_rsvd: [u8; 16],
    /// q0..q15: `v[i][0]` = d(2i), `v[i][1]` = d(2i+1).
    pub v: [[u64; 2]; 16],
    /// Host address of guest address 0 (x28).
    pub guest_base: u64,
    /// The indirect-branch table (arm32.md §5.1; x20).
    pub hash_table: u64,
    /// This thread's return ring (arm32.md §5.2; x22).
    pub ring: u64,
    /// The dispatcher's entry (arm32.md §5.3; x27).
    pub dispatcher: u64,
    /// The trampoline's exit routine (arm32.md §3.4).
    pub exit_stub: u64,
    /// 32 - log2(table slots).
    pub hash_shift: u32,
    /// Saved w23 (arm32.md §5.2).
    pub ring_index: u32,
    /// Nonzero = stop at the next poll point (arm32.md §3.5); written by other threads.
    pub halt_req: u32,
    pub _rt_pad: u32,
    /// Guest ticks per host tick, unsigned 32.32 fixed point (arm32.md §4.7).
    pub cnt_scale: u64,
    /// Subtracted after scaling (arm32.md §4.7).
    pub cnt_offset: u64,
    /// Saved by the trampoline.
    pub host_sp: u64,
    /// Saved by the trampoline.
    pub host_fpcr: u64,
    pub _rt_rsvd: [u8; 40],
}

pub const OFF_R: usize = 0x000;
pub const OFF_NZCV: usize = 0x040;
pub const OFF_QGE: usize = 0x044;
pub const OFF_FPSCR: usize = 0x048;
pub const OFF_FPEXC: usize = 0x04C;
pub const OFF_TPIDRURW: usize = 0x050;
pub const OFF_TPIDRURO: usize = 0x054;
pub const OFF_THUMB: usize = 0x058;
pub const OFF_IT_STATE: usize = 0x059;
pub const OFF_EXCL_VALID: usize = 0x05A;
pub const OFF_EXCL_SIZE: usize = 0x05B;
pub const OFF_EXCL_ADDR: usize = 0x05C;
pub const OFF_EXCL_VAL: usize = 0x060;
pub const OFF_HALT_REASON: usize = 0x068;
pub const OFF_HALT_INFO: usize = 0x06C;
pub const OFF_ARCH_RSVD: usize = 0x070;
pub const OFF_V: usize = 0x080;
pub const OFF_GUEST_BASE: usize = 0x180;
pub const OFF_HASH_TABLE: usize = 0x188;
pub const OFF_RING: usize = 0x190;
pub const OFF_DISPATCHER: usize = 0x198;
pub const OFF_EXIT_STUB: usize = 0x1A0;
pub const OFF_HASH_SHIFT: usize = 0x1A8;
pub const OFF_RING_INDEX: usize = 0x1AC;
pub const OFF_HALT_REQ: usize = 0x1B0;
pub const OFF_RT_PAD: usize = 0x1B4;
pub const OFF_CNT_SCALE: usize = 0x1B8;
pub const OFF_CNT_OFFSET: usize = 0x1C0;
pub const OFF_HOST_SP: usize = 0x1C8;
pub const OFF_HOST_FPCR: usize = 0x1D0;
pub const OFF_RT_RSVD: usize = 0x1D8;

const _: () = {
    assert!(size_of::<GuestState>() == 0x200);
    assert!(core::mem::align_of::<GuestState>() == 64);
    assert!(offset_of!(GuestState, r) == OFF_R);
    assert!(offset_of!(GuestState, nzcv) == OFF_NZCV);
    assert!(offset_of!(GuestState, qge) == OFF_QGE);
    assert!(offset_of!(GuestState, fpscr) == OFF_FPSCR);
    assert!(offset_of!(GuestState, fpexc) == OFF_FPEXC);
    assert!(offset_of!(GuestState, tpidrurw) == OFF_TPIDRURW);
    assert!(offset_of!(GuestState, tpidruro) == OFF_TPIDRURO);
    assert!(offset_of!(GuestState, thumb) == OFF_THUMB);
    assert!(offset_of!(GuestState, it_state) == OFF_IT_STATE);
    assert!(offset_of!(GuestState, excl_valid) == OFF_EXCL_VALID);
    assert!(offset_of!(GuestState, excl_size) == OFF_EXCL_SIZE);
    assert!(offset_of!(GuestState, excl_addr) == OFF_EXCL_ADDR);
    assert!(offset_of!(GuestState, excl_val) == OFF_EXCL_VAL);
    assert!(offset_of!(GuestState, halt_reason) == OFF_HALT_REASON);
    assert!(offset_of!(GuestState, halt_info) == OFF_HALT_INFO);
    assert!(offset_of!(GuestState, _arch_rsvd) == OFF_ARCH_RSVD);
    assert!(offset_of!(GuestState, v) == OFF_V);
    assert!(offset_of!(GuestState, guest_base) == OFF_GUEST_BASE);
    assert!(offset_of!(GuestState, hash_table) == OFF_HASH_TABLE);
    assert!(offset_of!(GuestState, ring) == OFF_RING);
    assert!(offset_of!(GuestState, dispatcher) == OFF_DISPATCHER);
    assert!(offset_of!(GuestState, exit_stub) == OFF_EXIT_STUB);
    assert!(offset_of!(GuestState, hash_shift) == OFF_HASH_SHIFT);
    assert!(offset_of!(GuestState, ring_index) == OFF_RING_INDEX);
    assert!(offset_of!(GuestState, halt_req) == OFF_HALT_REQ);
    assert!(offset_of!(GuestState, _rt_pad) == OFF_RT_PAD);
    assert!(offset_of!(GuestState, cnt_scale) == OFF_CNT_SCALE);
    assert!(offset_of!(GuestState, cnt_offset) == OFF_CNT_OFFSET);
    assert!(offset_of!(GuestState, host_sp) == OFF_HOST_SP);
    assert!(offset_of!(GuestState, host_fpcr) == OFF_HOST_FPCR);
    assert!(offset_of!(GuestState, _rt_rsvd) == OFF_RT_RSVD);
};

impl GuestState {
    /// Every field zero: A32, outside an IT block, no halt.
    pub const fn new() -> GuestState {
        GuestState {
            r: [0; 16],
            nzcv: 0,
            qge: 0,
            fpscr: 0,
            fpexc: 0,
            tpidrurw: 0,
            tpidruro: 0,
            thumb: 0,
            it_state: 0,
            excl_valid: 0,
            excl_size: 0,
            excl_addr: 0,
            excl_val: 0,
            halt_reason: 0,
            halt_info: 0,
            _arch_rsvd: [0; 16],
            v: [[0; 2]; 16],
            guest_base: 0,
            hash_table: 0,
            ring: 0,
            dispatcher: 0,
            exit_stub: 0,
            hash_shift: 0,
            ring_index: 0,
            halt_req: 0,
            _rt_pad: 0,
            cnt_scale: 0,
            cnt_offset: 0,
            host_sp: 0,
            host_fpcr: 0,
            _rt_rsvd: [0; 40],
        }
    }

    /// d(n), n = 0..31 (arm32.md §2.1).
    pub fn d(&self, n: usize) -> u64 {
        self.v[n / 2][n % 2]
    }

    pub fn set_d(&mut self, n: usize, value: u64) {
        self.v[n / 2][n % 2] = value;
    }

    /// s(n), n = 0..31: 32-bit lane `n % 4` of q(n / 4).
    pub fn s(&self, n: usize) -> u32 {
        let d = self.d(n / 2);
        (d >> ((n % 2) * 32)) as u32
    }

    pub fn set_s(&mut self, n: usize, value: u32) {
        let shift = (n % 2) * 32;
        let d = self.d(n / 2) & !(0xFFFF_FFFFu64 << shift);
        self.set_d(n / 2, d | (u64::from(value) << shift));
    }

    /// q(i), i = 0..15, little-endian: d(2i) in the low half.
    pub fn q(&self, i: usize) -> u128 {
        u128::from(self.v[i][0]) | (u128::from(self.v[i][1]) << 64)
    }

    pub fn set_q(&mut self, i: usize, value: u128) {
        self.v[i] = [value as u64, (value >> 64) as u64];
    }

    /// CPSR as reported (arm32.md §2.1): flags, Q and GE, the T bit, the IT bits and USR mode.
    pub fn cpsr(&self) -> u32 {
        let it = u32::from(self.it_state);
        self.nzcv
            | self.qge
            | (u32::from(self.thumb) << 5)
            | ((it & 3) << 25)
            | ((it >> 2) << 10)
            | 0x10
    }
}

impl Default for GuestState {
    fn default() -> Self {
        GuestState::new()
    }
}

/// Why translated code or the interpreter stopped (`GuestState::halt_reason`, arm32.md §2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum HaltReason {
    None = 0,
    Svc = 1,
    IndirectMiss = 2,
    Undefined = 3,
    Breakpoint = 4,
    Poll = 5,
    Fallback = 6,
    Hle = 7,
    Fault = 8,
}

impl HaltReason {
    /// The reason a `halt_reason` value names, or `None` for a value no reason has.
    pub const fn from_u32(value: u32) -> Option<HaltReason> {
        Some(match value {
            0 => HaltReason::None,
            1 => HaltReason::Svc,
            2 => HaltReason::IndirectMiss,
            3 => HaltReason::Undefined,
            4 => HaltReason::Breakpoint,
            5 => HaltReason::Poll,
            6 => HaltReason::Fallback,
            7 => HaltReason::Hle,
            8 => HaltReason::Fault,
            _ => return None,
        })
    }
}
