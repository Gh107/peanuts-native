// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `rt-horizon`: what Horizon does for a game, its services and the rules of its processes, part by part as it leaves
//! `engine/host`. Guest memory itself is `rt-memory`'s, threads and pace are `rt-scheduler`'s.
//!
//! The C side reaches this crate through `engine/include/pn_horizon.h`.
