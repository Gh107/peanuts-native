// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Vulkan shader-chain engine: binary ABI encoding (`dmsh_abi_vk.h`), pixel-before-vertex
//! LPT job ordering, resumable `.rb` shards (`DMVKBAT1`), delta manifest reuse (`vk_delta.tsv`),
//! 2-pass streaming `dmsh_vk.lib` writer (>4 GiB safe), dynamic `dmsh_xlate`/`SPIRV-Tools`
//! loader, and Rayon + in-process `spv-passes` pipeline.

pub mod abi;
pub mod delta;
pub mod error;
pub mod job;
pub mod library;
pub mod pipeline;
pub mod shard;
pub mod xlate;

pub use abi::{
    ABI_LEN, BLOB_MAX, BindingKind, DMSH_C0_BASE_INSTANCE, DMSH_C0_CS_UBO, DMSH_C0_CS_UBO_SLOTS,
    DMSH_C0_ROW, DMSH_C0_SSBO_CS, DMSH_C0_SSBO_GS, DMSH_C0_SSBO_MS, DMSH_C0_SSBO_PS,
    DMSH_C0_SSBO_SLOTS, DMSH_C0_SSBO_TS, DMSH_C0_SSBO_VS, DMSH_C2_IMG, DMSH_C2_IMG_SLOTS,
    DMSH_C2_ROW, DMSH_C2_SAMP, DMSH_C2_SEP_SLOTS, DMSH_C2_SEPTEX, DMSH_C2_TEX, DMSH_C2_TEX_SLOTS,
    DMSH_SEPTEX_SLOT0, DMSH_VK_ABI_REV, DMSH_VK_BF_ATOMIC, DMSH_VK_BF_FETCH1D, DMSH_VK_BF_NOSLOT,
    DMSH_VK_BF_RW, DMSH_VK_BF_SAMP_RAW, DMSH_VK_BIND_SIZE, DMSH_VK_CODEC_RAW, DMSH_VK_CODEC_ZSTD,
    DMSH_VK_DIR_PREFIX, DMSH_VK_ENTRY_SIZE, DMSH_VK_HEADER_SIZE, DMSH_VK_LIB_FILE,
    DMSH_VK_LIB_MAGIC, DMSH_VK_LIB_VERSION, DMSH_VK_MOD_BASE, DMSH_VK_MOD_DUAL,
    DMSH_VK_MOD_SHUFFLE_LDS, DMSH_VK_MOD_SIZE, DMSH_VK_MOD_UINT, DMSH_VK_MOD_UINT_MIXED,
    DMSH_VK_SHARED_MAX, DMSH_VK_SSBO_ALIGN, DMSH_VK_SUBGROUP_SIZE, DmshVkBind, DmshVkEntry,
    DmshVkHeader, DmshVkModule, ENTRY_POS_OFFSETS, GATHER_BIAS, HASH_LEN, STAMP_FIELDS, Stage,
    abi_digest, abi_digest_from_contents, c1_off, dim_byte, entry_hash, format_key, mod_off,
    parse_key, restamped_header, set_entry_positions, split_c1_off, split_mod_off, zeroed_entry,
};
pub use delta::{
    HEAD_TEXT, MANIFEST, Manifest, ManifestDiff, SELECTED, check, coverage, entry_as_manifest,
    fast_restamp, find_entry, format_manifest, manifest_problems, not_built_there, package_keys,
    parse_manifest, phone_keys, reuse_candidates, selection, sha256_file, stamp_only, to_translate,
};
pub use error::ShaderChainError;
pub use job::{
    ShaderJob, ShaderJobEntry, UboSampler, build_keys, c2_array, compute_vs_pad_locations,
    const_sampler, decode_tex, decode_ubo_tex, early_fragment_tests, extract_ps_input_locations,
    extract_ps_input_mask, is_nvn2_ctl, order_jobs, order_jobs_by_key, pairs_tag, partition_phases,
    split_btcd_record, tess_mode_read, type2_sampler, type2_texture, ubo_img, ubo_tex_c2_sampler,
    ubo_tex_step,
};
pub use library::{
    BlobSource, LibraryEntryInput, LibraryHeaderMeta, LibraryReader, MAX_MODULE_DECOMPRESSED_BYTES,
    ModuleWriteSpec, RawLibraryEntry, RawLibraryModule, SPIRV_MAGIC, decode_module_bytes,
    verify_library, verify_library_with_cancel, write_index_json, write_index_json_with_cancel,
    write_library, write_library_with_check, zstd_decompress_module,
    zstd_decompress_module_with_limit,
};
pub use pipeline::{
    ClassifiedBinding, DEFAULT_ZSTD_LEVEL, DrvReadInfo, FinishInput, FinishOutcome, FinishedModule,
    FinishedShader, FnCompressor, ModuleCompressor, NoopProgressSink, PipelineConfig,
    RawCompressor, ShaderProgressSink, TranslatorRes, ZstdCompressor, finish_shader,
    run_two_phase_pipeline, run_two_phase_pipeline_streaming,
};
pub use shard::{
    SHARD_CHUNK, SHARD_MAGIC, SHARD_VERSION_V1, SHARD_VERSION_V2, ScannedEntry, ShardAppender,
    ShardHead, ShardIndex, ShardLocation, ShardStamp, ShardWriteItem, scan_shard, write_shard_v1,
    write_shard_v2,
};
pub use xlate::{
    DynLib, SpirvValContext, SpirvValLib, ValidatorMode, XlateLib, XlateOutput, is_shared_lib_path,
};
