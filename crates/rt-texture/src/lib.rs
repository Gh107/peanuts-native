// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Textures for the Vulkan replay.
//!
//! - [`format`]: the format plan, one per NVN format and device: the Vulkan format an image is
//!   made in, the one it is viewed in, its block, and whether its blocks are decoded on the CPU.
//! - [`image`]: the image of a texture and what the cache knows of it.
//! - [`new_image`]: what a new image is made as: its size, the formats its views may take, its usage.
//! - [`sparse`]: sparse textures: which of their levels an image holds.
//! - [`layout`]: how a texture lies in the game's memory: its size, and where its levels start.
//! - [`linear`]: linear textures in it: their rows, and `WriteTexels` into them.
//! - [`bcn`]: the software BC1 to BC7 decoder, for the formats a driver cannot sample.
//! - [`pool`]: the texture pool shaders read by ID: the tables' lengths, what each slot holds, which IDs were read.
//! - [`upload`]: how a storage becomes an image's content: blocks, bands, and the parallel upload's plan: whether the helper
//!   threads take a texture, its pieces and the runs of block rows they deswizzle (and decode, for BCn).
//! - [`upload_rows`]: the rows of a buffer texture uploaded again once a GPU write into its storage is done.
//! - [`viewlearn`]: the learned view formats: which other formats an image of a format and size
//!   takes in its format list, learned from the views the game asks for, kept across runs.
//! - [`content`]: where a new image's content comes from: its storage, once or followed, or the GPU.
//! - [`gpu_writes`]: pending GPU writes into guest memory: ledger, chunk bloom filter, 4-KiB
//!   span index, newest-first overlay, content reconstruction, and done-write draining.
//! - [`read_texels`]: `nvnTextureReadTexels`: the region in blocks, and its texels from the storage.
//! - [`region_writes`]: pending `WriteTexels` region-write queue, alignment validator, coalescer,
//!   and prepare-time texel-overlap tracker.
//! - [`texfollow`]: texture-follow policy (`DM_VK_TEX_FOLLOW`) and GPU-written guest range set.
//! - [`texlimit`]: the texture cache's limit and which images it may evict, in which order.
//! - [`texown`]: texture-serial ownership map and image-retirement fence helper.
//! - [`live_images`]: the texture cache's live images: the list and its chains by storage address.
//! - [`sampler`]: what an NVN sampler is in Vulkan's terms, and the sampler IDs the game registered.
//! - [`tbuf`]: buffer textures: how their elements lie in an image, and which views and images of them are kept.
//! - [`serial_map`]: the texture cache's map from a texture's serial to its image, and its serial sets.
//! - [`view_formats`]: an image's format list: the formats its views may take besides its own.
//! - [`registry`]: the textures the game registered, by texture ID.
//! - [`relist`]: images remade with a view format their list lacks, once per format.
//! - [`res_scale`]: the resolution scale: a scaled image's size, rectangles in its pixels, the shapes kept at 1x.
//! - [`soft`]: images that start at a finer texture level than 0: soft textures and sparse ones.
//! - [`alias_copies`]: copies of what the GPU wrote into the block-compressed images over the same storage.
//! - [`storage_alias`]: compute storage images read and written through two formats in one dispatch, and their copies.
//! - [`texel_buffers`]: what a binding of a buffer texture reads (guest memory, the CPU's copy or the GPU's), and the
//!   static ones. How its elements lie in an image is [`tbuf`]'s.
//! - [`writeback`]: mip write-back and storage-mirror queue, follow policy, and planners.
//! - [`ffi`]: the C ABI (`engine/include/pn_texture.h`), asked once per NVN format.

pub mod alias_copies;
/// cbindgen:ignore
pub mod astc_blocks;
pub mod astc_spv;
pub mod astc_state;
pub mod bcn;
/// cbindgen:ignore
pub mod block_linear_spv;
pub mod cache;
pub mod census;
pub mod content;
pub mod deswizzle;
pub mod edge_hash;
pub mod ffi;
pub mod finite;
pub mod format;
pub mod gpu_writes;
pub mod hot_tbuf;
pub mod image;
pub mod layout;
pub mod linear;
pub mod live_images;
/// cbindgen:ignore
pub mod new_image;
pub mod pool;
pub mod read_texels;
pub mod region_writes;
pub mod registry;
pub mod relist;
pub mod res_scale;
pub mod sampler;
pub mod serial_map;
pub mod soft;
pub mod sparse;
pub mod storage_alias;
pub mod tbuf;
pub mod texel_buffers;
pub mod texfollow;
pub mod texlimit;
pub mod texown;
pub mod transfer;
/// cbindgen:ignore
pub mod two_channels_spv;
pub mod upload;
pub mod upload_rows;
pub mod view_formats;
pub mod viewlearn;
pub mod views;
pub mod write_texels;
pub mod writeback;

