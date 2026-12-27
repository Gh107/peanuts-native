// SPDX-License-Identifier: GPL-3.0-only
//! The Rust that hle_fs.c, nup_image.h and plat_android.c call, alone: for the tests that build them without the host's whole Rust core (t_nup_dump, nsp_test,
//! nsp_compare and nup_test). One library, so that a test has one copy of std.
#[path = "../../../crates/rt-horizon/src/fs_paths.rs"]
mod fs_paths;
#[path = "../../../crates/rt-horizon/src/nsp_toc.rs"]
mod nsp_toc;
#[path = "../../../crates/rt-scheduler/src/thread_name.rs"]
mod thread_name;
