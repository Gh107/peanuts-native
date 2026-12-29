// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `rt-multiplayer`: Peanuts Multiplayer shared helpers, Peanuts Online, and Peanuts Local.
//!
//! - [`shared`]: cross-mode helpers such as UTF-8 BMP name sanitization.
//! - [`online`]: Peanuts Online TLS SPKI pin trust policy, friends list, presence state, and JNI bridge.
//!
//! The `local` module is reserved for future Peanuts Local code moved out of `rt-horizon` and C.
//! The C side reaches this crate through `engine/include/pn_multiplayer.h`.

pub mod online;
pub mod shared;
