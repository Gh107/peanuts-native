// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
//
// Byte-for-byte Golden Parity & Streaming Benchmark comparing `crates/archives` (`uepak`, `cityhash`)
// against `packer/uepak.py`.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use archives::cityhash::city64;
use archives::uepak::{
    ShaderArchiveV2BuildMap, ShaderArchiveV2BuildShader, ShaderArchiveV2Payload,
    ShaderCodeArchiveV2Reader, UePakBuildCompression, UePakBuildEntry, UePakReader,
    build_shader_code_archive_v2, build_uepak_v4, build_uepak_v8, build_uepak_v11,
    find_aes_key_windows, parse_pak_footer,
};
use golden::{repo_root, resolve_python, sha256_hex};

static PARITY_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_work_dir(tag: &str) -> std::path::PathBuf {
    let seq = PARITY_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "peanuts_golden_uepak_{tag}_{}_{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Pure-Python FIPS-197 AES-256 ECB fallback shim used only when `_nxaes` is not built on Windows.
const PY_AES_SHIM: &str = r#"
class _PyAesShim:
    SBOX = (
        0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
        0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
        0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
        0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
        0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
        0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
        0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
        0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
        0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
        0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
        0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
        0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
        0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
        0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
        0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
        0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16,
    )
    INV = [0]*256
    for i, v in enumerate(SBOX): INV[v] = i
    @staticmethod
    def _xt(x): return ((x << 1) ^ (0x1b if (x >> 7) else 0)) & 0xff
    @classmethod
    def _mul(cls, x, y):
        r = 0
        while y:
            if y & 1: r ^= x
            x = cls._xt(x); y >>= 1
        return r
    M9 = [_mul.__func__(None, i, 9) for i in range(256)] if False else []
    @classmethod
    def init(cls):
        if cls.M9: return
        cls.M9 = [cls._mul(i, 9) for i in range(256)]
        cls.M11 = [cls._mul(i, 11) for i in range(256)]
        cls.M13 = [cls._mul(i, 13) for i in range(256)]
        cls.M14 = [cls._mul(i, 14) for i in range(256)]
    @classmethod
    def ecb_decrypt(cls, key, data):
        cls.init()
        nk = len(key) // 4
        nr = nk + 6
        rk = bytearray(key) + bytearray(16 * (nr + 1) - len(key))
        rcon = 1
        for i in range(nk, 4 * (nr + 1)):
            t = list(rk[4*(i-1):4*i])
            if i % nk == 0:
                t = [cls.SBOX[t[1]] ^ rcon, cls.SBOX[t[2]], cls.SBOX[t[3]], cls.SBOX[t[0]]]
                rcon = cls._xt(rcon)
            elif nk > 6 and i % nk == 4:
                t = [cls.SBOX[x] for x in t]
            for j in range(4):
                rk[4*i + j] = rk[4*(i - nk) + j] ^ t[j]
        out = bytearray(len(data))
        INV, M9, M11, M13, M14 = cls.INV, cls.M9, cls.M11, cls.M13, cls.M14
        for off in range(0, len(data), 16):
            s = [data[off + i] ^ rk[16 * nr + i] for i in range(16)]
            for r in range(nr - 1, -1, -1):
                t = [0] * 16
                for c in range(4):
                    for row in range(4):
                        t[4 * ((c + row) & 3) + row] = INV[s[4 * c + row]]
                for i in range(16):
                    t[i] ^= rk[16 * r + i]
                if r == 0:
                    s = t
                    break
                for c in range(4):
                    a0, a1, a2, a3 = t[4*c], t[4*c+1], t[4*c+2], t[4*c+3]
                    s[4*c]   = M14[a0] ^ M11[a1] ^ M13[a2] ^ M9[a3]
                    s[4*c+1] = M9[a0]  ^ M14[a1] ^ M11[a2] ^ M13[a3]
                    s[4*c+2] = M13[a0] ^ M9[a1]  ^ M14[a2] ^ M11[a3]
                    s[4*c+3] = M11[a0] ^ M13[a1] ^ M9[a2]  ^ M14[a3]
            out[off:off+16] = bytes(s)
        return bytes(out)

def _install_aes_shim(uepak_mod):
    if sys.platform != 'darwin':
        try:
            import _nxaes
        except ImportError:
            uepak_mod._cc = _PyAesShim
"#;

#[test]
fn golden_parity_cityhash64_vs_python_uepak() {
    let python = resolve_python().expect("Python interpreter missing for golden parity tests");
    let work = temp_work_dir("city64");

    // Generate 350 deterministic inputs spanning 0..=300 bytes (every length 0..=300 + extra randoms)
    let mut inputs: Vec<Vec<u8>> = Vec::with_capacity(350);
    for len in 0..=300usize {
        let mut buf = Vec::with_capacity(len);
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15u64 ^ (len as u64);
        for _ in 0..len {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            buf.push((x >> 56) as u8);
        }
        inputs.push(buf);
    }
    for extra in 0..49usize {
        let len = (extra * 13 + 7) % 300;
        let buf: Vec<u8> = (0..len)
            .map(|j| ((j * 73 + extra * 19 + 5) & 0xff) as u8)
            .collect();
        inputs.push(buf);
    }

    let in_path = work.join("inputs.hex");
    let mut hex_lines = Vec::with_capacity(inputs.len());
    for inp in &inputs {
        hex_lines.push(hex::encode(inp));
    }
    std::fs::write(&in_path, hex_lines.join("\n")).unwrap();

    let py_code = r#"
import sys
from pathlib import Path
repo = Path(sys.argv[1])
sys.path.insert(0, str(repo / 'packer'))
import uepak
lines = Path(sys.argv[2]).read_text().splitlines()
out = [f"{uepak.city64(bytes.fromhex(h)):016x}" for h in lines]
Path(sys.argv[3]).write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
"#;
    let out_path = work.join("py_city64.txt");
    let res = Command::new(&python)
        .arg("-c")
        .arg(py_code)
        .arg(repo_root())
        .arg(&in_path)
        .arg(&out_path)
        .env("PYTHONUTF8", "1")
        .output()
        .expect("failed to execute python city64");
    assert!(
        res.status.success(),
        "python city64 failed: {}",
        String::from_utf8_lossy(&res.stderr)
    );

    let py_hashes: Vec<String> = std::fs::read_to_string(&out_path)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert_eq!(py_hashes.len(), inputs.len());

    for (idx, (inp, py_hex)) in inputs.iter().zip(py_hashes.iter()).enumerate() {
        let rs_hex = format!("{:016x}", city64(inp));
        assert_eq!(
            &rs_hex,
            py_hex,
            "CityHash64 mismatch at case {idx} (len {})",
            inp.len()
        );
    }
    println!(
        "[PARITY] CityHash64: {}/{} inputs byte-exact vs uepak.py:city64",
        inputs.len(),
        inputs.len()
    );
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn golden_parity_uepak_v4_v8_v11_and_shader_archive_v2() {
    let python = resolve_python().expect("Python interpreter missing for golden parity tests");
    let work = temp_work_dir("formats");

    let key: [u8; 32] = (0..32u8)
        .map(|i| i.wrapping_mul(11).wrapping_add(0x17))
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();

    let payload_a = b"V4_Stored_Config=True\n# comment\n".to_vec();
    let payload_b: Vec<u8> = (0..35_000u32).map(|i| ((i / 13) ^ (i & 7)) as u8).collect();
    let payload_c = b"V8_LZ4_ShaderPayload_Repeatable_".repeat(320);
    let payload_d = b"V11_Encrypted_LZ4_MultiBlock_".repeat(280);
    let payload_e = b"V11_Encrypted_Stored_Payload_0123456789ABCDEF!".to_vec();
    let payload_f = b"V11_OddBlockSize_Zlib_".repeat(220);

    // 1. v4 (Zlib + Stored)
    let v4_bytes = build_uepak_v4(
        "../../../",
        &[
            UePakBuildEntry {
                path: "Game/Config/Default.ini",
                data: &payload_a,
                compression: UePakBuildCompression::None,
                encrypted: false,
                block_size: 0x10000,
            },
            UePakBuildEntry {
                path: "Game/Content/Maps/Level0.umap",
                data: &payload_b,
                compression: UePakBuildCompression::Zlib,
                encrypted: false,
                block_size: 4096,
            },
        ],
        false,
        None,
    )
    .unwrap();

    // 2. v8 (LZ4 + Zlib)
    let v8_bytes = build_uepak_v8(
        "../../../",
        &[
            UePakBuildEntry {
                path: "Engine/Shaders/Global.bin",
                data: &payload_c,
                compression: UePakBuildCompression::Lz4,
                encrypted: false,
                block_size: 4096,
            },
            UePakBuildEntry {
                path: "Game/Assets/Tex.uexp",
                data: &payload_b,
                compression: UePakBuildCompression::Zlib,
                encrypted: false,
                block_size: 8192,
            },
        ],
        false,
        None,
    )
    .unwrap();

    // 3. v11 (Stored + Zlib + LZ4 + AES-256 encrypted index/blocks + deleted tombstones)
    let v11_deleted = ["Game/Old/RemovedA.uasset", "Engine/Obsolete.ini"];
    let v11_bytes = build_uepak_v11(
        "../../../",
        &[
            UePakBuildEntry {
                path: "Game/Config/EncStored.bin",
                data: &payload_e,
                compression: UePakBuildCompression::None,
                encrypted: true,
                block_size: 0x10000,
            },
            UePakBuildEntry {
                path: "Game/Content/ShaderArchive-Main.bin",
                data: &payload_d,
                compression: UePakBuildCompression::Lz4,
                encrypted: true,
                block_size: 2048,
            },
            UePakBuildEntry {
                path: "Game/Content/OddBlock.dat",
                data: &payload_f,
                compression: UePakBuildCompression::Zlib,
                encrypted: false,
                block_size: 3000,
            },
        ],
        &v11_deleted,
        true,
        Some(&key),
    )
    .unwrap();

    // 4. .ushaderbytecode v2 (Stored + LZ4 LSLG records)
    let mut lslg_vs = b"LSLGSV\x00\x00/Engine/Private/BasePass.usf:MainVS\x00".to_vec();
    lslg_vs.extend_from_slice(&[0xABu8; 256]);
    let mut lslg_ps = b"LSLGSP\x00\x00/Engine/Private/BasePass.usf:MainPS\x00".to_vec();
    lslg_ps.extend_from_slice(&b"REPEAT_SHADER_CODE_0123456789ABCDEF".repeat(30));

    let usb_bytes = build_shader_code_archive_v2(
        &[ShaderArchiveV2BuildMap {
            hash: [0x11u8; 20],
            shader_indices: vec![0, 1],
        }],
        &[
            ShaderArchiveV2BuildShader {
                hash: [0x22u8; 20],
                payload: ShaderArchiveV2Payload::Stored(&lslg_vs),
                frequency: 0,
            },
            ShaderArchiveV2BuildShader {
                hash: [0x33u8; 20],
                payload: ShaderArchiveV2Payload::Lz4(&lslg_ps),
                frequency: 3,
            },
        ],
    );

    let v4_path = work.join("test_v4.pak");
    let v8_path = work.join("test_v8.pak");
    let v11_path = work.join("test_v11.pak");
    let usb_path = work.join("test_v2.ushaderbytecode");
    let report_path = work.join("py_report.txt");
    std::fs::write(&v4_path, &v4_bytes).unwrap();
    std::fs::write(&v8_path, &v8_bytes).unwrap();
    std::fs::write(&v11_path, &v11_bytes).unwrap();
    std::fs::write(&usb_path, &usb_bytes).unwrap();

    let py_code = format!(
        r#"{PY_AES_SHIM}
import hashlib, sys
from pathlib import Path
repo = Path(sys.argv[1])
sys.path.insert(0, str(repo / 'packer'))
import uepak
_install_aes_shim(uepak)

lines = []
for tag, ppath, key in (
    ('v4', sys.argv[2], None),
    ('v8', sys.argv[3], None),
    ('v11', sys.argv[4], bytes.fromhex(sys.argv[5])),
):
    pk = uepak.Pak(ppath, key)
    lines.append(f"pak\t{{tag}}\tver={{pk.version}}\tmount={{pk.mount}}\tdeleted={{','.join(sorted(pk.deleted))}}")
    for name in sorted(pk.files):
        e = pk.entry(name)
        data = pk.read(name)
        h = hashlib.sha256(data).hexdigest()
        lines.append(f"file\t{{tag}}\t{{name}}\t{{e['raw']}}\t{{e['size']}}\t{{e['method']}}\t{{int(bool(e['encrypted']))}}\t{{len(e['blocks'])}}\t{{h}}")

usb = Path(sys.argv[6]).read_bytes()
a = uepak.archive(usb)
raws = uepak.lz4_shaders(usb, a)
lines.append(f"usb\tmaps={{len(a['maps'])}}\tshaders={{len(a['shaders'])}}\tindices={{','.join(map(str, a['indices']))}}")
for idx, ((off, sz, raw, fr), dec) in enumerate(zip(a['shaders'], raws)):
    lines.append(f"shader\t{{idx}}\t{{off}}\t{{sz}}\t{{raw}}\t{{fr}}\t{{hashlib.sha256(dec).hexdigest()}}")

Path(sys.argv[7]).write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
"#
    );

    let out = Command::new(&python)
        .arg("-c")
        .arg(&py_code)
        .arg(repo_root())
        .arg(&v4_path)
        .arg(&v8_path)
        .arg(&v11_path)
        .arg(hex::encode(key))
        .arg(&usb_path)
        .arg(&report_path)
        .env("PYTHONUTF8", "1")
        .output()
        .expect("failed to execute python uepak parity");
    assert!(
        out.status.success(),
        "python uepak parity failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    type PakCase<'a> = (&'a str, &'a [u8], Option<[u8; 32]>);
    let mut rs_lines = Vec::new();
    let cases: [PakCase<'_>; 3] = [
        ("v4", &v4_bytes, None),
        ("v8", &v8_bytes, None),
        ("v11", &v11_bytes, Some(key)),
    ];
    for (tag, bytes, k) in cases {
        let mut r = UePakReader::open_with_key(Cursor::new(bytes), k.as_ref()).unwrap();
        let deleted_csv = r
            .deleted_paths()
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join(",");
        rs_lines.push(format!(
            "pak\t{tag}\tver={}\tmount={}\tdeleted={deleted_csv}",
            r.version(),
            r.mount_point()
        ));
        let names: Vec<String> = r.file_names().into_iter().map(str::to_string).collect();
        for name in names {
            let e = r.entry(&name).unwrap();
            let data = r.read_entry_bounded(&name, 16 << 20).unwrap();
            rs_lines.push(format!(
                "file\t{tag}\t{name}\t{}\t{}\t{}\t{}\t{}\t{}",
                e.raw_size,
                e.stored_size,
                e.compression.as_str(),
                u8::from(e.encrypted),
                e.blocks.len(),
                sha256_hex(&data)
            ));
        }
    }

    // Verify find_aes_key_windows discovers the exact v11 key from a synthetic image
    let v11_footer =
        parse_pak_footer(&mut Cursor::new(&v11_bytes), v11_bytes.len() as u64).unwrap();
    let first_blk: [u8; 16] = v11_bytes
        [v11_footer.index_offset as usize..v11_footer.index_offset as usize + 16]
        .try_into()
        .unwrap();
    let mut synth_img = vec![0u8; 0x2000];
    synth_img[0x1200..0x1220].copy_from_slice(&key);
    assert_eq!(
        find_aes_key_windows(&synth_img, 0x1000, 0x2000, &first_blk, &[]),
        Some(key)
    );

    let mut usb_r = ShaderCodeArchiveV2Reader::open(Cursor::new(&usb_bytes)).unwrap();
    let idx_csv = usb_r
        .shader_indices()
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    rs_lines.push(format!(
        "usb\tmaps={}\tshaders={}\tindices={idx_csv}",
        usb_r.shader_map_entries().len(),
        usb_r.shader_count()
    ));
    let sh_entries = usb_r.shader_entries().to_vec();
    for (idx, se) in sh_entries.iter().enumerate() {
        let dec = usb_r.read_shader_decoded(idx, 16 << 20).unwrap();
        rs_lines.push(format!(
            "shader\t{idx}\t{}\t{}\t{}\t{}\t{}",
            se.offset,
            se.size,
            se.raw_size,
            se.frequency,
            sha256_hex(&dec)
        ));
    }

    let py_report = std::fs::read_to_string(&report_path).unwrap();
    let rs_report = format!("{}\n", rs_lines.join("\n"));
    assert_eq!(
        rs_report, py_report,
        "UEPak / ShaderCodeArchiveV2 parity mismatch"
    );
    println!(
        "[PARITY] v4 + v8 + v11 (AES-256 + tombstones) + .ushaderbytecode v2: 100% byte-identical"
    );

    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn golden_benchmark_uepak_1000_entries_rust_vs_python() {
    let python = resolve_python().expect("Python interpreter missing for golden benchmark");
    let work = temp_work_dir("bench1000");

    // 1,000 multi-block entries (4 x 4 KiB blocks = 16 KiB uncompressed per entry => ~16 MiB total payload)
    let mut payloads: Vec<(String, Vec<u8>)> = Vec::with_capacity(1000);
    for i in 0..1000usize {
        let mut data = Vec::with_capacity(16 * 1024);
        let pattern = format!("ENTRY_{i:04}_SHADER_BLOCK_DATA_0123456789ABCDEF_");
        while data.len() < 16 * 1024 {
            data.extend_from_slice(pattern.as_bytes());
        }
        data.truncate(16 * 1024);
        payloads.push((
            format!("Game/Shaders/Batch_{:02}/item_{i:04}.bin", i / 50),
            data,
        ));
    }

    let build_entries: Vec<UePakBuildEntry<'_>> = payloads
        .iter()
        .enumerate()
        .map(|(i, (path, data))| UePakBuildEntry {
            path: path.as_str(),
            data: data.as_slice(),
            compression: if i % 2 == 0 {
                UePakBuildCompression::Zlib
            } else {
                UePakBuildCompression::Lz4
            },
            encrypted: false,
            block_size: 4096,
        })
        .collect();

    let pak_bytes = build_uepak_v11("../../../", &build_entries, &[], false, None).unwrap();
    let pak_path = work.join("bench_1000.pak");
    let py_hashes_path = work.join("py_hashes.txt");
    std::fs::write(&pak_path, &pak_bytes).unwrap();

    // Benchmark Rust streaming block-by-block through a single bounded sink buffer (never allocating 16 MiB)
    let t_rs = Instant::now();
    let mut rs_hashes = BTreeMap::new();
    let mut scratch_out = Vec::with_capacity(16 * 1024);
    let scratch_cap;
    {
        let f = std::fs::File::open(&pak_path).unwrap();
        let mut reader = UePakReader::open(std::io::BufReader::new(f)).unwrap();
        let names: Vec<String> = reader
            .file_names()
            .into_iter()
            .map(str::to_string)
            .collect();
        for name in names {
            scratch_out.clear();
            let n = reader
                .stream_entry_to(&name, &mut scratch_out, 1 << 20)
                .unwrap();
            assert_eq!(n, 16 * 1024);
            rs_hashes.insert(name, sha256_hex(&scratch_out));
        }
        scratch_cap = reader.scratch_capacity_bytes();
    }
    let rs_elapsed = t_rs.elapsed();
    assert!(
        scratch_cap <= 16 * 1024,
        "bounded scratch capacity {scratch_cap} exceeded 16 KiB"
    );

    // Benchmark Python uepak.Pak reading all 1,000 entries
    let py_code = r#"
import hashlib, sys, time
from pathlib import Path
repo = Path(sys.argv[1])
sys.path.insert(0, str(repo / 'packer'))
import uepak

t0 = time.perf_counter()
pk = uepak.Pak(sys.argv[2])
lines = []
for name in sorted(pk.files):
    h = hashlib.sha256(pk.read(name)).hexdigest()
    lines.append(f"{name}\t{h}")
dt = time.perf_counter() - t0
Path(sys.argv[3]).write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
print(f"{dt:.6f}")
"#;
    let out = Command::new(&python)
        .arg("-c")
        .arg(py_code)
        .arg(repo_root())
        .arg(&pak_path)
        .arg(&py_hashes_path)
        .env("PYTHONUTF8", "1")
        .output()
        .expect("failed to execute python uepak benchmark");
    assert!(
        out.status.success(),
        "python uepak benchmark failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let py_secs: f64 = String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .expect("invalid python timing stdout");

    let py_lines = std::fs::read_to_string(&py_hashes_path).unwrap();
    let rs_lines = rs_hashes
        .iter()
        .map(|(k, v)| format!("{k}\t{v}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    assert_eq!(
        rs_lines, py_lines,
        "1,000-entry pak parity mismatch vs Python"
    );

    println!(
        "[BENCH] 1,000-entry multi-block v11 pak ({} bytes on disk, 16 MiB raw, scratch_cap={} B): Rust {:.2} ms vs Python {:.2} ms ({:.2}x)",
        pak_bytes.len(),
        scratch_cap,
        rs_elapsed.as_secs_f64() * 1000.0,
        py_secs * 1000.0,
        py_secs / rs_elapsed.as_secs_f64().max(1e-9),
    );

    let _ = std::fs::remove_dir_all(&work);
}
