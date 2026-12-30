// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(import_sys_native)");
    println!("cargo::rerun-if-env-changed=IMPORT_SYS_STUB");

    let target = env::var("TARGET").unwrap_or_default();
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let force_stub = env::var("IMPORT_SYS_STUB")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);

    // engine/peanuts/import/CMakeLists.txt: MSVC is not supported because the C sources
    // unconditionally include <pthread.h>, <unistd.h>, and <zlib.h>.
    if force_stub || (target_os == "windows" && target_env == "msvc") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("crates/import-sys must live two levels under repo root");
    let import_dir = repo_root.join("engine/peanuts/import");
    let zstd_c = repo_root.join("third_party/zstd/zstddeclib.c");
    let rs_root = repo_root.join("crates/rt-host/src/importer.rs");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));

    for rel in [
        "engine/peanuts/import/nximport.h",
        "engine/peanuts/import/nx_compat.h",
        "engine/peanuts/import/nx_crypto.h",
        "engine/peanuts/import/nx_internal.h",
        "engine/peanuts/import/nx_zip.h",
        "engine/peanuts/import/nx_nca.c",
        "engine/peanuts/import/nx_icon.c",
        "engine/peanuts/import/nx_direct.c",
        "engine/peanuts/import/nximport.c",
        "third_party/zstd/zstddeclib.c",
        "crates/rt-host/src/importer.rs",
    ] {
        println!("cargo::rerun-if-changed={}", repo_root.join(rel).display());
    }
    for rel in [
        "crates/rt-host/src/nx_aes.rs",
        "crates/rt-host/src/nx_lz4.rs",
        "crates/rt-host/src/nx_sha256.rs",
        "crates/rt-host/src/nx_select.rs",
        "crates/rt-host/src/nx_verify.rs",
        "crates/rt-host/src/nx_zip.rs",
        "crates/rt-host/src/nx_flat.rs",
        "crates/rt-host/src/nx_maps.rs",
        "crates/rt-host/src/nx_nca.rs",
        "crates/rt-host/src/nx_ncz.rs",
        "crates/rt-host/src/nx_resume.rs",
        "crates/archives/src/aes_raw.rs",
        "crates/archives/src/lz4_raw.rs",
        "crates/archives/src/nx/selection_raw.rs",
        "crates/archives/src/nx/flat_raw.rs",
        "crates/archives/src/nx/table_raw.rs",
        "crates/archives/src/nx/maps_raw.rs",
    ] {
        println!("cargo::rerun-if-changed={}", repo_root.join(rel).display());
    }

    // Compile the #![no_std] importer Rust helper object matching engine/peanuts/import/CMakeLists.txt.
    let rs_obj = out_dir.join("importer_rs.o");
    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let mut cmd = Command::new(&rustc);
    cmd.arg("--edition")
        .arg("2024")
        .arg("--crate-type")
        .arg("lib")
        .arg("--emit=obj")
        .arg("-C")
        .arg("panic=abort")
        .arg("-O");
    let host = env::var("HOST").unwrap_or_default();
    if !target.is_empty() && target != host {
        cmd.arg("--target").arg(&target);
    }
    cmd.arg(&rs_root)
        .arg("-o")
        .arg(&rs_obj)
        .current_dir(repo_root.join("crates"));
    let status = cmd
        .status()
        .unwrap_or_else(|e| panic!("failed to invoke rustc for importer.rs: {e}"));
    assert!(status.success(), "rustc failed compiling {}", rs_root.display());

    // Compile vendored zstd decoder separately so its symbols stay hidden and warnings are muted.
    let mut zstd_build = cc::Build::new();
    zstd_build
        .file(&zstd_c)
        .std("c11")
        .opt_level(2)
        .warnings(false)
        .define("ZSTDLIB_VISIBLE", "")
        .define("ZSTDERRORLIB_VISIBLE", "");
    if target_os != "windows" {
        zstd_build.flag_if_supported("-fvisibility=hidden");
    }
    let zstd_objs = zstd_build.compile_intermediates();

    // Compile engine/peanuts/import C sources + bundle importer_rs.o and zstd object(s) in one archive.
    let mut build = cc::Build::new();
    build
        .include(&import_dir)
        .file(import_dir.join("nx_nca.c"))
        .file(import_dir.join("nx_icon.c"))
        .file(import_dir.join("nx_direct.c"))
        .file(import_dir.join("nximport.c"))
        .std("c11")
        .opt_level(2)
        .warnings(false)
        .object(&rs_obj);
    for obj in &zstd_objs {
        build.object(obj);
    }
    if target_os != "windows" {
        build.flag_if_supported("-fvisibility=hidden");
    }
    build.compile("import_sys_c");

    println!("cargo::rustc-link-lib=z");
    if target_os == "android" {
        println!("cargo::rustc-link-lib=log");
    } else if target_os == "linux" {
        println!("cargo::rustc-link-lib=pthread");
        println!("cargo::rustc-link-lib=dl");
    } else if target_os == "macos" || target_os == "windows" {
        println!("cargo::rustc-link-lib=pthread");
    }

    println!("cargo::rustc-cfg=import_sys_native");
}
