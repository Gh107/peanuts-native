// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Rayon worker pool with cooperative cancellation, progress sink, direct in-process
//! `spv-passes` execution (zero FFI marshalling), per-thread validator context, and
//! pluggable `ModuleCompressor`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use spv_passes::module::{SC_INPUT, SC_OUTPUT};
use spv_passes::{ResourceInfo, SpvModule};

use crate::abi::{
    BindingKind, DMSH_C0_CS_UBO, DMSH_C0_CS_UBO_SLOTS, DMSH_C0_ROW, DMSH_C0_SSBO_SLOTS,
    DMSH_GMEM_LOG_CB_OFFSET, DMSH_GMEM_MAP_CB_SLOT, DMSH_SHARED_SPILL_CB_OFFSET, DMSH_VK_BF_ATOMIC,
    DMSH_VK_BF_FETCH1D, DMSH_VK_BF_NOSLOT, DMSH_VK_BF_RW, DMSH_VK_BF_SAMP_RAW, DMSH_VK_CODEC_RAW,
    DMSH_VK_CODEC_ZSTD, DMSH_VK_F_ALPHA_TEST, DMSH_VK_F_EARLY_Z, DMSH_VK_F_GL_DEPTH,
    DMSH_VK_F_HMMA, DMSH_VK_F_INT_OUT, DMSH_VK_F_INTERLOCK, DMSH_VK_F_MESH_PRIM,
    DMSH_VK_F_NO_FACTS, DMSH_VK_F_NV_PASSTHROUGH, DMSH_VK_F_NV_VIEWPORT, DMSH_VK_F_SOFTFLOAT64,
    DMSH_VK_F_SUBGROUP, DMSH_VK_F_TF, DMSH_VK_F_VIEWPORT_CULL, DMSH_VK_MOD_BASE, DMSH_VK_MOD_UINT,
    DMSH_VK_MOD_UINT_MIXED, DMSH_VK_POOL_SAMP_BINDING, DMSH_VK_POOL_SAMP_COUNT,
    DMSH_VK_POOL_TEX_BINDING, DMSH_VK_POOL_TEX_COUNT, DMSH_VK_SET_DRAW, DMSH_VK_SET_POOL,
    DMSH_VK_SPEC_ALPHA_FUNC, DMSH_VK_SPEC_GL_DEPTH, DMSH_VK_STAGE_BINDINGS, DMSH_VK_TYPE_FLOAT,
    DMSH_VK_TYPE_SINT, DMSH_VK_TYPE_UINT, DmshVkBind, DmshVkEntry, Stage, dim_byte, entry_hash,
    parse_key,
};
use crate::error::ShaderChainError;
use crate::job::{
    ShaderJobEntry, UboSampler, c2_array, compute_vs_pad_locations, const_sampler, decode_tex,
    decode_ubo_tex, extract_ps_input_locations, order_jobs, partition_phases, type2_sampler,
    type2_texture, ubo_img, ubo_tex_c2_sampler, ubo_tex_step,
};
use crate::xlate::{SpirvValContext, ValidatorMode};

const POOL_SUFFIX: &str = "_cb0_40000000";

// VkDescriptorType numeric constants matching `spv-passes`.
const VK_SAMPLER: i64 = 0;
const VK_COMBINED: i64 = 1;
const VK_SAMPLED_IMAGE: i64 = 2;
const VK_STORAGE_IMAGE: i64 = 3;
const VK_UNIFORM_TEXEL: i64 = 4;
const VK_STORAGE_TEXEL: i64 = 5;
const VK_UNIFORM_BUFFER: i64 = 6;
const VK_STORAGE_BUFFER: i64 = 7;

// ---- Pluggable module compressor

/// Default Zstd compression level matching `packer/vk_android_build.py` (`ZSTD_LEVEL = 19`).
pub const DEFAULT_ZSTD_LEVEL: i32 = 19;

/// Trait for compressing SPIR-V module payloads before writing shards or `dmsh_vk.lib`.
pub trait ModuleCompressor: Send + Sync {
    fn codec(&self) -> u8;
    fn compress(&self, spirv_bytes: &[u8]) -> (Vec<u8>, u8);
}

/// Zstandard compressor (`DMSH_VK_CODEC_ZSTD`) backed by `archives::zstd_compress`
/// (`third_party/zstd/zstd.c`). Falls back to `DMSH_VK_CODEC_RAW` when compressed bytes
/// are not strictly smaller than `spirv_bytes` (matching `packer/vk_android_build.py`).
#[derive(Debug, Clone, Copy)]
pub struct ZstdCompressor {
    level: i32,
}

impl Default for ZstdCompressor {
    fn default() -> Self {
        Self::new(DEFAULT_ZSTD_LEVEL)
    }
}

impl ZstdCompressor {
    pub fn new(level: i32) -> Self {
        Self {
            level: archives::normalize_zstd_level(level),
        }
    }

    pub fn from_env() -> Self {
        let level = match std::env::var("DMSH_VK_ZSTD_LEVEL") {
            Ok(v) if !v.trim().is_empty() => v
                .trim()
                .parse::<i32>()
                .map(archives::normalize_zstd_level)
                .unwrap_or(DEFAULT_ZSTD_LEVEL),
            _ => DEFAULT_ZSTD_LEVEL,
        };
        Self::new(level)
    }

    pub fn level(&self) -> i32 {
        self.level
    }
}

impl ModuleCompressor for ZstdCompressor {
    fn codec(&self) -> u8 {
        DMSH_VK_CODEC_ZSTD
    }

