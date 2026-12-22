// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Cross-checks `engine/gfx/nvn/nvn_capture.c` (`cap_rec_fields`) against the command IR schema
//! (`engine/gfx/nvn/ir/ops.toml`) and generated `PTR_FIELDS` table in `crates/rt-ir/src/gen.rs`.
//!
//! Catches drift whenever a record op is added, removed, or has a host-pointer field added, moved,
//! or changed without updating `cap_rec_fields()`.

use nvn_ir_gen::{Ir, RUST_OUT, SCHEMA_PATH};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

const CAPTURE_C_PATH: &str = "engine/gfx/nvn/nvn_capture.c";

/// Event-word fields (`volatile uint32_t *`, `kind = "ptr"` in `ops.toml`) are relocated via
/// `ops->addr(..., 4, ...)` in `cap_rec_fields()` because they refer to 4-byte guest-accessible
/// words rather than host object structs.
const EVENT_WORD_OPS: &[&str] = &["OP_SIGNAL_EVENT", "OP_WAIT_EVENT"];

/// Control-flow ops whose segment handle/target is relocated via `ops->obj(ctx, CAP_K_SEG, ...)`
/// in `cap_rec_fields()` even though `ops.toml` types those fields as `uint64_t` (not `kind = "ptr"`).
const SEG_OBJ_OPS: &[&str] = &["OP_JUMP", "OP_CALL"];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// One `case OP_FOO:` arm parsed from `cap_rec_fields()`.
#[derive(Debug, Default)]
struct CapArm {
    obj_calls: Vec<(String, u32)>, // (CAP_K_*, byte offset)
    addr_calls: Vec<u32>,          // byte offsets
}

/// Parses `cap_rec_fields()` from `nvn_capture.c` into `op_name -> CapArm`.
fn parse_cap_rec_fields(src: &str, ir: &Ir) -> BTreeMap<String, CapArm> {
    let (_, after_fn) = src
        .split_once("int cap_rec_fields(")
        .expect("cap_rec_fields definition not found");
    let (_, after_switch) = after_fn
        .split_once("switch (op) {")
        .expect("switch (op) not found in cap_rec_fields");
    // Find matching closing brace of switch (op) { ... }.
    let mut depth = 1usize;
    let mut end_idx = 0usize;
    for (i, b) in after_switch.bytes().enumerate() {
        match b {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    end_idx = i;
                    break;
                }
            }
            _ => {}
        }
    }
    assert!(depth == 0, "unbalanced braces in cap_rec_fields switch");
    let body = &after_switch[..end_idx];

    // Map payload name -> (field name -> offset) for resolving `offsetof(payload, field)`.
    let mut offsets: BTreeMap<&str, BTreeMap<&str, u32>> = BTreeMap::new();
    for p in &ir.payloads {
        let m = offsets.entry(p.name.as_str()).or_default();
        for f in &p.fields {
            m.insert(f.name.as_str(), f.offset);
        }
    }

    // Split into case groups: consecutive `case OP_X:` labels share the statements until the next
    // `case OP_` line that starts a new group.
    let mut arms: BTreeMap<String, CapArm> = BTreeMap::new();
    let mut cur_ops: Vec<String> = Vec::new();
    let mut cur_stmt = String::new();

    let flush = |ops: &mut Vec<String>, stmt: &mut String, out: &mut BTreeMap<String, CapArm>| {
        if ops.is_empty() {
            return;
        }
        let parsed = parse_arm_calls(stmt, &offsets);
        for op in ops.drain(..) {
            assert!(
                !out.contains_key(&op),
                "duplicate case {op} in cap_rec_fields"
            );
            out.insert(
                op,
                CapArm {
                    obj_calls: parsed.obj_calls.clone(),
                    addr_calls: parsed.addr_calls.clone(),
                },
            );
        }
        stmt.clear();
    };

    for raw_line in body.lines() {
        let line = raw_line.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut rest = line;
        let mut saw_case = false;
        while let Some(after_case) = rest.strip_prefix("case ") {
            let (name, tail) = after_case
                .split_once(':')
                .expect("case label missing colon");
            let name = name.trim();
            assert!(name.starts_with("OP_"), "unexpected case label `{name}`");
            // If we already collected statements for the previous group, flush them first.
            if !cur_stmt.is_empty() {
                flush(&mut cur_ops, &mut cur_stmt, &mut arms);
            }
            cur_ops.push(name.to_string());
            rest = tail.trim();
            saw_case = true;
        }
        if !rest.is_empty() {
            cur_stmt.push_str(rest);
            cur_stmt.push(' ');
        } else if !saw_case {
            continue;
        }
    }
    flush(&mut cur_ops, &mut cur_stmt, &mut arms);
    arms
}

/// Splits `s` on commas at parenthesis depth 0 (so `F(offsetof(T, f))` stays intact).
fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => {
                if depth == 0 {
                    out.push(s[start..i].trim());
                    return out;
                }
                depth -= 1;
            }
            b',' if depth == 0 => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < s.len() {
        out.push(s[start..].trim());
    }
    out
}

