// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Shader modules and pipelines: the calls into the driver, over what `rt-pso` decides.

pub mod cache;
pub mod compile;
pub mod compute_warm;
pub mod describe;
pub mod driver;
pub mod gate;
pub mod layouts;
pub mod make;
pub mod modmap;
pub mod modules;
pub mod parts;
pub mod parts_cache;
pub mod prepare;
pub mod prewarm;
pub mod programs;
pub mod shaders;
mod shaderwatch;
mod slow_parts;
pub mod startup;
pub mod table;
pub mod temp_device;
pub mod threads;
pub mod vk;
pub mod workers;
