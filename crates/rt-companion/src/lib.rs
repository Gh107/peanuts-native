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

pub use anchors::{
    parse_anchors_toml, AnchorEntry, AnchorKind, AnchorParseError, AnchorsManifest, ExtensionDecl,
    MAX_ANCHOR_MODULE_LEN, MAX_ANCHOR_NAME_LEN, MAX_ANCHOR_OFFSET, MAX_ANCHOR_SIZE_BYTES,
    MAX_POINTER_CHAIN_LEN, PN_ANCHOR_FORMAT,
};
pub use host_api::{
    pn_core_host_api_v1, pn_core_host_api_validate, PnCoreHostApi, PN_CORE_HOST_API_VERSION_1,
};
pub use mode::{
    parse_crop_preset_line, pn_companion_dual_mode_next, PnDualScreenMode, PnLiveCropPreset,
};
pub use registry::{
    pn_companion_extension_count, pn_companion_init, pn_companion_is_active,
    pn_companion_register_extension, pn_companion_reset, pn_companion_tick_zero_idle,
    CompanionRegistry, PnCompanionStatus, PnRuntimeExtension, PN_COMPANION_MAX_EXTENSIONS,
    PN_EXT_NAME_MAX,
};
