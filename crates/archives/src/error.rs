// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
//
// Archive error types for bounded-memory readers.

use thiserror::Error;

/// Errors returned by streaming archive readers and decoders in `archives`.
#[derive(Debug, Error)]
pub enum ArchiveError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("{format}: invalid magic {found:02x?}")]
    InvalidMagic {
        format: &'static str,
        found: [u8; 4],
    },

    #[error("{format}: truncated header (expected {expected} bytes, got {actual})")]
    TruncatedHeader {
        format: &'static str,
        expected: usize,
        actual: usize,
    },

    #[error("{format}: out of bounds: {detail}")]
    OutOfBounds {
        format: &'static str,
        detail: String,
    },

    #[error("{format}: integer overflow: {detail}")]
    IntegerOverflow {
        format: &'static str,
        detail: String,
    },

    #[error("{format}: claimed size {claimed} exceeds limit {limit}")]
    SizeLimitExceeded {
        format: &'static str,
        claimed: u64,
        limit: u64,
    },

    #[error("Yaz0: back-reference at output byte {written} reaches {distance} bytes before start")]
    InvalidBackReference {
        offset: u64,
        distance: usize,
        written: u64,
    },

    #[error("{format}: unexpected EOF after {decoded} of {expected} bytes")]
    UnexpectedEof {
        format: &'static str,
        expected: u64,
        decoded: u64,
    },

    #[error("{format}: invalid entry name: {detail}")]
    InvalidName {
        format: &'static str,
        detail: String,
    },

    #[error("{format}: hash mismatch: {detail}")]
    HashMismatch {
        format: &'static str,
        detail: String,
    },

    #[error("{format}: unsupported codec {codec}")]
    UnsupportedCodec { format: &'static str, codec: u8 },

    #[error("{format}: unsupported compression method '{method}'")]
    UnsupportedCompression {
        format: &'static str,
        method: String,
    },

    #[error("path not found: {path}")]
    NotFound { path: String },

    #[error("not a directory: {path}")]
    NotADirectory { path: String },

    #[error("is a directory: {path}")]
    IsADirectory { path: String },

    #[error("{format}: cyclic structure detected: {detail}")]
    CyclicStructure {
        format: &'static str,
        detail: String,
    },

    #[error("{format}: corrupt data: {detail}")]
    CorruptData {
        format: &'static str,
        detail: String,
    },
}
