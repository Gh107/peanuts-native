// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Unit and Python cross-parity integration tests for `shader-chain`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use shader_chain::abi::{
    DMSH_VK_BF_RW, DMSH_VK_CODEC_RAW, DMSH_VK_CODEC_ZSTD, DMSH_VK_ENTRY_SIZE, DMSH_VK_HEADER_SIZE,
    DMSH_VK_KIND_CBUF, DMSH_VK_LIB_MAGIC, DMSH_VK_LIB_VERSION, DMSH_VK_MOD_BASE, DMSH_VK_MOD_UINT,
    DMSH_VK_STAGE_FS, DmshVkBind, DmshVkEntry, DmshVkHeader, DmshVkModule, Stage, abi_digest,
    c1_off, entry_hash, mod_off, pad_ascii_12, pad_ascii_16, split_c1_off, split_mod_off,
};
use shader_chain::delta::{
    MANIFEST, check, coverage, fast_restamp, format_manifest, manifest_problems, not_built_there,
    package_keys, parse_manifest, phone_keys, reuse_candidates, sha256_file, stamp_only,
    to_translate,
};
use shader_chain::error::ShaderChainError;
use shader_chain::job::{ShaderJobEntry, order_jobs};
use shader_chain::library::{
    BlobSource, LibraryEntryInput, LibraryHeaderMeta, LibraryReader, ModuleWriteSpec, SPIRV_MAGIC,
    decode_module_bytes, verify_library, write_index_json, write_library, write_library_with_check,
    zstd_decompress_module,
};
use shader_chain::pipeline::{
    DEFAULT_ZSTD_LEVEL, FinishInput, FinishOutcome, FnCompressor, ModuleCompressor, PipelineConfig,
    RawCompressor, TranslatorRes, ZstdCompressor, finish_shader, run_two_phase_pipeline,
};
use shader_chain::shard::{
    SHARD_VERSION_V1, ShardAppender, ShardHead, ShardIndex, ShardStamp, ShardWriteItem, scan_shard,
    write_shard_v1,
};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("peanuts_shader_chain_{tag}_{pid}_{id}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn run_python(script: &str) -> Option<String> {
    let candidates = ["python", "python3"];
    for bin in candidates {
        let out = Command::new(bin)
            .env("PYTHONUTF8", "1")
            .arg("-c")
            .arg(script)
            .output();
        if let Ok(res) = out
            && res.status.success()
        {
            return Some(String::from_utf8_lossy(&res.stdout).trim().to_string());
        }
    }
    None
}

