// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The C ABI answers like the plan and safely on null pointers, and the checked-in header matches cbindgen.

use core::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Command;

use rt_texture::format::vk;
use rt_texture::*;

unsafe extern "C" fn all(_: *mut c_void, _: i32) -> u32 {
    u32::MAX
}

unsafe extern "C" fn count(ctx: *mut c_void, _: i32) -> u32 {
    unsafe { *(ctx as *mut u32) += 1 };
    0
}

#[test]
fn the_abi_answers_like_the_plan() {
    let mut p = PnFormatPlan {
        vk: 7,
        ..Default::default()
    };
    assert!(unsafe { pn_tex_format_plan(0x4E, false, Some(all), core::ptr::null_mut(), &mut p) });
    assert_eq!(p, plan(0x4E, false, |_| u32::MAX).unwrap());
    let mut n = 0u32;
    assert!(!unsafe {
        pn_tex_format_plan(
            0x25,
            false,
            Some(count),
            (&mut n as *mut u32).cast(),
            &mut p,
        )
    });
    assert_eq!(
        (p.vk, p.bpb),
        (vk::R8G8B8A8_UNORM, 0),
        "no plan: the format the device cannot use, nothing else"
    );
    assert!(n > 0);
    assert!(!unsafe { pn_tex_format_plan(0x25, false, None, core::ptr::null_mut(), &mut p) });
    assert_eq!(p, PnFormatPlan::default());
    assert!(!unsafe {
        pn_tex_format_plan(
            0x25,
            false,
            Some(all),
            core::ptr::null_mut(),
            core::ptr::null_mut(),
        )
    });
}

#[test]
fn the_plan_has_the_c_layout() {
    assert_eq!(core::mem::size_of::<PnFormatPlan>(), 16);
    assert_eq!(core::mem::offset_of!(PnFormatPlan, kind), 8);
    assert_eq!(core::mem::offset_of!(PnFormatPlan, decode), 13);
}

