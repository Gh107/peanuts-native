// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Vulkan shader library binary ABI matching `engine/gfx/nvn/dmsh_abi_vk.h`,
//! `engine/gfx/nvn/dmsh_abi.h`, and `packer/vk_android_delta.py`.

use std::path::Path;

use sha2::{Digest, Sha256};

use crate::error::ShaderChainError;

// ---- Library identity & format constants (dmsh_abi_vk.h)
pub const DMSH_VK_ABI_REV: u32 = 1;
pub const DMSH_VK_LIB_FILE: &str = "dmsh_vk.lib";
pub const DMSH_VK_LIB_MAGIC: u32 = 0x4B56_534D; // "MSVK"
pub const DMSH_VK_LIB_VERSION: u32 = 1;
pub const DMSH_VK_DIR_PREFIX: &str = "v-";

// ---- Device answers
pub const DMSH_VK_SUBGROUP_SIZE: u16 = 64;
pub const DMSH_VK_SSBO_ALIGN: u16 = 64;
pub const DMSH_VK_SHARED_MAX: u32 = 32768;
pub const GATHER_BIAS: u32 = 8;

// ---- Descriptor sets & binding layout
pub const DMSH_VK_SET_DRAW: u8 = 0;
pub const DMSH_VK_SET_POOL: u8 = 1;
pub const DMSH_VK_SETS: u32 = 2;
pub const DMSH_VK_STAGE_BINDINGS: u16 = 64;

pub const DMSH_VK_STAGE_VS: u8 = 0;
pub const DMSH_VK_STAGE_TCS: u8 = 1;
pub const DMSH_VK_STAGE_TES: u8 = 2;
pub const DMSH_VK_STAGE_GS: u8 = 3;
pub const DMSH_VK_STAGE_FS: u8 = 4;
pub const DMSH_VK_STAGE_CS: u8 = 5;
pub const DMSH_VK_STAGE_TS: u8 = 6;
pub const DMSH_VK_STAGE_MS: u8 = 7;

pub const DMSH_VK_POOL_TEX_BINDING: u16 = 0;
pub const DMSH_VK_POOL_TEX_COUNT: u32 = 0x10_0000;
pub const DMSH_VK_POOL_SAMP_BINDING: u16 = 1;
pub const DMSH_VK_POOL_SAMP_COUNT: u32 = 0x1000;

// ---- Binding kinds (dmsh_abi_vk.h)
pub const DMSH_VK_KIND_CBUF: u8 = 1;
pub const DMSH_VK_KIND_C1: u8 = 2;
pub const DMSH_VK_KIND_DRVCB: u8 = 3;
pub const DMSH_VK_KIND_SUPPORT: u8 = 4;
pub const DMSH_VK_KIND_SBUF: u8 = 5;
pub const DMSH_VK_KIND_SBUF_UBO: u8 = 6;
pub const DMSH_VK_KIND_UBO_PTR: u8 = 7;
pub const DMSH_VK_KIND_TEX: u8 = 8;
pub const DMSH_VK_KIND_TBUF: u8 = 9;
pub const DMSH_VK_KIND_IMG: u8 = 10;
pub const DMSH_VK_KIND_SAMP: u8 = 11;
pub const DMSH_VK_KIND_SAMP_TEX: u8 = 12;
pub const DMSH_VK_KIND_SAMP_ID: u8 = 13;
pub const DMSH_VK_KIND_TEX_UBO: u8 = 14;
pub const DMSH_VK_KIND_SAMP_UBO: u8 = 15;
pub const DMSH_VK_KIND_TEX_C2A: u8 = 16;
pub const DMSH_VK_KIND_SAMP_C2A: u8 = 17;
pub const DMSH_VK_KIND_TEX_POOL: u8 = 18;
pub const DMSH_VK_KIND_SAMP_POOL: u8 = 19;
pub const DMSH_VK_KIND_GMEM_MAP: u8 = 20;
pub const DMSH_VK_KIND_GMEM_LOG: u8 = 21;
pub const DMSH_VK_KIND_SHARED_SPILL: u8 = 22;
pub const DMSH_VK_KIND_TEX_DYN: u8 = 23;
pub const DMSH_VK_KIND_SAMP_DYN: u8 = 24;
pub const DMSH_VK_KIND_IMG_UBO: u8 = 25;
pub const DMSH_VK_KIND_UNKNOWN: u8 = 255;

// ---- Binding record flags
pub const DMSH_VK_BF_RW: u8 = 1;
pub const DMSH_VK_BF_ATOMIC: u8 = 2;
pub const DMSH_VK_BF_FETCH1D: u8 = 4;
pub const DMSH_VK_BF_NOSLOT: u8 = 8;
pub const DMSH_VK_BF_SAMP_RAW: u8 = 16;

// ---- Image shape byte (dim)
pub const DMSH_VK_DIM_MASK: u8 = 7;
pub const DMSH_VK_DIM_ARRAY: u8 = 8;
pub const DMSH_VK_DIM_MS: u8 = 16;
pub const DMSH_VK_DIM_DEPTH: u8 = 32;
pub const DMSH_VK_DIM_SINT: u8 = 64;
pub const DMSH_VK_DIM_UINT: u8 = 128;

// ---- Module variants & codecs
pub const DMSH_VK_MOD_BASE: u8 = 0;
pub const DMSH_VK_MOD_UINT: u8 = 1;
pub const DMSH_VK_MOD_UINT_MIXED: u8 = 2;
pub const DMSH_VK_MOD_DUAL: u8 = 3;
pub const DMSH_VK_MOD_SHUFFLE_LDS: u8 = 4;

