// Peanuts Native — Rust SPIR-V Post-Passes
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
//
// Refactored SPIR-V pass pipeline from `packer/vk_android_spv.py` and
// `packer/vk_android_spv_native/spvn.c` by davdxpx, igawa6.

//! Safe Rust implementation of the Peanuts Native SPIR-V post-passes and C ABI.

pub mod ffi;
pub mod index;
pub mod module;
pub mod passes;

pub use index::SpvIndex;
pub use module::{
    DimInfo, IoEntry, ResourceInfo, SpvError, SpvModule, cap_name, lit_string, str_end, str_is,
    string_at,
};
pub use passes::{
    P_ALPHA_TEST, P_BLOCK_ROWS, P_BUFFER_TEXTURES_SPLIT, P_CACHE_RAW_LOADS, P_CAPS,
    P_CONST_WRITTEN_OUTPUTS, P_EXTENDED_FORMAT_CAPS, P_EXTS, P_FORMATLESS_STORAGE_CAPS,
    P_FUNCTIONS_NAMED, P_GL_DEPTH, P_HAS_SPEC_ID, P_HMMA_USED, P_IMAGE_ATOMIC, P_IMAGE_WRITES,
    P_INIT_OUTPUTS, P_INS_WORDS, P_INT_OUTPUTS, P_INT_TYPE, P_INTEGER_ONLY_INPUTS, P_IO,
    P_IO_LOCATIONS, P_LOOP_POOL_SEARCH, P_NINS, P_NONUNIFORM_ARRAYS, P_PER_PRIMITIVE_INPUTS,
    P_PRECISE_MINMAX, P_PRIVATE_VIEWPORT_MASK, P_PROMOTE_LOCALS, P_RESOURCES, P_RETYPE_OUTPUTS,
    P_SCALAR_OF, P_SET_BINDING, P_SHUFFLE_PRECHECK, P_STRIP_UNUSED_CAPS, P_SUBGROUP_USED,
    P_TESS_MODES_SET, P_TXQ_EXTRA_COMPONENTS, P_WORKGROUP_PLAIN_ARRAYS, SPVN_ABI_VERSION,
    SPVN_FALLBACK,
};
