// Peanuts Native — Shared Pack Pipeline
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Shared orchestration, capability detection, event streaming, `pack.tsv`
//! writing, archive extraction, NSO rewriting, shader splitting, and `.pnk`
//! kit operations shared by `peanuts-pack` and `android-pack-jni`.

pub mod capability;
pub mod events;
pub mod feed;
pub mod import;
pub mod nsp_direct;
pub mod oldkit;
mod ops;
pub mod orchestrator;
pub mod pack_tsv;
pub mod shader_engine;
pub mod streaming_overlay;
pub mod tables;
pub mod trust;

pub use capability::{CapabilityMode, CapabilityReport, can_build};
pub use events::{
    BuildEvent, EventFormat, EventSink, JsonlEventSink, LegacyTextSink, NullEventSink,
    current_rss_mib,
};
pub use ops::*;
pub use orchestrator::{
    BuildError, BuildMemberResult, BuildOrchestrator, BuildRequest, BuildSummary, CancelToken,
    NroHook, ShaderChainOutput, ShaderChainRequest, ShaderChainRunner,
};
pub use pack_tsv::{
    PACK_TSV_FORMAT, PackManifest, atomic_write_bytes, build_rows, compute_rewrite_keys,
    place_cheats, write_android_key,
};
pub use shader_engine::{
    ShaderChainConfig, ShaderChainEngine, ShaderTranslator, XlateLibTranslator,
};
