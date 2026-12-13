// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! `pnk-runtime/1` profile parser, lossless `game.tsv` converter, and on-device `profile.bin` compiler.

pub mod compiler;
pub mod convert;
pub mod runtime;

pub use compiler::{compile_profile_bin, verify_profile_bin, CompiledProfileHeader, ProfileBinError};
pub use convert::{
    convert_game_tsv, CodeDisplayMigrationData, ContentMigrationData, ConvertError, ConvertedProfile, KeyBucket,
    MetaMigrationData, ShaderMigrationData,
};
pub use runtime::{
    parse_runtime_toml, serialize_runtime_toml, DisplayDefaults, DriverPredicate, DriverRule, EngineSpec,
    GameOption, GpuPolicies, HostPolicies, MemorySpec, NvnPolicies, PacingSpec, PoliciesSpec, PowerPolicies,
    ProfileMetadata, RuntimeProfile,
};
