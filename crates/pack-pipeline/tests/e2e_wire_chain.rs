// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! End-to-end integration tests wiring `BuildOrchestrator` + `ShaderChainEngine`
//! (`spv-passes`, `DMVKBAT1` v2 shards, `vk_delta.tsv` reuse, 2-pass streaming
//! `dmsh_vk.lib`, `index.json`, `pack.tsv`, `.android.key`, `CancelToken`, JSONL events).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use archives::sarc::build_sarc;
use archives::yaz0::compress_slice as yaz0_compress;
use pack_pipeline::{
    BuildError, BuildOrchestrator, BuildRequest, CancelToken, JsonlEventSink, ShaderChainConfig,
    ShaderChainEngine, ShaderTranslator,
};
use rewriter::build_uncompressed_nso;
use serde_json::Value;
use shader_chain::job::ShaderJob;
use shader_chain::library::{LibraryReader, SPIRV_MAGIC, verify_library};
use shader_chain::xlate::XlateOutput;
use shader_split::ShaderStage;
use shader_split::synth::{build_bnsh, build_nvn_cs_code, build_nvn_ctl, build_nvn_gfx_code};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("pn_wp4a_e2e_{tag}_{}_{id}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).expect("create temp dir");
        Self(p)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Builds a minimal valid SPIR-V 1.3 binary for the requested NVN short stage name.
fn minimal_spirv_for_stage(stage: &str) -> Vec<u8> {
    // Execution model: 0=Vertex, 4=Fragment, 5=GLCompute
    let exec_model: u32 = match stage {
        "vs" => 0,
        "ps" => 4,
        "cs" => 5,
        _ => 4,
    };
    let mut words: Vec<u32> = vec![
        SPIRV_MAGIC,
        0x0001_0300, // SPIR-V 1.3
        0,           // generator
        8,           // bound
        0,           // schema
        // OpCapability Shader (1)
        (2 << 16) | 17,
        1,
        // OpMemoryModel Logical GLSL450
        (3 << 16) | 14,
        0,
        1,
    ];
    // OpEntryPoint <model> %4 "main"
    let name_words = [u32::from_le_bytes(*b"main"), 0u32];
    words.push(((3 + name_words.len() as u32) << 16) | 15);
    words.push(exec_model);
    words.push(4);
    words.extend(name_words);
    match stage {
        "ps" => {
            // OpExecutionMode %4 OriginUpperLeft (7)
            words.push((3 << 16) | 16);
            words.push(4);
            words.push(7);
        }
        "cs" => {
            // OpExecutionMode %4 LocalSize (17) 8 4 1
            words.push((6 << 16) | 16);
            words.push(4);
            words.push(17);
            words.push(8);
            words.push(4);
            words.push(1);
        }
        _ => {}
    }
    // OpTypeVoid %1
    words.push((2 << 16) | 19);
    words.push(1);
    // OpTypeFunction %2 %1
    words.push((3 << 16) | 33);
    words.push(2);
    words.push(1);
    // OpFunction %1 %4 None %2
    words.push((5 << 16) | 54);
    words.push(1);
    words.push(4);
    words.push(0);
    words.push(2);
    // OpLabel %5
    words.push((2 << 16) | 248);
    words.push(5);
    // OpReturn
    words.push((1 << 16) | 253);
    // OpFunctionEnd
    words.push((1 << 16) | 56);

    let mut out = Vec::with_capacity(words.len() * 4);
    for w in words {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

struct MockTranslator {
    calls: AtomicUsize,
    jobs_translated: AtomicUsize,
    cancel_on_call: Option<CancelToken>,
}

impl MockTranslator {
    fn new(cancel_on_call: Option<CancelToken>) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            jobs_translated: AtomicUsize::new(0),
            cancel_on_call,
        }
    }
}

impl ShaderTranslator for MockTranslator {
    fn translate_batch(
        &self,
        jobs: &[ShaderJob],
        work_dir: &Path,
        _tag: &str,
    ) -> Result<XlateOutput, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if let Some(ref cancel) = self.cancel_on_call {
            cancel.cancel();
        }
        fs::create_dir_all(work_dir).map_err(|e| e.to_string())?;
        for j in jobs {
            let spv = minimal_spirv_for_stage(&j.stage);
            fs::write(work_dir.join(format!("{}.spv", j.key)), spv).map_err(|e| e.to_string())?;
            fs::write(
                work_dir.join(format!("{}.res.json", j.key)),
                br#"{"notes":[],"sbufs":[],"fetch1d":[]}"#,
            )
            .map_err(|e| e.to_string())?;
            self.jobs_translated.fetch_add(1, Ordering::Relaxed);
        }
        Ok(XlateOutput {
            return_code: 0,
            log: String::new(),
        })
    }

    fn stamp_id(&self) -> String {
        "mock-xlate-1".to_string()
    }
}

