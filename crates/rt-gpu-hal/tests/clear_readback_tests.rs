// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use rt_gpu_hal::{check_clear_readback, pn_gfx_clear_readback_check, rgba8_max_diff};

#[test]
fn rgba8_max_diff_compares_each_channel() {
    assert_eq!(rgba8_max_diff(0x0000_00FF, 0x0000_00FF), 0);
    assert_eq!(rgba8_max_diff(0x0000_00FF, 0x0000_00FE), 1);
    assert_eq!(rgba8_max_diff(0xFFFF_FFFF, 0x0000_0000), 255);
    assert_eq!(rgba8_max_diff(0xFF00_0000, 0xFE01_0101), 1);
    assert_eq!(rgba8_max_diff(0x8000_0000, 0x0000_0000), 128);
}

#[test]
fn check_clear_readback_enforces_tolerance_inclusively() {
    let (full, scissor, ok) =
        check_clear_readback(0x0000_00FF, 0xFFFF_FFFF, 0x0000_00FF, 0xFFFF_FFFF, 1);
    assert_eq!((full, scissor, ok), (0, 0, true));

    let (full, scissor, ok) =
        check_clear_readback(0x0000_00FE, 0xFFFF_FFFE, 0x0000_00FF, 0xFFFF_FFFF, 1);
    assert_eq!((full, scissor, ok), (1, 1, true));

    let (full, scissor, ok) =
        check_clear_readback(0x0000_00FD, 0xFFFF_FFFE, 0x0000_00FF, 0xFFFF_FFFF, 1);
    assert_eq!((full, scissor, ok), (2, 1, false));

    let (_, _, ok) = check_clear_readback(0x0000_00FF, 0xFFFF_FFFF, 0x0000_00FF, 0xFFFF_FFFF, -1);
    assert!(!ok);
}

#[test]
fn ffi_reports_differences_and_tolerance() {
    let mut full = -1;
    let mut scissor = -1;
    let ok = unsafe {
        pn_gfx_clear_readback_check(
            0x0000_00FF,
            0xFFFF_FFFF,
            0x0000_00FF,
            0xFFFF_FFFF,
            1,
            &mut full,
            &mut scissor,
        )
    };
    assert!(ok);
    assert_eq!((full, scissor), (0, 0));

    let ok = unsafe {
        pn_gfx_clear_readback_check(
            0x0000_0000,
            0xFFFF_FF00,
            0x0000_00FF,
            0xFFFF_FFFF,
            1,
            &mut full,
            &mut scissor,
        )
    };
    assert!(!ok);
    assert_eq!((full, scissor), (255, 255));

    assert!(unsafe {
        pn_gfx_clear_readback_check(
            0x0000_00FF,
            0xFFFF_FFFF,
            0x0000_00FF,
            0xFFFF_FFFF,
            1,
            core::ptr::null_mut(),
            core::ptr::null_mut(),
        )
    });
}
