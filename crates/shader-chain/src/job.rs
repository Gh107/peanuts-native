// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Shader job construction, pixel-before-vertex phase split with LPT scheduling,
//! vertex output padding mask extraction, and binding name decoders matching
//! `packer/dmsh_build.py` and `packer/vk_android_build.py`.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use spv_passes::SpvModule;
use spv_passes::module::{SC_INPUT, SC_OUTPUT};

use crate::abi::{
    DMSH_C2_IMG, DMSH_C2_IMG_SLOTS, DMSH_C2_ROW, DMSH_C2_SAMP, DMSH_C2_SEPTEX, DMSH_C2_TEX,
    DMSH_SEPTEX_SLOT0, DMSH_VK_SHARED_MAX, DMSH_VK_SSBO_ALIGN, DMSH_VK_SUBGROUP_SIZE, GATHER_BIAS,
    Stage,
};
use crate::error::ShaderChainError;

/// `BTCDBTCD` package record magic.
pub const BTCDBTCD_MAGIC: &[u8; 8] = b"BTCDBTCD";

/// Control section magic (`0x98761234` little-endian).
pub const CTL_MAGIC_BYTES: [u8; 4] = [0x34, 0x12, 0x76, 0x98];
pub const CTL_MAGIC: u32 = 0x9876_1234;
pub const NVN2_CTL_VERSION: u32 = 0xc9;

/// Scheduling descriptor for one shader job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaderJobEntry {
    pub key: String,
    pub stage: Stage,
    /// Size of the shader blob in bytes (used for LPT ordering within each phase).
    pub blob_len: u64,
    pub source_file: String,
    pub record_index: usize,
}

/// Orders shader jobs for translation:
/// 1. Phase 1: all non-vertex stages (`stage != Stage::Vs`) so pixel shader inputs are
///    collected before vertex output padding runs.
/// 2. Phase 2: vertex shaders (`stage == Stage::Vs`).
///
/// Within each phase, jobs are scheduled in **LPT** order (largest `blob_len` first,
/// then `key` ascending as deterministic tie-breaker) to minimize tail latency.
pub fn order_jobs(jobs: &[ShaderJobEntry]) -> Vec<ShaderJobEntry> {
    let mut non_vs: Vec<ShaderJobEntry> = jobs
        .iter()
        .filter(|j| j.stage != Stage::Vs)
        .cloned()
        .collect();
    let mut vs: Vec<ShaderJobEntry> = jobs
        .iter()
        .filter(|j| j.stage == Stage::Vs)
        .cloned()
        .collect();
    let cmp = |a: &ShaderJobEntry, b: &ShaderJobEntry| {
        (Reverse(a.blob_len), a.key.as_str()).cmp(&(Reverse(b.blob_len), b.key.as_str()))
    };
    non_vs.sort_by(cmp);
    vs.sort_by(cmp);
    non_vs.extend(vs);
    non_vs
}

/// Orders shader jobs matching `vk_android_build.py:ORDER` (non-VS sorted by key, then VS sorted by key).
pub fn order_jobs_by_key(jobs: &[ShaderJobEntry]) -> Vec<ShaderJobEntry> {
    let mut non_vs: Vec<ShaderJobEntry> = jobs
        .iter()
        .filter(|j| j.stage != Stage::Vs)
        .cloned()
        .collect();
    let mut vs: Vec<ShaderJobEntry> = jobs
        .iter()
        .filter(|j| j.stage == Stage::Vs)
        .cloned()
        .collect();
    non_vs.sort_by(|a, b| a.key.cmp(&b.key));
    vs.sort_by(|a, b| a.key.cmp(&b.key));
    non_vs.extend(vs);
    non_vs
}

/// Splits an ordered slice of jobs into `(non_vs_phase, vs_phase)`.
pub fn partition_phases(ordered: &[ShaderJobEntry]) -> (&[ShaderJobEntry], &[ShaderJobEntry]) {
    let split = ordered
        .iter()
        .position(|j| j.stage == Stage::Vs)
        .unwrap_or(ordered.len());
    ordered.split_at(split)
}