fn find_cbindgen() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("CBINDGEN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let exe = if cfg!(windows) {
        "cbindgen.exe"
    } else {
        "cbindgen"
    };
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(exe);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    for home_var in ["CARGO_HOME", "USERPROFILE", "HOME"] {
        if let Ok(base) = std::env::var(home_var) {
            let cand = if home_var == "CARGO_HOME" {
                Path::new(&base).join("bin").join(exe)
            } else {
                Path::new(&base).join(".cargo").join("bin").join(exe)
            };
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

#[test]
fn checked_in_header_matches_cbindgen() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = crate_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("crates/rt-texture lives two levels below the repo root");
    let header_path = repo_root
        .join("engine")
        .join("include")
        .join("pn_texture.h");
    assert!(
        header_path.is_file(),
        "missing checked-in header at {}",
        header_path.display()
    );
    let Some(cbindgen_bin) = find_cbindgen() else {
        if std::env::var("CI").is_ok() {
            panic!("cbindgen binary must be installed in CI to verify header parity");
        }
        eprintln!("skipping checked_in_header_matches_cbindgen: cbindgen not found locally");
        return;
    };
    let output = Command::new(cbindgen_bin)
        .arg("--config")
        .arg(crate_dir.join("cbindgen.toml"))
        .arg("--crate")
        .arg("rt-texture")
        .arg(crate_dir)
        .output()
        .expect("run cbindgen");
    assert!(
        output.status.success(),
        "cbindgen failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let fresh = String::from_utf8(output.stdout).expect("cbindgen output is UTF-8");
    let checked_in = std::fs::read_to_string(&header_path).expect("read the checked-in header");
    assert_eq!(
        fresh.replace("\r\n", "\n"),
        checked_in.replace("\r\n", "\n"),
        "engine/include/pn_texture.h is stale: regenerate it with cbindgen"
    );
}

#[derive(Default)]
struct HotCbState {
    reprots: u32,
    uploads: Vec<(usize, usize, bool)>,
}

unsafe extern "C" fn test_hot_upload(
    ctx: *mut c_void,
    lo: usize,
    hi: usize,
    reprotect: bool,
) -> bool {
    let st = unsafe { &mut *(ctx as *mut HotCbState) };
    if lo == 0 && hi == 0 && reprotect {
        st.reprots += 1;
        return true;
    }
    st.uploads.push((lo, hi, reprotect));
    true
}

#[test]
fn hot_tbuf_ffi_lifecycle() {
    let serial = 777_001u64;
    pn_tex_hot_remove(serial);
    let mut buf = vec![0x11u8; 12 * 1024];
    let mut st = HotCbState::default();

    unsafe {
        assert_ne!(pn_tex_hash_bytes(buf.as_ptr(), buf.len()), 0);
        // Opt-in disabled (env_val = 0) never promotes.
        for f in 1..=5 {
            assert!(!pn_tex_hot_try_promote(
                serial,
                buf.as_ptr(),
                buf.len(),
                f,
                0.0,
                0xA, // NVN_TEXTURE_TARGET_BUFFER
                0,
                1,
                1,
                1,
                0,
                true,
            ));
        }
        // Reject cubemap (target = 0x8) and sparse/bogus flags (0x20, 0x800) against literal nvn.h values.
        for &(bad_serial, bad_target, bad_flags) in &[
            (777_002u64, 0x8u32, 0u32),     // NVN_TEXTURE_TARGET_CUBEMAP
            (777_003u64, 0x1u32, 0x20u32),  // 2D + NVN_TEXTURE_FLAGS_SPARSE
            (777_004u64, 0x1u32, 0x800u32), // 2D + undefined flag bit
        ] {
            for f in 1..=5 {
                assert!(!pn_tex_hot_try_promote(
                    bad_serial,
                    buf.as_ptr(),
                    buf.len(),
                    f,
                    1.0,
                    bad_target,
                    bad_flags,
                    1,
                    1,
                    1,
                    0,
                    true,
                ));
            }
        }
        // Accept literal NVN_TEXTURE_FLAGS_LINEAR (0x10) and NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET (0x40).
        for &(lin_serial, lin_flags) in &[(777_005u64, 0x10u32), (777_006u64, 0x40u32)] {
            for f in 1..=3 {
                assert!(!pn_tex_hot_try_promote(
                    lin_serial,
                    buf.as_ptr(),
                    buf.len(),
                    f,
                    1.0,
                    0x1, // NVN_TEXTURE_TARGET_2D
                    lin_flags,
                    1,
                    1,
                    1,
                    0,
                    true,
                ));
            }
            assert!(pn_tex_hot_try_promote(
                lin_serial,
                buf.as_ptr(),
                buf.len(),
                4,
                1.0,
                0x1,
                lin_flags,
                1,
                1,
                1,
                0,
                true,
            ));
            assert!(pn_tex_hot_remove(lin_serial));
        }
        // Enabled (env_val = 1.0 -> 8 MiB cap) promotes real NVN_TEXTURE_TARGET_BUFFER (0xA) on 4th consecutive frame.
        for f in 10..=12 {
            assert!(!pn_tex_hot_try_promote(
                serial,
                buf.as_ptr(),
                buf.len(),
                f,
                1.0,
                0xA,
                0,
                1,
                1,
                1,
                0,
                true,
            ));
        }
        assert!(pn_tex_hot_try_promote(
            serial,
            buf.as_ptr(),
            buf.len(),
            13,
            1.0,
            0xA,
            0,
            1,
            1,
            1,
            0,
            true,
        ));
        assert!(pn_tex_hot_active_count() >= 1);

        // Mutating page 1 triggers an unprotected upload covering that page.
        buf[5000] = 0x22;
        assert!(pn_tex_hot_prepare(
            serial,
            buf.as_ptr(),
            buf.len(),
            14,
            1.0,
            0xA,
            0,
            1,
            1,
            1,
            0,
            true,
            false,
            Some(test_hot_upload),
            &mut st as *mut HotCbState as *mut c_void,
        ));
        assert_eq!(st.uploads.len(), 1);
        assert!(!st.uploads[0].2);
        assert!(st.uploads[0].0 <= 5000 && st.uploads[0].1 > 5000);

        // Unchanged for HOT_DEMOTE_IDLE_FRAMES demotes and re-arms PROT_READ.
        for f in 15..=(15 + HOT_DEMOTE_IDLE_FRAMES as u64) {
            let _ = pn_tex_hot_prepare(
                serial,
                buf.as_ptr(),
                buf.len(),
                f,
                1.0,
                0xA,
                0,
                1,
                1,
                1,
                0,
                true,
                false,
                Some(test_hot_upload),
                &mut st as *mut HotCbState as *mut c_void,
            );
        }
        assert_eq!(st.reprots, 1);
        assert!(!pn_tex_hot_remove(serial));
    }
}

unsafe extern "C" fn all_written(_ctx: *mut c_void, _pa0: usize, _k: u32) -> bool {
    true
}

#[test]
fn same_scan_and_fill_roundtrip() {
    let mut buf = vec![0x5au8; 12 * 1024];
    let np = pn_tex_page_count(buf.as_ptr(), buf.len());
    assert!(np >= 3);
    let mut hashes = vec![0u64; np as usize];
    unsafe {
        // Mismatched page count is ignored safely (matching pn_tex_same_scan).
        pn_tex_same_fill(
            buf.as_ptr(),
            buf.len(),
            0,
            buf.len(),
            hashes.as_mut_ptr(),
            np - 1,
        );
        assert!(hashes.iter().all(|&h| h == 0));

        pn_tex_same_fill(
            buf.as_ptr(),
            buf.len(),
            0,
            buf.len(),
            hashes.as_mut_ptr(),
            np,
        );
        let (mut lo, mut hi) = (0usize, buf.len());
        assert!(pn_tex_same_scan(
            buf.as_ptr(),
            buf.len(),
            hashes.as_ptr(),
            np,
            Some(all_written),
            core::ptr::null_mut(),
            &mut lo,
            &mut hi,
        ));
        buf[5000] = 0xa5;
        assert!(!pn_tex_same_scan(
            buf.as_ptr(),
            buf.len(),
            hashes.as_ptr(),
            np,
            Some(all_written),
            core::ptr::null_mut(),
            &mut lo,
            &mut hi,
        ));
        assert!(lo <= 5000 && hi > 5000);
    }
}