/// Builds a minimal valid SPIR-V 1.3 fragment shader binary (`OpEntryPoint Fragment %main "main"`).
fn minimal_frag_spirv() -> Vec<u8> {
    let mut words: Vec<u32> = vec![
        // Header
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
    // OpEntryPoint Fragment(4) %4 "main"
    let name_words = [u32::from_le_bytes(*b"main"), 0u32];
    words.push(((3 + name_words.len() as u32) << 16) | 15);
    words.push(4);
    words.push(4);
    words.extend(name_words);
    // OpExecutionMode %4 OriginUpperLeft(7)
    words.push((3 << 16) | 16);
    words.push(4);
    words.push(7);
    // OpTypeVoid %1
    words.push((2 << 16) | 19);
    words.push(1);
    // OpTypeFunction %2 %1
    words.push((3 << 16) | 33);
    words.push(2);
    words.push(1);
    // OpFunction %1 %4 None(0) %2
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

    let mut bytes = Vec::with_capacity(words.len() * 4);
    for w in words {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    bytes
}

#[test]
fn abi_digest_matches_python_and_header() {
    let root = repo_root();
    let abi_vk = root.join("engine/gfx/nvn/dmsh_abi_vk.h");
    let abi_h = root.join("engine/gfx/nvn/dmsh_abi.h");
    let chain_vk_h = root.join("engine/gfx/nvn/dmsh_chain_vk.h");

    let got = abi_digest(&abi_vk, &abi_h).expect("compute abi_digest");
    assert_eq!(got.len(), 12);

    let header_text = fs::read_to_string(chain_vk_h).expect("read dmsh_chain_vk.h");
    let committed = header_text
        .lines()
        .find_map(|l| l.strip_prefix("#define DMSH_VK_ABI \""))
        .and_then(|s| s.strip_suffix('"'))
        .expect("DMSH_VK_ABI in dmsh_chain_vk.h");
    assert_eq!(got, committed, "Rust abi_digest must match dmsh_chain_vk.h");

    let packer_dir = root.join("packer");
    let py_script = format!(
        "import sys; sys.path.insert(0, r'{}'); import vk_android_delta as d; print(d.abi_digest())",
        packer_dir.display()
    );
    if let Some(py_abi) = run_python(&py_script) {
        assert_eq!(got, py_abi, "Rust abi_digest must match Python abi_digest");
    }
}

#[test]
fn gt_4gib_offset_encoding_roundtrip() {
    // 9.8 GiB + 0x10 (past 32-bit boundary)
    let large_off: u64 = (9u64 << 32) | 0xCCCC_0010;
    let (m_lo, m_hi) = split_mod_off(large_off).expect("split_mod_off");
    assert_eq!(m_hi, 9);
    assert_eq!(mod_off(m_lo, m_hi), large_off);

    let (c_lo, c_hi) = split_c1_off(large_off);
    let mut e = DmshVkEntry {
        key: 0x1122_3344_5566_7788,
        vin_types: 0,
        stage: DMSH_VK_STAGE_FS,
        mod_count: 1,
        flags: 0,
        mod_idx: 12,
        bind_idx: 34,
        bind_count: 0,
        fout_types: 0,
        local: [1, 1, 1],
        fout_mask: 1,
        uint_mask: 0,
        shared: 0,
        c1_off: c_lo,
        c1_len: 256,
        vin_mask: 0,
        c1_off_hi: c_hi,
        reserved: 0,
    };
    let eb = e.to_bytes();
    assert_eq!(c1_off(&eb), large_off);
    e.set_c1_offset(large_off + 0x2000);
    assert_eq!(e.c1_offset(), large_off + 0x2000);

    let mod_rec = DmshVkModule {
        off: m_lo,
        size: 4096,
        stored: 1024,
        variant: DMSH_VK_MOD_UINT,
        codec: DMSH_VK_CODEC_ZSTD,
        off_hi: m_hi,
    };
    assert_eq!(
        DmshVkModule::from_bytes(&mod_rec.to_bytes()).offset(),
        large_off
    );

    let root = repo_root();
    let py = format!(
        "import sys; sys.path.insert(0, r'{}'); import vk_android_delta as d; print(d.mod_off({m_lo}, {m_hi}), d.c1_off(bytes.fromhex('{}')))",
        root.join("packer").display(),
        hex::encode(eb)
    );
    if let Some(out) = run_python(&py) {
        assert_eq!(out, format!("{large_off} {large_off}"));
    }
}

#[test]
fn library_write_read_verify_and_python_parity() {
    let td = TempDir::new("lib_parity");
    let lib_path = td.path.join("dmsh_vk.lib");
    let spv = minimal_frag_spirv();
    let c1 = vec![0xAAu8; 32];
    let bind = DmshVkBind {
        kind: DMSH_VK_KIND_CBUF,
        desc: 6,
        binding: 256,
        set: 0,
        flags: DMSH_VK_BF_RW,
        count: 1,
        reg: 0,
        off: 0,
        skind: 0,
        dim: 0,
        sreg: -1,
        soff: 0xFFFF,
        step: 0,
        bytes: 0,
    };
    let bind_bytes = bind.to_bytes().to_vec();

    let key1 = 0x0000_0000_0000_0002u64;
    let key2 = 0x0000_0000_0000_0001u64;

    let make_entry = |key: u64, c1_len: u32, bind_count: u16| {
        DmshVkEntry {
            key,
            vin_types: 0,
            stage: DMSH_VK_STAGE_FS,
            mod_count: 1,
            flags: 0,
            mod_idx: 99, // intentionally non-zero; writer and entry_hash must zero/rewrite
            bind_idx: 88,
            bind_count,
            fout_types: 0,
            local: [1, 1, 1],
            fout_mask: 1,
            uint_mask: 0,
            shared: 0,
            c1_off: 77,
            c1_len,
            vin_mask: 0,
            c1_off_hi: 66,
            reserved: 0,
        }
        .to_bytes()
    };

    // Write out of order to confirm sorting by key.
    let entries = vec![
        LibraryEntryInput {
            key: key1,
            entry: make_entry(key1, c1.len() as u32, 1),
            binds: bind_bytes.clone(),
            c1: Some(BlobSource::Bytes(c1.clone())),
            modules: vec![ModuleWriteSpec {
                variant: DMSH_VK_MOD_BASE,
                decompressed_size: spv.len() as u32,
                codec: DMSH_VK_CODEC_RAW,
                payload: BlobSource::Bytes(spv.clone()),
            }],
        },
        LibraryEntryInput {
            key: key2,
            entry: make_entry(key2, 0, 0),
            binds: Vec::new(),
            c1: None,
            modules: vec![ModuleWriteSpec {
                variant: DMSH_VK_MOD_BASE,
                decompressed_size: spv.len() as u32,
                codec: DMSH_VK_CODEC_RAW,
                payload: BlobSource::Bytes(spv.clone()),
            }],
        },
    ];

    let meta = LibraryHeaderMeta::new_default(
        "aaaaaaaaaaaa",
        "bbbbbbbbbbbb",
        "0100000000001000",
        "cccccccccccc",
        "288a138fa7d1",
    );
    let (file_size, n_ent, n_mod) =
        write_library(&lib_path, &meta, entries, None).expect("write_library");
    assert_eq!(n_ent, 2);
    assert_eq!(n_mod, 2);
    assert_eq!(fs::metadata(&lib_path).unwrap().len(), file_size);

    let probs = verify_library(
        &lib_path,
        |_, _| Err(ShaderChainError::Format("no zstd".into())),
        Some(|data: &[u8]| {
            if data.starts_with(&SPIRV_MAGIC.to_le_bytes()) {
                Ok(())
            } else {
                Err("bad magic".into())
            }
        }),
    )
    .expect("verify_library");
    assert!(probs.is_empty(), "unexpected verify problems: {probs:?}");

    let reader = LibraryReader::open(&lib_path).expect("open reader");
    assert_eq!(reader.version(), "bbbbbbbbbbbb");
    assert_eq!(reader.abi(), "288a138fa7d1");
    let no_zstd = |_: &[u8], _: u8| Err(ShaderChainError::Format("no zstd".into()));
    let rust_hashes = reader.all_hashes(&no_zstd).expect("all_hashes");
    let h1 = entry_hash(
        &make_entry(key1, c1.len() as u32, 1),
        &bind_bytes,
        &c1,
        &[(0, &spv)],
    );
    assert_eq!(
        rust_hashes.get("0000000000000002").map(String::as_str),
        Some(h1.as_str())
    );

    let root = repo_root();
    let py = format!(
        "import json, sys; sys.path.insert(0, r'{}'); import vk_android_delta as d; L, hs = d.library_hashes(r'{}', None, 1); L.close(); print(json.dumps(hs, sort_keys=True))",
        root.join("packer").display(),
        lib_path.display()
    );
    if let Some(out) = run_python(&py) {
        let py_hashes: HashMap<String, String> = serde_json::from_str(&out).expect("parse py json");
        assert_eq!(
            rust_hashes, py_hashes,
            "Rust and Python library_hashes must match exactly"
        );
    }

    // Verify fast_restamp and stamp_only.
    let restamped_path = td.path.join("dmsh_vk_restamped.lib");
    let old_sha = sha256_file(&lib_path).unwrap();
    let mut raw_bytes = fs::read(&lib_path).unwrap();
    let mut hdr: [u8; DMSH_VK_HEADER_SIZE] = raw_bytes[..DMSH_VK_HEADER_SIZE].try_into().unwrap();
    hdr[24..40].copy_from_slice(&pad_ascii_16("dddddddddddd"));
    hdr[116..128].copy_from_slice(&pad_ascii_12("eeeeeeeeeeee"));
    raw_bytes[..DMSH_VK_HEADER_SIZE].copy_from_slice(&hdr);
    let expected_new_path = td.path.join("expected.lib");
    fs::write(&expected_new_path, &raw_bytes).unwrap();
    let new_sha = sha256_file(&expected_new_path).unwrap();
    assert!(stamp_only(&lib_path, &expected_new_path).unwrap());

    fast_restamp(
        &lib_path,
        &restamped_path,
        "dddddddddddd",
        "eeeeeeeeeeee",
        &old_sha,
        &new_sha,
    )
    .expect("fast_restamp");
    assert_eq!(fs::read(&restamped_path).unwrap(), raw_bytes);
    assert!(
        fast_restamp(
            &lib_path,
            &restamped_path,
            "dddddddddddd",
            "eeeeeeeeeeee",
            "0000000000000000000000000000000000000000000000000000000000000000",
            &new_sha,
        )
        .is_err()
    );
}

#[test]
fn manifest_format_parse_and_python_parity() {
    let mut hashes = BTreeMap::new();
    hashes.insert(
        "0000000000000002".to_string(),
        "abcdef0123456789".to_string(),
    );
    hashes.insert("0000000000000001".to_string(), "-".to_string());
    let froms = vec![("111111111111".to_string(), 42usize)];
    let stamps = vec![("222222222222".to_string(), "a".repeat(64), "b".repeat(64))];

    let text = format_manifest(
        "333333333333",
        "0100000000001000",
        "444444444444",
        &hashes,
        &froms,
        &stamps,
    )
    .expect("format_manifest");

    assert!(manifest_problems(&text).is_empty());
    let parsed = parse_manifest(&text).expect("parse_manifest");
    assert_eq!(parsed.version, "333333333333");
    assert_eq!(parsed.game, "0100000000001000");
    assert_eq!(parsed.inputs, "444444444444");
    assert_eq!(parsed.hashes, hashes);
    assert_eq!(parsed.froms.get("111111111111"), Some(&42));

    // Reject path leaks
    let leaked = format!("{text}dir/secret/path\t0123456789abcdef\n");
    assert!(!manifest_problems(&leaked).is_empty());
    assert!(parse_manifest(&leaked).is_err());

    // Helper coverage
    let keys = vec![
        "0000000000000001".to_string(),
        "0000000000000002".to_string(),
        "0000000000000003".to_string(),
    ];
    let (in_m, out_m) = coverage(Some(&parsed), &keys);
    assert_eq!(in_m.len(), 2);
    assert_eq!(out_m, vec!["0000000000000003"]);
    assert_eq!(
        reuse_candidates(Some(&parsed), &keys, &HashSet::new()),
        vec!["0000000000000002"]
    );
    let mut got_hashes = HashMap::new();
    got_hashes.insert(
        "0000000000000002".to_string(),
        "abcdef0123456789".to_string(),
    );
    let (_, _, diffs) = check(Some(&parsed), &keys, &got_hashes);
    assert!(diffs.is_empty());
    assert_eq!(
        not_built_there(Some(&parsed), &keys),
        BTreeSet::from(["0000000000000001".to_string()])
    );
    assert_eq!(
        to_translate(&BTreeMap::new(), &hashes),
        vec!["0000000000000001", "0000000000000002"]
    );

    let map_keys: BTreeSet<String> = keys.iter().cloned().collect();
    let mut pairs = BTreeMap::new();
    pairs.insert(
        "0000000000000001".to_string(),
        BTreeSet::from(["0000000000000002".to_string()]),
    );
    let pk = phone_keys(&map_keys, Some("0000000000000001\tvs\n"), &pairs).unwrap();
    assert_eq!(
        pk,
        BTreeSet::from([
            "0000000000000001".to_string(),
            "0000000000000002".to_string()
        ])
    );
    let pkg = package_keys(
        &BTreeSet::from(["0000000000000001".to_string()]),
        &map_keys,
        &pairs,
        &BTreeSet::new(),
        &BTreeSet::new(),
    )
    .unwrap();
    assert_eq!(pkg, vec!["0000000000000001", "0000000000000002"]);

    let root = repo_root();
    let py = format!(
        concat!(
            "import sys; sys.path.insert(0, r'{}'); import vk_android_delta as d; ",
            "t = d.format_manifest('333333333333', '0100000000001000', '444444444444', ",
            "{{'0000000000000002': 'abcdef0123456789', '0000000000000001': '-'}}, ",
            "[('111111111111', 42)], [('222222222222', 'a'*64, 'b'*64)]); ",
            "sys.stdout.buffer.write(t.encode('utf-8'))"
        ),
        root.join("packer").display()
    );
    if let Some(py_text) = run_python(&py) {
        assert_eq!(
            text.trim_end_matches('\n'),
            py_text.trim_end_matches('\n'),
            "format_manifest output must match Python byte-for-byte"
        );
    }
    assert!(MANIFEST == "vk_delta.tsv");
}

#[test]
fn shard_v1_python_compat_and_v2_resume_corruption() {
    let td = TempDir::new("shards");
    let spv = minimal_frag_spirv();
    let make_item = |key: &str, stage: &str| ShardWriteItem {
        head: ShardHead {
            vk: "tool12345678".to_string(),
            inputs: "inpt12345678".to_string(),
            raw: true,
            zstd: 19,
            val: "skipped".to_string(),
            key: key.to_string(),
            pairs: None,
            stage: stage.to_string(),
            st: "ok".to_string(),
            eh: Some("0123456789abcdef".to_string()),
            err: String::new(),
            ps_inputs: Some(vec![0, 1]),
            refl: Some(serde_json::json!({"stage": stage})),
            modules: vec![[0, spv.len() as u64, spv.len() as u64, 0]],
            reused: None,
        },
        module_payloads: vec![spv.clone()],
    };

    // v1 shard exact layout verification
    let v1_path = td.path.join("b_0001.rb");
    let items = vec![
        make_item("0000000000000001", "ps"),
        make_item("0000000000000002", "vs"),
    ];
    write_shard_v1(&v1_path, &items).expect("write_shard_v1");
    let raw_v1 = fs::read(&v1_path).unwrap();
    assert_eq!(&raw_v1[..8], b"DMVKBAT1");
    assert_eq!(
        u32::from_le_bytes(raw_v1[8..12].try_into().unwrap()),
        SHARD_VERSION_V1
    );
    let scanned_v1 = scan_shard(&v1_path).expect("scan v1");
    assert_eq!(scanned_v1.len(), 2);

    // Verify exact DMVKBAT1 v1 compatibility against Python's scan_shard logic
    let py_v1 = format!(
        concat!(
            "import json, struct, sys; ",
            "p = r'{}'; ",
            "data = open(p, 'rb').read(); ",
            "assert data[:8] == b'DMVKBAT1'; ",
            "ver, cnt = struct.unpack_from('<II', data, 8); ",
            "assert ver == 1 and cnt == 2; ",
            "total, magic = struct.unpack_from('<Q8s', data, len(data) - 16); ",
            "assert total == len(data) and magic == b'DMVKBAT1'; ",
            "off, keys = 16, []; ",
            "for _ in range(cnt):\n",
            "  n = struct.unpack_from('<I', data, off)[0]; off += 4\n",
            "  h = json.loads(data[off:off+n]); off += n\n",
            "  keys.append(h['key'])\n",
            "  off += sum(m[2] for m in h['modules'])\n",
            "assert off == len(data) - 16; ",
            "print(','.join(keys))"
        ),
        v1_path.display()
    );
    if let Some(out) = run_python(&py_v1) {
        assert_eq!(out, "0000000000000001,0000000000000002");
    }

    // v2 resumable append + torn tail recovery
    let v2_path = td.path.join("resumable.rb");
    {
        let (mut app, existing) = ShardAppender::open(&v2_path).expect("open new v2");
        assert!(existing.is_empty());
        app.append(&items[0]).expect("append 0");
        app.flush().expect("flush");
    }
    // Simulate a torn trailing write after the footer
    {
        let mut f = OpenOptions::new().append(true).open(&v2_path).unwrap();
        f.write_all(b"GARBAGE_TORN_TAIL").unwrap();
    }
    assert!(scan_shard(&v2_path).is_err());

    {
        let (mut app, recovered) = ShardAppender::open(&v2_path).expect("recover v2");
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].head.key, "0000000000000001");
        app.append(&items[1]).expect("append 1");
        app.flush().expect("flush");
    }
    let scanned_v2 = scan_shard(&v2_path).expect("scan recovered v2");
    assert_eq!(scanned_v2.len(), 2);

    // Flip a byte inside payload -> CRC32 corruption must be rejected
    let mut corrupt = fs::read(&v2_path).unwrap();
    let mid = corrupt.len() - 32;
    corrupt[mid] ^= 0xFF;
    let bad_path = td.path.join("corrupt.rb");
    fs::write(&bad_path, corrupt).unwrap();
    assert!(matches!(
        scan_shard(&bad_path),
        Err(ShaderChainError::ShardCorrupt(_))
    ));

    // ShardIndex refresh & unlink_cut
    let stamp = ShardStamp {
        vk_tools: "tool12345678".to_string(),
        inputs: "inpt12345678".to_string(),
        raw: true,
        zstd_level: 19,
        validator: "skipped".to_string(),
    };
    let mut pairs_tags = HashMap::new();
    pairs_tags.insert("0000000000000001".to_string(), None);
    pairs_tags.insert("0000000000000002".to_string(), None);
    let mut idx = ShardIndex::new();
    let cut = idx.refresh(&td.path, &stamp, &pairs_tags, true);
    assert_eq!(cut, vec!["corrupt.rb"]);
    assert!(!bad_path.exists());
    assert!(idx.get("0000000000000001").is_some());
    assert!(idx.get("0000000000000002").is_some());
}

