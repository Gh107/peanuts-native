// SPDX-License-Identifier: GPL-3.0-only
//! The Rust that hle_fs.c, nup_image.h and plat_android.c call, alone: for the tests that build them without the host's whole Rust core (t_nup_dump, nsp_test,
//! nsp_compare and nup_test). One library, so that a test has one copy of std.
#[path = "../../../crates/rt-horizon/src/font_file.rs"]
mod font_file;
#[path = "../../../crates/rt-horizon/src/fs_paths.rs"]
mod fs_paths;
#[path = "../../../crates/rt-horizon/src/nsp_toc.rs"]
mod nsp_toc;
#[path = "../../../crates/rt-horizon/src/nup_image.rs"]
mod nup_image;
#[path = "../../../crates/rt-horizon/src/romfs_image.rs"]
pub mod romfs_image;
#[path = "../../../crates/rt-scheduler/src/thread_name.rs"]
mod thread_name;

// hle_fs.c's stubs jump here. These tests have no guest stacks to leave (rt-scheduler big_stack.rs).
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
core::arch::global_asm!(
    ".globl dm_bigstack_enter",
    ".p2align 2",
    "dm_bigstack_enter:",
    "br x16"
);
#[path = "../../../crates/rt-companion/src/nup.rs"]
mod nup;
#[cfg(unix)]
#[path = "../../../crates/rt-horizon/src/save_sync.rs"]
mod save_sync;
