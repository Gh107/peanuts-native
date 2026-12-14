//! Parallel ARM64 NSO/NRO rewriter (`patch_nso.py` + `rwspin.c` replacement).

pub mod asm;
pub mod eh_frame;
pub mod jtforms;
pub mod jumptab;
pub mod nso;
pub mod nso_match;
pub mod patches;
pub mod rewrite;
pub mod sdkgates;
pub mod spin;
pub mod ue_region;
pub mod x18fn;

pub use nso::{build_uncompressed_nso, load_module, lz4_block_decompress, Module, NsoError};
pub use patches::{
    apply_patch_ops, parse_game_tsv_builds, parse_patches_tsv, AppliedCut, ObsEntry, PatchApplyContext, PatchDiagnostic, PatchError,
    PatchTables, ProfileBuild,
};
pub use rewrite::{rewrite_module, RewriteError, RewriteOptions, RewriteOutput, RewriteTarget};