/// Expands a selection with paired pixel shaders matching `dmsh_build.py:build_keys`.
pub fn build_keys(
    want: &BTreeSet<String>,
    locations: &BTreeSet<String>,
    pairs: &BTreeMap<String, BTreeSet<String>>,
) -> Vec<String> {
    if want.is_empty() {
        return locations.iter().cloned().collect();
    }
    let mut out: BTreeSet<String> = want.clone();
    for vs in want {
        if let Some(ps_set) = pairs.get(vs) {
            for ps in ps_set {
                if locations.contains(ps) {
                    out.insert(ps.clone());
                }
            }
        }
    }
    out.into_iter().collect()
}

/// Computes `pairs_tag` matching `vk_android_build.py:pairs_tag`.
pub fn pairs_tag(
    stage: Stage,
    key: &str,
    pairs: &BTreeMap<String, BTreeSet<String>>,
    active_keys: &HashSet<String>,
    mesh_prim: &BTreeMap<String, BTreeSet<u32>>,
) -> Option<String> {
    let got: Vec<String> = match stage {
        Stage::Vs => pairs
            .get(key)?
            .iter()
            .filter(|p| active_keys.contains(p.as_str()))
            .cloned()
            .collect(),
        Stage::Fs => {
            let s = mesh_prim.get(key)?;
            if s.is_empty() {
                vec!["none".to_string()]
            } else {
                s.iter().map(|c| c.to_string()).collect()
            }
        }
        _ => return None,
    };
    if got.is_empty() {
        return None;
    }
    let mut h = Sha256::new();
    h.update(got.join("\n").as_bytes());
    let digest = hex::encode(h.finalize());
    Some(digest[..16].to_string())
}

/// Translator job JSON payload passed to `dmsh_xlate`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShaderJob {
    pub key: String,
    pub stage: String,
    pub code: PathBuf,
    pub tex: BTreeMap<String, serde_json::Value>,
    pub img: BTreeMap<String, serde_json::Value>,
    pub attr: BTreeMap<String, serde_json::Value>,
    pub fout: BTreeMap<String, serde_json::Value>,
    pub c1: String,
    pub debug: bool,
    pub reduced: bool,
    pub subgroup_size: u16,
    pub ssbo_align: u16,
    pub gs_passthrough: bool,
    pub shared_max: u32,
    pub gather_bias: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nvn2_cs: Option<[u32; 7]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tf: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub early_fragment_tests: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gl_depth_spec: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_facts: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl ShaderJob {
    /// Creates a new job populated with the standard Vulkan device answers.
    pub fn new_vulkan(key: String, stage: Stage, code: PathBuf, c1: &[u8]) -> Self {
        Self {
            key,
            stage: stage.as_short_name().to_string(),
            code,
            tex: BTreeMap::new(),
            img: BTreeMap::new(),
            attr: BTreeMap::new(),
            fout: BTreeMap::new(),
            c1: hex::encode(c1),
            debug: true,
            reduced: true,
            subgroup_size: DMSH_VK_SUBGROUP_SIZE,
            ssbo_align: DMSH_VK_SSBO_ALIGN,
            gs_passthrough: false,
            shared_max: DMSH_VK_SHARED_MAX,
            gather_bias: GATHER_BIAS,
            arch: None,
            nvn2_cs: None,
            tf: None,
            early_fragment_tests: None,
            gl_depth_spec: None,
            no_facts: None,
            extra: BTreeMap::new(),
        }
    }
}

/// Returns true if `ctl` is an NVN2 (Ampere) control section (`dmsh_ampere.py:is_nvn2`).
pub fn is_nvn2_ctl(ctl: &[u8]) -> bool {
    if ctl.len() < 0x48 {
        return false;
    }
    let magic = u32::from_le_bytes(ctl[0..4].try_into().unwrap());
    let ver = u32::from_le_bytes(ctl[4..8].try_into().unwrap());
    magic == CTL_MAGIC && ver == NVN2_CTL_VERSION
}

/// Extracts `(code_slice, ctl_slice)` from a `BTCDBTCD` record.
pub fn split_btcd_record(rec: &[u8]) -> Option<(&[u8], &[u8])> {
    if rec.len() < 0x38 || &rec[..8] != BTCDBTCD_MAGIC {
        return None;
    }
    let ctl_len = u32::from_le_bytes(rec[0x28..0x2c].try_into().unwrap()) as usize;
    let code_len = u32::from_le_bytes(rec[0x2c..0x30].try_into().unwrap()) as usize;
    if ctl_len < 0x24 || 0x38usize.checked_add(code_len)?.checked_add(ctl_len)? > rec.len() {
        return None;
    }
    let code = &rec[0x38..0x38 + code_len];
    let ctl = &rec[0x38 + code_len..0x38 + code_len + ctl_len];
    Some((code, ctl))
}

