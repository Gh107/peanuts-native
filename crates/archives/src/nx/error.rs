// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The reader's one error: the words the player may see.
use std::fmt;

/// An error of the reader. The app's cards read some of the texts (dev.peanuts.build.Compressed.failure)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NxError(pub String);

impl fmt::Display for NxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NxError {}

impl From<std::io::Error> for NxError {
    fn from(e: std::io::Error) -> Self {
        NxError(e.to_string())
    }
}

/// A number in the messages as C's %#x writes it: hexadecimal, and 0 without the 0x
pub struct Hex(pub u64);

impl fmt::Display for Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            0 => f.write_str("0"),
            n => write!(f, "{n:#x}"),
        }
    }
}

pub type Result<T> = std::result::Result<T, NxError>;
