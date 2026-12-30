// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The format plan: which Vulkan format an NVN format is made and viewed in, its block (bytes,
//! width, height) and how its texels get there. Formerly `vka_tex.c` (`fmt_ent_of`,
//! `fmt_of_slow`) and `nvn_tex.c` (`fmt_of`); `tests/data/nvn_formats.tsv` is what that code
//! answered for every NVN format.

/// VkFormat values (`vulkan_core.h`; C has them there).
/// cbindgen:ignore
pub mod vk {
    pub const ASTC_4X4_UNORM_BLOCK: i32 = 157;
    pub const ASTC_4X4_SRGB_BLOCK: i32 = 158;
    pub const ASTC_12X12_SRGB_BLOCK: i32 = 184;
    pub const UNDEFINED: i32 = 0;
    pub const R5G6B5_UNORM_PACK16: i32 = 4;
    pub const B5G6R5_UNORM_PACK16: i32 = 5;
    pub const A1R5G5B5_UNORM_PACK16: i32 = 8;
    pub const R8_UNORM: i32 = 9;
    pub const R8_SNORM: i32 = 10;
    pub const R8_UINT: i32 = 13;
    pub const R8_SINT: i32 = 14;
    pub const R8_SRGB: i32 = 15;
    pub const R8G8_UNORM: i32 = 16;
    pub const R8G8_SNORM: i32 = 17;
    pub const R8G8_UINT: i32 = 20;
    pub const R8G8_SINT: i32 = 21;
    pub const R8G8_SRGB: i32 = 22;
    pub const R8G8B8A8_UNORM: i32 = 37;
    pub const R8G8B8A8_SNORM: i32 = 38;
    pub const R8G8B8A8_UINT: i32 = 41;
    pub const R8G8B8A8_SINT: i32 = 42;
    pub const R8G8B8A8_SRGB: i32 = 43;
    pub const B8G8R8A8_UNORM: i32 = 44;
    pub const B8G8R8A8_SRGB: i32 = 50;
    pub const A8B8G8R8_UNORM_PACK32: i32 = 51;
    pub const A8B8G8R8_SRGB_PACK32: i32 = 57;
    pub const A2R10G10B10_UNORM_PACK32: i32 = 58;
    pub const A2B10G10R10_UNORM_PACK32: i32 = 64;
    pub const A2B10G10R10_SNORM_PACK32: i32 = 65;
    pub const A2B10G10R10_UINT_PACK32: i32 = 68;
    pub const A2B10G10R10_SINT_PACK32: i32 = 69;
    pub const R16_UNORM: i32 = 70;
    pub const R16_SNORM: i32 = 71;
    pub const R16_UINT: i32 = 74;
    pub const R16_SINT: i32 = 75;
    pub const R16_SFLOAT: i32 = 76;
    pub const R16G16_UNORM: i32 = 77;
    pub const R16G16_SNORM: i32 = 78;
    pub const R16G16_UINT: i32 = 81;
    pub const R16G16_SINT: i32 = 82;
    pub const R16G16_SFLOAT: i32 = 83;
    pub const R16G16B16A16_UNORM: i32 = 91;
    pub const R16G16B16A16_SNORM: i32 = 92;
    pub const R16G16B16A16_UINT: i32 = 95;
    pub const R16G16B16A16_SINT: i32 = 96;
    pub const R16G16B16A16_SFLOAT: i32 = 97;
    pub const R32_UINT: i32 = 98;
    pub const R32_SINT: i32 = 99;
    pub const R32_SFLOAT: i32 = 100;
    pub const R32G32_UINT: i32 = 101;
    pub const R32G32_SINT: i32 = 102;
    pub const R32G32_SFLOAT: i32 = 103;
    pub const R32G32B32_UINT: i32 = 104;
    pub const R32G32B32_SINT: i32 = 105;
    pub const R32G32B32_SFLOAT: i32 = 106;
    pub const R32G32B32A32_UINT: i32 = 107;
    pub const R32G32B32A32_SINT: i32 = 108;
    pub const R32G32B32A32_SFLOAT: i32 = 109;
    pub const B10G11R11_UFLOAT_PACK32: i32 = 122;
    pub const E5B9G9R9_UFLOAT_PACK32: i32 = 123;
    pub const D16_UNORM: i32 = 124;
    pub const X8_D24_UNORM_PACK32: i32 = 125;
    pub const D32_SFLOAT: i32 = 126;
    pub const S8_UINT: i32 = 127;
    pub const D24_UNORM_S8_UINT: i32 = 129;
    pub const D32_SFLOAT_S8_UINT: i32 = 130;
    pub const BC1_RGB_UNORM_BLOCK: i32 = 131;
    pub const BC1_RGB_SRGB_BLOCK: i32 = 132;
    pub const BC1_RGBA_UNORM_BLOCK: i32 = 133;
    pub const BC1_RGBA_SRGB_BLOCK: i32 = 134;
    pub const BC2_UNORM_BLOCK: i32 = 135;
    pub const BC2_SRGB_BLOCK: i32 = 136;
    pub const BC3_UNORM_BLOCK: i32 = 137;
    pub const BC3_SRGB_BLOCK: i32 = 138;
    pub const BC4_UNORM_BLOCK: i32 = 139;
    pub const BC4_SNORM_BLOCK: i32 = 140;
    pub const BC5_UNORM_BLOCK: i32 = 141;
    pub const BC5_SNORM_BLOCK: i32 = 142;
    pub const BC6H_UFLOAT_BLOCK: i32 = 143;
    pub const BC6H_SFLOAT_BLOCK: i32 = 144;
    pub const BC7_UNORM_BLOCK: i32 = 145;
    pub const BC7_SRGB_BLOCK: i32 = 146;
    pub const A4B4G4R4_UNORM_PACK16: i32 = 1000340001;
    pub const A1B5G5R5_UNORM_PACK16: i32 = 1000470000;
}