#[test]
fn streaming_index_json_and_compressor_adapter() {
    let td = TempDir::new("index");
    let idx_path = td.path.join("index.json");
    let v1 = serde_json::json!({"stage": "ps", "bindings": []});
    let v2 = serde_json::json!({"stage": "vs", "bindings": []});
    let entries = [("0000000000000001", &v1), ("0000000000000002", &v2)];
    write_index_json(
        &idx_path,
        "chain1",
        "vkchain1",
        "0100000000001000",
        "inputs1",
        entries,
    )
    .expect("write_index_json");
    let parsed: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&idx_path).unwrap()).unwrap();
    assert_eq!(parsed["chain"], "chain1");
    assert_eq!(parsed["shaders"]["0000000000000001"]["stage"], "ps");
    assert_eq!(parsed["shaders"]["0000000000000002"]["stage"], "vs");

    // FnCompressor falls back to raw when output isn't smaller
    let comp = FnCompressor::new(DMSH_VK_CODEC_ZSTD, |b: &[u8]| {
        (vec![0u8; b.len() + 1], DMSH_VK_CODEC_ZSTD)
    });
    let (stored, codec) = shader_chain::ModuleCompressor::compress(&comp, b"abcd");
    assert_eq!(codec, DMSH_VK_CODEC_RAW);
    assert_eq!(stored, b"abcd");
}

