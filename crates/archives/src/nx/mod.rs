// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Nintendo Switch dumps (NSP, XCI, NCA) read in place: every layer reads the bytes it is asked for from the layer below (ReadAt), decrypting as it
// reads, and nothing is copied whole first. Layout and rules ported from the importer's C (nx_nca.c, nx_direct.c). The importer (crate::import), the
// Python tools (nx-romfs) and the shader split read through it, and the host at run time: crates/rt-horizon/src/nsp/nx.rs compiles the files it needs
// from here, so these use no other crate and name what they share as `super::`.

pub(crate) use crate::lz4_block::lz4_raw;
pub(crate) use crate::{aes_raw, sha256_raw};

pub mod container;
pub mod crypto;
pub mod direct;
pub mod error;
mod flat_raw;
pub mod keys;
mod maps_raw;
pub mod nca;
pub mod read_at;
mod table_raw;
#[cfg(test)]
pub(crate) mod testdump;
pub mod titles;
pub mod selection_raw;

pub use error::{Hex, NxError, Result};

/// An NxError with a formatted message
macro_rules! nx_err {
    ($($t:tt)*) => { $crate::nx::NxError(format!($($t)*)) };
}
pub(crate) use nx_err;