/// `VkFormatFeatureFlagBits` the plan asks about.
pub const FEAT_SAMPLED_IMAGE: u32 = 0x0000_0001;
pub const FEAT_STORAGE_IMAGE: u32 = 0x0000_0002;
pub const FEAT_DEPTH_STENCIL_ATTACHMENT: u32 = 0x0000_0200;
pub const FEAT_BLIT_SRC: u32 = 0x0000_0400;
pub const FEAT_BLIT_DST: u32 = 0x0000_0800;
pub const FEAT_TRANSFER_DST: u32 = 0x0000_8000;

/// How the texels reach the image.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PnTexDecode {
    /// The GPU reads the format itself.
    #[default]
    Native = 0,
    /// Block-compressed (BCn) blocks decoded on the CPU into an uncompressed format.
    CpuBcn = 1,
    /// Block-compressed (BCn) blocks transcoded on the GPU into ASTC 4x4.
    GpuBcnToAstc = 2,
}

/// What an NVN format is on this device (`vka_fmt` in C).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnFormatPlan {
    /// The image's VkFormat (8-bit sRGB formats are stored as their UNORM twin: the present and copies move raw bytes, views
    /// add the sRGB decode).
    pub vk: i32,
    /// The VkFormat views and clears use (the sRGB twin of `vk` for an sRGB format).
    pub view: i32,
    /// 0 float / unorm / snorm, 1 uint, 2 sint, 3 depth, 4 stencil, 5 depth-stencil.
    pub kind: u8,
    /// Stored as UNORM, viewed and cleared as sRGB.
    pub srgb: u8,
    /// Bytes per block, block width and height (1 and 1 when uncompressed, also after a decode).
    pub bpb: u8,
    pub bw: u8,
    pub bh: u8,
    pub decode: PnTexDecode,
}

/// An NVN format's Vulkan format, kind and sRGB flag (`vk::UNDEFINED` when it has none).
pub fn nvn_vk(f: i32) -> (i32, u8, u8) {
    use vk::*;
    if (0x79..=0x86).contains(&f) {
        return (ASTC_4X4_UNORM_BLOCK + 2 * (f - 0x79), 0, 0); // the 14 ASTC block sizes are in the same order in both enums
    }
    if (0x87..=0x94).contains(&f) {
        return (ASTC_4X4_UNORM_BLOCK + 2 * (f - 0x87), 0, 1);
    }
    let c = |v| (v, 0, 0);
    let u = |v| (v, 1, 0);
    let s = |v| (v, 2, 0);
    let srgb = |v| (v, 0, 1);
    match f {
        0x01 => c(R8_UNORM),
        0x51 | 0x03 => u(R8_UINT),
        0x52 | 0x04 => s(R8_SINT),
        0x02 => c(R8_SNORM),
        0x05 => c(R16_SFLOAT),
        0x06 => c(R16_UNORM),
        0x07 => c(R16_SNORM),
        0x08 | 0x53 => u(R16_UINT),
        0x09 | 0x54 => s(R16_SINT),
        0x0A => c(R32_SFLOAT),
        0x0B | 0x55 => u(R32_UINT),
        0x0C | 0x56 => s(R32_SINT),
        0x0D => c(R8G8_UNORM),
        0x0E => c(R8G8_SNORM),
        0x0F | 0x57 => u(R8G8_UINT),
        0x10 | 0x58 => s(R8G8_SINT),
        0x11 => c(R16G16_SFLOAT),
        0x12 => c(R16G16_UNORM),
        0x13 => c(R16G16_SNORM),
        0x14 | 0x59 => u(R16G16_UINT),
        0x15 | 0x5A => s(R16G16_SINT),
        0x16 => c(R32G32_SFLOAT),
        0x17 | 0x5B => u(R32G32_UINT),
        0x18 | 0x5C => s(R32G32_SINT),
        0x22 => c(R32G32B32_SFLOAT),
        0x23 | 0x61 => u(R32G32B32_UINT),
        0x24 | 0x62 => s(R32G32B32_SINT),
        0x25 | 0x6D => c(R8G8B8A8_UNORM),
        0x26 | 0x6E => c(R8G8B8A8_SNORM),
        0x27 | 0x6F | 0x63 => u(R8G8B8A8_UINT),
        0x28 | 0x70 | 0x64 => s(R8G8B8A8_SINT),
        0x29 | 0x71 => c(R16G16B16A16_SFLOAT),
        0x2A | 0x72 => c(R16G16B16A16_UNORM),
        0x2B | 0x73 => c(R16G16B16A16_SNORM),
        0x2C | 0x74 | 0x65 => u(R16G16B16A16_UINT),
        0x2D | 0x75 | 0x66 => s(R16G16B16A16_SINT),
        0x2E | 0x76 => c(R32G32B32A32_SFLOAT),
        0x2F | 0x77 | 0x67 => u(R32G32B32A32_UINT),
        0x30 | 0x78 | 0x68 => s(R32G32B32A32_SINT),
        0x31 => (S8_UINT, 4, 0),
        0x32 => (D16_UNORM, 3, 0),
        0x33 => (X8_D24_UNORM_PACK32, 3, 0),
        0x34 => (D32_SFLOAT, 3, 0),
        0x35 => (D24_UNORM_S8_UINT, 5, 0),
        0x36 => (D32_SFLOAT_S8_UINT, 5, 0),
        0x37 | 0x38 => srgb(R8G8B8A8_UNORM),
        0x39 => c(A4B4G4R4_UNORM_PACK16), // Maxwell's packed formats start with R in the low bits
        0x3A | 0x3B => c(A1B5G5R5_UNORM_PACK16),
        0x3C => c(B5G6R5_UNORM_PACK16),
        0x95 => c(R5G6B5_UNORM_PACK16),
        0x97 => c(A1R5G5B5_UNORM_PACK16), // BGR5A1: blue in the low bits, alpha in the top one (Naruto x Boruto Ultimate Ninja Storm Connections)
        0x3D => c(A2B10G10R10_UNORM_PACK32),
        0x3E | 0x6B => u(A2B10G10R10_UINT_PACK32),
        0x69 => c(A2B10G10R10_SNORM_PACK32),
        0x6A | 0x6C => s(A2B10G10R10_SINT_PACK32),
        0x3F => c(B10G11R11_UFLOAT_PACK32),
        0x40 => c(E5B9G9R9_UFLOAT_PACK32),
        0x41 => c(BC1_RGB_UNORM_BLOCK),
        0x42 => c(BC1_RGBA_UNORM_BLOCK),
        0x43 => c(BC2_UNORM_BLOCK),
        0x44 => c(BC3_UNORM_BLOCK),
        0x45 => srgb(BC1_RGB_UNORM_BLOCK),
        0x46 => srgb(BC1_RGBA_UNORM_BLOCK),
        0x47 => srgb(BC2_UNORM_BLOCK),
        0x48 => srgb(BC3_UNORM_BLOCK),
        0x49 => c(BC4_UNORM_BLOCK),
        0x4A => c(BC4_SNORM_BLOCK),
        0x4B => c(BC5_UNORM_BLOCK),
        0x4C => c(BC5_SNORM_BLOCK),
        0x4D => c(BC7_UNORM_BLOCK),
        0x4E => srgb(BC7_UNORM_BLOCK),
        0x4F => c(BC6H_SFLOAT_BLOCK),
        0x50 => c(BC6H_UFLOAT_BLOCK),
        0x99 | 0x9A => c(B8G8R8A8_UNORM),
        0x9B | 0x9C => srgb(B8G8R8A8_UNORM),
        _ => (UNDEFINED, 0, 0),
    }
}

