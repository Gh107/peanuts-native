// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Streaming Switch/NVN shader extractor, content-hashed deduplicator, and canonical
// `shader_map.tsv` / `BTCDBTCD` package emitter.
// Algorithms and binary formats refactored from Peanuts Native's
// packer/shader_split.py (davdxpx, igawa6).

pub mod dedup;
pub mod error;
pub mod extract;
pub mod scanner;
pub mod synth;
pub mod tsv;
pub mod types;

pub use dedup::{
    pixel_input_cover, ComputeFact, DeduplicatedShader, ShaderCollector, ShaderMapRow, SplitConfig,
    SplitOutput,
};
pub use error::SplitError;
pub use extract::{
    extract_bahs, extract_bnsh, extract_glslc, extract_mshd, extract_spirv_modules,
    extract_ue_inline_shaders, scan_blob, scan_directory, scan_file_path, scan_file_path_with_label,
    scan_nup_subtree, scan_nup_subtree_prefixed, scan_nup_subtree_with_workers,
    scan_pfs0, scan_reader, scan_switch_romfs, scan_ue_pak,
    scan_ue_pak_reader, scan_gfpak, scan_tfxo_streams, scan_unity_serialized, scan_unityfs, scan_ushaderbytecode_v2, ExtractedShader, ExtractedSpirv,
    DEFAULT_MAX_BLOB_BYTES, GFPAK_MAGIC, NEST_DEPTH_LIMIT,
};
pub use scanner::{ContainerScanner, ReadSeek, ScanContext, ScannerRegistry};
pub use tsv::{
    format_pso_pairs, format_shader_facts, format_shader_map, format_shader_pairs,
    parse_shader_map, write_outputs,
};
pub use types::{
    check_shader, ctl_len, glslc_stage, key_ctl, nvn2_ctl, nvn2_stage, package_record, ps_inputs,
    record_problem, shader_sig, skey, sph_stage, write_package_record, ShaderStage, BAHS_MAGIC,
    BNSH_MAGIC, BTCDBTCD_MAGIC, CS_MAGIC, CTL_MAGIC, EMPTY_RECORD, GFX_MAGIC, GLSLC_MAGIC,
    GRSC_MAGIC, SPIRV_MAGIC,
};