/// Checks `early_fragment_tests` matching `dmsh_build.py:early_fragment_tests`.
pub fn early_fragment_tests(ctl: &[u8], code_after_hdr: &[u8]) -> bool {
    ctl.len() > 0x718
        && ctl[0x718] != 0
        && code_after_hdr.len() >= 0x50
        && (u32::from_le_bytes(code_after_hdr[19 * 4..20 * 4].try_into().unwrap()) & 2) == 0
}

/// Reads a domain shader's tessellation execution modes from its control section
/// (`vk_android_build.py:tess_mode_read`).
pub fn tess_mode_read(rec: &[u8]) -> Option<[Option<u32>; 3]> {
    let ci = rec.windows(4).position(|w| w == CTL_MAGIC_BYTES)?;
    if ci + 0x748 > rec.len() {
        return None;
    }
    let prim = u32::from_le_bytes(rec[ci + 0x738..ci + 0x73c].try_into().unwrap());
    let spacing = u32::from_le_bytes(rec[ci + 0x73c..ci + 0x740].try_into().unwrap());
    let order = u32::from_le_bytes(rec[ci + 0x744..ci + 0x748].try_into().unwrap());
    let spv_prim = match prim {
        0x0004 => Some(22), // Triangles
        0x0007 => Some(24), // Quads
        0x8E7A => Some(25), // Isolines
        _ => None,
    };
    let spv_spacing = match spacing {
        0x0202 => Some(1), // SpacingEqual
        0x8E7C => Some(2), // SpacingFractionalEven
        0x8E7B => Some(3), // SpacingFractionalOdd
        _ => None,
    };
    let spv_order = match order {
        0x0900 => Some(4), // VertexOrderCw
        0x0901 => Some(5), // VertexOrderCcw
        _ => None,
    };
    Some([spv_prim, spv_spacing, spv_order])
}

/// Extracts all input locations read by a pixel shader module (including array spans).
pub fn extract_ps_input_locations(module: &SpvModule) -> Result<BTreeSet<u32>, ShaderChainError> {
    let (_, locs) = module.list_io_locations(SC_INPUT)?;
    Ok(locs.into_iter().map(|(l, _)| l).collect())
}

/// Extracts the bitmask of input locations `< 32` for compact storage.
pub fn extract_ps_input_mask(module: &SpvModule) -> Result<u32, ShaderChainError> {
    let locs = extract_ps_input_locations(module)?;
    let mut mask = 0u32;
    for l in locs {
        if l < 32 {
            mask |= 1u32 << l;
        }
    }
    Ok(mask)
}

/// Computes the vertex output locations to zero-initialize / pad from paired pixel shaders'
/// inputs, excluding locations the vertex shader already outputs.
pub fn compute_vs_pad_locations(
    vs_module: &SpvModule,
    paired_ps_keys: &[String],
    ps_inputs: &HashMap<String, BTreeSet<u32>>,
) -> Result<Vec<u32>, ShaderChainError> {
    if paired_ps_keys.is_empty() {
        return Ok(Vec::new());
    }
    let mut want: BTreeSet<u32> = BTreeSet::new();
    for ps_key in paired_ps_keys {
        if let Some(locs) = ps_inputs.get(ps_key) {
            want.extend(locs.iter().copied());
        }
    }
    let (_, existing) = vs_module.list_io_locations(SC_OUTPUT)?;
    let existing_set: HashSet<u32> = existing.into_iter().map(|(l, _)| l).collect();
    Ok(want
        .into_iter()
        .filter(|l| !existing_set.contains(l))
        .collect())
}

// ---- Texture / sampler / image handle name decoders (matching dmsh_build.py + vk_android_build.py)

