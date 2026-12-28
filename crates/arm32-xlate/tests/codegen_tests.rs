// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Tests for `arm32_xlate::{dispatch, codegen, artifact}`.
//!
//! Cross-platform tests check CO-01 (acquire/release exclusives), CO-10 (call return entries), CO-12 (`REVMAP`
//! lookup) and CO-14 (artifact round-trip and determinism). Linux `aarch64` tests execute emitted AArch64 code
//! directly through `arm32_core::trampoline::enter` and compare against `arm32_core::interp::run`.

use arm32_core::format::{
    ArtifactView, FLAG_HAS_T32, LayoutRecord, ModuleRecord, RegionKind, RevmapKind, sha256,
};
use arm32_core::ir::Terminator;
use arm32_xlate::artifact::{ArtifactInput, write_artifact};
use arm32_xlate::codegen::translate_blocks;
use arm32_xlate::discover::{DiscoverOptions, Image, Reason, Seed, discover};

const BASE: u32 = 0x1000;

fn words(ws: &[u32]) -> Vec<u8> {
    ws.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn halfwords(hs: &[u16]) -> Vec<u8> {
    hs.iter().flat_map(|h| h.to_le_bytes()).collect()
}

fn image(base: u32, b: &[u8]) -> Image<'_> {
    Image {
        base,
        bytes: b,
        text: 0..b.len() as u32,
    }
}

fn entry(key: u32) -> Seed {
    Seed {
        key,
        reason: Reason::Entry,
    }
}