/// An NVN format's block: bytes per block (0 for an unknown format), block width and height.
pub fn nvn_block(f: i32) -> (u8, u8, u8) {
    const ASTC: [(u8, u8); 14] = [
        (4, 4),
        (5, 4),
        (5, 5),
        (6, 5),
        (6, 6),
        (8, 5),
        (8, 6),
        (8, 8),
        (10, 5),
        (10, 6),
        (10, 8),
        (10, 10),
        (12, 10),
        (12, 12),
    ];
    if (0x79..=0x94).contains(&f) {
        let (w, h) = ASTC[((f - 0x79) % 14) as usize];
        return (16, w, h);
    }
    if let Some(info) = crate::bcn::bcn_format_info(f) {
        return (info.block_bytes, 4, 4);
    }
    const RANGES: [(i32, i32, u8); 37] = [
        (0x01, 0x04, 1),
        (0x05, 0x09, 2),
        (0x0A, 0x0C, 4),
        (0x0D, 0x10, 2),
        (0x11, 0x15, 4),
        (0x16, 0x18, 8),
        (0x19, 0x1C, 3),
        (0x1D, 0x21, 6),
        (0x22, 0x24, 12),
        (0x25, 0x28, 4),
        (0x29, 0x2D, 8),
        (0x2E, 0x30, 16),
        (0x31, 0x31, 1),
        (0x32, 0x32, 2),
        (0x33, 0x35, 4),
        (0x36, 0x36, 8),
        (0x37, 0x38, 4),
        (0x39, 0x3C, 2),
        (0x3D, 0x40, 4),
        (0x51, 0x52, 1),
        (0x53, 0x54, 2),
        (0x55, 0x56, 4),
        (0x57, 0x58, 2),
        (0x59, 0x5A, 4),
        (0x5B, 0x5C, 8),
        (0x5D, 0x5E, 3),
        (0x5F, 0x60, 6),
        (0x61, 0x62, 12),
        (0x63, 0x64, 4),
        (0x65, 0x66, 8),
        (0x67, 0x68, 16),
        (0x69, 0x6C, 4),
        (0x6D, 0x70, 4),
        (0x71, 0x75, 8),
        (0x76, 0x78, 16),
        (0x95, 0x98, 2),
        (0x99, 0x9C, 4),
    ];
    RANGES
        .iter()
        .find(|r| (r.0..=r.1).contains(&f))
        .map_or((0, 1, 1), |r| (r.2, 1, 1))
}

