// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Shared `.pnk` v1 container, manifest, signature, and patch-ops/1 parser/verifier.

pub mod container;
pub mod diff;
pub mod error;
pub mod guard;
pub mod kit;
pub mod manifest;
pub mod patches;
pub mod trust;

pub use container::{build_pnk_zip, canonical_module_digest, open_container, sha256_bytes, sha256_hex, PnkContainer};
pub use diff::{diff_impact, diff_kits, ChangeKind, KitDiff, ModuleChange};
pub use error::PnkError;
pub use guard::{is_forbidden_entry, validate_zero_game_data, validate_zero_game_data_entries};
pub use kit::{load, PnkKit, ResolvedBuild};
pub use manifest::{
    parse_compat_report, parse_kit_manifest, parse_strict_toml, AbiSpec, BaselineCompatibility, BaselineWindow,
    BuildEntry, BuildStatus, Capabilities, CompatConfidence, CompatReport, CompatStatus, EngineHold, GameEngine,
    GameSpec, KitManifest, ModuleDigest, ShaderResolutionMode, UpdateImpact,
};
pub use patches::{
    parse_byte_pattern, parse_hex_bytes, parse_patches, parse_patches_with_capabilities, AspectFormula, PatchManifest,
    PatchSite, RawCut, TypedPatch, TypedPatchOp,
};
pub use trust::{
    evaluate_capabilities, format_signature_line, key_id_hex, verify_kit_signature, CapabilityDecision,
    CapabilityGateState, KitVerification, SignatureState, TrustPolicy, TrustTier,
};
