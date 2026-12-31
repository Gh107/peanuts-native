// Peanuts Native — Companion Host API & Extension Registry
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Modular companion and native extension runtime boundary (`rt-companion`):
//! - [`PnCoreHostApi`] v1 C ABI function-pointer table
//! - [`PnRuntimeExtension`] descriptor & zero-idle-cost extension registry
//! - the companion's side of the Android host: the runtime beside the game, its memory, its page and the launcher's calls (`host`)
//! - `.pnk` `profile/anchors.toml` strict parser & validator

pub mod anchors;
#[cfg(any(
    test,
    target_os = "android",
    all(target_os = "linux", feature = "c-host")
))]
mod file_revision;
mod frametime;
mod graph;
/// cbindgen:ignore
#[cfg(any(target_os = "android", all(target_os = "linux", feature = "c-host")))]
mod host;
pub mod host_api;
pub mod mode;
/// cbindgen:ignore
mod nup;
mod profile;
pub mod registry;
#[cfg(all(
    test,
    not(any(target_os = "android", all(target_os = "linux", feature = "c-host")))
))]
#[path = "host/scan_batch.rs"]
mod scan_batch;

pub use anchors::{
    AnchorEntry, AnchorKind, AnchorParseError, AnchorsManifest, ExtensionDecl,
    MAX_ANCHOR_MODULE_LEN, MAX_ANCHOR_NAME_LEN, MAX_ANCHOR_OFFSET, MAX_ANCHOR_SIZE_BYTES,
    MAX_POINTER_CHAIN_LEN, PN_ANCHOR_FORMAT, parse_anchors_toml,
};
pub use host_api::{
    PN_CORE_HOST_API_VERSION_1, PnCoreHostApi, pn_core_host_api_v1, pn_core_host_api_validate,
};
pub use mode::{
    PnDualScreenMode, PnLiveCropPreset, parse_crop_preset_line, pn_companion_dual_mode_next,
};
pub use registry::{
    CompanionRegistry, PN_COMPANION_MAX_EXTENSIONS, PN_EXT_NAME_MAX, PnCompanionStatus,
    PnRuntimeExtension, pn_companion_extension_count, pn_companion_init, pn_companion_is_active,
    pn_companion_register_extension, pn_companion_reset, pn_companion_tick_zero_idle,
};