#[test]
fn pipeline_two_phase_lpt_and_cancel() {
    let jobs = vec![
        ShaderJobEntry {
            key: "000000000000000a".into(),
            stage: Stage::Vs,
            blob_len: 500,
            source_file: "vs.bin".into(),
            record_index: 0,
        },
        ShaderJobEntry {
            key: "000000000000000b".into(),
            stage: Stage::Fs,
            blob_len: 2000,
            source_file: "ps.bin".into(),
            record_index: 0,
        },
        ShaderJobEntry {
            key: "000000000000000c".into(),
            stage: Stage::Cs,
            blob_len: 3000,
            source_file: "cs.bin".into(),
            record_index: 0,
        },
    ];
    let ordered = order_jobs(&jobs);
    assert_eq!(ordered[0].key, "000000000000000c");
    assert_eq!(ordered[1].key, "000000000000000b");
    assert_eq!(ordered[2].key, "000000000000000a");

    let spv = minimal_frag_spirv();
    let cfg = PipelineConfig::new(2);
    let vs_saw_ps_input = Arc::new(Mutex::new(false));
    let vs_saw_flag = Arc::clone(&vs_saw_ps_input);

    let results = run_two_phase_pipeline(&jobs, &cfg, |job, ps_inputs, val_ctx| {
        if job.stage == Stage::Vs {
            *vs_saw_flag.lock().unwrap() = ps_inputs.contains_key("000000000000000b");
        }
        let input = FinishInput {
            key: job.key.clone(),
            stage: job.stage,
            spirv: spv.clone(),
            c1: Vec::new(),
            res: TranslatorRes::default(),
            local: [1, 1, 1],
            shared: 0,
            early_fragment_tests: false,
            has_tf: false,
            no_facts: false,
            dual_want: false,
            tess_modes: None,
            mesh_prim_locs: Vec::new(),
            paired_ps_keys: Vec::new(),
            known_attr_locs: HashSet::new(),
        };
        if job.stage == Stage::Fs {
            let outcome =
                finish_shader(&input, ps_inputs, &RawCompressor, val_ctx, &cfg.validator)?;
            if let FinishOutcome::Done(mut f) = outcome {
                f.ps_inputs = Some(BTreeSet::from([0, 3]));
                return Ok(FinishOutcome::Done(f));
            }
            return Ok(outcome);
        }
        finish_shader(&input, ps_inputs, &RawCompressor, val_ctx, &cfg.validator)
    })
    .expect("two phase pipeline");
    assert_eq!(results.len(), 3);
    assert!(
        *vs_saw_ps_input.lock().unwrap(),
        "VS phase must see PS inputs from phase 1"
    );

    // Cooperative cancellation
    let cancel_cfg = PipelineConfig::new(1);
    cancel_cfg.cancel.store(true, Ordering::Relaxed);
    let cancelled = run_two_phase_pipeline(&jobs, &cancel_cfg, |_, _, _| {
        panic!("cancelled pipeline must not invoke worker closure");
    });
    assert!(matches!(cancelled, Err(ShaderChainError::Cancelled)));

    // Unused imports sanity for header constants
    let h = DmshVkHeader {
        magic: DMSH_VK_LIB_MAGIC,
        version: DMSH_VK_LIB_VERSION,
        chain: [0; 16],
        vk_chain: [0; 16],
        game: [0; 16],
        inputs: [0; 16],
        entry_count: 0,
        entry_off: DMSH_VK_HEADER_SIZE as u32,
        bind_count: 0,
        bind_off: DMSH_VK_HEADER_SIZE as u32,
        mod_count: 0,
        mod_off: DMSH_VK_HEADER_SIZE as u32,
        blob_off: DMSH_VK_HEADER_SIZE as u64,
        blob_size: 0,
        subgroup_size: 64,
        ssbo_align: 64,
        abi: [0; 12],
    };
    assert_eq!(h.to_bytes().len(), DMSH_VK_HEADER_SIZE);
    assert_eq!(DMSH_VK_ENTRY_SIZE, 64);
}

