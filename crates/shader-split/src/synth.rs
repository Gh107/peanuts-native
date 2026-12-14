// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
//
// Synthetic Switch/NVN, GLSLC/DKSH, BNSH, BAHS, and SPIR-V shader blob builders
// for unit tests and golden byte-equivalence verification.

use crate::types::{
    ShaderStage, BAHS_MAGIC, BNSH_MAGIC, CS_MAGIC, CTL_MAGIC, GFX_MAGIC, GLSLC_MAGIC, GRSC_MAGIC,
    SPIRV_MAGIC,
};

/// Builds a synthetic `0x880`-byte NVN Maxwell control section.
pub fn build_nvn_ctl(
    code_len: u32,
    local_xyz: Option<[u32; 3]>,
    shared_mem: u32,
    tag: u32,
) -> Vec<u8> {
    let mut ctl = vec![0u8; 0x880];
    ctl[0..4].copy_from_slice(&CTL_MAGIC);
    ctl[4..8].copy_from_slice(&0x0001_0001u32.to_le_bytes());
    ctl[0x20..0x24].copy_from_slice(&0x880u32.to_le_bytes());
    ctl[0x30..0x34].copy_from_slice(&tag.to_le_bytes());
    ctl[0x700..0x704].copy_from_slice(&0x80u32.to_le_bytes());
    ctl[0x704..0x708].copy_from_slice(&code_len.to_le_bytes());
    if let Some([x, y, z]) = local_xyz {
        ctl[0x748..0x74c].copy_from_slice(&x.to_le_bytes());
        ctl[0x74c..0x750].copy_from_slice(&y.to_le_bytes());
        ctl[0x750..0x754].copy_from_slice(&z.to_le_bytes());
        ctl[0x754..0x758].copy_from_slice(&shared_mem.to_le_bytes());
    }
    ctl
}

/// Builds a synthetic NVN graphics code area (`0x30` header + `0x50` SPH + instructions).
pub fn build_nvn_gfx_code(
    stage: ShaderStage,
    ps_imap_word6: u32,
    instructions: &[u32],
) -> Vec<u8> {
    let sph_type: u32 = match stage {
        ShaderStage::Vs => 1,
        ShaderStage::Hs => 2,
        ShaderStage::Ds => 3,
        ShaderStage::Gs => 4,
        ShaderStage::Ps => 5,
        _ => panic!("not a graphics stage: {stage:?}"),
    };
    let mut code = vec![0u8; 0x80 + instructions.len() * 4];
    code[0..4].copy_from_slice(&GFX_MAGIC);
    let sph0 = (sph_type << 10) | 0x0061;
    code[0x30..0x34].copy_from_slice(&sph0.to_le_bytes());
    if stage == ShaderStage::Ps {
        code[0x30 + 24..0x30 + 28].copy_from_slice(&ps_imap_word6.to_le_bytes());
    }
    for (i, &w) in instructions.iter().enumerate() {
        let p = 0x80 + i * 4;
        code[p..p + 4].copy_from_slice(&w.to_le_bytes());
    }
    code
}

/// Builds a synthetic NVN compute code area (`0x30` header + instructions).
pub fn build_nvn_cs_code(instructions: &[u32]) -> Vec<u8> {
    let mut code = vec![0u8; 0x30 + instructions.len() * 4];
    code[0..4].copy_from_slice(&CS_MAGIC);
    for (i, &w) in instructions.iter().enumerate() {
        let p = 0x30 + i * 4;
        code[p..p + 4].copy_from_slice(&w.to_le_bytes());
    }
    code
}

/// Builds a single-stage GLSLC / DKSH output (`glslc_shaders`).
pub fn build_glslc_single(ctl: &[u8], code: &[u8]) -> Vec<u8> {
    let sec_data_off = 0x120usize; // 0x90 header + 0x90 section header
    let sec_sz = ctl.len() + code.len();
    let total = sec_data_off + sec_sz;
    let mut out = vec![0u8; total];
    out[0..4].copy_from_slice(&GLSLC_MAGIC);
    out[0x44..0x48].copy_from_slice(&(total as u32).to_le_bytes());
    out[0x4c..0x50].copy_from_slice(&1u32.to_le_bytes());
    // Section 0 header at 0x90
    out[0x90..0x94].copy_from_slice(&(sec_sz as u32).to_le_bytes());
    out[0x94..0x98].copy_from_slice(&(sec_data_off as u32).to_le_bytes());
    out[0x98..0x9c].copy_from_slice(&0u32.to_le_bytes()); // GPU code type 0
    out[0xc0..0xc4].copy_from_slice(&0u32.to_le_bytes()); // ctl off
    out[0xc4..0xc8].copy_from_slice(&(ctl.len() as u32).to_le_bytes()); // code off
    out[0xc8..0xcc].copy_from_slice(&(code.len() as u32).to_le_bytes()); // code len
    out[0xcc..0xd0].copy_from_slice(&(ctl.len() as u32).to_le_bytes()); // ctl len

    out[sec_data_off..sec_data_off + ctl.len()].copy_from_slice(ctl);
    out[sec_data_off + ctl.len()..].copy_from_slice(code);
    out
}

