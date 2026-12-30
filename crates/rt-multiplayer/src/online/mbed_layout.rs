// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What [`super::host`] takes for granted of the vendored Mbed TLS: the sizes of its structures, which it allocates itself, and its
//! numbers. (`trust/tls.rs` has those of a certificate.)
//!
//! Nothing here is guessed at run time: `pn_multiplayer.h`, which cbindgen makes of these, ends with an assertion for each against
//! Mbed TLS's own headers (`cbindgen.toml`), and `app/host/CMakeLists.txt` compiles them with the library, for the phone and with its
//! configuration. A host whose Mbed TLS differs does not build.

use std::ffi::c_int;

/// Room for a structure of Mbed TLS's, at least its size: the ones with a pthread mutex differ between C libraries.
pub const PN_MBED_SSL_ROOM: usize = 568;
pub const PN_MBED_CONFIG_ROOM: usize = 392;
pub const PN_MBED_ENTROPY_ROOM: usize = 896;
pub const PN_MBED_DRBG_ROOM: usize = 400;
pub const PN_MBED_PK_ROOM: usize = 16;
/// The alignment of every room.
pub const PN_MBED_ALIGN: usize = 16;
/// Where `mbedtls_pk_context` keeps its RSA key (`mbedtls_pk_rsa`, which is inline).
pub const PN_MBED_PK_KEY: usize = 8;

// Mbed TLS's own numbers
pub const PN_MBED_PK_RSA: c_int = 1;
pub const PN_MBED_MD_SHA256: c_int = 9;
pub const PN_MBED_IS_CLIENT: c_int = 0;
pub const PN_MBED_TRANSPORT_STREAM: c_int = 0;
pub const PN_MBED_PRESET_DEFAULT: c_int = 0;
pub const PN_MBED_NO_ENTROPY: c_int = -0x34;
pub const PN_MBED_NET_SEND_FAILED: c_int = -0x4e;
pub const PN_MBED_NET_RECV_FAILED: c_int = -0x4c;
pub const PN_MBED_CERT_VERIFY_FAILED: c_int = -0x2700;
pub const PN_MBED_WANT_READ: c_int = -0x6900;
pub const PN_MBED_WANT_WRITE: c_int = -0x6880;
pub const PN_MBED_CONN_EOF: c_int = -0x7280;
pub const PN_MBED_PEER_CLOSE_NOTIFY: c_int = -0x7880;
pub const PN_MBED_NEW_SESSION_TICKET: c_int = -0x7b00;
