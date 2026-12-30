// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Error types for the Vulkan shader-chain crate.

use spv_passes::SpvError;
use thiserror::Error;

/// Errors returned across the `shader-chain` pipeline.
#[derive(Debug, Error)]
pub enum ShaderChainError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("SPIR-V pass error: {0}")]
    Spv(#[from] SpvError),

    #[error("SPIR-V pass fallback required ({reason})")]
    PassFallback { reason: String },

    #[error("invalid ABI or library format: {0}")]
    Format(String),

    #[error("invalid delta manifest: {0}")]
    Manifest(String),

    #[error("shard corrupted or truncated: {0}")]
    ShardCorrupt(String),

    #[error("dynamic library error: {0}")]
    DynLib(String),

    #[error("translator error (exit {code}): {message}")]
    Translator { code: i32, message: String },

    #[error("SPIR-V validation failed for {tag}: {message}")]
    Validation { tag: String, message: String },

    #[error("reflection error: {0}")]
    Reflection(String),

    #[error("blob offset exceeds 48-bit limit ({0} > {1})")]
    BlobOverflow(u64, u64),

    #[error("operation cancelled")]
    Cancelled,

    #[error("missing shader record: {0}")]
    MissingRecord(String),
}