fn parse_tex_handle(name: &str, require_full: bool) -> Option<(bool, Option<u32>, u32, bool)> {
    // Matches: [a-z]+_[ti][^_]*?_(cb<digits>|tcb)_([0-9A-F]+)
    let rest_start = name.find('_')?;
    let prefix = &name[..rest_start];
    if prefix.is_empty() || !prefix.bytes().all(|b| b.is_ascii_lowercase()) {
        return None;
    }
    let after_prefix = &name[rest_start + 1..];
    let is_img = if after_prefix.starts_with('i') {
        true
    } else if after_prefix.starts_with('t') {
        false
    } else {
        return None;
    };
    let (slots_opt, tail) = if let Some(idx) = after_prefix.find("_cb") {
        let num_start = idx + 3;
        let num_end = after_prefix[num_start..].find('_').map(|x| num_start + x)?;
        let digits = &after_prefix[num_start..num_end];
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let slots = digits.parse::<u32>().ok()?;
        (Some(slots), &after_prefix[num_end + 1..])
    } else {
        let idx = after_prefix.find("_tcb_")?;
        (None, &after_prefix[idx + 5..])
    };
    let hex_len = tail
        .bytes()
        .take_while(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase())
        .count();
    if hex_len == 0 {
        return None;
    }
    if require_full && hex_len != tail.len() {
        return None;
    }
    let h = u32::from_str_radix(&tail[..hex_len], 16).ok()?;
    Some((is_img, slots_opt, h, hex_len == tail.len()))
}

fn c2_slot(word: u32, base: u32, cb: u32) -> Option<u32> {
    let byte_off = word.checked_mul(4)?;
    if cb == 2 && byte_off >= base && (byte_off - base) % DMSH_C2_ROW == 0 {
        Some((byte_off - base) / DMSH_C2_ROW)
    } else {
        None
    }
}

/// Decodes a c2 texture/image/sampler handle name (`dmsh_build.py:decode_tex`).
/// Returns `(tex_slot, samp_slot, handle_type)`.
pub fn decode_tex(name: &str) -> Option<(Option<u32>, Option<u32>, u32)> {
    let (is_img, slots_opt, h, _) = parse_tex_handle(name, false)?;
    let tb = slots_opt.map_or(2, |s| s & 0xffff);
    let sb = slots_opt
        .and_then(|s| {
            if (s >> 16) != 0 {
                Some((s >> 16) - 1)
            } else {
                None
            }
        })
        .unwrap_or(tb);
    let o0 = h & 0x3fff;
    let o1 = (h >> 14) & 0x3fff;
    let ty = h >> 28;
    let words: Vec<u32> = if ty != 0 { vec![o0, o1] } else { vec![o0] };
    if is_img {
        let slot = words.into_iter().find_map(|x| {
            let b = x * 4;
            if (DMSH_C2_IMG..DMSH_C2_IMG + DMSH_C2_ROW * DMSH_C2_IMG_SLOTS).contains(&b) {
                c2_slot(x, DMSH_C2_IMG, tb)
            } else {
                None
            }
        });
        return Some((slot, None, ty));
    }
    let tw: &[u32] = if ty == 3 { &words[..1] } else { &words };
    let mut t = tw.iter().copied().find_map(|x| {
        if x * 4 < DMSH_C2_SEPTEX {
            c2_slot(x, DMSH_C2_TEX, tb)
        } else {
            None
        }
    });
    if t.is_none() {
        t = tw.iter().copied().find_map(|x| {
            if x * 4 < DMSH_C2_SAMP {
                c2_slot(x, DMSH_C2_SEPTEX, tb).map(|s| DMSH_SEPTEX_SLOT0 + s)
            } else {
                None
            }
        });
    }
    let s = if ty != 3 {
        words.iter().copied().find_map(|x| {
            if x * 4 >= DMSH_C2_SAMP {
                c2_slot(x, DMSH_C2_SAMP, sb)
            } else {
                None
            }
        })
    } else {
        None
    };
    Some((t, s, ty))
}

/// Decodes a type-3 constant sampler ID (`dmsh_build.py:const_sampler`).
pub fn const_sampler(name: &str) -> Option<u32> {
    let (is_img, _, h, _) = parse_tex_handle(name, false)?;
    if is_img || h >> 28 != 3 {
        return None;
    }
    Some((h >> 14) & 0x3fff)
}

/// Sampler half of a decoded bindless UBO texture handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UboSampler {
    SlotOffset(u32, u32),
    ConstId(u32),
}

