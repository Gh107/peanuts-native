// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use nvn_ir_gen::{Ir, SCHEMA_PATH, generate};
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn written_files_match_the_schema() {
    let schema = std::fs::read_to_string(root().join(SCHEMA_PATH)).unwrap();
    for (path, text) in generate(&schema).unwrap() {
        let have = std::fs::read_to_string(root().join(path)).unwrap_or_default();
        assert!(
            have == text,
            "{path} is stale: cargo run --manifest-path crates/Cargo.toml -p nvn-ir-gen"
        );
    }
}

#[test]
fn layouts_follow_the_c_rules() {
    let ir = Ir::parse(&std::fs::read_to_string(root().join(SCHEMA_PATH)).unwrap()).unwrap();
    let p = |n: &str| ir.payloads.iter().find(|p| p.name == n).unwrap();
    // known sizes the capture format pins (crates/rt-nvn/src/capture.rs, its layout text)
    for (n, sz) in [
        ("p_set_rt", 240),
        ("p_draw", 48),
        ("p_draw_idx", 56),
        ("p_copy_b2t", 64),
        ("p_copy_t2t", 104),
        ("p_clear_tex", 72),
        ("p_bind_handles", 280),
        ("p_bind_vbuf", 264),
        ("p_discard", 8),
    ] {
        assert_eq!(p(n).size, sz, "{n}");
    }
    let rt = p("p_set_rt");
    let off = |f: &str| rt.fields.iter().find(|x| x.name == f).unwrap().offset;
    assert_eq!((off("color"), off("depth")), (8, 208));
    // the push-constant data is a flexible array: 8 bytes before it
    assert_eq!(p("p_push_const").size, 8);
}

#[test]
fn records_have_their_shortest_size() {
    let ir = Ir::parse(&std::fs::read_to_string(root().join(SCHEMA_PATH)).unwrap()).unwrap();
    let op = |n: &str| ir.ops.iter().find(|o| o.name == n).unwrap();
    // hle_nvn.c's own sizes: END 8, JUMP / CALL / FENCE_SYNC 16, SIGNAL_EVENT / REPORT_COUNTER 24, COPY_B2B 32, UPDATE_UB 24 + data, BARRIER 16, a short draw stops at ind
    for (n, sz) in [
        ("OP_END", 8),
        ("OP_JUMP", 16),
        ("OP_CALL", 16),
        ("OP_FENCE_SYNC", 16),
        ("OP_SIGNAL_EVENT", 24),
        ("OP_REPORT_COUNTER", 24),
        ("OP_COPY_B2B", 32),
        ("OP_UPDATE_UB", 24),
        ("OP_BARRIER", 16),
        ("OP_DRAW", 32),
        ("OP_BIND_TEX1", 24),
        ("OP_DISCARD", 16),
        ("OP_TILED_CACHE", 16),
        ("OP_BIND_STATE", 16),
    ] {
        assert_eq!(op(n).min_size, sz, "{n}");
    }
    assert_eq!(ir.ops.len(), 60);
}

#[test]
fn bad_schemas_are_refused() {
    let base = "schema_version = 1\n[[payload]]\nname = \"p_a\"\nfields = [\"x: int32_t\"]\n";
    let op = |id: u32, rec: &str| {
        format!(
            "[[op]]\nname = \"OP_A{id}\"\nid = {id}\npayload = \"p_a\"\nrecord = \"{rec}\"\neffects = []\n"
        )
    };
    assert!(Ir::parse(&(base.to_string() + &op(0, "fixed"))).is_ok());
    assert!(
        Ir::parse(&(base.to_string() + &op(1, "fixed")))
            .unwrap_err()
            .contains("out of order")
    );
    assert!(
        Ir::parse(&(base.to_string() + &op(0, "count:y")))
            .unwrap_err()
            .contains("no field")
    );
    assert!(
        Ir::parse(
            &(base.to_string() + &op(0, "fixed")).replace("effects = []", "effects = [\"fast\"]")
        )
        .unwrap_err()
        .contains("unknown effect")
    );
    assert!(
        Ir::parse(&base.replace("int32_t", "int128_t")).is_err()
            || Ir::parse(&(base.replace("int32_t", "int128_t") + &op(0, "fixed"))).is_err()
    );
    assert!(Ir::parse("schema_version = 1\n[[payload]]\nname = \"p_b\"\nfields = [\"d: uint8_t[]\", \"x: int32_t\"]\n").unwrap_err().contains("must be last"));
}