fn parse_arm_calls(stmt: &str, offsets: &BTreeMap<&str, BTreeMap<&str, u32>>) -> CapArm {
    let mut arm = CapArm::default();

    // Parse all `ops->obj(ctx, CAP_K_..., F(<expr>), ...)` calls.
    let mut s = stmt;
    while let Some(pos) = s.find("ops->obj(") {
        let args = &s[pos + "ops->obj(".len()..];
        let parts = split_top_level_commas(args);
        assert!(parts.len() >= 3, "ops->obj missing args in `{args}`");
        let kind = parts[1];
        let f_expr = parts[2];
        let off = parse_f_offset(f_expr, offsets);
        arm.obj_calls.push((kind.to_string(), off));
        s = &s[pos + "ops->obj(".len()..];
    }

    // Parse all `ops->addr(ctx, F(<expr>), ...)` calls.
    let mut s = stmt;
    while let Some(pos) = s.find("ops->addr(") {
        let args = &s[pos + "ops->addr(".len()..];
        let parts = split_top_level_commas(args);
        assert!(parts.len() >= 2, "ops->addr missing args in `{args}`");
        let f_expr = parts[1];
        let off = if f_expr == "F(o)" {
            let (_, after_o) = stmt
                .split_once("size_t o = ")
                .unwrap_or_else(|| panic!("F(o) used without `size_t o = ...` in `{stmt}`"));
            let expr = after_o.split(';').next().unwrap().trim();
            parse_f_offset(&format!("F({expr})"), offsets)
        } else {
            parse_f_offset(f_expr, offsets)
        };
        arm.addr_calls.push(off);
        s = &s[pos + "ops->addr(".len()..];
    }

    arm
}

/// Extracts the base byte offset from `F(<literal>)` or `F(offsetof(payload, field)[ + ...])`.
fn parse_f_offset(expr: &str, offsets: &BTreeMap<&str, BTreeMap<&str, u32>>) -> u32 {
    let inner = expr
        .strip_prefix("F(")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or_else(|| panic!("expected F(...), got `{expr}`"))
        .trim();
    if let Ok(n) = inner.parse::<u32>() {
        return n;
    }
    if let Some(after) = inner.strip_prefix("offsetof(") {
        let inside = after
            .split_once(')')
            .unwrap_or_else(|| panic!("unclosed offsetof in `{expr}`"))
            .0;
        let (st, fld) = inside
            .split_once(',')
            .unwrap_or_else(|| panic!("malformed offsetof in `{expr}`"));
        let st = st.trim();
        let fld = fld.trim();
        return *offsets
            .get(st)
            .unwrap_or_else(|| panic!("unknown payload `{st}` in `{expr}`"))
            .get(fld)
            .unwrap_or_else(|| panic!("unknown field `{st}.{fld}` in `{expr}`"));
    }
    panic!("cannot parse offset expression `{expr}`");
}

/// Parses `PTR_FIELDS` entries directly out of the generated `crates/rt-ir/src/gen.rs`.
fn parse_gen_ptr_fields(gen_rs: &str) -> Vec<(String, u32, u32)> {
    let (_, after) = gen_rs
        .split_once("pub const PTR_FIELDS: &[(&str, usize, usize)] = &[")
        .expect("PTR_FIELDS not found in gen.rs");
    let (block, _) = after
        .split_once("];")
        .expect("PTR_FIELDS closing bracket not found");
    let mut out = Vec::new();
    for line in block.lines() {
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        let inner = l
            .strip_prefix('(')
            .and_then(|s| s.strip_suffix("),"))
            .unwrap_or_else(|| panic!("unexpected PTR_FIELDS line: `{l}`"));
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        assert_eq!(parts.len(), 3, "unexpected PTR_FIELDS tuple: `{l}`");
        let name = parts[0].trim_matches('"').to_string();
        let off: u32 = parts[1].parse().unwrap();
        let count: u32 = parts[2].parse().unwrap();
        out.push((name, off, count));
    }
    out
}

#[test]
fn capture_op_count_and_cases_cover_schema() {
    let ir = Ir::parse(&std::fs::read_to_string(root().join(SCHEMA_PATH)).unwrap()).unwrap();
    let cap_src = std::fs::read_to_string(root().join(CAPTURE_C_PATH)).unwrap();

    // Verify `_Static_assert(OP_COUNT_ == N, ...)`.
    let marker = "_Static_assert(OP_COUNT_ == ";
    let (_, after) = cap_src
        .split_once(marker)
        .expect("OP_COUNT_ static assert missing in nvn_capture.c");
    let num_str = after.split(',').next().unwrap().trim();
    let cap_op_count: usize = num_str.parse().unwrap();
    assert_eq!(
        cap_op_count,
        ir.ops.len(),
        "nvn_capture.c OP_COUNT_ assert ({cap_op_count}) != ops.toml ({})",
        ir.ops.len()
    );

    // Every op in ops.toml must have exactly one case in cap_rec_fields(), with no extras.
    let arms = parse_cap_rec_fields(&cap_src, &ir);
    let schema_ops: BTreeSet<&str> = ir.ops.iter().map(|o| o.name.as_str()).collect();
    let cap_ops: BTreeSet<&str> = arms.keys().map(String::as_str).collect();
    assert_eq!(
        cap_ops, schema_ops,
        "mismatch between cap_rec_fields() cases and ops.toml ops"
    );
}