/// The sRGB VkFormat viewing a UNORM one (itself when it has none).
pub fn srgb_twin(f: i32) -> i32 {
    use vk::*;
    match f {
        R8G8B8A8_UNORM => R8G8B8A8_SRGB,
        B8G8R8A8_UNORM => B8G8R8A8_SRGB,
        A8B8G8R8_UNORM_PACK32 => A8B8G8R8_SRGB_PACK32,
        BC1_RGB_UNORM_BLOCK => BC1_RGB_SRGB_BLOCK,
        BC1_RGBA_UNORM_BLOCK => BC1_RGBA_SRGB_BLOCK,
        BC2_UNORM_BLOCK => BC2_SRGB_BLOCK,
        BC3_UNORM_BLOCK => BC3_SRGB_BLOCK,
        BC7_UNORM_BLOCK => BC7_SRGB_BLOCK,
        _ if (ASTC_4X4_UNORM_BLOCK..=ASTC_12X12_SRGB_BLOCK).contains(&f)
            && ((f - ASTC_4X4_UNORM_BLOCK) & 1) == 0 =>
        {
            f + 1
        }
        _ => f,
    }
}

/// The UNORM VkFormat an sRGB one stores (itself when it is no sRGB format of the textures).
pub fn raw_unorm_twin(f: i32) -> i32 {
    use vk::*;
    match f {
        R8G8B8A8_SRGB => R8G8B8A8_UNORM,
        B8G8R8A8_SRGB => B8G8R8A8_UNORM,
        A8B8G8R8_SRGB_PACK32 => A8B8G8R8_UNORM_PACK32,
        BC1_RGB_SRGB_BLOCK => BC1_RGB_UNORM_BLOCK,
        BC1_RGBA_SRGB_BLOCK => BC1_RGBA_UNORM_BLOCK,
        BC2_SRGB_BLOCK => BC2_UNORM_BLOCK,
        BC3_SRGB_BLOCK => BC3_UNORM_BLOCK,
        BC7_SRGB_BLOCK => BC7_UNORM_BLOCK,
        _ if (ASTC_4X4_UNORM_BLOCK..=ASTC_12X12_SRGB_BLOCK).contains(&f)
            && ((f - ASTC_4X4_UNORM_BLOCK) & 1) == 1 =>
        {
            f - 1
        }
        _ => f,
    }
}

/// Bytes per texel of an uncompressed colour VkFormat the textures use (an NVN format's own, its
/// sRGB view or the UNORM one an sRGB view stores), else 0: the first NVN format naming it decides.
pub fn texel_bytes(v: i32) -> u8 {
    // View learning asks for both sizes on each candidate pair. Index the dense
    // core formats once. The two packed extension numbers are far outside it.
    const CORE: usize = vk::ASTC_12X12_SRGB_BLOCK as usize + 1;
    static SIZES: std::sync::LazyLock<[u8; CORE + 2]> = std::sync::LazyLock::new(|| {
        let mut sizes = [0; CORE + 2];
        let mut seen = [false; CORE + 2];
        for f in 1..0x100 {
            let (e, kind, srgb) = nvn_vk(f);
            if e == vk::UNDEFINED {
                continue;
            }
            let (bpb, bw, bh) = nvn_block(f);
            let size = if kind <= 2 && bw == 1 && bh == 1 {
                bpb
            } else {
                0
            };
            let view = if srgb != 0 { srgb_twin(e) } else { e };
            for format in [e, view, raw_unorm_twin(e)] {
                if let Some(k) = index(format)
                    && !seen[k]
                {
                    sizes[k] = size;
                    seen[k] = true;
                }
            }
        }
        sizes
    });

    fn index(v: i32) -> Option<usize> {
        match v {
            vk::A4B4G4R4_UNORM_PACK16 => Some(CORE),
            vk::A1B5G5R5_UNORM_PACK16 => Some(CORE + 1),
            0..=vk::ASTC_12X12_SRGB_BLOCK => Some(v as usize),
            _ => None,
        }
    }
    index(v).map_or(0, |k| SIZES[k])
}

/// Translate the HAL decoder target to a Vulkan storage image and sampling view.
pub fn bcn_decoded(f: i32) -> Option<(i32, i32, u8, u8)> {
    use crate::bcn::PnBcnTargetFormat as T;
    use vk::*;
    let info = crate::bcn::bcn_format_info(f)?;
    let image = match info.target_format {
        T::Rgba8Unorm | T::Rgba8Srgb => R8G8B8A8_UNORM,
        T::R8Unorm => R8_UNORM,
        T::R8Snorm => R8_SNORM,
        T::Rg8Unorm => R8G8_UNORM,
        T::Rg8Snorm => R8G8_SNORM,
        T::Rgba16Sfloat => R16G16B16A16_SFLOAT,
    };
    let view = if info.is_srgb {
        srgb_twin(image)
    } else {
        image
    };
    Some((image, view, u8::from(info.is_srgb), info.bytes_per_pixel))
}

/// The format a depth buffer of VkFormat `v` has on this device: a 24-bit one without depth attachment support becomes its
/// 32-bit float twin (no 24-bit depth on AMD's GPUs, the Xclipse among them). Any other stays.
pub fn depth_twin(v: i32, mut feats: impl FnMut(i32) -> u32) -> i32 {
    use vk::*;
    let twin = match v {
        D24_UNORM_S8_UINT => D32_SFLOAT_S8_UINT,
        X8_D24_UNORM_PACK32 => D32_SFLOAT,
        _ => return v,
    };
    if feats(v) & FEAT_DEPTH_STENCIL_ATTACHMENT == 0 {
        twin
    } else {
        v
    }
}

