// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The budget through its C ABI with the guard's real file: a hang recorded, then drawn in tiles after the next open.

use rt_gpu_hal::budget::{PN_BUDGET_FIRST_TILES, pn_budget_hang, pn_budget_note, pn_budget_tiles};
use rt_gpu_hal::guard::{pn_guard_line, pn_guard_open};
use std::ffi::CString;

fn open(dir: &CString) {
    // SAFETY: NUL-terminated directory or null.
    unsafe {
        pn_guard_open(
            dir.as_ptr(),
            std::ptr::null(),
            0x13b5,
            0x1,
            0x0a00_0000,
            std::ptr::null(),
            true,
        )
    };
}

#[test]
fn a_hang_is_drawn_in_tiles_from_the_next_open() {
    pn_budget_note(1, 0xaa); // closed guard: not noted
    let d = std::env::temp_dir().join(format!("pn-budget-test-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let dir = CString::new(d.to_str().unwrap()).unwrap();
    open(&dir);
    assert_eq!(pn_budget_tiles(0xbb), 0);
    pn_budget_note(41, 0xaa);
    pn_budget_note(42, 0xbb);
    pn_budget_note(43, 0xcc);
    assert!(pn_budget_hang(41));
    // SAFETY: NUL-terminated, valid until this thread's next guard call.
    let line = unsafe { std::ffi::CStr::from_ptr(pn_guard_line()) }
        .to_string_lossy()
        .into_owned();
    assert!(
        line.contains("00000000000000bb") && !line.contains("aa"),
        "{line}"
    );
    assert_eq!(
        pn_budget_tiles(0xbb),
        0,
        "tiles from the next start, not mid-frame"
    );
    open(&dir);
    assert_eq!(pn_budget_tiles(0xbb), PN_BUDGET_FIRST_TILES);
    assert_eq!(pn_budget_tiles(0xcc), 0);
    assert!(!pn_budget_hang(41), "previous device notes must be gone");
    // A loaded key enables the lookup path. A second hang must still affect only
    // the next device, for both the existing shader and a newly implicated one.
    pn_budget_note(66, 0xbb);
    pn_budget_note(66, 0xcc);
    assert!(pn_budget_hang(65));
    assert_eq!(pn_budget_tiles(0xbb), PN_BUDGET_FIRST_TILES);
    assert_eq!(pn_budget_tiles(0xcc), 0);
    open(&dir);
    assert_eq!(pn_budget_tiles(0xbb), 4 * PN_BUDGET_FIRST_TILES);
    assert_eq!(pn_budget_tiles(0xcc), PN_BUDGET_FIRST_TILES);
    let _ = std::fs::remove_dir_all(&d);
}