/// Builds a multi-stage GLSLC / DKSH program (`glslc_program`).
pub fn build_glslc_multi(stages: &[(&[u8], &[u8])]) -> Vec<u8> {
    let n = stages.len();
    let first_data = 0x90 + 0x90 * n;
    let mut data = Vec::new();
    let mut sec_headers = Vec::new();
    for &(ctl, code) in stages {
        let soff = first_data + data.len();
        let ssz = ctl.len() + code.len();
        let mut sh = [0u8; 0x90];
        sh[0..4].copy_from_slice(&(ssz as u32).to_le_bytes());
        sh[4..8].copy_from_slice(&(soff as u32).to_le_bytes());
        sh[8..12].copy_from_slice(&0u32.to_le_bytes());
        sh[0x30..0x34].copy_from_slice(&0u32.to_le_bytes());
        sh[0x34..0x38].copy_from_slice(&(ctl.len() as u32).to_le_bytes());
        sh[0x38..0x3c].copy_from_slice(&(code.len() as u32).to_le_bytes());
        sh[0x3c..0x40].copy_from_slice(&(ctl.len() as u32).to_le_bytes());
        sec_headers.extend_from_slice(&sh);
        data.extend_from_slice(ctl);
        data.extend_from_slice(code);
    }
    let total = first_data + data.len();
    let mut out = vec![0u8; 0x90];
    out[0..4].copy_from_slice(&GLSLC_MAGIC);
    out[0x44..0x48].copy_from_slice(&(total as u32).to_le_bytes());
    out[0x4c..0x50].copy_from_slice(&(n as u32).to_le_bytes());
    out.extend_from_slice(&sec_headers);
    out.extend_from_slice(&data);
    out
}

/// Stage `(stage, control_bytes, code_bytes)` tuple for synthetic shader container builders.
pub type StageInput<'a> = (ShaderStage, &'a [u8], &'a [u8]);

