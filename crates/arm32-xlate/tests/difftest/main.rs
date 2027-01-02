// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Differential tests of the AArch32 translator (arm32.md §7): the cases run under an oracle (qemu-arm, or the CPU
// with `ARM32_ORACLE=cpu`), the IR interpreter and the translated AArch64 code (`three_way`), over a hand-written
// corpus (`corpus`) and a seeded fuzzer (`fuzz`); some corpus cases compare less, and say so. The native runs need
// Linux or Android on AArch64; elsewhere the oracle and the interpreter run.

#[cfg(all(
    any(target_os = "linux", target_os = "android"),
    target_arch = "aarch64"
))]
mod a64_runner;
mod corpus;
mod elf32_builder;
mod fuzz;
mod qemu_runner;
mod three_way;

use arm32_core::format::{XLATE_REVISION, sha256};
use arm32_xlate::codegen::{TranslateOptions, translate};
use arm32_xlate::discover::{DiscoverOptions, Image, Reason, Seed, discover};
use elf32_builder::{Code, StateIn, code_bytes, layout};

const N: u32 = 1 << 31;
const Z: u32 = 1 << 30;
const C: u32 = 1 << 29;
const V: u32 = 1 << 28;

/// `adds r0, r1, r2` in A32 and T32 from the same state: 0x7FFFFFFF + 1 overflows (N and V set).
#[test]
fn qemu_oracle_runs_a32_and_t32() {
    let Some(qemu) = qemu_runner::qemu_or_skip("qemu_oracle_runs_a32_and_t32") else {
        return;
    };
    let mut state = StateIn {
        apsr: Z | C,
        ..StateIn::default()
    };
    state.r[1] = 0x7FFF_FFFF;
    state.r[2] = 1;
    state.r[13] = 0x1234_5678;
    state.r[14] = 0x8765_4321;
    state.d[31] = 0x0123_4567_89AB_CDEF;
    state.fpscr = 0x0300_0000; // DN and FZ

    // adds r0, r1, r2 (A32 0xE0910002, T32 0x1888; from LLVM's assembler)
    for (thumb, len) in [(false, 4u32), (true, 2)] {
        let code = if thumb {
            Code::T32(&[0x1888])
        } else {
            Code::A32(&[0xE091_0002])
        };
        let snap = qemu_runner::run(
            &qemu,
            &StateIn {
                thumb,
                ..state.clone()
            },
            code,
            &[],
        )
        .unwrap_or_else(|e| panic!("thumb={thumb}: {e}"));
        assert!(
            snap.ended_normally(len),
            "thumb={thumb}: signal {} at {:#x}",
            snap.signo,
            snap.r[15]
        );
        assert_eq!(snap.r[0], 0x8000_0000, "thumb={thumb}");
        assert_eq!(snap.nzcv(), N | V, "thumb={thumb}");
        assert_eq!(snap.cpsr & (1 << 5) != 0, thumb, "T bit");
        assert_eq!(
            (snap.r[1], snap.r[2], snap.r[13], snap.r[14]),
            (0x7FFF_FFFF, 1, 0x1234_5678, 0x8765_4321)
        );
        assert_eq!(snap.d[31], 0x0123_4567_89AB_CDEF);
        assert_eq!(snap.fpscr & 0x0300_0000, 0x0300_0000);
    }
}

/// A store to the test page is reported back.
#[test]
fn qemu_oracle_reports_the_test_page() {
    let Some(qemu) = qemu_runner::qemu_or_skip("qemu_oracle_reports_the_test_page") else {
        return;
    };
    let mut state = StateIn::default();
    state.r[0] = layout::PAGE + 0x10;
    state.r[1] = 0xDEAD_BEEF;
    // str r1, [r0] (0xE5801000, from LLVM's assembler)
    let snap = qemu_runner::run(&qemu, &state, Code::A32(&[0xE580_1000]), &[7; 16]).unwrap();
    assert!(snap.ended_normally(4));
    assert_eq!(&snap.page[..16], &[7; 16]);
    assert_eq!(&snap.page[0x10..0x14], &0xDEAD_BEEFu32.to_le_bytes());
}

/// A nonterminating guest program (`b .`) times out cleanly instead of hanging.
#[test]
fn qemu_oracle_times_out_on_infinite_loop() {
    let Some(qemu) = qemu_runner::qemu_or_skip("qemu_oracle_times_out_on_infinite_loop") else {
        return;
    };
    let err = qemu_runner::run_with_timeout(
        &qemu,
        &StateIn::default(),
        Code::A32(&[0xEAFF_FFFE]),
        &[],
        std::time::Duration::from_millis(400),
    )
    .expect_err("infinite loop must time out");
    assert!(err.contains("timed out"), "unexpected error: {err}");
}

/// A fresh directory this test owns: `create_dir` fails on any existing path, so a collision moves to the next
/// serial and nothing that was already there is touched.
fn owned_temp_dir(stem: &str) -> std::path::PathBuf {
    owned_temp_dir_in(&std::env::temp_dir(), stem)
}

