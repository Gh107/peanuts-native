// Peanuts Native - the host's one Rust static library
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The one static library a host binary links (`librt_host.a`: libnxhost.so, nxreplay, the C host tests).
//!
//! Each runtime crate is an rlib; this crate puts them, and one copy of `std` and of every crate they share, into a single archive.
//! Separate static libraries per crate each carried their own `std`, allocator and panic handler, and the linker kept whichever copy
//! it met first. The C side reaches every crate through its own header in `engine/include` (`#[no_mangle]` functions, which a
//! static library exports from all the crates it holds); `PN_HAS_RT_<NAME>` turns each C bridge on. A new runtime crate joins here.

#[cfg(any(target_os = "android", test))]
mod front_android;

#[cfg(target_os = "android")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

pub use rt_companion;
pub use rt_config;
pub use rt_framegen;
pub use rt_gpu_hal;
pub use rt_horizon;
pub use rt_memory;
pub use rt_multiplayer;
pub use rt_nvn;
pub use rt_pso;
pub use rt_rendergraph;
pub use rt_scheduler;
pub use rt_texture;
pub use rt_vk_backend;

mod nx_aes;
#[cfg(test)] // the importer's alone (importer.rs)
mod nx_flat;
mod nx_lz4;
mod nx_maps;
mod nx_nca;
#[cfg(test)] // the importer's alone (importer.rs)
mod nx_ncz;
#[cfg(test)] // the importer's alone (importer.rs)
mod nx_resume;
#[cfg(test)]
mod nx_select;
mod nx_sha256;
#[cfg(test)] // the importer's alone (importer.rs)
mod nx_verify;
#[cfg(test)] // the importer's alone (importer.rs)
mod nx_zip;