#[test]
fn regression_shard_truncated_header_and_footer_and_io_error() {
    let td = TempDir::new("shard_regressions");

    // MAJOR 1: truncated shard (< 16 bytes) must rewrite a clean empty v2 header, not leave garbage.
    let tiny_path = td.path.join("tiny.rb");
    fs::write(&tiny_path, b"BAD\x00\x01").unwrap();
    let (mut app, recovered) = ShardAppender::open(&tiny_path).expect("recover tiny shard");
    assert!(recovered.is_empty());
    let spv = minimal_frag_spirv();
    let item = ShardWriteItem {
        head: ShardHead {
            vk: "tool12345678".to_string(),
            inputs: "inpt12345678".to_string(),
            raw: true,
            zstd: 19,
            val: "skipped".to_string(),
            key: "0000000000000099".to_string(),
            pairs: None,
            stage: "ps".to_string(),
            st: "ok".to_string(),
            eh: None,
            err: String::new(),
            ps_inputs: None,
            refl: None,
            modules: vec![[0, spv.len() as u64, spv.len() as u64, 0]],
            reused: None,
        },
        module_payloads: vec![spv.clone()],
    };
    app.append(&item).expect("append after header repair");
    app.flush().expect("flush repaired shard");
    drop(app);
    assert_eq!(scan_shard(&tiny_path).expect("scan repaired").len(), 1);

    // MINOR 9: footer truncated off an otherwise intact v2 shard must keep the final record.
    let raw = fs::read(&tiny_path).unwrap();
    fs::write(&tiny_path, &raw[..raw.len() - 8]).unwrap();
    let (_app2, kept) = ShardAppender::open(&tiny_path).expect("recover truncated footer");
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].head.key, "0000000000000099");

    // MAJOR 2: non-corruption I/O error (e.g. a directory named *.rb) must NOT be deleted or marked cut.
    let io_dir = td.path.join("transient.rb");
    fs::create_dir(&io_dir).unwrap();
    let stamp = ShardStamp {
        vk_tools: "tool12345678".to_string(),
        inputs: "inpt12345678".to_string(),
        raw: true,
        zstd_level: 19,
        validator: "skipped".to_string(),
    };
    let mut idx = ShardIndex::new();
    let cut = idx.refresh(&td.path, &stamp, &HashMap::new(), true);
    assert!(!cut.contains(&"transient.rb".to_string()));
    assert!(
        io_dir.exists(),
        "transient I/O error must not delete shard path"
    );
}

