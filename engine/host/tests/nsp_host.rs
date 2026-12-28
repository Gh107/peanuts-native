// SPDX-License-Identifier: GPL-3.0-only
//! The two direct-mount tests link nx_nca.c as well as the NUP host helpers.
#[path = "../../../crates/rt-horizon/src/nsp/mod.rs"]
mod nsp;
mod nup_host;
use nup_host::romfs_image;