pub const DMSH_VK_CODEC_RAW: u8 = 0;
pub const DMSH_VK_CODEC_ZSTD: u8 = 1;

// ---- Specialization constants
pub const DMSH_VK_SPEC_GL_DEPTH: u32 = 0;
pub const DMSH_VK_SPEC_ALPHA_FUNC: u32 = 1;

// ---- Entry flags
pub const DMSH_VK_F_EARLY_Z: u16 = 1;
pub const DMSH_VK_F_SOFTFLOAT64: u16 = 2;
pub const DMSH_VK_F_SUBGROUP: u16 = 4;
pub const DMSH_VK_F_TF: u16 = 8;
pub const DMSH_VK_F_NV_PASSTHROUGH: u16 = 16;
pub const DMSH_VK_F_NV_VIEWPORT: u16 = 32;
pub const DMSH_VK_F_INTERLOCK: u16 = 64;
pub const DMSH_VK_F_HMMA: u16 = 128;
pub const DMSH_VK_F_NO_FACTS: u16 = 256;
pub const DMSH_VK_F_INT_OUT: u16 = 512;
pub const DMSH_VK_F_GL_DEPTH: u16 = 1024;
pub const DMSH_VK_F_ALPHA_TEST: u16 = 2048;
pub const DMSH_VK_F_VIEWPORT_CULL: u16 = 4096;
pub const DMSH_VK_F_MESH_PRIM: u16 = 8192;

// ---- Vertex input / fragment output component types
pub const DMSH_VK_TYPE_FLOAT: u8 = 0;
pub const DMSH_VK_TYPE_SINT: u8 = 1;
pub const DMSH_VK_TYPE_UINT: u8 = 2;

// ---- Struct sizes & binary invariants
pub const DMSH_VK_HEADER_SIZE: usize = 128;
pub const DMSH_VK_ENTRY_SIZE: usize = 64;
pub const DMSH_VK_BIND_SIZE: usize = 24;
pub const DMSH_VK_MOD_SIZE: usize = 16;

/// Entry field byte offsets that encode file/blob positions (zeroed in `entry_hash` and reused entries).
pub const ENTRY_POS_OFFSETS: [usize; 4] = [20, 24, 44, 56];

/// Header field byte ranges `(offset, len)` rewritten by `restamped_header`:
/// `vk_chain` (24..40) and `abi` (116..128).
pub const STAMP_FIELDS: [(usize, usize); 2] = [(24, 16), (116, 12)];

/// Maximum module blob offset representable by `(off: u32, off_hi: u16)`.
pub const BLOB_MAX: u64 = 1u64 << 48;

/// Length of an entry hash in hex digits (`vk_delta.tsv`).
pub const HASH_LEN: usize = 16;

/// Length of `DMSH_VK_ABI` digest in hex digits.
pub const ABI_LEN: usize = 12;

/// Driver constant layout constants from `engine/gfx/nvn/dmsh_abi.h`.
pub const DMSH_C2_ROW: u32 = 8;
pub const DMSH_C2_TEX: u32 = 0x20;
pub const DMSH_C2_TEX_SLOTS: u32 = 41;
pub const DMSH_C2_IMG: u32 = 0x120;
pub const DMSH_C2_IMG_SLOTS: u32 = 8;
pub const DMSH_C2_SEPTEX: u32 = 0x168;
pub const DMSH_C2_SAMP: u32 = 0x568;
pub const DMSH_C2_SEP_SLOTS: u32 = 128;
pub const DMSH_SEPTEX_SLOT0: u32 = 128;

pub const DMSH_C0_ROW: u32 = 0x10;
pub const DMSH_C0_SSBO_SLOTS: u32 = 16;
pub const DMSH_C0_SSBO_VS: u32 = 0x110;
pub const DMSH_C0_SSBO_CS: u32 = 0x310;
pub const DMSH_C0_SSBO_GS: u32 = 0x410;
pub const DMSH_C0_SSBO_PS: u32 = 0x510;
pub const DMSH_C0_SSBO_TS: u32 = 0x670;
pub const DMSH_C0_SSBO_MS: u32 = 0x770;
pub const DMSH_C0_CS_UBO: u32 = 0x210;
pub const DMSH_C0_CS_UBO_SLOTS: u32 = 16;
pub const DMSH_C0_BASE_INSTANCE: u32 = 0x644;

pub const DMSH_GMEM_MAP_CB_SLOT: u32 = 0xFF;
pub const DMSH_GMEM_LOG_CB_OFFSET: u32 = 1;
pub const DMSH_SHARED_SPILL_CB_OFFSET: u32 = 2;

/// NVN shader stage enum matching `DMSH_VK_STAGE_*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Stage {
    Vs = DMSH_VK_STAGE_VS,
    Tcs = DMSH_VK_STAGE_TCS,
    Tes = DMSH_VK_STAGE_TES,
    Gs = DMSH_VK_STAGE_GS,
    Fs = DMSH_VK_STAGE_FS,
    Cs = DMSH_VK_STAGE_CS,
    Ts = DMSH_VK_STAGE_TS,
    Ms = DMSH_VK_STAGE_MS,
}

