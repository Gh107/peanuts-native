// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! nvn-ir-gen [--check] [<repository root>]: writes the command IR's C header and Rust types from engine/gfx/nvn/ir/ops.toml.
//! --check writes nothing and fails when a written file differs from what the schema gives.

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let check = args.iter().any(|a| a == "--check");
    let root = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."));
    let schema = match std::fs::read_to_string(root.join(nvn_ir_gen::SCHEMA_PATH)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("nvn-ir-gen: {}: {e}", nvn_ir_gen::SCHEMA_PATH);
            return ExitCode::from(2);
        }
    };
    let files = match nvn_ir_gen::generate(&schema) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("nvn-ir-gen: {e}");
            return ExitCode::from(2);
        }
    };
    let mut stale = 0;
    for (path, text) in files {
        let p = root.join(path);
        if std::fs::read_to_string(&p).ok().as_deref() == Some(text.as_str()) {
            continue;
        }
        if check {
            eprintln!(
                "nvn-ir-gen: {path} is not what {} gives: run the generator",
                nvn_ir_gen::SCHEMA_PATH
            );
            stale += 1;
        } else if let Err(e) = std::fs::write(&p, text) {
            eprintln!("nvn-ir-gen: {path}: {e}");
            return ExitCode::from(2);
        } else {
            println!("wrote {path}");
        }
    }
    if stale > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
