// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
//
// Golden parity and benchmark tests comparing Rust `archives::lzma_raw` + `archives::unityfs`
// byte-for-byte against `packer/unityfs.py`.

use std::io::Cursor;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use archives::lzma_raw::{
    DEFAULT_MAX_DICT_SIZE, decompress_unity_lzma, encode_lzma1_uncompressed_literals,
};
use archives::unityfs::{
    CLASS_SHADER, CLASS_TEXT_ASSET, CommonStringTable, SerializedFile, SynthSerializedObject,
    SynthSerializedType, TypeTreeCache, UnityFsBuildOptions, UnityFsCompression, UnityFsLimits,
    UnityFsReader, build_serialized_file, build_synthetic_shader_v17, build_synthetic_shader_v22,
    build_synthetic_subprogram, build_synthetic_text_asset, build_unityfs_bundle,
};
use golden::{repo_root, resolve_python, sha256_hex};

static PARITY_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_work_dir(tag: &str) -> std::path::PathBuf {
    let seq = PARITY_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "peanuts_golden_unityfs_{tag}_{}_{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn golden_parity_real_python_lzma1_streams() {
    let python = resolve_python().expect("Python interpreter missing for golden parity");
    let work = temp_work_dir("lzma1");

    struct LzmaCase(&'static str, Vec<u8>, u8, u8, u8, u32);
    // Mix of repetitive, structured, and pseudo-random payloads exercising all LZMA1 match/rep/literal paths.
    let cases = [
        LzmaCase("empty", Vec::new(), 3, 0, 2, 4096),
        LzmaCase("single", b"Q".to_vec(), 3, 0, 2, 4096),
        LzmaCase(
            "repetitive_shader_like",
            b"BNSHgrsc\x00\x00\x00\x00vec4 color = texture(tex, uv);\n".repeat(450),
            3,
            0,
            2,
            65536,
        ),
        LzmaCase(
            "lc3_lp1_pb1_mixed",
            (0..24_000u32)
                .map(|i| {
                    if i % 7 < 4 {
                        b"ABCD"[i as usize % 4]
                    } else {
                        ((i.wrapping_mul(1103515245).wrapping_add(12345)) >> 16) as u8
                    }
                })
                .collect(),
            3,
            1,
            1,
            32768,
        ),
        LzmaCase(
            "lc0_lp2_pb2_long_dist",
            (0..80_000u32)
                .map(|i| ((i % 257) ^ ((i / 97) & 0xFF)) as u8)
                .collect(),
            0,
            2,
            2,
            131072,
        ),
    ];

    let py_script = r#"
import lzma, struct, sys
from pathlib import Path

mode = sys.argv[1]
if mode == 'compress':
    raw = Path(sys.argv[2]).read_bytes()
    lc, lp, pb, ds = int(sys.argv[3]), int(sys.argv[4]), int(sys.argv[5]), int(sys.argv[6])
    prop = lc + 9 * lp + 45 * pb
    hdr = bytes([prop]) + struct.pack('<I', ds)
    comp = lzma.compress(raw, format=lzma.FORMAT_RAW, filters=[{
        'id': lzma.FILTER_LZMA1, 'dict_size': ds, 'lc': lc, 'lp': lp, 'pb': pb, 'preset': 6
    }])
    Path(sys.argv[7]).write_bytes(hdr + comp)
elif mode == 'decompress':
    blob = Path(sys.argv[2]).read_bytes()
    prop = blob[0]
    ds = struct.unpack_from('<I', blob, 1)[0]
    lc, lp, pb = prop % 9, (prop // 9) % 5, prop // 45
    dec = lzma.LZMADecompressor(lzma.FORMAT_RAW, filters=[{
        'id': lzma.FILTER_LZMA1, 'dict_size': ds, 'lc': lc, 'lp': lp, 'pb': pb
    }])
    Path(sys.argv[3]).write_bytes(dec.decompress(blob[5:]))
"#;

    for (idx, LzmaCase(name, plain, lc, lp, pb, dict_sz)) in cases.iter().enumerate() {
        let in_path = work.join(format!("in_{idx}.bin"));
        let comp_path = work.join(format!("comp_{idx}.lzma"));
        std::fs::write(&in_path, plain).unwrap();

        let out = Command::new(&python)
            .arg("-c")
            .arg(py_script)
            .arg("compress")
            .arg(&in_path)
            .arg(lc.to_string())
            .arg(lp.to_string())
            .arg(pb.to_string())
            .arg(dict_sz.to_string())
            .arg(&comp_path)
            .env("PYTHONUTF8", "1")
            .output()
            .expect("python lzma compress");
        assert!(
            out.status.success(),
            "python lzma compress failed on {name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        let py_lzma = std::fs::read(&comp_path).unwrap();
        let rs_decoded = decompress_unity_lzma(&py_lzma, plain.len() as u64, DEFAULT_MAX_DICT_SIZE)
            .unwrap_or_else(|e| panic!("Rust lzma_raw failed on {name}: {e}"));
        assert_eq!(
            sha256_hex(&rs_decoded),
            sha256_hex(plain),
            "Rust decode mismatch vs Python LZMA1 on {name}"
        );

        // Reverse check: Rust encoder -> Python lzma decompressor.
        let rs_encoded = encode_lzma1_uncompressed_literals(plain, *dict_sz, true);
        let rs_comp_path = work.join(format!("rs_comp_{idx}.lzma"));
        let py_dec_path = work.join(format!("py_dec_{idx}.bin"));
        std::fs::write(&rs_comp_path, &rs_encoded).unwrap();
        let out2 = Command::new(&python)
            .arg("-c")
            .arg(py_script)
            .arg("decompress")
            .arg(&rs_comp_path)
            .arg(&py_dec_path)
            .env("PYTHONUTF8", "1")
            .output()
            .expect("python lzma decompress");
        assert!(
            out2.status.success(),
            "python lzma decompress failed on {name}: {}",
            String::from_utf8_lossy(&out2.stderr)
        );
        let py_decoded = std::fs::read(&py_dec_path).unwrap();
        assert_eq!(
            sha256_hex(&py_decoded),
            sha256_hex(plain),
            "Python decode mismatch vs Rust LZMA1 encoder on {name}"
        );
    }

    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn golden_parity_unityfs_containers_and_serialized_shaders() {
    let python = resolve_python().expect("Python interpreter missing for golden parity");
    let work = temp_work_dir("bundles");
    let repo = repo_root();

    // Build synthetic main image with Unity common string table.
    let mut main_img = vec![0x00u8; 32];
    main_img
        .extend_from_slice(b"AABB\0AnimationClip\0AnimationCurve\0Shader\0TextAsset\0m_Name\0\0");
    let main_path = work.join("main.bin");
    std::fs::write(&main_path, &main_img).unwrap();
    let rs_common = CommonStringTable::from_main_image(&main_img).unwrap();

    // 1. SerializedFile v17 (pre-2019.3 Shader + TextAsset)
    let vs17 = build_synthetic_subprogram(
        201608170,
        1,
        &["SHADOWS_DEPTH"],
        &[],
        b"NVN_VS_17_CODE_0123",
    );
    let ps17 =
        build_synthetic_subprogram(201608170, 2, &["ALPHATEST_ON"], &[], b"NVN_PS_17_CODE_4567");
    let (tree17, hash17, sh17_payload) =
        build_synthetic_shader_v17("Legacy/Diffuse17", 18, &vs17, &ps17, true);
    let txt17_payload =
        build_synthetic_text_asset("shader.switch.vfxsb", b"GLSLC_PAYLOAD_V17", true);
    let sf17_bytes = build_serialized_file(
        17,
        true,
        "2017.4.28f1",
        true,
        &[
            SynthSerializedType {
                class_id: CLASS_SHADER,
                type_hash: hash17,
                tree: Some(tree17),
            },
            SynthSerializedType {
                class_id: CLASS_TEXT_ASSET,
                type_hash: [0x33; 16],
                tree: Some(archives::TypeTreeNode {
                    type_name: "TextAsset".to_string(),
                    name: "Base".to_string(),
                    byte_size: -1,
                    meta_flag: 0,
                    kids: Vec::new(),
                }),
            },
        ],
        &[
            SynthSerializedObject {
                path_id: 101,
                type_index: 0,
                payload: sh17_payload,
            },
            SynthSerializedObject {
                path_id: 102,
                type_index: 1,
                payload: txt17_payload,
            },
        ],
    )
    .unwrap();

    // 2. SerializedFile v22 (Unity 2022.3 multi-segment LZ4 Shader + TextAsset)
    let vs22 = build_synthetic_subprogram(
        202012090,
        1,
        &["INSTANCING_ON"],
        &[],
        b"NVN_VS_22_CODE_ABCD",
    );
    let ps22 =
        build_synthetic_subprogram(202012090, 2, &["_EMISSION"], &[], b"NVN_PS_22_CODE_EFGH");
    let (tree22, hash22, sh22_payload) = build_synthetic_shader_v22(
        "URP/Standard22",
        18,
        &vs22,
        &ps22,
        b"PARAMETER_BLOB_V22",
        true,
    );
    let txt22_payload = build_synthetic_text_asset("extra.txt", b"EXTRA_TEXT_22", true);
    let sf22_bytes = build_serialized_file(
        22,
        true,
        "2022.3.17f1",
        true,
        &[
            SynthSerializedType {
                class_id: CLASS_SHADER,
                type_hash: hash22,
                tree: Some(tree22),
            },
            SynthSerializedType {
                class_id: CLASS_TEXT_ASSET,
                type_hash: [0x44; 16],
                tree: Some(archives::TypeTreeNode {
                    type_name: "TextAsset".to_string(),
                    name: "Base".to_string(),
                    byte_size: -1,
                    meta_flag: 0,
                    kids: Vec::new(),
                }),
            },
        ],
        &[
            SynthSerializedObject {
                path_id: 201,
                type_index: 0,
                payload: sh22_payload,
            },
            SynthSerializedObject {
                path_id: 202,
                type_index: 1,
                payload: txt22_payload,
            },
        ],
    )
    .unwrap();

    let ress_blob = vec![0x7Eu8; 16 * 1024];

    // Bundle A: format 6, stored blocks + front info
    let bundle_fmt6_stored = build_unityfs_bundle(
        &UnityFsBuildOptions {
            format: 6,
            info_compression: UnityFsCompression::None,
            block_compression: UnityFsCompression::None,
            blocks_info_at_end: false,
            pad_block_start: false,
            block_size: 4096,
            ..Default::default()
        },
        &[
            ("archive:/CAB-17/CAB-17", &sf17_bytes),
            ("archive:/CAB-17/data.resS", &ress_blob),
        ],
    )
    .unwrap();

    // Bundle A2: format 7, LZ4 blocks, front info + start padding (flags & 0x200)
    let bundle_fmt7_lz4 = build_unityfs_bundle(
        &UnityFsBuildOptions {
            format: 7,
            info_compression: UnityFsCompression::Lz4,
            block_compression: UnityFsCompression::Lz4Hc,
            blocks_info_at_end: false,
            pad_block_start: true,
            block_size: 4096,
            ..Default::default()
        },
        &[
            ("archive:/CAB-7/CAB-17", &sf17_bytes),
            ("archive:/CAB-7/data.resS", &ress_blob),
        ],
    )
    .unwrap();

    // Bundle B: format 8, LZ4 blocks, trailing info (flags & 0x80) + start padding (flags & 0x200)
    let bundle_fmt8_lz4 = build_unityfs_bundle(
        &UnityFsBuildOptions {
            format: 8,
            info_compression: UnityFsCompression::Lz4,
            block_compression: UnityFsCompression::Lz4,
            blocks_info_at_end: true,
            pad_block_start: true,
            block_size: 4096,
            ..Default::default()
        },
        &[
            ("archive:/CAB-22/data.resS", &ress_blob),
            ("archive:/CAB-22/CAB-22", &sf22_bytes),
        ],
    )
    .unwrap();

    // Bundle C: format 8 built via Python using REAL stdlib `lzma` (with matches/reps) + flags 0x80 & 0x200!
    let sf17_path = work.join("sf17.bin");
    let sf22_path = work.join("sf22.bin");
    let ress_path = work.join("ress.bin");
    let py_lzma_bundle_path = work.join("py_lzma_fmt8.bundle");
    std::fs::write(&sf17_path, &sf17_bytes).unwrap();
    std::fs::write(&sf22_path, &sf22_bytes).unwrap();
    std::fs::write(&ress_path, &ress_blob).unwrap();

    let py_make_lzma_bundle = r#"
import lzma, struct, sys
from pathlib import Path

sf17 = Path(sys.argv[1]).read_bytes()
sf22 = Path(sys.argv[2]).read_bytes()
ress = Path(sys.argv[3]).read_bytes()
out_path = Path(sys.argv[4])

def lzma_unity(data):
    ds = 65536
    hdr = bytes([0x5d]) + struct.pack('<I', ds)
    return hdr + lzma.compress(data, format=lzma.FORMAT_RAW, filters=[{
        'id': lzma.FILTER_LZMA1, 'dict_size': ds, 'lc': 3, 'lp': 0, 'pb': 2, 'preset': 6
    }])

nodes = [
    ('archive:/CAB-lzma/CAB-17', sf17),
    ('archive:/CAB-lzma/data.resS', ress),
    ('archive:/CAB-lzma/CAB-22', sf22),
]
plain = b''.join(b for _, b in nodes)
chunk_sz = 8192
blocks = []
payload = bytearray()
for off in range(0, len(plain), chunk_sz):
    chunk = plain[off:off + chunk_sz]
    comp = lzma_unity(chunk)
    blocks.append((len(chunk), len(comp), 1))
    payload += comp

info = bytearray(b'\x00' * 16)
info += struct.pack('>i', len(blocks))
for u, c, fl in blocks:
    info += struct.pack('>IIH', u, c, fl)
info += struct.pack('>i', len(nodes))
cur = 0
for name, b in nodes:
    info += struct.pack('>qqI', cur, len(b), 4) + name.encode('utf-8') + b'\x00'
    cur += len(b)

usz = len(info)
info_comp = lzma_unity(bytes(info))
csz = len(info_comp)
flags = 1 | 0x40 | 0x80 | 0x200
hdr_pre = b'UnityFS\x00' + struct.pack('>I', 8) + b'5.x.x\x002022.3.17f1\x00'
hdr_len = (len(hdr_pre) + 20 + 15) & ~15
data_start = (hdr_len + 15) & ~15
total_sz = data_start + len(payload) + csz
out = bytearray(hdr_pre + struct.pack('>qIII', total_sz, csz, usz, flags))
out.extend(b'\x00' * (data_start - len(out)))
out.extend(payload)
out.extend(info_comp)
out_path.write_bytes(bytes(out))
"#;

    let mk_out = Command::new(&python)
        .arg("-c")
        .arg(py_make_lzma_bundle)
        .arg(&sf17_path)
        .arg(&sf22_path)
        .arg(&ress_path)
        .arg(&py_lzma_bundle_path)
        .env("PYTHONUTF8", "1")
        .output()
        .expect("python make lzma bundle");
    assert!(
        mk_out.status.success(),
        "python make lzma bundle failed: {}",
        String::from_utf8_lossy(&mk_out.stderr)
    );
    let bundle_fmt8_py_lzma = std::fs::read(&py_lzma_bundle_path).unwrap();

    let bundle_cases = [
        ("fmt6_stored", bundle_fmt6_stored),
        ("fmt7_lz4_front_pad", bundle_fmt7_lz4),
        ("fmt8_lz4_end_pad", bundle_fmt8_lz4),
        ("fmt8_py_lzma_end_pad", bundle_fmt8_py_lzma),
    ];

    let py_inspect = r#"
import hashlib, sys
from pathlib import Path
repo = Path(sys.argv[1])
sys.path.insert(0, str(repo / 'packer'))
import unityfs

def unity_stages(o):
    m = {}
    for sub in (o.get('m_ParsedForm') or {}).get('m_SubShaders', []):
        for p in sub.get('m_Passes', []):
            for field, st in (('progVertex', 'vs'), ('progFragment', 'ps'), ('progGeometry', 'gs'), ('progHull', 'hs'), ('progDomain', 'ds')):
                for sp in (p.get(field) or {}).get('m_SubPrograms', []):
                    m.setdefault(sp.get('m_BlobIndex'), st)
                for tier in (p.get(field) or {}).get('m_PlayerSubPrograms', []):
                    for sp in tier:
                        m.setdefault(sp.get('m_BlobIndex'), st)
    return m

def unity_code_blobs(o):
    progs = [p.get(f) or {} for sub in (o.get('m_ParsedForm') or {}).get('m_SubShaders', []) for p in sub.get('m_Passes', [])
             for f in ('progVertex', 'progFragment', 'progGeometry', 'progHull', 'progDomain')]
    if not any('m_ParameterBlobIndices' in p for p in progs):
        return None
    return {sp['m_BlobIndex'] for p in progs for tier in p.get('m_PlayerSubPrograms', []) for sp in tier}

common = unityfs.common_strings(Path(sys.argv[2]).read_bytes())
bundle_path = Path(sys.argv[3])
lines = []
with open(bundle_path, 'rb') as f:
    for node_path, data in unityfs.iter_bundle_files(f, only_serialized=False):
        lines.append(f"node\t{node_path}\t{len(data)}\t{hashlib.sha256(data).hexdigest()}")
        if unityfs.is_serialized(data):
            trees = {}
            for cid, pid, sh in unityfs.serialized_objects(data, common, {unityfs.CLASS_SHADER}, trees):
                name = sh.get('m_ParsedForm', {}).get('m_Name') or sh.get('m_Name', '?')
                only = unity_code_blobs(sh)
                stages = unity_stages(sh)
                for plat, k, sp in unityfs.shader_programs(sh, only):
                    ver, ptype, kw, lkw, code, _ = unityfs.subprogram(sp)
                    st = stages.get(k, '')
                    lines.append(f"sub\t{node_path}\t{pid}\t{name}\t{plat}\t{k}\t{st}\t{ver}\t{ptype}\t{','.join(kw)}\t{','.join(lkw)}\t{hashlib.sha256(code).hexdigest()}")
            for pid, nm, script in unityfs.text_assets(data, common):
                lines.append(f"text\t{node_path}\t{pid}\t{nm}\t{hashlib.sha256(script).hexdigest()}")
Path(sys.argv[4]).write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
"#;

    for (label, bundle_bytes) in &bundle_cases {
        let bpath = work.join(format!("{label}.bundle"));
        let rpt_path = work.join(format!("{label}.py.txt"));
        std::fs::write(&bpath, bundle_bytes).unwrap();

        let py_out = Command::new(&python)
            .arg("-c")
            .arg(py_inspect)
            .arg(&repo)
            .arg(&main_path)
            .arg(&bpath)
            .arg(&rpt_path)
            .env("PYTHONUTF8", "1")
            .output()
            .expect("python unityfs inspect");
        assert!(
            py_out.status.success(),
            "python unityfs inspect failed on {label}: {}",
            String::from_utf8_lossy(&py_out.stderr)
        );
        let py_report = std::fs::read_to_string(&rpt_path).unwrap();

        let mut reader = UnityFsReader::open(Cursor::new(bundle_bytes)).unwrap();
        let mut rs_lines = Vec::new();
        reader
            .stream_nodes(|node, r| {
                let mut data = Vec::new();
                r.read_to_end(&mut data)?;
                rs_lines.push(format!(
                    "node\t{}\t{}\t{}",
                    node.path,
                    data.len(),
                    sha256_hex(&data)
                ));
                if archives::is_serialized(&data) {
                    let mut trees = TypeTreeCache::new();
                    let sf = SerializedFile::parse(
                        &data,
                        &rs_common,
                        Some(&[CLASS_SHADER]),
                        Some(&mut trees),
                    )?;
                    for sh in sf.shaders(&data)? {
                        for sp in sh.subprograms(1 << 20)? {
                            let st = sp.stage.map_or("", |s| s.as_str());
                            rs_lines.push(format!(
                                "sub\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                                node.path,
                                sh.path_id,
                                sh.name,
                                sp.platform,
                                sp.blob_index,
                                st,
                                sp.version,
                                sp.program_type,
                                sp.keywords.join(","),
                                sp.local_keywords.join(","),
                                sha256_hex(&sp.code)
                            ));
                        }
                    }
                    for ta in sf.text_assets(&data)? {
                        rs_lines.push(format!(
                            "text\t{}\t{}\t{}\t{}",
                            node.path,
                            ta.path_id,
                            ta.name,
                            sha256_hex(&ta.script)
                        ));
                    }
                }
                Ok(())
            })
            .unwrap();
        let rs_report = format!("{}\n", rs_lines.join("\n"));
        assert_eq!(rs_report, py_report, "Golden parity mismatch on {label}");
    }

    // Negative parity: truncated / oversized inputs rejected by both Python and Rust.
    let truncated_lz4 = &bundle_cases[1].1[..bundle_cases[1].1.len() - 10];
    assert!(UnityFsReader::open(Cursor::new(truncated_lz4)).is_err());
    let tight_limits = UnityFsLimits {
        max_blocks_info_size: 8,
        ..Default::default()
    };
    assert!(
        UnityFsReader::open_with_limits(Cursor::new(&bundle_cases[1].1), tight_limits).is_err()
    );

    let py_neg = r#"
import sys
from pathlib import Path
repo = Path(sys.argv[1])
sys.path.insert(0, str(repo / 'packer'))
import unityfs
try:
    with open(sys.argv[2], 'rb') as f:
        list(unityfs.iter_bundle_files(f))
    sys.exit(1)
except Exception:
    sys.exit(0)
"#;
    let neg_path = work.join("trunc.bundle");
    std::fs::write(&neg_path, truncated_lz4).unwrap();
    let neg_out = Command::new(&python)
        .arg("-c")
        .arg(py_neg)
        .arg(&repo)
        .arg(&neg_path)
        .env("PYTHONUTF8", "1")
        .output()
        .unwrap();
    assert!(
        neg_out.status.success(),
        "python should reject truncated bundle"
    );

    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn benchmark_unityfs_multiblock_rust_vs_python() {
    let python = resolve_python().expect("Python interpreter missing for benchmark");
    let work = temp_work_dir("bench");
    let repo = repo_root();

    // Build a multi-block ~4 MiB bundle (32 x 128 KiB LZ4 blocks) + a 512 KiB LZMA bundle.
    let big_nodes: Vec<Vec<u8>> = (0..8)
        .map(|i| {
            let pattern = format!("SHADER_NODE_{i}_VEC4_TEX_COLOR_");
            let mut v = pattern.as_bytes().repeat(16_384); // ~512 KiB each -> 4 MiB total
            for (k, b) in v.iter_mut().enumerate().step_by(31) {
                *b ^= ((k + i) & 0xFF) as u8;
            }
            v
        })
        .collect();
    let node_refs: Vec<(&str, &[u8])> = big_nodes
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let name = match i {
                0 => "CAB-bench/node0",
                1 => "CAB-bench/node1",
                2 => "CAB-bench/node2",
                3 => "CAB-bench/node3",
                4 => "CAB-bench/node4",
                5 => "CAB-bench/node5",
                6 => "CAB-bench/node6",
                _ => "CAB-bench/node7",
            };
            (name, v.as_slice())
        })
        .collect();

    let lz4_bundle = build_unityfs_bundle(
        &UnityFsBuildOptions {
            format: 8,
            info_compression: UnityFsCompression::Lz4,
            block_compression: UnityFsCompression::Lz4,
            blocks_info_at_end: true,
            pad_block_start: true,
            block_size: 128 * 1024,
            ..Default::default()
        },
        &node_refs,
    )
    .unwrap();

    let lz4_path = work.join("bench_lz4.bundle");
    std::fs::write(&lz4_path, &lz4_bundle).unwrap();

    let t_rs = Instant::now();
    let mut rs_total_bytes = 0usize;
    let mut reader = UnityFsReader::open(Cursor::new(&lz4_bundle)).unwrap();
    reader
        .stream_nodes(|_, r| {
            let mut buf = Vec::new();
            r.read_to_end(&mut buf)?;
            rs_total_bytes += buf.len();
            Ok(())
        })
        .unwrap();
    let rs_elapsed = t_rs.elapsed();

    let py_bench = r#"
import sys, time
from pathlib import Path
repo = Path(sys.argv[1])
sys.path.insert(0, str(repo / 'packer'))
import unityfs

p = Path(sys.argv[2])
t0 = time.perf_counter()
total = 0
with open(p, 'rb') as f:
    for _, data in unityfs.iter_bundle_files(f, only_serialized=False):
        total += len(data)
dt = time.perf_counter() - t0
print(f"{total}\t{dt:.6f}")
"#;
    let py_t0 = Instant::now();
    let out = Command::new(&python)
        .arg("-c")
        .arg(py_bench)
        .arg(&repo)
        .arg(&lz4_path)
        .env("PYTHONUTF8", "1")
        .output()
        .expect("python bench");
    let py_wall = py_t0.elapsed();
    assert!(
        out.status.success(),
        "python bench failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut parts = stdout.trim().split('\t');
    let py_total: usize = parts.next().unwrap().parse().unwrap();
    let py_inner_s: f64 = parts.next().unwrap().parse().unwrap();
    assert_eq!(rs_total_bytes, py_total);

    eprintln!(
        "[unityfs benchmark] 4 MiB / {} blocks (LZ4): Rust={:.3} ms, Python(in-proc)={:.3} ms, Python(subprocess)={:.3} ms",
        reader.blocks().len(),
        rs_elapsed.as_secs_f64() * 1000.0,
        py_inner_s * 1000.0,
        py_wall.as_secs_f64() * 1000.0
    );

    // Also benchmark a multi-block real Python-LZMA bundle (512 KiB across 8 x 64 KiB LZMA blocks).
    let lzma_path = work.join("bench_lzma.bundle");
    let py_mk_lzma = r#"
import lzma, struct, sys
from pathlib import Path

plain = (b"SHADER_LZMA_BENCH_VEC4_TEXTURE_SAMPLE_0123456789ABCDEF\n" * 9500)[:512*1024]
chunk_sz = 65536
blocks = []
payload = bytearray()
for off in range(0, len(plain), chunk_sz):
    chunk = plain[off:off + chunk_sz]
    comp = bytes([0x5d]) + struct.pack('<I', 65536) + lzma.compress(
        chunk, format=lzma.FORMAT_RAW,
        filters=[{'id': lzma.FILTER_LZMA1, 'dict_size': 65536, 'lc': 3, 'lp': 0, 'pb': 2, 'preset': 6}],
    )
    blocks.append((len(chunk), len(comp), 1))
    payload += comp

info = bytearray(b'\x00' * 16) + struct.pack('>i', len(blocks))
for u, c, fl in blocks:
    info += struct.pack('>IIH', u, c, fl)
info += struct.pack('>i', 1) + struct.pack('>qqI', 0, len(plain), 4) + b'CAB-bench/lzma.bin\x00'
usz = len(info)
info_comp = bytes([0x5d]) + struct.pack('<I', 65536) + lzma.compress(
    bytes(info), format=lzma.FORMAT_RAW,
    filters=[{'id': lzma.FILTER_LZMA1, 'dict_size': 65536, 'lc': 3, 'lp': 0, 'pb': 2, 'preset': 6}],
)
csz = len(info_comp)
flags = 1 | 0x40 | 0x80 | 0x200
hdr_pre = b'UnityFS\x00' + struct.pack('>I', 8) + b'5.x.x\x002022.3.17f1\x00'
data_start = ((len(hdr_pre) + 20 + 15) & ~15)
total_sz = data_start + len(payload) + csz
out = bytearray(hdr_pre + struct.pack('>qIII', total_sz, csz, usz, flags))
out.extend(b'\x00' * (data_start - len(out)))
out.extend(payload)
out.extend(info_comp)
Path(sys.argv[1]).write_bytes(bytes(out))
"#;
    let mk_lzma_out = Command::new(&python)
        .arg("-c")
        .arg(py_mk_lzma)
        .arg(&lzma_path)
        .env("PYTHONUTF8", "1")
        .output()
        .expect("python make lzma bench");
    assert!(mk_lzma_out.status.success());
    let lzma_bytes = std::fs::read(&lzma_path).unwrap();

    let t_rs_lzma = Instant::now();
    let mut rs_lzma_total = 0usize;
    let mut r_lzma = UnityFsReader::open(Cursor::new(&lzma_bytes)).unwrap();
    r_lzma
        .stream_nodes(|_, r| {
            let mut buf = Vec::new();
            r.read_to_end(&mut buf)?;
            rs_lzma_total += buf.len();
            Ok(())
        })
        .unwrap();
    let rs_lzma_elapsed = t_rs_lzma.elapsed();

    let py_lzma_out = Command::new(&python)
        .arg("-c")
        .arg(py_bench)
        .arg(&repo)
        .arg(&lzma_path)
        .env("PYTHONUTF8", "1")
        .output()
        .expect("python lzma bench");
    assert!(py_lzma_out.status.success());
    let py_lzma_stdout = String::from_utf8_lossy(&py_lzma_out.stdout);
    let mut lp = py_lzma_stdout.trim().split('\t');
    let py_lzma_total: usize = lp.next().unwrap().parse().unwrap();
    let py_lzma_s: f64 = lp.next().unwrap().parse().unwrap();
    assert_eq!(rs_lzma_total, py_lzma_total);

    eprintln!(
        "[unityfs benchmark] 512 KiB / {} blocks (LZMA1): Rust={:.3} ms, Python(in-proc)={:.3} ms",
        r_lzma.blocks().len(),
        rs_lzma_elapsed.as_secs_f64() * 1000.0,
        py_lzma_s * 1000.0,
    );

    let _ = std::fs::remove_dir_all(&work);
}