impl Stage {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            DMSH_VK_STAGE_VS => Some(Self::Vs),
            DMSH_VK_STAGE_TCS => Some(Self::Tcs),
            DMSH_VK_STAGE_TES => Some(Self::Tes),
            DMSH_VK_STAGE_GS => Some(Self::Gs),
            DMSH_VK_STAGE_FS => Some(Self::Fs),
            DMSH_VK_STAGE_CS => Some(Self::Cs),
            DMSH_VK_STAGE_TS => Some(Self::Ts),
            DMSH_VK_STAGE_MS => Some(Self::Ms),
            _ => None,
        }
    }

    /// Parses the short stage name used in `shader_map.tsv`, package filenames, and `index.json`.
    pub fn from_short_name(name: &str) -> Option<Self> {
        match name {
            "vs" => Some(Self::Vs),
            "hs" => Some(Self::Tcs),
            "ds" => Some(Self::Tes),
            "gs" => Some(Self::Gs),
            "ps" => Some(Self::Fs),
            "cs" => Some(Self::Cs),
            "ts" => Some(Self::Ts),
            "ms" => Some(Self::Ms),
            _ => None,
        }
    }

    pub fn as_short_name(self) -> &'static str {
        match self {
            Self::Vs => "vs",
            Self::Tcs => "hs",
            Self::Tes => "ds",
            Self::Gs => "gs",
            Self::Fs => "ps",
            Self::Cs => "cs",
            Self::Ts => "ts",
            Self::Ms => "ms",
        }
    }

    /// Set-0 binding range index matching `BIND_RANGE` in `vk_android_build.py`.
    pub fn bind_range(self) -> u16 {
        match self {
            Self::Cs | Self::Ms => u16::from(DMSH_VK_STAGE_VS),
            Self::Ts => u16::from(DMSH_VK_STAGE_TCS),
            other => u16::from(other as u8),
        }
    }

    /// Base byte offset of this stage's SSBO table inside driver segment c0.
    pub fn ssbo_base(self) -> Option<u32> {
        match self {
            Self::Vs => Some(DMSH_C0_SSBO_VS),
            Self::Cs => Some(DMSH_C0_SSBO_CS),
            Self::Gs => Some(DMSH_C0_SSBO_GS),
            Self::Fs => Some(DMSH_C0_SSBO_PS),
            Self::Ts => Some(DMSH_C0_SSBO_TS),
            Self::Ms => Some(DMSH_C0_SSBO_MS),
            Self::Tcs | Self::Tes => None,
        }
    }
}

/// Binding kind matching `DMSH_VK_KIND_*` and `DMSH_KIND_*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum BindingKind {
    Cbuf = DMSH_VK_KIND_CBUF,
    C1 = DMSH_VK_KIND_C1,
    Drvcb = DMSH_VK_KIND_DRVCB,
    Support = DMSH_VK_KIND_SUPPORT,
    Sbuf = DMSH_VK_KIND_SBUF,
    SbufUbo = DMSH_VK_KIND_SBUF_UBO,
    UboPtr = DMSH_VK_KIND_UBO_PTR,
    Tex = DMSH_VK_KIND_TEX,
    Tbuf = DMSH_VK_KIND_TBUF,
    Img = DMSH_VK_KIND_IMG,
    Samp = DMSH_VK_KIND_SAMP,
    SampTex = DMSH_VK_KIND_SAMP_TEX,
    SampId = DMSH_VK_KIND_SAMP_ID,
    TexUbo = DMSH_VK_KIND_TEX_UBO,
    SampUbo = DMSH_VK_KIND_SAMP_UBO,
    TexC2a = DMSH_VK_KIND_TEX_C2A,
    SampC2a = DMSH_VK_KIND_SAMP_C2A,
    TexPool = DMSH_VK_KIND_TEX_POOL,
    SampPool = DMSH_VK_KIND_SAMP_POOL,
    GmemMap = DMSH_VK_KIND_GMEM_MAP,
    GmemLog = DMSH_VK_KIND_GMEM_LOG,
    SharedSpill = DMSH_VK_KIND_SHARED_SPILL,
    TexDyn = DMSH_VK_KIND_TEX_DYN,
    SampDyn = DMSH_VK_KIND_SAMP_DYN,
    ImgUbo = DMSH_VK_KIND_IMG_UBO,
    Unknown = DMSH_VK_KIND_UNKNOWN,
}

