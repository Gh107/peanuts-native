// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The hand-written differential corpus (arm32.md §7): most cases run under the oracle, the interpreter and
// translated code (`three_way::check`). The two-thread cases run only natively, the SVC case leaves the oracle out,
// the fallback cases compare it only up to the fallback word, the cases only the interpreter runs (CRC32, MSR with the
// x field) leave translated code out, and CO-17, the overlapping permutes and the STM that
// stores its base after a lower register compare it only on what the architecture fixes. Where the architecture fixes
// the answer the test also checks it directly, so the runners cannot agree on a wrong value. Every encoding is from
// LLVM's assembler (`clang --target=armv8a-linux-gnueabihf -mfpu=crypto-neon-fp-armv8 -march=armv8-a+crc`, then
// `llvm-objdump -d`), with its source in the comment. Carry-over cases credit the pull request they come from.

use std::path::PathBuf;

use arm32_core::state::FPSCR_MASK;

use super::elf32_builder::{Code, StateIn, code_bytes, layout};
use super::qemu_runner;
use super::three_way::{self, Arch, Case, NativeStats};

const Q: u32 = 1 << 27;
const IOC: u32 = 1 << 0;
const IXC: u32 = 1 << 4;
const IDC: u32 = 1 << 7;

fn qemu(test: &str) -> Option<PathBuf> {
    qemu_runner::qemu_or_skip(test)
}

fn state(thumb: bool, regs: &[(usize, u32)]) -> StateIn {
    let mut s = StateIn {
        thumb,
        ..StateIn::default()
    };
    for &(i, v) in regs {
        s.r[i] = v;
    }
    s
}

fn run_case(test: &str, case: &Case<'_>) -> (Arch, NativeStats) {
    three_way::check(case, qemu(test).as_deref()).unwrap_or_else(|e| panic!("{e}"))
}

fn run(test: &str, state: StateIn, code: Code<'_>, page: &[u8]) -> Arch {
    run_case(
        test,
        &Case {
            name: test,
            state,
            code,
            page,
            expected_miss: None,
            seeds: &[],
        },
    )
    .0
}

// Indirect targets are seeded explicitly when the test is about their native execution.
fn run_seeded(test: &str, state: StateIn, code: Code<'_>, key: u32) -> Arch {
    run_case(
        test,
        &Case {
            name: test,
            state,
            code,
            page: &[],
            seeds: &[key],
            expected_miss: None,
        },
    )
    .0
}

fn every_exit(test: &str, state: StateIn, code: Code<'_>, page: &[u8]) {
    let case = Case {
        name: test,
        state,
        code,
        page,
        expected_miss: None,
        seeds: &[],
    };
    three_way::check_every_exit(&case, qemu(test).as_deref()).unwrap_or_else(|e| panic!("{e}"));
}

fn s_reg(a: &Arch, n: usize) -> u32 {
    (a.d[n / 2] >> (32 * (n % 2))) as u32
}

fn f32x2(lo: u32, hi: u32) -> u64 {
    u64::from(lo) | (u64::from(hi) << 32)
}

// ---------------------------------------------------------------------------------------------------------------
// CO-01: exclusives. carry-over: #3271 packer/tests/test_a32_translate_mem.py:135-144, #3624
// packer/arm32_xlate.c:1952-1956.

// Both sequences first write the word back unchanged: on real hardware the first write to the page takes a fault, and
// the return from it clears the exclusive monitor, so an STREX that is the first write fails (allowed, which is why
// real code loops). Found running with ARM32_ORACLE=cpu on a phone.
const CO01_A32: &[u32] = &[
    0xE590_C000, // ldr r12, [r0]
    0xE580_C000, // str r12, [r0]
    0xE190_1F9F, // ldrex r1, [r0]
    0xE180_2F93, // strex r2, r3, [r0]
    0xE1D0_4F9F, // ldrexb r4, [r0]
    0xE1C0_5F93, // strexb r5, r3, [r0]
    0xE1F0_6F9F, // ldrexh r6, [r0]
    0xE1E0_7F93, // strexh r7, r3, [r0]
    0xE1B0_8F9F, // ldrexd r8, r9, [r0]
    0xE1A0_AF98, // strexd r10, r8, r9, [r0]
    0xE190_BC9F, // lda r11, [r0]
    0xE180_FC93, // stl r3, [r0]
    0xE190_1F9F, // ldrex r1, [r0]
    0xF57F_F01F, // clrex
    0xE180_CF93, // strex r12, r3, [r0]
];

const CO01_T32: &[u16] = &[
    0xF8D0, 0xC000, // ldr.w r12, [r0]
    0xF8C0, 0xC000, // str.w r12, [r0]
    0xE850, 0x1F00, // ldrex r1, [r0]
    0xE840, 0x3200, // strex r2, r3, [r0]
    0xE8D0, 0x4F4F, // ldrexb r4, [r0]
    0xE8C0, 0x3F45, // strexb r5, r3, [r0]
    0xE8D0, 0x6F5F, // ldrexh r6, [r0]
    0xE8C0, 0x3F57, // strexh r7, r3, [r0]
    0xE8D0, 0x897F, // ldrexd r8, r9, [r0]
    0xE8C0, 0x897A, // strexd r10, r8, r9, [r0]
    0xE8D0, 0xBFAF, // lda r11, [r0]
    0xE8C0, 0x3FAF, // stl r3, [r0]
    0xE850, 0x1F00, // ldrex r1, [r0]
    0xF3BF, 0x8F2F, // clrex
    0xE840, 0x3C00, // strex r12, r3, [r0]
];

fn page_pattern() -> Vec<u8> {
    (0..256u32).map(|i| (i * 7 + 3) as u8).collect()
}

/// How many times CO-01 runs before a disagreement counts as a bug.
const EXCLUSIVE_TRIES: u32 = 5;

/// CO-01 under the oracle, the interpreter and translated code. A native exclusive store may fail for no reason, so
/// one failure is not a bug: a run that disagrees is run again, a few times at most, and the case passes as soon as
/// one run agrees everywhere. The interpreter's stores never fail by chance, so its results are checked first and
/// never retried, and a run where the STREX after CLREX (status in r12) does not fail fails at once. The program and
/// the pinned translation stay the same.
fn run_exclusives(test: &str, case: &Case<'_>) -> Arch {
    let (int, _) = three_way::run_interp(&case.state, &code_bytes(case.code), case.page);
    assert_eq!(
        (int.r[2], int.r[5], int.r[7], int.r[10], int.r[12]),
        (0, 0, 0, 0, 1),
        "the interpreter's STREX results"
    );
    let oracle = qemu(test);
    let mut last = String::new();
    for _ in 0..EXCLUSIVE_TRIES {
        match three_way::check(case, oracle.as_deref()) {
            Ok((a, _)) => return a,
            Err(f) => {
                assert_eq!(
                    f.regs & (1 << 12),
                    0,
                    "the STREX after CLREX succeeded somewhere:\n{f}"
                );
                last = f.text;
            }
        }
    }
    panic!("no run of {EXCLUSIVE_TRIES} agreed everywhere; the last:\n{last}");
}

#[test]
fn co01_exclusives_a32_t32() {
    let page = page_pattern();
    for thumb in [false, true] {
        let code = if thumb {
            Code::T32(CO01_T32)
        } else {
            Code::A32(CO01_A32)
        };
        let s = state(thumb, &[(0, layout::PAGE + 0x10), (3, 0x1122_3344)]);
        let case = Case {
            name: "co01_exclusives_a32_t32",
            state: s,
            code,
            page: &page,
            expected_miss: None,
            seeds: &[],
        };
        let a = run_exclusives("co01_exclusives_a32_t32", &case);
        assert_eq!(a.end, "Undefined");
        // Each STREX* right after its LDREX* succeeds; the last one, after CLREX, fails.
        assert_eq!(
            (a.r[2], a.r[5], a.r[7], a.r[10], a.r[12]),
            (0, 0, 0, 0, 1),
            "thumb={thumb}"
        );
        assert_eq!(a.r[11], 0x1122_3344, "LDA reads what the stores left");
        assert_eq!(&a.page[0x10..0x14], &0x1122_3344u32.to_le_bytes());
    }
}

/// Two guest threads take a spinlock built from LDREX/STREX and released by STL, with plain loads and stores in
/// the critical section and no DMB: the acquire/release forms the translator emits (LDAXR/STLXR, STLR) must order
/// them (CO-01).
const CO01_SPINLOCK: &[u32] = &[
    0xE190_2F9F, // spin: ldrex r2, [r0]
    0xE352_0000, // cmp r2, #0
    0x1AFF_FFFC, // bne spin
    0xE3A0_2001, // mov r2, #1
    0xE180_3F92, // strex r3, r2, [r0]
    0xE353_0000, // cmp r3, #0
    0x1AFF_FFF8, // bne spin
    0xE591_5000, // ldr r5, [r1]
    0xE285_5001, // add r5, r5, #1
    0xE581_5000, // str r5, [r1]
    0xE3A0_2000, // mov r2, #0
    0xE180_FC92, // stl r2, [r0]
    0xE254_4001, // subs r4, r4, #1
    0x1AFF_FFF1, // bne spin
];

