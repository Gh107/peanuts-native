// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"),
    );
    let zstd_src = manifest_dir.join("../../third_party/zstd/zstddeclib.c");
    println!("cargo:rerun-if-changed=../../third_party/zstd/zstddeclib.c");

    let mut build = cc::Build::new();
    build
        .file(&zstd_src)
        .warnings(false)
        .define("ZSTDLIB_VISIBILITY", Some(""))
        .define("ZSTDERRORLIB_VISIBILITY", Some(""))
        .flag_if_supported("-fvisibility=hidden");
    build.compile("zstddec");
}
