// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `rt-multiplayer`: Peanuts Multiplayer shared helpers, Peanuts Online, and Peanuts Local.
//!
//! - [`shared`]: cross-mode helpers such as UTF-8 BMP name sanitization.
//! - [`online`]: Peanuts Online TLS SPKI pin trust policy, friends list, presence state, and JNI bridge.
//! - [`local`]: Peanuts Local room auth, DNS-SD LAN discovery, LDN rules, transport framing, and room state formatting.
//!
//! The C side reaches this crate through `engine/include/pn_multiplayer.h`.

pub mod local;
pub mod online;
pub mod shared;