fn owned_temp_dir_in(base: &std::path::Path, stem: &str) -> std::path::PathBuf {
    for serial in 0u32.. {
        let dir = base.join(format!("{stem}-{}-{serial}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => panic!("create {}: {e}", dir.display()),
        }
    }
    unreachable!("u32 serials exhausted")
}

/// `write_unique_elf` preserves pre-existing files instead of overwriting them.
#[test]
fn keep_files_are_never_overwritten() {
    let dir = owned_temp_dir("arm32-unique-test");
    let p1 = qemu_runner::write_unique_elf_from(&dir, 4242, 0, b"first").unwrap();
    // Simulate a collision at serial 0 under another PID by pre-creating the target path.
    let colliding = dir.join("arm32-difftest-9999-0.elf");
    std::fs::write(&colliding, b"existing").unwrap();
    let p2 = qemu_runner::write_unique_elf_from(&dir, 9999, 0, b"second").unwrap();
    assert_ne!(p1, p2);
    assert_eq!(std::fs::read(&colliding).unwrap(), b"existing");
    assert_eq!(std::fs::read(&p1).unwrap(), b"first");
    assert_eq!(std::fs::read(&p2).unwrap(), b"second");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A directory already at the first candidate name, with a file in it, survives.
#[test]
fn owned_temp_dir_leaves_existing_paths_alone() {
    let parent = owned_temp_dir("arm32-owned-parent");
    let first = parent.join(format!("arm32-owned-test-{}-0", std::process::id()));
    std::fs::create_dir(&first).unwrap();
    std::fs::write(first.join("old"), b"keep").unwrap();
    let dir = owned_temp_dir_in(&parent, "arm32-owned-test");
    assert_ne!(dir, first);
    assert_eq!(std::fs::read(first.join("old")).unwrap(), b"keep");
    std::fs::remove_dir(&dir).unwrap();
    std::fs::remove_file(first.join("old")).unwrap();
    std::fs::remove_dir(&first).unwrap();
    std::fs::remove_dir(parent).unwrap();
}

/// The differential fuzz run, A32: zero disagreements over `ARM32_FUZZ_CASES` blocks (5,000 by default).
#[test]
fn fuzz_a32() {
    let qemu = qemu_runner::qemu_or_skip("fuzz_a32");
    let failures = fuzz::run(false, qemu.as_deref());
    assert!(
        failures.is_empty(),
        "{} of the A32 cases disagree (seed {:#x}); the first ones:\n{}",
        failures.len(),
        fuzz::seed(),
        failures
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// The differential fuzz run, T32.
#[test]
fn fuzz_t32() {
    let qemu = qemu_runner::qemu_or_skip("fuzz_t32");
    let failures = fuzz::run(true, qemu.as_deref());
    assert!(
        failures.is_empty(),
        "{} of the T32 cases disagree (seed {:#x}); the first ones:\n{}",
        failures.len(),
        fuzz::seed(),
        failures
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// The code every corpus program and the first `PIN_FUZZ_CASES` fuzz cases of each instruction set translate to,
/// unoptimized and optimized, pinned with the revision it was taken at (arm32.md §6.2). A change to the code
/// generation changes the hash: bump `XLATE_REVISION`, then pin both again. A change to the corpus or to the fuzzer's
/// generators changes the programs instead, and needs only a new hash. Runs everywhere, as it only translates.
#[test]
fn translation_of_the_corpus_and_the_fuzzer_is_pinned() {
    const PIN_FUZZ_CASES: u64 = 1_000;
    const PIN_SEED: u64 = 0x5EED_A32A_7332;
    const PINNED: (u32, &str) = (
        11,
        "1d354e8da31f7e37f6e720e89cc5e408937f0027644f2354377453bd0e7ed873",
    );
    let mut programs: Vec<(String, Vec<u8>, bool)> = corpus::programs()
        .into_iter()
        .map(|(name, code)| {
            (
                name.to_string(),
                code_bytes(code),
                matches!(code, Code::T32(_)),
            )
        })
        .collect();
    for thumb in [false, true] {
        for i in 0..PIN_FUZZ_CASES {
            programs.push((
                format!("fuzz {thumb} {i}"),
                fuzz::generated_code(thumb, PIN_SEED, i),
                thumb,
            ));
        }
    }
    let interpreted: Vec<String> = corpus::interpreter_programs()
        .into_iter()
        .map(|(name, code)| {
            programs.push((
                name.to_string(),
                code_bytes(code),
                matches!(code, Code::T32(_)),
            ));
            name.to_string()
        })
        .collect();
    let mut all = Vec::new();
    for (name, code, thumb) in &programs {
        let image = Image {
            base: layout::CODE,
            bytes: code,
            text: 0..code.len() as u32,
        };
        let seed = Seed {
            key: layout::CODE | u32::from(*thumb),
            reason: Reason::Entry,
        };
        let modules = [image];
        let d = discover(&modules, &[seed], &DiscoverOptions::default());
        for optimize in [false, true] {
            let c = translate(&modules, &d, &[], &TranslateOptions { optimize })
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            if interpreted.contains(name) {
                // CRC32 and MSR with the x field: their blocks exit to the interpreter (arm32.md §6.3)
                assert!(!c.untranslated.is_empty(), "{name}: every block translated");
                for (key, _) in &c.untranslated {
                    all.extend_from_slice(&key.to_le_bytes());
                }
            } else {
                assert!(c.untranslated.is_empty(), "{name}: {:?}", c.untranslated);
            }
            all.extend_from_slice(&(c.code.len() as u64).to_le_bytes());
            all.extend_from_slice(&c.code);
            for e in &c.entries {
                all.extend_from_slice(&e.to_bytes());
            }
            for r in &c.revmap {
                all.extend_from_slice(&r.to_bytes());
            }
        }
    }
    let hash: String = sha256(&all).iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        (XLATE_REVISION, hash.as_str()),
        PINNED,
        "the translated code changed: bump XLATE_REVISION and pin the new hash"
    );
}
