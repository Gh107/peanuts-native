// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Peanuts Online: network service account, friends list, online networking helpers, presence state,
//! TLS SPKI pin trust policy, and Android JNI bridge.

pub mod account;
/// cbindgen:ignore
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
pub(crate) mod force;
pub mod friends;
/// cbindgen:ignore
mod jni;
pub mod net;
pub mod presence;
pub mod trust;

#[cfg(test)]
pub(crate) static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
