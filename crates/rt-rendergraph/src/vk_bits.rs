// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

// Peanuts Native - Render Graph & Barrier Narrowing Runtime Crate
// SPDX-License-Identifier: GPL-3.0-only

//! Exact Vulkan 1.x pipeline stage and access bit constants used by `rt-rendergraph`.

pub const PN_RG_STAGE_DRAW_INDIRECT: u32 = 0x0000_0002;
pub const PN_RG_STAGE_VERTEX_INPUT: u32 = 0x0000_0004;
pub const PN_RG_STAGE_VERTEX_SHADER: u32 = 0x0000_0008;
pub const PN_RG_STAGE_TESS_CONTROL: u32 = 0x0000_0010;
pub const PN_RG_STAGE_TESS_EVAL: u32 = 0x0000_0020;
pub const PN_RG_STAGE_GEOMETRY_SHADER: u32 = 0x0000_0040;
pub const PN_RG_STAGE_FRAGMENT_SHADER: u32 = 0x0000_0080;
pub const PN_RG_STAGE_EARLY_FRAG_TESTS: u32 = 0x0000_0100;
pub const PN_RG_STAGE_LATE_FRAG_TESTS: u32 = 0x0000_0200;
pub const PN_RG_STAGE_COLOR_ATT_OUTPUT: u32 = 0x0000_0400;
pub const PN_RG_STAGE_COMPUTE_SHADER: u32 = 0x0000_0800;
pub const PN_RG_STAGE_TRANSFER: u32 = 0x0000_1000;
pub const PN_RG_STAGE_HOST: u32 = 0x0000_4000;
pub const PN_RG_STAGE_ALL_GRAPHICS: u32 = 0x0000_8000;
pub const PN_RG_STAGE_ALL_COMMANDS: u32 = 0x0001_0000;
pub const PN_RG_STAGE_TASK_SHADER: u32 = 0x0008_0000;
pub const PN_RG_STAGE_MESH_SHADER: u32 = 0x0010_0000;

pub const PN_RG_ACC_INDIRECT_READ: u32 = 0x0000_0001;
pub const PN_RG_ACC_INDEX_READ: u32 = 0x0000_0002;
pub const PN_RG_ACC_VERTEX_READ: u32 = 0x0000_0004;
pub const PN_RG_ACC_UNIFORM_READ: u32 = 0x0000_0008;
pub const PN_RG_ACC_SHADER_READ: u32 = 0x0000_0020;
pub const PN_RG_ACC_SHADER_WRITE: u32 = 0x0000_0040;
pub const PN_RG_ACC_COLOR_READ: u32 = 0x0000_0080;
pub const PN_RG_ACC_COLOR_WRITE: u32 = 0x0000_0100;
pub const PN_RG_ACC_DS_READ: u32 = 0x0000_0200;
pub const PN_RG_ACC_DS_WRITE: u32 = 0x0000_0400;
pub const PN_RG_ACC_TRANSFER_READ: u32 = 0x0000_0800;
pub const PN_RG_ACC_TRANSFER_WRITE: u32 = 0x0000_1000;
pub const PN_RG_ACC_HOST_READ: u32 = 0x0000_2000;
pub const PN_RG_ACC_HOST_WRITE: u32 = 0x0000_4000;
pub const PN_RG_ACC_MEM_READ: u32 = 0x0000_8000;
pub const PN_RG_ACC_MEM_WRITE: u32 = 0x0001_0000;

/// Pre-fragment stages (tiling / binning / vertex / geometry / mesh).
/// Including any of these in `dstStageMask` forces a TBDR TA-to-3D stall.
pub const PN_RG_STAGE_PRE_FRAG: u32 = PN_RG_STAGE_DRAW_INDIRECT
    | PN_RG_STAGE_VERTEX_INPUT
    | PN_RG_STAGE_VERTEX_SHADER
    | PN_RG_STAGE_TESS_CONTROL
    | PN_RG_STAGE_TESS_EVAL
    | PN_RG_STAGE_GEOMETRY_SHADER
    | PN_RG_STAGE_TASK_SHADER
    | PN_RG_STAGE_MESH_SHADER;

/// 3D-only fragment / attachment stages (never stall TA binning).
pub const PN_RG_STAGE_3D_ONLY: u32 = PN_RG_STAGE_FRAGMENT_SHADER
    | PN_RG_STAGE_EARLY_FRAG_TESTS
    | PN_RG_STAGE_LATE_FRAG_TESTS
    | PN_RG_STAGE_COLOR_ATT_OUTPUT;

