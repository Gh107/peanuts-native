// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Peanuts Local: internet-play room auth, DNS-SD LAN discovery, LDN rules,
//! transport framing, room state formatting, and virtual UDP sockets.

pub mod auth;
pub mod disc;
pub mod ldn;
pub mod mpnet;
#[cfg(unix)]
pub mod node;
pub mod room;
pub mod vnet;