#[test]
fn ptr_fields_parity_with_cap_rec_fields() {
    let ir = Ir::parse(&std::fs::read_to_string(root().join(SCHEMA_PATH)).unwrap()).unwrap();
    let cap_src = std::fs::read_to_string(root().join(CAPTURE_C_PATH)).unwrap();
    let gen_rs = std::fs::read_to_string(root().join(RUST_OUT)).unwrap();
    let arms = parse_cap_rec_fields(&cap_src, &ir);

    // Build expected `(payload, offset)` set from generated PTR_FIELDS.
    let ptr_fields = parse_gen_ptr_fields(&gen_rs);
    assert!(!ptr_fields.is_empty());
    let ptr_set: BTreeSet<(&str, u32)> = ptr_fields
        .iter()
        .map(|(p, off, _)| (p.as_str(), *off))
        .collect();

    // 1. Every ops->obj relocation in cap_rec_fields() must match PTR_FIELDS
    //    (except CAP_K_SEG on OP_JUMP / OP_CALL, which ops.toml types as uint64_t).
    let mut cap_obj_relocated: BTreeSet<(&str, u32)> = BTreeSet::new();
    let mut cap_addr_relocated: BTreeSet<(&str, u32)> = BTreeSet::new();
    for op in &ir.ops {
        let arm = &arms[&op.name];
        for (kind, off) in &arm.obj_calls {
            if kind == "CAP_K_SEG" {
                assert!(
                    SEG_OBJ_OPS.contains(&op.name.as_str()),
                    "unexpected CAP_K_SEG relocation on {} (payload `{}` +{off})",
                    op.name,
                    op.payload
                );
                continue;
            }
            assert!(
                !op.payload.is_empty(),
                "{} relocates object pointer at +{off} but has no payload",
                op.name
            );
            assert!(
                ptr_set.contains(&(op.payload.as_str(), *off)),
                "cap_rec_fields() relocates object pointer ({}, +{off}) for {} via {kind}, but PTR_FIELDS does not list it",
                op.payload,
                op.name
            );
            cap_obj_relocated.insert((op.payload.as_str(), *off));
        }
        for off in &arm.addr_calls {
            if !op.payload.is_empty() {
                let p = ir
                    .payloads
                    .iter()
                    .find(|p| p.name == op.payload)
                    .expect("missing payload");
                assert!(
                    *off + 8 <= p.size,
                    "cap_rec_fields() addr relocation for {} ({}, +{off}) exceeds payload size {}",
                    op.name,
                    p.name,
                    p.size
                );
                cap_addr_relocated.insert((op.payload.as_str(), *off));
            }
        }
    }

    // 2. Every entry in PTR_FIELDS must be relocated by cap_rec_fields() for EVERY op that uses
    //    that payload — either via ops->obj or (for event words) via ops->addr.
    for (payload, off, count) in &ptr_fields {
        assert_eq!(
            off % 8,
            0,
            "PTR_FIELDS ({payload}, +{off}) not 8-byte aligned"
        );
        assert!(*count >= 1, "PTR_FIELDS ({payload}, +{off}) has zero count");
        let ops_using: Vec<&str> = ir
            .ops
            .iter()
            .filter(|o| o.payload == *payload)
            .map(|o| o.name.as_str())
            .collect();
        assert!(
            !ops_using.is_empty(),
            "PTR_FIELDS references unused payload `{payload}`"
        );
        for op_name in ops_using {
            let arm = &arms[op_name];
            if EVENT_WORD_OPS.contains(&op_name) {
                assert!(
                    arm.addr_calls.contains(off),
                    "{op_name} ({payload} +{off}) is an event-word ptr in PTR_FIELDS, expected ops->addr relocation in cap_rec_fields()"
                );
            } else {
                assert!(
                    arm.obj_calls
                        .iter()
                        .any(|(k, o)| k != "CAP_K_SEG" && o == off),
                    "{op_name} ({payload} +{off}) is in PTR_FIELDS, expected ops->obj relocation in cap_rec_fields()"
                );
            }
        }
        assert!(
            cap_obj_relocated.contains(&(payload.as_str(), *off))
                || cap_addr_relocated.contains(&(payload.as_str(), *off)),
            "PTR_FIELDS entry ({payload}, +{off}) has no matching relocation in cap_rec_fields()"
        );
    }

    // 3. No unexpected ops->addr call silently overlaps a PTR_FIELDS entry on non-event ops.
    for op in &ir.ops {
        if EVENT_WORD_OPS.contains(&op.name.as_str()) || op.payload.is_empty() {
            continue;
        }
        for off in &arms[&op.name].addr_calls {
            assert!(
                !ptr_set.contains(&(op.payload.as_str(), *off)),
                "{} ({} +{off}) is listed in PTR_FIELDS as a host pointer but relocated with ops->addr instead of ops->obj",
                op.name,
                op.payload
            );
        }
    }
}