fn create_synthetic_dump_and_profile(root: &Path) -> (PathBuf, PathBuf) {
    let dump = root.join("dump");
    let exefs = dump.join("base/exefs");
    let romfs = dump.join("base/romfs");
    let profile = root.join("profile");
    fs::create_dir_all(&exefs).unwrap();
    fs::create_dir_all(&romfs).unwrap();
    fs::create_dir_all(&profile).unwrap();

    // Minimal valid uncompressed NSO (`main`) containing a RET instruction.
    let mut text = vec![0u8; 0x1000];
    text[0..4].copy_from_slice(&0xD65F_03C0u32.to_le_bytes()); // RET
    let mut ro = vec![0u8; 0x1000];
    ro[0..4].copy_from_slice(b"MOD0");
    let nso = build_uncompressed_nso(&text, &ro, &vec![0u8; 0x1000], 0, [0x42u8; 32]);
    fs::write(exefs.join("main"), nso).unwrap();

    // Synthetic BNSH archive with VS + PS + CS inside Yaz0-compressed SARC.
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x1100_0001, 0x1100_0002]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 101);
    let ps_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0101, &[0x2200_0001]);
    let ps_ctl = build_nvn_ctl(ps_code.len() as u32, None, 0, 102);
    let cs_code = build_nvn_cs_code(&[0x3300_0001]);
    let cs_ctl = build_nvn_ctl(cs_code.len() as u32, Some([8, 4, 1]), 16, 103);
    let bnsh = build_bnsh(&[
        &[
            (ShaderStage::Vs, &vs_ctl, &vs_code),
            (ShaderStage::Ps, &ps_ctl, &ps_code),
        ],
        &[(ShaderStage::Cs, &cs_ctl, &cs_code)],
    ]);
    let szs = yaz0_compress(&build_sarc(&[("common.bnsh", &bnsh)]));
    fs::write(romfs.join("common.szs"), szs).unwrap();

    // Clean synthetic game profile (zero hardcoded real title IDs).
    fs::write(
        profile.join("game.tsv"),
        "title_id\t0100000000000000\nname\tSyntheticE2E\nmodules\tmain\n",
    )
    .unwrap();
    (dump, profile)
}

