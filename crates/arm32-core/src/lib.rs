// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! The AArch32 guest's shared core: the ISA types, `GuestState`, A32/T32 decoder, block builder, IR, lowering,
//! interpreter, software FP, NEON evaluator, artifact reader (`format`) and AArch64 trampoline (`trampoline`).
//! Prepare (`arm32-xlate`) and the runtime (`rt-arm32`) both use this one definition of every instruction.
//!
//! Layer `base`: no crate of the workspace below it (`scripts/check_crate_layers.py`).
//!
//! The design is `peanuts-docs/development/core/arm32.md`, which comments cite by section (`arm32.md §4.6`).

pub mod block;
pub mod decode;
pub mod format;
pub mod fp;
pub mod interp;
pub mod ir;
pub mod isa;
pub mod lower;
pub mod neon;
pub mod state;
pub mod trampoline;

pub use decode::{DecodedInsn, Op, decode_a32, decode_t32};
pub use isa::{Cond, ExecState, ItState, Reg, ShiftKind};
pub use state::{GuestState, HaltReason};
