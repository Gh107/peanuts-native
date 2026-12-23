// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Direct3D's compiled compute shaders (DXBC, shader model 5.0) as SPIR-V: the frame generation programs in the player's
//! own `Lossless.dll` are such shaders. The bytes come from a file nobody here wrote, so every read is checked, and an
//! instruction the translation does not know ends it with a reason instead of a guess.

mod container;
mod decode;
/// cbindgen:ignore
mod spirv;
mod translate;

pub use container::{is_compute, tokens};
pub use translate::{Binding, BindingKind, ComputeShader, translate};

/// Why a program could not be translated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DxbcError {
    pub what: &'static str,
    pub value: u32,
    /// The instruction, declarations counted.
    pub at: usize,
}

impl DxbcError {
    fn new(what: &'static str, value: u32) -> Self {
        Self { what, value, at: 0 }
    }
}

impl std::fmt::Display for DxbcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { what, value, at } = self;
        write!(
            f,
            "instruction {at}: {what} it cannot take over ({value:#x})"
        )
    }
}

impl std::error::Error for DxbcError {}
