// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Prepare's AArch32 to AArch64 translator (`docs` of the AArch32 engine, slice 1).
//!
//! Everything the runtime also needs (the decoder, guest state, IR, interpreter and artifact reader) is in
//! [`arm32_core`]; this crate holds only what runs at Prepare. Later phases add `discover`, `opt`, `emit_a64`,
//! `codegen`, `dispatch`, `artifact` and `layout`.

pub use arm32_core;