impl BindingKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            DMSH_VK_KIND_CBUF => Some(Self::Cbuf),
            DMSH_VK_KIND_C1 => Some(Self::C1),
            DMSH_VK_KIND_DRVCB => Some(Self::Drvcb),
            DMSH_VK_KIND_SUPPORT => Some(Self::Support),
            DMSH_VK_KIND_SBUF => Some(Self::Sbuf),
            DMSH_VK_KIND_SBUF_UBO => Some(Self::SbufUbo),
            DMSH_VK_KIND_UBO_PTR => Some(Self::UboPtr),
            DMSH_VK_KIND_TEX => Some(Self::Tex),
            DMSH_VK_KIND_TBUF => Some(Self::Tbuf),
            DMSH_VK_KIND_IMG => Some(Self::Img),
            DMSH_VK_KIND_SAMP => Some(Self::Samp),
            DMSH_VK_KIND_SAMP_TEX => Some(Self::SampTex),
            DMSH_VK_KIND_SAMP_ID => Some(Self::SampId),
            DMSH_VK_KIND_TEX_UBO => Some(Self::TexUbo),
            DMSH_VK_KIND_SAMP_UBO => Some(Self::SampUbo),
            DMSH_VK_KIND_TEX_C2A => Some(Self::TexC2a),
            DMSH_VK_KIND_SAMP_C2A => Some(Self::SampC2a),
            DMSH_VK_KIND_TEX_POOL => Some(Self::TexPool),
            DMSH_VK_KIND_SAMP_POOL => Some(Self::SampPool),
            DMSH_VK_KIND_GMEM_MAP => Some(Self::GmemMap),
            DMSH_VK_KIND_GMEM_LOG => Some(Self::GmemLog),
            DMSH_VK_KIND_SHARED_SPILL => Some(Self::SharedSpill),
            DMSH_VK_KIND_TEX_DYN => Some(Self::TexDyn),
            DMSH_VK_KIND_SAMP_DYN => Some(Self::SampDyn),
            DMSH_VK_KIND_IMG_UBO => Some(Self::ImgUbo),
            DMSH_VK_KIND_UNKNOWN => Some(Self::Unknown),
            _ => None,
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "cbuf" => Some(Self::Cbuf),
            "c1" => Some(Self::C1),
            "drvcb" => Some(Self::Drvcb),
            "support" => Some(Self::Support),
            "sbuf" => Some(Self::Sbuf),
            "sbuf_ubo" => Some(Self::SbufUbo),
            "ubo_ptr" => Some(Self::UboPtr),
            "tex" => Some(Self::Tex),
            "tbuf" => Some(Self::TBUF_ALIAS),
            "img" => Some(Self::Img),
            "samp" => Some(Self::Samp),
            "samp_tex" => Some(Self::SampTex),
            "samp_id" => Some(Self::SampId),
            "tex_ubo" => Some(Self::TexUbo),
            "samp_ubo" => Some(Self::SampUbo),
            "tex_c2a" => Some(Self::TexC2a),
            "samp_c2a" => Some(Self::SampC2a),
            "tex_pool" => Some(Self::TexPool),
            "samp_pool" => Some(Self::SampPool),
            "gmem_map" => Some(Self::GmemMap),
            "gmem_log" => Some(Self::GmemLog),
            "shared_spill" => Some(Self::SharedSpill),
            "tex_dyn" => Some(Self::TexDyn),
            "samp_dyn" => Some(Self::SampDyn),
            "img_ubo" => Some(Self::ImgUbo),
            "?" => Some(Self::Unknown),
            _ => None,
        }
    }

    const TBUF_ALIAS: Self = Self::Tbuf;

    pub fn as_name(self) -> &'static str {
        match self {
            Self::Cbuf => "cbuf",
            Self::C1 => "c1",
            Self::Drvcb => "drvcb",
            Self::Support => "support",
            Self::Sbuf => "sbuf",
            Self::SbufUbo => "sbuf_ubo",
            Self::UboPtr => "ubo_ptr",
            Self::Tex => "tex",
            Self::Tbuf => "tbuf",
            Self::Img => "img",
            Self::Samp => "samp",
            Self::SampTex => "samp_tex",
            Self::SampId => "samp_id",
            Self::TexUbo => "tex_ubo",
            Self::SampUbo => "samp_ubo",
            Self::TexC2a => "tex_c2a",
            Self::SampC2a => "samp_c2a",
            Self::TexPool => "tex_pool",
            Self::SampPool => "samp_pool",
            Self::GmemMap => "gmem_map",
            Self::GmemLog => "gmem_log",
            Self::SharedSpill => "shared_spill",
            Self::TexDyn => "tex_dyn",
            Self::SampDyn => "samp_dyn",
            Self::ImgUbo => "img_ubo",
            Self::Unknown => "?",
        }
    }

    /// True for binding kinds that require a decoded `reg` slot (else `DMSH_VK_BF_NOSLOT`).
    pub fn is_slot_kind(self) -> bool {
        matches!(
            self,
            Self::Cbuf
                | Self::Samp
                | Self::SampTex
                | Self::Tex
                | Self::Img
                | Self::Tbuf
                | Self::Sbuf
                | Self::UboPtr
                | Self::SbufUbo
                | Self::TexUbo
                | Self::SampUbo
                | Self::SampId
                | Self::ImgUbo
        )
    }
}

/// Binary header of `dmsh_vk.lib` (128 bytes, little-endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct DmshVkHeader {
    pub magic: u32,
    pub version: u32,
    pub chain: [u8; 16],
    pub vk_chain: [u8; 16],
    pub game: [u8; 16],
    pub inputs: [u8; 16],
    pub entry_count: u32,
    pub entry_off: u32,
    pub bind_count: u32,
    pub bind_off: u32,
    pub mod_count: u32,
    pub mod_off: u32,
    pub blob_off: u64,
    pub blob_size: u64,
    pub subgroup_size: u16,
    pub ssbo_align: u16,
    pub abi: [u8; 12],
}

/// Binary entry record of `dmsh_vk.lib` (64 bytes, little-endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct DmshVkEntry {
    pub key: u64,
    pub vin_types: u64,
    pub stage: u8,
    pub mod_count: u8,
    pub flags: u16,
    pub mod_idx: u32,
    pub bind_idx: u32,
    pub bind_count: u16,
    pub fout_types: u16,
    pub local: [u16; 3],
    pub fout_mask: u8,
    pub uint_mask: u8,
    pub shared: u32,
    pub c1_off: u32,
    pub c1_len: u32,
    pub vin_mask: u32,
    pub c1_off_hi: u32,
    pub reserved: u32,
}