fn a64_words(code: &[u8]) -> Vec<u32> {
    code.chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

// A32 `ldrexb/strexb/ldrexh/strexh/ldrex/strex/ldrexd/strexd/clrex/svc` (assembled via clang).
const A32_EXCL_ALL: &[u32] = &[
    0xE1D0_1F9F, // ldrexb r1, [r0]
    0xE1C0_2F91, // strexb r2, r1, [r0]
    0xE1F0_3F9F, // ldrexh r3, [r0]
    0xE1E0_4F93, // strexh r4, r3, [r0]
    0xE190_5F9F, // ldrex  r5, [r0]
    0xE180_6F95, // strex  r6, r5, [r0]
    0xE1B0_8F9F, // ldrexd r8, r9, [r0]
    0xE1A0_7F98, // strexd r7, r8, r9, [r0]
    0xF57F_F01F, // clrex
    0xEF00_0013, // svc #0x13
];

// A32 recursion program (CO-09): entry at +0x00, rec at +0x08.
const A32_RECURSE: &[u32] = &[
    0xEB00_0000, // bl +8 (rec)
    0xEF00_0014, // svc #0x14
    0xE350_0000, // cmp r0, #0
    0x012F_FF1E, // bxeq lr
    0xE52D_E004, // str lr, [sp, #-4]!
    0xE240_0001, // sub r0, r0, #1
    0xE281_1001, // add r1, r1, #1
    0xEBFF_FFF9, // bl rec (0x08)
    0xE49D_F004, // ldr pc, [sp], #4
];

#[test]
fn co01_exclusives_emit_acquire_release() {
    // carry-over: #3271 test_a32_translate_mem.py:135-144, #3624 arm32_xlate.c:1952-1956 (CO-01)
    let b = words(A32_EXCL_ALL);
    let d = discover(
        &[image(BASE, &b)],
        &[entry(BASE)],
        &DiscoverOptions::default(),
    );
    let compiled = translate_blocks(&d.blocks, &[]).unwrap();
    let ws = a64_words(&compiled.code);

    // Must contain acquire/release exclusive encodings (LDAXR*/STLXR*/LDAXP/STLXP) and CLREX.
    let has_mask = |mask: u32, pat: u32| ws.iter().any(|&w| w & mask == pat);
    assert!(has_mask(0xFFFF_FC00, 0x085F_FC00), "missing ldaxrb");
    assert!(has_mask(0xFFE0_FC00, 0x0800_FC00), "missing stlxrb");
    assert!(has_mask(0xFFFF_FC00, 0x485F_FC00), "missing ldaxrh");
    assert!(has_mask(0xFFE0_FC00, 0x4800_FC00), "missing stlxrh");
    assert!(has_mask(0xFFFF_FC00, 0x885F_FC00), "missing ldaxr");
    assert!(has_mask(0xFFE0_FC00, 0x8800_FC00), "missing stlxr");
    assert!(has_mask(0xFFFF_8000, 0x887F_8000), "missing ldaxp");
    assert!(has_mask(0xFFE0_8000, 0x8820_8000), "missing stlxp");
    assert!(ws.contains(&0xD503_3F5F), "missing clrex");
    // Must NEVER emit non-acquire/release LDXR/STXR (o0 bit 15 = 0).
    assert!(
        !ws.iter()
            .any(|&w| (w & 0x3F20_FC00) == 0x0800_7C00 && (w & 0x0000_8000) == 0),
        "found non-acquire/release exclusive"
    );
}

#[test]
fn co10_calls_have_return_entries() {
    // carry-over: #3332 prepare_encoder.py:8-78 (CO-10)
    let b = words(A32_RECURSE);
    let d = discover(
        &[image(BASE, &b)],
        &[entry(BASE)],
        &DiscoverOptions::default(),
    );
    let compiled = translate_blocks(&d.blocks, &[]).unwrap();
    for built in d.blocks.values() {
        let mut t = &built.block.term;
        if let Terminator::If { then, .. } = t {
            t = then;
        }
        match *t {
            Terminator::Call { ret, .. } | Terminator::CallIndirect { ret, .. } => {
                assert!(
                    compiled.entries.iter().any(|e| e.key == ret),
                    "missing ENTRIES record for call return {ret:#010x}"
                );
            }
            _ => {}
        }
    }
}

#[test]
fn co12_and_co14_artifact_round_trip_and_determinism() {
    // carry-over: #3624 dm.h:138-181 (CO-12), #3332 pack_arm32.py (CO-14)
    let a32 = words(&[0xE3A0_0001, 0xEF00_0001]); // mov r0, #1; svc #1
    let t32 = halfwords(&[0x2005, 0x1DC0, 0x280C, 0xBF08, 0x2163, 0xDF17]);
    let d = discover(
        &[image(0x2000, &a32), image(0x1000, &t32)],
        &[entry(0x2000), entry(0x1001)],
        &DiscoverOptions::default(),
    );
    let compiled = translate_blocks(&d.blocks, &[(0x3000, 99)]).unwrap();
    let mods = [
        ModuleRecord {
            file_sha256: sha256(&a32),
            guest_base: 0x2000,
            image_size: 0x10000,
            text_off: 0,
            text_size: a32.len() as u32,
            flags: 0,
            name_off: 0,
        },
        ModuleRecord {
            file_sha256: sha256(&t32),
            guest_base: 0x1000,
            image_size: 0x10000,
            text_off: 0,
            text_size: t32.len() as u32,
            flags: 1,
            name_off: 4,
        },
    ];
    let layouts = [
        LayoutRecord {
            kind: RegionKind::Guard as u32,
            base: 0,
            size: 0x0001_0000,
            perms: 0,
        },
        LayoutRecord {
            kind: RegionKind::Guard as u32,
            base: 0xFE00_0000,
            size: 0x0200_0000,
            perms: 0,
        },
    ];
    let input = ArtifactInput {
        modules: &mods,
        layouts: &layouts,
        code: &compiled.code,
        entries: &compiled.entries,
        revmap: &compiled.revmap,
        fallbacks: &[],
        hles: &[],
        strings: b"a32\0t32\0",
        options_digest: sha256(b"opts"),
        flags: FLAG_HAS_T32,
    };
    let art1 = write_artifact(&input);
    let art2 = write_artifact(&input);
    assert_eq!(art1, art2, "artifact output must be deterministic");

    let view = ArtifactView::parse(&art1).unwrap();
    view.verify_modules(&[sha256(&a32), sha256(&t32)]).unwrap();
    assert_eq!(view.lookup_revmap(0).unwrap().kind, RevmapKind::Stub as u8);
    let e_a32 = compiled
        .entries
        .iter()
        .find(|e| e.key == 0x2000)
        .unwrap()
        .code_off;
    let e_t32 = compiled
        .entries
        .iter()
        .find(|e| e.key == 0x1001)
        .unwrap()
        .code_off;
    assert_eq!(view.lookup_revmap(e_a32).unwrap().key, 0x2000);
    assert_eq!(view.lookup_revmap(e_t32).unwrap().key, 0x1001);
}

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
mod hw {
    use super::*;
    use arm32_core::format::build_hash_table;
    use arm32_core::interp::{FlatMemory, GuestMemory, run};
    use arm32_core::trampoline::enter;
    use arm32_core::{GuestState, HaltReason};
    use core::arch::asm;
    use core::ffi::c_void;

    const PROT_NONE: i32 = 0;
    const PROT_READ: i32 = 1;
    const PROT_WRITE: i32 = 2;
    const PROT_EXEC: i32 = 4;
    const MAP_PRIVATE: i32 = 0x02;
    const MAP_ANONYMOUS: i32 = 0x20;
    const MAP_FAILED: *mut c_void = !0usize as *mut c_void;

    unsafe extern "C" {
        fn mmap(
            addr: *mut c_void,
            length: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            offset: i64,
        ) -> *mut c_void;
        fn munmap(addr: *mut c_void, length: usize) -> i32;
        fn mprotect(addr: *mut c_void, length: usize, prot: i32) -> i32;
    }

    struct ExecBuf {
        ptr: *mut u8,
        len: usize,
    }

    impl ExecBuf {
        fn new(code: &[u8]) -> ExecBuf {
            let page = 4096usize;
            let len = (code.len().max(1) + page - 1) & !(page - 1);
            // SAFETY: anonymous private RW mapping, flushed and changed to RX before execution.
            unsafe {
                let p = mmap(
                    core::ptr::null_mut(),
                    len,
                    PROT_READ | PROT_WRITE,
                    MAP_PRIVATE | MAP_ANONYMOUS,
                    -1,
                    0,
                );
                assert_ne!(p, MAP_FAILED, "mmap code failed");
                core::ptr::copy_nonoverlapping(code.as_ptr(), p as *mut u8, code.len());
                flush_icache(p as usize, len);
                assert_eq!(mprotect(p, len, PROT_READ | PROT_EXEC), 0);
                ExecBuf {
                    ptr: p as *mut u8,
                    len,
                }
            }
        }
    }

    impl Drop for ExecBuf {
        fn drop(&mut self) {
            // SAFETY: allocated by `mmap` in `ExecBuf::new`.
            unsafe {
                let _ = munmap(self.ptr as *mut c_void, self.len);
            }
        }
    }

    unsafe fn flush_icache(start: usize, len: usize) {
        let mut p = start & !63usize;
        let end = start + len;
        while p < end {
            // SAFETY: valid mapped range.
            unsafe {
                asm!("dc cvau, {p}", p = in(reg) p, options(nostack));
            }
            p += 64;
        }
        unsafe {
            asm!("dsb ish", options(nostack));
        }
        p = start & !63usize;
        while p < end {
            unsafe {
                asm!("ic ivau, {p}", p = in(reg) p, options(nostack));
            }
            p += 64;
        }
        unsafe {
            asm!("dsb ish", "isb", options(nostack));
        }
    }

    struct RingBuf {
        slots: Box<[u64; 128]>, // 64 guest + 64 host
    }

    impl RingBuf {
        fn new() -> RingBuf {
            let mut slots = Box::new([0u64; 128]);
            for s in &mut slots[..64] {
                *s = u64::MAX;
            }
            RingBuf { slots }
        }
    }

    fn compare_with_interp(
        code_bytes: &[u8],
        start_key: u32,
        init: impl Fn(&mut GuestState),
        data_init: &[u8],
        hles: &[(u32, u32)],
    ) -> (GuestState, Vec<u8>) {
        compare_with_interp_seeded(
            code_bytes,
            start_key,
            &[entry(start_key)],
            init,
            data_init,
            hles,
        )
    }

    fn compare_with_interp_seeded(
        code_bytes: &[u8],
        start_key: u32,
        seeds: &[Seed],
        init: impl Fn(&mut GuestState),
        data_init: &[u8],
        hles: &[(u32, u32)],
    ) -> (GuestState, Vec<u8>) {
        let d = discover(
            &[image(BASE, code_bytes)],
            seeds,
            &DiscoverOptions::default(),
        );
        let compiled = translate_blocks(&d.blocks, hles).unwrap();
        let exec = ExecBuf::new(&compiled.code);
        let (table, shift) = build_hash_table(&compiled.entries, exec.ptr as u64);
        let mut ring = RingBuf::new();

        // Guest window: 0x0000..0x10000 mapped RW (code is read from host by interp; data lives at 0x8000).
        let win_len = 0x10000usize;
        let win = unsafe {
            let p = mmap(
                core::ptr::null_mut(),
                win_len,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANONYMOUS,
                -1,
                0,
            );
            assert_ne!(p, MAP_FAILED, "mmap guest window failed");
            p as *mut u8
        };
        unsafe {
            core::ptr::copy_nonoverlapping(data_init.as_ptr(), win.add(0x8000), data_init.len());
        }

        let mut s_jit = GuestState::new();
        s_jit.r[15] = start_key & !1;
        s_jit.thumb = (start_key & 1) as u8;
        init(&mut s_jit);
        s_jit.guest_base = win as u64;
        s_jit.hash_table = table.as_ptr() as u64;
        s_jit.ring = ring.slots.as_mut_ptr() as u64;
        s_jit.hash_shift = shift;

        // Check x24 sentinel preserved across translated execution (CO-13).
        let x24_before: u64 = 0xDEAD_BEEF_CAFE_BABEu64;
        let x24_after: u64;
        let reason_jit: HaltReason;
        unsafe {
            let mut old_x24: u64;
            asm!(
                "mov {old}, x24",
                "mov x24, {sent}",
                old = out(reg) old_x24,
                sent = in(reg) x24_before,
                options(nostack),
            );
            reason_jit = enter(&mut s_jit);
            asm!(
                "mov {after}, x24",
                "mov x24, {old}",
                after = out(reg) x24_after,
                old = in(reg) old_x24,
                options(nostack),
            );
        }
        assert_eq!(x24_after, x24_before, "x24 clobbered (CO-13)");

        let mut jit_data = vec![0u8; data_init.len()];
        unsafe {
            core::ptr::copy_nonoverlapping(win.add(0x8000), jit_data.as_mut_ptr(), data_init.len());
            let _ = munmap(win as *mut c_void, win_len);
            let _ = PROT_NONE;
        }

        // Run reference interpreter.
        let mut code_src = FlatMemory::new(BASE, code_bytes.len().max(4));
        code_src.write(BASE, code_bytes).unwrap();
        let mut mem = FlatMemory::new(0x8000, data_init.len().max(4));
        if !data_init.is_empty() {
            mem.write(0x8000, data_init).unwrap();
        }
        let mut s_int = GuestState::new();
        s_int.r[15] = start_key & !1;
        s_int.thumb = (start_key & 1) as u8;
        init(&mut s_int);
        let reason_int = run(&mut s_int, &mut mem, &code_src, 100_000);

        assert_eq!(reason_jit, reason_int, "halt_reason mismatch");
        assert_eq!(s_jit.halt_info, s_int.halt_info, "halt_info mismatch");
        assert_eq!(s_jit.r, s_int.r, "GPR mismatch");
        assert_eq!(s_jit.nzcv, s_int.nzcv, "NZCV mismatch");
        assert_eq!(s_jit.qge, s_int.qge, "QGE mismatch");
        assert_eq!(s_jit.fpscr, s_int.fpscr, "FPSCR mismatch");
        assert_eq!(s_jit.v, s_int.v, "VFP/NEON register mismatch");
        assert_eq!(s_jit.thumb, s_int.thumb, "thumb mismatch");
        let mut int_data = vec![0u8; data_init.len()];
        if !data_init.is_empty() {
            mem.read(0x8000, &mut int_data).unwrap();
        }
        assert_eq!(jit_data, int_data, "memory mismatch");
        (s_jit, jit_data)
    }

    #[test]
    fn a32_alu_matches_interp() {
        let code = words(&[
            0xE091_0002, // adds r0, r1, r2
            0xE0B4_3005, // adcs r3, r4, r5
            0xE051_6002, // subs r6, r1, r2
            0xE0D4_7005, // sbcs r7, r4, r5
            0xE271_8000, // rsbs r8, r1, #0
            0xE739_F211, // udiv r9, r1, r2
            0xE71A_F211, // sdiv r10, r1, r2
            0xE08C_B291, // umull r11, r12, r1, r2
            0xE16F_0F10, // clz r0, r0
            0xE6FF_1F31, // rbit r1, r1
            0xE6BF_2F32, // rev r2, r2
            0xE6BF_3FB3, // rev16 r3, r3
            0xE6FF_4FB4, // revsh r4, r4
            0xE7E7_5256, // ubfx r5, r6, #4, #8
            0xE7A7_6257, // sbfx r6, r7, #4, #8
            0xE7CB_7418, // bfi r7, r8, #8, #4
            0xEF00_0010, // svc #0x10
        ]);
        for (r1, r2, r4, r5, nzcv) in [
            (0x8000_0000u32, 0xFFFF_FFFF, 10, 20, 0x2000_0000),
            (0x1234_5678, 0, 0xFFFF_FFFF, 1, 0x0000_0000),
            (0x8000_0000, 1, 0x8000_0000, 0x8000_0000, 0xF000_0000),
        ] {
            compare_with_interp(
                &code,
                BASE,
                |s| {
                    s.r[1] = r1;
                    s.r[2] = r2;
                    s.r[4] = r4;
                    s.r[5] = r5;
                    s.nzcv = nzcv;
                },
                &[],
                &[],
            );
        }
    }

    #[test]
    fn a32_shifts_match_interp() {
        let code = words(&[
            0xE1B0_0001, // movs r0, r1
            0xE1B0_2F81, // lsls r2, r1, #31
            0xE1B0_3021, // lsrs r3, r1, #32
            0xE1B0_4041, // asrs r4, r1, #32
            0xE1B0_5061, // rrxs r5, r1
            0xE1B0_63E1, // rors r6, r1, #7
            0xE1B0_7811, // lsls r7, r1, r8
            0xE1B0_9831, // lsrs r9, r1, r8
            0xE1B0_A851, // asrs r10, r1, r8
            0xE1B0_B871, // rors r11, r1, r8
            0xEF00_0011, // svc #0x11
        ]);
        for (r1, r8, nzcv) in [
            (0x8000_0005u32, 0u32, 0x2000_0000u32),
            (0x8000_0005, 15, 0x0000_0000),
            (0x8000_0005, 32, 0x2000_0000),
            (0x8000_0005, 37, 0x0000_0000),
            (0x0000_0001, 64, 0x2000_0000),
        ] {
            compare_with_interp(
                &code,
                BASE,
                |s| {
                    s.r[1] = r1;
                    s.r[8] = r8;
                    s.nzcv = nzcv;
                },
                &[],
                &[],
            );
        }
    }

    #[test]
    fn a32_memory_and_exclusives_match_interp() {
        let code = words(&[
            0xE580_1000, // str r1, [r0]
            0xE590_2000, // ldr r2, [r0]
            0xE5C0_1004, // strb r1, [r0, #4]
            0xE5D0_3004, // ldrb r3, [r0, #4]
            0xE1D0_40D4, // ldrsb r4, [r0, #4]
            0xE1C0_10B6, // strh r1, [r0, #6]
            0xE1D0_50B6, // ldrh r5, [r0, #6]
            0xE1D0_60F6, // ldrsh r6, [r0, #6]
            0xE190_7F9F, // ldrex r7, [r0]
            0xE180_8F91, // strex r8, r1, [r0]
            0xE190_9F9F, // ldrex r9, [r0]
            0xF57F_F01F, // clrex
            0xE180_AF92, // strex r10, r2, [r0]
            0xF57F_F05B, // dmb ish
            0xEF00_0012, // svc #0x12
        ]);
        let (s, _) = compare_with_interp(
            &code,
            BASE,
            |s| {
                s.r[0] = 0x8000;
                s.r[1] = 0xDEAD_BEEF;
            },
            &[0u8; 64],
            &[],
        );
        assert_eq!(s.r[8], 0); // first strex succeeds
        assert_eq!(s.r[10], 1); // strex after clrex fails
    }

    #[test]
    fn co09_return_ring_recursion_65_deep() {
        // carry-over: #3332 prepare_encoder.py:8-78, tests/translation.c:76 (CO-09)
        let code = words(A32_RECURSE);
        let (s, _) = compare_with_interp(
            &code,
            BASE,
            |s| {
                s.r[0] = 65;
                s.r[1] = 0;
                s.r[13] = 0x8800; // stack inside guest window
            },
            &[0u8; 0x1000],
            &[],
        );
        assert_eq!(s.r[0], 0);
        assert_eq!(s.r[1], 65);
    }

    #[test]
    fn a32_loop_and_poll_work() {
        let code = words(&[
            0xE3A0_0000, // mov r0, #0
            0xE280_0001, // loop: add r0, r0, #1
            0xE251_1001, // subs r1, r1, #1
            0x1AFF_FFFC, // bne loop
            0xEF00_0016, // svc #0x16
        ]);
        let (s, _) = compare_with_interp(
            &code,
            BASE,
            |s| {
                s.r[1] = 50;
            },
            &[],
            &[],
        );
        assert_eq!(s.r[0], 50);

        // Verify poll halt when halt_req is set before entering the loop.
        let d = discover(
            &[image(BASE, &code)],
            &[entry(BASE)],
            &DiscoverOptions::default(),
        );
        let compiled = translate_blocks(&d.blocks, &[]).unwrap();
        let exec = ExecBuf::new(&compiled.code);
        let (table, shift) = build_hash_table(&compiled.entries, exec.ptr as u64);
        let mut ring = RingBuf::new();
        let mut s = GuestState::new();
        s.r[15] = BASE;
        s.r[1] = 10;
        s.halt_req = 1;
        s.hash_table = table.as_ptr() as u64;
        s.ring = ring.slots.as_mut_ptr() as u64;
        s.hash_shift = shift;
        assert_eq!(enter(&mut s), HaltReason::Poll);
        assert_eq!(s.r[15], BASE);
        assert_eq!(s.halt_info, 0);
    }

    #[test]
    fn co11_cntvct_matches_runtime_formula() {
        // carry-over: #3624 arm32_xlate.c:1615-1624, hle_arm32.c:174 (CO-11)
        let code = words(&[
            0xEC51_0F1E, // mrrc p15, #1, r0, r1, c14
            0xEF00_0015, // svc #0x15
        ]);
        let d = discover(
            &[image(BASE, &code)],
            &[entry(BASE)],
            &DiscoverOptions::default(),
        );
        let compiled = translate_blocks(&d.blocks, &[]).unwrap();
        let exec = ExecBuf::new(&compiled.code);
        let (table, shift) = build_hash_table(&compiled.entries, exec.ptr as u64);
        let mut ring = RingBuf::new();
        let mut s = GuestState::new();
        s.r[15] = BASE;
        s.cnt_scale = 1u64 << 32; // 1:1
        s.cnt_offset = 100;
        s.hash_table = table.as_ptr() as u64;
        s.ring = ring.slots.as_mut_ptr() as u64;
        s.hash_shift = shift;

        let t0: u64;
        let t1: u64;
        unsafe { asm!("mrs {t}, cntvct_el0", t = out(reg) t0, options(nostack)) };
        assert_eq!(enter(&mut s), HaltReason::Svc);
        unsafe { asm!("mrs {t}, cntvct_el0", t = out(reg) t1, options(nostack)) };
        let got = u64::from(s.r[0]) | (u64::from(s.r[1]) << 32);
        assert!(got >= t0.wrapping_sub(100) && got <= t1.wrapping_sub(100));
    }

    #[test]
    fn t32_it_and_cbz_match_interp() {
        let code = halfwords(&[
            0x2005, // movs r0, #5
            0x1DC0, // adds r0, r0, #7
            0x280C, // cmp r0, #12
            0xBF08, // it eq
            0x2163, // moveq r1, #99
            0xB102, // cbz r2, skip
            0x2301, // movs r3, #1
            0xDF17, // skip: svc #0x17
        ]);
        for r2 in [0u32, 1u32] {
            compare_with_interp(
                &code,
                BASE | 1,
                |s| {
                    s.r[2] = r2;
                },
                &[],
                &[],
            );
        }
    }

    #[test]
    fn hle_stub_exits_with_id() {
        let code = words(&[0xEF00_0000]);
        let d = discover(
            &[image(BASE, &code)],
            &[entry(BASE)],
            &DiscoverOptions::default(),
        );
        let compiled = translate_blocks(&d.blocks, &[(0x5000, 77)]).unwrap();
        let exec = ExecBuf::new(&compiled.code);
        let (table, shift) = build_hash_table(&compiled.entries, exec.ptr as u64);
        let mut ring = RingBuf::new();
        let mut s = GuestState::new();
        s.r[15] = 0x5000;
        s.r[14] = 0x1234;
        s.hash_table = table.as_ptr() as u64;
        s.ring = ring.slots.as_mut_ptr() as u64;
        s.hash_shift = shift;
        assert_eq!(enter(&mut s), HaltReason::Hle);
        assert_eq!(s.halt_info, 77);
        assert_eq!(s.r[15], 0x5000);
        assert_eq!(s.r[14], 0x1234);
    }

    #[test]
    fn a32_dsp_sat_and_qarith_match_interp() {
        // carry-over: new vector 6 (CO-06: Q flag set by SSAT/USAT/QArith)
        let code = words(&[
            0xE6A7_0011, // ssat r0, #8, r1
            0xE6E8_2011, // usat r2, #8, r1
            0xE6BF_3011, // ssat r3, #32, r1
            0xE6E0_4011, // usat r4, #0, r1
            0xE6A7_5F36, // ssat16 r5, #8, r6
            0xE6E8_7F36, // usat16 r7, #8, r6
            0xE10A_8059, // qadd r8, r9, r10
            0xE12A_B059, // qsub r11, r9, r10
            0xE14A_C059, // qdadd r12, r9, r10
            0xE16A_0059, // qdsub r0, r9, r10
            0xEF00_0020, // svc #0x20
        ]);
        for (r1, r6, r9, r10, nzcv, qge) in [
            (
                0x0000_0020u32,
                0x0010_FFF0u32,
                100u32,
                50u32,
                0xA000_0000u32,
                0x0005_0000u32,
            ),
            (
                0x0000_0100,
                0x0100_FF00,
                0x7FFF_FFFF,
                0x0000_0001,
                0x5000_0000,
                0x000A_0000,
            ),
            (
                0xFFFF_FE00,
                0x8000_7FFF,
                0x8000_0000,
                0x4000_0000,
                0xF000_0000,
                0x0000_0000,
            ),
            (
                0x0000_0000,
                0x007F_FF80,
                0x0000_0001,
                0x7FFF_FFFF,
                0x6000_0000,
                0x000F_0000,
            ),
        ] {
            compare_with_interp(
                &code,
                BASE,
                |s| {
                    s.r[1] = r1;
                    s.r[6] = r6;
                    s.r[9] = r9;
                    s.r[10] = r10;
                    s.nzcv = nzcv;
                    s.qge = qge;
                },
                &[],
                &[],
            );
        }
    }

    #[test]
    fn a32_dsp_parallel_sel_usad8_match_interp() {
        let code = words(&[
            0xE611_0F92, // sadd8 r0, r1, r2
            0xE611_3FF2, // ssub8 r3, r1, r2
            0xE651_4F92, // uadd8 r4, r1, r2
            0xE651_5FF2, // usub8 r5, r1, r2
            0xE611_6F12, // sadd16 r6, r1, r2
            0xE611_7F32, // sasx r7, r1, r2
            0xE611_8F52, // ssax r8, r1, r2
            0xE621_9F12, // qadd16 r9, r1, r2
            0xE661_AFF2, // uqsub8 r10, r1, r2
            0xE631_BF12, // shadd16 r11, r1, r2
            0xE671_CF92, // uhadd8 r12, r1, r2
            0xE681_0FB2, // sel r0, r1, r2
            0xE783_F211, // usad8 r3, r1, r2
            0xEF00_0021, // svc #0x21
        ]);
        for (r1, r2, nzcv) in [
            (0x01FF_807Fu32, 0x0201_8080u32, 0x9000_0000u32),
            (0x7FFF_8000, 0x0001_FFFF, 0x6000_0000),
            (0xFFFF_0000, 0x0001_0001, 0xF000_0000),
        ] {
            compare_with_interp(
                &code,
                BASE,
                |s| {
                    s.r[1] = r1;
                    s.r[2] = r2;
                    s.nzcv = nzcv;
                },
                &[],
                &[],
            );
        }
    }

    #[test]
    fn a32_dsp_multiplies_match_interp() {
        // carry-over: new vector 6 (CO-06: SMLAxy sets Q)
        let code = words(&[
            0xE160_0281, // smulbb r0, r1, r2
            0xE103_4281, // smlabb r3, r1, r2, r4
            0xE105_42A1, // smlatb r5, r1, r2, r4
            0xE126_02A1, // smulwb r6, r1, r2
            0xE127_4281, // smlawb r7, r1, r2, r4
            0xE149_8281, // smlalbb r8, r9, r1, r2
            0xE70A_F211, // smuad r10, r1, r2
            0xE70B_4231, // smladx r11, r1, r2, r4
            0xE70C_F251, // smusd r12, r1, r2
            0xE749_8211, // smlald r8, r9, r1, r2
            0xE749_8271, // smlsldx r8, r9, r1, r2
            0xE750_F211, // smmul r0, r1, r2
            0xE753_4211, // smmla r3, r1, r2, r4
            0xE755_42F1, // smmlsr r5, r1, r2, r4
            0xE049_8291, // umaal r8, r9, r1, r2
            0xEF00_0022, // svc #0x22
        ]);
        for (r1, r2, r4, r8, r9, nzcv) in [
            (
                0x8000_8000u32,
                0x8000_8000u32,
                0x7FFF_FFFFu32,
                0xFFFF_FFFFu32,
                0xFFFF_FFFFu32,
                0x5000_0000u32,
            ),
            (
                0x1234_FEDC,
                0x89AB_4321,
                0x8000_0000,
                0x0000_0010,
                0x0000_0020,
                0xA000_0000,
            ),
            (
                0x7FFF_7FFF,
                0x7FFF_7FFF,
                0x0000_0005,
                0x0000_0001,
                0x8000_0000,
                0x0000_0000,
            ),
        ] {
            compare_with_interp(
                &code,
                BASE,
                |s| {
                    s.r[1] = r1;
                    s.r[2] = r2;
                    s.r[4] = r4;
                    s.r[8] = r8;
                    s.r[9] = r9;
                    s.nzcv = nzcv;
                },
                &[],
                &[],
            );
        }
        // Standalone SMUAD sets Q even with no accumulator.
        let smuad_only = words(&[0xE70A_F211, 0xEF00_0022]);
        let (s, _) = compare_with_interp(
            &smuad_only,
            BASE,
            |s| {
                s.r[1] = 0x8000_8000;
                s.r[2] = 0x8000_8000;
            },
            &[],
            &[],
        );
        assert_ne!(s.qge & (1 << 27), 0, "SMUAD overflow must set Q");
    }

    #[test]
    fn a32_vfp_arith_and_co15_match_interp() {
        // carry-over: CO-15 (non-fused VMLA/VMLS/VNMLA/VNMLS NaN operand order at DN=0)
        let code = words(&[
            0xEE30_2A20, // vadd.f32 s4, s0, s1
            0xEE70_2A60, // vsub.f32 s5, s0, s1
            0xEE20_3A20, // vmul.f32 s6, s0, s1
            0xEEC0_3A20, // vdiv.f32 s7, s0, s1
            0xEEB1_4AC0, // vsqrt.f32 s8, s0
            0xEEF0_4AC0, // vabs.f32 s9, s0
            0xEEB1_5A60, // vneg.f32 s10, s1
            0xEE40_5A20, // vmla.f32 s11, s0, s1
            0xEE00_6A60, // vmls.f32 s12, s0, s1
            0xEE50_6A60, // vnmla.f32 s13, s0, s1
            0xEE10_7A20, // vnmls.f32 s14, s0, s1
            0xEEE0_7A20, // vfma.f32 s15, s0, s1
            0xEEA0_8A60, // vfms.f32 s16, s0, s1
            0xEED0_8A60, // vfnma.f32 s17, s0, s1
            0xEE90_9A20, // vfnms.f32 s18, s0, s1
            0xFEC0_9A20, // vmaxnm.f32 s19, s0, s1
            0xFE80_AA60, // vminnm.f32 s20, s0, s1
            0xFE40_AA20, // vseleq.f32 s21, s0, s1
            0xEE31_CB02, // vadd.f64 d12, d1, d2
            0xEEA1_DB02, // vfma.f64 d13, d1, d2
            0xFE01_EB02, // vseleq.f64 d14, d1, d2
            0xEF00_0023, // svc #0x23
        ]);
        for (s0, s1, acc, d1, d2, fpscr, nzcv) in [
            // Normal finite values
            (
                1.5f32.to_bits(),
                2.25f32.to_bits(),
                3.0f32.to_bits(),
                1.5f64.to_bits(),
                (-2.5f64).to_bits(),
                0u32,
                0x4000_0000u32,
            ),
            // SNaN / QNaN operand order at DN=0 (CO-15)
            (
                0x7F80_0123,
                0x7FC0_0456,
                1.0f32.to_bits(),
                0x7FF0_0000_0000_0001,
                0x7FF8_0000_0000_0002,
                0,
                0x0000_0000,
            ),
            // Non-fused vs fused rounding difference: (1 + 2^-12) * (1 + 2^-12) - 1
            (
                0x3F80_0800,
                0x3F80_0800,
                0xBF80_0000,
                1.0001f64.to_bits(),
                1.0001f64.to_bits(),
                0x0040_0000,
                0x4000_0000,
            ),
        ] {
            compare_with_interp(
                &code,
                BASE,
                |s| {
                    s.set_s(0, s0);
                    s.set_s(1, s1);
                    for r in 11..=18 {
                        s.set_s(r, acc);
                    }
                    s.set_d(1, d1);
                    s.set_d(2, d2);
                    s.set_d(13, (-1.0f64).to_bits());
                    s.fpscr = fpscr;
                    s.nzcv = nzcv;
                },
                &[],
                &[],
            );
        }
        // VABS/VNEG on SNaN must NOT raise IOC and must NOT quiet the NaN.
        let abs_neg = words(&[0xEEF0_4AC0, 0xEEB1_5A60, 0xEF00_0023]);
        let (s, _) = compare_with_interp(
            &abs_neg,
            BASE,
            |s| {
                s.set_s(0, 0xFF80_0123);
                s.set_s(1, 0x7F80_0456);
            },
            &[],
            &[],
        );
        assert_eq!(s.fpscr, 0);
        assert_eq!(s.s(9), 0x7F80_0123);
        assert_eq!(s.s(10), 0xFF80_0456);
    }

    #[test]
    fn a32_vfp_cmp_fpscr_and_rint_match_interp() {
        // carry-over: CO-06 (VRINTR uses frinti, no IXC), CO-17 (VMSR masks by FPSCR_MASK)
        let code = words(&[
            0xEEB4_0A60, // vcmp.f32 s0, s1
            0xEEB4_0AE0, // vcmpe.f32 s0, s1
            0xEEB4_1B42, // vcmp.f64 d1, d2
            0xEEF1_FA10, // vmrs APSR_nzcv, fpscr
            0xEEB6_2A40, // vrintr.f32 s4, s0
            0xEEF7_2A40, // vrintx.f32 s5, s0
            0xFEB9_3A40, // vrintn.f32 s6, s0
            0xFEFA_3A40, // vrintp.f32 s7, s0
            0xFEBB_4A40, // vrintm.f32 s8, s0
            0xEEF6_4AC0, // vrintz.f32 s9, s0
            0xFEB8_5A40, // vrinta.f32 s10, s0
            0xEEB6_6B41, // vrintr.f64 d6, d1
            0xEEB7_7B41, // vrintx.f64 d7, d1
            0xEF00_0024, // svc #0x24
        ]);
        for rmode in 0..4u32 {
            compare_with_interp(
                &code,
                BASE,
                |s| {
                    s.set_s(0, 2.5f32.to_bits());
                    s.set_s(1, 3.5f32.to_bits());
                    s.set_d(1, (-2.5f64).to_bits());
                    s.set_d(2, (-2.5f64).to_bits());
                    s.fpscr = rmode << 22;
                    s.nzcv = 0x5000_0000;
                },
                &[],
                &[],
            );
        }
        // VRINTR alone on 1.5 must NOT raise IXC (CO-06).
        let vrintr_only = words(&[0xEEB6_2A40, 0xEF00_0024]);
        let (s, _) = compare_with_interp(
            &vrintr_only,
            BASE,
            |s| {
                s.set_s(0, 1.5f32.to_bits());
            },
            &[],
            &[],
        );
        assert_eq!(s.fpscr & 0x10, 0, "VRINTR must not raise IXC");

        // VMSR 0xFFFFFFFF -> VMRS reads back FPSCR_MASK (CO-17).
        let vmsr_code = words(&[0xEEE1_0A10, 0xEEF1_1A10, 0xEF00_0025]);
        let (s, _) = compare_with_interp(
            &vmsr_code,
            BASE,
            |s| {
                s.r[0] = 0xFFFF_FFFF;
            },
            &[],
            &[],
        );
        assert_eq!(s.r[1], arm32_core::state::FPSCR_MASK);
    }

    #[test]
    fn a32_vfp_cvt_fixed_and_f16_match_interp() {
        // carry-over: CO-16 (out-of-range VCVT/VCVTR sets IOC without IXC)
        let cvt_basic = words(&[
            0xEEB7_4AC0, // vcvt.f64.f32 d4, s0
            0xEEB7_5BC1, // vcvt.f32.f64 s10, d1
            0xEEFD_5AC0, // vcvt.s32.f32 s11, s0
            0xEEBC_6AC0, // vcvt.u32.f32 s12, s0
            0xEEFD_6BC1, // vcvt.s32.f64 s13, d1
            0xEEBC_7BC1, // vcvt.u32.f64 s14, d1
            0xEEFD_7A40, // vcvtr.s32.f32 s15, s0
            0xEEBC_8A40, // vcvtr.u32.f32 s16, s0
            0xEEFD_8B41, // vcvtr.s32.f64 s17, d1
            0xEEBC_9B41, // vcvtr.u32.f64 s18, d1
            0xEEF8_9AC1, // vcvt.f32.s32 s19, s2
            0xEEB8_AA41, // vcvt.f32.u32 s20, s2
            0xEEB8_BBC1, // vcvt.f64.s32 d11, s2
            0xEEB8_CB41, // vcvt.f64.u32 d12, s2
            0xEF00_0026, // svc #0x26
        ]);
        for rmode in 0..4u32 {
            for (s0, d1) in [
                (1.75f32.to_bits(), (-2.25f64).to_bits()),
                (1e20f32.to_bits(), (-1e20f64).to_bits()),
                (f32::NAN.to_bits(), f64::INFINITY.to_bits()),
            ] {
                compare_with_interp(
                    &cvt_basic,
                    BASE,
                    |s| {
                        s.set_s(0, s0);
                        s.set_d(1, d1);
                        s.set_s(2, (-12345i32) as u32);
                        s.fpscr = rmode << 22;
                    },
                    &[],
                    &[],
                );
            }
        }

        // CO-16: 16-bit & 32-bit fixed-point edge cases.
        let cvt_s16_0 = words(&[0xEEBE_2A48, 0xEF00_0027]); // vcvt.s16.f32 s4, s4, #0
        let cvt_u16_0 = words(&[0xEEFF_2A48, 0xEF00_0027]); // vcvt.u16.f32 s5, s5, #0
        for val in [40000.5f32, -40000.5f32, -0.5f32, 32767.5f32, f32::NAN] {
            compare_with_interp(&cvt_s16_0, BASE, |s| s.set_s(4, val.to_bits()), &[], &[]);
        }
        for val in [-1.5f32, -0.5f32, 70000.5f32, 65535.5f32, f32::INFINITY] {
            compare_with_interp(&cvt_u16_0, BASE, |s| s.set_s(5, val.to_bits()), &[], &[]);
        }

        let cvt_fixed = words(&[
            0xEEBE_3A46, // vcvt.s16.f32 s6, s6, #4
            0xEEFF_3A46, // vcvt.u16.f32 s7, s7, #4
            0xEEBE_4ACC, // vcvt.s32.f32 s8, s8, #8
            0xEEFF_4ACC, // vcvt.u32.f32 s9, s9, #8
            0xEEBA_5A46, // vcvt.f32.s16 s10, s10, #4
            0xEEFB_5A46, // vcvt.f32.u16 s11, s11, #4
            0xEEBA_6ACC, // vcvt.f32.s32 s12, s12, #8
            0xEEFB_6ACC, // vcvt.f32.u32 s13, s13, #8
            0xEEBE_8B46, // vcvt.s16.f64 d8, d8, #4
            0xEEBF_9B46, // vcvt.u16.f64 d9, d9, #4
            0xEEBA_AB46, // vcvt.f64.s16 d10, d10, #4
            0xEEBB_BB46, // vcvt.f64.u16 d11, d11, #4
            0xEF00_0027, // svc #0x27
        ]);
        compare_with_interp(
            &cvt_fixed,
            BASE,
            |s| {
                s.set_s(6, (-12.34f32).to_bits());
                s.set_s(7, 12.34f32.to_bits());
                s.set_s(8, (-5.75f32).to_bits());
                s.set_s(9, 5.75f32.to_bits());
                s.set_s(10, 0xFFFF_FF80);
                s.set_s(11, 0x0000_8123);
                s.set_s(12, 0xFFFF_FE00);
                s.set_s(13, 0x0001_0203);
                s.set_d(8, (-12.34f64).to_bits());
                s.set_d(9, 12.34f64.to_bits());
                s.set_d(10, 0xFFFF_FF80u32 as u64);
                s.set_d(11, 0x0000_8123u64);
            },
            &[],
            &[],
        );

        // VCVTB/VCVTT f16 with AHP=0 and AHP=1.
        let cvt_f16 = words(&[
            0xEEB3_2A40, // vcvtb.f16.f32 s4, s0
            0xEEB3_2AE0, // vcvtt.f16.f32 s4, s1
            0xEEF2_2A42, // vcvtb.f32.f16 s5, s4
            0xEEB2_3AC2, // vcvtt.f32.f16 s6, s4
            0xEEF3_3B41, // vcvtb.f16.f64 s7, d1
            0xEEF3_3BC2, // vcvtt.f16.f64 s7, d2
            0xEEB2_8B63, // vcvtb.f64.f16 d8, s7
            0xEEB2_9BE3, // vcvtt.f64.f16 d9, s7
            0xEF00_0028, // svc #0x28
        ]);
        for ahp in [0u32, 1u32 << 26] {
            for (s0, s1, d1, d2) in [
                (
                    1.5f32.to_bits(),
                    (-65504.0f32).to_bits(),
                    0.25f64.to_bits(),
                    100000.0f64.to_bits(),
                ),
                (
                    f32::NAN.to_bits(),
                    f32::NEG_INFINITY.to_bits(),
                    f64::INFINITY.to_bits(),
                    f64::NAN.to_bits(),
                ),
            ] {
                compare_with_interp(
                    &cvt_f16,
                    BASE,
                    |s| {
                        s.set_s(0, s0);
                        s.set_s(1, s1);
                        s.set_d(1, d1);
                        s.set_d(2, d2);
                        s.fpscr = ahp;
                    },
                    &[],
                    &[],
                );
            }
        }
    }

    #[test]
    fn a32_unaligned_ldm_faults() {
        let code = words(&[
            0xE890_000E, // ldm r0, {r1, r2, r3}
            0xEF00_0029, // svc #0x29
        ]);
        let (s, _) = compare_with_interp(
            &code,
            BASE,
            |s| {
                s.r[0] = 0x8002; // unaligned
                s.r[1] = 0x1111_1111;
                s.r[2] = 0x2222_2222;
                s.r[3] = 0x3333_3333;
            },
            &[0u8; 64],
            &[],
        );
        assert_eq!(s.halt_reason, HaltReason::Fault as u32);
        assert_eq!(s.halt_info, 0x8002);
        assert_eq!(s.r[15], BASE);
        assert_eq!(s.r[1], 0x1111_1111);
    }

    #[test]
    fn a32_return_ring_mismatch_co09() {
        // carry-over: #3332 prepare_encoder.py:8-78 (CO-09 return-ring miss falls back to hash table)
        let code = words(&[
            0xEB00_0000, // bl callee (+8)
            0xEF00_002A, // svc #0x2a
            0xE28F_E000, // callee: add lr, pc, #0 (alt at +0x10)
            0xE12F_FF1E, // bx lr
            0xE3A0_002A, // alt: mov r0, #42
            0xEF00_002B, // svc #0x2b
        ]);
        let (s, _) = compare_with_interp_seeded(
            &code,
            BASE,
            &[entry(BASE), entry(BASE + 0x10)],
            |_| {},
            &[],
            &[],
        );
        assert_eq!(s.r[0], 42);
        assert_eq!(s.halt_info, 0x2B);
    }
}
