// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
use std::fs;
#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
use std::path::Path;
#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
use std::process::Command;

macro_rules! skip_without_x86_64_linux {
    ($name:ident) => {
        #[cfg(not(any(
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            ),
            all(target_os = "macos", target_arch = "aarch64")
        )))]
        #[test]
        #[ignore = "desktop-host is only supported on x86_64 or aarch64 Linux or arm64 macOS"]
        fn $name() {}
    };
}

#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_desktop-host")
}

#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
#[test]
#[cfg_attr(
    not(feature = "native-replay"),
    ignore = "requires --features native-replay"
)]
fn failing_run_removes_stale_report_and_exits_nonzero() {
    let dir = std::env::temp_dir().join(format!(
        "desktop-host-exit-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).expect("create test dir");
    let out = dir.join("report.json");
    fs::write(
        &out,
        "{\"stale_marker\":true,\"summary\":{\"passed\":3,\"failed\":0}}\n",
    )
    .expect("write stale report");
    let res = Command::new(binary())
        .args(["--filter", "nothing.here", "--out"])
        .arg(&out)
        .output()
        .expect("run desktop-host");
    let stderr = String::from_utf8_lossy(&res.stderr);
    assert!(!res.status.success(), "unknown filter exited 0: {stderr}");
    let after = fs::read_to_string(&out).unwrap_or_default();
    assert!(
        !after.contains("stale_marker"),
        "old passing report survived a failing run"
    );
    // Without a Vulkan loader the preflight fails first; with one, the filter error is
    // reported, unless the host's default ICD is a hardware driver and is refused first.
    if !stderr.contains("no Vulkan loader") && !stderr.contains("requires a software Vulkan driver")
    {
        assert!(
            stderr.contains("matched no scenario"),
            "expected a clear filter message, got: {stderr}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

skip_without_x86_64_linux!(failing_run_removes_stale_report_and_exits_nonzero);

#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
#[test]
fn empty_or_comma_only_filter_is_a_clear_error() {
    for filter in ["", " , "] {
        let dir = std::env::temp_dir().join(format!(
            "desktop-host-empty-filter-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).expect("create test dir");
        let out = dir.join("report.json");
        let res = Command::new(binary())
            .args(["--filter", filter, "--out"])
            .arg(&out)
            .output()
            .expect("run desktop-host");
        assert_eq!(res.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&res.stderr);
        if filter.trim().is_empty() {
            assert!(stderr.contains("--filter is empty"), "{stderr}");
        } else {
            assert!(stderr.contains("has no scenario ids"), "{stderr}");
        }
        assert!(!out.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}

skip_without_x86_64_linux!(empty_or_comma_only_filter_is_a_clear_error);

#[cfg(all(
    any(
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ),
        all(target_os = "macos", target_arch = "aarch64")
    ),
    not(feature = "native-replay")
))]
#[test]
fn without_native_replay_feature_exits_nonzero_before_running() {
    let dir = std::env::temp_dir().join(format!(
        "desktop-host-feature-off-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).expect("create test dir");
    let out = dir.join("report.json");
    fs::write(&out, "{\"stale_marker\":true}\n").expect("write stale report");
    let res = Command::new(binary())
        .arg("--out")
        .arg(&out)
        .output()
        .expect("run desktop-host");
    let stderr = String::from_utf8_lossy(&res.stderr);
    assert!(
        !res.status.success(),
        "feature-off binary exited 0: {stderr}"
    );
    assert!(
        stderr.contains("native-replay"),
        "feature-off message is not clear: {stderr}"
    );
    assert!(stderr.contains("--features native-replay"), "{stderr}");
    assert!(!out.exists(), "stale report survived a feature-off run");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn assert_baseline_path_refused(cwd: &Path, out: &Path) {
    let res = Command::new(binary())
        .current_dir(cwd)
        .arg("--out")
        .arg(out)
        .output()
        .expect("run desktop-host");
    let stderr = String::from_utf8_lossy(&res.stderr);
    assert_eq!(
        res.status.code(),
        Some(2),
        "--out {} exited {:?}: {stderr}",
        out.display(),
        res.status.code()
    );
    assert!(
        stderr.contains("device baseline path"),
        "--out {} did not name the device baseline path: {stderr}",
        out.display()
    );
}

#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
#[test]
fn refuses_device_baseline_paths_before_removing_or_writing_them() {
    let dir = std::env::temp_dir().join(format!(
        "desktop-host-baseline-guard-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let baselines = dir.join("tests").join("conformance").join("baselines");
    let testlab = dir.join("tests").join("testlab");
    fs::create_dir_all(&baselines).expect("create baselines dir");
    fs::create_dir_all(&testlab).expect("create testlab dir");
    let baseline = baselines.join("qualcommstock.json");
    let baseline_bytes = b"{\"baseline_marker\":true}\n";
    fs::write(&baseline, baseline_bytes).expect("write baseline");
    let testlab_file = testlab.join("qualcommstock.json");
    fs::write(&testlab_file, baseline_bytes).expect("write testlab file");

    // Direct absolute path to an existing baseline file: the old file stays
    // byte-identical because the refusal runs before any remove or write.
    assert_baseline_path_refused(&dir, &baseline);
    assert_eq!(
        fs::read(&baseline).expect("read baseline"),
        baseline_bytes,
        "refusal modified the existing baseline"
    );

    // Direct absolute path to a new file in the baselines directory.
    let new_baseline = baselines.join("llvmpipe.json");
    assert_baseline_path_refused(&dir, &new_baseline);
    assert!(!new_baseline.exists());

    // Relative path from inside the baselines directory.
    assert_baseline_path_refused(&baselines, Path::new("qualcommstock.json"));
    assert_eq!(
        fs::read(&baseline).expect("read baseline"),
        baseline_bytes,
        "relative refusal modified the existing baseline"
    );
    let relative_new = baselines.join("llvmpipe-relative.json");
    assert_baseline_path_refused(&baselines, Path::new("llvmpipe-relative.json"));
    assert!(!relative_new.exists());

    // Relative path from the repository-like root.
    let nested = baselines.join("llvmpipe-nested.json");
    let nested_relative = Path::new("tests")
        .join("conformance")
        .join("baselines")
        .join("llvmpipe-nested.json");
    assert_baseline_path_refused(&dir, &nested_relative);
    assert!(!nested.exists());

    // Symlinked directory that resolves into the baselines directory.
    let symlink_dir = dir.join("bl");
    std::os::unix::fs::symlink(&baselines, &symlink_dir).expect("symlink baselines dir");
    assert_baseline_path_refused(&dir, &symlink_dir.join("qualcommstock.json"));
    assert_eq!(
        fs::read(&baseline).expect("read baseline"),
        baseline_bytes,
        "symlinked-dir refusal modified the existing baseline"
    );
    let via_dir = baselines.join("llvmpipe-via-dir.json");
    assert_baseline_path_refused(&dir, &symlink_dir.join("llvmpipe-via-dir.json"));
    assert!(!via_dir.exists());

    // Symlinked file and dangling symlink into the baselines directory.
    let symlink_file = dir.join("link.json");
    std::os::unix::fs::symlink(&baseline, &symlink_file).expect("symlink baseline file");
    assert_baseline_path_refused(&dir, &symlink_file);
    assert_eq!(
        fs::read(&baseline).expect("read baseline"),
        baseline_bytes,
        "symlinked-file refusal modified the existing baseline"
    );
    let dangling_target = baselines.join("llvmpipe-dangling.json");
    let dangling = dir.join("dangling.json");
    std::os::unix::fs::symlink(&dangling_target, &dangling).expect("dangling symlink");
    assert_baseline_path_refused(&dir, &dangling);
    assert!(!dangling_target.exists());

    // tests/testlab is also a device-report path.
    assert_baseline_path_refused(&dir, &testlab_file);
    assert_eq!(
        fs::read(&testlab_file).expect("read testlab file"),
        baseline_bytes,
        "tests/testlab refusal modified the existing file"
    );
    let testlab_new = testlab.join("llvmpipe.json");
    assert_baseline_path_refused(&dir, &testlab_new);
    assert!(!testlab_new.exists());

    let _ = fs::remove_dir_all(&dir);
}

skip_without_x86_64_linux!(refuses_device_baseline_paths_before_removing_or_writing_them);

#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
#[test]
fn missing_parent_dotdot_symlink_is_refused_and_leaves_baseline_untouched() {
    let dir = std::env::temp_dir().join(format!(
        "desktop-host-baseline-missing-dotdot-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let baselines = dir.join("tests").join("conformance").join("baselines");
    fs::create_dir_all(&baselines).expect("create baselines dir");
    let baseline = baselines.join("qualcommstock.json");
    let baseline_bytes = b"{\"baseline_marker\":true}\n";
    fs::write(&baseline, baseline_bytes).expect("write baseline");
    let link = dir.join("link");
    std::os::unix::fs::symlink(&baselines, &link).expect("symlink baselines dir");

    let out = dir
        .join("missing")
        .join("..")
        .join("link")
        .join("qualcommstock.json");
    assert_baseline_path_refused(&dir, &out);
    assert_eq!(
        fs::read(&baseline).expect("read baseline"),
        baseline_bytes,
        "missing/../link refusal modified the baseline"
    );
    assert!(
        !dir.join("missing").exists(),
        "missing/../link refusal created the missing component"
    );
    let _ = fs::remove_dir_all(&dir);
}

skip_without_x86_64_linux!(missing_parent_dotdot_symlink_is_refused_and_leaves_baseline_untouched);