/// Binary binding record of `dmsh_vk.lib` (24 bytes, little-endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct DmshVkBind {
    pub kind: u8,
    pub desc: u8,
    pub binding: u16,
    pub set: u8,
    pub flags: u8,
    pub count: u16,
    pub reg: i16,
    pub off: u16,
    pub skind: u8,
    pub dim: u8,
    pub sreg: i16,
    pub soff: u16,
    pub step: u16,
    pub bytes: u32,
}

/// Binary module record of `dmsh_vk.lib` (16 bytes, little-endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct DmshVkModule {
    pub off: u32,
    pub size: u32,
    pub stored: u32,
    pub variant: u8,
    pub codec: u8,
    pub off_hi: u16,
}

const _: () = assert!(std::mem::size_of::<DmshVkHeader>() == DMSH_VK_HEADER_SIZE);
const _: () = assert!(std::mem::size_of::<DmshVkEntry>() == DMSH_VK_ENTRY_SIZE);
const _: () = assert!(std::mem::size_of::<DmshVkBind>() == DMSH_VK_BIND_SIZE);
const _: () = assert!(std::mem::size_of::<DmshVkModule>() == DMSH_VK_MOD_SIZE);

impl DmshVkHeader {
    pub fn to_bytes(&self) -> [u8; DMSH_VK_HEADER_SIZE] {
        let mut b = [0u8; DMSH_VK_HEADER_SIZE];
        b[0..4].copy_from_slice(&self.magic.to_le_bytes());
        b[4..8].copy_from_slice(&self.version.to_le_bytes());
        b[8..24].copy_from_slice(&self.chain);
        b[24..40].copy_from_slice(&self.vk_chain);
        b[40..56].copy_from_slice(&self.game);
        b[56..72].copy_from_slice(&self.inputs);
        b[72..76].copy_from_slice(&self.entry_count.to_le_bytes());
        b[76..80].copy_from_slice(&self.entry_off.to_le_bytes());
        b[80..84].copy_from_slice(&self.bind_count.to_le_bytes());
        b[84..88].copy_from_slice(&self.bind_off.to_le_bytes());
        b[88..92].copy_from_slice(&self.mod_count.to_le_bytes());
        b[92..96].copy_from_slice(&self.mod_off.to_le_bytes());
        b[96..104].copy_from_slice(&self.blob_off.to_le_bytes());
        b[104..112].copy_from_slice(&self.blob_size.to_le_bytes());
        b[112..114].copy_from_slice(&self.subgroup_size.to_le_bytes());
        b[114..116].copy_from_slice(&self.ssbo_align.to_le_bytes());
        b[116..128].copy_from_slice(&self.abi);
        b
    }

    pub fn from_bytes(b: &[u8; DMSH_VK_HEADER_SIZE]) -> Self {
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let u16_at = |o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());
        Self {
            magic: u32_at(0),
            version: u32_at(4),
            chain: b[8..24].try_into().unwrap(),
            vk_chain: b[24..40].try_into().unwrap(),
            game: b[40..56].try_into().unwrap(),
            inputs: b[56..72].try_into().unwrap(),
            entry_count: u32_at(72),
            entry_off: u32_at(76),
            bind_count: u32_at(80),
            bind_off: u32_at(84),
            mod_count: u32_at(88),
            mod_off: u32_at(92),
            blob_off: u64_at(96),
            blob_size: u64_at(104),
            subgroup_size: u16_at(112),
            ssbo_align: u16_at(114),
            abi: b[116..128].try_into().unwrap(),
        }
    }

    pub fn chain_str(&self) -> String {
        decode_ascii_field(&self.chain)
    }

    pub fn vk_chain_str(&self) -> String {
        decode_ascii_field(&self.vk_chain)
    }

    pub fn game_str(&self) -> String {
        decode_ascii_field(&self.game)
    }

    pub fn inputs_str(&self) -> String {
        decode_ascii_field(&self.inputs)
    }

    /// Returns the 12-hex-digit ABI digest or empty string when zeroed / non-hex.
    pub fn abi_str(&self) -> String {
        let non_zero = self.abi.iter().any(|&c| c != 0);
        let all_hex = self
            .abi
            .iter()
            .all(|&c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c));
        if non_zero && all_hex {
            decode_ascii_field(&self.abi)
        } else {
            String::new()
        }
    }
}

impl DmshVkEntry {
    pub fn to_bytes(&self) -> [u8; DMSH_VK_ENTRY_SIZE] {
        let mut b = [0u8; DMSH_VK_ENTRY_SIZE];
        b[0..8].copy_from_slice(&self.key.to_le_bytes());
        b[8..16].copy_from_slice(&self.vin_types.to_le_bytes());
        b[16] = self.stage;
        b[17] = self.mod_count;
        b[18..20].copy_from_slice(&self.flags.to_le_bytes());
        b[20..24].copy_from_slice(&self.mod_idx.to_le_bytes());
        b[24..28].copy_from_slice(&self.bind_idx.to_le_bytes());
        b[28..30].copy_from_slice(&self.bind_count.to_le_bytes());
        b[30..32].copy_from_slice(&self.fout_types.to_le_bytes());
        b[32..34].copy_from_slice(&self.local[0].to_le_bytes());
        b[34..36].copy_from_slice(&self.local[1].to_le_bytes());
        b[36..38].copy_from_slice(&self.local[2].to_le_bytes());
        b[38] = self.fout_mask;
        b[39] = self.uint_mask;
        b[40..44].copy_from_slice(&self.shared.to_le_bytes());
        b[44..48].copy_from_slice(&self.c1_off.to_le_bytes());
        b[48..52].copy_from_slice(&self.c1_len.to_le_bytes());
        b[52..56].copy_from_slice(&self.vin_mask.to_le_bytes());
        b[56..60].copy_from_slice(&self.c1_off_hi.to_le_bytes());
        b[60..64].copy_from_slice(&self.reserved.to_le_bytes());
        b
    }