/// NVN format `f`'s plan on a device whose optimal-tiling features for a VkFormat are
/// `feats(vk)`. `bcn_fallback`: the GPU profile wants BCn decoded on the CPU (no native BCn, or
/// a broken one). `Err` carries the VkFormat that has no use on this device (the caller logs it).
/// The rules:
/// - a 24-bit depth format without depth attachment support becomes its 32-bit float twin;
/// - a BCn format the profile or the device cannot sample is decoded on the CPU, into a format
///   the device can copy into or sample;
/// - otherwise the format is native, if it has a block size and the device can copy into or
///   sample it.
pub fn plan(
    f: i32,
    bcn_fallback: bool,
    mut feats: impl FnMut(i32) -> u32,
) -> Result<PnFormatPlan, i32> {
    use vk::*;
    let (mut v, kind, srgb) = nvn_vk(f);
    let (bpb, bw, bh) = nvn_block(f);
    v = depth_twin(v, &mut feats);
    let use_ = FEAT_TRANSFER_DST | FEAT_SAMPLED_IMAGE;
    if let Some((img, view, s, b)) = bcn_decoded(f)
        && (bcn_fallback || v == UNDEFINED || feats(v) & use_ != use_)
        && feats(img) & use_ != 0
    {
        return Ok(PnFormatPlan {
            vk: img,
            view,
            kind,
            srgb: s,
            bpb: b,
            bw: 1,
            bh: 1,
            decode: PnTexDecode::CpuBcn,
        });
    }
    if v == UNDEFINED || bpb == 0 || feats(v) & use_ == 0 {
        return Err(v);
    }
    let view = if srgb != 0 { srgb_twin(v) } else { v };
    Ok(PnFormatPlan {
        vk: v,
        view,
        kind,
        srgb,
        bpb,
        bw,
        bh,
        decode: PnTexDecode::Native,
    })
}

/// Whether an image is an `R8G8B8A8_UINT` one to make without lossless compression. `set`: `DM_VK_RGBA8UI_PLAIN`, negative
/// while it is unset; then `driver` decides (`PnBackendDefaults::rgba8ui_uncompressed`: that driver reads wrong blocks).
pub fn rgba8ui_no_compression(set: i32, driver: bool, vk_format: i32) -> bool {
    vk_format == vk::R8G8B8A8_UINT && if set < 0 { driver } else { set != 0 }
}

/// Whether lossless image compression (UBWC / AFBC) should be disabled on an image
/// to avoid corrupted metadata or texel bits when `R32_UINT` storage views alias
/// `VK_FORMAT_E5B9G9R9_UFLOAT_PACK32` (shared-exponent RGB9E5).
pub fn needs_no_compression(vk_format: i32, is_storage: bool, has_rgb9e5_alias: bool) -> bool {
    if !is_storage {
        return false;
    }
    vk_format == vk::E5B9G9R9_UFLOAT_PACK32 || (vk_format == vk::R32_UINT && has_rgb9e5_alias)
}

/// `VkImageUsageFlagBits`.
const USAGE_SAMPLED: u32 = 0x4;
const USAGE_DEPTH_STENCIL_ATTACHMENT: u32 = 0x20;

/// Whether a D16 array both drawn into and sampled is made without lossless compression, on a `driver` that reads it back
/// wrong (`PnBackendDefaults::d16_array_uncompressed`). A single-layer shadow map keeps its compression.
pub fn d16_array_no_compression(driver: bool, vk_format: i32, layers: u32, usage: u32) -> bool {
    let both = USAGE_SAMPLED | USAGE_DEPTH_STENCIL_ATTACHMENT;
    driver && vk_format == vk::D16_UNORM && layers > 1 && usage & both == both
}

// NVN texture target and flag constants from engine/gfx/nvn/include/nvn.h.
const NVN_TEXTURE_TARGET_2D: u32 = 0x1;
const NVN_TEXTURE_TARGET_2D_ARRAY: u32 = 0x4;
const NVN_TEXTURE_TARGET_CUBEMAP: u32 = 0x8;
const NVN_TEXTURE_TARGET_CUBEMAP_ARRAY: u32 = 0x9;

const NVN_TEXTURE_FLAGS_DISPLAY: u32 = 0x1;
const NVN_TEXTURE_FLAGS_VIDEO_DECODE: u32 = 0x2;
const NVN_TEXTURE_FLAGS_IMAGE: u32 = 0x4;
const NVN_TEXTURE_FLAGS_COMPRESSIBLE: u32 = 0x8;
const NVN_TEXTURE_FLAGS_LINEAR: u32 = 0x10;
const NVN_TEXTURE_FLAGS_SPARSE: u32 = 0x20;
const NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET: u32 = 0x40;

const NVN_ASTC_DISALLOWED_FLAGS: u32 = NVN_TEXTURE_FLAGS_DISPLAY
    | NVN_TEXTURE_FLAGS_VIDEO_DECODE
    | NVN_TEXTURE_FLAGS_LINEAR
    | NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET;

/// `pn_tex_bcn_astc_reason` answers (matching [`PnBcnAstcReason`]).
pub const PN_TEX_ASTC_OK: u32 = 0;
pub const PN_TEX_ASTC_NO_ASTC_CAP: u32 = 1;
pub const PN_TEX_ASTC_SAMPLES: u32 = 2;
pub const PN_TEX_ASTC_SPARSE_POOL: u32 = 3;
pub const PN_TEX_ASTC_UNCOMP_ALIAS: u32 = 4;
pub const PN_TEX_ASTC_FORMAT: u32 = 5;
pub const PN_TEX_ASTC_TARGET: u32 = 6;
pub const PN_TEX_ASTC_FLAGS: u32 = 7;

