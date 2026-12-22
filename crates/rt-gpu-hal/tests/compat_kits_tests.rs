// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `pn_compat_load_kits`: the launcher's `DM_COMPAT_KITS` (the signed kits' fix tables, the game's kit first) into the fix table. Its own
//! test binary: the fix table is one state per process.

use std::ffi::{CStr, CString, c_char};

use rt_gpu_hal::{pn_compat_line, pn_compat_load_kits};

const SAMPLE: &str = include_str!("../../../tests/fixtures/compat/sample/compat.tsv");

fn lines() -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = vec![0 as c_char; 512];
    // SAFETY: `buf` writable for its length; written NUL-terminated when the count is above 0.
    while unsafe { pn_compat_line(buf.as_mut_ptr(), buf.len()) } > 0 {
        out.push(
            unsafe { CStr::from_ptr(buf.as_ptr()) }
                .to_string_lossy()
                .into_owned(),
        );
    }
    out
}

#[test]
fn kits_named_by_the_launcher_are_loaded_in_order() {
    let dir = std::env::temp_dir().join(format!("pn-compat-kits-{}", std::process::id()));
    let game = dir.join("game").join("compat");
    std::fs::create_dir_all(&game).unwrap();
    std::fs::write(game.join("compat.tsv"), SAMPLE).unwrap();
    let missing = dir.join("fixes").join("compat");
    let spec = format!(
        "peanuts/0100000000010000@1.0.0={};no-folder;fixes@2026.12.18={}",
        game.display(),
        missing.display()
    );
    let spec = CString::new(spec).unwrap();
    // SAFETY: NUL-terminated, and null is allowed.
    let kept = unsafe { pn_compat_load_kits(spec.as_ptr()) };
    assert_eq!(kept, 7, "the game kit's seven sample rows");
    assert_eq!(unsafe { pn_compat_load_kits(std::ptr::null()) }, 0);
    let got = lines();
    assert!(
        got.iter().any(
            |l| l == "compat: DM_COMPAT_KITS entry 'no-folder' is not <from>=<folder>; skipped"
        ),
        "{got:?}"
    );
    assert!(
        got.iter()
            .any(|l| l.starts_with("compat fixes@2026.12.18: ")
                && l.ends_with("compat.tsv cannot be read; skipped")),
        "{got:?}"
    );
    // a second start's tables are the same kits: loaded once
    assert_eq!(unsafe { pn_compat_load_kits(spec.as_ptr()) }, 0);
    assert!(
        lines()
            .iter()
            .any(|l| l == "compat peanuts/0100000000010000@1.0.0: already loaded; skipped")
    );
    let _ = std::fs::remove_dir_all(&dir);
}
