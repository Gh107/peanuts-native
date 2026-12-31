// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! AArch64 entry trampoline, exit routine and indirect-branch dispatcher (arm32.md §3.2-§3.4, §5.3).
//!
//! The differential test runner, and the runtime crate `rt-arm32` later, share this single copy.
//! Zero C or assembly files live under `engine/`.

#[cfg(target_arch = "aarch64")]
use crate::state::{GuestState, HaltReason};

/// Entry into translated AArch32 code from Rust. Requires `ctx.it_state == 0` (arm32.md §3.2).
///
/// If `ctx.dispatcher` or `ctx.exit_stub` is 0, fills them with [`dispatcher_addr`] and [`exit_stub_addr`].
///
/// # Safety
///
/// Keep all reachable runtime resources live for the entire call. The hash table must match
/// `hash_shift` and include the overflow slots (arm32.md §5.1). Any reachable ring must be writable,
/// private to this thread and initialized with a valid byte index (arm32.md §5.2). All reachable host
/// targets, including nonzero stub overrides, must be trusted executable code obeying arm32.md §3.
/// The guest window and fault handling must cover all guest accesses. Respect Rust aliasing
/// and synchronization rules for the context and all mapped memory throughout execution.
///
/// ```compile_fail,E0133
/// use arm32_core::{GuestState, trampoline::enter};
/// enter(&mut GuestState::new());
/// ```
#[cfg(target_arch = "aarch64")]
pub unsafe fn enter(ctx: &mut GuestState) -> HaltReason {
    // SAFETY: the reference is valid, aligned and unique for the call; the caller guarantees the rest.
    unsafe { enter_raw(ctx) }
}

/// [`enter`] through a raw pointer, so that another thread can ask for a stop while translated code runs: it may
/// write `halt_req` during the call, and only with an atomic store (`AtomicU32::from_ptr` on
/// `&raw mut (*ctx).halt_req`); translated code polls it (arm32.md §3.5).
///
/// # Safety
///
/// `ctx` is valid for reads and writes and aligned, and no Rust reference except the atomic view
/// of `halt_req` described above is used to access the context
/// until the call returns. Apart from `halt_req`, nothing else accesses `*ctx` during the call. Everything
/// [`enter`] requires of the runtime resources holds.
#[cfg(target_arch = "aarch64")]
pub unsafe fn enter_raw(ctx: *mut GuestState) -> HaltReason {
    // SAFETY: the caller makes `ctx` valid; these fields are not written concurrently.
    unsafe {
        assert_eq!(
            (*ctx).it_state,
            0,
            "cannot enter translated code inside an IT block (arm32.md §3.2)"
        );
        if (*ctx).dispatcher == 0 {
            (*ctx).dispatcher = dispatcher_addr();
        }
        if (*ctx).exit_stub == 0 {
            (*ctx).exit_stub = exit_stub_addr();
        }
    }
    // SAFETY: valid aligned storage, the caller guarantees runtime resources.
    let raw = unsafe { pn_arm32_trampoline_enter(ctx) };
    HaltReason::from_u32(raw).expect("trampoline returned invalid HaltReason")
}

/// Address of the dispatcher entry point (`ctx.dispatcher`, arm32.md §5.3).
#[cfg(target_arch = "aarch64")]
pub fn dispatcher_addr() -> u64 {
    pn_arm32_trampoline_dispatch as *const () as usize as u64
}

/// Address of the exit routine (`ctx.exit_stub`, arm32.md §3.4).
#[cfg(target_arch = "aarch64")]
pub fn exit_stub_addr() -> u64 {
    pn_arm32_trampoline_exit as *const () as usize as u64
}

/// Address of the restore half of the exit routine, used by the fault handler (arm32.md §3.6).
#[cfg(target_arch = "aarch64")]
pub fn restore_stub_addr() -> u64 {
    pn_arm32_trampoline_restore as *const () as usize as u64
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn pn_arm32_trampoline_enter(ctx: *mut GuestState) -> u32;
    fn pn_arm32_trampoline_exit();
    fn pn_arm32_trampoline_restore();
    fn pn_arm32_trampoline_dispatch();
}

