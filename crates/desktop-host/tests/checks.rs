// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The replay's own checks and diagnostics (`rt-vk-backend` `diag/host`) on a software driver, one process each: the replay and
//! its switches are read once.
#![cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-replay"))]

use std::ffi::{c_int, c_void};
use std::path::Path;
use std::process::Command;
use std::ptr::null_mut;

const ICD: &str = "/usr/share/vulkan/icd.d/lvp_icd.json";

unsafe extern "C" {
    fn nxhost_vk_selftest(window: *mut c_void, frames: c_int) -> c_int;
}

/// What a process of its own says and whether it ended well; `None` where there is no software driver.
fn run(mut command: Command, env: &[(&str, &str)]) -> Option<(bool, String)> {
    if std::env::var_os("VK_ICD_FILENAMES").is_none() {
        if !Path::new(ICD).is_file() {
            eprintln!("skipped: no lavapipe ({ICD})");
            return None;
        }
        command.env("VK_ICD_FILENAMES", ICD);
    }
    let home =
        std::env::temp_dir().join(format!("desktop-checks-{}-{:p}", std::process::id(), &env));
    std::fs::create_dir_all(&home).unwrap();
    command.env("HOME", &home).envs(env.iter().copied());
    let out = command.output().unwrap();
    std::fs::remove_dir_all(&home).unwrap();
    let said = [out.stdout, out.stderr].map(|s| String::from_utf8_lossy(&s).into_owned());
    Some((out.status.success(), said.concat()))
}

/// The test `name` below, which is left out of a plain run.
fn alone(name: &str, env: &[(&str, &str)]) -> Option<(bool, String)> {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--ignored", "--exact", "--nocapture", name]);
    run(command, env)
}

fn conformance(filter: &str, env: &[(&str, &str)]) -> Option<(bool, String)> {
    let report = std::env::temp_dir().join(format!(
        "desktop-checks-{}-{filter}json",
        std::process::id()
    ));
    let mut command = Command::new(env!("CARGO_BIN_EXE_desktop-host"));
    command
        .args(["--direct", "--filter", filter, "--out"])
        .arg(&report);
    let said = run(command, env);
    let _ = std::fs::remove_file(report);
    said
}

#[test]
#[ignore = "run by the_selftest_passes"]
fn selftest() {
    desktop_host::init_runtime();
    desktop_host::keep_rt_symbols();
    // SAFETY: no window.
    assert_eq!(unsafe { nxhost_vk_selftest(null_mut(), 3) }, 0);
}

#[test]
fn the_selftest_passes() {
    let Some((ok, said)) = alone("selftest", &[]) else {
        return;
    };
    assert!(ok, "{said}");
    for line in [
        "selftest: frame failures (window, checker, filter, scissor): 0, draws 1, dispatches 1",
        "selftest: DrawTexture failures (mip, samples, scale, condition): 0",
        "selftest: streamed mip: fine aaaaaaaa, copied 55555555, guest copy 55: passed",
        "selftest: 3 frames presented to no window (dropped); 2 graphics + 1 compute pipelines",
    ] {
        assert!(said.contains(line), "{line}: {said}");
    }
}

#[test]
fn the_nan_scan_counts_a_passs_texels() {
    let Some((ok, said)) = conformance("rg.", &[("DM_VK_NANSCAN", "1,big=0.3")]) else {
        return;
    };
    assert!(ok, "{said}");
    let line = "NaN scan: frame 0 pass 0: 0 NaN + 65536 infinite texels in serial";
    assert!(said.contains(line), "{said}");
    let stats = [("DM_VK_TEX_STATS", "5e1f7e5700000002")];
    let Some((ok, said)) = conformance("tex.rgba", &stats) else {
        return;
    };
    let line = "4096 texels; above 1/1024 x 50.0% y 50.0% z 50.0% w 50.0%; max x 1 y 1 z 1 w 1";
    assert!(ok && said.contains(line), "{said}");
}
