// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `rt-horizon`: what Horizon does for a game, its services and the rules of its processes, part by part as it leaves
//! `engine/host`. Guest memory itself is `rt-memory`'s, threads and pace are `rt-scheduler`'s.
//!
//! - [`audren`]: the SDK audio renderer's work buffer size and command lists (`hle_audren.c`).
//! - [`cheat_vm`]: Atmosphère's cheat codes, decoded and run (`hle_cheats.c`).
//! - [`fs_paths`]: how a guest path is read, the size of a RomFS's file table, and a folder deleted with all
//!   in it (`hle_fs.c`).
//! - [`pads`]: which player sits on which npad, and what a controller read adds up to (`hle_hid.c`).
//!
//! The C side reaches this crate through `engine/include/pn_horizon.h`.

pub mod audren;
pub mod cheat_vm;
pub mod fs_paths;
pub mod pads;
