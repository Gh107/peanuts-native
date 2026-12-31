// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on igawa6's original spin-wait rewrite (packer/rwspin_native/rwspin.c) and on packer/patch_nso.py, which igawa6 extended.

//! Parallel ARM64 NSO/NRO rewriter (`patch_nso.py` + `rwspin.c` replacement).

pub mod asm;
pub mod eh_frame;
pub mod fps_target;
pub mod jtforms;
pub mod jumptab;
pub mod loader_census;
pub mod nso;
pub mod nso_match;
pub mod patches;
pub mod rewrite;
pub mod sdkgates;
pub mod spill_loop;
pub mod spin;
pub mod stale;
pub mod ue3_gmalloc;
pub mod ue3_ring;
pub mod ue_cvar;
pub mod ue_malloc;
pub mod ue_region;
pub mod x18fn;

pub use nso::{build_uncompressed_nso, load_module, lz4_block_decompress, Module, NsoError};
pub use patches::{
    apply_patch_ops, parse_game_tsv_builds, parse_patches_tsv, parse_patches_tsv_file, parse_patches_tsv_with_dir,
    AppliedCut, FrameStepCtx, FrameStepOp, FrameStepProgram, ObsEntry, PatchApplyContext, PatchDiagnostic,
    PatchError, PatchTables, ProfileBuild, StepPutItem, StepTarget,
};
pub use rewrite::{rewrite_module, RewriteError, RewriteOptions, RewriteOutput, RewriteTarget};
