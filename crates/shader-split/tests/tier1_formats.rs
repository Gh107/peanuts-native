// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Synthetic fixture and Python cross-parity tests for Tier-1 streaming container scanners:
// CRI CPK, Monolith Soft ARH1/ARH2/ARD/HCPS, Unreal Engine 3, and Koei Tecmo SPKG/IDRK/PDRK.

use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;

use archives::arh::{build_arh1, build_arh2, build_cmp_zlib, build_xbc1};
use archives::cpk::{build_cpk, CpkBuildEntry};
use archives::ktgl::{
    build_idrk_entry, build_kt_gz, build_kt_zl, decompress_kt_zl, DOK_MAGIC, G2S_MAGIC, PDRK_MAGIC,
    SPKG_MAGIC,
};
use archives::lz4_block::compress_lz4_block;
use archives::nx::read_at::ReadAt;
use archives::ue3::{build_ue3_chunk, BMSG_MAGIC, DNBC_MAGIC, UE3_TAG};
use archives::ArchiveError;
use shader_split::scanner::{ScanContext, ScannerRegistry};
use shader_split::types::{CS_MAGIC, CTL_MAGIC, GFX_MAGIC, GLSLC_MAGIC};
use shader_split::{
    scan_directory, scan_reader, skey, ShaderCollector, SplitConfig, SplitError,
    DEFAULT_MAX_BLOB_BYTES,
};

fn make_ps_shader(seed: u32, code_len: usize) -> (Vec<u8>, Vec<u8>) {
    make_stage_shader(5, seed, code_len)
}

fn make_stage_shader(sph_stage: u32, seed: u32, code_len: usize) -> (Vec<u8>, Vec<u8>) {
    let mut code = vec![0u8; code_len];
    code[0..4].copy_from_slice(&GFX_MAGIC);
    code[0x30..0x34].copy_from_slice(&(sph_stage << 10).to_le_bytes());
    code[0x80..0x84].copy_from_slice(&seed.to_le_bytes());

    let mut ctl = vec![0u8; 0x880];
    ctl[0..4].copy_from_slice(&CTL_MAGIC);
    ctl[0x20..0x24].copy_from_slice(&(0x880u32).to_le_bytes());
    ctl[0x704..0x708].copy_from_slice(&(code_len as u32).to_le_bytes());
    ctl[0x7d0..0x7e8].fill((seed & 0xff) as u8);
    (ctl, code)
}

fn make_cs_shader(seed: u32, code_len: usize) -> (Vec<u8>, Vec<u8>) {
    let mut code = vec![0u8; code_len];
    code[0..4].copy_from_slice(&CS_MAGIC);
    code[0x40..0x44].copy_from_slice(&seed.to_le_bytes());

    let mut ctl = vec![0u8; 0x880];
    ctl[0..4].copy_from_slice(&CTL_MAGIC);
    ctl[0x20..0x24].copy_from_slice(&(0x880u32).to_le_bytes());
    ctl[0x704..0x708].copy_from_slice(&(code_len as u32).to_le_bytes());
    (ctl, code)
}

/// Wraps a single `(ctl, code)` pair in a minimal GLSLC compiler output container.
fn wrap_glslc(ctl: &[u8], code: &[u8]) -> Vec<u8> {
    let soff = 0x90 + 0x90; // header (0x90) + 1 section header (0x90)
    let ssz = ctl.len() + code.len();
    let total = soff + ssz;

    let mut out = vec![0u8; total];
    out[0..4].copy_from_slice(&GLSLC_MAGIC);
    out[0x44..0x48].copy_from_slice(&(total as u32).to_le_bytes());
    out[0x4c..0x50].copy_from_slice(&1u32.to_le_bytes()); // section count = 1

    // Section 0 header at 0x90:
    let s = 0x90;
    out[s..s + 4].copy_from_slice(&(ssz as u32).to_le_bytes());
    out[s + 4..s + 8].copy_from_slice(&(soff as u32).to_le_bytes());
    out[s + 8..s + 12].copy_from_slice(&0u32.to_le_bytes()); // type = 0 (shader)
    out[s + 0x30..s + 0x34].copy_from_slice(&0u32.to_le_bytes()); // ctl offset inside section
    out[s + 0x34..s + 0x38].copy_from_slice(&(ctl.len() as u32).to_le_bytes()); // code offset
    out[s + 0x38..s + 0x3c].copy_from_slice(&(code.len() as u32).to_le_bytes()); // code len
    out[s + 0x3c..s + 0x40].copy_from_slice(&(ctl.len() as u32).to_le_bytes()); // ctl len

    out[soff..soff + ctl.len()].copy_from_slice(ctl);
    out[soff + ctl.len()..soff + ssz].copy_from_slice(code);
    out
}

