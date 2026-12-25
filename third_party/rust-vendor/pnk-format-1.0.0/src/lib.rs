// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Shared `.pnk` v1 container, zero-game-data guard, manifest, signature trust, and update diff primitives.

#![deny(unsafe_code)]

mod container;
mod delegation;
mod diff;
mod error;
mod guard;
mod manifest;
mod trust;

pub use container::{
    KNOWN_MODULES, MAX_ARCHIVE_BYTES, MAX_ENTRIES, MAX_MANIFEST_BYTES, MAX_PATH_BYTES, MAX_TABLE_BYTES, MAX_TOML_BYTES,
    MAX_UNPACKED_BYTES, PnkContainer, build_pnk_zip, build_pnk_zip_with_cert, canonical_module_digest,
    canonical_tree_digest, is_compat_file, is_shader_table, is_valid_entry_path, max_entry_bytes, module_for_path,
    open_container, sha256_bytes, sha256_hex, write_container, write_container_with_cert,
};
pub use delegation::{
    DelegationEntry, DelegationRole, DelegationsDoc, KitCert, RevocationEntry, RevocationsDoc, check_date_window,
    check_serial_not_rolled_back, format_delegations_toml, format_kit_cert_toml, format_revocations_toml,
    is_valid_utc_date, parse_and_verify_delegations, parse_and_verify_delegations_at, parse_and_verify_kit_cert,
    parse_and_verify_revocations, parse_ed25519_pubkey, parse_root_keys_bytes, sign_kit_cert, sign_signed_toml,
    verify_signed_toml,
};
pub use diff::{ChangeKind, KitDiff, ModuleChange, UpdateDiff, default_module_impact, diff_impact, diff_kits};
pub use error::{NEEDS_NEWER_APP, PnkError};
pub use guard::{is_forbidden_entry, validate_zero_game_data, validate_zero_game_data_entries};
pub use manifest::{
    AbiSpec, BaselineCompatibility, BaselineWindow, BuildEntry, BuildStatus, Capabilities, CompatConfidence,
    CompatFeatures, CompatReport, CompatStatus, DeviceReport, EngineHold, GameEngine, GameSpec, IssueSeverity,
    KitManifest, KnownIssue, MAX_NEEDS, ModuleDigest, OverallCompat, ShaderResolutionMode, UpdateImpact, check_needs,
    is_feature_name, parse_compat_report, parse_kit_manifest, parse_test_reports, unknown_words,
};
pub use trust::{
    CapabilityDecision, CapabilityGateState, KitVerification, SignatureState, TrustPolicy, TrustTier,
    evaluate_capabilities, format_signature_line, key_id_hex, kit_toml_digest, sign_kit_toml, verify_kit_signature,
    verify_kit_signature_with_cert,
};

/// Shared by the crates of this workspace. Not part of the API.
#[doc(hidden)]
pub mod internal {
    pub use crate::manifest::{opt_str, opt_str_list, opt_table, parse_strict_toml, req_str, req_table};
}
