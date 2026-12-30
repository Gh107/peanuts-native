// SPDX-License-Identifier: GPL-3.0-only
//! The Rust that nup_image.h calls, alone: for the tests that build it without the host's whole Rust core (nsp_compare and nup_test). One library, so that a
//! test has one copy of std.
#[path = "../../../crates/rt-horizon/src/nsp_toc.rs"]
mod nsp_toc;
#[path = "../../../crates/rt-horizon/src/nup_image.rs"]
mod nup_image;
#[path = "../../../crates/rt-horizon/src/romfs_image.rs"]
pub mod romfs_image;
#[path = "../../../crates/rt-companion/src/nup.rs"]
mod nup;
