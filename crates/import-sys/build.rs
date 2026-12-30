// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(import_sys_native)");
    println!("cargo::rerun-if-env-changed=IMPORT_SYS_STUB");
    println!("cargo::rerun-if-env-changed=NX_IMPORTER_RS_LIB");

    let bundled = env::var_os("CARGO_FEATURE_BUNDLED_C").is_some();
    if !bundled {
        // Default: stub mode so android-pack-jni / libpeanuts_pack.so never embeds a
        // duplicate copy of nximport_* symbols colliding with libnximport.so.
        return;
    }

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

    // Do NOT invoke rustc directly on crates/rt-host/src/importer.rs (violates crate layers).
    // Callers enabling `bundled-c` must supply a prebuilt static library via NX_IMPORTER_RS_LIB
    // until those #![no_std] modules move out of rt-host into a shared base crate.
    let rs_lib = env::var_os("NX_IMPORTER_RS_LIB").map(PathBuf::from).unwrap_or_else(|| {
        panic!(
            "import-sys feature `bundled-c` requires NX_IMPORTER_RS_LIB pointing to a prebuilt \
             importer Rust static library (engine/peanuts/import C sources call nx_aes_*, \
             nx_sha256_*, nx_lz4_*, nx_zip_*, nx_flat_*, nx_maps_*, nx_nca_*, nx_ncz_*, \
             nx_resume_*, nx_select_*, nx_verify_* currently housed in crates/rt-host/src/importer.rs)"
        )
    });
    if !rs_lib.is_file() {
        panic!("NX_IMPORTER_RS_LIB does not exist: {}", rs_lib.display());
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("crates/import-sys must live two levels under repo root");
    let import_dir = repo_root.join("engine/peanuts/import");
    let zstd_c = repo_root.join("third_party/zstd/zstddeclib.c");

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
    ] {
        println!("cargo::rerun-if-changed={}", repo_root.join(rel).display());
    }
    println!("cargo::rerun-if-changed={}", rs_lib.display());

    // Compile vendored zstd decoder with hidden visibility and muted warnings.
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

    // Compile engine/peanuts/import C sources with NXIMPORT_API empty and hidden visibility
    // so embedded nximport_* symbols never leak out of any shared library.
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
        .define("NXIMPORT_API", "");
    for obj in &zstd_objs {
        build.object(obj);
    }
    if target_os != "windows" {
        build.flag_if_supported("-fvisibility=hidden");
    }
    build.compile("import_sys_c");

    if let Some(dir) = rs_lib.parent() {
        println!("cargo::rustc-link-search=native={}", dir.display());
    }
    let stem = rs_lib
        .file_stem()
        .and_then(|s| s.to_str())
        .expect("invalid NX_IMPORTER_RS_LIB filename");
    let lib_name = stem.strip_prefix("lib").unwrap_or(stem);
    println!("cargo::rustc-link-lib=static={lib_name}");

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