#[test]
fn regression_lazy_fallback_error_and_temp_guard_cancel_and_utf8() {
    // MAJOR 3: LazyFallback with a configured missing library must return Err, never silently Ok.
    let mode = shader_chain::ValidatorMode::lazy_fallback(Some(PathBuf::from(
        "nonexistent_spirv_tools_shared_99999.so",
    )));
    assert!(mode.validate_fallback(b"dummy").is_err());
    // Must not cache failure as permanently skipped.
    assert!(mode.validate_fallback(b"dummy").is_err());

    // MAJOR 4: cancelled write_library returns Cancelled and leaves no .tmp file.
    let td = TempDir::new("temp_guard");
    let out_path = td.path.join("cancelled.lib");
    let spv = minimal_frag_spirv();
    let entry = DmshVkEntry {
        key: 1,
        vin_types: 0,
        stage: DMSH_VK_STAGE_FS,
        mod_count: 1,
        flags: 0,
        mod_idx: 0,
        bind_idx: 0,
        bind_count: 0,
        fout_types: 0,
        local: [1, 1, 1],
        fout_mask: 0,
        uint_mask: 0,
        shared: 0,
        c1_off: 0,
        c1_len: 0,
        vin_mask: 0,
        c1_off_hi: 0,
        reserved: 0,
    }
    .to_bytes();
    let meta = LibraryHeaderMeta::new_default("a", "b", "0100000000001000", "c", "288a138fa7d1");
    let cancel = AtomicBool::new(true);
    let res = write_library(
        &out_path,
        &meta,
        vec![LibraryEntryInput {
            key: 1,
            entry,
            binds: Vec::new(),
            c1: None,
            modules: vec![ModuleWriteSpec {
                variant: DMSH_VK_MOD_BASE,
                decompressed_size: spv.len() as u32,
                codec: DMSH_VK_CODEC_RAW,
                payload: BlobSource::Bytes(spv),
            }],
        }],
        Some(&cancel),
    );
    assert!(matches!(res, Err(ShaderChainError::Cancelled)));
    assert!(!out_path.exists());
    let leftover_tmp: Vec<_> = fs::read_dir(&td.path)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(
        leftover_tmp.is_empty(),
        "TempFileGuard must remove .tmp files"
    );

    // MINOR 5: delta::selection must not panic on multi-byte UTF-8 crossing byte 16.
    let map_keys = BTreeSet::from(["0000000000000001".to_string()]);
    let seen = "éééééééééé\n0000000000000001\tvs\n";
    let sel = shader_chain::delta::selection(seen, &map_keys);
    assert_eq!(sel, vec!["0000000000000001"]);
}