#[cfg(target_arch = "aarch64")]
macro_rules! def_trampoline {
    ($pfx:literal) => {
        core::arch::global_asm!(
            concat!(".globl ", $pfx, "pn_arm32_trampoline_enter"),
            concat!(".globl ", $pfx, "pn_arm32_trampoline_exit"),
            concat!(".globl ", $pfx, "pn_arm32_trampoline_restore"),
            concat!(".globl ", $pfx, "pn_arm32_trampoline_dispatch"),
            ".p2align 4",
            concat!($pfx, "pn_arm32_trampoline_enter:"),
            // Save host callee-saved registers (160 bytes, 16-byte aligned).
            "sub  sp, sp, #160",
            "stp  x19, x20, [sp, #0]",
            "stp  x21, x22, [sp, #16]",
            "stp  x23, x24, [sp, #32]",
            "stp  x25, x26, [sp, #48]",
            "stp  x27, x28, [sp, #64]",
            "stp  x29, x30, [sp, #80]",
            "stp  d8,  d9,  [sp, #96]",
            "stp  d10, d11, [sp, #112]",
            "stp  d12, d13, [sp, #128]",
            "stp  d14, d15, [sp, #144]",
            // Save host sp and FPCR in ctx.
            "mov  x19, x0",
            "mov  x16, sp",
            "str  x16, [x19, #0x1C8]",
            "mrs  x16, fpcr",
            "str  x16, [x19, #0x1D0]",
            // Load runtime registers (arm32.md §3.2).
            "ldr  x28, [x19, #0x180]", // guest_base
            "ldr  x20, [x19, #0x188]", // hash_table
            "ldr  x22, [x19, #0x190]", // ring
            "ldr  x27, [x19, #0x198]", // dispatcher
            "ldr  w23, [x19, #0x1AC]", // ring_index
            "ldr  w21, [x19, #0x044]", // qge
            // Load guest NZCV, FPCR (VFP mode), FPSR (cumulative bits).
            "ldr  w16, [x19, #0x040]",
            "msr  nzcv, x16",
            "ldr  w16, [x19, #0x048]",
            "and  w17, w16, #0x07C00000", // AHP, DN, FZ, RMode
            "msr  fpcr, x17",
            "movz w17, #0x009F",
            "movk w17, #0x0800, lsl #16", // FPSCR_CUMULATIVE = 0x0800_009F
            "and  w16, w16, w17",
            "msr  fpsr, x16",
            // Load guest GPRs w0..w14.
            "ldp  w0,  w1,  [x19, #0x000]",
            "ldp  w2,  w3,  [x19, #0x008]",
            "ldp  w4,  w5,  [x19, #0x010]",
            "ldp  w6,  w7,  [x19, #0x018]",
            "ldp  w8,  w9,  [x19, #0x020]",
            "ldp  w10, w11, [x19, #0x028]",
            "ldp  w12, w13, [x19, #0x030]",
            "ldr  w14, [x19, #0x038]",
            // Load guest vectors q0..q15.
            "ldp  q0,  q1,  [x19, #0x080]",
            "ldp  q2,  q3,  [x19, #0x0A0]",
            "ldp  q4,  q5,  [x19, #0x0C0]",
            "ldp  q6,  q7,  [x19, #0x0E0]",
            "ldp  q8,  q9,  [x19, #0x100]",
            "ldp  q10, q11, [x19, #0x120]",
            "ldp  q12, q13, [x19, #0x140]",
            "ldp  q14, q15, [x19, #0x160]",
            // Dispatch: x16 = r[15] | thumb (zero-extended).
            "ldr  w16, [x19, #0x03C]",
            "ldrb w17, [x19, #0x058]",
            "orr  w16, w16, w17",
            "br   x27",
            ".p2align 4",
            concat!($pfx, "pn_arm32_trampoline_exit:"),
            // Store guest GPRs w0..w14 and resume pc w16 -> r[15].
            "stp  w0,  w1,  [x19, #0x000]",
            "stp  w2,  w3,  [x19, #0x008]",
            "stp  w4,  w5,  [x19, #0x010]",
            "stp  w6,  w7,  [x19, #0x018]",
            "stp  w8,  w9,  [x19, #0x020]",
            "stp  w10, w11, [x19, #0x028]",
            "stp  w12, w13, [x19, #0x030]",
            "stp  w14, w16, [x19, #0x038]",
            // Unpack exit word w17 = halt_reason | thumb<<8 | it_state<<16; w25 = halt_info.
            "and  w16, w17, #0xFF",
            "str  w16, [x19, #0x068]",
            "lsr  w16, w17, #8",
            "strb w16, [x19, #0x058]",
            "lsr  w16, w17, #16",
            "strb w16, [x19, #0x059]",
            "str  w25, [x19, #0x06C]",
            // Store NZCV, qge, ring_index.
            "mrs  x16, nzcv",
            "str  w16, [x19, #0x040]",
            "str  w21, [x19, #0x044]",
            "str  w23, [x19, #0x1AC]",
            // Store guest vectors q0..q15.
            "stp  q0,  q1,  [x19, #0x080]",
            "stp  q2,  q3,  [x19, #0x0A0]",
            "stp  q4,  q5,  [x19, #0x0C0]",
            "stp  q6,  q7,  [x19, #0x0E0]",
            "stp  q8,  q9,  [x19, #0x100]",
            "stp  q10, q11, [x19, #0x120]",
            "stp  q12, q13, [x19, #0x140]",
            "stp  q14, q15, [x19, #0x160]",
            // Merge FPSR cumulative bits into ctx.fpscr.
            "mrs  x16, fpsr",
            "movz w17, #0x009F",
            "movk w17, #0x0800, lsl #16",
            "and  w16, w16, w17",
            "ldr  w25, [x19, #0x048]",
            "bic  w25, w25, w17",
            "orr  w25, w25, w16",
            "str  w25, [x19, #0x048]",
            concat!($pfx, "pn_arm32_trampoline_restore:"),
            // Fault handler enters here after copying guest state into ctx (arm32.md §3.6). Both paths clear the
            // exclusive monitor (arm32.md §3.4 step 6, CO-01).
            "clrex",
            "ldr  w0,  [x19, #0x068]",
            "ldr  x16, [x19, #0x1D0]",
            "msr  fpcr, x16",
            "ldr  x16, [x19, #0x1C8]",
            "mov  sp,  x16",
            "ldp  d14, d15, [sp, #144]",
            "ldp  d12, d13, [sp, #128]",
            "ldp  d10, d11, [sp, #112]",
            "ldp  d8,  d9,  [sp, #96]",
            "ldp  x29, x30, [sp, #80]",
            "ldp  x27, x28, [sp, #64]",
            "ldp  x25, x26, [sp, #48]",
            "ldp  x23, x24, [sp, #32]",
            "ldp  x21, x22, [sp, #16]",
            "ldp  x19, x20, [sp, #0]",
            "add  sp, sp, #160",
            "ret",
            ".p2align 4",
            concat!($pfx, "pn_arm32_trampoline_dispatch:"),
            // Flag-preserving dispatcher with poll point and 8 probes (arm32.md §5.3).
            "ldr  w17, [x19, #0x1B0]",
            "cbnz w17, 4f",
            "movz w17, #0x79B1",
            "movk w17, #0x9E37, lsl #16",
            "mul  w17, w16, w17",
            "ldr  w25, [x19, #0x1A8]",
            "lsr  w17, w17, w25",
            "add  x17, x20, x17, lsl #4",
            "mov  w25, #8",
            "2:",
            "ldr  x26, [x17]",
            "eor  x26, x26, x16",
            "cbz  x26, 3f",
            "add  x17, x17, #16",
            "sub  w25, w25, #1",
            "cbnz w25, 2b",
            // Miss: halt IndirectMiss (2), info = key, resume pc = key & !1, thumb = key & 1.
            "mov  w25, w16",
            "movz w17, #2",
            "bfi  w17, w16, #8, #1",
            "and  w16, w16, #~1",
            concat!("b ", $pfx, "pn_arm32_trampoline_exit"),
            "3:",
            "ldr  x17, [x17, #8]",
            "br   x17",
            "4:",
            // Poll: halt Poll (5), info = 0, resume pc = key & !1, thumb = key & 1.
            "mov  w25, wzr",
            "movz w17, #5",
            "bfi  w17, w16, #8, #1",
            "and  w16, w16, #~1",
            concat!("b ", $pfx, "pn_arm32_trampoline_exit"),
        );
    };
}

