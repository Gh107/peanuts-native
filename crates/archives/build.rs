// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"),
    );
    let zstd_src = manifest_dir.join("../../third_party/zstd/zstd.c");
    println!("cargo:rerun-if-changed=../../third_party/zstd/zstd.c");

    let mut build = cc::Build::new();
    build
        .file(&zstd_src)
        .warnings(false)
        .define("ZSTDLIB_VISIBILITY", Some(""))
        .define("ZSTDERRORLIB_VISIBILITY", Some(""))
        .define("ZDICTLIB_VISIBILITY", Some(""))
        .flag_if_supported("-fvisibility=hidden");
    build.compile("zstd");

    // the importer's icon (src/import/icon.rs): stb's two headers are C files of their own when these names are set
    for (file, define) in [
        ("stb_image.h", "STB_IMAGE_IMPLEMENTATION"),
        ("stb_image_write.h", "STB_IMAGE_WRITE_IMPLEMENTATION"),
    ] {
        let path = manifest_dir.join("../../third_party/stb").join(file);
        println!("cargo:rerun-if-changed=../../third_party/stb/{file}");
        let mut build = cc::Build::new();
        let as_c = if build.get_compiler().is_like_msvc() {
            "/TC"
        } else {
            "-xc"
        };
        build
            .file(&path)
            .flag(as_c)
            .define(define, None)
            .define("STBI_ONLY_JPEG", None)
            .define("STBI_NO_STDIO", None)
            .warnings(false)
            .flag_if_supported("-w")
            .flag_if_supported("-fvisibility=hidden")
            .compile(file.trim_end_matches(".h"));
    }
}