    pub fn from_bytes(b: &[u8; DMSH_VK_ENTRY_SIZE]) -> Self {
        let u16_at = |o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        Self {
            key: u64_at(0),
            vin_types: u64_at(8),
            stage: b[16],
            mod_count: b[17],
            flags: u16_at(18),
            mod_idx: u32_at(20),
            bind_idx: u32_at(24),
            bind_count: u16_at(28),
            fout_types: u16_at(30),
            local: [u16_at(32), u16_at(34), u16_at(36)],
            fout_mask: b[38],
            uint_mask: b[39],
            shared: u32_at(40),
            c1_off: u32_at(44),
            c1_len: u32_at(48),
            vin_mask: u32_at(52),
            c1_off_hi: u32_at(56),
            reserved: u32_at(60),
        }
    }

    pub fn c1_offset(&self) -> u64 {
        (u64::from(self.c1_off_hi) << 32) | u64::from(self.c1_off)
    }

    pub fn set_c1_offset(&mut self, offset: u64) {
        let (lo, hi) = split_c1_off(offset);
        self.c1_off = lo;
        self.c1_off_hi = hi;
    }
}

impl DmshVkBind {
    pub fn to_bytes(&self) -> [u8; DMSH_VK_BIND_SIZE] {
        let mut b = [0u8; DMSH_VK_BIND_SIZE];
        b[0] = self.kind;
        b[1] = self.desc;
        b[2..4].copy_from_slice(&self.binding.to_le_bytes());
        b[4] = self.set;
        b[5] = self.flags;
        b[6..8].copy_from_slice(&self.count.to_le_bytes());
        b[8..10].copy_from_slice(&self.reg.to_le_bytes());
        b[10..12].copy_from_slice(&self.off.to_le_bytes());
        b[12] = self.skind;
        b[13] = self.dim;
        b[14..16].copy_from_slice(&self.sreg.to_le_bytes());
        b[16..18].copy_from_slice(&self.soff.to_le_bytes());
        b[18..20].copy_from_slice(&self.step.to_le_bytes());
        b[20..24].copy_from_slice(&self.bytes.to_le_bytes());
        b
    }

    pub fn from_bytes(b: &[u8; DMSH_VK_BIND_SIZE]) -> Self {
        let u16_at = |o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());
        let i16_at = |o: usize| i16::from_le_bytes(b[o..o + 2].try_into().unwrap());
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        Self {
            kind: b[0],
            desc: b[1],
            binding: u16_at(2),
            set: b[4],
            flags: b[5],
            count: u16_at(6),
            reg: i16_at(8),
            off: u16_at(10),
            skind: b[12],
            dim: b[13],
            sreg: i16_at(14),
            soff: u16_at(16),
            step: u16_at(18),
            bytes: u32_at(20),
        }
    }
}

impl DmshVkModule {
    pub fn to_bytes(&self) -> [u8; DMSH_VK_MOD_SIZE] {
        let mut b = [0u8; DMSH_VK_MOD_SIZE];
        b[0..4].copy_from_slice(&self.off.to_le_bytes());
        b[4..8].copy_from_slice(&self.size.to_le_bytes());
        b[8..12].copy_from_slice(&self.stored.to_le_bytes());
        b[12] = self.variant;
        b[13] = self.codec;
        b[14..16].copy_from_slice(&self.off_hi.to_le_bytes());
        b
    }

    pub fn from_bytes(b: &[u8; DMSH_VK_MOD_SIZE]) -> Self {
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let u16_at = |o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());
        Self {
            off: u32_at(0),
            size: u32_at(4),
            stored: u32_at(8),
            variant: b[12],
            codec: b[13],
            off_hi: u16_at(14),
        }
    }

    pub fn offset(&self) -> u64 {
        mod_off(self.off, self.off_hi)
    }
}

/// Combines low 32 bits and high 16 bits of a module blob offset (>4 GiB safe).
#[inline]
pub fn mod_off(off: u32, off_hi: u16) -> u64 {
    (u64::from(off_hi) << 32) | u64::from(off)
}

/// Splits a 48-bit module blob offset into `(off, off_hi)`, rejecting values `>= BLOB_MAX`.
#[inline]
pub fn split_mod_off(off: u64) -> Result<(u32, u16), ShaderChainError> {
    if off >= BLOB_MAX {
        return Err(ShaderChainError::BlobOverflow(off, BLOB_MAX - 1));
    }
    Ok((off as u32, (off >> 32) as u16))
}

/// Reads the 64-bit `c1` blob offset from a raw 64-byte entry record (`c1_off_hi << 32 | c1_off`).
#[inline]
pub fn c1_off(entry: &[u8; DMSH_VK_ENTRY_SIZE]) -> u64 {
    let lo = u32::from_le_bytes(entry[44..48].try_into().unwrap());
    let hi = u32::from_le_bytes(entry[56..60].try_into().unwrap());
    (u64::from(hi) << 32) | u64::from(lo)
}

/// Splits a 64-bit `c1` blob offset into `(c1_off, c1_off_hi)`.
#[inline]
pub fn split_c1_off(off: u64) -> (u32, u32) {
    (off as u32, (off >> 32) as u32)
}