/// Builds a synthetic Monolith `HCPS` (version 1000) container with one SLCT and one VS+PS variant.
fn build_hcps_vs_ps(vs: (&[u8], &[u8]), ps: (&[u8], &[u8])) -> Vec<u8> {
    let mut ctls = Vec::new();
    ctls.extend_from_slice(vs.0);
    ctls.resize(ctls.len().next_multiple_of(8), 0);
    let vc = ctls.len() as u32;
    ctls.extend_from_slice(ps.0);
    ctls.resize(ctls.len().next_multiple_of(8), 0);
    let pc = ctls.len() as u32 - vc;

    let mut codes = Vec::new();
    codes.extend_from_slice(vs.1);
    let vs_len = vs.1.len() as u32;
    codes.extend_from_slice(ps.1);
    let ps_len = ps.1.len() as u32;

    // NVSD descriptor at offset 0x60 inside SLCT:
    // header (32 bytes) + 1 stage record (20 bytes) = 52 bytes.
    let mut nvsd = vec![0u8; 52];
    nvsd[24..28].copy_from_slice(&32u32.to_le_bytes()); // vo
    nvsd[28..32].copy_from_slice(&1u32.to_le_bytes()); // vn
    nvsd[32 + 4..32 + 8].copy_from_slice(&vs_len.to_le_bytes());
    nvsd[32 + 8..32 + 12].copy_from_slice(&ps_len.to_le_bytes());
    nvsd[32 + 12..32 + 16].copy_from_slice(&vc.to_le_bytes());
    nvsd[32 + 16..32 + 20].copy_from_slice(&pc.to_le_bytes());

    let mut slct = vec![0u8; 0x60];
    slct[0..4].copy_from_slice(b"SLCT");
    slct[16..20].copy_from_slice(&1u32.to_le_bytes()); // num variants
    slct[20..24].copy_from_slice(&72u32.to_le_bytes()); // ptr to variant descriptors
    slct[40..44].copy_from_slice(&0u32.to_le_bytes()); // ctl start
    slct[44..48].copy_from_slice(&(ctls.len() as u32).to_le_bytes());
    slct[48..52].copy_from_slice(&0u32.to_le_bytes()); // code start
    slct[52..56].copy_from_slice(&(codes.len() as u32).to_le_bytes());
    slct[72..76].copy_from_slice(&(0x60u32).to_le_bytes()); // po
    slct[76..80].copy_from_slice(&(nvsd.len() as u32).to_le_bytes()); // pn
    slct.extend_from_slice(&nvsd);

    let table_off = 72u32;
    let slct_off = table_off + 8;
    let code_off = slct_off + slct.len() as u32;
    let ctl_off = code_off + codes.len() as u32;

    let mut out = vec![0u8; 80];
    out[0..4].copy_from_slice(b"HCPS");
    out[4..8].copy_from_slice(&1000u32.to_le_bytes());
    out[8..12].copy_from_slice(&table_off.to_le_bytes());
    out[12..16].copy_from_slice(&1u32.to_le_bytes());
    out[24..28].copy_from_slice(&slct_off.to_le_bytes());
    out[28..32].copy_from_slice(&(slct.len() as u32).to_le_bytes());
    out[32..36].copy_from_slice(&code_off.to_le_bytes());
    out[36..40].copy_from_slice(&(codes.len() as u32).to_le_bytes());
    out[40..44].copy_from_slice(&ctl_off.to_le_bytes());
    out[44..48].copy_from_slice(&(ctls.len() as u32).to_le_bytes());
    // Table entry 0 points to SLCT offset 0 inside slcts section.
    out[72..76].copy_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&slct);
    out.extend_from_slice(&codes);
    out.extend_from_slice(&ctls);
    out
}

fn ue3_record(code: &[u8], ctl: &[u8], extra: bool) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&((code.len() + ctl.len() + 0x10) as u32).to_le_bytes());
    out.extend_from_slice(&(code.len() as u32).to_le_bytes());
    out.extend_from_slice(&(ctl.len() as u32).to_le_bytes());
    if extra {
        out.extend_from_slice(&0u32.to_le_bytes());
    }
    out.extend_from_slice(code);
    out.extend_from_slice(ctl);
    out
}