    fn compress(&self, spirv_bytes: &[u8]) -> (Vec<u8>, u8) {
        match archives::zstd_compress(spirv_bytes, self.level) {
            Ok(compressed) if compressed.len() < spirv_bytes.len() => {
                (compressed, DMSH_VK_CODEC_ZSTD)
            }
            _ => (spirv_bytes.to_vec(), DMSH_VK_CODEC_RAW),
        }
    }
}

/// Pass-through compressor storing uncompressed SPIR-V words (`DMSH_VK_CODEC_RAW`).
/// Kept as an opt-out (`DMSH_VK_RAW=1`) and test helper.
#[derive(Debug, Default, Clone, Copy)]
pub struct RawCompressor;

impl ModuleCompressor for RawCompressor {
    fn codec(&self) -> u8 {
        DMSH_VK_CODEC_RAW
    }

    fn compress(&self, spirv_bytes: &[u8]) -> (Vec<u8>, u8) {
        (spirv_bytes.to_vec(), DMSH_VK_CODEC_RAW)
    }
}

/// Closure adapter implementing `ModuleCompressor`.
pub struct FnCompressor<F> {
    codec: u8,
    f: F,
}

impl<F> FnCompressor<F>
where
    F: Fn(&[u8]) -> (Vec<u8>, u8) + Send + Sync,
{
    pub fn new(codec: u8, f: F) -> Self {
        Self { codec, f }
    }
}

impl<F> ModuleCompressor for FnCompressor<F>
where
    F: Fn(&[u8]) -> (Vec<u8>, u8) + Send + Sync,
{
    fn codec(&self) -> u8 {
        self.codec
    }

    fn compress(&self, spirv_bytes: &[u8]) -> (Vec<u8>, u8) {
        let (out, used) = (self.f)(spirv_bytes);
        if used != DMSH_VK_CODEC_RAW && out.len() >= spirv_bytes.len() {
            (spirv_bytes.to_vec(), DMSH_VK_CODEC_RAW)
        } else {
            (out, used)
        }
    }
}

// ---- Typed progress sink

/// Structured progress callback replacing stdout scraping.
pub trait ShaderProgressSink: Send + Sync {
    fn on_phase(&self, phase: &str);
    fn on_progress(&self, done: usize, total: usize, stage: &str);
    fn on_stage_note(&self, text: &str);
    fn on_warning(&self, key: &str, msg: &str);
}

/// No-op progress sink for tests and headless invocations.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopProgressSink;

impl ShaderProgressSink for NoopProgressSink {
    fn on_phase(&self, _phase: &str) {}
    fn on_progress(&self, _done: usize, _total: usize, _stage: &str) {}
    fn on_stage_note(&self, _text: &str) {}
    fn on_warning(&self, _key: &str, _msg: &str) {}
}

