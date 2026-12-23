// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `rt-horizon`: what Horizon does for a game, its services and the rules of its processes, part by part as it leaves
//! `engine/host`. Guest memory itself is `rt-memory`'s, threads and pace are `rt-scheduler`'s.
//!
//! - [`audren`]: the SDK audio renderer's work buffer size and command lists (`hle_audren.c`).
//!
//! The C side reaches this crate through `engine/include/pn_horizon.h`.

pub mod audren;