/// Decodes a bindless uniform-buffer texture handle (`dmsh_build.py:decode_ubo_tex`).
pub fn decode_ubo_tex(name: &str) -> Option<((u32, u32), UboSampler)> {
    let (is_img, slots_opt, h, _) = parse_tex_handle(name, false)?;
    if is_img {
        return None;
    }
    let slots = slots_opt?;
    let tb = slots & 0xffff;
    let sb = if (slots >> 16) != 0 {
        (slots >> 16) - 1
    } else {
        tb
    };
    let o0 = h & 0x3fff;
    let o1 = (h >> 14) & 0x3fff;
    let ty = h >> 28;
    if ty == 5 {
        if (3..=16).contains(&tb) && (slots >> 16) == 0 {
            return Some(((tb - 3, o0 * 4), UboSampler::SlotOffset(tb - 3, o0 * 4)));
        }
        return None;
    }
    if !(3..=16).contains(&tb) || !matches!(ty, 0 | 1 | 3) || (ty == 1 && !(3..=16).contains(&sb)) {
        return None;
    }
    let samp = match ty {
        3 => UboSampler::ConstId(o1),
        1 => UboSampler::SlotOffset(sb - 3, o1 * 4),
        _ => UboSampler::SlotOffset(tb - 3, o0 * 4),
    };
    Some(((tb - 3, o0 * 4), samp))
}

/// Returns the stride in bytes for handle type 5 (`dmsh_build.py:ubo_tex_step`).
pub fn ubo_tex_step(name: &str) -> u16 {
    let Some((is_img, Some(_), h, _)) = parse_tex_handle(name, false) else {
        return 0;
    };
    if is_img || h >> 28 != 5 {
        return 0;
    }
    (((h >> 14) & 0x3fff) * 4) as u16
}

/// Decodes a c2 texture/sampler array (`dmsh_build.py:c2_array`).
pub fn c2_array(name: &str) -> Option<(u16, Option<u16>)> {
    let trimmed = name.strip_suffix("Smplr").unwrap_or(name);
    let (is_img, slots_opt, h, full) = parse_tex_handle(trimmed, true)?;
    if is_img || !full {
        return None;
    }
    let slots = slots_opt?;
    let ty = h >> 28;
    if ty == 0 && slots == 2 {
        return Some((((h & 0x3fff) * 4) as u16, None));
    }
    if ty == 1 && (slots & 0xffff) == 2 && (slots >> 16).checked_sub(1) == Some(2) {
        return Some((
            ((h & 0x3fff) * 4) as u16,
            Some((((h >> 14) & 0x3fff) * 4) as u16),
        ));
    }
    None
}

/// Decodes a type-2 handle's sampler ID word in a uniform buffer (`vk_android_build.py:type2_sampler`).
pub fn type2_sampler(name: &str) -> Option<(u32, u32)> {
    let (is_img, slots_opt, h, full) = parse_tex_handle(name, true)?;
    if is_img || !full {
        return None;
    }
    let slots = slots_opt?;
    let sb = (slots >> 16).checked_sub(1)?;
    if h >> 28 == 2 && (slots & 0xffff) == 2 && (3..=16).contains(&sb) {
        Some((sb - 3, ((h >> 14) & 0x3fff) * 4))
    } else {
        None
    }
}

/// Decodes the c2 texture slot of a type-2 handle (`vk_android_build.py:type2_texture`).
pub fn type2_texture(name: &str) -> Option<u32> {
    type2_sampler(name)?;
    let (_, _, h, _) = parse_tex_handle(name, true)?;
    let b = (h & 0x3fff) * 4;
    if (DMSH_C2_TEX..DMSH_C2_SEPTEX).contains(&b) && (b - DMSH_C2_TEX) % DMSH_C2_ROW == 0 {
        return Some((b - DMSH_C2_TEX) / DMSH_C2_ROW);
    }
    if (DMSH_C2_SEPTEX..DMSH_C2_SAMP).contains(&b) && (b - DMSH_C2_SEPTEX) % DMSH_C2_ROW == 0 {
        return Some(DMSH_SEPTEX_SLOT0 + (b - DMSH_C2_SEPTEX) / DMSH_C2_ROW);
    }
    None
}