/// Builds a valid `BNSH\0\0\0\0` container with variations `[(stage, ctl, code)]`.
pub fn build_bnsh(variations: &[&[StageInput<'_>]]) -> Vec<u8> {
    let nvar = variations.len();
    let header_len = 0x90usize;
    let pvar = header_len;
    let var_table_len = nvar * 0x40;
    let progs_off = pvar + var_table_len;
    let prog_size = 0x50usize; // +0x08 + 9*8 = 0x50
    let descs_off = progs_off + nvar * prog_size;

    let total_stages: usize = variations.iter().map(|v| v.len()).sum();
    let payload_off = descs_off + total_stages * 0x20;

    let mut payload = Vec::new();
    let mut descs = Vec::new();
    let mut progs = vec![0u8; nvar * prog_size];
    let mut vars = vec![0u8; var_table_len];

    let mut desc_idx = 0usize;
    for (v, stages) in variations.iter().enumerate() {
        let prog_off = progs_off + v * prog_size;
        vars[v * 0x40 + 0x10..v * 0x40 + 0x18].copy_from_slice(&(prog_off as u64).to_le_bytes());

        for &(st, ctl, code) in *stages {
            let slot = match st {
                ShaderStage::Vs => 0usize,
                ShaderStage::Hs => 1,
                ShaderStage::Ds => 2,
                ShaderStage::Gs => 3,
                ShaderStage::Ps => 4,
                ShaderStage::Cs => 5,
                ShaderStage::Ts => 7,
                ShaderStage::Ms => 8,
            };
            let sc_off = descs_off + desc_idx * 0x20;
            desc_idx += 1;
            let p_slot = v * prog_size + 8 + slot * 8;
            progs[p_slot..p_slot + 8].copy_from_slice(&(sc_off as u64).to_le_bytes());

            let pctl = payload_off + payload.len();
            payload.extend_from_slice(ctl);
            let pcode = payload_off + payload.len();
            payload.extend_from_slice(code);

            let mut sc = [0u8; 0x20];
            sc[8..16].copy_from_slice(&(pctl as u64).to_le_bytes());
            sc[16..24].copy_from_slice(&(pcode as u64).to_le_bytes());
            sc[24..28].copy_from_slice(&(code.len() as u32).to_le_bytes());
            sc[28..32].copy_from_slice(&(ctl.len() as u32).to_le_bytes());
            descs.extend_from_slice(&sc);
        }
    }

    let total_size = payload_off + payload.len();
    let mut out = vec![0u8; header_len];
    out[0..8].copy_from_slice(&BNSH_MAGIC);
    out[0x1c..0x20].copy_from_slice(&(total_size as u32).to_le_bytes());
    out[0x60..0x64].copy_from_slice(&GRSC_MAGIC);
    out[0x7c..0x80].copy_from_slice(&(nvar as u32).to_le_bytes());
    out[0x80..0x88].copy_from_slice(&(pvar as u64).to_le_bytes());

    out.extend_from_slice(&vars);
    out.extend_from_slice(&progs);
    out.extend_from_slice(&descs);
    out.extend_from_slice(&payload);
    out
}

/// Builds a valid agl `BAHS` file with binary + program variation tables (`bahs_shaders` + `bahs_variations`).
pub fn build_bahs(programs: &[&[StageInput<'_>]]) -> Vec<u8> {
    let total_bins: usize = programs.iter().map(|p| p.len()).sum();
    let bin_arr_off = 0x20usize;
    let bin_rec_size = 0x20usize;
    let bin_arr_size = 8 + total_bins * bin_rec_size;
    let prog_arr_off = bin_arr_off + bin_arr_size;
    let prog_rec_size = 0x10usize;
    let prog_arr_size = 8 + programs.len() * prog_rec_size;
    let ctls_off = prog_arr_off + prog_arr_size;

    let mut ctl_blob = Vec::new();
    let mut code_blob = Vec::new();
    struct BinMeta {
        kind: u32,
        code_off: u32,
        ctl_off: usize,
        ctl_len: u32,
    }
    let mut metas = Vec::with_capacity(total_bins);
    let mut prog_bases = Vec::with_capacity(programs.len());

    for stages in programs {
        prog_bases.push(metas.len() as u32);
        for &(st, ctl, code) in *stages {
            while code_blob.len() % 0x100 != 0 {
                code_blob.push(0);
            }
            let code_off = code_blob.len() as u32;
            code_blob.extend_from_slice(code);

            let ctl_off = ctls_off + ctl_blob.len();
            ctl_blob.extend_from_slice(ctl);

            let kind = match st {
                ShaderStage::Vs => 0,
                ShaderStage::Ps => 1,
                ShaderStage::Cs => 3,
                ShaderStage::Ts => 4,
                ShaderStage::Ms => 5,
                _ => 2,
            };
            metas.push(BinMeta {
                kind,
                code_off,
                ctl_off,
                ctl_len: ctl.len() as u32,
            });
        }
    }

    let region = (ctls_off + ctl_blob.len() + 0xff) & !0xff;
    let rsz = code_blob.len();
    let mut out = vec![0u8; region + rsz];
    out[0..4].copy_from_slice(&BAHS_MAGIC);
    out[0x18..0x1c].copy_from_slice(&(rsz as u32).to_le_bytes());
    out[0x1c..0x20].copy_from_slice(&(region as u32).to_le_bytes());

    out[bin_arr_off..bin_arr_off + 4].copy_from_slice(&(bin_arr_size as u32).to_le_bytes());
    out[bin_arr_off + 4..bin_arr_off + 8].copy_from_slice(&(total_bins as u32).to_le_bytes());
    for (i, m) in metas.iter().enumerate() {
        let rec = bin_arr_off + 8 + i * bin_rec_size;
        out[rec..rec + 4].copy_from_slice(&(bin_rec_size as u32).to_le_bytes());
        out[rec + 4..rec + 8].copy_from_slice(&m.kind.to_le_bytes());
        let ent = rec + 0x10;
        let rel = (m.ctl_off as isize - ent as isize) as i32;
        out[ent..ent + 4].copy_from_slice(&m.code_off.to_le_bytes());
        out[ent + 4..ent + 8].copy_from_slice(&0u32.to_le_bytes());
        out[ent + 8..ent + 12].copy_from_slice(&m.ctl_len.to_le_bytes());
        out[ent + 12..ent + 16].copy_from_slice(&rel.to_le_bytes());
    }

    out[prog_arr_off..prog_arr_off + 4].copy_from_slice(&(prog_arr_size as u32).to_le_bytes());
    out[prog_arr_off + 4..prog_arr_off + 8].copy_from_slice(&(programs.len() as u32).to_le_bytes());
    for (p, base) in prog_bases.iter().enumerate() {
        let rec = prog_arr_off + 8 + p * prog_rec_size;
        out[rec..rec + 4].copy_from_slice(&(prog_rec_size as u32).to_le_bytes());
        out[rec + 12..rec + 16].copy_from_slice(&base.to_le_bytes());
    }

    out[ctls_off..ctls_off + ctl_blob.len()].copy_from_slice(&ctl_blob);
    out[region..region + rsz].copy_from_slice(&code_blob);
    out
}

/// Builds a minimal valid Khronos SPIR-V binary module (`OpEntryPoint` + `OpExecutionMode`/`OpFunction`).
pub fn build_spirv_module(exec_model: u32, extra_words: &[u32]) -> Vec<u8> {
    let mut words = vec![
        u32::from_le_bytes(SPIRV_MAGIC),
        0x0001_0300, // SPIR-V 1.3
        0x0000_0000, // generator
        16,          // bound
        0,           // schema
        // OpCapability Shader (op=17, wc=2)
        (2 << 16) | 17,
        1,
        // OpEntryPoint (op=15, wc=4): exec_model, id=1, name="main\0" (0x6e69616d, 0)
        (5 << 16) | 15,
        exec_model,
        1,
        u32::from_le_bytes(*b"main"),
        0,
    ];
    words.extend_from_slice(extra_words);
    let mut bytes = Vec::with_capacity(words.len() * 4);
    for w in words {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    bytes
}
