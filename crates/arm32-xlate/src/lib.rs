// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Prepare's AArch32 to AArch64 translator. Its design is `peanuts-docs/development/core/arm32.md`, which comments
//! cite by section (`arm32.md §4.8`).
//!
//! Everything the runtime also needs (the decoder, guest state, IR, interpreter and artifact reader) is in
//! [`arm32_core`]; this crate holds only what runs at Prepare: [`discover`], [`opt`] and [`emit_a64`] today, and in
//! later phases `codegen`, `dispatch`, `artifact` and `layout`.

pub mod discover;
pub mod emit_a64;
pub mod opt;

pub use arm32_core;
