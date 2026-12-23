// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Direct3D's compiled compute shaders (DXBC, shader model 5.0), as the frame generation programs in the player's own
//! `Lossless.dll` are. The bytes come from a file nobody here wrote: every read is checked.

mod container;

pub use container::{is_compute, tokens};
