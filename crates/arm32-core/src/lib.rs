// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! The AArch32 guest's shared core: the decoder, guest state, and in later phases the block IR, lowering, the
//! interpreter, the artifact reader and the trampoline. Prepare (`arm32-xlate`) and the runtime (`rt-arm32`) both use
//! this one definition of every instruction.
//!
//! Layer `base`: no crate of the workspace below it (`scripts/check_crate_layers.py`).

pub mod decode;
pub mod isa;
pub mod state;

pub use decode::{DecodedInsn, Op, decode_a32, decode_t32};
pub use isa::{Cond, ExecState, ItState, Reg, ShiftKind};
pub use state::{GuestState, HaltReason};
