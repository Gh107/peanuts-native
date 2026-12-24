// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 davdxpx
//! NVN2 task and mesh programs drawn through compute (peanuts-docs/reference/rendering.md "Mesh draws through compute").
//!
//! Ported from `engine/gfx/vk_android/vka_memu_spv.c`, whose notices are:
//! Copyright 2026 Hokkaido contributors (the compute mesh emulation: pavelgajdo/Hokkaido #569, `emit_spirv_mesh.cpp`
//! `EmitMeshEmulationVertex`); Copyright 2026 Banana Native (the port to this host). GPL-3.0-or-later, as every file of this
//! folder: `engine/gfx/vk_android/vka_memu_abi.h` has the notice in full.
//!
//! Hokkaido (a yuzu / Eden derived Switch 2 emulator) emits a mesh program as a compute shader from its IR when the device
//! has no `VK_EXT_mesh_shader`: the program's output goes to a storage buffer, one block per workgroup, and a generated vertex
//! shader pulls it as a triangle list; a task program runs as compute and writes its payload, and each mesh workgroup finds its
//! task by a binary search of the tasks' first workgroups. This host has no IR at run time: it rewrites the library's own
//! TaskEXT / MeshEXT modules (the translator's `SpirvMeshEntry.cs` form) into GLCompute modules at pipeline time, so every
//! existing library plays as it is. The differences:
//! - the outputs are not copied from a stage buffer at the end: every store into an output (the translator's copy-out, or its
//!   direct plane stores) becomes stores of its words into the arena at the vertex's or primitive's place, so the converted
//!   module uses no more workgroup memory than the mesh module did (Ocarina of Time's mesh programs output up to 160 vertices
//!   of 15 vec4s, 38 KB: more than a compute workgroup has);
//! - triangles without per-primitive values are drawn indexed (the indices the arena's vertex numbers), so a vertex is shaded
//!   once rather than once per corner; per-primitive values (flat inputs of the pixel shader) and points are drawn expanded,
//!   each corner its own vertex with its primitive's values;
//! - points (OutputPoints, CullPrimitiveEXT) and per-primitive outputs are taken; unwritten primitives are the translator's
//!   degenerate (0, 0, 0) triangles or culled points;
//! - a mesh workgroup's own index is its index among its task's (WorkgroupId), and without a task the draw's first workgroup is
//!   applied (it was not with `VK_EXT_mesh_shader`).

mod abi;
mod build;
mod compute;
mod layout;
mod module;
mod pixel;
mod vertex;

pub use compute::compute;
pub use layout::PnMemuLayout;
pub use pixel::{flat_inputs, input_locations};
pub use vertex::vertex;

use crate::replay::{c_words, put_text, to_c};
use core::ffi::{c_char, c_int};

/// `made`'s module as C's to free, or null with the reason in `err`.
///
/// # Safety
/// As [`pn_pso_memu_cs`] for `out_nw`, `err` and `errn`.
unsafe fn give(
    made: impl FnOnce() -> Result<Vec<u32>, String> + std::panic::UnwindSafe,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    let made =
        std::panic::catch_unwind(made).unwrap_or_else(|_| Err("not a module of its form".into()));
    // SAFETY: per contract.
    unsafe {
        put_text(err, errn, "");
        match made {
            Ok(words) => {
                let p = to_c(&words, out_nw);
                if p.is_null() && !words.is_empty() {
                    put_text(err, errn, "out of memory");
                }
                p
            }
            Err(why) => {
                put_text(err, errn, &why);
                core::ptr::null_mut()
            }
        }
    }
}

/// The layout of a task or mesh module. 1: known; 0 with the reason in `err` (a form the emulation does not take: lines,
/// other built-in outputs, 16-bit outputs).
///
/// # Safety
/// `w` must point to `nw` readable words, `layout` to a writable layout, `err` to `errn` writable bytes (or be null).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_memu_layout_of(
    w: *const u32,
    nw: usize,
    layout: *mut PnMemuLayout,
    err: *mut c_char,
    errn: usize,
) -> c_int {
    // SAFETY: per contract.
    unsafe {
        put_text(err, errn, "");
        let read = std::panic::catch_unwind(|| PnMemuLayout::of(c_words(w, nw)))
            .unwrap_or_else(|_| Err("not a module of its form".into()));
        match read {
            Ok(l) => {
                layout.write(l);
                1
            }
            Err(why) => {
                put_text(err, errn, &why);
                0
            }
        }
    }
}