#[cfg(all(target_arch = "aarch64", target_vendor = "apple"))]
def_trampoline!("_");

#[cfg(all(target_arch = "aarch64", not(target_vendor = "apple")))]
def_trampoline!("");

#[cfg(all(test, target_arch = "aarch64"))]
mod tests {
    use super::*;
    use crate::format::{EntryRecord, build_hash_table};

    macro_rules! def_target {
        ($pfx:literal) => {
            core::arch::global_asm!(
                concat!(".globl ", $pfx, "pn_arm32_test_target"),
                ".p2align 4",
                concat!($pfx, "pn_arm32_test_target:"),
                // Touch every caller-visible guest register, flags, qge, ring_index, FPSR and vectors.
                "add  w0,  w0,  #1",
                "add  w1,  w1,  #2",
                "add  w14, w14, #14",
                "add  w21, w21, #0x10000", // bump GE[0]
                "add  w23, w23, #8",
                "and  w23, w23, #0x1F8",
                // Set FPSR.QC (bit 27) and FPSR.IXC (bit 4).
                "movz w17, #0x0010",
                "movk w17, #0x0800, lsl #16",
                "msr  fpsr, x17",
                // Set NZCV = 0b1010 (N=1, Z=0, C=1, V=0).
                "movz w17, #0xA000, lsl #16",
                "msr  nzcv, x17",
                // Modify q0 and q15.
                "dup  v0.4s, w0",
                "dup  v15.4s, w1",
                // Exit with Svc (1), thumb = 1, it_state = 0x1C, info = 0x42, resume pc = 0x1006.
                "movz w16, #0x1006",
                "movz w17, #0x0101",
                "movk w17, #0x001C, lsl #16",
                "movz w25, #0x0042",
                "ldr  x26, [x19, #0x1A0]",
                "br   x26",
            );
        };
    }