/// Reason an NVN BCn texture was accepted or skipped for GPU transcoding to ASTC 4x4.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnBcnAstcReason {
    Ok = 0,
    NoAstcCap = 1,
    Samples = 2,
    SparsePool = 3,
    UncompAlias = 4,
    Format = 5,
    Target = 6,
    Flags = 7,
}

/// Returns the reason an NVN BC1/BC2/BC3/BC7 texture is eligible or skipped for GPU transcoding
/// to ASTC 4x4.
///
/// `IMAGE` (`0x4`) is allowed in plain CPU-tracked pools because `vk_android` lazily demotes
/// the image back to a native/decoded format if it is actually used as storage, copy target,
/// render target, or through an incompatible alias. It remains rejected in virtual pools
/// (`is_sparse_pool`).
///
/// Non-residency `SPARSE`-flagged BC1/BC2/BC3/BC7 textures are allowed in plain CPU-tracked
/// pools (including `SPARSE | COMPRESSIBLE`) and in virtual pools (`is_sparse_pool`) when
/// `COMPRESSIBLE` is not set, because the encoder's upload reads mapped physical pages via
/// `nvn_sparse_copy()`. `SPARSE | COMPRESSIBLE` inside a virtual pool is rejected so
/// `sparse_gpu()` dense fallbacks keep `ST_ZERO` clear and never transcode GPU-written storage;
/// residency images (`im->vbind || im->rs != NULL`) are gated in `vka_tex.c`.
/// `PnBcnAstcReason::SparsePool` is retained for ABI numbering stability.
pub fn bcn_astc_reason(
    nvn_format: i32,
    target: u32,
    flags: u32,
    samples: u32,
    is_sparse_pool: bool,
    has_uncomp_alias: bool,
    astc_4x4_ok: bool,
) -> PnBcnAstcReason {
    if !astc_4x4_ok {
        return PnBcnAstcReason::NoAstcCap;
    }
    if samples > 1 {
        return PnBcnAstcReason::Samples;
    }
    if has_uncomp_alias {
        return PnBcnAstcReason::UncompAlias;
    }
    let fmt_ok = matches!(
        nvn_format,
        0x41 | 0x42 | 0x45 | 0x46 | 0x43 | 0x47 | 0x44 | 0x48 | 0x49 | 0x4B | 0x4D | 0x4E
    );
    if !fmt_ok {
        return PnBcnAstcReason::Format;
    }
    let target_ok = matches!(
        target,
        NVN_TEXTURE_TARGET_2D
            | NVN_TEXTURE_TARGET_2D_ARRAY
            | NVN_TEXTURE_TARGET_CUBEMAP
            | NVN_TEXTURE_TARGET_CUBEMAP_ARRAY
    );
    if !target_ok {
        return PnBcnAstcReason::Target;
    }
    if (flags & NVN_ASTC_DISALLOWED_FLAGS) != 0
        || (is_sparse_pool && (flags & NVN_TEXTURE_FLAGS_IMAGE) != 0)
        || (is_sparse_pool
            && (flags & NVN_TEXTURE_FLAGS_SPARSE) != 0
            && (flags & NVN_TEXTURE_FLAGS_COMPRESSIBLE) != 0)
    {
        return PnBcnAstcReason::Flags;
    }
    PnBcnAstcReason::Ok
}

const BCN_ASTC_HIST_SLOTS: usize = 8;

struct AtomicHist {
    keys: [core::sync::atomic::AtomicU64; BCN_ASTC_HIST_SLOTS],
    counts: [core::sync::atomic::AtomicU64; BCN_ASTC_HIST_SLOTS],
    overflow: core::sync::atomic::AtomicU64,
}

impl AtomicHist {
    const fn new() -> Self {
        Self {
            keys: [const { core::sync::atomic::AtomicU64::new(0) }; BCN_ASTC_HIST_SLOTS],
            counts: [const { core::sync::atomic::AtomicU64::new(0) }; BCN_ASTC_HIST_SLOTS],
            overflow: core::sync::atomic::AtomicU64::new(0),
        }
    }