/// Returns a copy of `entry` with file-position fields (`ENTRY_POS_OFFSETS`) zeroed.
pub fn zeroed_entry(entry: &[u8; DMSH_VK_ENTRY_SIZE]) -> [u8; DMSH_VK_ENTRY_SIZE] {
    let mut e = *entry;
    for off in ENTRY_POS_OFFSETS {
        e[off..off + 4].fill(0);
    }
    e
}

/// Writes file-position fields (`mod_idx`, `bind_idx`, `c1_off`, `c1_off_hi`) into a raw entry.
pub fn set_entry_positions(
    entry: &mut [u8; DMSH_VK_ENTRY_SIZE],
    mod_idx: u32,
    bind_idx: u32,
    c1_offset: u64,
) {
    let (lo, hi) = split_c1_off(c1_offset);
    entry[20..24].copy_from_slice(&mod_idx.to_le_bytes());
    entry[24..28].copy_from_slice(&bind_idx.to_le_bytes());
    entry[44..48].copy_from_slice(&lo.to_le_bytes());
    entry[56..60].copy_from_slice(&hi.to_le_bytes());
}

/// Computes `entry_hash` (`DMVKENT1`), matching `packer/vk_android_delta.py:entry_hash` byte-for-byte.
pub fn entry_hash(
    entry: &[u8; DMSH_VK_ENTRY_SIZE],
    binds: &[u8],
    c1: &[u8],
    modules: &[(u32, &[u8])],
) -> String {
    let mut h = Sha256::new();
    h.update(b"DMVKENT1");
    h.update(zeroed_entry(entry));
    h.update((binds.len() as u32).to_le_bytes());
    h.update(binds);
    h.update((c1.len() as u32).to_le_bytes());
    h.update(c1);
    for &(variant, spirv) in modules {
        h.update(variant.to_le_bytes());
        h.update((spirv.len() as u32).to_le_bytes());
        h.update(spirv);
    }
    let digest = hex::encode(h.finalize());
    digest[..HASH_LEN].to_string()
}

/// Strips `/* ... */` (replaced by a single space) and `// ...` (removed) comments, matching
/// `vk_android_delta.py:abi_digest`.
pub fn strip_c_comments(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut no_block = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            if let Some(end_rel) = input[i + 2..].find("*/") {
                no_block.push(' ');
                i += 2 + end_rel + 2;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        no_block.push(ch);
        i += ch.len_utf8();
    }
    let mut out = String::with_capacity(no_block.len());
    let mut j = 0;
    let nb = no_block.as_bytes();
    while j < nb.len() {
        if nb[j] == b'/' && j + 1 < nb.len() && nb[j + 1] == b'/' {
            while j < nb.len() && nb[j] != b'\n' {
                j += 1;
            }
            continue;
        }
        let ch = no_block[j..].chars().next().unwrap();
        out.push(ch);
        j += ch.len_utf8();
    }
    out
}

/// Computes `DMSH_VK_ABI` from `(basename, content)` pairs matching `vk_android_delta.py:abi_digest`.
pub fn abi_digest_from_contents(files: &[(&str, &str)]) -> String {
    let mut h = Sha256::new();
    h.update(b"dmsh_vk_abi\0");
    for &(name, content) in files {
        let stripped = strip_c_comments(content);
        let collapsed = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
        h.update(name.as_bytes());
        h.update(b"\0");
        h.update(collapsed.as_bytes());
        h.update(b"\0");
    }
    let digest = hex::encode(h.finalize());
    digest[..ABI_LEN].to_string()
}

/// Computes `DMSH_VK_ABI` from the `dmsh_abi_vk.h` and `dmsh_abi.h` files on disk.
pub fn abi_digest(abi_vk_path: &Path, abi_path: &Path) -> Result<String, ShaderChainError> {
    let vk_text = std::fs::read_to_string(abi_vk_path)?;
    let abi_text = std::fs::read_to_string(abi_path)?;
    let vk_name = abi_vk_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| ShaderChainError::Format("invalid dmsh_abi_vk.h filename".into()))?;
    let abi_name = abi_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| ShaderChainError::Format("invalid dmsh_abi.h filename".into()))?;
    Ok(abi_digest_from_contents(&[
        (vk_name, &vk_text),
        (abi_name, &abi_text),
    ]))
}

/// NUL-pads an ASCII string into a fixed 16-byte header field (truncating if longer than 16 bytes).
pub fn pad_ascii_16(s: &str) -> [u8; 16] {
    let mut out = [0u8; 16];
    let bytes = s.as_bytes();
    let n = bytes.len().min(16);
    out[..n].copy_from_slice(&bytes[..n]);
    out
}

/// NUL-pads an ASCII string into a fixed 12-byte header field (truncating if longer than 12 bytes).
pub fn pad_ascii_12(s: &str) -> [u8; 12] {
    let mut out = [0u8; 12];
    let bytes = s.as_bytes();
    let n = bytes.len().min(12);
    out[..n].copy_from_slice(&bytes[..n]);
    out
}

/// Decodes a NUL-padded ASCII field, stripping trailing NUL bytes.
pub fn decode_ascii_field(b: &[u8]) -> String {
    let end = b.iter().rposition(|&c| c != 0).map_or(0, |i| i + 1);
    String::from_utf8_lossy(&b[..end]).into_owned()
}

