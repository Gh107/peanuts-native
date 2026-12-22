// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
#[path = "../examples/spv_operands.rs"]
mod generator;
#[path = "../src/layouts.rs"]
mod layouts;
use layouts::{OPS, PARAMS};
use std::{env, fs, path::PathBuf};

#[test]
fn operand_layouts() {
    assert!(OPS.len() > 300 && OPS.windows(2).all(|a| a[0].0 < a[1].0));
    assert!(PARAMS.windows(2).all(|a| a[0].0 < a[1].0));
    for pair in [(61, "triM?"), (71, "iD"), (251, "iiw*")] {
        assert!(OPS.contains(&pair))
    }
    assert!(PARAMS.contains(&((b'M', 2), "l")));
    for s in OPS.iter().map(|a| a.1).chain(PARAMS.iter().map(|a| a.1)) {
        let mut codes = s.chars().peekable();
        while let Some(c) = codes.next() {
            assert!("trilsnwgpDEXMC".contains(c));
            codes.next_if(|c| matches!(c, '?' | '*'));
        }
    }
}

#[test]
fn installed_grammars_agree_on_shared_opcodes() {
    let mut roots: Vec<_> = ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .iter()
        .filter_map(env::var_os)
        .map(PathBuf::from)
        .collect();
    if let Some(home) = env::var_os("HOME") {
        roots.push(PathBuf::from(home).join("android-sdk"))
    }
    let mut paths = std::collections::BTreeSet::new();
    for root in roots {
        for ndk in fs::read_dir(root.join("ndk"))
            .into_iter()
            .flatten()
            .flatten()
        {
            paths.insert(ndk.path().join("sources/third_party/shaderc/third_party/spirv-tools/external/spirv-headers/include/spirv"));
        }
    }
    for root in ["/usr/share", "/usr/include"] {
        for sub in ["spirv", "SPIRV-Headers/include/spirv", "SPIRV-Headers"] {
            paths.insert(PathBuf::from(root).join(sub));
        }
    }
    for p in paths {
        let file = p.join("unified1/spirv.core.grammar.json");
        if !file.is_file() {
            continue;
        }
        let (ops, params) =
            generator::layouts(&serde_json::from_slice(&fs::read(&file).unwrap()).unwrap());
        let mut shared = 0;
        for (op, s) in OPS {
            if let Some(v) = ops.get(op) {
                assert_eq!(v, s, "opcode {op} in {}", file.display());
                shared += 1
            }
        }
        assert!(shared > 300);
        for (k, s) in PARAMS {
            if let Some(v) = params.get(&(k.0 as char, k.1)) {
                assert_eq!(v, s, "parameter {k:?}")
            }
        }
    }
}

#[test]
fn grammar_encodes_aliases_and_optional_parameters() {
    let load = serde_json::json!({"opcode":61,"operands":[{"kind":"IdResultType"},{"kind":"IdResult"},{"kind":"IdRef"},{"kind":"MemoryAccess","quantifier":"?"}]});
    let g = serde_json::json!({"instructions":[load,load],"operand_kinds":[
    {"kind":"Decoration","category":"ValueEnum","enumerants":[]},
    {"kind":"ExecutionMode","category":"ValueEnum","enumerants":[]},
    {"kind":"LoopControl","category":"BitEnum","enumerants":[]},
    {"kind":"ImageOperands","category":"BitEnum","enumerants":[]},
    {"kind":"MemoryAccess","category":"BitEnum","enumerants":[{"value":"0x2","parameters":[{"kind":"LiteralInteger"}]}]}
    ]});
    let (ops, params) = generator::layouts(&g);
    assert_eq!(ops[&61], "triM?");
    assert_eq!(params[&('M', 2)], "l");
}