    #[cfg(target_vendor = "apple")]
    def_target!("_");
    #[cfg(not(target_vendor = "apple"))]
    def_target!("");

    unsafe extern "C" {
        fn pn_arm32_test_target();
    }

    #[test]
    fn indirect_miss_a32_and_t32_preserve_flags() {
        let (table, shift) = build_hash_table(&[], 0).expect("hash table");
        for (addr, thumb) in [(0x2000u32, 0u8), (0x3004u32, 1u8)] {
            let mut ctx = GuestState::new();
            ctx.r[15] = addr;
            ctx.thumb = thumb;
            ctx.nzcv = 0x9000_0000;
            ctx.hash_table = table.as_ptr() as u64;
            ctx.hash_shift = shift;
            // SAFETY: the live empty table guarantees a miss before any guest code runs.
            let reason = unsafe { enter(&mut ctx) };
            assert_eq!(reason, HaltReason::IndirectMiss);
            assert_eq!(ctx.halt_reason, HaltReason::IndirectMiss as u32);
            assert_eq!(ctx.halt_info, addr | u32::from(thumb));
            assert_eq!(ctx.r[15], addr);
            assert_eq!(ctx.thumb, thumb);
            assert_eq!(ctx.nzcv, 0x9000_0000);
        }
    }

    #[test]
    fn poll_exit_preserves_key_and_flags() {
        let (table, shift) = build_hash_table(&[], 0).expect("hash table");
        let mut ctx = GuestState::new();
        ctx.r[15] = 0x4008;
        ctx.thumb = 1;
        ctx.nzcv = 0x5000_0000;
        ctx.halt_req = 1;
        ctx.hash_table = table.as_ptr() as u64;
        ctx.hash_shift = shift;
        // SAFETY: the dispatcher polls before accessing the live empty table.
        let reason = unsafe { enter(&mut ctx) };
        assert_eq!(reason, HaltReason::Poll);
        assert_eq!(ctx.halt_info, 0);
        assert_eq!(ctx.r[15], 0x4008);
        assert_eq!(ctx.thumb, 1);
        assert_eq!(ctx.nzcv, 0x5000_0000);
    }

    #[test]
    fn round_trip_through_hash_table() {
        let target = pn_arm32_test_target as *const () as usize as u64;
        let (table, shift) = build_hash_table(
            &[EntryRecord {
                key: 0x1004,
                code_off: 0,
            }],
            target,
        )
        .expect("hash table");
        let mut ctx = GuestState::new();
        ctx.r[0] = 10;
        ctx.r[1] = 20;
        ctx.r[14] = 100;
        ctx.r[15] = 0x1004;
        ctx.qge = 0x0002_0000;
        ctx.ring_index = 0x1F8;
        // Set control bits (RMode=1, FZ=1, DN=1, AHP=1) + pre-existing IOC bit.
        ctx.fpscr = 0x0740_0001;
        ctx.hash_table = table.as_ptr() as u64;
        ctx.hash_shift = shift;
        // SAFETY: the only target is the ABI test stub, which uses no ring or guest memory.
        let reason = unsafe { enter(&mut ctx) };
        assert_eq!(reason, HaltReason::Svc);
        assert_eq!(ctx.r[0], 11);
        assert_eq!(ctx.r[1], 22);
        assert_eq!(ctx.r[14], 114);
        assert_eq!(ctx.r[15], 0x1006);
        assert_eq!(ctx.thumb, 1);
        assert_eq!(ctx.it_state, 0x1C);
        assert_eq!(ctx.halt_info, 0x42);
        assert_eq!(ctx.qge, 0x0003_0000);
        assert_eq!(ctx.ring_index, 0);
        assert_eq!(ctx.nzcv, 0xA000_0000);
        // Control bits preserved; FPSR cumulative bits replaced (QC | IXC set, old IOC cleared).
        assert_eq!(ctx.fpscr, 0x0740_0000 | 0x0800_0010);
        assert_eq!(
            ctx.q(0),
            (11u128) | (11u128 << 32) | (11u128 << 64) | (11u128 << 96)
        );
        assert_eq!(
            ctx.q(15),
            (22u128) | (22u128 << 32) | (22u128 << 64) | (22u128 << 96)
        );
        assert!(restore_stub_addr() > exit_stub_addr());
    }
}
