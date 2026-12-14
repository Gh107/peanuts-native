// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
//
// Error types for `crates/shader-split`.

use archives::ArchiveError;
use thiserror::Error;

/// Errors raised during Switch/NVN shader extraction, deduplication, or serialization.
#[derive(Debug, Error)]
pub enum SplitError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("archive error: {0}")]
    Archive(#[from] ArchiveError),

    #[error("{where_label}: {reason}")]
    MalformedContainer { where_label: String, reason: String },

    #[error("key {key} is the same but the control section or code area differs ({source_label})")]
    KeyConflict { key: String, source_label: String },

    #[error("compute shader {key}: control +{offset:#x} thread group is 0 ({source_label})")]
    ZeroThreadGroup {
        key: String,
        offset: usize,
        source_label: String,
    },

    #[error("key {key}: {problem}")]
    RecordProblem { key: String, problem: String },

    #[error("invalid shader_map.tsv at line {line}: {reason}")]
    InvalidMap { line: usize, reason: String },
}
