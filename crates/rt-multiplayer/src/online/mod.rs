// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Peanuts Online: the game's network calls on the host, network service account, friends list, online networking rules,
//! presence state, TLS SPKI pin trust policy, and Android JNI bridge.

pub mod account;
/// cbindgen:ignore
#[cfg(any(
    all(target_os = "android", target_arch = "aarch64"),
    all(target_os = "linux", feature = "c-host")
))]
pub(crate) mod force;
pub mod friends;
/// cbindgen:ignore
#[cfg(any(
    all(target_os = "android", target_arch = "aarch64"),
    all(target_os = "linux", feature = "c-host")
))]
pub(crate) mod host;
/// cbindgen:ignore
mod jni;
pub mod mbed_layout;
pub mod net;
pub mod presence;
pub mod trust;

#[cfg(test)]
pub(crate) static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