fn dnbc_block(code: &[u8], ctl: &[u8]) -> Vec<u8> {
    let extra = [0u8; 16];
    let mut out = Vec::new();
    out.extend_from_slice(&DNBC_MAGIC);
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(code.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(ctl.len() as u32).to_le_bytes());
    out.extend_from_slice(&(code.len() as u32).to_le_bytes());
    out.extend_from_slice(&(extra.len() as u32).to_le_bytes());
    out.extend_from_slice(&((code.len() + ctl.len()) as u32).to_le_bytes());
    out.extend_from_slice(code);
    out.extend_from_slice(ctl);
    out.extend_from_slice(&extra);
    out
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

/// Runs a small Python parity check against `packer/` using a synthetic profile (`DM_GAMES_DIR`).
/// Returns `None` if Python is unavailable.
fn run_python_parity(script: &str, args: &[&str]) -> Option<String> {
    let synth_games = temp_dir("py_synth_games");
    let synth_profile = synth_games.join("0000000000000000");
    std::fs::create_dir_all(&synth_profile).unwrap();
    std::fs::write(
        synth_profile.join("game.tsv"),
        "shader_note\tsynthetic parity fixture\n",
    )
    .unwrap();
    let res = Command::new("python")
        .env("PYTHONUTF8", "1")
        .env("DM_GAMES_DIR", &synth_games)
        .env("DM_GAME", "0000000000000000")
        .arg("-c")
        .arg(script)
        .args(args)
        .current_dir(repo_root())
        .output()
        .ok();
    let _ = std::fs::remove_dir_all(&synth_games);
    let out = res?;
    if !out.status.success() {
        panic!(
            "Python parity script failed (status {}):\nstdout: {}\nstderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn temp_dir(name: &str) -> PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("pn_tier1_{}_{}_{}", std::process::id(), n, name));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn scanner_registry_matches_all_tier1_heads() {
    let reg = ScannerRegistry::default_tier1();
    assert_eq!(reg.find("a.cpk", b"CPK \xff\x00\x00\x00", 1024).unwrap().name(), "cpk");
    assert_eq!(
        reg.find("asset.rdb.bin", b"IDRK0000\x00\x00\x00\x00", 1024).unwrap().name(),
        "kt_idrk"
    );
    assert_eq!(
        reg.find("0001.fdata", b"PDRK0000\x10\x00\x00\x00", 1024).unwrap().name(),
        "kt_idrk"
    );
    assert_eq!(reg.find("s.spkg", b"SPKG\x00\x00\x00\x00", 1024).unwrap().name(), "kt_spkg");
    assert_eq!(
        reg.find("s.gz", &65536u32.to_le_bytes(), 1024).unwrap().name(),
        "kt_spkg"
    );
    assert_eq!(reg.find("g.bin", b"BMSG\x00\x00\x00\x00", 1024).unwrap().name(), "ue3");
    let mut ue3_head = UE3_TAG.to_vec();
    ue3_head.extend_from_slice(&864u16.to_le_bytes());
    ue3_head.extend_from_slice(&0u16.to_le_bytes());
    assert_eq!(reg.find("c.xxx", &ue3_head, 1024).unwrap().name(), "ue3");
    let mut ue4_head = UE3_TAG.to_vec();
    ue4_head.extend_from_slice(&(-7i32).to_le_bytes());
    assert!(reg.find("c.uasset", &ue4_head, 1024).is_none());
    assert_eq!(reg.find("a.wismt", b"xbc1\x01\x00\x00\x00", 1024).unwrap().name(), "monolith_xbc");
}

#[test]
fn cpk_plain_and_masked_extract_and_python_parity() {
    let (ctl1, code1) = make_stage_shader(1, 0x1111, 0x100);
    let (ctl2, code2) = make_ps_shader(0x2222, 0x100);
    let k1 = skey(&ctl1, &code1, (0, 0));
    let k2 = skey(&ctl2, &code2, (0, 0));

    let g1 = wrap_glslc(&ctl1, &code1);
    let g2 = wrap_glslc(&ctl2, &code2);
    let dir = temp_dir("cpk");

    for masked in [false, true] {
        let cpk = build_cpk(
            &[
                CpkBuildEntry {
                    dir: "shader",
                    name: "vs_comp.bin",
                    data: &g1,
                    compress_crilayla: true,
                },
                CpkBuildEntry {
                    dir: "",
                    name: "ps_raw.bin",
                    data: &g2,
                    compress_crilayla: false,
                },
            ],
            masked,
        )
        .unwrap();

        let mut col = ShaderCollector::new(SplitConfig::default());
        scan_reader(
            Cursor::new(&cpk),
            cpk.len() as u64,
            "data.cpk",
            "/data.cpk",
            &mut col,
            DEFAULT_MAX_BLOB_BYTES,
        )
        .unwrap();
        let keys: Vec<String> = col.unique_shaders().keys().cloned().collect();
        assert_eq!(keys.len(), 2);
        assert!(keys.contains(&k1));
        assert!(keys.contains(&k2));

        // Verify ReadAt + ScannerRegistry::scan_range matches identically when embedded at offset 32.
        let mut padded = vec![0xabu8; 32];
        padded.extend_from_slice(&cpk);
        let reg = ScannerRegistry::default_tier1();
        let scanner = reg.find("data.cpk", &cpk[..8], cpk.len() as u64).unwrap();
        let mut col_ra = ShaderCollector::new(SplitConfig::default());
        let ctx = ScanContext {
            rel: "data.cpk",
            label: "/data.cpk",
            total_size: cpk.len() as u64,
            max_blob_bytes: DEFAULT_MAX_BLOB_BYTES,
            depth: 0,
        };
        scanner.scan_range(&padded as &dyn ReadAt, 32, &ctx, &mut col_ra).unwrap();
        assert_eq!(
            col_ra.unique_shaders().keys().collect::<Vec<_>>(),
            col.unique_shaders().keys().collect::<Vec<_>>()
        );

        let path = dir.join(if masked { "masked.cpk" } else { "plain.cpk" });
        std::fs::write(&path, &cpk).unwrap();
        let py_script = r#"
import hashlib, json, sys
sys.path.insert(0, 'packer')
import cpk
p = sys.argv[1]
es = cpk.files(p)
out = []
for e in es:
    d = cpk.read(p, e)
    out.append([e[0], len(d), hashlib.sha256(d).hexdigest()])
print(json.dumps(out))
"#;
        if let Some(json) = run_python_parity(py_script, &[path.to_str().unwrap()]) {
            let expected_h1 = {
                use sha2::{Digest, Sha256};
                hex::encode(Sha256::digest(&g1))
            };
            let expected_h2 = {
                use sha2::{Digest, Sha256};
                hex::encode(Sha256::digest(&g2))
            };
            assert!(json.contains(&format!("\"shader/vs_comp.bin\", {}, \"{expected_h1}\"", g1.len())), "{json}");
            assert!(json.contains(&format!("\"ps_raw.bin\", {}, \"{expected_h2}\"", g2.len())), "{json}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn arh1_and_arh2_hcps_xbc1_cmp_and_python_parity() {
    let (v_ctl, v_code) = make_stage_shader(1, 0x3333, 0x100);
    let (p_ctl, p_code) = make_ps_shader(0x4444, 0x100);
    let (c_ctl, c_code) = make_cs_shader(0x5555, 0x80);

    let hcps = build_hcps_vs_ps((&v_ctl, &v_code), (&p_ctl, &p_code));
    let xbc = build_xbc1(&hcps, 1);
    let glslc = wrap_glslc(&c_ctl, &c_code);
    let cmp = build_cmp_zlib(&glslc);

    let k_vs = skey(&v_ctl, &v_code, (0, 0));
    let k_ps = skey(&p_ctl, &p_code, (0, 0));
    let k_cs = skey(&c_ctl, &c_code, (0, 0));

    let (arh1, ard1) = build_arh1(&[("/shd/main.wishp", &xbc, true), ("/eff/cs.bin", &cmp, false)], 0x1234_5678);
    let (arh2, ard2) = build_arh2(&[(0xdead_beef_cafe_babe, &xbc), (0x0102_0304_0506_0708, &cmp)], 0x10);

    let dir = temp_dir("arh");
    for (tag, arh, ard) in [("arh1", &arh1, &ard1), ("arh2", &arh2, &ard2)] {
        let sub = dir.join(tag);
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("data.arh"), arh).unwrap();
        std::fs::write(sub.join("data.ard"), ard).unwrap();

        let mut col = ShaderCollector::new(SplitConfig::default());
        scan_directory(&sub, &mut col, DEFAULT_MAX_BLOB_BYTES).unwrap();
        assert!(col.unique_shaders().contains_key(&k_vs), "{tag} missing vs");
        assert!(col.unique_shaders().contains_key(&k_ps), "{tag} missing ps");
        assert!(col.unique_shaders().contains_key(&k_cs), "{tag} missing cs");

        let py_script = r#"
import json, sys
sys.path.insert(0, 'packer')
import shader_split as ss
arh_d = open(sys.argv[1], 'rb').read()
ard_d = open(sys.argv[2], 'rb').read()
ents = ss.arh_entries(arh_d)
found = []
for name, off, sz in ents:
    ss.monolith_shaders(ard_d[off:off+sz], '/data.ard' + name, found)
print(json.dumps(sorted(ss.skey(c, k) for _, _, c, k in found)))
"#;
        if let Some(json) = run_python_parity(
            py_script,
            &[
                sub.join("data.arh").to_str().unwrap(),
                sub.join("data.ard").to_str().unwrap(),
            ],
        ) {
            let mut want = vec![k_vs.clone(), k_ps.clone(), k_cs.clone()];
            want.sort();
            let got: Vec<String> = col.unique_shaders().keys().cloned().collect();
            assert_eq!(got, want);
            let want_json = format!("[\"{}\", \"{}\", \"{}\"]", want[0], want[1], want[2]);
            assert_eq!(json, want_json);
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ue3_bmsg_xxx_dnbc_and_python_parity() {
    let (v_ctl, v_code) = make_stage_shader(1, 0x6666, 0x100);
    let (p_ctl, p_code) = make_ps_shader(0x7777, 0x180);
    let k_vs = skey(&v_ctl, &v_code, (0, 0));
    let k_ps = skey(&p_ctl, &p_code, (0, 0));

    // 1. BMSG global shader cache
    let mut bmsg = BMSG_MAGIC.to_vec();
    bmsg.extend_from_slice(&[0u8; 12]);
    bmsg.extend_from_slice(&ue3_record(&v_code, &v_ctl, true));
    bmsg.extend_from_slice(&ue3_record(&p_code, &p_ctl, false));

    let mut col = ShaderCollector::new(SplitConfig::default());
    scan_reader(
        Cursor::new(&bmsg),
        bmsg.len() as u64,
        "GlobalShaderCache-Switch.bin",
        "/GlobalShaderCache-Switch.bin",
        &mut col,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap();
    assert!(col.unique_shaders().contains_key(&k_vs));
    assert!(col.unique_shaders().contains_key(&k_ps));

    // 2. Compressed .xxx package (zlib and LZ4 chunks + zero tail)
    let mut body = Vec::new();
    body.extend_from_slice(&ue3_record(&v_code, &v_ctl, false));
    body.extend_from_slice(&ue3_record(&p_code, &p_ctl, true));

    let mut summary = UE3_TAG.to_vec();
    summary.extend_from_slice(&864u16.to_le_bytes());
    summary.extend_from_slice(&0x80e3u16.to_le_bytes());
    summary.extend_from_slice(&[0u8; 16]);

    for mode in [1u8, 2] {
        let mut xxx = summary.clone();
        xxx.extend_from_slice(&build_ue3_chunk(&body, 0x400, mode));
        xxx.extend_from_slice(&[0u8; 0x80]);

        let mut col_x = ShaderCollector::new(SplitConfig::default());
        scan_reader(
            Cursor::new(&xxx),
            xxx.len() as u64,
            "CombinedShaderCache-Switch.xxx",
            "/CombinedShaderCache-Switch.xxx",
            &mut col_x,
            DEFAULT_MAX_BLOB_BYTES,
        )
        .unwrap();
        assert!(col_x.unique_shaders().contains_key(&k_vs));
        assert!(col_x.unique_shaders().contains_key(&k_ps));
    }

    // 3. DNBC (LZ4-compressed + raw)
    let b1 = dnbc_block(&v_code, &v_ctl);
    let b2 = dnbc_block(&p_code, &p_ctl);
    let z1 = compress_lz4_block(&b1);
    let mut dnbc = BMSG_MAGIC.to_vec();
    dnbc.extend_from_slice(&[0u8; 12]);
    dnbc.extend_from_slice(&(b1.len() as u32).to_le_bytes());
    dnbc.extend_from_slice(&(z1.len() as u32).to_le_bytes());
    dnbc.extend_from_slice(&z1);
    dnbc.extend_from_slice(&[0u8; 16]);
    dnbc.extend_from_slice(&b2);

    let mut col_d = ShaderCollector::new(SplitConfig::default());
    scan_reader(
        Cursor::new(&dnbc),
        dnbc.len() as u64,
        "GlobalShaderCache-NX.bin",
        "/GlobalShaderCache-NX.bin",
        &mut col_d,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap();
    assert!(col_d.unique_shaders().contains_key(&k_vs));
    assert!(col_d.unique_shaders().contains_key(&k_ps));

    // Python parity check for BMSG + zlib .xxx
    let dir = temp_dir("ue3");
    let bmsg_path = dir.join("g.bin");
    std::fs::write(&bmsg_path, &bmsg).unwrap();
    let mut xxx_z = summary;
    xxx_z.extend_from_slice(&build_ue3_chunk(&body, 0x400, 1));
    let xxx_path = dir.join("c.xxx");
    std::fs::write(&xxx_path, &xxx_z).unwrap();

    let py_script = r#"
import json, sys
sys.path.insert(0, 'packer')
import shader_split as ss
res = []
for p in sys.argv[1:]:
    d = open(p, 'rb').read()
    b = ss.ue3_body(d, p) if d[:4] == ss.UE3_TAG else d
    res.append(sorted(ss.skey(c, k) for _, _, c, k in ss.ue3_shaders(b, p)))
print(json.dumps(res))
"#;
    if let Some(json) = run_python_parity(
        py_script,
        &[bmsg_path.to_str().unwrap(), xxx_path.to_str().unwrap()],
    ) {
        let mut want = [k_vs, k_ps];
        want.sort();
        let one = format!("[\"{}\", \"{}\"]", want[0], want[1]);
        assert_eq!(json, format!("[{one}, {one}]"));
    }

    // Oodle chunk returns clean UnsupportedCompression error.
    let mut oodle_pkg = UE3_TAG.to_vec();
    oodle_pkg.extend_from_slice(&0x10000u32.to_le_bytes());
    oodle_pkg.extend_from_slice(&4u32.to_le_bytes());
    oodle_pkg.extend_from_slice(&16u32.to_le_bytes());
    oodle_pkg.extend_from_slice(&4u32.to_le_bytes());
    oodle_pkg.extend_from_slice(&16u32.to_le_bytes());
    oodle_pkg.extend_from_slice(&[0x8c, 0x0a, 0x00, 0x00]);
    let mut col_o = ShaderCollector::new(SplitConfig::default());
    let err = scan_reader(
        Cursor::new(&oodle_pkg),
        oodle_pkg.len() as u64,
        "o.xxx",
        "/o.xxx",
        &mut col_o,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap_err();
    assert!(matches!(
        err,
        SplitError::Archive(ArchiveError::UnsupportedCompression {
            format: "UE3",
            ref method,
        }) if method == "Oodle"
    ));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn loose_monolith_xbc1_and_hcps_dispatch_via_scan_blob_and_scan_reader() {
    let (v_ctl, v_code) = make_stage_shader(1, 0xaaaa, 0x100);
    let (p_ctl, p_code) = make_ps_shader(0xbbbb, 0x100);
    let k_vs = skey(&v_ctl, &v_code, (0, 0));
    let k_ps = skey(&p_ctl, &p_code, (0, 0));
    let hcps = build_hcps_vs_ps((&v_ctl, &v_code), (&p_ctl, &p_code));
    let xbc = build_xbc1(&hcps, 1);

    for (name, bytes) in [("loose.wishp", &hcps), ("loose.wismt", &xbc)] {
        let mut col_blob = ShaderCollector::new(SplitConfig::default());
        shader_split::scan_blob(bytes, name, &mut col_blob).unwrap();
        assert!(col_blob.unique_shaders().contains_key(&k_vs), "{name} blob missing vs");
        assert!(col_blob.unique_shaders().contains_key(&k_ps), "{name} blob missing ps");

        let mut col_rdr = ShaderCollector::new(SplitConfig::default());
        scan_reader(
            Cursor::new(bytes.as_slice()),
            bytes.len() as u64,
            name,
            &format!("/{name}"),
            &mut col_rdr,
            DEFAULT_MAX_BLOB_BYTES,
        )
        .unwrap();
        assert!(col_rdr.unique_shaders().contains_key(&k_vs), "{name} reader missing vs");
        assert!(col_rdr.unique_shaders().contains_key(&k_ps), "{name} reader missing ps");
    }
}

#[test]
fn arh_case_insensitive_pairing_and_orphan_fail_closed() {
    let (v_ctl, v_code) = make_stage_shader(1, 0xcccc, 0x100);
    let (p_ctl, p_code) = make_ps_shader(0xdddd, 0x100);
    let k_vs = skey(&v_ctl, &v_code, (0, 0));
    let k_ps = skey(&p_ctl, &p_code, (0, 0));
    let hcps = build_hcps_vs_ps((&v_ctl, &v_code), (&p_ctl, &p_code));
    let xbc = build_xbc1(&hcps, 1);
    let (arh2, ard2) = build_arh2(&[(0x1234, &xbc)], 0x10);

    // Uppercase .ARH sorts before lowercase .ard in ASCII; pre-pairing must still pair cleanly.
    let dir = temp_dir("arh_case_orphan");
    let paired = dir.join("paired");
    std::fs::create_dir_all(&paired).unwrap();
    std::fs::write(paired.join("data.ARH"), &arh2).unwrap();
    std::fs::write(paired.join("data.ard"), &ard2).unwrap();
    let mut col = ShaderCollector::new(SplitConfig::default());
    scan_directory(&paired, &mut col, DEFAULT_MAX_BLOB_BYTES).unwrap();
    assert!(col.unique_shaders().contains_key(&k_vs));
    assert!(col.unique_shaders().contains_key(&k_ps));

    // Orphan ARH2 index without sibling .ard must fail closed.
    let orphan = dir.join("orphan");
    std::fs::create_dir_all(&orphan).unwrap();
    std::fs::write(orphan.join("missing.arh"), &arh2).unwrap();
    let mut col_o = ShaderCollector::new(SplitConfig::default());
    let err = scan_directory(&orphan, &mut col_o, DEFAULT_MAX_BLOB_BYTES).unwrap_err();
    assert!(
        matches!(err, SplitError::MalformedContainer { ref reason, .. } if reason.contains("no ARD")),
        "expected orphan ARH fail-closed error, got {err:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn kt_zl_stage_package_scanner_and_python_parity() {
    let (v_ctl, v_code) = make_stage_shader(1, 0x8888, 0x100);
    let k_vs = skey(&v_ctl, &v_code, (0, 0));
    let raw = wrap_glslc(&v_ctl, &v_code);
    let zl = build_kt_zl(&raw, 0x8000);
    assert_eq!(decompress_kt_zl(&zl, 1024 * 1024).unwrap().unwrap(), raw);

    for rel in ["STAGE/ST110/ST110.pktf.ZL_", "STAGE/ST110/ST110.pktf.zl_"] {
        let mut col = ShaderCollector::new(SplitConfig::default());
        scan_reader(
            Cursor::new(&zl),
            zl.len() as u64,
            rel,
            &format!("/{rel}"),
            &mut col,
            DEFAULT_MAX_BLOB_BYTES,
        )
        .unwrap();
        assert!(col.unique_shaders().contains_key(&k_vs), "{rel}");
    }

    // Malformed `.zl_` data falls through to the loose scan of its original bytes.
    let mut bad = zl.clone();
    bad.pop();
    let mut col_bad = ShaderCollector::new(SplitConfig::default());
    scan_reader(
        Cursor::new(&bad),
        bad.len() as u64,
        "STAGE/ST110/ST110.pktf.ZL_",
        "/STAGE/ST110/ST110.pktf.ZL_",
        &mut col_bad,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap();
    assert!(col_bad.unique_shaders().is_empty());

    let mut col_raw = ShaderCollector::new(SplitConfig::default());
    scan_reader(
        Cursor::new(&raw),
        raw.len() as u64,
        "STAGE/ST110/ST110.pktf.ZL_",
        "/STAGE/ST110/ST110.pktf.ZL_",
        &mut col_raw,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap();
    assert!(col_raw.unique_shaders().contains_key(&k_vs));

    let reg = ScannerRegistry::default_tier1();
    let scanner = reg
        .find("STAGE/ST110/ST110.pktf.ZL_", &zl[..4], zl.len() as u64)
        .unwrap();
    assert_eq!(scanner.name(), "kt_zl");
    let mut cur = Cursor::new(&zl);
    let mut col_reg = ShaderCollector::new(SplitConfig::default());
    let ctx = ScanContext {
        rel: "STAGE/ST110/ST110.pktf.ZL_",
        label: "/STAGE/ST110/ST110.pktf.ZL_",
        total_size: zl.len() as u64,
        max_blob_bytes: DEFAULT_MAX_BLOB_BYTES,
        depth: 0,
    };
    scanner.scan_reader(&mut cur, &ctx, &mut col_reg).unwrap();
    assert!(col_reg.unique_shaders().contains_key(&k_vs));

    let dir = temp_dir("kt_zl");
    let zl_path = dir.join("ST110.pktf.ZL_");
    std::fs::write(&zl_path, &zl).unwrap();
    let py_script = r#"
import json, sys
sys.path.insert(0, 'packer')
import shader_split as ss
d = open(sys.argv[1], 'rb').read()
z = ss.kt_zl(d)
print(json.dumps({'len': len(z), 'prefix': z[:4].hex()}))
"#;
    if let Some(json) = run_python_parity(py_script, &[zl_path.to_str().unwrap()]) {
        assert!(json.contains(&format!("\"len\": {}", raw.len())), "{json}");
        assert!(
            json.contains(&format!("\"prefix\": \"{}\"", hex(&raw[..4]))),
            "{json}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn kt_spkg_kt_gz_and_idrk_pdrk_parity() {
    let (v_ctl, v_code) = make_stage_shader(1, 0x8888, 0x100);
    let (p_ctl, p_code) = make_ps_shader(0x9999, 0x100);
    let k_vs = skey(&v_ctl, &v_code, (0, 0));
    let k_ps = skey(&p_ctl, &p_code, (0, 0));

    let glslc_v = wrap_glslc(&v_ctl, &v_code);
    let glslc_p = wrap_glslc(&p_ctl, &p_code);

    // 1. SPKG + kt_gz
    let mut spkg = SPKG_MAGIC.to_vec();
    spkg.extend_from_slice(&G2S_MAGIC);
    spkg.extend_from_slice(&glslc_v);
    let kt_gz = build_kt_gz(&spkg, 0x10000);

    let mut col_s = ShaderCollector::new(SplitConfig::default());
    scan_reader(
        Cursor::new(&spkg),
        spkg.len() as u64,
        "test.spkg",
        "/test.spkg",
        &mut col_s,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap();
    assert!(col_s.unique_shaders().contains_key(&k_vs));

    let mut col_gz = ShaderCollector::new(SplitConfig::default());
    scan_reader(
        Cursor::new(&kt_gz),
        kt_gz.len() as u64,
        "test.gz",
        "/test.gz",
        &mut col_gz,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap();
    assert!(col_gz.unique_shaders().contains_key(&k_vs));

    // 2. PDRK + IDRK with stored, chunked zlib, new chunked zlib, new chunked LZ4, plus skipped non-shader.
    let mut g2s_payload = G2S_MAGIC.to_vec();
    g2s_payload.extend_from_slice(&glslc_v);
    let mut dok_payload = DOK_MAGIC.to_vec();
    dok_payload.extend_from_slice(&glslc_p);
    let skip_payload = b"TEXTURES_NOT_SHADERS_0123456789".repeat(4);

    let mut fdata = PDRK_MAGIC.to_vec();
    fdata.extend_from_slice(&0x10u64.to_le_bytes());
    fdata.extend_from_slice(&build_idrk_entry(&skip_payload, 1, 0x1111, 1));
    fdata.resize(fdata.len().next_multiple_of(16), 0);
    fdata.extend_from_slice(&build_idrk_entry(&g2s_payload, 2, 0x7bcd_279f, 0));
    fdata.resize(fdata.len().next_multiple_of(16), 0);
    fdata.extend_from_slice(&build_idrk_entry(&g2s_payload, 3, 0x7bcd_279f, 1));
    fdata.resize(fdata.len().next_multiple_of(16), 0);
    fdata.extend_from_slice(&build_idrk_entry(&dok_payload, 4, 0x20a6_a0bb, 2));
    fdata.resize(fdata.len().next_multiple_of(16), 0);
    fdata.extend_from_slice(&build_idrk_entry(&dok_payload, 5, 0x20a6_a0bb, 3));

    let mut col_i = ShaderCollector::new(SplitConfig::default());
    scan_reader(
        Cursor::new(&fdata),
        fdata.len() as u64,
        "0001.fdata",
        "/0001.fdata",
        &mut col_i,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap();
    assert!(col_i.unique_shaders().contains_key(&k_vs));
    assert!(col_i.unique_shaders().contains_key(&k_ps));

    let dir = temp_dir("ktgl");
    let fdata_path = dir.join("0001.fdata");
    std::fs::write(&fdata_path, &fdata).unwrap();
    let gz_path = dir.join("test.gz");
    std::fs::write(&gz_path, &kt_gz).unwrap();

    // Check Python parity for kt_gz and zlib/stored IDRK entries (skip LZ4 mode 3 if python lz4 isn't installed).
    let py_script = r#"
import json, sys
sys.path.insert(0, 'packer')
import shader_split as ss
gz_d = open(sys.argv[2], 'rb').read()
gz_dec = ss.kt_gz(gz_d)
found_gz = []
ss.kt_shaders(gz_d, '/test.gz', found_gz)
fd = open(sys.argv[1], 'rb').read()
ents = list(ss.idrk_entries(fd))
heads = []
for a, b, flags, n in ents:
    if (flags & 0x500000) == 0x500000:
        continue
    heads.append(ss.idrk_data(fd, a, b, flags, 4).decode('ascii', 'replace'))
print(json.dumps({
    'gz_len': len(gz_dec),
    'gz_keys': sorted(ss.skey(c, k) for _, _, c, k in found_gz),
    'idrk_count': len(ents),
    'heads': heads,
}))
"#;
    if let Some(json) = run_python_parity(
        py_script,
        &[fdata_path.to_str().unwrap(), gz_path.to_str().unwrap()],
    ) {
        assert!(json.contains(&format!("\"gz_len\": {}", spkg.len())), "{json}");
        assert!(json.contains(&format!("\"{k_vs}\"")), "{json}");
        assert!(json.contains("\"idrk_count\": 5"), "{json}");
        assert!(json.contains("\"_S2G\""), "{json}");
        assert!(json.contains("\"_DOK\""), "{json}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