// ---- Translator sidecar reflection structures (`.res.json`)

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SbufMeta {
    pub binding: u32,
    pub cb_slot: u32,
    pub cb_offset: u32,
    pub flags: u32,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SharedSpillMeta {
    pub bytes: u32,
    pub workgroup: u32,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TranslatorRes {
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub sbufs: Vec<SbufMeta>,
    #[serde(default)]
    pub fetch1d: Vec<u32>,
    #[serde(default)]
    pub mesh: Option<serde_json::Value>,
    #[serde(default)]
    pub shared_spill: Option<SharedSpillMeta>,
}

/// Input parameters for finishing one translated SPIR-V shader in-process.
#[derive(Debug, Clone)]
pub struct FinishInput {
    pub key: String,
    pub stage: Stage,
    pub spirv: Vec<u8>,
    pub c1: Vec<u8>,
    pub res: TranslatorRes,
    pub local: [u16; 3],
    pub shared: u32,
    pub early_fragment_tests: bool,
    pub has_tf: bool,
    pub no_facts: bool,
    pub dual_want: bool,
    pub tess_modes: Option<[Option<u32>; 3]>,
    pub mesh_prim_locs: Vec<u32>,
    pub paired_ps_keys: Vec<String>,
    pub known_attr_locs: HashSet<u32>,
}

/// Compressed module produced by `finish_shader`.
#[derive(Debug, Clone)]
pub struct FinishedModule {
    pub variant: u8,
    pub raw_size: u32,
    pub codec: u8,
    pub stored: Vec<u8>,
}

/// Output produced by `finish_shader`, ready for sharding and `dmsh_vk.lib`.
#[derive(Debug, Clone)]
pub struct FinishedShader {
    pub key: String,
    pub stage: Stage,
    pub entry: [u8; 64],
    pub binds: Vec<u8>,
    pub c1: Vec<u8>,
    pub modules: Vec<FinishedModule>,
    pub entry_hash: String,
    pub ps_inputs: Option<BTreeSet<u32>>,
    pub flags: u16,
    pub uint_mask: u8,
    pub caps: Vec<String>,
    pub exts: Vec<String>,
    pub drv_reads: BTreeMap<String, DrvReadInfo>,
    pub vs_pad: Vec<u32>,
    pub precise_minmax: usize,
    pub binding_records: Vec<ClassifiedBinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DrvReadInfo {
    pub offsets: Vec<i64>,
    pub dynamic: bool,
}

#[derive(Debug, Clone)]
pub struct ClassifiedBinding {
    pub name: String,
    pub kind: BindingKind,
    pub desc: u8,
    pub set: u8,
    pub binding: u16,
    pub count: u32,
    pub flags: u8,
    pub reg: Option<i16>,
    pub off: u16,
    pub skind: Option<BindingKind>,
    pub dim: u8,
    pub sreg: Option<i16>,
    pub soff: Option<u16>,
    pub step: u16,
    pub bytes: u32,
    var_id: u32,
    tbind: u32,
    sbuf_index: Option<usize>,
}

/// Outcome of `finish_shader` when the module requires translator re-run or Python fallback.
#[derive(Debug)]
pub enum FinishOutcome {
    Done(Box<FinishedShader>),
    NeedsIntRetranslate { locations: Vec<u32> },
    NeedsFallback { reason: String },
}

fn classify_resource(r: &ResourceInfo, res: &TranslatorRes) -> ClassifiedBinding {
    let nm = &r.name;
    let desc = r.desc;
    let dim = r.dim.as_ref().map_or(0, |d| {
        dim_byte(d.dim, d.array, d.ms, d.depth, d.sampled_int_type)
    });
    let mut b = ClassifiedBinding {
        name: nm.clone(),
        kind: BindingKind::Unknown,
        desc: desc as u8,
        set: 0,
        binding: 0,
        count: r.count as u32,
        flags: 0,
        reg: None,
        off: 0,
        skind: None,
        dim,
        sreg: None,
        soff: None,
        step: 0,
        bytes: 0,
        var_id: r.id,
        tbind: r.binding,
        sbuf_index: None,
    };

    let texlike = matches!(
        desc,
        VK_COMBINED
            | VK_SAMPLED_IMAGE
            | VK_UNIFORM_TEXEL
            | VK_STORAGE_IMAGE
            | VK_STORAGE_TEXEL
            | VK_SAMPLER
    );

    if nm == "support_buffer" {
        b.kind = BindingKind::Support;
    } else if desc == VK_UNIFORM_BUFFER
        && let Some(n) = parse_stage_indexed_num(nm, 'c')
    {
        if (3..=16).contains(&n) {
            b.kind = BindingKind::Cbuf;
            b.reg = Some((n - 3) as i16);
        } else {
            b.kind = if n == 1 {
                BindingKind::C1
            } else {
                BindingKind::Drvcb
            };
            b.reg = Some(n as i16);
        }
    } else if desc == VK_STORAGE_BUFFER
        && let Some(n) = parse_stage_indexed_num(nm, 's')
    {
        b.kind = BindingKind::Sbuf;
        b.sbuf_index = Some(n as usize);
    } else if texlike
        && nm.ends_with(POOL_SUFFIX)
        && r.count == 32
        && matches!(desc, VK_UNIFORM_TEXEL | VK_SAMPLER)
        && is_pool_dyn_name(nm)
    {
        b.kind = if desc == VK_SAMPLER {
            BindingKind::SampDyn
        } else {
            BindingKind::TexDyn
        };
    } else if texlike && nm.ends_with(POOL_SUFFIX) && r.count >= 33 {
        b.kind = match desc {
            VK_SAMPLER => BindingKind::SampPool,
            VK_SAMPLED_IMAGE => BindingKind::TexPool,
            _ => BindingKind::Unknown,
        };
    } else if texlike && let Some(((treg, toff), samp)) = decode_ubo_tex(nm) {
        match desc {
            VK_SAMPLER => match samp {
                UboSampler::ConstId(id) => {
                    b.kind = BindingKind::SampId;
                    b.reg = Some(id as i16);
                }
                UboSampler::SlotOffset(sr, so) => {
                    b.kind = BindingKind::SampUbo;
                    b.reg = Some(sr as i16);
                    b.off = so as u16;
                }
            },
            VK_UNIFORM_TEXEL => b.kind = BindingKind::Unknown,
            _ => {
                b.kind = BindingKind::TexUbo;
                b.reg = Some(treg as i16);
                b.off = toff as u16;
                b.step = ubo_tex_step(nm);
            }
        }
    } else if matches!(desc, VK_STORAGE_IMAGE | VK_STORAGE_TEXEL)
        && let Some((ireg, ioff)) = ubo_img(nm)
    {
        b.kind = BindingKind::ImgUbo;
        b.reg = Some(ireg as i16);
        b.off = ioff as u16;
    } else if texlike
        && r.count > 1
        && let Some((off, soff)) = c2_array(nm)
    {
        b.kind = if desc == VK_SAMPLER {
            BindingKind::SampC2a
        } else {
            BindingKind::TexC2a
        };
        b.off = off;
        if desc == VK_COMBINED {
            b.skind = Some(BindingKind::SampC2a);
            b.soff = Some(soff.unwrap_or(0xFFFF));
        } else if let Some(s) = soff {
            b.soff = Some(s);
        }
    } else if texlike
        && desc != VK_UNIFORM_TEXEL
        && let Some(((treg, toff), samp_slot)) = ubo_tex_c2_sampler(nm)
    {
        if desc == VK_SAMPLER {
            b.kind = BindingKind::Samp;
            b.reg = samp_slot.map(|v| v as i16);
        } else {
            b.kind = BindingKind::TexUbo;
            b.reg = Some(treg as i16);
            b.off = toff as u16;
        }
    } else if texlike {
        if let Some((t, s, ty)) = decode_tex(nm) {
            if desc == VK_SAMPLER {
                if ty == 3 {
                    b.kind = BindingKind::SampId;
                    b.reg = const_sampler(nm).map(|v| v as i16);
                } else if ty != 0 {
                    b.kind = BindingKind::Samp;
                    b.reg = s.map(|v| v as i16);
                } else {
                    b.kind = BindingKind::SampTex;
                    b.reg = t.map(|v| v as i16);
                }
            } else {
                let is_img = is_img_prefix(nm);
                b.kind = if is_img {
                    BindingKind::Img
                } else if desc == VK_UNIFORM_TEXEL {
                    BindingKind::Tbuf
                } else {
                    BindingKind::Tex
                };
                b.reg = if !is_img && type2_sampler(nm).is_some() {
                    type2_texture(nm).map(|v| v as i16)
                } else {
                    t.map(|v| v as i16)
                };
                if b.kind == BindingKind::Tex
                    && let Some(reg) = b.reg
                    && res.fetch1d.contains(&(reg as u32))
                {
                    b.flags |= DMSH_VK_BF_FETCH1D;
                }
            }
        } else {
            b.kind = BindingKind::Unknown;
        }
    }

    if desc == VK_COMBINED && matches!(b.kind, BindingKind::Tex | BindingKind::TexUbo) {
        if let Some((sr, so)) = type2_sampler(nm) {
            b.skind = Some(BindingKind::SampUbo);
            b.sreg = Some(sr as i16);
            b.soff = Some(so as u16);
            b.flags |= DMSH_VK_BF_SAMP_RAW;
        } else if let Some((_, samp)) = decode_ubo_tex(nm) {
            match samp {
                UboSampler::ConstId(id) => {
                    b.skind = Some(BindingKind::SampId);
                    b.sreg = Some(id as i16);
                    b.soff = Some(0);
                }
                UboSampler::SlotOffset(sr, so) => {
                    b.skind = Some(BindingKind::SampUbo);
                    b.sreg = Some(sr as i16);
                    b.soff = Some(so as u16);
                }
            }
        } else if let Some((t, s, ty)) = decode_tex(nm) {
            if ty == 3 {
                b.skind = Some(BindingKind::SampId);
                b.sreg = const_sampler(nm).map(|v| v as i16);
                b.soff = Some(0);
            } else if ty != 0 {
                b.skind = Some(BindingKind::Samp);
                b.sreg = s.map(|v| v as i16);
                b.soff = Some(0);
            } else {
                b.skind = Some(BindingKind::SampTex);
                b.sreg = t.map(|v| v as i16);
                b.soff = Some(0);
            }
        } else {
            b.skind = Some(BindingKind::Unknown);
            b.sreg = None;
            b.soff = Some(0);
        }
    }
    b
}

fn parse_stage_indexed_num(name: &str, letter: char) -> Option<u32> {
    let idx = name.find('_')?;
    let prefix = &name[..idx];
    if prefix.is_empty() || !prefix.bytes().all(|b| b.is_ascii_lowercase()) {
        return None;
    }
    let rest = &name[idx + 1..];
    let mut chars = rest.chars();
    if chars.next()? != letter {
        return None;
    }
    let digits = chars.as_str();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn is_img_prefix(name: &str) -> bool {
    let Some(idx) = name.find('_') else {
        return false;
    };
    !name[..idx].is_empty()
        && name[..idx].bytes().all(|b| b.is_ascii_lowercase())
        && name[idx + 1..].starts_with('i')
}

fn is_pool_dyn_name(name: &str) -> bool {
    let Some(idx) = name.find('_') else {
        return false;
    };
    !name[..idx].is_empty()
        && name[..idx].bytes().all(|b| b.is_ascii_lowercase())
        && (&name[idx + 1..] == "tb_cb0_40000000" || &name[idx + 1..] == "s_cb0_40000000")
}

fn note_has_raw_write(note: &str) -> bool {
    let mut rest = note;
    while let Some(pos) = rest.find("operation \"") {
        let after = &rest[pos + "operation \"".len()..];
        let matched = if let Some(tail) = after.strip_prefix("Store\"") {
            Some(tail)
        } else if let Some(atom) = after.strip_prefix("Atomic") {
            let word_len = atom
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            atom[word_len..].strip_prefix('"')
        } else {
            None
        };
        if let Some(tail) = matched
            && tail.starts_with(" traced to no storage buffer")
        {
            return true;
        }
        rest = after;
    }
    false
}

fn storage_slots(stage: Stage, binds: &mut [ClassifiedBinding], res: &TranslatorRes) {
    let base = stage.ssbo_base();
    let mut sb_sorted: Vec<&SbufMeta> = res.sbufs.iter().collect();
    sb_sorted.sort_by_key(|s| s.binding);
    let has_raw_write = res.notes.iter().any(|n| note_has_raw_write(n));

    for b in binds.iter_mut() {
        if b.kind != BindingKind::Sbuf {
            continue;
        }
        let meta = res
            .sbufs
            .iter()
            .find(|s| s.binding == b.tbind)
            .or_else(|| b.sbuf_index.and_then(|i| sb_sorted.get(i).copied()));
        let off = meta.and_then(|m| {
            if m.cb_slot == 0 {
                m.cb_offset.checked_mul(4)
            } else {
                None
            }
        });
        if let Some(m) = meta {
            if m.cb_slot == DMSH_GMEM_MAP_CB_SLOT && m.cb_offset == DMSH_SHARED_SPILL_CB_OFFSET {
                b.kind = BindingKind::SharedSpill;
                b.flags |= DMSH_VK_BF_RW;
                continue;
            }
            if m.cb_slot == DMSH_GMEM_MAP_CB_SLOT {
                b.kind = if m.cb_offset == DMSH_GMEM_LOG_CB_OFFSET {
                    BindingKind::GmemLog
                } else {
                    BindingKind::GmemMap
                };
                if b.kind == BindingKind::GmemLog || has_raw_write {
                    b.flags |= DMSH_VK_BF_RW;
                }
                continue;
            }
            if stage == Stage::Cs
                && let Some(o) = off
                && (DMSH_C0_CS_UBO..DMSH_C0_CS_UBO + DMSH_C0_ROW * DMSH_C0_CS_UBO_SLOTS)
                    .contains(&o)
                && (o - DMSH_C0_CS_UBO) % DMSH_C0_ROW == 0
            {
                b.kind = BindingKind::UboPtr;
                b.reg = Some(((o - DMSH_C0_CS_UBO) / DMSH_C0_ROW) as i16);
            } else if m.cb_slot >= 3 {
                b.kind = BindingKind::SbufUbo;
                b.reg = i16::try_from(m.cb_slot - 3).ok();
                b.off = m
                    .cb_offset
                    .checked_mul(4)
                    .and_then(|v| u16::try_from(v).ok())
                    .unwrap_or(0);
            } else if let (Some(o), Some(base_off)) = (off, base)
                && o >= base_off
                && o - base_off < DMSH_C0_ROW * DMSH_C0_SSBO_SLOTS
                && (o - base_off) % DMSH_C0_ROW == 0
            {
                b.reg = Some(((o - base_off) / DMSH_C0_ROW) as i16);
            }
            if (m.flags & 1) != 0 {
                b.flags |= DMSH_VK_BF_RW;
            }
        }
    }
}

fn place_bindings(
    stage: Stage,
    binds: &mut [ClassifiedBinding],
    module: &mut SpvModule,
) -> Result<(), ShaderChainError> {
    let base = stage.bind_range() * DMSH_VK_STAGE_BINDINGS;
    let mut order: Vec<usize> = (0..binds.len()).collect();
    order.sort_by_key(|&i| binds[i].tbind);
    let mut n = 0u16;
    for idx in order {
        let b = &mut binds[idx];
        if matches!(b.kind, BindingKind::TexPool | BindingKind::SampPool) {
            b.set = DMSH_VK_SET_POOL;
            if b.kind == BindingKind::TexPool {
                b.binding = DMSH_VK_POOL_TEX_BINDING;
                b.count = DMSH_VK_POOL_TEX_COUNT;
            } else {
                b.binding = DMSH_VK_POOL_SAMP_BINDING;
                b.count = DMSH_VK_POOL_SAMP_COUNT;
            }
        } else {
            if n >= DMSH_VK_STAGE_BINDINGS {
                return Err(ShaderChainError::Reflection(format!(
                    "more than {DMSH_VK_STAGE_BINDINGS} bindings in one stage"
                )));
            }
            b.set = DMSH_VK_SET_DRAW;
            b.binding = base + n;
            n += 1;
        }
        module.set_binding(b.var_id, u32::from(b.set), u32::from(b.binding))?;
        if b.kind.is_slot_kind() && b.reg.is_none() {
            b.flags |= DMSH_VK_BF_NOSLOT;
        }
        if matches!(b.kind, BindingKind::Img | BindingKind::ImgUbo) {
            if module.image_atomic(b.var_id)? {
                b.flags |= DMSH_VK_BF_ATOMIC;
            }
            if module.image_writes(b.var_id)? {
                b.flags |= DMSH_VK_BF_RW;
            }
        }
    }
    Ok(())
}

/// Executes the in-process `spv-passes` pipeline on a single translated shader module.
///
/// Passes not yet ported to `crates/spv-passes` (`split_input_arrays`, `dual_source`,
/// `hmma_lds`, `shuffle_lds`) return `FinishOutcome::NeedsFallback` so callers fall back
/// cleanly to the Python post-pass implementation.
pub fn finish_shader(
    input: &FinishInput,
    ps_inputs_map: &HashMap<String, BTreeSet<u32>>,
    compressor: &dyn ModuleCompressor,
    validator: Option<&SpirvValContext>,
    val_mode: &ValidatorMode,
) -> Result<FinishOutcome, ShaderChainError> {
    let mut m = SpvModule::parse(&input.spirv)?;
    if input.stage == Stage::Tes
        && let Some(modes) = input.tess_modes
    {
        m.tess_modes_set(modes)?;
    }

    if input.stage == Stage::Vs {
        let int_locs: Vec<u32> = m
            .integer_only_inputs()?
            .into_iter()
            .filter(|l| !input.known_attr_locs.contains(l))
            .collect();
        if !int_locs.is_empty() {
            return Ok(FinishOutcome::NeedsIntRetranslate {
                locations: int_locs,
            });
        }
    }

    // Passes absent from spv-passes trigger clean fallback signaling.
    if input.stage == Stage::Vs {
        let (input_arrays, _) = m.list_io_locations(SC_INPUT)?;
        if input_arrays > 0 {
            return Ok(FinishOutcome::NeedsFallback {
                reason: "split_input_arrays: not yet ported to spv-passes".to_string(),
            });
        }
    }
    if input.dual_want && input.stage == Stage::Fs {
        return Ok(FinishOutcome::NeedsFallback {
            reason: "dual_source: not yet ported to spv-passes".to_string(),
        });
    }

    let vcull = if input.stage == Stage::Gs {
        m.private_viewport_mask()?
    } else {
        false
    };
    let _dropped = m.strip_unused_caps()?;
    let _added = m.formatless_storage_caps()?;
    if input.stage == Stage::Gs {
        let _ = m.geometry_viewport_cap()?;
    }
    let _ext_fmt = m.extended_format_caps()?;
    let _ = m.workgroup_plain_arrays()?;
    let n_precise = m.precise_minmax()?;
    let _ = m.txq_extra_components()?;

    let hmma = if input.stage == Stage::Cs {
        m.hmma_used()? != 0
    } else {
        false
    };
    if hmma {
        return Ok(FinishOutcome::NeedsFallback {
            reason: "hmma_lds: not yet ported to spv-passes".to_string(),
        });
    }

    m.promote_locals()?;
    let _ = m.loop_pool_search()?;
    let _ = m.buffer_textures_split()?;
    let _ = m.nonuniform_arrays()?;

    let resources = m.resources()?;
    let mut binds: Vec<ClassifiedBinding> = resources
        .iter()
        .map(|r| classify_resource(r, &input.res))
        .collect();
    storage_slots(input.stage, &mut binds, &input.res);
    place_bindings(input.stage, &mut binds, &mut m)?;

    let gmem_tables: Vec<u32> = binds
        .iter()
        .filter(|b| b.kind == BindingKind::GmemMap)
        .map(|b| b.var_id)
        .collect();
    let _ = m.cache_raw_loads_tables(&gmem_tables)?;

    let mut vs_pad = Vec::new();
    let mut ps_inputs_out = None;
    if input.stage == Stage::Vs {
        let pad_locs = compute_vs_pad_locations(&m, &input.paired_ps_keys, ps_inputs_map)?;
        vs_pad = m.init_outputs(&pad_locs)?;
    } else if input.stage == Stage::Fs {
        ps_inputs_out = Some(extract_ps_input_locations(&m)?);
    }

    let prim = if input.stage == Stage::Fs && !input.mesh_prim_locs.is_empty() {
        m.per_primitive_inputs(&input.mesh_prim_locs)?
    } else {
        Vec::new()
    };

    let gl = match input.stage {
        Stage::Vs | Stage::Tes | Stage::Gs => m.gl_depth(DMSH_VK_SPEC_GL_DEPTH)?,
        Stage::Ms => m.has_spec_id(DMSH_VK_SPEC_GL_DEPTH)?,
        _ => false,
    };
    let alpha = if input.stage == Stage::Fs {
        m.alpha_test(DMSH_VK_SPEC_ALPHA_FUNC)?
    } else {
        false
    };

    if input.stage == Stage::Cs && m.shuffle_precheck()? {
        return Ok(FinishOutcome::NeedsFallback {
            reason: "shuffle_lds: not yet ported to spv-passes".to_string(),
        });
    }

    let base_bytes = m.to_bytes();
    let mut raw_mods: Vec<(u8, Vec<u8>)> = vec![(DMSH_VK_MOD_BASE, base_bytes.clone())];
    let mut uint_mask: u8 = 0;

    if input.stage == Stage::Fs {
        let fout_entries = m.io(SC_OUTPUT)?;
        let fl: Vec<u32> = fout_entries
            .iter()
            .filter_map(|e| {
                let sc = m.scalar_of(e.value_type).ok()?;
                if m.int_type(sc).is_none() {
                    Some(e.location)
                } else {
                    None
                }
            })
            .collect();
        let int_outs = m.int_outputs()?;
        let from_int: Vec<u32> = int_outs
            .iter()
            .copied()
            .filter(|l| fl.contains(l))
            .collect();
        let const_outs = m.const_written_outputs()?;
        if !from_int.is_empty() || !const_outs.is_empty() {
            let mut u = SpvModule::parse(&base_bytes)?;
            let done_all = u.retype_outputs(&fl)?;
            if !done_all.is_empty() {
                raw_mods.push((DMSH_VK_MOD_UINT, u.to_bytes()));
            }
            if !from_int.is_empty() && from_int.len() < fl.len() {
                let mut um = SpvModule::parse(&base_bytes)?;
                let done = um.retype_outputs(&from_int)?;
                if !done.is_empty() {
                    raw_mods.push((DMSH_VK_MOD_UINT_MIXED, um.to_bytes()));
                    for l in done {
                        if l < 8 {
                            uint_mask |= 1u8 << l;
                        }
                    }
                }
            }
        }
    }

    // Validate all generated modules.
    for (variant, bytes) in &raw_mods {
        let tag = format!("{}_{variant}", input.key);
        let res = match validator {
            Some(ctx) => ctx.validate(bytes),
            None => match val_mode {
                ValidatorMode::Library(lib) => lib
                    .create_context()
                    .map_err(|e| e.to_string())
                    .and_then(|c| c.validate(bytes)),
                ValidatorMode::Disabled | ValidatorMode::LazyFallback { .. } => Ok(()),
            },
        };
        if let Err(msg) = res {
            return Err(ShaderChainError::Validation { tag, message: msg });
        }
    }

    // Compute flags, capabilities, extensions, vin/fout types, and driver segment reads.
    let mut caps: Vec<String> = m
        .list_caps()
        .iter()
        .map(|&c| spv_passes::cap_name(c).into_owned())
        .collect();
    caps.sort();
    caps.dedup();
    let mut exts = m.list_exts();
    exts.sort();
    exts.dedup();

    let mut flags = 0u16;
    if input.early_fragment_tests {
        flags |= DMSH_VK_F_EARLY_Z;
    }
    if input.res.notes.iter().any(|n| n.contains("FP64 lowered")) {
        flags |= DMSH_VK_F_SOFTFLOAT64;
    }
    if m.subgroup_used()? {
        flags |= DMSH_VK_F_SUBGROUP;
    }
    if input.has_tf {
        flags |= DMSH_VK_F_TF;
    }
    for c in &caps {
        match c.as_str() {
            "GeometryShaderPassthroughNV" => flags |= DMSH_VK_F_NV_PASSTHROUGH,
            "ShaderViewportMaskNV" => flags |= DMSH_VK_F_NV_VIEWPORT,
            "FragmentShaderPixelInterlockEXT"
            | "FragmentShaderSampleInterlockEXT"
            | "FragmentShaderShadingRateInterlockEXT" => flags |= DMSH_VK_F_INTERLOCK,
            _ => {}
        }
    }
    let fn_names = m.functions_named()?;
    if fn_names.iter().any(|(n, _)| n == "dmsh_hmma16816_f16") {
        flags |= DMSH_VK_F_HMMA;
    }
    if input.no_facts {
        flags |= DMSH_VK_F_NO_FACTS;
    }
    if gl {
        flags |= DMSH_VK_F_GL_DEPTH;
    }
    if alpha {
        flags |= DMSH_VK_F_ALPHA_TEST;
    }
    if vcull {
        flags |= DMSH_VK_F_VIEWPORT_CULL;
    }
    let mesh_has_prim = input
        .res
        .mesh
        .as_ref()
        .and_then(|v| v.get("primitive_locations"))
        .and_then(|v| v.as_array())
        .is_some_and(|a| !a.is_empty());
    if !prim.is_empty() || (input.stage == Stage::Ms && mesh_has_prim) {
        flags |= DMSH_VK_F_MESH_PRIM;
    }

    let type_code = |m: &SpvModule, t: u32| -> u8 {
        let Ok(sc) = m.scalar_of(t) else {
            return DMSH_VK_TYPE_FLOAT;
        };
        match m.int_type(sc) {
            None => DMSH_VK_TYPE_FLOAT,
            Some((_, 0)) => DMSH_VK_TYPE_UINT,
            Some(_) => DMSH_VK_TYPE_SINT,
        }
    };

    let mut vin_mask = 0u32;
    let mut vin_types = 0u64;
    if input.stage == Stage::Vs {
        let (_, in_locs) = m.list_io_locations(SC_INPUT)?;
        for (loc, ty) in in_locs {
            if loc < 32 {
                vin_mask |= 1u32 << loc;
                vin_types |= u64::from(type_code(&m, ty)) << (2 * loc);
            }
        }
    }

    let mut fout_mask = 0u8;
    let mut fout_types = 0u16;
    if input.stage == Stage::Fs {
        let fout_entries = m.io(SC_OUTPUT)?;
        let int_outs = m.int_outputs()?;
        let mut non_float_locs = HashSet::new();
        for e in fout_entries {
            let tc = type_code(&m, e.value_type);
            if tc != DMSH_VK_TYPE_FLOAT {
                non_float_locs.insert(e.location);
            }
            if e.location < 8 {
                fout_mask |= 1u8 << e.location;
                fout_types |= u16::from(tc) << (2 * e.location);
            }
        }
        if int_outs.iter().any(|l| !non_float_locs.contains(l)) {
            flags |= DMSH_VK_F_INT_OUT;
        }
    }

    let mut drv_reads = BTreeMap::new();
    for b in &binds {
        if b.kind == BindingKind::Drvcb
            && let Some(reg) = b.reg
        {
            let (offsets, dynamic) = m.block_rows(b.var_id)?;
            drv_reads.insert(reg.to_string(), DrvReadInfo { offsets, dynamic });
        }
    }

    let mut shared = input.shared;
    for b in &mut binds {
        if b.kind == BindingKind::SharedSpill {
            if let Some(sp) = &input.res.shared_spill {
                b.bytes = sp.bytes;
                shared = sp.workgroup;
            } else {
                b.kind = BindingKind::Unknown;
            }
        }
    }

    // Serialize binding records (24 bytes each).
    let mut bind_bytes = Vec::with_capacity(binds.len() * 24);
    for b in &binds {
        let rec = DmshVkBind {
            kind: b.kind as u8,
            desc: b.desc,
            binding: b.binding,
            set: b.set,
            flags: b.flags,
            count: if b.set == DMSH_VK_SET_POOL {
                0
            } else {
                b.count.min(u32::from(u16::MAX)) as u16
            },
            reg: b.reg.unwrap_or(-1),
            off: b.off,
            skind: b.skind.map_or(0, |k| k as u8),
            dim: b.dim,
            sreg: b.sreg.unwrap_or(-1),
            soff: b.soff.unwrap_or(0xFFFF),
            step: b.step,
            bytes: b.bytes,
        };
        bind_bytes.extend_from_slice(&rec.to_bytes());
    }

    let mod_count = u8::try_from(raw_mods.len())
        .map_err(|_| ShaderChainError::Format("module variant count exceeds u8".into()))?;
    let bind_count = u16::try_from(binds.len())
        .map_err(|_| ShaderChainError::Format("binding count exceeds u16".into()))?;
    let c1_len = u32::try_from(input.c1.len())
        .map_err(|_| ShaderChainError::Format("c1 payload exceeds u32".into()))?;
    let entry = DmshVkEntry {
        key: parse_key(&input.key)?,
        vin_types,
        stage: input.stage as u8,
        mod_count,
        flags,
        mod_idx: 0,
        bind_idx: 0,
        bind_count,
        fout_types,
        local: input.local,
        fout_mask,
        uint_mask,
        shared,
        c1_off: 0,
        c1_len,
        vin_mask,
        c1_off_hi: 0,
        reserved: 0,
    }
    .to_bytes();

    // Hash uncompressed SPIR-V words while still in memory (DMVKENT1).
    let hash_refs: Vec<(u32, &[u8])> = raw_mods
        .iter()
        .map(|(v, b)| (u32::from(*v), b.as_slice()))
        .collect();
    let eh = entry_hash(&entry, &bind_bytes, &input.c1, &hash_refs);

    let mut modules = Vec::with_capacity(raw_mods.len());
    for (variant, data) in raw_mods {
        let raw_size = u32::try_from(data.len())
            .map_err(|_| ShaderChainError::Format("SPIR-V module exceeds u32 bytes".into()))?;
        let (stored, codec) = compressor.compress(&data);
        modules.push(FinishedModule {
            variant,
            raw_size,
            codec,
            stored,
        });
    }

    Ok(FinishOutcome::Done(Box::new(FinishedShader {
        key: input.key.clone(),
        stage: input.stage,
        entry,
        binds: bind_bytes,
        c1: input.c1.clone(),
        modules,
        entry_hash: eh,
        ps_inputs: ps_inputs_out,
        flags,
        uint_mask,
        caps,
        exts,
        drv_reads,
        vs_pad,
        precise_minmax: n_precise,
        binding_records: binds,
    })))
}

/// Configuration for the Rayon-backed shader pipeline runner.
pub struct PipelineConfig {
    pub workers: usize,
    pub cancel: Arc<AtomicBool>,
    pub validator: Arc<ValidatorMode>,
    pub compressor: Arc<dyn ModuleCompressor>,
    pub progress: Arc<dyn ShaderProgressSink>,
}

impl PipelineConfig {
    pub fn new(workers: usize) -> Self {
        Self {
            workers: workers.max(1),
            cancel: Arc::new(AtomicBool::new(false)),
            validator: Arc::new(ValidatorMode::Disabled),
            compressor: Arc::new(ZstdCompressor::default()),
            progress: Arc::new(NoopProgressSink),
        }
    }
}

/// Runs a two-phase (non-VS first with LPT, then VS with LPT) Rayon pipeline over `jobs`,
/// feeding `ps_inputs` collected in phase 1 into phase 2 vertex output padding.
/// Checks `config.cancel` cooperatively before every item.
pub fn run_two_phase_pipeline<F>(
    jobs: &[ShaderJobEntry],
    config: &PipelineConfig,
    process_one: F,
) -> Result<Vec<(String, FinishOutcome)>, ShaderChainError>
where
    F: Fn(
            &ShaderJobEntry,
            &HashMap<String, BTreeSet<u32>>,
            Option<&SpirvValContext>,
        ) -> Result<FinishOutcome, ShaderChainError>
        + Send
        + Sync,
{
    let empty_ps = HashMap::new();
    let results = std::sync::Mutex::new(Vec::with_capacity(jobs.len()));
    run_two_phase_pipeline_streaming(
        jobs,
        config,
        &empty_ps,
        |_| Ok(()),
        process_one,
        |key, outcome| {
            results
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((key, outcome));
            Ok(())
        },
    )?;
    Ok(results.into_inner().unwrap_or_else(|e| e.into_inner()))
}

/// Runs a two-phase (non-VS first with LPT, then VS with LPT) pipeline on a **single** Rayon
/// thread pool, invoking `prepare_phase` before each phase (for batched translation) and
/// streaming every completed outcome straight into `on_result` (so finished SPIR-V buffers are
/// flushed to shards and dropped immediately rather than accumulating in RAM).
pub fn run_two_phase_pipeline_streaming<P, F, C>(
    jobs: &[ShaderJobEntry],
    config: &PipelineConfig,
    initial_ps_inputs: &HashMap<String, BTreeSet<u32>>,
    mut prepare_phase: P,
    process_one: F,
    on_result: C,
) -> Result<(), ShaderChainError>
where
    P: FnMut(&[ShaderJobEntry]) -> Result<(), ShaderChainError>,
    F: Fn(
            &ShaderJobEntry,
            &HashMap<String, BTreeSet<u32>>,
            Option<&SpirvValContext>,
        ) -> Result<FinishOutcome, ShaderChainError>
        + Send
        + Sync,
    C: Fn(String, FinishOutcome) -> Result<(), ShaderChainError> + Send + Sync,
{
    let ordered = order_jobs(jobs);
    let (non_vs, vs) = partition_phases(&ordered);
    let total = ordered.len();
    let done = AtomicUsize::new(0);

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(config.workers)
        .build()
        .map_err(|e| ShaderChainError::Format(format!("failed to create Rayon pool: {e}")))?;

    let ps_inputs = std::sync::Mutex::new(initial_ps_inputs.clone());
    config.progress.on_phase("translate");

    for phase in [non_vs, vs] {
        if phase.is_empty() {
            continue;
        }
        if config.cancel.load(Ordering::Relaxed) {
            return Err(ShaderChainError::Cancelled);
        }
        prepare_phase(phase)?;
        if config.cancel.load(Ordering::Relaxed) {
            return Err(ShaderChainError::Cancelled);
        }
        let ps_snapshot = ps_inputs.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let phase_err: Result<(), ShaderChainError> = pool.install(|| {
            phase.par_iter().try_for_each_init(
                || {
                    config
                        .validator
                        .create_thread_context()
                        .map_err(|e| e.to_string())
                },
                |val_ctx_res, job| {
                    if config.cancel.load(Ordering::Relaxed) {
                        return Err(ShaderChainError::Cancelled);
                    }
                    let val_ctx = val_ctx_res
                        .as_ref()
                        .map_err(|e| ShaderChainError::DynLib(e.clone()))?;
                    let outcome = process_one(job, &ps_snapshot, val_ctx.as_ref())?;
                    if let FinishOutcome::Done(ref fs) = outcome
                        && let Some(ref locs) = fs.ps_inputs
                    {
                        ps_inputs
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(job.key.clone(), locs.clone());
                    }
                    on_result(job.key.clone(), outcome)?;
                    let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                    config.progress.on_progress(n, total, "translate");
                    Ok(())
                },
            )
        });
        phase_err?;
    }

    config.progress.on_phase("done");
    Ok(())
}