#[cfg(all(
    any(target_os = "linux", target_os = "android"),
    target_arch = "aarch64"
))]
#[test]
fn co01_two_thread_spinlock_native() {
    use super::a64_runner::{Translated, Window, enter_plain, translate};
    use super::three_way::guest_state;
    const N: u32 = 200_000;
    let code = code_bytes(Code::A32(CO01_SPINLOCK));
    struct Shared(Translated, Window);
    // SAFETY: the code, table and window are only read by the threads, apart from the guest page the program
    // itself synchronises.
    unsafe impl Sync for Shared {}
    let shared = Shared(
        translate(&code, &[layout::CODE], true).unwrap(),
        Window::new(&code, &[]),
    );
    let s = state(
        false,
        &[(0, layout::PAGE), (1, layout::PAGE + 0x40), (4, N)],
    );
    let init = guest_state(&s);
    let ends: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let (shared, init) = (&shared, &init);
                // SAFETY: the program touches only the test page of the shared window.
                scope.spawn(move || unsafe { enter_plain(&shared.0, &shared.1, init) })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    for st in &ends {
        assert_eq!(st.halt_reason, arm32_core::HaltReason::Undefined as u32);
        assert_eq!(st.r[4], 0);
    }
    let page = shared.1.page();
    let counter = u32::from_le_bytes(page[0x40..0x44].try_into().unwrap());
    assert_eq!(counter, 2 * N, "lost updates in the critical section");
    assert_eq!(&page[..4], &[0; 4], "lock released");
}

// ---------------------------------------------------------------------------------------------------------------
// CO-02: single-lane VLD1-VLD4 never write memory. carry-over: #3624 packer/arm32_xlate.c:984-987.

const CO02: &[u32] = &[
    0xF4A0_002F, // vld1.8 {d0[1]}, [r0]
    0xF4A0_158F, // vld2.16 {d1[2], d2[2]}, [r0]
    0xF4A0_3A8F, // vld3.32 {d3[1], d4[1], d5[1]}, [r0]
    0xF4A0_636F, // vld4.8 {d6[3], d7[3], d8[3], d9[3]}, [r0]
    0xF4A0_A83F, // vld1.32 {d10[0]}, [r0:32]
    0xF4A0_B5EF, // vld2.16 {d11[3], d13[3]}, [r0]
    0xF4A0_EBCF, // vld4.32 {d14[1], d16[1], d18[1], d20[1]}, [r0]
];

/// The loads read the code region, which is read-only in all three runners: a write back would fault.
#[test]
fn co02_single_lane_loads_from_read_only_memory() {
    let mut s = state(false, &[(0, layout::CODE)]);
    for (i, d) in s.d.iter_mut().enumerate() {
        *d = 0x0101_0101_0101_0101u64.wrapping_mul(i as u64 + 1);
    }
    let a = run(
        "co02_single_lane_loads_from_read_only_memory",
        s,
        Code::A32(CO02),
        &[],
    );
    assert_eq!(a.end, "Undefined");
    assert_eq!(a.r[15], layout::CODE + 4 * CO02.len() as u32);
    // vld1.8 {d0[1]}: lane 1 of d0 takes the byte at r0, the low byte of the first instruction word.
    assert_eq!(a.d[0], 0x0101_0101_0101_2F01);
    assert_eq!(a.d[10] & 0xFFFF_FFFF, u64::from(CO02[0]));
}

const CO02_LOOP: &[u32] = &[
    0xF4A0_000F, // vld1.8 {d0[0]}, [r0]
    0xE183_FC94, // stl r4, [r3] (release the writer after the first load)
    0xF4A0_000F, // loop: vld1.8 {d0[0]}, [r0]
    0xE251_1001, // subs r1, r1, #1
    0x1AFF_FFFC, // bne loop
    0xE1F2_5C9F, // ldah r5, [r2] (sample writer progress)
    0xF4A0_000F, // vld1.8 {d0[0]}, [r0]
];

/// A host thread adds to the upper bytes of a word while the guest loads byte 0 of it in a loop: no store may be
/// lost, which a load that writes the word back would do (CO-02).
#[cfg(all(
    any(target_os = "linux", target_os = "android"),
    target_arch = "aarch64"
))]
#[test]
fn co02_single_lane_load_races_a_store_native() {
    use super::a64_runner::{Window, enter_plain, translate};
    use super::three_way::guest_state;
    use std::sync::atomic::{AtomicU16, AtomicU32, Ordering};
    let code = code_bytes(Code::A32(CO02_LOOP));
    let t = translate(&code, &[layout::CODE], true).unwrap();
    let window = Window::new(&code, &[0x5A]);
    let word = layout::PAGE;
    // SAFETY: naturally aligned disjoint atomics, accessed by matching guest LDAH/STL.
    // The plain VLD1 reads only byte zero. A spurious word write could lose additions at +2.
    let cell = unsafe { AtomicU16::from_ptr(window.page_ptr(word + 2).cast()) };
    let ready = unsafe { AtomicU32::from_ptr(window.page_ptr(word + 4).cast()) };
    let s = state(
        false,
        &[
            (0, word),
            (1, 2_000_000),
            (2, word + 2),
            (3, word + 4),
            (4, 1),
        ],
    );
    let init = guest_state(&s);
    let barrier = std::sync::Barrier::new(2);
    let st = std::thread::scope(|scope| {
        scope.spawn(|| {
            barrier.wait();
            let start = std::time::Instant::now();
            while ready.load(Ordering::Acquire) == 0 {
                assert!(start.elapsed().as_secs() < 5, "guest never released writer");
                std::thread::yield_now();
            }
            for _ in 0..u16::MAX {
                cell.fetch_add(1, Ordering::Relaxed);
            }
        });
        barrier.wait();
        // SAFETY: all guest accesses stay within the test page, as described above.
        unsafe { enter_plain(&t, &window, &init) }
    });
    assert_eq!(st.halt_reason, arm32_core::HaltReason::Undefined as u32);
    assert_eq!(st.d(0) & 0xFF, 0x5A);
    assert_ne!(st.r[5], 0, "no concurrent writer progress");
    assert_eq!(cell.load(Ordering::Relaxed), u16::MAX, "a store was lost");
}

// ---------------------------------------------------------------------------------------------------------------
// CO-03: VRECPS/VRSQRTS. carry-over: #3271 packer/a32/emit_neon.py:308-321.

const CO03: &[u32] = &[
    0xF202_0F54, // vrecps.f32 q0, q1, q2
    0xF222_6F54, // vrsqrts.f32 q3, q1, q2
    0xF202_8F15, // vrecps.f32 d8, d2, d5
    0xF223_9F14, // vrsqrts.f32 d9, d3, d4
];

#[test]
fn co03_vrecps_vrsqrts_inf_zero_denormal_nan() {
    const INF: u32 = 0x7F80_0000;
    const NAN: u32 = 0x7FC0_0001;
    const ONE: u32 = 0x3F80_0000;
    for fpscr in [0, 0x03C0_0000] {
        let mut s = state(false, &[]);
        s.fpscr = fpscr;
        s.d[2] = f32x2(INF, 0); // q1 = [inf, 0, inf, nan]
        s.d[3] = f32x2(INF, NAN);
        s.d[4] = f32x2(0, INF); // q2 = [0, inf, denormal, 1.0]
        s.d[5] = f32x2(0x0000_0001, ONE);
        let a = run(
            "co03_vrecps_vrsqrts_inf_zero_denormal_nan",
            s,
            Code::A32(CO03),
            &[],
        );
        // Inf * 0 gives 2.0 (VRECPS) and 1.5 (VRSQRTS); a denormal is flushed (Advanced SIMD is always FZ), so
        // inf * denormal is inf * 0 too, and IDC records the flush.
        for lane in [0, 1, 2] {
            assert_eq!(s_reg(&a, lane), 0x4000_0000, "vrecps lane {lane}");
            assert_eq!(s_reg(&a, 12 + lane), 0x3FC0_0000, "vrsqrts lane {lane}");
        }
        assert_ne!(a.fpscr & IDC, 0, "IDC");
    }
}

// ---------------------------------------------------------------------------------------------------------------
// CO-04: VTBL/VTBX out-of-range indices, 1-4 registers. carry-over: #3271
// packer/a32/emit_neon.py:117-140.

const CO04: &[u32] = &[
    0xF3B0_A824, // vtbl.8 d10, {d0}, d20
    0xF3B0_B924, // vtbl.8 d11, {d0, d1}, d20
    0xF3B0_CA24, // vtbl.8 d12, {d0, d1, d2}, d20
    0xF3B0_DB24, // vtbl.8 d13, {d0, d1, d2, d3}, d20
    0xF3B0_E864, // vtbx.8 d14, {d0}, d20
    0xF3B0_F964, // vtbx.8 d15, {d0, d1}, d20
    0xF3F0_0A64, // vtbx.8 d16, {d0, d1, d2}, d20
    0xF3F0_1B64, // vtbx.8 d17, {d0, d1, d2, d3}, d20
];