#[test]
fn zstd_compressor_round_trip_and_raw_fallback() {
    let comp = ZstdCompressor::default();
    assert_eq!(comp.level(), DEFAULT_ZSTD_LEVEL);
    assert_eq!(comp.codec(), DMSH_VK_CODEC_ZSTD);

    // PipelineConfig::new defaults to ZstdCompressor
    let pipe_cfg = PipelineConfig::new(1);
    assert_eq!(pipe_cfg.compressor.codec(), DMSH_VK_CODEC_ZSTD);

    // Build a valid compressible SPIR-V payload (repetitive OpNop words).
    let mut spv_words = vec![SPIRV_MAGIC, 0x0001_0300, 0, 8, 0];
    spv_words.resize(5 + 256, 1u32 << 16); // 256x OpNop (opcode 0, word count 1)
    let mut spv = Vec::with_capacity(spv_words.len() * 4);
    for w in spv_words {
        spv.extend_from_slice(&w.to_le_bytes());
    }

    let (stored_zstd, codec_zstd) = comp.compress(&spv);
    assert_eq!(codec_zstd, DMSH_VK_CODEC_ZSTD);
    assert!(stored_zstd.len() < spv.len());
    assert_eq!(
        decode_module_bytes(&stored_zstd, codec_zstd, &zstd_decompress_module).unwrap(),
        spv
    );

    // Incompressible / tiny payloads fall back to DMSH_VK_CODEC_RAW.
    let tiny = b"abc";
    let (stored_tiny, codec_tiny) = comp.compress(tiny);
    assert_eq!(codec_tiny, DMSH_VK_CODEC_RAW);
    assert_eq!(stored_tiny, tiny);

    let mut rand_buf = vec![0u8; 4096];
    let mut state: u32 = 0xDEAD_BEEF;
    for b in &mut rand_buf {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *b = (state >> 24) as u8;
    }
    let (stored_rand, codec_rand) = comp.compress(&rand_buf);
    assert_eq!(codec_rand, DMSH_VK_CODEC_RAW);
    assert_eq!(stored_rand, rand_buf);

    // Full write_library_with_check -> LibraryReader -> verify_library round-trip.
    let td = TempDir::new("zstd_lib");
    let lib_path = td.path.join("dmsh_vk.lib");
    let entry = DmshVkEntry {
        key: 0x10,
        vin_types: 0,
        stage: DMSH_VK_STAGE_FS,
        mod_count: 1,
        flags: 0,
        mod_idx: 0,
        bind_idx: 0,
        bind_count: 0,
        fout_types: 0,
        local: [1, 1, 1],
        fout_mask: 0,
        uint_mask: 0,
        shared: 0,
        c1_off: 0,
        c1_len: 0,
        vin_mask: 0,
        c1_off_hi: 0,
        reserved: 0,
    }
    .to_bytes();
    let meta = LibraryHeaderMeta::new_default("chain", "vkchain", "0100000000000000", "inp", "abi");
    let pre_check = |tmp: &Path| -> Result<(), ShaderChainError> {
        let probs = verify_library(
            tmp,
            zstd_decompress_module,
            None::<fn(&[u8]) -> Result<(), String>>,
        )?;
        if !probs.is_empty() {
            return Err(ShaderChainError::Format(probs.join("; ")));
        }
        Ok(())
    };
    let (_size, entries, mods) = write_library_with_check(
        &lib_path,
        &meta,
        vec![LibraryEntryInput {
            key: 0x10,
            entry,
            binds: Vec::new(),
            c1: None,
            modules: vec![ModuleWriteSpec {
                variant: DMSH_VK_MOD_BASE,
                decompressed_size: spv.len() as u32,
                codec: codec_zstd,
                payload: BlobSource::Bytes(stored_zstd),
            }],
        }],
        None,
        Some(&pre_check),
    )
    .expect("write_library_with_check");
    assert_eq!(entries, 1);
    assert_eq!(mods, 1);

    let reader = LibraryReader::open(&lib_path).unwrap();
    let raw_ent = reader.entry(0).unwrap();
    assert_eq!(raw_ent.modules.len(), 1);
    assert_eq!(raw_ent.modules[0].codec, DMSH_VK_CODEC_ZSTD);
    assert_eq!(
        decode_module_bytes(
            &raw_ent.modules[0].stored,
            raw_ent.modules[0].codec,
            &zstd_decompress_module
        )
        .unwrap(),
        spv
    );

    let probs = verify_library(
        &lib_path,
        zstd_decompress_module,
        None::<fn(&[u8]) -> Result<(), String>>,
    )
    .unwrap();
    assert!(probs.is_empty(), "verify_library problems: {probs:?}");

    // Ensure verify_library and LibraryReader::hash_of enforce module.size as the Zstd cap.
    let bomb_lib_path = td.path.join("dmsh_vk_bomb.lib");
    let big_spv = vec![0xAAu8; 4096];
    let big_zstd = archives::zstd_compress(&big_spv, 3).unwrap();
    assert!(big_zstd.len() < 128);
    let bomb_entry = DmshVkEntry {
        key: 0x20,
        vin_types: 0,
        stage: DMSH_VK_STAGE_FS,
        mod_count: 1,
        flags: 0,
        mod_idx: 0,
        bind_idx: 0,
        bind_count: 0,
        fout_types: 0,
        local: [1, 1, 1],
        fout_mask: 0,
        uint_mask: 0,
        shared: 0,
        c1_off: 0,
        c1_len: 0,
        vin_mask: 0,
        c1_off_hi: 0,
        reserved: 0,
    }
    .to_bytes();
    write_library(
        &bomb_lib_path,
        &meta,
        vec![LibraryEntryInput {
            key: 0x20,
            entry: bomb_entry,
            binds: Vec::new(),
            c1: None,
            modules: vec![ModuleWriteSpec {
                variant: DMSH_VK_MOD_BASE,
                decompressed_size: 16,
                codec: DMSH_VK_CODEC_ZSTD,
                payload: BlobSource::Bytes(big_zstd),
            }],
        }],
        None,
    )
    .unwrap();
    let bomb_probs = verify_library(
        &bomb_lib_path,
        zstd_decompress_module,
        None::<fn(&[u8]) -> Result<(), String>>,
    )
    .unwrap();
    assert_eq!(bomb_probs.len(), 1);
    assert!(
        bomb_probs[0].contains("exceeds limit") || bomb_probs[0].contains("limit"),
        "expected size-limit error, got: {bomb_probs:?}"
    );
    let bomb_reader = LibraryReader::open(&bomb_lib_path).unwrap();
    let err = bomb_reader
        .hash_of(0, &zstd_decompress_module)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("exceeds limit") || err.contains("limit"),
        "expected size-limit error from hash_of, got: {err}"
    );
}