/// Decodes a bindless UBO image handle (`vk_android_build.py:ubo_img`).
pub fn ubo_img(name: &str) -> Option<(u32, u32)> {
    let (is_img, slots_opt, h, _) = parse_tex_handle(name, false)?;
    if !is_img {
        return None;
    }
    let bank = slots_opt?;
    if (3..=16).contains(&bank) && h >> 28 == 0 {
        Some((bank - 3, (h & 0x3fff) * 4))
    } else {
        None
    }
}

/// Decodes a type-1 handle whose texture is in a game UBO and sampler is in c2
/// (`vk_android_build.py:ubo_tex_c2_sampler`).
pub fn ubo_tex_c2_sampler(name: &str) -> Option<((u32, u32), Option<u32>)> {
    let (is_img, slots_opt, h, _) = parse_tex_handle(name, false)?;
    if is_img {
        return None;
    }
    let slots = slots_opt?;
    let tb = slots & 0xffff;
    if !(3..=16).contains(&tb) || (slots >> 16).checked_sub(1) != Some(2) || h >> 28 != 1 {
        return None;
    }
    let d = decode_tex(name);
    Some(((tb - 3, (h & 0x3fff) * 4), d.and_then(|x| x.1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_split_and_lpt_ordering() {
        let jobs = vec![
            ShaderJobEntry {
                key: "0000000000000001".into(),
                stage: Stage::Vs,
                blob_len: 500,
                source_file: "vs.bin".into(),
                record_index: 0,
            },
            ShaderJobEntry {
                key: "0000000000000002".into(),
                stage: Stage::Fs,
                blob_len: 200,
                source_file: "ps.bin".into(),
                record_index: 0,
            },
            ShaderJobEntry {
                key: "0000000000000003".into(),
                stage: Stage::Cs,
                blob_len: 1000,
                source_file: "cs.bin".into(),
                record_index: 0,
            },
            ShaderJobEntry {
                key: "0000000000000004".into(),
                stage: Stage::Vs,
                blob_len: 900,
                source_file: "vs.bin".into(),
                record_index: 1,
            },
            ShaderJobEntry {
                key: "0000000000000005".into(),
                stage: Stage::Fs,
                blob_len: 1000,
                source_file: "ps.bin".into(),
                record_index: 1,
            },
        ];
        let ordered = order_jobs(&jobs);
        let keys: Vec<&str> = ordered.iter().map(|j| j.key.as_str()).collect();
        // Phase 1 (non-VS): CS(1000, ..03), FS(1000, ..05), FS(200, ..02)
        // Phase 2 (VS):     VS(900, ..04), VS(500, ..01)
        assert_eq!(
            keys,
            vec![
                "0000000000000003",
                "0000000000000005",
                "0000000000000002",
                "0000000000000004",
                "0000000000000001",
            ]
        );
        let (non_vs, vs) = partition_phases(&ordered);
        assert_eq!(non_vs.len(), 3);
        assert_eq!(vs.len(), 2);
        assert!(non_vs.iter().all(|j| j.stage != Stage::Vs));
        assert!(vs.iter().all(|j| j.stage == Stage::Vs));
    }

    #[test]
    fn decoders_match_python_rules() {
        assert_eq!(decode_tex("fp_t2d_cb2_8"), Some((Some(0), None, 0)));
        assert_eq!(
            decode_ubo_tex("fp_t_cb7_2A"),
            Some(((4, 0x2A * 4), UboSampler::SlotOffset(4, 0x2A * 4)))
        );
        assert_eq!(
            decode_ubo_tex("fp_t_cb5_3041000A"),
            Some(((2, 0x0A * 4), UboSampler::ConstId(0x104)))
        );
        assert_eq!(ubo_tex_step("fp_t2d_cb3_50100038"), 0x100);
        assert_eq!(c2_array("fp_t2das_cb2_0"), Some((0, None)));
        assert_eq!(c2_array("fp_t2d_cb196610_10570000"), Some((0, Some(0x570))));
        assert_eq!(type2_sampler("fp_t_cb720898_2002807C"), Some((7, 40)));
        assert_eq!(type2_texture("fp_t_cb720898_2002807C"), Some(128 + 17));
        assert_eq!(ubo_img("cp_i_cb3_0"), Some((0, 0)));
        assert_eq!(
            ubo_tex_c2_sampler("fp_t2d_cb196615_10568000"),
            Some(((4, 0), Some(0)))
        );
    }
}