#[test]
fn co04_vtbl_vtbx_out_of_range() {
    let table: Vec<u8> = (0..32u8).map(|i| 0x80 | i).collect();
    for indices in [
        [0x00u8, 0x07, 0x08, 0x0F, 0x10, 0x17, 0x18, 0xFF],
        [0x1F, 0x20, 0x09, 0x11, 0x19, 0x01, 0x80, 0x0E],
    ] {
        let mut s = state(false, &[]);
        for r in 0..4 {
            s.d[r] = u64::from_le_bytes(table[8 * r..8 * r + 8].try_into().unwrap());
        }
        s.d[20] = u64::from_le_bytes(indices);
        for d in &mut s.d[14..18] {
            *d = 0xAAAA_AAAA_AAAA_AAAA;
        }
        let a = run("co04_vtbl_vtbx_out_of_range", s, Code::A32(CO04), &[]);
        for len in 1..=4usize {
            let pick = |keep: u8| -> u64 {
                let bytes: Vec<u8> = indices
                    .iter()
                    .map(|&i| {
                        if usize::from(i) < 8 * len {
                            table[usize::from(i)]
                        } else {
                            keep
                        }
                    })
                    .collect();
                u64::from_le_bytes(bytes.try_into().unwrap())
            };
            assert_eq!(a.d[9 + len], pick(0), "vtbl len {len}");
            assert_eq!(a.d[13 + len], pick(0xAA), "vtbx len {len}");
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// CO-05: words with no lowering. carry-over: #3271 packer/a32/translate.py:106 (not reproduced).
// In this version nothing executes crypto (arm32.md §6.5 reason 3): the interpreter and translated code both stop with
// `Halt Fallback` at the word, and the interpreter's halt is final (arm32.md §4.9). So the oracle checks the state
// before the word, and the interpreter and translated code must agree on the halt. The conditional half of the vector,
// a false-condition word with no lowering, is in lower_tests.rs: every A32 word without a lowering is unconditional,
// and in T32 they are UNPREDICTABLE inside an IT block, so qemu cannot judge it.

const CO05_AES: &[u32] = &[
    0xE280_0001, // add r0, r0, #1
    0xF3B0_0302, // aese.8 q0, q1
    0xE280_0001, // add r0, r0, #1
];

const CO05_PMULL: &[u32] = &[
    0xE280_0001, // add r0, r0, #1
    0xF2A1_0E02, // vmull.p64 q0, d1, d2
    0xE280_0001, // add r0, r0, #1
];

#[test]
fn co05_fallback_words_halt_at_the_word() {
    let test = "co05_fallback_words_halt_at_the_word";
    for code in [CO05_AES, CO05_PMULL] {
        let mut s = state(false, &[(1, 0xFFFF_FFFF), (2, 0x1234_5678)]);
        s.d[2] = 0x8899_AABB_CCDD_EEFF;
        let before = run(test, s.clone(), Code::A32(&code[..1]), &[]);
        let case = Case {
            name: test,
            state: s,
            code: Code::A32(code),
            page: &[],
            expected_miss: None,
            seeds: &[],
        };
        // interpreter and translated code only
        let (a, _) = three_way::check(&case, None).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(a.end, "Fallback");
        assert_eq!(a.r[15], layout::CODE + 4, "halted at the word");
        // The prefix ends in its UDF at the same address, CODE + 4: everything but the end must match.
        assert_eq!(
            Arch {
                end: before.end.clone(),
                ..a.clone()
            },
            before,
            "the state up to the word is the oracle's"
        );
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Instructions only the interpreter runs (arm32.md §4.9): CRC32 and MSR with the x field. Code generation leaves their
// blocks to the interpreter (arm32.md §6.3), so these cases compare the interpreter with the oracle.

/// The interpreter's result, compared with the oracle when there is one.
fn interp_and_oracle(test: &str, state: StateIn, code: Code<'_>, page: &[u8]) -> Arch {
    let (a, _) = three_way::run_interp(&state, &code_bytes(code), page);
    if let Some(q) = qemu(test) {
        let oracle = Arch::from_qemu(&qemu_runner::run(&q, &state, code, page).unwrap());
        assert_eq!(three_way::diff(&oracle, &a), "", "{test}");
    }
    a
}

const CRC32_A32: &[u32] = &[
    0xE140_0041, // crc32w r0, r0, r1
    0xE140_0042, // crc32w r0, r0, r2
    0xE100_0043, // crc32b r0, r0, r3
    0xE144_4241, // crc32cw r4, r4, r1
    0xE144_4242, // crc32cw r4, r4, r2
    0xE104_4243, // crc32cb r4, r4, r3
    0xE125_5041, // crc32h r5, r5, r1
    0xE125_5047, // crc32h r5, r5, r7
    0xE145_5042, // crc32w r5, r5, r2
    0xE105_5043, // crc32b r5, r5, r3
    0xE126_6241, // crc32ch r6, r6, r1
    0xE126_6247, // crc32ch r6, r6, r7
    0xE146_6242, // crc32cw r6, r6, r2
    0xE106_6243, // crc32cb r6, r6, r3
];

const CRC32_T32: &[u16] = &[
    0xFAC0, 0xF0A1, // crc32w r0, r0, r1
    0xFAC0, 0xF0A2, // crc32w r0, r0, r2
    0xFAC0, 0xF083, // crc32b r0, r0, r3
    0xFAD4, 0xF4A1, // crc32cw r4, r4, r1
    0xFAD4, 0xF4A2, // crc32cw r4, r4, r2
    0xFAD4, 0xF483, // crc32cb r4, r4, r3
    0xFAC5, 0xF591, // crc32h r5, r5, r1
    0xFAC5, 0xF597, // crc32h r5, r5, r7
    0xFAC5, 0xF5A2, // crc32w r5, r5, r2
    0xFAC5, 0xF583, // crc32b r5, r5, r3
    0xFAD6, 0xF691, // crc32ch r6, r6, r1
    0xFAD6, 0xF697, // crc32ch r6, r6, r7
    0xFAD6, 0xF6A2, // crc32cw r6, r6, r2
    0xFAD6, 0xF683, // crc32cb r6, r6, r3
];

/// CRC32 and CRC32C of "123456789", by words and a byte and by halfwords, words and a byte, give the check values of
/// the two polynomials after the final inversion (0xCBF43926 and 0xE3069283), whatever the oracle says. The bits above
/// each operand's size are set, and must not count.
#[test]
fn crc32_runs_in_the_interpreter() {
    let test = "crc32_runs_in_the_interpreter";
    let all = 0xFFFF_FFFF;
    for code in [Code::A32(CRC32_A32), Code::T32(CRC32_T32)] {
        let regs = [
            (0, all),
            (1, 0x3433_3231), // "1234"
            (2, 0x3837_3635), // "5678"
            (3, 0xAAAA_AA39), // "9"
            (4, all),
            (5, all),
            (6, all),
            (7, 0xAAAA_3433), // "34"
        ];
        let a = interp_and_oracle(test, state(matches!(code, Code::T32(_)), &regs), code, &[]);
        assert_eq!(a.end, "Undefined", "ran to the closing UDF");
        assert_eq!((!a.r[0], !a.r[5]), (0xCBF4_3926, 0xCBF4_3926), "CRC32");
        assert_eq!((!a.r[4], !a.r[6]), (0xE306_9283, 0xE306_9283), "CRC32C");
    }
}

const FLDMX_A32: &[u32] = &[
    0xECA1_0B07, // fstmiax r1!, {d0, d1, d2}
    0xED32_4B05, // fldmdbx r2!, {d4, d5}
    0xEC93_6B03, // fldmiax r3, {d6}
    0xE3A0_4001, // mov r4, #1
];

const FLDMX_T32: &[u16] = &[
    0xECA1, 0x0B07, // fstmiax r1!, {d0, d1, d2}
    0xED32, 0x4B05, // fldmdbx r2!, {d4, d5}
    0xEC93, 0x6B03, // fldmiax r3, {d6}
    0xF04F, 0x0401, // mov.w r4, #0x1
];

/// FSTMX and FLDMX move imm8 / 2 D registers and the base by imm8 * 4; nothing touches the word at the top.
#[test]
fn fldmx_and_fstmx_move_the_base_by_the_extra_word() {
    let test = "fldmx_and_fstmx_move_the_base_by_the_extra_word";
    let page = page_pattern();
    let p = layout::PAGE;
    let q = |bytes: &[u8], at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    for code in [Code::A32(FLDMX_A32), Code::T32(FLDMX_T32)] {
        let mut s = state(
            matches!(code, Code::T32(_)),
            &[(1, p + 0x10), (2, p + 0x80), (3, p + 0xC0)],
        );
        s.d[0] = 0x0011_2233_4455_6677;
        s.d[1] = 0x8899_AABB_CCDD_EEFF;
        s.d[2] = 0x0123_4567_89AB_CDEF;
        let a = run(test, s, code, &page);
        assert_eq!(a.end, "Undefined", "ran to the closing UDF");
        assert_eq!(
            a.r[1],
            p + 0x10 + 7 * 4,
            "fstmiax r1!: 3 registers and the extra word"
        );
        assert_eq!(
            (q(&a.page, 0x10), q(&a.page, 0x18), q(&a.page, 0x20)),
            (
                0x0011_2233_4455_6677,
                0x8899_AABB_CCDD_EEFF,
                0x0123_4567_89AB_CDEF
            )
        );
        assert_eq!(
            a.page[0x28..0x2C],
            page[0x28..0x2C],
            "the extra word is not stored"
        );
        assert_eq!(
            a.r[2],
            p + 0x80 - 5 * 4,
            "fldmdbx r2!: 2 registers and the extra word"
        );
        assert_eq!(
            (a.d[4], a.d[5]),
            (q(&page, 0x6C), q(&page, 0x74)),
            "loaded from r2 - 20"
        );
        assert_eq!((a.r[3], a.d[6], a.r[4]), (p + 0xC0, q(&page, 0xC0), 1));
    }
}

const MSR_X_A32: &[u32] = &[
    0xE12F_F001, // msr CPSR_fsxc, r1
    0xE3A0_3001, // mov r3, #1
];

const MSR_X_T32: &[u16] = &[
    0xF381, 0x8F00, // msr CPSR_fsxc, r1
    0xF04F, 0x0301, // mov.w r3, #0x1
];

const MSR_E_A32: &[u32] = &[
    0xE122_F002, // msr CPSR_x, r2
    0xE3A0_3001, // mov r3, #1
];

const MSR_E_T32: &[u16] = &[
    0xF382, 0x8200, // msr CPSR_x, r2
    0xF04F, 0x0301, // mov.w r3, #0x1
];

const MSRNE_E_A32: &[u32] = &[
    0x1122_F002, // msrne CPSR_x, r2
    0xE3A0_3001, // mov r3, #1
];

const MSRNE_E_T32: &[u16] = &[
    0xBF18, // it ne
    0xF382, 0x8200, // msrne CPSR_x, r2
    0xF04F, 0x0301, // mov.w r3, #0x1
];

/// `MSR` with the x field: E = 0 changes nothing but the flags and GE, as on the oracle. E = 1 halts `Undefined` at the
/// `MSR` with the state before it, as `SETEND` does (arm32.md §4.3); the oracle is left out, as qemu would switch to
/// big-endian. A false condition skips the check.
#[test]
fn msr_with_the_x_field_halts_only_for_big_endian() {
    let test = "msr_with_the_x_field_halts_only_for_big_endian";
    for code in [Code::A32(MSR_X_A32), Code::T32(MSR_X_T32)] {
        let thumb = matches!(code, Code::T32(_));
        let a = interp_and_oracle(test, state(thumb, &[(1, 0xA80F_01DF)]), code, &[]);
        assert_eq!(
            (a.end.as_str(), a.nzcv, a.qge, a.r[3], a.thumb),
            ("Undefined", 0xA000_0000, 0x080F_0000, 1, thumb)
        );
    }
    // the raw word, as for every Undefined halt (T32: hw0 | hw1 << 16)
    for (code, raw) in [
        (Code::A32(MSR_E_A32), 0xE122_F002),
        (Code::T32(MSR_E_T32), 0x8200_F382),
    ] {
        // the flag bits of r2 are set, and must not be written
        let s = state(matches!(code, Code::T32(_)), &[(2, 0xF00F_0200)]);
        let (a, st) = three_way::run_interp(&s, &code_bytes(code), &[]);
        assert_eq!(
            (a.end.as_str(), a.r[15], a.r[3], a.nzcv, a.qge, st.halt_info),
            ("Undefined", layout::CODE, 0, 0, 0, raw),
            "E = 1 halts at the MSR"
        );
    }
    for (i, code) in [Code::A32(MSRNE_E_A32), Code::T32(MSRNE_E_T32)]
        .into_iter()
        .enumerate()
    {
        let at = layout::CODE + if i == 1 { 2 } else { 0 };
        for (z, want) in [
            (true, (layout::CODE + if i == 1 { 10 } else { 8 }, 1)),
            (false, (at, 0)),
        ] {
            let mut s = state(i == 1, &[(2, 0x200)]);
            s.apsr = if z { 0x4000_0000 } else { 0 };
            let (a, _) = three_way::run_interp(&s, &code_bytes(code), &[]);
            assert_eq!(
                (a.end.as_str(), a.r[15], a.r[3]),
                ("Undefined", want.0, want.1),
                "z={z} t32={}",
                i == 1
            );
            if !z && i == 1 {
                assert_eq!(a.it, 0x18, "the halt keeps the IT slot");
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// CO-06: Q flag and rounding, and the T32 SVC resume PC. carry-over: #3624.
// The SVC case leaves the oracle out: under qemu-user, and on the CPU, an SVC is a real system call.
#[test]
fn co06_thumb_svc_resumes_after_two_bytes() {
    let case = Case {
        name: "co06_thumb_svc",
        state: state(true, &[]),
        code: Code::T32(&[0xDF17]),
        page: &[],
        expected_miss: None,
        seeds: &[],
    };
    let (a, _) = three_way::check(&case, None).unwrap();
    assert_eq!(a.end, "Svc");
    assert!(a.thumb);
    assert_eq!(a.r[15], layout::CODE + 2);
}

const CO06: &[u32] = &[
    0xE6A7_0011, // ssat r0, #0x8, r1
    0xE6E8_2011, // usat r2, #0x8, r1
    0xE103_5484, // smlabb r3, r4, r4, r5
    0xE105_7055, // qadd r7, r5, r5
    0xEEB6_0A60, // vrintr.f32 s0, s1
    0xEEB6_1B42, // vrintr.f64 d1, d2
    0xEEB7_2A60, // vrintx.f32 s4, s1
    0xE6A3_8F31, // ssat16 r8, #0x4, r1
];

#[test]
fn co06_q_flag_and_vrintr() {
    let test = "co06_q_flag_and_vrintr";
    let mk = || {
        let mut s = state(false, &[(1, 1000), (4, 0x7FFF), (5, 0x7FFF_FFF0)]);
        s.d[0] = f32x2(0, 0x4020_0000); // s1 = 2.5
        s.d[2] = 2.5f64.to_bits();
        s.fpscr = 0; // round to nearest even
        s
    };
    // Each writer must set Q from clear, even if an earlier writer normally masks a defect.
    for word in &CO06[..4] {
        let a = run(test, mk(), Code::A32(std::slice::from_ref(word)), &[]);
        assert_eq!(a.qge & Q, Q, "{word:#x}");
    }
    every_exit(test, mk(), Code::A32(CO06), &[]);
    let first = run(test, mk(), Code::A32(&CO06[..1]), &[]);
    assert_eq!(
        (first.r[0], first.qge & Q),
        (127, Q),
        "SSAT saturates and sets Q"
    );
    let rint = run(test, mk(), Code::A32(&CO06[..6]), &[]);
    assert_eq!(s_reg(&rint, 0), 0x4000_0000, "vrintr 2.5 -> 2.0");
    assert_eq!(rint.d[1], 2.0f64.to_bits());
    assert_eq!(rint.fpscr & IXC, 0, "VRINTR raises no IXC");
    let all = run(test, mk(), Code::A32(CO06), &[]);
    assert_eq!(all.fpscr & IXC, IXC, "VRINTX raises IXC");
    assert_eq!(all.r[2], 255);
    assert_eq!(all.r[7], 0x7FFF_FFFF);
    assert_eq!(all.r[8], 7, "SSAT16 #4 of (1000, 0)");
}

// ---------------------------------------------------------------------------------------------------------------
// CO-07: the full FPSCR at every exit; VFP and Advanced SIMD in one block, VMSR inside an Advanced SIMD run.
// carry-over: #3271 packer/a32/emit_neon.py:284-291, #3624 packer/arm32_xlate.c:742-746.

const CO07_A32: &[u32] = &[
    0xEE30_0A81, // vadd.f32 s0, s1, s2
    0xF206_4D48, // vadd.f32 q2, q3, q4
    0xEE2B_AB0C, // vmul.f64 d10, d11, d12
    0xEEE1_0A10, // vmsr fpscr, r0
    0xF306_AD58, // vmul.f32 q5, q3, q4
    0xEEC0_1A81, // vdiv.f32 s3, s1, s2
    0xF226_CD48, // vsub.f32 q6, q3, q4
    0xEEF1_1A10, // vmrs r1, fpscr
    0xEEBD_2A60, // vcvtr.s32.f32 s4, s1
    0xEEB1_DBCB, // vsqrt.f64 d13, d11
    0xF206_ED58, // vmla.f32 q7, q3, q4
    0xEEF1_FA10, // vmrs APSR_nzcv, fpscr
];

const CO07_T32: &[u16] = &[
    0xEE30, 0x0A81, // vadd.f32 s0, s1, s2
    0xEF06, 0x4D48, // vadd.f32 q2, q3, q4
    0xEE2B, 0xAB0C, // vmul.f64 d10, d11, d12
    0xEEE1, 0x0A10, // vmsr fpscr, r0
    0xFF06, 0xAD58, // vmul.f32 q5, q3, q4
    0xEEC0, 0x1A81, // vdiv.f32 s3, s1, s2
    0xEF26, 0xCD48, // vsub.f32 q6, q3, q4
    0xEEF1, 0x1A10, // vmrs r1, fpscr
    0xEEBD, 0x2A60, // vcvtr.s32.f32 s4, s1
    0xEEB1, 0xDBCB, // vsqrt.f64 d13, d11
    0xEF06, 0xED58, // vmla.f32 q7, q3, q4
    0xEEF4, 0x0A41, // vcmp.f32 s1, s2
    0xEEF1, 0xFA10, // vmrs APSR_nzcv, fpscr
    0xBFCC, // ite gt
    0xEEF0, 0x2A60, // vmovgt.f32 s5, s1
    0xEEF0, 0x2A41, // vmovle.f32 s5, s2
];

fn co07_state(thumb: bool, fpscr: u32, vmsr: u32) -> StateIn {
    let mut s = state(thumb, &[(0, vmsr)]);
    s.fpscr = fpscr;
    s.d[0] = f32x2(0, 0x3EAA_AAAB); // s1 = 1/3
    s.d[1] = f32x2(0x0040_0000, 0); // s2 = a denormal
    s.d[6] = f32x2(0x3F80_0001, 0x7F80_0001); // q3 = [1+ulp, sNaN, -0, 1e30]
    s.d[7] = f32x2(0x8000_0000, 0x7149_F2CA);
    s.d[8] = f32x2(0x3F7F_FFFF, 0x0000_0003); // q4 = [1-ulp, denormal, 3.0, 1e30]
    s.d[9] = f32x2(0x4040_0000, 0x7149_F2CA);
    s.d[11] = 3.0f64.to_bits();
    s.d[12] = f64::from_bits(0x0000_0000_0000_0005).to_bits();
    s
}

#[test]
fn co07_full_fpscr_at_every_exit() {
    // vadd.f32; vmsreq fpscr,r0; vmul.f32; vmrs r1,fpscr
    let mixed = [CO07_A32[1], 0x0EE1_0A10, CO07_A32[4], CO07_A32[7]];
    for z in [0, 1 << 30] {
        let mut s = co07_state(false, 0, 0x00C0_0000);
        s.apsr = z;
        let a = run("co07_guarded_vmsr", s, Code::A32(&mixed), &[]);
        assert_eq!(a.r[1] & 0x00C0_0000, if z == 0 { 0 } else { 0x00C0_0000 });
    }
    for (fpscr, vmsr) in [
        (0x0040_0000, 0x0340_0000),
        (0x0300_0000, 0x00C0_0000),
        (0, 0),
    ] {
        every_exit(
            "co07_full_fpscr_at_every_exit",
            co07_state(false, fpscr, vmsr),
            Code::A32(CO07_A32),
            &[],
        );
        every_exit(
            "co07_full_fpscr_at_every_exit",
            co07_state(true, fpscr, vmsr),
            Code::T32(CO07_T32),
            &[],
        );
    }
}

// ---------------------------------------------------------------------------------------------------------------
// CO-08: a T32 function reached only through a pointer. carry-over: #3624 tools/arm32_thumb.py:28-38.

/// The pointer is built by MOVW/MOVT, which discovery reads; the T32 function sits at CODE + 0x30.
const CO08_MOVW: &[u32] = &[
    0xE300_0031, // movw r0, #0x31
    0xE340_0002, // movt r0, #0x2
    0xE12F_FF30, // blx r0
    0xE282_2001, // add r2, r2, #1
    0xE7F0_00F0, // udf #0x0
    0xE320_F000, // nop
    0xE320_F000, // nop
    0xE320_F000, // nop
    0xE320_F000, // nop
    0xE320_F000, // nop
    0xE320_F000, // nop
    0xE320_F000, // nop
    0x4770_3105, // T32: adds r1, #0x5; bx lr
];

/// The pointer is computed (ADR, then ADD #1), which discovery cannot follow; the T32 function sits at CODE + 0x18.
const CO08_ADR: &[u32] = &[
    0xE28F_0010, // add r0, pc, #16 (adr r0, thumb_fn)
    0xE280_0001, // add r0, r0, #1
    0xE510_3001, // ldr r3, [r0, #-0x1]
    0xE12F_FF30, // blx r0
    0xE282_2001, // add r2, r2, #1
    0xE7F0_00F0, // udf #0x0
    0x4770_3105, // T32: adds r1, #0x5; bx lr
];

#[test]
fn co08_thumb_reached_only_through_a_pointer() {
    let test = "co08_thumb_reached_only_through_a_pointer";
    let s = state(false, &[(1, 10), (2, 20)]);
    for (code, fn_key, end) in [
        (CO08_MOVW, layout::CODE + 0x31, layout::CODE + 0x10),
        (CO08_ADR, layout::CODE + 0x19, layout::CODE + 0x14),
    ] {
        for seeded in [false, true] {
            let seeds = [fn_key];
            let case = Case {
                name: test,
                state: s.clone(),
                code: Code::A32(code),
                page: &[],
                expected_miss: (!seeded && code == CO08_ADR).then_some(fn_key),
                seeds: if seeded { &seeds } else { &[] },
            };
            let (a, stats) = run_case(test, &case);
            assert_eq!((a.r[1], a.r[2], a.r[15]), (15, 21, end), "seeded={seeded}");
            assert!(!a.thumb);
            if seeded
                && cfg!(all(
                    any(target_os = "linux", target_os = "android"),
                    target_arch = "aarch64"
                ))
            {
                assert!(stats.translated.contains(&fn_key), "{stats:?}");
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// CO-09: the return ring. carry-over: #3332 engine/host/arm32/prepare_encoder.py:8-78 and
// engine/host/arm32/tests/translation.c:76.

const CO09_RECURSE: &[u32] = &[
    0xEB00_0000, // bl rec
    0xE7F0_00F0, // udf #0x0
    0xE350_0000, // rec: cmp r0, #0
    0x012F_FF1E, // bxeq lr
    0xE52D_E004, // str lr, [sp, #-0x4]!
    0xE240_0001, // sub r0, r0, #1
    0xE281_1001, // add r1, r1, #1
    0xEBFF_FFF9, // bl rec
    0xE49D_F004, // ldr pc, [sp], #4
];

const CO09_LOOP: &[u32] = &[
    0xEB00_0002, // loop: bl f
    0xE254_4001, // subs r4, r4, #1
    0x1AFF_FFFC, // bne loop
    0xE7F0_00F0, // udf #0x0
    0xE281_1001, // f: add r1, r1, #1
    0xE12F_FF1E, // bx lr
];

const CO09_BLX_LR: &[u32] = &[
    0xE28F_E008, // add lr, pc, #8 (adr lr, f)
    0xE12F_FF3E, // blx lr
    0xE282_2001, // add r2, r2, #1
    0xE7F0_00F0, // udf #0x0
    0xE281_1003, // f: add r1, r1, #3
    0xE12F_FF1E, // bx lr
];

/// A return to somewhere other than the call's return address (the `longjmp` shape): the ring entry mismatches.
const CO09_LONGJMP: &[u32] = &[
    0xEB00_0001, // bl f
    0xE282_2064, // add r2, r2, #100
    0xE7F0_00F0, // udf #0x0
    0xE281_1001, // f: add r1, r1, #1
    0xE28F_E000, // add lr, pc, #0 (adr lr, g)
    0xE12F_FF1E, // bx lr
    0xE283_3007, // g: add r3, r3, #7
    0xE7F0_00F0, // udf #0x0
];

const CO09_T32_LOOP: &[u16] = &[
    0xF000, 0xF803, // loop: bl f
    0x3C01, // subs r4, #0x1
    0xD1FB, // bne loop
    0xDE00, // udf #0x0
    0x3101, // f: adds r1, #0x1
    0xB500, // push {lr}
    0xBD00, // pop {pc}
];

/// A32 BLX (immediate) to T32 and back.
const CO09_BLX_IMM: &[u32] = &[
    0xFA00_0001, // blx thumb_fn
    0xE282_2001, // add r2, r2, #1
    0xE7F0_00F0, // udf #0x0
    0x4770_3109, // T32: adds r1, #0x9; bx lr
];

/// T32 BLX (immediate) to A32 and back.
const CO09_T32_BLX: &[u16] = &[
    0xF000, 0xE802, // blx arm_fn
    0x3201, // adds r2, #0x1
    0xDE00, // udf #0x0
    0x1005, 0xE281, // A32: add r1, r1, #5
    0xFF1E, 0xE12F, // A32: bx lr
];

#[test]
fn co09_recursion_wraps_the_ring() {
    let test = "co09_recursion_wraps_the_ring";
    for depth in [0, 3, 63, 64, 65, 130] {
        let s = state(false, &[(0, depth), (13, layout::PAGE + 0x1000)]);
        let a = run(test, s, Code::A32(CO09_RECURSE), &[]);
        assert_eq!(
            (a.r[0], a.r[1], a.r[15]),
            (0, depth, layout::CODE + 4),
            "depth {depth}"
        );
        assert_eq!(a.r[13], layout::PAGE + 0x1000);
    }
}

#[test]
fn co09_ring_hits_do_not_dispatch() {
    let test = "co09_ring_hits_do_not_dispatch";
    let count = |iterations: u32, thumb: bool| -> NativeStats {
        let code = if thumb {
            Code::T32(CO09_T32_LOOP)
        } else {
            Code::A32(CO09_LOOP)
        };
        let s = state(thumb, &[(4, iterations), (13, layout::PAGE + 0x1000)]);
        let case = Case {
            name: test,
            state: s,
            code,
            page: &[],
            expected_miss: None,
            seeds: &[],
        };
        let (a, stats) = run_case(test, &case);
        assert_eq!((a.r[1], a.r[4]), (iterations, 0));
        stats
    };
    for thumb in [false, true] {
        let (one, many) = (count(1, thumb), count(50, thumb));
        assert_eq!(
            one.dispatches, many.dispatches,
            "every return after the first call must hit the ring (thumb={thumb})"
        );
    }
}

#[test]
fn co09_blx_lr_mismatch_and_interworking() {
    let test = "co09_blx_lr_mismatch_and_interworking";
    let a = run_seeded(
        test,
        state(false, &[]),
        Code::A32(CO09_BLX_LR),
        layout::CODE + 16,
    );
    assert_eq!((a.r[1], a.r[2]), (3, 1), "BLX LR branches to the old LR");
    let a = run_seeded(
        test,
        state(false, &[]),
        Code::A32(CO09_LONGJMP),
        layout::CODE + 24,
    );
    assert_eq!(
        (a.r[1], a.r[2], a.r[3]),
        (1, 0, 7),
        "the mismatched return goes to g"
    );
    assert_eq!(a.r[15], layout::CODE + 0x1C);
    let a = run(test, state(false, &[]), Code::A32(CO09_BLX_IMM), &[]);
    assert_eq!((a.r[1], a.r[2], a.thumb), (9, 1, false));
    let a = run(test, state(true, &[]), Code::T32(CO09_T32_BLX), &[]);
    assert_eq!((a.r[1], a.r[2], a.thumb), (5, 1, true));
}

// ---------------------------------------------------------------------------------------------------------------
// CO-15: non-fused VMLA/VMLS/VNMLA/VNMLS, NaN operand order with DN = 0 (arm32.md §4.6).

const CO15: &[u32] = &[
    0xEE00_0A81, // vmla.f32 s0, s1, s2
    0xEE40_1AC1, // vmls.f32 s3, s1, s2
    0xEE10_2AC1, // vnmla.f32 s4, s1, s2
    0xEE50_2A81, // vnmls.f32 s5, s1, s2
    0xEE03_3A84, // vmla.f32 s6, s7, s8
    0xEE45_4A25, // vmla.f32 s9, s10, s11
    0xEE09_8B0A, // vmla.f64 d8, d9, d10
    0xEE19_BB0A, // vnmls.f64 d11, d9, d10
];

#[test]
fn co15_non_fused_multiply_accumulate_and_nan_order() {
    let test = "co15_non_fused_multiply_accumulate_and_nan_order";
    let nan_state = || {
        let mut s = state(false, &[]);
        s.d[0] = f32x2(0x7FC0_0001, 0x7F80_0002); // s0 qNaN (addend), s1 sNaN
        s.d[1] = f32x2(0x7FC0_0003, 0x3F80_0000); // s2 qNaN, s3 1.0
        s.d[2] = f32x2(0x7F80_0004, 0x7FC0_0005); // s4 sNaN, s5 qNaN
        s.d[3] = f32x2(0x3F80_0000, 0x4040_0000); // s6 1.0, s7 3.0
        s.d[4] = f32x2(0x7FC0_0006, 0xBF80_0000); // s8 qNaN, s9 -1.0
        s.d[5] = f32x2(0x3F80_0001, 0x3F7F_FFFF); // s10 1+2^-23, s11 1-2^-24
        s.d[8] = 0x7FF8_0000_0000_0008; // d8 qNaN
        s.d[9] = 1.5f64.to_bits();
        s.d[10] = 0x7FF0_0000_0000_000A; // d10 sNaN
        s.d[11] = 2.0f64.to_bits();
        s
    };
    every_exit(test, nan_state(), Code::A32(CO15), &[]);
    let a = run(test, nan_state(), Code::A32(CO15), &[]);
    // (1+2^-23)(1-2^-24) rounds to 1.0 before the add: -1 + 1.0 = +0. A fused multiply-add would give 2^-24-2^-47.
    assert_eq!(s_reg(&a, 9), 0, "VMLA is not fused");
    assert_eq!(a.fpscr & IOC, IOC, "a signalling NaN operand raises IOC");
}

// ---------------------------------------------------------------------------------------------------------------
// CO-16: VCVT/VCVTR out of range set IOC without IXC (arm32.md §4.6).

const CO16: &[u32] = &[
    0xEEBD_0AE0, // vcvt.s32.f32 s0, s1
    0xEEBD_1A60, // vcvtr.s32.f32 s2, s1
    0xEEFC_1AC2, // vcvt.u32.f32 s3, s4
    0xEEFC_2A42, // vcvtr.u32.f32 s5, s4
    0xEEBD_3BC4, // vcvt.s32.f64 s6, d4
    0xEEFC_3BC5, // vcvt.u32.f64 s7, d5
    0xEEBE_4A67, // vcvt.s16.f32 s8, s8, #1
    0xEEFF_4A48, // vcvt.u16.f32 s9, s9, #0
    0xEEF1_0A10, // vmrs r0, fpscr
];

#[test]
fn co16_out_of_range_conversions_set_ioc_only() {
    let test = "co16_out_of_range_conversions_set_ioc_only";
    let mut s = state(false, &[]);
    s.d[0] = f32x2(0, 1.0e10f32.to_bits()); // s1
    s.d[2] = f32x2(0xBFC0_0000, 0); // s4 = -1.5
    // s8 = 70000.0 and s9 = -30.0; as d4 they read as about -4.3e9, out of range for s32 too.
    s.d[4] = f32x2(70000.0f32.to_bits(), 0xC1F0_0000);
    s.d[5] = 5.0e9f64.to_bits();
    every_exit(test, s.clone(), Code::A32(CO16), &[]);
    let a = run(test, s, Code::A32(CO16), &[]);
    assert_eq!(s_reg(&a, 0), 0x7FFF_FFFF);
    assert_eq!(s_reg(&a, 2), 0x7FFF_FFFF);
    assert_eq!(
        (s_reg(&a, 3), s_reg(&a, 5)),
        (0, 0),
        "negative to unsigned saturates to 0"
    );
    assert_eq!((s_reg(&a, 6), s_reg(&a, 7)), (0x8000_0000, 0xFFFF_FFFF));
    assert_eq!(
        (s_reg(&a, 8), s_reg(&a, 9)),
        (0x7FFF, 0),
        "16-bit fixed point saturates"
    );
    assert_eq!(a.r[0] & (IOC | IXC), IOC, "IOC without IXC");
}

// ---------------------------------------------------------------------------------------------------------------
// CO-17: VMSR 0xFFFFFFFF then VMRS: what qemu-arm -cpu max, the CPU and the engine read back (arm32.md §4.6).

const CO17: &[u32] = &[
    0xE3E0_0000, // mvn r0, #0
    0xEEE1_0A10, // vmsr fpscr, r0
    0xEEF1_1A10, // vmrs r1, fpscr
    0xE3A0_2000, // mov r2, #0
    0xEEE1_2A10, // vmsr fpscr, r2
    0xEEF1_3A10, // vmrs r3, fpscr
];

/// qemu-arm -cpu max (8.2.2) reads back 0xFFFF009F: it also keeps FPSCR bits 21:16 (Len, FZ16 and Stride),
/// beyond the target mask. The CPU oracle may expose additional fields.
#[test]
fn co17_vmsr_all_ones_reads_back_fpscr_mask() {
    let test = "co17_vmsr_all_ones_reads_back_fpscr_mask";
    let case = Case {
        name: test,
        state: state(false, &[]),
        code: Code::A32(CO17),
        page: &[],
        expected_miss: None,
        seeds: &[],
    };
    let (a, _) = three_way::check(&case, None).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(a.r[1], FPSCR_MASK);
    assert_eq!(a.r[3], 0);
    if let Some(q) = qemu(test) {
        let snap = qemu_runner::run(&q, &case.state, case.code, &[]).unwrap();
        assert_eq!(
            (snap.signo, snap.r[15]),
            (4, layout::CODE + CO17.len() as u32 * 4)
        );
        assert_eq!((snap.r[1] & FPSCR_MASK, snap.r[3]), (FPSCR_MASK, 0));
        if qemu_runner::is_cpu(&q) {
            eprintln!("{test}: the CPU reads back {:#010x}", snap.r[1]);
            return;
        }
        assert_eq!(
            (snap.r[1], snap.r[3]),
            (0xFFFF_009F, 0),
            "qemu's FPSCR changed"
        );
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Integer edge cases: carry and overflow, shifts by 0, 31, 32 and 33, RRX, literal loads, block transfers with
// writeback, IT blocks, TBB/TBH, CBZ/CBNZ and BX interworking.

const INT_A32: &[u32] = &[
    0xE091_0002, // adds r0, r1, r2
    0xE0B1_3002, // adcs r3, r1, r2
    0xE052_4001, // subs r4, r2, r1
    0xE0D1_5002, // sbcs r5, r1, r2
    0xE0F1_6002, // rscs r6, r1, r2
    0xE1B0_7811, // lsls r7, r1, r8
    0xE1B0_9831, // lsrs r9, r1, r8
    0xE1B0_A851, // asrs r10, r1, r8
    0xE1B0_B871, // rors r11, r1, r8
    0xE1B0_C061, // rrxs r12, r1
    0xE090_0F81, // adds r0, r0, r1, lsl #31
];

#[test]
fn int_carry_overflow_and_register_shifts() {
    let test = "int_carry_overflow_and_register_shifts";
    for (r1, r2) in [
        (0x8000_0000, 0x8000_0000),
        (0x7FFF_FFFF, 1),
        (0xFFFF_FFFF, 1),
        (0, 0),
        (0x8000_0001, 0x7FFF_FFFF),
    ] {
        for shift in [0, 1, 31, 32, 33, 255, 256] {
            for apsr in [0x2000_0000, 0xD000_0000] {
                let mut s = state(false, &[(1, r1), (2, r2), (8, shift)]);
                s.apsr = apsr;
                every_exit(test, s, Code::A32(INT_A32), &[]);
            }
        }
    }
}

const MEM_A32: &[u32] = &[
    0xE8B0_000E, // ldm r0!, {r1, r2, r3}
    0xE920_0030, // stmdb r0!, {r4, r5}
    0xE990_00C0, // ldmib r0, {r6, r7}
    0xE800_0300, // stmda r0, {r8, r9}
    0xE5B0_B004, // ldr r11, [r0, #0x4]!
    0xE440_1003, // strb r1, [r0], #-3
    0xE1D0_C0F2, // ldrsh r12, [r0, #2]
    0xE59F_A004, // ldr r10, [pc, #0x4] (the first literal)
    0xE14F_20D0, // ldrd r2, r3, [pc, #-0] (both literals)
    0xEA00_0001, // b .+12 (over the literals)
    0x1234_5678, // .word 0x12345678
    0x9ABC_DEF0, // .word 0x9abcdef0
    0xE280_0000, // add r0, r0, #0
];

#[test]
fn int_block_transfers_and_literal_loads() {
    let s = state(
        false,
        &[
            (0, layout::PAGE + 0x100),
            (4, 0x4444),
            (5, 0x5555),
            (8, 0x8888),
            (9, 0x9999),
        ],
    );
    let a = run(
        "int_block_transfers_and_literal_loads",
        s,
        Code::A32(MEM_A32),
        &page_pattern(),
    );
    assert_eq!(
        (a.r[10], a.r[2], a.r[3]),
        (0x1234_5678, 0x1234_5678, 0x9ABC_DEF0)
    );
    assert_eq!(a.end, "Undefined");
}

const STM_BASE_A32: &[u32] = &[
    0xE8A1_0003, // stm r1!, {r0, r1}
    0xE92D_2001, // push {r0, sp}
    0xE822_0006, // stmda r2!, {r1, r2}
    0xE3A0_3001, // mov r3, #0x1
];

const STM_BASE_T32: &[u16] = &[
    0xC103, // stm r1!, {r0, r1}
    0x2301, // movs r3, #0x1
];

/// An STM with writeback whose base is listed but not lowest runs: only the word it stores for the base is UNKNOWN.
/// The oracle is compared on everything else, the writeback and the instruction after it included.
#[test]
fn stm_storing_its_base_after_a_lower_register_runs() {
    let test = "stm_storing_its_base_after_a_lower_register_runs";
    let oracle = qemu(test);
    let page = page_pattern();
    let (p, w) = (layout::PAGE, 0x1111_0000);
    for (code, unknown, end) in [
        (Code::A32(STM_BASE_A32), &[0x14, 0xFC, 0x40][..], 16),
        (Code::T32(STM_BASE_T32), &[0x14][..], 4),
    ] {
        let thumb = matches!(code, Code::T32(_));
        let s = state(
            thumb,
            &[(0, w), (1, p + 0x10), (2, p + 0x40), (13, p + 0x100)],
        );
        let case = Case {
            name: test,
            state: s,
            code,
            page: &page,
            expected_miss: None,
            seeds: &[],
        };
        let (a, _) = three_way::check(&case, None).unwrap_or_else(|e| panic!("{e}"));
        let word = |at: usize| u32::from_le_bytes(a.page[at..at + 4].try_into().unwrap());
        assert_eq!(
            (a.end.as_str(), a.r[15], a.r[3]),
            ("Undefined", layout::CODE + end, 1)
        );
        assert_eq!((a.r[1], word(0x10)), (p + 0x18, w), "stm r1!, {{r0, r1}}");
        if !thumb {
            assert_eq!((a.r[13], word(0xF8)), (p + 0xF8, w), "push {{r0, sp}}");
            assert_eq!(
                (a.r[2], word(0x3C)),
                (p + 0x38, p + 0x18),
                "stmda r2!, {{r1, r2}}"
            );
        }
        if let Some(q) = &oracle {
            let mut actual =
                Arch::from_qemu(&qemu_runner::run(q, &case.state, code, &page).unwrap());
            for &at in unknown {
                actual.page[at..at + 4].copy_from_slice(&a.page[at..at + 4]);
            }
            assert_eq!(three_way::diff(&a, &actual), "", "thumb={thumb}");
        }
    }
}

// The CP15 barriers DSB, DMB and ISB (arm32.md §4.7) retire like the instructions they stand for.
const CP15_BARRIERS_A32: &[u32] = &[
    0xEE07_0F9A, // mcr p15, #0x0, r0, c7, c10, #0x4
    0xEE07_0FBA, // mcr p15, #0x0, r0, c7, c10, #0x5
    0xEE07_0F95, // mcr p15, #0x0, r0, c7, c5, #0x4
    0xE3A0_3001, // mov r3, #0x1
];

const CP15_BARRIERS_T32: &[u16] = &[
    0xEE07, 0x0F9A, // mcr p15, #0x0, r0, c7, c10, #0x4
    0xEE07, 0x0FBA, // mcr p15, #0x0, r0, c7, c10, #0x5
    0xEE07, 0x0F95, // mcr p15, #0x0, r0, c7, c5, #0x4
    0x2301, // movs r3, #0x1
];

#[test]
fn cp15_barriers_retire() {
    let test = "cp15_barriers_retire";
    for (code, end) in [
        (Code::A32(CP15_BARRIERS_A32), 16),
        (Code::T32(CP15_BARRIERS_T32), 14),
    ] {
        let thumb = matches!(code, Code::T32(_));
        let a = run(test, state(thumb, &[(0, 0x1234)]), code, &[]);
        assert_eq!(
            (a.end.as_str(), a.r[15], a.r[3]),
            ("Undefined", layout::CODE + end, 1)
        );
    }
}

const IT_T32: &[u16] = &[
    0x4288, // cmp r0, r1
    0xBFC6, // itte gt
    0x1C52, // addgt r2, r2, #0x1
    0x1E5B, // subgt r3, r3, #0x1
    0x2407, // movle r4, #0x7
    0xBF02, // ittt eq
    0x2501, // moveq r5, #0x1
    0xEB16, 0x0606, // addseq.w r6, r6, r6
    0x007F, // lsleq r7, r7, #0x1
    0xF118, 0x0801, // adds.w r8, r8, #0x1
    0xBF38, // it lo
    0xF109, 0x0902, // addlo.w r9, r9, #0x2
];

#[test]
fn t32_it_blocks() {
    for (r0, r1) in [(5, 3), (3, 5), (4, 4), (0x8000_0000, 1)] {
        for r8 in [0, 0xFFFF_FFFF] {
            let s = state(
                true,
                &[(0, r0), (1, r1), (6, 0x8000_0000), (7, 3), (8, r8), (9, 10)],
            );
            every_exit("t32_it_blocks", s, Code::T32(IT_T32), &[]);
        }
    }
}

const TBB_T32: &[u16] = &[
    0xE8DF, 0xF000, // tbb [pc, r0]
    0x0302, 0x0504, // .byte 2, 3, 4, 5
    0x3101, // adds r1, #0x1
    0x3102, // adds r1, #0x2
    0x3104, // adds r1, #0x4
    0x3108, // adds r1, #0x8
    0x3201, // adds r2, #0x1
];

const TBH_T32: &[u16] = &[
    0xE8DF, 0xF010, // tbh [pc, r0, lsl #1]
    0x0003, 0x0004, 0x0005, // .hword 3, 4, 5
    0x3101, // adds r1, #0x1
    0x3102, // adds r1, #0x2
    0x3104, // adds r1, #0x4
    0x3201, // adds r2, #0x1
];

/// The NDK clang form, with no `cmp` before it: the table ends where the first case begins.
const OFFSETS_A32: &[u32] = &[
    0xE28F_2004, // add r2, pc, #4 (r2 = the table)
    0xE792_0100, // ldr r0, [r2, r0, lsl #2]
    0xE082_F000, // add pc, r2, r0
    0x0000_000C, // .word 0x0C (case 0)
    0x0000_0010, // .word 0x10 (case 1)
    0x0000_0014, // .word 0x14 (case 2)
    0xE281_1001, // add r1, r1, #1
    0xE281_1002, // add r1, r1, #2
    0xE281_1004, // add r1, r1, #4
    0xE283_3001, // add r3, r3, #1
];

/// A row of branches, three slots by the `cmp` before it.
const ROW_A32: &[u32] = &[
    0xE350_0002, // cmp r0, #2
    0x908F_F100, // addls pc, pc, r0, lsl #2
    0xEA00_0005, // b 0x24
    0xEA00_0001, // b 0x18
    0xEA00_0001, // b 0x1C
    0xEA00_0001, // b 0x20
    0xE281_1001, // add r1, r1, #1
    0xE281_1002, // add r1, r1, #2
    0xE281_1004, // add r1, r1, #4
    0xE283_3001, // add r3, r3, #1
];

/// Discovery finds every case of these tables, so the translated runs need no seed for them and never miss.
#[test]
fn a32_switch_tables() {
    let test = "a32_switch_tables";
    for i in 0..3u32 {
        let a = run(test, state(false, &[(0, i)]), Code::A32(OFFSETS_A32), &[]);
        assert_eq!(a.r[1], (7 << i) & 7, "offsets {i}");
    }
    for i in 0..4u32 {
        let a = run(test, state(false, &[(0, i)]), Code::A32(ROW_A32), &[]);
        assert_eq!(a.r[1], (7 << i) & 7, "row {i}");
    }
}

const CBZ_T32: &[u16] = &[
    0xB100, // cbz r0, 1f
    0x3101, // adds r1, #0x1
    0x3201, // 1: adds r2, #0x1
    0xB903, // cbnz r3, 2f
    0x3401, // adds r4, #0x1
    0x3501, // 2: adds r5, #0x1
];

const BX_T32: &[u16] = &[
    0xF20F, 0x0005, // adr.w r0, #5 (the Thumb address of the first adds, past the nop)
    0x4700, // bx r0
    0xBF00, // nop
    0x3101, // adds r1, #0x1
    0x3101, // adds r1, #0x1
];

#[test]
fn t32_table_branches_cbz_and_bx() {
    let test = "t32_table_branches_cbz_and_bx";
    for i in 0..4u32 {
        let a = run(test, state(true, &[(0, i)]), Code::T32(TBB_T32), &[]);
        assert_eq!(a.r[1], (0xF << i) & 0xF, "tbb {i}");
    }
    for i in 0..3u32 {
        let a = run(test, state(true, &[(0, i)]), Code::T32(TBH_T32), &[]);
        assert_eq!(a.r[1], (7 << i) & 7, "tbh {i}");
    }
    for (r0, r3) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        let a = run(
            test,
            state(true, &[(0, r0), (3, r3)]),
            Code::T32(CBZ_T32),
            &[],
        );
        assert_eq!((a.r[1], a.r[4]), (u32::from(r0 != 0), u32::from(r3 == 0)));
    }
    let a = run_seeded(test, state(true, &[]), Code::T32(BX_T32), layout::CODE + 9);
    assert_eq!((a.r[1], a.thumb), (2, true));
}

/// Only the overlapping destination is UNKNOWN. Compare everything else to the oracle,
/// including the independent MOVS/MOV after the permute and arrival at the closing UDF.
#[test]
fn overlapping_permutes_retire() {
    let oracle = qemu("overlapping_permutes_retire");
    for (code, first, count) in [
        (Code::T32(&[0xFFFA, 0xA16A, 0x2301]), 26, 2), // vuzp.32 q13,q13; movs r3,#1
        (Code::A32(&[0xF3B2_3183, 0xE3A0_3001]), 3, 1), // vzip.8 d3,d3; mov r3,#1
        (Code::A32(&[0xF3B6_1081, 0xE3A0_3001]), 1, 1), // vtrn.16 d1,d1; mov r3,#1
        (Code::A32(&[0xF3B2_1001, 0xE3A0_3001]), 1, 1), // vswp d1,d1; mov r3,#1
    ] {
        let thumb = matches!(code, Code::T32(_));
        let mut s = state(thumb, &[]);
        for (i, v) in s.d.iter_mut().enumerate() {
            *v = 0x1234_5678_9abc_def0 ^ i as u64;
        }
        let case = Case {
            name: "overlapping_permutes_retire",
            state: s,
            code,
            page: &[],
            seeds: &[],
            expected_miss: None,
        };
        let (a, _) = three_way::check(&case, None).unwrap();
        assert_eq!(
            (a.r[3], a.r[15]),
            (1, layout::CODE + if thumb { 6 } else { 8 })
        );
        assert_eq!(a.end, "Undefined");
        if let Some(q) = &oracle {
            let mut actual = Arch::from_qemu(&qemu_runner::run(q, &case.state, code, &[]).unwrap());
            actual.d[first..first + count].copy_from_slice(&a.d[first..first + count]);
            assert_eq!(three_way::diff(&a, &actual), "");
        }
    }
}

const VCVT_FROM_FIXED_A32: &[u32] = &[
    0xEEBB_1AC6, // vcvt.f32.u32 s2, s2, #20
    0xEEBA_3B46, // vcvt.f64.s16 d3, d3, #4
    0xEEB8_2A42, // vcvt.f32.u32 s4, s4
];

const VCVT_FROM_FIXED_T32: &[u16] = &[
    0xEEBB, 0x1AC6, // vcvt.f32.u32 s2, s2, #20
    0xEEBA, 0x3B46, // vcvt.f64.s16 d3, d3, #4
    0xEEB8, 0x2A42, // vcvt.f32.u32 s4, s4
];

/// Found by the differential fuzzer (T32 case 521, A32 case 479): `VCVT` from fixed point rounds to nearest in every
/// FPSCR mode (qemu-arm: "The AArch32 versions of fix-to-float must always round-to-nearest"); `VCVT` from an
/// integer rounds by the FPSCR. 0x7F7FFFFF / 2^20 lies between 0x44FEFFFF and 0x44FF0000.
#[test]
fn vcvt_from_fixed_point_rounds_to_nearest() {
    let test = "vcvt_from_fixed_point_rounds_to_nearest";
    for (mode, from_int) in [
        (0x0000_0000, 0x4F80_0000),
        (0x0040_0000, 0x4F80_0000),
        (0x0080_0000, 0x4F7F_FFFF),
        (0x00C0_0000, 0x4F7F_FFFF),
    ] {
        for thumb in [false, true] {
            let mut s = state(thumb, &[]);
            s.fpscr = mode;
            s.d[1] = f32x2(0x7F7F_FFFF, 0); // s2
            s.d[2] = f32x2(0xFFFF_FFFF, 0); // s4
            s.d[3] = 0x8001; // -32767 as s16
            let code = if thumb {
                Code::T32(VCVT_FROM_FIXED_T32)
            } else {
                Code::A32(VCVT_FROM_FIXED_A32)
            };
            every_exit(test, s.clone(), code, &[]);
            let a = run(test, s, code, &[]);
            assert_eq!(s_reg(&a, 2), 0x44FF_0000, "fpscr {mode:#x}");
            assert_eq!(a.d[3], 0xC09F_FFC0_0000_0000); // -2047.9375, exact
            assert_eq!(s_reg(&a, 4), from_int, "fpscr {mode:#x}");
            assert_eq!(a.fpscr & 0x9F, 0x10, "IXC only");
        }
    }
}

/// Every program of the corpus, by name, for the pinned translation in `main.rs`.
pub fn programs() -> Vec<(&'static str, Code<'static>)> {
    vec![
        ("CO01_A32", Code::A32(CO01_A32)),
        ("CO01_T32", Code::T32(CO01_T32)),
        ("CO01_SPINLOCK", Code::A32(CO01_SPINLOCK)),
        ("CO02", Code::A32(CO02)),
        ("CO02_LOOP", Code::A32(CO02_LOOP)),
        ("CO03", Code::A32(CO03)),
        ("CO04", Code::A32(CO04)),
        ("CO05_AES", Code::A32(CO05_AES)),
        ("CO05_PMULL", Code::A32(CO05_PMULL)),
        ("CO06", Code::A32(CO06)),
        ("CO07_A32", Code::A32(CO07_A32)),
        ("CO07_T32", Code::T32(CO07_T32)),
        ("CO08_MOVW", Code::A32(CO08_MOVW)),
        ("CO08_ADR", Code::A32(CO08_ADR)),
        ("CO09_RECURSE", Code::A32(CO09_RECURSE)),
        ("CO09_LOOP", Code::A32(CO09_LOOP)),
        ("CO09_BLX_LR", Code::A32(CO09_BLX_LR)),
        ("CO09_LONGJMP", Code::A32(CO09_LONGJMP)),
        ("CO09_T32_LOOP", Code::T32(CO09_T32_LOOP)),
        ("CO09_BLX_IMM", Code::A32(CO09_BLX_IMM)),
        ("CO09_T32_BLX", Code::T32(CO09_T32_BLX)),
        ("CO15", Code::A32(CO15)),
        ("CO16", Code::A32(CO16)),
        ("CO17", Code::A32(CO17)),
        ("INT_A32", Code::A32(INT_A32)),
        ("MEM_A32", Code::A32(MEM_A32)),
        ("STM_BASE_A32", Code::A32(STM_BASE_A32)),
        ("STM_BASE_T32", Code::T32(STM_BASE_T32)),
        ("CP15_BARRIERS_A32", Code::A32(CP15_BARRIERS_A32)),
        ("CP15_BARRIERS_T32", Code::T32(CP15_BARRIERS_T32)),
        ("IT_T32", Code::T32(IT_T32)),
        ("TBB_T32", Code::T32(TBB_T32)),
        ("TBH_T32", Code::T32(TBH_T32)),
        ("OFFSETS_A32", Code::A32(OFFSETS_A32)),
        ("ROW_A32", Code::A32(ROW_A32)),
        ("CBZ_T32", Code::T32(CBZ_T32)),
        ("BX_T32", Code::T32(BX_T32)),
        ("VCVT_FROM_FIXED_A32", Code::A32(VCVT_FROM_FIXED_A32)),
        ("VCVT_FROM_FIXED_T32", Code::T32(VCVT_FROM_FIXED_T32)),
        ("FLDMX_A32", Code::A32(FLDMX_A32)),
        ("FLDMX_T32", Code::T32(FLDMX_T32)),
    ]
}

/// The corpus programs whose blocks code generation leaves to the interpreter, for the pinned translation.
pub fn interpreter_programs() -> Vec<(&'static str, Code<'static>)> {
    vec![
        ("CRC32_A32", Code::A32(CRC32_A32)),
        ("CRC32_T32", Code::T32(CRC32_T32)),
        ("MSR_X_A32", Code::A32(MSR_X_A32)),
        ("MSR_X_T32", Code::T32(MSR_X_T32)),
        ("MSR_E_A32", Code::A32(MSR_E_A32)),
        ("MSR_E_T32", Code::T32(MSR_E_T32)),
        ("MSRNE_E_A32", Code::A32(MSRNE_E_A32)),
        ("MSRNE_E_T32", Code::T32(MSRNE_E_T32)),
    ]
}
