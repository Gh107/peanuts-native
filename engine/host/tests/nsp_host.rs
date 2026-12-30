// SPDX-License-Identifier: GPL-3.0-only
//! nsp_test (tests/native/import) mounts dumps beside a .nup of them.
#[path = "../../../crates/rt-horizon/src/nsp/mod.rs"]
mod nsp;
mod nup_host;
use nup_host::romfs_image;