/// Rewrites `STAMP_FIELDS` (`vk_chain` and `abi`) inside a 128-byte library header.
pub fn restamped_header(
    head: &[u8; DMSH_VK_HEADER_SIZE],
    version: &str,
    abi: &str,
) -> [u8; DMSH_VK_HEADER_SIZE] {
    let mut h = *head;
    let (vo, vn) = STAMP_FIELDS[0];
    let (ao, an) = STAMP_FIELDS[1];
    h[vo..vo + vn].copy_from_slice(&pad_ascii_16(version));
    h[ao..ao + an].copy_from_slice(&pad_ascii_12(abi));
    h
}

/// Encodes `DmshVkBind.dim` matching `vk_android_build.py:dim_byte`.
pub fn dim_byte(
    dim: u32,
    array: bool,
    ms: bool,
    depth: bool,
    sampled_int: Option<(u32, u32)>,
) -> u8 {
    let mut v = (dim as u8) & DMSH_VK_DIM_MASK;
    if array {
        v |= DMSH_VK_DIM_ARRAY;
    }
    if ms {
        v |= DMSH_VK_DIM_MS;
    }
    if depth {
        v |= DMSH_VK_DIM_DEPTH;
    }
    if let Some((_, signed)) = sampled_int {
        v |= if signed != 0 {
            DMSH_VK_DIM_SINT
        } else {
            DMSH_VK_DIM_UINT
        };
    }
    v
}

/// Formats a 64-bit shader key as 16 lowercase hex digits.
pub fn format_key(key: u64) -> String {
    format!("{key:016x}")
}

/// Parses a 16-hex-digit shader key into a `u64`.
pub fn parse_key(key: &str) -> Result<u64, ShaderChainError> {
    if key.len() != 16 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ShaderChainError::Format(format!(
            "invalid 16-hex shader key: {key}"
        )));
    }
    u64::from_str_radix(key, 16)
        .map_err(|_| ShaderChainError::Format(format!("invalid shader key: {key}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_header_entry_bind_module() {
        let h = DmshVkHeader {
            magic: DMSH_VK_LIB_MAGIC,
            version: DMSH_VK_LIB_VERSION,
            chain: pad_ascii_16("abcdef012345"),
            vk_chain: pad_ascii_16("df9ea1d5d178"),
            game: pad_ascii_16("0100000000001000"),
            inputs: pad_ascii_16("112233445566"),
            entry_count: 1,
            entry_off: 128,
            bind_count: 2,
            bind_off: 192,
            mod_count: 3,
            mod_off: 240,
            blob_off: 288,
            blob_size: 4096,
            subgroup_size: DMSH_VK_SUBGROUP_SIZE,
            ssbo_align: DMSH_VK_SSBO_ALIGN,
            abi: pad_ascii_12("288a138fa7d1"),
        };
        let bytes = h.to_bytes();
        let h2 = DmshVkHeader::from_bytes(&bytes);
        assert_eq!(h, h2);
        assert_eq!(h2.chain_str(), "abcdef012345");
        assert_eq!(h2.vk_chain_str(), "df9ea1d5d178");
        assert_eq!(h2.game_str(), "0100000000001000");
        assert_eq!(h2.abi_str(), "288a138fa7d1");

        let e = DmshVkEntry {
            key: 0x0123_4567_89ab_cdef,
            vin_types: 0x1234,
            stage: DMSH_VK_STAGE_FS,
            mod_count: 2,
            flags: DMSH_VK_F_EARLY_Z | DMSH_VK_F_ALPHA_TEST,
            mod_idx: 7,
            bind_idx: 9,
            bind_count: 4,
            fout_types: 0x0002,
            local: [1, 1, 1],
            fout_mask: 0x03,
            uint_mask: 0x02,
            shared: 0,
            c1_off: 0x8000_0010,
            c1_len: 256,
            vin_mask: 0x1f,
            c1_off_hi: 2,
            reserved: 0,
        };
        let eb = e.to_bytes();
        let e2 = DmshVkEntry::from_bytes(&eb);
        assert_eq!(e, e2);
        assert_eq!(c1_off(&eb), (2u64 << 32) | 0x8000_0010);
        let z = zeroed_entry(&eb);
        assert_eq!(u32::from_le_bytes(z[20..24].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(z[24..28].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(z[44..48].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(z[56..60].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(z[48..52].try_into().unwrap()), 256);

        let b = DmshVkBind {
            kind: DMSH_VK_KIND_TEX_UBO,
            desc: 1,
            binding: 257,
            set: 0,
            flags: DMSH_VK_BF_SAMP_RAW,
            count: 4,
            reg: -1,
            off: 0x20,
            skind: DMSH_VK_KIND_SAMP_ID,
            dim: dim_byte(1, true, false, true, Some((32, 0))),
            sreg: 12,
            soff: 0xFFFF,
            step: 0x100,
            bytes: 0,
        };
        assert_eq!(b, DmshVkBind::from_bytes(&b.to_bytes()));

        let big_off = (5u64 << 32) | 0x1234_5670;
        let (lo, hi) = split_mod_off(big_off).unwrap();
        let m = DmshVkModule {
            off: lo,
            size: 1024,
            stored: 512,
            variant: DMSH_VK_MOD_UINT,
            codec: DMSH_VK_CODEC_ZSTD,
            off_hi: hi,
        };
        assert_eq!(m.offset(), big_off);
        assert_eq!(m, DmshVkModule::from_bytes(&m.to_bytes()));
    }

    #[test]
    fn blob_overflow_rejected() {
        assert!(split_mod_off(BLOB_MAX).is_err());
        assert!(split_mod_off(BLOB_MAX - 1).is_ok());
    }
}
