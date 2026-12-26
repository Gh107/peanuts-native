// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The root file of the standalone importer's Rust: engine/peanuts/import/CMakeLists.txt compiles it with a bare rustc and links the one object. The host
//! gets those it calls from librt_host.a (lib.rs). They use only `core`, and the object is linked without it: a panic left in one of them, or `std`,
//! is an undefined symbol there. nx_zip.rs and nx_verify.rs also call the C library and nx_nca.c (nx_err, nximport_last_error, nx_file_size, nx_pread_all,
//! nx_sec_read_unchecked), so whatever links the object has those five.
#![no_std]
mod nx_aes;
mod nx_flat;
mod nx_lz4;
mod nx_maps;
mod nx_ncz;
mod nx_resume;
mod nx_sha256;
mod nx_verify;
mod nx_zip;