/// The record words a mesh draw of this layout takes from the host (`vka_memu_abi.h`): `VKA_MEMU_R_VSTRIDE`, `_PSTRIDE`,
/// `_VW`, `_MAXV`, `_DRAWV` and the `VKA_MEMU_F_INDEXED` / `_INTERLEAVED` flags.
///
/// # Safety
/// `layout` must be readable, `rec` point to `VKA_MEMU_REC_WORDS` writable words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_memu_rec_mesh(layout: *const PnMemuLayout, rec: *mut u32) {
    // SAFETY: per contract.
    unsafe { (*layout).record(&mut *rec.cast::<[u32; abi::REC_WORDS as usize]>()) }
}

/// The task or mesh module `w` as a GLCompute module (release with free; `*out_nw` words; null with the reason in `err`): its
/// entry point dispatched over the draw's workgroups (WorkgroupId.x + WorkgroupId.y x NumWorkgroups.x, past
/// `VKA_MEMU_R_NTASK` / `_TOTAL` returning), its record at the push constant. A task module writes its payload and its mesh
/// workgroup count into the arena where OpEmitMeshTasksEXT was; a mesh module finds its task by a binary search of the offsets
/// and copies that task's payload into its own workgroup memory, and stores its vertices and primitives into the arena where it
/// stored its outputs (no OpSetMeshOutputsEXT). Its workgroup index is the one the program reads as WorkgroupId (CtaId): its
/// index among its task's mesh workgroups, or, without a task, the draw's first workgroup plus its own index (task: the same).
///
/// # Safety
/// `w` must point to `nw` readable words; `out_nw` must be writable, `err` too for `errn` bytes (either may be null).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_memu_cs(
    w: *const u32,
    nw: usize,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: per contract.
    unsafe {
        let words = c_words(w, nw);
        give(|| compute(words), out_nw, err, errn)
    }
}

/// The vertex shader that draws a mesh layout's arena words: indexed (VertexIndex = the arena vertex) or expanded
/// (VertexIndex = slot x DRAWV + primitive x corners + corner), with Position (Invariant), PointSize for points, every
/// per-vertex location, and every per-primitive location as an output of each of its corners. Set 0 binding
/// `VKA_MEMU_ARENA_BINDING`. Release with free (`*out_nw` words); null with the reason in `err`.
///
/// # Safety
/// `layout` must be readable; the rest as [`pn_pso_memu_cs`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_memu_vs(
    layout: *const PnMemuLayout,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: per contract.
    unsafe {
        let layout = *layout;
        give(|| vertex(&layout), out_nw, err, errn)
    }
}

/// [`flat_inputs`] for the host tests (`t_android_memu` runs it on a real library; the replay's modules get it in
/// `src/module/chain.rs`). Release with free (`*out_nw` words); null with `err` empty when the module has no such input.
///
/// # Safety
/// As [`pn_pso_memu_cs`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_memu_fs_flat(
    w: *const u32,
    nw: usize,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: per contract.
    unsafe {
        let words = c_words(w, nw);
        give(
            || Ok(flat_inputs(words)?.unwrap_or_default()),
            out_nw,
            err,
            errn,
        )
    }
}

/// The locations a mesh layout's vertex shader ([`pn_pso_memu_vs`]) writes: bit L for location L (per-vertex and
/// per-primitive ones).
///
/// # Safety
/// `layout` must be readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_memu_vs_locs(layout: *const PnMemuLayout) -> u64 {
    // SAFETY: per contract.
    unsafe { (*layout).locations() }
}

/// The user input locations a pixel shader reads (bit L for location L; an array takes one location per element) into
/// `*mask`: 1, or 0 when it cannot tell (a block of inputs, a 64-bit or matrix input, a location past 63, not SPIR-V).
///
/// # Safety
/// `w` must point to `nw` readable words, `mask` be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_memu_fs_input_locs(
    w: *const u32,
    nw: usize,
    mask: *mut u64,
) -> c_int {
    // SAFETY: per contract.
    unsafe {
        let read = std::panic::catch_unwind(|| input_locations(c_words(w, nw))).unwrap_or(None);
        *mask = read.unwrap_or(0);
        c_int::from(read.is_some())
    }
}