    fn record(&self, key: u64) {
        use core::sync::atomic::Ordering;
        if key == 0 {
            return;
        }
        for i in 0..BCN_ASTC_HIST_SLOTS {
            let cur = self.keys[i].load(Ordering::Acquire);
            if cur == key {
                self.counts[i].fetch_add(1, Ordering::Relaxed);
                return;
            }
            if cur == 0 {
                match self.keys[i].compare_exchange(0, key, Ordering::AcqRel, Ordering::Acquire) {
                    Ok(_) => {
                        self.counts[i].fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                    Err(winner) if winner == key => {
                        self.counts[i].fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                    Err(_) => {}
                }
            }
        }
        self.overflow.fetch_add(1, Ordering::Relaxed);
    }

    fn snapshot(&self) -> (Vec<(u64, u64)>, u64) {
        use core::sync::atomic::Ordering;
        let mut entries = Vec::with_capacity(BCN_ASTC_HIST_SLOTS);
        for i in 0..BCN_ASTC_HIST_SLOTS {
            let key = self.keys[i].load(Ordering::Acquire);
            if key == 0 {
                continue;
            }
            let count = self.counts[i].load(Ordering::Relaxed);
            if count > 0 {
                entries.push((key, count));
            }
        }
        entries.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let overflow = self.overflow.load(Ordering::Relaxed);
        (entries, overflow)
    }

    fn reset(&self) {
        use core::sync::atomic::Ordering;
        for i in 0..BCN_ASTC_HIST_SLOTS {
            self.counts[i].store(0, Ordering::Relaxed);
            self.keys[i].store(0, Ordering::Release);
        }
        self.overflow.store(0, Ordering::Relaxed);
    }
}

static FLAG_SKIPS: AtomicHist = AtomicHist::new();
static FMT_SKIPS: AtomicHist = AtomicHist::new();

/// [`bcn_astc_reason`] for a texture that gets an image now: a `Flags` or `Format` answer is counted
/// ([`bcn_astc_skip_hist_summary`]).
pub fn counted_bcn_astc_reason(
    nvn_format: i32,
    target: u32,
    flags: u32,
    samples: u32,
    is_sparse_pool: bool,
    has_uncomp_alias: bool,
    astc_4x4_ok: bool,
) -> PnBcnAstcReason {
    let reason = bcn_astc_reason(
        nvn_format,
        target,
        flags,
        samples,
        is_sparse_pool,
        has_uncomp_alias,
        astc_4x4_ok,
    );
    record_bcn_astc_skip(reason, nvn_format, flags, is_sparse_pool);
    reason
}

/// Records a `Flags` or `Format` skip reason into the lock-free fixed-size histograms.
fn record_bcn_astc_skip(
    reason: PnBcnAstcReason,
    nvn_format: i32,
    flags: u32,
    is_sparse_pool: bool,
) {
    match reason {
        PnBcnAstcReason::Flags => {
            let key = ((is_sparse_pool as u64) << 32) | (flags as u64);
            FLAG_SKIPS.record(key);
        }
        PnBcnAstcReason::Format => {
            let key = (nvn_format as u32 as u64) | (1u64 << 32);
            FMT_SKIPS.record(key);
        }
        _ => {}
    }
}

/// Formats the lock-free BCn->ASTC flag and format skip histograms as pure ASCII.
/// Returns an empty string when both histograms have no entries and zero overflow.
pub fn bcn_astc_skip_hist_summary() -> String {
    use core::fmt::Write;
    let (flags_entries, flags_ovf) = FLAG_SKIPS.snapshot();
    let (fmt_entries, fmt_ovf) = FMT_SKIPS.snapshot();
    let mut out = String::new();
    if !flags_entries.is_empty() || flags_ovf > 0 {
        out.push_str("flags:");
        for (key, count) in flags_entries {
            let pool = if (key >> 32) != 0 { "vpool" } else { "plain" };
            let flags = key as u32;
            let _ = write!(out, " {flags:#x}({pool})={count}");
        }
        let _ = write!(out, " (+{flags_ovf})");
    }
    if !fmt_entries.is_empty() || fmt_ovf > 0 {
        if !out.is_empty() {
            out.push_str("; ");
        }
        out.push_str("fmt:");
        for (key, count) in fmt_entries {
            let fmt = key as u32;
            let _ = write!(out, " {fmt:#x}={count}");
        }
        let _ = write!(out, " (+{fmt_ovf})");
    }
    out
}

/// Clears all BCn->ASTC skip histogram slots and overflow counters (for unit tests).
pub fn bcn_astc_skip_hist_reset() {
    FLAG_SKIPS.reset();
    FMT_SKIPS.reset();
}

/// Whether an NVN BC1/BC2/BC3/BC4-UNORM/BC5-UNORM/BC7 texture is eligible for GPU transcoding to
/// ASTC 4x4. SNORM BC4/BC5 (`0x4A`/`0x4C`) remain excluded (`PnBcnAstcReason::Format`).
pub fn bcn_astc_eligible(
    nvn_format: i32,
    target: u32,
    flags: u32,
    samples: u32,
    is_sparse_pool: bool,
    has_uncomp_alias: bool,
    astc_4x4_ok: bool,
) -> bool {
    bcn_astc_reason(
        nvn_format,
        target,
        flags,
        samples,
        is_sparse_pool,
        has_uncomp_alias,
        astc_4x4_ok,
    ) == PnBcnAstcReason::Ok
}

/// Source bytes per 4x4 block for NVN BCn formats supported by the GPU ASTC transcoder, else `0`.
pub const fn bcn_astc_format_bpb(nvn_format: i32) -> u8 {
    match nvn_format {
        0x41 | 0x42 | 0x45 | 0x46 | 0x49 => 8,
        0x43 | 0x44 | 0x47 | 0x48 | 0x4B | 0x4D | 0x4E => 16,
        _ => 0,
    }
}

/// Composes a guest `VkComponentSwizzle` mapping over the canonical channel layout produced by the
/// GPU BCn-to-ASTC 4x4 transcoder (`0=IDENTITY, 1=ZERO, 2=ONE, 3=R, 4=G, 5=B, 6=A`).
///
/// - `0x49` (`BC4_UNORM`): base `[R, ZERO, ZERO, ONE]`
/// - `0x4B` (`BC5_UNORM`): base `[R, A, ZERO, ONE]`
/// - All other formats: returns `guest_swz` unchanged.
pub const fn astc_compose_swizzle(nvn_fmt: i32, guest_swz: [u8; 4]) -> [u8; 4] {
    const ID: u8 = 0;
    const ZERO: u8 = 1;
    const ONE: u8 = 2;
    const R: u8 = 3;
    const G: u8 = 4;
    const B: u8 = 5;
    const A: u8 = 6;

    let base = match nvn_fmt {
        0x49 => [R, ZERO, ZERO, ONE],
        0x4B => [R, A, ZERO, ONE],
        _ => return guest_swz,
    };

    let mut out = [0u8; 4];
    let mut c = 0usize;
    while c < 4 {
        out[c] = match guest_swz[c] {
            ID => base[c],
            ZERO => ZERO,
            ONE => ONE,
            R => base[0],
            G => base[1],
            B => base[2],
            A => base[3],
            other => other,
        };
        c += 1;
    }
    out
}

/// Whether an ASTC-transcoded image of the format has a channel in another one's place, which a copy or a blit into an
/// image of the format's own channels would leave there: `BC5_UNORM` alone, whose G is in alpha.
pub fn astc_moves_channels(nvn_fmt: i32) -> bool {
    const R: u8 = 3;
    let own = astc_compose_swizzle(nvn_fmt, [0; 4]);
    (R..)
        .zip(own)
        .any(|(place, from)| from >= R && from != place)
}

/// Returns `true` when viewing an ASTC-transcoded BC4/BC5 image crosses UNORM/SNORM signedness,
/// preventing UNORM data from being silently served as SNORM (or vice versa).
pub const fn astc_view_sign_mismatch(img_nvn_fmt: i32, view_nvn_fmt: i32) -> bool {
    matches!(
        (img_nvn_fmt, view_nvn_fmt),
        (0x49, 0x4A) | (0x4A, 0x49) | (0x4B, 0x4C) | (0x4C, 0x4B)
    )
}

/// Inputs for validating and planning a GPU BCn-to-ASTC 4x4 compute dispatch.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnAstcDispatchIn {
    pub nvn_format: i32,
    pub width: u32,
    pub height: u32,
    pub row_blocks: u32,
    pub src_off: u64,
    pub src_size: u64,
    pub dst_off: u64,
    pub sb_align: u64,
    pub is_img: bool,
}

/// Validated descriptor offsets, ranges, workgroup counts, and shader variant for ASTC dispatch.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnAstcDispatchPlan {
    pub src_base: u64,
    pub src_range: u64,
    pub dst_base: u64,
    pub dst_range: u64,
    pub src_word_off: u32,
    pub dst_block_off: u32,
    pub groups_x: u32,
    pub groups_y: u32,
    pub variant: u8,
}

