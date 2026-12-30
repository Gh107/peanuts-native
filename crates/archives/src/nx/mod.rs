// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Nintendo Switch dumps (NSP, XCI, NCA) read in place: every layer reads the bytes it is asked for from the layer below (ReadAt), decrypting as it
// reads, and nothing is copied whole first. Layout and rules ported from Peanuts Native's engine/peanuts/import (nx_nca.c, nx_direct.c),
// whose RomFS reader this replaces for the shader split (peanuts-docs/reference/packing.md, the direct-mode entry).

pub mod container;
pub mod crypto;
pub mod direct;
mod flat_raw;
pub mod keys;
mod maps_raw;
pub mod nca;
pub mod read_at;
mod table_raw;
#[cfg(test)]
pub(crate) mod testdump;
pub mod titles;
mod selection_raw;

use std::fmt;

/// An error of the reader, worded as the C importer words its nximport_last_error() (the app's cards read some of them)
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

pub type Result<T> = std::result::Result<T, NxError>;

/// An NxError with a formatted message
#[macro_export]
macro_rules! nx_err {
    ($($t:tt)*) => { $crate::nx::NxError(format!($($t)*)) };
}
