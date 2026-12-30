// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The reader of dumps the importer has (crates/archives/src/nx: keys, containers, NCAs, titles), compiled into the host from the same files: the host links no
//! crate of the build engine (scripts/check_crate_layers.py). They name what they share as `super::`, which is this module here.
#![allow(dead_code)] // the importer uses the rest

#[path = "../../../archives/src/aes_raw.rs"]
mod aes_raw;
#[path = "../../../archives/src/nx/container.rs"]
pub mod container;
#[path = "../../../archives/src/nx/crypto.rs"]
mod crypto;
#[path = "../../../archives/src/nx/error.rs"]
mod error;
#[path = "../../../archives/src/nx/keys.rs"]
pub mod keys;
#[path = "../../../archives/src/lz4_raw.rs"]
mod lz4_raw;
#[path = "../../../archives/src/nx/maps_raw.rs"]
mod maps_raw;
#[path = "../../../archives/src/nx/nca.rs"]
pub mod nca;
#[path = "../../../archives/src/nx/read_at.rs"]
pub mod read_at;
#[path = "../../../archives/src/nx/selection_raw.rs"]
pub mod selection_raw;
#[path = "../../../archives/src/sha256_raw.rs"]
mod sha256_raw;
#[path = "../../../archives/src/nx/table_raw.rs"]
pub mod table_raw;
#[cfg(test)]
#[path = "../../../archives/src/nx/testdump.rs"]
mod testdump;
#[path = "../../../archives/src/nx/titles.rs"]
pub mod titles;

pub use error::{Hex, NxError, Result};