/// Validates geometry, alignment, bounds, and computes descriptor ranges and dispatch dimensions.
pub fn plan_astc_dispatch(input: &PnAstcDispatchIn) -> Option<PnAstcDispatchPlan> {
    let bpb = bcn_astc_format_bpb(input.nvn_format);
    if bpb == 0 || input.width == 0 || input.height == 0 || input.row_blocks == 0 {
        return None;
    }
    // bcn_to_astc4x4.comp rounds dimensions and indexes its storage buffers in uint.
    // Check the last word/block as well as the base passed in the push constants.
    input.width.checked_add(3)?;
    input.height.checked_add(3)?;
    let blocks_x = (input.width - 1) / 4 + 1;
    let blocks_y = (input.height - 1) / 4 + 1;
    if input.row_blocks < blocks_x || (input.src_off & 3) != 0 {
        return None;
    }
    let total_blocks = (blocks_y - 1) as u64 * input.row_blocks as u64 + blocks_x as u64;
    if total_blocks > u64::MAX / 16 || input.src_size < total_blocks * bpb as u64 {
        return None;
    }
    let sb_align = if input.sb_align != 0 {
        input.sb_align
    } else {
        16
    };
    let src_base = (input.src_off / sb_align) * sb_align;
    let src_delta = input.src_off - src_base;
    let src_bytes = total_blocks * u64::from(bpb);
    input.src_off.checked_add(src_bytes)?;
    let src_end = src_delta.checked_add(src_bytes)?;
    if (src_delta & 3) != 0 || (src_end - 1) / 4 > u64::from(u32::MAX) {
        return None;
    }
    let src_range = if input.src_size == u64::MAX {
        u64::MAX
    } else {
        input.src_off.checked_add(input.src_size)?;
        src_delta + input.src_size
    };
    let (dst_base, dst_range, dst_block_off) = if input.is_img {
        (0, 0, 0)
    } else {
        if (input.dst_off & 15) != 0 {
            return None;
        }
        let dst_align = sb_align.max(16);
        let dst_base = (input.dst_off / dst_align) * dst_align;
        let dst_delta = input.dst_off - dst_base;
        let dst_bytes = total_blocks * 16;
        input.dst_off.checked_add(dst_bytes)?;
        let dst_end = dst_delta + dst_bytes;
        if (dst_delta & 15) != 0 || (dst_end - 1) / 16 > u64::from(u32::MAX) {
            return None;
        }
        (dst_base, dst_end, (dst_delta / 16) as u32)
    };
    Some(PnAstcDispatchPlan {
        src_base,
        src_range,
        dst_base,
        dst_range,
        src_word_off: (src_delta / 4) as u32,
        dst_block_off,
        groups_x: (blocks_x - 1) / 8 + 1,
        groups_y: (blocks_y - 1) / 8 + 1,
        variant: u8::from(input.is_img),
    })
}