pub use astc_state::{
    ASTC_BL_CAP, PN_TEX_ASTC_SKIP_BL, PN_TEX_ASTC_SKIP_INIT, PnAstcDemotePlanIn,
    PnAstcDemotePreserve, USAGE_STORAGE, USAGE_TRANSFER_DST, USAGE_TRANSFER_SRC, astc_demote_plan,
};
pub use edge_hash::{edge_hash, pn_tex_edge_hash};
pub use ffi::*;
pub use format::{
    PnAstcDispatchIn, PnAstcDispatchPlan, PnFormatPlan, PnTexDecode, astc_compose_swizzle,
    astc_moves_channels, astc_view_sign_mismatch, bcn_astc_format_bpb, bcn_astc_skip_hist_reset,
    bcn_astc_skip_hist_summary, plan, plan_astc_dispatch,
};
pub use gpu_writes::{GwEntry, GwKind, PnGwEntryView, PnGwReadCb, PnTexGw};
pub use hot_tbuf::{
    HOT_DEFAULT_MAX_BYTES, HOT_DEMOTE_IDLE_FRAMES, HOT_MAX_FRAME_GAP, HOT_PAGE_BYTES,
    HOT_PROMOTE_STREAK, HotScanOutcome, HotTbufTracker, changed_pages_to_byte_span, hot_page_span,
    hot_tbuf_max_bytes,
};
pub use region_writes::{
    PnRwDrainItem, PnRwPushResult, PnRwValidateIn, PnTexRwQueue, RW_COALESCE_MAX, RW_COALESCE_MIN,
    RW_SMALL, coalesce_limit,
};
pub use sampler::PnTexSampler;
pub use texfollow::{
    PN_TF_FIRST, PN_TF_FIRST_EMPTY, PN_TF_FIRST_GPU, PN_TF_FIRST_KEY, PN_TF_FLUSH_GPU,
    PN_TF_FLUSH_NEW, PN_TF_FLUSH_REDO, PN_TF_N, PN_TF_REUP, PN_TF_SKIP_GPU, PnTexGwr,
    PnTexGwrEpochFn, pn_tex_gwr_add, pn_tex_gwr_drop, pn_tex_gwr_free, pn_tex_gwr_len,
    pn_tex_gwr_max, pn_tex_gwr_new, pn_tex_tf_first_shape, pn_tex_tf_flush_takes, pn_tex_tf_follow,
    pn_tex_tf_key, pn_tex_tf_mode, pn_tex_tf_reupload_ok, pn_tex_tf_takes, pn_tex_tf_wb_tracked,
};
pub use texown::{
    PnTexHoldsFn, PnTexOwnMap, pn_tex_own_free, pn_tex_own_get, pn_tex_own_new, pn_tex_own_release,
    pn_tex_own_set, pn_tex_retire_fence,
};
pub use writeback::{
    PN_TEX_VIEW_RO, PN_TEX_VIEW_STORAGE, PnB2tMirrorIn, PnB2tMirrorPlan, PnB2tSkipReason,
    PnLinearWbRun, PnMirrorMipIn, PnTexWbQueue, PnTexWbRows, PnTiledWbGroupPlan, PnTiledWbInvalid,
    PnTiledWbKindIn, PnTiledWbLevelIn, PnTiledWbLevelPlan, PnTiledWbPlanIn, PnTiledWbPlanOut,
    img_wb_kind, linear_wb_split, mirror_mip_ok, plan_b2t_mirror, plan_tiled_wb,
    pn_tex_wbf_follows, pn_tex_wbf_view_of_binding, pn_tex_wbf_view_writes, pn_tex_wbf_visit,
    tiled_wb_invalid_reason, tiled_wb_kind,
};