/// Depth-stencil attachment stages.
pub const PN_RG_STAGE_DS: u32 = PN_RG_STAGE_EARLY_FRAG_TESTS | PN_RG_STAGE_LATE_FRAG_TESTS;

/// Write access bits.
pub const PN_RG_ACC_ALL_WRITES: u32 = PN_RG_ACC_SHADER_WRITE
    | PN_RG_ACC_COLOR_WRITE
    | PN_RG_ACC_DS_WRITE
    | PN_RG_ACC_TRANSFER_WRITE
    | PN_RG_ACC_HOST_WRITE
    | PN_RG_ACC_MEM_WRITE;

/// Returns `true` if every bit in `access` is valid for at least one bit in `stage`
/// according to Vulkan VUID-VkMemoryBarrier-srcAccessMask-00047 / dstAccessMask-00048.
pub fn is_valid_stage_access_pair(stage: u32, access: u32) -> bool {
    if access == 0 {
        return true;
    }
    if (stage & (PN_RG_STAGE_ALL_COMMANDS | PN_RG_STAGE_ALL_GRAPHICS)) != 0
        && (access & (PN_RG_ACC_MEM_READ | PN_RG_ACC_MEM_WRITE)) != 0
    {
        // ALL_COMMANDS supports all memory accesses; ALL_GRAPHICS supports all graphics accesses.
        if (stage & PN_RG_STAGE_ALL_COMMANDS) != 0 {
            return true;
        }
    }
    let mut allowed = 0u32;
    if (stage & PN_RG_STAGE_ALL_COMMANDS) != 0 {
        return true;
    }
    if (stage & PN_RG_STAGE_DRAW_INDIRECT) != 0 {
        allowed |= PN_RG_ACC_INDIRECT_READ;
    }
    if (stage & PN_RG_STAGE_VERTEX_INPUT) != 0 {
        allowed |= PN_RG_ACC_INDEX_READ | PN_RG_ACC_VERTEX_READ;
    }
    let shader_stages = PN_RG_STAGE_VERTEX_SHADER
        | PN_RG_STAGE_TESS_CONTROL
        | PN_RG_STAGE_TESS_EVAL
        | PN_RG_STAGE_GEOMETRY_SHADER
        | PN_RG_STAGE_FRAGMENT_SHADER
        | PN_RG_STAGE_COMPUTE_SHADER
        | PN_RG_STAGE_TASK_SHADER
        | PN_RG_STAGE_MESH_SHADER;
    if (stage & shader_stages) != 0 {
        allowed |= PN_RG_ACC_UNIFORM_READ | PN_RG_ACC_SHADER_READ | PN_RG_ACC_SHADER_WRITE;
    }
    if (stage & PN_RG_STAGE_DS) != 0 {
        allowed |= PN_RG_ACC_DS_READ | PN_RG_ACC_DS_WRITE;
    }
    if (stage & PN_RG_STAGE_COLOR_ATT_OUTPUT) != 0 {
        allowed |= PN_RG_ACC_COLOR_READ | PN_RG_ACC_COLOR_WRITE;
    }
    if (stage & PN_RG_STAGE_TRANSFER) != 0 {
        allowed |= PN_RG_ACC_TRANSFER_READ | PN_RG_ACC_TRANSFER_WRITE;
    }
    if (stage & PN_RG_STAGE_HOST) != 0 {
        allowed |= PN_RG_ACC_HOST_READ | PN_RG_ACC_HOST_WRITE;
    }
    if (stage & PN_RG_STAGE_ALL_GRAPHICS) != 0 {
        allowed |= PN_RG_ACC_INDIRECT_READ
            | PN_RG_ACC_INDEX_READ
            | PN_RG_ACC_VERTEX_READ
            | PN_RG_ACC_UNIFORM_READ
            | PN_RG_ACC_SHADER_READ
            | PN_RG_ACC_SHADER_WRITE
            | PN_RG_ACC_COLOR_READ
            | PN_RG_ACC_COLOR_WRITE
            | PN_RG_ACC_DS_READ
            | PN_RG_ACC_DS_WRITE
            | PN_RG_ACC_MEM_READ
            | PN_RG_ACC_MEM_WRITE;
    }
    (access & !allowed) == 0
}