#[test]
fn e2e_orchestrator_with_shader_chain_engine_and_shard_reuse() {
    let tmp = TempDir::new("full");
    let (dump, profile) = create_synthetic_dump_and_profile(tmp.path());
    let out_pack = tmp.path().join("pack_out");
    let cache_dir = tmp.path().join("shader_cache");

    let mock1 = Arc::new(MockTranslator::new(None));
    let mut env_flags = std::collections::BTreeMap::new();
    env_flags.insert("DMSH_VK_NO_VAL".to_string(), "1".to_string());
    let engine1 = ShaderChainEngine::new(ShaderChainConfig {
        shader_cache: Some(cache_dir.clone()),
        chain_id: Some("aaaaaaaaaaaa".to_string()),
        vk_chain_id: Some("bbbbbbbbbbbb".to_string()),
        abi_id: Some("cccccccccccc".to_string()),
        check_library: true,
        env_flags: env_flags.clone(),
        translator: Some(mock1.clone()),
        ..Default::default()
    });

    let req = BuildRequest {
        input: dump.clone(),
        out: Some(out_pack.clone()),
        profile_dir: Some(profile.clone()),
        jobs: 2,
        env_flags: env_flags.clone(),
        ..Default::default()
    };

    let sink = JsonlEventSink::new(Vec::<u8>::new());
    let summary = BuildOrchestrator::new()
        .run(&req, &CancelToken::new(), &sink, Some(&engine1))
        .expect("e2e build should succeed");

    assert!(summary.ok);
    assert_eq!(summary.members.len(), 1);
    let m = &summary.members[0];
    assert_eq!(m.title_id, "0100000000000000");
    assert_eq!(m.shader_chain.as_deref(), Some("bbbbbbbbbbbb"));
    assert_eq!(m.rewritten_modules, vec!["main".to_string()]);
    assert!(mock1.jobs_translated.load(Ordering::Relaxed) >= 3);

    // Check pack.tsv + main.android.key + dmsh_vk.lib + index.json + inputs.tsv.
    let pack_tsv = fs::read_to_string(out_pack.join("pack.tsv")).unwrap();
    assert!(pack_tsv.contains("format\t1\n"));
    assert!(pack_tsv.contains("shaders\tshaders/v-bbbbbbbbbbbb\n"));
    assert!(pack_tsv.contains("chain\tbbbbbbbbbbbb\n"));
    assert!(pack_tsv.contains("rewrite_key\tmain\t"));
    assert!(out_pack.join("main.android.key").is_file());

    let lib_dir = out_pack.join("shaders/v-bbbbbbbbbbbb");
    let lib_path = lib_dir.join("dmsh_vk.lib");
    assert!(lib_path.is_file());
    assert!(lib_dir.join("index.json").is_file());
    assert!(lib_dir.join("inputs.tsv").is_file());

    let reader = LibraryReader::open(&lib_path).unwrap();
    assert_eq!(reader.header.entry_count, 3);
    assert_eq!(reader.chain(), "aaaaaaaaaaaa");
    assert_eq!(reader.version(), "bbbbbbbbbbbb");
    assert_eq!(reader.abi(), "cccccccccccc");
    let bad = verify_library(
        &lib_path,
        |_b, _c| {
            Err(shader_chain::error::ShaderChainError::Format(
                "no zstd".into(),
            ))
        },
        None::<fn(&[u8]) -> Result<(), String>>,
    )
    .unwrap();
    assert!(bad.is_empty(), "library verification errors: {bad:?}");

    let idx_json: Value =
        serde_json::from_str(&fs::read_to_string(lib_dir.join("index.json")).unwrap()).unwrap();
    assert_eq!(idx_json["chain"], "aaaaaaaaaaaa");
    assert_eq!(idx_json["vk_chain"], "bbbbbbbbbbbb");
    assert_eq!(idx_json["shaders"].as_object().unwrap().len(), 3);

    // Verify JSONL event stream contains every major phase.
    let events_text = String::from_utf8(sink.into_inner()).unwrap();
    let phases: HashSet<String> = events_text
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["phase"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    for expected in [
        "game",
        "rewrite",
        "shader_split",
        "shader_build",
        "pack",
        "done",
    ] {
        assert!(
            phases.contains(expected),
            "missing phase {expected} in {phases:?}"
        );
    }

    // Second run with the same shader_cache must hit `.rb` shards with zero translator calls.
    let out_pack2 = tmp.path().join("pack_out_2");
    let mock2 = Arc::new(MockTranslator::new(None));
    let engine2 = ShaderChainEngine::new(ShaderChainConfig {
        shader_cache: Some(cache_dir),
        chain_id: Some("aaaaaaaaaaaa".to_string()),
        vk_chain_id: Some("bbbbbbbbbbbb".to_string()),
        abi_id: Some("cccccccccccc".to_string()),
        check_library: true,
        env_flags: env_flags.clone(),
        translator: Some(mock2.clone()),
        ..Default::default()
    });
    let req2 = BuildRequest {
        input: dump,
        out: Some(out_pack2.clone()),
        profile_dir: Some(profile),
        jobs: 2,
        env_flags,
        ..Default::default()
    };
    let summary2 = BuildOrchestrator::new()
        .run(
            &req2,
            &CancelToken::new(),
            &JsonlEventSink::new(Vec::<u8>::new()),
            Some(&engine2),
        )
        .expect("cached rebuild should succeed");
    assert!(summary2.ok);
    assert_eq!(
        mock2.calls.load(Ordering::Relaxed),
        0,
        "expected full shard cache hit"
    );
    assert_eq!(
        LibraryReader::open(&out_pack2.join("shaders/v-bbbbbbbbbbbb/dmsh_vk.lib"))
            .unwrap()
            .header
            .entry_count,
        3
    );
}

#[test]
fn e2e_cancel_token_stops_build_and_leaves_no_final_pack() {
    let tmp = TempDir::new("cancel");
    let (dump, profile) = create_synthetic_dump_and_profile(tmp.path());
    let out_pack = tmp.path().join("pack_cancelled");

    let cancel = CancelToken::new();
    let mock = Arc::new(MockTranslator::new(Some(cancel.clone())));
    let engine = ShaderChainEngine::new(ShaderChainConfig {
        no_val: true,
        chain_id: Some("aaaaaaaaaaaa".to_string()),
        vk_chain_id: Some("bbbbbbbbbbbb".to_string()),
        abi_id: Some("cccccccccccc".to_string()),
        translator: Some(mock),
        ..Default::default()
    });
    let req = BuildRequest {
        input: dump,
        out: Some(out_pack.clone()),
        profile_dir: Some(profile),
        jobs: 1,
        ..Default::default()
    };

    let err = BuildOrchestrator::new()
        .run(
            &req,
            &cancel,
            &JsonlEventSink::new(Vec::<u8>::new()),
            Some(&engine),
        )
        .unwrap_err();
    assert!(
        matches!(err, BuildError::ShaderChain(ref s) if s == "cancelled")
            || matches!(err, BuildError::Cancelled),
        "unexpected error: {err:?}"
    );
    assert!(
        !out_pack.exists(),
        "cancelled build must not swap final pack into place"
    );
}
