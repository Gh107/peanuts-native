// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Keep the headers their own tools check (tools/fsr3_shaders.py) or that carry a notice as the single shader source.
//! Convert their uint32_t arrays at build time, never on the replay thread.
use std::{env, fs, path::PathBuf};

/// The array that opens `source`, as a Rust one.
fn array(source: &str) -> String {
    let (_, body) = source.split_once('{').unwrap();
    let (body, _) = body.split_once('}').unwrap();
    let words: Vec<u32> = body
        .trim()
        .trim_end_matches(',')
        .split(',')
        .map(|word| u32::from_str_radix(word.trim().strip_prefix("0x").unwrap(), 16).unwrap())
        .collect();
    assert_eq!(words[0], 0x07230203);
    format!("&{words:?}")
}

/// The mesh emulation's helper passes (engine/gfx/vk_android/memu/spv.py).
fn helpers() {
    let path = "../../engine/gfx/vk_android/vka_memu_helpers_spv.h";
    println!("cargo:rerun-if-changed={path}");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let source = fs::read_to_string(path).unwrap();
    for (name, file) in [
        ("SPV_MEMU_SETUP", "memu_setup.rs"),
        ("SPV_MEMU_DIST", "memu_dist.rs"),
    ] {
        let (_, from) = source.split_once(name).unwrap();
        fs::write(out.join(file), array(from)).unwrap();
    }
}

fn main() {
    helpers();
    let dir = "../../engine/gfx/vk_android/fsr3";
    println!("cargo:rerun-if-changed={dir}");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for name in [
        "fsr3_accumulate",
        "fsr3_accumulate_sharpen",
        "fsr3_luma_instability",
        "fsr3_luma_pyramid",
        "fsr3_luma_pyramid_nowave",
        "fsr3_prepare_inputs",
        "fsr3_prepare_reactivity",
        "fsr3_rcas",
        "fsr3_shading_change",
        "fsr3_shading_change_pyramid",
        "fsr3_shading_change_pyramid_nowave",
    ] {
        let path = format!("{dir}/{name}.h");
        let source = fs::read_to_string(&path).unwrap();
        fs::write(out.join(format!("{name}.rs")), array(&source)).unwrap();
    }
    let path = "../../engine/gfx/vk_android/gsr2/vka_gsr2_spv.h";
    println!("cargo:rerun-if-changed={path}");
    let source = fs::read_to_string(path).unwrap();
    for name in ["convert", "activate", "upscale"] {
        let (_, from) = source.split_once(&format!("vka_gsr2_{name}[]")).unwrap();
        fs::write(out.join(format!("gsr2_{name}.rs")), array(from)).unwrap();
    }
}
